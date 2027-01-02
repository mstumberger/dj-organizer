//! Many files through the analyser at once: one reader per drive goes ahead of the workers, one
//! queue feeds them, and the results come back to the calling thread, which alone writes them down.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, mpsc};

use crate::{AnalysisError, Both, Range, analyze_file};

/// What one worker needs for one track, about.
const PER_WORKER: u64 = 500 << 20;
/// Read ahead of the workers, all drives together.
const AHEAD: u64 = 1 << 30;

/// Workers for this many cores and this much free memory: four cores stay for the rest, and half of
/// the memory.
pub fn workers(cores: usize, available: u64) -> usize {
    let fit = usize::try_from(available / 2 / PER_WORKER).unwrap_or(usize::MAX);
    cores.saturating_sub(4).min(fit).max(1)
}

/// Workers for this machine, as it is now.
pub fn default_workers() -> usize {
    let cores = std::thread::available_parallelism().map_or(2, |n| n.get());
    // Unknown: room for four.
    workers(cores, free_memory().unwrap_or(8 * PER_WORKER))
}

#[cfg(unix)]
fn free_memory() -> Option<u64> {
    let meminfo = std::fs::read_to_string("/proc/meminfo").ok()?;
    let line = meminfo
        .lines()
        .find_map(|l| l.strip_prefix("MemAvailable:"))?;
    let kb = line.split_whitespace().next()?.parse::<u64>().ok()?;
    Some(kb.saturating_mul(1024))
}

#[cfg(windows)]
fn free_memory() -> Option<u64> {
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_memory();
    Some(system.available_memory()).filter(|free| *free > 0)
}

/// The window, the player and other programs come before this thread. It works without that too.
#[cfg(unix)]
fn step_back() {
    let _ = rustix::process::nice(10);
}

#[cfg(windows)]
fn step_back() {}

/// Files with the same number are read one after another.
#[cfg(unix)]
fn drive(path: &Path, _seen: &mut Vec<PathBuf>) -> u64 {
    use std::os::unix::fs::MetadataExt;
    path.metadata().map_or(0, |m| m.dev())
}

#[cfg(windows)]
fn drive(path: &Path, seen: &mut Vec<PathBuf>) -> u64 {
    let root = path.ancestors().last().unwrap_or(path);
    let at = seen.iter().position(|d| d == root).unwrap_or_else(|| {
        seen.push(root.to_owned());
        seen.len() - 1
    });
    at as u64
}

struct Ahead {
    bytes: Mutex<u64>,
    freed: Condvar,
    /// Nobody takes files any more.
    over: AtomicBool,
}

impl Ahead {
    /// Waits for room. One file larger than the whole budget goes alone.
    fn take(&self, size: u64) {
        let mut held = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        while *held > 0 && *held + size > AHEAD && !self.over.load(Ordering::SeqCst) {
            held = self.freed.wait(held).unwrap_or_else(|e| e.into_inner());
        }
        *held += size;
    }

    fn give(&self, size: u64) {
        *self.bytes.lock().unwrap_or_else(|e| e.into_inner()) -= size;
        self.freed.notify_all();
    }

    fn end(&self) {
        self.over.store(true, Ordering::SeqCst);
        let _held = self.bytes.lock().unwrap_or_else(|e| e.into_inner());
        self.freed.notify_all();
    }
}

/// Ends the readers however the caller leaves.
struct End<'a>(&'a Ahead);

impl Drop for End<'_> {
    fn drop(&mut self) {
        self.0.end();
    }
}

/// Reads the whole file once, so that the decoder finds it in memory. A file that cannot be read is
/// reported by the analyser.
fn warm(path: &Path, buffer: &mut [u8]) {
    if let Ok(mut file) = File::open(path) {
        while file.read(buffer).is_ok_and(|n| n > 0) {}
    }
}

