//! MIDI Learn: finds out what the user moved, and how it speaks.

use std::time::{Duration, Instant};

use crate::{How, Kind, Message, Source};

/// What the thing to be bound needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Fader,
    Button,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Learned {
    Found {
        port: String,
        source: Source,
        how: How,
    },
    /// Only the user can say how this one speaks.
    Unclear { port: String, source: Source },
}

/// Messages after which a control has shown enough.
const ENOUGH: usize = 12;
const FEW: usize = 3;
const QUIET: Duration = Duration::from_millis(500);
/// Controls that are looked at once; a controller that sends more than that at a time is noise.
const MOST: usize = 64;

struct Heard {
    port: String,
    source: Source,
    values: Vec<u16>,
    last: Instant,
}

pub struct Learner {
    want: Want,
    heard: Vec<Heard>,
}

impl Learner {
    pub fn new(want: Want) -> Self {
        Self {
            want,
            heard: Vec::new(),
        }
    }

    pub fn hear(&mut self, port: &str, m: &Message, now: Instant) {
        // A note cannot turn a knob.
        if self.want == Want::Fader && m.source.kind == Kind::Note {
            return;
        }
        let known = self
            .heard
            .iter_mut()
            .find(|h| h.port == port && h.source == m.source);
        if let Some(h) = known {
            if h.values.len() < 64 {
                h.values.push(m.value);
            }
            h.last = now;
        } else if self.heard.len() < MOST {
            self.heard.push(Heard {
                port: port.to_owned(),
                source: m.source,
                values: vec![m.value],
                last: now,
            });
        }
    }

    /// Ask after every message and now and then.
    pub fn result(&self, now: Instant) -> Option<Learned> {
        if self.want == Want::Button {
            let pressed = |h: &&Heard| {
                let least = match h.source.kind {
                    Kind::Note => 1,
                    Kind::Control => 64,
                    Kind::Bend => return false,
                };
                h.values.iter().any(|v| *v >= least)
            };
            let h = self.heard.iter().find(pressed)?;
            return Some(Learned::Found {
                port: h.port.clone(),
                source: h.source,
                how: How::Press,
            });
        }
        let h = self.heard.iter().max_by_key(|h| h.values.len())?;
        let n = h.values.len();
        if n < FEW || (n < ENOUGH && now.duration_since(h.last) < QUIET) {
            return None;
        }
        let port = h.port.clone();
        let found = |source, how| {
            Some(Learned::Found {
                port: port.clone(),
                source,
                how,
            })
        };
        if h.source.kind == Kind::Bend {
            return found(h.source, How::Absolute);
        }
        if let Some(source) = self.pair(h) {
            return found(source, How::Fine);
        }
        match speaks(&h.values) {
            Some(how) => found(h.source, how),
            None => Some(Learned::Unclear {
                port,
                source: h.source,
            }),
        }
    }

    /// The high half, when the other half of a 14-bit pair was heard too.
    fn pair(&self, h: &Heard) -> Option<Source> {
        let (other, high) = match h.source.number {
            n @ 0..32 => (n + 32, n),
            n @ 32..64 => (n - 32, n - 32),
            _ => return None,
        };
        let source = |number| Source { number, ..h.source };
        self.heard
            .iter()
            .any(|o| o.port == h.port && o.source == source(other))
            .then(|| source(high))
    }
}

