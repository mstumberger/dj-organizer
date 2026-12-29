//! The player's commands, with a stand-in for the sound card that plays into nothing.

use std::{
    fs,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::SeqCst},
    },
    thread,
    time::{Duration, Instant},
};

use dj_organizer_player::{Seat, Speaker, Stream};
use serde_json::{Value, json};

use crate::tests::{Fixture, wav};

#[derive(Default, Clone)]
pub(crate) struct Mute {
    no_device: Arc<AtomicBool>,
}

struct Turning(Arc<AtomicBool>, Option<thread::JoinHandle<()>>);
impl Stream for Turning {}
impl Drop for Turning {
    fn drop(&mut self) {
        self.0.store(true, SeqCst);
        self.1.take().unwrap().join().unwrap();
    }
}

impl Speaker for Mute {
    fn open(&self, mut seat: Seat) -> Result<Box<dyn Stream>, String> {
        if self.no_device.load(SeqCst) {
            return Err("There is no sound device.".into());
        }
        seat.set_rate(44_100);
        let stop = Arc::new(AtomicBool::new(false));
        let ended = stop.clone();
        let thread = thread::spawn(move || {
            let mut out = vec![0.0; 2 * 2205];
            while !ended.load(SeqCst) {
                seat.render(&mut out);
                thread::sleep(Duration::from_millis(4));
            }
        });
        Ok(Box::new(Turning(stop, Some(thread))))
    }
}

