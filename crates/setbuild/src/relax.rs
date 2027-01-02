//! When the tracks the user keeps or picked leave no way through: which are in the way, and the smallest way
//! out.

use crate::{
    BuildError, EPS, Length, Options, Track,
    guide::{Guide, any, reachable},
    plan::{MAX_PITCH, Plan, locks, number_of_tracks, picked, plan, usable},
    search::{left_over, possible},
};

/// Steps above this are heard in every mix, so none are offered.
const LARGEST_STEP: f64 = 12.0;
/// Picked tracks that are looked at one by one, and how many of them are offered.
const TRIES: usize = 12;
const OFFERS: usize = 5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    /// From 1.
    pub position: usize,
    pub id: i64,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Fix {
    /// Allow a larger BPM step, in percent.
    MaxStep(f64),
    /// Let the two change places.
    Swap(i64, i64),
    /// Do not keep these.
    Release(Vec<i64>),
    /// Make the set this many tracks long.
    Tracks(usize),
    /// Do not ask for a start or an end BPM.
    Bpm,
}

/// Why picked tracks cannot all be in one set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    TooMany {
        picked: usize,
        places: usize,
    },
    /// Outside the BPMs asked for.
    Tempo(i64),
    /// No steps lead from one to the other.
    Apart(i64, i64),
    /// Not even this one gets in.
    Alone(i64),
    Together,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Blocked {
    /// The kept tracks around the gap. None: the start or the end of the set.
    pub between: (Option<Place>, Option<Place>),
    /// Set when it is the picked tracks that do not fit, and not the kept ones.
    pub why: Option<Why>,
    /// Each of them alone gives a set, smallest change first.
    pub fixes: Vec<Fix>,
}

