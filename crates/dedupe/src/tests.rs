use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use dj_organizer_core::MasterLayout;
use dj_organizer_scan::{
    ScanOptions, ScanReport,
    files::{Mounts, bytes_path, path_bytes},
    scan,
};

use crate::{
    RunReport, Session,
    groups::{self, Found},
    mover::{Mover, Step, hash_file},
    plan::{PlanOptions, plan, quarantine_path},
    playlists, runs, store,
};

#[path = "../../scan/src/testfiles.rs"]
mod testfiles;
use testfiles::{flac, mp3, symlink};

struct World {
    dir: tempfile::TempDir,
    src: PathBuf,
    layout: MasterLayout,
}

pub fn on_another_drive() -> tempfile::TempDir {
    let drive = if cfg!(windows) {
        std::env::var_os("DJ_ORGANIZER_TEST_DRIVE").expect("DJ_ORGANIZER_TEST_DRIVE")
    } else {
        "/dev/shm".into()
    };
    tempfile::tempdir_in(drive).unwrap()
}

fn names_in(dir: &Path) -> Vec<Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| path_bytes(e.unwrap().file_name().as_ref()).to_vec())
        .collect()
}

type Manifest = BTreeMap<PathBuf, [u8; 32]>;

/// Everything but the library's own folder: Windows lets nobody read its lock file while it is open.
fn tree(root: &Path) -> Manifest {
    if !root.exists() {
        return Manifest::new();
    }
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".dj-organizer")
        .map(Result::unwrap)
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.path().to_owned(), hash_file(e.path()).unwrap()))
        .collect()
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (src, dj) = (root.join("music"), root.join("DJ"));
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dj).unwrap();
        Self {
            dir,
            src,
            layout: MasterLayout::new(dj),
        }
    }
    fn put(&self, name: impl AsRef<Path>, bytes: &[u8]) -> PathBuf {
        let p = self.src.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, bytes).unwrap();
        p
    }
    fn song(&self, name: impl AsRef<Path>, seed: u64, artist: &str, title: &str) -> PathBuf {
        self.put(
            name,
            &flac(seed, 200, &[("ARTIST", artist), ("TITLE", title)]),
        )
    }
    /// Everything on disk except the database and the lists.
    fn music(&self) -> Manifest {
        let mut m = tree(self.dir.path().canonicalize().unwrap().as_path());
        m.retain(|p, _| !p.starts_with(self.layout.playlists()));
        m
    }
    fn open(&self) -> Session {
        Session::open(&self.layout).unwrap()
    }
    fn scan(&self, s: &mut Session) -> ScanReport {
        let roots = [self.src.clone(), self.layout.root().to_owned()];
        let opt = ScanOptions {
            excluded: vec![self.layout.root().join("_quarantine")],
            mounts: Mounts::read().unwrap(),
            progress: &mut |_| {},
        };
        scan(&mut s.lib, &roots, opt).unwrap()
    }
    fn import(&self, s: &mut Session) -> playlists::Imported {
        let r =
            playlists::import(&mut s.lib, &self.layout, std::slice::from_ref(&self.src)).unwrap();
        assert_eq!(
            playlists::write_all(s.lib.conn(), &self.layout).unwrap(),
            [""; 0]
        );
        r
    }
    fn hash(&self, s: &mut Session) {
        let r = groups::hash_candidates(&mut s.lib, &self.layout.tracks(), &mut |_, _| {}).unwrap();
        assert!(r.failed.is_empty(), "{:?}", r.failed);
    }
    fn find(&self, s: &mut Session) -> Found {
        self.hash(s);
        groups::find(&s.lib, &self.layout.tracks()).unwrap()
    }
    fn organize(&self, s: &mut Session) -> anyhow::Result<RunReport> {
        self.hash(s);
        let p = plan(&s.lib, &self.layout, &PlanOptions::default()).unwrap();
        s.apply(&p, &mut |_, _| {})
    }
    fn undo(&self, s: &mut Session, run: i64) -> RunReport {
        s.undo(run, false, &mut |_, _| {}).unwrap()
    }
    /// Every playlist by name, as the files its m3u8 points to. They must all exist.
    fn lists(&self) -> BTreeMap<String, Vec<PathBuf>> {
        let mut out = BTreeMap::new();
        for e in fs::read_dir(self.layout.playlists()).into_iter().flatten() {
            let p = e.unwrap().path();
            let l =
                dj_organizer_export::m3u8::read(&p, self.src.ancestors().last().unwrap()).unwrap();
            assert_eq!(l.rejected, [""; 0]);
            for f in &l.entries {
                assert!(f.is_file(), "{} in {}", f.display(), p.display());
            }
            let name = p.file_stem().unwrap().to_string_lossy().into_owned();
            out.insert(name, l.entries);
        }
        out
    }
    fn rows(&self, s: &Session) -> Vec<(i64, i64, i64)> {
        s.lib
            .conn()
            .prepare("SELECT playlist_id, position, file_id FROM playlist_items ORDER BY 1,2")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }
    fn undo_everything(&self, s: &mut Session) {
        let all = runs(s.lib.conn()).unwrap();
        for r in all.iter().rev().filter(|r| r.state == "applied") {
            let u = self.undo(s, r.id);
            assert!(u.skipped.is_empty(), "{:?}", u.skipped);
        }
    }
}

