//! A decoded track and what is measured on it once, before it reaches a deck.

/// 4 bytes a frame: at most 240 MB for one track, 22 minutes at 44.1 kHz.
pub const MAX_FRAMES: usize = 60_000_000;
pub const WAVE_COLUMNS: usize = 1200;

/// All tracks are brought to about this level (LUFS), which leaves room for two at once.
const LEVEL: f64 = -14.0;

/// Beats on the time line of the decoded sound.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub bpm: f64,
    /// Any downbeat, in seconds.
    pub downbeat: f64,
}

impl Grid {
    /// `None` when the numbers cannot be a grid.
    pub fn new(bpm: f64, downbeat: f64) -> Option<Self> {
        ((20.0..=400.0).contains(&bpm) && downbeat.abs() < 86_400.0)
            .then_some(Self { bpm, downbeat })
    }
    pub fn beat(&self) -> f64 {
        60.0 / self.bpm
    }
    /// The first downbeat that is in the track.
    pub fn first(&self) -> f64 {
        if self.downbeat >= 0.0 {
            self.downbeat
        } else {
            self.downbeat.rem_euclid(4.0 * self.beat())
        }
    }
    /// Beats since the first downbeat.
    pub fn beats_at(&self, seconds: f64) -> f64 {
        (seconds - self.first()) / self.beat()
    }
    pub fn seconds_at(&self, beats: f64) -> f64 {
        self.first() + beats * self.beat()
    }
}

pub struct Track {
    /// Library id.
    pub id: i64,
    pub frames: Vec<[i16; 2]>,
    pub rate: u32,
    pub grid: Option<Grid>,
    /// Longer than what is kept.
    pub cut: bool,
    /// Brings the track to the common level.
    pub trim: f32,
    /// Where the sound starts and ends, in seconds.
    pub sound: (f64, f64),
    /// Per column: the peak and the share of the bass, 0 to 255.
    pub wave: Vec<[u8; 2]>,
    /// Frames where a hit starts; the time stretch keeps them whole and in place.
    pub(crate) hits: Vec<u32>,
}

impl Track {
    pub fn new(id: i64, frames: Vec<[i16; 2]>, rate: u32, grid: Option<Grid>, cut: bool) -> Self {
        let hop = (rate as usize / 200).max(1);
        let blocks = levels(&frames, rate, hop);
        let seconds = frames.len() as f64 / f64::from(rate);
        Self {
            id,
            rate,
            grid: grid.filter(|g| g.first() < seconds),
            cut,
            trim: trim(&blocks),
            sound: sound(&blocks, hop as f64 / f64::from(rate), seconds),
            wave: wave(&blocks),
            hits: hits(&blocks, hop),
            frames,
        }
    }

    pub fn seconds(&self) -> f64 {
        self.frames.len() as f64 / f64::from(self.rate)
    }

    pub fn bytes(&self) -> usize {
        self.frames.len() * 4
    }
}

/// One 5 ms block.
struct Level {
    peak: f32,
    /// Mean square of everything, of the bass, and weighted as the ear hears it.
    all: f64,
    bass: f64,
    heard: f64,
}

fn levels(frames: &[[i16; 2]], rate: u32, hop: usize) -> Vec<Level> {
    let rate = f64::from(rate);
    let pole = |hz: f64| 1.0 - (-std::f64::consts::TAU * hz / rate).exp();
    let (a_bass, a_sub, a_air) = (pole(150.0), pole(60.0), pole(1500.0));
    // Per channel: two bass stages, sub, air.
    let mut s = [[0.0f64; 4]; 2];
    frames
        .chunks(hop)
        .map(|chunk| {
            let mut l = Level {
                peak: 0.0,
                all: 0.0,
                bass: 0.0,
                heard: 0.0,
            };
            for frame in chunk {
                for (x, s) in frame.iter().zip(&mut s) {
                    let x = f64::from(*x) / 32768.0;
                    s[0] += a_bass * (x - s[0]);
                    s[1] += a_bass * (s[0] - s[1]);
                    s[2] += a_sub * (x - s[2]);
                    s[3] += a_air * (x - s[3]);
                    // Close to the K weighting of BS.1770: no rumble, highs 4 dB up.
                    let heard = x - s[2] + 0.58 * (x - s[3]);
                    l.peak = l.peak.max(x.abs() as f32);
                    l.all += x * x;
                    l.bass += s[1] * s[1];
                    l.heard += heard * heard;
                }
            }
            let n = chunk.len() as f64;
            l.all /= n;
            l.bass /= n;
            l.heard /= n;
            l
        })
        .collect()
}

/// Loudness over the loud parts only, as in BS.1770, turned into a gain.
fn trim(blocks: &[Level]) -> f32 {
    let parts: Vec<f64> = blocks
        .chunks(80)
        .map(|c| c.iter().map(|l| l.heard).sum::<f64>() / c.len() as f64)
        .filter(|e| *e > 1e-7)
        .collect();
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    let gate = mean(&parts) * 0.1;
    let loud: Vec<f64> = parts.into_iter().filter(|e| *e > gate).collect();
    if loud.is_empty() {
        return 1.0;
    }
    let lufs = -0.7 + 10.0 * mean(&loud).log10();
    10f64.powf((LEVEL - lufs).clamp(-15.0, 9.0) / 20.0) as f32
}

