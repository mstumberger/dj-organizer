use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Mode {
    /// Camelot letter A.
    Minor,
    /// Camelot letter B.
    Major,
}

/// A position on the Camelot wheel. The number is always 1 to 12.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct CamelotKey {
    number: u8,
    mode: Mode,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("not a Camelot key: {0:?}")]
pub struct KeyParseError(pub String);

impl CamelotKey {
    pub fn new(number: u8, mode: Mode) -> Option<Self> {
        (1..=12).contains(&number).then_some(Self { number, mode })
    }

    /// `pitch_class`: 0 = C, 1 = C sharp, ... 11 = B.
    pub fn from_pitch_class(pitch_class: u8, mode: Mode) -> Self {
        // One wheel step is a fifth (7 semitones). C major is 8B, C minor is 5A.
        let base = match mode {
            Mode::Major => 7,
            Mode::Minor => 4,
        };
        let number = (base + (pitch_class % 12) * 7) % 12 + 1;
        Self { number, mode }
    }

    pub fn number(self) -> u8 {
        self.number
    }
    pub fn mode(self) -> Mode {
        self.mode
    }

    /// Moves around the wheel, wrapping from 12 to 1.
    pub fn step(self, steps: i32) -> Self {
        let number = (i32::from(self.number) - 1 + steps).rem_euclid(12) as u8 + 1;
        Self { number, ..self }
    }

    /// The key heard after a pitch shift of whole semitones.
    pub fn transpose(self, semitones: i32) -> Self {
        self.step(semitones.rem_euclid(12) * 7)
    }

    pub fn relative(self) -> Self {
        let mode = match self.mode {
            Mode::Minor => Mode::Major,
            Mode::Major => Mode::Minor,
        };
        Self { mode, ..self }
    }
}

impl fmt::Display for CamelotKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let letter = match self.mode {
            Mode::Minor => 'A',
            Mode::Major => 'B',
        };
        write!(f, "{}{letter}", self.number)
    }
}

impl FromStr for CamelotKey {
    type Err = KeyParseError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let err = || KeyParseError(s.to_owned());
        let t = s.trim();
        let mode = match t.chars().last() {
            Some('A' | 'a') => Mode::Minor,
            Some('B' | 'b') => Mode::Major,
            _ => return Err(err()),
        };
        let number = t[..t.len() - 1].parse().map_err(|_| err())?;
        Self::new(number, mode).ok_or_else(err)
    }
}

impl TryFrom<String> for CamelotKey {
    type Error = KeyParseError;
    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<CamelotKey> for String {
    fn from(k: CamelotKey) -> Self {
        k.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> CamelotKey {
        s.parse().unwrap()
    }

    #[test]
    fn known_keys() {
        use Mode::*;
        for (pc, mode, want) in [
            (0, Major, "8B"),
            (9, Minor, "8A"),
            (7, Major, "9B"),
            (4, Minor, "9A"),
            (0, Minor, "5A"),
            (6, Minor, "11A"),
            (11, Major, "1B"),
            (8, Minor, "1A"),
        ] {
            assert_eq!(
                CamelotKey::from_pitch_class(pc, mode),
                k(want),
                "{pc} {mode:?}"
            );
        }
    }

    #[test]
    fn moves() {
        assert_eq!(k("12A").step(1), k("1A"));
        assert_eq!(k("1B").step(-1), k("12B"));
        assert_eq!(k("8A").transpose(1), k("3A"));
        assert_eq!(k("8A").transpose(-1), k("1A"));
        assert_eq!(k("8A").relative(), k("8B"));
    }

    #[test]
    fn rejects_bad_text() {
        for bad in ["", "A", "0A", "13B", "8C", "8", "Am", "é"] {
            assert!(bad.parse::<CamelotKey>().is_err(), "{bad}");
        }
    }
}
