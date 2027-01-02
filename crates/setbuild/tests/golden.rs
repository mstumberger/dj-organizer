//! The steady rise must keep giving what it gave before sets could follow a drawn curve. `golden.txt`
//! was recorded with that version: one line per case, "-" where it found no set.

use std::fmt::Write;

use dj_organizer_core::{CamelotKey, Mode};
use dj_organizer_setbuild::{Length, Options, Track, build};

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

fn case(number: u64) -> (Vec<Track>, Options) {
    let mut r = Random(number);
    let size = 4 + r.below(if number.is_multiple_of(10) { 900 } else { 120 });
    let artists = 1 + r.below(40);
    let tracks: Vec<Track> = (0..size)
        .map(|i| Track {
            id: i as i64 + 1,
            artist: match r.below(artists + 1) {
                0 => String::new(),
                a => format!("Artist {a}"),
            },
            bpm: 138.0 + r.below(200) as f64 / 10.0,
            key: CamelotKey::new(
                1 + r.below(12) as u8,
                if r.below(3) == 0 {
                    Mode::Major
                } else {
                    Mode::Minor
                },
            )
            .unwrap(),
            energy: r.below(50) as f64,
            duration_s: 200.0 + r.below(200) as f64,
        })
        .collect();
    let mut o = Options {
        length: if r.below(4) == 0 {
            Length::Minutes(10.0 + r.below(50) as f64)
        } else {
            Length::Tracks(2 + r.below(11) as usize)
        },
        max_step: 1.0 + r.below(5) as f64,
        master_tempo: r.below(2) == 0,
        seed: r.below(1000),
        ..Options::default()
    };
    if r.below(2) == 0 {
        o.start_bpm = Some(140.0 + r.below(5) as f64);
    }
    if r.below(2) == 0 {
        o.end_bpm = Some(147.0 + r.below(8) as f64);
    }
    if r.below(3) == 0 {
        o.first = Some(1 + r.below(size) as i64);
    }
    if r.below(3) == 0 {
        o.locks
            .insert(2 + r.below(3) as usize, 1 + r.below(size) as i64);
    }
    (tracks, o)
}

#[test]
fn the_steady_rise_gives_the_same_sets_as_before() {
    let mut now = String::new();
    for number in 0..240 {
        let (tracks, options) = case(number);
        match build(&tracks, &options) {
            Ok(set) => {
                for s in set {
                    write!(now, "{}/{:.3}/{}/{} ", s.id, s.bpm, s.key, s.energy).unwrap();
                }
                now.push('\n');
            }
            Err(_) => now.push_str("-\n"),
        }
    }
    let before = include_str!("golden.txt");
    assert_eq!(before.lines().count(), 240);
    for (number, (before, now)) in before.lines().zip(now.lines()).enumerate() {
        // Finding a set where none was found before is no loss.
        assert!(
            before == "-" || before == now,
            "case {number}:\n{before}\n{now}"
        );
    }
}
