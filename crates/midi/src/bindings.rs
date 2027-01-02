//! What each control is for, in a small file.

use std::{
    fs,
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{Kind, Source};

/// How a control speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum How {
    /// Has two ends.
    Absolute,
    /// The same in 14 bits: controller n and n + 32.
    Fine,
    /// Endless, 1 is a step up and 127 one down.
    Twos,
    /// Endless, 65 is a step up and 63 one down.
    Centred,
    /// A button that acts when it is pressed.
    Press,
    /// A button that switches on while it is held.
    Hold,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub port: String,
    #[serde(flatten)]
    pub source: Source,
    pub how: How,
    /// The caller's name of what it moves.
    pub target: String,
}

impl Binding {
    /// Whether such a control can exist.
    pub fn sound(&self) -> bool {
        let button = matches!(self.how, How::Press | How::Hold);
        self.port.len() <= 256
            && self.target.len() <= 64
            && self.source.channel < 16
            && self.source.number < 128
            && match self.source.kind {
                Kind::Note => button,
                Kind::Control => self.how != How::Fine || self.source.number < 32,
                Kind::Bend => self.source.number == 0 && self.how == How::Absolute,
            }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Book {
    pub pickup: bool,
    pub bindings: Vec<Binding>,
}

impl Default for Book {
    fn default() -> Self {
        Self {
            pickup: true,
            bindings: Vec::new(),
        }
    }
}

const LARGEST: u64 = 1 << 20;
const MOST: usize = 1000;

impl Book {
    /// The book in `path`; no file is an empty one. A file that cannot be understood is kept with
    /// `.bad` at its end, and the text says so.
    pub fn load(path: &Path, known: impl Fn(&Binding) -> bool) -> (Self, Option<String>) {
        let mut text = Vec::new();
        let read = fs::File::open(path).and_then(|f| f.take(LARGEST + 1).read_to_end(&mut text));
        match read {
            Err(e) if e.kind() == ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => {
                let why = format!("The MIDI settings cannot be read: {e}");
                return (Self::default(), Some(why));
            }
            Ok(_) => {}
        }
        let parsed = serde_json::from_slice::<Self>(&text)
            .ok()
            .filter(|b| text.len() as u64 <= LARGEST && b.bindings.len() <= MOST);
        let Some(mut book) = parsed else {
            return (
                Self::default(),
                Some(set_aside(path, "The MIDI settings are damaged")),
            );
        };
        let before = book.bindings.len();
        book.bindings.retain(|b| b.sound() && known(b));
        let lost = before - book.bindings.len();
        let said = (lost > 0)
            .then(|| set_aside(path, &format!("{lost} of the MIDI settings make no sense")));
        (book, said)
    }

    /// All or nothing: a crash leaves the old file.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let new = with_end(path, ".new");
        let mut file = fs::File::create(&new)?;
        file.write_all(&serde_json::to_vec_pretty(self)?)?;
        file.sync_all()?;
        fs::rename(&new, path)
    }

    /// One control moves one thing, and one thing is moved by one control.
    pub fn bind(&mut self, new: Binding) {
        self.bindings
            .retain(|b| b.target != new.target && (&b.port, b.source) != (&new.port, new.source));
        self.bindings.push(new);
    }
}

fn with_end(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn set_aside(path: &Path, what: &str) -> String {
    let bad = with_end(path, ".bad");
    match fs::copy(path, &bad) {
        Ok(_) => format!("{what}. The file is kept as {}.", bad.display()),
        Err(e) => format!("{what}, and the file could not be copied: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn binding(number: u8, target: &str) -> Binding {
        Binding {
            port: "Knobs".into(),
            source: Source {
                channel: 0,
                kind: Kind::Control,
                number,
            },
            how: How::Absolute,
            target: target.into(),
        }
    }

    #[test]
    fn the_book_comes_back_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/midi.json");
        assert_eq!(Book::load(&path, |_| true), (Book::default(), None));
        let mut book = Book {
            pickup: false,
            ..Book::default()
        };
        book.bind(binding(1, "a.low"));
        book.bind(binding(2, "a.mid"));
        // The same knob for something else, and another knob for the same thing.
        book.bind(binding(1, "b.low"));
        book.bind(binding(3, "a.mid"));
        assert_eq!(book.bindings, [binding(1, "b.low"), binding(3, "a.mid")]);
        book.save(&path).unwrap();
        book.save(&path).unwrap();
        assert_eq!(Book::load(&path, |_| true), (book, None));
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn a_damaged_file_is_said_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("midi.json");
        for text in ["{\"pickup\": tr", "[]", "", "\u{0}\u{1}"] {
            fs::write(&path, text).unwrap();
            let (book, said) = Book::load(&path, |_| true);
            assert_eq!(book, Book::default());
            assert!(said.unwrap().contains("midi.json.bad"));
            let kept = fs::read_to_string(dir.path().join("midi.json.bad")).unwrap();
            assert_eq!(kept, text);
        }
        // Bindings that make no sense go, the others stay.
        let mut book = Book::default();
        for (number, target) in [(1, "a.low"), (200, "a.mid"), (3, "nothing")] {
            book.bind(binding(number, target));
        }
        let mut pair = binding(40, "a.high");
        pair.how = How::Fine;
        book.bind(pair);
        book.save(&path).unwrap();
        let (book, said) = Book::load(&path, |b| b.target != "nothing");
        assert_eq!(book.bindings, [binding(1, "a.low")]);
        assert!(said.unwrap().starts_with("3 of"));
    }
}