/// Three tracks with a grid; gives their ids in the order of their names.
pub(crate) fn library(f: &Fixture) -> Vec<i64> {
    for (i, bpm) in [126.0, 128.0, 130.0].into_iter().enumerate() {
        wav(&f.path(&format!("music/{i}.wav")), 61, bpm, i as u32);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let rows = f.ok("tracks", json!({"sort": "title"}))["rows"].clone();
    let ids: Vec<i64> = (0..3).map(|i| rows[i]["id"].as_i64().unwrap()).collect();
    for (id, bpm) in ids.iter().zip([126.0, 128.0, 130.0]) {
        f.ok(
            "edit_track",
            json!({"id": id, "bpm": bpm, "first_beat_ms": 0.0}),
        );
    }
    ids
}

#[track_caller]
pub(crate) fn until(f: &Fixture, what: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let start = Instant::now();
    loop {
        let view = f.ok("player", Value::Null);
        if ready(&view) {
            return view;
        }
        assert!(start.elapsed() < Duration::from_secs(20), "{what}: {view}");
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn two_decks_load_play_and_sync() {
    let f = Fixture::new();
    let ids = library(&f);
    assert_eq!(f.ok("deck_info", json!({"deck": 0})), Value::Null);
    f.refused("deck", json!({"deck": 0, "action": "play"}));
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let why = f.refused("deck", json!({"deck": 0, "action": "sync", "value": true}));
    assert!(why.contains("other deck"), "{why}");
    let view = f.ok("deck_load", json!({"deck": 1, "id": ids[2]}));
    let info = f.ok("deck_info", json!({"deck": 1}));
    assert_eq!(info["serial"], view["decks"][1]["serial"]);
    assert_eq!(
        (info["track"]["id"].as_i64(), info["bpm"].as_f64()),
        (Some(ids[2]), Some(130.0))
    );
    assert_eq!(info["wave"].as_array().unwrap().len(), 1200);
    assert!(!info.to_string().contains(".wav/") && info["track"]["path"].is_null());

    f.ok("deck", json!({"deck": 0, "action": "play"}));
    f.ok("deck", json!({"deck": 1, "action": "sync", "value": true}));
    f.ok("deck", json!({"deck": 1, "action": "play"}));
    let view = until(&f, "both play", |v| {
        v["decks"][1]["seconds"].as_f64() > Some(1.0)
    });
    let [a, b] = [0, 1].map(|d| view["decks"][d]["seconds"].as_f64().unwrap());
    let tempo = view["decks"][1]["tempo"].as_f64().unwrap();
    assert!((tempo - 126.0 / 130.0).abs() < 1e-9);
    // The numbers of one callback may be read while the next one writes them.
    let bars = (a * 126.0 - b * 130.0) / 240.0;
    assert!((bars - bars.round()).abs() < 0.08, "{bars}");

    f.ok("deck", json!({"deck": 1, "action": "tempo", "value": 2.5}));
    f.ok("deck", json!({"deck": 1, "action": "low", "value": 0.0}));
    f.ok("mixer", json!({"crossfader": 0.25, "master": 0.5}));
    let view = until(&f, "changes", |v| v["crossfader"].as_f64() == Some(0.25));
    assert!((view["decks"][1]["tempo"].as_f64().unwrap() - 1.025).abs() < 1e-9);
    assert_eq!(view["decks"][1]["eq"], json!([0.0, 1.0, 1.0]));
    // Every name the page uses.
    for (action, value) in [
        ("cue", Value::Null),
        ("pause", Value::Null),
        ("key_lock", json!(false)),
        ("seek", json!(12.5)),
        ("jump", json!(-4)),
        ("gain", json!(1)),
        ("mid", json!(2)),
        ("high", json!(0.5)),
    ] {
        f.ok("deck", json!({"deck": 1, "action": action, "value": value}));
    }
    f.ok("player_stop", Value::Null);
    until(&f, "silence", |v| {
        v["decks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["playing"] == false)
    });
}

#[test]
fn what_cannot_be_played_is_said() {
    let f = Fixture::new();
    f.refused("deck_load", json!({"deck": 0, "id": 1}));
    let ids = library(&f);
    let load = |id: i64| f.refused("deck_load", json!({"deck": 0, "id": id}));
    assert!(load(999).contains("not in the library"));
    f.refused("deck_load", json!({"deck": 2, "id": ids[0]}));
    f.refused("deck_load", json!({"deck": 0, "id": "/etc/passwd"}));
    f.refused("deck", json!({"deck": 0, "action": "explode"}));

    fs::write(f.path("music/0.wav"), b"no longer music").unwrap();
    assert!(load(ids[0]).contains("cannot be played"));
    fs::remove_file(f.path("music/1.wav")).unwrap();
    assert!(load(ids[1]).contains("cannot be opened"));
    f.ok("scan", json!({"folders": [f.path("music")]}));
    assert!(load(ids[1]).contains("last scan"));

    // The same track twice: the copy that is moved aside is refused, the kept one plays.
    fs::copy(f.path("music/2.wav"), f.path("music/copy.wav")).unwrap();
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let plan = f.ok("plan", json!({}));
    f.ok("deck_load", json!({"deck": 1, "id": ids[2]}));
    f.ok("deck", json!({"deck": 1, "action": "play"}));
    until(&f, "sound", |v| v["decks"][1]["playing"] == true);
    f.ok(
        "apply",
        json!({"token": plan["token"], "without_playlists": true}),
    );
    until(&f, "moving files stops the music", |v| {
        v["decks"][1]["playing"] == false
    });
    let answers: Vec<_> = (1..=4)
        .map(|id| f.run("deck_load", json!({"deck": 0, "id": id})))
        .collect();
    let aside = answers
        .iter()
        .filter(|a| a.as_ref().is_err_and(|e| e.contains("moved aside")));
    assert_eq!(aside.count(), 1, "{answers:?}");
}

#[test]
fn without_a_sound_device_only_playing_fails() {
    let f = Fixture::new();
    let ids = library(&f);
    f.mute.no_device.store(true, SeqCst);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let play = f.refused("deck", json!({"deck": 0, "action": "play"}));
    assert!(play.contains("no sound device"), "{play}");
    let mix = f.refused("mix_start", json!({"ids": ids}));
    assert!(mix.contains("no sound device"), "{mix}");
    f.mute.no_device.store(false, SeqCst);
    f.ok("deck", json!({"deck": 0, "action": "play"}));
    until(&f, "sound", |v| v["decks"][0]["playing"] == true);
}

#[test]
fn a_mix_plays_library_tracks_and_gives_way_to_moves() {
    let f = Fixture::new();
    let ids = library(&f);
    f.refused("mix_start", json!({"ids": [ids[0]]}));
    f.refused("mix_step", json!({"by": 1}));
    f.ok("mix_start", json!({"ids": [ids[0], 999, ids[1], ids[2]]}));
    let on = |from: i64| move |v: &Value| v["mix"]["from"] == from && v["mix"]["loading"] == false;
    let view = until(&f, "the first pair", on(0));
    assert_eq!(
        (view["mix"]["to"].as_i64(), view["mix"]["beats"].as_i64()),
        (Some(2), Some(32))
    );
    assert_eq!(view["mix"]["skipped"][0]["place"], 2);
    // Loading, scanning and looking around go on; the decks belong to the mix.
    f.ok("tracks", json!({}));
    f.ok("scan", json!({"folders": [f.path("music")]}));
    assert!(
        f.refused("deck", json!({"deck": 0, "action": "pause"}))
            .contains("Stop the mix")
    );
    f.ok("mix_step", json!({"by": 1}));
    until(&f, "the second pair", on(2));
    {
        let _quiet = f.app.quiet();
        assert!(!f.app.player.mixing());
        assert!(
            f.refused("deck_load", json!({"deck": 0, "id": ids[0]}))
                .contains("being moved")
        );
        assert!(
            f.refused("mix_start", json!({"ids": ids}))
                .contains("being moved")
        );
    }
    f.ok("mix_start", json!({"ids": ids, "whole": true, "from": 1}));
    until(&f, "the last pair", on(1));
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    assert!(!f.app.player.mixing(), "a load ends the mix");
}
