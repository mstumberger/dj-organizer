//! Tags, sources, kept tracks and saved sets, through the same commands as the page.

use std::{fs, sync::atomic::Ordering};

use dj_organizer_core::{Library, rusqlite::params};
use serde_json::{Value, json};

use crate::tests::{Fixture, wav};

impl Fixture {
    fn db(&self) -> Library {
        Library::open(&self.path("DJ/.dj-organizer/library.db")).unwrap()
    }

    /// Tracks with a made-up analysis: BPM and key rise slowly, energy with them.
    fn library(&self, tracks: i64) {
        // Any command that writes makes all tables.
        self.ok("scan", json!({"folders": [self.path("DJ")]}));
        let db = self.db();
        let tx = db.conn().unchecked_transaction().unwrap();
        for i in 1..=tracks {
            tx.execute(
                "INSERT INTO files(id, path, size, mtime_ns, duration_ms, artist, title) VALUES (?1, ?2, 1, 1, 300000, ?3, ?4)",
                params![i, format!("/nowhere/{i}.mp3").into_bytes(), format!("Artist {i}"), format!("Title {i}")],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO analysis(file_id, bpm, key, key_source, key_confidence, energy, engine) VALUES (?1, ?2, ?3, 'detected', 0.9, ?1, ?4)",
                params![i, 140.0 + (i % 100) as f64 / 10.0, format!("{}A", 1 + i % 12), dj_organizer_analysis::ENGINE],
            )
            .unwrap();
        }
        tx.commit().unwrap();
    }

    fn tag(&self, name: &str, ids: &[i64]) -> i64 {
        let all = self.ok("tag_create", json!({"name": name}));
        let id = find(&all, name)["id"].as_i64().unwrap();
        self.ok("tag_set", json!({"tag": id, "ids": ids, "on": true}));
        id
    }
}

fn find(tags: &Value, name: &str) -> Value {
    let list = tags.as_array().unwrap();
    list.iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {tags}"))
        .clone()
}

fn ids(set: &Value) -> Vec<i64> {
    set["slots"]
        .as_array()
        .unwrap_or_else(|| panic!("{set}"))
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect()
}

#[test]
fn tags_are_suggested_accepted_and_follow_moved_and_merged_files() {
    let f = Fixture::new();
    wav(&f.path("music/SCHRANZ/one.wav"), 61, 140.0, 1);
    wav(&f.path("music/HARDCORE/two.wav"), 61, 140.0, 2);
    fs::copy(
        f.path("music/SCHRANZ/one.wav"),
        f.path("music/HARDCORE/copy.wav"),
    )
    .unwrap();
    f.ok("scan", json!({"folders": [f.path("music")]}));
    let tags = f.ok("tag_suggest", Value::Null);
    assert_eq!(find(&tags, "HARDCORE")["suggested"], 2);
    assert_eq!(find(&tags, "HARDCORE")["tracks"], 0);
    let hardcore = find(&tags, "HARDCORE")["id"].clone();
    let open = f.ok("tag_tracks", json!({"suggested": hardcore}));
    assert_eq!(open["total"], 2);
    f.ok("tag_accept", json!({"tag": hardcore}));
    let schranz = find(&tags, "SCHRANZ")["id"].clone();
    let tags = f.ok("tag_accept", json!({"tag": schranz, "ids": null}));
    assert_eq!(find(&tags, "SCHRANZ")["tracks"], 1);

    let plan = f.ok("plan", json!({}));
    let done = f.ok(
        "apply",
        json!({"token": plan["token"], "without_playlists": true}),
    );
    assert_eq!(done["moved"], 3, "{done}");
    // Two files are left. Whichever copy was kept has both tags now.
    let both = f.ok("tag_tracks", json!({"tag": schranz}));
    assert_eq!(both["total"], 1);
    assert_eq!(both["rows"][0]["tags"].as_array().unwrap().len(), 2);
    assert_eq!(f.ok("tag_tracks", json!({"tag": hardcore}))["total"], 2);
    f.ok("tag_suggest", Value::Null);
    assert_eq!(f.ok("tag_tracks", json!({"untagged": true}))["total"], 0);
}

