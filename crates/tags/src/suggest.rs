//! Tags a track could have, from the genre in its file and the folders it lies in.

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use dj_organizer_core::{
    MasterLayout, paths,
    rusqlite::{Connection, Transaction, TransactionBehavior, params},
};
use dj_organizer_scan::files::bytes_path;
use lofty::id3::v1::GENRES;

use crate::{
    TagError,
    tags::{clean_name, key},
};

/// Words that say nothing about the music.
const EMPTY_WORDS: [&str; 35] = [
    "all",
    "audio",
    "backup",
    "copy",
    "dj",
    "download",
    "downloads",
    "flac",
    "genre",
    "glasba",
    "inbox",
    "kopija",
    "misc",
    "mp3",
    "music",
    "muzika",
    "neue ordner",
    "neuer ordner",
    "new",
    "new folder",
    "none",
    "nova mapa",
    "other",
    "playlist",
    "playlists",
    "songs",
    "temp",
    "tracks",
    "undefined",
    "unknown",
    "unsorted",
    "untitled",
    "untitled folder",
    "usb",
    "wav",
];

/// The names in a genre text: "(17)Hard Techno; Schranz/Techno" gives Rock, Hard Techno, Schranz, Techno.
pub(crate) fn genres(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    for part in text.split([';', '/', ',', '|', '\0']) {
        let mut rest = part.trim();
        while let Some((number, after)) = rest.strip_prefix('(').and_then(|r| r.split_once(')')) {
            let Some(name) = numbered(number) else { break };
            found.push(name.to_owned());
            rest = after.trim();
        }
        match numbered(rest) {
            Some(name) => found.push(name.to_owned()),
            None => found.extend(word(rest)),
        }
    }
    found
}

fn numbered(text: &str) -> Option<&'static str> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    GENRES.get(text.parse::<usize>().ok()?).copied()
}

/// Empty words, plain numbers and years are no tags.
fn word(text: &str) -> Option<String> {
    clean_name(text).filter(|n| n.chars().any(char::is_alphabetic) && !says_nothing(&key(n)))
}

/// "new folder (2)", "new folder 2" and "new folder copy" say as little as "new folder".
fn says_nothing(mut folded: &str) -> bool {
    loop {
        if EMPTY_WORDS.contains(&folded) {
            return true;
        }
        let Some(rest) = without_copy(folded) else {
            return false;
        };
        folded = rest.trim_end();
    }
}

fn without_copy(folded: &str) -> Option<&str> {
    for end in [" copy", " kopija", " kopie"] {
        if let Some(rest) = folded.strip_suffix(end) {
            return Some(rest);
        }
    }
    let open = folded.strip_suffix(')').unwrap_or(folded);
    let rest = open.trim_end_matches(|c: char| c.is_ascii_digit());
    if rest.len() == open.len() {
        return None;
    }
    match folded.ends_with(')') {
        true => rest.strip_suffix('('),
        false => Some(rest),
    }
}

/// Folder names below `base`.
fn folders(path: &Path, base: &Path) -> Vec<String> {
    let Some(dir) = path.strip_prefix(base).ok().and_then(Path::parent) else {
        return Vec::new();
    };
    dir.components()
        .filter_map(|c| c.as_os_str().to_str())
        .filter_map(folder)
        .collect()
}

/// "Artist - Album" is a release, not a kind of music.
fn folder(name: &str) -> Option<String> {
    word(name).filter(|_| !name.contains(" - "))
}

struct File {
    id: i64,
    /// Where it was before dj-organizer moved it: the folders it had then say more.
    path: PathBuf,
    mount: Option<Vec<u8>>,
    genre: Option<String>,
}

fn files(conn: &Connection) -> Result<Vec<File>, TagError> {
    Ok(conn
        .prepare(
            "SELECT f.id, coalesce((SELECT m.from_path FROM moves m WHERE m.file_id = f.id AND m.state = 'done'
                                    ORDER BY m.id LIMIT 1), f.path), a.mount, f.genre
             FROM files f LEFT JOIN scan_audio a ON a.file_id = f.id
             WHERE f.state = 'present' AND f.skip_reason IS NULL ORDER BY f.id",
        )?
        .query_map([], |r| {
            Ok(File {
                id: r.get(0)?,
                path: bytes_path(r.get(1)?),
                mount: r.get(2)?,
                genre: r.get(3)?,
            })
        })?
        .collect::<Result<_, _>>()?)
}

