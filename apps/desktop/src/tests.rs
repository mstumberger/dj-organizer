//! Every command on temporary folders and made-up drives. No real drive is ever asked.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use dj_organizer_usb::{
    drive::{Approved, Drive, Identity, Volume},
    eject::Ejected,
    format,
};
use serde_json::{Value, json};
use tempfile::TempDir;

use dj_organizer_usb::drive::precious;

use crate::{App, Disks, Stop, deck_tests::Mute};

/// Made-up drives. Records what would have been erased or ejected.
#[derive(Default, Clone)]
struct Fake {
    drives: Arc<Mutex<Vec<Drive>>>,
    erased: Arc<Mutex<Vec<String>>>,
    ejected: Arc<Mutex<Vec<String>>>,
    eject_fails: Arc<Mutex<bool>>,
}

impl Disks for Fake {
    fn drives(&self) -> anyhow::Result<Vec<Drive>> {
        Ok(self.drives.lock().unwrap().clone())
    }

    fn format(
        &self,
        approved: &Approved,
        _: &[PathBuf],
        label: &str,
    ) -> anyhow::Result<format::Report> {
        let device = approved.identity().device.display();
        self.erased
            .lock()
            .unwrap()
            .push(format!("{device} {label}"));
        Ok(format::Report {
            mount: "/run/media/test/STICK".into(),
            capacity: 64 << 30,
            cluster: 32 << 10,
        })
    }

    fn eject(&self, shown: &Identity, _: &[PathBuf]) -> anyhow::Result<Ejected> {
        let device = shown.device.display().to_string();
        self.ejected.lock().unwrap().push(device);
        anyhow::ensure!(!*self.eject_fails.lock().unwrap(), "still busy");
        Ok(Ejected::Off)
    }
}

pub(crate) struct Fixture {
    dir: TempDir,
    pub app: App,
    disks: Fake,
    pub mute: Mute,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let disks = Fake::default();
        let mute = Mute::default();
        let app = App::new(
            dir.path().join("config.json"),
            Box::new(disks.clone()),
            Box::new(mute.clone()),
        );
        let f = Self {
            dir,
            app,
            disks,
            mute,
        };
        fs::create_dir(f.path("DJ")).unwrap();
        f.ok("set_home", json!({"path": f.path("DJ")}));
        f
    }

    pub fn with(self, change: impl FnOnce(App) -> App) -> Self {
        Self {
            app: change(self.app),
            ..self
        }
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(name)
    }

    pub fn run(&self, cmd: &str, args: Value) -> Result<Value, String> {
        self.app.dispatch(cmd, args, &mut |_| {})
    }

    #[track_caller]
    pub fn ok(&self, cmd: &str, args: Value) -> Value {
        self.run(cmd, args).unwrap_or_else(|e| panic!("{cmd}: {e}"))
    }

    #[track_caller]
    pub fn refused(&self, cmd: &str, args: Value) -> String {
        match self.run(cmd, args) {
            Ok(v) => panic!("{cmd} went through: {v}"),
            Err(e) => e,
        }
    }
}

/// A WAV of `seconds`, clicks at `bpm` over a tone; `seed` makes files differ.
pub(crate) fn wav(path: &Path, seconds: u32, bpm: f64, seed: u32) {
    let beat = f64::from(RATE) * 60.0 / bpm;
    let sound = (0..seconds * RATE).map(|i| {
        let t = f64::from(i) / f64::from(RATE);
        let click = if f64::from(i) % beat < 200.0 {
            0.8
        } else {
            0.0
        };
        click + 0.1 * (t * (220.0 + f64::from(seed)) * std::f64::consts::TAU).sin()
    });
    write_wav(path, &sound.collect::<Vec<_>>());
}

pub(crate) const RATE: u32 = 8_000;

pub(crate) fn write_wav(path: &Path, sound: &[f64]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let samples = sound.len() as u32;
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + samples * 2).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(1u16.to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend(2u16.to_le_bytes());
    out.extend(16u16.to_le_bytes());
    out.extend(b"data");
    out.extend((samples * 2).to_le_bytes());
    for x in sound {
        out.extend(((x * 30_000.0) as i16).to_le_bytes());
    }
    fs::write(path, out).unwrap();
}

fn files_below(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let mut open = vec![root.to_owned()];
    while let Some(dir) = open.pop() {
        for e in fs::read_dir(dir).unwrap().flatten() {
            if e.path().is_dir() {
                open.push(e.path());
            } else {
                out.push((e.path(), fs::read(e.path()).unwrap()));
            }
        }
    }
    out.sort();
    out
}

#[test]
fn scan_import_plan_apply_undo() {
    let f = Fixture::new();
    wav(&f.path("music/a/1 - one.wav"), 61, 140.0, 1);
    wav(&f.path("music/a/2 - two.wav"), 61, 140.0, 2);
    fs::create_dir_all(f.path("music/b")).unwrap();
    fs::copy(f.path("music/a/1 - one.wav"), f.path("music/b/copy.wav")).unwrap();
    let before = files_below(&f.path("music"));

    let scanned = f.ok("scan", json!({"folders": [f.path("music")]}));
    assert_eq!(
        (scanned["found"].as_i64(), scanned["broken"].as_i64()),
        (Some(3), Some(0))
    );
    assert_eq!(f.ok("state", Value::Null)["tracks"], 3);

    let dups = f.ok("duplicates", json!({}));
    assert_eq!(dups["exact"].as_array().unwrap().len(), 1);
    let group = &dups["exact"][0];
    assert_eq!(group["level"], 1);
    assert_eq!(group["files"][0]["keep"], true);
    assert_ne!(group["why"], "");

    // Folders with copies are not playlists yet, so nothing moves without saying so.
    let plan = f.ok("plan", json!({}));
    assert_eq!(
        (plan["copies"].as_i64(), plan["into_tracks"].as_i64()),
        (Some(1), Some(2))
    );
    assert_eq!(plan["not_imported"].as_array().unwrap().len(), 2);
    let why = f.refused("apply", json!({"token": plan["token"]}));
    assert!(why.contains("not playlists"), "{why}");
    assert_eq!(files_below(&f.path("music")), before);

    let lists = f.ok("import_playlists", json!({"folders": [f.path("music")]}));
    assert_eq!(lists["lists"].as_array().unwrap().len(), 2);
    // The summary from before the import is no longer good.
    f.refused("apply", json!({"token": plan["token"]}));
    let plan = f.ok("plan", json!({}));
    assert_eq!(plan["not_imported"].as_array().unwrap().len(), 0);
    let done = f.ok("apply", json!({"token": plan["token"]}));
    assert_eq!(done["moved"], 3, "{done}");
    assert!(files_below(&f.path("music")).is_empty());
    f.refused("apply", json!({"token": plan["token"]}));

    let runs = f.ok("runs", Value::Null);
    assert_eq!(
        (runs[0]["state"].as_str(), runs[0]["quarantined"].as_i64()),
        (Some("applied"), Some(1))
    );
    let id = runs[0]["id"].clone();
    let back = f.ok("undo", json!({"run": id}));
    assert_eq!(back["moved"], 3);
    assert_eq!(files_below(&f.path("music")), before);
}

