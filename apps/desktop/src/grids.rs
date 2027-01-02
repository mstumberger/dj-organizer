//! Grids that were corrected on a deck, until the library has them.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use dj_organizer_analysis::{GridEdit, edit_grid};
use dj_organizer_core::rusqlite::{
    self, Connection, ErrorCode, OptionalExtension, Transaction, TransactionBehavior, params,
};
use dj_organizer_player::Grid;
use serde::{Deserialize, Serialize};

use crate::{App, desk::write_whole, lines, locked};

/// So long after the last change it is saved.
const REST: Duration = Duration::from_secs(1);
/// After a try that failed.
const AGAIN: Duration = Duration::from_secs(5);

/// A track that was loaded.
struct Known {
    db: PathBuf,
    path: Vec<u8>,
    /// What the player's time line starts later than the library's, in ms: see `info_frame_ms`.
    shift: f64,
    at_load: Option<Grid>,
    changed: bool,
    /// Taken back before its first save had ended.
    undone: bool,
    /// The row before the first save, to undo it.
    before: Option<Before>,
}

/// Everything a corrected grid changes in the library.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Before {
    bpm: Option<f64>,
    first_beat_ms: Option<f64>,
    manual: bool,
    review: Option<String>,
    /// The review note right after the save. When it is another one now, it stays.
    review_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum What {
    Save(Edit),
    Restore(Before),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Edit {
    bpm: f64,
    first_beat_ms: f64,
}

/// Also what is written down when the window closes before the library was free.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Change {
    db: PathBuf,
    id: i64,
    /// The file, because another library could use the same id.
    path: Vec<u8>,
    what: What,
}

#[derive(Clone)]
struct Pending {
    change: Change,
    /// From an earlier run: the file is checked, and there is nothing to go back to.
    earlier: bool,
    due: Instant,
    /// Counts the changes, to notice one that came while this was being saved.
    stamp: u64,
}

pub(crate) struct Grids {
    known: HashMap<i64, Known>,
    pending: HashMap<i64, Pending>,
    /// Those of the last run, whose library may be another one than the open one.
    left: Vec<Change>,
    file: PathBuf,
    stamp: u64,
}

