//! Cue points on the decks and in the preview, with tracks whose parts are known.

use std::{fs, thread, time::Duration};

use dj_organizer_analysis::cues;
use serde_json::{Value, json};

use crate::{
    App,
    deck_tests::{Mute, until},
    jobs::Stop,
    tests::{Fixture, RATE, write_wav},
};

#[path = "../../../crates/core/tests/arrange.rs"]
mod arrange;

/// Three tracks: 16 bars of intro, 48 of beat, 8 of break, 16 of beat, 8 of outro, at 150 BPM: a bar is 1.6 s.
fn library(f: &Fixture) -> Vec<i64> {
    for i in 0..3 {
        let sound = arrange::track(
            "16p 48kbh 8p 16kbh 8p",
            150.0,
            0.0,
            0.9 - f64::from(i) * 0.1,
            RATE,
        );
        let sound: Vec<f64> = sound.into_iter().map(f64::from).collect();
        write_wav(&f.path(&format!("music/{i}.wav")), &sound);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let rows = f.ok("tracks", json!({"sort": "title"}))["rows"].clone();
    let ids: Vec<i64> = (0..3).map(|i| rows[i]["id"].as_i64().unwrap()).collect();
    for id in &ids {
        f.ok(
            "edit_track",
            json!({"id": id, "bpm": 150.0, "first_beat_ms": 0.0}),
        );
    }
    ids
}

#[track_caller]
fn deck(f: &Fixture, action: &str, value: Value) {
    f.ok("deck", json!({"deck": 0, "action": action, "value": value}));
}

/// "A Mix in 25.6" for every cue of deck A, "*" behind those of the user.
fn pads(f: &Fixture) -> Vec<String> {
    let view = f.ok("deck_cues", json!({"deck": 0}));
    let cues = view["cues"].as_array().unwrap().iter();
    cues.map(|c| {
        let slot = char::from(b'A' + c["slot"].as_u64().unwrap() as u8);
        let own = if c["manual"] == true { "*" } else { "" };
        let at = c["at"].as_f64().unwrap();
        format!("{slot} {} {at:.1}{own}", c["name"].as_str().unwrap())
    })
    .collect()
}

const FOUND: [&str; 4] = [
    "A Mix in 25.6",
    "B Drop 115.2",
    "C Mix out 140.8",
    "D Break 102.4",
];

fn stored(f: &Fixture, id: i64) -> cues::Cues {
    cues::load(f.app.session().unwrap().lib.conn(), id).unwrap()
}

#[test]
fn a_deck_shows_the_parts_and_the_cues_of_its_track() {
    let f = Fixture::new();
    let ids = library(&f);
    assert_eq!(f.ok("deck_cues", json!({"deck": 0})), Value::Null);
    f.refused("deck", json!({"deck": 0, "action": "pad", "value": 0}));
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    assert_eq!(pads(&f), FOUND);
    let view = f.ok("deck_cues", json!({"deck": 0}));
    let parts: Vec<&str> = view["sections"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["part"].as_str().unwrap())
        .collect();
    assert_eq!(parts, ["intro", "main", "break", "main", "outro"]);
    // Looking changes nothing in the library.
    f.app.save_cues(true);
    assert!(stored(&f, ids[0]).list().is_empty());

    // Press: go there. An empty pad: a cue here.
    deck(&f, "pad", json!(1));
    let at = |v: &Value| v["decks"][0]["heard"].as_f64().unwrap();
    until(&f, "the drop", |v| (at(v) - 115.2).abs() < 1e-3);
    deck(&f, "jump", json!(-3));
    deck(&f, "pad", json!(6));
    assert_eq!(pads(&f)[4], "G  114.0*");
    deck(&f, "pad_loop", json!({"slot": 0, "beats": 8}));
    let view = f.ok("player", Value::Null);
    let l = &view["decks"][0]["loop"];
    assert!((l["start"].as_f64().unwrap() - 25.6).abs() < 1e-6 && l["beats"] == 8.0);
    for (action, value) in [
        ("pad", json!(8)),
        ("pad", json!(-1)),
        ("pad_name", json!({"slot": 7, "name": "x"})),
        ("pad_delete", json!(7)),
        ("pad_loop", json!({"slot": 7, "beats": 8})),
        ("pad_loop", json!({"slot": 0, "beats": 7})),
    ] {
        f.refused("deck", json!({"deck": 0, "action": action, "value": value}));
    }
}

#[test]
fn changed_cues_are_saved_and_kept_by_the_next_analysis() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let before = f.ok("player", Value::Null)["decks"][0]["cues"].as_u64();
    deck(&f, "pad_delete", json!(3));
    deck(&f, "pad_name", json!({"slot": 1, "name": "Voice <b>"}));
    deck(&f, "pad_color", json!({"slot": 1, "color": 0xff0000}));
    assert!(f.ok("player", Value::Null)["decks"][0]["cues"].as_u64() > before);
    let after = ["A Mix in 25.6", "B Voice <b> 115.2*", "C Mix out 140.8"];
    assert_eq!(pads(&f), after);
    // By itself, a moment later.
    f.app.save_cues(false);
    assert!(stored(&f, ids[0]).list().is_empty());
    thread::sleep(Duration::from_millis(1100));
    f.app.save_cues(false);
    assert_eq!(stored(&f, ids[0]).list().len(), 3);
    f.ok("deck_load", json!({"deck": 0, "id": ids[1]}));
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    assert_eq!(pads(&f), after);
    let count = |i: usize| f.ok("tracks", json!({"sort": "title"}))["rows"][i]["cues"].as_i64();
    assert_eq!(count(0), Some(3));

    // The analysis finds them all again, and the same parts; the grid stays the one of the user.
    let parts = || f.ok("deck_cues", json!({"deck": 0}))["sections"].clone();
    let by_player = parts();
    f.ok("analyze", json!({"ids": [ids[0]]}));
    assert_eq!(parts(), by_player);
    assert_eq!(pads(&f), after);
    assert_eq!(stored(&f, ids[0]).list().len(), 3);
    deck(&f, "pad_restore", Value::Null);
    assert!(pads(&f).contains(&"D Break 102.4".to_owned()));
}

