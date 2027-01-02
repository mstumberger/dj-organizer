//! The search box of the set builder: every track of the library with how well it fits one place of the
//! set. All of that is worked out once, when the box opens, so that a key press only compares text.

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use anyhow::ensure;
use dj_organizer_analysis::{self as analysis, Track};
use dj_organizer_export::names::fold;
use dj_organizer_setbuild::{Alternative, Gap, fits};
use dj_organizer_tags::Out;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App, locked,
    same::Same,
    sets::{Recipe, candidate, shown, track_row},
    show_path,
};

/// Shown while nothing is typed: the best ones.
const BEST: usize = 10;
const MOST: usize = 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Place {
    /// Instead of the track at `position`.
    Replace,
    /// Before the track at `position`, or at the end.
    Insert,
    /// No place yet: a first or last track for the next search.
    Any,
}

#[derive(Deserialize)]
pub(crate) struct SearchArgs {
    #[serde(default)]
    recipe: Recipe,
    /// The set as the page shows it.
    #[serde(default)]
    ids: Vec<i64>,
    place: Place,
    /// From 1.
    #[serde(default)]
    position: usize,
    #[serde(default)]
    search: String,
    /// The box has just been opened: look at the library again.
    #[serde(default)]
    fresh: bool,
}

struct Entry {
    track: Track,
    /// What is searched.
    text: String,
    fit: Option<Alternative>,
    /// Why a search for a set leaves it out.
    outside: Option<&'static str>,
    /// Its place in the set, from 1.
    at: Option<usize>,
    usable: bool,
    /// Place in the set, from 1, of another file of this track.
    copy_at: Option<usize>,
}

impl Entry {
    /// Nothing speaks against it.
    fn fits(&self) -> bool {
        self.usable
            && self.outside.is_none()
            && self.at.is_none()
            && self
                .fit
                .as_ref()
                .is_none_or(|f| f.slot.problem.is_empty() && f.next_problem.is_empty())
    }

    fn group(&self) -> u8 {
        match (self.usable, self.at) {
            _ if self.fits() => 0,
            (true, None) => 1,
            (true, Some(_)) => 2,
            (false, _) => 3,
        }
    }

    fn row(&self) -> Value {
        let mut row = track_row(&self.track);
        if let Some(f) = &self.fit {
            row["bpm"] = json!(f.slot.bpm);
            row["key"] = json!(f.slot.key.to_string());
            row["energy"] = json!(f.slot.energy);
            row["wish_bpm"] = json!(f.slot.wish_bpm);
            row["wish_energy"] = json!(f.slot.wish_energy);
            row["reason"] = json!(f.slot.reason);
            row["next"] = json!(f.next);
        }
        let mut why: Vec<String> = Vec::new();
        if let Some(at) = self.copy_at {
            why.push(format!(
                "the same track is already in the set at place {at}"
            ));
        } else if !self.usable {
            why.push("no BPM and key yet, analyse it first".into());
        }
        if let Some(at) = self.at {
            why.push(format!("already in the set at place {at}"));
        }
        why.extend(self.outside.map(str::to_owned));
        if let Some(f) = &self.fit {
            why.extend(Some(&f.slot.problem).filter(|p| !p.is_empty()).cloned());
            if !f.next_problem.is_empty() {
                why.push(format!("to the next track: {}", f.next_problem));
            }
        }
        row["why"] = json!(why.join("; "));
        row["at"] = json!(self.at);
        row["fits"] = json!(self.fits());
        row["usable"] = json!(self.usable);
        row
    }
}

pub(crate) struct Finder {
    home: PathBuf,
    /// The set and the place this was worked out for.
    asked: String,
    /// In the order they are offered.
    entries: Vec<Entry>,
}

fn outside(out: Out) -> &'static str {
    match out {
        Out::NotListed => "not in the playlists you chose",
        Out::Untagged => "has no tag",
        Out::OtherTag => "has other tags",
        Out::LeftOutTag => "has a tag you leave out",
        Out::Played => "already played",
    }
}

