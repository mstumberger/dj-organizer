//! Drawn curves, kept tracks, times per track, and what is offered when nothing fits.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
};

use dj_organizer_core::{CamelotKey, Mode};
use dj_organizer_setbuild::{
    BuildError, Fix, Gap, Length, Options, Point, Slot, Track, Wish, alternatives, build,
    build_even, build_until, check, fits, follow, played, relax, rise,
};
use proptest::prelude::*;

const GO_ON: &dyn Fn() -> bool = &|| false;

fn track(id: i64, bpm: f64, key: &str, energy: f64) -> Track {
    Track {
        id,
        artist: format!("artist {id}"),
        bpm,
        key: key.parse().unwrap(),
        energy,
        duration_s: 300.0,
    }
}

/// Tracks spread evenly over 140 to 160 BPM, all keys and energies.
fn library(count: i64) -> Vec<Track> {
    (0..count)
        .map(|i| Track {
            key: CamelotKey::new(
                (i * 7 % 12) as u8 + 1,
                if i % 5 < 3 { Mode::Minor } else { Mode::Major },
            )
            .unwrap(),
            ..track(
                i + 1,
                140.0 + (i * 37 % 201) as f64 / 10.0,
                "1A",
                (i * 53 % 101) as f64,
            )
        })
        .collect()
}

fn curve(points: &[(f64, f64)]) -> Vec<Point> {
    points
        .iter()
        .map(|&(at, value)| Point { at, value })
        .collect()
}

fn options(n: usize) -> Options {
    Options {
        length: Length::Tracks(n),
        ..Options::default()
    }
}

fn ids(set: &[Slot]) -> Vec<i64> {
    set.iter().map(|s| s.id).collect()
}

#[test]
fn the_set_follows_a_drawn_peak() {
    let opts = Options {
        wish: Wish {
            bpm: curve(&[(0.0, 143.0), (0.5, 156.0), (1.0, 145.0)]),
            energy: curve(&[(0.0, 2.0), (0.6, 10.0), (1.0, 4.0)]),
        },
        ..options(20)
    };
    let set = build(&library(3000), &opts).unwrap();
    for s in &set {
        assert_eq!(s.problem, "");
        let off = s.bpm - s.wish_bpm.unwrap();
        assert!(off.abs() < 1.5, "{off} at {}", s.at);
        let off = f64::from(s.energy) - s.wish_energy.unwrap();
        assert!(off.abs() <= 2.0, "energy {off} at {}", s.at);
    }
    // Up to the top, then down, never the other way round.
    for w in set.windows(2) {
        if w[1].wish_bpm < w[0].wish_bpm {
            assert!(w[1].bpm >= w[0].bpm * 0.97 - 1e-9);
        } else {
            assert!(w[1].bpm >= w[0].bpm - 1e-9);
        }
    }
    assert!(set[19].bpm < set[10].bpm - 5.0);
}

#[test]
fn a_curve_that_is_out_of_reach_is_followed_as_far_as_the_step_allows() {
    let opts = Options {
        max_step: 1.0,
        wish: Wish {
            bpm: curve(&[(0.0, 140.0), (0.5, 140.0), (0.51, 160.0), (1.0, 160.0)]),
            ..Wish::default()
        },
        ..options(8)
    };
    let set = build(&library(3000), &opts).unwrap();
    for w in set.windows(2) {
        assert!(w[1].bpm <= w[0].bpm * 1.01 + 1e-9);
    }
    assert!(set[7].bpm > 144.0 && set[7].wish_bpm == Some(160.0));
}

