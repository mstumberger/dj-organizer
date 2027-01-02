//! Playlists and playlist files opened in the set builder, in their own order. Nothing is written here.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, ensure};
use dj_organizer_analysis as analysis;
use dj_organizer_core::{
    ShownName, paths,
    rusqlite::{Connection, OptionalExtension},
    shown_name,
};
use dj_organizer_export::names::fold;
use dj_organizer_scan::files::bytes_path;
use dj_organizer_setbuild::{check, follow};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    playlists::{ids, name_of},
    sets::{Recipe, candidate, pool, text},
    show_path,
};

/// Larger files are no playlists.
const LARGEST: u64 = 8 << 20;
/// How far the length in a list may be from that of the file: lists hold whole seconds.
const LENGTHS_APART: f64 = 2.0;

#[derive(Deserialize)]
pub(crate) struct ListArgs {
    id: i64,
    /// Seconds planned for each track.
    each: Option<f64>,
}

#[derive(Deserialize)]
pub(crate) struct FileArgs {
    path: String,
    each: Option<f64>,
}

/// A track of the list that is not in the set, and why.
struct Left {
    name: String,
    why: String,
}

pub(crate) fn is_list(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("m3u") || e.eq_ignore_ascii_case("m3u8"))
}

#[derive(Debug, PartialEq)]
struct Line {
    /// As it stands in the file.
    raw: Vec<u8>,
    /// The same as text.
    text: String,
    seconds: Option<f64>,
}

/// The tracks of an .m3u or .m3u8. What is not UTF-8 is read as Latin-1.
fn read_list(bytes: &[u8]) -> Vec<Line> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let utf8 = std::str::from_utf8(bytes).is_ok();
    let mut seconds = None;
    let mut out = Vec::new();
    for raw in bytes.split(|b| matches!(b, b'\n' | b'\r')) {
        let raw = raw.trim_ascii();
        if raw.is_empty() {
            continue;
        }
        let text = if utf8 {
            String::from_utf8_lossy(raw).into_owned()
        } else {
            raw.iter().map(|&b| char::from(b)).collect()
        };
        if let Some(note) = text.strip_prefix('#') {
            if let Some(info) = note.strip_prefix("EXTINF:") {
                let number: String = info
                    .trim_start()
                    .chars()
                    .take_while(|c| c.is_ascii_digit() || *c == '.')
                    .collect();
                seconds = number.parse().ok().filter(|s| *s > 0.0);
            }
            continue;
        }
        out.push(Line {
            raw: raw.to_vec(),
            text,
            seconds: seconds.take(),
        });
    }
    out
}

/// Without `.` and `..`, and without looking at the disk.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

struct File {
    id: i64,
    seconds: Option<f64>,
    left_out: bool,
}

/// The files of the library, by path and by name.
struct Files {
    paths: HashMap<PathBuf, File>,
    names: HashMap<String, Vec<PathBuf>>,
}

impl Files {
    fn load(conn: &Connection) -> anyhow::Result<Self> {
        let mut files = Self {
            paths: HashMap::new(),
            names: HashMap::new(),
        };
        let mut q = conn.prepare(
            "SELECT id, path, duration_ms, skip_reason IS NOT NULL FROM files WHERE state = 'present' ORDER BY id",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let path = bytes_path(r.get(1)?);
            let file = File {
                id: r.get(0)?,
                seconds: r.get::<_, Option<i64>>(2)?.map(|ms| ms as f64 / 1000.0),
                left_out: r.get(3)?,
            };
            if !file.left_out
                && let Some(name) = path.file_name()
            {
                let name = fold(&name.to_string_lossy());
                files.names.entry(name).or_default().push(path.clone());
            }
            files.paths.insert(path, file);
        }
        Ok(files)
    }

