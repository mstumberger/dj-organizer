//! Arrangements with a known truth: every part and every point on the right bar.

#[path = "arrange.rs"]
mod arrange;

use dj_organizer_core::{
    structure::{Mark, Part, Structure, structure},
    wave,
};

const RATE: u32 = 11_025;

struct Song {
    bpm: f64,
    first: f64,
    found: Structure,
}

fn song(text: &str, bpm: f64, first: f64, gain: f64) -> Song {
    heard(&arrange::track(text, bpm, first, gain, RATE), bpm, first)
}

fn heard(sound: &[f32], bpm: f64, first: f64) -> Song {
    let step = wave::block(RATE) as f64 / f64::from(RATE);
    let found = structure(
        &wave::of_mono(sound.iter().copied(), RATE),
        step,
        bpm,
        first,
    );
    Song { bpm, first, found }
}

impl Song {
    fn bar(&self, seconds: f64) -> f64 {
        let bar = (seconds - self.first) * self.bpm / 240.0;
        assert!((bar - bar.round()).abs() < 1e-3, "{bar} is no bar line");
        bar.round()
    }

    /// Like "intro 16 main 64 outro", with the bars between two parts.
    fn parts(&self) -> String {
        let mut out = String::new();
        for (i, s) in self.found.sections.iter().enumerate() {
            if i > 0 {
                assert_eq!(s.start, self.found.sections[i - 1].end);
                out += &format!(" {} ", self.bar(s.start));
            }
            out += s.part.as_str();
        }
        out
    }

    fn points(&self) -> Vec<(Mark, f64)> {
        let points = &self.found.points;
        points.iter().map(|p| (p.mark, self.bar(p.at))).collect()
    }
}

use Mark::{Break, Drop, MixIn, MixOut};

#[test]
fn every_part_and_point_is_on_its_bar() {
    for (text, parts, points) in [
        // A long intro without a beat.
        (
            "16p 64kbhp 16p",
            "intro 16 main 80 outro",
            vec![(MixIn, 16.0), (MixOut, 80.0)],
        ),
        (
            "32p 64kbhp 32p",
            "intro 32 main 96 outro",
            vec![(MixIn, 32.0), (MixOut, 96.0)],
        ),
        (
            "64p 96kbhp 8p",
            "intro 64 main 160 outro",
            vec![(MixIn, 64.0), (MixOut, 160.0)],
        ),
        // Only a kick at first and at the end.
        (
            "32kh 64kbh 32kh",
            "intro 32 main 96 outro",
            vec![(MixIn, 32.0), (MixOut, 96.0)],
        ),
        // There is never a bass.
        (
            "16p 64kh 16p",
            "intro 16 main 80 outro",
            vec![(MixIn, 16.0), (MixOut, 80.0)],
        ),
        // Full from the first to the last bar.
        ("96kbh", "main", vec![(MixIn, 0.0), (MixOut, 96.0)]),
        (
            "64kbh 64p",
            "main 64 outro",
            vec![(MixIn, 0.0), (MixOut, 64.0)],
        ),
        (
            "16p 32kbh 16p 48kbh 32p 32kbh 16p",
            "intro 16 main 48 break 64 main 112 break 144 main 176 outro",
            vec![
                (MixIn, 16.0),
                (Break, 48.0),
                (Drop, 64.0),
                (Break, 112.0),
                (Drop, 144.0),
                (MixOut, 176.0),
            ],
        ),
        // Three breaks: the longest two.
        (
            "32kbh 8p 32kbh 16p 32kbh 24p 32kbh",
            "main 32 break 40 main 72 break 88 main 120 break 144 main",
            vec![
                (MixIn, 0.0),
                (Break, 72.0),
                (Drop, 88.0),
                (Break, 120.0),
                (Drop, 144.0),
                (MixOut, 176.0),
            ],
        ),
        // A break near the end.
        (
            "16p 96kbh 16p 16kbh 8p",
            "intro 16 main 112 break 128 main 144 outro",
            vec![
                (MixIn, 16.0),
                (Break, 112.0),
                (Drop, 128.0),
                (MixOut, 144.0),
            ],
        ),
        // Fills are no breaks, and the kick that stops a bar early belongs to its phrase.
        (
            "16p 15kbh 1p 30kbh 2p 15kbh 1p 16p 32kbh",
            "intro 16 main 80 break 96 main",
            vec![(MixIn, 16.0), (Break, 80.0), (Drop, 96.0), (MixOut, 128.0)],
        ),
        // A few kicks in the intro and in a break.
        (
            "14p 2kbh 16p 64kbh 7p 1kbh 8p 32kbh",
            "intro 32 main 96 break 112 main",
            vec![(MixIn, 32.0), (Break, 96.0), (Drop, 112.0), (MixOut, 144.0)],
        ),
        // The bass holds on in the break, without a kick.
        (
            "16d 64kbh 16d 64kbh 16d",
            "intro 16 main 80 break 96 main 160 outro",
            vec![(MixIn, 16.0), (Break, 80.0), (Drop, 96.0), (MixOut, 160.0)],
        ),
        // Half-time feel.
        (
            "16p 64Kbh 16p 32Kbh 16p",
            "intro 16 main 80 break 96 main 128 outro",
            vec![(MixIn, 16.0), (Break, 80.0), (Drop, 96.0), (MixOut, 128.0)],
        ),
        // The kick only comes in at an odd bar.
        (
            "7p 64kbh 16p 64kbh 8p",
            "intro 7 main 71 break 87 main 151 outro",
            vec![(MixIn, 7.0), (Break, 71.0), (Drop, 87.0), (MixOut, 151.0)],
        ),
    ] {
        for (bpm, first, gain) in [(145.0, 0.0, 1.0), (160.0, 1.234, 0.9), (132.0, 0.41, 0.03)] {
            let s = song(text, bpm, first, gain);
            assert_eq!(s.parts(), parts, "{text} at {bpm}: {:?}", s.found);
            assert_eq!(s.points(), points, "{text} at {bpm}");
            assert_eq!(s.found.note, None, "{text}");
            assert!(s.found.points.iter().all(|p| (0.5..=1.0).contains(&p.sure)));
        }
    }
}