#[test]
fn bad_curves_and_times_are_refused() {
    let pool = library(20);
    let bpm = |points: &[(f64, f64)]| Options {
        wish: Wish {
            bpm: curve(points),
            ..Wish::default()
        },
        ..options(3)
    };
    for bad in [
        bpm(&[(0.5, 150.0), (0.2, 150.0)]),
        bpm(&[(0.0, f64::NAN)]),
        bpm(&[(1.5, 150.0)]),
        bpm(&[(0.0, 5.0)]),
        Options {
            wish: Wish {
                energy: curve(&[(0.0, 11.0)]),
                ..Wish::default()
            },
            ..options(3)
        },
        Options {
            each: Some(0.0),
            ..options(3)
        },
        Options {
            times: BTreeMap::from([(1, f64::NAN)]),
            ..options(3)
        },
    ] {
        assert!(
            matches!(build(&pool, &bad), Err(BuildError::Invalid(_))),
            "{bad:?}"
        );
    }
}

#[test]
fn an_hour_at_three_minutes_is_twenty_tracks() {
    let mut pool = library(500);
    pool[0].duration_s = 100.0;
    let opts = Options {
        length: Length::Minutes(60.0),
        each: Some(180.0),
        first: Some(1),
        times: BTreeMap::from([(2, 240.0), (3, 1000.0)]),
        ..Options::default()
    };
    let set = build(&pool, &opts).unwrap();
    assert_eq!(set.len(), 20);
    // Never longer than the track itself.
    assert_eq!(set[0].seconds, 100.0);
    assert_eq!(played(&pool[1], &opts), 240.0);
    assert_eq!(played(&pool[2], &opts), 300.0);
    assert_eq!(set[1].seconds, 180.0);
    // The short first track moves the others forward in time.
    assert!((set[1].at - 190.0 / (100.0 + 19.0 * 180.0)).abs() < 1e-9);
}

#[test]
fn changing_the_others_takes_new_tracks_and_leaves_the_kept_ones() {
    let pool = library(2000);
    let mut opts = options(12);
    let first = ids(&build(&pool, &opts).unwrap());
    opts.locks = BTreeMap::from([(3, first[2]), (7, first[6]), (8, first[7])]);
    let mut seen: HashSet<i64> = first.iter().copied().collect();
    for seed in 1..5 {
        opts.seed = seed;
        opts.tired = seen.iter().copied().collect();
        let set = ids(&build(&pool, &opts).unwrap());
        for (i, id) in set.iter().enumerate() {
            if let Some(kept) = opts.locks.get(&(i + 1)) {
                assert_eq!(id, kept);
            } else {
                assert!(seen.insert(*id), "{id} was in an earlier try");
            }
        }
    }
    // With nothing else to take, the same tracks are better than no set.
    let small = &pool[..];
    let few: Vec<Track> = small
        .iter()
        .filter(|t| first.contains(&t.id))
        .cloned()
        .collect();
    opts.tired = first.clone();
    assert!(build(&few, &opts).is_ok());
}

#[test]
fn steps_changed_by_hand_are_marked_not_refused() {
    let pool = [
        track(1, 140.0, "8A", 1.0),
        track(2, 141.0, "9A", 2.0),
        track(3, 150.0, "3B", 3.0),
    ];
    let set = check(&pool, &options(3), &[2, 1, 3]).unwrap();
    assert_eq!(ids(&set), [2, 1, 3]);
    assert_eq!(set[0].problem, "");
    assert_eq!(set[1].problem, "BPM falls by 1.0 where the flow does not");
    assert_eq!(
        set[2].problem,
        "8A to 3B is out of key; BPM changes by 7.1%, more than 3%"
    );
    // A step down the wheel is allowed when there is nothing better, so it is not an error.
    assert!(set[1].reason.starts_with("9A to 8A (-1"));
}

