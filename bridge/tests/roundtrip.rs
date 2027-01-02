//! Does our bpm, key and first beat reach the stick unchanged? The stick is a plain folder and
//! is read back with rekordcrate, which shares no code with the writer.

use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use backend::anlz::{AnlzCue, merge_cues_into_anlz, read_cues_from_anlz};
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

/// The four cue lists: (pad or 0, ms, whole entry), from `.DAT` and `.EXT`.
type Lists = Vec<(String, Vec<(u32, u32, Vec<u8>)>)>;

fn lists(mount: &Path, analysis: &str) -> Lists {
    let dat = mount.join(analysis.trim_start_matches('/'));
    let mut out = Vec::new();
    for file in [dat.clone(), dat.with_extension("EXT")] {
        let bytes = fs::read(&file).unwrap();
        let number = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(number(8) as usize, bytes.len());
        let mut section = number(4) as usize;
        while section < bytes.len() {
            let end = section + number(section + 8) as usize;
            let tag = String::from_utf8_lossy(&bytes[section..section + 4]);
            if tag == "PCOB" || tag == "PCO2" {
                let (count_at, time) = if tag == "PCO2" { (16, 20) } else { (18, 32) };
                let mut found = Vec::new();
                let mut cue = section + number(section + 4) as usize;
                while cue < end {
                    let next = cue + number(cue + 8) as usize;
                    let entry = bytes[cue..next].to_vec();
                    found.push((number(cue + 12), number(cue + time), entry));
                    cue = next;
                }
                let count = &bytes[section + count_at..section + count_at + 2];
                assert_eq!(count, (found.len() as u16).to_be_bytes());
                let kind = file.extension().unwrap().to_str().unwrap();
                out.push((format!("{kind} {tag} {}", number(section + 12)), found));
            }
            section = end;
        }
    }
    assert_eq!(out.len(), 6);
    out
}

/// What every list must hold for these (pad, ms).
fn expect(mount: &Path, analysis: &str, pads: &[(u32, u32)], memory: &[u32]) {
    for (list, cues) in lists(mount, analysis) {
        let got: Vec<_> = cues.iter().map(|c| (c.0, c.1)).collect();
        let memory: Vec<_> = memory.iter().map(|ms| (0, *ms)).collect();
        let want = if list.ends_with('1') { pads } else { &memory };
        assert_eq!(got, want, "{list}");
    }
}

fn cue(slot: u8, position_ms: u32, name: &str) -> Value {
    json!({"slot": slot, "position_ms": position_ms, "name": name, "color": 0xff_7a_a8})
}

struct Stick {
    dir: tempfile::TempDir,
    mount: PathBuf,
}

impl Stick {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mount = dir.path().join("stick");
        fs::create_dir(&mount).unwrap();
        wav(&dir.path().join("a.wav"), 20, 200.0);
        wav(&dir.path().join("b.wav"), 21, 300.0);
        Self { dir, mount }
    }

    fn send(&self, data: &str, song: &str, cues: &[Value]) -> (Written, Value) {
        let result = run(&json!({
            "op": "export", "mount": self.mount, "data_dir": self.dir.path().join(data),
            "tracks": [{"path": self.dir.path().join(song), "bpm": 120.0, "key": "Am",
                        "first_beat_ms": 700.0, "cues": cues}],
            "playlists": [{"name": song, "tracks": [0]}],
        }));
        let mut got = pdb(&self.mount).remove(song).unwrap();
        check(&self.mount, &got[0], (120.0, "Am", 700.0));
        (got.remove(0), result["result"].clone())
    }

    /// Kind, ms and name of the rows in `exportLibrary.db`, in their order.
    fn rows(&self, file: &str) -> Vec<(i64, u32, String)> {
        let db = self.mount.join("PIONEER/rekordbox/exportLibrary.db");
        let conn = backend::edb::open_edb_at(&db).unwrap();
        let all = backend::edb::read_content_cues(&conn).unwrap();
        let own = all.into_iter().find(|(path, _)| path == file).unwrap().1;
        own.into_iter()
            .map(|c| (c.kind, c.position_ms, c.comment))
            .collect()
    }

    /// What a player does: it changes only the two analysis files.
    fn play(&self, analysis: &str, edit: impl Fn(&[u8]) -> Vec<u8>) {
        let dat = self.mount.join(analysis.trim_start_matches('/'));
        for file in [dat.with_extension("EXT"), dat] {
            fs::write(&file, edit(&fs::read(&file).unwrap())).unwrap();
        }
    }
}

