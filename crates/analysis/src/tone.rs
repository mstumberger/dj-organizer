//! Our own key detector, made for club music. Method and numbers: plans/analysis-eval.md.
//!
//! The mean spectrum of the whole track is compared with its own median around each pitch: what a track
//! repeats (a tuned kick, a bass line, a riff) stands out, drum noise does not. The 12 pitch
//! classes are then scored against a profile for each of the 24 keys.

use std::f64::consts::{PI, TAU};

use dj_organizer_core::{CamelotKey, Mode};
use realfft::RealFftPlanner;

/// Samples per window at about 11 kHz: 0.74 s, enough to tell semitones apart from about 90 Hz up.
const WINDOW: usize = 8192;
const TARGET_RATE: f64 = 11_025.0;
const LOW_HZ: f64 = 32.0;
const HIGH_HZ: f64 = 4_200.0;

/// Pitch cells of 10 cents, from MIDI note 24 (C1) up.
const CELLS: usize = 840;
const PER_SEMITONE: usize = 10;
const LOWEST_NOTE: f64 = 24.0;
/// Half width in cells (8 semitones) of the median a pitch is compared with.
const AROUND: usize = 80;

/// A shared detuning of the whole track is corrected only when the pitches agree on it this well.
/// Hard techno never does (at most 0.22 on the test tracks), instruments playing notes do.
const CLEAR_TUNING: f64 = 0.25;

/// Weight of each scale degree from the tonic up, then of the mode itself.
type Profile = ([f64; 12], f64);

/// Major and minor for tracks without a clear tuning, which is all of the hard techno measured. Started from
/// `PLAYED` and adjusted on half of the test tracks (plans/analysis-eval.md).
const KICKS: [Profile; 2] = [
    (
        [
            1.747, 0.169, -0.096, -0.654, 1.403, -0.577, -0.378, 0.582, -0.656, -1.078, -0.459,
            -0.002,
        ],
        -0.381,
    ),
    (
        [
            1.775, 0.130, 0.133, 0.780, -0.232, -0.474, -0.500, 0.306, -1.002, -0.777, -0.079,
            -0.038,
        ],
        0.881,
    ),
];

/// For tracks of instruments in tune: Faraldo's "braw" profiles of electronic music (AES 2017), times 3 to
/// be on the scale of `KICKS`. Only checked on generated songs, no test track is of this kind.
const PLAYED: [Profile; 2] = [
    (
        [
            3.0, 0.472, 1.26, 0.471, 1.589, 1.101, 0.49, 2.313, 0.503, 1.148, 0.634, 0.89,
        ],
        0.0,
    ),
    (
        [
            3.0, 0.699, 1.085, 1.172, 0.878, 1.133, 0.588, 2.228, 0.81, 0.648, 1.268, 0.682,
        ],
        0.0,
    ),
];

/// The most likely key and its probability among the 24, or nothing when no pitch stands out.
pub(crate) fn detect(samples: &[f32], rate: u32) -> Option<(CamelotKey, f64)> {
    let step = (f64::from(rate) / TARGET_RATE).round().max(1.0) as usize;
    let spectrum = mean_spectrum(&decimate(samples, step))?;
    let (chroma, in_tune) = chroma(&spectrum, f64::from(rate) / step as f64 / WINDOW as f64)?;
    let mut scores = Vec::with_capacity(24);
    let profiles = if in_tune { PLAYED } else { KICKS };
    for (mode, (weights, base)) in [Mode::Major, Mode::Minor].into_iter().zip(profiles) {
        for tonic in 0..12 {
            let fit: f64 = (0..12).map(|i| weights[i] * chroma[(tonic + i) % 12]).sum();
            let key = CamelotKey::from_pitch_class(tonic as u8, mode);
            scores.push((key, base + fit));
        }
    }
    let (key, top) = scores.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1))?;
    let sum: f64 = scores.iter().map(|(_, s)| (s - top).exp()).sum();
    Some((key, 1.0 / sum))
}

/// Low-pass (windowed sinc) and keep every `step`th sample.
fn decimate(x: &[f32], step: usize) -> Vec<f32> {
    if step == 1 {
        return x.to_vec();
    }
    let half = 12 * step;
    let cutoff = 0.42 / step as f64;
    let filter: Vec<f32> = (0..=2 * half)
        .map(|i| {
            let n = i as f64 - half as f64;
            let sinc = if n == 0.0 {
                2.0 * cutoff
            } else {
                (TAU * cutoff * n).sin() / (PI * n)
            };
            (sinc * (0.5 + 0.5 * (PI * n / (half as f64 + 1.0)).cos())) as f32
        })
        .collect();
    (0..x.len() / step)
        .map(|k| {
            let centre = k * step;
            let from = centre.saturating_sub(half);
            let to = (centre + half + 1).min(x.len());
            x[from..to]
                .iter()
                .zip(&filter[from + half - centre..])
                .map(|(a, b)| a * b)
                .sum()
        })
        .collect()
}

