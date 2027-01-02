//! How many tracks it takes at least to lead round the wheel through the keys of all picked tracks. Most sets
//! that cannot be are ruled out by this, long before a search would find out.

use std::collections::HashMap;

use dj_organizer_core::{CamelotKey, Mode};

use crate::{
    Move, jump_limit,
    plan::{Plan, key_index},
};

/// Of picked tracks that may come in any order, so many keys are looked at. The time doubles with each.
const KEYS: u32 = 12;
/// A set that may hold more energy jumps than this is never short of them.
const JUMPS: usize = 5;

/// Steps by the energy jumps that are left and the key they start from.
type Steps = Vec<[u32; 24]>;

/// The picked tracks that are missing: the group they start with, and its keys.
type Rest = (usize, u32);

/// Picked tracks that may come in any order among themselves.
struct Group {
    /// Indices of `Plan::around`.
    first: usize,
    last: usize,
    /// One bit for each key that is looked at.
    keys: u32,
}

pub(crate) struct Keys {
    groups: Vec<Group>,
    /// The key of each picked track.
    own: Vec<usize>,
    /// Energy jumps that count, if they do.
    limit: Option<usize>,
    steps: HashMap<Rest, Steps>,
}

/// How many energy jumps a set may hold, if that can get in the way.
pub(crate) fn jumps_that_count(n: usize) -> Option<usize> {
    Some(jump_limit(n)).filter(|&l| l <= JUMPS)
}

fn all_keys() -> impl Iterator<Item = CamelotKey> {
    let of = |mode| (1..=12).filter_map(move |n| CamelotKey::new(n, mode));
    [Mode::Minor, Mode::Major].into_iter().flat_map(of)
}

/// The steps from one key to another with at most so many jumps, by jumps, from and to. At least one: the
/// same key still takes a track.
pub(crate) fn distances(limit: Option<usize>, down: bool) -> Vec<[[u32; 24]; 24]> {
    let mut all = vec![[[u32::MAX; 24]; 24]; limit.unwrap_or(0) + 1];
    loop {
        let mut changed = false;
        for jumps in 0..all.len() {
            for from in all_keys() {
                for m in Move::ALL.into_iter().filter(|&m| down || m != Move::Down) {
                    let costs = usize::from(m.jump() && limit.is_some());
                    let Some(left) = jumps.checked_sub(costs) else {
                        continue;
                    };
                    let next = key_index(m.target(from));
                    let on = all[left][next];
                    for (to, steps) in all[jumps][key_index(from)].iter_mut().enumerate() {
                        let way = if to == next {
                            1
                        } else {
                            on[to].saturating_add(1)
                        };
                        changed |= way < *steps;
                        *steps = way.min(*steps);
                    }
                }
            }
        }
        if !changed {
            return all;
        }
    }
}

fn bits(mask: u32) -> impl Iterator<Item = usize> {
    (0..24).filter(move |k| mask >> k & 1 == 1)
}

impl Keys {
    /// For tracks that come from slow to fast. None where the key of a track depends on its place.
    pub fn new(plan: &Plan, down: bool) -> Option<Self> {
        if plan.ramp.is_some() && !plan.opts.master_tempo {
            return None;
        }
        let track = |i: usize| plan.pool[plan.around[i]];
        let own: Vec<usize> = (0..plan.around.len())
            .map(|i| key_index(track(i).key))
            .collect();
        let mut groups: Vec<Group> = Vec::new();
        for (i, &key) in own.iter().enumerate() {
            match groups.last_mut() {
                Some(g) if track(g.first).bpm == track(i).bpm => {
                    g.last = i;
                    if g.keys.count_ones() < KEYS {
                        g.keys |= 1 << key;
                    }
                }
                _ => groups.push(Group {
                    first: i,
                    last: i,
                    keys: 1 << key,
                }),
            }
        }
        let limit = jumps_that_count(plan.n);
        let way = distances(limit, down);
        let none: Steps = vec![[0; 24]; way.len()];
        let mut steps = HashMap::from([((groups.len(), 0), none)]);
        for (g, group) in groups.iter().enumerate().rev() {
            // From the smallest set of keys up, so that what is left after one of them is known.
            for mask in (1..=group.keys).filter(|m| m & !group.keys == 0) {
                let mut best: Steps = vec![[u32::MAX; 24]; way.len()];
                for to in bits(mask) {
                    let after = &steps[&rest(&groups, g, mask & !(1 << to))];
                    for (left, best) in best.iter_mut().enumerate() {
                        for used in 0..=left {
                            let on = after[left - used][to];
                            for (from, best) in best.iter_mut().enumerate() {
                                *best = (*best).min(way[used][from][to].saturating_add(on));
                            }
                        }
                    }
                }
                steps.insert((g, mask), best);
            }
        }
        Some(Self {
            groups,
            own,
            limit,
            steps,
        })
    }

    /// Which entry says what these missing ones take, and how many of them it does not count.
    pub fn rest(&self, missing: &[usize]) -> (Rest, usize) {
        let Some(&first) = missing.first() else {
            return ((self.groups.len(), 0), 0);
        };
        let g = self.groups.partition_point(|g| g.last < first);
        let group = &self.groups[g];
        let here = missing.iter().take_while(|&&i| i <= group.last);
        let keys = here.fold(0, |all, &i| all | 1 << self.own[i]) & group.keys;
        let later = self.groups[g + 1..].iter().map(|g| g.keys.count_ones());
        let counted = keys.count_ones() + later.sum::<u32>();
        // Fewer than that are missing when a slower one was left behind, and `Way::Chain` refuses that.
        let more = missing.len().saturating_sub(counted as usize);
        (rest(&self.groups, g, keys), more)
    }

    /// Whether `places` are enough from this key on, with so many energy jumps made.
    pub fn enough(&self, rest: (Rest, usize), key: usize, jumps: usize, places: usize) -> bool {
        let left = self.limit.map_or(0, |l| l.saturating_sub(jumps));
        self.steps[&rest.0][left][key] as usize <= places.saturating_sub(rest.1) && rest.1 <= places
    }
}

/// With no key left in a group the next one follows.
fn rest(groups: &[Group], g: usize, keys: u32) -> Rest {
    match groups.get(g + 1) {
        _ if keys != 0 => (g, keys),
        Some(next) => (g + 1, next.keys),
        None => (groups.len(), 0),
    }
}
