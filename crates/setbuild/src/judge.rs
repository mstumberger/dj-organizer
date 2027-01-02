//! Looks at sets as they are: the reason of each step, what is wrong with it, what else would fit.

use std::collections::HashSet;

use crate::{
    BuildError, EPS, Length, Move, Options, Point, Slot, Track, Wish,
    plan::{MAX_PITCH, Plan, plan, plan_beside, played},
};

/// What one step breaks. Never refuses: the user decides.
fn problems(plan: &Plan, position: usize, previous: Option<usize>, track: usize) -> Vec<String> {
    let mut found = Vec::new();
    let bpm = plan.bpm(position, track);
    let pitch = bpm / plan.pool[track].bpm - 1.0;
    if plan.ramp.is_some() && pitch.abs() > MAX_PITCH + 1e-3 {
        found.push(format!("pitched by {:+.1}%", pitch * 100.0));
    }
    let Some(p) = previous else {
        return found;
    };
    let (from, to) = (plan.key(position - 1, p), plan.key(position, track));
    if Move::between(from, to).is_none() {
        found.push(format!("{from} to {to} is out of key"));
    }
    if plan.ramp.is_none() {
        let before = plan.bpm(position - 1, p);
        let step = plan.opts.max_step / 100.0;
        let change = bpm - before;
        if change < -EPS && !plan.falls(position) {
            found.push(format!(
                "BPM falls by {:.1} where the flow does not",
                -change
            ));
        } else if bpm > before * (1.0 + step) + EPS || bpm < before * (1.0 - step) - EPS {
            found.push(format!(
                "BPM changes by {:.1}%, more than {}%",
                (bpm / before - 1.0) * 100.0,
                plan.opts.max_step
            ));
        }
    }
    found
}

fn reason(plan: &Plan, position: usize, previous: usize, track: usize) -> String {
    let (from, to) = (plan.key(position - 1, previous), plan.key(position, track));
    format!(
        "{from} to {to} ({}), {:+.1} BPM, energy {} to {}",
        Move::between(from, to).map_or("out of key", Move::label),
        plan.bpm(position, track) - plan.bpm(position - 1, previous),
        plan.energy(previous),
        plan.energy(track)
    )
}

fn slot(plan: &Plan, position: usize, previous: Option<usize>, track: usize) -> Slot {
    let t = plan.pool[track];
    Slot {
        id: t.id,
        bpm: plan.bpm(position, track),
        key: plan.key(position, track),
        energy: plan.energy(track),
        reason: previous.map_or_else(String::new, |p| reason(plan, position, p, track)),
        seconds: played(t, plan.opts),
        at: plan.at[position],
        wish_bpm: plan.wish_bpm.as_ref().map(|w| w[position]),
        wish_energy: plan.wish_energy.as_ref().map(|w| w[position]),
        problem: problems(plan, position, previous, track).join("; "),
    }
}

pub(crate) fn describe(plan: &Plan, path: &[usize]) -> Vec<Slot> {
    (0..path.len())
        .map(|i| slot(plan, i, i.checked_sub(1).map(|p| path[p]), path[i]))
        .collect()
}

/// The request as if the user had chosen every place.
fn as_given(opts: &Options, ids: &[i64]) -> Options {
    Options {
        length: Length::Tracks(ids.len()),
        first: None,
        last: None,
        locks: ids.iter().enumerate().map(|(i, id)| (i + 1, *id)).collect(),
        around: Vec::new(),
        ..opts.clone()
    }
}

/// Describes the tracks in the order given and marks steps that break a rule.
pub fn check(tracks: &[Track], opts: &Options, ids: &[i64]) -> Result<Vec<Slot>, BuildError> {
    let opts = as_given(opts, ids);
    let plan = plan(tracks, &opts)?;
    let path: Vec<usize> = plan.fixed.iter().flatten().copied().collect();
    Ok(describe(&plan, &path))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Alternative {
    pub slot: Slot,
    /// The step to the track after it; empty at the end.
    pub next: String,
    /// What is wrong with that step.
    pub next_problem: String,
}

/// A place in a set, from 1: that of a track that is there, or a new one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    Replace(usize),
    Insert(usize),
}

/// The best tracks for one place (from 1) with all others staying. Those that keep every rule come first.
pub fn alternatives(
    tracks: &[Track],
    opts: &Options,
    ids: &[i64],
    position: usize,
    count: usize,
) -> Result<Vec<Alternative>, BuildError> {
    let none = HashSet::new();
    fits(tracks, &none, opts, ids, Gap::Replace(position), count)
}