fn hashes(m: &Manifest) -> Vec<[u8; 32]> {
    let mut v: Vec<_> = m.values().copied().collect();
    v.sort_unstable();
    v
}

/// 560 files: exact copies, retagged copies, renamed copies, odd names, name clashes.
fn collection(w: &World) -> usize {
    for i in 0..300u64 {
        let folder = format!("Set {}", i % 7);
        let name = format!("{folder}/{:02} - song {i}.flac", i % 50 + 1);
        w.song(
            name,
            i,
            &format!("Artist {}", i % 40),
            &format!("Title {i}"),
        );
    }
    for i in 0..90u64 {
        let tags = [
            ("ARTIST", format!("Artist {}", i % 40)),
            ("TITLE", format!("Title {i}")),
        ];
        let tags = tags.each_ref().map(|(k, v)| (*k, v.as_str()));
        w.put(format!("copies/{i}.flac"), &flac(i, 200, &tags));
        w.put(
            format!("Set 1 (old)/renamed {i}.FLAC"),
            &flac(i, 200, &tags),
        );
    }
    for i in 50..110u64 {
        w.put(
            format!("retagged/{i}.flac"),
            &flac(i, 200, &[("TITLE", "x")]),
        );
    }
    for i in 0..10u64 {
        w.put(
            format!("mp3/{i}.mp3"),
            &mp3(1000 + i, 61, "Čudna", &format!("Šum {i}")),
        );
        w.put(format!("mp3 b/{i}.mp3"), &mp3(1000 + i, 61, "Čudna", "?"));
    }
    let odd: [&[u8]; 16] = [
        b"\xff\xfe\x80.flac",
        b"line\nbreak.flac",
        b"tab\t \x1b[31m.flac",
        b"trailing dot..flac",
        b" lead.flac",
        b"#hash.flac",
        b"CON.flac",
        b"a:b?c*.flac",
        b"\"quote\" <b>.flac",
        b"back\\slash.flac",
        "Žič & Šö 🎵.flac".as_bytes(),
        b"-rf.flac",
        b"%s%n.flac",
        b"$(id).flac",
        b"'; DROP TABLE files;--.flac",
        b".flac.flac",
    ];
    for (i, n) in odd.iter().enumerate() {
        let i = i as u64;
        let mut at = PathBuf::from("odd ");
        at.push(bytes_path(n.to_vec()));
        let music = flac(2000 + i, 200, &[]);
        fs::create_dir_all(w.src.join("odd ")).unwrap();
        // NTFS cannot hold a name that is not Unicode, and Windows has more names that are none.
        let written = fs::write(w.src.join(at), &music);
        if written.is_err() || !names_in(&w.src.join("odd ")).contains(&n.to_vec()) {
            w.put(format!("odd /replaced {i}.flac"), &music);
        }
    }
    let bad = [
        "../../../etc",
        "AC/DC",
        "aux",
        "artist 1",
        "...",
        "ARTIST 1",
        "a\0b",
        "Artist 1",
    ];
    for (i, a) in bad.iter().enumerate() {
        w.song(format!("clash/{i}.flac"), 3000 + i as u64, a, "Title 1");
    }
    w.put("copies/cover.jpg", b"picture");
    300 + 180 + 60 + 20 + odd.len() + bad.len()
}

