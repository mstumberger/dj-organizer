use std::path::Path;

use rusqlite::Connection;

use crate::CoreError;

pub const SCHEMA_VERSION: i64 = 1;

/// Paths are stored as raw bytes (BLOB): file names on disk need not be valid UTF-8.
const SCHEMA_V1: &str = r#"
CREATE TABLE files (
    id            INTEGER PRIMARY KEY,
    path          BLOB NOT NULL UNIQUE,
    size          INTEGER NOT NULL,
    mtime_ns      INTEGER NOT NULL,
    -- present: in place; quarantined: moved aside; missing: not found by the last scan of its root
    state         TEXT NOT NULL DEFAULT 'present' CHECK (state IN ('present','quarantined','missing')),
    content_hash  BLOB,              -- BLAKE3 of the whole file, only when needed
    audio_hash    BLOB,              -- BLAKE3 of the audio without tags
    fingerprint   BLOB,              -- Chromaprint, little-endian u32
    duration_ms   INTEGER,
    codec         TEXT,
    lossless      INTEGER,
    bitrate_kbps  INTEGER,
    sample_rate   INTEGER,
    artist        TEXT,
    title         TEXT,
    album         TEXT,
    genre         TEXT,
    skip_reason   TEXT,              -- why it is left out of dedupe, NULL = included
    scan_error    TEXT
);
CREATE INDEX files_size ON files(size);
CREATE INDEX files_content ON files(content_hash);
CREATE INDEX files_audio ON files(audio_hash);

CREATE TABLE analysis (
    file_id        INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    bpm            REAL,
    bpm_confidence REAL,
    key            TEXT,             -- Camelot, for example 8A
    key_confidence REAL,
    -- where the key comes from, best first; NULL = no key
    key_source     TEXT CHECK (key_source IN ('manual','rekordbox','tag','detected')),
    first_beat_ms  REAL,             -- position of the first downbeat (beat 1 of a bar)
    energy         REAL,             -- raw, comparable only within one engine version
    engine         TEXT NOT NULL,    -- name and version
    review_reason  TEXT,             -- NULL = nothing to check
    grid_manual    INTEGER NOT NULL DEFAULT 0, -- 1 = bpm and first_beat_ms set by the user
    key_manual     INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE playlists (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE,
    source_dir BLOB                  -- folder it was made from
);
CREATE TABLE playlist_items (
    playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
    position    INTEGER NOT NULL,
    file_id     INTEGER NOT NULL REFERENCES files(id),
    PRIMARY KEY (playlist_id, position)
);

CREATE TABLE runs (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    kind       TEXT NOT NULL,
    started_at INTEGER NOT NULL,     -- unix seconds
    state      TEXT NOT NULL CHECK (state IN ('planned','applying','applied','undoing','undone','purged'))
);
-- Written and synced BEFORE the file is touched.
CREATE TABLE moves (
    id           INTEGER PRIMARY KEY,
    run_id       INTEGER NOT NULL REFERENCES runs(id),
    seq          INTEGER NOT NULL,
    file_id      INTEGER NOT NULL REFERENCES files(id),
    from_path    BLOB NOT NULL,
    to_path      BLOB NOT NULL,
    size         INTEGER NOT NULL,
    content_hash BLOB NOT NULL,
    keeper_id    INTEGER REFERENCES files(id), -- set when this copy was replaced by another file
    state        TEXT NOT NULL CHECK (state IN ('planned','done','undone','purged')),
    UNIQUE (run_id, seq)
);
"#;

/// The library database.
pub struct Library {
    conn: Connection,
}

impl Library {
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|source| CoreError::Io {
                path: dir.to_owned(),
                source,
            })?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, CoreError> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, CoreError> {
        // FULL: a move must be on disk in the journal before the file moves.
        conn.execute_batch(
            "PRAGMA foreign_keys = ON; PRAGMA synchronous = FULL; PRAGMA busy_timeout = 15000;",
        )?;
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let found: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if found > SCHEMA_VERSION {
            return Err(CoreError::NewerSchema {
                found,
                known: SCHEMA_VERSION,
            });
        }
        if found < 1 {
            tx.execute_batch(SCHEMA_V1)?;
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(Self { conn })
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }
    pub fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reopening_keeps_data() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("sub/library.db");
        let lib = Library::open(&p).unwrap();
        lib.conn()
            .execute("INSERT INTO playlists(name) VALUES ('x')", [])
            .unwrap();
        drop(lib);
        let n: i64 = Library::open(&p)
            .unwrap()
            .conn()
            .query_row("SELECT count(*) FROM playlists", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn refuses_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("library.db");
        let lib = Library::open(&p).unwrap();
        lib.conn().pragma_update(None, "user_version", 99).unwrap();
        drop(lib);
        assert!(matches!(
            Library::open(&p),
            Err(CoreError::NewerSchema { found: 99, .. })
        ));
    }
}
