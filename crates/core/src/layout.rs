use std::path::{Path, PathBuf};

/// Where things live inside the master folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MasterLayout {
    root: PathBuf,
}

impl MasterLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// Every track, exactly once.
    pub fn tracks(&self) -> PathBuf {
        self.root.join("Tracks")
    }
    /// `.m3u8` lists with relative paths, no audio.
    pub fn playlists(&self) -> PathBuf {
        self.root.join("Playlists")
    }
    /// New downloads land here.
    pub fn inbox(&self) -> PathBuf {
        self.root.join("Inbox")
    }
    /// Copies removed by one run, kept until the user purges them.
    pub fn quarantine(&self, run_id: i64) -> PathBuf {
        self.root.join("_quarantine").join(run_id.to_string())
    }
    pub fn database(&self) -> PathBuf {
        self.root.join(".dj-organizer").join("library.db")
    }
}
