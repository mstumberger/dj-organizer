//! The preview of a set, and the player around the engine with a stand-in for the sound card.

use std::{
    f64::consts::TAU,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

use dj_organizer_player::{
    Alarm, Command, MixPhase, Player, Program, Seat, Speaker, Stream, Track, TrackSource,
    plan::{self, Style},
};

use crate::common::*;

/// Clicks over a tone that tells the tracks apart, and silence at the end.
fn song(seconds: f64, bpm: f64, hz: f64) -> Arc<Track> {
    track(44_100, seconds, Some((bpm, 0.25)), |t| {
        if t > seconds - 3.0 {
            return 0.0;
        }
        0.5 * click(t, bpm, 0.25) + 0.3 * (TAU * hz * t).sin()
    })
}

/// How much of a tone is in there.
fn tone(x: &[f32], hz: f64) -> f64 {
    let (mut c, mut s) = (0.0, 0.0);
    for (i, v) in x.iter().enumerate() {
        let a = TAU * hz * i as f64 / f64::from(RATE);
        c += f64::from(*v) * a.cos();
        s += f64::from(*v) * a.sin();
    }
    c.hypot(s) * 2.0 / x.len() as f64
}

const TONES: [f64; 3] = [600.0, 800.0, 1000.0];

#[test]
fn a_set_of_three_plays_without_a_gap() {
    let songs = [
        song(60.0, 126.0, TONES[0]),
        song(70.0, 128.0, TONES[1]),
        song(60.0, 131.0, TONES[2]),
    ];
    let items: Vec<plan::Item> = songs.iter().map(|t| (&**t).into()).collect();
    for whole in [true, false] {
        let plans = plan::plan(&items, whole, &Style::default());
        let mut rig = Rig::new();
        for (i, p) in plans.iter().enumerate() {
            let mut transition = p.transition;
            if i == 0 && whole {
                transition.start = Some(20.0);
            }
            let outgoing = (i == 0).then(|| rig.loaded(&songs[0]));
            let incoming = rig.loaded(&songs[i + 1]);
            rig.send(Command::Mix(Program {
                serial: i as u64 + 1,
                transition,
                outgoing,
                incoming,
                after: None,
            }));
            if i == 0 {
                rig.run(0.01);
            }
        }
        rig.send(Command::MixEnd);
        let mut x = Vec::new();
        while rig.shared.mix_phase() != MixPhase::Off || rig.shared.playing() {
            x.extend(rig.run(0.25));
            assert!(x.len() < 200 * RATE as usize, "it never ends");
        }
        let end = x.iter().rposition(|v| v.abs() > 0.02).unwrap();
        let quietest = x[..end]
            .as_chunks::<960>()
            .0
            .iter()
            .map(|part| rms(part))
            .fold(9.0, f64::min);
        assert!(quietest > 0.05, "{whole}: a gap ({quietest})");
        // The order: every tone is loudest once, one after the other.
        let mut order: Vec<usize> = x[..end]
            .as_chunks::<4800>()
            .0
            .iter()
            .filter_map(|part| {
                let t = TONES.map(|hz| tone(part, hz));
                (0..3).find(|i| (0..3).all(|j| i == &j || t[*i] > 3.0 * t[j]))
            })
            .collect();
        order.dedup();
        assert_eq!(order, [0, 1, 2], "{whole}");
        // The clicks go on through both mixes in time.
        let beats: Vec<f64> = onsets(&x[..end]).iter().map(|c| c.0).collect();
        assert!(beats.len() > 60);
    }
}

#[test]
fn a_mix_is_on_the_beat_swaps_the_bass_and_comes_back_to_its_tempo() {
    let bass = |bpm: f64, hz: f64| {
        track(44_100, 60.0, Some((bpm, 0.25)), move |t| {
            0.6 * click(t, bpm, 0.25) + 0.03 * (TAU * hz * t).sin()
        })
    };
    let (a, b) = (bass(126.0, 50.0), bass(129.0, 80.0));
    let p = plan::pair(&(&*a).into(), &(&*b).into(), 0.0, false, &Style::default()).transition;
    let mut rig = Rig::new();
    let (outgoing, incoming) = (Some(rig.loaded(&a)), rig.loaded(&b));
    rig.send(Command::Mix(Program {
        serial: 1,
        transition: p,
        outgoing,
        incoming,
        after: None,
    }));
    rig.send(Command::MixEnd);
    let lead = p.out_at - p.start.unwrap();
    let x = rig.run(lead + p.length + p.tail - 0.1);
    let at = |s: f64| (s * f64::from(RATE)) as usize;
    let part = |from: f64, to: f64| &x[at(lead + from * p.length)..at(lead + to * p.length)];
    // Before the middle only the first bass, after it only the second.
    let (one, two) = (part(0.25, 0.45), part(0.55, 0.75));
    assert!(tone(one, 50.0) > 10.0 * tone(one, 80.0));
    assert!(tone(two, 80.0) > 10.0 * tone(two, 50.0));
    // During the overlap all clicks lie on the outgoing track's grid.
    let beat = 60.0 / 126.0;
    for (t, _) in onsets(part(0.0, 1.0)) {
        let off = (t / beat).fract() * beat;
        assert!(off.min(beat - off) < 0.006, "{off}");
    }
    // The last beats are at the new track's own tempo.
    let tail = onsets(&x[at(lead + p.length + p.glide * 0.8)..]);
    let own = 60.0 / 129.0;
    for w in tail.windows(2) {
        assert!((w[1].0 - w[0].0 - own).abs() < 0.004);
    }
}

/// The overlap of a mix of `a` into `b` and nothing else, with its plan.
fn overlap(a: &Arc<Track>, b: &Arc<Track>, style: &Style) -> (Vec<f32>, plan::Transition) {
    let p = plan::pair(&(&**a).into(), &(&**b).into(), 0.0, false, style);
    assert_eq!(p.note, None);
    let t = p.transition;
    let mut rig = Rig::new();
    let (outgoing, incoming) = (Some(rig.loaded(a)), rig.loaded(b));
    rig.send(Command::Mix(Program {
        serial: 1,
        transition: t,
        outgoing,
        incoming,
        after: None,
    }));
    rig.run(t.out_at - t.start.unwrap());
    (rig.run(t.length), t)
}

fn style(beats: u32, hold: f64, bass_swap: bool) -> Style {
    Style {
        beats,
        hold,
        bass_swap,
        ..Style::default()
    }
}

#[test]
fn the_crossfader_rests_where_it_should_and_never_steps() {
    let quiet = |hz: f64| {
        track(44_100, 60.0, Some((128.0, 0.0)), move |t| {
            0.05 * (TAU * hz * t).sin()
        })
    };
    let (a, b) = (quiet(600.0), quiet(1000.0));
    for (hold, places) in [
        (0.0, [0.0, 0.25, 0.5, 0.75, 1.0]),
        // 8 beats there, 16 of rest, 8 on.
        (0.5, [0.0, 0.5, 0.5, 0.5, 1.0]),
        (0.75, [0.0, 0.5, 0.5, 0.5, 1.0]),
    ] {
        let (x, t) = overlap(&a, &b, &style(32, hold, true));
        // 20 ms around a place, one after the other because the ends have only one side.
        let part = |share: f64| {
            let n = 960;
            let at = (share * x.len() as f64) as usize;
            &x[at.saturating_sub(n / 2).min(x.len() - n)..][..n]
        };
        let full = tone(part(0.0), 600.0);
        for (share, place) in [0.0, 0.25, 0.5, 0.75, 1.0].into_iter().zip(places) {
            assert_eq!(t.crossfader(share), place);
            let side = place * std::f64::consts::FRAC_PI_2;
            let got = [600.0, 1000.0].map(|hz| tone(part(share), hz) / full);
            let want = [side.cos(), side.sin()];
            for i in 0..2 {
                assert!(
                    (got[i] - want[i]).abs() < 0.03,
                    "{hold} at {share}: {got:?} instead of {want:?}"
                );
            }
        }
        // From one 10 ms to the next no tone changes by more than the slow move.
        for hz in [600.0, 1000.0] {
            let levels: Vec<f64> = x
                .as_chunks::<480>()
                .0
                .iter()
                .map(|p| tone(p, hz) / full)
                .collect();
            for w in levels.windows(2) {
                assert!((w[1] - w[0]).abs() < 0.03, "{hold} {hz}: {w:?}");
            }
        }
    }
}

#[test]
fn the_beats_stay_together_for_128_beats() {
    let mut worst = 0.0f64;
    let a = clicks(44_100, 150.0, 126.0, 0.25);
    let b = clicks(48_000, 150.0, 129.3, 0.4);
    let (x, _) = overlap(&a, &b, &style(128, 0.75, false));
    let beat = 60.0 / 126.0;
    let found = onsets(&x);
    // Two clicks more than 125 ms apart would both be counted.
    assert!((126..=129).contains(&found.len()), "{}", found.len());
    for (t, _) in found {
        let off = (t / beat).fract() * beat;
        worst = worst.max(off.min(beat - off));
    }
    assert!(worst < 0.006, "{worst}");
}

#[test]
fn the_bass_changes_over_within_a_beat_in_the_middle_or_not_at_all() {
    let bass = |hz: f64| {
        track(44_100, 60.0, Some((128.0, 0.0)), move |t| {
            0.05 * (TAU * hz * t).sin()
        })
    };
    let (a, b) = (bass(50.0), bass(80.0));
    let beat = 60.0 / 128.0;
    for swap in [true, false] {
        let (x, _) = overlap(&a, &b, &style(32, 0.5, swap));
        let at = |beats: f64| {
            let from = (beats * beat * f64::from(RATE)) as usize;
            // 100 ms: whole waves of both.
            [50.0, 80.0].map(|hz| tone(&x[from..from + 4800], hz))
        };
        let full = at(0.0)[0];
        // In the rest both would be at 0.71 of the full level.
        let [one, two] = [at(14.0), at(17.0)].map(|v| v.map(|v| v / full));
        if swap {
            assert!(one[0] > 0.65 && one[1] < 0.06, "{one:?}");
            assert!(two[1] > 0.65 && two[0] < 0.06, "{two:?}");
            for i in 32..96 {
                let [p, q] = at(f64::from(i) / 4.0).map(|v| v / full);
                assert!(p.min(q) < 0.5, "both at beat {}", f64::from(i) / 4.0);
            }
        } else {
            assert!(one.iter().chain(&two).all(|v| (v - 0.71).abs() < 0.06));
        }
    }
}

#[test]
fn two_loud_tracks_do_not_make_the_limiter_pump_in_the_middle() {
    // As loud as club music gets: a clipped kick and bass line with a bright top, on the beat of the other.
    let loud = |hz: f64| {
        track(44_100, 60.0, Some((140.0, 0.0)), move |t| {
            let x = (t * 140.0 / 60.0).fract();
            let kick = (TAU * 52.0 * t).sin() * (-x * 4.0).exp();
            (3.0 * kick + 1.2 * (TAU * hz * t).sin() + 0.5 * (TAU * 5010.0 * t).sin())
                .clamp(-0.98, 0.98)
        })
    };
    let (a, b) = (loud(82.0), loud(98.0));
    for swap in [true, false] {
        let (x, _) = overlap(&a, &b, &style(32, 0.5, swap));
        let rest = &x[x.len() / 4..x.len() * 3 / 4];
        let top = rest.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        assert!(top < 0.97, "{swap}: the limiter works at {top}");
        // About as loud as before the mix. With the bass swap one bass plays alone, at the 0.71 that
        // the crossfader gives each side in the middle: 3 dB less, for music that is mostly bass.
        let before = rms(&x[..x.len() / 32]);
        let ratio = 20.0 * (rms(rest) / before).log10();
        let least = if swap { -3.3 } else { -2.0 };
        assert!((least..2.5).contains(&ratio), "{swap}: {ratio:.1} dB");
    }
}

#[test]
fn a_new_style_counts_from_the_next_transition_and_again_plays_this_one() {
    let songs = [500.0, 600.0, 700.0].map(|hz| Some(song(90.0, 128.0, hz)));
    let player = Arc::new(Player::new(Box::new(Fake::default())));
    assert!(player.set_style(style(16, 0.5, true)));
    assert!(!player.set_style(style(17, 0.5, true)));
    assert_eq!(player.style().beats, 16);
    player
        .start_mix(Box::new(Songs(songs.into())), 0, false)
        .unwrap();
    let mix = |from: usize| {
        let mut found = None;
        until("a transition", || {
            found = player.view().mix.filter(|m| m.from == from && !m.loading);
            found.is_some()
        });
        found.unwrap()
    };
    assert_eq!(mix(0).beats, 16);
    // The next one is already planned; it is planned again.
    player.set_style(style(64, 0.5, true));
    assert_eq!(mix(0).beats, 16);
    player.step_mix(0).unwrap();
    until("this one again", || {
        player
            .view()
            .mix
            .is_some_and(|m| m.from == 0 && m.beats == 64)
    });
    player.set_style(style(8, 0.5, true));
    let next = mix(1);
    assert_eq!(next.beats, 8);
    assert!((next.seconds - 8.0 * 60.0 / 128.0).abs() < 1e-9);
    player.stop();
}

/// Runs the engine about ten times faster than real, into nothing.
#[derive(Default, Clone)]
struct Fake {
    refuse: Arc<AtomicBool>,
    alarm: Arc<Mutex<Option<Alarm>>>,
    peak: Arc<Mutex<f32>>,
}

struct Turning(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);
impl Stream for Turning {}
impl Drop for Turning {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
        self.1.take().unwrap().join().unwrap();
    }
}

