//! A playlist as plain files in a new folder, for other programs. Nothing that exists is changed: the
//! sources are only read, the folder is new, and a run that fails removes what it made and no more.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, bail, ensure};
use dj_organizer_core::{
    paths::bytes_path,
    rusqlite::{Connection, OptionalExtension},
    shown_name,
};
use serde::Serialize;

use crate::names::{fold, printable, printable_path, safe_name, shorten};

/// What rekordbox reads, from its manual.
const REKORDBOX: [&str; 8] = ["mp3", "m4a", "mp4", "wav", "aif", "aiff", "flac", "fla"];
/// The largest file FAT32 can hold.
pub const FAT32_MAX: u64 = u32::MAX as u64;
/// Room a file takes beyond its bytes, and the list.
const SPARE_PER_FILE: u64 = 64 * 1024;
const PART: &str = ".copy.part";

/// One entry of the list, as the library knows it.
#[derive(Debug, Clone)]
pub struct Track {
    id: i64,
    /// `None` when the library has no file for it any more.
    path: Option<PathBuf>,
    artist: String,
    /// As the file's tag has it; empty when it has none.
    title: String,
    seconds: Option<i64>,
}

impl Track {
    fn label(&self) -> String {
        match &self.path {
            Some(path) => printable(&shown_name(path, &self.artist, &self.title).to_string()),
            None => format!("track {}", self.id),
        }
    }
}

/// The tracks `ids`, in that order. An id the library does not know stays, to be named as left out.
pub fn tracks(conn: &Connection, ids: &[i64]) -> anyhow::Result<Vec<Track>> {
    let mut q = conn.prepare(
        "SELECT path, state, coalesce(artist, ''), coalesce(title, ''), duration_ms
         FROM files WHERE id = ?1",
    )?;
    ids.iter()
        .map(|&id| {
            let found = q
                .query_row([id], |r| {
                    let state: String = r.get(1)?;
                    Ok(Track {
                        id,
                        path: (state == "present")
                            .then(|| r.get(0).map(bytes_path))
                            .transpose()?,
                        artist: r.get(2)?,
                        title: r.get(3)?,
                        seconds: r.get::<_, Option<i64>>(4)?.map(|ms| ms / 1000),
                    })
                })
                .optional()?;
            Ok(found.unwrap_or(Track {
                id,
                path: None,
                artist: String::new(),
                title: String::new(),
                seconds: None,
            }))
        })
        .collect()
}

#[derive(Debug, Clone, Copy)]
pub struct Options<'a> {
    /// Of the playlist; names the folder and the list.
    pub name: &'a str,
    /// The new folder is made in here.
    pub to: &'a Path,
    /// With an .m3u8, and only kinds rekordbox reads.
    pub rekordbox: bool,
    pub numbered: bool,
    /// The new folder as the computer with rekordbox sees it, for full paths in the list.
    pub there: Option<&'a str>,
}

/// What the file system of the target can take.
#[derive(Debug, Clone, Copy)]
pub struct Volume {
    pub free: u64,
    /// `None` when there is no known limit.
    pub max_file: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Left {
    pub name: String,
    pub why: String,
}

#[derive(Debug)]
pub struct Done {
    pub folder: PathBuf,
    pub files: usize,
    pub left: Vec<Left>,
    pub list: Option<PathBuf>,
    pub warnings: Vec<String>,
}

/// What this run made. Dropped before `keep`, it is removed again.
struct Made {
    folder: PathBuf,
    files: Vec<PathBuf>,
    keep: bool,
}

impl Drop for Made {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        for f in &self.files {
            let _ = fs::remove_file(f);
        }
        // Stays when something that is not ours is in it.
        let _ = fs::remove_dir(&self.folder);
    }
}

enum Stopped {
    /// The source cannot be read: the track is left out.
    Source(String),
    /// Writing failed: the run ends.
    Target(io::Error),
    Cancelled,
}