#[test]
fn a_whole_collection_there_and_back() {
    let w = World::new();
    let n = collection(&w);
    let before = w.music();
    let mut s = w.open();
    let r = w.scan(&mut s);
    assert_eq!(
        (r.found, r.read, r.broken, r.skipped),
        (n, n, 0, 0),
        "{:?}",
        r.warnings
    );
    assert_eq!(w.scan(&mut s).read, 0);
    // One name in the collection has a line break, which a list cannot hold until the file is renamed.
    // Windows has no such names.
    let line_break =
        usize::from(names_in(&w.src.join("odd ")).contains(&b"line\nbreak.flac".to_vec()));
    assert!(cfg!(windows) || line_break == 1);
    let imported = w.import_all_but(&mut s, line_break);
    assert_eq!(imported, 14);
    let (lists, rows) = (w.lists(), w.rows(&s));

    let r = w.organize(&mut s).unwrap();
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    assert_eq!(r.problems, [""; 0]);
    assert_eq!(r.moved, n);

    // Nothing is lost, every recording is in Tracks once, only the picture stays.
    let after = w.music();
    assert_eq!(hashes(&after), hashes(&before));
    let tracks = tree(&w.layout.tracks());
    assert_eq!(tracks.len(), n - 180 - 60 - 10);
    let audio: BTreeSet<_> = tracks
        .keys()
        .map(|p| {
            dj_organizer_scan::audio::hash(&mut fs::File::open(p).unwrap())
                .unwrap()
                .audio
        })
        .collect();
    assert_eq!(audio.len(), tracks.len());
    assert_eq!(tree(&w.src).len(), 1);
    let folded: BTreeSet<_> = tracks
        .keys()
        .map(|p| dj_organizer_export::names::fold(&p.to_string_lossy()))
        .collect();
    assert_eq!(folded.len(), tracks.len(), "names differ by more than case");
    for p in tracks.keys() {
        let name = p.file_name().unwrap().to_str().expect("valid names");
        assert!(
            !name.contains(|c: char| c.is_control() || r#"<>:"\|?*"#.contains(c)),
            "{name}"
        );
    }
    // Copies keep their original path.
    let copy = w.src.join("retagged/50.flac");
    let kept = if cfg!(windows) {
        quarantine_path(&w.layout, r.run, &copy)
    } else {
        let q = w.layout.quarantine(r.run);
        q.join(copy.strip_prefix("/").unwrap())
    };
    assert!(kept.is_file());

    // All lists exist, are as long as before and play the same audio.
    let moved = w.lists();
    assert_eq!(moved.len(), lists.len());
    for (name, files) in &moved {
        assert!(
            files.iter().all(|f| f.starts_with(w.layout.tracks())),
            "{name}"
        );
        assert_eq!(
            files.len(),
            lists[name].len() + if name == "music - odd" { line_break } else { 0 },
            "{name}"
        );
    }

    // The library knows all this: nothing to read, nothing to do.
    let r2 = w.scan(&mut s);
    assert_eq!((r2.read, r2.missing), (0, 0));
    assert_eq!(w.organize(&mut s).unwrap().moved, 0);

    let u = w.undo(&mut s, r.run);
    assert!(u.skipped.is_empty(), "{:?}", u.skipped);
    assert_eq!(w.music(), before);
    assert_eq!(w.lists(), lists);
    assert_eq!(w.rows(&s), rows);
    assert_eq!(tree(&w.layout.tracks()).len(), 0);
    let r3 = w.scan(&mut s);
    assert_eq!((r3.read, r3.missing, r3.unchanged), (0, 0, n));
}

impl World {
    fn import_all_but(&self, s: &mut Session, left_out: usize) -> usize {
        let r =
            playlists::import(&mut s.lib, &self.layout, std::slice::from_ref(&self.src)).unwrap();
        assert_eq!(r.warnings, [""; 0]);
        let p = playlists::write_all(s.lib.conn(), &self.layout).unwrap();
        assert_eq!(p.len(), left_out, "{p:?}");
        r.lists.len()
    }

    /// Two copies in different folders, one retagged, one unique file.
    fn small() -> Self {
        let w = Self::new();
        w.song("A/1.flac", 1, "Umek", "One");
        w.song("B/1 copy.flac", 1, "Umek", "One");
        w.put("B/2.flac", &flac(1, 200, &[("TITLE", "one")]));
        w.song("B/3.flac", 2, "Umek", "Two");
        w
    }
}

const WAYS: [(bool, bool, bool); 5] = [
    (false, false, false),
    (true, false, false),
    (true, true, false),
    (false, false, true),
    (true, true, true),
];
const STEPS: [Step; 6] = [
    Step::Journalled,
    Step::Linked,
    Step::Reserved,
    Step::PartWritten,
    Step::Published,
    Step::Moved,
];

fn crashing(way: (bool, bool, bool), step: Step, skip: usize) -> Mover {
    Mover {
        crash_at: Some(step),
        crash_skip: Cell::new(skip),
        no_rename: way.0,
        no_link: way.1,
        always_copy: way.2,
    }
}

/// Stops at every step of every move, in every way a file can move, and starts again.
#[test]
fn a_crash_at_any_point_loses_nothing() {
    let mut crashes = 0;
    for way in WAYS {
        for step in STEPS {
            for skip in 0..4 {
                for undoing in [false, true] {
                    let what = format!("{way:?} {step:?} {skip} undoing={undoing}");
                    let w = World::small();
                    let before = w.music();
                    let mut s = w.open();
                    w.scan(&mut s);
                    w.import(&mut s);
                    let lists = w.lists();
                    let done = if undoing {
                        w.organize(&mut s).unwrap().run
                    } else {
                        0
                    };
                    drop(s);

                    let mut s = Session::open_with(&w.layout, crashing(way, step, skip)).unwrap();
                    let failed = if undoing {
                        s.undo(done, false, &mut |_, _| {}).is_err()
                    } else {
                        w.organize(&mut s).is_err()
                    };
                    drop(s);
                    crashes += usize::from(failed);

                    let mut s = w.open();
                    assert_eq!(s.recovered.is_empty(), !failed, "{what}: {:?}", s.recovered);
                    assert_eq!(hashes(&w.music()), hashes(&before), "{what}");
                    w.lists();
                    let r = w.scan(&mut s);
                    assert_eq!((r.read, r.missing), (0, 0), "{what}");
                    if !undoing {
                        w.organize(&mut s).unwrap();
                        assert_eq!(tree(&w.layout.tracks()).len(), 2, "{what}");
                    }
                    w.undo_everything(&mut s);
                    assert_eq!(w.music(), before, "{what}");
                    assert_eq!(w.lists(), lists, "{what}");
                }
            }
        }
    }
    #[cfg(windows)]
    // link: 3 steps, copy: 4; undo has no journalled step.
    assert_eq!(crashes, (3 * 2 + 4 * 3) * 4 + (2 * 2 + 3 * 3) * 4);
    #[cfg(unix)]
    // rename: 2 steps, link: 3, reserve: 3, copy: 4, copy + reserve: 5; undo has no journalled step.
    assert_eq!(crashes, (2 + 3 + 3 + 4 + 5) * 4 + (1 + 2 + 2 + 3 + 4) * 4);
}

#[test]
fn folders_with_copies_must_be_playlists() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.hash(&mut s);
    let opt = PlanOptions::default();
    let p = plan(&s.lib, &w.layout, &opt).unwrap();
    assert_eq!(p.not_imported, [w.src.join("A"), w.src.join("B")].into());
    w.import(&mut s);
    assert!(
        plan(&s.lib, &w.layout, &opt)
            .unwrap()
            .not_imported
            .is_empty()
    );
    // A copy added after the import is not in the list yet.
    w.song("A/9.flac", 1, "Umek", "One");
    w.scan(&mut s);
    w.hash(&mut s);
    let p = plan(&s.lib, &w.layout, &opt).unwrap();
    assert_eq!(p.not_imported, [w.src.join("A")].into());
}