#[test]
fn a_set_uses_only_its_sources_and_says_why_others_are_out() {
    let f = Fixture::new();
    f.library(120);
    let schranz = f.tag("Schranz", &(1..=80).collect::<Vec<_>>());
    let rap = f.tag("Hip Hop", &(70..=100).collect::<Vec<_>>());
    f.ok(
        "save_set",
        json!({"name": "Friday", "ids": (1..=20).collect::<Vec<i64>>()}),
    );
    let friday = f.ok("playlists", Value::Null)[0]["id"].clone();
    f.db()
        .conn()
        .execute("UPDATE analysis SET key = NULL WHERE file_id = 30", [])
        .unwrap();

    let sources = json!({"tags": [schranz], "not_tags": [rap], "played": [friday]});
    let seen = f.ok("set_sources", json!({"sources": sources}));
    assert_eq!(
        [
            "total",
            "usable",
            "untagged",
            "other_tag",
            "left_out_tag",
            "played",
            "no_bpm"
        ]
        .map(|k| seen[k].as_i64().unwrap()),
        [120, 48, 20, 0, 31, 20, 1]
    );
    let set = f.ok("build_set", json!({"tracks": 8, "sources": sources}));
    assert!(ids(&set).iter().all(|id| (21..70).contains(id)), "{set}");
    // A track kept by hand stays, wherever it comes from.
    let set = f.ok(
        "build_set",
        json!({"tracks": 8, "sources": sources, "locks": [{"position": 1, "id": 15}]}),
    );
    assert_eq!(ids(&set)[0], 15);
    let why = f.refused(
        "build_set",
        json!({"tracks": 8, "sources": {"tags": [rap], "not_tags": [rap]}}),
    );
    assert!(why.contains("No track fits these sources"), "{why}");
}

#[test]
fn a_hip_hop_track_never_enters_a_schranz_set() {
    let f = Fixture::new();
    f.library(60);
    let (schranz, rap) = (f.tag("Schranz", &[]), f.tag("Hip Hop", &[]));
    let db = f.db();
    let mut random = 11u64;
    let mut below = |n: u64| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) % n
    };
    let mut sets = 0;
    for round in 0..1000 {
        // Every track: schranz, hip hop, both, only suggested, refused, or nothing.
        let tx = db.conn().unchecked_transaction().unwrap();
        tx.execute("DELETE FROM track_tags", []).unwrap();
        for id in 1..=60 {
            for tag in [schranz, rap] {
                let source = ["manual", "suggested", "refused"].get(below(6) as usize);
                if let Some(source) = source {
                    tx.execute(
                        "INSERT INTO track_tags VALUES (?1, ?2, ?3)",
                        params![id, tag, source],
                    )
                    .unwrap();
                }
            }
        }
        tx.commit().unwrap();
        let wrong: Vec<i64> = db
            .conn()
            .prepare(
                "SELECT f.id FROM files f WHERE NOT EXISTS (SELECT 1 FROM track_tags WHERE file_id = f.id AND tag_id = ?1 AND source = 'manual')
                 OR EXISTS (SELECT 1 FROM track_tags WHERE file_id = f.id AND tag_id = ?2 AND source = 'manual')",
            )
            .unwrap()
            .query_map([schranz, rap], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let made = f.run(
            "build_set",
            json!({
                "tracks": 2 + below(3),
                "seed": round,
                "max_step": 10,
                "sources": {"tags": [schranz], "not_tags": [rap]},
            }),
        );
        if let Ok(set) = made {
            sets += 1;
            assert!(ids(&set).iter().all(|id| !wrong.contains(id)), "{set}");
        }
    }
    assert!(sets > 100, "only {sets} sets were found to look at");
}

