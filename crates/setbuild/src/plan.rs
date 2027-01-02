//! The request, checked and worked out for every place of the set.

use std::collections::{BTreeMap, HashMap, HashSet};

use dj_organizer_core::{CamelotKey, Mode};

use crate::{BuildError, EPS, Length, Options, Point, Track, semitones};

/// How far a track may be pitched to meet the tempo ramp.
pub(crate) const MAX_PITCH: f64 = 0.06;
/// How far from the picked tracks a rise around them starts and ends.
const AROUND: f64 = 1.04;
/// More picked tracks than this are a playlist to sort, not a set to build.
pub const MOST_PICKED: usize = 100;
/// Where a track has no usable length.
const USUAL_LENGTH: f64 = 300.0;

pub(crate) struct Plan<'a> {
    pub pool: Vec<&'a Track>,
    /// Energy rank in the pool, 0 to 1.
    pub rank: Vec<f64>,
    pub n: usize,
    /// The BPM of each position when both ends of a steady rise are given.
    pub ramp: Option<Vec<f64>>,
    /// Pool index fixed at a position (from 0).
    pub fixed: Vec<Option<usize>>,
    pub is_fixed: Vec<bool>,
    /// Picked tracks without a place, from slow to fast.
    pub around: Vec<usize>,
    pub opts: &'a Options,
    /// The middle of each position, 0 to 1.
    pub at: Vec<f64>,
    pub wish_bpm: Option<Vec<f64>>,
    /// The BPM a steady rise aims at in each place, where its ends are not both given.
    pub line: Option<Vec<f64>>,
    pub wish_energy: Option<Vec<f64>>,
    /// Energy rank to aim at.
    pub target: Vec<f64>,
    /// Pool indices from slow to fast.
    pub by_bpm: Vec<usize>,
    /// The same number for the same artist, 0 for none.
    pub artist: Vec<usize>,
    pub tired: Vec<f64>,
}

/// How long a track is played: never longer than it is.
pub fn played(track: &Track, opts: &Options) -> f64 {
    let wanted = opts.times.get(&track.id).copied().or(opts.each);
    wanted.map_or(track.duration_s, |s| s.min(track.duration_s))
}

pub(crate) fn key_index(key: CamelotKey) -> usize {
    usize::from(key.number() - 1) * 2 + usize::from(key.mode() == Mode::Major)
}

/// The key with this index.
pub(crate) fn key_at(index: usize) -> CamelotKey {
    let mode = if index.is_multiple_of(2) {
        Mode::Minor
    } else {
        Mode::Major
    };
    let first = CamelotKey::from_pitch_class(0, mode);
    first.step((index / 2) as i32 + 1 - i32::from(first.number()))
}

fn invalid<T>(text: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError::Invalid(text.into()))
}

/// The curve at `at`, level before its first and after its last point.
fn value(curve: &[Point], at: f64) -> f64 {
    let next = curve.partition_point(|p| p.at <= at);
    match (next.checked_sub(1).map(|i| curve[i]), curve.get(next)) {
        (Some(a), Some(b)) => a.value + (b.value - a.value) * (at - a.at) / (b.at - a.at),
        (Some(a), None) => a.value,
        (None, Some(b)) => b.value,
        (None, None) => 0.0,
    }
}

fn check_curve(name: &str, curve: &[Point], min: f64, max: f64) -> Result<(), BuildError> {
    let fits = curve.len() <= 100
        && curve
            .iter()
            .all(|p| (0.0..=1.0).contains(&p.at) && (min..=max).contains(&p.value))
        && curve.windows(2).all(|w| w[0].at < w[1].at);
    if fits {
        return Ok(());
    }
    invalid(format!(
        "the {name} curve needs points in order, from {min} to {max}"
    ))
}

/// The tracks a set can use, each once.
pub(crate) fn usable(tracks: &[Track]) -> Vec<&Track> {
    let mut pool: Vec<&Track> = tracks
        .iter()
        .filter(|t| t.bpm.is_finite() && t.bpm > 0.0 && t.energy.is_finite())
        .collect();
    pool.sort_by_key(|t| t.id);
    pool.dedup_by_key(|t| t.id);
    pool
}

