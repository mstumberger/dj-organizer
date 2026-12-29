//! `.m3u8` lists with paths relative to the list.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use dj_organizer_core::paths::{bytes_path, path_bytes, plain, typed};

use crate::names::printable;

/// The second line of every list written here. A list without it belongs to the user.
const MARK: &str = "#DJ-ORGANIZER";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Absolute path.
    pub path: PathBuf,
    pub seconds: Option<i64>,
    pub label: String,
}

/// `to` as seen from the folder `from`. Both must be absolute. From another drive that is `to` itself.
pub fn relative(from: &Path, to: &Path) -> PathBuf {
    let (a, b): (Vec<_>, Vec<_>) = (from.components().collect(), to.components().collect());
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    std::iter::repeat_n(Component::ParentDir, a.len() - same)
        .chain(b[same..].iter().copied())
        .collect()
}

/// A path as it stands in a list: with `/` on every system, because sticks and folders travel. Only a path
/// that starts with a drive stays as Windows writes it.
fn line(p: &Path) -> Vec<u8> {
    match p.to_str() {
        Some(text) if cfg!(windows) && p.is_absolute() => plain(text).into_bytes(),
        Some(text) if cfg!(windows) => text.replace('\\', "/").into_bytes(),
        _ => path_bytes(p).to_vec(),
    }
}

/// The opposite of [`line`].
fn path(line: &[u8]) -> PathBuf {
    match std::str::from_utf8(line) {
        Ok(text) if cfg!(windows) => typed(text),
        _ => bytes_path(line.to_vec()),
    }
}

/// Removes `.` and `..` without looking at the disk.
fn normal(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c),
        }
    }
    out
}

/// Writes the list in one step and returns the entries a list cannot hold (a line break in the name).
/// Refuses to replace a list that dj-organizer did not write.
pub fn write(file: &Path, entries: &[Entry]) -> io::Result<Vec<PathBuf>> {
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut out = format!("#EXTM3U\n{MARK}\n").into_bytes();
    let mut rejected = Vec::new();
    for e in entries {
        let rel = relative(dir, &e.path);
        let bytes = line(&rel);
        if bytes.iter().any(|b| matches!(b, b'\n' | b'\r')) {
            rejected.push(e.path.clone());
            continue;
        }
        let label = printable(&e.label);
        writeln!(out, "#EXTINF:{},{label}", e.seconds.unwrap_or(-1))?;
        // "./" keeps a name that starts with "#" or a space from being read as something else.
        if !bytes.starts_with(b"../") && !rel.is_absolute() {
            out.extend(b"./");
        }
        out.extend(&bytes);
        out.push(b'\n');
    }

    match fs::read(file) {
        Ok(old) if old == out => return Ok(rejected),
        Ok(old) if !is_ours(&old) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "a playlist with this name exists and was not made by dj-organizer",
            ));
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut name = OsStr::new(".").to_owned();
    name.push(file.file_name().ok_or(io::ErrorKind::InvalidInput)?);
    name.push(".part");
    let part = dir.join(name);
    let mut f = File::create(&part)?;
    f.write_all(&out)?;
    f.sync_all()?;
    fs::rename(&part, file)?;
    Ok(rejected)
}