impl Speaker for Fake {
    fn open(&self, mut seat: Seat) -> Result<Box<dyn Stream>, String> {
        if self.refuse.load(SeqCst) {
            return Err("There is no sound device.".into());
        }
        seat.set_rate(44_100);
        *self.alarm.lock().unwrap() = Some(seat.alarm());
        let stop = Arc::new(AtomicBool::new(false));
        let (ended, peak) = (stop.clone(), self.peak.clone());
        let thread = thread::spawn(move || {
            let mut out = vec![0.0; 2 * 4410];
            while !ended.load(SeqCst) {
                seat.render(&mut out);
                let top = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
                *peak.lock().unwrap() = top;
                thread::sleep(Duration::from_millis(4));
            }
        });
        Ok(Box::new(Turning(stop, Some(thread))))
    }
}

struct Songs(Vec<Option<Arc<Track>>>);
impl TrackSource for Songs {
    fn count(&self) -> usize {
        self.0.len()
    }
    fn load(&mut self, i: usize, _: &AtomicBool) -> Result<Arc<Track>, String> {
        self.0[i].clone().ok_or("cannot be read".into())
    }
}

#[track_caller]
fn until(what: &str, mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "waited for {what}"
        );
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_mix_leaves_out_broken_files_and_steps_and_ends() {
    let s = |hz| Some(song(40.0, 128.0, hz));
    let player = Arc::new(Player::new(Box::new(Fake::default())));
    let songs = || Box::new(Songs(vec![s(500.0), None, s(600.0), s(700.0), s(800.0)]));
    let at = |p: &Player| p.view().mix.map(|m| (m.from, m.to, m.loading));
    player.start_mix(songs(), 0, false).unwrap();
    until("the first pair", || at(&player) == Some((0, 2, false)));
    assert_eq!(
        player.view().mix.unwrap().skipped,
        [(1, "cannot be read".to_owned())]
    );
    assert!(
        player
            .send(Command::Play(0))
            .unwrap_err()
            .contains("Stop the mix")
    );
    player.step_mix(1).unwrap();
    until("the next pair", || at(&player) == Some((2, 3, false)));
    player.step_mix(1).unwrap();
    until("the last pair", || at(&player) == Some((3, 4, false)));
    player.step_mix(-1).unwrap();
    until("the pair before", || at(&player) == Some((2, 3, false)));
    until("the last pair by itself", || {
        at(&player) == Some((3, 4, false))
    });
    until("the end", || !player.mixing());
    until("silence", || !player.view().decks.iter().any(|d| d.playing));
    assert!(player.step_mix(1).is_err());

    player.start_mix(songs(), 2, true).unwrap();
    until("the third track", || at(&player) == Some((2, 3, false)));
    let start = Instant::now();
    player.stop();
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(!player.mixing());
    assert!(
        player
            .start_mix(Box::new(Songs(vec![s(500.0)])), 0, false)
            .is_err()
    );
    player
        .start_mix(Box::new(Songs(vec![None, None])), 0, false)
        .unwrap();
    until("the reason", || {
        player
            .view()
            .mix
            .is_some_and(|m| !m.running && m.note.is_some())
    });
}

