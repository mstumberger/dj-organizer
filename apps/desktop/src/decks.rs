//! Two decks and the preview of a set's transitions. The page names tracks by their library id only.
//! Nothing here takes the `job` lock or keeps the library open while decoding.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
};

use anyhow::{Context, bail, ensure};
use dj_organizer_core::rusqlite::OptionalExtension;
use dj_organizer_player::{Command, Grid, Track, TrackSource, decode};
use dj_organizer_scan::files::bytes_path;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, lines, locked, read_only};

const MOVING: &str = "Files are being moved or a drive is being freed. Wait for it to end.";
/// More than any night needs.
const MOST_TRACKS: usize = 1000;

/// Music files are read one at a time, and never while files are being moved.
#[derive(Default)]
pub(crate) struct Files {
    reading: Mutex<()>,
    /// Also ends a decode that is under way.
    moving: AtomicBool,
    /// The last load asked for, per deck.
    asked: [AtomicU64; 2],
}

/// While this lives no music file is open for playing.
pub(crate) struct Quiet<'a>(&'a Files);

impl Drop for Quiet<'_> {
    fn drop(&mut self) {
        self.0.moving.store(false, SeqCst);
    }
}

#[derive(Deserialize)]
pub(crate) struct LoadArgs {
    deck: usize,
    id: i64,
}

#[derive(Deserialize)]
pub(crate) struct InfoArgs {
    deck: usize,
}

#[derive(Deserialize)]
pub(crate) struct DeckArgs {
    deck: usize,
    #[serde(flatten)]
    action: Action,
}

#[derive(Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
enum Action {
    Play,
    Pause,
    Cue,
    Sync(bool),
    KeyLock(bool),
    /// Seconds.
    Seek(f64),
    /// Beats.
    Jump(f64),
    /// Percent; 0 is the original.
    Tempo(f64),
    Gain(f32),
    Low(f32),
    Mid(f32),
    High(f32),
}

#[derive(Deserialize)]
pub(crate) struct MixerArgs {
    crossfader: Option<f32>,
    master: Option<f32>,
}

#[derive(Deserialize)]
pub(crate) struct MixArgs {
    /// The tracks in their order.
    ids: Vec<i64>,
    /// Place of the first outgoing track, from 0.
    #[serde(default)]
    from: usize,
    /// Play the tracks in full, not only around the transitions.
    #[serde(default)]
    whole: bool,
}

#[derive(Deserialize)]
pub(crate) struct StepArgs {
    by: i32,
}

fn said(why: String) -> anyhow::Error {
    anyhow::anyhow!(why)
}

fn deck(d: usize) -> anyhow::Result<usize> {
    ensure!(d < 2, "There is no such deck.");
    Ok(d)
}

/// Decodes one track of the library. The file is closed again when this returns.
fn load(files: &Files, db: &Path, id: i64, stop: &AtomicBool) -> anyhow::Result<Arc<Track>> {
    let _reading = locked(&files.reading);
    ensure!(!files.moving.load(SeqCst), MOVING);
    let conn = read_only(db)?.context("There is no library yet.")?;
    let row = conn
        .query_row(
            "SELECT f.path, f.state, a.bpm, a.first_beat_ms
             FROM files f LEFT JOIN analysis a ON a.file_id = f.id WHERE f.id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                ))
            },
        )
        .optional()?;
    drop(conn);
    let (path, state, bpm, first) = row.context("This track is not in the library any more.")?;
    match state.as_str() {
        "present" => {}
        "quarantined" => {
            bail!("This file was moved aside as a copy. Play the track that was kept.")
        }
        _ => bail!("This file was not there at the last scan. Connect its drive and scan again."),
    }
    let path: PathBuf = bytes_path(path);
    let sound = match decode(&path, stop) {
        Ok(s) => s,
        Err(_) if files.moving.load(SeqCst) => bail!(MOVING),
        Err(why) => bail!("This track cannot be played: {why}"),
    };
    // The library's grid is on rekordbox's time line, which starts at the LAME frame.
    let shift = dj_organizer_analysis::info_frame_ms(&path);
    let grid = bpm
        .zip(first)
        .and_then(|(bpm, first)| Grid::new(bpm, (first - shift) / 1000.0));
    Ok(Arc::new(Track::new(
        id,
        sound.frames,
        sound.rate,
        grid,
        sound.cut,
    )))
}

struct Set {
    files: Arc<Files>,
    db: PathBuf,
    ids: Vec<i64>,
}

impl TrackSource for Set {
    fn count(&self) -> usize {
        self.ids.len()
    }
    fn load(&mut self, i: usize, stop: &AtomicBool) -> Result<Arc<Track>, String> {
        load(&self.files, &self.db, self.ids[i], stop).map_err(|e| lines(&format!("{e:#}")))
    }
}

