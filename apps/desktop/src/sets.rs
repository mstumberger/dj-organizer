//! The rising set builder.

use std::collections::BTreeMap;

use anyhow::{Context, bail, ensure};
use dj_organizer_analysis::{self as analysis, Track};
use dj_organizer_core::rusqlite::params;
use dj_organizer_setbuild::{Length, Options, Track as Candidate, build};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App, Stop, lines,
    playlists::{check_name, name_of, put, write},
};

/// Length of a track that has none in its tags.
const SECONDS: f64 = 300.0;

#[derive(Deserialize)]
pub(crate) struct Lock {
    position: usize,
    id: i64,
}

#[derive(Deserialize)]
pub(crate) struct BuildArgs {
    /// Take tracks from this playlist; the whole library without.
    from: Option<i64>,
    tracks: Option<usize>,
    minutes: Option<f64>,
    start_bpm: Option<f64>,
    end_bpm: Option<f64>,
    max_step: Option<f64>,
    first: Option<i64>,
    last: Option<i64>,
    #[serde(default)]
    locks: Vec<Lock>,
    /// Tracks the user swapped out.
    #[serde(default)]
    exclude: Vec<i64>,
    /// Leave out tracks whose key the analysis is not sure of.
    #[serde(default)]
    trusted_keys: bool,
    #[serde(default = "yes")]
    master_tempo: bool,
    #[serde(default)]
    seed: u32,
}

fn yes() -> bool {
    true
}

#[derive(Deserialize)]
pub(crate) struct SaveArgs {
    name: String,
    ids: Vec<i64>,
}

impl App {
    pub(crate) fn build_set(&self, a: BuildArgs) -> anyhow::Result<Value> {
        let _job = self.job("Building the set", Stop::No)?;
        let conn = self.read()?.context("Scan and analyse your music first.")?;
        let playlist = a.from.map(|id| name_of(&conn, id)).transpose()?;
        let mut tracks = analysis::load_tracks(&conn, playlist.as_deref())?;
        let all = tracks.len();
        if a.trusted_keys {
            tracks.retain(Track::trusted_key);
        }
        let untrusted = all - tracks.len();
        let pool: Vec<Candidate> = tracks
            .iter()
            .filter(|t| !a.exclude.contains(&t.id))
            .filter_map(|t| {
                Some(Candidate {
                    id: t.id,
                    artist: t.artist.clone(),
                    bpm: t.bpm?,
                    key: t.key?,
                    energy: t.energy.unwrap_or(0.0),
                    duration_s: t.duration_s.unwrap_or(SECONDS),
                })
            })
            .collect();
        let left_out = tracks
            .iter()
            .filter(|t| t.bpm.is_none() || t.key.is_none())
            .count();
        ensure!(
            !pool.is_empty(),
            "{}",
            if a.trusted_keys {
                "No track here has a BPM and a sure key. Allow unsure keys, or set keys by hand in the Library."
            } else {
                "No track here has a BPM and a key. Analyse them in the Library first."
            }
        );
        let length = match (a.tracks, a.minutes) {
            (Some(n), _) => Length::Tracks(n),
            (None, Some(m)) => Length::Minutes(m),
            (None, None) => bail!("Say how long the set should be."),
        };
        let mut locks = BTreeMap::new();
        for lock in &a.locks {
            ensure!(
                locks.insert(lock.position, lock.id).is_none(),
                "position {} is locked twice",
                lock.position
            );
        }
        let options = Options {
            length,
            start_bpm: a.start_bpm,
            end_bpm: a.end_bpm,
            max_step: a.max_step.unwrap_or(3.0),
            first: a.first,
            last: a.last,
            locks,
            master_tempo: a.master_tempo,
            seed: a.seed.into(),
        };
        let set = build(&pool, &options).map_err(|e| {
            anyhow::anyhow!("{e}. Add more tracks, widen the BPM range, or remove a lock.")
        })?;
        let rows = crate::library::rows(&conn)?;
        let slots: Vec<Value> = set
            .iter()
            .filter_map(|slot| {
                let row = rows.iter().find(|r| r.id == slot.id)?;
                Some(json!({
                    "id": slot.id,
                    "artist": row.artist,
                    "title": row.title,
                    "file": row.file,
                    "seconds": row.seconds,
                    "review": row.review,
                    "bpm": slot.bpm,
                    "key": slot.key.to_string(),
                    "key_source": row.key_source,
                    "guess": row.guess,
                    "energy": slot.energy,
                    "reason": lines(&slot.reason),
                }))
            })
            .collect();
        Ok(json!({"slots": slots, "left_out": left_out, "untrusted": untrusted}))
    }

    /// Saves as a new playlist; an existing one is never overwritten.
    pub(crate) fn save_set(&self, a: SaveArgs) -> anyhow::Result<Value> {
        ensure!(!a.ids.is_empty(), "Build a set first.");
        let _job = self.job("Saving", Stop::No)?;
        let s = self.session()?;
        let tx = s.lib.conn().unchecked_transaction()?;
        check_name(&tx, &a.name, None)?;
        for id in &a.ids {
            let present: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM files WHERE id = ?1 AND state = 'present')",
                params![id],
                |r| r.get(0),
            )?;
            ensure!(present, "A track of this set is gone. Build the set again.");
        }
        tx.execute("INSERT INTO playlists(name) VALUES (?1)", [&a.name])?;
        put(&tx, tx.last_insert_rowid(), &a.ids)?;
        tx.commit()?;
        Ok(json!({"warnings": write(&s)?}))
    }
}
