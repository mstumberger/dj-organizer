use std::{collections::HashSet, path::Path};

use dj_organizer_core::{Library, MasterLayout, paths, rusqlite::params};
use dj_organizer_scan::files::path_bytes;

use crate::{suggest::genres, *};

fn library() -> Library {
    let lib = Library::open_in_memory().unwrap();
    dj_organizer_scan::prepare(lib.conn()).unwrap();
    prepare(lib.conn()).unwrap();
    lib
}

fn add(lib: &Library, id: i64, path: &str, genre: Option<&str>) {
    lib.conn()
        .execute(
            "INSERT INTO files(id, path, size, mtime_ns, genre) VALUES (?1, ?2, 1, 1, ?3)",
            params![id, path_bytes(Path::new(path)), genre],
        )
        .unwrap();
}

fn master() -> MasterLayout {
    MasterLayout::new("/dj")
}

fn named(lib: &Library, name: &str) -> Tag {
    let id = find(lib.conn(), name).unwrap().unwrap();
    list(lib.conn())
        .unwrap()
        .into_iter()
        .find(|t| t.id == id)
        .unwrap()
}

/// Names of what is suggested and nothing the user has settled.
fn open_names(lib: &Library) -> Vec<String> {
    list(lib.conn())
        .unwrap()
        .into_iter()
        .filter(|t| t.suggested > 0)
        .map(|t| t.name)
        .collect()
}

#[test]
fn genre_text_is_split_and_numbers_get_names() {
    for (text, want) in [
        ("Hard Techno", &["Hard Techno"][..]),
        (
            "Hard Techno; Schranz/Techno, Rave",
            &["Hard Techno", "Schranz", "Techno", "Rave"],
        ),
        ("(17)", &["Rock"]),
        ("(18)Hard  Techno", &["Techno", "Hard Techno"]),
        ("(7)(18)", &["Hip-Hop", "Techno"]),
        ("7", &["Hip-Hop"]),
        ("Schranz (Hard)", &["Schranz (Hard)"]),
        ("(999)", &[]),
        ("Other;;  ; 2021", &[]),
        ("a\u{202e}b", &[]),
        ("R&B", &["R&B"]),
    ] {
        assert_eq!(genres(text), want, "{text}");
    }
    assert!(genres(&"x".repeat(500)).is_empty());
}

#[test]
fn a_suggestion_counts_only_after_it_is_accepted() {
    let lib = library();
    let c = lib.conn();
    add(&lib, 1, "/dj/HARD TECHNO/a.mp3", Some("Schranz"));
    add(&lib, 2, "/dj/HARD TECHNO/b.mp3", Some("hard-techno"));
    add(&lib, 3, "/dj/rap/c.mp3", Some("Hip Hop"));
    assert_eq!(suggest(c, &master()).unwrap(), 5);
    assert_eq!(
        open_names(&lib),
        ["HARD TECHNO", "Hip Hop", "rap", "Schranz"]
    );
    assert!(by_track(c).unwrap().is_empty());

    let hard = named(&lib, "hard techno");
    assert_eq!((hard.own, hard.tracks, hard.suggested), (false, 0, 2));
    assert_eq!(accept(c, hard.id, Some(&[1])).unwrap(), 1);
    assert_eq!(refuse(c, hard.id, None).unwrap(), 1);
    refuse(c, named(&lib, "rap").id, None).unwrap();

    // Asking again brings back what is open, nothing that was settled.
    suggest(c, &master()).unwrap();
    assert_eq!(open_names(&lib), ["Hip Hop", "Schranz"]);
    let hard = named(&lib, "Hard Techno");
    assert_eq!((hard.own, hard.tracks, hard.suggested), (true, 1, 0));
    assert_eq!(by_track(c).unwrap(), [(1, vec![hard.id])].into());
}