#[test]
fn a_missing_or_lost_device_is_said_and_the_decks_stay() {
    let fake = Fake::default();
    let player = Arc::new(Player::new(Box::new(fake.clone())));
    let t = song(40.0, 128.0, 500.0);
    fake.refuse.store(true, SeqCst);
    let serial = player.load(0, &t).unwrap();
    assert!(
        player
            .send(Command::Play(0))
            .unwrap_err()
            .contains("no sound device")
    );
    assert!(!player.view().decks[0].playing);
    assert!(
        player
            .start_mix(
                Box::new(Songs(vec![Some(t.clone()), Some(t.clone())])),
                0,
                false
            )
            .is_err()
    );
    fake.refuse.store(false, SeqCst);
    player.send(Command::Play(0)).unwrap();
    until("sound", || *fake.peak.lock().unwrap() > 0.1);

    fake.alarm
        .lock()
        .unwrap()
        .take()
        .unwrap()
        .raise("The device is gone.".into());
    let view = player.view();
    assert_eq!(view.problem.as_deref(), Some("The device is gone."));
    assert!(!view.decks[0].playing);
    assert_eq!(view.decks[0].serial, serial);
    let stayed = view.decks[0].seconds;
    assert!(stayed > 0.3);
    assert_eq!(player.view().problem, None);
    player.send(Command::Play(0)).unwrap();
    until("sound again", || {
        player.view().decks[0].seconds > stayed + 0.5
    });
    player.clear();
    until("empty decks", || player.view().decks[0].serial == 0);
    until("free memory", || {
        player.view();
        Arc::strong_count(&t) == 1
    });
}