pub(crate) fn number_of_tracks(pool: &[&Track], opts: &Options) -> Result<usize, BuildError> {
    let n = match opts.length {
        Length::Tracks(n) => n,
        Length::Minutes(m) => {
            if !(m.is_finite() && m > 0.0 && m <= 24.0 * 60.0) {
                return invalid("minutes must be between 0 and 1440");
            }
            let mean = pool.iter().map(|t| t.duration_s).sum::<f64>() / pool.len().max(1) as f64;
            let mean = opts.each.unwrap_or(if mean.is_finite() && mean >= 30.0 {
                mean
            } else {
                USUAL_LENGTH
            });
            ((m * 60.0 / mean).round() as usize).max(1)
        }
    };
    if n == 0 {
        return invalid("the set needs at least one track");
    }
    Ok(n)
}

/// Every place the user has decided, counted from 1.
pub(crate) fn locks(n: usize, opts: &Options) -> Result<BTreeMap<usize, i64>, BuildError> {
    let mut locks = opts.locks.clone();
    for (position, id) in [(1, opts.first), (n, opts.last)] {
        if let Some(id) = id
            && locks.insert(position, id).is_some_and(|other| other != id)
        {
            return invalid("two different tracks are locked to the same position");
        }
    }
    Ok(locks)
}

/// The picked tracks that have no place yet, each once.
pub(crate) fn picked(locks: &BTreeMap<usize, i64>, opts: &Options) -> Vec<i64> {
    let mut seen: HashSet<i64> = locks.values().copied().collect();
    let new = |id: &i64| seen.insert(*id);
    opts.around.iter().copied().filter(new).collect()
}

/// The first and last BPM a steady rise aims at: what was asked for, and the pool where nothing was. It
/// stays within tempos that allowed steps can go through, and rises no faster than they can. None for a
/// drawn curve.
pub fn rise(tracks: &[Track], opts: &Options) -> Option<(f64, f64)> {
    if !opts.wish.bpm.is_empty() {
        return None;
    }
    if let (Some(a), Some(b)) = (opts.start_bpm, opts.end_bpm) {
        return Some((a, b));
    }
    let pool = usable(tracks);
    let n = number_of_tracks(&pool, opts).ok()?;
    let locks = locks(n, opts).ok()?;
    let step = 1.0 + opts.max_step / 100.0;
    // A little slower than the steps allow leaves a choice of tracks.
    let most = (1.0 + 0.8 * (step - 1.0)).powi(n.min(10_000) as i32 - 1);
    if let Some(ends) = rise_around(&pool, opts, &locks, most) {
        return Some(ends);
    }
    let mut bpm: Vec<f64> = pool.iter().map(|t| t.bpm).collect();
    bpm.sort_by(f64::total_cmp);
    // The slowest and fastest few are often read at half or double tempo.
    let part = |f: f64| (bpm.len() as f64 * f) as usize;
    let usual = bpm.get(part(0.05)..=part(0.95))?;
    let stretches: Vec<&[f64]> = usual.chunk_by(|a, b| *b <= a * step + EPS).collect();
    // The first track that has its place says where the set is, as a start does.
    let placed = locks.into_values().next();
    let placed = placed.and_then(|id| pool.iter().find(|t| t.id == id).map(|t| t.bpm));
    let stretch = match (opts.start_bpm.or(placed), opts.end_bpm) {
        (Some(from), _) => stretches.iter().find(|s| s[s.len() - 1] >= from),
        (None, Some(to)) => stretches.iter().rev().find(|s| s[0] <= to),
        (None, None) => stretches.iter().rev().max_by_key(|s| s.len()),
    };
    let ends = stretch.map(|s| (s[0], s[s.len() - 1]));
    let a = match (opts.start_bpm, opts.end_bpm, ends) {
        (Some(a), ..) => a,
        (None, Some(b), None) => b,
        (None, end, Some((low, _))) => end.map_or(low, |b| b.min(low)),
        (None, None, None) => return placed.map(|p| (p, p)),
    };
    let b = opts
        .end_bpm
        .unwrap_or_else(|| ends.map_or(a, |e| e.1).max(a).min(a * most));
    Some((a, b))
}

