//! Up to which place each picked track must have come, when they may come in any order: the others that are
//! missing still have to be reached by key and by tempo, with the energy jumps that are left.

use crate::{
    EPS,
    guide::{Bits, bit},
    keys::{distances, jumps_that_count},
    plan::{Plan, key_index},
};

/// The time doubles with each picked track, so of more than these only a part is looked at.
pub(crate) const MOST: usize = 12;

pub(crate) struct Routes {
    /// Steps round the wheel by the energy jumps they may take, from and to.
    keys: Vec<[[u32; 24]; 24]>,
    /// The picked tracks that are looked at, as indices of `Plan::around`.
    looked: Vec<usize>,
    /// Their keys and the logarithms of their BPM.
    picks: Vec<(usize, f64)>,
    /// How far the BPM may go up or down in one step, as logarithms. None with a ramp: it sets the BPM.
    step: Option<(f64, f64)>,
    /// The places where the BPM may fall.
    falls: Vec<usize>,
    /// By the ones missing after it (a bit each), the picked track and the jumps left: its last possible
    /// place, from 1. 0 when there is none.
    latest: Vec<usize>,
}

impl Routes {
    /// `done`: from which tracks of each place the end can be reached.
    pub fn new(plan: &Plan, done: &[Bits], down: bool) -> Option<Self> {
        if plan.ramp.is_some() && !plan.opts.master_tempo {
            return None;
        }
        let all = plan.around.len();
        let count = all.min(MOST);
        let looked: Vec<usize> = (0..count).map(|i| i * all / count).collect();
        let part = plan.opts.max_step / 100.0;
        let track = |&i: &usize| plan.pool[plan.around[i]];
        let pick = |i| (key_index(track(i).key), track(i).bpm.ln());
        let mut routes = Self {
            keys: distances(jumps_that_count(plan.n), down),
            picks: looked.iter().map(pick).collect(),
            looked,
            step: plan
                .ramp
                .is_none()
                .then(|| (part.ln_1p(), -(-part).ln_1p())),
            falls: (0..plan.n).filter(|&p| plan.falls(p)).collect(),
            latest: Vec::new(),
        };
        let ways = routes.keys.len();
        routes.latest = vec![0; (count * ways) << count];
        for missing in 0..1 << count {
            for i in 0..count {
                let track = plan.around[routes.looked[i]];
                if missing >> i & 1 == 1 {
                    continue;
                }
                let (key, bpm) = routes.picks[i];
                let mut last = plan.n;
                // With fewer jumps left it cannot be later.
                for left in (0..ways).rev() {
                    let stands = |p: &usize| {
                        plan.fixed[*p].is_none()
                            && bit(&done[*p], track)
                            && routes.leads(*p, key, bpm, missing, left)
                    };
                    last = (0..last).rev().find(stands).map_or(0, |p| p + 1);
                    let entry = routes.entry(missing, i, left);
                    routes.latest[entry] = last;
                }
            }
        }
        Some(routes)
    }

    /// The picked tracks that are missing, a bit for each that is looked at.
    pub fn bits(&self, missing: &[usize]) -> usize {
        let there = |(bit, i): (usize, &usize)| usize::from(missing.contains(i)) << bit;
        self.looked.iter().enumerate().map(there).sum()
    }

    fn entry(&self, missing: usize, i: usize, left: usize) -> usize {
        (missing * self.picks.len() + i) * self.keys.len() + left
    }

    /// `leads` for a track with so many energy jumps made.
    pub fn after(
        &self,
        position: usize,
        key: usize,
        bpm: f64,
        missing: usize,
        jumps: usize,
    ) -> bool {
        // One entry: jumps do not count.
        let left = (self.keys.len() - 1).saturating_sub(jumps);
        self.leads(position, key, bpm, missing, left)
    }

    /// Whether the missing ones can all still come after a track of this key and BPM at `position`, with at
    /// most `left` more energy jumps.
    fn leads(&self, position: usize, key: usize, bpm: f64, missing: usize, left: usize) -> bool {
        missing == 0
            || (0..self.picks.len())
                .filter(|i| missing >> i & 1 == 1)
                .any(|i| {
                    let by_tempo = self.by_tempo(position, bpm, i);
                    (0..=left).any(|used| {
                        let latest = self.latest[self.entry(missing & !(1 << i), i, left - used)];
                        let by_key = self.keys[used][key][self.picks[i].0] as usize;
                        position.saturating_add(by_key) < latest && by_tempo < latest
                    })
                })
    }

    /// The first place after `position` at which the BPM can have gone from there to that of pick `i`.
    fn by_tempo(&self, position: usize, bpm: f64, i: usize) -> usize {
        let wanted = self.picks[i].1;
        let Some((up, down)) = self.step else {
            return position + 1;
        };
        let steps = |way: f64, step: f64| (way / step - 1e-6).ceil().max(1.0) as usize;
        if wanted >= bpm - EPS {
            position.saturating_add(steps(wanted - bpm, up))
        } else {
            let before = self.falls.partition_point(|&p| p <= position);
            let fall = before.saturating_add(steps(bpm - wanted, down) - 1);
            self.falls.get(fall).copied().unwrap_or(usize::MAX)
        }
    }
}