/// Mean magnitude per frequency bin. Every window counts the same however loud it is, near silence not at all.
fn mean_spectrum(x: &[f32]) -> Option<Vec<f64>> {
    let fft = RealFftPlanner::<f32>::new().plan_fft_forward(WINDOW);
    let shape: Vec<f32> = (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / WINDOW as f32).cos())
        .collect();
    let mut input = fft.make_input_vec();
    let mut output = fft.make_output_vec();
    let mut frames = Vec::new();
    for start in (0..=x.len().checked_sub(WINDOW)?).step_by(WINDOW / 2) {
        for ((to, from), w) in input.iter_mut().zip(&x[start..]).zip(&shape) {
            *to = from * w;
        }
        fft.process(&mut input, &mut output).ok()?;
        let bins: Vec<f32> = output.iter().map(|c| c.norm()).collect();
        let level = bins
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum::<f64>()
            .sqrt();
        frames.push((bins, level));
    }
    let loudest = frames.iter().map(|f| f.1).fold(0.0, f64::max);
    let mut mean = vec![0.0; WINDOW / 2 + 1];
    for (bins, level) in frames.iter().filter(|f| f.1 > loudest * 0.05) {
        for (m, &b) in mean.iter_mut().zip(bins) {
            *m += f64::from(b) / level;
        }
    }
    Some(mean)
}

fn cell_hz(cell: f64) -> f64 {
    440.0 * 2f64.powf((LOWEST_NOTE + cell / PER_SEMITONE as f64 - 69.0) / 12.0)
}

/// How far each pitch class stands out, relative to their mean, and whether the pitches share a tuning.
fn chroma(spectrum: &[f64], bin_hz: f64) -> Option<([f64; 12], bool)> {
    let at = |position: f64| {
        let k = position as usize;
        let t = position.fract();
        match (spectrum.get(k), spectrum.get(k + 1)) {
            (Some(a), Some(b)) => a * (1.0 - t) + b * t,
            _ => 0.0,
        }
    };
    let cells: Vec<f64> = (0..CELLS)
        .map(|i| {
            let edge = |by: f64| cell_hz(i as f64 + by) / bin_hz;
            let bins = edge(-0.5).ceil() as usize..edge(0.5).ceil() as usize;
            spectrum
                .get(bins)
                .unwrap_or(&[])
                .iter()
                .copied()
                .fold(at(edge(0.0)), f64::max)
        })
        .collect();
    let height: Vec<f64> = (0..CELLS)
        .map(|i| {
            if !(LOW_HZ..=HIGH_HZ).contains(&cell_hz(i as f64)) {
                return 0.0;
            }
            let mut near = cells[i.saturating_sub(AROUND)..(i + AROUND + 1).min(CELLS)].to_vec();
            let middle = near.len() / 2;
            let median = *near.select_nth_unstable_by(middle, f64::total_cmp).1;
            if median > 0.0 {
                (cells[i] / median - 1.0).max(0.0)
            } else {
                0.0
            }
        })
        .collect();
    let detuning = detuning(&height);
    let mut chroma = [0.0; 12];
    for (i, h) in height.iter().enumerate() {
        let note = LOWEST_NOTE + i as f64 / PER_SEMITONE as f64 - detuning.unwrap_or(0.0);
        for n in [note.floor(), note.floor() + 1.0] {
            let off = (note - n).abs() / 0.7;
            if off < 1.0 {
                chroma[(n as i64).rem_euclid(12) as usize] += h * (0.5 + 0.5 * (PI * off).cos());
            }
        }
    }
    let mean = chroma.iter().sum::<f64>() / 12.0;
    (mean > 0.0).then(|| (chroma.map(|c| c / mean - 1.0), detuning.is_some()))
}

