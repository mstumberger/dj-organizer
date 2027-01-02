//! Beam search over the places of a set.
//!
//! Picked tracks must be in the set, at a place the search chooses. A state is dropped as soon as those that
//! are missing cannot all come any more (`Guide`), and states are compared only with those that have as many
//! of them in: a cheap one that puts them off would otherwise push out all that have one early.

use std::{cell::OnceCell, collections::HashMap};

use crate::{
    BuildError, EPS, Move, Options, Slot, Track,
    guide::{Guide, Stage, bit, clear, set},
    judge::describe,
    jump_limit,
    plan::{Plan, key_index, plan, rise},
};

const BEAM: [usize; 2] = [400, 4000];
/// States kept for each number of picked tracks that are in, however many numbers there are.
const SHARE: usize = 25;
/// Kept of the states that can go on in the same ways.
const ALIKE: usize = 2;

#[derive(Clone)]
struct State {
    path: Vec<usize>,
    used: Vec<u64>,
    jumps: usize,
    cost: f64,
    /// Picked tracks that are not in yet, as indices of `Plan::around`.
    missing: Vec<usize>,
}

pub fn build(tracks: &[Track], opts: &Options) -> Result<Vec<Slot>, BuildError> {
    build_until(tracks, opts, &|| false)
}

/// Gives up with `Stopped` soon after `stop` says so.
pub fn build_until(
    tracks: &[Track],
    opts: &Options,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Slot>, BuildError> {
    find(&plan(tracks, opts)?, stop)
}

/// As `build_until`, but a steady rise without both ends goes evenly through the tempos of the pool. Where
/// that is not possible it is any rise.
pub fn build_even(
    tracks: &[Track],
    opts: &Options,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Slot>, BuildError> {
    let mut plan = plan(tracks, opts)?;
    if plan.ramp.is_none()
        && let Some((a, b)) = rise(tracks, opts)
    {
        plan.aim(a, b);
        match find(&plan, stop) {
            Err(BuildError::Stopped) => return Err(BuildError::Stopped),
            Err(_) => plan.line = None,
            found => return found,
        }
    }
    find(&plan, stop)
}

fn find(plan: &Plan, stop: &dyn Fn() -> bool) -> Result<Vec<Slot>, BuildError> {
    let picked = !plan.around.is_empty();
    // Worked out when needed: with a large library this is a good part of the time.
    let guides: [OnceCell<Guide>; 2] = Default::default();
    let drawn =
        plan.wish_bpm.is_some() || plan.wish_energy.is_some() || plan.line.is_some() || picked;
    let beam = if drawn {
        // Long sets are searched narrower, so that the answer still comes while the user waits.
        let width = (BEAM[0] * 40 / plan.n).clamp(100, BEAM[0]);
        [width, 10 * width]
    } else {
        BEAM
    };
    let mut failure = None;
    // Looking only at tracks from which the end can be reached finds more, but not the same sets as a
    // steady rise has always given, so there it comes second.
    for guided in if drawn { &[true][..] } else { &[false, true] } {
        // Keeping artists apart is a hard rule first, and only a penalty if no such path is found.
        // A step down the wheel is used only when there is no path without one.
        for (apart, down) in [(true, false), (true, true), (false, false), (false, true)] {
            if picked && stop() {
                return Err(BuildError::Stopped);
            }
            let guide = guides[usize::from(down)].get_or_init(|| Guide::new(plan, down));
            if !guide.opens(plan) {
                continue;
            }
            for width in beam {
                match search(plan, width, apart, down, guided.then_some(guide), stop) {
                    Ok(path) => return Ok(describe(plan, &path)),
                    Err(BuildError::Stopped) => return Err(BuildError::Stopped),
                    Err(e) => failure = Some(e),
                }
            }
        }
    }
    if picked {
        // What `possible` finds must be found here too: a way out that was offered has to work.
        return match guides[1].get() {
            Some(guide) if failure.is_some() && beam[0] != BEAM[0] => {
                search(plan, BEAM[0], false, true, Some(guide), stop)
                    .map(|p| describe(plan, &p))
                    .map_err(|e| match e {
                        BuildError::Stopped => e,
                        _ => BuildError::Around,
                    })
            }
            _ => Err(BuildError::Around),
        };
    }
    match failure {
        Some(e) => Err(e),
        // No search was worth it; this one names the place where it ends.
        None => search(plan, BEAM[0], false, true, None, stop).map(|p| describe(plan, &p)),
    }
}

/// Whether there is a set at all, found with one quick search.
pub(crate) fn possible(plan: &Plan, stop: &dyn Fn() -> bool) -> bool {
    let guide = Guide::new(plan, true);
    guide.opens(plan) && search(plan, BEAM[0], false, true, Some(&guide), stop).is_ok()
}

/// The error of the quick search, when it has one.
pub(crate) fn dead_end(plan: &Plan, stop: &dyn Fn() -> bool) -> Option<BuildError> {
    let guide = Guide::new(plan, true);
    search(plan, BEAM[0], false, true, Some(&guide), stop).err()
}

/// The picked tracks that are not in a set with as many of them as one quick search can get in.
pub(crate) fn left_over(plan: &Plan, stop: &dyn Fn() -> bool) -> Option<Vec<usize>> {
    let guide = Guide::plain(plan, true);
    let path = search(plan, BEAM[0], false, true, Some(&guide), stop).ok()?;
    let out = plan.around.iter().copied().filter(|t| !path.contains(t));
    Some(out.collect())
}

/// Cost, state, track, and whether the step is an energy jump.
type Candidate = (f64, usize, usize, bool);

/// Keeps the `width` cheapest; ties go to the earlier state and track, so the result is stable.
fn prune(next: &mut Vec<Candidate>, width: usize) {
    let order =
        |a: &Candidate, b: &Candidate| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2));
    if next.len() > width {
        next.select_nth_unstable_by(width, order);
        next.truncate(width);
    }
    next.sort_by(order);
}