impl Grids {
    pub fn load(file: PathBuf) -> Self {
        let left = std::fs::read(&file)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<Change>>(&b).ok())
            .unwrap_or_default();
        Self {
            known: HashMap::new(),
            pending: HashMap::new(),
            left,
            file,
            stamp: 0,
        }
    }

    /// The grid of a track that is being loaded: what the library says, or a change it does not have yet.
    /// Remembers it as the grid to go back to, unless the track is on a deck already.
    pub fn loaded(
        &mut self,
        db: &Path,
        id: i64,
        path: &[u8],
        shift: f64,
        library: Option<Grid>,
        on_deck: bool,
    ) -> Option<Grid> {
        let waiting = self.pending.get(&id).filter(|p| p.change.db == db);
        let grid = match waiting.map(|p| &p.change.what) {
            Some(What::Save(e)) => Grid::new(e.bpm, (e.first_beat_ms - shift) / 1000.0),
            Some(What::Restore(_)) => self.known.get(&id).and_then(|k| k.at_load),
            None => library,
        };
        let keep = on_deck || waiting.is_some();
        let same = |k: &Known| k.db == db && keep;
        if !self.known.get(&id).is_some_and(same) {
            let known = Known {
                db: db.to_owned(),
                path: path.to_owned(),
                shift,
                at_load: grid,
                changed: false,
                undone: false,
                before: None,
            };
            self.known.insert(id, known);
        }
        grid
    }

    pub fn change(&mut self, id: i64, grid: Grid) -> anyhow::Result<()> {
        let k = self
            .known
            .get_mut(&id)
            .context("Load this track again first.")?;
        (k.changed, k.undone) = (true, false);
        let what = What::Save(Edit {
            bpm: grid.bpm,
            first_beat_ms: grid.first() * 1000.0 + k.shift,
        });
        let change = k.change(id, what);
        self.wait(change, false);
        Ok(())
    }

    /// The grid as it was at load; the library gets its row back.
    pub fn undo(&mut self, id: i64) -> anyhow::Result<Option<Grid>> {
        let k = self
            .known
            .get_mut(&id)
            .context("Load this track again first.")?;
        k.changed = false;
        let at_load = k.at_load;
        match k.before.clone() {
            Some(b) => {
                let change = k.change(id, What::Restore(b));
                self.wait(change, false);
            }
            // Nothing was saved yet, or just now.
            None => {
                k.undone = true;
                self.pending.remove(&id);
            }
        }
        Ok(at_load)
    }

    /// An analysis has found another grid for a track. Gives it when the decks are to take it: not while
    /// a correction waits.
    pub fn analysed(&mut self, db: &Path, id: i64, bpm: f64, first_beat_ms: f64) -> Option<Grid> {
        let waits = self.pending.contains_key(&id);
        let k = self.known.get_mut(&id).filter(|k| k.db == db)?;
        let grid = Grid::new(bpm, (first_beat_ms - k.shift) / 1000.0)?;
        // Also what an undo of that correction goes back to.
        k.at_load = Some(grid);
        (!waits).then_some(grid)
    }

    fn wait(&mut self, change: Change, earlier: bool) {
        self.stamp += 1;
        let id = change.id;
        let pending = Pending {
            change,
            earlier,
            due: Instant::now() + REST,
            stamp: self.stamp,
        };
        self.pending.insert(id, pending);
    }

    /// Whether it was changed since the load, and whether the library has that.
    pub fn state(&self, id: i64) -> (bool, bool) {
        (
            self.known.get(&id).is_some_and(|k| k.changed),
            !self.pending.contains_key(&id),
        )
    }

    /// BPM and first beat, in the library's time, of a correction that is not saved yet.
    #[cfg(test)]
    pub fn waiting(&self, id: i64) -> Option<(f64, f64)> {
        match &self.pending.get(&id)?.change.what {
            What::Save(e) => Some((e.bpm, e.first_beat_ms)),
            What::Restore(_) => None,
        }
    }

    fn due(&self, db: &Path, at_once: bool) -> Vec<Pending> {
        let now = Instant::now();
        self.pending
            .values()
            .filter(|p| p.change.db == db && (at_once || p.due <= now))
            .cloned()
            .collect()
    }
}

impl Known {
    fn change(&self, id: i64, what: What) -> Change {
        Change {
            db: self.db.clone(),
            id,
            path: self.path.clone(),
            what,
        }
    }
}

/// Another job was writing all the time.
fn is_busy(e: &anyhow::Error) -> bool {
    e.downcast_ref::<rusqlite::Error>()
        .is_some_and(|e| e.sqlite_error_code() == Some(ErrorCode::DatabaseBusy))
}