/// Offset from A440 tuning in semitones, when the pitches agree on one.
fn detuning(height: &[f64]) -> Option<f64> {
    let (mut x, mut y) = (0.0, 0.0);
    for (i, h) in height.iter().enumerate() {
        let angle = TAU * (i % PER_SEMITONE) as f64 / PER_SEMITONE as f64;
        x += h * angle.cos();
        y += h * angle.sin();
    }
    let clear = x.hypot(y) > CLEAR_TUNING * height.iter().sum::<f64>();
    clear.then(|| y.atan2(x) / TAU)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval::compatible;
    use crate::store::REVIEW_BELOW;

    const RATE: u32 = 22_050;

    struct Noise(u32);

    impl Noise {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            f64::from(self.0) / f64::from(u32::MAX) * 2.0 - 1.0
        }
    }

    /// 150 BPM: a kick that falls from 200 to 45 Hz on every beat, hats between, a snare on 2 and 4.
    fn drums(seconds: usize) -> Vec<f32> {
        let rate = f64::from(RATE);
        let mut noise = Noise(1);
        let mut phase = 0.0;
        (0..seconds * RATE as usize)
            .map(|i| {
                let beat = i as f64 / rate / 0.4;
                let t = beat.fract() * 0.4;
                phase = if t < 1.0 / rate {
                    0.0
                } else {
                    phase + TAU * (45.0 + 155.0 * (-t * 25.0).exp()) / rate
                };
                let kick = 0.7 * phase.sin() * (-t * 12.0).exp();
                let hat = 0.15 * noise.next() * (-((t - 0.2).rem_euclid(0.4)) * 60.0).exp();
                let snare = if beat as usize % 2 == 1 { 0.3 } else { 0.0 };
                (kick + hat + snare * noise.next() * (-t * 25.0).exp()) as f32
            })
            .collect()
    }

    /// Four chords, 1.6 s each, in a loop: saw-like tones with a bass an octave below.
    fn song(tonic: usize, mode: Mode, pop: bool, cents: f64, seconds: usize) -> Vec<f32> {
        // Degrees of the roots and whether the chord is minor.
        let chords: [(usize, bool); 4] = match mode {
            Mode::Major if pop => [(0, false), (7, false), (9, true), (5, false)],
            Mode::Minor if pop => [(0, true), (8, false), (10, false), (0, true)],
            Mode::Major => [(0, false), (5, false), (7, false), (0, false)],
            Mode::Minor => [(0, true), (5, true), (7, true), (0, true)],
        };
        let mut x = drums(seconds);
        for (i, v) in x.iter_mut().enumerate() {
            let t = i as f64 / f64::from(RATE);
            let (root, minor) = chords[(t / 1.6) as usize % 4];
            let root = 48 + (tonic + root) % 12;
            for (note, level) in [
                (root - 12, 0.12),
                (root, 0.05),
                (root + if minor { 3 } else { 4 }, 0.05),
                (root + 7, 0.05),
            ] {
                let hz = 440.0 * 2f64.powf((note as f64 - 69.0 + cents / 100.0) / 12.0);
                for h in 1..=4 {
                    let h = f64::from(h);
                    *v += (level / h * (TAU * hz * h * t).sin()) as f32;
                }
            }
        }
        x
    }

    fn keys() -> impl Iterator<Item = (usize, Mode)> {
        (0..12).flat_map(|tonic| [(tonic, Mode::Major), (tonic, Mode::Minor)])
    }

    #[test]
    fn all_keys_are_found_under_drums_and_detuned() {
        let mut wrong = Vec::new();
        let mut unsure = Vec::new();
        for (tonic, mode) in keys() {
            for cents in [0.0, 40.0, -40.0] {
                let want = CamelotKey::from_pitch_class(tonic as u8, mode);
                match detect(&song(tonic, mode, false, cents, 7), RATE) {
                    Some((key, sure)) if key == want && sure >= REVIEW_BELOW => {}
                    Some((key, sure)) if key == want => unsure.push((want, cents, sure)),
                    found => wrong.push((want, cents, found)),
                }
            }
        }
        assert!(wrong.is_empty(), "wrong: {wrong:?}");
        assert!(unsure.len() <= 7, "right but unsure: {unsure:?}");
    }

    /// These loops share all their notes with a neighbour key, so a neighbour on the wheel is a fair answer.
    #[test]
    fn ambiguous_loops_stay_next_to_the_key() {
        for (tonic, mode) in keys() {
            let want = CamelotKey::from_pitch_class(tonic as u8, mode);
            let found = detect(&song(tonic, mode, true, 15.0, 7), RATE);
            assert!(
                found.is_some_and(|(key, _)| compatible(key, want)),
                "{want}: {found:?}"
            );
        }
    }

    #[test]
    fn drums_and_noise_alone_are_not_trusted() {
        let mut noise = Noise(7);
        let hiss = (0..20 * RATE).map(|_| noise.next() as f32 * 0.3).collect();
        for (name, x) in [("drums", drums(20)), ("noise", hiss)] {
            if let Some((key, sure)) = detect(&x, RATE) {
                assert!(sure < REVIEW_BELOW, "{name}: {key} {sure:.2}");
            }
        }
    }

    #[test]
    fn odd_input_does_not_panic() {
        assert_eq!(detect(&[], RATE), None);
        assert_eq!(detect(&[0.1; 1000], RATE), None);
        assert_eq!(detect(&vec![0.0; 20 * RATE as usize], RATE), None);
        for rate in [8_000, 22_050, 96_000, 192_000] {
            detect(&drums(5), rate);
        }
    }
}
