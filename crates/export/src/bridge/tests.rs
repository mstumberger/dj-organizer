use super::*;
use dj_organizer_analysis::prepare;
use dj_organizer_core::paths::path_bytes;

/// Kicks at 120 BPM as WAV.
fn wav(path: &Path, seconds: u32, tone: f32) {
    const RATE: u32 = 22_050;
    let samples = RATE * seconds;
    let mut out = Vec::from(b"RIFF".as_slice());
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

fn add(lib: &Library, path: &Path, grid: Option<(f64, f64, Option<&str>)>) -> i64 {
    let size = fs::metadata(path).map_or(0, |m| m.len() as i64);
    lib.conn()
        .execute(
            "INSERT INTO files(path, size, mtime_ns, duration_ms) VALUES (?1, ?2, 0, 20000)",
            params![path_bytes(path), size],
        )
        .unwrap();
    let id = lib.conn().last_insert_rowid();
    if let Some((bpm, first, key)) = grid {
        lib.conn()
            .execute(
                "INSERT INTO analysis(file_id, bpm, first_beat_ms, key, engine) VALUES (?1, ?2, ?3, ?4, 't')",
                params![id, bpm, first, key],
            )
            .unwrap();
    }
    id
}

fn playlist(lib: &Library, name: &str, files: &[i64]) {
    lib.conn()
        .execute("INSERT INTO playlists(name) VALUES (?1)", [name])
        .unwrap();
    let id = lib.conn().last_insert_rowid();
    for (i, f) in files.iter().enumerate() {
        lib.conn()
            .execute(
                "INSERT INTO playlist_items VALUES (?1, ?2, ?3)",
                params![id, i as i64, f],
            )
            .unwrap();
    }
}

fn names(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn camelot_becomes_the_classic_name() {
    for (camelot, want) in [
        ("8A", "Am"),
        ("8B", "C"),
        ("11A", "F#m"),
        ("1A", "G#m"),
        ("6B", "A#"),
        ("5A", "Cm"),
    ] {
        assert_eq!(classic_key(camelot.parse().unwrap()), want);
    }
    let all =
        (1..=12).flat_map(|n| [Mode::Minor, Mode::Major].map(|m| CamelotKey::new(n, m).unwrap()));
    assert_eq!(all.map(classic_key).collect::<HashSet<_>>().len(), 24);
}

#[test]
fn plan_keeps_order_and_repeats() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open_in_memory().unwrap();
    let ids: Vec<i64> = ["a.wav", "b.WAV"]
        .iter()
        .map(|n| {
            wav(&dir.path().join(n), 1, 200.0);
            add(&lib, &dir.path().join(n), Some((140.0, 10.0, Some("8A"))))
        })
        .collect();
    playlist(&lib, "One", &[ids[1], ids[0], ids[1]]);
    playlist(&lib, "Two", &[ids[0]]);
    let job = plan(&lib, &names(&["One", "Two"])).unwrap();
    assert_eq!(job.tracks.len(), 2);
    assert_eq!(job.playlists[0].tracks, [0, 1, 0]);
    assert_eq!(job.playlists[1].tracks, [1]);
    assert_eq!(job.tracks[0].key.as_deref(), Some("Am"));
}

#[test]
fn plan_refuses_what_a_stick_cannot_hold() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open_in_memory().unwrap();
    let grid = Some((140.0, 10.0, None));
    let make = |name: &str| {
        let path = dir.path().join(name);
        fs::write(&path, b"x").unwrap();
        path
    };
    let huge = make("huge.wav");
    File::options()
        .write(true)
        .open(&huge)
        .unwrap()
        .set_len(1 << 32)
        .unwrap();
    let limit = make("limit.wav");
    File::options()
        .write(true)
        .open(&limit)
        .unwrap()
        .set_len((1 << 32) - 1)
        .unwrap();
    let gone = add(&lib, &make("moved.wav"), grid);
    lib.conn()
        .execute(
            "UPDATE files SET state = 'quarantined' WHERE id = ?1",
            [gone],
        )
        .unwrap();
    #[cfg(unix)]
    let latin = {
        let path = dir.path().join(bytes_path(b"\xe8.wav".to_vec()));
        fs::write(&path, b"x").unwrap();
        path
    };
    for (name, file) in [
        ("huge", add(&lib, &huge, grid)),
        ("none", add(&lib, &dir.path().join("none.wav"), grid)),
        ("moved", gone),
        ("nogrid", add(&lib, &make("nogrid.wav"), None)),
        ("ogg", add(&lib, &make("a.ogg"), grid)),
        // Windows has no such names.
        #[cfg(unix)]
        ("newline", add(&lib, &make("a\nb.wav"), grid)),
        #[cfg(unix)]
        ("latin", add(&lib, &latin, grid)),
        (
            "badkey",
            add(&lib, &make("k.wav"), Some((140.0, 1.0, Some("H")))),
        ),
        ("zero", add(&lib, &make("z.wav"), Some((0.0, 1.0, None)))),
    ] {
        playlist(&lib, name, &[file]);
        assert!(plan(&lib, &names(&[name])).is_err(), "{name}");
    }
    playlist(&lib, "ok", &[add(&lib, &limit, grid)]);
    playlist(&lib, "empty", &[]);
    playlist(&lib, "bad\u{1b}[2J", &[add(&lib, &make("ok.wav"), grid)]);
    assert!(plan(&lib, &names(&["ok"])).is_ok());
    for bad in [
        &["empty"][..],
        &["missing"],
        &["bad\u{1b}[2J"],
        &["ok", "OK"],
        &["ok", "ogg"],
        &[],
    ] {
        assert!(plan(&lib, &names(bad)).is_err(), "{bad:?}");
    }
}

