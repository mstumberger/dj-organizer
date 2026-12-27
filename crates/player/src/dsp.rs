//! Small parts of the sound path. None allocates after `new`.

use std::f64::consts::{PI, SQRT_2, TAU};

use crate::track::Track;

/// Moves to its target in a straight line, so that no control makes a click.
#[derive(Clone, Copy)]
pub struct Slew {
    pub value: f32,
    pub target: f32,
    pub step: f32,
}

impl Slew {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            target: value,
            step: 0.01,
        }
    }
    pub fn next(&mut self) -> f32 {
        let d = self.target - self.value;
        if d.abs() <= self.step {
            self.value = self.target;
        } else {
            self.value += self.step.copysign(d);
        }
        self.value
    }
    pub fn finish(&mut self) {
        self.value = self.target;
    }
}

const PHASES: usize = 128;

/// Windowed sinc: reads a track between its samples, for one ratio of sample rates.
pub struct Kernel {
    taps: usize,
    table: Vec<f32>,
}

impl Kernel {
    /// `step`: track frames per output frame.
    pub fn new(step: f64) -> Self {
        let taps = 16 * step.max(1.0).ceil() as usize;
        let cutoff = 0.95 / step.max(1.0);
        let half = taps as f64 / 2.0;
        let mut table = Vec::with_capacity((PHASES + 1) * taps);
        for phase in 0..=PHASES {
            let frac = phase as f64 / PHASES as f64;
            let row: Vec<f64> = (0..taps)
                .map(|i| {
                    let x = i as f64 - (half - 1.0) - frac;
                    let y = PI * cutoff * x;
                    let sinc = if y.abs() < 1e-9 { 1.0 } else { y.sin() / y };
                    let w = (x / half).clamp(-1.0, 1.0);
                    sinc * (0.42 + 0.5 * (PI * w).cos() + 0.08 * (TAU * w).cos())
                })
                .collect();
            let sum: f64 = row.iter().sum();
            table.extend(row.iter().map(|v| (v / sum) as f32));
        }
        Self { taps, table }
    }

    /// Silence outside the track.
    pub fn read(&self, track: &Track, at: f64) -> [f32; 2] {
        let whole = at.floor();
        let first = whole as i64 - (self.taps as i64 / 2 - 1);
        let last = first + self.taps as i64;
        let frames = &track.frames;
        if last <= 0 || first >= frames.len() as i64 {
            return [0.0; 2];
        }
        let phase = (at - whole) as f32 * PHASES as f32;
        let row = (phase as usize).min(PHASES - 1);
        let mix = phase - row as f32;
        let (a, b) = self.table[row * self.taps..(row + 2) * self.taps].split_at(self.taps);
        let mut out = [0.0f32; 2];
        let mut add = |x: &[i16; 2], a: f32, b: f32| {
            let k = a + (b - a) * mix;
            out[0] += f32::from(x[0]) * k;
            out[1] += f32::from(x[1]) * k;
        };
        if first >= 0 && last <= frames.len() as i64 {
            let part = &frames[first as usize..last as usize];
            for ((x, a), b) in part.iter().zip(a).zip(b) {
                add(x, *a, *b);
            }
        } else {
            for (i, (a, b)) in a.iter().zip(b).enumerate() {
                let at = usize::try_from(first + i as i64).ok();
                if let Some(x) = at.and_then(|at| frames.get(at)) {
                    add(x, *a, *b);
                }
            }
        }
        out.map(|v| v / 32768.0)
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Low,
    High,
    AllPass,
}

#[derive(Clone, Copy)]
struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    s: [[f32; 2]; 2],
}

impl Biquad {
    /// Butterworth.
    fn new(shape: Shape, hz: f64, rate: f64) -> Self {
        let w = TAU * hz.min(rate * 0.45) / rate;
        let (cos, alpha) = (w.cos(), w.sin() / SQRT_2);
        let b = match shape {
            Shape::Low => [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
            Shape::High => [(1.0 + cos) / 2.0, -1.0 - cos, (1.0 + cos) / 2.0],
            Shape::AllPass => [1.0 - alpha, -2.0 * cos, 1.0 + alpha],
        };
        let a0 = 1.0 + alpha;
        Self {
            b: b.map(|v| (v / a0) as f32),
            a: [(-2.0 * cos / a0) as f32, ((1.0 - alpha) / a0) as f32],
            s: [[0.0; 2]; 2],
        }
    }

    fn run(&mut self, x: [f32; 2]) -> [f32; 2] {
        let mut out = [0.0; 2];
        for ((x, s), out) in x.iter().zip(&mut self.s).zip(&mut out) {
            let y = self.b[0] * x + s[0];
            s[0] = self.b[1] * x - self.a[0] * y + s[1];
            s[1] = self.b[2] * x - self.a[1] * y;
            *out = y;
        }
        out
    }

    /// Numbers too small to hear are very slow to compute with.
    fn flush(&mut self) {
        for v in self.s.iter_mut().flatten() {
            if v.abs() < 1e-15 {
                *v = 0.0;
            }
        }
    }
}

/// Splits into low, mid and high (Linkwitz-Riley, 200 Hz and 2.5 kHz). The three add up to a flat
/// response, and each can be turned off completely.
#[derive(Clone, Copy)]
pub struct Bands {
    low: [Biquad; 3],
    rest: [Biquad; 2],
    mid: [Biquad; 2],
    high: [Biquad; 2],
}

impl Bands {
    pub fn new(rate: f64) -> Self {
        let two = |shape, hz| [Biquad::new(shape, hz, rate); 2];
        let low = Biquad::new(Shape::Low, 200.0, rate);
        Self {
            low: [low, low, Biquad::new(Shape::AllPass, 2500.0, rate)],
            rest: two(Shape::High, 200.0),
            mid: two(Shape::Low, 2500.0),
            high: two(Shape::High, 2500.0),
        }
    }

