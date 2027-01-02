//! The set builder: what a set is made of, the search, changes by hand, and saved sets.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::atomic::Ordering,
};

use anyhow::{Context, ensure};
use dj_organizer_analysis::{self as analysis, Track};
use dj_organizer_core::{
    ShownName,
    rusqlite::{Connection, Transaction, TransactionBehavior, params},
};
use dj_organizer_setbuild::{
    Blocked, BuildError, Fix, Length, MOST_PICKED, Options, Place, Slot, Track as Candidate, Why,
    Wish, build_even, check, played, relax, rise,
};
use dj_organizer_tags::{self as tags, Out, Part, Sources};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    App, lines,
    playlists::{check_name, ids, name_of, put, write_lists},
    same::Same,
    setlists::file_name,
    show_path,
};

/// Length of a track that has none in its tags.
const SECONDS: f64 = 300.0;
/// Why a picked track cannot be in a set.
const NOT_READY: &str = "It has no BPM and key yet. Analyse it in the Library.";
const NOT_THERE: &str = "It is not in the library any more.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Lock {
    position: usize,
    id: i64,
}

/// Everything a set was made with. Saved with it, so new fields need a default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Recipe {
    pub(crate) sources: Sources,
    /// Wins over the minutes.
    tracks: Option<usize>,
    minutes: Option<f64>,
    /// Seconds played of each track; whole tracks without.
    each: Option<f64>,
    /// Tracks with a time of their own.
    times: BTreeMap<i64, f64>,
    start_bpm: Option<f64>,
    end_bpm: Option<f64>,
    /// In percent.
    max_step: f64,
    pub(crate) wish: Wish,
    first: Option<i64>,
    last: Option<i64>,
    /// The tracks the user keeps, with their places.
    locks: Vec<Lock>,
    /// Tracks that must be in the set, wherever they fit.
    around: Vec<i64>,
    /// Tracks of the last tries.
    tired: Vec<i64>,
    /// Tracks taken out of the set by hand: no search brings them back.
    pub(crate) removed: Vec<i64>,
    /// Leave out tracks whose key the analysis is not sure of.
    pub(crate) trusted_keys: bool,
    master_tempo: bool,
    seed: u32,
}

impl Default for Recipe {
    fn default() -> Self {
        Self {
            sources: Sources::default(),
            tracks: None,
            minutes: None,
            each: None,
            times: BTreeMap::new(),
            start_bpm: None,
            end_bpm: None,
            max_step: 3.0,
            wish: Wish::default(),
            first: None,
            last: None,
            locks: Vec::new(),
            around: Vec::new(),
            tired: Vec::new(),
            removed: Vec::new(),
            trusted_keys: false,
            master_tempo: true,
            seed: 0,
        }
    }
}

impl Recipe {
    /// For a list opened as it is.
    pub(crate) fn of(tracks: usize, each: Option<f64>) -> Self {
        Self {
            tracks: Some(tracks),
            each,
            ..Self::default()
        }
    }

    pub(crate) fn options(&self) -> anyhow::Result<Options> {
        let mut locks = BTreeMap::new();
        for lock in &self.locks {
            ensure!(
                locks.insert(lock.position, lock.id).is_none(),
                "position {} is locked twice",
                lock.position
            );
        }
        Ok(Options {
            length: match (self.tracks, self.minutes) {
                (Some(n), _) => Length::Tracks(n),
                (None, Some(m)) => Length::Minutes(m),
                (None, None) => anyhow::bail!("Say how long the set should be."),
            },
            start_bpm: self.start_bpm,
            end_bpm: self.end_bpm,
            max_step: self.max_step,
            first: self.first,
            last: self.last,
            locks,
            around: self.around.clone(),
            master_tempo: self.master_tempo,
            seed: self.seed.into(),
            wish: self.wish.clone(),
            each: self.each,
            times: self.times.clone(),
            tired: self.tired.clone(),
        })
    }