fn sound(blocks: &[Level], hop_s: f64, seconds: f64) -> (f64, f64) {
    // 40 dB below the loudest 50 ms.
    let parts: Vec<f64> = blocks
        .chunks(10)
        .map(|c| c.iter().map(|l| l.all).sum::<f64>() / c.len() as f64)
        .collect();
    let floor = parts.iter().copied().fold(0.0, f64::max) * 1e-4;
    let first = parts.iter().position(|e| *e > floor);
    let last = parts.iter().rposition(|e| *e > floor);
    match (first, last) {
        (Some(a), Some(b)) => (
            a as f64 * 10.0 * hop_s,
            ((b + 1) as f64 * 10.0 * hop_s).min(seconds),
        ),
        _ => (0.0, seconds),
    }
}

fn wave(blocks: &[Level]) -> Vec<[u8; 2]> {
    let n = blocks.len();
    (0..WAVE_COLUMNS.min(n))
        .map(|i| {
            let columns = WAVE_COLUMNS.min(n);
            let part = &blocks[i * n / columns..((i + 1) * n / columns).max(i * n / columns + 1)];
            let peak = part.iter().map(|l| l.peak).fold(0.0, f32::max);
            let all: f64 = part.iter().map(|l| l.all).sum();
            let bass: f64 = part.iter().map(|l| l.bass).sum();
            let share = if all > 0.0 {
                (bass / all).min(1.0)
            } else {
                0.0
            };
            [(peak * 255.0) as u8, (share * 255.0) as u8]
        })
        .collect()
}

/// Blocks clearly louder than the 40 ms before them, in the bass or as a whole.
fn hits(blocks: &[Level], hop: usize) -> Vec<u32> {
    let top = |of: fn(&Level) -> f64| blocks.iter().map(of).fold(0.0, f64::max);
    let (top_bass, top_all) = (top(|l| l.bass), top(|l| l.all));
    let mut out: Vec<u32> = Vec::new();
    let mut last = None;
    for i in 0..blocks.len() {
        let before = &blocks[i.saturating_sub(8)..i];
        let mean = |of: fn(&Level) -> f64| before.iter().map(of).sum::<f64>() / 8.0;
        let b = &blocks[i];
        let bass = b.bass > 0.1 * top_bass && b.bass > 3.0 * mean(|l| l.bass);
        let all = b.all > 0.1 * top_all && b.all > 3.0 * mean(|l| l.all);
        if (bass || all) && last.is_none_or(|l| i - l > 16) {
            last = Some(i);
            // A slow bass attack is noticed a block late.
            out.push((i.saturating_sub(1) * hop) as u32);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(seconds: f64, amp: f64, rate: u32) -> Vec<[i16; 2]> {
        (0..(seconds * f64::from(rate)) as usize)
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                [((t * 440.0 * std::f64::consts::TAU).sin() * amp * 32767.0) as i16; 2]
            })
            .collect()
    }

    #[test]
    fn tracks_come_to_the_same_level() {
        let level = |amp| {
            let t = Track::new(1, tone(5.0, amp, 44_100), 44_100, None, false);
            f64::from(t.trim) * amp
        };
        assert!((level(0.2) / level(0.6) - 1.0).abs() < 0.02);
        let silent = Track::new(1, vec![[0; 2]; 44_100], 44_100, None, false);
        assert_eq!(silent.trim, 1.0);
        let empty = Track::new(1, vec![], 44_100, None, false);
        assert_eq!(empty.wave.len(), 0);
    }

    #[test]
    fn silence_at_both_ends_is_found() {
        let mut x = vec![[0; 2]; 44_100];
        x.extend(tone(3.0, 0.5, 44_100));
        x.extend(vec![[0; 2]; 88_200]);
        let t = Track::new(1, x, 44_100, None, false);
        assert!((t.sound.0 - 1.0).abs() < 0.06, "{:?}", t.sound);
        assert!((t.sound.1 - 4.0).abs() < 0.06, "{:?}", t.sound);
        assert_eq!(t.wave.len(), 1200);
        assert_eq!((t.wave[10][0], t.wave[1190][0]), (0, 0));
        assert!(t.wave[500][0] > 120);
    }

    #[test]
    fn grids_that_make_no_sense_are_dropped() {
        assert!(Grid::new(f64::NAN, 0.0).is_none());
        assert!(Grid::new(0.0, 0.0).is_none());
        assert!(Grid::new(120.0, f64::INFINITY).is_none());
        let g = Grid::new(120.0, -0.026).unwrap();
        assert!((g.first() - 1.974).abs() < 1e-9);
        assert!((g.beats_at(2.474) - 1.0).abs() < 1e-9);
    }
}
