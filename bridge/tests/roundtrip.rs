//! Does our bpm, key and first beat reach the stick unchanged? The stick is a plain folder and
//! is read back with rekordcrate, which shares no code with the writer.

use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use binrw::BinRead;
use fallible_iterator::FallibleIterator;
use rekordcrate::{
    anlz::{ANLZ, Content},
    pdb::{DatabaseType, Key, PlaylistEntry, PlaylistTreeNode, Track, io::Database},
};
use serde_json::{Value, json};

/// Kicks at 120 BPM from 0: never what the tests ask for, so a detected value shows.
fn wav(path: &Path, seconds: u32, tone: f32) {
    const RATE: u32 = 22_050;
    let samples = RATE * seconds;
    let mut out = Vec::new();
    out.extend(b"RIFF");
    out.extend((36 + samples * 2).to_le_bytes());
    out.extend(b"WAVEfmt ");
    out.extend(16u32.to_le_bytes());
    out.extend([1, 0, 1, 0]);
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * 2).to_le_bytes());
    out.extend([2, 0, 16, 0]);
    out.extend(b"data");
    out.extend((samples * 2).to_le_bytes());
    for i in 0..samples {
        let t = i as f32 / RATE as f32;
        let kick = (t * tone * std::f32::consts::TAU).sin() * (-(t % 0.5) * 30.0).exp();
        out.extend(((kick * 25_000.0) as i16).to_le_bytes());
    }
    fs::write(path, out).unwrap();
}

fn run(request: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_dj-organizer-cdj"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(request.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let lines = String::from_utf8(out.stdout).unwrap();
    let last: Value = serde_json::from_str(lines.lines().last().unwrap()).unwrap();
    assert_eq!(out.status.success(), last["event"] == "result", "{last}");
    last
}

struct Written {
    bpm_x100: u32,
    key: String,
    analysis: String,
    size: u32,
    file: String,
}

/// Playlist name to its tracks in order, from `export.pdb`.
fn pdb(mount: &Path) -> HashMap<String, Vec<Written>> {
    let file = File::open(mount.join("PIONEER/rekordbox/export.pdb")).unwrap();
    let mut db = Database::open_non_persistent(file, DatabaseType::Plain).unwrap();
    let keys: HashMap<_, _> = db
        .iter_rows::<Key>()
        .unwrap()
        .map(|k| Ok((k.id, k.name.to_string())))
        .collect()
        .unwrap();
    let tracks: HashMap<_, _> = db
        .iter_rows::<Track>()
        .unwrap()
        .map(|t| {
            let analysis = t.offsets.analyze_path.to_string();
            Ok((
                t.id,
                (
                    t.tempo,
                    t.key_id,
                    analysis,
                    t.file_size,
                    t.offsets.file_path.to_string(),
                ),
            ))
        })
        .collect()
        .unwrap();
    let mut entries: Vec<_> = db
        .iter_rows::<PlaylistEntry>()
        .unwrap()
        .map(|e| Ok((e.playlist_id, e.entry_index, e.track_id)))
        .collect()
        .unwrap();
    entries.sort_by_key(|e| e.1);
    let nodes: Vec<_> = db
        .iter_rows::<PlaylistTreeNode>()
        .unwrap()
        .map(|n| Ok((n.id, n.name.to_string())))
        .collect()
        .unwrap();
    let written = |id| {
        let (bpm_x100, key, analysis, size, file) = tracks[&id].clone();
        Written {
            bpm_x100,
            key: keys.get(&key).cloned().unwrap_or_default(),
            analysis,
            size,
            file,
        }
    };
    nodes
        .into_iter()
        .map(|(id, name)| {
            let own = entries
                .iter()
                .filter(|e| e.0 == id)
                .map(|e| written(e.2))
                .collect();
            (name, own)
        })
        .collect()
}

/// (number, tempo x 100, ms) of every beat.
fn beats(mount: &Path, analysis: &str) -> Vec<(u16, u16, u32)> {
    let bytes = fs::read(mount.join(analysis.trim_start_matches('/'))).unwrap();
    let anlz = ANLZ::read(&mut Cursor::new(bytes)).unwrap();
    anlz.sections
        .iter()
        .find_map(|s| match &s.content {
            Content::BeatGrid(g) => Some(
                g.beats
                    .iter()
                    .map(|b| (b.beat_number, b.tempo, b.time))
                    .collect(),
            ),
            _ => None,
        })
        .unwrap()
}

/// (bpm, key, first downbeat in ms)
const WANTED: [(f64, &str, f64); 10] = [
    (120.0, "Am", 0.0),
    (128.0, "F#m", 100.0),
    (133.33, "C", 700.0),
    (140.5, "G#m", 1234.0),
    (150.0, "Dm", 1200.0),
    (155.07, "A#", 2111.0),
    (160.0, "B", 375.0),
    (99.99, "D#m", 1800.4),
    (174.0, "F", 999.0),
    (87.25, "C#m", 2750.0),
];