#[test]
fn folder_names_come_from_below_the_scanned_folder() {
    let lib = library();
    add(&lib, 1, "/mnt/disk/stuff/HARDCORE/x.mp3", None);
    add(
        &lib,
        2,
        "/mnt/disk/stuff/SCHRANZ/2021/Some One - An Album/y.mp3",
        None,
    );
    add(&lib, 3, "/dj/Tracks/moved.mp3", None);
    lib.conn()
        .execute_batch(
            "INSERT INTO runs(id, kind, started_at, state) VALUES (1, 'organize', 0, 'applied');
             INSERT INTO moves(run_id, seq, file_id, from_path, to_path, size, content_hash, state)
             VALUES (1, 1, 3, CAST('/mnt/disk/stuff/ACID/moved.mp3' AS BLOB), CAST('/dj/Tracks/moved.mp3' AS BLOB), 1, x'00', 'done');",
        )
        .unwrap();
    suggest(lib.conn(), &master()).unwrap();
    assert_eq!(open_names(&lib), ["ACID", "HARDCORE", "SCHRANZ", "stuff"]);
}

fn on_drive(lib: &Library, id: i64, path: &str, mount: &str) {
    add(lib, id, path, None);
    lib.conn()
        .execute(
            "INSERT INTO scan_audio(file_id, mount) VALUES (?1, ?2)",
            params![id, path_bytes(Path::new(mount))],
        )
        .unwrap();
}

#[test]
fn a_copy_number_does_not_make_an_empty_folder_name_a_tag() {
    let lib = library();
    let folders = [
        "New folder (2)",
        "New folder (4)",
        "New Folder",
        "new_folder_3",
        "New folder 2",
        "New folder - Copy",
        "New folder - Copy (2)",
        "Nova mapa",
        "Nova mapa (3)",
        "Nova mapa - kopija",
        "Neue Ordner",
        "Neuer Ordner (2)",
        "untitled 7",
        "TEMP",
        "usb 2",
        "Backup (12)",
        "MP3 2",
        // These say something and stay whole.
        "Schranz 2",
        "Hardcore (3)",
        "Backup techno",
        "USB killers",
    ];
    for (i, folder) in folders.iter().enumerate() {
        let path = format!("/x/music/{folder}/a.mp3");
        on_drive(&lib, i as i64 + 1, &path, "/x");
    }
    suggest(lib.conn(), &master()).unwrap();
    assert_eq!(
        open_names(&lib),
        ["Backup techno", "Hardcore (3)", "Schranz 2", "USB killers"]
    );
}

#[test]
fn the_folder_all_files_share_is_suggested() {
    let lib = library();
    let base = "/media/1TB/industrial hardware";
    for (id, rest) in [
        (1, "a.mp3"),
        (2, "New folder (2)/b.mp3"),
        (3, "New folder (4)/c.mp3"),
    ] {
        on_drive(&lib, id, &format!("{base}/{rest}"), "/media/1TB");
    }
    suggest(lib.conn(), &master()).unwrap();
    assert_eq!(open_names(&lib), ["industrial hardware"]);
    assert_eq!(named(&lib, "industrial hardware").suggested, 3);
}

#[test]
fn a_shared_folder_that_is_a_place_is_not_suggested() {
    // As the library writes it.
    let home = paths::folder(std::env::home_dir().unwrap());
    let home = home.to_str().unwrap();
    let above_home = Path::new(home).parent().unwrap().to_str().unwrap();
    for (shared, mount) in [
        ("/media/Techno disk", "/media/Techno disk"),
        ("/media", "/media/Techno disk"),
        (home, "/"),
        (above_home, "/"),
        // Directly above the master folder.
        ("/disk/sets", "/disk"),
        ("/disk/Backup (2)", "/disk"),
        ("/disk/Some One - An Album", "/disk"),
    ] {
        let lib = library();
        for (id, name) in [(1, "a.mp3"), (2, "b.mp3")] {
            let path = Path::new(shared).join(name);
            on_drive(&lib, id, path.to_str().unwrap(), mount);
        }
        suggest(lib.conn(), &MasterLayout::new("/disk/sets/DJ")).unwrap();
        assert_eq!(open_names(&lib), [""; 0], "{shared}");
    }
    let lib = library();
    add(&lib, 1, "/disk/sets/DJ/a.mp3", None);
    suggest(lib.conn(), &MasterLayout::new("/disk/sets/DJ")).unwrap();
    assert_eq!(open_names(&lib), [""; 0], "the master folder");
}

