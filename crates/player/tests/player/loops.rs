//! Loops, grids that are corrected while they play, and the click, heard from the rendered samples.

use std::sync::Arc;

use dj_organizer_player::{Command::*, Grid, Track};

use crate::{
    common::*,
    decks::{alone, together},
};

/// The time between clicks, in seconds.
fn gaps(x: &[f32]) -> Vec<f64> {
    onsets(x).windows(2).map(|w| w[1].0 - w[0].0).collect()
}

fn one(t: &Arc<Track>) -> Rig {
    let mut rig = Rig::new();
    rig.load(0, t);
    rig.send(Crossfade(0.0));
    // Below the limiter, which would make all clicks equally loud.
    rig.send(Master(0.25));
    rig
}

/// Position, and the loop as start, end and whether it runs, after the commands so far.
fn looped(rig: &mut Rig) -> (f64, Option<(f64, f64, bool)>) {
    rig.engine.take_commands();
    let d = rig.shared.deck(0);
    (d.seconds, d.looped.map(|l| (l.start, l.end, l.on)))
}

fn apart(a: &[(f64, f32)], b: &[(f64, f32)]) -> f64 {
    a[1..a.len() - 1]
        .iter()
        .map(|(t, _)| b.iter().map(|c| (c.0 - t).abs()).fold(9.0, f64::min))
        .fold(0.0, f64::max)
}

#[test]
fn a_loop_goes_round_on_the_beat_and_keeps_the_time() {
    for (lock, tempo) in [(true, 1.0), (false, 1.0), (true, 1.05), (false, 0.93)] {
        for beats in [1.0, 2.0, 4.0, 8.0] {
            let mut rig = one(&clicks(44_100, 60.0, 128.0, 0.31));
            rig.send(KeyLock(0, lock));
            rig.send(Tempo(0, tempo));
            rig.send(Play(0));
            // A little after a beat 1, which is louder than the others: the loop starts on it.
            rig.run(8.0 * 60.0 / 128.0 / tempo + 0.05);
            rig.send(Loop(0, beats));
            rig.run(0.2);
            let x = rig.run(20.0 * 60.0 / 128.0 / tempo);
            let beat = 60.0 / 128.0 / tempo;
            for gap in gaps(&x) {
                assert!((gap - beat).abs() < 0.003, "{lock} {tempo} {beats}: {gap}");
            }
            let heights: Vec<f32> = onsets(&x).iter().map(|o| o.1).collect();
            let top = heights.iter().copied().fold(0.0, f32::max);
            let ones: Vec<usize> = (0..heights.len())
                .filter(|i| heights[*i] > 0.75 * top)
                .collect();
            let every = beats.min(4.0) as usize;
            assert!(
                ones.len() >= 4 && ones.windows(2).all(|w| w[1] - w[0] == every),
                "{lock} {tempo} {beats}: {ones:?}"
            );
            let (at, l) = looped(&mut rig);
            let (start, end, on) = l.unwrap();
            assert!(on && at >= start - 0.006 && at < end);
            assert!((end - start - beats * 60.0 / 128.0).abs() < 1e-9);
        }
    }
}

#[test]
fn short_loops_repeat_a_part_of_a_beat() {
    let mut rig = one(&clicks(44_100, 60.0, 120.0, 0.0));
    rig.send(Play(0));
    rig.run(4.02);
    rig.send(Loop(0, 0.5));
    rig.run(0.1);
    let gaps = gaps(&rig.run(4.0));
    assert!(gaps.len() > 13);
    assert!(gaps.iter().all(|g| (g - 0.25).abs() < 0.002), "{gaps:?}");
}

