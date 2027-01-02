//! Sets built around picked tracks: all of them are in, the search chooses where.

use std::{
    cell::Cell,
    collections::{BTreeMap, HashSet},
};

use dj_organizer_core::{CamelotKey, Mode};
use dj_organizer_setbuild::{
    BuildError, Fix, Length, Move, Options, Point, Slot, Track, Why, Wish, build, build_even,
    build_until, jump_limit, relax, rise,
};

const GO_ON: &dyn Fn() -> bool = &|| false;

struct Random(u64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) % n
    }
}

fn track(id: i64, bpm: f64, key: &str) -> Track {
    Track {
        id,
        artist: format!("artist {id}"),
        bpm,
        key: key.parse().unwrap(),
        energy: id as f64,
        duration_s: 300.0,
    }
}

/// Tempo, key and energy have nothing to do with each other.
fn library(r: &mut Random, count: i64, from: f64, to: f64) -> Vec<Track> {
    (1..=count)
        .map(|id| Track {
            bpm: from + r.below(((to - from) * 10.0) as u64 + 1) as f64 / 10.0,
            key: CamelotKey::new(
                1 + r.below(12) as u8,
                if r.below(4) == 0 {
                    Mode::Major
                } else {
                    Mode::Minor
                },
            )
            .unwrap(),
            energy: r.below(1000) as f64,
            ..track(id, 1.0, "1A")
        })
        .collect()
}

fn pick(r: &mut Random, pool: &[Track], count: usize) -> Vec<i64> {
    let mut ids = Vec::new();
    while ids.len() < count {
        let id = pool[r.below(pool.len() as u64) as usize].id;
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

fn options(n: usize) -> Options {
    Options {
        length: Length::Tracks(n),
        ..Options::default()
    }
}

fn curve(points: &[(f64, f64)]) -> Vec<Point> {
    points
        .iter()
        .map(|&(at, value)| Point { at, value })
        .collect()
}

fn drawn(n: usize, bpm: &[(f64, f64)]) -> Options {
    Options {
        wish: Wish {
            bpm: curve(bpm),
            ..Wish::default()
        },
        ..options(n)
    }
}

/// Every rule of a set, with the picked and the kept tracks in it.
fn valid(set: &[Slot], opts: &Options, n: usize) {
    let ids: Vec<i64> = set.iter().map(|s| s.id).collect();
    assert_eq!(ids.len(), n);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), n, "{ids:?}");
    for id in &opts.around {
        assert!(ids.contains(id), "{id} is not in {ids:?}");
    }
    for (position, id) in &opts.locks {
        assert_eq!(ids[position - 1], *id);
    }
    assert!(opts.first.is_none_or(|id| ids[0] == id));
    assert!(opts.last.is_none_or(|id| ids[n - 1] == id));
    assert!(set.iter().all(|s| s.problem.is_empty()), "{set:?}");
    let jump = |w: &&[Slot]| {
        let m = Move::between(w[0].key, w[1].key);
        matches!(m, Some(Move::Up2 | Move::Semitone))
    };
    assert!(set.windows(2).filter(jump).count() <= jump_limit(n));
}

fn places(set: &[Slot], ids: &[i64]) -> Vec<usize> {
    (0..set.len())
        .filter(|&i| ids.contains(&set[i].id))
        .collect()
}

/// The request with a fix applied, as the page does it.
fn apply(opts: &Options, fix: &Fix) -> Options {
    let mut o = opts.clone();
    match fix {
        Fix::MaxStep(step) => o.max_step = *step,
        Fix::Tracks(n) => o.length = Length::Tracks(*n),
        Fix::Bpm => (o.start_bpm, o.end_bpm) = (None, None),
        Fix::Release(ids) => {
            o.around.retain(|id| !ids.contains(id));
            o.locks.retain(|_, id| !ids.contains(id));
            o.first = o.first.filter(|id| !ids.contains(id));
            o.last = o.last.filter(|id| !ids.contains(id));
        }
        Fix::Swap(a, b) => {
            for id in o.locks.values_mut() {
                *id = match *id {
                    id if id == *a => *b,
                    id if id == *b => *a,
                    id => id,
                };
            }
        }
    }
    o
}