    fn by_path(&self, dir: &Path, line: &Line) -> Option<&File> {
        // A whole path in a list is one that a person or another program wrote.
        let own = |bytes| paths::given(bytes_path(bytes));
        [
            line.raw.clone(),
            line.text.clone().into_bytes(),
            // Lists made on Windows.
            line.text.replace('\\', "/").into_bytes(),
        ]
        .into_iter()
        .find_map(|bytes| {
            let path = dir.join(own(bytes));
            self.paths.get(&plain(&path)).or_else(|| {
                // Behind a link the library knows the file by its real path.
                let real = path.canonicalize().ok()?;
                self.paths.get(&real)
            })
        })
    }

    /// The one file with this name and length, or why there is none.
    fn by_name(&self, line: &Line) -> Result<(&Path, &File), String> {
        let name = line.text.rsplit(['/', '\\']).next().unwrap_or_default();
        let Some(same) = self.names.get(&fold(name)) else {
            return Err("not in the library".into());
        };
        let Some(wanted) = line.seconds else {
            return Err(
                "not at this path. The library has a file of this name, but the list gives no length to compare"
                    .into(),
            );
        };
        let found: Vec<(&Path, &File)> = same
            .iter()
            .filter_map(|p| Some((p.as_path(), self.paths.get(p)?)))
            .filter(|(_, f)| {
                f.seconds
                    .is_some_and(|s| (s - wanted).abs() <= LENGTHS_APART)
            })
            .collect();
        match found[..] {
            [one] => Ok(one),
            [] => Err(
                "not at this path. The library has a file of this name with another length".into(),
            ),
            _ => Err(format!(
                "not at this path, and {} files in the library have this name and length",
                found.len()
            )),
        }
    }
}

