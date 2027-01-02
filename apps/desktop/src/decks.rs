//! Two decks and the preview of a set's transitions. The page names tracks by their library id only.
//! Nothing here takes the `job` lock or keeps the library open while decoding.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::SeqCst},
    },
};

use anyhow::{Context, bail, ensure};
use dj_organizer_core::rusqlite::OptionalExtension;
use dj_organizer_player::{Command, Grid, LEVELS, PART, Track, TrackSource, decode};
use dj_organizer_scan::files::bytes_path;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    cues::{self, Of},
    desk::{Action, ChoicesArgs, Desk},
    lines, locked, read_only,
};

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
pub(crate) struct WaveArgs {
    deck: usize,
    serial: u64,
    /// A column is 4 to this power frames.
    level: u32,
    /// Counted in parts of `PART` columns.
    part: usize,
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
    /// The deck that plays track `from`: the mix goes on from there.
    on: Option<usize>,
    /// Seconds the set plays each track, and tracks with a time of their own.
    each: Option<f64>,
    #[serde(default)]
    times: HashMap<i64, f64>,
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
fn load(
    files: &Files,
    desk: &Desk,
    db: &Path,
    id: i64,
    stop: &AtomicBool,
) -> anyhow::Result<Track> {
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
    let stored = cues::stored(&conn, id);
    drop(conn);
    let (path, state, bpm, first) = row.context("This track is not in the library any more.")?;
    match state.as_str() {
        "present" => {}
        "quarantined" => {
            bail!("This file was moved aside as a copy. Play the track that was kept.")
        }
        _ => bail!("This file was not there at the last scan. Connect its drive and scan again."),
    }
    let bytes = path.clone();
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
    let on_deck = (0..2).any(|d| desk.player.on_deck(d).is_some_and(|(_, t)| t.id == id));
    // A correction may not be in the library yet.
    let used = locked(&desk.grids).loaded(db, id, &bytes, shift, grid, on_deck);
    let mut track = Track::new(id, sound.frames, sound.rate, used, sound.cut);
    let of = Of {
        db,
        path: &bytes,
        shift: shift / 1000.0,
    };
    track.marks = locked(&desk.cues).loaded(&of, &track, stored, used == grid);
    Ok(track)
}

struct Set {
    files: Arc<Files>,
    desk: Arc<Desk>,
    db: PathBuf,
    ids: Vec<i64>,
    each: Option<f64>,
    times: HashMap<i64, f64>,
}

impl TrackSource for Set {
    fn count(&self) -> usize {
        self.ids.len()
    }
    fn load(&mut self, i: usize, stop: &AtomicBool) -> Result<Arc<Track>, String> {
        let id = self.ids[i];
        let mut track = load(&self.files, &self.desk, &self.db, id, stop)
            .map_err(|e| lines(&format!("{e:#}")))?;
        let wish = self.times.get(&id).copied().or(self.each);
        track.marks.wish = wish.filter(|s| s.is_finite() && *s > 0.0);
        Ok(Arc::new(track))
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
        self.save_grids(true);
        let track = load(
            &self.files,
            &self.desk,
            &self.layout().database(),
            a.id,
            &self.files.moving,
        )?;
        // Something else was asked for while this one was decoding.
        if self.files.asked[d].load(SeqCst) == ticket {
            self.player.load(d, &Arc::new(track)).map_err(said)?;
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
            "rate": track.rate,
            "frames": track.frames.len(),
            "wave": track.wave,
        }))
    }

    pub(crate) fn deck(&self, a: DeckArgs) -> anyhow::Result<Value> {
        let d = deck(a.deck)?;
        self.desk.act(d, &a.action, true)?;
        Ok(self.player_view())
    }

    /// A part of the waveform, 7 bytes a column as hexadecimal text: both ends as 16 bits with the low
    /// byte first, then the low, mid and high band.
    pub(crate) fn deck_wave(&self, a: WaveArgs) -> anyhow::Result<Value> {
        let (serial, track) = self
            .player
            .on_deck(deck(a.deck)?)
            .context("Load a track on this deck first.")?;
        ensure!(serial == a.serial, "There is another track on this deck.");
        ensure!(a.level < LEVELS, "There is no such zoom.");
        let columns = track.columns(a.level, a.part.saturating_mul(PART), PART);
        let mut text = String::with_capacity(columns.len() * 14);
        for b in columns.iter().flat_map(|c| c.bytes()) {
            const DIGITS: &[u8; 16] = b"0123456789abcdef";
            text.push(char::from(DIGITS[usize::from(b >> 4)]));
            text.push(char::from(DIGITS[usize::from(b & 15)]));
        }
        Ok(json!(text))
    }

    pub(crate) fn mixer_choices(&self, a: ChoicesArgs) -> anyhow::Result<Value> {
        let choices = self.desk.choose(&a)?;
        let mut answer = json!(choices);
        // For the drawing of the curve.
        answer["moves"] = json!(choices.style().moves(choices.beats));
        Ok(answer)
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
        let decks = [0, 1].map(|i| {
            let d = &v.decks[i];
            let on = self.player.on_deck(i).map(|(_, t)| t.id);
            let (changed, saved) = match on {
                Some(id) => locked(&self.desk.grids).state(id),
                None => (false, true),
            };
            let cues = on.map_or(0, |id| locked(&self.desk.cues).revision(id));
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
                "heard": d.heard,
                "bpm": d.grid.map(|g| g.bpm),
                "first_beat": d.grid.map(|g| g.first()),
                "loop": d.looped.map(|l| json!({
                    "start": l.start, "end": l.end, "beats": l.beats, "on": l.on,
                })),
                "loop_in": d.loop_in,
                "click": d.click,
                "grid_changed": changed,
                "grid_saved": saved,
                "taps": self.desk.tapped(i),
                "cues": cues,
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
                "seconds": m.seconds,
                "note": m.note,
                "used": m.used,
                "phase": m.phase,
                "skipped": m.skipped.iter()
                    .map(|(i, why)| json!({"place": i + 1, "why": why})).collect::<Vec<_>>(),
            })
        });
        json!({
            "decks": decks,
            "crossfader": v.crossfader,
            "master": v.master,
            "mix": mix,
            "midi": self.midi_short(),
            "problem": v.problem.or_else(|| self.desk.take_said()),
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
        self.save_grids(true);
        let set = Set {
            files: self.files.clone(),
            desk: self.desk.clone(),
            db: self.layout().database(),
            ids: a.ids,
            each: a.each,
            times: a.times,
        };
        match a.on {
            Some(d) => self.player.take_over(Box::new(set), a.from, deck(d)?),
            None => self.player.start_mix(Box::new(set), a.from, a.whole),
        }
        .map_err(said)?;
        Ok(self.player_view())
    }

    pub(crate) fn mix_leave(&self) -> Value {
        self.player.leave_mix();
        self.player_view()
    }

    pub(crate) fn mix_step(&self, a: StepArgs) -> anyhow::Result<Value> {
        self.player.step_mix(a.by).map_err(said)?;
        Ok(self.player_view())
    }
}
