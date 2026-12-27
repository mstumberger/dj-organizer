//! dj-organizer window: every decision is made here or in the crates, the page only asks.

mod decks;
mod dups;
mod library;
mod playlists;
mod sets;
mod usb;

#[cfg(test)]
mod deck_tests;
#[cfg(test)]
mod tests;

use std::{
    any::Any,
    fs,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, bail, ensure};
use dj_organizer_core::{
    MasterLayout,
    rusqlite::{Connection, OpenFlags},
};
use dj_organizer_dedupe::{Session, plan::Plan};
use dj_organizer_export::names::{printable, printable_path};
use dj_organizer_player::Player;
use dj_organizer_usb::drive::Drive;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub use dj_organizer_player::{SoundCard, Speaker};
pub use usb::{Disks, System};

const DEFAULT_HOME: &str = "/mnt/wd2tb/DJ";

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub step: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
}

/// Sends the progress of one step.
pub(crate) type Report<'a> = dyn FnMut(Progress) + 'a;

pub(crate) fn counter<'a>(
    report: &'a mut Report<'_>,
    step: &'a str,
) -> impl FnMut(usize, usize) + 'a {
    move |done, total| {
        report(Progress {
            step: step.to_owned(),
            done,
            total,
            message: String::new(),
        });
    }
}

#[derive(Clone, Copy)]
struct Running {
    name: &'static str,
    can_cancel: bool,
    keeps_window: bool,
}

#[derive(Default)]
pub(crate) struct Memory {
    pub home: PathBuf,
    /// What an interrupted run left behind, until the user has read it.
    pub notes: Vec<String>,
    /// Interrupted runs of this master folder have been dealt with.
    settled: bool,
    /// The duplicate plan the user was shown; only this one can be applied.
    pub plan: Option<(u64, Plan)>,
    /// The drives the user was shown; only one of these can be formatted or ejected.
    pub offer: Option<(u64, Vec<Drive>)>,
    serial: u64,
}

impl Memory {
    pub fn next(&mut self) -> u64 {
        self.serial += 1;
        self.serial
    }
}

pub struct App {
    config: PathBuf,
    pub(crate) disks: Box<dyn Disks>,
    pub(crate) player: Arc<Player>,
    pub(crate) files: Arc<decks::Files>,
    memory: Mutex<Memory>,
    job: Mutex<Option<Running>>,
    cancel: AtomicBool,
}

/// Held while a job runs: there is one at a time.
pub(crate) struct Job<'a>(&'a App);

impl Drop for Job<'_> {
    fn drop(&mut self) {
        *locked(&self.0.job) = None;
    }
}

/// How a job may be interrupted.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Stop {
    /// The user can cancel it.
    Cancel,
    /// Runs to the end; closing the window is settled at the next start.
    No,
    /// Runs to the end and the window stays open.
    KeepWindow,
}

struct Cancelled;

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Deserialize)]
struct Settings {
    home: PathBuf,
}

pub(crate) fn args<T: DeserializeOwned>(value: Value) -> anyhow::Result<T> {
    serde_json::from_value(value).context("the page asked for something this program cannot read")
}

/// Text from disks and tags, one line each.
pub(crate) fn lines(text: &str) -> String {
    text.lines().map(printable).collect::<Vec<_>>().join("\n")
}

pub(crate) fn show_path(p: &Path) -> String {
    printable_path(p)
}

pub(crate) fn read_only(db: &Path) -> anyhow::Result<Option<Connection>> {
    if !db.is_file() {
        return Ok(None);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db, flags).context("opening the library")?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(Some(conn))
}

impl App {
    /// `config` remembers the chosen master folder. `DJ_ORGANIZER_HOME` wins over it.
    pub fn new(config: PathBuf, disks: Box<dyn Disks>, speaker: Box<dyn Speaker>) -> Self {
        let saved = fs::read(&config)
            .ok()
            .and_then(|b| serde_json::from_slice::<Settings>(&b).ok())
            .map(|s| s.home);
        let home = std::env::var_os("DJ_ORGANIZER_HOME")
            .map(PathBuf::from)
            .or(saved)
            .unwrap_or_else(|| DEFAULT_HOME.into());
        Self {
            config,
            disks,
            player: Arc::new(Player::new(speaker)),
            files: Arc::default(),
            memory: Mutex::new(Memory {
                home,
                ..Memory::default()
            }),
            job: Mutex::new(None),
            cancel: AtomicBool::new(false),
        }
    }

