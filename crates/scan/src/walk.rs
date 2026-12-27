use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use walkdir::WalkDir;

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

pub fn walk(root: &Path, excluded: &[PathBuf]) -> Walk {
    let mut out = Walk::default();
    let entries = WalkDir::new(root).into_iter().filter_entry(|e| {
        if e.depth() == 0 || !e.file_type().is_dir() {
            return true;
        }
        let name = e.file_name().to_string_lossy().to_lowercase();
        let hidden = HIDDEN.contains(&name.as_str()) || name.starts_with(".trash");
        !(hidden || excluded.iter().any(|x| x == e.path()))
    });
    for entry in entries {
        let found = entry.and_then(|e| {
            let audio = e.file_type().is_file() && is_audio(e.path());
            let meta = audio.then(|| e.metadata()).transpose()?;
            Ok((e, meta))
        });
        match found {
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