/// Looks for the reason after `build` found no path or refused a place. None when no kept or picked track is
/// involved.
pub fn relax(tracks: &[Track], opts: &Options, stop: &dyn Fn() -> bool) -> Option<Blocked> {
    let pool = usable(tracks);
    let n = number_of_tracks(&pool, opts).ok()?;
    let locks = locks(n, opts).ok()?;
    let around = picked(&locks, opts);
    let works = |o: &Options| !stop() && plan(tracks, o).is_ok_and(|p| possible(&p, stop));
    let place = |(&position, &id): (&usize, &i64)| Place { position, id };
    if let Some(last) = locks.iter().next_back().map(place)
        && last.position > n
    {
        let outside: Vec<i64> = locks.range(n + 1..).map(|(_, id)| *id).collect();
        let mut fixes = Vec::new();
        let longer = Options {
            length: Length::Tracks(last.position),
            ..opts.clone()
        };
        if last.position <= pool.len() && (around.is_empty() || works(&longer)) {
            fixes.push(Fix::Tracks(last.position));
        }
        if around.is_empty() || works(&without(opts, &outside)) {
            fixes.push(Fix::Release(outside));
        }
        return Some(Blocked {
            between: (Some(last), None),
            why: None,
            fixes,
        });
    }
    let same = Options {
        length: Length::Tracks(n),
        first: None,
        last: None,
        locks: locks.clone(),
        ..opts.clone()
    };
    let alone = Options {
        around: Vec::new(),
        ..same.clone()
    };
    let kept = gap(&plan(tracks, &alone).ok()?, stop);
    if kept.is_none() && around.is_empty() {
        return None;
    }
    let between = kept.unwrap_or_default();
    plan(tracks, &same).ok()?;

    let mut fixes = Vec::new();
    if let Some(step) = larger_step(tracks, &same, &works, stop) {
        fixes.push(Fix::MaxStep(step));
    }
    if !around.is_empty() {
        if let Some(more) = more_tracks(tracks, opts, n, pool.len(), &works, stop) {
            fixes.push(Fix::Tracks(more));
        }
        let free = Options {
            start_bpm: None,
            end_bpm: None,
            ..same.clone()
        };
        let asked = opts.start_bpm.or(opts.end_bpm).is_some() && opts.wish.bpm.is_empty();
        if asked && works(&free) {
            fixes.push(Fix::Bpm);
        }
    }
    let ids: Vec<i64> = [between.0, between.1]
        .iter()
        .flatten()
        .map(|p| p.id)
        .collect();
    if let (Some(a), Some(b)) = between {
        let mut swapped = same.clone();
        swapped.locks.insert(a.position, b.id);
        swapped.locks.insert(b.position, a.id);
        if works(&swapped) {
            fixes.push(Fix::Swap(a.id, b.id));
        }
    }
    let releases = |ids: &[i64]| works(&without(&same, ids));
    let single = fixes.len();
    for id in &ids {
        if releases(&[*id]) {
            fixes.push(Fix::Release(vec![*id]));
        }
    }
    if !around.is_empty() {
        let left: Vec<i64> = plan(tracks, &same)
            .ok()
            .and_then(|p| Some(left_over(&p, stop)?.iter().map(|&t| p.pool[t].id).collect()))
            .unwrap_or_default();
        // The likely ones first.
        let mut likely = left.clone();
        likely.extend(around.iter().filter(|id| !left.contains(id)));
        for id in likely.iter().take(TRIES) {
            if fixes.len() - single < OFFERS && releases(&[*id]) {
                fixes.push(Fix::Release(vec![*id]));
            }
        }
        if fixes.len() == single && left.len() > 1 && releases(&left) {
            // One search does not find the fewest, so each gets another chance to stay.
            let mut fewest = left.clone();
            for id in left.iter().take(TRIES) {
                let others: Vec<i64> = fewest.iter().copied().filter(|o| o != id).collect();
                if others.len() > 1 && releases(&others) {
                    fewest = others;
                }
            }
            fixes.push(Fix::Release(fewest));
        }
    }
    if fixes.len() == single && ids.len() == 2 && releases(&ids) {
        fixes.push(Fix::Release(ids));
    }
    // More than one gap: letting go of all kept tracks is the way that is left, then of the picked ones too.
    let mut all: Vec<i64> = Vec::new();
    for more in [locks.into_values().collect(), around.clone()] {
        let new = !more.is_empty();
        all.extend(more);
        if new && fixes.is_empty() && releases(&all) {
            fixes.push(Fix::Release(all.clone()));
        }
    }
    let why = kept
        .is_none()
        .then(|| why(tracks, &same, &around, stop))
        .flatten();
    (!stop()).then_some(Blocked {
        between,
        why,
        fixes,
    })
}

/// The request without these tracks, kept or picked.
fn without(opts: &Options, ids: &[i64]) -> Options {
    let mut o = opts.clone();
    o.locks.retain(|_, id| !ids.contains(id));
    o.around.retain(|id| !ids.contains(id));
    o.first = o.first.filter(|id| !ids.contains(id));
    o.last = o.last.filter(|id| !ids.contains(id));
    o
}

fn opens(tracks: &[Track], opts: &Options) -> bool {
    plan(tracks, opts).is_ok_and(|p| Guide::new(&p, true).opens(&p))
}

/// What keeps the picked tracks out of one set, when the kept ones alone are no trouble.
fn why(tracks: &[Track], opts: &Options, around: &[i64], stop: &dyn Fn() -> bool) -> Option<Why> {
    let p = plan(tracks, opts).ok()?;
    if p.around.len() > p.free(0) {
        return Some(Why::TooMany {
            picked: p.around.len(),
            places: p.free(0),
        });
    }
    let id = |t: usize| p.pool[t].id;
    if opts.wish.bpm.is_empty() {
        let pitch = if p.ramp.is_some() { MAX_PITCH } else { 0.0 };
        let slow = opts.start_bpm.map_or(0.0, |a| a / (1.0 + pitch));
        let fast = opts.end_bpm.map_or(f64::INFINITY, |b| b / (1.0 - pitch));
        let outside = |t: &&usize| !(slow - EPS..=fast + EPS).contains(&p.pool[**t].bpm);
        if let Some(&t) = p.around.iter().find(outside) {
            return Some(Why::Tempo(id(t)));
        }
    }
    let closed = |some: &[i64]| {
        let others: Vec<i64> = around
            .iter()
            .copied()
            .filter(|a| !some.contains(a))
            .collect();
        !stop() && !opens(tracks, &without(opts, &others))
    };
    for pair in p.around.windows(2).take(TRIES) {
        let (a, b) = (id(pair[0]), id(pair[1]));
        if closed(&[a, b]) {
            let alone = [a, b].into_iter().find(|&id| closed(&[id]));
            return Some(alone.map_or(Why::Apart(a, b), Why::Alone));
        }
    }
    if let [t] = p.around[..]
        && closed(&[id(t)])
    {
        return Some(Why::Alone(id(t)));
    }
    Some(Why::Together)
}

