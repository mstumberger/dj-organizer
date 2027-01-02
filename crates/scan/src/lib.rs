//! Finds audio files and records them in the library. Never writes to a music file.

pub mod audio;
pub mod copies;
pub mod files;
mod fingerprint;
pub mod pipeline;
mod tags;
mod walk;

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::mpsc,
    time::{Duration, Instant},
};

use anyhow::Context;
use dj_organizer_core::{
    Library,
    rusqlite::{Connection, params},
};

pub use fingerprint::fingerprint;
pub use tags::Tags;
pub use walk::{holds_audio, is_audio};

use files::{Mounts, bytes_path, path_bytes};
use pipeline::{FileRef, by_drive};
use walk::{Found, folder_skip, in_tool_folder, walk};

/// The walk tells where it is at most this often.
const TELL_EVERY: Duration = Duration::from_millis(250);

/// Where a scan is.
#[derive(Debug, Clone, Copy)]
pub enum Progress<'a> {
    /// Going through the folders; nothing is written yet.
    Looking {
        folders: usize,
        music: usize,
        current: &'a Path,
    },
    Reading {
        done: usize,
        total: usize,
    },
}

impl Progress<'_> {
    /// One line for the user. `folder` is the current folder, made safe to show.
    pub fn line(&self, folder: &str) -> String {
        match *self {
            Self::Looking { folders, music, .. } => format!(
                "Looking for music: {} {}, {} music {}, {folder}",
                thousands(folders),
                if folders == 1 { "folder" } else { "folders" },
                thousands(music),
                if music == 1 { "file" } else { "files" },
            ),
            Self::Reading { done, total } => format!("Reading tags: {done} of {total}"),
        }
    }
}

fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// What the walk has seen so far, told now and then.
struct Looking {
    folders: usize,
    music: usize,
    current: PathBuf,
    told: Option<Instant>,
}

impl Looking {
    fn tell(&self, progress: &mut dyn FnMut(Progress)) {
        progress(Progress::Looking {
            folders: self.folders,
            music: self.music,
            current: &self.current,
        });
    }
}

/// Shorter files are samples, jingles and effects.
pub const MIN_DURATION_MS: i64 = 60_000;
/// Errors that may be gone next time; the file is read again then.
const READ_ERROR: &str = "read: ";

/// What the core schema has no column for: the audio length (so that only files with an equal one are
/// hashed) and the mount point (so that files of an unplugged drive are not called missing).
pub fn prepare(conn: &Connection) -> dj_organizer_core::rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS scan_audio (
            file_id    INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
            audio_kind TEXT,
            audio_len  INTEGER,
            mount      BLOB NOT NULL
        );",
    )
}

#[derive(Debug, Default)]
pub struct ScanReport {
    pub found: usize,
    /// Files whose contents were opened.
    pub read: usize,
    pub unchanged: usize,
    pub skipped: usize,
    /// Files that are recorded but could not be understood.
    pub broken: usize,
    pub missing: usize,
    pub warnings: Vec<String>,
}

pub struct ScanOptions<'a> {
    /// Folders never entered.
    pub excluded: Vec<PathBuf>,
    pub mounts: Mounts,
    pub progress: &'a mut dyn FnMut(Progress),
}

struct Known {
    id: i64,
    size: i64,
    mtime_ns: i64,
    present: bool,
    quarantined: bool,
    duration_ms: Option<i64>,
    skip_reason: Option<String>,
    scan_error: Option<String>,
    mount: Option<PathBuf>,
}

struct Job {
    file: Found,
    skip: Option<String>,
}

struct Read {
    tags: Tags,
    audio: Option<audio::AudioRange>,
    error: Option<String>,
}

