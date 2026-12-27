//! Folders become playlists, and playlists follow the files.

use std::{
    collections::{BTreeMap, HashSet},
    path::{Path, PathBuf},
};

use dj_organizer_core::{
    Library, MasterLayout,
    rusqlite::{Connection, OptionalExtension, Result, params},
};
use dj_organizer_export::{
    m3u8::{self, Entry},
    names::{fold, safe_name},
};
use dj_organizer_scan::files::{bytes_path, path_bytes};

/// Which playlist rows a run pointed at another copy, so that undo can put them back.
pub fn prepare(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS playlist_repoints (
            run_id      INTEGER NOT NULL REFERENCES runs(id),
            playlist_id INTEGER NOT NULL,
            position    INTEGER NOT NULL,
            file_id     INTEGER NOT NULL,
            keeper_id   INTEGER NOT NULL,
            PRIMARY KEY (run_id, playlist_id, position)
        );",
    )
}

/// Playlists always name files that are in place: those with `copy` get `keeper` instead. A playlist that
/// already has the keeper just loses the copy.
pub fn repoint(conn: &Connection, run: i64, copy: i64, keeper: i64) -> Result<()> {
    let mut q =
        conn.prepare("SELECT playlist_id, position FROM playlist_items WHERE file_id=?1")?;
    let rows: Vec<(i64, i64)> = q
        .query_map([copy], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_>>()?;
    for (list, pos) in rows {
        conn.execute(
            "INSERT OR REPLACE INTO playlist_repoints VALUES (?1,?2,?3,?4,?5)",
            params![run, list, pos, copy, keeper],
        )?;
        let has: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM playlist_items WHERE playlist_id=?1 AND file_id=?2)",
            [list, keeper],
            |r| r.get(0),
        )?;
        let sql = if has {
            "DELETE FROM playlist_items WHERE playlist_id=?1 AND position=?2 AND ?3 > 0"
        } else {
            "UPDATE playlist_items SET file_id=?3 WHERE playlist_id=?1 AND position=?2"
        };
        conn.execute(sql, [list, pos, keeper])?;
    }
    Ok(())
}

/// Undoes `repoint` for one copy. Places the user has changed since then stay as they are.
pub fn restore(conn: &Connection, run: i64, copy: i64) -> Result<()> {
    conn.execute(
        "UPDATE playlist_items SET file_id=?2 WHERE EXISTS (
            SELECT 1 FROM playlist_repoints r WHERE r.run_id=?1 AND r.file_id=?2
            AND r.playlist_id=playlist_items.playlist_id AND r.position=playlist_items.position
            AND r.keeper_id=playlist_items.file_id)",
        [run, copy],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO playlist_items(playlist_id, position, file_id)
         SELECT r.playlist_id, r.position, r.file_id FROM playlist_repoints r
         JOIN playlists p ON p.id=r.playlist_id WHERE r.run_id=?1 AND r.file_id=?2",
        [run, copy],
    )?;
    conn.execute(
        "DELETE FROM playlist_repoints WHERE run_id=?1 AND file_id=?2",
        [run, copy],
    )?;
    Ok(())
}

#[derive(Debug, Default)]
pub struct Imported {
    /// Name and number of tracks.
    pub lists: Vec<(String, usize)>,
    pub warnings: Vec<String>,
}

