//! USB sticks: list, format, eject, export. The page names a drive and repeats what the user
//! typed; whether anything is erased or ejected is decided here.

use std::path::{Path, PathBuf};

use anyhow::{Context, anyhow, ensure};
use dj_organizer_core::paths::{plain, typed};
use dj_organizer_export::bridge::{self, Bridge, Target};
#[cfg(unix)]
use dj_organizer_usb::udisks::Udisks;
use dj_organizer_usb::{
    drive::{Approved, Drive, Identity, approve, judge, precious, reasons, short_name},
    eject::{self, Ejected},
    format, mounts,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Progress, Report, Stop, lines, playlists::name_of, show_path};

/// The disk service, behind a trait so that tests never come near a real drive.
pub trait Disks: Send + Sync {
    fn drives(&self) -> anyhow::Result<Vec<Drive>>;
    fn format(
        &self,
        approved: &Approved,
        protected: &[PathBuf],
        label: &str,
    ) -> anyhow::Result<format::Report>;
    fn eject(&self, shown: &Identity, protected: &[PathBuf]) -> anyhow::Result<Ejected>;
    /// What this program cannot do with drives on this system.
    fn missing(&self) -> Option<Missing> {
        None
    }
}

/// What to do instead, in place of the buttons.
#[derive(Debug, Clone, Copy)]
pub struct Missing {
    pub format: &'static str,
    pub eject: &'static str,
}

pub struct System;

/// Drives are listed and written to; the rest is left to Windows.
#[cfg(windows)]
impl System {
    const MISSING: Missing = Missing {
        format: "Formatting is not available on Windows yet. Players need one partition with an MBR \
                 table and FAT32, best with 32 KB clusters. Windows Explorer can format sticks up to 32 GB \
                 that way: choose FAT32 and an allocation unit of 32 kilobytes",
        eject: "Ejecting is not available on Windows yet. Use \"Safely Remove Hardware\" of Windows \
                before you unplug the stick",
    };
}

#[cfg(windows)]
impl Disks for System {
    fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        mounts::sticks()
    }

    fn format(&self, _: &Approved, _: &[PathBuf], _: &str) -> anyhow::Result<format::Report> {
        Err(anyhow!(Self::MISSING.format))
    }

    fn eject(&self, _: &Identity, _: &[PathBuf]) -> anyhow::Result<Ejected> {
        Err(anyhow!(Self::MISSING.eject))
    }

    fn missing(&self) -> Option<Missing> {
        Some(Self::MISSING)
    }
}

#[cfg(unix)]
impl Disks for System {
    fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        Udisks::connect()?.drives()
    }

    fn format(
        &self,
        approved: &Approved,
        protected: &[PathBuf],
        label: &str,
    ) -> anyhow::Result<format::Report> {
        format::format(&Udisks::connect()?, approved, protected, label)
    }

    fn eject(&self, shown: &Identity, protected: &[PathBuf]) -> anyhow::Result<Ejected> {
        eject::eject(&Udisks::connect()?, shown, protected)
    }
}

#[derive(Deserialize)]
pub(crate) struct FormatArgs {
    /// Which listing the user looked at.
    token: u64,
    device: String,
    /// What the user typed; must be the short device name.
    typed: String,
    label: String,
    /// The extra checkbox for a stick with a rekordbox export or unseen content.
    #[serde(default)]
    erase_export: bool,
}

#[derive(Deserialize)]
pub(crate) struct EjectArgs {
    token: u64,
    device: String,
}

#[derive(Deserialize)]
pub(crate) struct ExportArgs {
    playlists: Vec<i64>,
    mount: String,
}

/// Paths a formatted drive must not hold, the master folder also behind a link.
fn protected(root: &Path) -> Vec<PathBuf> {
    std::iter::once(root.to_owned())
        .chain(root.canonicalize().ok())
        .collect()
}

fn needs_flag(drive: &Drive, erase_export: bool) -> anyhow::Result<()> {
    if let Some(why) = precious(drive).filter(|_| !erase_export) {
        return Err(anyhow!(
            "Nothing was erased: {why}. To erase it anyway, tick the box that says so."
        ));
    }
    Ok(())
}

/// Permission to erase, from what the user was shown, typed and ticked.
fn allow(shown: &[Drive], protected: &[PathBuf], a: &FormatArgs) -> anyhow::Result<Approved> {
    let drive = shown
        .iter()
        .find(|d| d.identity.device == Path::new(&a.device))
        .context("Nothing was erased: this drive was not in the list. Look for drives again.")?;
    let approved = approve(drive, shown, protected, a.typed.trim()).map_err(anyhow::Error::msg)?;
    needs_flag(drive, a.erase_export)?;
    Ok(approved)
}

fn describe(
    drive: &Drive,
    all: &[Drive],
    protected: &[PathBuf],
    missing: Option<Missing>,
) -> Value {
    let id = &drive.identity;
    let why = judge(drive, all, protected);
    let no_eject = eject::refusals(drive, protected);
    let volumes: Vec<Value> = drive
        .volumes
        .iter()
        .filter(|v| !v.kind.is_empty() || !v.mounts.is_empty())
        .map(|v| {
            let mounts: Vec<Value> = v
                .mounts
                .iter()
                .map(|m| {
                    json!({
                        "path": m.to_str().map(plain),
                        "shown": show_path(m),
                        "rekordbox": m.join("PIONEER/rekordbox").is_dir(),
                        // Only such a place can take an export.
                        "stick": mounts::takes_export(&v.kind, m),
                    })
                })
                .collect();
            json!({
                "device": show_path(&v.device),
                "kind": lines(&v.kind),
                "label": lines(&v.label),
                "bytes": v.size,
                "used": v.used,
                "mounts": mounts,
            })
        })
        .collect();
    json!({
        "device": id.device.to_string_lossy(),
        "name": short_name(drive),
        "vendor": lines(&drive.vendor),
        "model": lines(&drive.model),
        "serial": lines(&id.serial),
        "bytes": id.size,
        "volumes": volumes,
        "refused": (!why.is_empty()).then(|| reasons(&why)),
        "no_eject": (!no_eject.is_empty()).then(|| reasons(&no_eject)),
        "precious": precious(drive).map(|p| lines(&p)),
        "needs_password": format::needs_password(id.size),
        "missing": missing.map(|m| json!({"format": m.format, "eject": m.eject})),
    })
}