#[test]
fn the_crossfader_goes_back_to_the_middle_when_a_preview_is_over_and_silent() {
    let player = Arc::new(Player::new(Box::new(Fake::default())));
    let songs = || {
        let s = |hz| Some(song(40.0, 128.0, hz));
        Box::new(Songs(vec![s(500.0), s(600.0)]))
    };
    let place = || player.levels().0;
    let playing = || player.view().decks.iter().any(|d| d.playing);
    // By hand it stays where it is.
    player.load(0, &song(40.0, 128.0, 500.0)).unwrap();
    player.send(Command::Crossfade(0.0)).unwrap();
    player.send(Command::Play(0)).unwrap();
    player.stop();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(place(), 0.0);

    // The end around a transition, then the end of a track that plays on after the last transition.
    for whole in [false, true] {
        player.start_mix(songs(), 0, whole).unwrap();
        until("the other side", || place() == 1.0);
        until("the end", || !player.mixing());
        let mut seen = 0;
        loop {
            // Read before asking whether something plays, so that the answer is true for it too.
            let at = place();
            if !playing() {
                break;
            }
            assert_eq!(at, 1.0, "it moved while a deck played");
            seen += 1;
        }
        assert!(!whole || seen > 0, "the last track plays on");
        until("the middle", || place() == 0.5);
    }

    // Stopped in the middle of it.
    player.start_mix(songs(), 0, true).unwrap();
    until("the first track", || place() == 0.0 && playing());
    player.stop();
    until("the middle again", || place() == 0.5);

    // What the user does after a preview counts.
    player.start_mix(songs(), 0, true).unwrap();
    until("the last track alone", || !player.mixing());
    player.send(Command::Crossfade(0.9)).unwrap();
    player.send(Command::Pause(1)).unwrap();
    thread::sleep(Duration::from_millis(100));
    assert_eq!(place(), 0.9);
}

