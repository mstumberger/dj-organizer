//! Reads whole files: one reader per physical drive (a spinning disk is slow when it has to jump), the
//! work on the bytes in parallel.

use std::{
    collections::HashMap,
    fs::File,
    io::{self, Cursor, Read, Seek, SeekFrom},
    os::unix::fs::MetadataExt,
    path::PathBuf,
    sync::{Mutex, mpsc},
};

use crate::files::{mtime_ns, open_regular, physical_drive};

/// Larger files are not held in memory; they are worked on by the reader itself.
const IN_MEMORY: u64 = 128 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRef {
    pub id: i64,
    pub path: PathBuf,
    pub size: i64,
    pub mtime_ns: i64,
}

impl FileRef {
    /// Opens the file only if it is still the one that was scanned.
    pub fn open_unchanged(&self) -> io::Result<File> {
        let f = open_regular(&self.path)?;
        let m = f.metadata()?;
        if m.len() as i64 != self.size || mtime_ns(&m) != self.mtime_ns {
            return Err(io::Error::other("changed since the last scan"));
        }
        Ok(f)
    }
}

pub enum Source {
    Memory(Cursor<Vec<u8>>),
    Disk { file: File, len: u64 },
}

impl Source {
    pub fn len(&self) -> u64 {
        match self {
            Self::Memory(c) => c.get_ref().len() as u64,
            Self::Disk { len, .. } => *len,
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    fn load(f: &FileRef) -> io::Result<Self> {
        let mut file = f.open_unchanged()?;
        let len = file.metadata()?.len();
        if len > IN_MEMORY {
            return Ok(Self::Disk { file, len });
        }
        let mut bytes = Vec::with_capacity(len as usize);
        file.read_to_end(&mut bytes)?;
        if bytes.len() as u64 != len {
            return Err(io::Error::other("changed while it was read"));
        }
        Ok(Self::Memory(Cursor::new(bytes)))
    }
}

impl Read for Source {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Memory(c) => c.read(buf),
            Self::Disk { file, .. } => file.read(buf),
        }
    }
}
impl Seek for Source {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        match self {
            Self::Memory(c) => c.seek(pos),
            Self::Disk { file, .. } => file.seek(pos),
        }
    }
}

/// Splits files by the physical drive they are on.
pub fn by_drive<T>(items: Vec<T>, path: impl Fn(&T) -> &std::path::Path) -> Vec<Vec<T>> {
    let mut names: HashMap<u64, PathBuf> = HashMap::new();
    let mut drives: HashMap<PathBuf, Vec<T>> = HashMap::new();
    for item in items {
        let dev = path(&item).symlink_metadata().map_or(0, |m| m.dev());
        let name = names.entry(dev).or_insert_with(|| physical_drive(dev));
        drives.entry(name.clone()).or_default().push(item);
    }
    drives.into_values().collect()
}

/// Runs `work` on every file and hands the results to `sink` on the calling thread, in no fixed order.
/// An error from `sink` stops everything.
pub fn read_all<T: Send, E>(
    items: Vec<FileRef>,
    work: impl Fn(&FileRef, Source) -> io::Result<T> + Sync,
    mut sink: impl FnMut(FileRef, io::Result<T>) -> Result<(), E>,
) -> Result<(), E> {
    let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8));
    let drives = by_drive(items, |f| &f.path);
    let (job_tx, job_rx) = mpsc::sync_channel::<(FileRef, Source)>(4);
    let job_rx = std::sync::Arc::new(Mutex::new(job_rx));
    let (out_tx, out_rx) = mpsc::sync_channel(64);
    let work = &work;

    std::thread::scope(|scope| {
        for files in drives {
            let (jobs, out) = (job_tx.clone(), out_tx.clone());
            scope.spawn(move || {
                for f in files {
                    let gone = match Source::load(&f) {
                        Ok(s @ Source::Memory(_)) => jobs.send((f, s)).is_err(),
                        Ok(s) => {
                            let r = work(&f, s);
                            out.send((f, r)).is_err()
                        }
                        Err(e) => out.send((f, Err(e))).is_err(),
                    };
                    if gone {
                        return;
                    }
                }
            });
        }
        drop(job_tx);
        for _ in 0..workers {
            let (jobs, out) = (job_rx.clone(), out_tx.clone());
            scope.spawn(move || {
                loop {
                    let next = jobs.lock().map(|j| j.recv());
                    let Ok(Ok((f, s))) = next else { return };
                    let r = work(&f, s);
                    if out.send((f, r)).is_err() {
                        return;
                    }
                }
            });
        }
        drop((job_rx, out_tx));
        // Dropping `out_rx` on an early return makes every thread stop at its next send.
        out_rx.into_iter().try_for_each(|(f, r)| sink(f, r))
    })
}
