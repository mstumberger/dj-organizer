//! dj-organizer window: every decision is made here or in the crates, the page only asks.

mod copies;
mod cues;
mod decks;
mod desk;
mod dups;
mod grids;
mod hands;
mod jobs;
mod library;
mod playlists;
mod same;
mod setlists;
mod sets;
mod setsearch;
mod settings;
mod styles;
mod tags;
mod updates;
mod usb;

#[cfg(test)]
mod cue_tests;
#[cfg(test)]
mod deck_tests;
#[cfg(test)]
mod hand_tests;
#[cfg(test)]
mod set_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod update_tests;

use std::{
    any::Any,
    fs,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Context, ensure};
use dj_organizer_core::{
    MasterLayout,
    paths::{default_home, folder, plain, typed},
    rusqlite::{Connection, OpenFlags},
};
use dj_organizer_dedupe::{Session, plan::Plan};
use dj_organizer_export::names::{printable, printable_path};
use dj_organizer_midi::{Hub, NoPorts};
use dj_organizer_player::Player;
use dj_organizer_usb::drive::Drive;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

pub use dj_organizer_midi::SystemPorts;
pub use dj_organizer_player::{SoundCard, Speaker};
pub(crate) use jobs::Stop;
pub use updates::DRAWING;
pub use usb::{Disks, System};

/// The list of drives, in the place of a path. Only Windows has more than one top.
const DRIVES: &str = "This PC";

#[derive(Debug, Clone, Default, Serialize)]
pub struct Progress {
    pub step: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
    /// A track that has just been analysed, as the table shows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub row: Option<Value>,
    /// Analyses asked for that have not started.
    pub waiting: usize,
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
            ..Progress::default()
        });
    }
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
    pub(crate) desk: Arc<desk::Desk>,
    pub(crate) hub: Hub,
    memory: Mutex<Memory>,
    jobs: Mutex<jobs::Jobs>,
    /// Stops the scan or the job that runs alone.
    cancel: AtomicBool,
    /// Counts set searches; only the newest goes on.
    pub(crate) searches: AtomicU64,
    /// The tracks of the open search box of the set builder.
    finder: Mutex<Option<setsearch::Finder>>,
    stop_analysis: AtomicBool,
    stop_copy: AtomicBool,
    updates: updates::Updates,
    /// The most tracks analysed at once, from the cores and the memory free at the start.
    most_workers: usize,
    /// Tracks analysed at once; the user can change it while an analysis runs.
    workers: AtomicUsize,
}

/// How many tracks are analysed at once, in desktop.json.
const AT_ONCE: &str = "analyse_at_once";

#[derive(Deserialize)]
struct AtOnce {
    tracks: usize,
}

