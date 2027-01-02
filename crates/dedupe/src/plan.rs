//! Decides what goes where. Changes nothing.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    path::{Component, Path, PathBuf, Prefix},
};

use dj_organizer_core::{Library, MasterLayout, rusqlite::Connection};
use dj_organizer_export::names::{fold, safe_name, shorten};
use dj_organizer_scan::files::{extension, path_bytes};
use walkdir::WalkDir;

use crate::{
    groups::{Unit, current, group, similar, units},
    store::Track,
};

pub const UNSORTED: &str = "_Unsorted";

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    /// Absolute path inside Tracks.
    Track(PathBuf),
    /// Replaced by `keeper`; `level` says how that is checked right before the move.
    Quarantine { keeper: i64, level: u8 },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub track: Track,
    pub target: Target,
}

#[derive(Debug, Default)]
pub struct Plan {
    /// Copies come before the keeper that replaces them, so that a better copy can take over the name.
    pub moves: Vec<Planned>,
    /// Folders that hold copies and are not a playlist yet.
    pub not_imported: BTreeSet<PathBuf>,
    /// Folders that only lose unique files and are not a playlist: number of files.
    pub loose: BTreeMap<PathBuf, usize>,
    pub links: Vec<PathBuf>,
    pub stale: Vec<PathBuf>,
}

#[derive(Debug, Default)]
pub struct PlanOptions {
    /// Only files below these folders (and the master folder) take part. Empty: all.
    pub from: Vec<PathBuf>,
    /// Ids of level 3 groups the user confirmed.
    pub confirmed: BTreeSet<String>,
}

pub fn plan(lib: &Library, layout: &MasterLayout, opt: &PlanOptions) -> anyhow::Result<Plan> {
    let tracks_dir = layout.tracks();
    let now = current(lib, &tracks_dir)?;
    let takes_part = |t: &Track| {
        opt.from.is_empty()
            || t.path.starts_with(&tracks_dir)
            || opt.from.iter().any(|d| t.path.starts_with(d))
    };

    let mut all = units(now.tracks, &tracks_dir);
    let mut groups = Vec::new();
    if !opt.confirmed.is_empty() {
        let mut open = opt.confirmed.clone();
        let mut used = HashSet::new();
        for members in similar(&all) {
            let picked: Vec<&Unit> = members.iter().map(|i| &all[*i]).collect();
            let g = group(&picked);
            if open.remove(&g.id) {
                if let Some(t) = g.files().find(|t| !takes_part(t)) {
                    anyhow::bail!(
                        "group {} has a file outside the chosen folders: {}",
                        g.id,
                        t.path.display()
                    );
                }
                used.extend(members);
                groups.push(g);
            }
        }
        if !open.is_empty() {
            let ids: Vec<_> = open.into_iter().collect();
            anyhow::bail!(
                "these confirmed groups do not exist any more, run dups again: {}",
                ids.join(", ")
            );
        }
        let mut i = 0;
        all.retain(|_| {
            i += 1;
            !used.contains(&(i - 1))
        });
    }
    for mut u in all {
        u.files.retain(takes_part);
        if !u.files.is_empty() {
            groups.push(group(&[&u]));
        }
    }
    groups.sort_by(|a, b| a.keeper.path.cmp(&b.keeper.path));

    let imported = imported(lib.conn())?;
    let needs_import = |t: &Track| {
        let dir = t.path.parent().unwrap_or(Path::new("/"));
        let missing = !t.path.starts_with(layout.root())
            && !imported.contains(&(t.id, path_bytes(dir).to_vec()));
        missing.then(|| dir.to_owned())
    };
    let mut out = Plan {
        links: now.links,
        stale: now.stale,
        ..Plan::default()
    };
    let mut namer = Namer::load(&tracks_dir);
    for g in groups {
        if g.copies.is_empty() {
            if let Some(dir) = needs_import(&g.keeper) {
                *out.loose.entry(dir).or_default() += 1;
            }
        } else {
            out.not_imported.extend(g.files().filter_map(needs_import));
        }
        for (t, level) in g.copies {
            namer.release(&t.path);
            out.moves.push(Planned {
                track: t,
                target: Target::Quarantine {
                    keeper: g.keeper.id,
                    level,
                },
            });
        }
        if let Some(to) = namer.place(&g.keeper) {
            out.moves.push(Planned {
                track: g.keeper,
                target: Target::Track(to),
            });
        }
    }
    out.loose.retain(|d, _| !out.not_imported.contains(d));
    Ok(out)
}