    /// Tracks the user gave a place.
    fn placed(&self) -> impl Iterator<Item = i64> {
        let kept = self.locks.iter().map(|l| l.id);
        kept.chain(self.first).chain(self.last)
    }

    /// Tracks the user chose by hand. They stay whatever the sources say.
    fn chosen(&self) -> impl Iterator<Item = i64> {
        self.placed().chain(self.around.iter().copied())
    }
}

#[derive(Deserialize)]
pub(crate) struct SetArgs {
    #[serde(default)]
    recipe: Recipe,
    /// The set as the page shows it.
    ids: Vec<i64>,
}

#[derive(Deserialize)]
pub(crate) struct SaveArgs {
    /// Change this saved set instead of making a new one.
    id: Option<i64>,
    #[serde(default)]
    name: String,
    ids: Vec<i64>,
    recipe: Option<Recipe>,
    /// The user chose to save over a playlist that is no saved set yet.
    #[serde(default)]
    over: bool,
}

#[derive(Deserialize)]
pub(crate) struct OpenArgs {
    id: i64,
}

/// The tracks a recipe can use, and why the others fall out.
pub(crate) struct Pool {
    pub(crate) tracks: HashMap<i64, Track>,
    pub(crate) usable: Vec<Candidate>,
    /// Tracks in the chosen playlists, or in the library.
    total: usize,
    out: HashMap<Out, usize>,
    no_bpm: usize,
    unsure: usize,
    /// Usable, but removed by hand.
    removed: usize,
    /// Usable, but the same track as one that is.
    copies: usize,
}

pub(crate) fn candidate(t: &Track) -> Option<Candidate> {
    Some(Candidate {
        id: t.id,
        artist: t.known_artist(),
        bpm: t.bpm?,
        key: t.key?,
        energy: t.energy.unwrap_or(0.0),
        duration_s: t.duration_s.filter(|s| *s > 0.0).unwrap_or(SECONDS),
    })
}

pub(crate) fn pool(
    conn: &Connection,
    recipe: &Recipe,
    also: impl IntoIterator<Item = i64>,
) -> anyhow::Result<Pool> {
    let filter = recipe.sources.load(conn)?;
    let chosen: HashSet<i64> = recipe.chosen().chain(also).collect();
    let mut p = Pool {
        tracks: HashMap::new(),
        usable: Vec::new(),
        total: 0,
        out: HashMap::new(),
        no_bpm: 0,
        unsure: 0,
        removed: 0,
        copies: 0,
    };
    let removed: HashSet<i64> = recipe.removed.iter().copied().collect();
    let all = analysis::load_tracks(conn, None)?;
    // No set has a track twice, whichever file it is. What was removed stays out as a copy too.
    let same = Same::of(conn, &all)?;
    let mut seen: HashSet<i64> = chosen.union(&removed).map(|id| same.track(*id)).collect();
    for t in all {
        let out = filter.out(t.id);
        p.total += usize::from(out != Some(Out::NotListed));
        let ready = candidate(&t);
        let unsure = recipe.trusted_keys && !t.trusted_key();
        if !chosen.contains(&t.id) {
            if let Some(out) = out {
                *p.out.entry(out).or_default() += 1;
                continue;
            }
            if ready.is_none() {
                p.no_bpm += 1;
                continue;
            }
            if unsure {
                p.unsure += 1;
                continue;
            }
            if removed.contains(&t.id) {
                p.removed += 1;
                continue;
            }
            if !seen.insert(same.track(t.id)) {
                p.copies += 1;
                continue;
            }
        }
        p.usable.extend(ready);
        p.tracks.insert(t.id, t);
    }
    Ok(p)
}

pub(crate) fn text(t: &str) -> String {
    lines(t).replace('\n', " ")
}

/// Artist and title for the page; from the file name when the file has no title.
pub(crate) fn shown(t: &Track) -> ShownName {
    let name = t.shown();
    ShownName {
        artist: text(&name.artist),
        title: text(&name.title),
    }
}