#[test]
fn a_file_changed_after_the_plan_is_left_alone() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.hash(&mut s);
    let p = plan(&s.lib, &w.layout, &PlanOptions::default()).unwrap();
    // Same size and same date, one byte of music differs.
    let copy = w.src.join("B/1 copy.flac");
    let date = copy.metadata().unwrap().modified().unwrap();
    let mut bytes = fs::read(&copy).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&copy, &bytes).unwrap();
    let f = fs::File::options().write(true).open(&copy).unwrap();
    f.set_modified(date).unwrap();
    let r = s.apply(&p, &mut |_, _| {}).unwrap();
    assert_eq!(r.skipped.len(), 1, "{:?}", r.skipped);
    assert_eq!(fs::read(&copy).unwrap(), bytes);
    // The next scan notices although size and date are equal.
    assert_eq!(w.scan(&mut s).read, 1);
}

#[test]
fn copies_stay_when_the_keeper_is_gone_or_changed() {
    for change in ["remove", "edit"] {
        let w = World::small();
        let mut s = w.open();
        w.scan(&mut s);
        let keeper = w.find(&mut s).exact[0].keeper.path.clone();
        let p = plan(&s.lib, &w.layout, &PlanOptions::default()).unwrap();
        if change == "remove" {
            fs::remove_file(&keeper).unwrap();
        } else {
            fs::write(&keeper, flac(77, 200, &[])).unwrap();
        }
        let r = s.apply(&p, &mut |_, _| {}).unwrap();
        assert_eq!(
            (r.moved, r.skipped.len()),
            (1, 3),
            "{change}: {:?}",
            r.skipped
        );
        assert_eq!(tree(&w.layout.quarantine(r.run)).len(), 0);
    }
}