/// Writes the folder. `volume` is asked about the target once. `step` gets the files done and in all,
/// also in the middle of a file, and stops the run with `false`; then the answer is `None`.
pub fn write(
    tracks: &[Track],
    o: &Options,
    volume: impl FnOnce(&Path) -> anyhow::Result<Volume>,
    step: &mut dyn FnMut(usize, usize) -> bool,
) -> anyhow::Result<Option<Done>> {
    ensure!(!tracks.is_empty(), "There are no tracks to export.");
    let there = o.there.map(str::trim).filter(|t| !t.is_empty());
    ensure!(
        there.is_none_or(|t| printable(t) == t),
        "The folder on the rekordbox computer cannot hold a line break or other control characters."
    );
    let to = target(o.to)?;
    let volume = volume(&to)?;

    let mut left = Vec::new();
    let mut seen = HashSet::new();
    let mut ready = Vec::new();
    for t in tracks.iter().filter(|t| seen.insert(t.id)) {
        match source(t, o.rekordbox, volume.max_file) {
            Ok((path, size)) => ready.push((t, path, size)),
            Err(why) => left.push(Left {
                name: t.label(),
                why,
            }),
        }
    }
    nothing(ready.is_empty(), &left)?;
    let needed: u64 = ready
        .iter()
        .map(|r| r.2.saturating_add(SPARE_PER_FILE))
        .sum();
    ensure!(
        needed <= volume.free,
        "Not enough room in {}: {} are needed, {} are free.",
        printable_path(&to),
        size(needed),
        size(volume.free)
    );

    let base = safe_name(o.name, 80, 180).unwrap_or_else(|| "Export".into());
    let folder = new_folder(&to, &base)?;
    let mut made = Made {
        folder: folder.clone(),
        files: Vec::new(),
        keep: false,
    };
    let total = ready.len();
    let digits = total.to_string().len().max(2);
    let mut names = HashMap::new();
    let mut taken = HashSet::new();
    for (at, (t, path, _)) in ready.into_iter().enumerate() {
        // No gaps in the numbers when a file turns out to be unreadable.
        let number = o
            .numbered
            .then(|| format!("{:0digits$} - ", names.len() + 1));
        let name = file_name(t, &path, number.as_deref(), &taken);
        match copy(&path, &folder, &name, &mut || step(at, total)) {
            Ok(()) => {
                made.files.push(folder.join(&name));
                taken.insert(fold(&name));
                names.insert(t.id, name);
            }
            Err(Stopped::Source(why)) => left.push(Left {
                name: t.label(),
                why,
            }),
            Err(Stopped::Cancelled) => return Ok(None),
            Err(Stopped::Target(e)) => {
                return Err(anyhow::Error::new(e).context(format!(
                    "{name} could not be written to {}. Nothing of this export was left there",
                    printable_path(&to)
                )));
            }
        }
    }
    nothing(names.is_empty(), &left)?;

    let list = if o.rekordbox {
        let name = format!("{base}.m3u8");
        let text = list(tracks, &names, there);
        let path = folder.join(&name);
        put(&folder, &name, &mut |f| {
            f.write_all(text.as_bytes()).map_err(Stopped::Target)
        })
        .map_err(|e| match e {
            Stopped::Target(e) => anyhow::Error::new(e),
            _ => anyhow::anyhow!("the list was not written"),
        })
        .with_context(|| format!("{name} could not be written"))?;
        made.files.push(path.clone());
        Some(path)
    } else {
        None
    };
    step(total, total);
    made.keep = true;
    let mut warnings = Vec::new();
    if folder.file_name() != Some(base.as_ref()) {
        warnings.push(format!(
            "A folder named {base} was there already and was left alone."
        ));
    }
    Ok(Some(Done {
        folder,
        files: names.len(),
        left,
        list,
        warnings,
    }))
}

/// The real path of the folder the user chose.
fn target(to: &Path) -> anyhow::Result<PathBuf> {
    ensure!(to.is_absolute(), "Choose a folder for the files.");
    let real = to
        .canonicalize()
        .ok()
        .filter(|p| p.is_dir())
        .with_context(|| format!("{} is not a folder that is there.", printable_path(to)))?;
    let own = |p: &Path| {
        p.components().any(|c| {
            let c = c.as_os_str().to_string_lossy();
            c.eq_ignore_ascii_case(".dj-organizer") || c.eq_ignore_ascii_case("_quarantine")
        })
    };
    ensure!(
        !own(to) && !own(&real),
        "Choose another folder: dj-organizer keeps its own files in this one."
    );
    Ok(real)
}

/// The file of a track and its size, or why it is left out.
fn source(t: &Track, rekordbox: bool, max_file: Option<u64>) -> Result<(PathBuf, u64), String> {
    const GONE: &str = "the file is not there any more";
    let path = t.path.clone().ok_or(GONE)?;
    let kind = extension(&path).to_lowercase();
    if rekordbox && !REKORDBOX.contains(&kind.as_str()) {
        return Err(if kind.is_empty() {
            "rekordbox cannot read a file without a known ending".into()
        } else {
            format!("rekordbox cannot read .{kind} files")
        });
    }
    let meta = fs::metadata(&path).map_err(|e| unreadable(&e))?;
    if !meta.is_file() {
        return Err(GONE.into());
    }
    if max_file.is_some_and(|max| meta.len() > max) {
        return Err("larger than 4 GB, which this FAT32 drive cannot hold".into());
    }
    File::open(&path).map_err(|e| unreadable(&e))?;
    Ok((path, meta.len()))
}

fn unreadable(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        "the file is not there any more".into()
    } else {
        format!("the file cannot be read: {e}")
    }
}

fn nothing(empty: bool, left: &[Left]) -> anyhow::Result<()> {
    if empty {
        let why: Vec<String> = left
            .iter()
            .take(8)
            .map(|l| format!("{}: {}", l.name, l.why))
            .collect();
        bail!("None of the tracks can be exported.\n{}", why.join("\n"));
    }
    Ok(())
}