#[test]
fn alternatives_fit_their_place_best_first() {
    let pool = library(3000);
    let opts = options(10);
    let set = ids(&build(&pool, &opts).unwrap());
    let found = alternatives(&pool, &opts, &set, 5, 10).unwrap();
    assert_eq!(found.len(), 10);
    for a in &found {
        assert!(!set.contains(&a.slot.id));
        assert!(a.slot.reason.contains(" to ") && a.next.contains(" to "));
        assert_eq!((a.slot.problem.as_str(), a.next_problem.as_str()), ("", ""));
        let mut changed = set.clone();
        changed[4] = a.slot.id;
        let seen = check(&pool, &opts, &changed).unwrap();
        assert!(seen.iter().all(|s| s.problem.is_empty()));
    }
    assert!(alternatives(&pool, &opts, &set, 11, 10).is_err());
    // Nothing fits: the nearest ones come, and say what is wrong.
    let odd = [
        track(1, 140.0, "8A", 1.0),
        track(2, 140.0, "8A", 2.0),
        track(3, 170.0, "3B", 3.0),
    ];
    let found = alternatives(&odd, &options(2), &[1, 2], 2, 10).unwrap();
    assert!(found[0].slot.problem.contains("out of key"));
}

#[test]
fn fits_can_be_asked_for_between_two_tracks_and_at_the_end() {
    let pool = library(3000);
    let opts = options(10);
    let set = ids(&build(&pool, &opts).unwrap());
    let none = HashSet::new();
    for place in [1, 4, 11] {
        let found = fits(&pool, &none, &opts, &set, Gap::Insert(place), 5).unwrap();
        assert_eq!(found.len(), 5);
        for a in &found {
            let mut more = set.clone();
            more.insert(place - 1, a.slot.id);
            let seen = check(&pool, &opts, &more).unwrap();
            assert_eq!(seen[place - 1], a.slot, "place {place}");
            assert_eq!(a.next.is_empty(), place == 11);
            if place < 11 {
                assert_eq!(seen[place].reason, a.next);
                assert_eq!(seen[place].problem, a.next_problem);
            }
        }
    }
    for gap in [
        Gap::Insert(0),
        Gap::Insert(12),
        Gap::Replace(0),
        Gap::Replace(11),
    ] {
        assert!(fits(&pool, &none, &opts, &set, gap, 5).is_err());
    }
}

#[test]
fn tracks_beside_the_pool_are_judged_but_change_no_energy() {
    let pool = library(300);
    let opts = options(6);
    let set = ids(&build(&pool, &opts).unwrap());
    let none = HashSet::new();
    let alone = fits(&pool, &none, &opts, &set, Gap::Replace(3), usize::MAX).unwrap();
    assert_eq!(alone.len(), 294);
    let mut more = pool.clone();
    // Louder than all others, and quieter.
    more.extend((301..=400).map(|i| track(i, 150.0, "8A", 1000.0 * (-1f64).powi(i as i32))));
    let outside: HashSet<i64> = (301..=400).collect();
    let both = fits(&more, &outside, &opts, &set, Gap::Replace(3), usize::MAX).unwrap();
    assert_eq!(both.len(), 394);
    let inside: Vec<_> = both
        .iter()
        .filter(|a| !outside.contains(&a.slot.id))
        .cloned()
        .collect();
    assert_eq!(inside, alone);
    let energy = |id: i64| both.iter().find(|a| a.slot.id == id).unwrap().slot.energy;
    assert_eq!((energy(301), energy(302)), (1, 10));
}

