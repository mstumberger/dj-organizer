//! Mixes between tracks whose arrangement is known.

use dj_organizer_player::{
    Grid, Track,
    plan::{self, Item, LENGTHS, Marks, Spot, Style},
};

use crate::arrange;
use dj_organizer_core::structure::Mark;

const RATE: u32 = 11_025;

/// The bars of the main parts, the tempo, the first beat 1.
struct Song {
    track: Track,
    mains: Vec<(f64, f64)>,
    bar: f64,
    first: f64,
}

/// `mains`: from bar, to bar.
fn song(text: &str, mains: &[(u32, u32)], bpm: f64, first: f64) -> Song {
    let sound = arrange::track(text, bpm, first, 0.9, RATE);
    let frames = sound.iter().map(|x| [(x * 32_000.0) as i16; 2]).collect();
    let grid = Grid::new(bpm, first).unwrap();
    let mut track = Track::new(1, frames, RATE, Some(grid), false);
    let parts = track.structure(grid);
    let spot = |mark| {
        parts.find(mark).map(|p| Spot {
            at: p.at,
            own: false,
        })
    };
    track.marks = Marks {
        mix_in: spot(Mark::MixIn),
        mix_out: spot(Mark::MixOut),
        wish: None,
        parts,
    };
    let bar = 240.0 / bpm;
    let at = |bars: u32| first + f64::from(bars) * bar;
    Song {
        track,
        mains: mains.iter().map(|m| (at(m.0), at(m.1))).collect(),
        bar,
        first,
    }
}

fn songs() -> Vec<Song> {
    vec![
        song("16p 64kbhp 16p", &[(16, 80)], 145.0, 0.0),
        song("32p 64kbhp 32p", &[(32, 96)], 150.0, 0.7),
        song("64p 96kbhp 8p", &[(64, 160)], 148.0, 1.3),
        song("32kh 64kbh 32kh", &[(32, 96)], 146.0, 0.2),
        song("96kbh", &[(0, 96)], 150.0, 0.0),
        song(
            "16p 32kbh 16p 48kbh 32p 32kbh 16p",
            &[(16, 48), (64, 112), (144, 176)],
            152.0,
            0.33,
        ),
        song(
            "16p 96kbh 16p 16kbh 8p",
            &[(16, 112), (128, 144)],
            147.0,
            0.0,
        ),
        song("16p 31kbh 1p 31kbh 1p 16p", &[(16, 80)], 145.0, 0.9),
        song("7p 64kbh 16p 64kbh 8p", &[(7, 71), (87, 151)], 149.0, 0.1),
        song(
            "16p 64Kbh 16p 32Kbh 16p",
            &[(16, 80), (96, 128)],
            151.0,
            0.5,
        ),
    ]
}

fn style(beats: u32) -> Style {
    Style {
        beats,
        ..Style::default()
    }
}

#[test]
fn a_mix_leaves_a_main_part_and_comes_in_where_the_beat_starts() {
    let mut songs = songs();
    for (wish, whole) in [
        (None, true),
        (None, false),
        (Some(45.0), false),
        (Some(90.0), false),
        (Some(180.0), false),
        (Some(180.0), true),
    ] {
        songs.iter_mut().for_each(|s| s.track.marks.wish = wish);
        for beats in LENGTHS {
            for (a, b) in songs.iter().flat_map(|a| songs.iter().map(move |b| (a, b))) {
                let p = plan::pair(
                    &(&a.track).into(),
                    &(&b.track).into(),
                    0.0,
                    whole,
                    &style(beats),
                );
                let t = p.transition;
                let what = format!("{wish:?} {whole} {beats}: {}", p.used);
                assert!((t.in_at - b.mains[0].0).abs() < 1e-3, "{what}");
                let fits =
                    |m: &&(f64, f64)| t.out_at > m.0 - 0.01 && t.out_at + t.length < m.1 + 0.01;
                assert!(a.mains.iter().any(|m| fits(&m)), "{what}");
                assert!(p.used.contains("main part ends") && p.used.contains("beat starts"));
                // The start of a phrase of the main part, or its middle.
                let bars = (t.out_at - a.mains[0].0) / a.bar;
                assert!((bars / 4.0 - (bars / 4.0).round()).abs() < 1e-3, "{what}");
                let Some(wish) = wish.filter(|_| !whole) else {
                    let long = |m: &&(f64, f64)| m.1 - m.0 > t.length - 0.01;
                    let end = a.mains.iter().rfind(long).unwrap().1;
                    assert!(end - t.out_at - t.length < 8.0 * a.bar, "{what}");
                    continue;
                };
                let off = (t.out_at - a.mains[0].0 - wish).abs() / a.bar;
                if off > 16.01 {
                    assert!(p.used.contains("the nearest to"), "{off} {what}");
                    // There is no better place, up to the step of 8 bars.
                    let target = a.mains[0].0 + wish;
                    let best = a.mains.iter().filter(|m| m.1 - m.0 >= t.length - 0.01);
                    let best = best
                        .map(|m| {
                            (target.clamp(m.0, (m.1 - t.length).max(m.0)) - target).abs() / a.bar
                        })
                        .fold(f64::INFINITY, f64::min);
                    assert!(off < best + 8.01, "{off} {best} {what}");
                }
            }
        }
    }
}

