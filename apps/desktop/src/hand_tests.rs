//! Controllers, corrected grids and the choices of the mixer, with stand-ins for the sound card and MIDI.

use std::{
    collections::HashMap,
    fs,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use dj_organizer_midi::{Connection, PortInfo, Ports, Sink};
use dj_organizer_player::Grid;
use serde_json::{Value, json};

use crate::{
    App, Stop,
    deck_tests::{Mute, library, until},
    grids::Grids,
    tests::Fixture,
};

/// Two controllers that are played by the test.
#[derive(Default, Clone)]
struct Fake(Arc<Mutex<HashMap<String, Sink>>>);
struct Plug;
impl Connection for Plug {}
impl Ports for Fake {
    fn list(&self) -> Vec<PortInfo> {
        ["Knobs", "Pads"]
            .map(|n| PortInfo {
                id: n.into(),
                name: n.into(),
            })
            .into()
    }
    fn open(&self, port: &PortInfo, sink: Sink) -> Result<Box<dyn Connection>, String> {
        self.0.lock().unwrap().insert(port.id.clone(), sink);
        Ok(Box::new(Plug))
    }
}

impl Fake {
    fn say(&self, port: &str, bytes: &[u8]) {
        (self.0.lock().unwrap().get_mut(port).unwrap())(bytes);
    }
}

fn with_midi() -> (Fixture, Fake) {
    let mut f = Fixture::new();
    let fake = Fake::default();
    let app = f.app;
    f.app = app.with_midi(Box::new(fake.clone()));
    f.app.tick(true);
    (f, fake)
}

fn learn(f: &Fixture, target: &str) {
    let view = f.ok("midi_learn", json!({"target": target}));
    assert_eq!(view["midi"]["learning"]["target"], target);
}

fn deck(f: &Fixture, action: &str, value: Value) {
    f.ok("deck", json!({"deck": 0, "action": action, "value": value}));
}

/// What the library has for a track: BPM, first beat, whether set by hand, and the review note.
fn row(f: &Fixture, id: i64) -> (Option<f64>, Option<f64>, bool, Option<String>) {
    let conn = f.app.read().unwrap().unwrap();
    conn.query_row(
        "SELECT bpm, first_beat_ms, grid_manual, review_reason FROM analysis WHERE file_id = ?1",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )
    .unwrap()
}

#[test]
fn a_controller_is_learned_and_moves_the_mixer() {
    let (f, midi) = with_midi();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    learn(&f, "a.low");
    for v in 90..=101 {
        midi.say("Knobs", &[0xb2, 21, v]);
    }
    let view = f.ok("player", Value::Null);
    assert_eq!(view["midi"]["learning"], Value::Null);
    assert_eq!(view["decks"][0]["eq"][0], 1.0, "learning moves nothing");
    let all = f.ok("midi", Value::Null);
    assert_eq!(all["ports"][0]["name"], "Knobs");
    assert_eq!(all["ports"][0]["active"], true);
    let b = &all["bindings"][0];
    assert_eq!(
        (&b["target"], &b["how"], &b["number"], &b["channel"]),
        (&json!("a.low"), &json!("absolute"), &json!(21), &json!(2))
    );

    let low = |f: &Fixture| f.app.player.decks()[0].eq[0];
    // The knob takes hold when it passes the middle, where the value is.
    midi.say("Knobs", &[0xb2, 21, 100]);
    midi.say("Knobs", &[0xb2, 21, 80]);
    assert_eq!(low(&f), 1.0);
    midi.say("Knobs", &[0xb2, 21, 60]);
    assert!((low(&f) - 60.0 / 64.0).abs() < 1e-6);
    midi.say("Knobs", &[0xb2, 21, 0]);
    assert_eq!(low(&f), 0.0);
    // The same knob on another channel or controller is another one.
    midi.say("Knobs", &[0xb1, 21, 50]);
    midi.say("Pads", &[0xb2, 21, 50]);
    assert_eq!(low(&f), 0.0);

    learn(&f, "a.play");
    midi.say("Pads", &[0x90, 36, 100]);
    midi.say("Pads", &[0x80, 36, 0]);
    let playing = |on: bool| {
        until(&f, "the pad", |v| v["decks"][0]["playing"] == on);
    };
    midi.say("Pads", &[0x90, 36, 100]);
    playing(true);
    midi.say("Pads", &[0x90, 36, 0]);
    thread::sleep(Duration::from_millis(30));
    playing(true);
    // While the sound runs a message is through in a moment, it does not wait for the callback.
    let start = Instant::now();
    for v in 0..100 {
        midi.say("Knobs", &[0xb2, 21, v]);
    }
    let each = start.elapsed() / 100;
    assert!(each < Duration::from_millis(5), "{each:?}");
    until(&f, "the last value", |v| {
        v["decks"][0]["eq"][0].as_f64() > Some(1.5)
    });
    midi.say("Pads", &[0x90, 36, 100]);
    playing(false);

    // Held: on while the pad is down.
    f.ok("midi_change", json!({"target": "a.play", "how": "hold"}));
    midi.say("Pads", &[0x90, 36, 100]);
    playing(true);
    midi.say("Pads", &[0x80, 36, 0]);
    playing(false);
    f.refused(
        "midi_change",
        json!({"target": "a.play", "how": "absolute"}),
    );
    f.refused("midi_change", json!({"target": "a.low", "how": "press"}));
    f.refused("midi_change", json!({"target": "a.mid", "how": "twos"}));

    // Without pickup the value jumps to the knob.
    f.ok("midi_change", json!({"pickup": false}));
    deck(&f, "low", json!(1.0));
    thread::sleep(Duration::from_millis(350));
    midi.say("Knobs", &[0xb2, 21, 0]);
    until(&f, "the jump", |v| v["decks"][0]["eq"][0] == 0.0);

    // Load asks the page, which knows what is selected.
    learn(&f, "b.load");
    midi.say("Pads", &[0x99, 40, 1]);
    midi.say("Pads", &[0x99, 40, 0]);
    midi.say("Pads", &[0x99, 40, 1]);
    assert_eq!(f.ok("player", Value::Null)["midi"]["loads"], json!([0, 1]));
    // Any noise is taken.
    let noise: Vec<u8> = (0..60_000u32).map(|i| (i * i / 7) as u8).collect();
    noise.chunks(11).for_each(|c| midi.say("Pads", c));
    f.ok("player", Value::Null);
}

#[test]
fn what_is_unclear_is_asked_and_bindings_stay() {
    let (f, midi) = with_midi();
    f.refused("midi_learn", json!({"target": "a.explode"}));
    f.refused("midi_answer", json!({"how": "twos"}));
    learn(&f, "crossfader");
    f.ok("midi_learn", json!({"target": null}));
    midi.say("Knobs", &[0xb0, 7, 1]);
    assert_eq!(f.ok("midi", Value::Null)["bindings"], json!([]));

    learn(&f, "crossfader");
    for v in [1, 2, 3] {
        midi.say("Knobs", &[0xb0, 7, v]);
    }
    thread::sleep(Duration::from_millis(550));
    f.app.tick(false);
    let view = f.ok("player", Value::Null);
    assert_eq!(view["midi"]["learning"]["unclear"], true);
    f.ok("midi_answer", json!({"how": "twos"}));
    let side = || f.app.player.levels().0;
    midi.say("Knobs", &[0xb0, 7, 2]);
    assert!((side() - 0.52).abs() < 1e-6);
    // Each step counts, however fast they come.
    midi.say("Knobs", &[0xb0, 7, 127, 7, 127, 7, 127]);
    assert!((side() - 0.49).abs() < 1e-6);

    // Another start has the same bindings.
    let file = f.path("midi.json");
    let again = || {
        App::new(
            f.path("config.json"),
            Box::new(crate::System),
            Box::new(Mute::default()),
        )
    };
    let all = |app: &App| app.dispatch("midi", Value::Null, &mut |_| {}).unwrap();
    assert_eq!(all(&again())["bindings"], all(&f.app)["bindings"]);
    fs::write(&file, "{ broken").unwrap();
    let app = again();
    assert_eq!(all(&app)["bindings"], json!([]));
    let said = app.dispatch("player", Value::Null, &mut |_| {}).unwrap();
    assert!(said["problem"].as_str().unwrap().contains("damaged"));
    assert_eq!(fs::read(f.path("midi.json.bad")).unwrap(), b"{ broken");
    f.ok("midi_forget", json!({"target": "crossfader"}));
    midi.say("Knobs", &[0xb0, 7, 2]);
    assert!((side() - 0.49).abs() < 1e-6);
    f.ok("midi_forget", json!({"target": null}));
}

#[test]
fn a_corrected_grid_reaches_the_library_and_can_be_taken_back() {
    let f = Fixture::new();
    let ids = library(&f);
    let id = ids[0];
    let before = row(&f, id);
    f.refused(
        "deck",
        json!({"deck": 0, "action": "grid_shift", "value": 10}),
    );
    f.ok("deck_load", json!({"deck": 0, "id": id}));
    f.ok("deck_load", json!({"deck": 1, "id": id}));
    let view = |d: usize| f.ok("player", Value::Null)["decks"][d].clone();
    let serial = view(0)["serial"].clone();
    deck(&f, "grid_shift", json!(10.0));
    deck(&f, "grid_shift", json!(1.0));
    // Heard at once, on both decks, without a new load.
    for d in [0, 1] {
        assert!((view(d)["first_beat"].as_f64().unwrap() - 0.011).abs() < 1e-9);
        assert_eq!(
            (&view(d)["grid_changed"], &view(d)["grid_saved"]),
            (&json!(true), &json!(false))
        );
    }
    assert_eq!(view(0)["serial"], serial);
    // Not before it has rested, and not while a job has the library.
    f.app.tick(false);
    assert_eq!(row(&f, id), before);
    {
        let _job = f.app.job("Something long", Stop::No).unwrap();
        thread::sleep(Duration::from_millis(1050));
        f.app.tick(false);
        assert_eq!(
            (row(&f, id), &view(0)["grid_saved"]),
            (before.clone(), &json!(false))
        );
    }
    f.app.tick(false);
    let saved = row(&f, id);
    assert!((saved.1.unwrap() - 11.0).abs() < 1e-6 && saved.2);
    assert_eq!(view(0)["grid_saved"], true);

    // Another tempo keeps the beat at the play position.
    deck(&f, "seek", json!(30.0));
    let beats =
        |v: &Value| (30.0 - v["first_beat"].as_f64().unwrap()) * v["bpm"].as_f64().unwrap() / 60.0;
    let old = beats(&view(0));
    deck(&f, "grid_bpm", json!(0.1));
    let new = beats(&view(0));
    assert!((view(0)["bpm"].as_f64().unwrap() - 126.1).abs() < 1e-9);
    assert!(((new - old) / 4.0 - ((new - old) / 4.0).round()).abs() < 1e-6);
    deck(&f, "grid_here", Value::Null);
    let bars = beats(&view(0)) / 4.0;
    assert!((bars - bars.round()).abs() < 1e-6);
    deck(&f, "grid_double", Value::Null);
    deck(&f, "grid_halve", Value::Null);
    f.refused(
        "deck",
        json!({"deck": 0, "action": "grid_bpm", "value": 1000}),
    );
    // Loading takes the change along, also before the library has it.
    let changed = view(0)["bpm"].clone();
    {
        let _job = f.app.job("Something long", Stop::No).unwrap();
        f.ok("deck_load", json!({"deck": 0, "id": id}));
        assert_eq!((row(&f, id), &view(0)["bpm"]), (saved.clone(), &changed));
    }
    f.ok("deck_load", json!({"deck": 0, "id": id}));
    assert_eq!(row(&f, id).0, changed.as_f64());

    // Undo brings back the whole row, also that it was not set by hand.
    let conn = f.app.session().unwrap();
    conn.lib
        .conn()
        .execute(
            "UPDATE analysis SET grid_manual = 0, review_reason = 'grid: weak' WHERE file_id = ?1",
            [ids[1]],
        )
        .unwrap();
    drop(conn);
    let first = row(&f, ids[1]);
    f.ok("deck_load", json!({"deck": 0, "id": ids[1]}));
    for shift in [5.0, 7.0] {
        deck(&f, "grid_shift", json!(shift));
        f.app.save_grids(true);
    }
    assert_ne!(row(&f, ids[1]), first);
    deck(&f, "grid_undo", Value::Null);
    assert_eq!(view(0)["first_beat"], 0.0);
    f.app.save_grids(true);
    assert_eq!(row(&f, ids[1]), first);
    assert_eq!(view(0)["grid_changed"], false);
}

#[test]
fn a_grid_is_tapped_in() {
    let f = Fixture::new();
    let ids = library(&f);
    let conn = f.app.session().unwrap();
    conn.lib
        .conn()
        .execute("DELETE FROM analysis WHERE file_id = ?1", [ids[0]])
        .unwrap();
    drop(conn);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let why = f.refused("deck", json!({"deck": 0, "action": "loop", "value": 4}));
    assert!(why.contains("no beat grid"), "{why}");
    let start = Instant::now();
    for i in 0..5u32 {
        // 0.2 s apart are 300 beats a minute.
        thread::sleep((Duration::from_millis(200) * i).saturating_sub(start.elapsed()));
        assert_eq!(f.app.player.decks()[0].grid, None);
        if i < 3 {
            deck(&f, "grid_tap", Value::Null);
        } else {
            break;
        }
    }
    thread::sleep(Duration::from_millis(600).saturating_sub(start.elapsed()));
    deck(&f, "grid_tap", Value::Null);
    let bpm = f.app.player.decks()[0].grid.unwrap().bpm;
    assert!((270.0..330.0).contains(&bpm), "{bpm}");
    assert_eq!(f.ok("player", Value::Null)["decks"][0]["taps"], 4);
    f.app.save_grids(true);
    assert_eq!(row(&f, ids[0]).0, Some(bpm));
    deck(&f, "grid_undo", Value::Null);
    f.app.save_grids(true);
    assert_eq!(
        (row(&f, ids[0]).0, f.app.player.decks()[0].grid),
        (None, None)
    );
}

#[test]
fn the_time_line_of_the_library_is_added_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut grids = Grids::load(dir.path().join("grids.json"));
    // A frame with a LAME tag is 26.12 ms long; `load` took it off.
    let grid = Grid::new(128.0, 0.5 - 0.02612);
    grids.loaded(dir.path(), 7, b"/a.mp3", 26.12, grid, false);
    grids.change(7, Grid::new(128.0, 0.48).unwrap()).unwrap();
    let (_, first) = grids.waiting(7).unwrap();
    assert!((first - 506.12).abs() < 1e-9, "{first}");
    // And off again for a load before it is saved.
    let again = grids
        .loaded(dir.path(), 7, b"/a.mp3", 26.12, grid, false)
        .unwrap();
    assert!((again.first() - 0.48).abs() < 1e-9);
}