/// (file, folder) pairs that a folder playlist remembers.
fn imported(conn: &Connection) -> anyhow::Result<HashSet<(i64, Vec<u8>)>> {
    let mut q = conn.prepare(
        "SELECT i.file_id, p.source_dir FROM playlist_items i JOIN playlists p ON p.id = i.playlist_id
         WHERE p.source_dir IS NOT NULL",
    )?;
    let rows = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Hands out names in Tracks that are valid and different on NTFS and FAT32.
struct Namer {
    root: PathBuf,
    /// Folded paths below `root`.
    taken: HashSet<String>,
    /// Folded folder name to the spelling in use.
    dirs: HashMap<String, String>,
}

impl Namer {
    fn load(root: &Path) -> Self {
        let mut n = Self {
            root: root.to_owned(),
            taken: HashSet::new(),
            dirs: HashMap::new(),
        };
        for e in WalkDir::new(root).min_depth(1).into_iter().flatten() {
            n.taken.insert(n.key(e.path()));
            if e.depth() == 1 {
                let name = e.file_name().to_string_lossy().into_owned();
                n.dirs.insert(fold(&name), name);
            }
        }
        n
    }

    fn key(&self, p: &Path) -> String {
        fold(&p.strip_prefix(&self.root).unwrap_or(p).to_string_lossy())
    }

    fn release(&mut self, p: &Path) {
        if p.starts_with(&self.root) {
            let key = self.key(p);
            self.taken.remove(&key);
        }
    }

    /// `None`: the file is already where it belongs. A file in Tracks stays where it is, unless it was
    /// unsorted and has tags now.
    fn place(&mut self, t: &Track) -> Option<PathBuf> {
        let known = artist_title(t);
        if t.path.starts_with(&self.root)
            && (known.is_none() || !t.path.starts_with(self.root.join(UNSORTED)))
        {
            return None;
        }
        let (dir, stem) = known.unwrap_or_else(|| {
            let stem = t.path.file_stem().unwrap_or_default().to_string_lossy();
            let stem = safe_name(&stem, 150, 200).unwrap_or_else(|| "track".into());
            (UNSORTED.into(), stem)
        });
        let dir = self.dirs.entry(fold(&dir)).or_insert(dir).clone();
        let ext = safe_name(&extension(&t.path), 8, 16).unwrap_or_else(|| "audio".into());
        let mut n = 1;
        loop {
            let name = if n == 1 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem} ({n}).{ext}")
            };
            let path = self.root.join(&dir).join(name);
            if self.taken.insert(self.key(&path)) {
                return Some(path);
            }
            n += 1;
        }
    }
}

/// Folder and file stem, when the tags are good enough for both.
fn artist_title(t: &Track) -> Option<(String, String)> {
    let artist = safe_name(t.artist.as_deref()?, 80, 120)?;
    let title = safe_name(t.title.as_deref()?, 150, 200)?;
    if matches!(fold(&artist).as_str(), "unknown artist" | "unknown") {
        return None;
    }
    let stem = safe_name(&format!("{artist} - {title}"), 150, 200)?;
    Some((artist, stem))
}

/// The whole original path below the quarantine folder of the run, with names valid everywhere.
pub fn quarantine_path(layout: &MasterLayout, run: i64, original: &Path) -> PathBuf {
    let mut out = layout.quarantine(run);
    let mut push = |c: &OsStr| {
        let raw = c.to_string_lossy();
        let mut name = safe_name(&raw, 240, 240).unwrap_or_else(|| "_".into());
        // Hidden folders are fine here; the path should stay recognisable.
        if raw.starts_with('.') && name.starts_with('_') {
            name.replace_range(..1, ".");
        }
        out.push(name);
    };
    for c in original.components() {
        match c {
            Component::Normal(c) => push(c),
            // Only Windows paths have one.
            Component::Prefix(p) => match p.kind() {
                Prefix::VerbatimDisk(d) | Prefix::Disk(d) => {
                    push(OsStr::new(&char::from(d).to_string()))
                }
                Prefix::VerbatimUNC(server, share) | Prefix::UNC(server, share) => {
                    push(server);
                    push(share);
                }
                Prefix::Verbatim(name) | Prefix::DeviceNS(name) => push(name),
            },
            _ => {}
        }
    }
    out
}