#[test]
fn an_unanalysed_track_on_a_deck_gets_grid_and_cues_without_a_new_load() {
    let f = Fixture::new();
    let sound = arrange::track("16p 48kbh 8p 16kbh 8p", 150.0, 0.0, 0.9, RATE);
    let sound: Vec<f64> = sound.into_iter().map(f64::from).collect();
    write_wav(&f.path("music/a.wav"), &sound);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let id = f.ok("track_ids", json!({}))[0].clone();
    f.ok("deck_load", json!({"deck": 0, "id": id}));
    let serial = f.app.player.decks()[0].serial;
    assert_eq!(f.app.player.decks()[0].grid, None);
    assert!(pads(&f).is_empty());
    deck(&f, "play", Value::Null);
    let before = until(&f, "it plays", |v| {
        v["decks"][0]["seconds"].as_f64() > Some(0.5)
    });
    let cues = before["decks"][0]["cues"].as_u64();

    f.ok("analyze", json!({"ids": [id]}));
    let after = until(&f, "the new grid", |v| !v["decks"][0]["bpm"].is_null());
    let view = &after["decks"][0];
    assert!(
        (view["bpm"].as_f64().unwrap() - 150.0).abs() < 0.5,
        "{view}"
    );
    let now = f.app.player.decks()[0].clone();
    assert_eq!((now.serial, now.playing), (serial, true));
    assert!(view["seconds"].as_f64() >= before["decks"][0]["seconds"].as_f64());
    assert!(view["cues"].as_u64() > cues, "{view}");
    assert!(!pads(&f).is_empty());
    let info = f.ok("deck_info", json!({"deck": 0}));
    assert!(
        info["track"]["bpm"].is_number() && info["track"]["key"].is_string(),
        "{info}"
    );
    deck(&f, "loop", json!(4));
}

