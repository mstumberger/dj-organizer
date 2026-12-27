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
    Alarm, Command, MixPhase, Player, Program, Seat, Speaker, Stream, Track, TrackSource, plan,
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
        let plans = plan::plan(&items, whole);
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
    let p = plan::pair(&(&*a).into(), &(&*b).into(), 0.0, false).transition;
    let mut rig = Rig::new();
    let (outgoing, incoming) = (Some(rig.loaded(&a)), rig.loaded(&b));
    rig.send(Command::Mix(Program {
        serial: 1,
        transition: p,
        outgoing,
        incoming,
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