pub fn scan(lib: &mut Library, roots: &[PathBuf], opt: ScanOptions) -> anyhow::Result<ScanReport> {
    prepare(lib.conn())?;
    let mut report = ScanReport::default();
    let mut known = load_known(lib.conn())?;

    let mut walks = Vec::new();
    let mut looking = Looking {
        folders: 0,
        music: 0,
        current: PathBuf::new(),
        told: None,
    };
    for root in roots {
        match root.canonicalize() {
            Ok(r) if opt.excluded.iter().any(|x| r.starts_with(x)) => {
                report.warnings.push(format!(
                    "{}: this folder belongs to dj-organizer and is not scanned",
                    root.display()
                ))
            }
            Ok(r) if r.is_dir() => {
                let w = walk(&r, &opt.excluded, &mut |entry, music| {
                    let folder = entry.file_type().is_dir();
                    looking.folders += usize::from(folder);
                    looking.music += usize::from(music);
                    if looking.told.is_none_or(|t| t.elapsed() >= TELL_EVERY) {
                        looking.current = if folder {
                            entry.path().to_owned()
                        } else {
                            entry.path().parent().unwrap_or(&r).to_owned()
                        };
                        looking.tell(opt.progress);
                        looking.told = Some(Instant::now());
                    }
                });
                walks.push((w, r));
            }
            Ok(_) => report
                .warnings
                .push(format!("{}: not a folder", root.display())),
            Err(e) => report.warnings.push(format!("{}: {e}", root.display())),
        }
    }
    // The final numbers.
    if looking.told.is_some() {
        looking.tell(opt.progress);
    }
    // With nested folders the innermost one decides what counts as "below".
    walks.sort_by_key(|(_, r)| std::cmp::Reverse(r.as_os_str().len()));

    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut jobs = Vec::new();
    let tx = lib.conn_mut().transaction()?;
    if cfg!(windows) {
        let found = walks.iter().flat_map(|(w, _)| &w.files);
        follow_case(&tx, &mut known, found)?;
    }
    for (w, root) in &walks {
        for (p, e) in &w.unreadable {
            report.warnings.push(format!("{}: {e}", p.display()));
        }
        for f in &w.files {
            if !seen.insert(f.path.clone()) {
                continue;
            }
            report.found += 1;
            let below = f.path.strip_prefix(root).unwrap_or(&f.path);
            let project = below
                .ancestors()
                .skip(1)
                .filter(|a| !a.as_os_str().is_empty())
                .any(|a| w.projects.contains(&root.join(a)));
            let skip = folder_skip(below)
                .or_else(|| project.then(|| "folder with a music project file".to_owned()));
            match known.get(&f.path) {
                Some(k)
                    if k.size == f.size
                        && k.mtime_ns == f.mtime_ns
                        && !k.quarantined
                        && !k
                            .scan_error
                            .as_ref()
                            .is_some_and(|e| e.starts_with(READ_ERROR)) =>
                {
                    report.unchanged += 1;
                    let skip = with_duration(skip, k.duration_ms);
                    report.skipped += usize::from(skip.is_some());
                    report.broken += usize::from(k.scan_error.is_some());
                    let mount = opt.mounts.of(&f.path);
                    if !k.present || k.skip_reason != skip {
                        tx.execute(
                            "UPDATE files SET state='present', skip_reason=?2 WHERE id=?1",
                            params![k.id, skip],
                        )?;
                    }
                    if k.mount.as_deref() != Some(mount) {
                        set_mount(&tx, k.id, mount)?;
                    }
                }
                _ => jobs.push(Job {
                    file: f.clone(),
                    skip,
                }),
            }
        }
    }
    tx.commit()?;

    read_files(lib, jobs, &opt.mounts, opt.progress, &mut report)?;
    mark_missing(lib, &known, &seen, &walks, &opt.mounts, &mut report)?;
    Ok(report)
}

/// Every audio file below `root`, and what could not be read.
pub fn audio_files(root: &Path, excluded: &[PathBuf]) -> (Vec<PathBuf>, Vec<String>) {
    let w = walk(root, excluded, &mut |_, _| {});
    let errors = w.unreadable.iter();
    (
        w.files.into_iter().map(|f| f.path).collect(),
        errors
            .map(|(p, e)| format!("{}: {e}", p.display()))
            .collect(),
    )
}

fn with_duration(skip: Option<String>, ms: Option<i64>) -> Option<String> {
    skip.or_else(|| {
        ms.filter(|ms| *ms < MIN_DURATION_MS)
            .map(|_| "shorter than 60 seconds".to_owned())
    })
}