#[test]
fn a_window_that_closes_during_a_job_keeps_the_correction() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    deck(&f, "grid_shift", json!(20.0));
    let before = row(&f, ids[0]);
    {
        let _job = f.app.job("Something long", Stop::No).unwrap();
        f.app.finish();
    }
    assert_eq!(row(&f, ids[0]), before);
    let next = App::new(
        f.path("config.json"),
        Box::new(crate::System),
        Box::new(Mute::default()),
    );
    next.save_grids(true);
    assert_eq!(row(&f, ids[0]).1, Some(20.0));
    assert!(!f.path("grids.json").exists());
    // A file that says nonsense is no reason to stop.
    fs::write(f.path("grids.json"), "[{]").unwrap();
    let next = App::new(
        f.path("config.json"),
        Box::new(crate::System),
        Box::new(Mute::default()),
    );
    next.save_grids(true);
}

#[test]
fn loops_go_through_the_page() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let l = || f.ok("player", Value::Null)["decks"][0]["loop"].clone();
    f.refused("deck", json!({"deck": 0, "action": "loop_out"}));
    f.refused(
        "deck",
        json!({"deck": 0, "action": "loop_on", "value": true}),
    );
    deck(&f, "loop", json!(4));
    assert_eq!((&l()["on"], &l()["beats"]), (&json!(true), &json!(4.0)));
    deck(&f, "loop_halve", Value::Null);
    deck(&f, "loop_double", Value::Null);
    deck(&f, "loop_move", json!(1));
    let start = l()["start"].as_f64().unwrap();
    assert!((start - 240.0 / 126.0).abs() < 1e-9, "{start}");
    deck(&f, "loop", json!(4));
    assert_eq!(l()["on"], false, "the same length again leaves the loop");
    deck(&f, "loop_on", json!(true));
    deck(&f, "loop_in", Value::Null);
    deck(&f, "loop_out", Value::Null);
    deck(&f, "click", json!(0.5));
    f.ok("deck_load", json!({"deck": 0, "id": ids[1]}));
    assert_eq!(l(), Value::Null);
}