#[test]
#[cfg_attr(
    windows,
    ignore = "making links needs administrator rights, check.yml runs it"
)]
fn hard_links_and_symlinks_are_not_copies() {
    let w = World::new();
    let a = w.song("A/1.flac", 1, "Umek", "One");
    fs::hard_link(&a, w.src.join("2.flac")).unwrap();
    symlink(&a, &w.src.join("3.flac"));
    let mut s = w.open();
    w.scan(&mut s);
    let f = w.find(&mut s);
    assert_eq!((f.exact.len(), f.links.len()), (0, 1));
    let r = w.organize(&mut s).unwrap();
    assert_eq!(r.moved, 1);
    assert_eq!(tree(&w.layout.root().join("_quarantine")).len(), 0);
    assert_eq!(w.organize(&mut s).unwrap().moved, 0);
}

#[test]
fn only_one_process_at_a_time() {
    let w = World::small();
    let s = w.open();
    let e = Session::open(&w.layout).err().unwrap();
    assert!(e.to_string().contains("another dj-organizer"), "{e}");
    drop(s);
    w.open();
}

#[test]
fn a_program_started_meanwhile_does_not_keep_the_lock() {
    let w = World::new();
    let s = w.open();
    // What a program started by another thread has until it runs: the same open file.
    let inherited = s.lock_file().try_clone().unwrap();
    drop(s);
    drop(w.open());
    drop(inherited);
}