/// The way out of a request that has no set. Each fix that is offered is tried.
fn blocked(pool: &[Track], opts: &Options) -> (Option<Why>, Vec<Fix>) {
    assert_eq!(build_even(pool, opts, GO_ON), Err(BuildError::Around));
    let b = relax(pool, opts, GO_ON).unwrap();
    assert!(!b.fixes.is_empty());
    for fix in &b.fixes {
        let set = build_even(pool, &apply(opts, fix), GO_ON);
        assert!(set.is_ok(), "{fix:?} does not help: {set:?}");
    }
    (b.why, b.fixes)
}

#[test]
fn all_picked_tracks_are_in_once_in_every_kind_of_set() {
    let mut r = Random(1);
    let pool = library(&mut r, 2500, 140.0, 156.0);
    let ramp = |n| Options {
        start_bpm: Some(144.0),
        end_bpm: Some(152.0),
        ..options(n)
    };
    let peak = |n| drawn(n, &[(0.0, 143.0), (0.5, 154.0), (1.0, 144.0)]);
    let fall = |n| drawn(n, &[(0.0, 155.0), (1.0, 141.0)]);
    for (count, n) in [(1, 8), (5, 20), (12, 45)] {
        for (name, opts) in [
            ("steady", options(n)),
            ("ramp", ramp(n)),
            ("peak", peak(n)),
            ("fall", fall(n)),
        ] {
            let around = pick(&mut r, &pool, count);
            let opts = Options { around, ..opts };
            let set = build_even(&pool, &opts, GO_ON);
            let set = set.unwrap_or_else(|e| panic!("{name}, {count} in {n}: {e}"));
            valid(&set, &opts, n);
        }
    }
}

#[test]
fn picked_tracks_go_with_kept_first_and_last_ones() {
    let mut r = Random(2);
    let pool = library(&mut r, 2500, 140.0, 156.0);
    let near = |r: &mut Random, from: f64, to: f64| loop {
        let t = &pool[r.below(2500) as usize];
        if t.bpm > from && t.bpm < to {
            return t.id;
        }
    };
    for seed in 0..6 {
        let (first, last) = (near(&mut r, 140.0, 142.0), near(&mut r, 154.0, 156.0));
        let kept = near(&mut r, 147.0, 148.0);
        let opts = Options {
            first: Some(first),
            last: Some(last),
            locks: BTreeMap::from([(9, kept)]),
            // Named twice, or with a place already, a track still counts once.
            around: vec![
                near(&mut r, 143.0, 146.0),
                near(&mut r, 149.0, 153.0),
                kept,
                first,
                kept,
            ],
            seed,
            ..options(18)
        };
        valid(&build_even(&pool, &opts, GO_ON).unwrap(), &opts, 18);
    }
}

#[test]
fn picked_tracks_of_one_bpm_are_all_in_and_not_at_the_end() {
    let mut r = Random(3);
    let mut pool = library(&mut r, 2500, 140.0, 160.0);
    for t in &mut pool {
        t.bpm = t.bpm.round();
    }
    let same: Vec<i64> = pool
        .iter()
        .filter(|t| t.bpm == 150.0)
        .map(|t| t.id)
        .collect();
    for seed in 0..5 {
        let opts = Options {
            around: (0..6)
                .map(|i| same[(seed as usize * 7 + i * 5) % same.len()])
                .collect(),
            seed,
            ..options(24)
        };
        let set = build_even(&pool, &opts, GO_ON).unwrap();
        valid(&set, &opts, 24);
        let at = places(&set, &opts.around);
        let middle = at.iter().sum::<usize>() as f64 / 6.0;
        assert!((6.0..=17.0).contains(&middle), "{at:?}");
    }
}

#[test]
fn picked_tracks_are_spread_where_the_tempo_leaves_the_choice() {
    let mut r = Random(4);
    let pool = library(&mut r, 2500, 144.0, 152.0);
    let mut early = 0;
    for seed in 0..6 {
        let opts = Options {
            start_bpm: Some(146.0),
            end_bpm: Some(150.0),
            around: pick(&mut r, &pool, 5),
            seed,
            ..options(24)
        };
        let set = build_even(&pool, &opts, GO_ON).unwrap();
        valid(&set, &opts, 24);
        early += places(&set, &opts.around)
            .iter()
            .filter(|&&p| p < 12)
            .count();
    }
    assert!((8..=22).contains(&early), "{early} of 30 in the first half");
}

