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
                              artist = NULL, title = NULL, duration_ms = 200000 + id * 5000",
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
        "set_search",
        json!({"recipe": {"tracks": 4}, "ids": ids(&set), "place": "replace", "position": 2}),
    );
    assert_eq!(shown(&others["rows"][0]), want);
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

fn found(answer: &Value) -> Vec<i64> {
    let rows = answer["rows"]
        .as_array()
        .unwrap_or_else(|| panic!("{answer}"));
    rows.iter().map(|r| r["id"].as_i64().unwrap()).collect()
}

fn row(answer: &Value, id: i64) -> Value {
    let rows = answer["rows"].as_array().unwrap();
    rows.iter()
        .find(|r| r["id"] == id)
        .unwrap_or_else(|| panic!("no {id} in {answer}"))
        .clone()
}

#[test]
fn a_track_removed_by_hand_stays_out_until_it_is_added_again() {
    let f = Fixture::new();
    f.library(40);
    let mut recipe = json!({"tracks": 10});
    let set = ids(&f.ok("build_set", recipe.clone()));
    let gone = [set[0], set[4], set[5]];
    let left: Vec<i64> = set
        .iter()
        .copied()
        .filter(|id| !gone.contains(id))
        .collect();
    recipe["removed"] = json!(gone);
    recipe["tracks"] = json!(7);
    assert_eq!(
        ids(&f.ok("check_set", json!({"recipe": recipe, "ids": left}))),
        left
    );
    let sources = f.ok("set_sources", recipe.clone());
    assert_eq!(
        (&sources["usable"], &sources["removed"]),
        (&json!(37), &json!(3))
    );

    // The others are changed again and again: none of the three comes back.
    let keep = json!([{"position": 2, "id": left[1]}]);
    for seed in 1..=12 {
        let mut again = recipe.clone();
        again["seed"] = json!(seed);
        again["locks"] = keep.clone();
        again["tired"] = json!(left[2..]);
        let new = ids(&f.ok("build_set", again));
        assert_eq!((new.len(), new[1]), (7, left[1]));
        assert!(!new.iter().any(|id| gone.contains(id)), "{new:?}");
    }

    // The search box has them, not as a suggestion but with the reason, and they can be taken.
    let ask = |search: &str| {
        f.ok(
            "set_search",
            json!({"recipe": recipe, "ids": left, "place": "insert", "position": 1, "search": search, "fresh": true}),
        )
    };
    assert!(!found(&ask("")).iter().any(|id| gone.contains(id)));
    let one = row(&ask(&format!("title {}", gone[0])), gone[0]);
    assert_eq!(one["usable"], true);
    assert!(one["why"].as_str().unwrap().contains("removed"), "{one}");
    let mut longer = left.clone();
    longer.insert(0, gone[0]);
    assert_eq!(
        ids(&f.ok("check_set", json!({"recipe": recipe, "ids": longer}))),
        longer
    );
    // Asked for by hand as the first track, it is taken although it is on the list.
    let mut first = recipe.clone();
    first["first"] = json!(gone[0]);
    assert_eq!(ids(&f.ok("build_set", first))[0], gone[0]);

    // Saved with the set. One that the playlist was given again is not a removed one.
    let saved = f.ok(
        "save_set",
        json!({"name": "Shorter", "ids": left, "recipe": recipe}),
    );
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(open["recipe"]["removed"], json!(gone));
    f.db()
        .conn()
        .execute(
            "INSERT INTO playlist_items(playlist_id, position, file_id) VALUES (?1, 99, ?2)",
            params![saved["id"].as_i64(), gone[1]],
        )
        .unwrap();
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(open["recipe"]["removed"], json!([gone[0], gone[2]]));
    // No file left the library.
    let files: i64 = f
        .db()
        .conn()
        .query_row(
            "SELECT count(*) FROM files WHERE state = 'present'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(files, 40);

    let all = json!({"tracks": 5, "removed": (1..=40).collect::<Vec<i64>>()});
    assert!(f.refused("build_set", all).contains("removed"));
}

#[test]
fn the_search_box_finds_every_track_and_says_why_one_does_not_fit() {
    let f = Fixture::new();
    f.library(300);
    let schranz = f.tag("Schranz", &(1..=200).collect::<Vec<_>>());
    let db = f.db();
    for sql in [
        // Found by what is shown, and by the raw name of the file.
        "UPDATE files SET artist = 'Žiga Čuk', title = 'Kladivo' WHERE id = 250",
        "UPDATE files SET path = CAST('/nowhere/xx_4711_promo.mp3' AS BLOB) WHERE id = 250",
        "UPDATE analysis SET bpm = 175 WHERE file_id = 199",
        "UPDATE analysis SET key = NULL WHERE file_id = 198",
    ] {
        db.conn().execute(sql, []).unwrap();
    }
    let recipe = json!({"tracks": 8, "sources": {"tags": [schranz]}});
    let set = ids(&f.ok("build_set", recipe.clone()));
    let ask = |place: &str, position: usize, search: &str| {
        f.ok(
            "set_search",
            json!({"recipe": recipe, "ids": set, "place": place, "position": position, "search": search, "fresh": search.is_empty()}),
        )
    };

    // Nothing typed: the best ones from the sources.
    let best = ask("replace", 3, "");
    assert_eq!(found(&best).len(), 10);
    for r in best["rows"].as_array().unwrap() {
        assert!(!set.contains(&r["id"].as_i64().unwrap()));
        assert!(r["id"].as_i64().unwrap() <= 200, "{r}");
    }
    assert_eq!(
        (&best["rows"][0]["fits"], &best["rows"][0]["why"]),
        (&json!(true), &json!(""))
    );

    // Words in any order, any case, and names of files.
    for search in ["kladivo ŽIGA", "čuk", "4711 promo", "  PROMO  xx_ "] {
        assert_eq!(found(&ask("replace", 3, search)), [250], "{search}");
    }
    assert_eq!(found(&ask("replace", 3, "kladivo nothing")), [0; 0]);
    let other = row(&ask("replace", 3, "kladivo"), 250);
    assert_eq!(
        (&other["fits"], &other["usable"]),
        (&json!(false), &json!(true))
    );
    assert!(other["why"].as_str().unwrap().contains("tag"), "{other}");
    let fast = row(&ask("replace", 3, "title 199"), 199);
    assert!(
        fast["why"].as_str().unwrap().contains("BPM changes by"),
        "{fast}"
    );
    let dumb = row(&ask("replace", 3, "title 198"), 198);
    assert_eq!(dumb["usable"], false);
    assert!(dumb["why"].as_str().unwrap().contains("analyse"));
    let there = row(&ask("replace", 3, &format!("title {}", set[6])), set[6]);
    assert_eq!((&there["at"], &there["usable"]), (&json!(7), &json!(true)));
    assert!(
        there["why"]
            .as_str()
            .unwrap()
            .contains("already in the set at place 7")
    );

    // Those that fit come first.
    let many = ask("replace", 3, "artist");
    assert_eq!(
        (many["total"].as_i64(), found(&many).len()),
        (Some(299), 30)
    );
    let fits: Vec<bool> = many["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["fits"] == true)
        .collect();
    assert!(fits[0] && fits.is_sorted_by(|a, b| a >= b), "{fits:?}");

    // What the box says is what the set says once the track is in it.
    let mut longer = set.clone();
    let new = &ask("insert", 9, "")["rows"][0];
    longer.push(new["id"].as_i64().unwrap());
    let seen = f.ok("check_set", json!({"recipe": recipe, "ids": longer}));
    assert_eq!(seen["slots"][8]["reason"], new["reason"]);
    f.refused(
        "set_search",
        json!({"recipe": recipe, "ids": set, "place": "insert", "position": 10}),
    );

    // For a first track there may be no set yet.
    let any = f.ok("set_search", json!({"recipe": recipe, "place": "any"}));
    assert_eq!(found(&any).len(), 30);
    assert_eq!(any["rows"][0]["fits"], true);
}

#[test]
fn the_open_search_box_belongs_to_one_set_and_one_place() {
    let f = Fixture::new();
    f.library(120);
    let set = ids(&f.ok("build_set", json!({"tracks": 5})));
    let ask = |position: usize, search: &str, fresh: bool| {
        f.ok(
            "set_search",
            json!({"recipe": {"tracks": 5}, "ids": set, "place": "replace", "position": position, "search": search, "fresh": fresh}),
        )
    };
    let second = row(&ask(2, "title 77", true), 77)["reason"].clone();
    let fourth = row(&ask(4, "title 77", false), 77)["reason"].clone();
    assert_ne!(second, fourth);
    f.db()
        .conn()
        .execute("UPDATE files SET title = 'New' WHERE id = 77", [])
        .unwrap();
    // The next time the box opens it has what was changed.
    assert_eq!(found(&ask(4, "new", true)), [77]);
}

#[test]
fn a_playlist_opens_in_its_own_order_and_stays_a_playlist() {
    let f = Fixture::new();
    f.library(120);
    let order: Vec<i64> = vec![40, 7, 90, 12, 3, 55];
    let conn = f.db();
    conn.conn()
        .execute("INSERT INTO playlists(id, name) VALUES (5, 'Friday')", [])
        .unwrap();
    for (at, id) in order.iter().enumerate() {
        conn.conn()
            .execute(
                "INSERT INTO playlist_items VALUES (5, ?1, ?2)",
                params![at as i64 + 1, id],
            )
            .unwrap();
    }
    conn.conn()
        .execute("UPDATE analysis SET key = NULL WHERE file_id = 90", [])
        .unwrap();
    conn.conn()
        .execute("UPDATE files SET state = 'missing' WHERE id = 3", [])
        .unwrap();

    let open = f.ok("open_playlist", json!({"id": 5, "each": 180}));
    assert_eq!(ids(&open), [40, 7, 12, 55]);
    assert_eq!((&open["id"], &open["name"]), (&json!(5), &json!("Friday")));
    assert_eq!(open["slots"][0]["played"], 180.0);
    let left: Vec<(&str, bool)> = open["left"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| {
            (
                l["name"].as_str().unwrap(),
                l["why"].as_str().unwrap().contains("analyse"),
            )
        })
        .collect();
    assert_eq!(
        left,
        [
            ("Artist 90 - Title 90", true),
            ("Artist 3 - Title 3", false)
        ]
    );
    // Bad steps are marked, and the flow is that of the tracks.
    assert!(
        open["slots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["problem"] != "")
    );
    for s in open["slots"].as_array().unwrap() {
        let off = s["bpm"].as_f64().unwrap() - s["wish_bpm"].as_f64().unwrap();
        assert!(off.abs() <= 1.0, "{s}");
    }

    // Opening changed nothing.
    let count = |sql: &str| {
        f.db()
            .conn()
            .query_row(sql, [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(f.ok("saved_sets", Value::Null), json!([]));
    assert_eq!(
        count("SELECT count(*) FROM playlist_items WHERE playlist_id = 5"),
        6
    );

    // The others can be changed from here.
    let mut recipe = open["recipe"].clone();
    recipe["locks"] = json!([{"position": 1, "id": 40}]);
    recipe["max_step"] = json!(10);
    assert_eq!(ids(&f.ok("build_set", recipe.clone()))[0], 40);

    // Over the playlist only when the user asked for it.
    let mut save = json!({"id": 5, "ids": ids(&open), "recipe": recipe});
    f.refused("save_set", save.clone());
    save["over"] = json!(true);
    f.ok("save_set", save.clone());
    assert_eq!(
        count("SELECT count(*) FROM playlist_items WHERE playlist_id = 5"),
        4
    );
    save["id"] = json!(999);
    f.refused("save_set", save);
    f.refused("open_playlist", json!({"id": 999}));
}

#[test]
fn a_playlist_file_is_matched_by_path_then_by_name_and_length() {
    let f = Fixture::new();
    f.library(60);
    let base = f.path("lists");
    fs::create_dir_all(&base).unwrap();
    let conn = f.db();
    let place = |id: i64, path: Vec<u8>, ms: i64| {
        conn.conn()
            .execute(
                "UPDATE files SET path = ?2, duration_ms = ?3 WHERE id = ?1",
                params![id, path, ms],
            )
            .unwrap();
    };
    let at = |name: &str| f.path(name).into_os_string().into_encoded_bytes();
    place(1, at("music/one.mp3"), 300_000);
    place(2, at("music/Šum.mp3"), 300_000);
    place(3, at("elsewhere/three.mp3"), 200_000);
    place(4, at("elsewhere/four.mp3"), 200_000);
    place(5, at("a/five.mp3"), 200_000);
    place(6, at("b/five.mp3"), 200_500);
    place(7, at("music/seven.mp3"), 300_000);
    let mut latin = at("music/");
    latin.extend(b"caf\xe9.mp3");
    place(8, latin, 300_000);
    place(9, at("music/caf\u{e9} two.mp3"), 300_000);
    conn.conn()
        .execute("UPDATE files SET skip_reason = 'short' WHERE id = 7", [])
        .unwrap();

    let text = format!(
        "#EXTM3U\r\n{one}\r\n../music/./Šum.mp3\r\n#EXTINF:201,x\r\nC:\\Music\\THREE.mp3\r\n/gone/four.mp3\r\n\
         #EXTINF:200,x\r\n/gone/five.mp3\r\n#EXTINF:90,x\r\n/gone/four.mp3\r\n../music/seven.mp3\r\n/gone/never.mp3\r\n..\\music\\one.mp3\r\n",
        one = f.path("music/one.mp3").display()
    );
    let file = base.join("Friday night.m3u8");
    fs::write(&file, &text).unwrap();
    let open = f.ok("open_list_file", json!({"path": file}));
    assert_eq!(ids(&open), [1, 2, 3]);
    assert_eq!(
        (&open["name"], &open["id"]),
        (&json!("Friday night"), &Value::Null)
    );
    // Found by its name: that is said.
    assert_eq!(open["by_name"].as_array().unwrap().len(), 1);
    assert_eq!(open["by_name"][0]["name"], "C:\\Music\\THREE.mp3");
    assert!(
        open["by_name"][0]["found"]
            .as_str()
            .unwrap()
            .replace('\\', "/")
            .ends_with("elsewhere/three.mp3")
    );
    let why: Vec<&str> = open["left"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["why"].as_str().unwrap())
        .collect();
    for (why, part) in why.iter().zip([
        "no length",
        "2 files",
        "another length",
        "left out",
        "not in the library",
        "more than once",
    ]) {
        assert!(why.contains(part), "{why}: {part}");
    }
    assert_eq!(why.len(), 6);
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        text,
        "the file is only read"
    );
    assert_eq!(f.ok("playlists", Value::Null), json!([]));

    // Latin-1: the name on the disk may be in it too, or in UTF-8.
    let old = base.join("OLD.M3U");
    fs::write(&old, b"../music/caf\xe9.mp3\n../music/caf\xe9 two.mp3\n").unwrap();
    // Windows has only names in Unicode.
    let found: &[i64] = if cfg!(windows) { &[9] } else { &[8, 9] };
    assert_eq!(ids(&f.ok("open_list_file", json!({"path": old}))), found);

    let none = base.join("none.m3u");
    fs::write(&none, "/x/unknown \u{1b}[31m.mp3\n").unwrap();
    let why = f.refused("open_list_file", json!({"path": none}));
    assert!(
        why.contains("unknown") && !why.contains('\u{1b}'),
        "{why:?}"
    );
    fs::write(base.join("notes.txt"), "secret").unwrap();
    fs::create_dir(base.join("dir.m3u")).unwrap();
    for bad in ["notes.txt", "dir.m3u", "missing.m3u"] {
        let why = f.refused("open_list_file", json!({"path": base.join(bad)}));
        assert!(!why.contains("secret"));
    }
    f.refused("open_list_file", json!({"path": "Friday night.m3u8"}));

    // The chooser shows lists only where they are asked for.
    let seen = f.ok("folders", json!({"path": base, "lists": true}));
    let names: Vec<&str> = seen["lists"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Friday night.m3u8", "none.m3u", "OLD.M3U"]);
    assert_eq!(f.ok("folders", json!({"path": base}))["lists"], json!([]));
}

#[test]
fn a_steady_rise_says_which_line_it_follows() {
    let f = Fixture::new();
    f.library(300);
    let set = f.ok("build_set", json!({"tracks": 10}));
    let line: Vec<f64> = serde_json::from_value(set["line"].clone()).unwrap();
    let bpm = f.ok("set_sources", json!({}))["bpm"].clone();
    assert_eq!(json!(line), bpm);
    for (i, s) in set["slots"].as_array().unwrap().iter().enumerate() {
        let wanted = line[0] + (line[1] - line[0]) * i as f64 / 9.0;
        assert!(
            (s["bpm"].as_f64().unwrap() - wanted).abs() < 1.0,
            "place {i}: {set}"
        );
    }
    let drawn =
        json!({"tracks": 5, "wish": {"bpm": [{"at": 0, "value": 141}, {"at": 1, "value": 148}]}});
    assert_eq!(f.ok("build_set", drawn)["line"], Value::Null);
}

#[test]
fn a_set_is_built_around_picked_tracks_from_anywhere() {
    let f = Fixture::new();
    f.library(300);
    let tag = f.tag("Schranz", &(1..=200).collect::<Vec<_>>());
    f.db()
        .conn()
        .execute(
            "UPDATE analysis SET key_confidence = 0.01 WHERE file_id = 230",
            [],
        )
        .unwrap();
    // Outside the sources, with an unsure key, removed, and used in the last tries.
    let around = [250, 230, 15, 40];
    let mut recipe = json!({
        "tracks": 20,
        "sources": {"tags": [tag]},
        "trusted_keys": true,
        "around": around,
        "removed": [15],
        "tired": [40, 40, 40],
    });
    let seen = f.ok("set_sources", recipe.clone());
    let rows = seen["around"].as_array().unwrap();
    let asked: Vec<i64> = rows.iter().map(|r| r["id"].as_i64().unwrap()).collect();
    assert_eq!(asked, around);
    assert_eq!(
        (&rows[0]["artist"], &rows[0]["title"], &rows[0]["file"]),
        (&json!("Artist 250"), &json!("Title 250"), &json!("250.mp3"))
    );
    assert_eq!(
        (&rows[0]["bpm"], &rows[0]["key"]),
        (&json!(145.0), &json!("11A"))
    );
    assert!(rows.iter().all(|r| r["usable"] == true && r["why"] == ""));

    let first = f.ok("build_set", recipe.clone());
    let set = ids(&first);
    assert!(around.iter().all(|id| set.contains(id)), "{set:?}");
    assert!(
        first["slots"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["problem"] == "")
    );
    assert!(set.iter().all(|id| *id <= 200 || around.contains(id)));

    // The others are changed: one kept in its place, the picked ones stay in.
    recipe["seed"] = json!(3);
    recipe["tired"] = json!(set);
    recipe["locks"] = json!([{"position": 1, "id": set[0]}]);
    let new = ids(&f.ok("build_set", recipe));
    assert!(around.iter().all(|id| new.contains(id)) && new[0] == set[0]);
    assert_ne!(new, set);
}

#[test]
fn a_picked_track_that_cannot_be_used_is_named() {
    let f = Fixture::new();
    f.library(100);
    for sql in [
        "UPDATE analysis SET key = NULL WHERE file_id = 7",
        "UPDATE files SET state = 'missing' WHERE id = 8",
    ] {
        f.db().conn().execute(sql, []).unwrap();
    }
    let seen = f.ok("set_sources", json!({"around": [8, 7, 999, 5, 7]}));
    let rows: Vec<(i64, bool, &str)> = seen["around"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["id"].as_i64().unwrap(),
                r["usable"].as_bool().unwrap(),
                r["why"].as_str().unwrap(),
            )
        })
        .collect();
    let gone = "It is not in the library any more.";
    let raw = "It has no BPM and key yet. Analyse it in the Library.";
    assert_eq!(
        rows,
        [
            (8, false, gone),
            (7, false, raw),
            (999, false, gone),
            (5, true, "")
        ]
    );
    assert_eq!(seen["around"][0]["title"], "Title 8");
    let refused = |id: i64| f.refused("build_set", json!({"tracks": 8, "around": [5, id]}));
    let why = refused(7);
    assert!(
        why.contains("Artist 7 - Title 7") && why.contains(raw),
        "{why}"
    );
    let why = refused(8);
    assert!(
        why.contains("Artist 8 - Title 8") && why.contains(gone),
        "{why}"
    );
    assert!(refused(999).contains(gone));
    let many: Vec<i64> = (1..=101).collect();
    assert!(
        f.refused("build_set", json!({"tracks": 8, "around": many}))
            .contains("at most 100")
    );
}

#[test]
fn picked_tracks_without_a_common_set_come_with_ways_out() {
    let f = Fixture::new();
    f.library(120);
    // 3 has 140.3 BPM.
    let recipe = json!({"tracks": 10, "start_bpm": 145, "around": [3, 80]});
    let made = f.ok("build_set", recipe.clone());
    let blocked = &made["blocked"];
    assert_eq!(
        (&blocked["from"], &blocked["to"], &blocked["around"]),
        (&Value::Null, &Value::Null, &json!(true))
    );
    let why = made["why"].as_str().unwrap();
    assert!(
        why.contains("Artist 3 - Title 3") && why.contains("140.3"),
        "{why}"
    );
    let fixes = blocked["fixes"].as_array().unwrap();
    let release = fixes.iter().find(|x| x["release"] == json!([3])).unwrap();
    assert_eq!(release["label"], "Build it without Artist 3 - Title 3");
    assert!(fixes.iter().any(|x| x["bpm"] == true && x["label"] != ""));
    // Each of them, applied as the page does it.
    for fix in fixes {
        let mut again = recipe.clone();
        if fix["bpm"] == true {
            again["start_bpm"] = Value::Null;
        } else if let Some(ids) = fix["release"].as_array() {
            let left = [3, 80].into_iter().filter(|id| !ids.contains(&json!(id)));
            again["around"] = json!(left.collect::<Vec<i64>>());
        } else {
            for key in ["max_step", "tracks"] {
                if !fix[key].is_null() {
                    again[key] = fix[key].clone();
                }
            }
        }
        assert!(f.ok("build_set", again)["slots"].is_array(), "{fix}");
    }

    let made = f.ok("build_set", json!({"tracks": 3, "around": [1, 2, 3, 4, 5]}));
    assert_eq!(made["why"], "Picked tracks: 5. Free places in the set: 3.");
}

#[test]
fn picked_tracks_are_saved_with_the_set_and_are_not_kept_in_place() {
    let f = Fixture::new();
    f.library(200);
    let recipe = json!({"tracks": 10, "around": [30, 60, 90]});
    let set = ids(&f.ok("build_set", recipe.clone()));
    // 60 is taken out by hand before saving.
    let left: Vec<i64> = set.iter().copied().filter(|id| *id != 60).collect();
    let saved = f.ok(
        "save_set",
        json!({"name": "Around", "ids": left, "recipe": recipe}),
    );
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(open["recipe"]["around"], json!([30, 90]));
    assert_eq!(open["recipe"]["locks"], json!([]));
    f.db()
        .conn()
        .execute("UPDATE files SET state = 'missing' WHERE id = 90", [])
        .unwrap();
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(open["recipe"]["around"], json!([30]));

    // A recipe from before there were picked tracks.
    let old = r#"{"tracks":9,"max_step":3.0,"locks":[],"seed":4}"#;
    let changed = f
        .db()
        .conn()
        .execute("UPDATE set_recipes SET recipe = ?1", [old])
        .unwrap();
    assert_eq!(changed, 1);
    let open = f.ok("open_set", json!({"id": saved["id"]}));
    assert_eq!(
        (&open["recipe"]["around"], &open["recipe"]["seed"]),
        (&json!([]), &json!(4))
    );
}