#[test]
fn a_tone_goes_through_the_seam_without_a_step() {
    let step = |x: &[f32]| {
        x.windows(2)
            .map(|w| (w[1] - w[0]).abs())
            .fold(0.0, f32::max)
    };
    let top = |x: &[f32]| x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    for (lock, tempo) in [(false, 1.0), (true, 1.0), (true, 1.04), (false, 0.96)] {
        // 440 Hz does not fit into the loop: the wave has to change its place at the seam.
        let t = track(44_100, 30.0, Some((127.3, 0.1)), |t| {
            0.5 * (std::f64::consts::TAU * 440.0 * t).sin()
        });
        let mut rig = one(&t);
        rig.send(KeyLock(0, lock));
        rig.send(Tempo(0, tempo));
        rig.send(Play(0));
        rig.run(2.0);
        let plain = rig.run(1.0);
        rig.send(Loop(0, 1.0));
        let mut x = vec![plain[plain.len() - 1]];
        x.extend(rig.run(5.0));
        assert!(
            step(&x) < 1.15 * step(&plain),
            "{lock} {tempo}: {} instead of {}",
            step(&x),
            step(&plain)
        );
        // The crossfade itself is never louder; the band filters after it swing over a little when the
        // wave changes its phase, by 5.4% here.
        assert!(
            top(&x) < 1.1 * top(&plain),
            "{lock} {tempo}: louder than the tone, {} instead of {}",
            top(&x),
            top(&plain)
        );
    }
}

#[test]
fn a_loop_that_fits_the_wave_cannot_be_heard_at_all() {
    // 120 beats a minute and 440 Hz: 220 waves in a beat.
    let mut rig = one(&sine(48_000, 30.0, 440.0));
    rig.send(KeyLock(0, false));
    rig.send(Play(0));
    rig.run(1.0);
    rig.send(Loop(0, 1.0));
    let x = rig.run(6.0);
    let tail = &x[24_000..];
    let top = tail.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    // 11 waves of 440 Hz are 1200 frames at 48 kHz.
    for (i, (a, b)) in tail.iter().zip(&tail[1200..]).enumerate() {
        assert!((a - b).abs() < 0.002 * top, "at {i}");
    }
}

#[test]
fn a_synced_deck_stays_in_time_through_loops_of_the_other() {
    let a = clicks(44_100, 90.0, 126.0, 0.2);
    let b = clicks(44_100, 90.0, 130.0, 0.5);
    for (looping, beats) in [(0, 4.0), (1, 4.0), (0, 8.0)] {
        let [x, y] = alone(|rig| {
            rig.load(0, &a);
            rig.load(1, &b);
            rig.send(Sync(1, true));
            rig.send(Play(0));
            rig.send(Play(1));
            rig.run(5.0);
            rig.send(Loop(looping, beats));
            let mut x = rig.run(9.0);
            rig.send(LoopOn(looping, false));
            x.extend(rig.run(9.0));
            x
        });
        let far = apart(&onsets(&x), &onsets(&y));
        assert!(far < 0.005, "{looping} {beats}: {far}");
    }
}

#[test]
fn leaving_a_loop_of_a_quarter_beat_keeps_the_beat() {
    let a = clicks(44_100, 90.0, 126.0, 0.2);
    for synced in [true, false] {
        for wait in [1.03, 1.17, 1.31, 1.44] {
            let [x, y] = alone(|rig| {
                rig.load(0, &a);
                rig.load(1, &a);
                rig.send(Sync(1, synced));
                rig.send(Play(0));
                rig.send(Play(1));
                rig.run(5.0);
                rig.send(Loop(0, 0.25));
                rig.run(wait);
                rig.send(LoopOn(0, false));
                rig.run(0.5);
                rig.run(10.0)
            });
            let (a, b) = (onsets(&x), onsets(&y));
            assert!(a.len() > 18);
            let far = apart(&a, &b);
            assert!(far < 0.005, "{synced} {wait}: {far}");
        }
    }
}

