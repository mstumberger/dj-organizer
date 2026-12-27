//! A set that rises in BPM and energy while every transition stays in key. Pure logic, no I/O.

use std::collections::BTreeMap;

use dj_organizer_core::CamelotKey;

/// How far a track may be pitched to meet the tempo ramp.
const MAX_PITCH: f64 = 0.06;
const BEAM: [usize; 2] = [400, 4000];
const EPS: f64 = 1e-9;

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub artist: String,
    pub bpm: f64,
    pub key: CamelotKey,
    /// Any scale: only the order within the pool counts.
    pub energy: f64,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Tracks(usize),
    Minutes(f64),
}

#[derive(Debug, Clone)]
pub struct Options {
    pub length: Length,
    pub start_bpm: Option<f64>,
    pub end_bpm: Option<f64>,
    /// Largest BPM rise from one track to the next, in percent.
    pub max_step: f64,
    pub first: Option<i64>,
    pub last: Option<i64>,
    /// Position (from 1) to track id.
    pub locks: BTreeMap<usize, i64>,
    pub master_tempo: bool,
    pub seed: u64,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            length: Length::Tracks(10),
            start_bpm: None,
            end_bpm: None,
            max_step: 3.0,
            first: None,
            last: None,
            locks: BTreeMap::new(),
            master_tempo: true,
            seed: 0,
        }
    }
}

/// The allowed key moves, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Same,
    Switch,
    Up2,
    Semitone,
    Down,
}

impl Move {
    pub fn between(from: CamelotKey, to: CamelotKey) -> Option<Self> {
        if from == to {
            Some(Self::Same)
        } else if from.relative() == to {
            Some(Self::Switch)
        } else if from.step(1) == to {
            Some(Self::Up)
        } else if from.step(2) == to {
            Some(Self::Up2)
        } else if from.step(7) == to {
            Some(Self::Semitone)
        } else if from.step(-1) == to {
            Some(Self::Down)
        } else {
            None
        }
    }

    pub fn targets(from: CamelotKey) -> [CamelotKey; 6] {
        [
            from.step(1),
            from,
            from.relative(),
            from.step(2),
            from.step(7),
            from.step(-1),
        ]
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "+1",
            Self::Same => "same key",
            Self::Switch => "A/B switch",
            Self::Up2 => "+2 energy jump",
            Self::Semitone => "+7, a semitone up",
            Self::Down => "-1, no set without it",
        }
    }

    fn cost(self) -> f64 {
        match self {
            Self::Up => 0.0,
            Self::Same => 0.3,
            Self::Switch => 0.6,
            Self::Up2 => 1.0,
            Self::Semitone => 1.2,
            Self::Down => 6.0,
        }
    }

    fn jump(self) -> bool {
        matches!(self, Self::Up2 | Self::Semitone)
    }
}

