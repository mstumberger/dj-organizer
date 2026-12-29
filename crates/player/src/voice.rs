//! One playing position in a track, with or without key lock.
//!
//! Key lock is WSOLA: pieces of the track at their own speed, laid over each other so that they
//! follow the wanted tempo. The next piece starts where it continues the wave best, except around a
//! hit (a kick): there it starts exactly where the hit lands on its beat, and the hit is never cut
//! or doubled. Our own code, so that it never allocates in the audio callback and needs no C++.

use crate::{dsp::Kernel, track::Track};

/// Length of one overlap in seconds; a piece is twice as long.
const OVERLAP: f64 = 0.021;
/// How far a piece may be from its exact place, in seconds.
const SEARCH: f64 = 0.012;
/// Points of the coarse comparison.
const POINTS: usize = 1024;

/// The fade shape for one output rate, and room to compare in.
pub struct Stretch {
    fade: Vec<f32>,
    ahead: [f32; POINTS],
    around: [f32; POINTS],
}

impl Stretch {
    pub fn new(rate: f64) -> Self {
        let n = ((rate * OVERLAP) as usize).max(16);
        let fade = (0..n)
            .map(|i| (0.5 - 0.5 * (std::f64::consts::PI * i as f64 / n as f64).cos()) as f32)
            .collect();
        Self {
            fade,
            ahead: [0.0; POINTS],
            around: [0.0; POINTS],
        }
    }
}

#[derive(Clone, Copy)]
pub struct Voice {
    /// Where the track should be, in its frames.
    pub at: f64,
    /// Track frames per output frame at the original tempo.
    pub step: f64,
    pub lock: bool,
    old: f64,
    new: f64,
    /// Output frames into the current overlap.
    t: usize,
}

impl Voice {
    pub fn new(at: f64, step: f64, lock: bool) -> Self {
        Self {
            at,
            step,
            lock,
            old: at,
            new: at,
            t: 0,
        }
    }

    pub fn next(
        &mut self,
        track: &Track,
        kernel: &Kernel,
        stretch: &mut Stretch,
        tempo: f64,
    ) -> [f32; 2] {
        if !self.lock {
            let out = kernel.read(track, self.at);
            self.at += self.step * tempo;
            return out;
        }
        let new = kernel.read(track, self.new);
        let out = if self.old == self.new {
            new
        } else {
            let old = kernel.read(track, self.old);
            let w = stretch.fade[self.t];
            [0, 1].map(|c| old[c] + (new[c] - old[c]) * w)
        };
        self.old += self.step;
        self.new += self.step;
        self.at += self.step * tempo;
        self.t += 1;
        if self.t >= stretch.fade.len() {
            self.t = 0;
            self.old = self.new;
            self.new = self.piece(track, stretch, tempo);
        }
        out
    }

    /// Where the next piece starts.
    fn piece(&self, track: &Track, stretch: &mut Stretch, tempo: f64) -> f64 {
        let overlap = stretch.fade.len() as f64 * self.step;
        let search = SEARCH * f64::from(track.rate);
        // In the middle of its life the piece is exactly in place.
        let ideal = self.at + overlap * (tempo - 1.0);
        if (ideal - self.old).abs() < 1.0 {
            return self.old;
        }
        let from = (ideal - search).max(0.0) as u32;
        let first = track.hits.partition_point(|h| *h < from);
        for hit in track.hits[first..].iter().map(|h| f64::from(*h)) {
            if hit > ideal + 2.0 * overlap + search {
                break;
            }
            // Already heard in the piece that plays: let it ring. In the last part of its fade
            // it would be too faint to count.
            if hit <= self.old + 0.8 * overlap {
                if (ideal - self.old).abs() < search {
                    return self.old;
                }
                continue;
            }
            return hit - (hit - self.at) / tempo;
        }
        best_start(track, stretch, self.old, ideal, overlap, search)
    }
}

