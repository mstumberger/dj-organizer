//! Small helpers around paths, stat and mounted drives.

use std::{
    ffi::OsStr,
    fs::{File, Metadata, OpenOptions},
    io,
    os::unix::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
};

pub fn path_bytes(p: &Path) -> &[u8] {
    p.as_os_str().as_bytes()
}

pub fn bytes_path(b: Vec<u8>) -> PathBuf {
    std::ffi::OsString::from_vec(b).into()
}

pub fn mtime_ns(m: &Metadata) -> i64 {
    m.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(m.mtime_nsec())
}

/// Opens a regular file for reading, never through a symlink in the last part.
pub fn open_regular(path: &Path) -> io::Result<File> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let f = OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits() as i32)
        .open(path)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(f)
}

/// Mount points of this machine, longest first.
#[derive(Debug, Clone, Default)]
pub struct Mounts(Vec<PathBuf>);

impl Mounts {
    pub fn new(mut points: Vec<PathBuf>) -> Self {
        points.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
        Self(points)
    }

    pub fn read() -> io::Result<Self> {
        let text = std::fs::read("/proc/self/mountinfo")?;
        Ok(Self::new(
            text.split(|b| *b == b'\n')
                .filter_map(|l| l.split(|b| *b == b' ').nth(4))
                .map(|p| bytes_path(unescape(p)))
                .collect(),
        ))
    }

    pub fn contains(&self, p: &Path) -> bool {
        self.0.iter().any(|m| m == p)
    }

    /// The mount point `p` lies on.
    pub fn of(&self, p: &Path) -> &Path {
        self.0
            .iter()
            .find(|m| p.starts_with(m))
            .map_or(Path::new("/"), |m| m)
    }
}

/// The kernel writes space, tab, newline and backslash as \ooo.
fn unescape(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = (b[i] == b'\\')
            .then(|| b.get(i + 1..i + 4))
            .flatten()
            .and_then(|d| std::str::from_utf8(d).ok())
            .and_then(|d| u8::from_str_radix(d, 8).ok());
        if let Some(c) = octal {
            out.push(c);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

/// A name for the physical drive behind a device number: two partitions of one disk give the same name.
pub fn physical_drive(dev: u64) -> PathBuf {
    let (major, minor) = (rustix::fs::major(dev), rustix::fs::minor(dev));
    let link = PathBuf::from(format!("/sys/dev/block/{major}:{minor}"));
    match link.canonicalize() {
        Ok(p) if p.join("partition").exists() => p.parent().unwrap_or(&p).to_owned(),
        Ok(p) => p,
        Err(_) => link,
    }
}

pub fn extension(p: &Path) -> String {
    p.extension()
        .map(OsStr::to_string_lossy)
        .unwrap_or_default()
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_innermost_mount() {
        let m = Mounts::new(vec!["/".into(), "/mnt/a".into(), "/mnt/a/b".into()]);
        assert_eq!(m.of(Path::new("/mnt/a/b/c.mp3")), Path::new("/mnt/a/b"));
        assert_eq!(m.of(Path::new("/mnt/ab/c.mp3")), Path::new("/"));
        assert!(!m.contains(Path::new("/mnt")));
    }

    #[test]
    fn mount_names_are_unescaped() {
        assert_eq!(unescape(br"/mnt/My\040Disk\134x\0"), br"/mnt/My Disk\x\0");
        assert!(Mounts::read().unwrap().contains(Path::new("/")));
    }

    #[test]
    fn symlinks_are_not_opened() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&a, "x").unwrap();
        std::os::unix::fs::symlink(&a, &b).unwrap();
        assert!(open_regular(&a).is_ok());
        assert!(open_regular(&b).is_err());
        assert!(open_regular(d.path()).is_err());
    }
}
