//! Updating a program that was installed by the installer for Windows, which Tauri makes with NSIS. It
//! is per user, so nobody is asked for the rights of an administrator.
//!
//! What it does with the switches is in its template, crates/tauri-bundler/src/bundle/windows/nsis/
//! installer.nsi (tag tauri-bundler-v2.11.1): `/S` is the silent mode of NSIS itself, `/UPDATE` keeps
//! shortcuts and settings (`.onInit`), `/R` starts the program afterwards, only in silent or passive
//! mode (`.onInstSuccess`). tauri-plugin-updater uses the same ones (src/config.rs, `nsis_args`). The
//! template installs into the folder of the uninstaller named in the registry
//! (`GetPreviousInstallLocation`), and closes the program when it still runs.
//!
//! While the command line program or the bridge is in use, packaging/windows/hooks.nsh stops the
//! installer before it changes anything and opens the old version again, which says so (`take_news`).

use std::{
    fs::{self, File, OpenOptions},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use winreg::{RegKey, enums::HKEY_CURRENT_USER};

use crate::{
    Fault, Verified,
    install::{Installed, Next, Restart},
};

pub const SWITCHES: [&str; 3] = ["/S", "/UPDATE", "/R"];

/// `UNINSTKEY` of the template; the last part is `productName` in tauri.conf.json.
const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\dj-organizer";
/// Others may read the file, but not write or remove it.
const FILE_SHARE_READ: u32 = 1;

pub struct System {
    /// What the registry says about the uninstaller, in quotes. Tests bring their own.
    pub uninstaller: Option<String>,
}

impl System {
    pub(crate) fn real() -> System {
        let read = || {
            let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(KEY)?;
            key.get_value::<String, _>("UninstallString")
        };
        System {
            uninstaller: read().ok(),
        }
    }

    /// Whether `exe` lies in the folder the installer will install into. With any doubt `false`.
    pub(crate) fn owns(&self, exe: &Path) -> bool {
        let folder = || {
            let named = self.uninstaller.as_deref()?;
            let path = PathBuf::from(named.strip_prefix('"')?.strip_suffix('"')?);
            let file = fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
            (path.is_absolute() && file)
                .then(|| path.parent()?.canonicalize().ok())
                .flatten()
        };
        let own = || {
            let file = fs::symlink_metadata(exe).is_ok_and(|m| m.is_file());
            file.then(|| exe.parent()?.canonicalize().ok()).flatten()
        };
        folder().is_some_and(|f| own() == Some(f))
    }

    pub(crate) fn install(&self, new: Verified, _: Option<&Path>) -> Result<Installed, Fault> {
        Ok(Installed::Ready(Restart(Next::Setup(new))))
    }
}

/// The file, held so that nobody can exchange it while it is checked and started.
fn hold(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

const NOT_STARTED: &str = "The installer could not be started, so nothing was changed. Try again.";

pub(crate) fn start(new: Verified) -> Result<(), &'static str> {
    let held = hold(new.path()).map_err(|_| NOT_STARTED)?;
    if !new.matches(&held) {
        return Err(Fault::Unsafe.text());
    }
    let mut command = Command::new(new.path());
    command
        .args(SWITCHES)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // The new version starts in the same folder, and must be able to remove the one of the download.
    if let Some(home) = dirs::home_dir() {
        command.current_dir(home);
    }
    command.spawn().map_err(|_| NOT_STARTED)?;
    new.leave();
    Ok(())
}