fn load_known(conn: &Connection) -> anyhow::Result<HashMap<PathBuf, Known>> {
    let mut q = conn.prepare(
        "SELECT f.path, f.id, f.size, f.mtime_ns, f.state, f.duration_ms, f.skip_reason, f.scan_error,
                a.mount
         FROM files f LEFT JOIN scan_audio a ON a.file_id = f.id",
    )?;
    let rows = q.query_map([], |r| {
        let state: String = r.get(4)?;
        Ok((
            bytes_path(r.get(0)?),
            Known {
                id: r.get(1)?,
                size: r.get(2)?,
                mtime_ns: r.get(3)?,
                present: state == "present",
                quarantined: state == "quarantined",
                duration_ms: r.get(5)?,
                skip_reason: r.get(6)?,
                scan_error: r.get(7)?,
                mount: r.get::<_, Option<Vec<u8>>>(8)?.map(bytes_path),
            },
        ))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// `a.mp3` became `A.mp3`: where names ignore case that is the same file, so it keeps its row.
fn follow_case<'a>(
    conn: &Connection,
    known: &mut HashMap<PathBuf, Known>,
    found: impl Iterator<Item = &'a Found>,
) -> anyhow::Result<()> {
    let folded = |p: &Path| p.to_string_lossy().to_lowercase();
    let mut spellings: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for p in known.keys() {
        spellings.entry(folded(p)).or_default().push(p.clone());
    }
    for f in found {
        if known.contains_key(&f.path) {
            continue;
        }
        let old = spellings.get(&folded(&f.path)).and_then(|o| {
            o.iter()
                .find(|o| o.canonicalize().is_ok_and(|p| p == f.path))
        });
        if let Some((_, k)) = old.and_then(|o| known.remove_entry(o)) {
            conn.execute(
                "UPDATE files SET path=?2 WHERE id=?1",
                params![k.id, path_bytes(&f.path)],
            )?;
            known.insert(f.path.clone(), k);
        }
    }
    Ok(())
}

fn set_mount(conn: &Connection, id: i64, mount: &Path) -> anyhow::Result<()> {
    conn.execute(
        "INSERT INTO scan_audio(file_id, mount) VALUES (?1, ?2)
         ON CONFLICT(file_id) DO UPDATE SET mount = excluded.mount",
        params![id, path_bytes(mount)],
    )?;
    Ok(())
}

/// One reading thread per drive; this thread writes to the database in small batches, so an interrupted
/// scan loses at most the last few seconds.
fn read_files(
    lib: &mut Library,
    jobs: Vec<Job>,
    mounts: &Mounts,
    progress: &mut dyn FnMut(Progress),
    report: &mut ScanReport,
) -> anyhow::Result<()> {
    let total = jobs.len();
    progress(Progress::Reading { done: 0, total });
    let drives = by_drive(jobs, |j| &j.file.path);
    let (tx, rx) = mpsc::sync_channel::<(Job, Read)>(256);
    std::thread::scope(|scope| {
        for jobs in drives {
            let tx = tx.clone();
            scope.spawn(move || {
                for job in jobs {
                    let read = read_one(&job.file);
                    if tx.send((job, read)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(tx);
        let rx = rx;
        let mut batch = Vec::new();
        let mut last = Instant::now();
        loop {
            let next = rx.recv();
            let end = next.is_err();
            batch.extend(next.ok());
            if end || batch.len() >= 200 || last.elapsed() > Duration::from_secs(2) {
                let tx = lib.conn_mut().transaction()?;
                for (job, read) in batch.drain(..) {
                    report.read += 1;
                    let skip = with_duration(job.skip.clone(), read.tags.duration_ms);
                    report.skipped += usize::from(skip.is_some());
                    report.broken += usize::from(read.error.is_some());
                    store(&tx, &job.file, &read, skip, mounts)?;
                }
                tx.commit()?;
                last = Instant::now();
                progress(Progress::Reading {
                    done: report.read,
                    total,
                });
            }
            if end {
                return Ok(());
            }
        }
    })
}

fn read_one(f: &Found) -> Read {
    let item = FileRef {
        id: 0,
        path: f.path.clone(),
        size: f.size,
        mtime_ns: f.mtime_ns,
    };
    let failed = |e: String| Read {
        tags: Tags::default(),
        audio: None,
        error: Some(e),
    };
    let io_failed = |e: io::Error| failed(format!("{READ_ERROR}{e}"));
    let mut file: File = match item.open_unchanged() {
        Ok(x) => x,
        Err(e) => return io_failed(e),
    };
    if f.size == 0 {
        return failed("empty file".into());
    }
    let audio = match audio::audio_range(&mut file, f.size as u64) {
        Ok(a) => a,
        Err(e) => return io_failed(e),
    };
    if let Err(e) = io::Seek::rewind(&mut file) {
        return io_failed(e);
    }
    match tags::read(&file, &f.path) {
        Ok(tags) => Read {
            tags,
            audio,
            error: None,
        },
        Err(e) => Read { audio, ..failed(e) },
    }
}

fn store(
    conn: &Connection,
    f: &Found,
    read: &Read,
    skip: Option<String>,
    mounts: &Mounts,
) -> anyhow::Result<()> {
    let t = &read.tags;
    let id: i64 = conn
        .query_row(
            "INSERT INTO files(path, size, mtime_ns, duration_ms, codec, lossless, bitrate_kbps, sample_rate,
                               artist, title, album, genre, skip_reason, scan_error)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
             ON CONFLICT(path) DO UPDATE SET
                size=excluded.size, mtime_ns=excluded.mtime_ns, state='present',
                content_hash=NULL, audio_hash=NULL, fingerprint=NULL,
                duration_ms=excluded.duration_ms, codec=excluded.codec, lossless=excluded.lossless,
                bitrate_kbps=excluded.bitrate_kbps, sample_rate=excluded.sample_rate,
                artist=excluded.artist, title=excluded.title, album=excluded.album, genre=excluded.genre,
                skip_reason=excluded.skip_reason, scan_error=excluded.scan_error
             RETURNING id",
            params![
                path_bytes(&f.path),
                f.size,
                f.mtime_ns,
                t.duration_ms,
                t.codec,
                t.lossless,
                t.bitrate_kbps,
                t.sample_rate,
                t.artist,
                t.title,
                t.album,
                t.genre,
                skip,
                read.error
            ],
            |r| r.get(0),
        )
        .with_context(|| format!("saving {}", f.path.display()))?;
    conn.execute(
        "INSERT OR REPLACE INTO scan_audio(file_id, audio_kind, audio_len, mount) VALUES (?1,?2,?3,?4)",
        params![
            id,
            read.audio.as_ref().map(|a| a.kind),
            read.audio.as_ref().map(|a| a.len() as i64),
            path_bytes(mounts.of(&f.path))
        ],
    )?;
    Ok(())
}

fn mark_missing(
    lib: &mut Library,
    known: &HashMap<PathBuf, Known>,
    seen: &HashSet<PathBuf>,
    walks: &[(walk::Walk, PathBuf)],
    mounts: &Mounts,
    report: &mut ScanReport,
) -> anyhow::Result<()> {
    let tx = lib.conn_mut().transaction()?;
    for (w, root) in walks {
        let gone: Vec<_> = known
            .iter()
            .filter(|(p, k)| k.present && p.starts_with(root) && !seen.contains(*p))
            // Recorded by an earlier scan, in a folder this one does not enter.
            .filter(|(p, _)| {
                !(p.strip_prefix(root).is_ok_and(in_tool_folder) && p.symlink_metadata().is_ok())
            })
            .collect();
        if gone.is_empty() {
            continue;
        }
        if w.files.is_empty() {
            report.warnings.push(format!(
                "{}: no music found, but {} files are known here. Is the drive mounted? Nothing was marked missing.",
                root.display(),
                gone.len()
            ));
            continue;
        }
        let mut unmounted = 0;
        for (p, k) in gone {
            if w.unreadable.iter().any(|(u, _)| p.starts_with(u)) {
                continue;
            }
            if k.mount.as_ref().is_some_and(|m| !mounts.contains(m)) {
                unmounted += 1;
                continue;
            }
            let absent = p
                .symlink_metadata()
                .is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
            if absent {
                report.missing += tx.execute(
                    "UPDATE files SET state='missing' WHERE id=?1 AND state='present'",
                    [k.id],
                )?;
            }
        }
        if unmounted > 0 {
            report.warnings.push(format!(
                "{}: {unmounted} files are on a drive that is not mounted now; they are kept",
                root.display()
            ));
        }
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod testfiles;
#[cfg(test)]
mod testlocks;
#[cfg(test)]
mod tests;
