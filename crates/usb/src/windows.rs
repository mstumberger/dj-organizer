//! Sticks on Windows, which gives every volume a letter. Only what Windows itself calls removable is a
//! stick: a USB hard disk counts as built in and is refused, as on Linux.

use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::{fs, io};

#[cfg(windows)]
use anyhow::Context;
use anyhow::{bail, ensure};
#[cfg(windows)]
use dj_organizer_core::paths::given;

use crate::drive::{Drive, Identity, Volume};

/// One volume with its letter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Letter {
    /// For example `E:\`.
    pub root: PathBuf,
    pub label: String,
    /// As Windows calls it: `FAT32`, `exFAT`, `NTFS`.
    pub filesystem: String,
    pub removable: bool,
    /// Windows runs from it.
    pub system: bool,
    pub read_only: bool,
    pub total: u64,
    pub free: u64,
}

impl Letter {
    fn is_stick(&self) -> bool {
        self.removable && !self.system
    }

    /// Why nothing is exported to it.
    fn refusal(&self) -> Option<String> {
        if !self.is_stick() {
            return Some("is a built-in or system drive, not a stick".into());
        }
        if self.filesystem != "FAT32" {
            return Some(format!("has {}, players need FAT32", self.filesystem));
        }
        self.read_only.then(|| "is read-only".into())
    }

    fn drive(&self) -> Drive {
        let name = PathBuf::from(self.root.to_string_lossy().trim_end_matches(['\\', '/']));
        Drive {
            identity: Identity {
                device: name.clone(),
                device_number: 0,
                block_object: String::new(),
                drive_object: String::new(),
                serial: String::new(),
                size: self.total,
                sequence: 0,
            },
            vendor: String::new(),
            model: self.label.clone(),
            bus: "usb".into(),
            removable: true,
            system: false,
            read_only: self.read_only,
            sector_size: 0,
            can_power_off: false,
            sibling: String::new(),
            table: None,
            volumes: vec![Volume {
                device: name,
                size: self.total,
                usage: "filesystem".into(),
                kind: match self.filesystem.as_str() {
                    "FAT32" => "vfat".into(),
                    other => other.to_lowercase(),
                },
                version: self.filesystem.clone(),
                label: self.label.clone(),
                mounts: vec![self.root.clone()],
                read_only: self.read_only,
                used: Some(self.total.saturating_sub(self.free)),
                ..Volume::default()
            }],
        }
    }
}

/// Whether this open volume may be the target of an export.
pub fn takes_export(kind: &str, mount: &Path) -> bool {
    kind == "vfat" && mount.parent().is_none()
}

/// The sticks, described as on Linux. `E:` stands for the device.
fn sticks_in(letters: &[Letter]) -> Vec<Drive> {
    letters
        .iter()
        .filter(|l| l.is_stick())
        .map(Letter::drive)
        .collect()
}

fn stick_in(path: &Path, letters: &[Letter]) -> anyhow::Result<()> {
    let shown = crate::printable(&path.to_string_lossy());
    let same = |l: &&Letter| letter(&l.root).is_some() && letter(&l.root) == letter(path);
    let Some(volume) = letters.iter().find(same) else {
        bail!("{shown} is not an open stick");
    };
    ensure!(is_top(path), "{shown} is a folder, not a stick");
    match volume.refusal() {
        Some(why) => bail!("{shown} {why}"),
        None => Ok(()),
    }
}

/// `E` of `E:\` and `\\?\E:\`, read as text so that the rule can be tested everywhere.
fn letter(path: &Path) -> Option<char> {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let mut chars = text.chars();
    let letter = chars.next().filter(char::is_ascii_alphabetic)?;
    (chars.next() == Some(':')).then(|| letter.to_ascii_uppercase())
}

fn is_top(path: &Path) -> bool {
    let text = path.to_string_lossy();
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    text.len() == 3 && text.ends_with(['\\', '/'])
}

#[cfg(windows)]
fn letters() -> anyhow::Result<Vec<Letter>> {
    let home = std::env::var_os("SystemDrive").unwrap_or_else(|| "C:".into());
    let kinds = sysinfo::DiskRefreshKind::nothing().with_storage();
    let disks = sysinfo::Disks::new_with_refreshed_list_specifics(kinds)?;
    let letters = disks
        .iter()
        // A volume can also be open in a folder of another one.
        .filter(|d| is_top(d.mount_point()))
        .map(|d| Letter {
            root: d.mount_point().to_owned(),
            label: crate::printable(&d.name().to_string_lossy()),
            filesystem: d.file_system().to_string_lossy().into_owned(),
            removable: d.is_removable(),
            system: letter(d.mount_point()) == letter(home.as_ref()),
            read_only: d.is_read_only(),
            total: d.total_space(),
            free: d.available_space(),
        })
        .collect();
    Ok(letters)
}

#[cfg(windows)]
pub fn sticks() -> anyhow::Result<Vec<Drive>> {
    Ok(sticks_in(&letters()?))
}