fn check(mount: &Path, got: &Written, (bpm, key, first): (f64, &str, f64)) {
    assert_eq!(got.bpm_x100, (bpm * 100.0).round() as u32);
    assert_eq!(got.key, key);
    let grid = beats(mount, &got.analysis);
    assert!(grid.iter().all(|b| u32::from(b.1) == got.bpm_x100));
    let interval = 60_000.0 / bpm;
    let (number, _, ms) = *grid
        .iter()
        .min_by_key(|b| (f64::from(b.2) - first).abs().round() as u32)
        .unwrap();
    assert!(
        (f64::from(ms) - first).abs() <= 1.5,
        "{bpm}: {ms} is not {first}"
    );
    assert_eq!(number, 1, "{bpm}: beat 1 of the bar moved");
    for (i, b) in grid.iter().enumerate() {
        let want = f64::from(grid[0].2) + i as f64 * interval;
        assert!((f64::from(b.2) - want).abs() <= 1.5);
        assert_eq!(b.0, (grid[0].0 - 1 + (i % 4) as u16) % 4 + 1);
    }
}

fn make_tracks(dir: &Path) -> (Vec<PathBuf>, Vec<Value>) {
    WANTED
        .iter()
        .enumerate()
        .map(|(i, (bpm, key, first))| {
            let path = dir.join(format!("Čas {i} & Žar.wav"));
            wav(&path, 20 + i as u32, 180.0 + i as f32 * 20.0);
            let track = json!({"path": path, "bpm": bpm, "key": key, "first_beat_ms": first});
            (path, track)
        })
        .unzip()
}

#[test]
fn our_grid_and_key_reach_both_databases_and_other_playlists_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (music, mount) = (dir.path().join("music"), dir.path().join("stick"));
    let (first_data, second_data) = (dir.path().join("data"), dir.path().join("data2"));
    fs::create_dir_all(&music).unwrap();
    fs::create_dir_all(&mount).unwrap();
    let (paths, tracks) = make_tracks(&music);
    let all: Vec<usize> = (0..10).collect();
    let request = json!({
        "op": "export", "mount": mount, "data_dir": first_data, "tracks": tracks,
        "playlists": [
            {"name": "Rising / 1", "tracks": all},
            {"name": "Twice", "tracks": [3, 1, 3]},
        ],
    });
    let result = run(&request)["result"].take();
    assert_eq!(result["warnings"], json!([]));

    let stick = pdb(&mount);
    for (i, got) in stick["Rising / 1"].iter().enumerate() {
        check(&mount, got, WANTED[i]);
        let size = fs::metadata(&paths[i]).unwrap().len();
        assert_eq!(u64::from(got.size), size);
        let copy = mount.join(got.file.trim_start_matches('/'));
        assert_eq!(fs::read(copy).unwrap(), fs::read(&paths[i]).unwrap());
        let row = result["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["path"] == got.file);
        let row = row.expect("in exportLibrary.db");
        assert_eq!(row["bpm_x100"], got.bpm_x100);
        assert_eq!(row["key"], got.key);
        assert_eq!(row["analysis_path"], got.analysis);
        assert_eq!(row["size"], size);
    }
    let twice: Vec<_> = stick["Twice"].iter().map(|t| t.bpm_x100).collect();
    assert_eq!(twice, [14050, 12800, 14050]);

    // The same stick on a second computer (new data folder): one playlist changes, with a
    // corrected grid for a track that is already there.
    let mut moved = tracks[1].clone();
    moved["first_beat_ms"] = json!(1037.5);
    moved["bpm"] = json!(129.0);
    let request = json!({
        "op": "export", "mount": mount, "data_dir": second_data,
        "tracks": [moved, tracks[0]],
        "playlists": [{"name": "Twice", "tracks": [0, 1]}],
    });
    run(&request);
    let after = pdb(&mount);
    assert_eq!(after.len(), 2);
    assert_eq!(after["Rising / 1"].len(), 10);
    assert_eq!(after["Twice"].len(), 2);
    check(&mount, &after["Twice"][0], (129.0, "F#m", 1037.5));
    for (i, got) in after["Rising / 1"]
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != 1)
    {
        check(&mount, got, WANTED[i]);
        assert!(mount.join(got.file.trim_start_matches('/')).is_file());
    }
    assert_eq!(
        after["Twice"][0].file, after["Rising / 1"][1].file,
        "copied twice"
    );
}

/// (hot cue number or 0, ms) of every cue in the `.EXT` file.
fn cues(mount: &Path, analysis: &str) -> Vec<(u32, u32)> {
    let ext = mount
        .join(analysis.trim_start_matches('/'))
        .with_extension("EXT");
    let bytes = fs::read(ext).unwrap();
    let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    // By hand: rekordcrate 0.4 reads past the end of a cue that has no comment.
    let mut found = Vec::new();
    let mut section = number(4) as usize;
    while section < bytes.len() {
        let end = section + number(section + 8) as usize;
        if &bytes[section..section + 4] == b"PCO2" {
            let mut cue = section + number(section + 4) as usize;
            while cue < end {
                assert_eq!(&bytes[cue..cue + 4], b"PCP2");
                found.push((number(cue + 12), number(cue + 20)));
                cue += number(cue + 8) as usize;
            }
        }
        section = end;
    }
    found.sort_unstable();
    found
}