/// Stores cues of (pad, seconds, name, colour) as the analysis does.
fn cues(lib: &Library, file: i64, list: &[(u8, f64, &str, Option<u32>)]) {
    let conn = lib.conn();
    prepare(conn).unwrap();
    let mut cues = library_cues::Cues::default();
    for &(slot, at, name, color) in list {
        cues.set(slot, at);
        cues.rename(slot, name);
        cues.color(slot, color);
    }
    library_cues::store(conn, file, &cues).unwrap();
}

#[test]
fn plan_takes_the_cues_and_counts_tracks_without() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open_in_memory().unwrap();
    let ids: Vec<i64> = ["a.wav", "b.wav", "c.wav"]
        .iter()
        .map(|n| {
            wav(&dir.path().join(n), 1, 200.0);
            add(&lib, &dir.path().join(n), Some((140.0, 10.0, None)))
        })
        .collect();
    playlist(&lib, "P", &ids);
    let go = || plan(&lib, &names(&["P"])).unwrap();
    let note = |job: &Job| {
        job.notes
            .iter()
            .find(|n| n.contains("without cues"))
            .cloned()
    };
    // A library from before there were cues.
    assert!(note(&go()).unwrap().starts_with("3 of 3 tracks"));
    cues(
        &lib,
        ids[1],
        &[(2, 61.2346, "Žar", None), (0, 0.0, "In", Some(0x12_34_56))],
    );
    let sql = "UPDATE cues SET kind = 'mix_out' WHERE slot = 2";
    lib.conn().execute(sql, []).unwrap();
    // Odd rows are data.
    let odd = "INSERT INTO cues(file_id, slot, kind, position_ms, name, manual)
               VALUES (?1, 4, 'what', 9e99, 'x', 1), (?1, 5, 'what', 7, 'a\nb', 1)";
    lib.conn().execute(odd, [ids[1]]).unwrap();
    let job = go();
    assert!(note(&job).unwrap().starts_with("2 of 3 tracks"));
    assert!(note(&job).unwrap().contains("Analyse new tracks"));
    let got: Vec<_> = job.tracks[1]
        .cues
        .iter()
        .map(|c| (c.slot, c.position_ms, c.name.as_str(), c.color))
        .collect();
    let want = [
        (0, 0, "In", 0x12_34_56),
        (2, 61_235, "Žar", 0xff_7a_a8),
        (5, 7, "ab", 0x6f_c3_ff),
    ];
    assert_eq!(got, want);
}

