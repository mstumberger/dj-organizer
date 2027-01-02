//! Where a key comes from, and reading it from names and file tags.

use std::fs::File;
use std::io::{self, BufReader};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use dj_organizer_core::{CamelotKey, Mode};
use lofty::config::ParseOptions;
use lofty::file::{FileType, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::ItemKey;

/// Linux O_NOATIME: reading must not even update the access date, on a stick or in the library.
#[cfg(unix)]
const O_NOATIME: i32 = 0o1000000;

/// Opens a regular file for reading only.
pub(crate) fn open_quietly(path: &Path) -> io::Result<File> {
    // A pipe or a device would block or never end.
    if !path.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let quiet = File::options()
            .read(true)
            .custom_flags(O_NOATIME)
            .open(path);
        // Only the owner may ask for O_NOATIME.
        if quiet.is_ok() {
            return quiet;
        }
    }
    File::open(path)
}

/// Rows of older versions may name other sources; their keys are replaced by the next analysis.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeySource {
    Detected,
    Manual,
}

impl KeySource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Detected => "detected",
            Self::Manual => "manual",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        [Self::Detected, Self::Manual]
            .into_iter()
            .find(|s| s.as_str() == text)
    }
}

/// Camelot ("08A"), Open Key ("12m", "5d") or classical ("Bbm", "F#min", "Db") key names.
pub fn parse_key(name: &str) -> Option<CamelotKey> {
    let name = name.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    if let Ok(k) = name.parse() {
        return Some(k);
    }
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        let (mode, number) = match name.strip_suffix(['m', 'M']) {
            Some(n) => (Mode::Minor, n),
            None => (Mode::Major, name.strip_suffix(['d', 'D'])?),
        };
        let number: u8 = number.parse().ok().filter(|n| (1..=12).contains(n))?;
        return CamelotKey::new((number + 6) % 12 + 1, mode);
    }
    let mut chars = name.chars();
    let mut pitch: i32 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let mut rest = chars.as_str();
    if let Some(r) = rest.strip_prefix(['#', '♯']) {
        pitch += 1;
        rest = r;
    } else if let Some(r) = rest.strip_prefix(['b', '♭']) {
        pitch -= 1;
        rest = r;
    }
    let mode = match rest.trim_start() {
        "m" => Mode::Minor,
        word if word.eq_ignore_ascii_case("min") || word.eq_ignore_ascii_case("minor") => {
            Mode::Minor
        }
        "" | "M" => Mode::Major,
        word if word.eq_ignore_ascii_case("maj") || word.eq_ignore_ascii_case("major") => {
            Mode::Major
        }
        _ => return None,
    };
    Some(CamelotKey::from_pitch_class(
        pitch.rem_euclid(12) as u8,
        mode,
    ))
}

/// The key in the file's tags. Anything unreadable or unknown is no key.
pub fn tag_key(path: &Path) -> Option<CamelotKey> {
    // The parser sees untrusted bytes.
    catch_unwind(AssertUnwindSafe(|| read_tag(path))).ok()?
}

fn read_tag(path: &Path) -> Option<CamelotKey> {
    let file = open_quietly(path).ok()?;
    let mut probe = Probe::new(BufReader::new(file)).guess_file_type().ok()?;
    if probe.file_type().is_none() {
        probe = probe.set_file_type(FileType::from_path(path)?);
    }
    let options = ParseOptions::new()
        .read_cover_art(false)
        .read_properties(false);
    let tagged = probe.options(options).read().ok()?;
    tagged
        .primary_tag()
        .into_iter()
        .chain(tagged.tags())
        .find_map(|tag| parse_key(tag.get_string(ItemKey::InitialKey)?))
}

#[cfg(test)]
mod tests {
    use lofty::config::WriteOptions;
    use lofty::tag::{Tag, TagExt, TagType};

    use super::*;

    /// A second of silence as a WAV file, with a key tag when `key` is given.
    fn wav(path: &Path, key: Option<&str>) {
        let data = vec![0u8; 16_000];
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + data.len() as u32).to_le_bytes());
        bytes.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data");
        bytes.extend((data.len() as u32).to_le_bytes());
        bytes.extend(data);
        std::fs::write(path, bytes).unwrap();
        if let Some(key) = key {
            let mut tag = Tag::new(TagType::Id3v2);
            tag.insert_text(ItemKey::InitialKey, key.into());
            tag.save_to_path(path, WriteOptions::default()).unwrap();
        }
    }

    #[test]
    fn key_names() {
        for (name, want) in [
            ("Am", "8A"),
            ("C", "8B"),
            ("F#m", "11A"),
            ("F#min", "11A"),
            ("Db", "3B"),
            ("Bbm", "3A"),
            ("Bb minor", "3A"),
            ("Cmaj", "8B"),
            ("Cb", "1B"),
            ("8a", "8A"),
            ("08A", "8A"),
            ("1m", "8A"),
            ("12m", "7A"),
            ("1d", "8B"),
            ("5d", "12B"),
            (" 11A\0", "11A"),
        ] {
            assert_eq!(parse_key(name), want.parse().ok(), "{name:?}");
        }
        for bad in [
            "", "H", "Am7", "13A", "0m", "13d", "m", "12", "o", "All", "é",
        ] {
            assert_eq!(parse_key(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn tags_are_read_and_junk_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.wav");
        wav(&p, Some("Bbm"));
        assert_eq!(tag_key(&p), "3A".parse().ok());
        wav(&p, Some("whatever"));
        assert_eq!(tag_key(&p), None);
        wav(&p, None);
        assert_eq!(tag_key(&p), None);
        std::fs::write(&p, b"not audio").unwrap();
        assert_eq!(tag_key(&p), None);
        assert_eq!(tag_key(dir.path()), None);
        assert_eq!(tag_key(&dir.path().join("missing.mp3")), None);
    }
}
