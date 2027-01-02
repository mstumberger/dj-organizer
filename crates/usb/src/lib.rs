//! USB sticks: which drive may be erased, formatting it for CDJs, and ejecting it.
//!
//! [`drive::judge`] decides from a plain description and is where every refusal to erase lives.
//! [`udisks`] makes the description, [`format`] erases, [`eject`] closes and switches off.
//!
//! On Windows drives are only listed and written to: [`mounts::sticks`] makes the description there.

pub mod drive;
pub mod eject;
pub mod format;
#[cfg(unix)]
pub mod mounts;
#[cfg(windows)]
#[path = "windows.rs"]
pub mod mounts;
#[cfg(unix)]
pub mod udisks;
#[cfg(all(unix, test))]
mod windows;

/// Text from a drive or a file name, safe to print to a terminal.
pub fn printable(text: &str) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
    };
    let text = dj_organizer_core::paths::plain(text);
    text.chars().filter(|c| !hidden(*c)).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn terminal_codes_are_removed() {
        assert_eq!(
            super::printable("a\x1b[2J\r\nb\u{202e}č \u{9b}x"),
            "a[2Jbč x"
        );
    }
}