/// Energy jumps (+2 and +7) a set of `n` tracks may hold.
pub fn jump_limit(n: usize) -> usize {
    (n.saturating_sub(1) / 5).max(1)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub id: i64,
    /// The BPM the track is played at.
    pub bpm: f64,
    /// The key heard at that BPM.
    pub key: CamelotKey,
    /// 1 to 10 within the pool.
    pub energy: u8,
    /// Why it follows the track before; empty for the first.
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BuildError {
    #[error("the set needs {need} tracks and only {have} have a BPM and a key")]
    NotEnoughTracks { need: usize, have: usize },
    #[error("{0}")]
    Invalid(String),
    #[error("{}", no_path(*position, *after, need_keys, *bpm_min, *bpm_max))]
    NoPath {
        /// The first position that could not be filled, from 1.
        position: usize,
        /// Key and BPM of the track before it.
        after: Option<(CamelotKey, f64)>,
        need_keys: Vec<CamelotKey>,
        bpm_min: f64,
        bpm_max: f64,
    },
}

fn no_path(
    position: usize,
    after: Option<(CamelotKey, f64)>,
    keys: &[CamelotKey],
    min: f64,
    max: f64,
) -> String {
    let bpm = if max.is_finite() {
        format!("{min:.1} to {max:.1} BPM")
    } else {
        format!("at least {min:.1} BPM")
    };
    match after {
        None => format!("no track can open the set: missing one at {bpm}"),
        Some((key, from)) => {
            let keys: Vec<String> = keys.iter().map(ToString::to_string).collect();
            format!(
                "no track can follow at position {position} (after {key}, {from:.1} BPM): missing one in {} at {bpm}",
                keys.join(", ")
            )
        }
    }
}

/// The semitones a track is shifted when played at `played` instead of `native` BPM without Master Tempo.
pub fn semitones(native: f64, played: f64) -> i32 {
    (12.0 * (played / native).log2()).round() as i32
}

struct Plan<'a> {
    pool: Vec<&'a Track>,
    /// Energy rank in the pool, 0 to 1.
    rank: Vec<f64>,
    n: usize,
    /// The BPM of each position when both ends are given.
    ramp: Option<Vec<f64>>,
    /// Pool index fixed at a position (from 0).
    fixed: Vec<Option<usize>>,
    opts: &'a Options,
}

#[derive(Clone)]
struct State {
    path: Vec<usize>,
    used: Vec<u64>,
    jumps: usize,
    cost: f64,
}

impl State {
    fn has(&self, i: usize) -> bool {
        self.used[i / 64] >> (i % 64) & 1 == 1
    }
}

pub fn build(tracks: &[Track], opts: &Options) -> Result<Vec<Slot>, BuildError> {
    let plan = plan(tracks, opts)?;
    let mut failure = None;
    // Keeping artists apart is a hard rule first, and only a penalty if no such path is found.
    // A step down the wheel is used only when there is no path without one.
    for (apart, down) in [(true, false), (true, true), (false, false), (false, true)] {
        for width in BEAM {
            match search(&plan, width, apart, down) {
                Ok(path) => return Ok(describe(&plan, &path)),
                Err(e) => failure = Some(e),
            }
        }
    }
    Err(failure.unwrap_or_else(|| BuildError::Invalid("no search ran".into())))
}