fn job_of(size: u64) -> Job {
    Job {
        playlists: vec![JobPlaylist {
            name: "P".into(),
            tracks: vec![0],
        }],
        tracks: vec![JobTrack {
            path: "/m/a.wav".into(),
            bpm: 120.0,
            key: Some("Am".into()),
            first_beat_ms: 700.0,
            cues: Vec::new(),
            size,
            duration_ms: 60_000,
        }],
        notes: Vec::new(),
    }
}

#[test]
fn space_is_checked_first() {
    let target = |free| Target {
        mount: "/x".into(),
        free,
        cluster: 32_768,
    };
    let job = job_of(1_000_000_000);
    assert!(check_space(&job, &target(1_000_000_000), None).is_err());
    assert!(check_space(&job, &target(1_100_000_000), None).is_ok());
}

#[test]
fn stick_paths_stay_on_the_stick() {
    let m = Path::new("/run/media/x");
    assert_eq!(
        on_stick(m, "/Contents/a.mp3"),
        Some(m.join("Contents/a.mp3"))
    );
    for bad in ["", "/", "/../a", "Contents/../../a", "./a", "//.."] {
        assert_eq!(on_stick(m, bad), None, "{bad}");
    }
}

#[test]
fn a_moved_bar_or_tempo_is_noticed() {
    let grid = |shift: u16, tempo: u16| -> Vec<Beat> {
        (0..16)
            .map(|i| ((i + shift) % 4 + 1, tempo, 200 + u32::from(i) * 500))
            .collect()
    };
    let mut track = job_of(1).tracks.remove(0);
    assert!(grid_matches(&grid(3, 12_000), &track));
    for shift in 0..3 {
        assert!(!grid_matches(&grid(shift, 12_000), &track));
    }
    assert!(!grid_matches(&grid(3, 12_001), &track));
    assert!(!grid_matches(&[], &track));
    // An MP3's header frame counted twice.
    track.path = "/m/a.mp3".into();
    track.first_beat_ms = 674.0;
    assert!(!grid_matches(&grid(3, 12_000), &track));
}

#[test]
fn damaged_databases_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join(DATABASE_DIR);
    fs::create_dir_all(&db).unwrap();
    assert!(read_pdb(dir.path()).is_err());
    for bytes in [
        vec![],
        vec![0; 100],
        vec![0xff; 4096],
        vec![0; 8192],
        vec![1; 40_960],
    ] {
        fs::write(db.join("export.pdb"), bytes).unwrap();
        assert!(read_pdb(dir.path()).is_err());
    }
}

/// A stand-in for the program that prints `answer`.
#[cfg(windows)]
fn fake(dir: &Path, answer: &str, status: i32) -> Bridge {
    let program = dir.join("fake.cmd");
    fs::write(dir.join("answer"), answer).unwrap();
    let script = format!("@echo off\r\ntype \"%~dp0answer\"\r\nexit {status}\r\n");
    fs::write(&program, script).unwrap();
    Bridge::new(program)
}

