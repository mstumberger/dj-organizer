use std::collections::{BTreeMap, HashSet};

use dj_organizer_core::{CamelotKey, Mode};
use dj_organizer_setbuild::{
    BuildError, Length, Move, Options, Slot, Track, build, jump_limit, semitones,
};
use proptest::prelude::*;

fn key(s: &str) -> CamelotKey {
    s.parse().unwrap()
}

fn track(id: i64, artist: &str, bpm: f64, k: &str, energy: f64) -> Track {
    Track {
        id,
        artist: artist.into(),
        bpm,
        key: key(k),
        energy,
        duration_s: 300.0,
    }
}

fn options(n: usize) -> Options {
    Options {
        length: Length::Tracks(n),
        ..Options::default()
    }
}

fn ids(slots: &[Slot]) -> Vec<i64> {
    slots.iter().map(|s| s.id).collect()
}

#[test]
fn climbs_the_wheel_in_order() {
    let pool: Vec<Track> = (0..5)
        .map(|i| {
            track(
                i,
                &format!("a{i}"),
                140.0 + i as f64,
                &format!("{}A", 5 + i),
                i as f64,
            )
        })
        .rev()
        .collect();
    let set = build(&pool, &options(5)).unwrap();
    assert_eq!(ids(&set), [0, 1, 2, 3, 4]);
    assert_eq!(set[1].reason, "5A to 6A (+1), +1.0 BPM, energy 1 to 3");
    assert_eq!(set[0].reason, "");
}

#[test]
fn steps_down_only_when_nothing_else_fits() {
    let pool = [
        track(1, "", 140.0, "8A", 0.0),
        track(2, "", 140.0, "7A", 1.0),
        track(3, "", 140.0, "8A", 0.5),
    ];
    let opts = Options {
        first: Some(1),
        ..options(2)
    };
    // 7A has the better energy for the last place, but it is a step down.
    assert_eq!(ids(&build(&pool, &opts).unwrap()), [1, 3]);
    assert_eq!(ids(&build(&pool[..2], &opts).unwrap()), [1, 2]);
}

#[test]
fn names_what_is_missing() {
    let pool = [
        track(1, "", 140.0, "8A", 0.0),
        track(2, "", 150.0, "3B", 1.0),
    ];
    let error = build(&pool, &options(2)).unwrap_err();
    let BuildError::NoPath {
        position,
        need_keys,
        ..
    } = &error
    else {
        panic!("{error:?}");
    };
    assert_eq!(*position, 2);
    assert!(!need_keys.is_empty());
    assert!(error.to_string().contains("missing one in"), "{error}");
    assert_eq!(
        build(&pool, &options(3)),
        Err(BuildError::NotEnoughTracks { need: 3, have: 2 })
    );
}

#[test]
fn minutes_become_a_track_count() {
    let pool: Vec<Track> = (0..20)
        .map(|i| track(i, "", 140.0, "8A", i as f64))
        .collect();
    let opts = Options {
        length: Length::Minutes(30.0),
        ..Options::default()
    };
    assert_eq!(build(&pool, &opts).unwrap().len(), 6);
}

#[test]
fn ramp_pitches_tracks_and_shifts_the_key_without_master_tempo() {
    assert_eq!(semitones(140.0, 148.4), 1);
    assert_eq!(semitones(140.0, 141.0), 0);
    let pool = [
        track(1, "", 140.0, "8A", 0.0),
        track(2, "", 140.0, "9A", 1.0),
    ];
    let mut opts = Options {
        start_bpm: Some(140.0),
        end_bpm: Some(146.0),
        max_step: 5.0,
        first: Some(1),
        ..options(2)
    };
    assert!(build(&pool, &opts).is_ok());
    opts.master_tempo = false;
    // 146 / 140 is 0.73 semitones: the second track is heard a semitone up, 9A as 4A.
    let error = build(&pool, &opts).unwrap_err();
    assert!(matches!(error, BuildError::NoPath { .. }), "{error}");
    let pool = [
        track(1, "", 140.0, "8A", 0.0),
        track(2, "", 140.0, "1A", 1.0),
    ];
    let set = build(&pool, &opts).unwrap();
    assert_eq!(set[1].key, key("8A"));
    assert!((set[1].bpm - 146.0).abs() < 1e-9);
}

#[test]
fn bad_requests_are_refused() {
    let pool: Vec<Track> = (0..4)
        .map(|i| track(i, "", 140.0, "8A", i as f64))
        .collect();
    let bad = [
        Options {
            start_bpm: Some(150.0),
            end_bpm: Some(140.0),
            ..options(2)
        },
        Options {
            start_bpm: Some(100.0),
            end_bpm: Some(150.0),
            ..options(2)
        },
        Options {
            locks: BTreeMap::from([(3, 1)]),
            ..options(2)
        },
        Options {
            first: Some(1),
            last: Some(1),
            ..options(2)
        },
        Options {
            first: Some(99),
            ..options(2)
        },
        Options {
            max_step: f64::NAN,
            ..options(2)
        },
        options(0),
    ];
    for opts in bad {
        assert!(
            matches!(build(&pool, &opts), Err(BuildError::Invalid(_))),
            "{opts:?}"
        );
    }
}

#[test]
fn seeds_differ_and_repeat() {
    let pool: Vec<Track> = (0..40).map(|i| track(i, "", 140.0, "8A", 1.0)).collect();
    let with = |seed| ids(&build(&pool, &Options { seed, ..options(8) }).unwrap());
    assert_eq!(with(1), with(1));
    assert!((2..10).any(|s| with(s) != with(1)));
}