#[test]
fn a_mix_takes_over_the_track_that_plays_and_leaves_without_stopping_it() {
    let s = |hz| Some(song(60.0, 128.0, hz));
    let songs = || Box::new(Songs(vec![s(500.0), s(600.0), s(700.0)]));
    let player = Arc::new(Player::new(Box::new(Fake::default())));
    player.load(1, &s(500.0).unwrap()).unwrap();
    player.send(Command::Seek(1, 5.0)).unwrap();
    player.send(Command::Tempo(1, 1.03)).unwrap();
    player.send(Command::Play(1)).unwrap();
    let serial = player.view().decks[1].serial;
    player.take_over(songs(), 0, 1).unwrap();
    let ready = |p: &Player| p.view().mix.is_some_and(|m| m.running && !m.loading);
    until("the first pair", || {
        ready(&player) && player.view().decks[0].serial != 0
    });
    let v = player.view();
    assert_eq!(v.decks[1].serial, serial, "the same track plays on");
    assert!(v.decks[1].playing && v.decks[1].seconds >= 5.0);

    player.leave_mix();
    let v = player.view();
    assert!(v.mix.is_none() && v.decks[1].playing);
    let tempo = v.decks[1].tempo;
    thread::sleep(Duration::from_millis(50));
    let v = player.view();
    assert_eq!(v.decks[1].tempo, tempo, "nothing moves by itself");
    player.send(Command::Crossfade(0.4)).unwrap();
    // Another track on the free deck does not stop the one that plays.
    player.take_over(songs(), 0, 1).unwrap();
    player.load(0, &s(800.0).unwrap()).unwrap();
    assert!(!player.mixing() && player.view().decks[1].playing);
    assert!(
        player.take_over(songs(), 2, 1).is_err(),
        "nothing comes after the last"
    );
    player.stop();
}

