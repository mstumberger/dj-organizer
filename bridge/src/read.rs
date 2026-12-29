//! The content of `exportLibrary.db`, for dj-organizer to compare with `export.pdb`.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use backend::edb;
use serde::Serialize;

use crate::{Res, cues::Kept, text};

pub const DATABASE: &str = "PIONEER/rekordbox/exportLibrary.db";

#[derive(Serialize)]
pub struct Stick {
    pub playlists: Vec<StickPlaylist>,
    pub tracks: Vec<StickTrack>,
    pub warnings: Vec<String>,
    /// Only after an export.
    pub kept: Vec<Kept>,
}

#[derive(Serialize)]
pub struct StickPlaylist {
    pub id: u32,
    pub parent_id: u32,
    pub is_folder: bool,
    pub name: String,
    /// `StickTrack::id`, in playing order.
    pub tracks: Vec<i64>,
}

#[derive(Serialize)]
pub struct StickTrack {
    pub id: i64,
    pub title: String,
    pub path: String,
    pub analysis_path: String,
    pub size: Option<i64>,
    pub bpm_x100: Option<i64>,
    pub key: Option<String>,
}

pub fn read(mount: &Path, data_dir: &Path, warnings: Vec<String>) -> Res<Stick> {
    let source = mount.join(DATABASE);
    fs::create_dir_all(data_dir).map_err(text)?;
    // Opened as a copy: SQLite may create files next to a database it reads.
    let copy = data_dir.join(format!("read-{}.db", std::process::id()));
    fs::copy(&source, &copy).map_err(|e| format!("{}: {e}", source.display()))?;
    let stick = read_copy(&copy, warnings);
    fs::remove_file(&copy).map_err(text)?;
    stick
}

fn read_copy(path: &Path, warnings: Vec<String>) -> Res<Stick> {
    let conn = edb::open_edb_at(path).ok_or("exportLibrary.db cannot be opened")?;
    let mut content: HashMap<i64, Vec<i64>> =
        edb::read_edb_playlist_content(&conn).map_err(text)?;
    let playlists = edb::read_edb_playlist_tree(&conn)
        .map_err(text)?
        .into_iter()
        .map(|row| StickPlaylist {
            tracks: content.remove(&i64::from(row.id)).unwrap_or_default(),
            id: row.id,
            parent_id: row.parent_id,
            is_folder: row.is_folder,
            name: row.name,
        })
        .collect();
    let tracks = edb::read_edb_content_rows(&conn)
        .map_err(text)?
        .into_iter()
        .map(|row| StickTrack {
            id: i64::from(row.content_id),
            title: row.title.unwrap_or_default(),
            path: row.path.unwrap_or_default(),
            analysis_path: row.analysis_path.unwrap_or_default(),
            size: row.file_size,
            bpm_x100: row.bpmx100,
            key: row.key,
        })
        .collect();
    Ok(Stick {
        playlists,
        tracks,
        warnings,
        kept: Vec::new(),
    })
}

/// A path from the stick's database, which must stay on the stick.
pub fn on_stick(mount: &Path, path: &str) -> Res<PathBuf> {
    let bad = || format!("{path:?}: not a path on the stick");
    let root = mount.canonicalize().map_err(text)?;
    let full = root
        .join(path.trim_start_matches('/'))
        .canonicalize()
        .map_err(|_| bad())?;
    full.starts_with(&root).then_some(full).ok_or_else(bad)
}