fn gap(plan: &Plan, stop: &dyn Fn() -> bool) -> Option<(Option<Place>, Option<Place>)> {
    let kept: Vec<usize> = (0..plan.n).filter(|&i| plan.fixed[i].is_some()).collect();
    let place = |i: usize| {
        plan.fixed[i].map(|t| Place {
            position: i + 1,
            id: plan.pool[t].id,
        })
    };
    let open = |from: usize, to: usize| any(&reachable(plan, from, to, true)[0]);
    let (first, last) = (*kept.first()?, *kept.last()?);
    for pair in kept.windows(2) {
        if !open(pair[0], pair[1]) {
            return Some((place(pair[0]), place(pair[1])));
        }
    }
    if !open(0, first) {
        return Some((None, place(first)));
    }
    if !open(last, plan.n - 1) {
        return Some((place(last), None));
    }
    // Every stretch has a way through alone, but they need the same tracks or too many jumps.
    let position = match crate::search::dead_end(plan, stop) {
        Some(BuildError::NoPath { position, .. }) => position - 1,
        _ => return None,
    };
    let before = kept.iter().rev().find(|&&k| k < position);
    let after = kept.iter().find(|&&k| k >= position);
    Some((
        before.and_then(|&k| place(k)),
        after.and_then(|&k| place(k)),
    ))
}

/// The smallest step, in halves of a percent, that opens the way.
fn larger_step(
    tracks: &[Track],
    opts: &Options,
    works: &dyn Fn(&Options) -> bool,
    stop: &dyn Fn() -> bool,
) -> Option<f64> {
    let with = |halves: usize| Options {
        max_step: halves as f64 / 2.0,
        ..opts.clone()
    };
    let low = (opts.max_step * 2.0).floor() as usize;
    let high = (LARGEST_STEP * 2.0) as usize;
    let halves = smallest(low, high, &|h| !stop() && opens(tracks, &with(h)), &|h| {
        works(&with(h))
    })?;
    Some(halves as f64 / 2.0)
}

/// The shortest longer set that has room for all picked tracks and the steps between them.
fn more_tracks(
    tracks: &[Track],
    opts: &Options,
    n: usize,
    most: usize,
    works: &dyn Fn(&Options) -> bool,
    stop: &dyn Fn() -> bool,
) -> Option<usize> {
    let with = |n: usize| Options {
        length: Length::Tracks(n),
        ..opts.clone()
    };
    let picked = opts.around.len() + opts.locks.len() + 2;
    let high = most.min(3 * n.max(picked));
    smallest(n, high, &|m| !stop() && opens(tracks, &with(m)), &|m| {
        works(&with(m))
    })
}

/// The smallest number above `low` that works. `open` is quicker to ask, and never false where `works` is true.
fn smallest(
    mut low: usize,
    most: usize,
    open: &dyn Fn(usize) -> bool,
    works: &dyn Fn(usize) -> bool,
) -> Option<usize> {
    let mut high = most;
    if low >= high || !open(high) {
        return None;
    }
    while high - low > 1 {
        let middle = usize::midpoint(low, high);
        if open(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    (high..(high + 3).min(most + 1)).find(|&h| works(h))
}
