//! The waveform at every zoom: columns of 64 frames and coarser ones made from them. Finer ones come
//! straight from the samples when they are asked for.

use std::thread;

use dj_organizer_core::wave::{Bands, Levels};

/// Frames of a column on level `n` are 4 to the power of `n`.
pub const LEVELS: u32 = 8;
/// Most columns given at once.
pub const PART: usize = 2048;
/// The finest level that is kept: 8 bytes for 64 frames of 4 bytes, and a third more for the others.
const BASE: u32 = 3;

/// The samples of a column of the zoomed waveform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    pub min: i16,
    pub max: i16,
    /// Peaks of the low, mid and high band, 0 to 255.
    pub bands: [u8; 3],
}

impl Span {
    const NONE: Self = Self {
        min: i16::MAX,
        max: i16::MIN,
        bands: [0; 3],
    };

    fn with(self, o: &Self) -> Self {
        Self {
            min: self.min.min(o.min),
            max: self.max.max(o.max),
            bands: [0, 1, 2].map(|i| self.bands[i].max(o.bands[i])),
        }
    }

    fn of(frames: &[[i16; 2]], bands: [u8; 3]) -> Self {
        let (mut min, mut max) = (i16::MAX, i16::MIN);
        for x in frames.iter().flatten() {
            (min, max) = (min.min(*x), max.max(*x));
        }
        Self { min, max, bands }
    }

    /// For the page: both ends, low byte first, then the bands.
    pub fn bytes(&self) -> [u8; 7] {
        let ([a, b], [c, d]) = (self.min.to_le_bytes(), self.max.to_le_bytes());
        let [low, mid, high] = self.bands;
        [a, b, c, d, low, mid, high]
    }
}

pub(crate) struct Pyramid(Vec<Vec<Span>>);

impl Pyramid {
    /// Also gives the levels of every 64 frames, for the small picture.
    pub fn new(frames: &[[i16; 2]], rate: u32) -> (Self, Vec<Levels>) {
        let (first, parts) = base(frames, rate);
        let mut levels = vec![first];
        for _ in BASE + 1..LEVELS {
            let below = &levels[levels.len() - 1];
            let next = below
                .chunks(4)
                .map(|c| c.iter().fold(Span::NONE, Span::with));
            levels.push(next.collect());
        }
        (Self(levels), parts)
    }

    pub fn bytes(&self) -> usize {
        self.0.iter().map(Vec::len).sum::<usize>() * size_of::<Span>()
    }

    /// Spans `from` and on of a level, as many as there are, at most [`PART`].
    pub fn part(&self, frames: &[[i16; 2]], level: u32, from: usize, count: usize) -> Vec<Span> {
        let count = count.min(PART);
        if level >= LEVELS {
            return Vec::new();
        }
        if level >= BASE {
            let all = &self.0[(level - BASE) as usize];
            let from = from.min(all.len());
            return all[from..(from + count).min(all.len())].to_vec();
        }
        let step = 1usize << (2 * level);
        let start = from.saturating_mul(step).min(frames.len());
        let end = (start + count * step).min(frames.len());
        frames[start..end]
            .chunks(step)
            .enumerate()
            .map(|(i, f)| {
                let around = (start + i * step) >> (2 * BASE);
                Span::of(f, self.0[0][around].bands)
            })
            .collect()
    }
}

