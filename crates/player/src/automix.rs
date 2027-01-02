//! Plays a set's transitions one after the other. A thread of its own decodes the next track while
//! two are playing; the exact timing is the engine's.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI32, Ordering::Relaxed},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    control::{Player, locked},
    engine::{HOME_SECONDS, MixPhase},
    plan::{self, Planned},
    track::Track,
};

/// Where the tracks of a mix come from.
pub trait TrackSource: Send {
    fn count(&self) -> usize;
    /// Decodes track `i`. Ends early when `stop` is set.
    fn load(&mut self, i: usize, stop: &AtomicBool) -> Result<Arc<Track>, String>;
}

/// Asked for: this transition once more. 1 is the next one, -1 the one before, 0 nothing.
const AGAIN: i32 = 2;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MixStatus {
    pub running: bool,
    /// Waiting for a file.
    pub loading: bool,
    /// Places in the list, from 0, of the two tracks of this transition.
    pub from: usize,
    pub to: usize,
    pub total: usize,
    pub whole: bool,
    /// Beats of the overlap, 0 for a plain crossfade, and its length in seconds.
    pub beats: u32,
    pub seconds: f64,
    pub note: Option<String>,
    /// Where the two tracks are mixed, and why there.
    pub used: String,
    /// "before", "overlap" or "after".
    pub phase: &'static str,
    /// Tracks that were left out: place and reason.
    pub skipped: Vec<(usize, String)>,
}

pub(crate) struct Mixer {
    stop: Arc<AtomicBool>,
    asked: Arc<AtomicI32>,
    status: Arc<Mutex<MixStatus>>,
    thread: Option<JoinHandle<()>>,
}

impl Mixer {
    pub fn start(
        player: Arc<Player>,
        source: Box<dyn TrackSource>,
        from: usize,
        whole: bool,
        on: Option<usize>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let asked = Arc::new(AtomicI32::new(0));
        let status = Arc::new(Mutex::new(MixStatus {
            running: true,
            loading: true,
            total: source.count(),
            from,
            to: from + 1,
            whole,
            phase: "before",
            ..MixStatus::default()
        }));
        let mut run = Run {
            player,
            source,
            stop: stop.clone(),
            asked: asked.clone(),
            status: status.clone(),
            whole,
            on,
            held: Vec::new(),
        };
        let thread = thread::spawn(move || {
            let end = run.play(from);
            let mut s = locked(&run.status);
            s.running = false;
            s.loading = false;
            if let Err(why) = end {
                s.note = Some(why);
            }
        });
        Self {
            stop,
            asked,
            status,
            thread: Some(thread),
        }
    }

    pub fn running(&self) -> bool {
        locked(&self.status).running
    }
    pub fn status(&self) -> MixStatus {
        locked(&self.status).clone()
    }
    pub fn step(&self, by: i32) {
        self.asked
            .store(if by == 0 { AGAIN } else { by.signum() }, Relaxed);
    }
}