fn set(pad: u32, position_ms: u32) -> AnlzCue {
    AnlzCue {
        position_ms,
        hot_cue: pad,
        color_rgb: (1, 200, 3),
        ..AnlzCue::default()
    }
}

#[test]
fn cues_get_their_pads_and_follow_the_library() {
    let stick = Stick::new();
    // C lies after D, B is free, and two cues share a place.
    let long = "Š".repeat(40);
    let first = [
        cue(0, 700, "Mix in"),
        cue(2, 15_200, "Mix out"),
        cue(3, 9_100, &long),
        cue(7, 700, ""),
    ];
    let (got, result) = stick.send("one", "a.wav", &first);
    assert_eq!(result["kept"], json!([]));
    let pads = [(1, 700), (3, 15_200), (4, 9_100), (8, 700)];
    expect(&stick.mount, &got.analysis, &pads, &[700, 9_100, 15_200]);
    let rows = stick.rows(&got.file);
    let names: Vec<_> = rows.iter().map(|r| (r.0, r.1, r.2.as_str())).collect();
    let want = [
        (0, 700, "Mix in"),
        (0, 9_100, &long),
        (0, 15_200, "Mix out"),
        (1, 700, "Mix in"),
        (1, 15_200, "Mix out"),
        (1, 9_100, &long),
        (1, 700, ""),
    ];
    assert_eq!(names, want);
    let ext = stick
        .mount
        .join(got.analysis.trim_start_matches('/'))
        .with_extension("EXT");
    for c in read_cues_from_anlz(&fs::read(ext).unwrap()) {
        assert_eq!((c.color_id, c.color_code), (1, 1));
        assert_eq!(c.color_rgb, (0xde, 0x44, 0xcf));
    }

    // Moved, renamed and deleted in the library, from the same and another computer.
    for (data, at) in [("one", 800), ("two", 801), ("one", 802)] {
        stick.send(data, "b.wav", &[cue(1, 5_000, "x")]);
        let (got, _) = stick.send(data, "a.wav", &[cue(1, at, "New"), cue(2, 15_200, "End")]);
        let pads = [(2, at), (3, 15_200)];
        expect(&stick.mount, &got.analysis, &pads, &[at, 15_200]);
        assert_eq!(stick.rows(&got.file).len(), 4, "{data}");
        assert_eq!(stick.rows(&got.file)[3].2, "End");
    }
    let (got, _) = stick.send("two", "a.wav", &[]);
    expect(&stick.mount, &got.analysis, &[], &[]);
    assert_eq!(stick.rows(&got.file), []);
}