/// In pieces of about 20 seconds on several threads. The filters start a little before each piece, so that
/// the pieces fit together.
fn base(frames: &[[i16; 2]], rate: u32) -> (Vec<Span>, Vec<Levels>) {
    const PIECE: usize = 1 << 20;
    const BEFORE: usize = 1 << 12;
    let column = 1usize << (2 * BASE);
    let piece = |from: usize| {
        let mut filters = [Bands::new(rate); 2];
        let mut levels = |chunk: &[[i16; 2]]| {
            let mut out = Levels::default();
            for frame in chunk {
                for (x, bands) in frame.iter().zip(&mut filters) {
                    bands.add(f64::from(*x) / 32_768.0, &mut out);
                }
            }
            out
        };
        levels(&frames[from.saturating_sub(BEFORE)..from]);
        let end = (from + PIECE).min(frames.len());
        let of = |chunk: &[[i16; 2]]| {
            let all = levels(chunk);
            let [_, bands @ ..] = all;
            (Span::of(chunk, bands.map(|p| (p * 255.0) as u8)), all)
        };
        frames[from..end]
            .chunks(column)
            .map(of)
            .unzip::<_, _, Vec<_>, Vec<_>>()
    };
    let starts: Vec<usize> = (0..frames.len()).step_by(PIECE).collect();
    let threads = thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 8));
    let mut out = (Vec::new(), Vec::new());
    for some in starts.chunks(threads) {
        thread::scope(|s| {
            let running: Vec<_> = some.iter().map(|from| s.spawn(|| piece(*from))).collect();
            for r in running {
                match r.join() {
                    Ok((spans, levels)) => {
                        out.0.extend(spans);
                        out.1.extend(levels);
                    }
                    Err(panic) => std::panic::resume_unwind(panic),
                }
            }
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn noise(n: usize) -> Vec<[i16; 2]> {
        let mut x = 99u32;
        let mut next = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as i16 / 2
        };
        (0..n).map(|_| [next(), next()]).collect()
    }

    #[test]
    fn every_level_has_the_exact_ends_of_its_samples() {
        // Longer than one piece, and not a whole number of columns.
        let frames = noise((1 << 20) + 70_001);
        let p = Pyramid::new(&frames, RATE).0;
        for level in 0..LEVELS {
            let step = 1usize << (2 * level);
            let total = frames.len().div_ceil(step);
            for from in [0, total / 2, total - 3] {
                for (i, c) in p.part(&frames, level, from, 50).iter().enumerate() {
                    let at = (from + i) * step;
                    let part = &frames[at..(at + step).min(frames.len())];
                    let all = || part.iter().flatten().copied();
                    assert_eq!(
                        (Some(c.min), Some(c.max)),
                        (all().min(), all().max()),
                        "{level} {from} {i}"
                    );
                }
            }
            assert_eq!(p.part(&frames, level, total - 3, 50).len(), 3);
        }
        assert!(
            p.bytes() * 100 < frames.len() * 4 * 5,
            "under 5% of the track"
        );
    }

    #[test]
    fn tones_are_in_their_band() {
        for (hz, band) in [(60.0, 0), (1000.0, 1), (8000.0, 2)] {
            let frames: Vec<[i16; 2]> = (0..RATE * 26)
                .map(|i| {
                    let t = f64::from(i) / f64::from(RATE);
                    [((t * hz * std::f64::consts::TAU).sin() * 0.8 * 32_767.0) as i16; 2]
                })
                .collect();
            let p = Pyramid::new(&frames, RATE).0;
            // Also right after the seam between two pieces.
            for from in [2, (1 << 20 >> 10) - 1, 900] {
                for c in p.part(&frames, 5, from, 4) {
                    let share = c.bands.map(|b| f64::from(b) / 255.0);
                    assert!((share[band] - 0.8).abs() < 0.06, "{hz} {from}: {share:?}");
                    for other in (0..3).filter(|o| *o != band) {
                        assert!(share[other] < 0.12, "{hz} {from}: {share:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_range_outside_is_empty_and_a_big_one_is_cut() {
        let frames = noise(100_000);
        let p = Pyramid::new(&frames, RATE).0;
        for level in 0..12 {
            assert!(p.part(&frames, level, usize::MAX, usize::MAX).is_empty());
            assert!(p.part(&frames, level, 100_000, 5).is_empty());
            assert!(p.part(&frames, level, 0, usize::MAX).len() <= PART);
        }
        let none = Pyramid::new(&[], RATE).0;
        assert!(none.part(&[], 0, 0, 10).is_empty() && none.part(&[], 7, 0, 10).is_empty());
    }
}
