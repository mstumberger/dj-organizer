//! Erases an approved drive and proves that the result is what players need.

use std::path::PathBuf;

use anyhow::bail;

#[cfg(unix)]
mod erase;
#[cfg(unix)]
pub use erase::format;

#[derive(Debug)]
pub struct Report {
    pub mount: PathBuf,
    pub capacity: u64,
    pub cluster: u64,
}

/// mkfs.fat takes 32 KB clusters by itself above 32 GiB. Below that it must be told, and
/// UDisks2 asks for a password for that.
pub fn needs_password(size: u64) -> bool {
    size <= 33 * 1024 * 1024 * 1024
}

/// Up to 11 characters that every player shows.
pub fn label(text: &str) -> anyhow::Result<String> {
    let label = text.trim().to_ascii_uppercase();
    let allowed = |c: char| c.is_ascii_uppercase() || c.is_ascii_digit() || " _-".contains(c);
    if label.is_empty() || label.len() > 11 || !label.chars().all(allowed) {
        bail!("a label has 1 to 11 letters, digits, spaces, '-' or '_'");
    }
    Ok(label)
}