#[test]
fn transitions_of_a_set_do_not_run_into_each_other() {
    let mut songs = songs();
    for wish in [None, Some(20.0), Some(90.0)] {
        songs.iter_mut().for_each(|s| s.track.marks.wish = wish);
        for beats in LENGTHS {
            let items: Vec<Item> = songs.iter().map(|s| (&s.track).into()).collect();
            let plans = plan::plan(&items, false, &style(beats));
            assert!(plans.iter().all(|p| p.transition.beats > 0));
            for two in plans.windows(2) {
                assert!(two[1].transition.out_at >= two[0].free_from - 1e-6);
            }
        }
    }
}

#[test]
fn the_users_points_are_used_exactly_and_stay_in_time() {
    let (mut a, mut b) = (
        song("16p 64kbh 16p", &[(16, 80)], 150.0, 0.5),
        song("16p 64kbh 16p", &[(16, 80)], 148.0, 0.0),
    );
    let own = |at| Some(Spot { at, own: true });
    let mix = |a: &Song, b: &Song| {
        plan::pair(
            &(&a.track).into(),
            &(&b.track).into(),
            0.0,
            false,
            &style(32),
        )
    };
    let in_time = |a: &Song, b: &Song, p: &plan::Planned| {
        let beats = |s: &Song, at: f64| (at - s.first) / s.bar * 4.0;
        let apart = beats(a, p.transition.out_at) - beats(b, p.transition.in_at);
        assert!((apart - apart.round()).abs() < 1e-6, "{apart}");
    };
    // In the intro, and not on a beat.
    b.track.marks.mix_in = own(7.77);
    let p = mix(&a, &b);
    assert_eq!(p.transition.in_at, 7.77);
    assert!(p.used.ends_with("(your Mix in)"), "{}", p.used);
    in_time(&a, &b, &p);
    // In the outro, whatever the set says.
    b.track.marks.mix_in = Some(Spot {
        at: b.mains[0].0,
        own: false,
    });
    a.track.marks.mix_out = own(140.123);
    a.track.marks.wish = Some(30.0);
    let p = mix(&a, &b);
    assert!((p.transition.out_at + p.transition.length - 140.123).abs() < 1e-9);
    assert!(p.used.contains("(your Mix out 2:20)"), "{}", p.used);
    in_time(&a, &b, &p);
    // Too early for the overlap: the main part it is.
    a.track.marks.mix_out = own(2.0);
    assert!(mix(&a, &b).used.contains("main part ends"));
}

#[test]
fn a_track_whose_parts_are_not_known_is_mixed_as_before_and_that_is_said() {
    let mut a = song("16p 64kbh 16p", &[(16, 80)], 150.0, 0.5);
    let quiet = song("96p", &[], 150.0, 0.5);
    let item = |s: &Song| s.track.marks.mix_in;
    assert!(item(&quiet).is_none() && item(&a).is_some());
    let p = plan::pair(
        &(&quiet.track).into(),
        &(&quiet.track).into(),
        0.0,
        true,
        &style(32),
    );
    assert_eq!(
        p.used,
        "out at 2:21 (Mix out not found, near the end), in at 0:01 (Mix in not found, starts at the first beat)"
    );
    // A main part that is shorter than every mix.
    a.track.marks.parts.sections.retain(|s| s.end < 1.0);
    let p = plan::pair(
        &(&a.track).into(),
        &(&a.track).into(),
        0.0,
        true,
        &style(32),
    );
    assert!(p.transition.beats == 32 && p.used.contains("Mix out not found"));
}