#[test]
fn loops_are_set_by_hand_halved_doubled_and_moved() {
    let mut rig = one(&clicks(44_100, 60.0, 120.0, 0.0));
    let l = |rig: &mut Rig| looped(rig).1;
    rig.send(LoopOut(0));
    assert_eq!(l(&mut rig), None, "without an in there is nothing to end");
    rig.send(Seek(0, 10.1));
    rig.send(LoopIn(0));
    rig.send(Seek(0, 11.9));
    rig.send(LoopOut(0));
    assert_eq!(l(&mut rig), Some((10.0, 12.0, true)));
    rig.send(LoopScale(0, 0.5));
    assert_eq!(l(&mut rig), Some((10.0, 11.0, true)));
    rig.send(Seek(0, 10.25));
    rig.send(LoopMove(0, 1.0));
    assert_eq!(l(&mut rig), Some((11.0, 12.0, true)));
    assert!((looped(&mut rig).0 - 11.25).abs() < 1e-9);
    rig.send(LoopMove(0, -1.0));
    rig.send(LoopScale(0, 2.0));
    assert_eq!(l(&mut rig), Some((10.0, 12.0, true)));
    // Another length starts where the loop does.
    rig.send(Loop(0, 16.0));
    assert_eq!(l(&mut rig), Some((10.0, 18.0, true)));
    // Nothing gets too short, too long or out of the track.
    for _ in 0..20 {
        rig.send(LoopScale(0, 0.5));
    }
    let (start, end, _) = l(&mut rig).unwrap();
    assert!((0.0199..0.04).contains(&(end - start)), "{start} {end}");
    for _ in 0..20 {
        rig.send(LoopScale(0, 2.0));
    }
    let (start, end, _) = l(&mut rig).unwrap();
    assert!(end <= 60.0 && end - start > 20.0);
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e9] {
        rig.send(Loop(0, bad));
        rig.send(LoopScale(0, bad));
        rig.send(LoopMove(0, bad * 1e6));
    }
    assert_eq!(l(&mut rig), Some((start, end, true)));
}

#[test]
fn a_place_outside_leaves_the_loop_and_reloop_goes_back() {
    let mut rig = one(&clicks(44_100, 60.0, 120.0, 0.0));
    let on = |rig: &mut Rig| looped(rig).1.unwrap().2;
    rig.send(Seek(0, 10.0));
    rig.send(Loop(0, 4.0));
    rig.send(Jump(0, 1.0));
    assert!(on(&mut rig));
    rig.send(Seek(0, 11.0));
    assert!(on(&mut rig));
    rig.send(Jump(0, 4.0));
    assert!(!on(&mut rig));
    assert!((looped(&mut rig).0 - 13.0).abs() < 1e-9);
    rig.send(Seek(0, 20.7));
    rig.send(LoopOn(0, true));
    assert!(on(&mut rig));
    // The same part of the beat.
    assert!((looped(&mut rig).0 - 10.7).abs() < 1e-9);
    rig.send(Seek(0, 30.0));
    assert!(!on(&mut rig));
    rig.send(LoopOn(0, true));
    rig.send(Cue(0));
    assert!(!on(&mut rig));
    // At the end of the track the loop moves back to where it fits.
    rig.send(Seek(0, 59.6));
    rig.send(Loop(0, 4.0));
    assert_eq!(looped(&mut rig).1, Some((57.5, 59.5, true)));
    rig.send(Play(0));
    rig.run(5.0);
    assert!(rig.shared.playing(), "it goes round before the end");
    rig.load(0, &clicks(44_100, 20.0, 120.0, 0.0));
    assert_eq!(looped(&mut rig).1, None, "another track, no loop");
}

#[test]
fn without_a_grid_a_loop_is_free() {
    let mut rig = one(&track(44_100, 30.0, None, |t| click(t, 120.0, 0.0)));
    rig.send(Loop(0, 4.0));
    assert_eq!(looped(&mut rig).1, None);
    rig.send(Seek(0, 3.21));
    rig.send(LoopIn(0));
    rig.send(Seek(0, 4.33));
    rig.send(LoopOut(0));
    let (start, end, on) = looped(&mut rig).1.unwrap();
    assert!(on && (start - 3.21).abs() < 1e-9 && (end - 4.33).abs() < 1e-9);
}

