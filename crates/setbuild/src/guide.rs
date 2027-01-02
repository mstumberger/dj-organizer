//! Which tracks can stand at a place so that the end of the set can still be reached.

use crate::{
    EPS, Move,
    keys::Keys,
    plan::{Plan, key_at, key_index},
    routes::{MOST, Routes},
};

/// A pool in which every picked track is looked at closely.
const SMALL: usize = 3000;

pub(crate) type Bits = Vec<u64>;

pub(crate) fn bit(bits: &[u64], i: usize) -> bool {
    bits[i / 64] >> (i % 64) & 1 == 1
}

pub(crate) fn set(bits: &mut [u64], i: usize) {
    bits[i / 64] |= 1 << (i % 64);
}

pub(crate) fn clear(bits: &mut [u64], i: usize) {
    bits[i / 64] &= !(1 << (i % 64));
}

pub(crate) fn any(bits: &[u64]) -> bool {
    bits.iter().any(|&w| w != 0)
}

/// The tracks of one place, by the key they are heard in and then from slow to fast.
pub(crate) struct Stage {
    pub keys: [Vec<(f64, usize)>; 24],
}

impl Stage {
    /// `tracks` go from slow to fast. A place the user has decided holds only its own track.
    pub fn new(plan: &Plan, position: usize, tracks: &[usize], reach: Option<&Bits>) -> Self {
        let mut keys: [Vec<(f64, usize)>; 24] = Default::default();
        let mut add = |track: usize| {
            if reach.is_none_or(|r| bit(r, track)) {
                keys[key_index(plan.key(position, track))].push((plan.pool[track].bpm, track));
            }
        };
        match plan.fixed[position] {
            Some(track) => add(track),
            None => tracks
                .iter()
                .filter(|&&t| !plan.is_fixed[t])
                .for_each(|&t| add(t)),
        }
        Self { keys }
    }

    fn only(&self, bits: &Bits) -> Self {
        let there = |t: &&(f64, usize)| bit(bits, t.1);
        Self {
            keys: std::array::from_fn(|k| self.keys[k].iter().filter(there).copied().collect()),
        }
    }

    /// The tracks of one key whose own tempo is in the window.
    pub fn between(
        &self,
        key: usize,
        (min, max): (f64, f64),
    ) -> impl Iterator<Item = (f64, usize)> {
        let list = &self.keys[key];
        let from = list.partition_point(|t| t.0 < min - EPS);
        list[from..]
            .iter()
            .copied()
            .take_while(move |t| t.0 <= max + EPS)
    }
}

/// The tracks of `here` that a track of `next` can follow. Without `next` the set ends here.
fn leads_on(plan: &Plan, position: usize, here: &Stage, next: Option<&Stage>, down: bool) -> Bits {
    let mut bits = vec![0; plan.pool.len().div_ceil(64)];
    // The first place has bounds of its own.
    let (min, max) = if position == 0 || plan.ramp.is_some() {
        plan.window(position, None)
    } else {
        (0.0, f64::INFINITY)
    };
    for (from, list) in here.keys.iter().enumerate() {
        let inside = |t: &&(f64, usize)| t.0 >= min - EPS && t.0 <= max + EPS;
        let tracks = list.iter().filter(inside).map(|t| t.1);
        let Some(next) = next else {
            tracks.for_each(|t| set(&mut bits, t));
            continue;
        };
        let window = |t| plan.window(position + 1, Some(plan.bpm(position, t)));
        let tracks: Vec<(usize, (f64, f64))> = tracks.map(|t| (t, window(t))).collect();
        for m in Move::ALL {
            if m == Move::Down && !down {
                continue;
            }
            // Both lists go from slow to fast, so one walk along them is enough.
            let mut to = &next.keys[key_index(m.target(key_at(from)))][..];
            for &(track, (min, max)) in &tracks {
                while to.first().is_some_and(|t| t.0 < min - EPS) {
                    to = &to[1..];
                }
                // Not the track itself, and no other can be there twice.
                if !bit(&bits, track) && to.iter().take(2).any(|t| t.1 != track && t.0 <= max + EPS)
                {
                    set(&mut bits, track);
                }
            }
        }
    }
    bits
}

