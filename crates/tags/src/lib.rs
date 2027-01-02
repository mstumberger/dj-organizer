//! What a set is built from beside the analysis: the user's tags, the sources of a set, and saved sets.

mod saved;
mod sources;
mod suggest;
mod tags;
#[cfg(test)]
mod tests;

use dj_organizer_core::rusqlite::{self, Connection};

pub use saved::{Part, load_recipe, parts, recipes, save_recipe};
pub use sources::{Filter, Out, Sources};
pub use suggest::{genres, suggest};
pub use tags::{
    Tag, Tagged, accept, by_track, clean_name, create, delete, find, follow, list, merge, of,
    refuse, rename, set, suggested,
};

#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{0}")]
    Input(String),
}

pub(crate) fn input<T>(text: impl Into<String>) -> Result<T, TagError> {
    Err(TagError::Input(text.into()))
}

/// Makes the tables. They came after schema version 1 and are added to it, as the scan does with its own.
pub fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS tags (
            id     INTEGER PRIMARY KEY,
            name   TEXT NOT NULL,
            folded TEXT NOT NULL UNIQUE,         -- the name without case, see tags::key
            own    INTEGER NOT NULL DEFAULT 0    -- 1 = the user made or accepted it
         );
         -- Other names that lead to a tag, after renaming and merging. NULL: deleted, never suggest it.
         CREATE TABLE IF NOT EXISTS tag_names (
            folded TEXT PRIMARY KEY,
            tag_id INTEGER REFERENCES tags(id) ON DELETE SET NULL
         );
         CREATE TABLE IF NOT EXISTS track_tags (
            file_id INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
            tag_id  INTEGER NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
            -- only 'manual' counts; 'refused' keeps a suggestion from coming back
            source  TEXT NOT NULL CHECK (source IN ('manual','suggested','refused')),
            PRIMARY KEY (file_id, tag_id)
         );
         CREATE INDEX IF NOT EXISTS track_tags_tag ON track_tags(tag_id, source);
         -- How long each track of a saved set is played.
         CREATE TABLE IF NOT EXISTS set_slots (
            playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
            position    INTEGER NOT NULL,
            file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
            seconds     REAL NOT NULL,
            kept        INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (playlist_id, position)
         );
         CREATE TABLE IF NOT EXISTS set_recipes (
            playlist_id INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
            recipe      TEXT NOT NULL
         );",
    )
}

/// A library that this version has not opened for writing yet has no tags.
pub(crate) fn ready(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT count(*) = 5 FROM sqlite_master WHERE type = 'table'
         AND name IN ('tags','tag_names','track_tags','set_slots','set_recipes')",
        [],
        |r| r.get(0),
    )
}