/// The rise around picked tracks: near them, whatever else the pool has. None when nothing is picked.
fn rise_around(
    pool: &[&Track],
    opts: &Options,
    locks: &BTreeMap<usize, i64>,
    most: f64,
) -> Option<(f64, f64)> {
    let around = picked(locks, opts);
    if around.is_empty() {
        return None;
    }
    let at = |id: &i64| Some(pool[pool.binary_search_by_key(id, |t| t.id).ok()?].bpm);
    let own: Vec<f64> = around.iter().chain(locks.values()).filter_map(at).collect();
    let slow = own.iter().copied().reduce(f64::min)?;
    let fast = own.iter().copied().reduce(f64::max)?;
    // A short set has less room beside them.
    let room = (most * slow / fast).max(1.0).sqrt().min(AROUND);
    let near = |t: &&&Track| (slow / room..=fast * room).contains(&t.bpm);
    let has = pool.iter().filter(near).map(|t| t.bpm);
    let low = has.clone().fold(slow, f64::min);
    let high = has.fold(fast, f64::max);
    Some(match (opts.start_bpm, opts.end_bpm) {
        (Some(a), _) => (a, high.max(a)),
        (None, Some(b)) => (low.min(b), b),
        (None, None) => (low, high),
    })
}

pub(crate) fn plan<'a>(tracks: &'a [Track], opts: &'a Options) -> Result<Plan<'a>, BuildError> {
    plan_beside(tracks, &HashSet::new(), opts)
}

/// `outside` are tracks that are looked at but are no part of the pool: energy is ranked without them.
pub(crate) fn plan_beside<'a>(
    tracks: &'a [Track],
    outside: &HashSet<i64>,
    opts: &'a Options,
) -> Result<Plan<'a>, BuildError> {
    let pool = usable(tracks);
    let positive = |v: Option<f64>| v.is_none_or(|v| v.is_finite() && v > 0.0);
    if !(opts.max_step.is_finite() && opts.max_step >= 0.0 && opts.max_step <= 100.0)
        || !positive(opts.start_bpm)
        || !positive(opts.end_bpm)
    {
        return invalid("BPM values must be positive and the step 0 to 100 percent");
    }
    let time = |s: f64| s.is_finite() && (10.0..=86_400.0).contains(&s);
    if !opts.each.is_none_or(time) || !opts.times.values().all(|&s| time(s)) {
        return invalid("a track is played for at least 10 seconds");
    }
    check_curve("BPM", &opts.wish.bpm, 20.0, 400.0)?;
    check_curve("energy", &opts.wish.energy, 1.0, 10.0)?;
    let drawn = !opts.wish.bpm.is_empty();
    if !drawn
        && let (Some(a), Some(b)) = (opts.start_bpm, opts.end_bpm)
        && b < a
    {
        return invalid("the end BPM is below the start BPM, and a steady rise never falls");
    }
    let n = number_of_tracks(&pool, opts)?;
    if pool.len() < n {
        return Err(BuildError::NotEnoughTracks {
            need: n,
            have: pool.len(),
        });
    }
    let locks = locks(n, opts)?;
    let mut fixed = vec![None; n];
    let mut is_fixed = vec![false; pool.len()];
    for (&position, &id) in &locks {
        let Some(slot) = position.checked_sub(1).and_then(|p| fixed.get_mut(p)) else {
            return invalid(format!("position {position} is outside the set of {n}"));
        };
        let Ok(index) = pool.binary_search_by_key(&id, |t| t.id) else {
            return invalid(format!(
                "locked track {id} is not in the pool or has no BPM and key"
            ));
        };
        if is_fixed[index] {
            return invalid("one track is locked to two positions");
        }
        *slot = Some(index);
        is_fixed[index] = true;
    }
    let mut around = Vec::new();
    for id in picked(&locks, opts) {
        let Ok(index) = pool.binary_search_by_key(&id, |t| t.id) else {
            return invalid(format!(
                "picked track {id} is not in the pool or has no BPM and key"
            ));
        };
        around.push(index);
    }
    if around.len() > MOST_PICKED {
        return invalid(format!(
            "a set can be built around at most {MOST_PICKED} tracks"
        ));
    }
    around.sort_by(|&a, &b| pool[a].bpm.total_cmp(&pool[b].bpm).then(a.cmp(&b)));
    let ramp = match (opts.start_bpm, opts.end_bpm) {
        (Some(a), Some(b)) if !drawn => {
            let ratio = if n > 1 {
                (b / a).powf(1.0 / (n - 1) as f64)
            } else {
                1.0
            };
            if ratio > 1.0 + opts.max_step / 100.0 + EPS {
                let need = ((b / a).ln() / (1.0 + opts.max_step / 100.0).ln()).ceil() + 1.0;
                return invalid(format!(
                    "from {a} to {b} BPM in steps of {}% needs at least {need} tracks",
                    opts.max_step
                ));
            }
            Some((0..n).map(|i| a * ratio.powi(i as i32)).collect())
        }
        _ => None,
    };

    // Lengths of whole tracks are not known before they are chosen, so those places count the same.
    let lengths: Vec<f64> = match opts.each {
        None => vec![1.0; n],
        Some(each) => fixed
            .iter()
            .map(|f| f.map_or(each, |i: usize| played(pool[i], opts)))
            .collect(),
    };
    let total: f64 = lengths.iter().sum();
    let mut from = 0.0;
    let at: Vec<f64> = lengths
        .iter()
        .map(|length| {
            let middle = (from + length / 2.0) / total;
            from += length;
            middle
        })
        .collect();
    let along = |curve: &[Point]| -> Option<Vec<f64>> {
        (!curve.is_empty()).then(|| at.iter().map(|&a| value(curve, a)).collect())
    };
    let wish_bpm = along(&opts.wish.bpm);
    let wish_energy = along(&opts.wish.energy);
    let target = match &wish_energy {
        Some(energy) => energy.iter().map(|e| (e - 1.0) / 9.0).collect(),
        None if n > 1 => (0..n).map(|i| i as f64 / (n - 1) as f64).collect(),
        None => vec![0.5],
    };

    let mut by_bpm: Vec<usize> = (0..pool.len()).collect();
    by_bpm.sort_by(|&a, &b| pool[a].bpm.total_cmp(&pool[b].bpm));
    let mut names: HashMap<String, usize> = HashMap::from([(String::new(), 0)]);
    let artist = pool
        .iter()
        .map(|t| {
            let next = names.len();
            *names.entry(t.artist.to_lowercase()).or_insert(next)
        })
        .collect();
    let mut tired = vec![0.0; pool.len()];
    for id in &opts.tired {
        if let Ok(i) = pool.binary_search_by_key(id, |t| t.id) {
            tired[i] += 4.0;
        }
    }
    for &i in &around {
        tired[i] = 0.0;
    }
    Ok(Plan {
        rank: ranks(&pool, outside),
        pool,
        n,
        ramp,
        fixed,
        is_fixed,
        around,
        opts,
        at,
        wish_bpm,
        line: None,
        wish_energy,
        target,
        by_bpm,
        artist,
        tired,
    })
}