#[test]
fn a_flow_taken_from_tracks_goes_where_they_go() {
    let pool: Vec<Track> = [140.0, 141.0, 142.0, 150.0, 149.7, 151.0, 144.0]
        .iter()
        .enumerate()
        .map(|(i, &bpm)| track(i as i64 + 1, bpm, "8A", i as f64))
        .collect();
    let order = [1, 2, 3, 4, 5, 6, 7];
    let opts = options(7);
    let seen = check(&pool, &opts, &order).unwrap();
    let wish = follow(&seen);
    for curve in [&wish.bpm, &wish.energy] {
        assert_eq!((curve[0].at, curve[curve.len() - 1].at), (0.0, 1.0));
        assert!(curve.windows(2).all(|w| w[0].at < w[1].at));
    }
    // 140 to 142 is one straight line, so it needs no point between.
    assert!(wish.bpm.len() < 9, "{:?}", wish.bpm);
    let seen = check(&pool, &Options { wish, ..opts }, &order).unwrap();
    for s in &seen {
        assert!((s.bpm - s.wish_bpm.unwrap()).abs() <= 1.0, "{s:?}");
        assert!((f64::from(s.energy) - s.wish_energy.unwrap()).abs() <= 1.0);
        assert!(!s.problem.contains("falls"), "{s:?}");
    }
    // The jump up is still too large.
    assert!(seen[3].problem.contains("more than 3%"));

    // A long list gets a curve the page can still show, whatever its tracks do.
    let wild = mixed(400, 60.0, 180.0);
    let all: Vec<i64> = (1..=400).collect();
    let wish = follow(&check(&wild, &options(400), &all).unwrap());
    assert!(wish.bpm.len() <= 20 && wish.energy.len() <= 20);
    assert!(
        check(
            &wild,
            &Options {
                wish,
                ..options(400)
            },
            &all
        )
        .is_ok()
    );
    let one = follow(&check(&wild, &options(1), &[1]).unwrap());
    assert_eq!(one.bpm.len(), 2);
    assert_eq!(follow(&[]), Wish::default());
}

/// The request with a fix applied, as the window does it.
fn apply(opts: &Options, fix: &Fix) -> Options {
    let mut o = opts.clone();
    match fix {
        Fix::MaxStep(step) => o.max_step = *step,
        Fix::Tracks(n) => o.length = Length::Tracks(*n),
        Fix::Release(ids) => {
            o.locks.retain(|_, id| !ids.contains(id));
            o.around.retain(|id| !ids.contains(id));
        }
        Fix::Bpm => (o.start_bpm, o.end_bpm) = (None, None),
        Fix::Swap(a, b) => {
            for id in o.locks.values_mut() {
                *id = if id == a {
                    *b
                } else if id == b {
                    *a
                } else {
                    *id
                };
            }
        }
    }
    o
}

#[test]
fn two_kept_tracks_in_the_way_are_named_with_a_way_out() {
    let mut pool = library(2000);
    pool.push(track(9001, 158.0, "8A", 90.0));
    pool.push(track(9002, 141.0, "8A", 10.0));
    let opts = Options {
        locks: BTreeMap::from([(4, 9001), (6, 9002)]),
        ..options(10)
    };
    assert!(matches!(
        build(&pool, &opts),
        Err(BuildError::NoPath { .. })
    ));
    let blocked = relax(&pool, &opts, GO_ON).unwrap();
    let place = |p: Option<dj_organizer_setbuild::Place>| p.map(|p| (p.position, p.id));
    assert_eq!(
        (place(blocked.between.0), place(blocked.between.1)),
        (Some((4, 9001)), Some((6, 9002)))
    );
    assert!(!blocked.fixes.iter().any(|f| matches!(f, Fix::MaxStep(_))));
    assert!(blocked.fixes.contains(&Fix::Release(vec![9001])));
    for fix in &blocked.fixes {
        assert!(build(&pool, &apply(&opts, fix)).is_ok(), "{fix:?}");
    }
    // The right way round but too far apart: the smallest step that is enough.
    let opts = Options {
        locks: BTreeMap::from([(4, 9002), (6, 9001)]),
        ..options(10)
    };
    let blocked = relax(&pool, &opts, GO_ON).unwrap();
    let Fix::MaxStep(step) = blocked.fixes[0] else {
        panic!("{blocked:?}");
    };
    assert!(build(&pool, &apply(&opts, &Fix::MaxStep(step))).is_ok());
    // Twice this step is needed from 141 to 158.
    assert!((1.0 + (step - 1.0) / 100.0).powi(2) < 158.0 / 141.0 && step >= 5.5);
}

#[test]
fn a_kept_track_after_the_end_asks_for_more_tracks() {
    let pool = library(100);
    let opts = Options {
        locks: BTreeMap::from([(12, 5)]),
        ..options(10)
    };
    let blocked = relax(&pool, &opts, GO_ON).unwrap();
    assert_eq!(blocked.fixes, [Fix::Tracks(12), Fix::Release(vec![5])]);
    // Without a kept track there is nothing to let go of.
    assert_eq!(relax(&pool, &options(200), GO_ON), None);
}