impl App {
    pub(crate) fn usb_drives(&self) -> anyhow::Result<Value> {
        let all = self.disks.drives().context(if cfg!(windows) {
            "The drives cannot be listed."
        } else {
            "The drives cannot be listed. Is the disk service (udisks2) running?"
        })?;
        let protected = protected(self.layout().root());
        let usb: Vec<Value> = all
            .iter()
            .filter(|d| d.bus == "usb")
            .map(|d| describe(d, &all, &protected, self.disks.missing()))
            .collect();
        let mut memory = self.memory();
        let token = memory.next();
        memory.offer = Some((token, all));
        Ok(json!({"token": token, "drives": usb}))
    }

    pub(crate) fn format(&self, a: FormatArgs, report: &mut Report) -> anyhow::Result<Value> {
        if let Some(m) = self.disks.missing() {
            return Err(anyhow!("Nothing was erased. {}.", m.format));
        }
        let _job = self.job("Formatting", Stop::KeepWindow)?;
        let label = format::label(&a.label)?;
        let protected = protected(self.layout().root());
        let approved = {
            let memory = self.memory();
            let shown = memory.offer.as_ref().filter(|o| o.0 == a.token);
            let shown = shown.context("Nothing was erased: look for drives again.")?;
            allow(&shown.1, &protected, &a)?
        };
        // What is on the drive may be more than when it was shown.
        let now = self.disks.drives()?;
        let drive = now
            .iter()
            .find(|d| d.identity == *approved.identity())
            .context("Nothing was erased: the drive changed since it was shown.")?;
        needs_flag(drive, a.erase_export)?;
        self.memory().offer = None;
        report(Progress {
            step: "Erasing and checking. Do not unplug the stick.".into(),
            done: 0,
            total: 0,
            ..Progress::default()
        });
        let _quiet = self.quiet();
        let r = self.disks.format(&approved, &protected, &label)?;
        Ok(json!({
            "label": label,
            "bytes": r.capacity,
            "cluster": r.cluster,
            "mount": show_path(&r.mount),
        }))
    }

    pub(crate) fn eject(&self, a: EjectArgs, report: &mut Report) -> anyhow::Result<Value> {
        if let Some(m) = self.disks.missing() {
            return Err(anyhow!("Nothing was ejected. {}.", m.eject));
        }
        let _job = self.job("Ejecting", Stop::KeepWindow)?;
        let protected = protected(self.layout().root());
        let shown = {
            let memory = self.memory();
            let offer = memory.offer.as_ref().filter(|o| o.0 == a.token);
            let offer = offer.context("Nothing was ejected: look for drives again.")?;
            let drive = offer
                .1
                .iter()
                .find(|d| d.identity.device == Path::new(&a.device))
                .context(
                    "Nothing was ejected: this drive was not in the list. Look for drives again.",
                )?;
            let why = eject::refusals(drive, &protected);
            ensure!(why.is_empty(), "Nothing was ejected: {}", reasons(&why));
            drive.identity.clone()
        };
        report(Progress {
            step: "Ejecting. Do not unplug the stick yet.".into(),
            done: 0,
            total: 0,
            ..Progress::default()
        });
        let _quiet = self.quiet();
        let done = self.disks.eject(&shown, &protected);
        self.memory().offer = None;
        Ok(json!({"message": lines(&done?.to_string())}))
    }

    pub(crate) fn export(&self, a: ExportArgs, report: &mut Report) -> anyhow::Result<Value> {
        ensure!(!a.playlists.is_empty(), "Tick at least one playlist.");
        let _job = self.job("Writing the stick", Stop::KeepWindow)?;
        let mount = mounts::stick(&typed(&a.mount))?;
        let bridge = Bridge::find()?;
        let s = self.session()?;
        let names = a
            .playlists
            .iter()
            .map(|id| name_of(s.lib.conn(), *id))
            .collect::<Result<Vec<_>, _>>()?;
        let job = bridge::plan(&s.lib, &names)?;
        let space = mounts::space(&mount)?;
        let target = Target {
            mount: mount.clone(),
            free: space.free,
            cluster: space.cluster,
        };
        let work = s.layout.root().join(".dj-organizer");
        let result = bridge.export(&job, &target, &work, &mut |p| {
            report(Progress {
                step: lines(&p.step),
                done: p.done,
                total: p.total,
                message: lines(&p.message),
                ..Progress::default()
            });
        });
        // Also after an error: what was written should be on the stick before somebody pulls it.
        let flushed = mounts::flush(&mount);
        let r = result?;
        flushed?;
        Ok(json!({
            "playlists": r.playlists,
            "tracks": r.tracks,
            "backup": r.backup.as_deref().map(show_path),
            "notes": r.notes.iter().map(|n| lines(n)).collect::<Vec<_>>(),
        }))
    }
}