fn ranks(pool: &[&Track], outside: &HashSet<i64>) -> Vec<f64> {
    let mut energies: Vec<f64> = pool
        .iter()
        .filter(|t| !outside.contains(&t.id))
        .map(|t| t.energy)
        .collect();
    energies.sort_by(f64::total_cmp);
    let top = energies.len().saturating_sub(1).max(1) as f64;
    // Equal energies share a rank.
    let below = |t: &&Track| energies.partition_point(|&e| e < t.energy) as f64;
    pool.iter().map(|t| (below(t) / top).min(1.0)).collect()
}

impl Plan<'_> {
    /// Aims at an even rise from `a` to `b`, by way of the tracks that have their place.
    pub fn aim(&mut self, a: f64, b: f64) {
        let last = self.n - 1;
        let mut stops: Vec<(usize, f64)> = self
            .fixed
            .iter()
            .enumerate()
            .filter_map(|(i, f)| f.map(|t| (i, self.pool[t].bpm)))
            .collect();
        if stops.first().is_none_or(|s| s.0 > 0) {
            stops.insert(0, (0, stops.first().map_or(a, |s| a.min(s.1))));
        }
        if let Some(&(at, bpm)) = stops.last()
            && at < last
        {
            stops.push((last, b.max(bpm)));
        }
        let mut line = vec![stops[0].1];
        for s in stops.windows(2) {
            let ((from, a), (to, b)) = (s[0], s[1]);
            let part = |i: usize| (i - from) as f64 / (to - from) as f64;
            line.extend((from + 1..=to).map(|i| a + (b - a) * part(i)));
        }
        self.line = Some(line);
    }

    pub fn bpm(&self, position: usize, track: usize) -> f64 {
        self.ramp
            .as_ref()
            .map_or(self.pool[track].bpm, |r| r[position])
    }

    pub fn key(&self, position: usize, track: usize) -> CamelotKey {
        let t = self.pool[track];
        if self.opts.master_tempo {
            t.key
        } else {
            t.key.transpose(semitones(t.bpm, self.bpm(position, track)))
        }
    }

    /// 1 to 10.
    pub fn energy(&self, track: usize) -> u8 {
        1 + (9.0 * self.rank[track]).round() as u8
    }

    /// BPM goes down only where the user drew it.
    pub fn falls(&self, position: usize) -> bool {
        self.wish_bpm
            .as_ref()
            .is_some_and(|w| position > 0 && w[position] < w[position - 1] - EPS)
    }

    /// Whether the BPM of the tracks never falls, so that picked tracks can only come from slow to fast.
    pub fn rises(&self) -> bool {
        self.ramp.is_none() && !(0..self.n).any(|i| self.falls(i))
    }

    /// Places from `position` on that the user has not decided.
    pub fn free(&self, position: usize) -> usize {
        self.fixed[position..]
            .iter()
            .filter(|f| f.is_none())
            .count()
    }

    /// Pool indices of the tracks in these tempos, from slow to fast.
    pub fn between(&self, min: f64, max: f64) -> &[usize] {
        let below = |limit: f64| self.by_bpm.partition_point(|&t| self.pool[t].bpm < limit);
        let to = self.by_bpm.partition_point(|&t| self.pool[t].bpm <= max);
        &self.by_bpm[below(min)..to]
    }

    /// The BPMs a track's own tempo may have at `position`, after a track at `previous` BPM.
    pub fn window(&self, position: usize, previous: Option<f64>) -> (f64, f64) {
        if let Some(ramp) = &self.ramp {
            return (
                ramp[position] / (1.0 + MAX_PITCH),
                ramp[position] / (1.0 - MAX_PITCH),
            );
        }
        let step = self.opts.max_step / 100.0;
        let mut min = previous.unwrap_or(0.0);
        let mut max = previous.map_or(f64::INFINITY, |p| p * (1.0 + step));
        if self.wish_bpm.is_some() {
            if self.falls(position) {
                min *= 1.0 - step;
            }
            return (min, max);
        }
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

    /// What `track` costs at `position`, whatever comes before it.
    pub fn place_cost(&self, position: usize, track: usize) -> f64 {
        let t = self.pool[track];
        let weight = if self.wish_energy.is_some() { 3.0 } else { 2.0 };
        let mut cost = weight * (self.rank[track] - self.target[position]).abs()
            + jitter(self.opts.seed, t.id, position);
        if let Some(ramp) = &self.ramp {
            // Less pitching is better.
            cost += 8.0 * (ramp[position] / t.bpm - 1.0).abs();
        }
        if let Some(wish) = &self.wish_bpm {
            cost += 50.0 * (t.bpm / wish[position] - 1.0).abs();
        }
        if let Some(line) = &self.line {
            cost += 100.0 * (t.bpm / line[position] - 1.0).abs();
        }
        cost + self.tired[track]
    }

    /// Keeps a rise without an end small. It costs the same in one jump as in many steps, so it takes
    /// `line` to make it even.
    pub fn rise_cost(&self, previous: Option<f64>, bpm: f64) -> f64 {
        if self.ramp.is_some() || self.wish_bpm.is_some() || self.line.is_some() {
            return 0.0;
        }
        previous.map_or(bpm / 100.0, |p| 0.15 * (bpm - p) / p * 100.0)
    }

    /// Small dips in energy are fine, big ones are not, unless they were drawn.
    pub fn dip_cost(&self, position: usize, from: usize, to: usize) -> f64 {
        let drawn = (self.target[position - 1] - self.target[position]).max(0.0);
        6.0 * (self.rank[from] - self.rank[to] - (0.15 + drawn)).max(0.0)
    }

    pub fn same_artist(&self, a: usize, b: usize) -> bool {
        self.artist[a] != 0 && self.artist[a] == self.artist[b]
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