fn is_ours(bytes: &[u8]) -> bool {
    bytes.split(|b| *b == b'\n').nth(1) == Some(MARK.as_bytes())
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct List {
    /// Absolute paths, all inside the allowed folder. They need not exist.
    pub entries: Vec<PathBuf>,
    /// Lines that point elsewhere: web addresses and paths outside the allowed folder.
    pub rejected: Vec<String>,
}

/// Reads a list. Only paths inside `allowed` are accepted.
pub fn read(file: &Path, allowed: &Path) -> io::Result<List> {
    let dir = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let bytes = fs::read(file)?;
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    let mut out = List::default();
    for line in bytes.split(|b| *b == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.is_empty() || line[0] == b'#' {
            continue;
        }
        let path = normal(&dir.join(path(line)));
        if path_bytes(&path).contains(&0) || !path.starts_with(normal(allowed)) {
            out.rejected.push(printable(&String::from_utf8_lossy(line)));
        } else {
            out.entries.push(path);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(p: &str) -> Entry {
        Entry {
            path: p.into(),
            seconds: Some(61),
            label: "A - B\n#x".into(),
        }
    }

    #[test]
    fn relative_paths() {
        for (from, to, want) in [
            ("/dj/Playlists", "/dj/Tracks/a.mp3", "../Tracks/a.mp3"),
            ("/dj/Playlists", "/x/a.mp3", "../../x/a.mp3"),
            ("/dj", "/dj/a.mp3", "a.mp3"),
        ] {
            assert_eq!(relative(from.as_ref(), to.as_ref()), Path::new(want));
        }
    }

    #[cfg(windows)]
    #[test]
    fn lists_have_slashes_and_plain_drives() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let file = root.join("p.m3u8");
        let paths = [root.join(r"a\b.mp3"), r"\\?\Q:\x\Vol.\y.mp3".into()];
        let entries = paths.clone().map(|path| Entry { path, ..entry("") });
        write(&file, &entries).unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("\n./a/b.mp3\n"), "{text}");
        assert!(text.contains("\nQ:\\x\\Vol.\\y.mp3\n"), "{text}");
        let list = read(&file, &root).unwrap();
        assert_eq!((list.entries.len(), list.rejected.len()), (1, 1));
        assert_eq!(list.entries[0], paths[0]);
        assert_eq!(path(br"Q:\x\Vol.\y.mp3"), paths[1]);
    }

    #[test]
    fn what_is_written_is_read_back() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.m3u8");
        let mut names: Vec<Vec<u8>> = [
            "#1 hit.mp3",
            " space.mp3",
            "š č.flac",
            "../up.mp3",
            "http:/x",
        ]
        .iter()
        .map(|s| s.as_bytes().to_vec())
        .collect();
        if cfg!(unix) {
            names.push(b"\xff\xfe.mp3".to_vec());
        }
        let entries: Vec<_> = names
            .iter()
            .map(|n| Entry {
                path: normal(&d.path().join("sub").join(bytes_path(n.clone()))),
                ..entry("")
            })
            .collect();
        let bad = Entry {
            path: d.path().join("line\nbreak.mp3"),
            ..entry("")
        };
        let all = [entries.clone(), vec![bad.clone()]].concat();
        assert_eq!(write(&file, &all).unwrap(), [bad.path]);
        let list = read(&file, d.path()).unwrap();
        let want: Vec<_> = entries.into_iter().map(|e| e.path).collect();
        assert_eq!((list.entries, list.rejected), (want, vec![]));
        assert_eq!(
            fs::read_dir(d.path()).unwrap().count(),
            1,
            "no .part file left"
        );
    }

    #[test]
    fn paths_outside_the_folder_are_rejected() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.m3u8");
        fs::write(
            &file,
            "\u{FEFF}#EXTM3U\r\nok.mp3\r\n/etc/passwd\r\n../../../../../../etc/passwd\r\na/../../b.mp3\r\n",
        )
        .unwrap();
        let list = read(&file, d.path()).unwrap();
        assert_eq!(list.entries, [d.path().join("ok.mp3")]);
        assert_eq!(list.rejected.len(), 3);
    }

    #[test]
    fn a_list_of_the_user_is_not_replaced() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("p.m3u8");
        fs::write(&file, "#EXTM3U\nmine.mp3\n").unwrap();
        assert!(write(&file, &[]).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"#EXTM3U\nmine.mp3\n");
        fs::remove_file(&file).unwrap();
        write(&file, &[entry("/a.mp3")]).unwrap();
        write(&file, &[]).unwrap();
        assert!(read(&file, d.path()).unwrap().entries.is_empty());
    }
}
