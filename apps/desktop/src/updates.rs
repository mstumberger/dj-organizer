//! New versions: the check once a day, the download, and the restart into the new version. What is
//! safe to install is decided in `dj_organizer_update`; here is only when it may happen.

use std::{
    fs,
    io::{self, Read},
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow, bail, ensure};
use dj_organizer_update::{
    Engine, Fault, Installed, News, Offer, Restart, Verified, Version,
    check::{RELEASES_URL, due},
    install,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Progress, Report, Stop, desk::write_whole, lines, locked, settings, show_path};

/// Set by the program for itself (see `draw_without_graphics_card` in main.rs). Neither a new version
/// nor the web browser may get them.
pub const DRAWING: [&str; 5] = [
    "DJ_ORGANIZER_DRAWING",
    "WEBKIT_DISABLE_COMPOSITING_MODE",
    "WEBKIT_DISABLE_DMABUF_RENDERER",
    "LIBGL_ALWAYS_SOFTWARE",
    "__EGL_VENDOR_LIBRARY_FILENAMES",
];

const AUTO: &str = "update_auto";
const CHECKED: &str = "update_checked";
const KNOWN: &str = "update_known";
/// The set that was open in the set builder, for one restart.
const OPEN_SET: &str = "open-set.json";
const MOST_SET: u64 = 8 * 1024 * 1024;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
pub(crate) struct Updates {
    engine: Option<Arc<Engine>>,
    now: Now,
    cancel: AtomicBool,
    state: Mutex<State>,
}

struct Now(fn() -> i64);

impl Default for Now {
    fn default() -> Self {
        Self(seconds)
    }
}

/// Seconds since 1970.
fn seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Default)]
struct State {
    offer: Option<Offer>,
    /// A download or an installation is under way.
    busy: bool,
    /// Downloaded and checked; the installation was refused because something runs.
    ready: Option<Verified>,
    /// Only the restart is missing.
    installed: Option<Waiting>,
    /// The program is to end now.
    go: Option<Waiting>,
    news: Option<News>,
}

struct Waiting {
    restart: Restart,
    version: Version,
    notes: String,
}

#[derive(Deserialize)]
pub(crate) struct CheckArgs {
    /// Not asked for by the user: only when it is switched on and time, and errors stay quiet.
    #[serde(default)]
    daily: bool,
}

#[derive(Deserialize)]
pub(crate) struct AutoArgs {
    on: bool,
}

#[derive(Deserialize)]
pub(crate) struct InstallArgs {
    /// The one the user was shown.
    version: String,
    /// What is open in the set builder; comes back after the restart.
    #[serde(default)]
    set: Value,
}

#[derive(Deserialize)]
pub(crate) struct RestartArgs {
    #[serde(default)]
    set: Value,
}

/// Ends `busy` also when something fails.
struct Busy<'a>(&'a Mutex<State>);

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        locked(self.0).busy = false;
    }
}

fn said(fault: Fault) -> anyhow::Error {
    anyhow!(fault.text())
}