#[test]
fn the_curve_of_the_crossfader_keeps_both_decks_up() {
    let (a, b) = (sine(RATE, 5.0, 500.0), sine(RATE, 5.0, 900.0));
    let levels = |curve: f32, x: f32| {
        let mut rig = Rig::new();
        for (d, t) in [&a, &b].into_iter().enumerate() {
            let l = rig.loaded(t);
            rig.send(Command::Load(d, l));
            rig.send(Command::Gain(d, 0.3));
            rig.send(Command::Play(d));
        }
        rig.send(Command::Curve(curve));
        rig.send(Command::Crossfade(x));
        rig.run(0.5);
        let out = rig.run(1.0);
        [tone(&out, 500.0), tone(&out, 900.0)]
    };
    let ([a, none], [_, b]) = (levels(0.0, 0.0), levels(0.0, 1.0));
    assert!(none < a * 0.001);
    let near = |v: [f64; 2], share: f64| {
        let [x, y] = [v[0] / a, v[1] / b];
        assert!(
            (x - share).abs() < 0.02 && (y - share).abs() < 0.02,
            "{x} {y}"
        );
    };
    near(levels(0.0, 0.5), 0.707);
    near(levels(0.5, 0.5), 1.0);
    near(levels(0.95, 0.9), 1.0);
    for curve in [0.5, 0.95] {
        assert!(levels(curve, 1.0)[0] < a * 0.001, "silent at the end");
    }
}
