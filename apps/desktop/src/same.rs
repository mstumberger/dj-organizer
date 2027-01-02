//! Which rows of the library are the same track: exactly the same audio, or the same artist and title
//! and as long.

use std::collections::{HashMap, HashSet};

use dj_organizer_analysis::{self as analysis, Track};
use dj_organizer_core::rusqlite::Connection;
use dj_organizer_scan::copies;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Progress, Report};

/// Two files of one track differ by a trimmed end; another version differs by more.
const SECONDS: f64 = 1.5;

#[derive(Deserialize)]
pub(crate) struct EachArgs {
    ids: Vec<i64>,
    /// What is there already.
    #[serde(default)]
    there: Vec<i64>,
}

/// Files that are the same track have the same number.
pub(crate) struct Same(HashMap<i64, i64>);

impl Same {
    pub fn read(conn: &Connection) -> anyhow::Result<Self> {
        Self::of(conn, &analysis::load_tracks(conn, None)?)
    }

    pub fn of(conn: &Connection, tracks: &[Track]) -> anyhow::Result<Self> {
        let mut same = Self(tracks.iter().map(|t| (t.id, t.id)).collect());
        let mut first: HashMap<Vec<u8>, i64> = HashMap::new();
        for (id, mark) in copies::marks(conn)? {
            let one = *first.entry(mark).or_insert(id);
            same.join(one, id);
        }
        let mut named: HashMap<String, Vec<(f64, i64)>> = HashMap::new();
        for t in tracks {
            let name = t.shown();
            if let Some((name, long)) = name_of(&name.artist, &name.title).zip(t.duration_s) {
                named.entry(name).or_default().push((long, t.id));
            }
        }
        for mut all in named.into_values() {
            all.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut one = all[0];
            for next in all {
                if next.0 - one.0 > SECONDS {
                    one = next;
                }
                same.join(one.1, next.1);
            }
        }
        // Every file names the end of its chain.
        let ids: Vec<i64> = same.0.keys().copied().collect();
        for id in ids {
            let end = same.track(id);
            same.0.insert(id, end);
        }
        Ok(same)
    }

    fn join(&mut self, a: i64, b: i64) {
        let (a, b) = (self.track(a), self.track(b));
        self.0.insert(a.max(b), a.min(b));
    }

    /// The number of the track this file is.
    pub fn track(&self, mut id: i64) -> i64 {
        while let Some(&up) = self.0.get(&id)
            && up != id
        {
            id = up;
        }
        id
    }
}

/// Artist and title without case, signs, and the "8A - " or "06 " some programs put in front. None when
/// it does not say which track it is.
fn name_of(artist: &str, title: &str) -> Option<String> {
    let whole = format!("{artist} - {title}");
    let mut parts: Vec<String> = whole
        .split(" - ")
        .map(|p| {
            without_number(p)
                .chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        })
        .filter(|p: &String| !p.is_empty())
        .collect();
    parts.dedup();
    let known = |p: &String| !p.starts_with("unknown") && !p.starts_with("untitled");
    (parts.len() > 1 && parts.iter().all(known)).then(|| parts.join("|"))
}

fn without_number(part: &str) -> &str {
    let part = part.trim_start_matches(|c: char| !c.is_alphanumeric());
    let rest = part.trim_start_matches(|c: char| c.is_ascii_digit());
    let digits = part.len() - rest.len();
    let ends = |s: &str| !s.starts_with(char::is_alphanumeric);
    match rest.strip_prefix(['A', 'B', 'a', 'b']) {
        Some(after) if (1..=2).contains(&digits) && ends(after) => after,
        _ if digits == 2 && ends(rest) => rest,
        _ => part,
    }
}

impl App {
    /// Reads what tells exact copies apart, for the files where it is still missing.
    pub(crate) fn find_copies(&self, report: &mut Report) -> anyhow::Result<Value> {
        let _job = self.scan_job()?;
        let lib = self.job_library()?;
        copies::mark(
            lib.conn(),
            None,
            &|| self.cancelled(),
            &|| self.let_edits_first(),
            &mut |done, total| report(looking(done, total)),
        )?;
        Ok(json!({"cancelled": self.cancelled()}))
    }