fn plan<'a>(tracks: &'a [Track], opts: &'a Options) -> Result<Plan<'a>, BuildError> {
    let invalid = |m: &str| Err(BuildError::Invalid(m.to_string()));
    let mut pool: Vec<&Track> = tracks
        .iter()
        .filter(|t| t.bpm.is_finite() && t.bpm > 0.0 && t.energy.is_finite())
        .collect();
    pool.sort_by_key(|t| t.id);
    pool.dedup_by_key(|t| t.id);
    let positive = |v: Option<f64>| v.is_none_or(|v| v.is_finite() && v > 0.0);
    if !(opts.max_step.is_finite() && opts.max_step >= 0.0 && opts.max_step <= 100.0)
        || !positive(opts.start_bpm)
        || !positive(opts.end_bpm)
    {
        return invalid("BPM values must be positive and the step 0 to 100 percent");
    }
    if let (Some(a), Some(b)) = (opts.start_bpm, opts.end_bpm)
        && b < a
    {
        return invalid("the end BPM is below the start BPM, and a set never falls");
    }
    let n = match opts.length {
        Length::Tracks(n) => n,
        Length::Minutes(m) => {
            if !(m.is_finite() && m > 0.0 && m <= 24.0 * 60.0) {
                return invalid("minutes must be between 0 and 1440");
            }
            let mean = pool.iter().map(|t| t.duration_s).sum::<f64>() / pool.len().max(1) as f64;
            let mean = if mean.is_finite() && mean >= 30.0 {
                mean
            } else {
                300.0
            };
            ((m * 60.0 / mean).round() as usize).max(1)
        }
    };
    if n == 0 {
        return invalid("the set needs at least one track");
    }
    if pool.len() < n {
        return Err(BuildError::NotEnoughTracks {
            need: n,
            have: pool.len(),
        });
    }
    let mut locks = opts.locks.clone();
    for (position, id) in [(1, opts.first), (n, opts.last)] {
        if let Some(id) = id
            && locks.insert(position, id).is_some_and(|other| other != id)
        {
            return invalid("two different tracks are locked to the same position");
        }
    }
    let mut fixed = vec![None; n];
    for (&position, &id) in &locks {
        let Some(slot) = position.checked_sub(1).and_then(|p| fixed.get_mut(p)) else {
            return invalid(&format!("position {position} is outside the set of {n}"));
        };
        let Some(index) = pool.iter().position(|t| t.id == id) else {
            return invalid(&format!(
                "locked track {id} is not in the pool or has no BPM and key"
            ));
        };
        *slot = Some(index);
    }
    let mut ids: Vec<i64> = locks.values().copied().collect();
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return invalid("one track is locked to two positions");
    }
    let ramp = match (opts.start_bpm, opts.end_bpm) {
        (Some(a), Some(b)) => {
            let ratio = if n > 1 {
                (b / a).powf(1.0 / (n - 1) as f64)
            } else {
                1.0
            };
            if ratio > 1.0 + opts.max_step / 100.0 + EPS {
                let need = ((b / a).ln() / (1.0 + opts.max_step / 100.0).ln()).ceil() + 1.0;
                return invalid(&format!(
                    "from {a} to {b} BPM in steps of {}% needs at least {need} tracks",
                    opts.max_step
                ));
            }
            Some((0..n).map(|i| a * ratio.powi(i as i32)).collect())
        }
        _ => None,
    };
    let mut order: Vec<usize> = (0..pool.len()).collect();
    order.sort_by(|&a, &b| pool[a].energy.total_cmp(&pool[b].energy));
    let mut rank = vec![0.0; pool.len()];
    let top = pool.len().saturating_sub(1).max(1) as f64;
    for (r, &i) in order.iter().enumerate() {
        // Equal energies share a rank.
        rank[i] = if r > 0 && pool[order[r - 1]].energy == pool[i].energy {
            rank[order[r - 1]]
        } else {
            r as f64 / top
        };
    }
    Ok(Plan {
        pool,
        rank,
        n,
        ramp,
        fixed,
        opts,
    })
}

