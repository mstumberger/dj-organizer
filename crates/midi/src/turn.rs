//! From the numbers a control sends to what the user did with it.

use std::time::{Duration, Instant};

use crate::{How, Kind, Message, Source};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Move {
    /// To this place, 0 to 1.
    To(f64),
    /// By so many steps.
    By(i32),
    Press,
    Release,
}

/// What has to be remembered of one bound control between two messages.
#[derive(Debug, Default)]
pub struct Reader {
    high: Option<u16>,
    /// The high part came and its low part has not.
    waiting: bool,
    last: Option<u16>,
}

/// The middle of a control is exactly the middle of the value.
fn part(value: u16, most: u16) -> f64 {
    let (value, half) = (f64::from(value.min(most)), f64::from(most / 2 + 1));
    if value <= half {
        value / half / 2.0
    } else {
        0.5 + (value - half) / (f64::from(most) - half) / 2.0
    }
}

impl Reader {
    /// `None` when the message is not for this binding, or only one half of it.
    pub fn read(&mut self, source: Source, how: How, m: &Message) -> Option<Move> {
        let same = m.source == source;
        match how {
            How::Fine => {
                let other = Source {
                    number: source.number + 32,
                    ..source
                };
                let (high, low) = if same {
                    // Two high parts in a row: the low one was left out and counts as 0.
                    let alone = std::mem::replace(&mut self.waiting, true);
                    self.high = Some(m.value);
                    if !alone {
                        return None;
                    }
                    (m.value, 0)
                } else if m.source == other {
                    self.waiting = false;
                    (self.high?, m.value)
                } else {
                    return None;
                };
                Some(Move::To(part(high.min(127) << 7 | low.min(127), 16_383)))
            }
            _ if !same => None,
            How::Absolute if source.kind == Kind::Bend => Some(Move::To(part(m.value, 16_383))),
            How::Absolute => Some(Move::To(part(m.value, 127))),
            How::Twos => match i32::from(m.value) {
                0 => None,
                v if v < 64 => Some(Move::By(v)),
                v => Some(Move::By(v.min(127) - 128)),
            },
            How::Centred => match i32::from(m.value) - 64 {
                0 => None,
                v => Some(Move::By(v.clamp(-64, 63))),
            },
            How::Press | How::Hold => {
                let last = self.last.replace(m.value);
                let down = |v: u16| match source.kind {
                    Kind::Note => v > 0,
                    Kind::Control => v >= 64,
                    Kind::Bend => v >= 8192,
                };
                match (last.is_some_and(down), down(m.value)) {
                    (false, true) => Some(Move::Press),
                    // Some buttons never say that they are let go.
                    (true, true) if last == Some(m.value) => Some(Move::Press),
                    (true, false) => Some(Move::Release),
                    _ => None,
                }
            }
        }
    }
}

/// Faders do not move by themselves: a control takes hold of a value only when it passes it.
#[derive(Debug, Default)]
pub struct Pickup {
    last: Option<f64>,
    set: Option<(f64, Instant)>,
}

/// The sound takes a moment to have a value that was just set.
const SETTLING: Duration = Duration::from_millis(300);
const NEAR: f64 = 1.5 / 127.0;

impl Pickup {
    /// Whether a control that is now at `to` may move a value that is at `now`.
    pub fn takes(&mut self, to: f64, now: f64, time: Instant) -> bool {
        let before = self.last.replace(to);
        let holds = self
            .set
            .is_some_and(|(v, t)| (v - now).abs() < 1e-3 || time.duration_since(t) < SETTLING);
        let passed = before.is_some_and(|b| (b - now) * (to - now) <= 0.0);
        let yes = holds || passed || (to - now).abs() <= NEAR;
        self.set = yes.then_some((to, time));
        yes
    }

