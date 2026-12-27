//! Moves one file without ever replacing another one, and finds out after a crash how far a move got.
//!
//! On one file system the order of attempts is:
//! 1. `renameat2(RENAME_NOREPLACE)`: one step, cannot overwrite.
//! 2. Hard link, then remove the old name. ntfs-3g answers EINVAL to 1. A link fails when the name exists,
//!    so this cannot overwrite either; a crash in between leaves two names of one file.
//! 3. Reserve the name with an empty file (`create_new`), then rename over our own empty file.
//!
//! To another file system: copy to a temporary name, sync, read back and compare, publish it with the steps
//! above, and only then remove the source.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
};

use dj_organizer_export::names::fold;
use dj_organizer_scan::files::open_regular;
use rustix::{fs as rfs, io::Errno};

pub type Hash = [u8; 32];

/// Places where a crash leaves a different state on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Journalled,
    Linked,
    Reserved,
    PartWritten,
    Published,
    Moved,
}

/// What the tests can switch off or interrupt. The default is the real behaviour.
#[derive(Debug, Clone, Default)]
pub struct Mover {
    #[cfg(test)]
    pub crash_at: Option<Step>,
    /// How often the step passes before the crash.
    #[cfg(test)]
    pub crash_skip: std::cell::Cell<usize>,
    #[cfg(test)]
    pub no_rename: bool,
    #[cfg(test)]
    pub no_link: bool,
    #[cfg(test)]
    pub always_copy: bool,
}

#[derive(Debug, thiserror::Error)]
#[error("simulated crash")]
struct Crash;

pub fn is_crash(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|e| e.is::<Crash>())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Settled {
    NotMoved,
    Moved,
    /// Only the new name exists, but its contents are not the journalled ones.
    MovedAndChanged,
    /// Neither name exists.
    Gone,
}

impl Mover {
    pub fn reached(&self, step: Step) -> io::Result<()> {
        #[cfg(test)]
        if self.crash_at == Some(step) {
            match self.crash_skip.get() {
                0 => return Err(io::Error::other(Crash)),
                n => self.crash_skip.set(n - 1),
            }
        }
        let _ = step;
        Ok(())
    }

    fn switch(&self, _which: Step) -> bool {
        #[cfg(test)]
        return match _which {
            Step::Linked => self.no_rename,
            Step::Reserved => self.no_link,
            Step::PartWritten => self.always_copy,
            _ => false,
        };
        #[cfg(not(test))]
        false
    }

    /// `hash` is the content the caller has just read from `from`. `part` is a name in the folder of `to`.
    pub fn move_file(&self, from: &Path, to: &Path, part: &Path, hash: &Hash) -> io::Result<()> {
        if !from.symlink_metadata()?.is_file() {
            return Err(io::Error::other("not a regular file"));
        }
        let direct = if self.switch(Step::PartWritten) {
            Err(Errno::XDEV.into())
        } else {
            self.publish(from, to)
        };
        match direct {
            Err(e) if e.kind() == ErrorKind::CrossesDevices => {
                self.copy_over(from, to, part, hash)?
            }
            other => other?,
        }
        sync_dir(to)?;
        sync_dir(from)
    }

    /// Gives a file its new name on the same file system. Fails with `AlreadyExists` instead of replacing.
    fn publish(&self, from: &Path, to: &Path) -> io::Result<()> {
        let renamed = if self.switch(Step::Linked) {
            Err(Errno::INVAL)
        } else {
            rfs::renameat_with(rfs::CWD, from, rfs::CWD, to, rfs::RenameFlags::NOREPLACE)
        };
        match renamed {
            Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {}
            other => return Ok(other?),
        }
        let linked = if self.switch(Step::Reserved) {
            Err(Errno::PERM.into())
        } else {
            fs::hard_link(from, to)
        };
        match linked {
            Ok(()) => {
                self.reached(Step::Linked)?;
                let (a, b) = (from.symlink_metadata()?, to.symlink_metadata()?);
                let one_file = (a.dev(), a.ino()) == (b.dev(), b.ino()) && a.nlink() >= 2;
                let removed = if one_file {
                    fs::remove_file(from)
                } else {
                    Err(io::Error::other("the source was replaced during the move"))
                };
                if removed.is_err() {
                    fs::remove_file(to)?;
                }
                removed
            }
            Err(e)
                if matches!(
                    Errno::from_io_error(&e),
                    Some(Errno::PERM | Errno::NOSYS | Errno::OPNOTSUPP | Errno::MLINK)
                ) =>
            {
                OpenOptions::new().write(true).create_new(true).open(to)?;
                self.reached(Step::Reserved)?;
                let renamed = if to.symlink_metadata()?.len() == 0 {
                    fs::rename(from, to)
                } else {
                    return Err(ErrorKind::AlreadyExists.into());
                };
                if renamed.is_err() {
                    fs::remove_file(to)?;
                }
                renamed
            }
            Err(e) => Err(e),
        }
    }

