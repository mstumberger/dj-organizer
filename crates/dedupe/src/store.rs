use std::path::{Path, PathBuf};

use dj_organizer_core::rusqlite::{Connection, OptionalExtension, Result, Row as SqlRow, params};
use dj_organizer_scan::{
    files::{bytes_path, path_bytes},
    pipeline::FileRef,
};

use crate::mover::Hash;

/// One row of `files`, with what the grouping needs.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Track {
    pub id: i64,
    pub path: PathBuf,
    pub size: i64,
    pub mtime_ns: i64,
    pub present: bool,
    pub content: Option<Hash>,
    pub audio: Option<Hash>,
    pub fingerprint: Option<Vec<u32>>,
    pub duration_ms: Option<i64>,
    pub codec: Option<String>,
    pub lossless: bool,
    pub bitrate_kbps: i64,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
    /// The user corrected the grid or key of this copy.
    pub manual: bool,
    pub audio_len: Option<(String, i64)>,
}

impl Track {
    pub fn file_ref(&self) -> FileRef {
        FileRef {
            id: self.id,
            path: self.path.clone(),
            size: self.size,
            mtime_ns: self.mtime_ns,
        }
    }
}

const SELECT: &str = "SELECT f.id, f.path, f.size, f.mtime_ns, f.state, f.content_hash, f.audio_hash,
    f.fingerprint, f.duration_ms, f.codec, f.lossless, f.bitrate_kbps, f.artist, f.title, f.album, f.genre,
    coalesce(a.grid_manual + a.key_manual, 0), s.audio_kind, s.audio_len
    FROM files f LEFT JOIN analysis a ON a.file_id = f.id LEFT JOIN scan_audio s ON s.file_id = f.id";

fn track(r: &SqlRow) -> Result<Track> {
    let hash = |b: Option<Vec<u8>>| b.and_then(|b| Hash::try_from(b).ok());
    let words = |b: Vec<u8>| {
        b.as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect()
    };
    Ok(Track {
        id: r.get(0)?,
        path: bytes_path(r.get(1)?),
        size: r.get(2)?,
        mtime_ns: r.get(3)?,
        present: r.get::<_, String>(4)? == "present",
        content: hash(r.get(5)?),
        audio: hash(r.get(6)?),
        fingerprint: r.get::<_, Option<Vec<u8>>>(7)?.map(words),
        duration_ms: r.get(8)?,
        codec: r.get(9)?,
        lossless: r.get::<_, Option<bool>>(10)?.unwrap_or(false),
        bitrate_kbps: r.get::<_, Option<i64>>(11)?.unwrap_or(0),
        artist: r.get(12)?,
        title: r.get(13)?,
        album: r.get(14)?,
        genre: r.get(15)?,
        manual: r.get::<_, i64>(16)? > 0,
        audio_len: r
            .get::<_, Option<String>>(17)?
            .zip(r.get::<_, Option<i64>>(18)?),
    })
}

/// Files that take part: in place, readable and not skipped.
pub fn active(conn: &Connection) -> Result<Vec<Track>> {
    let sql = format!(
        "{SELECT} WHERE f.state='present' AND f.skip_reason IS NULL AND f.scan_error IS NULL ORDER BY f.path"
    );
    conn.prepare(&sql)?.query_map([], track)?.collect()
}

pub fn by_id(conn: &Connection, id: i64) -> Result<Option<Track>> {
    conn.query_row(&format!("{SELECT} WHERE f.id=?1"), [id], track)
        .optional()
}

pub fn save_hashes(conn: &Connection, id: i64, content: &Hash, audio: Option<&Hash>) -> Result<()> {
    conn.execute(
        "UPDATE files SET content_hash=?2, audio_hash=?3 WHERE id=?1",
        params![id, content, audio],
    )?;
    Ok(())
}

/// Records where a file is now. The move did not replace anything, so another row that claims the same path
/// describes a file that is gone; its path is freed with a name no real file can have.
pub fn set_path(
    conn: &Connection,
    id: i64,
    path: &Path,
    state: &str,
    mtime_ns: Option<i64>,
) -> Result<()> {
    let claimed: Option<i64> = conn
        .query_row(
            "SELECT id FROM files WHERE path=?1 AND id<>?2",
            params![path_bytes(path), id],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = claimed {
        let freed = [path_bytes(path), format!("\0gone{old}").as_bytes()].concat();
        conn.execute(
            "UPDATE files SET state='missing', path=?2 WHERE id=?1",
            params![old, freed],
        )?;
    }
    conn.execute(
        "UPDATE files SET path=?2, state=?3, mtime_ns=coalesce(?4, mtime_ns) WHERE id=?1",
        params![id, path_bytes(path), state, mtime_ns],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use dj_organizer_core::Library;

    use super::*;

    #[test]
    fn a_path_claimed_by_a_dead_row_is_freed() {
        let lib = Library::open_in_memory().unwrap();
        let c = lib.conn();
        dj_organizer_scan::prepare(c).unwrap();
        c.execute_batch(
            "INSERT INTO files(id,path,size,mtime_ns,state) VALUES (1,x'2F61',1,1,'present'),(2,x'2F62',1,1,'missing')",
        )
        .unwrap();
        set_path(c, 1, Path::new("/b"), "present", Some(7)).unwrap();
        let (a, b) = (by_id(c, 1).unwrap().unwrap(), by_id(c, 2).unwrap().unwrap());
        assert_eq!((a.path, a.mtime_ns), (PathBuf::from("/b"), 7));
        assert_eq!(b.path, bytes_path(b"/b\0gone2".to_vec()));
        assert!(!b.present);
    }
}
