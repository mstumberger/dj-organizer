//! BPM, key, beatgrid and energy of a track, the library rows that hold them, and the comparison with rekordbox.

mod engine;
pub mod eval;
mod keys;
mod store;
mod tone;

pub use engine::{
    Both, Estimate, Range, analyze_file, analyze_many, analyze_samples, fold, info_frame_ms,
};
pub use keys::{KeySource, parse_key, tag_key};
pub use store::{
    Analysis, ENGINE, GridEdit, REVIEW_BELOW, Track, combine, edit_grid, load_tracks, resolve,
    review_list, save, set_key, targets, trusted,
};

#[derive(Debug, thiserror::Error)]
pub enum AnalysisError {
    #[error("database: {0}")]
    Db(#[from] dj_organizer_core::rusqlite::Error),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Audio(String),
    #[error("{0}")]
    Input(String),
}

/// Tags and file names are untrusted: control characters never reach the terminal.
pub fn clean(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}
