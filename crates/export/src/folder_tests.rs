use std::time::SystemTime;

use dj_organizer_core::{Library, paths::path_bytes, rusqlite::params};
use tempfile::TempDir;

use super::*;

struct Fixture {
    dir: TempDir,
    lib: Library,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("out")).unwrap();
        fs::create_dir(dir.path().join("music")).unwrap();
        Self {
            dir,
            lib: Library::open_in_memory().unwrap(),
        }
    }

    fn out(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join("out")
    }

    /// A file of the library; its bytes are its id and name.
    fn add(&self, id: i64, file: &str, artist: &str, title: &str) -> PathBuf {
        let path = self.dir.path().join("music").join(file);
        fs::write(&path, format!("{id} {file}").repeat(20)).unwrap();
        self.lib
            .conn()
            .execute(
                "INSERT INTO files(id, path, size, mtime_ns, artist, title, duration_ms)
                 VALUES (?1, ?2, 1, 1, ?3, ?4, 1000 * ?1)",
                params![id, path_bytes(&path), artist, title],
            )
            .unwrap();
        path
    }

    fn run(&self, ids: &[i64], o: Options) -> anyhow::Result<Done> {
        self.with(ids, o, roomy(), &mut |_, _| true)
            .map(|d| d.unwrap())
    }

    fn with(
        &self,
        ids: &[i64],
        o: Options,
        volume: Volume,
        step: &mut dyn FnMut(usize, usize) -> bool,
    ) -> anyhow::Result<Option<Done>> {
        let tracks = tracks(self.lib.conn(), ids).unwrap();
        write(&tracks, &o, |_| Ok(volume), step)
    }
}

fn roomy() -> Volume {
    Volume {
        free: 1 << 40,
        max_file: None,
    }
}

fn options(to: &Path) -> Options<'_> {
    Options {
        name: "Friday",
        to,
        rekordbox: false,
        numbered: true,
        there: None,
    }
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn stamp(path: &Path) -> (Vec<u8>, SystemTime) {
    (
        fs::read(path).unwrap(),
        fs::metadata(path).unwrap().modified().unwrap(),
    )
}

#[test]
fn copies_are_numbered_in_order_and_sources_stay() {
    let f = Fixture::new();
    let a = f.add(1, "a.mp3", "Žiga", "Šum");
    let b = f.add(2, "02. Other - Name.flac", "", "");
    let before = [stamp(&a), stamp(&b)];
    let out = f.out();
    let done = f.run(&[2, 1, 2], options(&out)).unwrap();
    assert_eq!(done.folder, out.join("Friday"));
    // Without a title the file keeps its own name; a track twice is one file.
    let want = ["01 - 02. Other - Name.flac", "02 - Žiga - Šum.mp3"];
    assert_eq!(names(&done.folder), want);
    assert_eq!((done.files, done.left.len(), done.list), (2, 0, None));
    assert_eq!(fs::read(done.folder.join(want[0])).unwrap(), before[1].0);
    assert_eq!(fs::read(done.folder.join(want[1])).unwrap(), before[0].0);
    assert_eq!([stamp(&a), stamp(&b)], before);

    let done = f
        .run(
            &[2, 1],
            Options {
                numbered: false,
                ..options(&out)
            },
        )
        .unwrap();
    assert_eq!(done.folder, out.join("Friday (2)"));
    assert_eq!(
        names(&done.folder),
        ["02. Other - Name.flac", "Žiga - Šum.mp3"]
    );
    assert_eq!(done.warnings.len(), 1, "{:?}", done.warnings);
    assert_eq!(
        names(&out.join("Friday")),
        want,
        "the first one is left alone"
    );
}

#[test]
fn a_hundred_tracks_get_three_digits() {
    let f = Fixture::new();
    let ids: Vec<i64> = (1..=101).collect();
    for &id in &ids {
        f.add(id, &format!("{id}.mp3"), "A", &format!("T{id}"));
    }
    let done = f.run(&ids, options(&f.out())).unwrap();
    let got = names(&done.folder);
    assert_eq!(got.len(), 101);
    assert_eq!(got[0], "001 - A - T1.mp3");
    assert_eq!(got[100], "101 - A - T101.mp3");
}