/// For each place in `from..=to`, the tracks from which `to` can be reached by allowed steps. Looks at keys
/// and BPM only, so what is not reachable here is not reachable at all.
pub(crate) fn reachable(plan: &Plan, from: usize, to: usize, down: bool) -> Vec<Bits> {
    let mut out = vec![Bits::new(); to - from + 1];
    let mut next: Option<Stage> = None;
    for position in (from..=to).rev() {
        let here = Stage::new(plan, position, &plan.by_bpm, None);
        let bits = leads_on(plan, position, &here, next.as_ref(), down);
        next = Some(Stage::new(plan, position, &plan.by_bpm, Some(&bits)));
        out[position - from] = bits;
    }
    out
}

/// For each place, the tracks from which the end can be reached with every picked track in the set. As with
/// `reachable`, what is not in here is not possible, and what is may still fail.
pub(crate) struct Guide(Way);

enum Way {
    /// Nothing has to come.
    Plain(Vec<Bits>),
    /// The BPM never falls, so the picked tracks come from slow to fast. By how many of them are in, the
    /// track at the place included.
    Chain {
        sets: Vec<Vec<Bits>>,
        keys: Option<Keys>,
    },
    /// They may come in any order: `open` for each one that is still missing, where it is worked out, and
    /// `done` in any case.
    Each {
        done: Vec<Bits>,
        open: Vec<Vec<Bits>>,
        routes: Option<Routes>,
    },
    /// There is no way.
    Closed,
}

/// What a state still needs: the picked tracks that are missing, as indices of `Plan::around`.
pub(crate) struct Left {
    missing: Vec<usize>,
    keys: Option<((usize, u32), usize)>,
    /// The same for `Routes`.
    routes: usize,
}

impl Guide {
    pub fn new(plan: &Plan, down: bool) -> Self {
        if plan.around.is_empty() {
            return Self::plain(plan, down);
        }
        if plan.around.len() > plan.free(0) {
            return Self(Way::Closed);
        }
        if plan.rises() {
            let sets = chain(plan, down);
            return Self(Way::Chain {
                sets,
                keys: Keys::new(plan, down),
            });
        }
        let done = reachable(plan, 0, plan.n - 1, down);
        let routes = Routes::new(plan, &done, down);
        let mut guide = Self(Way::Each {
            done,
            open: Vec::new(),
            routes,
        });
        // What is quick to work out often tells already.
        if !guide.opens(plan) {
            return Self(Way::Closed);
        }
        if let Way::Each { done, open, routes } = &mut guide.0 {
            let few = routes.is_none() && plan.around.len() <= MOST;
            let all = few || plan.pool.len() <= SMALL;
            *open = before(plan, done, down, all);
        }
        guide
    }

    /// The end alone, whether the picked tracks are in or not.
    pub fn plain(plan: &Plan, down: bool) -> Self {
        Self(Way::Plain(reachable(plan, 0, plan.n - 1, down)))
    }

    /// Whether the picked tracks have to come.
    pub fn strict(&self) -> bool {
        !matches!(self.0, Way::Plain(_))
    }

    /// Whether any track can open the set.
    pub fn opens(&self, plan: &Plan) -> bool {
        let all = || 0..plan.around.len();
        let left = self.left(all().collect());
        let is_picked = |t: usize| plan.around.contains(&t);
        (0..plan.pool.len()).any(|t| !is_picked(t) && self.allows(plan, 0, t, 0, &left))
            || all().any(|i| {
                let left = self.left(all().filter(|&o| o != i).collect());
                self.allows(plan, 0, plan.around[i], 0, &left)
            })
    }

    /// Every track that may stand at `position` in some state.
    pub fn at(&self, position: usize) -> Bits {
        match &self.0 {
            Way::Plain(reach) => reach[position].clone(),
            Way::Each { done, .. } => done[position].clone(),
            Way::Closed => Bits::new(),
            Way::Chain { sets, .. } => {
                let mut all = sets[0][position].clone();
                for s in &sets[1..] {
                    all.iter_mut().zip(&s[position]).for_each(|(a, b)| *a |= b);
                }
                all
            }
        }
    }

    pub fn left(&self, missing: Vec<usize>) -> Left {
        let keys = match &self.0 {
            Way::Chain { keys, .. } => keys.as_ref().map(|k| k.rest(&missing)),
            _ => None,
        };
        let routes = match &self.0 {
            Way::Each {
                routes: Some(r), ..
            } => r.bits(&missing),
            _ => 0,
        };
        Left {
            missing,
            keys,
            routes,
        }
    }