/// Gives the row as it was, when there is something to go back to.
fn apply(conn: &Connection, p: &Pending) -> anyhow::Result<Option<Before>> {
    let id = p.change.id;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let there: Option<Vec<u8>> = tx
        .query_row("SELECT path FROM files WHERE id = ?1", [id], |r| r.get(0))
        .optional()?;
    ensure!(
        there.is_some(),
        "A corrected beat grid was not saved: its track is not in the library any more."
    );
    ensure!(
        !p.earlier || there.as_ref() == Some(&p.change.path),
        "A corrected beat grid was not saved: its file has moved. Load the track and correct it again."
    );
    let read = || -> anyhow::Result<Before> {
        let row = tx
            .query_row(
                "SELECT bpm, first_beat_ms, grid_manual, review_reason FROM analysis WHERE file_id = ?1",
                [id],
                |r| {
                    Ok(Before {
                        bpm: r.get(0)?,
                        first_beat_ms: r.get(1)?,
                        manual: r.get(2)?,
                        review: r.get(3)?,
                        review_after: None,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or(Before {
            bpm: None,
            first_beat_ms: None,
            manual: false,
            review: None,
            review_after: None,
        }))
    };
    let before = match &p.change.what {
        What::Save(e) => {
            let mut before = read()?;
            let edit = GridEdit {
                bpm: Some(e.bpm),
                first_beat_ms: Some(e.first_beat_ms),
                ..GridEdit::default()
            };
            edit_grid(&tx, id, edit)?;
            before.review_after = read()?.review;
            (!p.earlier).then_some(before)
        }
        What::Restore(b) => {
            let now = read()?.review;
            let review = if now == b.review_after {
                &b.review
            } else {
                &now
            };
            tx.execute(
                "UPDATE analysis SET bpm = ?2, first_beat_ms = ?3, grid_manual = ?4, review_reason = ?5
                 WHERE file_id = ?1",
                params![id, b.bpm, b.first_beat_ms, b.manual, review],
            )?;
            None
        }
    };
    tx.commit()?;
    Ok(before)
}

impl App {
    /// Saves what has rested for a second, or everything. Runs beside a scan and an analysis; while a job
    /// has the library for itself it waits.
    pub(crate) fn save_grids(&self, at_once: bool) {
        // Two at once would both take the first row for the one to go back to.
        let _saving = locked(&self.desk.saving);
        let db = self.layout().database();
        {
            // From the last run: as if it had just been changed.
            let mut grids = locked(&self.desk.grids);
            let (mine, others) = std::mem::take(&mut grids.left)
                .into_iter()
                .partition::<Vec<_>, _>(|c| c.db == db);
            grids.left = others;
            for change in mine {
                if !grids.pending.contains_key(&change.id) {
                    grids.wait(change, true);
                }
            }
        }
        let due = locked(&self.desk.grids).due(&db, at_once);
        if due.is_empty() {
            return;
        }
        let opened = self
            .edit_job()
            .and_then(|job| Ok((job, self.job_library()?)))
            .and_then(|both| {
                // Closing the window waits for this; what does not get through is kept.
                both.1.conn().busy_timeout(Duration::from_secs(2))?;
                Ok(both)
            });
        let (_job, lib) = match opened {
            Ok(both) => both,
            // Tried again in a moment.
            Err(_) if self.job_name().is_some() => return,
            Err(e) => {
                self.desk.say(lines(&format!(
                    "A corrected beat grid is not saved yet: {e:#}"
                )));
                let mut grids = locked(&self.desk.grids);
                for p in due {
                    if let Some(p) = grids.pending.get_mut(&p.change.id) {
                        p.due = Instant::now() + AGAIN;
                    }
                }
                return;
            }
        };
        for p in due {
            let id = p.change.id;
            let done = apply(lib.conn(), &p);
            let mut grids = locked(&self.desk.grids);
            let now = grids
                .pending
                .get_mut(&id)
                .filter(|now| now.stamp == p.stamp);
            if done.as_ref().is_err_and(is_busy) {
                if let Some(now) = now {
                    now.due = Instant::now() + AGAIN;
                }
                continue;
            }
            if now.is_some() {
                grids.pending.remove(&id);
            }
            match done {
                Ok(before) => {
                    if let Some(k) = grids.known.get_mut(&id) {
                        match (&mut k.before, before) {
                            // The first row is the one to go back to.
                            (Some(first), Some(b)) => first.review_after = b.review_after,
                            (to, b) => *to = b,
                        }
                        if k.undone
                            && let Some(b) = k.before.clone()
                        {
                            k.undone = false;
                            let change = k.change(id, What::Restore(b));
                            grids.wait(change, false);
                        }
                    }
                }
                Err(e) => self.desk.say(lines(&format!("{e:#}"))),
            }
        }
        let grids = locked(&self.desk.grids);
        if grids.left.is_empty() && grids.pending.is_empty() {
            // Whether it was there does not matter.
            let _ = std::fs::remove_file(&grids.file);
        }
    }

    /// Before the program ends: what the library cannot take now is saved at the next start.
    pub fn finish(&self) {
        self.save_grids(true);
        self.finish_cues();
        let grids = locked(&self.desk.grids);
        let mut left = grids.left.clone();
        left.extend(grids.pending.values().map(|p| p.change.clone()));
        if !left.is_empty()
            && let Err(e) = serde_json::to_vec(&left)
                .map_err(std::io::Error::from)
                .and_then(|b| write_whole(&grids.file, &b))
        {
            eprintln!("A corrected beat grid could not be kept: {e}");
        }
    }
}