#[test]
fn an_occupied_name_is_never_overwritten() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.hash(&mut s);
    let p = plan(&s.lib, &w.layout, &PlanOptions::default()).unwrap();
    let taken = w.layout.tracks().join("Umek/Umek - Two.flac");
    fs::create_dir_all(taken.parent().unwrap()).unwrap();
    fs::write(&taken, b"").unwrap();
    let r = s.apply(&p, &mut |_, _| {}).unwrap();
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(fs::read(&taken).unwrap(), b"");
    assert!(w.src.join("B/3.flac").is_file());

    // The same on the way back.
    let old = w.src.join("A/1.flac");
    let was_moved = !old.exists();
    assert!(was_moved);
    fs::write(&old, b"new here").unwrap();
    let u = w.undo(&mut s, r.run);
    assert_eq!(u.skipped.len(), 1);
    assert_eq!(fs::read(&old).unwrap(), b"new here");
    fs::remove_file(&old).unwrap();
    assert!(w.undo(&mut s, r.run).skipped.is_empty());
    assert!(old.is_file());
    assert_eq!(runs(s.lib.conn()).unwrap()[0].state, "undone");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "making links needs administrator rights, check.yml runs it"
)]
fn a_symlink_in_tracks_leads_nowhere() {
    let w = World::small();
    let outside = w.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::create_dir(w.layout.tracks()).unwrap();
    symlink(&outside, &w.layout.tracks().join("Umek"));
    let mut s = w.open();
    w.scan(&mut s);
    let r = w.organize(&mut s).unwrap();
    assert_eq!(r.skipped.len(), 2, "{:?}", r.skipped);
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn undo_moves_an_edited_file_only_when_asked() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    let run = w.organize(&mut s).unwrap().run;
    let track = w.layout.tracks().join("Umek/Umek - Two.flac");
    let edited = flac(2, 200, &[("ARTIST", "Umek"), ("TITLE", "Two, better tags")]);
    fs::write(&track, &edited).unwrap();
    assert_eq!(w.undo(&mut s, run).skipped.len(), 1);
    assert!(track.is_file());
    let u = s.undo(run, true, &mut |_, _| {}).unwrap();
    assert!(u.skipped.is_empty());
    assert_eq!(fs::read(w.src.join("B/3.flac")).unwrap(), edited);
    assert_eq!(w.scan(&mut s).read, 1);
}

#[test]
fn undo_goes_backwards_and_needs_the_old_folders() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    let first = w.organize(&mut s).unwrap().run;
    // A copy with better tags replaces the file in Tracks and takes its name.
    w.put(
        "C/new.flac",
        &flac(
            2,
            200,
            &[
                ("ARTIST", "Umek"),
                ("TITLE", "Two"),
                ("GENRE", "Techno"),
                ("ALBUM", "x"),
            ],
        ),
    );
    w.scan(&mut s);
    let r = w.organize(&mut s).unwrap();
    assert_eq!((r.moved, r.skipped.len()), (2, 0), "{:?}", r.skipped);
    assert_eq!(tree(&w.layout.tracks()).len(), 2);
    assert!(w.layout.tracks().join("Umek/Umek - Two.flac").is_file());
    let e = s.undo(first, false, &mut |_, _| {}).unwrap_err();
    assert!(e.to_string().contains(&format!("run {}", r.run)), "{e}");
    assert!(w.undo(&mut s, r.run).skipped.is_empty());

    // As if the drive with the old folder was not mounted.
    fs::rename(w.src.join("B"), w.src.join("away")).unwrap();
    assert_eq!(w.undo(&mut s, first).skipped.len(), 3);
    assert!(!w.src.join("B").exists());
    fs::rename(w.src.join("away"), w.src.join("B")).unwrap();
    assert!(w.undo(&mut s, first).skipped.is_empty());
}

#[test]
fn purge_deletes_only_replaced_copies() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    let run = w.organize(&mut s).unwrap().run;
    let quarantine = w.layout.quarantine(run);
    assert_eq!(tree(&quarantine).len(), 2);
    let keeper = w.layout.tracks().join("Umek/Umek - One.flac");

    // Without the file that replaced them, the copies are the last ones.
    let aside = w.dir.path().join("aside");
    fs::rename(&keeper, &aside).unwrap();
    let r = s.purge(run).unwrap();
    assert_eq!((r.moved, r.skipped.len()), (0, 2));
    fs::write(&keeper, flac(9, 200, &[])).unwrap();
    assert_eq!(s.purge(run).unwrap().moved, 0);
    assert_eq!(tree(&quarantine).len(), 2);
    fs::rename(&aside, &keeper).unwrap();

    let tracks = tree(&w.layout.tracks());
    let r = s.purge(run).unwrap();
    assert_eq!((r.moved, r.skipped.len()), (2, 0));
    assert!(!quarantine.exists());
    assert_eq!(tree(&w.layout.tracks()), tracks);
    let e = s.undo(run, false, &mut |_, _| {}).unwrap_err();
    assert!(e.to_string().contains("purged"), "{e}");
}

