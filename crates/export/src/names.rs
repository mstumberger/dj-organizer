//! File names that are valid on NTFS and FAT32, and text that is safe to print.

use std::path::Path;

use dj_organizer_core::paths::plain;
use unicode_normalization::UnicodeNormalization;

/// Turns any text into one valid file or folder name. `None` when nothing usable is left.
pub fn safe_name(text: &str, max_chars: usize, max_bytes: usize) -> Option<String> {
    let clean: String = text
        .nfc()
        .filter(|c| !is_unprintable(*c))
        .map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .collect();
    let clean = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name = trim_end(shorten(&clean, max_chars, max_bytes)).to_owned();
    if name.chars().all(|c| c == '_' || c == '.' || c == ' ') {
        return None;
    }
    if name.starts_with('.') {
        name.replace_range(..1, "_");
    }
    if is_reserved(&name) {
        name.insert(0, '_');
    }
    Some(name)
}

fn trim_end(s: &str) -> &str {
    s.trim_end_matches(['.', ' '])
}

pub fn shorten(s: &str, max_chars: usize, max_bytes: usize) -> &str {
    let mut end = s.char_indices().nth(max_chars).map_or(s.len(), |(i, _)| i);
    if end > max_bytes {
        end = s.floor_char_boundary(max_bytes);
    }
    &s[..end]
}

/// Windows device names, with or without an extension.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end();
    let stem = stem.to_uppercase();
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) {
        return true;
    }
    stem.strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| n.chars().count() == 1 && n.contains(|c| "0123456789¹²³".contains(c)))
}

/// Control characters and the invisible ones that reorder or hide text.
fn is_unprintable(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}')
}

/// For the terminal: no escape sequences from tags or file names.
pub fn printable(text: &str) -> String {
    plain(text)
        .chars()
        .map(|c| if is_unprintable(c) { '?' } else { c })
        .collect()
}

pub fn printable_path(p: &Path) -> String {
    printable(&p.to_string_lossy())
}

/// Two names that are the same file on NTFS and FAT32 give the same key.
pub fn fold(name: &str) -> String {
    name.nfc().collect::<String>().to_uppercase().to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(s: &str) -> Option<String> {
        safe_name(s, 80, 200)
    }

    #[test]
    fn bad_names_become_valid() {
        for (raw, want) in [
            ("AC/DC", "AC_DC"),
            ("a<b>c:d\"e\\f|g?h*i", "a_b_c_d_e_f_g_h_i"),
            ("Mix...", "Mix"),
            ("Mix . . ", "Mix"),
            ("  two   spaces\t", "two spaces"),
            ("../../etc/passwd", "_._.._etc_passwd"),
            (".hidden", "_hidden"),
            ("CON", "_CON"),
            ("con.mp3", "_con.mp3"),
            ("LPT1", "_LPT1"),
            ("COM¹", "_COM¹"),
            ("Console", "Console"),
            ("COM10", "COM10"),
            ("bell\u{7}\u{1b}[31m", "bell[31m"),
            ("evil\u{202E}3pm", "evil3pm"),
            ("Šum - Žega", "Šum - Žega"),
        ] {
            assert_eq!(n(raw).as_deref(), Some(want), "{raw:?}");
        }
        for empty in ["", " ", "...", "..", "\0\u{1}", "???", "/"] {
            assert_eq!(n(empty), None, "{empty:?}");
        }
    }

    #[test]
    fn long_names_are_cut_at_a_character() {
        let s = n(&"č".repeat(300)).unwrap();
        assert_eq!(s.chars().count(), 80);
        let s = n(&"🎵".repeat(300)).unwrap();
        assert_eq!(s.len(), 200);
        // The cut must not leave a trailing dot or space.
        assert_eq!(safe_name("ab. cd", 4, 200).unwrap(), "ab");
    }

    #[test]
    fn composed_and_decomposed_accents_are_one_name() {
        assert_eq!(n("C\u{30C}udna"), n("Čudna"));
        assert_eq!(fold("ČUDNA"), fold("c\u{30C}udna"));
    }

    #[test]
    fn nothing_dangerous_reaches_the_terminal() {
        assert_eq!(printable("a\u{1b}]0;x\u{7}\nb"), "a?]0;x??b");
    }
}
