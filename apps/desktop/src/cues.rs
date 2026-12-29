//! The cue points of the tracks that were loaded, until the library has their changes. The library counts
//! time from rekordbox's line, the decks from the first decoded sound: `shift` is between them.

use std::{
    collections::HashMap,
    ffi::OsString,
    os::unix::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use dj_organizer_analysis::{
    cues::{self, Cues, SLOTS},
    prepare,
};
use dj_organizer_core::{
    rusqlite::{self, Connection, OptionalExtension, Transaction, TransactionBehavior, params},
    structure::{Mark, Structure},
};
use dj_organizer_player::{
    Command, Grid, Track,
    plan::{Marks, Spot},
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    desk::{Action, Desk},
    lines, locked,
};

/// So long after the last change it is saved, and after a try that failed.
const REST: Duration = Duration::from_secs(1);
const AGAIN: Duration = Duration::from_secs(5);
/// Lengths of a loop at a cue, in beats.
const LOOPS: [f64; 5] = [1.0, 4.0, 8.0, 16.0, 32.0];

#[derive(Clone)]
struct Known {
    db: PathBuf,
    /// The file, because another library could use the same id.
    path: Vec<u8>,
    shift: f64,
    parts: Structure,
    cues: Cues,
    /// Another number after every change, for the page.
    revision: u64,
    /// Since when the library lacks something.
    due: Option<Instant>,
    /// The parts were worked out for a corrected grid: the library gets them too.
    new_parts: bool,
}

/// What the library has for a track.
pub(crate) type Stored = (Cues, Option<Structure>);

pub(crate) struct CueBook {
    known: HashMap<i64, Known>,
    revision: u64,
    /// Holds what the library could not take before the program ended.
    file: PathBuf,
    /// The file was not looked at yet.
    fresh: bool,
}

pub(crate) fn stored(conn: &Connection, id: i64) -> Stored {
    // A track plays without its cues too.
    (
        cues::load(conn, id).unwrap_or_default(),
        cues::load_structure(conn, id).unwrap_or_default(),
    )
}

/// The track a mark belongs to.
pub(crate) struct Of<'a> {
    pub db: &'a Path,
    pub path: &'a [u8],
    /// Seconds.
    pub shift: f64,
}

fn parts_of(track: &Track, grid: Option<Grid>, shift: f64) -> Structure {
    grid.map(|g| track.structure(g).later(shift))
        .unwrap_or_default()
}

impl CueBook {
    pub fn new(file: PathBuf) -> Self {
        Self {
            known: HashMap::new(),
            revision: 0,
            file,
            fresh: true,
        }
    }

    /// The program ends: the same tables as in the library, in a file of their own.
    fn keep(&self) -> rusqlite::Result<()> {
        let left = || self.known.iter().filter(|(_, k)| k.due.is_some());
        if left().next().is_none() {
            return Ok(());
        }
        let conn = Connection::open(&self.file)?;
        // There are no tracks in it to belong to.
        conn.pragma_update(None, "foreign_keys", false)?;
        prepare(&conn)?;
        let sql = "CREATE TABLE IF NOT EXISTS kept (id INTEGER PRIMARY KEY, db BLOB, path BLOB)";
        conn.execute(sql, [])?;
        for (id, k) in left() {
            cues::store(&conn, *id, &k.cues)?;
            conn.execute(
                "INSERT OR REPLACE INTO kept VALUES (?1, ?2, ?3)",
                params![id, k.db.as_os_str().as_bytes(), k.path],
            )?;
        }
        Ok(())
    }

    /// Those of the last run, as if they had just been changed.
    fn take_kept(&mut self) -> rusqlite::Result<()> {
        if !std::mem::take(&mut self.fresh) || !self.file.exists() {
            return Ok(());
        }
        let conn = Connection::open(&self.file)?;
        let kept: Vec<(i64, Vec<u8>, Vec<u8>)> = conn
            .prepare("SELECT id, db, path FROM kept")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        for (id, db, path) in kept {
            let known = Known {
                db: PathBuf::from(OsString::from_vec(db)),
                path,
                shift: 0.0,
                parts: Structure::default(),
                cues: cues::load(&conn, id)?,
                revision: 0,
                due: Some(Instant::now()),
                new_parts: false,
            };
            self.known.entry(id).or_insert(known);
        }
        Ok(())
    }