#[test]
fn a_search_ends_soon_after_it_is_told_to() {
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 3
    };
    let result = build_until(&library(3000), &options(20), &stop);
    assert_eq!(result, Err(BuildError::Stopped));
    assert_eq!(asked.get(), 4);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(150))]

    #[test]
    fn drawn_sets_keep_the_rules_and_the_kept_tracks(
        heights in prop::collection::vec(140.0f64..160.0, 2..7),
        energies in prop::collection::vec(1.0f64..10.0, 2..5),
        kept in prop::collection::btree_map(1usize..9, 1i64..400, 0..3),
        seed in any::<u64>(),
    ) {
        let pool = library(400);
        let spread = |v: &[f64]| -> Vec<Point> {
            let last = (v.len() - 1) as f64;
            v.iter().enumerate().map(|(i, &value)| Point { at: i as f64 / last, value }).collect()
        };
        let mut used = HashSet::new();
        let mut locks = kept;
        locks.retain(|_, id| used.insert(*id));
        let opts = Options {
            wish: Wish { bpm: spread(&heights), energy: spread(&energies) },
            locks,
            seed,
            ..options(8)
        };
        match build(&pool, &opts) {
            Ok(set) => {
                prop_assert_eq!(set.len(), 8);
                prop_assert_eq!(ids(&set).into_iter().collect::<HashSet<_>>().len(), 8);
                for (position, id) in &opts.locks {
                    prop_assert_eq!(set[position - 1].id, *id);
                }
                for w in set.windows(2) {
                    prop_assert_eq!(&w[1].problem, "");
                    if w[1].bpm < w[0].bpm - 1e-9 {
                        prop_assert!(w[1].wish_bpm < w[0].wish_bpm, "falls where nobody drew it");
                    }
                }
                // Looking at the finished set says the same as building it.
                prop_assert_eq!(&check(&pool, &opts, &ids(&set)).unwrap(), &set);
            }
            Err(BuildError::NoPath { .. }) => {
                prop_assert!(!opts.locks.is_empty());
                let blocked = relax(&pool, &opts, GO_ON).unwrap();
                prop_assert!(!blocked.fixes.is_empty());
                for fix in &blocked.fixes {
                    prop_assert!(build(&pool, &apply(&opts, fix)).is_ok(), "{:?}", fix);
                }
            }
            Err(e) => prop_assert!(false, "{e}"),
        }
    }
}

/// A library as people have it: tempo, key and energy have nothing to do with each other.
fn mixed(count: i64, from: f64, to: f64) -> Vec<Track> {
    let mut random = 11u64;
    let mut part = || {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) as f64 / (1u64 << 31) as f64
    };
    (0..count)
        .map(|i| {
            let mode = if part() < 0.75 {
                Mode::Minor
            } else {
                Mode::Major
            };
            Track {
                key: CamelotKey::new((part() * 12.0) as u8 + 1, mode).unwrap(),
                ..track(i + 1, from + (to - from) * part(), "1A", part())
            }
        })
        .collect()
}

#[test]
fn a_rise_without_ends_is_even() {
    // Half the library at one tempo, as in many collections. A jump and a level rest used to cost no
    // more than an even rise.
    let mut heap = mixed(3000, 140.0, 156.0);
    for t in &mut heap {
        t.bpm = if t.id % 2 == 0 { 150.0 } else { t.bpm.round() };
    }
    for (name, pool, most) in [
        ("spread", mixed(3000, 130.0, 160.0), 1.0),
        ("few", mixed(400, 140.0, 156.0), 1.5),
        ("heap", heap, 1.1),
    ] {
        let (a, b) = rise(&pool, &options(20)).unwrap();
        assert!(a <= 142.0 && b >= 154.0, "{name}: {a} to {b}");
        for seed in 0..6 {
            let opts = Options {
                seed,
                each: Some(180.0),
                ..options(20)
            };
            let set = build_even(&pool, &opts, GO_ON).unwrap();
            let bpm: Vec<f64> = set.iter().map(|s| (s.bpm * 10.0).round() / 10.0).collect();
            assert!(set.iter().all(|s| s.problem.is_empty()));
            for (i, s) in set.iter().enumerate() {
                let line = a + (b - a) * i as f64 / 19.0;
                assert!(
                    (s.bpm - line).abs() <= most,
                    "{name}, seed {seed}, place {i}: {line:.1} in {bpm:?}"
                );
            }
        }
    }
}

