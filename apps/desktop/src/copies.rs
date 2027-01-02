//! A playlist, or the set on screen, as plain files in a new folder.

use std::{path::Path, sync::atomic::Ordering};

use anyhow::ensure;
use dj_organizer_core::paths::typed;
use dj_organizer_export::folder::{self, FAT32_MAX, Options, Volume};
use dj_organizer_usb::mounts;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Progress, Report, lines, show_path};

#[derive(Deserialize)]
pub(crate) struct CopyArgs {
    /// In the order of the list; also tracks that are gone, to be named.
    ids: Vec<i64>,
    name: String,
    to: String,
    rekordbox: bool,
    numbered: bool,
    there: Option<String>,
}

/// Only Linux says here which file system a folder is on.
fn volume(to: &Path) -> anyhow::Result<Volume> {
    #[cfg(unix)]
    let fat32 = mounts::read()?
        .iter()
        .filter(|m| to.starts_with(&m.path))
        // Of two at one place the later one is on top, and is the one taken here.
        .max_by_key(|m| m.path.as_os_str().len())
        .is_some_and(|m| m.filesystem == "vfat");
    #[cfg(windows)]
    let fat32 = false;
    Ok(Volume {
        free: mounts::space(to)?.free,
        max_file: fat32.then_some(FAT32_MAX),
    })
}

impl App {
    pub(crate) fn export_files(&self, a: CopyArgs, report: &mut Report) -> anyhow::Result<Value> {
        ensure!(!a.ids.is_empty(), "There are no tracks to export.");
        let _job = self.copy_job()?;
        let tracks = folder::tracks(self.job_library()?.conn(), &a.ids)?;
        let options = Options {
            name: &a.name,
            to: &typed(&a.to),
            rekordbox: a.rekordbox,
            numbered: a.numbered,
            there: a.there.as_deref(),
        };
        let mut shown = None;
        let done = folder::write(&tracks, &options, volume, &mut |done, total| {
            // Asked in the middle of a file too; the page hears of each file once.
            if shown != Some(done) {
                shown = Some(done);
                report(Progress {
                    step: "Copying".into(),
                    done,
                    total,
                    ..Progress::default()
                });
            }
            !self.stop_copy.load(Ordering::SeqCst)
        })?;
        let Some(done) = done else {
            return Ok(json!({"cancelled": true}));
        };
        let left: Vec<Value> = done
            .left
            .iter()
            .map(|l| json!({"name": lines(&l.name), "why": lines(&l.why)}))
            .collect();
        Ok(json!({
            "folder": show_path(&done.folder),
            "files": done.files,
            "left": left,
            "list": done.list.as_deref().map(show_path),
            "warnings": done.warnings.iter().map(|w| lines(w)).collect::<Vec<_>>(),
        }))
    }
}