/// The place near `ideal` where the track looks most like it does from `old` on.
fn best_start(
    track: &Track,
    stretch: &mut Stretch,
    old: f64,
    ideal: f64,
    overlap: f64,
    search: f64,
) -> f64 {
    let frames = &track.frames;
    let mono = |i: i64| {
        let f = usize::try_from(i).ok().and_then(|i| frames.get(i));
        f.map_or(0.0, |f| f32::from(f[0]) + f32::from(f[1]))
    };
    // Coarse steps of about 0.1 ms, then the frames between them.
    let coarse = (track.rate / 11_025).max(1) as i64;
    let exact = old;
    let (old, ideal) = (old.round() as i64, ideal.round() as i64);
    // Whole frames from `old`, so that the two pieces have the same fraction.
    let place = |shift: i64| exact + (ideal + shift - old) as f64;
    let n = (overlap as i64 / coarse).min(POINTS as i64 / 2) as usize;
    let reach = (search as i64 / coarse).min(POINTS as i64 / 4) as usize;
    let block = |at: i64| (0..coarse).map(|k| mono(at + k)).sum::<f32>();
    for (i, v) in stretch.ahead[..n].iter_mut().enumerate() {
        *v = block(old + i as i64 * coarse);
    }
    let start = ideal - reach as i64 * coarse;
    for (i, v) in stretch.around[..n + 2 * reach].iter_mut().enumerate() {
        *v = block(start + i as i64 * coarse);
    }
    let score = |a: &[f32], b: &[f32]| {
        let (mut both, mut own) = (0.0f32, 1.0f32);
        for (a, b) in a.iter().zip(b) {
            both += a * b;
            own += b * b;
        }
        both / own.sqrt()
    };
    let ahead = &stretch.ahead[..n];
    let size = ahead.iter().map(|v| v * v).sum::<f32>().sqrt();
    let (mut best, mut most) = (0i64, f32::MIN);
    for i in 0..=2 * reach {
        let shift = i as i64 - reach as i64;
        // Of two equally good places the nearer one.
        let far = 0.05 * size * (shift.unsigned_abs() as f32 / reach.max(1) as f32);
        let s = score(ahead, &stretch.around[i..i + n]) - far;
        if s > most {
            (best, most) = (shift * coarse, s);
        }
    }
    if coarse == 1 {
        return place(best);
    }
    let every = 2 * coarse;
    let points = ((overlap as i64 / every) as usize).min(POINTS);
    for (i, v) in stretch.ahead[..points].iter_mut().enumerate() {
        *v = mono(old + i as i64 * every);
    }
    let (mut fine, mut most) = (best, f32::MIN);
    for shift in best - coarse..=best + coarse {
        for (i, v) in stretch.around[..points].iter_mut().enumerate() {
            *v = mono(ideal + shift + i as i64 * every);
        }
        let s = score(&stretch.ahead[..points], &stretch.around[..points]);
        if s > most {
            (fine, most) = (shift, s);
        }
    }
    place(fine)
}

/// Seconds of the crossfade at the end of a loop.
const SEAM: f64 = 0.005;

/// A voice that can go round in a loop. The way back is a crossfade that ends exactly at the end of
/// the loop, so that a kick at its start keeps its edge.
#[derive(Clone, Copy)]
pub struct Head {
    pub voice: Voice,
    /// What played up to the end of the loop, and how loud it still is.
    leaving: Option<(Voice, f64)>,
}

impl Head {
    pub fn new(voice: Voice) -> Self {
        Self {
            voice,
            leaving: None,
        }
    }

    /// `region` is the loop in track frames. Also says how many times its length was gone back.
    pub fn next(
        &mut self,
        track: &Track,
        kernel: &Kernel,
        stretch: &mut Stretch,
        tempo: f64,
        region: Option<(f64, f64)>,
    ) -> ([f32; 2], f64) {
        let mut rounds = 0.0;
        let mut fade = SEAM * f64::from(track.rate);
        if let Some((start, end)) = region {
            let length = end - start;
            fade = fade.min(length / 4.0);
            if self.leaving.is_none() && self.voice.at >= end - fade {
                // More than one when the loop was made shorter.
                rounds = ((self.voice.at - start) / length).floor().max(1.0);
                let voice = self.voice;
                let at = voice.at - rounds * length;
                self.voice = Voice::new(at, voice.step, voice.lock);
                self.leaving = Some((voice, 1.0));
            }
        }
        let mut out = self.voice.next(track, kernel, stretch, tempo);
        if let Some((voice, loud)) = &mut self.leaving {
            let old = voice.next(track, kernel, stretch, tempo);
            out = [0, 1].map(|c| out[c] + (old[c] - out[c]) * *loud as f32);
            *loud -= voice.step * tempo / fade;
            if *loud <= 0.0 {
                self.leaving = None;
            }
        }
        (out, rounds)
    }
}