#[test]
fn the_waveform_comes_in_checked_parts() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let info = f.ok("deck_info", json!({"deck": 0}));
    let frames = info["frames"].as_u64().unwrap() as usize;
    let ask = |level: u32, part: u64| {
        let a = json!({"deck": 0, "serial": info["serial"], "level": level, "part": part});
        f.ok("deck_wave", a).as_str().unwrap().to_owned()
    };
    assert_eq!(ask(0, 0).len(), 2048 * 14);
    assert_eq!(ask(7, 0).len(), frames.div_ceil(16_384) * 14);
    // The first sample, both ends the same.
    let track = f.app.player.on_deck(0).unwrap().1;
    let [a, b] = track.frames[0][0].to_le_bytes();
    assert!(ask(0, 0).starts_with(&format!("{a:02x}{b:02x}{a:02x}{b:02x}")));
    assert_eq!(ask(0, u64::MAX), "");
    for bad in [
        json!({"deck": 0, "serial": info["serial"], "level": 8, "part": 0}),
        json!({"deck": 0, "serial": info["serial"], "level": 0, "part": -1}),
        json!({"deck": 0, "serial": 999, "level": 0, "part": 0}),
        json!({"deck": 1, "serial": info["serial"], "level": 0, "part": 0}),
        json!({"deck": 2, "serial": 0, "level": 0, "part": 0}),
    ] {
        f.refused("deck_wave", bad);
    }
}