/// The candidates that would have the same number of picked tracks in.
#[derive(Clone)]
struct Group {
    next: Vec<Candidate>,
    /// The dearest of a full beam: nothing above it can stay.
    worst: f64,
}

impl Group {
    fn push(&mut self, candidate: Candidate, width: usize, left: &[u128]) {
        self.next.push(candidate);
        // A large library must not pile up millions of candidates.
        if self.next.len() >= 8 * width {
            self.prune(width, left);
            if let Some(last) = self.next.get(width - 1) {
                self.worst = last.0;
            }
        }
    }

    /// `left`: the picked tracks each state still needs. States that end with the same track and need the
    /// same ones have nearly the same ways to go on, so with picked tracks only the best few of them stay
    /// when there are too many.
    fn prune(&mut self, width: usize, left: &[u128]) {
        if self.next.len() <= width || left.iter().all(|&l| l == 0) {
            return prune(&mut self.next, width);
        }
        let all = self.next.len();
        prune(&mut self.next, all);
        let mut seen: HashMap<(usize, u128), usize> = HashMap::new();
        self.next.retain(|&(_, s, track, _)| {
            let count = seen.entry((track, left[s])).or_default();
            *count += 1;
            *count <= ALIKE
        });
        self.next.truncate(width);
    }
}