#[test]
fn names_are_safe_and_one_per_file() {
    let f = Fixture::new();
    f.add(1, "1.mp3", "AC/DC", "Who?: <Me>|\"*\\");
    f.add(2, "2.mp3", "a", "same");
    f.add(3, "3.mp3", "A", "SAME");
    f.add(4, "4.mp3", "", "../../etc/passwd");
    f.add(5, "5.mp3", "", "CON");
    f.add(6, "6.mp3", "", "#1 hit");
    f.add(7, "7.mp3", "x\ny", &"č".repeat(400));
    f.add(8, "8.mp3", "x\ny", &"č".repeat(400));
    f.add(9, "nine.mp3", "", "...");
    let out = f.out();
    let o = Options {
        numbered: false,
        ..options(&out)
    };
    let done = f.run(&[1, 2, 3, 4, 5, 6, 7, 8, 9], o).unwrap();
    let got = names(&done.folder);
    assert_eq!(got.len(), 9, "{got:?}");
    for want in [
        "AC_DC - Who__ _Me_____.mp3",
        "a - same.mp3",
        "A - SAME (2).mp3",
        "_._.._etc_passwd.mp3",
        "_CON.mp3",
        "_1 hit.mp3",
        "nine.mp3",
    ] {
        assert!(got.iter().any(|g| g == want), "{want} not in {got:?}");
    }
    for name in &got {
        assert!(name.chars().count() <= 120 && name.len() <= 255, "{name}");
        assert!(!name.contains(['\n', '/', '\\']), "{name}");
    }
    assert_eq!(names(&out), ["Friday"], "nothing beside the new folder");
}

#[test]
fn a_hostile_playlist_name_stays_inside() {
    let f = Fixture::new();
    f.add(1, "1.mp3", "a", "b");
    let out = f.out();
    for (name, want) in [("..", "Export"), ("../x\ny", "_._xy"), ("a/b", "a_b")] {
        let done = f
            .run(
                &[1],
                Options {
                    name,
                    ..options(&out)
                },
            )
            .unwrap();
        assert_eq!(done.folder, out.join(want), "{name:?}");
    }
}

