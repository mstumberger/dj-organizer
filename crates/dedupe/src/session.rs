//! Applies a plan, takes it back, and deletes quarantined copies. Every move is in the journal, on disk,
//! before the file is touched.

use std::{
    fs::{self, File, TryLockError},
    io,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, bail, ensure};
use dj_organizer_core::{
    Library, MasterLayout,
    rusqlite::{Connection, OptionalExtension, params},
};
use dj_organizer_scan::{
    audio::{self, Hashes},
    files::{bytes_path, mtime_ns, open_regular},
};

use crate::{
    mover::{Mover, Settled, Step, exists, is_crash},
    plan::{Plan, Planned, Target, numbered, quarantine_path},
    playlists,
    store::{self, Track},
};

/// Exclusive access to one library. Settles what an interrupted run left before anything else happens.
pub struct Session {
    pub lib: Library,
    pub layout: MasterLayout,
    pub(crate) mover: Mover,
    /// What had to be cleaned up.
    pub recovered: Vec<String>,
    _lock: Lock,
}

/// Unlocks when it goes. Closing the file is not enough: a program that another thread starts just then
/// has the file open too, until it runs.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

#[derive(Debug, Default)]
pub struct RunReport {
    pub run: i64,
    pub moved: usize,
    pub skipped: Vec<(PathBuf, String)>,
    /// Playlists that could not be written or name a file that is not there.
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    pub id: i64,
    /// Local time.
    pub started: String,
    pub state: String,
    pub moved: i64,
    pub quarantined: i64,
    pub quarantined_bytes: i64,
}

struct Move {
    id: i64,
    seq: i64,
    file: i64,
    from: PathBuf,
    to: PathBuf,
    size: i64,
    hash: [u8; 32],
    keeper: Option<i64>,
}

/// Skips one file; anything else stops the run.
enum Stop {
    Skip(String),
    Fatal(anyhow::Error),
}
impl<E: Into<anyhow::Error>> From<E> for Stop {
    fn from(e: E) -> Self {
        Self::Fatal(e.into())
    }
}
fn skip<T>(why: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Skip(why.into()))
}

impl Session {
    /// The master folder must exist: creating it on an unmounted drive would fill the wrong disk.
    pub fn open(layout: &MasterLayout) -> anyhow::Result<Self> {
        Self::open_with(layout, Mover::default())
    }

    pub(crate) fn open_with(layout: &MasterLayout, mover: Mover) -> anyhow::Result<Self> {
        let root = layout
            .root()
            .canonicalize()
            .with_context(|| format!("master folder {}", layout.root().display()))?;
        let layout = MasterLayout::new(root);
        let db = layout.database();
        let dir = db.parent().context("database folder")?;
        fs::create_dir_all(dir)?;
        let lock = File::create(dir.join("lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("another dj-organizer is working on this library")
            }
            Err(TryLockError::Error(e)) => return Err(e).context("locking the library"),
        }
        let lock = Lock(lock);
        let lib = Library::open(&db)?;
        dj_organizer_scan::prepare(lib.conn())?;
        playlists::prepare(lib.conn())?;
        dj_organizer_tags::prepare(lib.conn())?;
        let mut s = Self {
            lib,
            layout,
            mover,
            recovered: Vec::new(),
            _lock: lock,
        };
        s.recover()?;
        Ok(s)
    }

    #[cfg(test)]
    pub(crate) fn lock_file(&self) -> &File {
        &self._lock.0
    }

    fn part(&self, run: i64, m: &Move, target: &Path) -> PathBuf {
        target.with_file_name(format!(".dj-organizer-{run}-{}.part", m.seq))
    }

