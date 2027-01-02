//! What the decks do, heard from the rendered samples.

use dj_organizer_player::Command::*;

use crate::common::*;

/// The same run twice, once with only A and once with only B in the output.
pub fn alone(steps: impl Fn(&mut Rig) -> Vec<f32>) -> [Vec<f32>; 2] {
    [0.0, 1.0].map(|side| {
        let mut rig = Rig::new();
        rig.send(Crossfade(side));
        // Below the limiter, so that beat 1 stays louder than the others.
        rig.send(Master(0.25));
        steps(&mut rig)
    })
}

pub fn together(a: &[f32], b: &[f32], beats: usize) {
    let (a, b) = (onsets(a), onsets(b));
    assert!(
        a.len() >= beats && b.len() >= beats,
        "{} {}",
        a.len(),
        b.len()
    );
    let top = |v: &[(f64, f32)]| v.iter().map(|c| c.1).fold(0.0, f32::max);
    let (top_a, top_b) = (top(&a), top(&b));
    let mut worst = 0.0f64;
    for (t, loud) in &a[1..beats] {
        let near = b
            .iter()
            .min_by(|x, y| (x.0 - t).abs().total_cmp(&(y.0 - t).abs()))
            .unwrap();
        worst = worst.max((near.0 - t).abs());
        assert_eq!(*loud > 0.7 * top_a, near.1 > 0.7 * top_b, "bars at {t}");
    }
    assert!(worst < 0.005, "{:.1} ms apart", worst * 1000.0);
}

#[test]
fn synced_clicks_fall_together_for_64_beats() {
    for lock in [true, false] {
        for (bpm_a, bpm_b) in [(128.0, 121.3), (124.0, 131.0), (140.0, 140.0)] {
            let a = clicks(44_100, 60.0, bpm_a, 0.31);
            let b = clicks(48_000, 60.0, bpm_b, 0.77);
            let [x, y] = alone(|rig| {
                rig.load(0, &a);
                rig.load(1, &b);
                rig.send(KeyLock(1, lock));
                rig.send(Play(0));
                rig.run(3.3);
                rig.send(Sync(1, true));
                rig.send(Play(1));
                rig.run(0.2);
                rig.run(66.0 * 60.0 / bpm_a)
            });
            together(&x, &y, 64);
        }
    }
}

#[test]
fn a_synced_deck_follows_tempo_changes_and_seeks() {
    let a = clicks(44_100, 90.0, 126.0, 0.2);
    let b = clicks(44_100, 90.0, 130.0, 0.5);
    let [x, y] = alone(|rig| {
        rig.load(0, &a);
        rig.load(1, &b);
        rig.send(Sync(1, true));
        rig.send(Play(1));
        rig.send(Play(0));
        rig.run(2.0);
        rig.send(Tempo(0, 1.04));
        rig.run(1.0);
        rig.send(Seek(1, 33.3));
        rig.run(1.0);
        rig.send(Jump(1, 4.0));
        rig.send(Seek(0, 20.1));
        rig.run(0.5);
        rig.run(20.0)
    });
    together(&x, &y, 40);
}

#[test]
fn double_and_half_tempo_are_the_same_beat() {
    let a = clicks(44_100, 60.0, 140.0, 0.1);
    let b = track(44_100, 60.0, Some((70.0, 0.4)), |t| click(t, 70.0, 0.4));
    let [x, y] = alone(|rig| {
        rig.load(0, &a);
        rig.load(1, &b);
        rig.send(Play(0));
        rig.send(Sync(1, true));
        rig.send(Play(1));
        rig.run(0.1);
        rig.run(20.0)
    });
    let (a, b) = (onsets(&x), onsets(&y));
    assert!((a.len() as f64 / b.len() as f64 - 2.0).abs() < 0.15);
    for (t, _) in &b[1..b.len() - 1] {
        let near = a.iter().map(|c| (c.0 - t).abs()).fold(9.0, f64::min);
        assert!(near < 0.005, "{near}");
    }
}

#[test]
fn key_lock_keeps_the_pitch_and_the_tempo_moves_it_without() {
    for tempo in [0.94, 1.06] {
        for (lock, want, off) in [(true, 440.0, 3.0), (false, 440.0 * tempo, 1.0)] {
            let mut rig = Rig::new();
            rig.load(0, &sine(44_100, 20.0, 440.0));
            rig.send(Crossfade(0.0));
            rig.send(KeyLock(0, lock));
            rig.send(Tempo(0, tempo));
            rig.send(Play(0));
            rig.run(0.5);
            let x = rig.run(8.0);
            let hz = pitch(&x);
            assert!((hz - want).abs() < off, "{tempo} {lock}: {hz}");
            // As loud everywhere: the pieces fit.
            let level = rms(&x);
            for part in x.chunks(480) {
                assert!((rms(part) / level - 1.0).abs() < 0.1, "{tempo} {lock}");
            }
        }
    }
}