#[test]
fn the_list_for_rekordbox() {
    let f = Fixture::new();
    f.add(1, "1.mp3", "Žiga", "Šum");
    f.add(2, "2.ogg", "o", "gg");
    f.add(3, "3.WAV", "", "");
    let out = f.out();
    let rekordbox = Options {
        rekordbox: true,
        ..options(&out)
    };
    let done = f.run(&[3, 1, 2, 3], rekordbox).unwrap();
    assert_eq!(
        done.left,
        [Left {
            name: "o - gg".into(),
            why: "rekordbox cannot read .ogg files".into()
        }]
    );
    let list = done.list.unwrap();
    assert_eq!(list, done.folder.join("Friday.m3u8"));
    let text = |start: &str| {
        format!(
            "#EXTM3U\n#EXTINF:3,3\n{start}01 - 3.WAV\n#EXTINF:1,Žiga - Šum\n{start}02 - Žiga - Šum.mp3\n\
             #EXTINF:3,3\n{start}01 - 3.WAV\n"
        )
    };
    assert_eq!(fs::read(&list).unwrap(), text("").as_bytes());
    assert_eq!(
        names(&done.folder),
        ["01 - 3.WAV", "02 - Žiga - Šum.mp3", "Friday.m3u8"]
    );
    for (there, start) in [
        (r"E:\Friday", r"E:\Friday\"),
        (r" E:\ ", r"E:\"),
        (r"\\pc\music\", r"\\pc\music\"),
        ("/Volumes/STICK/Friday/", "/Volumes/STICK/Friday/"),
        ("/", "/"),
        ("  ", ""),
    ] {
        let o = Options {
            there: Some(there),
            ..rekordbox
        };
        let done = f.run(&[3, 1, 3], o).unwrap();
        assert_eq!(
            fs::read_to_string(done.list.unwrap()).unwrap(),
            text(start),
            "{there:?}"
        );
    }
    let o = Options {
        there: Some("/a\n#b"),
        ..rekordbox
    };
    assert!(
        f.run(&[1], o)
            .unwrap_err()
            .to_string()
            .contains("line break")
    );
    // Music only takes every kind.
    assert_eq!(f.run(&[2], options(&out)).unwrap().files, 1);
}

#[test]
fn what_cannot_be_read_is_named_and_leaves_no_gap() {
    let f = Fixture::new();
    f.add(1, "1.mp3", "a", "one");
    let gone = f.add(2, "2.mp3", "a", "two");
    f.add(3, "3.mp3", "a", "three");
    let vanishes = f.add(4, "4.mp3", "a", "four");
    f.add(5, "5.mp3", "a", "five");
    fs::remove_file(gone).unwrap();
    let out = f.out();
    // Gone after the checks, before its turn.
    let done = f
        .with(
            &[1, 2, 999, -1, 3, 4, 5],
            options(&out),
            roomy(),
            &mut |_, _| {
                let _ = fs::remove_file(&vanishes);
                true
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(
        names(&done.folder),
        [
            "01 - a - one.mp3",
            "02 - a - three.mp3",
            "03 - a - five.mp3"
        ]
    );
    let left: Vec<&str> = done.left.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(left, ["a - two", "track 999", "track -1", "a - four"]);
    let why = f.run(&[2, 999], options(&out)).unwrap_err().to_string();
    assert!(
        why.contains("None of the tracks") && why.contains("a - two"),
        "{why}"
    );
    assert_eq!(names(&out), ["Friday"], "no empty folder");
}

#[test]
fn refused_before_anything_is_made() {
    let f = Fixture::new();
    f.add(1, "1.mp3", "a", "b");
    let out = f.out();
    let why = f
        .with(
            &[1],
            options(&out),
            Volume {
                free: 10,
                ..roomy()
            },
            &mut |_, _| true,
        )
        .unwrap_err()
        .to_string();
    assert!(why.contains("1 MB are needed, 1 MB are free"), "{why}");
    let too_big = Volume {
        max_file: Some(5),
        ..roomy()
    };
    let why = f
        .with(&[1], options(&out), too_big, &mut |_, _| true)
        .unwrap_err()
        .to_string();
    assert!(why.contains("4 GB"), "{why}");
    assert!(f.run(&[], options(&out)).is_err());
    for bad in ["out/.dj-organizer", "out/_quarantine/3"] {
        let bad = f.dir.path().join(bad);
        fs::create_dir_all(&bad).unwrap();
        assert!(f.run(&[1], options(&bad)).is_err(), "{bad:?}");
        assert!(names(&bad).is_empty());
    }
    let file = f.dir.path().join("music/1.mp3");
    for bad in [Path::new("out"), &out.join("missing"), &file] {
        assert!(f.run(&[1], options(bad)).is_err(), "{bad:?}");
    }
    assert_eq!(names(&out), [".dj-organizer", "_quarantine"]);
}

#[test]
fn cancel_and_failure_remove_only_their_own() {
    let f = Fixture::new();
    for id in 1..=3 {
        f.add(id, &format!("{id}.mp3"), "a", &id.to_string());
    }
    let out = f.out();
    fs::create_dir(out.join("Friday")).unwrap();
    fs::write(out.join("Friday/mine.txt"), "mine").unwrap();
    let o = Options {
        rekordbox: true,
        ..options(&out)
    };

    let gone = f
        .with(&[1, 2, 3], o, roomy(), &mut |done, _| done < 2)
        .unwrap();
    assert!(gone.is_none());
    assert_eq!(names(&out), ["Friday"]);
    assert_eq!(names(&out.join("Friday")), ["mine.txt"]);

    // Something is in the way of the second copy: the write fails, and what is not ours stays.
    let blocked = out.join("Friday (2)").join(PART);
    let why = f
        .with(&[1, 2, 3], o, roomy(), &mut |done, _| {
            if done == 1 {
                let _ = fs::create_dir(&blocked);
            }
            true
        })
        .unwrap_err();
    assert!(
        format!("{why:#}").contains("could not be written"),
        "{why:#}"
    );
    assert_eq!(names(&out.join("Friday (2)")), [PART]);
    assert_eq!(names(&out.join("Friday")), ["mine.txt"]);
}