/// The folder that holds all of `files`.
fn shared<'a>(files: impl Iterator<Item = &'a File>) -> PathBuf {
    let mut dirs = files.filter_map(|f| f.path.parent());
    let mut base = dirs.next().unwrap_or(Path::new("/"));
    for dir in dirs {
        base = base
            .ancestors()
            .find(|a| dir.starts_with(a))
            .unwrap_or(Path::new("/"));
    }
    base.to_owned()
}

/// The name of a folder all files of a drive share, unless it only says where things are: a drive,
/// the master folder, the home folder, or a folder one of these lies in.
fn shared_name(base: &Path, mount: Option<&[u8]>, layout: &MasterLayout) -> Option<String> {
    let mount = mount.map(|m| bytes_path(m.to_owned()));
    let home = std::env::home_dir().map(|h| if cfg!(windows) { paths::folder(h) } else { h });
    let places = [mount.as_deref(), Some(layout.root()), home.as_deref()];
    if places.into_iter().flatten().any(|p| p.starts_with(base)) {
        return None;
    }
    base.file_name()?.to_str().and_then(folder)
}

/// Works out all suggestions again; what the user accepted or refused stays. Gives how many are open.
pub fn suggest(conn: &Connection, layout: &MasterLayout) -> Result<usize, TagError> {
    // Other jobs may write to the library meanwhile.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let files = files(&tx)?;
    // Which folders were scanned is not recorded: below the master folder, or below what the files
    // of one drive have in common.
    let mut bases: HashMap<&Option<Vec<u8>>, (PathBuf, Option<String>)> = HashMap::new();
    let mut drives: BTreeMap<&Option<Vec<u8>>, Vec<&File>> = BTreeMap::new();
    for f in files.iter().filter(|f| !f.path.starts_with(layout.root())) {
        drives.entry(&f.mount).or_default().push(f);
    }
    for (mount, files) in drives {
        let base = shared(files.into_iter());
        let name = shared_name(&base, mount.as_deref(), layout);
        bases.insert(mount, (base, name));
    }

    tx.execute("DELETE FROM track_tags WHERE source = 'suggested'", [])?;
    let mut tags: HashMap<String, Option<i64>> = tx
        .prepare("SELECT folded, tag_id FROM tag_names UNION ALL SELECT folded, id FROM tags")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut open = 0;
    {
        let mut add = tx.prepare("INSERT INTO tags(name, folded) VALUES (?1, ?2)")?;
        let mut put = tx.prepare(
            "INSERT OR IGNORE INTO track_tags(file_id, tag_id, source) VALUES (?1, ?2, 'suggested')",
        )?;
        for f in &files {
            let mut names = f.genre.as_deref().map(genres).unwrap_or_default();
            let own = [layout.tracks(), layout.inbox(), layout.playlists()];
            if f.path.starts_with(layout.root()) {
                if !own.iter().any(|d| f.path.starts_with(d)) {
                    names.extend(folders(&f.path, layout.root()));
                }
            } else if let Some((base, name)) = bases.get(&f.mount) {
                names.extend(name.clone());
                names.extend(folders(&f.path, base));
            }
            for name in names {
                let folded = key(&name);
                let tag = match tags.get(&folded) {
                    Some(tag) => *tag,
                    None => {
                        add.execute(params![name, folded])?;
                        let id = Some(tx.last_insert_rowid());
                        tags.insert(folded, id);
                        id
                    }
                };
                if let Some(tag) = tag {
                    open += put.execute([f.id, tag])?;
                }
            }
        }
    }
    tx.execute(
        "DELETE FROM tags WHERE own = 0 AND id NOT IN (SELECT tag_id FROM track_tags)",
        [],
    )?;
    tx.commit()?;
    Ok(open)
}