impl Drop for Mixer {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

struct Run {
    player: Arc<Player>,
    source: Box<dyn TrackSource>,
    stop: Arc<AtomicBool>,
    asked: Arc<AtomicI32>,
    status: Arc<Mutex<MixStatus>>,
    whole: bool,
    /// The deck whose track the mix starts from, instead of one of its own.
    on: Option<usize>,
    /// The decoded tracks of this transition and the next, at most three.
    held: Vec<(usize, Arc<Track>)>,
}

/// Two neighbours in the list, both readable.
type Pair = [(usize, Arc<Track>); 2];

impl Run {
    fn play(&mut self, from: usize) -> Result<(), String> {
        let mut at = from.min(self.source.count() - 2);
        let mut again = false;
        'fresh: loop {
            self.held.retain(|(i, _)| (at..at + 3).contains(i));
            locked(&self.status).loading = true;
            let Some(mut now) = self.pair(at) else {
                return if self.stop.load(Relaxed) {
                    Ok(())
                } else {
                    Err("There are no two readable tracks here.".into())
                };
            };
            let on = self.on.take().filter(|_| now[0].0 == from);
            let not_before =
                on.map_or(0.0, |d| self.player.decks()[d].seconds + HOME_SECONDS + 1.0);
            let mut planned = self.plan(&now, not_before);
            // From the start of the set, or from shortly before the transition that was asked for.
            if self.whole && on.is_none() {
                planned.transition.start = match at {
                    0 if !again => Some(0.0),
                    _ => Some(planned.lead),
                };
            }
            let [out, into] = &now;
            let mut serial = match on {
                Some(d) => self.player.send_take_over(planned.transition, d, &into.1)?,
                None => {
                    self.player
                        .send_transition(planned.transition, Some(&out.1), &into.1, None)?
                }
            };
            loop {
                self.say(&now, &planned);
                if !self.wait(|s, phase| s >= serial && phase != MixPhase::Off)? {
                    return Ok(());
                }
                let next = self.readable(now[1].0 + 1);
                if self.stop.load(Relaxed) {
                    return Ok(());
                }
                let after = next.map(|n| [now[1].clone(), n]);
                let mut coming = None;
                if let Some(pair) = after {
                    coming = Some((pair, Vec::new()));
                } else {
                    self.player.send_mix_end()?;
                }
                // Planned again whenever the user changes the style, until it has begun.
                loop {
                    let style = self.player.style();
                    if let Some((pair, sent)) = &mut coming {
                        let p = self.plan(pair, planned.free_from);
                        let after = Some(serial);
                        let s =
                            self.player
                                .send_transition(p.transition, None, &pair[1].1, after)?;
                        sent.push((p, s));
                    }
                    let until = coming.as_ref().map(|c| c.1[0].1);
                    let over = |s, phase| phase == MixPhase::Off || until.is_some_and(|u| s >= u);
                    let changed = || until.is_some() && self.player.style() != style;
                    if !self.wait(|s, phase| over(s, phase) || changed())? {
                        return Ok(());
                    }
                    let shared = self.player.shared();
                    let phase = shared.mix_phase();
                    if self.asked.load(Relaxed) != 0 || over(shared.mix_serial(), phase) {
                        break;
                    }
                }
                match (self.asked.swap(0, Relaxed), coming) {
                    (0, None) => return Ok(()),
                    (0, Some((pair, sent))) => {
                        // The one that has begun; a later one came too late.
                        let begun = self.player.shared().mix_serial();
                        let i = sent.iter().position(|(_, s)| *s == begun).unwrap_or(0);
                        let (p, s) = sent[i].clone();
                        (now, planned, serial) = (pair, p, s);
                    }
                    (AGAIN, _) => {
                        (at, again) = (now[0].0, true);
                        continue 'fresh;
                    }
                    (by, _) if by > 0 => {
                        again = false;
                        // After the last transition there is nothing to go to: play it again.
                        at = now[1].0.min(self.source.count() - 2);
                        continue 'fresh;
                    }
                    _ => {
                        again = false;
                        at = now[0].0.saturating_sub(1);
                        continue 'fresh;
                    }
                }
                self.held.retain(|(i, _)| *i >= now[0].0);
            }
        }
    }

    fn plan(&self, pair: &Pair, not_before: f64) -> Planned {
        let [a, b] = pair;
        plan::pair(
            &(&*a.1).into(),
            &(&*b.1).into(),
            not_before,
            self.whole,
            &self.player.style(),
        )
    }

    fn say(&self, pair: &Pair, planned: &Planned) {
        let mut s = locked(&self.status);
        s.loading = false;
        (s.from, s.to) = (pair[0].0, pair[1].0);
        s.beats = planned.transition.beats;
        s.seconds = planned.transition.length;
        s.note.clone_from(&planned.note);
        s.used.clone_from(&planned.used);
    }

    /// Waits for `ready`, or for the user to ask for another transition. False: stop.
    fn wait(&self, ready: impl Fn(u64, MixPhase) -> bool) -> Result<bool, String> {
        loop {
            if self.stop.load(Relaxed) {
                return Ok(false);
            }
            if !self.player.check() {
                return Err("The sound device is gone.".into());
            }
            let shared = self.player.shared();
            // The phase first: see `Engine::publish`.
            let phase = shared.mix_phase();
            let serial = shared.mix_serial();
            locked(&self.status).phase = match phase {
                MixPhase::Before | MixPhase::Off => "before",
                MixPhase::Overlap => "overlap",
                MixPhase::After => "after",
            };
            if self.asked.load(Relaxed) != 0 || ready(serial, phase) {
                return Ok(true);
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn pair(&mut self, at: usize) -> Option<Pair> {
        let first = self.readable(at)?;
        let second = self.readable(first.0 + 1)?;
        Some([first, second])
    }

    /// Track `at`, or the first one after it that can be read.
    fn readable(&mut self, at: usize) -> Option<(usize, Arc<Track>)> {
        for i in at..self.source.count() {
            if self.stop.load(Relaxed) {
                return None;
            }
            if let Some(held) = self.held.iter().find(|h| h.0 == i) {
                return Some(held.clone());
            }
            match self.source.load(i, &self.stop) {
                Ok(t) => {
                    self.held.push((i, t.clone()));
                    return Some((i, t));
                }
                Err(why) if !self.stop.load(Relaxed) => {
                    let skipped = &mut locked(&self.status).skipped;
                    if !skipped.iter().any(|s| s.0 == i) {
                        skipped.push((i, why));
                    }
                }
                Err(_) => {}
            }
        }
        None
    }
}
