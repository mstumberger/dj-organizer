//! The small picture of a track: per column how loud it is, and how loud its low, middle and high
//! part. The mixer and the library table draw it.

/// Where the bands meet, in Hz.
const LOW_TO: f64 = 200.0;
const HIGH_FROM: f64 = 2_500.0;

/// Peak, low, mid and high: of a block as they are, of a column from 0 to 255.
pub type Levels = [f32; 4];
pub type Column = [u8; 4];

/// A second order Butterworth section.
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn new(rate: f64, hz: f64, high_pass: bool) -> Self {
        let w = std::f64::consts::TAU * hz.min(rate * 0.45) / rate;
        let (cos, alpha) = (w.cos(), w.sin() / std::f64::consts::SQRT_2);
        let a0 = 1.0 + alpha;
        let edge = if high_pass { 1.0 + cos } else { 1.0 - cos } / (2.0 * a0);
        let middle = if high_pass { -2.0 } else { 2.0 };
        Self {
            b: [edge, middle * edge, edge],
            a: [-2.0 * cos / a0, (1.0 - alpha) / a0],
            z: [0.0; 2],
        }
    }

    #[inline]
    fn next(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The filters of one channel.
#[derive(Debug, Clone, Copy)]
pub struct Bands {
    low: [Biquad; 2],
    mid: [Biquad; 4],
    high: [Biquad; 2],
}

impl Bands {
    pub fn new(rate: u32) -> Self {
        let rate = f64::from(rate);
        let pass = |hz, high| Biquad::new(rate, hz, high);
        Self {
            low: [pass(LOW_TO, false); 2],
            mid: [
                pass(LOW_TO, true),
                pass(LOW_TO, true),
                pass(HIGH_FROM, false),
                pass(HIGH_FROM, false),
            ],
            high: [pass(HIGH_FROM, true); 2],
        }
    }

    /// Takes one sample into the levels of its block.
    #[inline]
    pub fn add(&mut self, x: f64, block: &mut Levels) {
        let through = |f: &mut [Biquad]| f.iter_mut().fold(x, |x, f| f.next(x));
        let parts = [
            x,
            through(&mut self.low),
            through(&mut self.mid),
            through(&mut self.high),
        ];
        for (level, part) in block.iter_mut().zip(parts) {
            *level = level.max(part.abs() as f32);
        }
    }
}

/// At most `most` columns over blocks of a few ms each.
pub fn columns(blocks: &[Levels], most: usize) -> Vec<Column> {
    let n = blocks.len();
    let columns = most.min(n);
    (0..columns)
        .map(|i| {
            let part = &blocks[i * n / columns..((i + 1) * n / columns).max(i * n / columns + 1)];
            std::array::from_fn(|band| {
                let top = part.iter().map(|b| b[band]).fold(0.0, f32::max);
                (top * 255.0) as u8
            })
        })
        .collect()
}

/// Samples of a block of mono sound, 5 ms.
pub fn block(rate: u32) -> usize {
    (rate as usize / 200).max(1)
}

/// The levels of every [`block`].
pub fn of_mono(mut samples: impl Iterator<Item = f32>, rate: u32) -> Vec<Levels> {
    let mut bands = Bands::new(rate);
    let mut blocks = Vec::new();
    while let Some(first) = samples.next() {
        let mut block = Levels::default();
        bands.add(f64::from(first), &mut block);
        for x in samples.by_ref().take(self::block(rate) - 1) {
            bands.add(f64::from(x), &mut block);
        }
        blocks.push(block);
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(hz: f64, amp: f64, rate: u32) -> Vec<f32> {
        (0..rate)
            .map(|i| {
                let t = f64::from(i) / f64::from(rate);
                (amp * (std::f64::consts::TAU * hz * t).sin()) as f32
            })
            .collect()
    }

    #[test]
    fn each_tone_lands_in_its_band() {
        for (hz, band) in [(60.0, 1), (1_000.0, 2), (8_000.0, 3)] {
            let column = columns(&of_mono(tone(hz, 0.8, 44_100).into_iter(), 44_100), 10)[5];
            assert!(column[0] > 195, "{hz}: {column:?}");
            for other in 1..4 {
                if other == band {
                    assert!(column[other] > 180, "{hz}: {column:?}");
                } else {
                    assert!(column[other] < 30, "{hz}: {column:?}");
                }
            }
        }
    }

    #[test]
    fn short_and_silent_sound() {
        assert!(of_mono([].into_iter(), 8_000).is_empty());
        assert_eq!(
            columns(&of_mono([0.0; 80].into_iter(), 8_000), 10),
            [[0; 4]; 2]
        );
        // Too slow a rate for the upper edge still gives numbers.
        assert_eq!(
            columns(&of_mono(tone(100.0, 0.5, 4_000).into_iter(), 4_000), 4).len(),
            4
        );
    }
}
