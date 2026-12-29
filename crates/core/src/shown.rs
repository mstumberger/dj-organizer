//! What a track is called on screen when its file has no title.

use std::{fmt, path::Path};

/// Only for showing: never store it, and never take it for the tags of the file.
/// It is text from outside and not cleaned for a terminal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShownName {
    /// Empty when nobody is named.
    pub artist: String,
    pub title: String,
}

impl fmt::Display for ShownName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.artist.is_empty() {
            return f.write_str(&self.title);
        }
        write!(f, "{} - {}", self.artist, self.title)
    }
}

/// Artist and title as the file has them. Without a title both are read from the file name:
/// "DYEN - Breakdown [www.slider.kz].mp3" is Breakdown by DYEN.
pub fn shown_name(path: &Path, artist: &str, title: &str) -> ShownName {
    if !title.trim().is_empty() {
        return ShownName {
            artist: artist.to_owned(),
            title: title.to_owned(),
        };
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let name = without_number(without_ending(stem.trim()));
    let (by, title) = match name.split_once(" - ") {
        Some((by, title)) if !by.trim().is_empty() && !title.trim().is_empty() => (by, title),
        _ => (artist, name),
    };
    ShownName {
        artist: by.trim().to_owned(),
        title: title.trim().to_owned(),
    }
}

/// Without web addresses and copy numbers at the end, as long as something is left.
fn without_ending(mut name: &str) -> &str {
    while let Some(rest) = without_address(name).or_else(|| without_copy(name)) {
        let rest = rest.trim_end();
        let rest = rest.strip_suffix(" -").unwrap_or(rest).trim_end();
        if rest.is_empty() {
            break;
        }
        name = rest;
    }
    name
}

/// The text before a last bracket, and what is in it.
fn bracket(name: &str) -> Option<(&str, &str)> {
    let (inside, open) = match name.strip_suffix(']') {
        Some(inside) => (inside, '['),
        None => (name.strip_suffix(')')?, '('),
    };
    inside.rsplit_once(open)
}

fn without_address(name: &str) -> Option<&str> {
    bracket(name)
        .filter(|(_, inside)| is_address(inside.trim()))
        .map(|(rest, _)| rest)
}

/// Endings seen on download sites. A general rule would take "(feat.Someone)" for an address.
const DOMAINS: [&str; 30] = [
    "biz", "by", "cc", "club", "co", "com", "de", "eu", "fm", "info", "io", "kz", "live", "me",
    "net", "online", "org", "pl", "pro", "ru", "si", "site", "su", "to", "top", "tv", "ua", "uk",
    "ws", "xyz",
];

fn is_address(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    if text.contains(char::is_whitespace) {
        return false;
    }
    if text.starts_with("www.") {
        return true;
    }
    text.rsplit_once('.')
        .is_some_and(|(name, end)| !name.is_empty() && DOMAINS.contains(&end))
}

/// "x (2)", "x - Copy", "x - kopija". A number of three digits or more is no copy: "x (1998)".
fn without_copy(name: &str) -> Option<&str> {
    if let Some((rest, inside)) = bracket(name)
        && name.ends_with(')')
        && rest.ends_with(' ')
        && (1..=2).contains(&inside.len())
        && inside.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(rest);
    }
    [" - copy", " - kopija", " - kopie"].iter().find_map(|end| {
        let (rest, last) = name.split_at_checked(name.len().checked_sub(end.len())?)?;
        last.eq_ignore_ascii_case(end).then_some(rest)
    })
}

