//! BPM, key, beatgrid and energy of a track, the library rows that hold them, and the comparison with rekordbox.

#[cfg(test)]
#[path = "../../core/tests/arrange.rs"]
mod arrange;
pub mod cues;
mod engine;
pub mod eval;
mod expected;
mod keys;
mod loudness;
mod queue;
mod store;
mod tone;

pub use engine::{
    Both, Estimate, Range, Sound, WAVE_BYTES, WAVE_COLUMNS, analyze_file, analyze_samples, fold,
    info_frame_ms,
};
pub use expected::Expected;
pub use keys::{KeySource, parse_key, tag_key};
pub use loudness::{Loudness, measure};
pub use queue::{analyze_many, default_workers, workers};
pub use store::{
    Analysis, ENGINE, GridEdit, REVIEW_BELOW, Track, combine, copy, edit_grid, has_waveforms,
    load_tracks, prepare, resolve, review_list, save, set_key, targets, trusted,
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
    dj_organizer_core::paths::plain(text)
        .chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}