#[test]
fn a_blocked_set_names_the_tracks_and_offers_ways_out() {
    let f = Fixture::new();
    f.library(120);
    // 80 has 148 BPM and 30 has 143, so the set would have to fall.
    let mut recipe = json!({
        "tracks": 8,
        "locks": [{"position": 3, "id": 80}, {"position": 5, "id": 30}],
    });
    let made = f.ok("build_set", recipe.clone());
    let blocked = &made["blocked"];
    assert_eq!(
        (&blocked["from"]["id"], &blocked["to"]["id"]),
        (&json!(80), &json!(30))
    );
    assert_eq!(blocked["from"]["name"], "Artist 80 - Title 80");
    let fixes = blocked["fixes"].as_array().unwrap();
    let release = fixes.iter().find(|x| x["release"] == json!([80])).unwrap();
    assert_eq!(release["label"], "Do not keep Artist 80 - Title 80");
    recipe["locks"] = json!([{"position": 5, "id": 30}]);
    assert_eq!(ids(&f.ok("build_set", recipe))[4], 30);
}

#[test]
fn a_newer_search_ends_the_older_one() {
    let f = Fixture::new();
    f.library(3000);
    let app = &f.app;
    std::thread::scope(|scope| {
        // Long enough to be still at work when the next one starts.
        let old = scope.spawn(|| app.dispatch("build_set", json!({"tracks": 200}), &mut |_| {}));
        while app.searches.load(Ordering::SeqCst) == 0 {
            std::thread::yield_now();
        }
        f.ok("build_set", json!({"tracks": 2}));
        assert_eq!(old.join().unwrap(), Ok(json!({"superseded": true})));
    });
    // Searching needs no job, so a scan or an analysis can go on beside it.
    let _job = f.app.job("Scanning", crate::Stop::Cancel).unwrap();
    f.ok("build_set", json!({"tracks": 3}));
}

#[test]
fn a_saved_set_opens_as_it_was_and_can_be_changed() {
    let f = Fixture::new();
    f.library(200);
    let tag = f.tag("Schranz", &(1..=200).collect::<Vec<_>>());
    let mut recipe = json!({
        "sources": {"tags": [tag]},
        "minutes": 24,
        "each": 180,
        "wish": {
            "bpm": [{"at": 0, "value": 141}, {"at": 0.5, "value": 148}, {"at": 1, "value": 143}],
            "energy": [{"at": 0, "value": 3}, {"at": 1, "value": 8}],
        },
        "seed": 7,
        "tired": [1, 2],
        "max_step": 4,
    });
    let set = ids(&f.ok("build_set", recipe.clone()));
    assert_eq!(set.len(), 8, "24 minutes at 3:00");
    recipe["locks"] = json!([{"position": 2, "id": set[1]}]);
    recipe["times"] = json!({set[1].to_string(): 240});
    let saved = f.ok(
        "save_set",
        json!({"name": "Peak", "ids": set, "recipe": recipe}),
    );
    let sets = f.ok("saved_sets", Value::Null);
    assert_eq!(
        (&sets[0]["name"], &sets[0]["tracks"]),
        (&json!("Peak"), &json!(8))
    );

    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(ids(&open), set);
    for part in ["wish", "seed", "tired", "locks", "times", "each"] {
        let same = match part {
            // Numbers come back as decimals.
            "wish" => open["recipe"][part]["bpm"][1]["value"] == 148.0,
            "times" => open["recipe"][part][set[1].to_string()] == 240.0,
            "each" => open["recipe"][part] == 180.0,
            _ => open["recipe"][part] == recipe[part],
        };
        assert!(same, "{part}: {open}");
    }
    assert_eq!(open["slots"][1]["played"], 240.0);
    assert_eq!(open["slots"][0]["played"], 180.0);
    let times: Vec<(i64, f64, bool)> = f
        .db()
        .conn()
        .prepare("SELECT file_id, seconds, kept FROM set_slots ORDER BY position")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!((times.len(), times[1]), (8, (set[1], 240.0, true)));

    // Reordered as a playlist, a track gone, the tag deleted: it still opens.
    f.ok(
        "move_track",
        json!({"id": saved["id"], "from": 1, "to": 0, "track": set[1]}),
    );
    f.db()
        .conn()
        .execute("UPDATE files SET state = 'missing' WHERE id = ?1", [set[7]])
        .unwrap();
    f.ok("tag_delete", json!({"id": tag}));
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(
        open["recipe"]["locks"],
        json!([{"position": 1, "id": set[1]}])
    );
    assert_eq!(ids(&open).len(), 7);
    assert_eq!(open["notes"].as_array().unwrap().len(), 2, "{open}");

    let left = ids(&open);
    f.ok(
        "save_set",
        json!({"id": saved["id"], "ids": left[..5], "recipe": open["recipe"]}),
    );
    assert_eq!(f.ok("saved_sets", Value::Null)[0]["tracks"], 5);
    // Only a saved set may be overwritten.
    f.db()
        .conn()
        .execute("INSERT INTO playlists(id, name) VALUES (77, 'mine')", [])
        .unwrap();
    f.refused(
        "save_set",
        json!({"id": 77, "ids": left, "recipe": open["recipe"]}),
    );
    f.refused("open_set", json!({"id": 77}));
}

