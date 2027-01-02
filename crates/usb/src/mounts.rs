use std::{
    ffi::OsString,
    fs,
    os::unix::ffi::OsStringExt,
    path::{Path, PathBuf},
};

use anyhow::{Context, bail};

/// One line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// As in `Block.DeviceNumber`.
    pub device_number: u64,
    pub path: PathBuf,
    pub read_only: bool,
    pub filesystem: String,
    pub source: PathBuf,
}

/// Same packing as `makedev(3)`.
pub fn device_number(major: u64, minor: u64) -> u64 {
    ((major & 0xffff_f000) << 32)
        | ((major & 0xfff) << 8)
        | ((minor & 0xffff_ff00) << 12)
        | (minor & 0xff)
}

/// The kernel writes space, tab, newline and backslash as `\ooo`.
fn unescape(field: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(field.len());
    let mut rest = field;
    while let Some((&first, tail)) = rest.split_first() {
        let octal = (first == b'\\')
            .then(|| tail.get(..3))
            .flatten()
            .and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, 8).ok());
        match octal {
            Some(byte) => {
                out.push(byte);
                rest = &tail[3..];
            }
            None => {
                out.push(first);
                rest = tail;
            }
        }
    }
    OsString::from_vec(out).into()
}

fn parse_line(line: &[u8]) -> Option<Mount> {
    let fields: Vec<&[u8]> = line.split(|b| *b == b' ').collect();
    let text = |i: usize| std::str::from_utf8(fields.get(i)?).ok();
    let (major, minor) = text(2)?.split_once(':')?;
    let dash = fields.iter().skip(6).position(|f| *f == b"-")? + 6;
    let read_only = |i: usize| Some(text(i)?.split(',').any(|o| o == "ro"));
    Some(Mount {
        device_number: device_number(major.parse().ok()?, minor.parse().ok()?),
        path: unescape(fields.get(4)?),
        read_only: read_only(5)? || read_only(dash + 3)?,
        filesystem: text(dash + 1)?.to_owned(),
        source: unescape(fields.get(dash + 2)?),
    })
}

/// A line that cannot be read is an error: it could be the mount that matters.
pub fn parse(info: &[u8]) -> anyhow::Result<Vec<Mount>> {
    info.split(|b| *b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| parse_line(l).with_context(|| format!("mount table: {}", l.escape_ascii())))
        .collect()
}

pub fn read() -> anyhow::Result<Vec<Mount>> {
    parse(&fs::read("/proc/self/mountinfo")?)
}

/// Active swap devices and files.
pub fn swaps() -> anyhow::Result<Vec<PathBuf>> {
    let table = fs::read("/proc/swaps")?;
    let lines = table.split(|b| *b == b'\n').skip(1);
    let first = |l: &[u8]| l.split(|b| b.is_ascii_whitespace()).next().map(unescape);
    Ok(lines.filter(|l| !l.is_empty()).filter_map(first).collect())
}

/// Checks that `path` is a writable FAT32 stick and gives its real path.
pub fn stick(path: &Path) -> anyhow::Result<PathBuf> {
    let real = path
        .canonicalize()
        .with_context(|| path.display().to_string())?;
    stick_in(&real, &read()?)?;
    Ok(real)
}

fn stick_in(path: &Path, mounts: &[Mount]) -> anyhow::Result<()> {
    // The last mount at a path is the one on top.
    let Some(mount) = mounts.iter().rev().find(|m| m.path == path) else {
        bail!("{} is not a mounted stick", path.display());
    };
    if !["/media", "/run/media"].iter().any(|r| path.starts_with(r)) {
        bail!("{} is not under /media or /run/media", path.display());
    }
    if mount.filesystem != "vfat" {
        bail!(
            "{} has {}, players need FAT32",
            path.display(),
            mount.filesystem
        );
    }
    if mount.read_only {
        bail!("{} is read-only", path.display());
    }
    Ok(())
}

/// Whether this open volume may be the target of an export.
pub fn takes_export(kind: &str, mount: &Path) -> bool {
    kind == "vfat" && (mount.starts_with("/run/media") || mount.starts_with("/media"))
}

/// Drives with their names, where paths do not have one common top.
pub fn drives() -> anyhow::Result<Vec<(PathBuf, String)>> {
    Ok(Vec::new())
}

pub struct Space {
    pub total: u64,
    pub free: u64,
    pub cluster: u64,
}

pub fn space(path: &Path) -> anyhow::Result<Space> {
    let s = rustix::fs::statvfs(path).with_context(|| path.display().to_string())?;
    Ok(Space {
        total: s.f_blocks.saturating_mul(s.f_frsize),
        free: s.f_bavail.saturating_mul(s.f_frsize),
        cluster: s.f_frsize,
    })
}

/// Waits until everything written to the stick is on it.
pub fn flush(path: &Path) -> anyhow::Result<()> {
    let dir = fs::File::open(path).with_context(|| path.display().to_string())?;
    rustix::fs::syncfs(&dir)
        .with_context(|| format!("{}: not all data was written", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &[u8] = b"\
29 1 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
90 29 8:49 / /run/media/dj/MY\\040STICK rw,nosuid shared:5 master:2 - vfat /dev/sdd1 rw,uid=1000
91 29 8:65 / /run/media/dj/RO ro,nosuid - vfat /dev/sde1 rw
92 29 8:81 / /run/media/dj/NT rw - ntfs /dev/sdf1 rw
93 29 8:97 / /mnt/fat rw - vfat /dev/sdg1 rw
94 29 8:98 / /run/media/dj/SB rw - vfat /dev/sdg2 ro
";

    #[test]
    fn reads_the_mount_table() {
        let m = parse(INFO).unwrap();
        assert_eq!(m.len(), 6);
        assert_eq!(m[1].path, Path::new("/run/media/dj/MY STICK"));
        assert_eq!(m[1].source, Path::new("/dev/sdd1"));
        assert_eq!(m[1].device_number, 0x831);
        assert_eq!(m[0].device_number, 0x10302);
        assert!(parse(b"29 1 nonsense\n").is_err());
        assert!(parse(b"1 2 3:4 / /x rw").is_err());
    }

    #[test]
    fn only_a_writable_fat32_stick_is_a_target() {
        let m = parse(INFO).unwrap();
        let ok = |p: &str| stick_in(Path::new(p), &m).is_ok();
        assert!(ok("/run/media/dj/MY STICK"));
        let bad = [
            "/",
            "/run/media/dj",
            "/run/media/dj/MY STICK/Contents",
            "/run/media/dj/RO",
            "/run/media/dj/NT",
            "/mnt/fat",
            "/run/media/dj/SB",
        ];
        for p in bad {
            assert!(!ok(p), "{p}");
        }
    }

    #[test]
    fn unescape_never_panics() {
        for t in [&b"\\"[..], b"\\04", b"a\\999b", b"\\777", b"\\0\xff0"] {
            unescape(t);
        }
        assert_eq!(unescape(b"a\\134b"), Path::new("a\\b"));
    }
}