/// Calls `each` on this thread with every result, as it arrives. Once `stop` is true no further file
/// is started; what is running ends and is still reported.
pub fn analyze_many(
    files: Vec<(i64, PathBuf)>,
    range: Range,
    threads: usize,
    stop: &(dyn Fn() -> bool + Sync),
    mut each: impl FnMut(usize, i64, &Path, Result<Both, AnalysisError>) -> Result<(), AnalysisError>,
) -> Result<(), AnalysisError> {
    let threads = threads.clamp(1, files.len().max(1));
    // Also bounds what the decoders do in parallel inside.
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .start_handler(|_| step_back())
        .build()
        .map_err(|e| AnalysisError::Input(e.to_string()))?;
    let mut drives: BTreeMap<u64, Vec<(i64, PathBuf, u64)>> = BTreeMap::new();
    let mut seen = Vec::new();
    for (id, path) in files {
        let size = path.metadata().map_or(0, |m| m.len());
        let drive = drive(&path, &mut seen);
        drives.entry(drive).or_default().push((id, path, size));
    }
    let ahead = Ahead {
        bytes: Mutex::new(0),
        freed: Condvar::new(),
        over: AtomicBool::new(false),
    };
    let (read, queue) = mpsc::sync_channel::<(i64, PathBuf, u64)>(threads);
    let queue = Mutex::new(queue);
    let (send, receive) = mpsc::channel();
    std::thread::scope(|scope| {
        let (ahead, queue, pool) = (&ahead, &queue, &pool);
        let _end = End(ahead);
        for files in drives.into_values() {
            let read = read.clone();
            scope.spawn(move || {
                let mut buffer = vec![0; 1 << 20];
                for (id, path, size) in files {
                    ahead.take(size);
                    if stop() || ahead.over.load(Ordering::SeqCst) {
                        return;
                    }
                    warm(&path, &mut buffer);
                    if read.send((id, path, size)).is_err() {
                        return;
                    }
                }
            });
        }
        drop(read);
        for _ in 0..threads {
            let send = send.clone();
            scope.spawn(move || {
                loop {
                    let next = queue.lock().unwrap_or_else(|e| e.into_inner()).recv();
                    let Ok((id, path, size)) = next else {
                        return;
                    };
                    // Cancelled or given up: what was read ahead is only taken off the queue.
                    let skip = stop() || ahead.over.load(Ordering::SeqCst);
                    let result = (!skip).then(|| pool.install(|| analyze_file(&path, range)));
                    ahead.give(size);
                    if let Some(result) = result
                        && send.send((id, path, result)).is_err()
                    {
                        ahead.end();
                    }
                }
            });
        }
        drop(send);
        for (done, (id, path, result)) in receive.into_iter().enumerate() {
            each(done + 1, id, &path, result)?;
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    #[test]
    fn workers_leave_four_cores_and_half_the_memory() {
        assert_eq!(workers(32, 40 * GB), 28);
        assert_eq!(workers(32, 10 * GB), 10);
        assert_eq!(workers(32, GB), 1);
        assert_eq!(workers(32, 0), 1);
        assert_eq!(workers(4, 40 * GB), 1);
        assert_eq!(workers(1, 40 * GB), 1);
        assert!(default_workers() >= 1);
    }

    /// Mono 16 bit, a click on every beat.
    fn wav(path: &Path, bpm: f64) {
        let rate = 8_000u32;
        let samples = rate * 20;
        let mut out = b"RIFF".to_vec();
        out.extend((36 + samples * 2).to_le_bytes());
        out.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
        out.extend(rate.to_le_bytes());
        out.extend((rate * 2).to_le_bytes());
        out.extend(b"\x02\0\x10\0data");
        out.extend((samples * 2).to_le_bytes());
        let beat = f64::from(rate) * 60.0 / bpm;
        for i in 0..samples {
            let click = f64::from(i) % beat < 200.0;
            out.extend((if click { 20_000i16 } else { 300 }).to_le_bytes());
        }
        std::fs::write(path, out).unwrap();
    }

    fn files(dir: &Path) -> Vec<(i64, PathBuf)> {
        let mut files: Vec<_> = (0..8)
            .map(|i| {
                let path = dir.join(format!("{i}.wav"));
                wav(&path, 120.0 + f64::from(i) * 4.0);
                (i64::from(i), path)
            })
            .collect();
        std::fs::write(&files[3].1, b"not audio").unwrap();
        files.push((99, dir.join("gone.wav")));
        files
    }

    fn run(files: Vec<(i64, PathBuf)>, threads: usize) -> BTreeMap<i64, Option<Both>> {
        let mut out = BTreeMap::new();
        analyze_many(
            files,
            Range::default(),
            threads,
            &|| false,
            |_, id, _, result| {
                out.insert(id, result.ok());
                Ok(())
            },
        )
        .unwrap();
        out
    }

    #[test]
    fn many_workers_give_what_one_gives_and_a_bad_file_stops_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let files = files(dir.path());
        let one = run(files.clone(), 1);
        assert_eq!(one.len(), 9);
        assert_eq!(one.values().filter(|r| r.is_some()).count(), 7);
        assert!(one[&3].is_none() && one[&99].is_none());
        assert_eq!(run(files, 6), one);
    }

    #[test]
    fn stopping_starts_no_further_file() {
        let dir = tempfile::tempdir().unwrap();
        let stopped = AtomicBool::new(false);
        let mut seen = 0;
        analyze_many(
            files(dir.path()),
            Range::default(),
            2,
            &|| stopped.load(Ordering::SeqCst),
            |_, _, _, _| {
                seen += 1;
                stopped.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .unwrap();
        // The first one and at most what the other worker had started.
        assert!((1..=3).contains(&seen), "{seen}");
    }

    #[test]
    fn an_error_from_the_caller_ends_everything() {
        let dir = tempfile::tempdir().unwrap();
        let gave_up = analyze_many(
            files(dir.path()),
            Range::default(),
            2,
            &|| false,
            |_, _, _, _| Err(AnalysisError::Input("no".into())),
        );
        assert!(gave_up.is_err());
    }
}