#[cfg(unix)]
fn fake(dir: &Path, answer: &str, status: i32) -> Bridge {
    let program = dir.join("fake");
    fs::write(dir.join("answer"), answer).unwrap();
    let script = format!(
        "#!/bin/sh\ncat >/dev/null\ncat '{}'\nexit {status}\n",
        dir.join("answer").display()
    );
    fs::write(&program, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    Bridge::new(program)
}

#[test]
fn program_answers() {
    let dir = tempfile::tempdir().unwrap();
    let ask = |answer: &str, status| {
        let mut seen = Vec::new();
        let result =
            fake(dir.path(), answer, status).run(&serde_json::json!({}), &mut |p| seen.push(p));
        (
            result.map(|r| r.warnings).map_err(|e| e.to_string()),
            seen.len(),
        )
    };
    let good =
        r#"{"event":"result","result":{"playlists":[],"tracks":[],"warnings":["w"],"kept":[]}}"#;
    let step = r#"{"event":"progress","step":"export","done":1,"total":2,"message":"m"}"#;
    assert_eq!(
        ask(&format!("{step}\n{good}\n"), 0),
        (Ok(vec!["w".to_owned()]), 1)
    );
    assert!(ask(good, 1).0.is_err(), "failed after its answer");
    assert_eq!(
        ask(r#"{"event":"error","message":"no"}"#, 1).0,
        Err("no".to_owned())
    );
    for bad in [
        "",
        "hello",
        step,
        r#"{"event":"other"}"#,
        r#"{"event":"result","result":{}}"#,
    ] {
        assert!(ask(bad, 0).0.is_err(), "{bad}");
    }
}

fn target(mount: &Path) -> Target {
    Target {
        mount: mount.to_owned(),
        free: 1 << 40,
        cluster: 32_768,
    }
}

/// The real program, to a plain folder.
#[test]
#[ignore = "needs bridge/ built: DJ_ORGANIZER_CDJ=<path of dj-organizer-cdj>"]
fn exports_verifies_and_keeps_other_playlists() {
    let bridge = Bridge::find().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (mount, work) = (dir.path().join("stick"), dir.path().join("work"));
    fs::create_dir(&mount).unwrap();
    let lib = Library::open_in_memory().unwrap();
    let ids: Vec<i64> = (0..4u8)
        .map(|i| {
            let path = dir.path().join(format!("Šum {i}.wav"));
            wav(&path, 20 + u32::from(i), 200.0 + f32::from(i) * 25.0);
            let grid = (
                130.0 + f64::from(i) * 1.37,
                900.0 + f64::from(i) * 333.3,
                Some("8A"),
            );
            add(&lib, &path, Some(grid))
        })
        .collect();
    // C lies after D.
    let mix_in = (0, 0.9, "Mix in", None);
    let set = [mix_in, (2, 15.0004, "Mix out", None), (3, 9.0, "Žar", None)];
    for id in &ids {
        cues(&lib, *id, &set);
    }
    playlist(&lib, "Old", &ids[..3]);
    playlist(&lib, "New", &[ids[3], ids[0], ids[3]]);

    let old = plan(&lib, &names(&["Old"])).unwrap();
    let mut steps = 0;
    let first = bridge
        .export(&old, &target(&mount), &work, &mut |_| steps += 1)
        .unwrap();
    assert!(steps > 0);
    assert_eq!((first.playlists, first.tracks), (1, 3));
    assert!(first.backup.is_none());
    assert_eq!(first.notes, names(&[]));

    let before = fs::read(mount.join(DATABASE_DIR).join("export.pdb")).unwrap();
    let new = plan(&lib, &names(&["New"])).unwrap();
    let second = bridge
        .export(&new, &target(&mount), &work, &mut |_| ())
        .unwrap();
    let backup = second.backup.unwrap();
    assert!(backup.starts_with(&work));
    assert_eq!(fs::read(backup.join("export.pdb")).unwrap(), before);
    assert!(backup.join("exportLibrary.db").is_file());
    let pdb = read_pdb(&mount).unwrap();
    assert_eq!(pdb.playlists.len(), 2);
    assert_eq!(pdb.playlists[&(vec![], "Old".into())].len(), 3);
    assert_eq!(pdb.tracks.len(), 4, "a track was copied twice");

    // A full stick is refused before anything is written.
    let full = Target {
        free: 1000,
        ..target(&mount)
    };
    playlist(&lib, "Third", &ids[..1]);
    let third = plan(&lib, &names(&["Third"])).unwrap();
    let state = || fs::read(mount.join(DATABASE_DIR).join("export.pdb")).unwrap();
    let was = state();
    assert!(bridge.export(&third, &full, &work, &mut |_| ()).is_err());
    assert_eq!(state(), was);

    // On a player pad C moves, and a new cue goes on pad B. The export keeps and reports both.
    let analysis = &find(&pdb, "New").unwrap().1[0].clone().unwrap().analysis;
    let dat = on_stick(&mount, analysis).unwrap();
    for file in [dat.with_extension("EXT"), dat] {
        let mut bytes = fs::read(&file).unwrap();
        for at in 0..bytes.len() - 36 {
            let time = match &bytes[at..at + 4] {
                b"PCPT" => at + 32,
                b"PCP2" => at + 20,
                _ => continue,
            };
            // Only pads, not the memory cues.
            match bytes[at + 12..at + 16] {
                [0, 0, 0, 3] => bytes[time..time + 4].copy_from_slice(&12_345u32.to_be_bytes()),
                [0, 0, 0, 1] => {
                    bytes[at + 15] = 2;
                    bytes[time..time + 4].copy_from_slice(&2_222u32.to_be_bytes());
                }
                _ => {}
            }
        }
        fs::write(&file, bytes).unwrap();
    }
    let third = bridge
        .export(&new, &target(&mount), &work, &mut |_| ())
        .unwrap();
    assert!(third.notes[0].starts_with("2 cues that were set on a player stay, on 1 tracks"));
    assert!(
        third.notes[1].contains("C of Šum 3.wav"),
        "{:?}",
        third.notes
    );

    // Verification notices damage.
    let read = serde_json::json!({"op": "read", "mount": mount, "data_dir": work.join("cdj")});
    let edb = || bridge.run(&read, &mut |_| ()).unwrap().stick().unwrap();
    let kept = [(2, 2_222), (3, 12_345)].map(|(pad, position_ms)| Kept {
        track: 0,
        pad,
        position_ms,
    });
    assert!(
        verify(&mount, &new, None, &edb(), &kept).is_err(),
        "an unexpected playlist"
    );
    let ok = Before {
        pdb: pdb.clone(),
        edb: edb(),
        broken: HashSet::new(),
    };
    verify(&mount, &new, Some(&ok), &edb(), &kept).unwrap();
    let entry = find(&pdb, "New").unwrap().1[0].clone().unwrap();
    for path in [&entry.path, &entry.analysis] {
        let file = on_stick(&mount, path).unwrap();
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
        assert!(
            verify(&mount, &new, Some(&ok), &edb(), &kept).is_err(),
            "{path} cut"
        );
        fs::remove_file(&file).unwrap();
        assert!(
            verify(&mount, &new, Some(&ok), &edb(), &kept).is_err(),
            "{path} missing"
        );
        fs::write(&file, bytes).unwrap();
    }
    assert!(verify(&mount, &new, Some(&ok), &edb(), &[]).is_err());
    let mut other = new.clone();
    other.tracks[0].cues[0].position_ms += 2;
    assert!(
        verify(&mount, &other, Some(&ok), &edb(), &kept).is_err(),
        "a cue 2 ms away"
    );
    let mut less = edb();
    less.playlists
        .get_mut(&(vec![], "Old".into()))
        .unwrap()
        .pop();
    assert!(
        verify(&mount, &new, Some(&ok), &less, &kept).is_err(),
        "databases differ"
    );
    verify(&mount, &new, Some(&ok), &edb(), &kept).unwrap();
}

/// Tables grow over many exports; the reader must follow them.
#[test]
#[ignore = "needs bridge/ built: DJ_ORGANIZER_CDJ=<path of dj-organizer-cdj>"]
fn many_exports_to_one_stick() {
    let bridge = Bridge::find().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let (mount, work) = (dir.path().join("stick"), dir.path().join("work"));
    fs::create_dir(&mount).unwrap();
    let lib = Library::open_in_memory().unwrap();
    let ids: Vec<i64> = (0..24u8)
        .map(|i| {
            let path = dir
                .path()
                .join(format!("{i} {}.wav", "long name ".repeat(12)));
            wav(&path, 12, 150.0 + f32::from(i) * 7.0);
            add(
                &lib,
                &path,
                Some((120.0 + f64::from(i), f64::from(i) * 97.0, Some("3B"))),
            )
        })
        .collect();
    for round in 0..8usize {
        let name = format!("Round {round}");
        let files: Vec<i64> = (0..60)
            .map(|i| ids[(i * 5 + round) % (3 * (round + 1))])
            .collect();
        playlist(&lib, &name, &files);
        // The first playlist is sent again every time, with another content.
        lib.conn()
            .execute("DELETE FROM playlists WHERE name = 'Changing'", [])
            .unwrap();
        playlist(&lib, "Changing", &files[..20 + round * 5]);
        let job = plan(&lib, &[name, "Changing".into()]).unwrap();
        bridge
            .export(&job, &target(&mount), &work, &mut |_| ())
            .unwrap();
    }
    let pdb = read_pdb(&mount).unwrap();
    assert_eq!((pdb.playlists.len(), pdb.tracks.len()), (9, 24));
}