    /// Whether `track` may stand at `position` with so many energy jumps made and this much left after it.
    pub fn allows(
        &self,
        plan: &Plan,
        position: usize,
        track: usize,
        jumps: usize,
        left: &Left,
    ) -> bool {
        let key = || key_index(plan.key(position, track));
        match &self.0 {
            Way::Plain(reach) => bit(&reach[position], track),
            Way::Chain { sets, keys } => {
                bit(&sets[sets.len() - 1 - left.missing.len()][position], track)
                    && keys.as_ref().zip(left.keys).is_none_or(|(keys, rest)| {
                        keys.enough(rest, key(), jumps, plan.n - 1 - position)
                    })
            }
            Way::Each { done, open, routes } => {
                bit(&done[position], track)
                    && (left.missing.iter()).all(|&m| {
                        open.get(m)
                            .and_then(|o| o.get(position))
                            .is_none_or(|o| bit(o, track))
                    })
                    && routes.as_ref().is_none_or(|r| {
                        r.after(
                            position,
                            key(),
                            plan.pool[track].bpm.ln(),
                            left.routes,
                            jumps,
                        )
                    })
            }
            Way::Closed => false,
        }
    }
}

/// `Way::Chain`. Picked tracks of the same BPM may come in any order.
fn chain(plan: &Plan, down: bool) -> Vec<Vec<Bits>> {
    let words = plan.pool.len().div_ceil(64);
    let count = plan.around.len();
    let bpm = |i: usize| plan.pool[plan.around[i]].bpm;
    let mut picks = vec![0; words];
    plan.around.iter().for_each(|&t| set(&mut picks, t));
    let mut sets = vec![vec![vec![0; words]; plan.n]; count + 1];
    for position in (0..plan.n).rev() {
        for j in 0..=count.min(position + 1) {
            if count - j > plan.free(position + 1) {
                continue;
            }
            // Slower than those that are in is too late, faster than the next one too early.
            let low = if j > 0 { bpm(j - 1) } else { 0.0 };
            let high = if j < count { bpm(j) } else { f64::INFINITY };
            let tracks = plan.between(low, high);
            let mut here = vec![0; words];
            for &t in tracks {
                if !bit(&picks, t) || j > 0 && plan.pool[t].bpm <= low {
                    set(&mut here, t);
                }
            }
            let next = (position + 1 < plan.n).then(|| {
                let mut to: Bits = sets[j][position + 1].clone();
                to.iter_mut().zip(&picks).for_each(|(t, p)| *t &= !p);
                if let Some(more) = sets.get(j + 1) {
                    let enter = more[position + 1].iter().zip(&picks);
                    to.iter_mut().zip(enter).for_each(|(t, (m, p))| *t |= m & p);
                }
                Stage::new(plan, position + 1, tracks, Some(&to))
            });
            let here = Stage::new(plan, position, tracks, Some(&here));
            sets[j][position] = leads_on(plan, position, &here, next.as_ref(), down);
        }
    }
    sets
}

/// For each picked track, the tracks of each place from which it still can come. Without `all` only for the
/// slowest and the fastest ones: `Routes` does not see what the pool lacks, and at the ends it lacks most.
fn before(plan: &Plan, done: &[Bits], down: bool, all: bool) -> Vec<Vec<Bits>> {
    let none = vec![0; plan.pool.len().div_ceil(64)];
    let count = plan.around.len();
    let looked = |i: usize| all || i < 2 || i + 2 >= count;
    let places = |i: usize| if looked(i) { plan.n } else { 0 };
    let mut open: Vec<Vec<Bits>> = (0..count).map(|i| vec![none.clone(); places(i)]).collect();
    let mut next = Stage::new(plan, plan.n - 1, &plan.by_bpm, None);
    for position in (0..plan.n - 1).rev() {
        let here = Stage::new(plan, position, &plan.by_bpm, None);
        for (open, &goal) in open
            .iter_mut()
            .zip(&plan.around)
            .filter(|o| !o.0.is_empty())
        {
            let mut to = open[position + 1].clone();
            if plan.fixed[position + 1].is_none() && bit(&done[position + 1], goal) {
                set(&mut to, goal);
            }
            if any(&to) {
                let mut from = leads_on(plan, position, &here, Some(&next.only(&to)), down);
                clear(&mut from, goal);
                open[position] = from;
            }
        }
        next = here;
    }
    open
}