fn any_track() -> impl Strategy<Value = (u8, u32, u8, u8, u8)> {
    // artist, BPM in tenths, key number, key letter, energy
    (0u8..4, 1400u32..1480, 7u8..11, 0u8..2, 0u8..10)
}

fn pool(raw: &[(u8, u32, u8, u8, u8)]) -> Vec<Track> {
    raw.iter()
        .enumerate()
        .map(|(i, &(artist, bpm, number, letter, energy))| Track {
            id: i as i64,
            artist: format!("artist {artist}"),
            bpm: f64::from(bpm) / 10.0,
            key: CamelotKey::new(
                number,
                if letter == 0 {
                    Mode::Minor
                } else {
                    Mode::Major
                },
            )
            .unwrap(),
            energy: f64::from(energy),
            duration_s: 300.0,
        })
        .collect()
}

/// Every ordering that keeps the hard rules, to check the search against.
fn exists(
    tracks: &[Track],
    opts: &Options,
    n: usize,
    path: &mut Vec<usize>,
    jumps: usize,
    apart: bool,
) -> bool {
    if path.len() == n {
        return true;
    }
    for i in 0..tracks.len() {
        let position = path.len() + 1;
        if path.contains(&i) {
            continue;
        }
        let locked = opts.locks.iter().find(|&(&p, _)| p == position);
        if locked.is_some_and(|(_, &id)| id != i as i64)
            || locked.is_none() && opts.locks.values().any(|&id| id == i as i64)
        {
            continue;
        }
        let mut jump = 0;
        if let Some(&p) = path.last() {
            let (a, b) = (&tracks[p], &tracks[i]);
            if b.bpm < a.bpm - 1e-9
                || b.bpm > a.bpm * (1.0 + opts.max_step / 100.0) + 1e-9
                || apart && a.artist == b.artist
            {
                continue;
            }
            match Move::between(a.key, b.key) {
                None => continue,
                Some(Move::Up2 | Move::Semitone) => jump = 1,
                Some(_) => {}
            }
            if jumps + jump > jump_limit(n) {
                continue;
            }
        }
        path.push(i);
        let found = exists(tracks, opts, n, path, jumps + jump, apart);
        path.pop();
        if found {
            return true;
        }
    }
    false
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    #[test]
    fn every_set_keeps_the_rules(
        raw in prop::collection::vec(any_track(), 2..6),
        n in 2usize..6,
        lock in prop::option::of((1usize..6, 0usize..6)),
        seed in any::<u64>(),
    ) {
        let tracks = pool(&raw);
        let n = n.min(tracks.len());
        let locks = lock
            .filter(|&(p, t)| p <= n && t < tracks.len())
            .map(|(p, t)| BTreeMap::from([(p, t as i64)]))
            .unwrap_or_default();
        let opts = Options { locks, seed, ..options(n) };
        let result = build(&tracks, &opts);
        prop_assert_eq!(&result, &build(&tracks, &opts));
        let mut reversed = tracks.clone();
        reversed.reverse();
        prop_assert_eq!(&result, &build(&reversed, &opts));
        let possible = exists(&tracks, &opts, n, &mut Vec::new(), 0, false);
        prop_assert_eq!(result.is_ok(), possible, "{:?}", result);
        let Ok(set) = result else { return Ok(()) };
        prop_assert_eq!(set.len(), n);
        prop_assert_eq!(ids(&set).iter().collect::<HashSet<_>>().len(), n);
        let mut jumps = 0;
        let mut adjacent = false;
        for w in set.windows(2) {
            prop_assert!(w[1].bpm >= w[0].bpm - 1e-9);
            prop_assert!(w[1].bpm <= w[0].bpm * 1.03 + 1e-9);
            let m = Move::between(w[0].key, w[1].key);
            prop_assert!(m.is_some(), "{} to {}", w[0].key, w[1].key);
            prop_assert!(Move::targets(w[0].key).contains(&w[1].key));
            jumps += usize::from(matches!(m, Some(Move::Up2 | Move::Semitone)));
            adjacent |= tracks[w[0].id as usize].artist == tracks[w[1].id as usize].artist;
        }
        prop_assert!(jumps <= jump_limit(n));
        for (&position, &id) in &opts.locks {
            prop_assert_eq!(set[position - 1].id, id);
        }
        if adjacent {
            prop_assert!(!exists(&tracks, &opts, n, &mut Vec::new(), 0, true), "avoidable");
        }
    }

    #[test]
    fn ramps_never_fall_and_pitch_little(
        raw in prop::collection::vec(any_track(), 4..30),
        master_tempo in any::<bool>(),
    ) {
        let tracks = pool(&raw);
        let opts = Options { start_bpm: Some(140.0), end_bpm: Some(148.0), master_tempo, ..options(4) };
        if let Ok(set) = build(&tracks, &opts) {
            for w in set.windows(2) {
                prop_assert!(w[1].bpm >= w[0].bpm && w[1].bpm <= w[0].bpm * 1.03);
                prop_assert!(Move::between(w[0].key, w[1].key).is_some());
            }
            for s in &set {
                let native = tracks[s.id as usize].bpm;
                prop_assert!((s.bpm / native - 1.0).abs() <= 0.0601);
                let heard = if master_tempo { 0 } else { semitones(native, s.bpm) };
                prop_assert_eq!(s.key, tracks[s.id as usize].key.transpose(heard));
            }
        }
    }
}
