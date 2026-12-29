//! Small helpers around paths, stat and mounted drives.

use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io,
    path::{Path, PathBuf},
};

pub use dj_organizer_core::paths::{bytes_path, path_bytes};

#[cfg(unix)]
pub use unix::{free_space, id, id_of, mtime_ns, open_regular};
#[cfg(windows)]
pub use windows::{free_space, id, id_of, mtime_ns, open_regular};

/// What tells one file from another, whatever its names are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Id {
    pub drive: u64,
    pub file: u64,
    /// How many names (hard links) it has.
    pub links: u64,
}

impl Id {
    pub fn same_file(&self, other: &Self) -> bool {
        (self.drive, self.file) == (other.drive, other.file)
    }
}

#[cfg(unix)]
mod unix {
    use std::{
        fs::OpenOptions,
        os::unix::fs::{MetadataExt, OpenOptionsExt},
    };

    use super::*;

    /// Of the name itself: a symlink is not followed.
    pub fn id(p: &Path) -> io::Result<Id> {
        Ok(of(&p.symlink_metadata()?))
    }

    pub fn id_of(f: &File) -> io::Result<Id> {
        Ok(of(&f.metadata()?))
    }

    fn of(m: &Metadata) -> Id {
        Id {
            drive: m.dev(),
            file: m.ino(),
            links: m.nlink(),
        }
    }

    pub fn free_space(p: &Path) -> io::Result<u64> {
        let fs = rustix::fs::statvfs(p)?;
        Ok(fs.f_bavail.saturating_mul(fs.f_frsize))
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
}

#[cfg(windows)]
mod windows {
    use std::{
        fs::OpenOptions,
        os::windows::fs::{MetadataExt, OpenOptionsExt},
    };

    use super::*;

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    /// Needed to open a folder.
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    /// 1970 in the 100 ns steps since 1601 that Windows counts.
    const UNIX_EPOCH: i64 = 116_444_736_000_000_000;

    /// Of the name itself: a link is not followed. Works while another program has the file open.
    pub fn id(p: &Path) -> io::Result<Id> {
        let f = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(p)?;
        id_of(&f)
    }

    pub fn id_of(f: &File) -> io::Result<Id> {
        let i = winapi_util::file::information(f)?;
        Ok(Id {
            drive: i.volume_serial_number(),
            file: i.file_index(),
            links: i.number_of_links(),
        })
    }

    pub fn free_space(p: &Path) -> io::Result<u64> {
        fs4::available_space(p)
    }

    pub fn mtime_ns(m: &Metadata) -> i64 {
        i64::try_from(m.last_write_time())
            .unwrap_or(i64::MAX)
            .saturating_sub(UNIX_EPOCH)
            .saturating_mul(100)
    }

    /// Opens a regular file for reading, never through a link in the last part. The file is not opened as
    /// a reparse point, because then a file that is kept in the cloud or compressed would read wrong.
    pub fn open_regular(path: &Path) -> io::Result<File> {
        if path.symlink_metadata()?.is_file() {
            let f = File::open(path)?;
            if f.metadata()?.is_file() {
                return Ok(f);
            }
        }
        Err(io::Error::other("not a regular file"))
    }
}

/// Mount points of this machine, longest first.
#[derive(Debug, Clone, Default)]
pub struct Mounts(Vec<PathBuf>);

impl Mounts {
    pub fn new(mut points: Vec<PathBuf>) -> Self {
        points.sort_by_key(|p| std::cmp::Reverse(p.as_os_str().len()));
        Self(points)
    }

    #[cfg(unix)]
    pub fn read() -> io::Result<Self> {
        let text = std::fs::read("/proc/self/mountinfo")?;
        Ok(Self::new(
            text.split(|b| *b == b'\n')
                .filter_map(|l| l.split(|b| *b == b' ').nth(4))
                .map(|p| bytes_path(unescape(p)))
                .collect(),
        ))
    }

    /// Empty: a path says itself which drive it is on.
    #[cfg(windows)]
    pub fn read() -> io::Result<Self> {
        Ok(Self::default())
    }

    pub fn contains(&self, p: &Path) -> bool {
        // Asked only about drives with known files: an empty card reader would be slow to answer.
        self.0.iter().any(|m| m == p) || cfg!(windows) && self.0.is_empty() && p.is_dir()
    }