#[test]
fn a_new_grid_is_followed_softly() {
    // The grid of B is wrong by 30 ms: in sync by the lines, the clicks are apart.
    let a = clicks(44_100, 90.0, 126.0, 0.2);
    let b = track(44_100, 90.0, Some((126.0, 0.23)), |t| click(t, 126.0, 0.2));
    for (deck, first) in [(1, 0.2), (0, 0.23)] {
        let run = |after: bool| {
            alone(|rig| {
                rig.load(0, &a);
                rig.load(1, &b);
                rig.send(Sync(1, true));
                rig.send(Play(0));
                rig.send(Play(1));
                rig.run(3.0);
                rig.send(Grid(deck, Grid::new(126.0, first)));
                let x = rig.run(4.0);
                if after { rig.run(12.0) } else { x }
            })
        };
        let [x, y] = run(true);
        together(&x, &y, 20);
        // On the way there no beat jumps.
        let [_, y] = run(false);
        for gap in gaps(&y) {
            assert!((gap - 60.0 / 126.0).abs() < 0.012, "{gap}");
        }
    }
}

#[test]
fn a_loop_stays_on_the_lines_of_a_new_grid() {
    let mut rig = one(&clicks(44_100, 60.0, 120.0, 0.0));
    let l = |rig: &mut Rig, grid: Option<Grid>| {
        rig.send(Grid(0, grid));
        looped(rig).1.unwrap()
    };
    rig.send(Seek(0, 10.0));
    rig.send(Loop(0, 4.0));
    let near = |(a, b, on): (f64, f64, bool), c: f64, d: f64| {
        assert!(
            on && (a - c).abs() < 1e-9 && (b - d).abs() < 1e-9,
            "{a} {b}"
        );
    };
    near(l(&mut rig, Grid::new(120.0, 0.01)), 10.01, 12.01);
    // Half as many beats are still the same music.
    near(l(&mut rig, Grid::new(60.0, 0.01)), 10.01, 12.01);
    near(l(&mut rig, Grid::new(120.0, 0.01)), 10.01, 12.01);
    let (start, end, _) = l(&mut rig, Grid::new(121.0, 0.01));
    assert!((end - start - 4.0 * 60.0 / 121.0).abs() < 1e-9);
    // Taking the grid away leaves the loop.
    assert_eq!(l(&mut rig, None), (start, end, true));
}

#[test]
fn the_click_is_on_the_grid() {
    let silence = track(44_100, 30.0, Some((120.0, 0.25)), |_| 0.0);
    let mut rig = one(&silence);
    rig.send(Seek(0, 0.0));
    rig.send(Play(0));
    assert_eq!(rms(&rig.run(2.0)), 0.0, "off until asked for");
    rig.send(Click(0, 0.8));
    let found = onsets(&rig.run(6.0));
    assert_eq!(found.len(), 12);
    // This began at 2.0 in the track. The limiter holds the sound back by 128 frames.
    for (i, (t, _)) in found.iter().enumerate() {
        let want = 0.25 + 0.5 * i as f64 + 128.0 / 48_000.0;
        assert!((t - want).abs() < 0.001, "{t} instead of {want}");
    }
    // One click a round in a loop, also with key lock and another tempo.
    rig.send(Tempo(0, 1.05));
    rig.send(Loop(0, 1.0));
    rig.run(0.6);
    let gaps = gaps(&rig.run(8.0));
    assert!(gaps.len() > 14);
    assert!(
        gaps.iter().all(|g| (g - 0.5 / 1.05).abs() < 0.001),
        "{gaps:?}"
    );
    rig.send(Click(0, 0.0));
    rig.run(0.1);
    assert_eq!(rms(&rig.run(1.0)), 0.0);
}
