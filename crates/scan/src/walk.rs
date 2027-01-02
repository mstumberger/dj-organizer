use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use walkdir::{DirEntry, WalkDir};

use crate::files::{extension, mtime_ns};

const AUDIO: &[&str] = &[
    "aac", "aif", "aifc", "aiff", "alac", "ape", "flac", "m4a", "mp3", "oga", "ogg", "opus", "wav",
    "wma", "wv",
];
const PROJECT: &[&str] = &["als", "cpr", "flp", "logicx", "ptx", "rpp"];
/// Never entered: deleted files and system folders.
const HIDDEN: &[&str] = &[
    "$recycle.bin",
    "system volume information",
    "lost+found",
    ".dj-organizer",
];

/// Folders of programming tools: thousands of files, no music. Never entered below the chosen folder.
const TOOLS: &[&str] = &[
    ".git",
    "node_modules",
    "venv",
    ".venv",
    "site-packages",
    "__pycache__",
];

/// Whether a path below the chosen folder goes through a tool folder.
pub fn in_tool_folder(below: &Path) -> bool {
    below
        .parent()
        .is_some_and(|d| d.iter().any(|c| TOOLS.iter().any(|t| c == *t)))
}

pub fn is_audio(p: &Path) -> bool {
    AUDIO.contains(&extension(p).as_str())
        // "._name.mp3" is what macOS leaves behind on foreign drives, not music.
        && !p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b"._"))
}

#[derive(Debug, Clone)]
pub struct Found {
    pub path: PathBuf,
    pub size: i64,
    pub mtime_ns: i64,
}

#[derive(Debug, Default)]
pub struct Walk {
    pub files: Vec<Found>,
    /// Folders holding a music production project.
    pub projects: HashSet<PathBuf>,
    /// What could not be read: nothing below it may be called missing.
    pub unreadable: Vec<(PathBuf, String)>,
}

fn entries<'a>(
    root: &Path,
    excluded: &'a [PathBuf],
) -> impl Iterator<Item = walkdir::Result<DirEntry>> + 'a {
    WalkDir::new(root).into_iter().filter_entry(move |e| {
        if e.depth() == 0 || !e.file_type().is_dir() {
            return true;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        let hidden = HIDDEN.contains(&name.as_str())
            || name.starts_with(".trash")
            || TOOLS.iter().any(|t| e.file_name() == *t);
        !(hidden || excluded.iter().any(|x| x == e.path()))
    })
}

/// Whether there is music below `root`. Gives up after `limit`, for folders full of other things.
pub fn holds_audio(root: &Path, excluded: &[PathBuf], limit: Duration) -> bool {
    let start = Instant::now();
    entries(root, excluded)
        .take_while(|_| start.elapsed() < limit)
        .flatten()
        .any(|e| e.file_type().is_file() && is_audio(e.path()))
}

/// `seen` is told of every folder and file, and whether it is music.
pub fn walk(root: &Path, excluded: &[PathBuf], seen: &mut dyn FnMut(&DirEntry, bool)) -> Walk {
    let mut out = Walk::default();
    for entry in entries(root, excluded) {
        let found = entry.and_then(|e| {
            let audio = e.file_type().is_file() && is_audio(e.path());
            seen(&e, audio);
            let meta = audio.then(|| e.metadata()).transpose()?;
            Ok((e, meta))
        });
        match found {
            // The library stores names as text; a repaired name would be the name of another file.
            Ok((e, Some(_))) if cfg!(windows) && e.path().to_str().is_none() => {
                let why = "skipped, its name is not valid Unicode; give it another name";
                out.unreadable.push((e.into_path(), why.to_owned()));
            }
            Ok((e, Some(m))) => out.files.push(Found {
                path: e.into_path(),
                size: m.len() as i64,
                mtime_ns: mtime_ns(&m),
            }),
            Ok((e, None)) => {
                if PROJECT.contains(&extension(e.path()).as_str())
                    && let Some(dir) = e.path().parent()
                {
                    out.projects.insert(dir.to_owned());
                }
            }
            Err(e) => out.unreadable.push((
                e.path().unwrap_or(root).to_owned(),
                e.io_error()
                    .map_or_else(|| e.to_string(), |x| x.to_string()),
            )),
        }
    }
    out
}

/// A folder name that marks samples, stems or projects. `below` is the path below the scanned folder, so
/// a folder the user names directly is always scanned.
pub fn folder_skip(below: &Path) -> Option<String> {
    let dir = below.parent()?;
    dir.components().find_map(|c| {
        let raw = c.as_os_str().to_string_lossy();
        let words: Vec<String> = raw
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect();
        let has = |w: &str| words.iter().any(|x| x == w);
        let pair = |a: &str, b: &str| words.windows(2).any(|p| p[0] == a && p[1] == b);
        let kind = if has("sample") || has("samples") || has("samplepack") {
            "samples"
        } else if has("stems") || pair("stem", "pack") {
            "stems"
        } else if has("oneshots")
            || pair("one", "shot")
            || pair("one", "shots")
            || pair("drum", "kit")
            || pair("drum", "kits")
            || pair("drum", "loops")
            || has("drumkit")
        {
            "drum kit"
        } else if has("ableton")
            || has("flstudio")
            || pair("fl", "studio")
            || pair("project", "files")
        {
            "music project"
        } else {
            return None;
        };
        Some(format!("{kind} folder: {raw}"))
    })
}