#[test]
fn purge_needs_the_run_number() {
    let f = Fixture::new();
    wav(&f.path("music/one.wav"), 61, 140.0, 1);
    fs::copy(f.path("music/one.wav"), f.path("music/two.wav")).unwrap();
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let plan = f.ok("plan", json!({}));
    let done = f.ok(
        "apply",
        json!({"token": plan["token"], "without_playlists": true}),
    );
    let run = done["run"].as_i64().unwrap();
    let quarantine = f.path("DJ/_quarantine");
    for typed in ["", "yes", "99"] {
        f.refused("purge", json!({"run": run, "typed": typed}));
    }
    assert_eq!(files_below(&quarantine).len(), 1);
    let purged = f.ok("purge", json!({"run": run, "typed": run.to_string()}));
    assert_eq!(purged["moved"], 1);
    assert!(files_below(&quarantine).is_empty());
}

#[test]
fn tracks_are_searched_sorted_paged_and_edited() {
    let f = Fixture::new();
    wav(&f.path("music/Šum.wav"), 61, 140.0, 1);
    wav(&f.path("music/beta.wav"), 61, 140.0, 2);
    assert_eq!(f.ok("tracks", json!({}))["total"], 0);
    f.ok("scan", json!({"folders": [f.path("music")]}));

    let found = f.ok("tracks", json!({"search": "šUM music"}));
    assert_eq!(found["total"], 1);
    let id = found["rows"][0]["id"].clone();
    let page = f.ok("tracks", json!({"offset": 1, "limit": 1}));
    assert_eq!(
        (
            page["total"].as_i64(),
            page["rows"].as_array().unwrap().len()
        ),
        (Some(2), 1)
    );

    f.refused("edit_track", json!({"id": id}));
    f.refused("edit_track", json!({"id": id, "key": "13Z"}));
    f.refused("edit_track", json!({"id": 999, "bpm": 140.0}));
    // A bad BPM must not leave the key half saved.
    f.refused("edit_track", json!({"id": id, "bpm": 1.0, "key": "8A"}));
    let row = f.ok(
        "edit_track",
        json!({"id": id, "bpm": 141.5, "first_beat_ms": 120.0, "key": "8A"}),
    );
    assert_eq!(
        (
            row["bpm"].as_f64(),
            row["key"].as_str(),
            row["manual"].as_bool()
        ),
        (Some(141.5), Some("8A"), Some(true))
    );
    let sorted = f.ok("tracks", json!({"sort": "bpm", "descending": true}));
    assert_eq!(
        sorted["rows"][0]["id"], id,
        "tracks without a BPM come last"
    );
}

#[test]
fn analyse_fills_bpm_and_keeps_what_the_user_set() {
    let f = Fixture::new();
    wav(&f.path("music/click.wav"), 61, 128.0, 1);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let id = f.ok("tracks", json!({}))["rows"][0]["id"].clone();
    f.ok("edit_track", json!({"id": id, "key": "3B"}));
    let done = f.ok("analyze", json!({}));
    assert_eq!(
        (done["done"].as_i64(), done["total"].as_i64()),
        (Some(1), Some(1)),
        "{done}"
    );
    let row = f.ok("tracks", json!({}))["rows"][0].clone();
    assert!((row["bpm"].as_f64().unwrap() - 128.0).abs() < 1.0, "{row}");
    assert_eq!(row["key"], "3B");
}