struct Cancelled;

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Deserialize)]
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
            .unwrap_or_else(default_home);
        let player = Arc::new(Player::new(speaker));
        let most_workers = dj_organizer_analysis::default_workers();
        let workers = settings::load(&config, AT_ONCE)
            .and_then(|v| v.as_u64())
            .map_or(most_workers.div_ceil(2), |n| n as usize)
            .clamp(1, most_workers);
        let dir = config.parent().unwrap_or(Path::new("")).to_owned();
        Self {
            config,
            disks,
            desk: Arc::new(desk::Desk::new(player.clone(), dir)),
            hub: Hub::new(Box::new(NoPorts), |_, _| {}),
            player,
            files: Arc::default(),
            memory: Mutex::new(Memory {
                home: folder(home),
                ..Memory::default()
            }),
            jobs: Mutex::default(),
            cancel: AtomicBool::new(false),
            searches: AtomicU64::new(0),
            finder: Mutex::default(),
            stop_analysis: AtomicBool::new(false),
            stop_copy: AtomicBool::new(false),
            updates: updates::Updates::default(),
            most_workers,
            workers: AtomicUsize::new(workers),
        }
    }

    #[cfg(windows)]
    pub fn default_config() -> PathBuf {
        let base = std::env::var_os("APPDATA").map(PathBuf::from);
        base.unwrap_or_default().join("dj-organizer/desktop.json")
    }

    #[cfg(unix)]
    pub fn default_config() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .unwrap_or_default();
        base.join("dj-organizer/desktop.json")
    }

    /// The one entry of the page.
    pub fn dispatch(&self, cmd: &str, a: Value, report: &mut Report) -> Result<Value, String> {
        let result = match cmd {
            "state" => self.state(),
            "dismiss_notes" => {
                self.memory().notes.clear();
                Ok(Value::Null)
            }
            "cancel" => Ok(self.cancel_job(a["what"].as_str())),
            "folders" => args(a).and_then(|a| self.folders(a)),
            "set_home" => args(a).and_then(|a| self.set_home(a)),
            "scan" => args(a).and_then(|a| self.scan(a, report)),
            "tracks" => args(a).and_then(|a| self.tracks(a)),
            "styles" => self.styles(),
            "find_copies" => self.find_copies(report),
            "one_of_each" => args(a).and_then(|a| self.one_of_each(a)),
            "track_ids" => args(a).and_then(|a| self.track_ids(a)),
            "analysis_choices" => self.analysis_choices(),
            "edit_track" => args(a).and_then(|a| self.edit_track(a)),
            "analyse_at_once" => args(a).and_then(|a| self.analyse_at_once(a)),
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
            "add_to_playlist" => args(a).and_then(|a| self.add_to_playlist(a)),
            "remove_from_playlist" => args(a).and_then(|a| self.remove_from_playlist(a)),
            "build_set" => args(a).and_then(|a| self.build_set(a)),
            "save_set" => args(a).and_then(|a| self.save_set(a)),
            "set_sources" => args(a).and_then(|a| self.set_sources(a)),
            "check_set" => args(a).and_then(|a| self.check_set(a)),
            "set_search" => args(a).and_then(|a| self.set_search(a)),
            "saved_sets" => self.saved_sets(),
            "open_playlist" => args(a).and_then(|a| self.open_playlist(a)),
            "open_list_file" => args(a).and_then(|a| self.open_list_file(a)),
            "open_set" => args(a).and_then(|a| self.open_set(a)),
            "tags" => self.tags(),
            "tags_of" => args(a).and_then(|a| self.tags_of(a)),
            "tag_create" => args(a).and_then(|a| self.tag_create(a)),
            "tag_rename" => args(a).and_then(|a| self.tag_rename(a)),
            "tag_merge" => args(a).and_then(|a| self.tag_merge(a)),
            "tag_delete" => args(a).and_then(|a| self.tag_delete(a)),
            "tag_set" => args(a).and_then(|a| self.tag_set(a)),
            "tag_accept" => args(a).and_then(|a| self.tag_accept(a)),
            "tag_refuse" => args(a).and_then(|a| self.tag_refuse(a)),
            "tag_suggest" => self.tag_suggest(),
            "tag_tracks" => args(a).and_then(|a| self.tag_tracks(a)),
            "deck_load" => args(a).and_then(|a| self.deck_load(a)),
            "deck_info" => args(a).and_then(|a| self.deck_info(a)),
            "deck" => args(a).and_then(|a| self.deck(a)),
            "mixer" => args(a).and_then(|a| self.mixer(a)),
            "deck_cues" => args(a).and_then(|a| self.deck_cues(a)),
            "deck_wave" => args(a).and_then(|a| self.deck_wave(a)),
            "mixer_choices" => args(a).and_then(|a| self.mixer_choices(a)),
            "midi" => Ok(self.midi_view()),
            "midi_learn" => args(a).and_then(|a| self.midi_learn(a)),
            "midi_answer" => args(a).and_then(|a| self.midi_answer(a)),
            "midi_forget" => args(a).and_then(|a| self.midi_forget(a)),
            "midi_change" => args(a).and_then(|a| self.midi_change(a)),
            "player" => Ok(self.player_view()),
            "player_stop" => Ok(self.player_stop()),
            "mix_start" => args(a).and_then(|a| self.mix_start(a)),
            "mix_leave" => Ok(self.mix_leave()),
            "mix_step" => args(a).and_then(|a| self.mix_step(a)),
            "usb_drives" => self.usb_drives(),
            "format" => args(a).and_then(|a| self.format(a, report)),
            "eject" => args(a).and_then(|a| self.eject(a, report)),
            "export" => args(a).and_then(|a| self.export(a, report)),
            "export_files" => args(a).and_then(|a| self.export_files(a, report)),
            "update" => Ok(self.update_view()),
            "update_seen" => Ok(self.update_seen()),
            "update_auto" => args(a).and_then(|a| self.update_auto(a)),
            "update_check" => args(a).and_then(|a| self.update_check(a)),
            "update_cancel" => Ok(self.update_cancel()),
            "update_install" => args(a).and_then(|a| self.update_install(a, report)),
            "update_restart" => args(a).and_then(|a| self.update_restart(a)),
            "update_page" => self.update_page(),
            "kept_set" => Ok(self.kept_set()),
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

    /// Takes effect at once, also for the analysis that runs.
    fn analyse_at_once(&self, a: AtOnce) -> anyhow::Result<Value> {
        let n = a.tracks.clamp(1, self.most_workers);
        self.workers.store(n, Ordering::SeqCst);
        settings::save(&self.config, AT_ONCE, json!(n)).context("the choice could not be saved")?;
        Ok(json!(n))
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
        let job = self.job_name();
        Ok(json!({
            "home": show_path(layout.root()),
            "at_once": self.workers.load(Ordering::SeqCst),
            "most_at_once": self.most_workers,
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

    /// Whether the master folder holds music the library knows nothing about.
    fn worth_scanning(&self) -> anyhow::Result<bool> {
        let layout = self.layout();
        if let Some(c) = self.read()?
            && c.query_row("SELECT EXISTS(SELECT 1 FROM files)", [], |r| r.get(0))?
        {
            return Ok(false);
        }
        Ok(dj_organizer_scan::holds_audio(
            layout.root(),
            &library::not_scanned(&layout),
            Duration::from_secs(3),
        ))
    }

    /// Folder names, and playlist files where they are asked for, for the choosers.
    fn folders(&self, a: FoldersArgs) -> anyhow::Result<Value> {
        let start = match a.path {
            // The page starts at "/" or below it when it knows no better place.
            Some(p) if cfg!(windows) && (p == DRIVES || p.starts_with('/')) => return drives(),
            Some(p) => typed(&p),
            None => self.layout().root().to_owned(),
        };
        ensure!(start.is_absolute(), NOT_WHOLE);
        let found = start.ancestors().find(|p| p.is_dir());
        if cfg!(windows) && found.is_none() {
            return drives();
        }
        let dir = found.unwrap_or(Path::new("/"));
        let entries: Vec<fs::DirEntry> = fs::read_dir(dir)
            .with_context(|| format!("{} cannot be opened", dir.display()))?
            .filter_map(Result::ok)
            .collect();
        let named = |wanted: &dyn Fn(&Path) -> bool| -> Vec<Value> {
            let mut names: Vec<String> = entries
                .iter()
                .filter(|e| wanted(&e.path()))
                // A name that is not text cannot come back from the page unchanged.
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.') && printable(n) == *n)
                // The bin and other folders of Windows itself.
                .filter(|n| !(cfg!(windows) && n.starts_with('$')))
                .collect();
            names.sort_by_key(|n| n.to_lowercase());
            let row =
                |n: &String| json!({"name": n, "path": plain(&dir.join(n).to_string_lossy())});
            names.iter().map(row).collect()
        };
        let folders = named(&|p| p.is_dir());
        let lists = if a.lists {
            named(&|p| setlists::is_list(p) && p.is_file())
        } else {
            Vec::new()
        };
        Ok(json!({
            "path": plain(&dir.to_string_lossy()),
            "parent": match dir.parent() {
                None if cfg!(windows) => Some(DRIVES.to_owned()),
                up => up.map(|p| plain(&p.to_string_lossy())),
            },
            "folders": folders,
            "lists": lists,
        }))
    }

    fn set_home(&self, a: HomeArgs) -> anyhow::Result<Value> {
        self.save_grids(true);
        self.save_cues(true);
        let _job = self.job("Changing the master folder", Stop::No)?;
        let home = typed(&a.path);
        ensure!(home.is_absolute(), NOT_WHOLE);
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
        let home = folder(home);
        let kept = home.to_str().context("the name is not valid text")?;
        settings::save(&self.config, "home", plain(kept).into())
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
        drop(memory);
        Ok(json!({"missing": false, "offer_scan": self.worth_scanning()?}))
    }
}

const NOT_WHOLE: &str = if cfg!(windows) {
    r"a folder starts with its drive, for example D:\Music"
} else {
    "a folder starts with /"
};

/// The drives, as the folders of a place above them.
fn drives() -> anyhow::Result<Value> {
    let folders: Vec<Value> = dj_organizer_usb::mounts::drives()?
        .iter()
        .map(|(path, label)| {
            let path = show_path(path);
            let name = [path.clone(), printable(label)].join(" ");
            json!({"name": name.trim_end(), "path": path})
        })
        .collect();
    Ok(json!({"path": DRIVES, "parent": null, "folders": folders, "lists": []}))
}

#[derive(Deserialize)]
struct FoldersArgs {
    path: Option<String>,
    /// Also the playlist files.
    #[serde(default)]
    lists: bool,
}

#[derive(Deserialize)]
struct HomeArgs {
    path: String,
    #[serde(default)]
    create: bool,
}
