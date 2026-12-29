//! What a saved set knows beside its playlist: the time per track and how it was made.

use std::collections::{HashMap, HashSet};

use dj_organizer_core::rusqlite::{Connection, OptionalExtension, Result, params};

use crate::ready;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub file: i64,
    /// How long it is played, up to where the next track comes in.
    pub seconds: f64,
    /// The user wants it in the set.
    pub kept: bool,
}

/// Replaces what was saved. The playlist itself is written by the caller, in the same transaction.
pub fn save_recipe(conn: &Connection, playlist: i64, recipe: &str, parts: &[Part]) -> Result<()> {
    conn.execute("DELETE FROM set_slots WHERE playlist_id = ?1", [playlist])?;
    for (i, p) in parts.iter().enumerate() {
        conn.execute(
            "INSERT INTO set_slots(playlist_id, position, file_id, seconds, kept) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![playlist, i as i64 + 1, p.file, p.seconds, p.kept],
        )?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO set_recipes(playlist_id, recipe) VALUES (?1, ?2)",
        params![playlist, recipe],
    )?;
    Ok(())
}

pub fn load_recipe(conn: &Connection, playlist: i64) -> Result<Option<String>> {
    if !ready(conn)? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT recipe FROM set_recipes WHERE playlist_id = ?1",
        [playlist],
        |r| r.get(0),
    )
    .optional()
}

/// Playlists that are saved sets.
pub fn recipes(conn: &Connection) -> Result<HashSet<i64>> {
    if !ready(conn)? {
        return Ok(HashSet::new());
    }
    conn.prepare("SELECT playlist_id FROM set_recipes")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// By file, because the playlist can be reordered on its own screen after the set was saved.
pub fn parts(conn: &Connection, playlist: i64) -> Result<HashMap<i64, Part>> {
    if !ready(conn)? {
        return Ok(HashMap::new());
    }
    conn.prepare("SELECT file_id, seconds, kept FROM set_slots WHERE playlist_id = ?1")?
        .query_map([playlist], |r| {
            let part = Part {
                file: r.get(0)?,
                seconds: r.get(1)?,
                kept: r.get(2)?,
            };
            Ok((part.file, part))
        })?
        .collect()
}
