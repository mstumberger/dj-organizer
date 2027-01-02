//! Writes out, closes and switches off a stick, so that it can be unplugged.

use std::{fmt, path::PathBuf};

use crate::drive::{self, Drive, Refusal};

#[cfg(unix)]
mod unplug;
#[cfg(unix)]
pub use unplug::eject;

/// How far ejecting got. Everything is written and closed in every case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ejected {
    /// Switched off.
    Off,
    /// Switching off is not possible (`None`), or was tried and failed for the given reason.
    Closed(Option<String>),
}

/// What to tell the user.
impl fmt::Display for Ejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ejected::Off => write!(f, "You can unplug it now."),
            Ejected::Closed(None) => {
                write!(
                    f,
                    "Everything is written and the stick is closed. You can take it out."
                )
            }
            Ejected::Closed(Some(why)) => write!(
                f,
                "Everything is written and the stick is closed, but it could not be switched off \
                 ({why}). Wait until its light stops blinking, then unplug it."
            ),
        }
    }
}

/// Every reason not to eject `drive`; empty means it may be. Ejecting loses nothing, so less
/// stops it than [`drive::judge`]. `protected` is as there.
pub fn refusals(drive: &Drive, protected: &[PathBuf]) -> Vec<Refusal> {
    let mut why = Vec::new();
    if drive.bus != "usb" {
        why.push(Refusal::NotUsb(drive.bus.clone()));
    }
    if drive.system {
        why.push(Refusal::System);
    }
    if drive.identity.size == 0 {
        why.push(Refusal::NoMedium);
    }
    for volume in &drive.volumes {
        if volume.object.is_empty() && !volume.mounts.is_empty() {
            why.push(Refusal::Unknown(volume.device.clone()));
        }
        drive::in_use(volume, protected, &mut why);
    }
    why
}