#[test]
fn the_tempo_stays_near_the_picked_tracks() {
    let mut r = Random(5);
    let pool = library(&mut r, 9000, 70.0, 175.0);
    for wanted in [90.0, 128.0, 150.0] {
        let near = |i: i32| {
            pool.iter()
                .find(|t| (t.bpm - wanted - f64::from(i)).abs() < 0.3)
        };
        let around: Vec<&Track> = (-2..=2).filter_map(near).collect();
        let slow = around.iter().map(|t| t.bpm).fold(f64::INFINITY, f64::min);
        let fast = around.iter().map(|t| t.bpm).fold(0.0, f64::max);
        let opts = Options {
            around: around.iter().map(|t| t.id).collect(),
            ..options(20)
        };
        let (a, b) = rise(&pool, &opts).unwrap();
        assert!(a >= slow / 1.0401 && a <= slow && b >= fast && b <= fast * 1.0401);
        let set = build_even(&pool, &opts, GO_ON).unwrap();
        valid(&set, &opts, 20);
        for s in &set {
            assert!(s.bpm > slow * 0.94 && s.bpm < fast * 1.06, "{} BPM", s.bpm);
        }
        // What is asked for wins.
        let asked = Options {
            start_bpm: Some(slow - 10.0),
            ..opts
        };
        assert_eq!(rise(&pool, &asked).unwrap().0, slow - 10.0);
        let set = build_even(&pool, &asked, GO_ON).unwrap();
        assert!(set[0].bpm < slow - 6.0, "{} BPM", set[0].bpm);
    }
}

#[test]
fn being_tired_of_a_picked_track_does_not_count() {
    let mut r = Random(6);
    let pool = library(&mut r, 1500, 140.0, 156.0);
    let around = pick(&mut r, &pool, 4);
    let fresh = Options {
        around: around.clone(),
        ..options(12)
    };
    let tired = Options {
        tired: around.repeat(5),
        ..fresh.clone()
    };
    let set = build_even(&pool, &fresh, GO_ON).unwrap();
    assert_eq!(build_even(&pool, &tired, GO_ON).unwrap(), set);
    // The others are changed, the picked ones stay.
    let again = Options {
        tired: set.iter().map(|s| s.id).collect(),
        seed: 1,
        ..fresh
    };
    let new = build_even(&pool, &again, GO_ON).unwrap();
    valid(&new, &again, 12);
    let both = new.iter().filter(|n| set.iter().any(|s| s.id == n.id));
    assert_eq!(both.count(), 4);
}

#[test]
fn more_picked_tracks_than_places_ask_for_more_places() {
    let pool: Vec<Track> = (1..=30).map(|id| track(id, 150.0, "8A")).collect();
    let opts = Options {
        around: (1..=7).collect(),
        locks: BTreeMap::from([(2, 20)]),
        ..options(6)
    };
    let (why, fixes) = blocked(&pool, &opts);
    let too_many = Why::TooMany {
        picked: 7,
        places: 5,
    };
    assert_eq!(why, Some(too_many));
    assert_eq!(fixes[0], Fix::Tracks(8));
    assert!(
        fixes
            .iter()
            .any(|f| matches!(f, Fix::Release(ids) if ids.len() == 2))
    );
    // A whole playlist is no set to build.
    let many = Options {
        around: (1..=101).collect(),
        ..options(20)
    };
    let pool: Vec<Track> = (1..=200).map(|id| track(id, 150.0, "8A")).collect();
    assert!(matches!(build(&pool, &many), Err(BuildError::Invalid(_))));
    assert_eq!(relax(&pool, &many, GO_ON), None);
}