impl App {
    /// With updates. `engine` is `None` where there are no releases; then nothing is offered.
    pub fn with_updates(mut self, engine: Option<Engine>) -> Self {
        let Some(engine) = engine else { return self };
        let engine = Arc::new(engine);
        self.updates.state = Mutex::new(State {
            news: install::take_news(self.config_dir(), engine.current),
            ..State::default()
        });
        self.updates.engine = Some(engine.clone());
        if !engine.clean() {
            // On Windows the installer that has just started us may still be ending.
            std::thread::spawn(move || {
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_secs(3));
                    if engine.clean() {
                        break;
                    }
                }
            });
        }
        self
    }

    /// Updates over the real network.
    pub fn real_updates() -> Option<Engine> {
        Engine::real(VERSION)
    }

    fn config_dir(&self) -> &Path {
        self.config.parent().unwrap_or(Path::new(""))
    }

    fn engine(&self) -> anyhow::Result<Arc<Engine>> {
        let engine = self.updates.engine.clone();
        engine.context("There are no updates for this system.")
    }

    fn checks_by_itself(&self) -> bool {
        settings::load(&self.config, AUTO) != Some(Value::Bool(false))
    }

    /// The version that runs, and everything the page shows about a new one.
    pub(crate) fn update_view(&self) -> Value {
        let state = locked(&self.updates.state);
        let engine = self.updates.engine.as_deref();
        let known = || {
            let known = settings::load(&self.config, KNOWN)?;
            Version::parse(known.as_str()?)
        };
        let newer = state.offer.as_ref().map(|o| o.version).or_else(known);
        let newer = newer.filter(|v| engine.is_some_and(|e| *v > e.current));
        json!({
            "version": engine.map_or(VERSION.to_owned(), |e| e.current.to_string()),
            "on": engine.is_some(),
            "auto": self.checks_by_itself(),
            "newer": newer.map(|v| v.to_string()),
            "offer": state.offer.as_ref().zip(engine).map(|(o, e)| json!({
                "version": o.version.to_string(),
                "notes": o.notes,
                "bytes": o.size,
                "why_not": e.hindrance(o).map(Fault::text),
            })),
            "password": cfg!(target_os = "linux"),
            "installed": state.installed.as_ref().map(|w| w.version.to_string()),
            "page": RELEASES_URL,
            "news": state.news.as_ref().map(|n| match n {
                News::Updated(notes) => json!({"updated": true, "notes": notes}),
                News::NotInstalled(v) => json!({"updated": false, "version": v.to_string()}),
            }),
        })
    }

    pub(crate) fn update_seen(&self) -> Value {
        locked(&self.updates.state).news = None;
        Value::Null
    }

    pub(crate) fn update_auto(&self, a: AutoArgs) -> anyhow::Result<Value> {
        settings::save(&self.config, AUTO, json!(a.on)).context("the choice could not be saved")?;
        Ok(self.update_view())
    }

    pub(crate) fn update_check(&self, a: CheckArgs) -> anyhow::Result<Value> {
        let now = (self.updates.now.0)();
        if a.daily {
            let last = settings::load(&self.config, CHECKED).and_then(|v| v.as_i64());
            let wanted = self.updates.engine.is_some() && self.checks_by_itself();
            if !wanted || !due(last.unwrap_or(0), now) {
                return Ok(self.update_view());
            }
        }
        let found = self.engine()?.check();
        // Without a connection the next start tries again.
        if found != Err(Fault::Offline) {
            settings::save(&self.config, CHECKED, json!(now))?;
        }
        match found {
            Ok(offer) => {
                let known = offer.as_ref().map(|o| o.version.to_string());
                settings::save(&self.config, KNOWN, json!(known))?;
                locked(&self.updates.state).offer = offer;
            }
            Err(fault) if a.daily => {
                if fault != Fault::Offline {
                    eprintln!("The check for a new version: {}", fault.text());
                }
            }
            Err(fault) => return Err(said(fault)),
        }
        Ok(self.update_view())
    }

    pub(crate) fn update_cancel(&self) -> Value {
        self.updates.cancel.store(true, SeqCst);
        Value::Null
    }

    /// An update ends the program, so neither music nor a job may run.
    fn silent(&self) -> anyhow::Result<()> {
        let playing = self.player.mixing() || self.player.decks().iter().any(|d| d.playing);
        ensure!(!playing, "Music is playing. Stop it first, then update.");
        Ok(())
    }

    pub(crate) fn update_install(
        &self,
        a: InstallArgs,
        report: &mut Report,
    ) -> anyhow::Result<Value> {
        let engine = self.engine()?;
        let (offer, ready) = {
            let mut state = locked(&self.updates.state);
            ensure!(!state.busy, "The update is already running.");
            ensure!(
                state.installed.is_none(),
                "The new version is ready. Restart dj-organizer."
            );
            let offer = state.offer.clone();
            let offer = offer
                .filter(|o| o.version.to_string() == a.version)
                .context("This version is not offered any more. Check for updates again.")?;
            state.busy = true;
            (offer, state.ready.take())
        };
        let _busy = Busy(&self.updates.state);
        if let Some(why) = engine.hindrance(&offer) {
            return Err(said(why));
        }
        let keep = |new: Verified| locked(&self.updates.state).ready = Some(new);
        let ready = ready.filter(|r| r.version() == offer.version);
        // Said before a long download, and asked again after it.
        let free = self
            .silent()
            .and_then(|()| self.job("Updating", Stop::No).map(drop));
        if let Err(why) = free {
            ready.into_iter().for_each(keep);
            return Err(why);
        }

        let new = match ready {
            Some(new) => new,
            None => {
                self.updates.cancel.store(false, SeqCst);
                let mut told = None;
                let step = &mut |done: u64, total: u64| {
                    let percent = done * 100 / total.max(1);
                    if told.replace(percent) != Some(percent) {
                        report(Progress {
                            step: "Downloading".into(),
                            done: done as usize,
                            total: total as usize,
                            ..Progress::default()
                        });
                    }
                };
                match engine.download(&offer, &self.updates.cancel, step) {
                    Ok(new) => new,
                    Err(Fault::Cancelled) => return Ok(json!({"cancelled": true})),
                    Err(fault) => return Err(said(fault)),
                }
            }
        };

        // Saving corrected grids is a job itself.
        self.finish();
        let job = self.silent().and_then(|()| {
            // Nothing may start while the system installs, and the window stays open.
            self.job("Updating", Stop::KeepWindow)
        });
        let job = match job {
            Ok(job) => job,
            Err(why) => {
                keep(new);
                bail!("{why:#} The new version is downloaded and waits.");
            }
        };
        report(Progress {
            step: "Installing".into(),
            ..Progress::default()
        });
        let version = new.version();
        let restart = match engine.install(new).map_err(said)? {
            Installed::Ready(restart) => restart,
            Installed::Saved(path, why) => return Ok(by_hand(&path, why.text())),
        };
        drop(job);
        locked(&self.updates.state).installed = Some(Waiting {
            restart,
            version,
            notes: offer.notes,
        });
        self.update_restart(RestartArgs { set: a.set })
    }

    /// Saves everything and lets the window end the program. While something runs, the new version
    /// waits.
    pub(crate) fn update_restart(&self, a: RestartArgs) -> anyhow::Result<Value> {
        self.finish();
        // A controller may have started the music while the system asked for the password.
        let free = self
            .silent()
            .and_then(|()| self.job("Updating", Stop::No).map(drop));
        if let Err(why) = free {
            return Ok(json!({"waits": lines(&format!("{why:#}"))}));
        }
        let mut state = locked(&self.updates.state);
        let waiting = state.installed.take();
        let waiting = waiting.context("There is no new version to start.")?;
        if a.set.is_object()
            && let Err(e) = serde_json::to_vec(&a.set)
                .map_err(io::Error::from)
                .and_then(|b| write_whole(&self.config_dir().join(OPEN_SET), &b))
        {
            state.installed = Some(waiting);
            return Err(anyhow!(e).context("The open set could not be kept, so nothing was done"));
        }
        install::remember_news(self.config_dir(), waiting.version, &waiting.notes);
        state.go = Some(waiting);
        Ok(json!({"restarts": true}))
    }

    /// Once, when the program is to end and the new version to start.
    pub fn take_restart(&self) -> Option<Restart> {
        locked(&self.updates.state).go.take().map(|w| w.restart)
    }

    /// The new version did not start, and this program goes on.
    pub fn restart_failed(&self) {
        let _ = fs::remove_file(self.config_dir().join(OPEN_SET));
        if cfg!(windows) {
            // There nothing was installed.
            let _ = install::take_news(self.config_dir(), Version(0, 0, 0));
        }
    }

    /// The set that was open before the update. Gives it once.
    pub(crate) fn kept_set(&self) -> Value {
        let path = self.config_dir().join(OPEN_SET);
        let mut bytes = Vec::new();
        let read = fs::File::open(&path).and_then(|f| f.take(MOST_SET).read_to_end(&mut bytes));
        if read.is_err() {
            return Value::Null;
        }
        let _ = fs::remove_file(path);
        serde_json::from_slice(&bytes).unwrap_or_default()
    }

    /// Opens the page for a download by hand. The address is a constant.
    pub(crate) fn update_page(&self) -> anyhow::Result<Value> {
        let mut browser = if cfg!(windows) {
            let mut c = Command::new("rundll32");
            c.arg("url.dll,FileProtocolHandler");
            c
        } else {
            Command::new("xdg-open")
        };
        browser.arg(RELEASES_URL).stdin(Stdio::null());
        for name in DRAWING {
            browser.env_remove(name);
        }
        let mut child = browser
            .spawn()
            .map_err(|_| anyhow!("The web browser could not be opened. Go to {RELEASES_URL}"))?;
        std::thread::spawn(move || child.wait());
        Ok(Value::Null)
    }
}

fn by_hand(path: &Path, why: &str) -> Value {
    #[cfg(target_os = "linux")]
    let command = path
        .file_name()
        .map(|n| dj_organizer_update::deb::by_hand(&n.to_string_lossy()));
    #[cfg(not(target_os = "linux"))]
    let command: Option<String> = None;
    json!({"saved": show_path(path), "why": why, "command": command})
}

#[cfg(test)]
impl App {
    pub(crate) fn updates_at(mut self, now: fn() -> i64) -> Self {
        self.updates.now = Now(now);
        self
    }
}