#[test]
fn a_fade_counts_from_where_the_beat_is_full() {
    let s = song("16kbh/ 64kbh 32kbh\\", 145.0, 0.2, 0.9);
    let [(MixIn, from), (MixOut, to)] = s.points()[..] else {
        panic!("{:?}", s.found);
    };
    assert!((8.0..=16.0).contains(&from) && from % 4.0 == 0.0, "{from}");
    assert!((80.0..=92.0).contains(&to) && to % 4.0 == 0.0, "{to}");
}

#[test]
fn without_a_steady_beat_there_is_no_point_but_a_reason() {
    for (text, why) in [
        ("96p", "beat"),
        ("96d", "beat"),
        ("16p 64dp 16p", "beat"),
        ("4kbh", "short"),
    ] {
        let s = song(text, 140.0, 0.3, 0.9).found;
        assert!(
            s.points.is_empty() && s.sections.is_empty(),
            "{text}: {s:?}"
        );
        assert!(s.note.as_ref().is_some_and(|n| n.contains(why)), "{s:?}");
    }
    // The grid has another tempo than the music.
    let sound = arrange::track("16p 96kbh 16p", 160.0, 0.0, 0.9, RATE);
    for bpm in [120.0, 151.0, 159.0] {
        let s = heard(&sound, bpm, 0.0).found;
        assert!(s.points.is_empty() && s.note.is_some(), "{bpm}: {s:?}");
    }
}

#[test]
fn a_wrong_beat_one_is_noticed() {
    let text = "16p 32kbh 16p 32kbh 16p 32kbh 16p 32kbh";
    let beat = 60.0 / 150.0;
    let sound = arrange::track(text, 150.0, 0.5, 0.9, RATE);
    for by in 1..4 {
        let first = 0.5 + f64::from(by) * beat;
        let s = heard(&sound, 150.0, first).found;
        let start = s.find(Mark::MixIn).unwrap().at;
        assert!((start - (0.5 + 64.0 * beat)).abs() < 1e-6, "{by}: {start}");
        let note = s.note.unwrap();
        assert!(note.contains(&format!("beat {} of", 5 - by)), "{note}");
    }
    // Any other beat 1 is as good as the first one.
    for bars in [1.0, 8.0, 30.0] {
        let s = heard(&sound, 150.0, 0.5 + bars * 4.0 * beat).found;
        let one = heard(&sound, 150.0, 0.5).found;
        assert_eq!(s.points.len(), one.points.len());
        for (a, b) in s.points.iter().zip(&one.points) {
            assert!(a.mark == b.mark && (a.at - b.at).abs() < 1e-6);
        }
        assert_eq!(s.note, None);
    }
}

#[test]
fn odd_values_and_short_sound_do_no_harm() {
    let sound = arrange::track("40kbh", 150.0, 0.0, 0.9, RATE);
    let blocks = wave::of_mono(sound.iter().copied(), RATE);
    for (step, bpm, first) in [
        (0.005, 0.0, 0.0),
        (0.005, f64::NAN, 0.0),
        (0.005, 150.0, f64::NAN),
        (0.005, 150.0, f64::INFINITY),
        (0.005, -150.0, 0.0),
        (0.0, 150.0, 0.0),
        (f64::NAN, 150.0, 0.0),
    ] {
        let s = structure(&blocks, step, bpm, first);
        assert!(s.sections.is_empty() && s.note.is_some(), "{bpm} {first}");
    }
    for first in [-1e6, -0.01, 1e6] {
        structure(&blocks, 0.005, 150.0, first);
    }
    for length in [0, 1, 7, 900, 3_000, 5_999] {
        structure(&blocks[..length], 0.005, 150.0, 0.1);
        structure(&blocks[..length], 0.005, 400.0, 3.0);
    }
    let odd = [[f32::NAN; 4], [f32::INFINITY; 4], [0.0; 4]].repeat(5_000);
    assert!(structure(&odd, 0.005, 150.0, 0.0).points.is_empty());
    assert!(
        structure(&vec![[0.0; 4]; 20_000], 0.005, 150.0, 0.0)
            .points
            .is_empty()
    );
}

#[test]
fn parts_move_along_with_the_time_line_and_the_grid() {
    let s = song("16p 64kbh 16p", 150.0, 0.0, 0.9).found;
    let later = s.clone().later(0.026);
    assert_eq!(later.points[0].at, s.points[0].at + 0.026);
    assert_eq!(later.sections[1].start, s.sections[1].start + 0.026);
    let moved = s.clone().moved(|t| t + 0.1);
    assert_eq!(
        (moved.sections[0].start, moved.sections[0].part),
        (0.0, Part::Intro)
    );
    assert_eq!(moved.sections[0].end, s.sections[0].end + 0.1);
    assert_eq!(moved.sections[2].end, s.sections[2].end);
    assert!(
        Part::ALL
            .iter()
            .all(|p| Part::parse(p.as_str()) == Some(*p))
    );
    assert!(
        Mark::ALL
            .iter()
            .all(|m| Mark::parse(m.as_str()) == Some(*m))
    );
}