#[test]
fn a_picked_track_outside_the_asked_bpm_is_named() {
    let mut r = Random(7);
    let pool = library(&mut r, 1500, 138.0, 156.0);
    let slow = pool.iter().find(|t| t.bpm < 140.0).unwrap().id;
    let fast = pool
        .iter()
        .find(|t| t.bpm > 150.0 && t.bpm < 154.0)
        .unwrap()
        .id;
    let opts = Options {
        around: vec![fast, slow],
        start_bpm: Some(146.0),
        ..options(14)
    };
    let (why, fixes) = blocked(&pool, &opts);
    assert_eq!(why, Some(Why::Tempo(slow)));
    assert!(fixes.contains(&Fix::Bpm));
    assert!(fixes.contains(&Fix::Release(vec![slow])));
    assert!(!fixes.contains(&Fix::Release(vec![fast])));
}

#[test]
fn two_that_cannot_be_joined_are_named_with_ways_out() {
    let mut r = Random(8);
    let mut pool = library(&mut r, 1500, 138.0, 156.0);
    pool.push(track(9001, 139.0, "8A"));
    pool.push(track(9002, 155.0, "8A"));
    // Three steps of 3 percent are not enough from 139 to 155.
    let opts = Options {
        around: vec![9002, 9001],
        ..options(4)
    };
    let (why, fixes) = blocked(&pool, &opts);
    assert_eq!(why, Some(Why::Apart(9001, 9002)));
    let step = |f: &Fix| matches!(f, Fix::MaxStep(s) if (3.5..=5.0).contains(s));
    assert!(fixes.iter().any(step), "{fixes:?}");
    assert!(fixes.contains(&Fix::Tracks(5)), "{fixes:?}");
    for id in [9001, 9002] {
        assert!(fixes.contains(&Fix::Release(vec![id])));
    }

    // Nothing goes with this one at all.
    pool.push(track(9003, 60.0, "8A"));
    let opts = Options {
        around: vec![9001, 9003],
        ..options(6)
    };
    let (why, fixes) = blocked(&pool, &opts);
    assert_eq!(why, Some(Why::Alone(9003)));
    assert_eq!(fixes, [Fix::Release(vec![9003])]);
}

#[test]
fn kept_tracks_in_the_way_are_named_before_picked_ones() {
    let mut r = Random(9);
    let mut pool = library(&mut r, 1500, 140.0, 156.0);
    pool.push(track(9001, 154.0, "8A"));
    pool.push(track(9002, 142.0, "8A"));
    let opts = Options {
        locks: BTreeMap::from([(4, 9001), (6, 9002)]),
        around: pick(&mut r, &pool[..1500], 2),
        ..options(14)
    };
    let b = relax(&pool, &opts, GO_ON).unwrap();
    assert_eq!(b.why, None);
    assert_eq!(b.between.0.map(|p| p.id), Some(9001));
    assert_eq!(b.between.1.map(|p| p.id), Some(9002));
    blocked(&pool, &opts);
}

#[test]
fn an_unknown_picked_track_is_refused() {
    let pool = [track(1, 140.0, "8A"), track(2, 140.0, "8A")];
    let opts = Options {
        around: vec![1, 77],
        ..options(2)
    };
    let error = build(&pool, &opts).unwrap_err();
    assert!(error.to_string().contains("77"), "{error}");
}

#[test]
fn a_search_around_tracks_ends_soon_after_it_is_told_to() {
    let mut r = Random(10);
    let pool = library(&mut r, 2500, 140.0, 156.0);
    let opts = Options {
        around: pick(&mut r, &pool, 5),
        ..options(20)
    };
    let asked = Cell::new(0);
    let stop = || {
        asked.set(asked.get() + 1);
        asked.get() > 5
    };
    assert_eq!(build_until(&pool, &opts, &stop), Err(BuildError::Stopped));
    assert_eq!(asked.get(), 6);
    assert_eq!(relax(&pool, &opts, &|| true), None);
}

/// Tries every order. None when that takes too long.
struct Every<'a> {
    pool: &'a [Track],
    opts: &'a Options,
    n: usize,
    /// Steps where a drawn curve falls, and the BPM of each place of a ramp.
    falls: Vec<bool>,
    ramp: Option<Vec<f64>>,
    left: u64,
}

