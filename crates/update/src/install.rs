//! What happens with a checked file, the start of the new version, and what is told after it.

use std::{ffi::OsString, fs, path::Path, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Engine, Fault, Verified, Version, check::plain_notes};

/// Why the system did not install the package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The password window was closed, or the user may not do this.
    Cancelled,
    /// The system has no program that asks for the password.
    NoPrompt,
    Failed,
}

impl Refusal {
    /// A sentence for the user.
    pub fn text(self) -> &'static str {
        match self {
            Refusal::Cancelled => {
                "The installation was not confirmed with the password, so nothing was changed."
            }
            Refusal::NoPrompt => {
                "The system cannot ask for the password here, so nothing was changed."
            }
            Refusal::Failed => "The system could not install the new version.",
        }
    }
}

pub enum Installed {
    /// The new version is there, or its installer is ready to run. Starts when this program ends.
    Ready(Restart),
    /// Not installed. The checked package is here.
    Saved(PathBuf, Refusal),
}

pub(crate) fn install(engine: &Engine, new: Verified) -> Result<Installed, Fault> {
    if !new.unchanged() {
        return Err(Fault::Unsafe);
    }
    engine.system.install(new, engine.downloads.as_deref())
}

/// The last step, done when everything of the user is saved.
pub struct Restart(pub(crate) Next);

pub(crate) enum Next {
    /// The system has installed it; this program is the new version now.
    #[cfg(target_os = "linux")]
    Start(PathBuf),
    /// The installer replaces this program once it has ended, and starts the new version.
    #[cfg(windows)]
    Setup(Verified),
}

impl Restart {
    /// `Ok`: end this program now. `without` are variables of this process that the new version must
    /// not get. The error is a sentence for the user.
    pub fn start(self, args: &[OsString], without: &[&str]) -> Result<(), &'static str> {
        match self.0 {
            #[cfg(target_os = "linux")]
            Next::Start(program) => crate::deb::start(&program, args, without),
            #[cfg(windows)]
            Next::Setup(new) => {
                // The installer starts the program as the user does, from the start menu.
                let _ = (args, without);
                crate::setup::start(new)
            }
        }
    }
}

// ---- told once after the update

const NEWS_FILE: &str = "update.json";
const MAX_NEWS: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Kept {
    version: String,
    notes: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum News {
    /// This version is new; its notes.
    Updated(String),
    /// This version was to be installed, and is not.
    NotInstalled(Version),
}

/// Written just before the new version starts. An update is good without it too.
pub fn remember_news(dir: &Path, version: Version, notes: &str) {
    let kept = Kept {
        version: version.to_string(),
        notes: notes.to_owned(),
    };
    if let Ok(bytes) = serde_json::to_vec(&kept) {
        let new = dir.join("update.json.new");
        let _ = fs::write(&new, bytes).and_then(|()| fs::rename(&new, dir.join(NEWS_FILE)));
    }
}

/// Gives it once.
pub fn take_news(dir: &Path, current: Version) -> Option<News> {
    use std::io::Read;

    let path = dir.join(NEWS_FILE);
    let mut bytes = Vec::new();
    let read = fs::File::open(&path).and_then(|f| f.take(MAX_NEWS).read_to_end(&mut bytes));
    let _ = fs::remove_file(&path);
    read.ok()?;
    let kept: Kept = serde_json::from_slice(&bytes).ok()?;
    let version = Version::parse(&kept.version)?;
    if version == current {
        Some(News::Updated(plain_notes(&kept.notes)))
    } else {
        (version > current).then_some(News::NotInstalled(version))
    }
}