/// Kicks with a long low tail over a bass and noise: each kick once, at its place.
#[test]
fn stretched_kicks_stay_single_and_in_place() {
    let kick = |t: f64| {
        let x = t.rem_euclid(0.5);
        (std::f64::consts::TAU * (50.0 * x + 3.0 * (1.0 - (-x * 60.0).exp()))).sin()
            * (-x * 12.0).exp()
    };
    let song = track(44_100, 40.0, Some((120.0, 0.0)), |t| {
        0.7 * kick(t) + 0.1 * (std::f64::consts::TAU * 82.4 * t).sin()
    });
    for tempo in [1.0, 0.93, 0.97, 1.03, 1.07] {
        let mut rig = Rig::new();
        rig.load(0, &song);
        rig.send(Crossfade(0.0));
        rig.send(Tempo(0, tempo));
        rig.send(Play(0));
        let x = rig.run(20.0);
        // A kick is where the slow level jumps.
        let level: Vec<f64> = x.chunks(48).map(rms).collect();
        let slow: Vec<f64> = level
            .windows(10)
            .map(|w| w.iter().sum::<f64>() / 10.0)
            .collect();
        let top = slow.iter().copied().fold(0.0, f64::max);
        let mut kicks: Vec<f64> = Vec::new();
        for i in 60..slow.len() {
            let before = slow[i - 60..i - 5].iter().copied().fold(1.0, f64::min);
            let at = i as f64 / 1000.0;
            if slow[i] > 0.6 * top
                && before < 0.35 * top
                && kicks.last().is_none_or(|k| at - k > 0.15)
            {
                kicks.push(at);
            }
        }
        let beat = 0.5 / tempo;
        assert!(
            (kicks.len() as f64 - 20.0 / beat).abs() < 3.0,
            "{} kicks",
            kicks.len()
        );
        let off: Vec<f64> = kicks
            .iter()
            .map(|k| (k / beat + 0.5).fract() * beat)
            .collect();
        let spread =
            off.iter().copied().fold(0.0, f64::max) - off.iter().copied().fold(9.0, f64::min);
        assert!(
            spread < 0.004,
            "{tempo}: kicks move by {:.1} ms",
            spread * 1000.0
        );
    }
}

#[test]
fn the_crossfader_ends_are_silent_and_the_middle_is_as_loud() {
    let a = sine(44_100, 30.0, 300.0);
    let nothing = track(44_100, 30.0, None, |_| 0.0);
    let level = |deck: usize, side: f32| {
        let mut rig = Rig::new();
        rig.load(deck, &a);
        rig.load(1 - deck, &nothing);
        rig.send(Crossfade(side));
        rig.send(Play(0));
        rig.send(Play(1));
        rig.run(0.5);
        rms(&rig.run(1.0))
    };
    assert_eq!((level(0, 1.0), level(1, 0.0)), (0.0, 0.0));
    let half = (level(0, 0.5) / level(0, 0.0)).powi(2) + (level(1, 0.5) / level(1, 1.0)).powi(2);
    assert!((half - 1.0).abs() < 0.02, "{half}");
}

#[test]
fn full_scale_on_both_decks_never_clips() {
    let square = track(44_100, 20.0, None, |t| {
        if (t * 97.0).fract() < 0.5 { 1.0 } else { -1.0 }
    });
    let mut rig = Rig::new();
    for d in [0, 1] {
        rig.load(d, &square);
        rig.send(Gain(d, 9.0));
        for band in 0..3 {
            rig.send(Eq(d, band, f32::INFINITY));
            rig.send(Eq(d, band, 2.0));
        }
        rig.send(Play(d));
    }
    rig.send(Master(1.0));
    rig.send(Crossfade(f32::NAN));
    rig.send(Crossfade(0.5));
    rig.send(Tempo(0, f64::NAN));
    rig.send(Seek(0, f64::NAN));
    // `run` checks every sample for its size.
    assert!(rms(&rig.run(3.0)) > 0.5);
}

#[test]
fn pause_seek_cue_load_and_key_lock_do_not_click() {
    let a = sine(44_100, 30.0, 100.0);
    let mut rig = Rig::new();
    rig.load(0, &a);
    rig.send(Crossfade(0.0));
    rig.send(Play(0));
    rig.run(0.3);
    let mut heard = rig.run(0.2);
    let top = heard.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    for step in 0..9 {
        match step {
            0 => rig.send(Pause(0)),
            1 | 5 | 8 => rig.send(Play(0)),
            2 => rig.send(Seek(0, 7.123)),
            3 => rig.send(KeyLock(0, false)),
            4 => rig.send(Cue(0)),
            6 => rig.send(Jump(0, 3.3)),
            _ => rig.load(0, &a),
        }
        heard.extend(rig.run(0.0913));
    }
    let jump = heard
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    // The wave itself moves 1.3% of its height per sample; the fast way up of 2 ms adds 1%.
    assert!(jump < 0.04 * top, "a step of {:.3} of the top", jump / top);
}

#[test]
fn cue_goes_to_the_first_downbeat_and_the_end_stops() {
    let mut rig = Rig::new();
    rig.load(0, &clicks(44_100, 3.0, 120.0, 0.4));
    rig.send(Crossfade(0.0));
    rig.send(Play(0));
    let first = onsets(&rig.run(1.0))[0];
    assert!(first.0 < 0.004, "starts on the beat: {}", first.0);
    rig.send(Cue(0));
    assert!(rms(&rig.run(0.5)[2000..]) == 0.0);
    rig.send(Play(0));
    assert!((onsets(&rig.run(0.9))[1].0 - 0.5).abs() < 0.005);
    rig.run(3.0);
    assert!(!rig.shared.playing());
    assert_eq!(rms(&rig.run(0.2)), 0.0);
    rig.send(Play(0));
    rig.run(0.1);
    assert!(rig.shared.playing(), "play at the end starts over");
}

#[test]
fn the_equaliser_takes_a_band_out() {
    let level = |hz: f64, band: usize| {
        let mut rig = Rig::new();
        rig.load(0, &sine(44_100, 5.0, hz));
        rig.send(Eq(0, band, 0.0));
        rig.send(Play(0));
        rig.run(0.5);
        rms(&rig.run(0.5))
    };
    for (band, hz) in [(0, 50.0), (1, 700.0), (2, 9000.0)] {
        for other in 0..3 {
            let share = level(hz, other) / level(hz, 3);
            assert!(
                if other == band {
                    share < 0.03
                } else {
                    share > 0.95
                },
                "{hz} {other}: {share}"
            );
        }
    }
}
