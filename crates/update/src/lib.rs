//! Updating the program: check, download, signature, installation.
//!
//! SECURITY: everything from the network (the answer about the release, the list of sums, the
//! signature, the file, redirects) is untrusted. Only a file whose sum is in the list signed by the
//! owner of the key in `public-key.txt` is installed, and only when the signed version is higher than
//! ours. Without a key, or with any doubt, nothing is installed.
//!
//! The program never replaces its own files. On Linux the system installs the package (`deb`), on
//! Windows the installer does (`setup`), and only over a program that they installed.

pub mod check;
#[cfg(target_os = "linux")]
pub mod deb;
pub mod download;
pub mod install;
pub mod net;
#[cfg(windows)]
pub mod setup;
pub mod sign;
pub mod version;

#[cfg(target_os = "linux")]
pub use deb::System;
#[cfg(windows)]
pub use setup::System;

pub use check::{Kind, Offer};
pub use download::Verified;
pub use install::{Installed, News, Refusal, Restart};
pub use version::Version;

use std::{
    path::PathBuf,
    sync::{Mutex, atomic::AtomicBool},
};

/// Why an update did not work. No text from the network, so that nobody can plant any in the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    Offline,
    /// Too many questions from this address.
    Busy,
    /// There is no release.
    Missing,
    /// The answer is not what it must be.
    Answer,
    /// The download was cut off.
    Broken,
    /// The signature, the version or the sum is wrong.
    Unsafe,
    /// There is no key in this program, or the release is not signed.
    Unsigned,
    /// This program was not put here by the package or the installer.
    Foreign,
    Disk,
    Cancelled,
}

impl Fault {
    /// A sentence for the user.
    pub fn text(self) -> &'static str {
        match self {
            Fault::Offline => "The update server cannot be reached. Check the internet connection.",
            Fault::Busy => "The update server is busy. Try again in an hour.",
            Fault::Missing => "No release was found. Try again later.",
            Fault::Answer => {
                "The answer about the new version could not be understood. Try again later."
            }
            Fault::Broken => "The download was cut off. Try again.",
            Fault::Unsafe => "The update is not safe, so it was not installed.",
            Fault::Unsigned => {
                "dj-organizer cannot install this version by itself. Download it from the release page."
            }
            Fault::Foreign => {
                "This copy of dj-organizer was not put here by its installer, so it does not replace itself. Download the new version from the release page."
            }
            Fault::Disk => "The new version could not be saved. Check the free space on the disk.",
            Fault::Cancelled => "The download was cancelled.",
        }
    }
}

/// Everything updating needs from outside; tests bring their own.
pub struct Engine {
    pub net: Box<dyn net::Net>,
    /// `None`: nothing is ever installed.
    pub key: Option<sign::PublicKey>,
    pub current: Version,
    pub kind: Kind,
    /// The program that runs, if it is known.
    pub exe: Option<PathBuf>,
    /// Where the private folder for a download is made.
    pub cache: PathBuf,
    /// Where a checked package waits when the system did not install it.
    pub downloads: Option<PathBuf>,
    pub system: System,
    /// One download at a time: a cancelled one must first remove its file.
    pub loading: Mutex<()>,
}

impl Engine {
    /// The real network and paths. `None` where there is no release for this system. `current` is the
    /// version of the program that asks.
    pub fn real(current: &str) -> Option<Engine> {
        Some(Engine {
            net: Box::<net::Https>::default(),
            key: sign::built_in_key(),
            current: Version::parse(current)?,
            kind: Kind::here()?,
            // Asked for at the start: after the update the system would name the old file.
            exe: std::env::current_exe().ok(),
            cache: dirs::cache_dir()?,
            downloads: dirs::download_dir(),
            system: System::real(),
            loading: Mutex::default(),
        })
    }

    /// Asks for the newest release. `None`: there is no newer one.
    pub fn check(&self) -> Result<Option<Offer>, Fault> {
        let mut offer = check::check(self.net.as_ref(), self.current, self.kind)?;
        // Asking the system takes time, so only when there is something new.
        if let Some(offer) = &mut offer {
            offer.ours = self.exe.as_ref().is_some_and(|exe| self.system.owns(exe));
        }
        Ok(offer)
    }

    /// Why this program may not install the release by itself.
    pub fn hindrance(&self, offer: &Offer) -> Option<Fault> {
        if self.key.is_none() || !offer.signed {
            Some(Fault::Unsigned)
        } else if !offer.ours {
            Some(Fault::Foreign)
        } else {
            None
        }
    }

    pub fn download(
        &self,
        offer: &Offer,
        cancel: &AtomicBool,
        progress: &mut dyn FnMut(u64, u64),
    ) -> Result<Verified, Fault> {
        let _one = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        download::download(self, offer, cancel, progress)
    }

    /// On Linux this waits for the password and the end of the installation.
    pub fn install(&self, new: Verified) -> Result<Installed, Fault> {
        install::install(self, new)
    }

    /// Removes what an interrupted update left. `false`: something is still there.
    pub fn clean(&self) -> bool {
        let _one = self.loading.lock().unwrap_or_else(|e| e.into_inner());
        download::clean(&self.cache)
    }
}
