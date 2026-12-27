use std::{fs, os::unix::fs::PermissionsExt};

use super::*;
use crate::testfiles::{flac, mp3};

struct Setup {
    dir: tempfile::TempDir,
    lib: Library,
}

impl Setup {
    fn new() -> Self {
        Self {
            dir: tempfile::tempdir().unwrap(),
            lib: Library::open_in_memory().unwrap(),
        }
    }
    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }
    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.root().join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        p
    }
    fn scan_with(&mut self, roots: &[PathBuf], mounts: Mounts) -> ScanReport {
        let opt = ScanOptions {
            excluded: vec![self.root().join("_quarantine")],
            mounts,
            progress: &mut |_, _| {},
        };
        scan(&mut self.lib, roots, opt).unwrap()
    }
    fn scan(&mut self) -> ScanReport {
        self.scan_with(&[self.root()], Mounts::read().unwrap())
    }
    fn get<T: dj_organizer_core::rusqlite::types::FromSql>(&self, column: &str, path: &Path) -> T {
        let sql = format!("SELECT {column} FROM files WHERE path = ?1");
        self.lib
            .conn()
            .query_row(&sql, [path_bytes(path)], |r| r.get(0))
            .unwrap()
    }
}

#[test]
fn records_tags_and_format() {
    let mut s = Setup::new();
    let a = s.put(
        "a.flac",
        &flac(
            1,
            200,
            &[
                ("ARTIST", " Umek "),
                ("TITLE", "Lanicor"),
                ("GENRE", "Techno"),
            ],
        ),
    );
    let b = s.put("deep/b.MP3", &mp3(2, 61, "Čudna", "Šala"));
    s.put("cover.jpg", b"x");
    s.put("._a.flac", b"x");
    s.put("$RECYCLE.BIN/old.flac", &flac(3, 200, &[]));
    s.put("_quarantine/1/old.flac", &flac(4, 200, &[]));
    let r = s.scan();
    assert_eq!(
        (r.found, r.read, r.skipped, r.broken),
        (2, 2, 0, 0),
        "{r:?}"
    );
    assert_eq!(s.get::<String>("artist", &a), "Umek");
    assert_eq!(s.get::<String>("title", &a), "Lanicor");
    assert_eq!(s.get::<String>("genre", &a), "Techno");
    assert_eq!(s.get::<i64>("duration_ms", &a), 200_000);
    assert_eq!(s.get::<i64>("sample_rate", &a), 44_100);
    assert!(s.get::<bool>("lossless", &a));
    assert_eq!(s.get::<String>("artist", &b), "Čudna");
    assert_eq!(s.get::<String>("codec", &b), "mp3");
    assert!(!s.get::<bool>("lossless", &b));
}

#[test]
fn a_second_scan_opens_no_file() {
    let mut s = Setup::new();
    let a = s.put("a.flac", &flac(1, 200, &[]));
    let bad = s.put("bad.mp3", b"this is not music");
    assert_eq!(s.scan().read, 2);
    for p in [&a, &bad] {
        fs::set_permissions(p, fs::Permissions::from_mode(0o0)).unwrap();
    }
    let r = s.scan();
    assert_eq!((r.read, r.unchanged, r.broken, r.missing), (0, 2, 1, 0));
    assert_eq!(s.get::<Option<String>>("scan_error", &a), None);
}

#[test]
fn a_changed_file_is_read_again_and_loses_its_hashes() {
    let mut s = Setup::new();
    let a = s.put("a.flac", &flac(1, 200, &[("TITLE", "old")]));
    s.scan();
    s.lib
        .conn()
        .execute(
            "UPDATE files SET content_hash=x'01', audio_hash=x'02', fingerprint=x'03'",
            [],
        )
        .unwrap();
    s.put("a.flac", &flac(1, 200, &[("TITLE", "newer")]));
    assert_eq!(s.scan().read, 1);
    assert_eq!(s.get::<String>("title", &a), "newer");
    for c in ["content_hash", "audio_hash", "fingerprint"] {
        assert_eq!(s.get::<Option<Vec<u8>>>(c, &a), None);
    }
}

#[test]
fn an_unreadable_file_is_tried_again() {
    let mut s = Setup::new();
    let a = s.put("a.flac", &flac(1, 200, &[]));
    fs::set_permissions(&a, fs::Permissions::from_mode(0o0)).unwrap();
    assert_eq!(s.scan().broken, 1);
    fs::set_permissions(&a, fs::Permissions::from_mode(0o644)).unwrap();
    let r = s.scan();
    assert_eq!((r.read, r.broken), (1, 0));
}