#[test]
fn exact_copies_share_one_analysis() {
    let f = Fixture::new();
    let song = f.path("music/click.wav");
    // A tone that rises: one that stays the same repeats itself, as silence does.
    let beat = f64::from(RATE) * 60.0 / 128.0;
    let sound = (0..61 * RATE).map(|i| {
        let (t, click) = (f64::from(i) / f64::from(RATE), f64::from(i) % beat < 200.0);
        f64::from(u8::from(click)) * 0.8 + 0.1 * (t * (220.0 + t) * std::f64::consts::TAU).sin()
    });
    write_wav(&song, &sound.collect::<Vec<_>>());
    fs::create_dir_all(f.path("music/more")).unwrap();
    fs::copy(&song, f.path("music/more/first copy.wav")).unwrap();
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let done = f.ok("analyze", json!({}));
    assert_eq!(
        (&done["done"], &done["total"]),
        (&json!(2), &json!(2)),
        "{done}"
    );

    // Something no analysis would find shows where a result comes from.
    let db = f.path("DJ/.dj-organizer/library.db");
    let conn = dj_organizer_core::rusqlite::Connection::open(db).unwrap();
    conn.execute("UPDATE analysis SET energy = 0.123", [])
        .unwrap();
    fs::copy(&song, f.path("music/more/second copy.wav")).unwrap();
    wav(&f.path("music/other.wav"), 61, 132.0, 2);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let done = f.ok("analyze", json!({}));
    assert_eq!(
        (&done["done"], &done["total"]),
        (&json!(2), &json!(2)),
        "{done}"
    );
    let energy = |name: &str| -> f64 {
        conn.query_row(
            "SELECT energy FROM analysis a JOIN files f ON f.id = a.file_id WHERE CAST(f.path AS TEXT) LIKE '%' || ?1",
            [name],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(energy("second copy.wav"), 0.123);
    assert_ne!(energy("other.wav"), 0.123);
    assert_eq!(f.ok("analysis_choices", json!({}))["new"], 0);

    // Asked for by hand, it is analysed itself.
    let id: i64 = conn
        .query_row(
            "SELECT id FROM files WHERE CAST(path AS TEXT) LIKE '%second copy.wav'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    f.ok("analyze", json!({"ids": [id]}));
    assert_ne!(energy("second copy.wav"), 0.123);
}

#[test]
fn playlists_are_listed_reordered_and_renamed() {
    let f = Fixture::new();
    wav(&f.path("music/set/1 a.wav"), 61, 140.0, 1);
    wav(&f.path("music/set/2 b.wav"), 61, 140.0, 2);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    f.ok(
        "import_playlists",
        json!({"folders": [f.path("music/set")]}),
    );
    let list = f.ok("playlists", Value::Null)[0].clone();
    assert_eq!(
        (list["name"].as_str(), list["tracks"].as_i64()),
        (Some("set"), Some(2))
    );
    let id = list["id"].clone();
    let tracks = f.ok("playlist", json!({"id": id}))["tracks"].clone();
    let first = tracks[0]["id"].clone();

    f.refused(
        "move_track",
        json!({"id": id, "from": 1, "to": 0, "track": first}),
    );
    f.ok(
        "move_track",
        json!({"id": id, "from": 0, "to": 1, "track": first}),
    );
    let tracks = f.ok("playlist", json!({"id": id}))["tracks"].clone();
    assert_eq!(tracks[1]["id"], first);

    for bad in ["", " x", "a\nb"] {
        f.refused("rename_playlist", json!({"id": id, "name": bad}));
    }
    f.ok("rename_playlist", json!({"id": id, "name": "Friday"}));
    assert!(f.path("DJ/Playlists/Friday.m3u8").is_file());
    assert!(!f.path("DJ/Playlists/set.m3u8").exists());
}

/// Three tracks in music/, scanned; their ids in the order of their names.
fn three(f: &Fixture) -> Vec<i64> {
    for i in 0..3 {
        wav(&f.path(&format!("music/{i}.wav")), 61, 140.0, i);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let rows = f.ok("tracks", json!({"sort": "title"}))["rows"].clone();
    (0..3).map(|i| rows[i]["id"].as_i64().unwrap()).collect()
}

fn listed(f: &Fixture, id: &Value) -> Vec<i64> {
    f.ok("playlist", json!({"id": id}))["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_i64().unwrap())
        .collect()
}

/// The music files a list file names, in order.
fn files_in(f: &Fixture, name: &str) -> Vec<String> {
    let text = fs::read_to_string(f.path(&format!("DJ/Playlists/{name}.m3u8"))).unwrap();
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| l.rsplit(['/', '\\']).next().unwrap().to_owned())
        .collect()
}

#[test]
fn tracks_are_added_to_a_new_or_an_existing_playlist() {
    let f = Fixture::new();
    let ids = three(&f);
    let new = f.ok(
        "add_to_playlist",
        json!({"name": "Friday", "ids": [ids[2], ids[0], ids[2]]}),
    );
    assert_eq!(
        (new["added"].as_i64(), new["already"].as_i64()),
        (Some(2), Some(0))
    );
    assert_eq!(
        (&new["name"], &new["warnings"]),
        (&json!("Friday"), &json!([]))
    );
    assert_eq!(listed(&f, &new["id"]), [ids[2], ids[0]]);
    assert_eq!(files_in(&f, "Friday"), ["2.wav", "0.wav"]);

    let more = f.ok(
        "add_to_playlist",
        json!({"id": new["id"], "ids": [ids[0], ids[1], ids[1]]}),
    );
    assert_eq!(
        (more["added"].as_i64(), more["already"].as_i64()),
        (Some(1), Some(1))
    );
    assert_eq!(listed(&f, &new["id"]), [ids[2], ids[0], ids[1]]);
    assert_eq!(files_in(&f, "Friday"), ["2.wav", "0.wav", "1.wav"]);
}

#[test]
fn a_refused_addition_changes_nothing() {
    let f = Fixture::new();
    let ids = three(&f);
    let id = f.ok(
        "add_to_playlist",
        json!({"name": "Friday", "ids": [ids[0]]}),
    )["id"]
        .clone();
    let why = f.refused(
        "add_to_playlist",
        json!({"name": "friday", "ids": [ids[1]]}),
    );
    assert!(why.contains("already exists"), "{why}");
    for args in [
        json!({"ids": [ids[1]]}),
        json!({"id": id, "name": "Other", "ids": [ids[1]]}),
        json!({"name": "", "ids": [ids[1]]}),
        json!({"name": "Other", "ids": []}),
        json!({"id": 999, "ids": [ids[1]]}),
    ] {
        f.refused("add_to_playlist", args);
    }
    for args in [
        json!({"id": id, "ids": [ids[1], 999]}),
        json!({"name": "Other", "ids": [ids[1], 999]}),
    ] {
        let why = f.refused("add_to_playlist", args);
        assert!(why.contains("not in the library any more"), "{why}");
    }
    let lists = f.ok("playlists", Value::Null);
    assert_eq!(lists.as_array().unwrap().len(), 1);
    assert_eq!(listed(&f, &id), [ids[0]]);
}

#[test]
fn a_track_is_taken_out_of_a_playlist_only() {
    let f = Fixture::new();
    let ids = three(&f);
    let id = f.ok("add_to_playlist", json!({"name": "Friday", "ids": ids}))["id"].clone();
    for args in [
        json!({"id": id, "at": 0, "track": ids[1]}),
        json!({"id": id, "at": 3, "track": ids[1]}),
        json!({"id": 999, "at": 0, "track": ids[0]}),
    ] {
        f.refused("remove_from_playlist", args);
    }
    assert_eq!(listed(&f, &id), ids);
    let done = f.ok(
        "remove_from_playlist",
        json!({"id": id, "at": 1, "track": ids[1]}),
    );
    assert_eq!(done["warnings"], json!([]));
    assert_eq!(listed(&f, &id), [ids[0], ids[2]]);
    assert_eq!(files_in(&f, "Friday"), ["0.wav", "2.wav"]);
    assert!(f.path("music/1.wav").is_file());
    assert_eq!(f.ok("state", Value::Null)["tracks"], 3);
    for track in [ids[0], ids[2]] {
        f.ok(
            "remove_from_playlist",
            json!({"id": id, "at": 0, "track": track}),
        );
    }
    assert!(listed(&f, &id).is_empty());
    assert!(files_in(&f, "Friday").is_empty());
}

#[test]
fn playlists_are_changed_while_an_analysis_and_a_scan_run() {
    let f = Fixture::new();
    let ids = three(&f);
    let mut list = Value::Null;
    f.app
        .dispatch("analyze", json!({"ids": [ids[0]]}), &mut |p| {
            if p.row.is_none() {
                return;
            }
            list = f.ok("add_to_playlist", json!({"name": "Friday", "ids": ids}))["id"].clone();
            f.ok(
                "remove_from_playlist",
                json!({"id": list, "at": 0, "track": ids[0]}),
            );
        })
        .unwrap();
    assert_eq!(listed(&f, &list), [ids[1], ids[2]]);
    let _scan = f.app.scan_job().unwrap();
    f.ok("add_to_playlist", json!({"id": list, "ids": [ids[0]]}));
    assert_eq!(listed(&f, &list), [ids[1], ids[2], ids[0]]);
}

#[test]
fn a_saved_set_stays_one_when_a_track_is_added_or_removed() {
    let f = Fixture::new();
    let ids = three(&f);
    for (i, id) in ids.iter().enumerate() {
        f.ok(
            "edit_track",
            json!({"id": id, "bpm": 140.0 + i as f64, "key": "8A"}),
        );
    }
    let id = f.ok(
        "save_set",
        json!({"name": "Night", "ids": [ids[0], ids[1]], "recipe": {"tracks": 2}}),
    )["id"]
        .clone();
    for (cmd, args, now) in [
        (
            "add_to_playlist",
            json!({"id": id, "ids": [ids[2]]}),
            vec![ids[0], ids[1], ids[2]],
        ),
        (
            "remove_from_playlist",
            json!({"id": id, "at": 0, "track": ids[0]}),
            vec![ids[1], ids[2]],
        ),
    ] {
        f.ok(cmd, args);
        assert_eq!(f.ok("saved_sets", Value::Null)[0]["id"], id);
        let set = f.ok("open_set", json!({"id": id}));
        let slots: Vec<i64> = set["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_i64().unwrap())
            .collect();
        assert_eq!(slots, now);
    }
}

#[test]
fn unsure_keys_are_marked_filtered_and_left_out() {
    let f = Fixture::new();
    for i in 0..3 {
        wav(&f.path(&format!("music/{i}.wav")), 61, 140.0, i);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let db = dj_organizer_core::Library::open(&f.path("DJ/.dj-organizer/library.db")).unwrap();
    db.conn()
        .execute_batch(
            &format!("INSERT INTO analysis(file_id, bpm, key, key_source, key_confidence, energy, engine, review_reason)
             SELECT id, 140, '8A', 'detected', 0.1, 1, '{0}', 'key: only 10% sure' FROM files ORDER BY id LIMIT 1;
             INSERT INTO analysis(file_id, bpm, key, key_source, key_confidence, energy, engine, review_reason)
             SELECT id, 140, '8A', 'detected', 0.9, 1, '{0}', 'bpm: engines disagree; grid: no first beat found'
             FROM files ORDER BY id LIMIT 1 OFFSET 1;
             INSERT INTO analysis(file_id, bpm, key, key_source, energy, engine)
             SELECT id, 140, '8A', 'manual', 1, '{0}' FROM files ORDER BY id LIMIT 1 OFFSET 2;", dj_organizer_analysis::ENGINE),
        )
        .unwrap();
    drop(db);

    let total = |kind: &str| {
        f.ok("tracks", json!({"review": kind}))["total"]
            .as_i64()
            .unwrap()
    };
    assert_eq!(
        [
            total(""),
            total("any"),
            total("key"),
            total("grid"),
            total("bpm")
        ],
        [3, 2, 1, 1, 1]
    );
    let guess = f.ok("tracks", json!({"review": "key"}))["rows"][0].clone();
    assert_eq!(
        (guess["guess"].as_bool(), guess["key_source"].as_str()),
        (Some(true), Some("detected"))
    );

    let set = f.ok("build_set", json!({"tracks": 3}));
    let guesses = set["slots"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["guess"] == true)
        .count();
    assert_eq!(guesses, 1);
    let set = f.ok("build_set", json!({"tracks": 2, "trusted_keys": true}));
    assert_eq!(set["untrusted"], 1);
    assert!(
        set["slots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["guess"] == false)
    );
}

#[test]
fn a_set_is_built_swapped_and_saved() {
    let f = Fixture::new();
    for i in 0..5 {
        wav(&f.path(&format!("music/{i}.wav")), 61, 140.0, i);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let why = f.refused("build_set", json!({"tracks": 3}));
    assert!(why.contains("Analyse"), "{why}");
    let rows = f.ok("tracks", json!({}))["rows"].clone();
    for (i, row) in rows.as_array().unwrap().iter().enumerate() {
        f.ok(
            "edit_track",
            json!({"id": row["id"], "bpm": 140.0 + i as f64, "key": format!("{}A", 8 + i.min(3))}),
        );
    }

    let set = f.ok("build_set", json!({"tracks": 3}));
    let slots = set["slots"].as_array().unwrap();
    assert_eq!(slots.len(), 3);
    assert!(slots[1]["reason"].as_str().unwrap().contains("BPM"));
    // Swap the second: what is offered fits between the others.
    let ids: Vec<&Value> = slots.iter().map(|s| &s["id"]).collect();
    let others = f.ok(
        "set_search",
        json!({"recipe": {"tracks": 3}, "ids": ids, "place": "replace", "position": 2}),
    )["rows"]
        .clone();
    assert_eq!(others.as_array().unwrap().len(), 2);
    assert!(!ids.contains(&&others[0]["id"]));
    assert!(others[0]["reason"].as_str().unwrap().contains("BPM"));

    f.ok("save_set", json!({"name": "Night", "ids": ids}));
    f.refused("save_set", json!({"name": "night", "ids": ids}));
    let list = f.ok("playlists", Value::Null)[0].clone();
    let saved = f.ok("playlist", json!({"id": list["id"]}));
    assert_eq!(saved["tracks"][2]["id"], slots[2]["id"]);
}

#[test]
fn a_missing_master_folder_is_said_and_never_created_unasked() {
    let f = Fixture::new();
    let gone = f.path("nowhere");
    assert_eq!(f.ok("set_home", json!({"path": gone}))["missing"], true);
    assert!(!gone.exists());
    fs::remove_dir_all(f.path("DJ")).unwrap();
    let state = f.ok("state", Value::Null);
    assert_eq!(
        (state["home_exists"].as_bool(), state["tracks"].as_i64()),
        (Some(false), Some(0))
    );
    for (cmd, args) in [
        ("scan", json!({"folders": ["/nonexistent"]})),
        ("duplicates", json!({})),
        ("plan", json!({})),
        ("analyze", json!({})),
        ("import_playlists", json!({"folders": ["/nonexistent"]})),
        ("undo", json!({"run": 1})),
    ] {
        let why = f.refused(cmd, args);
        assert!(why.contains("not there"), "{cmd}: {why}");
    }
    assert_eq!(f.ok("tracks", json!({}))["total"], 0);
    assert_eq!(f.ok("playlists", Value::Null), json!([]));
    assert!(!f.path("DJ").exists());
    // A missing parent is a missing drive or a typing error.
    f.refused(
        "set_home",
        json!({"path": f.path("no/such"), "create": true}),
    );
    f.ok("set_home", json!({"path": gone, "create": true}));
    assert!(gone.is_dir());
    let again = App::new(
        f.path("config.json"),
        Box::new(Fake::default()),
        Box::new(Mute::default()),
    );
    assert_eq!(again.layout().root(), gone, "the choice is remembered");
}

#[test]
fn folders_are_listed_for_the_chooser() {
    let f = Fixture::new();
    fs::create_dir_all(f.path("music/.hidden")).unwrap();
    fs::create_dir_all(f.path("music/b")).unwrap();
    fs::write(f.path("music/a.txt"), "").unwrap();
    let list = f.ok("folders", json!({"path": f.path("music")}));
    assert_eq!(list["folders"].as_array().unwrap().len(), 1);
    assert_eq!(list["folders"][0]["name"], "b");
    f.refused("folders", json!({"path": "relative"}));
    let up = f.ok("folders", json!({"path": list["parent"]}));
    assert_eq!(up["path"], list["parent"]);
}

#[test]
fn cancel_stops_and_one_job_runs_at_a_time() {
    let f = Fixture::new();
    wav(&f.path("music/one.wav"), 61, 140.0, 1);
    let mut inside = None;
    let out = f
        .app
        .dispatch("scan", json!({"folders": [f.path("music")]}), &mut |_| {
            inside = Some(f.run("duplicates", json!({})));
            f.ok("cancel", Value::Null);
        })
        .unwrap();
    assert_eq!(out["cancelled"], true);
    assert!(inside.unwrap().unwrap_err().contains("still running"));
    // The job is free again, and what was read stays.
    assert_eq!(
        f.ok("scan", json!({"folders": [f.path("music")]}))["found"],
        1
    );
}

#[test]
fn an_interrupted_run_is_reported_at_the_next_start() {
    let f = Fixture::new();
    wav(&f.path("music/one.wav"), 61, 140.0, 1);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let db = dj_organizer_core::Library::open(&f.path("DJ/.dj-organizer/library.db")).unwrap();
    db.conn()
        .execute(
            "INSERT INTO runs(kind, started_at, state) VALUES ('organize', 0, 'applying')",
            [],
        )
        .unwrap();
    drop(db);
    let app = App::new(
        f.path("config.json"),
        Box::new(Fake::default()),
        Box::new(Mute::default()),
    );
    let state = app.dispatch("state", Value::Null, &mut |_| {}).unwrap();
    assert!(
        state["notes"][0].as_str().unwrap().contains("interrupted"),
        "{state}"
    );
    app.dispatch("dismiss_notes", Value::Null, &mut |_| {})
        .unwrap();
    let state = app.dispatch("state", Value::Null, &mut |_| {}).unwrap();
    assert_eq!(state["notes"], json!([]));
}

/// A made-up stick whose one partition is mounted at `mounts`; none means unseen content.
fn stick(mounts: Vec<PathBuf>, filesystem: bool) -> Drive {
    let volume = |device: &str| Volume {
        device: device.into(),
        object: format!("/blocks{device}"),
        ..Volume::default()
    };
    let mut part = volume("/dev/sdx1");
    if filesystem {
        part.usage = "filesystem".into();
        part.kind = "vfat".into();
        part.mounts = mounts;
    }
    Drive {
        identity: Identity {
            device: "/dev/sdx".into(),
            device_number: 1,
            block_object: "/blocks/dev/sdx".into(),
            drive_object: "/drives/x".into(),
            serial: "MADEUP".into(),
            size: 64 << 30,
            sequence: 1,
        },
        vendor: "Made".into(),
        model: "Up".into(),
        bus: "usb".into(),
        removable: true,
        system: false,
        read_only: false,
        sector_size: 512,
        can_power_off: true,
        sibling: String::new(),
        table: None,
        volumes: vec![volume("/dev/sdx"), part],
    }
}

#[test]
fn an_export_or_unseen_content_needs_the_flag() {
    let dir = tempfile::tempdir().unwrap();
    let open = stick(vec![dir.path().to_owned()], true);
    assert_eq!(precious(&open), None);
    fs::create_dir(dir.path().join("PIONEER")).unwrap();
    assert!(precious(&open).unwrap().contains("rekordbox"));
    assert!(
        precious(&stick(vec![], true))
            .unwrap()
            .contains("not mounted")
    );
    assert_eq!(precious(&stick(vec![], false)), None);
}

#[test]
fn a_page_request_cannot_format_without_the_typed_name_and_flag() {
    let f = Fixture::new();
    *f.disks.drives.lock().unwrap() = vec![stick(vec![], true)];
    let request = |token: &Value, device: &str, typed: &str, flag: bool| json!({"token": token, "device": device, "typed": typed, "label": "GIG", "erase_export": flag});
    // Nothing was shown yet.
    f.refused("format", request(&json!(1), "/dev/sdx", "sdx", true));
    let token = f.ok("usb_drives", Value::Null)["token"].clone();
    for typed in ["", "sdy", "/dev/sdx", "SDX", "sd"] {
        f.refused("format", request(&token, "/dev/sdx", typed, true));
    }
    f.refused("format", request(&token, "/dev/sdy", "sdy", true));
    f.refused("format", request(&json!(999), "/dev/sdx", "sdx", true));
    let why = f.refused("format", request(&token, "/dev/sdx", "sdx", false));
    assert!(why.contains("not mounted"), "{why}");
    let mut bad_label = request(&token, "/dev/sdx", "sdx", true);
    bad_label["label"] = json!("much too long a label");
    f.refused("format", bad_label);
    assert!(f.disks.erased.lock().unwrap().is_empty());

    f.ok("format", request(&token, "/dev/sdx", "sdx", true));
    assert_eq!(*f.disks.erased.lock().unwrap(), ["/dev/sdx GIG"]);
    // One approval, one format.
    f.refused("format", request(&token, "/dev/sdx", "sdx", true));
    assert_eq!(f.disks.erased.lock().unwrap().len(), 1);
}

#[test]
fn a_drive_that_changed_or_is_refused_is_not_formatted() {
    let f = Fixture::new();
    let format = |token: &Value| json!({"token": token, "device": "/dev/sdx", "typed": "sdx", "label": "GIG", "erase_export": true});

    // Plugged in again after it was shown.
    *f.disks.drives.lock().unwrap() = vec![stick(vec![], false)];
    let token = f.ok("usb_drives", Value::Null)["token"].clone();
    f.disks.drives.lock().unwrap()[0].identity.sequence = 2;
    assert!(f.refused("format", format(&token)).contains("changed"));

    // Content that appeared after it was shown needs the box too.
    *f.disks.drives.lock().unwrap() = vec![stick(vec![], false)];
    let token = f.ok("usb_drives", Value::Null)["token"].clone();
    *f.disks.drives.lock().unwrap() = vec![stick(vec![], true)];
    let mut unticked = format(&token);
    unticked["erase_export"] = json!(false);
    f.refused("format", unticked);

    // A system drive stays refused whatever is typed.
    let mut system = stick(vec![], false);
    system.system = true;
    *f.disks.drives.lock().unwrap() = vec![system];
    let shown = f.ok("usb_drives", Value::Null);
    assert!(
        shown["drives"][0]["refused"]
            .as_str()
            .unwrap()
            .contains("system")
    );
    f.refused("format", format(&shown["token"]));
    assert!(f.disks.erased.lock().unwrap().is_empty());
}

#[test]
fn eject_takes_only_an_allowed_drive_from_the_shown_list() {
    let f = Fixture::new();
    let request = |token: &Value, device: &str| json!({"token": token, "device": device});
    *f.disks.drives.lock().unwrap() = vec![stick(vec!["/run/media/dj/STICK".into()], true)];
    f.refused("eject", request(&json!(1), "/dev/sdx"));
    let shown = f.ok("usb_drives", Value::Null);
    assert_eq!(shown["drives"][0]["no_eject"], Value::Null);
    let token = shown["token"].clone();
    f.refused("eject", request(&json!(999), "/dev/sdx"));
    f.refused("eject", request(&token, "/dev/sdy"));
    let job = f.app.job("Writing the stick", Stop::KeepWindow).unwrap();
    let why = f.refused("eject", request(&token, "/dev/sdx"));
    assert!(why.contains("still running"), "{why}");
    drop(job);
    assert!(f.disks.ejected.lock().unwrap().is_empty());

    let done = f.ok("eject", request(&token, "/dev/sdx"));
    assert_eq!(done["message"], "You can unplug it now.");
    assert_eq!(*f.disks.ejected.lock().unwrap(), ["/dev/sdx"]);
    // One listing, one attempt, also after a failure.
    f.refused("eject", request(&token, "/dev/sdx"));
    *f.disks.eject_fails.lock().unwrap() = true;
    let token = f.ok("usb_drives", Value::Null)["token"].clone();
    assert!(
        f.refused("eject", request(&token, "/dev/sdx"))
            .contains("still busy")
    );
    f.refused("eject", request(&token, "/dev/sdx"));
    assert_eq!(f.disks.ejected.lock().unwrap().len(), 2);
}

#[test]
fn a_drive_that_may_not_be_ejected_is_said_and_left_alone() {
    let f = Fixture::new();
    *f.disks.drives.lock().unwrap() = vec![stick(vec![f.path("DJ")], true)];
    let shown = f.ok("usb_drives", Value::Null);
    let said = shown["drives"][0]["no_eject"].as_str().unwrap();
    assert!(said.contains("in use at"), "{said}");
    let why = f.refused(
        "eject",
        json!({"token": shown["token"], "device": "/dev/sdx"}),
    );
    assert!(why.contains("Nothing was ejected"), "{why}");
    assert!(f.disks.ejected.lock().unwrap().is_empty());
}

#[test]
fn export_needs_playlists_and_a_real_stick() {
    let f = Fixture::new();
    f.refused("export", json!({"playlists": [], "mount": "/run/media/x"}));
    f.refused("export", json!({"playlists": [1], "mount": f.path("DJ")}));
}

#[test]
fn cancel_stops_a_scan_while_it_looks_for_music() {
    let f = Fixture::new();
    wav(&f.path("old/one.wav"), 61, 140.0, 1);
    f.ok("scan", json!({"folders": [f.path("old")]}));
    for i in 0..50 {
        fs::create_dir_all(f.path(&format!("big/{i}"))).unwrap();
    }
    wav(&f.path("big/two.wav"), 61, 140.0, 2);
    let mut steps = Vec::new();
    let done = f
        .app
        .dispatch("scan", json!({"folders": [f.path("big")]}), &mut |p| {
            steps.push(p.step);
            f.ok("cancel", Value::Null);
        })
        .unwrap();
    assert_eq!(done["cancelled"], true, "{done}");
    assert_eq!(steps.len(), 1, "{steps:?}");
    assert!(
        steps[0].starts_with("Looking for music: 1 folder, 0 music files, "),
        "{steps:?}"
    );
    assert_eq!(f.ok("tracks", json!({}))["total"], 1);
    assert_eq!(f.ok("scan", json!({"folders": [f.path("big")]}))["read"], 1);
}

fn many(f: &Fixture, n: u32) {
    for i in 0..n {
        wav(
            &f.path(&format!("music/{}/{i}.wav", i % 2)),
            61,
            120.0 + f64::from(i),
            i,
        );
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
}

#[test]
fn rows_arrive_as_they_are_analysed_and_carry_a_waveform() {
    let f = Fixture::new();
    many(&f, 3);
    assert!(f.ok("tracks", json!({}))["rows"][0]["wave"].is_null());
    let mut rows = Vec::new();
    let done = f
        .app
        .dispatch("analyze", json!({}), &mut |p| rows.extend(p.row))
        .unwrap();
    assert_eq!(done["done"], 3, "{done}");
    assert_eq!(rows.len(), 3);
    let table = f.ok("tracks", json!({}));
    for row in table["rows"].as_array().unwrap() {
        assert_eq!(row["wave"].as_str().unwrap().len(), 2400);
        let live = rows.iter().find(|r| r["id"] == row["id"]).unwrap();
        assert_eq!(live["bpm"], row["bpm"]);
        assert_eq!(live["wave"], row["wave"]);
    }
    let db = f.path("DJ/.dj-organizer/library.db");
    let db = dj_organizer_core::rusqlite::Connection::open(db).unwrap();
    let measured: i64 = db
        .query_row(
            "SELECT count(*) FROM waveforms WHERE lufs BETWEEN -60 AND 0 AND peak_db BETWEEN -20 AND 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(measured, 3);
    // The last one sent has the rank among all of them, as the table does.
    let last = rows.last().unwrap();
    let same = table["rows"].as_array().unwrap();
    let in_table = same.iter().find(|r| r["id"] == last["id"]).unwrap();
    assert_eq!(last["energy"], in_table["energy"]);
    assert_eq!(f.ok("analysis_choices", Value::Null)["new"], 0);
}

#[test]
fn an_expected_range_and_one_folder_can_be_chosen() {
    let f = Fixture::new();
    wav(&f.path("music/fast/a.wav"), 61, 155.0, 1);
    wav(&f.path("music/fast/more/b.wav"), 61, 128.0, 2);
    wav(&f.path("music/slow/c.wav"), 61, 128.0, 3);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let choices = f.ok("analysis_choices", Value::Null);
    assert_eq!(choices["new"], 3);
    let folders = choices["folders"].as_array().unwrap();
    assert_eq!(folders.len(), 3, "{choices}");
    let fast = &folders[0];
    assert_eq!(
        (
            fast["path"].as_str(),
            fast["new"].as_u64(),
            fast["all"].as_u64()
        ),
        (
            Some(dj_organizer_core::paths::plain(f.path("music/fast").to_str().unwrap()).as_str()),
            Some(2),
            Some(2)
        )
    );
    f.refused("analyze", json!({"from": 145}));
    let why = f.refused("analyze", json!({"from": 165, "to": 145}));
    assert!(why.contains("lower one first"), "{why}");
    let done = f.ok(
        "analyze",
        json!({"folder": fast["id"], "from": 145, "to": 165}),
    );
    assert_eq!(done["total"], 2, "{done}");
    let rows = f.ok("tracks", json!({"sort": "title"}))["rows"].clone();
    assert!(
        (rows[0]["bpm"].as_f64().unwrap() - 155.0).abs() < 1.0,
        "{rows}"
    );
    assert!(
        (rows[1]["bpm"].as_f64().unwrap() - 128.0).abs() < 1.0,
        "{rows}"
    );
    let note = rows[1]["review"].as_str().unwrap();
    assert!(note.contains("is outside the expected 145-165"), "{note}");
    assert!(rows[2]["bpm"].is_null());
    // One track again, without a range: the note goes.
    f.ok("analyze", json!({"ids": [rows[1]["id"]]}));
    let again = f.ok("tracks", json!({"sort": "title"}))["rows"][1].clone();
    assert!(!again["review"].to_string().contains("expected"), "{again}");
    let ids = f.ok("track_ids", json!({"sort": "title"}));
    assert_eq!(ids.as_array().unwrap().len(), 3);
    assert_eq!(ids[1], rows[1]["id"]);
}

#[test]
fn a_library_without_waveforms_can_be_read_and_counts_them_as_new() {
    let f = Fixture::new();
    wav(&f.path("music/click.wav"), 61, 128.0, 1);
    f.ok("scan", json!({"folders": [f.path("music")]}));
    f.ok("analyze", json!({}));
    let db = dj_organizer_core::rusqlite::Connection::open(f.path("DJ/.dj-organizer/library.db"));
    db.unwrap().execute("DROP TABLE waveforms", []).unwrap();
    assert!(f.ok("tracks", json!({}))["rows"][0]["wave"].is_null());
    assert_eq!(f.ok("analysis_choices", Value::Null)["new"], 1);
    assert_eq!(f.ok("analyze", json!({}))["done"], 1);
}

#[test]
fn analyses_queue_up_and_jobs_that_move_files_wait() {
    let f = Fixture::new();
    many(&f, 3);
    let ids = f.ok("track_ids", json!({}));
    let mut seen = 0;
    let done = f
        .app
        .dispatch("analyze", json!({"ids": [ids[0]]}), &mut |p| {
            // The calls that bring a finished track.
            if p.row.is_none() {
                return;
            }
            seen += 1;
            if seen > 1 {
                return;
            }
            assert_eq!(p.waiting, 0);
            let queued = f.ok("analyze", json!({"ids": [ids[1]]}));
            assert_eq!(queued, json!({"queued": true, "waiting": 1}));
            assert_eq!(f.ok("analyze", json!({"ids": [ids[2]]}))["waiting"], 2);
            for (cmd, args) in [
                ("duplicates", json!({})),
                ("plan", json!({})),
                ("undo", json!({"run": 1})),
                ("purge", json!({"run": 1, "typed": "1"})),
                ("import_playlists", json!({"folders": [f.path("music")]})),
            ] {
                let why = f.refused(cmd, args);
                assert_eq!(
                    why, "Analysing is still running. Wait for it to end.",
                    "{cmd}"
                );
            }
            // A scan and a correction run beside it.
            assert_eq!(
                f.ok("scan", json!({"folders": [f.path("music")]}))["found"],
                3
            );
            f.ok("edit_track", json!({"id": ids[1], "key": "3B"}));
        })
        .unwrap();
    assert_eq!((done["done"].as_i64(), seen), (Some(3), 3), "{done}");
    assert_eq!(f.ok("analysis_choices", Value::Null)["new"], 0);
    // The lock is given back.
    f.ok("plan", json!({}));
}

#[test]
fn cancel_empties_the_queue() {
    let f = Fixture::new();
    many(&f, 3);
    let ids = f.ok("track_ids", json!({}));
    let done = f
        .app
        .dispatch("analyze", json!({"ids": [ids[0]]}), &mut |p| {
            if p.row.is_none() {
                return;
            }
            f.ok("analyze", json!({"ids": [ids[1]]}));
            f.ok("cancel", json!({"what": "analyze"}));
        })
        .unwrap();
    assert_eq!(
        (done["done"].as_i64(), done["cancelled"].as_bool()),
        (Some(1), Some(true)),
        "{done}"
    );
    assert_eq!(f.ok("analysis_choices", Value::Null)["new"], 2);
    let next = f.ok("analyze", json!({}));
    assert_eq!(
        (next["done"].as_i64(), next["cancelled"].as_bool()),
        (Some(2), Some(false))
    );
}

#[test]
fn a_new_master_folder_with_music_is_offered_for_a_scan() {
    let f = Fixture::new();
    wav(&f.path("full/one.wav"), 61, 140.0, 1);
    fs::create_dir(f.path("none")).unwrap();
    assert_eq!(
        f.ok("set_home", json!({"path": f.path("none")}))["offer_scan"],
        false
    );
    assert_eq!(
        f.ok("set_home", json!({"path": f.path("full")}))["offer_scan"],
        true
    );
    f.ok("scan", json!({"folders": [f.path("full")]}));
    assert_eq!(
        f.ok("set_home", json!({"path": f.path("full")}))["offer_scan"],
        false
    );
}

#[cfg(windows)]
#[test]
fn above_the_drives_is_their_list() {
    let f = Fixture::new();
    let c = f.ok("folders", json!({"path": r"C:\"}));
    assert_eq!(c["path"], r"C:\");
    // The page asks for "/" when it knows no better place.
    for top in [c["parent"].clone(), json!("/"), json!("/mnt")] {
        let list = f.ok("folders", json!({"path": top}));
        assert_eq!(list["parent"], Value::Null);
        let drives = list["folders"].as_array().unwrap();
        assert!(drives.iter().any(|d| d["path"] == r"C:\"), "{list}");
    }
    let shown = f.ok("folders", json!({"path": f.path("music")}));
    assert!(!shown.to_string().contains("?"), "{shown}");
}

/// Two scanned tracks, "one" before "two" in the list, and an empty folder `out`.
fn two_to_copy() -> (Fixture, Vec<i64>) {
    let f = Fixture::new();
    wav(&f.path("music/one.wav"), 61, 140.0, 1);
    wav(&f.path("music/two.wav"), 61, 140.0, 2);
    fs::create_dir(f.path("out")).unwrap();
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let ids = serde_json::from_value(f.ok("track_ids", json!({}))).unwrap();
    (f, ids)
}

fn copy_args(f: &Fixture, ids: &[i64]) -> Value {
    json!({
        "ids": ids, "name": "Friday", "to": f.path("out"),
        "rekordbox": true, "numbered": true, "there": null,
    })
}

#[test]
fn export_files_writes_the_folder_in_the_order_asked() {
    let (f, ids) = two_to_copy();
    let before = files_below(&f.path("music"));
    let asked = [ids[1], ids[0], 999, ids[1]];
    let done = f.ok("export_files", copy_args(&f, &asked));
    let folder = f.path("out/Friday");
    assert_eq!(done["folder"], crate::show_path(&folder));
    assert_eq!(done["files"], 2);
    assert_eq!(done["left"][0]["name"], "track 999");
    assert_eq!(done["list"], crate::show_path(&folder.join("Friday.m3u8")));
    let list = fs::read_to_string(folder.join("Friday.m3u8")).unwrap();
    assert_eq!(
        list,
        "#EXTM3U\n#EXTINF:61,two\n01 - two.wav\n#EXTINF:61,one\n02 - one.wav\n\
         #EXTINF:61,two\n01 - two.wav\n"
    );
    assert_eq!(files_below(&f.path("music")), before);
    // The copies are the files as they are: no analysis goes with them.
    assert_eq!(fs::read(folder.join("01 - two.wav")).unwrap(), before[1].1);
}

#[test]
fn export_files_refuses_what_the_page_may_not_ask() {
    let (f, ids) = two_to_copy();
    let ask = |key: &str, value: Value| {
        let mut args = copy_args(&f, &ids);
        args[key] = value;
        f.refused("export_files", args)
    };
    ask("ids", json!([]));
    ask("ids", json!([-5, 999]));
    ask("to", json!("out"));
    ask("to", json!(f.path("out/nowhere")));
    ask("to", json!(f.path("DJ/.dj-organizer")));
    ask("there", json!("E:\\a\n#b"));
    assert!(files_below(&f.path("out")).is_empty());
    let mut args = copy_args(&f, &ids);
    args["name"] = json!("../../up/\nx");
    let done = f.ok("export_files", args);
    assert_eq!(done["folder"], crate::show_path(&f.path("out/_._.._up_x")));
}

#[test]
fn export_files_runs_beside_a_scan_and_refuses_beside_the_rest() {
    let (f, ids) = two_to_copy();
    let args = copy_args(&f, &ids);
    {
        let _scan = f.app.scan_job().unwrap();
        f.ok("export_files", args.clone());
    }
    {
        let _other = f.app.job("Moving files", Stop::No).unwrap();
        let why = f.refused("export_files", args.clone());
        assert!(why.contains("Moving files is still running"), "{why}");
    }
    let mut asked = false;
    f.app
        .dispatch("export_files", args.clone(), &mut |_| {
            asked = true;
            // What moves files or writes a stick waits for the copies; a second copy too.
            for (cmd, a) in [("plan", json!({})), ("export_files", args.clone())] {
                let why = f.refused(cmd, a);
                assert!(why.contains("Copying files is still running"), "{why}");
            }
            assert!(f.app.keeps_window_open());
        })
        .unwrap();
    assert!(asked);
}

#[test]
fn export_files_is_stopped_by_its_own_cancel_only() {
    let (f, ids) = two_to_copy();
    let stop = |what: &str| {
        f.app
            .dispatch("export_files", copy_args(&f, &ids), &mut |p| {
                if p.done == 1 {
                    f.ok("cancel", json!({"what": what}));
                }
            })
            .unwrap()
    };
    assert_eq!(stop("files"), json!({"cancelled": true}));
    assert!(files_below(&f.path("out")).is_empty());
    assert!(!f.path("out/Friday").exists());
    assert_eq!(stop("scan")["files"], 2);
    assert_eq!(stop("analyze")["files"], 2);
}