#[test]
fn the_choices_are_remembered_and_checked() {
    let f = Fixture::new();
    let first = f.ok("mixer_choices", json!({}));
    assert_eq!(
        first,
        json!({"beats": 32, "seconds": 8.0, "hold": 0.5, "bass_swap": true, "curve": 0.5, "bands": true, "linked": true, "moves": 0.25})
    );
    f.ok(
        "mixer_choices",
        json!({"beats": 64, "hold": 0.75, "bands": false}),
    );
    for bad in [
        json!({"beats": 48}),
        json!({"hold": 0.9}),
        json!({"seconds": 1}),
        json!({"seconds": "long"}),
    ] {
        f.refused("mixer_choices", bad);
    }
    let start = || {
        let app = App::new(
            f.path("config.json"),
            Box::new(crate::System),
            Box::new(Mute::default()),
        );
        let style = app.player.style();
        (
            app.dispatch("mixer_choices", json!({}), &mut |_| {})
                .unwrap(),
            style,
        )
    };
    let (choices, style) = start();
    assert_eq!(
        (&choices["beats"], &choices["bands"]),
        (&json!(64), &json!(false))
    );
    assert_eq!((style.beats, style.hold), (64, 0.75));
    for text in ["nonsense", "{\"beats\": 5}", "{\"hold\": -1}"] {
        fs::write(f.path("mixer.json"), text).unwrap();
        assert_eq!(start().0, first);
    }
}