#[test]
fn old_suggestions_that_no_longer_come_up_disappear() {
    let lib = library();
    let c = lib.conn();
    for id in 1..=3 {
        on_drive(&lib, id, &format!("/x/music/{id}.mp3"), "/x");
    }
    // As an older version left them: one tag only suggested, one the user took for a track.
    c.execute_batch(
        "INSERT INTO tags(id, name, folded, own) VALUES (1, 'New folder (2)', 'new folder (2)', 0),
                                                        (2, 'New folder (4)', 'new folder (4)', 1);
         INSERT INTO track_tags(file_id, tag_id, source) VALUES
           (1, 1, 'suggested'), (2, 1, 'suggested'), (2, 2, 'manual'), (3, 2, 'suggested');",
    )
    .unwrap();
    assert_eq!(suggest(c, &master()).unwrap(), 0);
    let left = list(c).unwrap();
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].id, left[0].tracks, left[0].suggested), (2, 1, 0));
}

#[test]
fn names_are_unique_without_case_and_checked() {
    let lib = library();
    let c = lib.conn();
    let id = create(c, "  Šranc  hard ").unwrap();
    assert_eq!(named(&lib, "šRANC HARD").name, "Šranc hard");
    for bad in ["ŠRANC-hard", "", "  ", "--", "a\u{202e}b", &"x".repeat(61)] {
        assert!(create(c, bad).is_err(), "{bad:?}");
    }
    let other = create(c, "Techno").unwrap();
    assert!(rename(c, other, "šranc Hard").is_err());
    rename(c, id, "ŠRANC HARD").unwrap();
    assert_eq!(named(&lib, "šranc hard").id, id);
    assert!(rename(c, 99, "x").is_err());
    assert!(set(c, &[1], id, true).is_err(), "no such track");
}

#[test]
fn renamed_and_merged_names_lead_to_the_tag_that_is_left() {
    let lib = library();
    let c = lib.conn();
    add(&lib, 1, "/music/a.mp3", Some("Hiphop"));
    add(&lib, 2, "/music/b.mp3", Some("Rap"));
    add(&lib, 3, "/music/c.mp3", None);
    suggest(c, &master()).unwrap();
    let (hiphop, rap) = (named(&lib, "Hiphop").id, named(&lib, "Rap").id);
    accept(c, hiphop, None).unwrap();
    set(c, &[3], rap, true).unwrap();
    rename(c, hiphop, "Hip Hop").unwrap();
    merge(c, rap, hiphop).unwrap();
    assert!(merge(c, hiphop, hiphop).is_err());

    let left = named(&lib, "rap");
    assert_eq!((left.id, left.name.as_str()), (hiphop, "Hip Hop"));
    assert_eq!((left.tracks, left.suggested), (2, 1));
    add(&lib, 4, "/music/d.mp3", Some("hiphop, rap"));
    suggest(c, &master()).unwrap();
    assert_eq!(suggested(c, hiphop).unwrap(), [2, 4]);
    assert_eq!(list(c).unwrap().len(), 1);
}

