//! Paths as the library stores them and as people see them.
//!
//! The library holds the bytes of a path; on Windows those are UTF-8. There the paths inside the program
//! have the `\\?\` form that `canonicalize` gives. Windows takes only that form literally: the plain form
//! of `Vol.\a.mp3` or `con.mp3` opens another file or none, and is limited to 260 characters.

use std::path::{Path, PathBuf};

pub fn path_bytes(p: &Path) -> &[u8] {
    p.as_os_str().as_encoded_bytes()
}

#[cfg(unix)]
pub fn bytes_path(b: Vec<u8>) -> PathBuf {
    let text: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(b);
    text.into()
}

/// Bytes that are no text cannot name a file here. They become a path that never exists, because a
/// repaired name could be the name of another file.
#[cfg(windows)]
pub fn bytes_path(b: Vec<u8>) -> PathBuf {
    String::from_utf8(b)
        .unwrap_or_else(|e| format!("\0{}", String::from_utf8_lossy(e.as_bytes())))
        .into()
}

/// The path that a text names, for text typed by a person or taken from the screen: the opposite of
/// [`plain`].
pub fn typed(text: &str) -> PathBuf {
    if cfg!(windows) {
        literal(text).into()
    } else {
        text.into()
    }
}

/// [`typed`] for a path from a command line or from the environment.
pub fn given(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(windows) => typed(text),
        _ => path,
    }
}

/// The path of a folder as the program uses it. Elsewhere links in it are kept; Windows needs the true
/// spelling, because the library compares paths by their letters.
pub fn folder(path: PathBuf) -> PathBuf {
    let path = given(path);
    if cfg!(windows) {
        path.canonicalize().unwrap_or(path)
    } else {
        path
    }
}

/// The master folder of somebody who has not chosen one.
pub fn default_home() -> PathBuf {
    if cfg!(windows) {
        std::env::home_dir().unwrap_or_default().join("DJ")
    } else {
        "/mnt/wd2tb/DJ".into()
    }
}

/// A text with paths in it, as people write them.
pub fn plain(text: &str) -> String {
    if cfg!(windows) {
        without_prefix(text)
    } else {
        text.to_owned()
    }
}

fn without_prefix(text: &str) -> String {
    text.replace(r"\\?\UNC\", r"\\").replace(r"\\?\", "")
}

/// Puts the `\\?\` in front of a whole path. Others stay for Windows to complete.
fn literal(text: &str) -> String {
    let path = text.replace('/', r"\");
    let relative = |rest: &str| rest.split('\\').any(|c| c == "." || c == "..");
    let trimmed = |rest: &str| {
        let mut parts: Vec<_> = rest.split('\\').filter(|c| !c.is_empty()).collect();
        if parts.len() == 1 {
            parts.push("");
        }
        parts.join(r"\")
    };
    let b = path.as_bytes();
    if path.starts_with(r"\\?\") || path.starts_with(r"\\.\") || relative(&path) {
        path
    } else if let Some(share) = path.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{}", trimmed(share))
    } else if b.len() >= 3 && b[0].is_ascii_alphabetic() && &b[1..3] == br":\" {
        format!(r"\\?\{}", trimmed(&path))
    } else {
        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_typed_is_taken_literally() {
        for (typed, want) in [
            (r"C:\Music\Vol.", r"\\?\C:\Music\Vol."),
            ("d:/Music/a b/", r"\\?\d:\Music\a b"),
            (r"C:\", r"\\?\C:\"),
            (r"\\nas\music\Vol.", r"\\?\UNC\nas\music\Vol."),
            (r"\\?\C:\x", r"\\?\C:\x"),
            (r"C:\a\..\b", r"C:\a\..\b"),
            (r"C:a", "C:a"),
            ("music", "music"),
        ] {
            assert_eq!(literal(typed), want);
        }
    }

    #[test]
    fn people_see_no_prefix() {
        assert_eq!(
            without_prefix(r"\\?\C:\a.mp3: gone, \\?\UNC\nas\b.mp3 too"),
            r"C:\a.mp3: gone, \\nas\b.mp3 too"
        );
        assert_eq!(literal(&without_prefix(r"\\?\C:\Vol.")), r"\\?\C:\Vol.");
        assert_eq!(
            literal(&without_prefix(r"\\?\UNC\n\s\V.")),
            r"\\?\UNC\n\s\V."
        );
    }

    #[cfg(unix)]
    #[test]
    fn any_bytes_are_a_path() {
        let raw = b"/m/\xff\\?.mp3".to_vec();
        assert_eq!(path_bytes(&bytes_path(raw.clone())), raw);
        assert_eq!(typed(r"/a/\\?\b"), Path::new(r"/a/\\?\b"));
        assert_eq!(plain(r"/a/\\?\b"), r"/a/\\?\b");
    }

    #[cfg(windows)]
    #[test]
    fn a_path_is_its_text() {
        let raw = r"\\?\C:\Č\🎵.mp3".as_bytes().to_vec();
        assert_eq!(path_bytes(&bytes_path(raw.clone())), raw);
        let broken = bytes_path(b"C:\\Windows\\\xff".to_vec());
        assert!(broken.symlink_metadata().is_err());
        assert!(broken.as_os_str().as_encoded_bytes().contains(&0));
    }
}