/// The name of any file the library has ever seen, and of the track in it, for the page.
pub(crate) fn file_name(conn: &Connection, id: i64) -> anyhow::Result<(ShownName, Option<String>)> {
    let row = conn
        .query_row(
            "SELECT path, artist, title FROM files WHERE id = ?1",
            [id],
            |r| {
                Ok((
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .optional()?;
    let Some((path, artist, title)) = row else {
        let title = "a deleted track".into();
        let name = ShownName {
            title,
            ..ShownName::default()
        };
        return Ok((name, None));
    };
    let path = bytes_path(path);
    let name = shown_name(
        &path,
        &artist.unwrap_or_default(),
        &title.unwrap_or_default(),
    );
    let name = ShownName {
        artist: text(&name.artist),
        title: text(&name.title),
    };
    Ok((name, path.file_name().map(|n| show_path(n.as_ref()))))
}

/// The tracks `all` as a set in this order, with a flow made from them.
fn as_set(
    conn: &Connection,
    all: &[i64],
    each: Option<f64>,
    mut left: Vec<Left>,
) -> anyhow::Result<Value> {
    let known: HashMap<i64, bool> = analysis::load_tracks(conn, None)?
        .iter()
        .map(|t| (t.id, candidate(t).is_some()))
        .collect();
    let mut order: Vec<i64> = Vec::new();
    let mut seen = HashSet::new();
    for &id in all {
        let why = match known.get(&id) {
            _ if !seen.insert(id) => "in the list more than once",
            Some(true) => {
                order.push(id);
                continue;
            }
            Some(false) => "no BPM and key yet, analyse it first",
            None => "the file is not there any more, or left out of the library",
        };
        left.push(Left {
            name: file_name(conn, id)?.0.to_string(),
            why: why.into(),
        });
    }
    if order.is_empty() {
        let mut lines: Vec<String> = left
            .iter()
            .take(8)
            .map(|l| format!("{}: {}", l.name, l.why))
            .collect();
        if left.len() > lines.len() {
            lines.push(format!("and {} more", left.len() - lines.len()));
        }
        anyhow::bail!(
            "No track of this list can be used in a set.\n{}",
            lines.join("\n")
        );
    }
    let mut recipe = Recipe::of(order.len(), each);
    let p = pool(conn, &recipe, order.iter().copied())?;
    recipe.wish = follow(&check(&p.usable, &recipe.options()?, &order)?);
    let set = check(&p.usable, &recipe.options()?, &order)?;
    let left: Vec<Value> = left
        .iter()
        .map(|l| json!({"name": l.name, "why": l.why}))
        .collect();
    Ok(json!({
        "slots": p.slots(&set),
        "recipe": recipe,
        "left": left,
    }))
}

impl App {
    pub(crate) fn open_playlist(&self, a: ListArgs) -> anyhow::Result<Value> {
        let conn = self.library()?;
        let name = name_of(&conn, a.id)?;
        let all = ids(&conn, a.id)?;
        ensure!(!all.is_empty(), "{} has no tracks.", text(&name));
        let mut set = as_set(&conn, &all, a.each, Vec::new())?;
        set["id"] = json!(a.id);
        set["name"] = json!(name);
        Ok(set)
    }

    pub(crate) fn open_list_file(&self, a: FileArgs) -> anyhow::Result<Value> {
        let conn = self.library()?;
        let path = paths::typed(&a.path);
        ensure!(
            path.is_absolute() && is_list(&path),
            "Choose a playlist file that ends in .m3u or .m3u8."
        );
        let cannot = || format!("{} cannot be read", show_path(&path));
        let about = fs::metadata(&path).with_context(cannot)?;
        ensure!(
            about.is_file() && about.len() <= LARGEST,
            "{} is not a playlist file.",
            show_path(&path)
        );
        let lines = read_list(&fs::read(&path).with_context(cannot)?);
        ensure!(!lines.is_empty(), "{} names no tracks.", show_path(&path));

        let files = Files::load(&conn)?;
        let dir = path.parent().unwrap_or(Path::new("/"));
        let mut all = Vec::new();
        let mut left = Vec::new();
        let mut by_name = Vec::new();
        for line in &lines {
            let missing = |why: String| Left {
                name: text(&line.text),
                why,
            };
            match files.by_path(dir, line) {
                Some(f) if f.left_out => left.push(missing("left out of the library".into())),
                Some(f) => all.push(f.id),
                None => match files.by_name(line) {
                    Ok((found, f)) => {
                        all.push(f.id);
                        by_name.push(json!({"name": text(&line.text), "found": show_path(found)}));
                    }
                    Err(why) => left.push(missing(why)),
                },
            }
        }
        let mut set = as_set(&conn, &all, a.each, left)?;
        set["name"] = json!(path.file_stem().map(|n| show_path(n.as_ref())));
        set["by_name"] = json!(by_name);
        Ok(set)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_are_read_as_utf8_or_latin_1() {
        let line = |raw: &[u8], text: &str, seconds| Line {
            raw: raw.to_vec(),
            text: text.into(),
            seconds,
        };
        assert_eq!(
            read_list("\u{feff}#EXTM3U\r\n#EXTINF:301,Šum - Ž\r\n../a/Šum.mp3\r\n\r\n#EXTINF:-1,x\nb.mp3\n".as_bytes()),
            [
                line("../a/Šum.mp3".as_bytes(), "../a/Šum.mp3", Some(301.0)),
                line(b"b.mp3", "b.mp3", None),
            ]
        );
        assert_eq!(
            read_list(b"#EXTINF: 12.5 x=\"1\",y\rcaf\xe9.mp3"),
            [line(b"caf\xe9.mp3", "caf\u{e9}.mp3", Some(12.5))]
        );
        // The length belongs to the next track only.
        assert_eq!(read_list(b"#EXTINF:9,a\na\nb")[1].seconds, None);
        assert_eq!(read_list(b"\n#EXTM3U\n"), []);
    }

    #[test]
    fn paths_lose_their_dots() {
        assert_eq!(plain(Path::new("/a/./b/../c")), Path::new("/a/c"));
        assert_eq!(plain(Path::new("/../../x")), Path::new("/x"));
    }
}