impl Every<'_> {
    fn any(&mut self, path: &mut Vec<usize>, jumps: usize) -> Option<bool> {
        self.left = self.left.checked_sub(1)?;
        let at = path.len();
        let has = |id: &i64| path.iter().any(|&t| self.pool[t].id == *id);
        let missing = self.opts.around.iter().filter(|id| !has(id)).count();
        if missing > self.n - at {
            return Some(false);
        }
        if at == self.n {
            return Some(true);
        }
        for (i, t) in self.pool.iter().enumerate() {
            let lock = self.opts.locks.get(&(at + 1));
            let elsewhere = self.opts.locks.values().any(|id| *id == t.id);
            if path.contains(&i) || lock.map_or(elsewhere, |id| *id != t.id) {
                continue;
            }
            let mut jumps = jumps;
            if let Some(ramp) = &self.ramp
                && !(ramp[at] / 1.06..=ramp[at] / 0.94).contains(&t.bpm)
            {
                continue;
            }
            if let Some(&p) = path.last() {
                let p = &self.pool[p];
                let step = self.opts.max_step / 100.0;
                let least = if self.falls[at] {
                    p.bpm * (1.0 - step)
                } else {
                    p.bpm
                };
                let most = p.bpm * (1.0 + step);
                if self.ramp.is_none() && !(least - 1e-9..=most + 1e-9).contains(&t.bpm) {
                    continue;
                }
                match Move::between(p.key, t.key) {
                    None => continue,
                    Some(Move::Up2 | Move::Semitone) => jumps += 1,
                    Some(_) => {}
                }
                if jumps > jump_limit(self.n) {
                    continue;
                }
            }
            path.push(i);
            let found = self.any(path, jumps);
            path.pop();
            if found != Some(false) {
                return found;
            }
        }
        Some(false)
    }
}

#[test]
fn a_set_that_exists_is_hardly_ever_missed() {
    let (mut found, mut missed, mut none) = (0, 0, 0);
    for number in 0..400 {
        let mut r = Random(number * 104_729 + 11);
        let n = 4 + r.below(4) as usize;
        let count = n as i64 + 1 + r.below(8) as i64;
        let width = [2.0, 6.0, 12.0][r.below(3) as usize];
        let mut pool = library(&mut r, count, 140.0, 140.0 + width);
        let mut opts = Options {
            max_step: 2.0 + r.below(6) as f64,
            seed: number,
            ..options(n)
        };
        let picked = 1 + r.below(n as u64) as usize;
        opts.around = pick(&mut r, &pool, picked);
        if r.below(4) == 0 {
            let lock = pick(&mut r, &pool, 1)[0];
            opts.locks.insert(1 + r.below(n as u64) as usize, lock);
        }
        let mut falls = vec![false; n];
        let mut ramp = None;
        match r.below(3) {
            // Whole numbers, so that many have the same BPM.
            0 => pool.iter_mut().for_each(|t| t.bpm = t.bpm.round()),
            1 => {
                opts.wish.bpm = curve(&[(0.0, 146.0), (1.0, 141.0)]);
                falls = (0..n).map(|i| i > 0).collect();
            }
            _ => {
                (opts.start_bpm, opts.end_bpm) = (Some(142.0), Some(144.0));
                let ratio = (144.0f64 / 142.0).powf(1.0 / (n - 1) as f64);
                ramp = Some((0..n).map(|i| 142.0 * ratio.powi(i as i32)).collect());
            }
        }
        match build_even(&pool, &opts, GO_ON) {
            Ok(set) => {
                valid(&set, &opts, n);
                found += 1;
            }
            Err(BuildError::Around | BuildError::NoPath { .. }) => {
                let mut every = Every {
                    pool: &pool,
                    opts: &opts,
                    n,
                    falls,
                    ramp,
                    left: 1_000_000,
                };
                match every.any(&mut Vec::new(), 0) {
                    Some(true) => missed += 1,
                    Some(false) => none += 1,
                    None => {}
                }
            }
            Err(e) => panic!("{e}"),
        }
    }
    assert!(
        found > 60 && none > 100,
        "{found} found, {none} without a set"
    );
    assert!(missed * 100 <= found, "{missed} missed, {found} found");
}