/// As an analysis leaves it: a grid that was not set by hand.
fn detected(f: &Fixture, id: i64, bpm: f64, first: f64) {
    let s = f.app.session().unwrap();
    let done = s.lib.conn().execute(
        "UPDATE analysis SET bpm = ?2, first_beat_ms = ?3, grid_manual = 0 WHERE file_id = ?1",
        (id, bpm, first),
    );
    assert_eq!(done.unwrap(), 1);
}

/// The next start of the program.
fn restarted(f: &Fixture) -> App {
    App::new(
        f.path("config.json"),
        Box::new(crate::System),
        Box::new(Mute::default()),
    )
}

#[test]
fn a_correction_is_saved_beside_a_scan_and_an_analysis() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    {
        let _scan = f.app.scan_job().unwrap();
        deck(&f, "grid_shift", json!(10.0));
        f.app.save_grids(true);
        assert_eq!(row(&f, ids[0]).1, Some(10.0));
    }
    let mut saved = 0;
    f.app
        .dispatch("analyze", json!({"ids": [ids[1]]}), &mut |_| {
            deck(&f, "grid_shift", json!(1.0));
            f.app.save_grids(true);
            saved += 1;
            let first = row(&f, ids[0]).1.unwrap();
            assert!((first - 10.0 - f64::from(saved)).abs() < 1e-6, "{first}");
        })
        .unwrap();
    assert!(saved > 0);
    // Not while a job has the library for itself, and it is not lost then.
    let before = row(&f, ids[0]);
    deck(&f, "grid_shift", json!(1.0));
    {
        let _alone = f.app.job("Something long", Stop::No).unwrap();
        f.app.save_grids(true);
        assert_eq!(row(&f, ids[0]), before);
        assert_eq!(f.ok("player", Value::Null)["problem"], Value::Null);
    }
    f.app.save_grids(true);
    assert_ne!(row(&f, ids[0]), before);
}

