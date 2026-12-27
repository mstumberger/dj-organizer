//! Integrated loudness (ITU-R BS.1770) and true peak, from the file's own channels. The detectors
//! only get a mono mix, on which wide stereo reads too quiet and a peak is too low. The file is
//! decoded once more, packet by packet, so no second copy of the track is held.

use std::fs::File;
use std::path::Path;

use symphonia::core::codecs::{CodecParameters, audio::AudioDecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// `None` for what has no value, as silence.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Loudness {
    pub lufs: Option<f64>,
    /// In dBTP.
    pub peak_db: Option<f64>,
}

/// Taps of one phase of the 4 times oversampling.
const TAPS: usize = 12;

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn next(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// The two filters of the standard, made for this rate from their analogue prototypes.
fn k_weighting(rate: f64) -> [Biquad; 2] {
    let tan = |hz: f64| (std::f64::consts::PI * hz / rate).tan();
    let shelf = {
        let (gain, q) = (3.999_843_853_973_347, 0.707_175_236_955_419_6);
        let k = tan(1_681.974_450_955_533);
        let vh = 10f64.powf(gain / 20.0);
        let vb = vh.powf(0.499_666_774_154_541_6);
        let a0 = 1.0 + k / q + k * k;
        Biquad {
            b: [
                (vh + vb * k / q + k * k) / a0,
                2.0 * (k * k - vh) / a0,
                (vh - vb * k / q + k * k) / a0,
            ],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    };
    let pass = {
        let q = 0.500_327_037_323_877_3;
        let k = tan(38.135_470_876_024_44);
        let a0 = 1.0 + k / q + k * k;
        Biquad {
            b: [1.0, -2.0, 1.0],
            a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
            z: [0.0; 2],
        }
    };
    [shelf, pass]
}

/// A windowed sinc for the three places between two samples.
fn oversampling() -> [[f64; TAPS]; 3] {
    std::array::from_fn(|phase| {
        let shift = (phase + 1) as f64 / 4.0;
        let taps: [f64; TAPS] = std::array::from_fn(|i| {
            let t = i as f64 - (TAPS / 2 - 1) as f64 - shift;
            let x = std::f64::consts::PI * t;
            x.sin() / x * (0.5 + 0.5 * (x / (TAPS / 2) as f64).cos())
        });
        let sum: f64 = taps.iter().sum();
        taps.map(|t| t / sum)
    })
}

struct Channel {
    filters: [Biquad; 2],
    last: [f64; TAPS],
}

struct Meter {
    channels: Vec<Channel>,
    taps: [[f64; TAPS]; 3],
    /// Samples of 100 ms, how many of the current step are in, its sum of squares.
    step: usize,
    filled: usize,
    sum: f64,
    steps: Vec<f64>,
    peak: f64,
}

impl Meter {
    fn new(rate: u32, channels: usize) -> Self {
        let channel = || Channel {
            filters: k_weighting(f64::from(rate)),
            last: [0.0; TAPS],
        };
        Self {
            channels: (0..channels).map(|_| channel()).collect(),
            taps: oversampling(),
            step: (rate as usize / 10).max(1),
            filled: 0,
            sum: 0.0,
            steps: Vec::new(),
            peak: 0.0,
        }
    }

    fn frame(&mut self, frame: &[f32]) {
        let mono = self.channels.len() == 1;
        for (c, &x) in self.channels.iter_mut().zip(frame) {
            let x = if x.is_finite() { f64::from(x) } else { 0.0 };
            c.last.copy_within(1.., 0);
            c.last[TAPS - 1] = x;
            self.peak = self.peak.max(x.abs());
            for phase in &self.taps {
                let between: f64 = phase.iter().zip(&c.last).map(|(t, x)| t * x).sum();
                self.peak = self.peak.max(between.abs());
            }
            let y = c.filters.iter_mut().fold(x, |x, f| f.next(x));
            // A mono file plays on both speakers, so it counts twice.
            self.sum += y * y * if mono { 2.0 } else { 1.0 };
        }
        self.filled += 1;
        if self.filled == self.step {
            self.steps.push(self.sum / self.step as f64);
            (self.filled, self.sum) = (0, 0.0);
        }
    }

    /// Blocks of 400 ms every 100 ms, gated at -70 LUFS and then 10 LU under their mean.
    fn finish(self) -> Loudness {
        let blocks: Vec<f64> = self
            .steps
            .windows(4)
            .map(|w| w.iter().sum::<f64>() / 4.0)
            .collect();
        let lufs = |power: f64| -0.691 + 10.0 * power.log10();
        let gated = |min: f64| {
            let loud: Vec<f64> = blocks
                .iter()
                .copied()
                .filter(|p| *p > 0.0 && lufs(*p) > min)
                .collect();
            (!loud.is_empty()).then(|| loud.iter().sum::<f64>() / loud.len() as f64)
        };
        let integrated = gated(-70.0)
            .and_then(|mean| gated(lufs(mean) - 10.0))
            .map(lufs);
        Loudness {
            lufs: integrated.filter(|v| v.is_finite()),
            peak_db: Some(20.0 * self.peak.log10()).filter(|v| v.is_finite()),
        }
    }
}

/// `None` when the file cannot be read.
pub fn measure(path: &Path) -> Option<Loudness> {
    let file = File::open(path).ok()?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            MediaSourceStream::new(Box::new(file), Default::default()),
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .ok()?;
    let track = format.first_track_known_codec(TrackType::Audio)?;
    let id = track.id;
    let Some(CodecParameters::Audio(params)) = track.codec_params.clone() else {
        return None;
    };
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
        .ok()?;
    let mut meter = None;
    let mut samples: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(_) => return None,
        };
        if packet.track_id != id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(sound) => {
                let channels = sound.spec().channels().count().max(1);
                let meter =
                    meter.get_or_insert_with(|| Meter::new(sound.spec().rate(), channels.min(2)));
                sound.copy_to_vec_interleaved(&mut samples);
                for frame in samples.chunks_exact(channels) {
                    meter.frame(frame);
                }
            }
            // A broken packet adds nothing.
            Err(Error::DecodeError(_) | Error::IoError(_)) => {}
            Err(_) => return None,
        }
    }
    meter.map(Meter::finish)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// A float WAV of the given channels.
    fn wav(path: &Path, channels: &[Vec<f32>]) {
        let n = channels.len() as u16;
        let bytes = (channels[0].len() * channels.len() * 4) as u32;
        let mut out = b"RIFF".to_vec();
        out.extend((36 + bytes).to_le_bytes());
        out.extend(b"WAVEfmt \x10\0\0\0\x03\0");
        out.extend(n.to_le_bytes());
        out.extend(RATE.to_le_bytes());
        out.extend((RATE * u32::from(n) * 4).to_le_bytes());
        out.extend((n * 4).to_le_bytes());
        out.extend(b"\x20\0data");
        out.extend(bytes.to_le_bytes());
        for i in 0..channels[0].len() {
            for c in channels {
                out.extend(c[i].to_le_bytes());
            }
        }
        std::fs::write(path, out).unwrap();
    }

    fn sine(hz: f64, db: f64, phase: f64) -> Vec<f32> {
        let amp = 10f64.powf(db / 20.0);
        (0..RATE * 3)
            .map(|i| {
                let t = f64::from(i) / f64::from(RATE);
                (amp * (std::f64::consts::TAU * hz * t + phase).sin()) as f32
            })
            .collect()
    }

    fn noise(mut seed: u32) -> Vec<f32> {
        (0..RATE * 3)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed as f32 / u32::MAX as f32 - 0.5) * 0.4
            })
            .collect()
    }

    fn of(channels: &[Vec<f32>]) -> Loudness {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        wav(&path, channels);
        measure(&path).unwrap()
    }

    #[test]
    fn a_stereo_sine_reads_its_level() {
        let x = sine(997.0, -20.0, 0.0);
        let read = of(&[x.clone(), x.clone()]);
        assert!((read.lufs.unwrap() + 20.0).abs() < 0.1, "{read:?}");
        assert!((read.peak_db.unwrap() + 20.0).abs() < 0.1, "{read:?}");
        // One channel alone is played on both.
        assert!((of(&[x]).lufs.unwrap() + 20.0).abs() < 0.1);
    }

    /// What the detector's own figure, from the mono mix, gets wrong.
    #[test]
    fn wide_stereo_is_measured_from_both_channels() {
        let (l, r) = (noise(1), noise(987_654));
        let mono: Vec<f32> = l.iter().zip(&r).map(|(l, r)| (l + r) / 2.0).collect();
        let from_mix = |x: &Vec<f32>| {
            let track = beatgrid::Track::new(x.clone(), x.clone(), f64::from(RATE));
            beatgrid::analysis::loudness(&track).unwrap()
        };
        let same = of(&[l.clone(), l.clone()]).lufs.unwrap();
        assert!((same - from_mix(&l)).abs() < 0.05, "correlated: {same}");
        let wide = of(&[l, r]).lufs.unwrap();
        let off = wide - from_mix(&mono);
        assert!((off - 3.0).abs() < 0.2, "uncorrelated: {off}");
    }

    #[test]
    fn the_peak_is_between_the_samples_and_per_channel() {
        // A quarter of the rate, sampled beside its peaks: every sample is 3 dB under it.
        let x = sine(12_000.0, -6.0, std::f64::consts::FRAC_PI_4);
        assert!(x.iter().all(|v| v.abs() < 0.36));
        let read = of(&[x.clone(), vec![0.0; x.len()]]);
        assert!((read.peak_db.unwrap() + 6.0).abs() < 0.3, "{read:?}");
        // Opposite channels cancel in a mono mix, not here.
        let inverted: Vec<f32> = x.iter().map(|v| -v).collect();
        assert!(of(&[x, inverted]).peak_db.unwrap() > -6.5);
    }

    #[test]
    fn silence_and_broken_files_have_no_value() {
        let silent = vec![0.0; RATE as usize];
        assert_eq!(of(&[silent.clone(), silent]), Loudness::default());
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.mp3");
        std::fs::write(&path, b"not audio").unwrap();
        assert_eq!(measure(&path), None);
        assert_eq!(measure(&dir.path().join("none.wav")), None);
    }
}