#[test]
fn a_deleted_tag_is_not_suggested_until_the_user_makes_it_again() {
    let lib = library();
    let c = lib.conn();
    add(&lib, 1, "/music/a.mp3", Some("Rave"));
    suggest(c, &master()).unwrap();
    let id = named(&lib, "Rave").id;
    accept(c, id, None).unwrap();
    delete(c, id).unwrap();
    assert_eq!(suggest(c, &master()).unwrap(), 0);
    assert!(list(c).unwrap().is_empty() && by_track(c).unwrap().is_empty());
    create(c, "RAVE").unwrap();
    assert_eq!(suggest(c, &master()).unwrap(), 1);
}

#[test]
fn the_kept_file_gets_the_tags_of_its_copies() {
    let lib = library();
    let c = lib.conn();
    for id in 1..=3 {
        add(&lib, id, &format!("/music/{id}.mp3"), Some("Acid"));
    }
    suggest(c, &master()).unwrap();
    let acid = named(&lib, "Acid").id;
    let own = create(c, "Peak time").unwrap();
    set(c, &[2], own, true).unwrap();
    refuse(c, acid, Some(&[1])).unwrap();
    // A suggestion does not undo the refusal, the user's own tag does.
    follow(c, 2, 1).unwrap();
    assert_eq!(by_track(c).unwrap()[&1], [own]);
    accept(c, acid, Some(&[3])).unwrap();
    follow(c, 3, 1).unwrap();
    assert_eq!(
        by_track(c).unwrap()[&1]
            .iter()
            .copied()
            .collect::<HashSet<_>>(),
        HashSet::from([own, acid])
    );
}

#[test]
fn sources_say_why_a_track_is_out() {
    let lib = library();
    let c = lib.conn();
    for id in 1..=6 {
        add(&lib, id, &format!("/music/{id}.mp3"), None);
    }
    let (schranz, hard, rap) = (
        create(c, "Schranz").unwrap(),
        create(c, "Hard").unwrap(),
        create(c, "Hip Hop").unwrap(),
    );
    set(c, &[1, 2, 5], schranz, true).unwrap();
    set(c, &[2, 3], hard, true).unwrap();
    set(c, &[3, 4, 5], rap, true).unwrap();
    c.execute_batch(
        "INSERT INTO playlists(id, name) VALUES (1, 'friday'), (2, 'more');
         INSERT INTO playlist_items VALUES (1, 1, 1), (1, 2, 6), (2, 1, 2), (2, 2, 4);",
    )
    .unwrap();
    let out = |s: Sources| {
        let f = s.load(c).unwrap();
        (1..=6).map(|id| f.out(id)).collect::<Vec<_>>()
    };
    use Out::*;
    assert_eq!(out(Sources::default()), [None; 6]);
    let any = Sources {
        tags: vec![schranz, hard],
        not_tags: vec![rap],
        ..Sources::default()
    };
    assert_eq!(
        out(any.clone()),
        [
            None,
            None,
            Some(LeftOutTag),
            Some(LeftOutTag),
            Some(LeftOutTag),
            Some(Untagged)
        ]
    );
    assert_eq!(
        out(Sources {
            all: true,
            not_tags: vec![],
            ..any.clone()
        }),
        [
            Some(OtherTag),
            None,
            Some(OtherTag),
            Some(OtherTag),
            Some(OtherTag),
            Some(Untagged)
        ]
    );
    assert_eq!(
        out(Sources {
            playlists: vec![1, 2],
            played: vec![1],
            ..any
        }),
        [
            Some(Played),
            None,
            Some(NotListed),
            Some(LeftOutTag),
            Some(NotListed),
            Some(Untagged)
        ]
    );
}

#[test]
fn a_library_without_the_tables_reads_as_empty() {
    let lib = Library::open_in_memory().unwrap();
    let c = lib.conn();
    assert!(list(c).unwrap().is_empty() && by_track(c).unwrap().is_empty());
    assert_eq!(find(c, "x").unwrap(), None);
    assert_eq!(load_recipe(c, 1).unwrap(), None);
    assert!(recipes(c).unwrap().is_empty() && parts(c, 1).unwrap().is_empty());
    follow(c, 1, 2).unwrap();
}