#[test]
fn automatic_cues_go_with_the_grid_and_the_users_stay() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    deck(&f, "pad_set", json!(1));
    assert_eq!(pads(&f)[1], "B Drop 0.0*");
    deck(&f, "grid_shift", json!(100.0));
    let moved = [
        "A Mix in 25.7",
        "B Drop 0.0*",
        "C Mix out 140.9",
        "D Break 102.5",
    ];
    assert_eq!(pads(&f), moved);
    f.app.save_grids(true);
    f.app.save_cues(true);
    let of = |slot| stored(&f, ids[0]).get(slot).unwrap().at;
    assert!((of(0) - 25.7).abs() < 0.01 && of(1) == 0.0, "{}", of(0));
    deck(&f, "grid_undo", Value::Null);
    f.app.save_grids(true);
    f.app.save_cues(true);
    assert!((of(0) - 25.6).abs() < 0.01, "{}", of(0));
    // Corrected in the library while it is on the deck.
    f.ok("edit_track", json!({"id": ids[0], "nudge_ms": 100.0}));
    assert_eq!(pads(&f)[0], "A Mix in 25.7");
    assert!((of(0) - 25.7).abs() < 0.01, "{}", of(0));
}

#[test]
fn cues_that_could_not_be_saved_are_saved_at_the_next_start() {
    let f = Fixture::new();
    let ids = library(&f);
    f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    deck(&f, "pad", json!(7));
    {
        let _job = f.app.job("Something long", Stop::No).unwrap();
        f.app.finish();
    }
    assert!(stored(&f, ids[0]).list().is_empty());
    let next = || {
        App::new(
            f.path("config.json"),
            Box::new(crate::System),
            Box::new(Mute::default()),
        )
    };
    next().save_cues(true);
    assert!(stored(&f, ids[0]).get(7).unwrap().manual);
    assert!(!f.path("cues.db").exists());
    // A file that says nonsense is no reason to stop.
    fs::write(f.path("cues.db"), "nonsense").unwrap();
    next().save_cues(true);
    assert!(!f.path("cues.db").exists());
}

#[test]
fn the_preview_mixes_on_the_main_parts_and_the_users_cues() {
    let f = Fixture::new();
    let ids = library(&f);
    let used = |args: Value| {
        f.ok("mix_start", args);
        let view = until(&f, "the plan", |v| v["mix"]["used"].as_str() > Some(""));
        f.ok("player_stop", Value::Null);
        view["mix"]["used"].as_str().unwrap().to_owned()
    };
    // The last main part is 16 bars long, 32 beats are 8.
    assert_eq!(
        used(json!({"ids": ids})),
        "out at 2:08 (main part ends 2:21), in at 0:26 (beat starts)"
    );
    // 45 s after 0:26, on a phrase; a track may have its own time.
    assert_eq!(
        used(json!({"ids": ids, "each": 45.0})),
        "out at 1:17 (main part ends 1:42), in at 0:26 (beat starts)"
    );
    let own = json!({ids[0].to_string(): 64.0});
    assert_eq!(
        used(json!({"ids": ids, "each": 45.0, "times": own})),
        "out at 1:30 (main part ends 1:42), in at 0:26 (beat starts)"
    );
    // The next track has a Mix in of the user.
    f.ok("deck_load", json!({"deck": 0, "id": ids[1]}));
    deck(&f, "seek", json!(38.4));
    deck(&f, "pad", json!(5));
    deck(&f, "pad_kind", json!({"slot": 5, "kind": "mix_in"}));
    assert!(used(json!({"ids": ids})).ends_with("in at 0:38 (your Mix in)"));
    // Without a grid nothing is known.
    let s = f.app.session().unwrap();
    let sql = "UPDATE analysis SET bpm = NULL WHERE file_id = ?1";
    s.lib.conn().execute(sql, [ids[2]]).unwrap();
    drop(s);
    assert!(used(json!({"ids": ids, "from": 1})).contains("Mix in not found"));
}

#[test]
fn a_controller_plays_the_pads() {
    let names: Vec<_> = (0..=9).map(|n| format!("a.cue:{n}")).collect();
    let known = |n: &String| crate::hands::is_part(n);
    assert_eq!(names.iter().filter(|n| known(n)).count(), 8);
    assert!(!known(&"a.cue:1.5".to_owned()) && known(&"b.cue".to_owned()));
}