/// Every drive with its name, to choose a folder on. Network drives are not among them.
#[cfg(windows)]
pub fn drives() -> anyhow::Result<Vec<(PathBuf, String)>> {
    Ok(letters()?.into_iter().map(|l| (l.root, l.label)).collect())
}

/// Checks that `path` is a writable FAT32 stick and gives its real path.
#[cfg(windows)]
pub fn stick(path: &Path) -> anyhow::Result<PathBuf> {
    let real = given(path.to_owned())
        .canonicalize()
        .with_context(|| path.display().to_string())?;
    stick_in(&real, &letters()?)?;
    Ok(real)
}

#[cfg(windows)]
pub struct Space {
    pub total: u64,
    pub free: u64,
    pub cluster: u64,
}

#[cfg(windows)]
pub fn space(path: &Path) -> anyhow::Result<Space> {
    let s = fs4::statvfs(path).with_context(|| path.display().to_string())?;
    Ok(Space {
        total: s.total_space(),
        free: s.available_space(),
        cluster: s.allocation_granularity(),
    })
}

/// Waits until everything an export wrote is on the stick. A whole volume is only flushed for
/// administrators, so every file is.
#[cfg(windows)]
pub fn flush(path: &Path) -> anyhow::Result<()> {
    for dir in ["PIONEER", "Contents"] {
        flush_below(&path.join(dir))
            .with_context(|| format!("{}: not all data was written", path.display()))?;
    }
    Ok(())
}

#[cfg(windows)]
fn flush_below(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    for entry in entries {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            flush_below(&entry.path())?;
        } else if kind.is_file() && !entry.metadata()?.permissions().readonly() {
            fs::OpenOptions::new()
                .write(true)
                .open(entry.path())?
                .sync_all()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn volume(root: &str, filesystem: &str) -> Letter {
        Letter {
            root: root.into(),
            label: "STICK".into(),
            filesystem: filesystem.into(),
            removable: true,
            system: false,
            read_only: false,
            total: 64,
            free: 60,
        }
    }

    fn all() -> Vec<Letter> {
        let c = Letter {
            removable: false,
            system: true,
            ..volume(r"C:\", "NTFS")
        };
        let disk = Letter {
            removable: false,
            ..volume(r"D:\", "FAT32")
        };
        let locked = Letter {
            read_only: true,
            ..volume(r"G:\", "FAT32")
        };
        let to_go = Letter {
            system: true,
            ..volume(r"H:\", "FAT32")
        };
        vec![
            c,
            disk,
            volume(r"E:\", "FAT32"),
            volume(r"F:\", "exFAT"),
            locked,
            to_go,
        ]
    }

    #[test]
    fn only_a_writable_fat32_stick_is_a_target() {
        let ok = |p: &str| stick_in(Path::new(p), &all()).is_ok();
        assert!(ok(r"E:\") && ok(r"\\?\E:\") && ok(r"e:\"));
        for bad in [
            r"C:\",
            r"D:\",
            r"F:\",
            r"G:\",
            r"H:\",
            r"X:\",
            r"E:\Contents",
            r"\\?\E:\Contents",
            "E:",
            "",
            r"\\nas\music",
            r"\\?\UNC\nas\music\",
        ] {
            assert!(!ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_folder_or_another_file_system_takes_no_export() {
        let top = Path::new(if cfg!(windows) { r"E:\" } else { "/" });
        assert!(takes_export("vfat", top));
        assert!(!takes_export("exfat", top) && !takes_export("ntfs", top));
        assert!(!takes_export("vfat", &top.join("Contents")));
    }

    #[test]
    fn only_removable_drives_are_listed() {
        let found = sticks_in(&all());
        let names: Vec<_> = found
            .iter()
            .map(|d| {
                (
                    d.identity.device.to_str().unwrap(),
                    d.volumes[0].kind.as_str(),
                )
            })
            .collect();
        assert_eq!(names, [("E:", "vfat"), ("F:", "exfat"), ("G:", "vfat")]);
        assert_eq!(found[0].volumes[0].used, Some(4));
        // None of them could ever pass the check before erasing.
        for d in &found {
            assert!(!crate::drive::judge(d, &found, &[]).is_empty());
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_drive_of_windows_is_no_stick() {
        assert!(
            drives()
                .unwrap()
                .iter()
                .any(|(p, _)| letter(p) == Some('C'))
        );
        assert!(stick(Path::new(r"C:\")).is_err());
        let space = space(Path::new(r"C:\")).unwrap();
        assert!(space.cluster > 0 && space.free <= space.total);
    }

    #[cfg(windows)]
    #[test]
    fn everything_written_is_flushed() {
        let d = tempfile::tempdir().unwrap();
        flush(d.path()).unwrap();
        fs::create_dir_all(d.path().join("PIONEER/rekordbox")).unwrap();
        fs::write(d.path().join("PIONEER/rekordbox/export.pdb"), "x").unwrap();
        flush(d.path()).unwrap();
    }
}