#[test]
#[cfg_attr(
    windows,
    ignore = "needs a second drive: DJ_ORGANIZER_TEST_DRIVE=<for example S:\\>"
)]
fn another_file_system_and_back() {
    let w = World::small();
    let far = on_another_drive();
    let far = far.path().canonicalize().unwrap();
    let a = far.join("far.flac");
    fs::write(&a, flac(5, 200, &[("ARTIST", "Far"), ("TITLE", "Away")])).unwrap();
    fs::write(far.join("copy.flac"), flac(1, 200, &[])).unwrap();
    let (before, near) = (tree(&far), w.music());
    let mut s = w.open();
    w.scan(&mut s);
    let opt = ScanOptions {
        excluded: vec![],
        mounts: Mounts::read().unwrap(),
        progress: &mut |_| {},
    };
    scan(&mut s.lib, std::slice::from_ref(&far), opt).unwrap();
    let r = w.organize(&mut s).unwrap();
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    assert_eq!(tree(&far).len(), 0);
    assert!(w.layout.tracks().join("Far/Far - Away.flac").is_file());
    assert!(w.undo(&mut s, r.run).skipped.is_empty());
    assert_eq!((tree(&far), w.music()), (before, near));
}

#[test]
fn importing_again_after_organize_keeps_the_list() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.import(&mut s);
    w.organize(&mut s).unwrap();
    w.song("B/4.flac", 9, "New", "Song");
    w.scan(&mut s);
    w.import(&mut s);
    let b = &w.lists()["music - B"];
    assert_eq!(b.len(), 3, "{b:?}");
    assert!(b[2].ends_with("B/4.flac"));
}

/// A tune of pure tones; `loud` and `rate` stand for another encode.
fn wav(tune: u64, seconds: u32, rate: u32, loud: f64) -> Vec<u8> {
    let notes = testfiles::noise(tune + 1, seconds as usize * 2 + 2);
    let mut data = Vec::new();
    for i in 0..seconds * rate {
        let t = f64::from(i) / f64::from(rate);
        let k = (t * 2.0) as usize;
        let tone = |n: u8| {
            let f = 220.0 * 2f64.powf(f64::from(n % 24) / 12.0);
            (t * f * std::f64::consts::TAU).sin()
        };
        let v = (tone(notes[k]) + tone(notes[k + 1] / 3)) * 0.4 * loud;
        data.extend(((v * 30_000.0) as i16).to_le_bytes());
    }
    let mut f = b"RIFF".to_vec();
    f.extend((36 + data.len() as u32).to_le_bytes());
    f.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    f.extend(rate.to_le_bytes());
    f.extend((rate * 2).to_le_bytes());
    f.extend(b"\x02\0\x10\0data");
    f.extend((data.len() as u32).to_le_bytes());
    f.extend(data);
    f
}

