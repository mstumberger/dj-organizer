//! Shared types and the library database.

mod db;
mod key;
mod layout;
pub mod paths;
mod shown;
pub mod structure;
pub mod wave;

pub use db::{Library, SCHEMA_VERSION};
pub use key::{CamelotKey, KeyParseError, Mode};
pub use layout::MasterLayout;
pub use rusqlite;
pub use shown::{ShownName, shown_name};

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("database: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("{path}: {source}")]
    Io {
        path: std::path::PathBuf,
        source: std::io::Error,
    },
    #[error("library database has schema version {found}, this program knows up to {known}")]
    NewerSchema { found: i64, known: i64 },
}