#[test]
fn a_track_on_a_deck_takes_the_grid_of_an_analysis_unless_a_correction_waits() {
    let f = Fixture::new();
    let ids = library(&f);
    for id in &ids[..2] {
        detected(&f, *id, 100.0, 0.0);
    }
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    f.ok("deck_load", json!({"deck": 1, "id": ids[1]}));
    f.ok(
        "deck",
        json!({"deck": 1, "action": "grid_shift", "value": 7.0}),
    );
    let serial = f.app.player.decks()[0].serial;
    f.ok("analyze", json!({"ids": ids}));
    let decks = || {
        // What is sent without waiting is taken in at the next look.
        until(&f, "the new grid", |v| {
            (v["decks"][0]["bpm"].as_f64().unwrap() - 126.0).abs() < 0.1
        });
        f.app.player.decks()
    };
    let same = |grid: Option<Grid>, id: i64| {
        let (g, r) = (grid.unwrap(), row(&f, id));
        assert!((g.bpm - r.0.unwrap()).abs() < 1e-9);
        assert!((g.first() * 1000.0 - r.1.unwrap()).abs() < 1e-6);
    };
    let now = decks();
    assert_eq!(now[0].serial, serial, "without a new load");
    same(now[0].grid, ids[0]);
    assert_eq!(
        f.ok("player", Value::Null)["decks"][0]["grid_changed"],
        false
    );

    // The correction that waits is kept, and taking it back gives what the analysis found.
    let kept = now[1].grid.unwrap();
    assert_eq!(kept.bpm, 100.0);
    assert!((kept.first() - 0.007).abs() < 1e-9);
    let found = row(&f, ids[1]);
    assert!((found.0.unwrap() - 128.0).abs() < 0.1 && !found.2);
    f.app.save_grids(true);
    assert!(row(&f, ids[1]).2);
    f.ok("deck", json!({"deck": 1, "action": "grid_undo"}));
    f.app.save_grids(true);
    assert_eq!(row(&f, ids[1]), found);
    same(f.app.player.decks()[1].grid, ids[1]);

    // One that is saved is set by hand: the analysis leaves it alone, here and there.
    f.ok(
        "deck",
        json!({"deck": 1, "action": "grid_shift", "value": 7.0}),
    );
    f.app.save_grids(true);
    let (by_hand, grid) = (row(&f, ids[1]), f.app.player.decks()[1].grid);
    f.ok("analyze", json!({"ids": [ids[1]]}));
    assert_eq!(
        (row(&f, ids[1]), f.app.player.decks()[1].grid),
        (by_hand, grid)
    );
}

