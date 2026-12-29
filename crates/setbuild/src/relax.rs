//! When the tracks the user keeps leave no way through: which two are in the way, and the smallest way out.

use std::collections::BTreeMap;

use crate::{
    BuildError, Length, Options, Track,
    plan::{Plan, locks, number_of_tracks, plan, usable},
    search::{any, possible, reachable},
};

/// Steps above this are heard in every mix, so none are offered.
const LARGEST_STEP: f64 = 12.0;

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
}

#[derive(Debug, Clone, PartialEq)]
pub struct Blocked {
    /// The kept tracks around the gap. None: the start or the end of the set.
    pub between: (Option<Place>, Option<Place>),
    /// Each of them alone gives a set, smallest change first.
    pub fixes: Vec<Fix>,
}

/// Looks for the reason after `build` found no path or refused a place. None when no kept track is involved.
pub fn relax(tracks: &[Track], opts: &Options, stop: &dyn Fn() -> bool) -> Option<Blocked> {
    let pool = usable(tracks);
    let n = number_of_tracks(&pool, opts).ok()?;
    let locks = locks(n, opts).ok()?;
    let place = |(&position, &id): (&usize, &i64)| Place { position, id };
    if let Some(last) = locks.iter().next_back().map(place)
        && last.position > n
    {
        let outside = locks.range(n + 1..).map(|(_, id)| *id).collect();
        let mut fixes = vec![Fix::Release(outside)];
        if last.position <= pool.len() {
            fixes.insert(0, Fix::Tracks(last.position));
        }
        return Some(Blocked {
            between: (Some(last), None),
            fixes,
        });
    }
    let given = |locks: BTreeMap<usize, i64>, max_step: f64| Options {
        length: Length::Tracks(n),
        first: None,
        last: None,
        locks,
        max_step,
        ..opts.clone()
    };
    let works = |o: &Options| plan(tracks, o).is_ok_and(|p| possible(&p, stop));

    let same = given(locks.clone(), opts.max_step);
    let between = gap(&plan(tracks, &same).ok()?, stop)?;
    let mut fixes = Vec::new();
    if let Some(step) = larger_step(tracks, &same, &works) {
        fixes.push(Fix::MaxStep(step));
    }
    let without = |ids: &[i64]| {
        let mut left = locks.clone();
        left.retain(|_, id| !ids.contains(id));
        given(left, opts.max_step)
    };
    let ids: Vec<i64> = [between.0, between.1]
        .iter()
        .flatten()
        .map(|p| p.id)
        .collect();
    if let (Some(a), Some(b)) = between {
        let mut swapped = locks.clone();
        swapped.insert(a.position, b.id);
        swapped.insert(b.position, a.id);
        if works(&given(swapped, opts.max_step)) {
            fixes.push(Fix::Swap(a.id, b.id));
        }
    }
    let single = fixes.len();
    for id in &ids {
        if works(&without(&[*id])) {
            fixes.push(Fix::Release(vec![*id]));
        }
    }
    if fixes.len() == single && ids.len() == 2 && works(&without(&ids)) {
        fixes.push(Fix::Release(ids));
    }
    // More than one gap: letting go of all kept tracks is the way that is left.
    if fixes.is_empty() {
        let all: Vec<i64> = locks.values().copied().collect();
        if works(&without(&all)) {
            fixes.push(Fix::Release(all));
        }
    }
    (!stop()).then_some(Blocked { between, fixes })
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
fn larger_step(tracks: &[Track], opts: &Options, works: &dyn Fn(&Options) -> bool) -> Option<f64> {
    let with = |halves: u32| Options {
        max_step: f64::from(halves) / 2.0,
        ..opts.clone()
    };
    let open = |halves: u32| {
        let o = with(halves);
        plan(tracks, &o).is_ok_and(|p| any(&reachable(&p, 0, p.n - 1, true)[0]))
    };
    let (mut low, mut high) = (
        (opts.max_step * 2.0).floor() as u32,
        (LARGEST_STEP * 2.0) as u32,
    );
    if low >= high || !open(high) {
        return None;
    }
    while high - low > 1 {
        let middle = u32::midpoint(low, high);
        if open(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    (high..(high + 3).min((LARGEST_STEP * 2.0) as u32 + 1))
        .find(|&h| works(&with(h)))
        .map(|h| f64::from(h) / 2.0)
}