/// "01 - x", "9. x", "09_x" and "09 x" are x. "50 Cent - x", "2-Step" and "808 State - x" stay.
fn without_number(name: &str) -> &str {
    let digits = name.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = name.split_at(digits);
    let after = rest.trim_start_matches([' ', '_', '.', '-', ')']);
    let between = &rest[..rest.len() - after.len()];
    let is_number = match between {
        "" => false,
        "-" => digits == 2,
        _ if between.trim().is_empty() => digits > 1 && number.starts_with('0'),
        _ => digits <= 2 || number.starts_with('0'),
    };
    if digits == 0
        || digits > 3
        || !is_number
        || after.is_empty()
        || after.starts_with(|c: char| c.is_ascii_digit())
    {
        return name;
    }
    after
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_file(name: &str) -> (String, String) {
        let s = shown_name(&Path::new("/x - y/[a.com]").join(name), "", "");
        (s.artist, s.title)
    }

    #[test]
    fn a_name_is_made_from_the_file_name() {
        for (file, artist, title) in [
            ("DYEN - Breakdown [www.slider.kz].mp3", "DYEN", "Breakdown"),
            ("DYEN - Breakdown (WWW.some.where).wav", "DYEN", "Breakdown"),
            ("DYEN - Breakdown (Slider.KZ) (2).mp3", "DYEN", "Breakdown"),
            ("DYEN - Breakdown (2) [slider.kz].mp3", "DYEN", "Breakdown"),
            ("DYEN - Breakdown - Copy.mp3", "DYEN", "Breakdown"),
            ("DYEN - Breakdown - kopija (3).mp3", "DYEN", "Breakdown"),
            // Track numbers.
            ("01 - Title.mp3", "", "Title"),
            ("09_Artist - Title.mp3", "Artist", "Title"),
            ("9. Artist - Title.mp3", "Artist", "Title"),
            ("09 Artist - Title.mp3", "Artist", "Title"),
            ("09-Artist - Title.mp3", "Artist", "Title"),
            ("01 - Artist - Title.mp3", "Artist", "Title"),
            // Numbers that belong to the name.
            ("50 Cent - Title.mp3", "50 Cent", "Title"),
            ("808 State - Title.mp3", "808 State", "Title"),
            ("2-Step - Title.mp3", "2-Step", "Title"),
            ("1-800 Dinosaur - Title.mp3", "1-800 Dinosaur", "Title"),
            ("Artist - Title (1998).mp3", "Artist", "Title (1998)"),
            ("Artist - Part 2.mp3", "Artist", "Part 2"),
            ("01.mp3", "", "01"),
            // One, several and no " - ".
            ("A - B - C (Remix).mp3", "A", "B - C (Remix)"),
            ("Breakdown.mp3", "", "Breakdown"),
            ("Jay-Z.mp3", "", "Jay-Z"),
            ("A - .mp3", "", "A -"),
            // Brackets that are no address.
            ("A - B [feat. C].mp3", "A", "B [feat. C]"),
            ("A - B (feat.C).mp3", "A", "B (feat.C)"),
            ("A - B (Vol.2).mp3", "A", "B (Vol.2)"),
            // Nothing else is there.
            ("[www.slider.kz].mp3", "", "[www.slider.kz]"),
            ("www.slider.kz.mp3", "", "www.slider.kz"),
            ("DYEN - [www.slider.kz].mp3", "", "DYEN"),
            ("(2).mp3", "", "(2)"),
            (".mp3", "", ".mp3"),
            ("Šum - Žar - KOPIJA.mp3", "Šum", "Žar"),
            ("ščž.mp3", "", "ščž"),
        ] {
            assert_eq!(from_file(file), (artist.into(), title.into()), "{file}");
        }
    }

    #[test]
    fn a_title_in_the_file_is_shown_as_it_is() {
        let path = Path::new("/m/01 - X - Y.mp3");
        let s = shown_name(path, "DYEN", "Breakdown [www.slider.kz]");
        assert_eq!(s.to_string(), "DYEN - Breakdown [www.slider.kz]");
        assert_eq!(shown_name(path, "", "Breakdown").to_string(), "Breakdown");
    }

    #[test]
    fn the_artist_in_the_file_is_used_when_its_name_has_none() {
        let shown = |file: &str| shown_name(Path::new(file), "DYEN", " ").to_string();
        assert_eq!(shown("/m/01 - Breakdown.mp3"), "DYEN - Breakdown");
        assert_eq!(shown("/m/Other - Breakdown.mp3"), "Other - Breakdown");
    }

    #[test]
    fn a_path_without_a_name_gives_an_empty_one() {
        assert_eq!(shown_name(Path::new("/"), "", ""), ShownName::default());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_works() {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let file = OsStr::from_bytes(b"01_DYEN - Br\xffeak [www.slider.kz].mp3");
        assert_eq!(
            shown_name(Path::new(file), "", "").to_string(),
            "DYEN - Br\u{fffd}eak"
        );
    }
}