/// What the page shows of a track, whatever its place in a set.
pub(crate) fn track_row(t: &Track) -> Value {
    let name = shown(t);
    json!({
        "id": t.id,
        "artist": name.artist,
        "title": name.title,
        "file": t.path.file_name().map(|n| show_path(n.as_ref())),
        "seconds": t.duration_s,
        "review": t.review_reason.as_deref().map(text),
        "bpm": t.bpm,
        "key": t.key.map(|k| k.to_string()),
        "key_source": t.key_source.map(analysis::KeySource::as_str),
        "guess": !t.trusted_key(),
    })
}

impl Pool {
    fn name(&self, id: i64) -> String {
        self.tracks
            .get(&id)
            .map_or_else(|| "a track that is gone".into(), |t| shown(t).to_string())
    }

    fn slot(&self, slot: &Slot) -> Value {
        let Some(t) = self.tracks.get(&slot.id) else {
            return Value::Null;
        };
        let mut row = track_row(t);
        row["played"] = json!(slot.seconds);
        row["bpm"] = json!(slot.bpm);
        row["key"] = json!(slot.key.to_string());
        row["energy"] = json!(slot.energy);
        row["reason"] = json!(slot.reason);
        row["problem"] = json!(slot.problem);
        row["at"] = json!(slot.at);
        row["wish_bpm"] = json!(slot.wish_bpm);
        row["wish_energy"] = json!(slot.wish_energy);
        row
    }

    /// The first or last track the user chose.
    fn pinned(&self, id: Option<i64>) -> Value {
        id.map_or(Value::Null, |id| json!({"id": id, "title": self.name(id)}))
    }

    pub(crate) fn slots(&self, set: &[Slot]) -> Vec<Value> {
        set.iter().map(|s| self.slot(s)).collect()
    }

    /// Why this picked track cannot be used, or nothing.
    fn trouble(&self, id: i64) -> &'static str {
        match self.tracks.get(&id).map(candidate) {
            Some(Some(_)) => "",
            Some(None) => NOT_READY,
            None => NOT_THERE,
        }
    }

    /// The picked tracks for the page, each once and in the order asked.
    fn around(&self, conn: &Connection, recipe: &Recipe) -> anyhow::Result<Vec<Value>> {
        let mut seen = HashSet::new();
        let ids = recipe.around.iter().filter(|id| seen.insert(**id));
        ids.map(|&id| {
            let mut row = match self.tracks.get(&id) {
                Some(t) => track_row(t),
                None => {
                    let (name, file) = file_name(conn, id)?;
                    json!({"id": id, "artist": name.artist, "title": name.title, "file": file, "bpm": null, "key": null})
                }
            };
            let why = self.trouble(id);
            row["usable"] = json!(why.is_empty());
            row["why"] = json!(why);
            Ok(row)
        })
        .collect()
    }

    /// Why the picked tracks cannot all be in one set, in words.
    fn why(&self, why: Why) -> String {
        let bpm = |id| {
            let bpm = self.tracks.get(&id).and_then(|t| t.bpm);
            bpm.map_or(String::new(), |b| format!(" ({b:.1} BPM)"))
        };
        match why {
            Why::TooMany { picked, places } => {
                format!("Picked tracks: {picked}. Free places in the set: {places}.")
            }
            Why::Tempo(id) => format!(
                "{}{} does not go with the start and end BPM you asked for.",
                self.name(id),
                bpm(id)
            ),
            Why::Apart(a, b) => format!(
                "{}{} and {}{} cannot be in one set: too few tracks lead from one to the other in key and BPM.",
                self.name(a),
                bpm(a),
                self.name(b),
                bpm(b)
            ),
            Why::Alone(id) => format!(
                "{}{} does not fit into this set: too few tracks go with it in key and BPM.",
                self.name(id),
                bpm(id)
            ),
            Why::Together => {
                "Each picked track fits, but no set of this length was found with all of them."
                    .into()
            }
        }
    }

    fn blocked(&self, b: &Blocked, around: &[i64]) -> Value {
        let place = |p: Option<Place>| {
            p.map(|p| json!({"position": p.position, "id": p.id, "name": self.name(p.id)}))
        };
        let fixes: Vec<Value> = b
            .fixes
            .iter()
            .map(|f| match f {
                Fix::MaxStep(step) => {
                    json!({"max_step": step, "label": format!("Allow BPM steps up to {step}%")})
                }
                Fix::Swap(a, b) => {
                    json!({"swap": [a, b], "label": "Let the two change places"})
                }
                Fix::Tracks(n) => {
                    json!({"tracks": n, "label": format!("Make the set {n} tracks long")})
                }
                Fix::Bpm => json!({"bpm": true, "label": "Clear the start and end BPM"}),
                Fix::Release(ids) => json!({
                    "release": ids,
                    "label": match ids[..] {
                        [id] if around.contains(&id) => {
                            format!("Build it without {}", self.name(id))
                        }
                        _ if ids.iter().all(|id| around.contains(id)) => format!(
                            "Build it without {}",
                            ids.iter().map(|&id| self.name(id)).collect::<Vec<_>>().join(", ")
                        ),
                        [id] => format!("Do not keep {}", self.name(id)),
                        _ => format!("Do not keep these {} tracks", ids.len()),
                    },
                }),
            })
            .collect();
        let mut blocked =
            json!({"from": place(b.between.0), "to": place(b.between.1), "fixes": fixes});
        if b.why.is_some() {
            blocked["around"] = json!(true);
        }
        blocked
    }
}