    /// The mount point `p` lies on.
    pub fn of<'a>(&'a self, p: &'a Path) -> &'a Path {
        self.0
            .iter()
            .find(|m| p.starts_with(m))
            .map_or_else(|| root(p), |m| m)
    }
}

/// The top of the tree `p` lies in: `/`, or the drive or network share.
pub fn root(p: &Path) -> &Path {
    if cfg!(windows) {
        p.ancestors().last().unwrap_or(p)
    } else {
        Path::new("/")
    }
}

/// The kernel writes space, tab, newline and backslash as \ooo.
#[cfg(unix)]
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

/// Names the physical drive a path is on: two partitions of one disk give the same name.
#[cfg(unix)]
pub fn drive_namer() -> impl FnMut(&Path) -> PathBuf {
    use std::os::unix::fs::MetadataExt;
    let mut names = std::collections::HashMap::new();
    move |p| {
        let dev = p.symlink_metadata().map_or(0, |m| m.dev());
        names
            .entry(dev)
            .or_insert_with(|| physical_drive(dev))
            .clone()
    }
}

/// Which partitions share a disk is not told without administrator rights, so here it is the volume.
#[cfg(windows)]
pub fn drive_namer() -> impl FnMut(&Path) -> PathBuf {
    |p| root(p).to_owned()
}

#[cfg(unix)]
fn physical_drive(dev: u64) -> PathBuf {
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

    #[cfg(unix)]
    #[test]
    fn finds_the_innermost_mount() {
        let m = Mounts::new(vec!["/".into(), "/mnt/a".into(), "/mnt/a/b".into()]);
        assert_eq!(m.of(Path::new("/mnt/a/b/c.mp3")), Path::new("/mnt/a/b"));
        assert_eq!(m.of(Path::new("/mnt/ab/c.mp3")), Path::new("/"));
        assert!(!m.contains(Path::new("/mnt")));
    }

    #[cfg(windows)]
    #[test]
    fn a_path_names_its_drive() {
        let m = Mounts::read().unwrap();
        for (path, drive) in [
            (r"\\?\C:\a\b.mp3", r"\\?\C:\"),
            (r"\\?\UNC\nas\music\b.mp3", r"\\?\UNC\nas\music\"),
        ] {
            assert_eq!(m.of(Path::new(path)), Path::new(drive));
        }
        assert!(m.contains(Path::new(r"\\?\C:\")));
        assert!(!m.contains(Path::new(r"\\?\Q:\")));
    }

    #[cfg(unix)]
    #[test]
    fn mount_names_are_unescaped() {
        assert_eq!(unescape(br"/mnt/My\040Disk\134x\0"), br"/mnt/My Disk\x\0");
        assert!(Mounts::read().unwrap().contains(Path::new("/")));
    }

    #[test]
    fn hard_links_are_one_file() {
        let d = tempfile::tempdir().unwrap();
        let (a, b, c) = (d.path().join("a"), d.path().join("b"), d.path().join("c"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&c, "x").unwrap();
        assert_eq!(id(&a).unwrap().links, 1);
        std::fs::hard_link(&a, &b).unwrap();
        assert!(id(&a).unwrap().same_file(&id(&b).unwrap()));
        assert_eq!(id(&b).unwrap().links, 2);
        assert!(!id(&a).unwrap().same_file(&id(&c).unwrap()));
        assert!(id(d.path()).is_ok());
    }

    #[test]
    fn dates_count_from_1970() {
        let d = tempfile::tempdir().unwrap();
        let f = File::create(d.path().join("a")).unwrap();
        let date = std::time::UNIX_EPOCH + std::time::Duration::new(1_700_000_000, 123_456_700);
        f.set_modified(date).unwrap();
        assert_eq!(mtime_ns(&f.metadata().unwrap()), 1_700_000_000_123_456_700);
    }

    #[test]
    fn symlinks_are_not_opened() {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a"), d.path().join("b"));
        std::fs::write(&a, "x").unwrap();
        assert!(open_regular(&a).is_ok());
        assert!(open_regular(d.path()).is_err());
        #[cfg(unix)]
        std::os::unix::fs::symlink(&a, &b).unwrap();
        // Needs a right that Windows gives only to developers and administrators.
        #[cfg(windows)]
        if std::os::windows::fs::symlink_file(&a, &b).is_err() {
            return;
        }
        assert!(open_regular(&b).is_err());
    }
}