impl App {
    /// Stops all playing and waits until no music file is open.
    pub(crate) fn quiet(&self) -> Quiet<'_> {
        self.files.moving.store(true, SeqCst);
        self.player.stop();
        drop(locked(&self.files.reading));
        Quiet(&self.files)
    }

    pub(crate) fn deck_load(&self, a: LoadArgs) -> anyhow::Result<Value> {
        let d = deck(a.deck)?;
        let ticket = self.files.asked[d].fetch_add(1, SeqCst) + 1;
        let track = load(
            &self.files,
            &self.layout().database(),
            a.id,
            &self.files.moving,
        )?;
        // Something else was asked for while this one was decoding.
        if self.files.asked[d].load(SeqCst) == ticket {
            self.player.load(d, &track).map_err(said)?;
        }
        Ok(self.player_view())
    }

    /// What does not change while a track is on a deck.
    pub(crate) fn deck_info(&self, a: InfoArgs) -> anyhow::Result<Value> {
        let Some((serial, track)) = self.player.on_deck(deck(a.deck)?) else {
            return Ok(Value::Null);
        };
        let row = match self.read()? {
            Some(conn) => crate::library::rows(&conn)?
                .into_iter()
                .find(|r| r.id == track.id),
            None => None,
        };
        Ok(json!({
            "serial": serial,
            "track": row,
            "bpm": track.grid.map(|g| g.bpm),
            "first_beat": track.grid.map(|g| g.first()),
            "seconds": track.seconds(),
            "cut": track.cut,
            "bytes": track.bytes(),
            "wave": track.wave,
        }))
    }

    pub(crate) fn deck(&self, a: DeckArgs) -> anyhow::Result<Value> {
        let d = deck(a.deck)?;
        let track = |d| self.player.on_deck(d).map(|(_, t)| t);
        let own = track(d).context("Load a track on this deck first.")?;
        const NO_GRID: &str =
            "has no beat grid. Analyse it, or set its BPM and first beat in the Library.";
        let command = match a.action {
            Action::Play => Command::Play(d),
            Action::Pause => Command::Pause(d),
            Action::Cue => Command::Cue(d),
            Action::Sync(on) => {
                if on {
                    let other = track(1 - d).context("Load a track on the other deck first.")?;
                    ensure!(own.grid.is_some(), "This track {NO_GRID}");
                    ensure!(
                        other.grid.is_some(),
                        "The track on the other deck {NO_GRID}"
                    );
                }
                Command::Sync(d, on)
            }
            Action::KeyLock(on) => Command::KeyLock(d, on),
            Action::Seek(s) => Command::Seek(d, s),
            Action::Jump(beats) => {
                ensure!(own.grid.is_some(), "This track {NO_GRID}");
                Command::Jump(d, beats)
            }
            Action::Tempo(percent) => Command::Tempo(d, 1.0 + percent / 100.0),
            Action::Gain(g) => Command::Gain(d, g),
            Action::Low(g) => Command::Eq(d, 0, g),
            Action::Mid(g) => Command::Eq(d, 1, g),
            Action::High(g) => Command::Eq(d, 2, g),
        };
        self.player.send(command).map_err(said)?;
        Ok(self.player_view())
    }

    pub(crate) fn mixer(&self, a: MixerArgs) -> anyhow::Result<Value> {
        if let Some(x) = a.crossfader {
            self.player.send(Command::Crossfade(x)).map_err(said)?;
        }
        if let Some(g) = a.master {
            self.player.send(Command::Master(g)).map_err(said)?;
        }
        Ok(self.player_view())
    }

    pub(crate) fn player_view(&self) -> Value {
        let v = self.player.view();
        let decks = v.decks.map(|d| {
            json!({
                "serial": d.serial,
                "seconds": d.seconds,
                "tempo": d.tempo,
                "playing": d.playing,
                "synced": d.synced,
                "key_lock": d.key_lock,
                "gain": d.gain,
                "eq": d.eq,
                "level": d.level,
            })
        });
        let mix = v.mix.map(|m| {
            json!({
                "running": m.running,
                "loading": m.loading,
                "from": m.from,
                "to": m.to,
                "total": m.total,
                "whole": m.whole,
                "beats": m.beats,
                "note": m.note,
                "phase": m.phase,
                "skipped": m.skipped.iter()
                    .map(|(i, why)| json!({"place": i + 1, "why": why})).collect::<Vec<_>>(),
            })
        });
        json!({
            "decks": decks,
            "crossfader": v.crossfader,
            "mix": mix,
            "problem": v.problem,
        })
    }

    pub(crate) fn player_stop(&self) -> Value {
        for asked in &self.files.asked {
            asked.fetch_add(1, SeqCst);
        }
        self.player.stop();
        self.player_view()
    }

    pub(crate) fn mix_start(&self, a: MixArgs) -> anyhow::Result<Value> {
        ensure!(
            a.ids.len() <= MOST_TRACKS,
            "That list is too long for a preview."
        );
        ensure!(!self.files.moving.load(SeqCst), MOVING);
        for asked in &self.files.asked {
            asked.fetch_add(1, SeqCst);
        }
        let set = Set {
            files: self.files.clone(),
            db: self.layout().database(),
            ids: a.ids,
        };
        self.player
            .start_mix(Box::new(set), a.from, a.whole)
            .map_err(said)?;
        Ok(self.player_view())
    }

    pub(crate) fn mix_step(&self, a: StepArgs) -> anyhow::Result<Value> {
        self.player.step_mix(a.by).map_err(said)?;
        Ok(self.player_view())
    }
}