/// `None` when the numbers would fit more than one kind.
fn speaks(values: &[u16]) -> Option<How> {
    let all = |f: fn(u16) -> bool| values.iter().all(|v| f(*v));
    let twos = all(|v| matches!(v, 1..=15 | 113..=127));
    let centred = all(|v| matches!(v, 49..=63 | 65..=79));
    if !twos && !centred {
        return Some(How::Absolute);
    }
    // A knob with ends says a value once and goes on to the next one.
    let steps: Vec<i32> = values
        .windows(2)
        .map(|w| i32::from(w[1]) - i32::from(w[0]))
        .collect();
    let repeats = steps.iter().filter(|s| **s == 0).count();
    let one_way = steps.iter().all(|s| *s > 0) || steps.iter().all(|s| *s < 0);
    let endless = if twos { How::Twos } else { How::Centred };
    if repeats * 2 >= steps.len() {
        Some(endless)
    } else if one_way && steps.len() >= 7 {
        Some(How::Absolute)
    } else if twos && steps.iter().any(|s| s.abs() > 90) {
        // From one end to the other at once: 1 and 127 are one step each way.
        Some(How::Twos)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn learn(want: Want, all: &[(Kind, u8, u16)]) -> Option<Learned> {
        let mut l = Learner::new(want);
        let now = Instant::now();
        for (kind, number, value) in all {
            let source = Source {
                channel: 3,
                kind: *kind,
                number: *number,
            };
            let value = *value;
            l.hear("Knobs", &Message { source, value }, now);
        }
        l.result(now + QUIET)
    }

    fn how(values: &[u16]) -> Option<How> {
        let all: Vec<_> = values.iter().map(|v| (Kind::Control, 20, *v)).collect();
        match learn(Want::Fader, &all)? {
            Learned::Found { how, source, port } => {
                assert_eq!((source.number, source.channel, &*port), (20, 3, "Knobs"));
                Some(how)
            }
            Learned::Unclear { .. } => None,
        }
    }

    #[test]
    fn the_kinds_are_told_apart() {
        assert_eq!(how(&[30, 31, 33, 36, 40]), Some(How::Absolute));
        assert_eq!(how(&[0, 1, 2, 3, 4, 5, 6, 7, 8]), Some(How::Absolute));
        assert_eq!(
            how(&[127, 126, 125, 124, 123, 122, 121, 120]),
            Some(How::Absolute)
        );
        assert_eq!(how(&[1, 1, 1, 1, 1]), Some(How::Twos));
        assert_eq!(how(&[127, 127, 126, 127, 127]), Some(How::Twos));
        assert_eq!(how(&[1, 127, 1, 127]), Some(How::Twos));
        assert_eq!(how(&[65, 65, 66, 65, 65]), Some(How::Centred));
        assert_eq!(how(&[63, 63, 63]), Some(How::Centred));
        // A knob near its middle or a fast endless one: only the user knows.
        assert_eq!(how(&[60, 61, 62]), None);
        assert_eq!(how(&[1, 2, 3]), None);
    }

    #[test]
    fn a_pair_is_found_from_either_half() {
        for (first, other) in [(16, 48), (48, 16)] {
            let all: Vec<_> = (0..4)
                .flat_map(|i| {
                    [
                        (Kind::Control, first, 40 + i),
                        (Kind::Control, other, i * 9),
                    ]
                })
                .collect();
            let Some(Learned::Found { source, how, .. }) = learn(Want::Fader, &all) else {
                panic!()
            };
            assert_eq!((source.number, how), (16, How::Fine));
        }
    }

    #[test]
    fn buttons_are_learned_at_once_and_turn_nothing() {
        let Some(Learned::Found { source, how, .. }) = learn(Want::Button, &[(Kind::Note, 36, 90)])
        else {
            panic!()
        };
        assert_eq!((source.number, how), (36, How::Press));
        assert!(learn(Want::Button, &[(Kind::Control, 5, 10)]).is_none());
        assert!(learn(Want::Fader, &[(Kind::Note, 36, 90); 20]).is_none());
        let little = learn(Want::Fader, &[(Kind::Control, 5, 10)]);
        assert!(little.is_none());
    }

    #[test]
    fn it_waits_until_the_control_rests() {
        let mut l = Learner::new(Want::Fader);
        let now = Instant::now();
        let source = Source {
            channel: 0,
            kind: Kind::Control,
            number: 1,
        };
        for value in [10, 20, 30, 40] {
            l.hear("p", &Message { source, value }, now);
        }
        assert_eq!(l.result(now), None);
        assert!(l.result(now + QUIET).is_some());
        for number in 0..=255 {
            let source = Source { number, ..source };
            l.hear("p", &Message { source, value: 9 }, now);
        }
        assert!(l.heard.len() <= MOST);
    }
}