fn search(
    plan: &Plan,
    width: usize,
    apart: bool,
    down: bool,
    guide: Option<&Guide>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<usize>, BuildError> {
    let limit = jump_limit(plan.n);
    let mut beam = vec![State {
        path: Vec::new(),
        used: vec![0; plan.pool.len().div_ceil(64)],
        jumps: 0,
        cost: 0.0,
        missing: (0..plan.around.len()).collect(),
    }];
    for position in 0..plan.n {
        let mut reach = guide.map(|g| g.at(position));
        if let Some(reach) = &mut reach {
            // These are looked at one by one.
            plan.around.iter().for_each(|&t| clear(reach, t));
        }
        let stage = Stage::new(plan, position, &plan.by_bpm, reach.as_ref());
        let mut place = vec![0.0; plan.pool.len()];
        for &(_, track) in stage.keys.iter().flatten() {
            place[track] = plan.place_cost(position, track);
        }
        for &track in &plan.around {
            place[track] = plan.place_cost(position, track);
        }
        let enter = plan.fixed[position].is_none();
        // Those that have to come need a place each.
        let room = match guide {
            Some(g) if g.strict() => plan.free(position + 1),
            _ => usize::MAX,
        };
        // Groups go by the number that is missing, fewest first.
        let missing = |s: &State| s.missing.len();
        let most = beam.iter().map(missing).max().unwrap_or(0);
        let fewest = beam.iter().map(missing).min().unwrap_or(0);
        let fewest = fewest.saturating_sub(usize::from(enter));
        let count = most - fewest + 1;
        let share = if count > 1 {
            (width / count).max(SHARE)
        } else {
            width
        };
        let empty = Group {
            next: Vec::new(),
            worst: f64::INFINITY,
        };
        let mut groups = vec![empty; count];
        let left_of: Vec<u128> = beam
            .iter()
            .map(|s| s.missing.iter().fold(0, |all, i| all | 1 << i))
            .collect();
        for (s, state) in beam.iter().enumerate() {
            if s % 64 == 0 && stop() {
                return Err(BuildError::Stopped);
            }
            let previous = state.path.last().map(|&p| (p, plan.bpm(position - 1, p)));
            let window = plan.window(position, previous.map(|p| p.1));
            let unchanged = guide.map(|g| g.left(state.missing.clone()));
            // `pick`: which of the missing ones the track is.
            let mut take = |bpm: f64, track: usize, m: Option<Move>, pick: Option<usize>| {
                let mut cost = place[track] + plan.rise_cost(previous.map(|p| p.1), bpm);
                if let (Some(m), Some((p, _))) = (m, previous) {
                    cost += m.cost();
                    cost += plan.dip_cost(position, p, track);
                    if plan.same_artist(p, track) {
                        if apart {
                            return;
                        }
                        cost += 100.0;
                    }
                }
                let total = state.cost + cost;
                let left = state.missing.len() - usize::from(pick.is_some());
                if left > room {
                    return;
                }
                let group = &mut groups[left - fewest];
                if total > group.worst || bit(&state.used, track) {
                    return;
                }
                // Without picked tracks the stage has only what may stand here.
                if let Some(guide) = guide
                    && !plan.around.is_empty()
                {
                    let jumps = state.jumps + usize::from(m.is_some_and(Move::jump));
                    let rest = pick.map(|pick| {
                        let others = state.missing.iter().copied().filter(|&i| i != pick);
                        guide.left(others.collect())
                    });
                    let rest = rest.as_ref().or(unchanged.as_ref());
                    if !rest.is_some_and(|l| guide.allows(plan, position, track, jumps, l)) {
                        return;
                    }
                }
                group.push(
                    (total, s, track, m.is_some_and(Move::jump)),
                    share,
                    &left_of,
                );
            };
            let from = previous.map(|(p, _)| plan.key(position - 1, p));
            let allowed = |m: Move| !(m == Move::Down && !down || m.jump() && state.jumps >= limit);
            if enter {
                for &i in &state.missing {
                    let track = plan.around[i];
                    let bpm = plan.pool[track].bpm;
                    if bpm < window.0 - EPS || bpm > window.1 + EPS {
                        continue;
                    }
                    let Some(from) = from else {
                        take(bpm, track, None, Some(i));
                        continue;
                    };
                    let m = Move::between(from, plan.key(position, track));
                    if let Some(m) = m.filter(|&m| allowed(m)) {
                        take(bpm, track, Some(m), Some(i));
                    }
                }
            }
            let Some(from) = from else {
                for key in 0..24 {
                    for (bpm, track) in stage.between(key, window) {
                        take(bpm, track, None, None);
                    }
                }
                continue;
            };
            for m in Move::ALL.into_iter().filter(|&m| allowed(m)) {
                for (bpm, track) in stage.between(key_index(m.target(from)), window) {
                    take(bpm, track, Some(m), None);
                }
            }
        }
        if groups.iter().all(|g| g.next.is_empty()) {
            return Err(missing_at(plan, position, &beam[0]));
        }
        let mut next = Vec::new();
        for mut g in groups {
            g.prune(share, &left_of);
            next.append(&mut g.next);
        }
        beam = next
            .into_iter()
            .map(|(cost, s, track, jump)| {
                let mut state = beam[s].clone();
                state.path.push(track);
                set(&mut state.used, track);
                state.jumps += usize::from(jump);
                state.cost = cost;
                state.missing.retain(|&i| plan.around[i] != track);
                state
            })
            .collect();
    }
    // The fewest missing, then the cheapest.
    Ok(beam.swap_remove(0).path)
}

fn missing_at(plan: &Plan, position: usize, best: &State) -> BuildError {
    let previous = best
        .path
        .last()
        .map(|&p| (plan.key(position - 1, p), plan.bpm(position - 1, p)));
    let (bpm_min, bpm_max) = plan.window(position, previous.map(|p| p.1));
    BuildError::NoPath {
        position: position + 1,
        after: previous,
        need_keys: previous.map_or_else(Vec::new, |(k, _)| Move::targets(k).to_vec()),
        bpm_min,
        bpm_max,
    }
}
