//! Looks at sets as they are: the reason of each step, what is wrong with it, what else would fit.

use crate::{
    BuildError, EPS, Length, Move, Options, Slot, Track,
    plan::{MAX_PITCH, Plan, plan, played},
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

/// The best tracks for one place (from 1) with all others staying. Those that keep every rule come first.
pub fn alternatives(
    tracks: &[Track],
    opts: &Options,
    ids: &[i64],
    position: usize,
    count: usize,
) -> Result<Vec<Alternative>, BuildError> {
    let opts = as_given(opts, ids);
    let plan = plan(tracks, &opts)?;
    let path: Vec<usize> = plan.fixed.iter().flatten().copied().collect();
    let Some(at) = position.checked_sub(1).filter(|p| *p < path.len()) else {
        return Err(BuildError::Invalid(format!(
            "position {position} is outside the set of {}",
            path.len()
        )));
    };
    let before = at.checked_sub(1).map(|p| path[p]);
    let after = path.get(at + 1).copied();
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