    pub fn run(&mut self, x: [f32; 2], gains: [f32; 3]) -> [f32; 2] {
        fn chain(filters: &mut [Biquad], x: [f32; 2]) -> [f32; 2] {
            filters.iter_mut().fold(x, |x, f| f.run(x))
        }
        let low = chain(&mut self.low, x);
        let rest = chain(&mut self.rest, x);
        let mid = chain(&mut self.mid, rest);
        let high = chain(&mut self.high, rest);
        [0, 1].map(|c| low[c] * gains[0] + mid[c] * gains[1] + high[c] * gains[2])
    }

    pub fn flush(&mut self) {
        let all = self.low.iter_mut().chain(&mut self.rest);
        for f in all.chain(&mut self.mid).chain(&mut self.high) {
            f.flush();
        }
    }
}

const AHEAD: usize = 128;
const CEILING: f32 = 0.98;

/// Looks 128 frames ahead, so that the gain is down before a peak comes out.
pub struct Limiter {
    line: [[f32; 2]; AHEAD],
    /// The smallest gain of the last AHEAD frames, as a queue of rising values: (frame, gain).
    least: [(u64, f32); AHEAD],
    head: usize,
    len: usize,
    gains: [f32; AHEAD],
    sum: f64,
    held: f32,
    release: f32,
    n: u64,
}

impl Limiter {
    pub fn new(rate: f64) -> Self {
        Self {
            line: [[0.0; 2]; AHEAD],
            least: [(0, 1.0); AHEAD],
            head: 0,
            len: 0,
            gains: [1.0; AHEAD],
            sum: AHEAD as f64,
            held: 1.0,
            release: (1.0 - (-1.0 / (0.15 * rate)).exp()) as f32,
            n: 0,
        }
    }

    pub fn run(&mut self, x: [f32; 2]) -> [f32; 2] {
        let peak = x[0].abs().max(x[1].abs());
        let need = if peak > CEILING { CEILING / peak } else { 1.0 };
        if self.len > 0 && self.least[self.head].0 + AHEAD as u64 <= self.n {
            self.head = (self.head + 1) % AHEAD;
            self.len -= 1;
        }
        while self.len > 0 && self.least[(self.head + self.len - 1) % AHEAD].1 >= need {
            self.len -= 1;
        }
        self.least[(self.head + self.len) % AHEAD] = (self.n, need);
        self.len += 1;
        let least = self.least[self.head].1;
        self.held = least.min(self.held + (1.0 - self.held) * self.release);
        let at = (self.n % AHEAD as u64) as usize;
        self.sum += f64::from(self.held) - f64::from(self.gains[at]);
        self.gains[at] = self.held;
        let gain = (self.sum / AHEAD as f64) as f32;
        let out = std::mem::replace(&mut self.line[at], x);
        self.n += 1;
        out.map(|v| (v * gain).clamp(-1.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: f64 = 48_000.0;

    fn power(f: impl FnMut(f64) -> f32) -> f64 {
        let n = 48_000;
        let y: Vec<f64> = (0..n)
            .map(|i| f64::from(i) / RATE)
            .map(f)
            .map(f64::from)
            .collect();
        let tail = &y[n as usize / 2..];
        (2.0 * tail.iter().map(|v| v * v).sum::<f64>() / tail.len() as f64).sqrt()
    }

    #[test]
    fn bands_are_flat_together_and_off_alone() {
        for hz in [40.0, 200.0, 700.0, 2500.0, 9000.0] {
            let gain = |gains| {
                let mut b = Bands::new(RATE);
                power(|t| b.run([(TAU * hz * t).sin() as f32; 2], gains)[0])
            };
            assert!(
                (gain([1.0; 3]) - 1.0).abs() < 0.01,
                "{hz}: {}",
                gain([1.0; 3])
            );
            assert_eq!(gain([0.0; 3]), 0.0);
        }
        let mut b = Bands::new(RATE);
        let bass = power(|t| b.run([(TAU * 55.0 * t).sin() as f32; 2], [0.0, 1.0, 1.0])[0]);
        assert!(bass < 0.01, "bass left: {bass}");
    }

    #[test]
    fn the_limiter_holds_the_ceiling_without_touching_quiet_sound() {
        let mut l = Limiter::new(RATE);
        let quiet: Vec<f32> = (0..1000).map(|i| (i as f32 * 0.1).sin() * 0.5).collect();
        let out: Vec<f32> = quiet.iter().map(|x| l.run([*x; 2])[0]).collect();
        for i in AHEAD..1000 {
            assert!((out[i] - quiet[i - AHEAD]).abs() < 1e-6);
        }
        for i in 0..50_000 {
            let x = (i as f32 * 0.37).sin() * if i % 7000 < 3000 { 3.0 } else { 0.4 };
            assert!(l.run([x, -x])[0].abs() <= CEILING + 1e-4, "at {i}");
        }
    }
}