impl App {
    pub(crate) fn library(&self) -> anyhow::Result<Connection> {
        self.read()?.context("Scan and analyse your music first.")
    }

    /// How many tracks a recipe can use, and why others cannot be used.
    pub(crate) fn set_sources(&self, recipe: Recipe) -> anyhow::Result<Value> {
        let conn = self.library()?;
        let p = pool(&conn, &recipe, [])?;
        // Also where a curve is drawn or no length is given yet: a new curve starts from here.
        let plain = Options {
            length: recipe.options().map_or(Length::Tracks(20), |o| o.length),
            max_step: recipe.max_step,
            each: recipe.each,
            around: recipe.around.clone(),
            ..Options::default()
        };
        let bpm = rise(&p.usable, &plain);
        let seconds: f64 = p.usable.iter().map(|t| t.duration_s).sum();
        let out = |o: Out| p.out.get(&o).copied().unwrap_or(0);
        Ok(json!({
            "total": p.total,
            "usable": p.usable.len(),
            "untagged": out(Out::Untagged),
            "other_tag": out(Out::OtherTag),
            "left_out_tag": out(Out::LeftOutTag),
            "played": out(Out::Played),
            "no_bpm": p.no_bpm,
            "unsure": p.unsure,
            "removed": p.removed,
            "copies": p.copies,
            "bpm": [bpm.map(|b| b.0), bpm.map(|b| b.1)],
            "first": p.pinned(recipe.first),
            "last": p.pinned(recipe.last),
            "around": p.around(&conn, &recipe)?,
            "mean_seconds": seconds / p.usable.len().max(1) as f64,
        }))
    }