    /// The tracks `ids` without those that are there already, or twice, as this file or as a copy.
    pub(crate) fn one_of_each(&self, a: EachArgs) -> anyhow::Result<Value> {
        let same = Same::read(&self.library()?)?;
        let mut seen: HashSet<i64> = a.there.iter().map(|id| same.track(*id)).collect();
        let ids: Vec<i64> = a
            .ids
            .into_iter()
            .filter(|id| seen.insert(same.track(*id)))
            .collect();
        Ok(json!(ids))
    }
}

pub(crate) fn looking(done: usize, total: usize) -> Progress {
    Progress {
        step: "Looking for copies".into(),
        done,
        total,
        ..Progress::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_in_front_say_nothing_about_the_track() {
        let name = |a, t| name_of(a, t).unwrap();
        let evil = name("Lenzy vs. Tronic", "We Are Evil");
        assert_eq!(name("06 Lenzy vs. Tronic", "We Are Evil"), evil);
        assert_eq!(name("3A - 06 Lenzy vs Tronic", "We are evil"), evil);
        assert_eq!(
            name("8A", "8A - Lexis - Mental Abuse"),
            name("Lexis", "Mental Abuse")
        );
        assert_ne!(
            name("Lexis", "Mental Abuse (Remix)"),
            name("Lexis", "Mental Abuse")
        );
        assert_eq!(name("808 State", "Cubik"), "808state|cubik");
        assert_eq!(name_of("", "Walls"), None);
        assert_eq!(name_of("Unknown Artist", "Walls"), None);
    }

    #[test]
    fn a_copy_goes_into_no_list_twice_and_is_hidden() {
        use dj_organizer_core::rusqlite::params;
        let f = crate::tests::Fixture::new();
        f.ok("scan", json!({"folders": [f.path("DJ")]}));
        let lib = dj_organizer_core::Library::open(&f.app.layout().database()).unwrap();
        for (id, artist, title, long) in [
            (901, "Lenzy", "Evil", 300_000),
            (902, "06 LENZY", "Evil", 300_900),
            (903, "Lenzy", "Evil", 360_000),
            (904, "Lenzy", "Good", 300_000),
        ] {
            lib.conn()
                .execute(
                    "INSERT INTO files(id, path, size, mtime_ns, duration_ms, artist, title) VALUES (?1, ?2, 1, 1, ?3, ?4, ?5)",
                    params![id, format!("/nowhere/{id}.mp3").into_bytes(), long, artist, title],
                )
                .unwrap();
            lib.conn()
                .execute(
                    "INSERT INTO analysis(file_id, bpm, key, key_source, key_confidence, energy, engine) VALUES (?1, 150, '8A', 'detected', 0.9, 0.5, ?2)",
                    params![id, dj_organizer_analysis::ENGINE],
                )
                .unwrap();
        }
        let first = f.ok(
            "add_to_playlist",
            json!({"name": "NY", "ids": [901, 902, 903]}),
        );
        assert_eq!((&first["added"], &first["already"]), (&json!(2), &json!(1)));
        let more = f.ok(
            "add_to_playlist",
            json!({"id": first["id"], "ids": [902, 904]}),
        );
        assert_eq!((&more["added"], &more["already"]), (&json!(1), &json!(1)));
        let shown =
            |once| f.ok("tracks", json!({"search": "nowhere", "once": once}))["total"].clone();
        assert_eq!((shown(false), shown(true)), (json!(4), json!(3)));
        assert_eq!(
            f.ok("one_of_each", json!({"ids": [902, 904], "there": [901]})),
            json!([904])
        );
        let seen = f.ok("set_sources", json!({}));
        assert_eq!((&seen["usable"], &seen["copies"]), (&json!(3), &json!(1)));
        let found = f.ok(
            "set_search",
            json!({"ids": [901], "place": "any", "search": "06 lenzy"}),
        );
        assert_eq!(found["rows"][0]["usable"], false);
    }
}
