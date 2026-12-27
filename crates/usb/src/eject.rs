//! Writes out, closes and switches off a stick, so that it can be unplugged.

use std::{
    fmt,
    path::{Path, PathBuf},
};

use anyhow::{Context, anyhow, ensure};

use crate::{
    drive::{self, Drive, Identity, Refusal, Volume},
    mounts, printable,
    udisks::Udisks,
};

const BUSY: &str = "org.freedesktop.UDisks2.Error.DeviceBusy";
const NOT_READY: &str = "The stick is not ready to be unplugged";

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

/// What ejecting needs from the disk service, so that tests can script it.
trait Disk {
    fn drives(&self) -> anyhow::Result<Vec<Drive>>;
    fn flush(&self, mount: &Path) -> anyhow::Result<()>;
    fn unmount(&self, volume: &Volume) -> anyhow::Result<()>;
    fn power_off(&self, drive_object: &str) -> anyhow::Result<()>;
}

impl Disk for Udisks {
    fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        Udisks::drives(self)
    }

    fn flush(&self, mount: &Path) -> anyhow::Result<()> {
        mounts::flush(mount)
    }

    fn unmount(&self, volume: &Volume) -> anyhow::Result<()> {
        Udisks::unmount(self, volume)
    }

    fn power_off(&self, drive_object: &str) -> anyhow::Result<()> {
        Udisks::power_off(self, drive_object)
    }
}

/// Ejects the drive the user was shown. An error means it must not be unplugged yet.
pub fn eject(udisks: &Udisks, shown: &Identity, protected: &[PathBuf]) -> anyhow::Result<Ejected> {
    run(udisks, shown, protected)
}

fn run(disk: &dyn Disk, shown: &Identity, protected: &[PathBuf]) -> anyhow::Result<Ejected> {
    let (drive, all) = close(disk, shown, protected).context(NOT_READY)?;
    let shared = all.iter().any(|other| {
        other.identity != *shown
            && (other.identity.drive_object == shown.drive_object
                || (!drive.sibling.is_empty() && other.sibling == drive.sibling))
    });
    if !drive.can_power_off || shared {
        return Ok(Ejected::Closed(None));
    }
    let Err(e) = disk.power_off(&shown.drive_object) else {
        return Ok(Ejected::Off);
    };
    // It may have failed because something opened the stick again just before.
    let (drive, _) = current(disk, shown, protected).context(NOT_READY)?;
    closed(&drive).context(NOT_READY)?;
    Ok(Ejected::Closed(Some(printable(&format!("{e:#}")))))
}

fn closed(drive: &Drive) -> anyhow::Result<()> {
    match drive.volumes.iter().flat_map(|v| &v.mounts).next() {
        None => Ok(()),
        Some(mount) => Err(anyhow!(
            "it was opened again at {}. Eject again.",
            printable(&mount.display().to_string())
        )),
    }
}

/// The same drive as shown, still allowed to be ejected, and every drive beside it.
fn current(
    disk: &dyn Disk,
    shown: &Identity,
    protected: &[PathBuf],
) -> anyhow::Result<(Drive, Vec<Drive>)> {
    let all = disk.drives()?;
    let drive = all
        .iter()
        .find(|d| d.identity == *shown)
        .context("the drive changed since it was shown")?
        .clone();
    let why = refusals(&drive, protected);
    ensure!(why.is_empty(), "{}", drive::reasons(&why));
    Ok((drive, all))
}

/// Writes everything out and unmounts every volume.
fn close(
    disk: &dyn Disk,
    shown: &Identity,
    protected: &[PathBuf],
) -> anyhow::Result<(Drive, Vec<Drive>)> {
    let (drive, _) = current(disk, shown, protected)?;
    for mount in drive.volumes.iter().flat_map(|v| &v.mounts) {
        disk.flush(mount)?;
    }
    for volume in &drive.volumes {
        let Some(mount) = volume.mounts.first() else {
            continue;
        };
        disk.unmount(volume).map_err(|e| explain(e, mount))?;
    }
    let (drive, all) = current(disk, shown, protected)?;
    closed(&drive)?;
    Ok((drive, all))
}

fn explain(error: anyhow::Error, mount: &Path) -> anyhow::Error {
    match error.downcast_ref::<zbus::Error>() {
        Some(zbus::Error::MethodError(name, ..)) if name.as_str() == BUSY => anyhow!(
            "a program still uses {}. Close its windows and files, then eject again. \
             Do not unplug the stick yet.",
            printable(&mount.display().to_string())
        ),
        _ => error,
    }
}

#[cfg(test)]
mod tests;