    fn moves(&self, run: i64, state: &str) -> anyhow::Result<Vec<Move>> {
        let mut q = self.lib.conn().prepare(
            "SELECT id, seq, file_id, from_path, to_path, size, content_hash, keeper_id FROM moves
             WHERE run_id=?1 AND state=?2 ORDER BY seq",
        )?;
        let rows = q.query_map(params![run, state], |r| {
            Ok(Move {
                id: r.get(0)?,
                seq: r.get(1)?,
                file: r.get(2)?,
                from: bytes_path(r.get(3)?),
                to: bytes_path(r.get(4)?),
                size: r.get(5)?,
                hash: r.get(6)?,
                keeper: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    fn set_run(&self, run: i64, state: &str) -> anyhow::Result<()> {
        self.lib
            .conn()
            .execute("UPDATE runs SET state=?2 WHERE id=?1", params![run, state])?;
        Ok(())
    }

    /// `applied` while anything of the run is still in effect, else `undone`.
    fn close_run(&self, run: i64) -> anyhow::Result<()> {
        let open = !self.moves(run, "done")?.is_empty();
        self.set_run(run, if open { "applied" } else { "undone" })
    }

    // ---- after a crash

    fn recover(&mut self) -> anyhow::Result<()> {
        let runs: Vec<(i64, String)> = self
            .lib
            .conn()
            .prepare("SELECT id, state FROM runs WHERE state IN ('planned','applying','undoing') ORDER BY id")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<_, _>>()?;
        for (run, state) in &runs {
            if state == "undoing" {
                for m in self.moves(*run, "done")? {
                    let part = self.part(*run, &m, &m.from);
                    let got = self.settle(&m, &m.to, &m.from, &part)?;
                    if matches!(got, Settled::Moved | Settled::MovedAndChanged) {
                        self.finish_undo(*run, &m)?;
                    }
                }
                self.recovered.push(format!(
                    "run {run}: undo was interrupted; repeat it to put the rest back"
                ));
            } else {
                for m in self.moves(*run, "planned")? {
                    self.settle_forward(*run, &m)?;
                }
                self.recovered.push(format!(
                    "run {run}: was interrupted; what had moved is recorded and can be undone"
                ));
            }
            self.close_run(*run)?;
        }
        if !runs.is_empty() {
            let problems = playlists::write_all(self.lib.conn(), &self.layout)?;
            self.recovered.extend(problems);
        }
        Ok(())
    }

    fn settle(&self, m: &Move, from: &Path, to: &Path, part: &Path) -> anyhow::Result<Settled> {
        self.mover
            .settle(from, to, part, m.size as u64, &m.hash)
            .with_context(|| {
                format!(
                    "finding out where {} is; nothing else was changed",
                    m.from.display()
                )
            })
    }

    /// Brings the journal in line with the disk. Returns whether the file has moved.
    fn settle_forward(&mut self, run: i64, m: &Move) -> anyhow::Result<bool> {
        let part = self.part(run, m, &m.to);
        match self.settle(m, &m.from, &m.to, &part)? {
            Settled::NotMoved => self.not_moved(m)?,
            Settled::Moved | Settled::MovedAndChanged => {
                self.finish_move(run, m)?;
                return Ok(true);
            }
            Settled::Gone => {
                // Without its folder the drive is probably not mounted, and nothing can be said.
                ensure!(
                    m.from.parent().is_some_and(Path::is_dir),
                    "{} cannot be reached; connect its drive and try again",
                    m.from.display()
                );
                self.recovered
                    .push(format!("{}: the file is gone", m.from.display()));
                self.not_moved(m)?;
                self.lib
                    .conn()
                    .execute("UPDATE files SET state='missing' WHERE id=?1", [m.file])?;
            }
        }
        Ok(false)
    }

    fn not_moved(&self, m: &Move) -> anyhow::Result<()> {
        self.lib
            .conn()
            .execute("UPDATE moves SET state='undone' WHERE id=?1", [m.id])?;
        Ok(())
    }

    fn finish_move(&mut self, run: i64, m: &Move) -> anyhow::Result<()> {
        let mtime = m.to.symlink_metadata().ok().map(|x| mtime_ns(&x));
        let tx = self.lib.conn_mut().transaction()?;
        tx.execute("UPDATE moves SET state='done' WHERE id=?1", [m.id])?;
        let state = if m.keeper.is_some() {
            "quarantined"
        } else {
            "present"
        };
        store::set_path(&tx, m.file, &m.to, state, mtime)?;
        if let Some(k) = m.keeper {
            playlists::repoint(&tx, run, m.file, k)?;
            dj_organizer_tags::follow(&tx, m.file, k)?;
        }
        Ok(tx.commit()?)
    }

    fn finish_undo(&mut self, run: i64, m: &Move) -> anyhow::Result<()> {
        let mtime = m.from.symlink_metadata().ok().map(|x| mtime_ns(&x));
        let tx = self.lib.conn_mut().transaction()?;
        tx.execute("UPDATE moves SET state='undone' WHERE id=?1", [m.id])?;
        store::set_path(&tx, m.file, &m.from, "present", mtime)?;
        playlists::restore(&tx, run, m.file)?;
        Ok(tx.commit()?)
    }

    // ---- organize

    pub fn apply(
        &mut self,
        plan: &Plan,
        progress: &mut dyn FnMut(usize, usize),
    ) -> anyhow::Result<RunReport> {
        let mut report = RunReport::default();
        if plan.moves.is_empty() {
            report.problems = playlists::write_all(self.lib.conn(), &self.layout)?;
            return Ok(report);
        }
        self.check_space(plan)?;
        self.lib.conn().execute(
            "INSERT INTO runs(kind, started_at, state) VALUES ('organize', ?1, 'applying')",
            [SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64)],
        )?;
        report.run = self.lib.conn().last_insert_rowid();
        for (i, p) in plan.moves.iter().enumerate() {
            match self.apply_one(report.run, i as i64 + 1, p) {
                Ok(()) => report.moved += 1,
                Err(Stop::Skip(why)) => report.skipped.push((p.track.path.clone(), why)),
                Err(Stop::Fatal(e)) => {
                    return Err(e.context(format!(
                        "run {} stopped at {}; start dj-organizer again to settle it",
                        report.run,
                        p.track.path.display()
                    )));
                }
            }
            progress(i + 1, plan.moves.len());
        }
        report.problems = playlists::write_all(self.lib.conn(), &self.layout)?;
        self.close_run(report.run)?;
        Ok(report)
    }

    /// Files from another drive are copied, so they need room.
    fn check_space(&self, plan: &Plan) -> anyhow::Result<()> {
        let here = self.layout.root().metadata()?.dev();
        let need: u64 = plan
            .moves
            .iter()
            .filter(|p| p.track.path.metadata().is_ok_and(|m| m.dev() != here))
            .map(|p| p.track.size as u64)
            .sum();
        let fs = rustix::fs::statvfs(self.layout.root())?;
        let free = fs.f_bavail.saturating_mul(fs.f_frsize);
        ensure!(
            need == 0 || need.saturating_add(1 << 30) < free,
            "not enough space in {}: {} MB needed, {} MB free",
            self.layout.root().display(),
            need >> 20,
            free >> 20
        );
        Ok(())
    }

    fn apply_one(&mut self, run: i64, seq: i64, p: &Planned) -> Result<(), Stop> {
        let t = &p.track;
        let (keeper, hashes, to) = match &p.target {
            Target::Track(to) => (None, self.read_unchanged(t)?, to.clone()),
            Target::Quarantine { keeper, level } => {
                let Some(k) = store::by_id(self.lib.conn(), *keeper)?.filter(|k| k.present) else {
                    return skip("the copy to keep is not there any more");
                };
                let kh = match self.read_unchanged(&k) {
                    Err(Stop::Skip(why)) => {
                        return skip(format!("the copy to keep ({}): {why}", k.path.display()));
                    }
                    other => other?,
                };
                let hashes = self.read_unchanged(t)?;
                let same = match level {
                    1 => kh.content == hashes.content,
                    2 => kh.audio.is_some() && kh.audio == hashes.audio,
                    // The user confirmed these exact files; read_unchanged has compared both with the scan.
                    3 => t.content.is_some() && k.content.is_some(),
                    _ => false,
                };
                if !same {
                    return skip("it is not a copy of the file to keep any more");
                }
                if one_file(&t.path, &k.path) {
                    return skip("it is the same file as the one to keep");
                }
                let base = quarantine_path(&self.layout, run, &t.path);
                let free = (1..1000)
                    .map(|n| numbered(&base, n))
                    .find(|q| matches!(exists(q), Ok(false)));
                let Some(to) = free else {
                    return skip("no free name in the quarantine");
                };
                (Some(k), hashes, to)
            }
        };
        if let Err(e) = self.make_folder(&to) {
            return skip(format!("folder for {}: {e:#}", to.display()));
        }

        let tx = self.lib.conn_mut().transaction()?;
        store::save_hashes(&tx, t.id, &hashes.content, hashes.audio.as_ref())?;
        tx.execute(
            "INSERT INTO moves(run_id, seq, file_id, from_path, to_path, size, content_hash, keeper_id, state)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,'planned')",
            params![
                run,
                seq,
                t.id,
                dj_organizer_scan::files::path_bytes(&t.path),
                dj_organizer_scan::files::path_bytes(&to),
                t.size,
                hashes.content,
                keeper.as_ref().map(|k| k.id)
            ],
        )?;
        let m = Move {
            id: tx.last_insert_rowid(),
            seq,
            file: t.id,
            from: t.path.clone(),
            to,
            size: t.size,
            hash: hashes.content,
            keeper: keeper.as_ref().map(|k| k.id),
        };
        tx.commit()?;
        self.mover.reached(Step::Journalled)?;

        let part = self.part(run, &m, &m.to);
        if let Err(e) = self.mover.move_file(&m.from, &m.to, &part, &m.hash) {
            if is_crash(&e) {
                return Err(e.into());
            }
            // `AlreadyExists` is refused before anything is touched; the other file is not ours to judge.
            let moved = e.kind() != io::ErrorKind::AlreadyExists && self.settle_forward(run, &m)?;
            if !moved {
                self.not_moved(&m)?;
                return skip(format!("could not be moved: {e}"));
            }
            return Ok(());
        }
        self.mover.reached(Step::Moved)?;
        // The last check: with the copy gone, the file to keep must still be there.
        if let Some(k) = &keeper
            && !k.path.symlink_metadata().is_ok_and(|x| x.is_file())
        {
            let back = self.part(run, &m, &m.from);
            self.mover.move_file(&m.to, &m.from, &back, &m.hash)?;
            self.not_moved(&m)?;
            return skip("the file to keep disappeared; the copy was put back");
        }
        self.finish_move(run, &m)?;
        Ok(())
    }

    fn read_unchanged(&self, t: &Track) -> Result<Hashes, Stop> {
        let h = match read_whole(t) {
            Ok(h) => h,
            Err(e) => return skip(e.to_string()),
        };
        if t.content.is_some_and(|c| c != h.content) {
            self.scan_again(t.id)?;
            return skip("the contents changed since the last scan");
        }
        Ok(h)
    }

    /// Some editors keep size and date. A wrong date makes the next scan read the file.
    fn scan_again(&self, id: i64) -> anyhow::Result<()> {
        self.lib
            .conn()
            .execute("UPDATE files SET mtime_ns=0 WHERE id=?1", [id])?;
        Ok(())
    }

    /// Creates the folder for `file` and makes sure no symlink leads it out of the master folder.
    fn make_folder(&self, file: &Path) -> anyhow::Result<()> {
        let dir = file.parent().context("no folder")?;
        // Checked from the top, so that nothing is created behind a symlink either.
        let mut at = self.layout.root().to_owned();
        for c in dir.strip_prefix(self.layout.root())?.components() {
            at.push(c);
            match at.symlink_metadata() {
                Ok(m) => ensure!(m.is_dir(), "{} is not a real folder", at.display()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir(&at)?,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    // ---- undo

    /// Puts every file of a run back. Files changed since then stay, unless `changed` is set.
    pub fn undo(
        &mut self,
        run: i64,
        changed: bool,
        progress: &mut dyn FnMut(usize, usize),
    ) -> anyhow::Result<RunReport> {
        match self.run_state(run)?.as_deref() {
            None => bail!("there is no run {run}"),
            Some("applied") => {}
            Some("purged") => {
                bail!("run {run} was purged: its copies are deleted, it cannot be undone")
            }
            Some(s) => bail!("run {run} is {s}"),
        }
        let later: Option<i64> = self
            .lib
            .conn()
            .query_row(
                "SELECT max(b.run_id) FROM moves a JOIN moves b ON b.file_id=a.file_id
                 WHERE a.run_id=?1 AND a.state='done' AND b.run_id>?1 AND b.state IN ('done','purged')",
                [run],
                |r| r.get(0),
            )?;
        if let Some(later) = later {
            bail!("run {later} moved some of these files again; undo that one first");
        }

        self.set_run(run, "undoing")?;
        let mut report = RunReport {
            run,
            ..RunReport::default()
        };
        let mut moves = self.moves(run, "done")?;
        moves.reverse();
        let total = moves.len();
        for (i, m) in moves.into_iter().enumerate() {
            let to = m.to.clone();
            match self.undo_one(run, m, changed) {
                Ok(()) => {
                    report.moved += 1;
                    self.remove_empty_folders(&to);
                }
                Err(Stop::Skip(why)) => report.skipped.push((to, why)),
                Err(Stop::Fatal(e)) => {
                    return Err(e.context(format!(
                        "undo of run {run} stopped at {}; run it again",
                        to.display()
                    )));
                }
            }
            progress(i + 1, total);
        }
        report.problems = playlists::write_all(self.lib.conn(), &self.layout)?;
        self.close_run(run)?;
        Ok(report)
    }

    fn undo_one(&mut self, run: i64, mut m: Move, changed: bool) -> Result<(), Stop> {
        if !exists(&m.to).unwrap_or(true) {
            return skip("the file is not there any more");
        }
        if !m.from.parent().is_some_and(Path::is_dir) {
            return skip(format!(
                "its old folder {} is not there; connect the drive or create the folder",
                m.from.parent().unwrap_or(&m.from).display()
            ));
        }
        let now = match read(&m.to) {
            Ok(h) => h,
            Err(e) => return skip(format!("cannot be read: {e}")),
        };
        let edited = now.content != m.hash;
        if edited {
            if !changed {
                return skip(
                    "it was changed after the run; undo with --changed moves it back anyway",
                );
            }
            m.hash = now.content;
            m.size = now.size as i64;
            self.lib.conn().execute(
                "UPDATE moves SET content_hash=?2, size=?3 WHERE id=?1",
                params![m.id, m.hash, m.size],
            )?;
        }
        let part = self.part(run, &m, &m.from);
        if let Err(e) = self.mover.move_file(&m.to, &m.from, &part, &m.hash) {
            if is_crash(&e) {
                return Err(e.into());
            }
            if e.kind() == io::ErrorKind::AlreadyExists {
                return skip(format!("another file is now at {}", m.from.display()));
            }
            let got = self.settle(&m, &m.to, &m.from, &part)?;
            if !matches!(got, Settled::Moved | Settled::MovedAndChanged) {
                return skip(format!("could not be moved back: {e}"));
            }
        }
        self.mover.reached(Step::Moved)?;
        self.finish_undo(run, &m)?;
        if edited {
            self.scan_again(m.file)?;
        }
        Ok(())
    }

    /// Only empty folders, only inside Tracks and the quarantine.
    fn remove_empty_folders(&self, file: &Path) {
        let bounds = [self.layout.tracks(), self.layout.root().join("_quarantine")];
        for dir in file.ancestors().skip(1) {
            let inside = bounds.iter().any(|b| dir.starts_with(b) && dir != b);
            if !inside || fs::remove_dir(dir).is_err() {
                return;
            }
        }
    }

    // ---- runs and purge

    fn run_state(&self, run: i64) -> anyhow::Result<Option<String>> {
        Ok(self
            .lib
            .conn()
            .query_row("SELECT state FROM runs WHERE id=?1", [run], |r| r.get(0))
            .optional()?)
    }

    /// Deletes the quarantined copies of a run for good, each only while the file that replaced it is there
    /// and whole. The caller has asked the user.
    pub fn purge(&mut self, run: i64) -> anyhow::Result<RunReport> {
        match self.run_state(run)?.as_deref() {
            None => bail!("there is no run {run}"),
            Some("applied" | "purged") => {}
            Some(s) => bail!("run {run} is {s}"),
        }
        let root = self.layout.quarantine(run);
        let mut report = RunReport {
            run,
            ..RunReport::default()
        };
        let mut left = 0;
        for m in self.moves(run, "done")? {
            let Some(keeper) = m.keeper else { continue };
            match self.purge_one(&m, keeper, &root) {
                Ok(()) => {
                    report.moved += 1;
                    self.remove_empty_folders(&m.to);
                }
                Err(Stop::Skip(why)) => {
                    left += 1;
                    report.skipped.push((m.to, why));
                }
                Err(Stop::Fatal(e)) => return Err(e),
            }
        }
        if left == 0 && report.moved > 0 {
            self.set_run(run, "purged")?;
        }
        Ok(report)
    }

    fn purge_one(&mut self, m: &Move, keeper: i64, root: &Path) -> Result<(), Stop> {
        if exists(&m.to)? {
            let real = m.to.parent().and_then(|p| p.canonicalize().ok());
            if !m.to.starts_with(root) || !real.is_some_and(|p| p.starts_with(root)) {
                return skip("it is not in the quarantine folder of this run");
            }
            let copy = match read(&m.to) {
                Ok(h) => h,
                Err(e) => return skip(format!("cannot be read: {e}")),
            };
            if copy.content != m.hash {
                return skip("it is not the file that was put here");
            }
            let Some(k) = final_keeper(self.lib.conn(), keeper)? else {
                return skip("the file that replaced it is not known to be in place");
            };
            let kept = match read(&k.path) {
                Ok(h) => h,
                Err(e) => {
                    return skip(format!(
                        "the file that replaced it ({}): {e}",
                        k.path.display()
                    ));
                }
            };
            let whole = k.content == Some(kept.content)
                || copy.content == kept.content
                || (copy.audio.is_some() && copy.audio == kept.audio);
            if !whole {
                return skip(format!(
                    "the file that replaced it has changed: {}",
                    k.path.display()
                ));
            }
            if one_file(&m.to, &k.path) {
                return skip("it is the same file as the one that replaced it");
            }
            fs::remove_file(&m.to)?;
        }
        let tx = self.lib.conn_mut().transaction()?;
        tx.execute("UPDATE moves SET state='purged' WHERE id=?1", [m.id])?;
        tx.execute("UPDATE files SET state='missing' WHERE id=?1", [m.file])?;
        tx.commit()?;
        Ok(())
    }

    pub fn into_library(self) -> Library {
        self.lib
    }
}

pub fn runs(conn: &Connection) -> anyhow::Result<Vec<RunInfo>> {
    let mut q = conn.prepare(
        "SELECT r.id, datetime(r.started_at, 'unixepoch', 'localtime'), r.state, count(m.id), count(m.keeper_id),
                coalesce(sum(CASE WHEN m.keeper_id IS NOT NULL THEN m.size END), 0)
         FROM runs r LEFT JOIN moves m ON m.run_id=r.id AND m.state='done' GROUP BY r.id ORDER BY r.id",
    )?;
    let rows = q.query_map([], |r| {
        Ok(RunInfo {
            id: r.get(0)?,
            started: r.get(1)?,
            state: r.get(2)?,
            moved: r.get(3)?,
            quarantined: r.get(4)?,
            quarantined_bytes: r.get(5)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The file in place that stands for `id`: a later run may have replaced the keeper too.
fn final_keeper(conn: &Connection, id: i64) -> anyhow::Result<Option<Track>> {
    let mut id = id;
    for _ in 0..100 {
        match store::by_id(conn, id)? {
            Some(t) if t.present => return Ok(Some(t)),
            _ => {}
        }
        let next = conn
            .query_row(
                "SELECT keeper_id FROM moves WHERE file_id=?1 AND keeper_id IS NOT NULL
                 AND state IN ('done','purged') ORDER BY id DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        match next {
            Some(n) => id = n,
            None => return Ok(None),
        }
    }
    Ok(None)
}

fn read(p: &Path) -> io::Result<Hashes> {
    audio::hash(&mut open_regular(p)?)
}

/// Reads a file in full and makes sure it is the one the scan saw, before and after reading.
fn read_whole(t: &Track) -> io::Result<Hashes> {
    let mut f = t.file_ref().open_unchanged()?;
    let h = audio::hash(&mut f)?;
    let (a, b) = (f.metadata()?, t.path.symlink_metadata()?);
    let id = |m: &fs::Metadata| (m.dev(), m.ino(), m.len(), mtime_ns(m));
    if id(&a) != id(&b) {
        return Err(io::Error::other("changed while it was read"));
    }
    Ok(h)
}

/// Also true for hard links: removing one name would free nothing.
fn one_file(a: &Path, b: &Path) -> bool {
    match (a.symlink_metadata(), b.symlink_metadata()) {
        (Ok(a), Ok(b)) => (a.dev(), a.ino()) == (b.dev(), b.ino()),
        _ => true,
    }
}