    /// Where an endless knob takes a value that is at `now`. Steps that come before the sound has the last
    /// one all count.
    pub fn by(&mut self, step: f64, now: f64, time: Instant) -> f64 {
        let from = match self.set {
            Some((v, t)) if time.duration_since(t) < SETTLING => v,
            _ => now,
        };
        let to = (from + step).clamp(0.0, 1.0);
        self.set = Some((to, time));
        to
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cc(number: u8, value: u16) -> Message {
        Message {
            source: Source {
                channel: 0,
                kind: Kind::Control,
                number,
            },
            value,
        }
    }

    fn moves(how: How, all: &[Message]) -> Vec<Move> {
        let mut r = Reader::default();
        let source = cc(7, 0).source;
        all.iter().filter_map(|m| r.read(source, how, m)).collect()
    }

    #[test]
    fn a_knob_has_its_ends_and_its_middle() {
        let at = |v| moves(How::Absolute, &[cc(7, v)])[0];
        assert_eq!(at(0), Move::To(0.0));
        assert_eq!(at(64), Move::To(0.5));
        assert_eq!(at(127), Move::To(1.0));
        assert_eq!(moves(How::Absolute, &[cc(8, 5)]), []);
    }

    #[test]
    fn a_pair_gives_one_fine_value() {
        let got = moves(How::Fine, &[cc(7, 64), cc(39, 0), cc(7, 127), cc(39, 127)]);
        assert_eq!(got, [Move::To(0.5), Move::To(1.0)]);
        // Only the low part changes, and a low part that never comes.
        let got = moves(
            How::Fine,
            &[
                cc(39, 5),
                cc(7, 0),
                cc(39, 64),
                cc(39, 65),
                cc(7, 64),
                cc(7, 64),
            ],
        );
        assert_eq!(got.len(), 3);
        assert_eq!(got[2], Move::To(0.5));
        let (Move::To(a), Move::To(b)) = (got[0], got[1]) else {
            panic!()
        };
        assert!(b > a && b - a < 0.0001);
    }

    #[test]
    fn endless_knobs_go_both_ways() {
        let got = moves(
            How::Twos,
            &[cc(7, 1), cc(7, 127), cc(7, 3), cc(7, 0), cc(7, 125)],
        );
        assert_eq!(got, [1, -1, 3, -3].map(Move::By));
        let got = moves(How::Centred, &[cc(7, 65), cc(7, 63), cc(7, 64), cc(7, 61)]);
        assert_eq!(got, [1, -1, -3].map(Move::By));
    }

    #[test]
    fn buttons_are_pressed_and_let_go() {
        let got = moves(How::Press, &[cc(7, 127), cc(7, 0), cc(7, 0), cc(7, 100)]);
        assert_eq!(got, [Move::Press, Move::Release, Move::Press]);
        assert_eq!(moves(How::Press, &[cc(7, 127), cc(7, 127)]).len(), 2);
        // A fader on a button presses it once on the way up.
        let sweep: Vec<Message> = (0..128).map(|v| cc(7, v)).collect();
        assert_eq!(moves(How::Press, &sweep), [Move::Press]);
    }

    #[test]
    fn a_fader_takes_hold_when_it_passes_the_value() {
        let t = Instant::now();
        let later = |ms| t + Duration::from_millis(ms);
        let mut p = Pickup::default();
        assert!(!p.takes(0.1, 0.5, t));
        assert!(!p.takes(0.4, 0.5, later(400)));
        assert!(p.takes(0.6, 0.5, later(800)), "passed it");
        assert!(p.takes(0.9, 0.6, later(1200)), "still has it");
        // The sound does not have the value yet.
        assert!(p.takes(0.95, 0.6, later(1210)));
        // Moved with the mouse meanwhile.
        assert!(!p.takes(0.97, 0.2, later(3000)));
        assert!(!p.takes(0.5, 0.2, later(3400)));
        assert!(p.takes(0.205, 0.2, later(3800)), "close enough");
    }

    #[test]
    fn steps_of_an_endless_knob_all_count() {
        let t = Instant::now();
        let mut p = Pickup::default();
        for i in 1..=5 {
            let to = p.by(0.01, 0.5, t);
            assert!((to - 0.5 - 0.01 * f64::from(i)).abs() < 1e-9);
        }
        assert_eq!(p.by(-0.25, 0.75, t + SETTLING), 0.5);
        assert_eq!(p.by(-9.0, 0.5, t + SETTLING), 0.0);
    }
}
