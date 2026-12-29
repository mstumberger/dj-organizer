//! Ejecting through UDisks2.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, ensure};

use super::{Ejected, refusals};
use crate::{
    drive::{self, Drive, Identity, Volume},
    mounts, printable,
    udisks::Udisks,
};

const BUSY: &str = "org.freedesktop.UDisks2.Error.DeviceBusy";
const NOT_READY: &str = "The stick is not ready to be unplugged";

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
#[path = "tests.rs"]
mod tests;