#[test]
fn skips_short_files_samples_and_projects() {
    let mut s = Setup::new();
    let song = s.put("Sets/song.flac", &flac(1, 200, &[]));
    let mut skipped = vec![s.put("short.flac", &flac(2, 59, &[]))];
    for (i, d) in [
        "Kick Samples",
        "VA_Sample-Pack/x",
        "Track (Stems)",
        "Drum Kit 9",
        "FL Studio",
    ]
    .iter()
    .enumerate()
    {
        skipped.push(s.put(&format!("{d}/a.flac"), &flac(10 + i as u64, 200, &[])));
    }
    s.put("mine/x.als", b"");
    skipped.push(s.put("mine/bounce/a.flac", &flac(30, 200, &[])));
    let other = s.put("Examples and Systems/a.flac", &flac(31, 200, &[]));
    let r = s.scan();
    assert_eq!(r.skipped, skipped.len());
    for p in &skipped {
        assert!(s.get::<Option<String>>("skip_reason", p).is_some(), "{p:?}");
    }
    for p in [&song, &other] {
        assert_eq!(s.get::<Option<String>>("skip_reason", p), None);
    }

    // Named directly, a folder is wanted.
    let dir = s.root().join("Kick Samples");
    let r = s.scan_with(&[dir], Mounts::read().unwrap());
    assert_eq!((r.read, r.skipped), (0, 0));
}

#[test]
fn deleted_files_become_missing_and_come_back() {
    let mut s = Setup::new();
    let a = s.put("a.flac", &flac(1, 200, &[]));
    s.put("b.flac", &flac(2, 200, &[]));
    s.scan();
    let aside = s.root().join("a.hidden");
    fs::rename(&a, &aside).unwrap();
    assert_eq!(s.scan().missing, 1);
    assert_eq!(s.get::<String>("state", &a), "missing");
    fs::rename(&aside, &a).unwrap();
    let r = s.scan();
    assert_eq!((r.read, r.missing), (0, 0));
    assert_eq!(s.get::<String>("state", &a), "present");
}

#[test]
fn unmounted_or_unreadable_places_mark_nothing_missing() {
    let mut s = Setup::new();
    let drive = s.root().join("drive");
    let a = s.put("drive/a.flac", &flac(1, 200, &[]));
    let b = s.put("other/b.flac", &flac(2, 200, &[]));
    let mounted = Mounts::new(vec!["/".into(), drive.clone()]);
    let unmounted = Mounts::new(vec!["/".into()]);
    s.scan_with(&[s.root()], mounted.clone());

    // The drive is gone, its folder is empty, the rest of the root is there.
    fs::rename(&a, s.root().join("a.away")).unwrap();
    let r = s.scan_with(&[s.root()], unmounted.clone());
    assert_eq!(r.missing, 0);
    assert_eq!(r.warnings.len(), 1);
    // The drive itself as the root: empty, then not there at all.
    assert_eq!(
        s.scan_with(std::slice::from_ref(&drive), mounted.clone())
            .missing,
        0
    );
    fs::remove_dir(&drive).unwrap();
    assert_eq!(s.scan_with(&[drive], mounted).missing, 0);
    assert_eq!(s.get::<String>("state", &a), "present");

    // A folder without read permission.
    let other = b.parent().unwrap();
    s.put("c.flac", &flac(3, 200, &[]));
    fs::set_permissions(other, fs::Permissions::from_mode(0o0)).unwrap();
    let r = s.scan_with(&[s.root()], unmounted);
    fs::set_permissions(other, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(r.missing, 0);
    assert_eq!(s.get::<String>("state", &b), "present");
}

#[test]
fn symlinks_are_not_followed() {
    let mut s = Setup::new();
    let a = s.put("a.flac", &flac(1, 200, &[]));
    std::os::unix::fs::symlink(&a, s.root().join("b.flac")).unwrap();
    std::os::unix::fs::symlink(s.root(), s.root().join("loop")).unwrap();
    assert_eq!(s.scan().found, 1);
}

#[test]
fn names_that_are_not_utf8_work() {
    let mut s = Setup::new();
    let p = s
        .root()
        .join(bytes_path(b"\xff\xfe \x1b[31m.flac".to_vec()));
    fs::write(&p, flac(1, 200, &[])).unwrap();
    assert_eq!(s.scan().read, 1);
    assert_eq!(s.get::<i64>("duration_ms", &p), 200_000);
    assert_eq!(s.scan().read, 0);
}

#[test]
fn an_interrupted_scan_goes_on_where_it_stopped() {
    let mut s = Setup::new();
    for i in 0..450 {
        s.put(&format!("{i}.flac"), &flac(i, 200, &[]));
    }
    let root = s.root();
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let opt = ScanOptions {
            excluded: vec![],
            mounts: Mounts::read().unwrap(),
            progress: &mut |done, _| assert!(done < 200, "stop here"),
        };
        scan(&mut s.lib, std::slice::from_ref(&root), opt)
    }));
    assert!(stopped.is_err());
    let r = s.scan();
    assert_eq!(r.found, 450);
    assert!(r.unchanged >= 200 && r.read <= 250, "{r:?}");
}
