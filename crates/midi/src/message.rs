//! Bytes into messages, after the MIDI 1.0 summary of messages (midi.org).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Note,
    Control,
    Bend,
}

/// Which knob or button of a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Source {
    /// From 0.
    pub channel: u8,
    pub kind: Kind,
    /// Note or controller number; 0 for the pitch bend.
    pub number: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Message {
    pub source: Source,
    /// 0 to 127, of the pitch bend 0 to 16383. A note that is let go is 0.
    pub value: u16,
}

/// Takes the bytes in any pieces. What is not a note, a controller or the pitch bend is left out.
#[derive(Debug, Default)]
pub struct Parser {
    /// Also stays for the next message: running status.
    status: Option<u8>,
    first: Option<u8>,
}

impl Parser {
    pub fn feed(&mut self, bytes: &[u8], mut out: impl FnMut(Message)) {
        for &b in bytes {
            match b {
                // Realtime messages may stand in the middle of others.
                0xf8.. => {}
                // System messages end the running status; their data is skipped below.
                0xf0.. => (self.status, self.first) = (None, None),
                0x80.. => (self.status, self.first) = (Some(b), None),
                _ => {
                    let Some(status) = self.status else { continue };
                    // Program change and channel pressure have one data byte.
                    if matches!(status & 0xf0, 0xc0 | 0xd0) {
                        continue;
                    }
                    let Some(first) = self.first.take() else {
                        self.first = Some(b);
                        continue;
                    };
                    let (kind, number, value) = match status & 0xf0 {
                        0x80 => (Kind::Note, first, 0),
                        // Velocity 0 is note off.
                        0x90 => (Kind::Note, first, u16::from(b)),
                        // 120 and up are orders to a whole channel, not controls.
                        0xb0 if first < 120 => (Kind::Control, first, u16::from(b)),
                        // The low bits come first.
                        0xe0 => (Kind::Bend, 0, u16::from(b) << 7 | u16::from(first)),
                        _ => continue,
                    };
                    out(Message {
                        source: Source {
                            channel: status & 0x0f,
                            kind,
                            number,
                        },
                        value,
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Vec<(u8, Kind, u8, u16)> {
        let mut all = Vec::new();
        Parser::default().feed(bytes, |m| {
            all.push((m.source.channel, m.source.kind, m.source.number, m.value));
        });
        all
    }

    #[test]
    fn notes_controllers_and_the_pitch_bend_are_read() {
        assert_eq!(
            read(&[
                0x90, 60, 100, 0x91, 61, 0, 0x82, 62, 64, 0xbf, 7, 127, 0xe0, 0, 64, 0xe0, 127, 127
            ]),
            [
                (0, Kind::Note, 60, 100),
                (1, Kind::Note, 61, 0),
                (2, Kind::Note, 62, 0),
                (15, Kind::Control, 7, 127),
                (0, Kind::Bend, 0, 8192),
                (0, Kind::Bend, 0, 16_383),
            ]
        );
    }

    #[test]
    fn running_status_realtime_and_sysex_in_between() {
        assert_eq!(
            read(&[
                0xb0, 1, 5, 1, 0xf8, 6, 1, 7, 0xf0, 1, 2, 3, 0xf7, 9, 9, 0xc0, 5, 6, 0xd1, 7, 0xa0,
                1, 2, 0xb0, 123, 0, 0xb0, 2, 3
            ]),
            [
                (0, Kind::Control, 1, 5),
                (0, Kind::Control, 1, 6),
                (0, Kind::Control, 1, 7),
                (0, Kind::Control, 2, 3),
            ]
        );
    }

    #[test]
    fn any_bytes_are_taken_whole_or_in_pieces() {
        let mut x = 12_345u32;
        let noise: Vec<u8> = (0..200_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            })
            .collect();
        let whole = read(&noise);
        assert!(whole.len() > 1000);
        assert!(whole.iter().all(|(channel, kind, number, value)| {
            let most = if *kind == Kind::Bend { 16_384 } else { 128 };
            *channel < 16 && *number < 128 && *value < most
        }));
        let mut parser = Parser::default();
        let mut n = 0;
        for part in noise.chunks(7) {
            parser.feed(part, |_| n += 1);
        }
        assert_eq!(n, whole.len());
    }
}