#[test]
fn an_undo_that_waits_at_the_end_is_done_at_the_next_start() {
    let f = Fixture::new();
    let ids = library(&f);
    // One track had no BPM, the other one that was detected.
    let s = f.app.session().unwrap();
    let gone = s
        .lib
        .conn()
        .execute("DELETE FROM analysis WHERE file_id = ?1", [ids[0]]);
    assert_eq!(gone.unwrap(), 1);
    drop(s);
    detected(&f, ids[1], 128.0, 3.0);
    let auto = row(&f, ids[1]);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    f.ok("deck_load", json!({"deck": 1, "id": ids[1]}));
    for _ in 0..4 {
        deck(&f, "grid_tap", Value::Null);
        thread::sleep(Duration::from_millis(200));
    }
    f.ok(
        "deck",
        json!({"deck": 1, "action": "grid_shift", "value": 9.0}),
    );
    f.app.save_grids(true);
    assert!(row(&f, ids[0]).0.is_some() && row(&f, ids[1]).2);
    for d in [0, 1] {
        f.ok("deck", json!({"deck": d, "action": "grid_undo"}));
    }
    {
        let _job = f.app.job("Something long", Stop::No).unwrap();
        f.app.finish();
    }
    assert!(row(&f, ids[0]).0.is_some() && row(&f, ids[1]).2);
    restarted(&f).save_grids(true);
    assert_eq!(row(&f, ids[0]), (None, None, false, None));
    assert_eq!(row(&f, ids[1]), auto);
    assert!(!f.path("grids.json").exists());
}

#[test]
fn a_library_that_is_being_written_neither_loses_a_correction_nor_its_undo() {
    let f = Fixture::new();
    let ids = library(&f);
    detected(&f, ids[0], 126.0, 0.0);
    let first = row(&f, ids[0]);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let other = f.app.job_library().unwrap();
    let hold = |on: bool| {
        let sql = if on { "BEGIN IMMEDIATE" } else { "COMMIT" };
        other.conn().execute_batch(sql).unwrap();
    };
    let saved = || f.ok("player", Value::Null)["decks"][0]["grid_saved"] == true;

    deck(&f, "grid_shift", json!(10.0));
    hold(true);
    f.app.save_grids(true);
    assert!(!saved(), "it gave up for now");
    hold(false);
    f.app.save_grids(true);
    assert!(saved());
    deck(&f, "grid_undo", Value::Null);
    f.app.save_grids(true);
    assert_eq!(row(&f, ids[0]), first);

    // Taken back while the save is under way.
    deck(&f, "grid_shift", json!(10.0));
    hold(true);
    thread::scope(|s| {
        s.spawn(|| f.app.save_grids(true));
        thread::sleep(Duration::from_millis(400));
        deck(&f, "grid_undo", Value::Null);
        hold(false);
    });
    f.app.save_grids(true);
    assert_eq!(row(&f, ids[0]), first);
}

#[test]
fn the_overview_shows_what_the_row_of_the_table_shows() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("analyze", json!({"ids": [ids[0]]}));
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let info = f.ok("deck_info", json!({"deck": 0}));
    let wave: Vec<[u8; 4]> = serde_json::from_value(info["wave"].clone()).unwrap();
    let rows = f.ok("tracks", json!({"sort": "title"}))["rows"].clone();
    let hex = rows[0]["wave"].as_str().unwrap();
    let table: Vec<u8> = (0..hex.len() / 2)
        .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap())
        .collect();
    let (table, _) = table.as_chunks::<4>();
    assert_eq!((wave.len(), table.len()), (1200, 300));
    for band in 0..4 {
        let top = |columns: &[[u8; 4]]| columns.iter().map(|c| c[band]).max().unwrap();
        let near = |(i, c): &(usize, &[u8; 4])| top(&wave[4 * i..4 * i + 4]).abs_diff(c[band]) < 8;
        let same = table.iter().enumerate().filter(near).count();
        // A click on the line between two columns may be on either side of it.
        assert!(same > 270, "band {band}: {same} of 300");
    }
}
