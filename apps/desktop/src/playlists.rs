//! Playlists: import, look, reorder, rename.

use std::{fs, path::PathBuf};

use anyhow::{Context, ensure};
use dj_organizer_core::{
    MasterLayout,
    paths::typed,
    rusqlite::{Connection, OptionalExtension, params},
};
use dj_organizer_dedupe::{Session, playlists};
use dj_organizer_export::names::{fold, printable, safe_name};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Stop, lines, show_path};

#[derive(Deserialize)]
pub(crate) struct ImportArgs {
    folders: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct PlaylistArgs {
    id: i64,
}

#[derive(Deserialize)]
pub(crate) struct RenameArgs {
    id: i64,
    name: String,
}

#[derive(Deserialize)]
pub(crate) struct MoveArgs {
    id: i64,
    /// Places in the list, from 0.
    from: usize,
    to: usize,
    /// The track the page saw at `from`.
    track: i64,
}

pub(crate) fn name_of(conn: &Connection, id: i64) -> anyhow::Result<String> {
    conn.query_row("SELECT name FROM playlists WHERE id = ?1", [id], |r| {
        r.get(0)
    })
    .optional()?
    .context("This playlist does not exist any more.")
}

/// Players and file systems must be able to show the name, and no other list may look like it.
pub(crate) fn check_name(conn: &Connection, name: &str, own: Option<i64>) -> anyhow::Result<()> {
    ensure!(
        !name.is_empty() && name.trim() == name && printable(name) == name,
        "Give the playlist a name."
    );
    ensure!(name.chars().count() <= 120, "That name is too long.");
    let folded = fold(name);
    let taken = playlists::list(conn)?
        .iter()
        .any(|l| Some(l.id) != own && fold(&l.name) == folded);
    ensure!(!taken, "A playlist named {name} already exists.");
    Ok(())
}

pub(crate) fn ids(conn: &Connection, playlist: i64) -> anyhow::Result<Vec<i64>> {
    let mut q = conn
        .prepare("SELECT file_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")?;
    let ids = q.query_map([playlist], |r| r.get(0))?;
    Ok(ids.collect::<Result<_, _>>()?)
}

pub(crate) fn put(conn: &Connection, playlist: i64, ids: &[i64]) -> anyhow::Result<()> {
    conn.execute(
        "DELETE FROM playlist_items WHERE playlist_id = ?1",
        [playlist],
    )?;
    for (at, file) in ids.iter().enumerate() {
        conn.execute(
            "INSERT INTO playlist_items(playlist_id, position, file_id) VALUES (?1, ?2, ?3)",
            params![playlist, at as i64 + 1, file],
        )?;
    }
    Ok(())
}

/// Writes the .m3u8 files again after a change.
pub(crate) fn write(s: &Session) -> anyhow::Result<Vec<String>> {
    write_lists(s.lib.conn(), &s.layout)
}

pub(crate) fn write_lists(conn: &Connection, layout: &MasterLayout) -> anyhow::Result<Vec<String>> {
    let problems = playlists::write_all(conn, layout)
        .context("the change is saved, but the list files could not be written")?;
    Ok(problems.iter().map(|p| lines(p)).collect())
}

impl App {
    pub(crate) fn playlists(&self) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!([]));
        };
        let all: Vec<Value> = playlists::list(&conn)?
            .into_iter()
            .map(|l| {
                json!({
                    "id": l.id,
                    "name": l.name,
                    "tracks": l.tracks,
                    "source": l.source.as_deref().map(show_path),
                })
            })
            .collect();
        Ok(json!(all))
    }

    pub(crate) fn playlist(&self, a: PlaylistArgs) -> anyhow::Result<Value> {
        let conn = self.read()?.context("There is no library yet.")?;
        let name = name_of(&conn, a.id)?;
        let rows = crate::library::rows(&conn)?;
        let tracks: Vec<Value> = ids(&conn, a.id)?
            .into_iter()
            .map(|id| match rows.iter().find(|r| r.id == id) {
                Some(r) => json!(r),
                None => json!({"id": id, "gone": true}),
            })
            .collect();
        Ok(json!({"id": a.id, "name": name, "tracks": tracks}))
    }

    pub(crate) fn import_playlists(&self, a: ImportArgs) -> anyhow::Result<Value> {
        ensure!(!a.folders.is_empty(), "Choose a folder first.");
        let _job = self.job("Importing playlists", Stop::No)?;
        let mut s = self.session()?;
        self.memory().plan = None;
        let dirs: Vec<PathBuf> = a.folders.iter().map(|f| typed(f)).collect();
        let r = playlists::import(&mut s.lib, &s.layout, &dirs)?;
        let mut warnings: Vec<String> = r.warnings.iter().map(|w| lines(w)).collect();
        warnings.extend(write(&s)?);
        let lists: Vec<Value> = r
            .lists
            .iter()
            .map(|(name, n)| json!({"name": lines(name), "tracks": n}))
            .collect();
        Ok(json!({"lists": lists, "warnings": warnings}))
    }

    pub(crate) fn rename_playlist(&self, a: RenameArgs) -> anyhow::Result<Value> {
        let _job = self.job("Saving", Stop::No)?;
        let s = self.session()?;
        let conn = s.lib.conn();
        let old = name_of(conn, a.id)?;
        check_name(conn, &a.name, Some(a.id))?;
        conn.execute(
            "UPDATE playlists SET name = ?2 WHERE id = ?1",
            params![a.id, a.name],
        )?;
        let warnings = write(&s)?;
        // The list file under the old name is ours and would stay behind.
        let base = |n: &str| safe_name(n, 120, 200).map(|n| fold(&n));
        let still_used = playlists::list(conn)?
            .iter()
            .any(|l| base(&l.name) == base(&old));
        if !still_used && let Some(file) = safe_name(&old, 120, 200) {
            let _ = fs::remove_file(s.layout.playlists().join(format!("{file}.m3u8")));
        }
        Ok(json!({"warnings": warnings}))
    }

    pub(crate) fn move_track(&self, a: MoveArgs) -> anyhow::Result<Value> {
        let _job = self.job("Saving", Stop::No)?;
        let s = self.session()?;
        let tx = s.lib.conn().unchecked_transaction()?;
        let mut list = ids(&tx, a.id)?;
        ensure!(
            list.get(a.from) == Some(&a.track) && a.to < list.len(),
            "The playlist changed in the meantime. Open it again."
        );
        let track = list.remove(a.from);
        list.insert(a.to, track);
        put(&tx, a.id, &list)?;
        tx.commit()?;
        Ok(json!({"warnings": write(&s)?}))
    }
}