fn size(bytes: u64) -> String {
    if bytes < 1_000_000_000 {
        format!("{} MB", bytes.div_ceil(1_000_000))
    } else {
        format!("{:.1} GB", bytes as f64 / 1e9)
    }
}

/// `<base>`, or `<base> (2)` and so on: always one that did not exist.
fn new_folder(to: &Path, base: &str) -> anyhow::Result<PathBuf> {
    for n in 1..1000 {
        let folder = to.join(match n {
            1 => base.to_owned(),
            n => format!("{base} ({n})"),
        });
        match fs::create_dir(&folder) {
            Ok(()) => return Ok(folder),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("No folder could be made in {}", printable_path(to)));
            }
        }
    }
    bail!("There are too many folders named {base} already.")
}

/// The ending of a file, when it is one that every system takes.
fn extension(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.len() <= 8 && e.bytes().all(|b| b.is_ascii_alphanumeric()))
        .unwrap_or_default()
        .to_owned()
}

/// At most about 120 characters, valid on Windows, Mac and FAT32, and new also when case is ignored.
fn file_name(t: &Track, path: &Path, number: Option<&str>, taken: &HashSet<String>) -> String {
    let own = path.file_stem().unwrap_or_default().to_string_lossy();
    let wanted = if t.title.trim().is_empty() {
        own.clone().into_owned()
    } else {
        shown_name(path, &t.artist, &t.title).to_string()
    };
    let stem = safe_name(&wanted, 100, 200)
        .or_else(|| safe_name(&own, 100, 200))
        .unwrap_or_else(|| "track".into());
    let ext = extension(path);
    let ext = if ext.is_empty() {
        ext
    } else {
        format!(".{ext}")
    };
    let number = number.unwrap_or_default();
    // A line of a list that starts with # is a comment.
    let stem = match stem.strip_prefix('#') {
        Some(rest) if number.is_empty() => format!("_{rest}"),
        _ => stem,
    };
    let mut name = format!("{number}{stem}{ext}");
    let mut n = 1;
    while taken.contains(&fold(&name)) {
        n += 1;
        let short = shorten(&stem, 94, 190).trim_end();
        name = format!("{number}{short} ({n}){ext}");
    }
    name
}

/// Makes `folder/name` under a temporary name first. Never replaces a file.
fn put(
    folder: &Path,
    name: &str,
    fill: &mut dyn FnMut(&mut File) -> Result<(), Stopped>,
) -> Result<(), Stopped> {
    let part = folder.join(PART);
    let to = folder.join(name);
    let mut file = File::create_new(&part).map_err(Stopped::Target)?;
    let done = fill(&mut file)
        .and_then(|()| file.sync_all().map_err(Stopped::Target))
        .and_then(|()| {
            drop(file);
            if fs::symlink_metadata(&to).is_ok() {
                return Err(Stopped::Target(io::ErrorKind::AlreadyExists.into()));
            }
            fs::rename(&part, &to).map_err(Stopped::Target)
        });
    if done.is_err() {
        let _ = fs::remove_file(&part);
    }
    done
}

fn copy(
    from: &Path,
    folder: &Path,
    name: &str,
    go_on: &mut dyn FnMut() -> bool,
) -> Result<(), Stopped> {
    if !go_on() {
        return Err(Stopped::Cancelled);
    }
    let source = |e: io::Error| Stopped::Source(unreadable(&e));
    let mut input = File::open(from).map_err(source)?;
    put(folder, name, &mut |out| {
        let mut buffer = vec![0; 1 << 20];
        let mut written = 0;
        loop {
            let n = match input.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(source(e)),
            };
            out.write_all(&buffer[..n]).map_err(Stopped::Target)?;
            written += n as u64;
            if !go_on() {
                return Err(Stopped::Cancelled);
            }
        }
        if fs::metadata(from).map_err(source)?.len() != written {
            return Err(Stopped::Source(
                "the file changed while it was copied".into(),
            ));
        }
        if out.metadata().map_err(Stopped::Target)?.len() != written {
            return Err(Stopped::Target(io::Error::other("the copy is incomplete")));
        }
        Ok(())
    })
}

/// Names only, or full paths below `there`; then as that system writes them.
fn list(tracks: &[Track], names: &HashMap<i64, String>, there: Option<&str>) -> String {
    let start = there.map(|t| {
        let drive =
            matches!(t.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic());
        if drive || t.starts_with(r"\\") {
            format!("{}\\", t.trim_end_matches(['\\', '/']))
        } else {
            format!("{}/", t.trim_end_matches('/'))
        }
    });
    let start = start.unwrap_or_default();
    let mut out = String::from("#EXTM3U\n");
    for t in tracks {
        let Some(name) = names.get(&t.id) else {
            continue;
        };
        let seconds = t.seconds.unwrap_or(-1);
        out += &format!("#EXTINF:{seconds},{}\n{start}{name}\n", t.label());
    }
    out
}

#[cfg(test)]
#[path = "folder_tests.rs"]
mod tests;