/// Every folder below `dirs` that has music directly in it becomes a playlist. The files must be scanned.
pub fn import(
    lib: &mut Library,
    layout: &MasterLayout,
    dirs: &[PathBuf],
) -> anyhow::Result<Imported> {
    let mut out = Imported::default();
    let tx = lib.conn_mut().transaction()?;
    for given in dirs {
        let root = given.canonicalize()?;
        if root.starts_with(layout.root()) || layout.root().starts_with(&root) {
            anyhow::bail!(
                "{}: the master folder cannot be a playlist",
                given.display()
            );
        }
        let (files, errors) = dj_organizer_scan::audio_files(&root, &[]);
        out.warnings.extend(errors);
        let mut folders: BTreeMap<PathBuf, Vec<PathBuf>> = BTreeMap::new();
        for f in files {
            let dir = f.parent().unwrap_or(&root).to_owned();
            folders.entry(dir).or_default().push(f);
        }
        for (dir, files) in folders {
            let mut ids = Vec::new();
            let (mut wanted, mut unknown) = (false, 0);
            for f in &files {
                let row: Option<(i64, bool)> = tx
                    .query_row(
                        "SELECT id, skip_reason IS NULL FROM files WHERE path=?1 AND state='present'",
                        [path_bytes(f)],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .optional()?;
                match row {
                    Some((id, included)) => {
                        wanted |= included;
                        ids.push((f.clone(), id));
                    }
                    None => unknown += 1,
                }
            }
            if unknown > 0 {
                out.warnings.push(format!(
                    "{}: {unknown} files are not scanned yet; scan first",
                    dir.display()
                ));
                continue;
            }
            if !wanted {
                continue;
            }
            ids.sort_by_cached_key(|x| (natural(&x.0), x.0.clone()));
            let ids: Vec<i64> = ids.into_iter().map(|x| x.1).collect();
            let name = list_name(&tx, &root, &dir)?;
            let count = save(&tx, &name, &dir, ids)?;
            out.lists.push((name, count));
        }
    }
    tx.commit()?;
    Ok(out)
}

/// Text order with numbers by value, so "2 - x" comes before "10 - x".
fn natural(p: &Path) -> Vec<(u8, u128, String)> {
    let name = fold(&p.file_name().unwrap_or_default().to_string_lossy());
    let mut out: Vec<(u8, u128, String)> = Vec::new();
    for c in name.chars() {
        let digit = c.to_digit(10);
        match (digit, out.last_mut()) {
            (Some(d), Some((0, n, _))) => *n = n.saturating_mul(10).saturating_add(d.into()),
            (Some(d), _) => out.push((0, d.into(), String::new())),
            (None, Some((1, _, s))) => s.push(c),
            (None, _) => out.push((1, 0, c.into())),
        }
    }
    out
}

/// The folder name, with the folders above it up to the one the user named. Importing again keeps the name.
fn list_name(conn: &Connection, root: &Path, dir: &Path) -> Result<String> {
    let known = conn
        .query_row(
            "SELECT name FROM playlists WHERE source_dir=?1",
            [path_bytes(dir)],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(name) = known {
        return Ok(name);
    }
    let above = root.parent().unwrap_or(root);
    let parts: Vec<_> = dir
        .strip_prefix(above)
        .unwrap_or(dir)
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    let base = safe_name(&parts.join(" - "), 120, 200).unwrap_or_else(|| "Playlist".into());
    let taken: HashSet<String> = conn
        .prepare("SELECT name FROM playlists")?
        .query_map([], |r| r.get::<_, String>(0))?
        .map(|n| n.map(|n| fold(&n)))
        .collect::<Result<_>>()?;
    Ok(free_name(&base, |n| taken.contains(&fold(n))))
}

fn free_name(base: &str, taken: impl Fn(&str) -> bool) -> String {
    let numbered = (2..).map(|n| format!("{base} ({n})"));
    std::iter::once(base.to_owned())
        .chain(numbered)
        .find(|n| !taken(n))
        .expect("numbers do not run out")
}

/// A folder imported before may have lost files to Tracks. Those stay in the list and new files are added.
fn save(conn: &Connection, name: &str, dir: &Path, found: Vec<i64>) -> Result<usize> {
    let id: i64 = conn.query_row(
        "INSERT INTO playlists(name, source_dir) VALUES (?1,?2)
         ON CONFLICT(name) DO UPDATE SET source_dir=excluded.source_dir RETURNING id",
        params![name, path_bytes(dir)],
        |r| r.get(0),
    )?;
    let old: Vec<i64> = conn
        .prepare("SELECT file_id FROM playlist_items WHERE playlist_id=?1 ORDER BY position")?
        .query_map([id], |r| r.get(0))?
        .collect::<Result<_>>()?;
    let items = if old.iter().all(|f| found.contains(f)) {
        found
    } else {
        let new = found.into_iter().filter(|f| !old.contains(f));
        old.iter().copied().chain(new).collect()
    };
    conn.execute("DELETE FROM playlist_items WHERE playlist_id=?1", [id])?;
    for (pos, file) in items.iter().enumerate() {
        conn.execute(
            "INSERT INTO playlist_items VALUES (?1,?2,?3)",
            params![id, pos as i64 + 1, file],
        )?;
    }
    Ok(items.len())
}

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: i64,
    pub name: String,
    pub tracks: i64,
    pub source: Option<PathBuf>,
}

pub fn list(conn: &Connection) -> Result<Vec<Listed>> {
    conn.prepare(
        "SELECT p.id, p.name, count(i.file_id), p.source_dir FROM playlists p
         LEFT JOIN playlist_items i ON i.playlist_id=p.id GROUP BY p.id ORDER BY p.id",
    )?
    .query_map([], |r| {
        Ok(Listed {
            id: r.get(0)?,
            name: r.get(1)?,
            tracks: r.get(2)?,
            source: r.get::<_, Option<Vec<u8>>>(3)?.map(bytes_path),
        })
    })?
    .collect()
}

/// Writes every playlist as Playlists/<name>.m3u8 and returns what is wrong with them.
pub fn write_all(conn: &Connection, layout: &MasterLayout) -> anyhow::Result<Vec<String>> {
    let lists = list(conn)?;
    let mut problems = Vec::new();
    if lists.is_empty() {
        return Ok(problems);
    }
    std::fs::create_dir_all(layout.playlists())?;
    let mut used: HashSet<String> = HashSet::new();
    let mut q = conn.prepare(
        "SELECT f.path, f.duration_ms, f.artist, f.title FROM playlist_items i JOIN files f ON f.id=i.file_id
         WHERE i.playlist_id=?1 ORDER BY i.position",
    )?;
    for l in lists {
        let entries: Vec<Entry> = q
            .query_map([l.id], |r| {
                let path = bytes_path(r.get(0)?);
                let (artist, title): (Option<String>, Option<String>) = (r.get(2)?, r.get(3)?);
                let label = match (artist, title) {
                    (Some(a), Some(t)) => format!("{a} - {t}"),
                    _ => path
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned(),
                };
                Ok(Entry {
                    path,
                    seconds: r.get::<_, Option<i64>>(1)?.map(|ms| ms / 1000),
                    label,
                })
            })?
            .collect::<Result<_>>()?;
        for e in entries.iter().filter(|e| !e.path.is_file()) {
            problems.push(format!(
                "playlist {}: {} does not exist",
                l.name,
                e.path.display()
            ));
        }
        let base = safe_name(&l.name, 120, 200).unwrap_or_else(|| "Playlist".into());
        let name = free_name(&base, |n| used.contains(&fold(n)));
        used.insert(fold(&name));
        let file = layout.playlists().join(format!("{name}.m3u8"));
        match m3u8::write(&file, &entries) {
            Ok(left_out) => problems.extend(left_out.iter().map(|p| {
                format!(
                    "playlist {}: a list cannot hold the name {}",
                    l.name,
                    p.display()
                )
            })),
            Err(e) => problems.push(format!("{}: {e}", file.display())),
        }
    }
    Ok(problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_sort_by_value() {
        let mut v = [
            "10 b.mp3", "2 c.mp3", "b.mp3", "1 z.mp3", "A 10.mp3", "a 9.mp3", "02 d.mp3",
        ];
        v.sort_by_key(|n| natural(Path::new(n)));
        assert_eq!(
            v,
            [
                "1 z.mp3", "2 c.mp3", "02 d.mp3", "10 b.mp3", "a 9.mp3", "A 10.mp3", "b.mp3"
            ]
        );
    }
}