    fn copy_over(&self, from: &Path, to: &Path, part: &Path, hash: &Hash) -> io::Result<()> {
        if exists(to)? {
            return Err(ErrorKind::AlreadyExists.into());
        }
        remove_if_there(part)?;
        let before = from.symlink_metadata()?;
        let copied = (|| {
            write_copy(from, part, hash)?;
            self.reached(Step::PartWritten)?;
            self.publish(part, to)
        })();
        if let Err(e) = copied {
            if !is_crash(&e) {
                remove_if_there(part)?;
            }
            return Err(e);
        }
        sync_dir(to)?;
        self.reached(Step::Published)?;

        let now = from.symlink_metadata()?;
        let same = |m: &fs::Metadata| (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
        let removed = if same(&before) == same(&now) {
            fs::remove_file(from)
        } else {
            Err(io::Error::other("the source changed during the copy"))
        };
        if removed.is_err() {
            fs::remove_file(to)?;
        }
        removed
    }

    /// Looks at both names after a crash or a failed move, finishes a move that had already put the whole
    /// file in place, and clears what a half move left. Never removes the last copy of anything.
    pub fn settle(
        &self,
        from: &Path,
        to: &Path,
        part: &Path,
        size: u64,
        hash: &Hash,
    ) -> io::Result<Settled> {
        remove_if_there(part)?;
        match (exists(from)?, exists(to)?) {
            (false, false) => Ok(Settled::Gone),
            (true, false) => Ok(Settled::NotMoved),
            (false, true) => Ok(if hash_file(to)? == *hash {
                Settled::Moved
            } else {
                Settled::MovedAndChanged
            }),
            (true, true) => {
                let (a, b) = (from.symlink_metadata()?, to.symlink_metadata()?);
                if !a.is_file() || !b.is_file() || same_entry(from, to)? {
                    return Ok(Settled::NotMoved);
                }
                let linked = (a.dev(), a.ino()) == (b.dev(), b.ino());
                if linked && a.nlink() < 2 {
                    return Ok(Settled::NotMoved);
                }
                if !linked && b.len() == 0 && size > 0 {
                    fs::remove_file(to)?;
                    sync_dir(to)?;
                    return Ok(Settled::NotMoved);
                }
                if linked || (hash_file(to)? == *hash && hash_file(from)? == *hash) {
                    fs::remove_file(from)?;
                    sync_dir(from)?;
                    return Ok(Settled::Moved);
                }
                Ok(Settled::NotMoved)
            }
        }
    }
}

/// Two spellings of one directory entry, for example on a file system that ignores case.
fn same_entry(a: &Path, b: &Path) -> io::Result<bool> {
    let dir = |p: &Path| {
        let m = p.parent().ok_or(ErrorKind::InvalidInput)?.metadata()?;
        Ok::<_, io::Error>((m.dev(), m.ino()))
    };
    let name = |p: &Path| p.file_name().map(|n| fold(&n.to_string_lossy()));
    Ok(name(a) == name(b) && dir(a)? == dir(b)?)
}

pub fn exists(p: &Path) -> io::Result<bool> {
    match p.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(false),
        Err(e) => Err(e),
    }
}

fn remove_if_there(p: &Path) -> io::Result<()> {
    if exists(p)? {
        fs::remove_file(p)?;
    }
    Ok(())
}

pub fn hash_file(p: &Path) -> io::Result<Hash> {
    let mut h = blake3::Hasher::new();
    h.update_reader(open_regular(p)?)?;
    Ok(h.finalize().into())
}

fn write_copy(from: &Path, part: &Path, hash: &Hash) -> io::Result<()> {
    let mut src = open_regular(from)?;
    let meta = src.metadata()?;
    let mut dst = OpenOptions::new().write(true).create_new(true).open(part)?;
    io::copy(&mut src, &mut dst)?;
    // FAT and NTFS mounts may refuse modes; the music is what matters.
    let _ = dst.set_permissions(meta.permissions());
    dst.set_times(fs::FileTimes::new().set_modified(meta.modified()?))?;
    dst.sync_all()?;
    // Read back from the drive, not from memory. Only advice, so an error does not matter.
    let _ = rfs::fadvise(&dst, 0, None, rfs::Advice::DontNeed);
    if hash_file(part)? != *hash {
        return Err(io::Error::other("the copy differs from the source"));
    }
    Ok(())
}