    /// A track was decoded: what a mix needs to know of it. `as_stored`: its grid is the library's.
    pub fn loaded(&mut self, of: &Of, track: &Track, stored: Stored, as_stored: bool) -> Marks {
        self.revision += 1;
        let revision = self.revision;
        let waits = |k: &&mut Known| k.db == of.db && k.due.is_some();
        let known = if let Some(known) = self.known.get_mut(&track.id).filter(waits) {
            known.shift = of.shift;
            if known.parts == Structure::default() {
                known.parts = parts_of(track, track.grid, of.shift);
            }
            known
        } else {
            let (mut cues, parts) = stored;
            let parts = parts.filter(|_| as_stored).unwrap_or_else(|| {
                let parts = parts_of(track, track.grid, of.shift);
                cues.refresh(&parts.points);
                parts
            });
            let known = Known {
                db: of.db.to_owned(),
                path: of.path.to_owned(),
                shift: of.shift,
                parts,
                cues,
                revision,
                due: None,
                new_parts: false,
            };
            self.known.insert(track.id, known);
            &self.known[&track.id]
        };
        let spot = |mark| {
            known.cues.mix(mark).map(|c| Spot {
                at: c.at - known.shift,
                own: c.manual,
            })
        };
        Marks {
            mix_in: spot(Mark::MixIn),
            mix_out: spot(Mark::MixOut),
            parts: known.parts.clone().later(-known.shift),
            wish: None,
        }
    }

    pub fn revision(&self, id: i64) -> u64 {
        self.known.get(&id).map_or(0, |k| k.revision)
    }

    /// Gives what `change` gives. The library gets the cues in a moment.
    fn change<T>(&mut self, id: i64, change: impl FnOnce(&mut Known) -> T) -> anyhow::Result<T> {
        self.revision += 1;
        let k = self
            .known
            .get_mut(&id)
            .context("Load this track again first.")?;
        let done = change(k);
        k.revision = self.revision;
        k.due = Some(Instant::now() + REST);
        Ok(done)
    }

    /// The grid was corrected: the automatic cues go with it, the user's stay.
    pub fn grid_moved(&mut self, track: &Track, grid: Option<Grid>) {
        // A track that is not known has no cues to move.
        let _ = self.change(track.id, |k| {
            k.parts = parts_of(track, grid, k.shift);
            k.cues.refresh(&k.parts.points);
            k.new_parts = true;
        });
    }

    /// The library has something new for a track.
    pub fn renewed(&mut self, db: &Path, id: i64, (cues, parts): Stored) {
        self.revision += 1;
        let Some(k) = self.known.get_mut(&id).filter(|k| k.db == db) else {
            return;
        };
        // Corrected on a deck meanwhile: that counts, and is about to be saved.
        if k.new_parts {
            return;
        }
        k.parts = parts.unwrap_or_default();
        if k.due.is_some() {
            k.cues.refresh(&k.parts.points);
        } else {
            k.cues = cues;
        }
        k.revision = self.revision;
    }

    pub fn view(&self, id: i64) -> Value {
        let Some(k) = self.known.get(&id) else {
            return Value::Null;
        };
        let at = |t: f64| (t - k.shift).max(0.0);
        let cues = k.cues.list().iter().map(|c| {
            json!({
                "slot": c.slot,
                "kind": c.kind.map(Mark::as_str),
                "at": at(c.at),
                "name": c.name,
                "color": c.color,
                "manual": c.manual,
                "sure": c.sure,
            })
        });
        let sections = k
            .parts
            .sections
            .iter()
            .map(|s| json!({"part": s.part.as_str(), "start": at(s.start), "end": at(s.end)}));
        json!({
            "revision": k.revision,
            "cues": cues.collect::<Vec<_>>(),
            "sections": sections.collect::<Vec<_>>(),
            "note": k.parts.note,
        })
    }
}

#[derive(Deserialize)]
pub(crate) struct CuesArgs {
    deck: usize,
}