#[test]
fn a_rise_stays_where_steps_can_go() {
    // Hip hop and techno, nothing between: no step gets from one to the other.
    let mut pool = mixed(900, 85.0, 110.0);
    pool.extend(mixed(2100, 145.0, 165.0).into_iter().map(|t| Track {
        id: t.id + 900,
        artist: format!("artist {}", t.id + 900),
        ..t
    }));
    let opts = options(20);
    let line = rise(&pool, &opts).unwrap();
    assert!(line.0 >= 145.0 && line.1 > 160.0, "{line:?}");
    let set = build_even(&pool, &opts, GO_ON).unwrap();
    for (i, s) in set.iter().enumerate() {
        let wanted = line.0 + (line.1 - line.0) * i as f64 / 19.0;
        assert!((s.bpm - wanted).abs() < 1.0, "place {i}: {}", s.bpm);
    }
    // A start, or a track that has its place, says which of the two is meant.
    let slow = rise(
        &pool,
        &Options {
            start_bpm: Some(90.0),
            ..options(20)
        },
    )
    .unwrap();
    assert!(slow.0 == 90.0 && slow.1 < 110.1, "{slow:?}");
    let first = pool.iter().find(|t| t.bpm < 95.0).unwrap().id;
    let from = rise(
        &pool,
        &Options {
            first: Some(first),
            ..options(20)
        },
    )
    .unwrap();
    assert!(from.1 < 110.1, "{from:?}");
    let end = rise(
        &pool,
        &Options {
            end_bpm: Some(100.0),
            ..options(20)
        },
    )
    .unwrap();
    assert!(end.0 < 90.0 && end.1 == 100.0, "{end:?}");
    // Few tracks cannot rise far.
    let short = rise(&pool, &options(3)).unwrap();
    assert!(short.1 / short.0 < 1.03f64.powi(2), "{short:?}");
}

#[test]
fn an_even_rise_goes_by_way_of_kept_tracks_and_given_ends() {
    let mut pool = mixed(3000, 130.0, 160.0);
    pool[7].bpm = 150.0;
    let mut opts = options(11);
    opts.locks = BTreeMap::from([(3, 8)]);
    opts.start_bpm = Some(146.0);
    assert_eq!(rise(&pool, &opts).unwrap().0, 146.0);
    let set = build_even(&pool, &opts, GO_ON).unwrap();
    assert_eq!(set[2].id, 8);
    assert!((set[1].bpm - 148.0).abs() < 1.0, "{}", set[1].bpm);
    // Half way from the kept track to the end.
    let end = rise(&pool, &opts).unwrap().1;
    let middle = (150.0 + end) / 2.0;
    assert!((set[6].bpm - middle).abs() < 1.0, "{}", set[6].bpm);
    // With a drawn curve or both ends there is nothing to add.
    let drawn = Options {
        wish: Wish {
            bpm: curve(&[(0.0, 145.0), (1.0, 150.0)]),
            ..Wish::default()
        },
        ..options(8)
    };
    let both = Options {
        start_bpm: Some(145.0),
        end_bpm: Some(150.0),
        ..options(8)
    };
    assert_eq!(rise(&pool, &drawn), None);
    for opts in [drawn, both] {
        assert_eq!(build_even(&pool, &opts, GO_ON), build(&pool, &opts),);
    }
}