/// Makes a rename in the folder of `file` durable. Some FUSE drives cannot sync folders.
fn sync_dir(file: &Path) -> io::Result<()> {
    let dir = file.parent().ok_or(ErrorKind::InvalidInput)?;
    match File::open(dir)?.sync_all() {
        Err(e)
            if matches!(
                Errno::from_io_error(&e),
                Some(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP)
            ) =>
        {
            Ok(())
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    const WAYS: [(bool, bool, bool); 5] = [
        (false, false, false),
        (true, false, false),
        (true, true, false),
        (false, false, true),
        (true, true, true),
    ];

    fn mover((no_rename, no_link, always_copy): (bool, bool, bool)) -> Mover {
        Mover {
            crash_at: None,
            crash_skip: Default::default(),
            no_rename,
            no_link,
            always_copy,
        }
    }

    struct Files {
        dir: tempfile::TempDir,
        from: PathBuf,
        to: PathBuf,
        part: PathBuf,
        hash: Hash,
    }

    fn files() -> Files {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("a/x.mp3");
        let to = dir.path().join("b/y.mp3");
        fs::create_dir_all(from.parent().unwrap()).unwrap();
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        fs::write(&from, b"music").unwrap();
        Files {
            hash: hash_file(&from).unwrap(),
            part: dir.path().join("b/.part"),
            dir,
            from,
            to,
        }
    }

    #[test]
    fn every_way_moves_and_keeps_the_date() {
        for way in WAYS {
            let f = files();
            let date = f.from.metadata().unwrap().modified().unwrap();
            mover(way)
                .move_file(&f.from, &f.to, &f.part, &f.hash)
                .unwrap();
            assert!(!f.from.exists() && !f.part.exists());
            assert_eq!(fs::read(&f.to).unwrap(), b"music");
            assert_eq!(f.to.metadata().unwrap().modified().unwrap(), date);
        }
    }

    #[test]
    fn no_way_replaces_a_file() {
        for way in WAYS {
            for other in [&b"other"[..], b"", b"music"] {
                let f = files();
                fs::write(&f.to, other).unwrap();
                let e = mover(way)
                    .move_file(&f.from, &f.to, &f.part, &f.hash)
                    .unwrap_err();
                assert_eq!(e.kind(), ErrorKind::AlreadyExists, "{way:?}");
                assert_eq!(fs::read(&f.from).unwrap(), b"music");
                assert_eq!(fs::read(&f.to).unwrap(), other);
                assert!(!f.part.exists());
            }
        }
    }

    #[test]
    fn a_copy_that_differs_is_thrown_away() {
        let f = files();
        let m = mover((false, false, true));
        assert!(m.move_file(&f.from, &f.to, &f.part, &[0; 32]).is_err());
        assert!(f.from.exists() && !f.to.exists() && !f.part.exists());
    }

    #[test]
    fn a_real_second_file_system() {
        let f = files();
        let other = tempfile::tempdir_in("/dev/shm").unwrap();
        let dev = |p: &Path| p.metadata().unwrap().dev();
        assert_ne!(
            dev(other.path()),
            dev(f.dir.path()),
            "the test needs two file systems"
        );
        let to = other.path().join("y.mp3");
        let part = other.path().join(".part");
        Mover::default()
            .move_file(&f.from, &to, &part, &f.hash)
            .unwrap();
        assert!(!f.from.exists() && !part.exists());
        assert_eq!(fs::read(&to).unwrap(), b"music");
    }

    #[test]
    fn settle_after_a_crash_leaves_exactly_one_file() {
        use Step::*;
        for (way, step, want) in [
            (WAYS[1], Linked, Settled::Moved),
            (WAYS[2], Reserved, Settled::NotMoved),
            (WAYS[3], PartWritten, Settled::NotMoved),
            (WAYS[3], Published, Settled::Moved),
            (WAYS[4], Reserved, Settled::NotMoved),
        ] {
            let f = files();
            let m = Mover {
                crash_at: Some(step),
                ..mover(way)
            };
            let e = m.move_file(&f.from, &f.to, &f.part, &f.hash).unwrap_err();
            assert!(is_crash(&e), "{way:?} {step:?}: {e}");
            let got = m.settle(&f.from, &f.to, &f.part, 5, &f.hash).unwrap();
            assert_eq!(got, want, "{way:?} {step:?}");
            assert_ne!(f.from.exists(), f.to.exists());
            assert!(!f.part.exists());
            let left = if f.to.exists() { &f.to } else { &f.from };
            assert_eq!(fs::read(left).unwrap(), b"music");
        }
    }

    #[test]
    fn settle_keeps_foreign_files() {
        let f = files();
        let m = Mover::default();
        fs::write(&f.to, b"somebody else").unwrap();
        let settle = || m.settle(&f.from, &f.to, &f.part, 5, &f.hash).unwrap();
        assert_eq!(settle(), Settled::NotMoved);
        assert!(f.from.exists() && f.to.exists());
        fs::remove_file(&f.from).unwrap();
        assert_eq!(settle(), Settled::MovedAndChanged);
        assert!(f.to.exists());
        fs::remove_file(&f.to).unwrap();
        assert_eq!(settle(), Settled::Gone);
    }

    #[test]
    fn settle_never_removes_the_only_name() {
        let f = files();
        let m = Mover::default();
        let got = m.settle(&f.from, &f.from, &f.part, 5, &f.hash).unwrap();
        assert_eq!(got, Settled::NotMoved);
        // The same folder through another path.
        let alias = f.dir.path().join("alias");
        std::os::unix::fs::symlink(f.dir.path().join("a"), &alias).unwrap();
        let got = m
            .settle(&f.from, &alias.join("X.mp3"), &f.part, 5, &f.hash)
            .unwrap();
        assert_eq!(got, Settled::NotMoved);
        let got = m
            .settle(&f.from, &alias.join("x.mp3"), &f.part, 5, &f.hash)
            .unwrap();
        assert_eq!(got, Settled::NotMoved);
        assert!(f.from.exists());
    }
}