/// Cues somebody set on the stick, in rekordbox or on a player, survive a new export.
#[test]
fn cues_on_the_stick_stay() {
    let dir = tempfile::tempdir().unwrap();
    let (mount, song) = (dir.path().join("stick"), dir.path().join("a.wav"));
    fs::create_dir(&mount).unwrap();
    wav(&song, 20, 200.0);
    let request = |data: &str, first: f64| {
        json!({
            "op": "export", "mount": mount, "data_dir": dir.path().join(data),
            "tracks": [{"path": song, "bpm": 120.0, "key": "Am", "first_beat_ms": first}],
            "playlists": [{"name": "P", "tracks": [0]}],
        })
    };
    run(&request("one", 700.0));
    let got = &pdb(&mount)["P"][0];
    assert_eq!(cues(&mount, &got.analysis), []);
    let service = backend::service::BackendService::new(dir.path().join("dj")).unwrap();
    let edits = json!({
        "usbRoot": mount, "usbAnalysisPathRaw": got.analysis, "usbMediaPathRaw": got.file,
        "durationMs": 20_000,
        "cues": [{"positionMs": 1700}, {"positionMs": 5200, "memory": true, "name": "drop"}],
    });
    service
        .save_usb_track_analysis_edits_with_progress(
            serde_json::from_value(edits).unwrap(),
            |_, _, _: &str| (),
        )
        .unwrap();
    let set = cues(&mount, &got.analysis);
    assert!(
        set.iter().any(|c| c.0 > 0 && c.1 == 1700) && set.contains(&(0, 5200)),
        "{set:?}"
    );
    // The same computer, then one that never saw this stick.
    for (data, first) in [("one", 800.0), ("other", 900.0)] {
        run(&request(data, first));
        let got = &pdb(&mount)["P"][0];
        assert_eq!(cues(&mount, &got.analysis), set, "{data}");
        check(&mount, got, (120.0, "Am", first));
    }
}

/// The caller already counts the header frame of a LAME file, so nothing is added here.
#[test]
fn mp3_grid_is_written_as_given() {
    let dir = tempfile::tempdir().unwrap();
    let ffmpeg = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/click.mp3")).unwrap();
    let mut lame = ffmpeg.clone();
    let encoder = lame.windows(4).position(|w| w == b"Lavc").unwrap();
    lame[encoder..encoder + 4].copy_from_slice(b"LAME");
    for (name, bytes) in [("ffmpeg", ffmpeg), ("lame", lame)] {
        let mount = dir.path().join(name);
        fs::create_dir(&mount).unwrap();
        let mp3 = dir.path().join(format!("{name}.mp3"));
        fs::write(&mp3, bytes).unwrap();
        run(&json!({
            "op": "export", "mount": mount, "data_dir": dir.path().join("data"),
            "tracks": [{"path": mp3, "bpm": 120.0, "key": null, "first_beat_ms": 1050.0}],
            "playlists": [{"name": "P", "tracks": [0]}],
        }));
        let grid = beats(&mount, &pdb(&mount)["P"][0].analysis);
        assert!(
            grid.contains(&(1, 12_000, 1050)),
            "{name}: {:?}",
            &grid[..8]
        );
    }
}

#[test]
fn bad_requests_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mount = dir.path().join("stick");
    fs::create_dir(&mount).unwrap();
    let track = json!({"path": dir.path().join("none.wav"), "bpm": 120.0, "key": "Am", "first_beat_ms": 0.0});
    let base = json!({
        "op": "export", "mount": mount, "data_dir": dir.path().join("data"),
        "tracks": [track], "playlists": [{"name": "P", "tracks": [0]}],
    });
    let with = |pointer: &str, value: Value| {
        let mut r = base.clone();
        *r.pointer_mut(pointer).unwrap() = value;
        r
    };
    for request in [
        base.clone(),
        with("/playlists/0/tracks/0", json!(7)),
        with("/playlists/0/tracks", json!([])),
        with("/playlists/0/name", json!(" ")),
        with("/playlists", json!([])),
        with("/tracks/0/bpm", json!(0.0)),
        with("/tracks/0/first_beat_ms", json!(-1.0)),
        with("/tracks/0/path", json!("relative.wav")),
        with("/tracks/0/path", json!("/a\n/etc/passwd")),
        with("/mount", json!(dir.path().join("missing"))),
    ] {
        assert_eq!(run(&request)["event"], "error", "{request}");
    }
    // Only one of the two databases: the other must not be made up.
    let one = dir.path().join("one");
    fs::create_dir_all(one.join("PIONEER/rekordbox")).unwrap();
    fs::write(one.join("PIONEER/rekordbox/export.pdb"), b"x").unwrap();
    assert_eq!(run(&with("/mount", json!(one)))["event"], "error");
    assert_eq!(fs::read_dir(&mount).unwrap().count(), 0);
}