/// `name (2).ext`, `name (3).ext` and so on.
pub fn numbered(p: &Path, n: usize) -> PathBuf {
    if n < 2 {
        return p.to_owned();
    }
    let stem = p.file_stem().unwrap_or_default().to_string_lossy();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy()));
    let stem = shorten(&stem, 220, 220);
    p.with_file_name(format!("{stem} ({n}){}", ext.unwrap_or_default()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(path: &str, artist: &str, title: &str) -> Track {
        let some = |s: &str| (!s.is_empty()).then(|| s.to_owned());
        Track {
            path: path.into(),
            artist: some(artist),
            title: some(title),
            ..Track::default()
        }
    }

    #[test]
    fn names() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("Angerfist")).unwrap();
        std::fs::write(d.path().join("Angerfist/ANGERFIST - Raise.mp3"), "").unwrap();
        let mut n = Namer::load(d.path());
        let mut place = |path: &str, a: &str, b: &str| {
            let p = n.place(&t(path, a, b))?;
            Some(p.strip_prefix(d.path()).unwrap().to_owned())
        };
        for (path, artist, title, want) in [
            ("/a.MP3", "Umek", "Lanicor", "Umek/Umek - Lanicor.mp3"),
            ("/b.mp3", "UMEK", "lanicor", "Umek/UMEK - lanicor (2).mp3"),
            ("/c.flac", "Umek", "Lanicor", "Umek/Umek - Lanicor.flac"),
            (
                "/d.mp3",
                "angerfist",
                "Raise",
                "Angerfist/angerfist - Raise (2).mp3",
            ),
            ("/e.mp3", "AC/DC", "../../x", "AC_DC/AC_DC - _._.._x.mp3"),
            ("/01 odd?.mp3", "", "x", "_Unsorted/01 odd_.mp3"),
            (
                "/z/01 odd?.mp3",
                "Unknown Artist",
                "Track 1",
                "_Unsorted/01 odd_ (2).mp3",
            ),
            ("/f.mp3", "...", "x", "_Unsorted/f.mp3"),
            ("/g.mp3", "CON", "a", "_CON/_CON - a.mp3"),
        ] {
            assert_eq!(place(path, artist, title), Some(want.into()));
        }
    }

    #[test]
    fn files_in_tracks_stay() {
        let d = tempfile::tempdir().unwrap();
        let mut n = Namer::load(d.path());
        let at = |p: &str| d.path().join(p).to_str().unwrap().to_owned();
        assert_eq!(n.place(&t(&at("Old/x.mp3"), "New", "x")), None);
        assert_eq!(n.place(&t(&at("_Unsorted/x.mp3"), "", "")), None);
        assert_eq!(
            n.place(&t(&at("_Unsorted/x.mp3"), "New", "x")),
            Some(d.path().join("New/New - x.mp3"))
        );
    }

    #[test]
    fn long_names_stay_within_limits() {
        let long = "ž".repeat(500);
        let mut n = Namer::load(Path::new("/none"));
        for _ in 0..12 {
            let p = n.place(&t("/a.mp3", &long, &long)).unwrap();
            for c in p.components() {
                assert!(c.as_os_str().len() <= 255);
            }
        }
        let q = numbered(Path::new(&format!("/{}.mp3", "a".repeat(236))), 12);
        assert!(q.file_name().unwrap().len() <= 255);
    }

    #[test]
    fn quarantine_keeps_the_original_path() {
        let l = MasterLayout::new("/dj");
        assert_eq!(
            quarantine_path(&l, 3, Path::new("/mnt/.a/../b/x: y.mp3")),
            Path::new("/dj/_quarantine/3/mnt/.a/b/x_ y.mp3")
        );
        #[cfg(windows)]
        for (from, to) in [
            (r"\\?\C:\Vol.\x.mp3", "/dj/_quarantine/3/C/Vol/x.mp3"),
            (
                r"\\?\UNC\nas\music\x.mp3",
                "/dj/_quarantine/3/nas/music/x.mp3",
            ),
        ] {
            assert_eq!(quarantine_path(&l, 3, Path::new(from)), Path::new(to));
        }
    }
}