fn entries(app: &App, a: &SearchArgs) -> anyhow::Result<Vec<Entry>> {
    let conn = app.library()?;
    let filter = a.recipe.sources.load(&conn)?;
    // A first or last track that was chosen before is about to be replaced.
    let ids: &[i64] = &a.ids;
    let at: HashMap<i64, usize> = ids.iter().enumerate().map(|(i, &id)| (id, i + 1)).collect();
    let mut entries = Vec::new();
    let mut pool = Vec::new();
    let mut beside = HashSet::new();
    let removed: HashSet<i64> = a.recipe.removed.iter().copied().collect();
    let tracks = analysis::load_tracks(&conn, None)?;
    let same = Same::of(&conn, &tracks)?;
    let there: HashMap<i64, usize> = at.iter().map(|(id, &i)| (same.track(*id), i)).collect();
    for track in tracks {
        let ready = candidate(&track);
        let at = at.get(&track.id).copied();
        let why = match filter.out(track.id) {
            _ if at.is_some() => None,
            Some(out) => Some(outside(out)),
            None if ready.is_some() && a.recipe.trusted_keys && !track.trusted_key() => {
                Some("the key is not sure")
            }
            None if removed.contains(&track.id) => Some("you removed it from this set"),
            None => None,
        };
        // A track may be replaced by another file of it.
        let copy_at = there
            .get(&same.track(track.id))
            .copied()
            .filter(|&i| at.is_none() && !(matches!(a.place, Place::Replace) && i == a.position));
        if why.is_some() || copy_at.is_some() {
            beside.insert(track.id);
        }
        let file = track.path.file_name().map(|n| show_path(n.as_ref()));
        let entry = Entry {
            text: fold(&format!("{} {}", shown(&track), file.unwrap_or_default())),
            fit: None,
            outside: why,
            at,
            usable: ready.is_some() && copy_at.is_none(),
            copy_at,
            track,
        };
        pool.extend(ready);
        entries.push(entry);
    }
    let gap = match a.place {
        Place::Replace => Some(Gap::Replace(a.position)),
        Place::Insert => Some(Gap::Insert(a.position)),
        Place::Any => None,
    };
    let Some(gap) = gap else {
        entries.sort_by(|a, b| {
            a.group()
                .cmp(&b.group())
                .then_with(|| a.text.cmp(&b.text))
                .then(a.track.id.cmp(&b.track.id))
        });
        return Ok(entries);
    };
    let found = fits(&pool, &beside, &a.recipe.options()?, ids, gap, usize::MAX)?;
    let mut fit: HashMap<i64, (usize, Alternative)> = found
        .into_iter()
        .enumerate()
        .map(|(rank, f)| (f.slot.id, (rank, f)))
        .collect();
    let mut ranked: Vec<(usize, Entry)> = entries
        .into_iter()
        .map(|mut e| {
            let (rank, found) = fit.remove(&e.track.id).unzip();
            e.fit = found;
            (rank.or(e.at).unwrap_or(usize::MAX), e)
        })
        .collect();
    ranked.sort_by(|(x, a), (y, b)| match a.group().cmp(&b.group()) {
        Ordering::Equal => x.cmp(y).then_with(|| a.text.cmp(&b.text)),
        other => other,
    });
    Ok(ranked.into_iter().map(|(_, e)| e).collect())
}

impl App {
    pub(crate) fn set_search(&self, a: SearchArgs) -> anyhow::Result<Value> {
        ensure!(a.search.len() <= 1000, "That is too long to search for.");
        let home = self.layout().root().to_owned();
        let asked =
            serde_json::to_string(&(&a.recipe, &a.ids, format!("{:?}", a.place), a.position))?;
        let mut finder = locked(&self.finder);
        let same = |f: &Finder| f.home == home && f.asked == asked;
        if a.fresh || !finder.as_ref().is_some_and(same) {
            *finder = None;
            *finder = Some(Finder {
                home,
                asked,
                entries: entries(self, &a)?,
            });
        }
        let all = finder.as_ref().map_or(&[][..], |f| &f.entries);
        let search = fold(&a.search);
        let words: Vec<&str> = search.split_whitespace().collect();
        if words.is_empty() && a.place != Place::Any {
            // The best ones, as far as the sources go.
            let best = |e: &&Entry| e.usable && e.at.is_none() && e.outside.is_none();
            let rows: Vec<Value> = all.iter().filter(best).take(BEST).map(Entry::row).collect();
            return Ok(json!({"rows": rows, "total": rows.len()}));
        }
        let hits: Vec<&Entry> = all
            .iter()
            .filter(|e| words.iter().all(|w| e.text.contains(w)))
            .collect();
        let rows: Vec<Value> = hits.iter().take(MOST).map(|e| e.row()).collect();
        Ok(json!({"rows": rows, "total": hits.len()}))
    }
}