    /// Only reads, so it runs beside other work. A newer request ends the one before it.
    pub(crate) fn build_set(&self, recipe: Recipe) -> anyhow::Result<Value> {
        let own = self.searches.fetch_add(1, Ordering::SeqCst) + 1;
        let stop = || self.searches.load(Ordering::SeqCst) != own;
        let options = recipe.options()?;
        let conn = self.library()?;
        let p = pool(&conn, &recipe, [])?;
        ensure!(
            recipe.around.len() <= MOST_PICKED,
            "Pick at most {MOST_PICKED} tracks to build a set around."
        );
        for &id in &recipe.around {
            let why = p.trouble(id);
            if !why.is_empty() {
                let name = match p.tracks.get(&id) {
                    Some(t) => shown(t),
                    None => file_name(&conn, id)?.0,
                };
                anyhow::bail!("{name} cannot be in the set. {why}");
            }
        }
        ensure!(
            !p.usable.is_empty(),
            "{}",
            if p.removed > 0 {
                "You removed every track that fits. Allow them again, or choose more sources."
            } else if recipe.sources != Sources::default() && p.no_bpm + p.unsure == 0 {
                "No track fits these sources. Ask for fewer tags, or accept suggested tags first."
            } else if p.unsure > 0 {
                "No track here has a BPM and a sure key. Allow unsure keys, or set keys by hand in the Library."
            } else {
                "No track here has a BPM and a key. Analyse them in the Library first."
            }
        );
        for id in recipe.placed() {
            ensure!(
                p.usable.iter().any(|t| t.id == id),
                "{} cannot be kept: it is gone or has no BPM and key.",
                p.name(id)
            );
        }
        match build_even(&p.usable, &options, &stop) {
            Ok(set) => Ok(json!({
                "slots": p.slots(&set),
                "line": rise(&p.usable, &options),
                "left_out": p.no_bpm,
                "untrusted": p.unsure,
            })),
            Err(BuildError::Stopped) => Ok(json!({"superseded": true})),
            Err(e) => match relax(&p.usable, &options, &stop) {
                _ if stop() => Ok(json!({"superseded": true})),
                Some(b) => {
                    let why = match b.why {
                        Some(why) => p.why(why),
                        None if e == BuildError::Around => {
                            "The tracks you keep in their places leave no way through.".into()
                        }
                        None => lines(&e.to_string()),
                    };
                    Ok(json!({"blocked": p.blocked(&b, &recipe.around), "why": why}))
                }
                None => Err(anyhow::anyhow!(
                    "{e}. Use more tracks, a larger BPM step, or another BPM range."
                )),
            },
        }
    }

    /// The set in the order the user gave it, with bad steps marked.
    pub(crate) fn check_set(&self, a: SetArgs) -> anyhow::Result<Value> {
        ensure!(!a.ids.is_empty(), "Build a set first.");
        let p = pool(&self.library()?, &a.recipe, a.ids.iter().copied())?;
        let options = a.recipe.options()?;
        let set = check(&p.usable, &options, &a.ids)?;
        Ok(json!({"slots": p.slots(&set), "line": rise(&p.usable, &options)}))
    }

    /// Saves as a playlist. A list is overwritten only when the page names it, and one that is no
    /// saved set only when the user asked for that.
    pub(crate) fn save_set(&self, a: SaveArgs) -> anyhow::Result<Value> {
        ensure!(!a.ids.is_empty(), "Build a set first.");
        let _job = self.edit_job()?;
        let lib = self.job_library()?;
        let conn = lib.conn();
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        let recipe = a.recipe.unwrap_or_default();
        let tracks: HashMap<i64, Track> = analysis::load_tracks(&tx, None)?
            .into_iter()
            .map(|t| (t.id, t))
            .collect();
        let kept: HashSet<i64> = recipe.placed().collect();
        let options = recipe.options().unwrap_or_default();
        let mut parts = Vec::new();
        for id in &a.ids {
            let t = tracks
                .get(id)
                .context("A track of this set is gone. Build the set again.")?;
            parts.push(Part {
                file: *id,
                seconds: candidate(t).map_or(SECONDS, |c| played(&c, &options)),
                kept: kept.contains(id),
            });
        }
        let playlist = match a.id {
            Some(id) => {
                name_of(&tx, id)?;
                ensure!(
                    a.over || tags::load_recipe(&tx, id)?.is_some(),
                    "This set does not exist any more. Save it under a new name."
                );
                id
            }
            None => {
                check_name(&tx, &a.name, None)?;
                tx.execute("INSERT INTO playlists(name) VALUES (?1)", params![a.name])?;
                tx.last_insert_rowid()
            }
        };
        put(&tx, playlist, &a.ids)?;
        tags::save_recipe(&tx, playlist, &serde_json::to_string(&recipe)?, &parts)?;
        tx.commit()?;
        Ok(
            json!({"id": playlist, "name": name_of(conn, playlist)?, "warnings": write_lists(conn, &self.layout())?}),
        )
    }