impl Desk {
    /// A cue of the track on deck `d`.
    pub fn cue(&self, d: usize, action: &Action, wait: bool) -> anyhow::Result<()> {
        let (_, track) = self
            .player
            .on_deck(d)
            .context("Load a track on this deck first.")?;
        let id = track.id;
        let slot = match action {
            Action::Pad(slot)
            | Action::PadSet(slot)
            | Action::PadDelete(slot)
            | Action::PadLoop { slot, .. }
            | Action::PadName { slot, .. }
            | Action::PadColor { slot, .. }
            | Action::PadKind { slot, .. } => *slot,
            _ => 0,
        };
        ensure!(slot < SLOTS, "There are eight cues, A to H.");
        let mut book = locked(&self.cues);
        let there = book.known.get(&id).and_then(|k| {
            let cue = k.cues.get(slot)?;
            Some((cue.at - k.shift).max(0.0))
        });
        let here = || {
            let view = &self.player.decks()[d];
            // In time with the other deck is on the beat.
            let grid = view.grid.filter(|_| view.synced);
            let at = grid.map_or(view.heard, |g| g.nearest(view.heard, 1.0));
            at.clamp(0.0, track.seconds())
        };
        match action {
            Action::Pad(_) if there.is_some() => {
                drop(book);
                return self.send(Command::Seek(d, there.unwrap_or_default()), wait);
            }
            Action::PadLoop { beats, .. } => {
                drop(book);
                let at = there.context("There is no cue on this pad.")?;
                ensure!(LOOPS.contains(beats), "There is no such loop.");
                ensure!(
                    self.player.decks()[d].grid.is_some(),
                    "A loop of whole beats needs a beat grid."
                );
                self.send(Command::LoopOn(d, false), wait)?;
                self.send(Command::Seek(d, at), wait)?;
                return self.send(Command::Loop(d, *beats), wait);
            }
            Action::Pad(_) | Action::PadSet(_) => {
                let at = here();
                book.change(id, |k| k.cues.set(slot, at + k.shift))?;
            }
            Action::PadRestore => book.change(id, |k| k.cues.restore(&k.parts.points))?,
            _ => {
                ensure!(there.is_some(), "There is no cue on this pad.");
                book.change(id, |k| match action {
                    Action::PadDelete(_) => k.cues.remove(slot),
                    Action::PadName { name, .. } => k.cues.rename(slot, name),
                    Action::PadColor { color, .. } => k.cues.color(slot, *color),
                    Action::PadKind { kind, .. } => {
                        k.cues.kind(slot, kind.as_deref().and_then(Mark::parse))
                    }
                    _ => false,
                })?;
            }
        }
        Ok(())
    }
}

/// False: the track is not in the library any more, or is another one.
fn write(conn: &Connection, id: i64, k: &Known) -> anyhow::Result<bool> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let path: Option<Vec<u8>> = tx
        .query_row("SELECT path FROM files WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    if path.as_ref() != Some(&k.path) {
        return Ok(false);
    }
    prepare(&tx)?;
    cues::store(&tx, id, &k.cues)?;
    if k.new_parts {
        cues::store_structure(&tx, id, &k.parts)?;
    }
    tx.commit()?;
    Ok(true)
}

impl App {
    pub(crate) fn deck_cues(&self, a: CuesArgs) -> anyhow::Result<Value> {
        ensure!(a.deck < 2, "There is no such deck.");
        Ok(match self.player.on_deck(a.deck) {
            Some((_, track)) => locked(&self.desk.cues).view(track.id),
            None => Value::Null,
        })
    }

    /// Saves changed cues that have rested for a second, or all. A corrected grid goes first: saving it moves
    /// what the library has.
    pub(crate) fn save_cues(&self, at_once: bool) {
        let _saving = locked(&self.desk.saving);
        let db = self.layout().database();
        let now = Instant::now();
        let waiting: Vec<(i64, Known)> = {
            let grids = locked(&self.desk.grids);
            let mut book = locked(&self.desk.cues);
            if book.take_kept().is_err() {
                // Nothing that could be read later either.
                let _ = std::fs::remove_file(&book.file);
            }
            let ready = |(id, k): &(&i64, &Known)| {
                k.db == db && k.due.is_some_and(|due| at_once || due <= now) && grids.state(**id).1
            };
            let ready = book.known.iter().filter(ready);
            ready.map(|(id, k)| (*id, k.clone())).collect()
        };
        if waiting.is_empty() {
            return;
        }
        let opened = self.edit_job().and_then(|job| {
            let lib = self.job_library()?;
            // Closing the window waits for this.
            lib.conn().busy_timeout(Duration::from_secs(2))?;
            Ok((job, lib))
        });
        for (id, k) in waiting {
            let done = match &opened {
                Ok((_, lib)) => write(lib.conn(), id, &k),
                // Tried again in a moment.
                Err(_) if self.job_name().is_some() => return,
                Err(e) => Err(anyhow::anyhow!("{e:#}")),
            };
            let mut book = locked(&self.desk.cues);
            let Some(known) = book.known.get_mut(&id) else {
                continue;
            };
            match done {
                Ok(there) => {
                    // Changed again meanwhile: once more.
                    if known.revision == k.revision {
                        known.due = None;
                        known.new_parts = false;
                    }
                    if !there {
                        self.desk.say(
                            "Cues were not saved: their track has moved. Load it and set them again."
                                .into(),
                        );
                    }
                }
                Err(e) => {
                    known.due = Some(Instant::now() + AGAIN);
                    self.desk
                        .say(lines(&format!("Cues are not saved yet: {e:#}")));
                }
            }
        }
        let book = locked(&self.desk.cues);
        if book.known.values().all(|k| k.due.is_none()) {
            // Whether it was there does not matter.
            let _ = std::fs::remove_file(&book.file);
        }
    }

    /// Before the program ends: what the library cannot take now is saved at the next start.
    pub(crate) fn finish_cues(&self) {
        self.save_cues(true);
        if let Err(e) = locked(&self.desk.cues).keep() {
            eprintln!("Changed cues could not be kept: {e}");
        }
    }
}
