//! Beam search over the places of a set.

use std::cell::OnceCell;

use crate::{
    BuildError, EPS, Move, Options, Slot, Track,
    judge::describe,
    jump_limit,
    plan::{Plan, key_index, plan, rise},
};

const BEAM: [usize; 2] = [400, 4000];

#[derive(Clone)]
struct State {
    path: Vec<usize>,
    used: Vec<u64>,
    jumps: usize,
    cost: f64,
}

pub(crate) type Bits = Vec<u64>;

fn bit(bits: &[u64], i: usize) -> bool {
    bits[i / 64] >> (i % 64) & 1 == 1
}

/// The tracks of one place, by the key they are heard in and then from slow to fast.
struct Stage {
    keys: [Vec<(f64, usize)>; 24],
}

impl Stage {
    fn new(plan: &Plan, position: usize, reach: Option<&Bits>) -> Self {
        let mut keys: [Vec<(f64, usize)>; 24] = Default::default();
        let mut add = |track: usize| {
            if reach.is_none_or(|r| bit(r, track)) {
                keys[key_index(plan.key(position, track))].push((plan.pool[track].bpm, track));
            }
        };
        match plan.fixed[position] {
            Some(track) => add(track),
            None => plan
                .by_bpm
                .iter()
                .filter(|&&t| !plan.is_fixed[t])
                .for_each(|&t| add(t)),
        }
        Self { keys }
    }

    /// The tracks of one key whose own tempo is in the window.
    fn between(&self, key: usize, (min, max): (f64, f64)) -> impl Iterator<Item = (f64, usize)> {
        let list = &self.keys[key];
        let from = list.partition_point(|t| t.0 < min - EPS);
        list[from..]
            .iter()
            .copied()
            .take_while(move |t| t.0 <= max + EPS)
    }
}

/// For each place in `from..=to`, the tracks from which `to` can be reached by allowed steps. Looks at keys
/// and BPM only, so what is not reachable here is not reachable at all.
pub(crate) fn reachable(plan: &Plan, from: usize, to: usize, down: bool) -> Vec<Bits> {
    let words = plan.pool.len().div_ceil(64);
    let mut out = vec![vec![0; words]; to - from + 1];
    let mut next: Option<Stage> = None;
    for position in (from..=to).rev() {
        let here = Stage::new(plan, position, None);
        let bits = &mut out[position - from];
        for &(_, track) in here.keys.iter().flatten() {
            let goes_on = next.as_ref().is_none_or(|next| {
                let window = plan.window(position + 1, Some(plan.bpm(position, track)));
                let key = plan.key(position, track);
                Move::ALL
                    .into_iter()
                    .filter(|m| down || *m != Move::Down)
                    .any(|m| {
                        next.between(key_index(m.target(key)), window)
                            .any(|(_, t)| t != track)
                    })
            });
            // The first place has bounds of its own.
            let (min, max) = if position == 0 || plan.ramp.is_some() {
                plan.window(position, None)
            } else {
                (0.0, f64::INFINITY)
            };
            let bpm = plan.pool[track].bpm;
            if goes_on && bpm >= min - EPS && bpm <= max + EPS {
                bits[track / 64] |= 1 << (track % 64);
            }
        }
        next = Some(Stage::new(plan, position, Some(bits)));
    }
    out
}

pub(crate) fn any(bits: &Bits) -> bool {
    bits.iter().any(|&w| w != 0)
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
    // Worked out when needed: with a large library this is a good part of the time.
    let reach: [OnceCell<Vec<Bits>>; 2] = Default::default();
    let drawn = plan.wish_bpm.is_some() || plan.wish_energy.is_some() || plan.line.is_some();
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
            let reach =
                reach[usize::from(down)].get_or_init(|| reachable(plan, 0, plan.n - 1, down));
            if !any(&reach[0]) {
                continue;
            }
            for width in beam {
                let guide = guided.then_some(reach.as_slice());
                match search(plan, width, apart, down, guide, stop) {
                    Ok(path) => return Ok(describe(plan, &path)),
                    Err(BuildError::Stopped) => return Err(BuildError::Stopped),
                    Err(e) => failure = Some(e),
                }
            }
        }
    }
    match failure {
        Some(e) => Err(e),
        // No search was worth it; this one names the place where it ends.
        None => search(plan, BEAM[0], false, true, None, stop).map(|p| describe(plan, &p)),
    }
}

/// Whether there is a set at all, found with one quick search.
pub(crate) fn possible(plan: &Plan, stop: &dyn Fn() -> bool) -> bool {
    let reach = reachable(plan, 0, plan.n - 1, true);
    any(&reach[0]) && search(plan, BEAM[0], false, true, Some(&reach), stop).is_ok()
}

/// The error of the quick search, when it has one.
pub(crate) fn dead_end(plan: &Plan, stop: &dyn Fn() -> bool) -> Option<BuildError> {
    let reach = reachable(plan, 0, plan.n - 1, true);
    search(plan, BEAM[0], false, true, Some(&reach), stop).err()
}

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

fn search(
    plan: &Plan,
    width: usize,
    apart: bool,
    down: bool,
    guide: Option<&[Bits]>,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<usize>, BuildError> {
    let limit = jump_limit(plan.n);
    let mut beam = vec![State {
        path: Vec::new(),
        used: vec![0; plan.pool.len().div_ceil(64)],
        jumps: 0,
        cost: 0.0,
    }];
    for position in 0..plan.n {
        let stage = Stage::new(plan, position, guide.map(|g| &g[position]));
        let mut place = vec![0.0; plan.pool.len()];
        for &(_, track) in stage.keys.iter().flatten() {
            place[track] = plan.place_cost(position, track);
        }
        let mut next: Vec<Candidate> = Vec::new();
        // The dearest of a full beam: nothing above it can stay.
        let mut worst = f64::INFINITY;
        for (s, state) in beam.iter().enumerate() {
            if s % 64 == 0 && stop() {
                return Err(BuildError::Stopped);
            }
            let previous = state.path.last().map(|&p| (p, plan.bpm(position - 1, p)));
            let window = plan.window(position, previous.map(|p| p.1));
            let mut take = |bpm: f64, track: usize, m: Option<Move>| {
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
                if total > worst || bit(&state.used, track) {
                    return;
                }
                next.push((total, s, track, m.is_some_and(Move::jump)));
                // A large library must not pile up millions of candidates.
                if next.len() >= 8 * width {
                    prune(&mut next, width);
                    worst = next[width - 1].0;
                }
            };
            let Some((p, _)) = previous else {
                for key in 0..24 {
                    for (bpm, track) in stage.between(key, window) {
                        take(bpm, track, None);
                    }
                }
                continue;
            };
            let from = plan.key(position - 1, p);
            for m in Move::ALL {
                if m == Move::Down && !down || m.jump() && state.jumps >= limit {
                    continue;
                }
                for (bpm, track) in stage.between(key_index(m.target(from)), window) {
                    take(bpm, track, Some(m));
                }
            }
        }
        if next.is_empty() {
            return Err(missing(plan, position, &beam[0]));
        }
        prune(&mut next, width);
        beam = next
            .into_iter()
            .map(|(cost, s, track, jump)| {
                let mut state = beam[s].clone();
                state.path.push(track);
                state.used[track / 64] |= 1 << (track % 64);
                state.jumps += usize::from(jump);
                state.cost = cost;
                state
            })
            .collect();
    }
    Ok(beam.swap_remove(0).path)
}

fn missing(plan: &Plan, position: usize, best: &State) -> BuildError {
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