#[test]
fn a_set_reordered_by_hand_is_marked() {
    let f = Fixture::new();
    f.library(120);
    let set = ids(&f.ok("build_set", json!({"tracks": 6})));
    let mut changed = set.clone();
    changed.swap(1, 4);
    let seen = f.ok(
        "check_set",
        json!({"recipe": {"tracks": 6}, "ids": changed}),
    );
    assert_eq!(ids(&seen), changed);
    let marked = |s: &Value| s["problem"] != "";
    assert!(seen["slots"].as_array().unwrap().iter().any(marked));
    let seen = f.ok("check_set", json!({"recipe": {"tracks": 6}, "ids": set}));
    assert!(!seen["slots"].as_array().unwrap().iter().any(marked));
    f.refused("check_set", json!({"recipe": {"tracks": 1}, "ids": [9999]}));
}

#[test]
fn a_track_without_a_title_is_shown_by_a_name_made_from_its_file() {
    let f = Fixture::new();
    f.library(120);
    f.db()
        .conn()
        .execute(
            "UPDATE files SET path = CAST('/nowhere/' || id || '/DYEN - Breakdown [www.slider.kz].mp3' AS BLOB),
                              artist = NULL, title = NULL",
            [],
        )
        .unwrap();

    let set = f.ok("build_set", json!({"tracks": 4}));
    let shown = |x: &Value| (x["artist"].clone(), x["title"].clone());
    let want = (json!("DYEN"), json!("Breakdown"));
    for slot in set["slots"].as_array().unwrap() {
        assert_eq!(shown(slot), want);
        assert_eq!(slot["file"], "DYEN - Breakdown [www.slider.kz].mp3");
    }
    let others = f.ok(
        "set_alternatives",
        json!({"recipe": {"tracks": 4}, "ids": ids(&set), "position": 2}),
    );
    assert_eq!(shown(&others[0]), want);
    let rows = f.ok("tag_tracks", json!({"limit": 1}));
    assert_eq!(rows["rows"][0]["name"], "DYEN - Breakdown");
    let seen = f.ok("set_sources", json!({"first": 5}));
    assert_eq!(
        (&seen["first"]["id"], &seen["first"]["title"], &seen["last"]),
        (&json!(5), &json!("DYEN - Breakdown"), &Value::Null)
    );

    // Only shown: the library keeps what it had.
    let stored: i64 = f
        .db()
        .conn()
        .query_row(
            "SELECT count(*) FROM files WHERE title IS NOT NULL OR artist IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, 0);
}

/// Tracks that have only a file name.
fn untagged(f: &Fixture, names: &[&str]) {
    f.library(names.len() as i64);
    let db = f.db();
    for (i, name) in names.iter().enumerate() {
        db.conn()
            .execute(
                "UPDATE files SET path = ?2, artist = NULL, title = NULL WHERE id = ?1",
                params![i as i64 + 1, format!("/nowhere/{name}").into_bytes()],
            )
            .unwrap();
    }
}

#[test]
fn the_library_and_playlists_show_sort_and_find_names_made_from_files() {
    let f = Fixture::new();
    untagged(
        &f,
        &[
            "01 - Zed - Alarm [www.slider.kz].mp3",
            "02 - Abe - Zone.mp3",
            "03 - Mia - Middle (2).mp3",
        ],
    );
    let shown = |rows: &Value| -> Vec<String> {
        let rows = rows.as_array().unwrap().iter();
        rows.map(|r| {
            let text = |k: &str| r[k].as_str().unwrap().to_owned();
            format!("{} - {}", text("artist"), text("title"))
        })
        .collect()
    };
    let by = |sort: &str, search: &str| {
        let args = json!({"sort": sort, "search": search});
        shown(&f.ok("tracks", args)["rows"])
    };
    assert_eq!(
        by("artist", ""),
        ["Abe - Zone", "Mia - Middle", "Zed - Alarm"]
    );
    assert_eq!(
        by("title", ""),
        ["Zed - Alarm", "Mia - Middle", "Abe - Zone"]
    );
    assert_eq!(by("title", "mia middle"), ["Mia - Middle"]);
    // The file is still named, and found by its name.
    assert_eq!(by("title", "slider"), ["Zed - Alarm"]);
    let row = &f.ok("tracks", json!({"search": "slider"}))["rows"][0];
    assert_eq!(row["file"], "01 - Zed - Alarm [www.slider.kz].mp3");

    let saved = f.ok("save_set", json!({"name": "x", "ids": [2, 1]}));
    let list = f.ok("playlist", json!({"id": saved["id"]}));
    assert_eq!(shown(&list["tracks"]), ["Abe - Zone", "Zed - Alarm"]);
}

#[test]
fn artists_named_only_in_the_file_name_are_kept_apart() {
    let f = Fixture::new();
    // Three of four tracks by one artist: without the rule two of them would meet.
    let names: Vec<String> = (0..120)
        .map(|i| match (i + i / 12) % 4 {
            0 => format!("Other {i} - Track {i}.mp3"),
            _ => format!("{i:02} - DYEN - Track {i}.mp3"),
        })
        .collect();
    untagged(&f, &names.iter().map(String::as_str).collect::<Vec<_>>());
    for seed in 0..10 {
        let set = f.ok("build_set", json!({"tracks": 7, "seed": seed}));
        let by: Vec<&Value> = set["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| &s["artist"])
            .collect();
        assert!(by.windows(2).all(|w| w[0] != w[1]), "seed {seed}: {by:?}");
    }
}

#[test]
fn tags_and_sets_are_saved_beside_a_scan_and_an_analysis() {
    let f = Fixture::new();
    for i in 1..=2 {
        wav(&f.path(&format!("music/SCHRANZ/{i}.wav")), 61, 140.0, i);
    }
    f.ok("scan", json!({"folders": [f.path("music")]}));
    f.ok("analyze", json!({}));
    let mut serial = 0;
    let mut work = || {
        serial += 1;
        let tag = f.tag(&format!("Tag {serial}"), &[1, 2]);
        f.ok(
            "tag_rename",
            json!({"id": tag, "name": format!("Name {serial}")}),
        );
        assert_eq!(
            f.ok("tags_of", json!({"ids": [1, 2]}))[tag.to_string()]["has"],
            2
        );
        let tags = f.ok("tag_suggest", Value::Null);
        assert_eq!(find(&tags, "SCHRANZ")["suggested"], 2);
        f.ok("build_set", json!({"tracks": 1}));
        f.ok(
            "save_set",
            json!({"name": format!("Set {serial}"), "ids": [1, 2]}),
        );
    };
    {
        let _scan = f.app.scan_job().unwrap();
        work();
    }
    f.app
        .dispatch("analyze", json!({"ids": [1]}), &mut |_| work())
        .unwrap();
    assert!(serial > 1);

    // While files move nothing is written, but a set can still be tried.
    let _alone = f.app.job("Moving files", crate::Stop::No).unwrap();
    assert!(
        f.refused("tag_create", json!({"name": "x"}))
            .contains("Moving files")
    );
    f.refused("tag_suggest", Value::Null);
    f.refused("save_set", json!({"name": "x", "ids": [1]}));
    f.ok("build_set", json!({"tracks": 1}));
    f.ok("set_sources", json!({}));
}