/// As `alternatives`, for any gap. Tracks in `outside` are judged too, without being part of the pool.
pub fn fits(
    tracks: &[Track],
    outside: &HashSet<i64>,
    opts: &Options,
    ids: &[i64],
    gap: Gap,
    count: usize,
) -> Result<Vec<Alternative>, BuildError> {
    let mut opts = as_given(opts, ids);
    let (position, places) = match gap {
        Gap::Replace(p) => (p, ids.len()),
        Gap::Insert(p) => (p, ids.len() + 1),
    };
    if position == 0 || position > places {
        return Err(BuildError::Invalid(format!(
            "position {position} is outside the set of {places}"
        )));
    }
    if let Gap::Insert(_) = gap {
        opts.length = Length::Tracks(places);
        let shifted = |(p, id)| (if p >= position { p + 1 } else { p }, id);
        opts.locks = opts.locks.into_iter().map(shifted).collect();
    }
    let plan = plan_beside(tracks, outside, &opts)?;
    let at = position - 1;
    let before = at.checked_sub(1).and_then(|p| plan.fixed[p]);
    let after = plan.fixed.get(at + 1).copied().flatten();
    let step = |place: usize, from: usize, to: usize| {
        let key = Move::between(plan.key(place - 1, from), plan.key(place, to));
        key.map_or(0.0, Move::cost)
            + plan.dip_cost(place, from, to)
            + if plan.same_artist(from, to) {
                10.0
            } else {
                0.0
            }
    };
    let mut found: Vec<(usize, f64, usize)> = (0..plan.pool.len())
        .filter(|&t| !plan.is_fixed[t])
        .map(|t| {
            let mut broken = problems(&plan, at, before, t).len();
            let mut cost = plan.place_cost(at, t);
            if let Some(p) = before {
                cost += step(at, p, t);
            }
            if let Some(n) = after {
                broken += problems(&plan, at + 1, Some(t), n).len();
                cost += step(at + 1, t, n);
            }
            (broken, cost, t)
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
    found.truncate(count);
    Ok(found
        .into_iter()
        .map(|(_, _, t)| Alternative {
            slot: slot(&plan, at, before, t),
            next: after.map_or_else(String::new, |n| reason(&plan, at + 1, t, n)),
            next_problem: after.map_or_else(String::new, |n| {
                problems(&plan, at + 1, Some(t), n).join("; ")
            }),
        })
        .collect())
}

/// Most points of a curve made from tracks: more cannot be told apart, or moved, on the page.
const POINTS: usize = 20;

/// The flow of a set as it is: curves with few points that stay within 1 BPM and 1 energy of the tracks
/// and fall where the tracks fall, as far as the points last.
pub fn follow(set: &[Slot]) -> Wish {
    let curve = |of: fn(&Slot) -> f64, min: f64, max: f64| {
        let (Some(first), Some(last)) = (set.first(), set.last()) else {
            return Vec::new();
        };
        let point = |at: f64, s: &Slot| Point {
            at,
            value: of(s).clamp(min, max),
        };
        let mut all = vec![point(0.0, first)];
        all.extend(set.iter().map(|s| point(s.at, s)));
        all.push(point(1.0, last));
        thin(all)
    };
    Wish {
        bpm: curve(|s| s.bpm, 20.0, 400.0),
        energy: curve(|s| f64::from(s.energy), 1.0, 10.0),
    }
}

/// Leaves out the points that say least.
fn thin(all: Vec<Point>) -> Vec<Point> {
    // Indices of the points that stay.
    let mut stay: Vec<usize> = (0..all.len()).collect();
    // What is lost without the point at `i`: whether a fall is hidden, and the largest distance.
    let loss = |stay: &[usize], i: usize| -> (bool, f64) {
        let (a, b) = (stay[i - 1], stay[i + 1]);
        let slope = (all[b].value - all[a].value) / (all[b].at - all[a].at);
        let most = (a + 1..b)
            .map(|k| (all[a].value + slope * (all[k].at - all[a].at) - all[k].value).abs())
            .fold(0.0, f64::max);
        let hides = slope >= 0.0 && all[a..=b].windows(2).any(|w| w[1].value < w[0].value);
        (hides, most)
    };
    while stay.len() > 2 {
        let cheapest = (1..stay.len() - 1)
            .map(|i| (loss(&stay, i), i))
            .min_by(|(a, _), (b, _)| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        match cheapest {
            Some(((hides, most), i)) if stay.len() > POINTS || (!hides && most <= 1.0) => {
                stay.remove(i);
            }
            _ => break,
        }
    }
    stay.into_iter().map(|i| all[i]).collect()
}