impl Plan<'_> {
    fn bpm(&self, position: usize, track: usize) -> f64 {
        self.ramp
            .as_ref()
            .map_or(self.pool[track].bpm, |r| r[position])
    }

    fn key(&self, position: usize, track: usize) -> CamelotKey {
        let t = self.pool[track];
        if self.opts.master_tempo {
            t.key
        } else {
            t.key.transpose(semitones(t.bpm, self.bpm(position, track)))
        }
    }

    /// The BPMs a track's own tempo may have at `position`, after a track at `previous` BPM.
    fn window(&self, position: usize, previous: Option<f64>) -> (f64, f64) {
        if let Some(ramp) = &self.ramp {
            return (
                ramp[position] / (1.0 + MAX_PITCH),
                ramp[position] / (1.0 - MAX_PITCH),
            );
        }
        let mut min = previous.unwrap_or(0.0);
        let mut max = previous.map_or(f64::INFINITY, |p| p * (1.0 + self.opts.max_step / 100.0));
        if position == 0 {
            min = self.opts.start_bpm.unwrap_or(0.0);
        }
        if let Some(end) = self.opts.end_bpm {
            max = max.min(end);
            if position == 0 {
                min = min.min(end);
            }
        }
        (min, max)
    }

    /// The cost of putting `track` at `position`, or None when a hard rule forbids it.
    fn step(&self, state: &State, track: usize, apart: bool, down: bool) -> Option<(f64, bool)> {
        let position = state.path.len();
        if state.has(track) {
            return None;
        }
        match self.fixed[position] {
            Some(f) if f != track => return None,
            None if self.fixed.contains(&Some(track)) => return None,
            _ => {}
        }
        let previous = state.path.last().map(|&p| (p, self.bpm(position - 1, p)));
        let t = self.pool[track];
        let (min, max) = self.window(position, previous.map(|p| p.1));
        if t.bpm < min - EPS || t.bpm > max + EPS {
            return None;
        }
        let target = if self.n > 1 {
            position as f64 / (self.n - 1) as f64
        } else {
            0.5
        };
        let mut cost =
            2.0 * (self.rank[track] - target).abs() + jitter(self.opts.seed, t.id, position);
        cost += match &self.ramp {
            // Less pitching is better.
            Some(ramp) => 8.0 * (ramp[position] / t.bpm - 1.0).abs(),
            // Spread the rise over the set instead of using it all at once.
            None => previous.map_or(t.bpm / 100.0, |(_, bpm)| 0.15 * (t.bpm - bpm) / bpm * 100.0),
        };
        let mut jump = false;
        if let Some((p, _)) = previous {
            let m = Move::between(self.key(position - 1, p), self.key(position, track))?;
            if m == Move::Down && !down {
                return None;
            }
            jump = m.jump();
            if jump && state.jumps >= jump_limit(self.n) {
                return None;
            }
            cost += m.cost();
            // Small dips in energy are fine, big ones are not.
            cost += 6.0 * (self.rank[p] - self.rank[track] - 0.15).max(0.0);
            if !t.artist.is_empty() && t.artist.to_lowercase() == self.pool[p].artist.to_lowercase()
            {
                if apart {
                    return None;
                }
                cost += 100.0;
            }
        }
        Some((cost, jump))
    }
}

/// Splitmix64, as a tie-breaker that makes each seed pick its own set.
fn jitter(seed: u64, id: i64, position: usize) -> f64 {
    let mut x = seed
        .wrapping_add((id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        .wrapping_add((position as u64).wrapping_mul(0xBF58_476D_1CE4_E5B9));
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 11) as f64 / (1u64 << 53) as f64 * 0.25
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

fn search(plan: &Plan, width: usize, apart: bool, down: bool) -> Result<Vec<usize>, BuildError> {
    let mut beam = vec![State {
        path: Vec::new(),
        used: vec![0; plan.pool.len().div_ceil(64)],
        jumps: 0,
        cost: 0.0,
    }];
    for position in 0..plan.n {
        let mut next: Vec<Candidate> = Vec::new();
        for (s, state) in beam.iter().enumerate() {
            for track in 0..plan.pool.len() {
                if let Some((cost, jump)) = plan.step(state, track, apart, down) {
                    next.push((state.cost + cost, s, track, jump));
                    // A large library must not pile up millions of candidates.
                    if next.len() >= 8 * width {
                        prune(&mut next, width);
                    }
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

fn describe(plan: &Plan, path: &[usize]) -> Vec<Slot> {
    let energy = |i: usize| 1 + (9.0 * plan.rank[i]).round() as u8;
    let mut slots: Vec<Slot> = Vec::with_capacity(path.len());
    for (position, &i) in path.iter().enumerate() {
        let (bpm, key) = (plan.bpm(position, i), plan.key(position, i));
        let reason = slots
            .last()
            .map(|last: &Slot| {
                let label = Move::between(last.key, key).map_or("", Move::label);
                format!(
                    "{} to {key} ({label}), {:+.1} BPM, energy {} to {}",
                    last.key,
                    bpm - last.bpm,
                    last.energy,
                    energy(i)
                )
            })
            .unwrap_or_default();
        slots.push(Slot {
            id: plan.pool[i].id,
            bpm,
            key,
            energy: energy(i),
            reason,
        });
    }
    slots
}