#[test]
fn another_encode_moves_only_when_confirmed() {
    let w = World::new();
    let best = w.put("best.wav", &wav(1, 70, 22_050, 1.0));
    let worse = w.put("worse.wav", &wav(1, 71, 11_025, 0.6));
    let twin = w.put("twin.wav", &wav(1, 71, 11_025, 0.6));
    w.put("other.wav", &wav(2, 70, 22_050, 1.0));
    w.put("shorter.wav", &wav(1, 62, 22_050, 1.0));
    let mut s = w.open();
    w.scan(&mut s);
    w.hash(&mut s);
    let tracks = w.layout.tracks();
    let r = groups::fingerprint_units(&mut s.lib, &tracks, &mut |_, _| {}).unwrap();
    assert_eq!((r.read, r.failed.len()), (4, 0), "{:?}", r.failed);
    let again = groups::fingerprint_units(&mut s.lib, &tracks, &mut |_, _| {}).unwrap();
    assert_eq!(again.read, 0);

    let f = groups::find(&s.lib, &tracks).unwrap();
    assert_eq!((f.exact.len(), f.similar.len()), (1, 1), "{f:#?}");
    let g = &f.similar[0];
    assert_eq!((g.level(), &g.keeper.path), (3, &best));
    let copies: Vec<_> = g.copies.iter().map(|c| &c.0.path).collect();
    assert_eq!(copies, [&twin, &worse]);

    // Not confirmed: only the exact twin is a copy.
    let plan_with = |s: &Session, ids: &[&str]| {
        let confirmed = ids.iter().map(|x| x.to_string()).collect();
        let opt = PlanOptions {
            confirmed,
            ..PlanOptions::default()
        };
        plan(&s.lib, &w.layout, &opt)
    };
    let quarantined = |p: &crate::plan::Plan| {
        let q =
            |m: &&crate::plan::Planned| matches!(m.target, crate::plan::Target::Quarantine { .. });
        p.moves.iter().filter(q).count()
    };
    assert_eq!(quarantined(&plan_with(&s, &[]).unwrap()), 1);
    assert!(plan_with(&s, &["000000000000"]).is_err());

    let before = w.music();
    let p = plan_with(&s, &[&g.id]).unwrap();
    assert_eq!(quarantined(&p), 2);
    let r = s.apply(&p, &mut |_, _| {}).unwrap();
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    assert_eq!(tree(&tracks).len(), 3);
    assert!(w.undo(&mut s, r.run).skipped.is_empty());
    assert_eq!(w.music(), before);
}

#[test]
fn similar_names_are_only_a_hint() {
    let w = World::new();
    w.song("a.flac", 1, "Umek", "Lanicor (Original Mix)");
    w.song("b.flac", 2, "UMEK", "lanicor");
    w.song("c.flac", 3, "Umek", "Lanicor (Remix)");
    w.put("07 - umek_lanicor.flac", &flac(4, 200, &[]));
    let mut s = w.open();
    w.scan(&mut s);
    let f = w.find(&mut s);
    assert!(f.exact.is_empty() && f.similar.is_empty());
    assert_eq!((f.names.len(), f.names[0].len()), (1, 3), "{:?}", f.names);
    let r = w.organize(&mut s).unwrap();
    assert_eq!(tree(&w.layout.quarantine(r.run)).len(), 0);
    assert_eq!(tree(&w.layout.tracks()).len(), 4);
}

#[test]
fn best_tags_are_kept_and_playlists_follow() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.import(&mut s);
    let g = w.find(&mut s).exact.remove(0);
    assert_eq!(g.copies.iter().map(|c| c.1).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(g.keeper.title.as_deref(), Some("One"));
    let r = w.organize(&mut s).unwrap();
    let one = w.layout.tracks().join("Umek/Umek - One.flac");
    let two = w.layout.tracks().join("Umek/Umek - Two.flac");
    let l = w.lists();
    assert_eq!(l["music - A"], std::slice::from_ref(&one));
    // Both copies in B were the same track: it is listed once.
    assert_eq!(l["music - B"], [one, two]);
    // Whoever reads the rows directly finds only files in place.
    for (_, _, id) in w.rows(&s) {
        assert!(store::by_id(s.lib.conn(), id).unwrap().unwrap().present);
    }
    w.undo(&mut s, r.run);
}

#[test]
fn only_the_chosen_folder_moves() {
    let w = World::small();
    let mut s = w.open();
    w.scan(&mut s);
    w.hash(&mut s);
    let opt = PlanOptions {
        from: vec![w.src.join("B")],
        ..PlanOptions::default()
    };
    let p = plan(&s.lib, &w.layout, &opt).unwrap();
    s.apply(&p, &mut |_, _| {}).unwrap();
    assert!(w.src.join("A/1.flac").is_file());
    assert_eq!(tree(&w.src).len(), 1);
    // Later the rest is recognised as a copy of what is in Tracks.
    let r = w.organize(&mut s).unwrap();
    assert_eq!(tree(&w.src).len(), 0);
    assert_eq!((r.moved, tree(&w.layout.tracks()).len()), (1, 2));
}