    pub(crate) fn saved_sets(&self) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!([]));
        };
        let sets = tags::recipes(&conn)?;
        let rows: Vec<Value> = dj_organizer_dedupe::playlists::list(&conn)?
            .into_iter()
            .filter(|l| sets.contains(&l.id))
            .map(|l| json!({"id": l.id, "name": l.name, "tracks": l.tracks}))
            .collect();
        Ok(json!(rows))
    }

    /// A saved set with its recipe, as its playlist is now.
    pub(crate) fn open_set(&self, a: OpenArgs) -> anyhow::Result<Value> {
        let conn = self.library()?;
        let name = name_of(&conn, a.id)?;
        let saved = tags::load_recipe(&conn, a.id)?.context("This playlist is not a saved set.")?;
        let mut recipe: Recipe = serde_json::from_str(&saved)
            .context("this set was saved by a newer dj-organizer and cannot be read")?;
        let mut notes = Vec::new();

        let known: HashSet<i64> = tags::list(&conn)?.into_iter().map(|t| t.id).collect();
        let lists: HashSet<i64> = dj_organizer_dedupe::playlists::list(&conn)?
            .into_iter()
            .map(|l| l.id)
            .collect();
        let src = &mut recipe.sources;
        let mut lost = 0;
        for (list, there) in [
            (&mut src.tags, &known),
            (&mut src.not_tags, &known),
            (&mut src.playlists, &lists),
            (&mut src.played, &lists),
        ] {
            let before = list.len();
            list.retain(|id| there.contains(id));
            lost += before - list.len();
        }
        if lost > 0 {
            notes.push(format!(
                "{lost} of its tags or playlists are deleted. Check where the tracks come from before you change the others."
            ));
        }

        let all = ids(&conn, a.id)?;
        recipe.locks.clear();
        // One that was taken out of the playlist is not asked for any more.
        recipe.around.retain(|id| all.contains(id));
        let p = pool(&conn, &recipe, all.iter().copied())?;
        let there: HashSet<i64> = p.usable.iter().map(|t| t.id).collect();
        let left: Vec<i64> = all
            .iter()
            .copied()
            .filter(|id| there.contains(id))
            .collect();
        if left.len() < all.len() {
            notes.push(format!(
                "{} of its tracks are gone or have no BPM and key, and are not shown.",
                all.len() - left.len()
            ));
        }
        ensure!(
            !left.is_empty(),
            "No track of this set is left with a BPM and a key."
        );
        // The playlist may have been given one of them again since.
        recipe.removed.retain(|id| !left.contains(id));
        recipe.around.retain(|id| left.contains(id));
        let parts = tags::parts(&conn, a.id)?;
        recipe.locks = left
            .iter()
            .enumerate()
            .filter(|(_, id)| parts.get(id).is_some_and(|p| p.kept))
            .map(|(i, &id)| Lock {
                position: i + 1,
                id,
            })
            .collect();
        for end in [&mut recipe.first, &mut recipe.last] {
            *end = end.filter(|id| there.contains(id));
        }
        let options = recipe.options()?;
        let set = check(&p.usable, &options, &left)?;
        Ok(json!({
            "id": a.id,
            "name": name,
            "first": p.pinned(recipe.first),
            "last": p.pinned(recipe.last),
            "slots": p.slots(&set),
            "line": rise(&p.usable, &options),
            "recipe": recipe,
            "gone": all.len() - left.len(),
            "notes": notes,
        }))
    }
}