#[test]
fn cues_of_a_player_stay_byte_for_byte() {
    let stick = Stick::new();
    let ours = [
        cue(0, 700, "In"),
        cue(1, 4_700, "Drop"),
        cue(2, 15_200, "Out"),
    ];
    let (got, _) = stick.send("one", "a.wav", &ours);
    let (other, _) = stick.send("one", "b.wav", &ours);
    // On the player: B moved, H and a memory cue new, and the cue on A made a loop.
    let edit = |file: &[u8]| {
        let gone = HashSet::from([4_700]);
        let mut new =
            merge_cues_into_anlz(file, &gone, &[set(2, 5_001), set(8, 300), set(0, 9_999)]);
        for (tag, time, kind, end) in [(b"PCPT", 32, 28, 36), (b"PCP2", 20, 16, 24)] {
            for at in 0..new.len() - 56 {
                if &new[at..at + 4] == tag
                    && new[at + 12..at + 16] == [0, 0, 0, 1]
                    && new[at + time..at + time + 4] == 700u32.to_be_bytes()
                {
                    new[at + kind] = 2;
                    new[at + end..at + end + 4].copy_from_slice(&2_700u32.to_be_bytes());
                }
            }
        }
        new
    };
    stick.play(&got.analysis, edit);
    stick.play(&other.analysis, edit);
    let players = |analysis: &str| -> Lists {
        let mut all = lists(&stick.mount, analysis);
        for (_, cues) in &mut all {
            cues.retain(|c| [(1, 700), (2, 5_001), (8, 300), (0, 9_999)].contains(&(c.0, c.1)));
            // The place in the memory list may change.
            for c in cues.iter_mut().filter(|c| c.0 == 0 && &c.2[..4] == b"PCPT") {
                c.2[24..28].fill(0);
            }
        }
        all
    };
    let before = players(&got.analysis);
    assert!(before.iter().all(|l| !l.1.is_empty()));
    let untouched = lists(&stick.mount, &other.analysis);
    for data in ["one", "two", "one"] {
        let (got, result) = stick.send(data, "a.wav", &ours);
        assert_eq!(players(&got.analysis), before, "{data}");
        let pads = [(1, 700), (2, 5_001), (3, 15_200), (8, 300)];
        let memory = [700, 4_700, 9_999, 15_200];
        expect(&stick.mount, &got.analysis, &pads, &memory);
        let kept = [(0, 9_999), (1, 700), (2, 5_001), (8, 300)]
            .map(|(pad, ms)| json!({"track": 0, "pad": pad, "position_ms": ms}));
        assert_eq!(result["kept"], json!(kept));
        assert_eq!(lists(&stick.mount, &other.analysis), untouched, "{data}");
        assert_eq!(stick.rows(&got.file).len(), 8);
        let db = stick.mount.join("PIONEER/rekordbox/exportLibrary.db");
        let conn = backend::edb::open_edb_at(&db).unwrap();
        let sql =
            "SELECT count(*) FROM cue WHERE kind = 1 AND inUsec = 700000 AND outUsec = 2700000";
        let loops: i64 = conn.query_row(sql, (), |r| r.get(0)).unwrap();
        assert_eq!(loops, 1);
    }

    // Without the list of what was written before, nothing is taken away.
    fs::write(stick.mount.join(".dj-organizer/cues.json"), b"{\"a\": 7").unwrap();
    let (got, result) = stick.send("two", "a.wav", &[cue(2, 15_300, "Out")]);
    assert_eq!(result["warnings"].as_array().unwrap().len(), 1);
    let pads = [(1, 700), (2, 5_001), (3, 15_200), (8, 300)];
    let memory = [700, 4_700, 9_999, 15_200, 15_300];
    expect(&stick.mount, &got.analysis, &pads, &memory);
}

#[test]
fn a_damaged_analysis_file_on_the_stick_is_no_crash() {
    let stick = Stick::new();
    let ours = [cue(0, 700, "In")];
    let (got, _) = stick.send("one", "a.wav", &ours);
    for bytes in [&b""[..], b"PMAI", &[0xff; 200]] {
        stick.play(&got.analysis, |_| bytes.to_vec());
        let (got, _) = stick.send("one", "a.wav", &ours);
        expect(&stick.mount, &got.analysis, &[(1, 700)], &[700]);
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
            "tracks": [{"path": mp3, "bpm": 120.0, "key": null, "first_beat_ms": 1050.0,
                        "cues": [cue(0, 1050, "Mix in")]}],
            "playlists": [{"name": "P", "tracks": [0]}],
        }));
        let analysis = &pdb(&mount)["P"][0].analysis;
        expect(&mount, analysis, &[(1, 1050)], &[1050]);
        let grid = beats(&mount, analysis);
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
    let track = json!({"path": dir.path().join("none.wav"), "bpm": 120.0, "key": "Am", "first_beat_ms": 0.0, "cues": []});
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
        with("/tracks/0/cues", json!([cue(8, 0, "")])),
        with("/tracks/0/cues", json!([cue(1, 0, ""), cue(1, 9, "")])),
        with("/tracks/0/cues", json!([cue(1, 0, "a\nb")])),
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
