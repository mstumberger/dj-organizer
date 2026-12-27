//! Finds copies, moves every track into the master folder once, and can take it all back.

pub mod groups;
mod mover;
pub mod plan;
pub mod playlists;
pub mod report;
mod session;
pub mod store;

pub use session::{RunInfo, RunReport, Session, runs};

#[cfg(test)]
mod tests;