    pub fn default_config() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_default();
        base.join("dj-organizer/desktop.json")
    }

    pub fn keeps_window_open(&self) -> bool {
        locked(&self.job).is_some_and(|j| j.keeps_window)
    }

    /// The one entry of the page.
    pub fn dispatch(&self, cmd: &str, a: Value, report: &mut Report) -> Result<Value, String> {
        let result = match cmd {
            "state" => self.state(),
            "dismiss_notes" => {
                self.memory().notes.clear();
                Ok(Value::Null)
            }
            "cancel" => Ok(self.cancel_job()),
            "folders" => args(a).and_then(|a| self.folders(a)),
            "set_home" => args(a).and_then(|a| self.set_home(a)),
            "scan" => args(a).and_then(|a| self.scan(a, report)),
            "tracks" => args(a).and_then(|a| self.tracks(a)),
            "edit_track" => args(a).and_then(|a| self.edit_track(a)),
            "analyze" => args(a).and_then(|a| self.analyze(a, report)),
            "duplicates" => args(a).and_then(|a| self.duplicates(a, report)),
            "plan" => args(a).and_then(|a| self.plan(a, report)),
            "apply" => args(a).and_then(|a| self.apply(a, report)),
            "runs" => self.runs(),
            "undo" => args(a).and_then(|a| self.undo(a, report)),
            "purge" => args(a).and_then(|a| self.purge(a)),
            "playlists" => self.playlists(),
            "playlist" => args(a).and_then(|a| self.playlist(a)),
            "import_playlists" => args(a).and_then(|a| self.import_playlists(a)),
            "rename_playlist" => args(a).and_then(|a| self.rename_playlist(a)),
            "move_track" => args(a).and_then(|a| self.move_track(a)),
            "build_set" => args(a).and_then(|a| self.build_set(a)),
            "save_set" => args(a).and_then(|a| self.save_set(a)),
            "deck_load" => args(a).and_then(|a| self.deck_load(a)),
            "deck_info" => args(a).and_then(|a| self.deck_info(a)),
            "deck" => args(a).and_then(|a| self.deck(a)),
            "mixer" => args(a).and_then(|a| self.mixer(a)),
            "player" => Ok(self.player_view()),
            "player_stop" => Ok(self.player_stop()),
            "mix_start" => args(a).and_then(|a| self.mix_start(a)),
            "mix_step" => args(a).and_then(|a| self.mix_step(a)),
            "usb_drives" => self.usb_drives(),
            "format" => args(a).and_then(|a| self.format(a, report)),
            "eject" => args(a).and_then(|a| self.eject(a, report)),
            "export" => args(a).and_then(|a| self.export(a, report)),
            _ => Err(anyhow::anyhow!("unknown request")),
        };
        result.map_err(|e| lines(&format!("{e:#}")))
    }

    pub(crate) fn memory(&self) -> MutexGuard<'_, Memory> {
        locked(&self.memory)
    }

    pub(crate) fn layout(&self) -> MasterLayout {
        MasterLayout::new(self.memory().home.clone())
    }

    pub(crate) fn job(&self, name: &'static str, stop: Stop) -> anyhow::Result<Job<'_>> {
        let mut job = locked(&self.job);
        if let Some(running) = *job {
            bail!("{} is still running. Wait for it to end.", running.name);
        }
        self.cancel.store(false, Ordering::SeqCst);
        *job = Some(Running {
            name,
            can_cancel: stop == Stop::Cancel,
            keeps_window: stop == Stop::KeepWindow,
        });
        Ok(Job(self))
    }

    pub(crate) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Unwinds out of the crates' progress callbacks; see `cancellable`.
    pub(crate) fn stop_if_cancelled(&self) {
        if self.cancelled() {
            resume_unwind(Box::new(Cancelled));
        }
    }

    /// `None` when the user cancelled. What was saved before stays.
    pub(crate) fn cancellable<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(work)) {
            Ok(done) => Some(done),
            Err(payload) if (&*payload as &dyn Any).is::<Cancelled>() => None,
            Err(payload) => resume_unwind(payload),
        }
    }

    fn cancel_job(&self) -> Value {
        if locked(&self.job).is_some_and(|j| j.can_cancel) {
            self.cancel.store(true, Ordering::SeqCst);
        }
        Value::Null
    }

    /// The library for writing: locks it and settles what an interrupted run left.
    pub(crate) fn session(&self) -> anyhow::Result<Session> {
        let layout = self.layout();
        ensure!(
            layout.root().is_dir(),
            "The master folder {} is not there. Connect its drive, or choose another folder.",
            layout.root().display()
        );
        let mut s = Session::open(&layout)?;
        let mut memory = self.memory();
        memory.notes.append(&mut s.recovered);
        memory.settled = true;
        Ok(s)
    }

    /// The library for reading, without any lock. `None` before the first scan.
    pub(crate) fn read(&self) -> anyhow::Result<Option<Connection>> {
        read_only(&self.layout().database())
    }

    fn state(&self) -> anyhow::Result<Value> {
        let layout = self.layout();
        let settle = !self.memory().settled && layout.database().is_file();
        let mut problem = None;
        if settle && let Ok(_job) = self.job("Checking the library", Stop::No) {
            problem = self.session().err().map(|e| lines(&format!("{e:#}")));
        }
        let mut counts = (0, 0, 0, 0);
        if let Some(c) = self.read()? {
            counts = c.query_row(
                "SELECT count(*) FILTER (WHERE f.skip_reason IS NULL),
                        count(*) FILTER (WHERE f.skip_reason IS NULL AND a.review_reason IS NOT NULL),
                        count(*) FILTER (WHERE f.skip_reason IS NOT NULL),
                        (SELECT count(*) FROM playlists)
                 FROM files f LEFT JOIN analysis a ON a.file_id = f.id WHERE f.state = 'present'",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )?;
        }
        let job = locked(&self.job).map(|j| j.name);
        Ok(json!({
            "home": show_path(layout.root()),
            "home_exists": layout.root().is_dir(),
            "tracks": counts.0,
            "review": counts.1,
            "left_out": counts.2,
            "playlists": counts.3,
            "job": job,
            "notes": self.memory().notes.iter().map(|n| lines(n)).collect::<Vec<_>>(),
            "problem": problem,
        }))
    }

    /// Folder names only, for the folder chooser.
    fn folders(&self, a: FoldersArgs) -> anyhow::Result<Value> {
        let start = a
            .path
            .map(PathBuf::from)
            .unwrap_or_else(|| self.layout().root().to_owned());
        ensure!(start.is_absolute(), "a folder starts with /");
        let dir = start
            .ancestors()
            .find(|p| p.is_dir())
            .unwrap_or(Path::new("/"));
        let entries =
            fs::read_dir(dir).with_context(|| format!("{} cannot be opened", dir.display()))?;
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter(|e| e.path().is_dir())
            // A name that is not text cannot come back from the page unchanged.
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| !n.starts_with('.') && printable(n) == *n)
            .collect();
        names.sort_by_key(|n| n.to_lowercase());
        let folders: Vec<Value> = names
            .iter()
            .map(|n| json!({"name": n, "path": dir.join(n).to_string_lossy()}))
            .collect();
        Ok(json!({
            "path": dir.to_string_lossy(),
            "parent": dir.parent().map(|p| p.to_string_lossy()),
            "folders": folders,
        }))
    }

    fn set_home(&self, a: HomeArgs) -> anyhow::Result<Value> {
        let _job = self.job("Changing the master folder", Stop::No)?;
        let home = PathBuf::from(&a.path);
        ensure!(home.is_absolute(), "a folder starts with /");
        if !home.exists() {
            if !a.create {
                return Ok(json!({"missing": true, "path": show_path(&home)}));
            }
            // One level only: a missing parent means a missing drive or a typing error.
            fs::create_dir(&home).with_context(|| {
                format!(
                    "{} could not be created. Check that its drive is connected",
                    home.display()
                )
            })?;
        }
        ensure!(home.is_dir(), "{} is not a folder", home.display());
        if let Some(dir) = self.config.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(
            &self.config,
            serde_json::to_vec(&Settings { home: home.clone() })?,
        )
        .context("the choice could not be saved")?;
        // The ids on the decks belong to the old library.
        let _quiet = self.quiet();
        self.player.clear();
        let mut memory = self.memory();
        *memory = Memory {
            home,
            serial: memory.serial,
            ..Memory::default()
        };
        Ok(json!({"missing": false}))
    }
}

#[derive(Deserialize)]
struct FoldersArgs {
    path: Option<String>,
}

#[derive(Deserialize)]
struct HomeArgs {
    path: String,
    #[serde(default)]
    create: bool,
}
