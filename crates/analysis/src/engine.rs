//! The detectors, fed with the same decoded samples: two for tempo and grid, our own for the key.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use dj_organizer_core::{
    CamelotKey,
    structure::{Structure, structure},
    wave::{self, Column, Levels},
};

use crate::AnalysisError;
use crate::keys::tag_key;
use crate::loudness::{self, Loudness};
use crate::tone;

/// Tempo range half and double readings are folded into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    pub min: f64,
    pub max: f64,
}

impl Default for Range {
    fn default() -> Self {
        Self {
            min: 80.0,
            max: 200.0,
        }
    }
}

impl Range {
    /// Narrower than one octave would leave tempos with no place to fold to.
    pub fn check(self) -> Result<Self, AnalysisError> {
        if self.min.is_finite()
            && self.max.is_finite()
            && self.min > 0.0
            && self.max >= 2.0 * self.min
        {
            Ok(self)
        } else {
            Err(AnalysisError::Input(format!(
                "BPM range {}-{}: the maximum must be at least twice the minimum",
                self.min, self.max
            )))
        }
    }
}

pub fn fold(mut bpm: f64, range: Range) -> f64 {
    if !(bpm.is_finite() && bpm > 0.0) {
        return 0.0;
    }
    while bpm < range.min {
        bpm *= 2.0;
    }
    while bpm > range.max {
        bpm /= 2.0;
    }
    bpm
}

/// What one detector found.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Estimate {
    /// 0 when no tempo was found.
    pub bpm: f64,
    pub bpm_confidence: f64,
    pub key: Option<CamelotKey>,
    pub key_confidence: f64,
    /// Beat 1 of the first whole bar, in ms from the start of the decoded stream.
    pub first_beat_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Both {
    pub stratum: Estimate,
    pub beatgrid: Estimate,
    /// From our own detector, with its confidence. The keys of the other two are only for `eval`.
    pub key: Option<(CamelotKey, f64)>,
    /// 0 to 1, comparable only within one engine version.
    pub energy: f64,
    /// From the file's key tag, only to compare with.
    pub tag_key: Option<CamelotKey>,
    /// The small waveform, see `dj_organizer_core::wave`.
    pub wave: Vec<Column>,
    pub loudness: Loudness,
    pub sound: Sound,
}

/// The levels of a track, to find its parts in as soon as the grid is known.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sound {
    pub blocks: Vec<Levels>,
    /// Seconds of a block.
    pub step: f64,
    /// Where the first block is on the time line of the grid, in seconds.
    pub start: f64,
}

impl Sound {
    /// `first`: a beat 1, in seconds.
    pub fn structure(&self, bpm: f64, first: f64) -> Structure {
        structure(&self.blocks, self.step, bpm, first - self.start).later(self.start)
    }
}

/// Columns of the stored waveform.
pub const WAVE_COLUMNS: usize = 300;
pub const WAVE_BYTES: usize = WAVE_COLUMNS * size_of::<Column>();

pub fn analyze_file(path: &Path, range: Range) -> Result<Both, AnalysisError> {
    // A decoder panic on a broken file must not end the whole run.
    catch_unwind(AssertUnwindSafe(|| {
        let audio =
            stratum_dsp::decode_file(path).map_err(|e| AnalysisError::Audio(e.to_string()))?;
        let mut both = analyze_samples(audio.samples, audio.sample_rate, range)?;
        // Grid positions follow rekordbox's time line, which is what the player uses.
        let shift = info_frame_ms(path);
        for e in [&mut both.stratum, &mut both.beatgrid] {
            if let Some(first) = &mut e.first_beat_ms {
                *first += shift;
            }
        }
        both.sound.start = shift / 1000.0;
        both.tag_key = tag_key(path);
        both.loudness = loudness::measure(path).unwrap_or_default();
        Ok(both)
    }))
    .unwrap_or_else(|_| {
        Err(AnalysisError::Audio(
            "the analyser crashed on this file".into(),
        ))
    })
}

/// rekordbox plays the frame with the LAME tag as silence, the decoder leaves it out: the
/// length of that frame in ms, or 0. Measured on the test stick (plans/analysis-eval.md).
pub fn info_frame_ms(path: &Path) -> f64 {
    let is_mp3 = path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("mp3"));
    if is_mp3 {
        lame_frame(path).unwrap_or(0.0)
    } else {
        0.0
    }
}

fn lame_frame(path: &Path) -> Option<f64> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 10];
    file.read_exact(&mut head).ok()?;
    let start = if head.starts_with(b"ID3") {
        let size = head[6..]
            .iter()
            .fold(0u64, |n, &b| n << 7 | u64::from(b & 0x7f));
        10 + size + if head[5] & 0x10 != 0 { 10 } else { 0 }
    } else {
        0
    };
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut data = Vec::new();
    file.take(8192).read_to_end(&mut data).ok()?;
    // Frame sync of a layer III header with a real sample rate.
    let at = data
        .windows(3)
        .position(|w| w[0] == 0xff && w[1] & 0xe6 == 0xe2 && w[2] & 0x0c != 0x0c)?;
    let version = data[at + 1] >> 3 & 3;
    let rates = [44_100.0, 48_000.0, 32_000.0];
    let rate = rates[usize::from(data[at + 2] >> 2 & 3)];
    let (rate, samples) = match version {
        3 => (rate, 1152.0),
        2 => (rate / 2.0, 576.0),
        0 => (rate / 4.0, 576.0),
        _ => return None,
    };
    let frame = &data[at..data.len().min(at + 250)];
    let find = |tag: &[u8]| frame.windows(tag.len()).position(|w| w == tag);
    let info = find(b"Xing").or_else(|| find(b"Info"))?;
    (info < 40 && find(b"LAME").is_some()).then(|| samples * 1000.0 / rate)
}

pub fn analyze_samples(
    mut samples: Vec<f32>,
    rate: u32,
    range: Range,
) -> Result<Both, AnalysisError> {
    if samples.len() < rate as usize * 10 || rate < 8_000 {
        return Err(AnalysisError::Audio("less than 10 seconds of audio".into()));
    }
    samples
        .iter_mut()
        .filter(|s| !s.is_finite())
        .for_each(|s| *s = 0.0);
    if samples.iter().all(|s| s.abs() < 1e-4) {
        return Err(AnalysisError::Audio("the file is silent".into()));
    }
    let sound = Sound {
        blocks: wave::of_mono(samples.iter().copied(), rate),
        step: wave::block(rate) as f64 / f64::from(rate),
        start: 0.0,
    };
    let key = tone::detect(&samples, rate);
    let stratum = stratum(&samples, rate, range)?;
    let bass = bass_share(&samples, rate);
    let onsets = onset_strength(&samples, rate);
    let track = beatgrid::Track::new(samples.clone(), samples, f64::from(rate));
    let second = beatgrid::analysis::analyze(
        &track,
        beatgrid::TempoRange {
            min: range.min,
            max: range.max,
        },
    );
    let beatgrid = Estimate {
        bpm: fold(second.bpm, range),
        bpm_confidence: second.beat_confidence,
        key: second.key.parse().ok(),
        key_confidence: second.key_confidence,
        first_beat_ms: (second.bpm > 0.0).then_some(second.grid_start * 1000.0),
    };
    let unit = |v: f64, lo: f64, hi: f64| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let energy = 0.5 * unit(second.lufs.unwrap_or(-70.0), -18.0, -3.0)
        + 0.25 * unit(onsets, 0.0, 0.5)
        + 0.25 * unit(bass, 0.0, 0.8);
    Ok(Both {
        stratum,
        beatgrid,
        key,
        energy,
        tag_key: None,
        wave: wave::columns(&sound.blocks, WAVE_COLUMNS),
        loudness: Loudness::default(),
        sound,
    })
}

fn stratum(samples: &[f32], rate: u32, range: Range) -> Result<Estimate, AnalysisError> {
    let mut config = stratum_dsp::AnalysisConfig::default();
    config.tempo.min_bpm = range.min as f32;
    config.tempo.max_bpm = range.max as f32;
    // Agreed with rekordbox more often than the default profiles (plans/analysis-eval.md).
    config.key.templates = stratum_dsp::TemplateSet::KrumhanslKessler;
    let r = stratum_dsp::analyze_audio(samples, rate, &config)
        .map_err(|e| AnalysisError::Audio(e.to_string()))?;
    Ok(Estimate {
        bpm: fold(f64::from(r.bpm), range),
        bpm_confidence: f64::from(r.bpm_confidence),
        key: r.key.and_then(|k| k.alphanumeric().parse().ok()),
        key_confidence: f64::from(r.key_confidence),
        first_beat_ms: r
            .beat_grid
            .downbeats
            .first()
            .map(|&t| f64::from(t) * 1000.0),
    })
}

/// Share of the signal's energy below about 150 Hz.
fn bass_share(samples: &[f32], rate: u32) -> f64 {
    let a = (-std::f64::consts::TAU * 150.0 / f64::from(rate)).exp();
    let (mut low, mut low_sum, mut sum) = (0.0f64, 0.0f64, 0.0f64);
    for &s in samples {
        low = a * low + (1.0 - a) * f64::from(s);
        low_sum += low * low;
        sum += f64::from(s) * f64::from(s);
    }
    if sum > 0.0 { low_sum / sum } else { 0.0 }
}

/// Mean rise in loudness between 23 ms frames: higher with more and harder attacks.
fn onset_strength(samples: &[f32], rate: u32) -> f64 {
    let frame = (rate as usize / 43).max(1);
    let levels: Vec<f64> = samples
        .chunks_exact(frame)
        .map(|c| {
            let e: f64 = c.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
            (1.0 + 1000.0 * (e / frame as f64).sqrt()).ln()
        })
        .collect();
    let rises: f64 = levels.windows(2).map(|w| (w[1] - w[0]).max(0.0)).sum();
    rises / levels.len().max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    /// A kick on every beat, a louder and lower one on beat 1 (first at `bar1` seconds), an A minor chord under it.
    fn synth(bpm: f64, bar1: f64, seconds: f64) -> Vec<f32> {
        let sr = f64::from(RATE);
        let beat = 60.0 / bpm;
        let tau = std::f64::consts::TAU;
        let mut x: Vec<f32> = (0..(seconds * sr) as usize)
            .map(|i| {
                let t = i as f64 / sr;
                [220.0, 261.63, 329.63, 110.0]
                    .iter()
                    .map(|f| (tau * f * t).sin() as f32 * 0.04)
                    .sum()
            })
            .collect();
        for k in 0.. {
            let t0 = bar1 + f64::from(k) * beat;
            if t0 >= seconds {
                break;
            }
            let (amp, f) = if k % 4 == 0 {
                (0.9, 55.0)
            } else {
                (0.45, 70.0)
            };
            let start = (t0 * sr) as usize;
            for j in 0..(0.12 * sr) as usize {
                let t = j as f64 / sr;
                if let Some(v) = x.get_mut(start + j) {
                    *v += (amp * (tau * f * t).sin() * (-t * 30.0).exp()) as f32;
                }
            }
        }
        x
    }

    /// Distance in ms from `a` to the nearest point of the grid through `b` with step `period`.
    fn off(a_ms: f64, b_s: f64, period_s: f64) -> f64 {
        let d = (a_ms / 1000.0 - b_s).rem_euclid(period_s);
        d.min(period_s - d) * 1000.0
    }

    #[test]
    fn click_tracks_give_tempo_beat_and_key() {
        for (bpm, bar1) in [(128.0, 1.0), (150.0, 0.5)] {
            let both = analyze_samples(synth(bpm, bar1, 60.0), RATE, Range::default()).unwrap();
            let (name, e) = ("beatgrid", &both.beatgrid);
            {
                assert!((e.bpm - bpm).abs() < 0.1, "{name} {bpm}: got {}", e.bpm);
                let beat = 60.0 / bpm;
                let first = e.first_beat_ms.unwrap();
                assert!(
                    off(first, bar1, beat) < 40.0,
                    "{name} {bpm}: beat at {first} ms"
                );
            }
            assert!((both.stratum.bpm - bpm).abs() < 0.5, "stratum {bpm}");
            let first = both.beatgrid.first_beat_ms.unwrap();
            assert!(
                off(first, bar1, 240.0 / bpm) < 40.0,
                "{bpm}: bar at {first} ms"
            );
            assert_eq!(both.beatgrid.key, "8A".parse().ok(), "{bpm}");
            assert_eq!(both.key.map(|k| k.0), "8A".parse().ok(), "{bpm}");
            assert_eq!(both.wave.len(), WAVE_COLUMNS);
            assert!(both.wave.iter().any(|c| c[0] > 100 && c[1] > 60));
            assert_eq!(both.loudness, Loudness::default(), "no file, no figure");
        }
    }

    /// An MP3 frame holding an encoder tag, behind an ID3 tag.
    fn mp3_head(encoder: &[u8]) -> Vec<u8> {
        let mut bytes = b"ID3\x04\0\0\0\0\0\x05abcde".to_vec();
        let mut frame = vec![0u8; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        frame[36..40].copy_from_slice(b"Info");
        frame[156..156 + encoder.len()].copy_from_slice(encoder);
        bytes.extend(frame);
        bytes
    }

    #[test]
    fn a_lame_info_frame_counts_as_audio() {
        let dir = tempfile::tempdir().unwrap();
        let ms = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            info_frame_ms(&path)
        };
        assert!((ms("a.mp3", &mp3_head(b"LAME3.100")) - 1152.0 / 44.1).abs() < 1e-9);
        assert_eq!(ms("b.mp3", &mp3_head(b"Lavc58.13")), 0.0);
        assert_eq!(ms("c.wav", &mp3_head(b"LAME3.100")), 0.0);
        assert_eq!(ms("d.mp3", b"ID3"), 0.0);
        assert_eq!(ms("e.mp3", b"\xff\xfb"), 0.0);
    }

    #[test]
    fn folding() {
        let r = Range::default();
        assert_eq!(fold(70.0, r), 140.0);
        assert_eq!(fold(300.0, r), 150.0);
        assert_eq!(fold(150.0, r), 150.0);
        assert_eq!(fold(0.0, r), 0.0);
        assert_eq!(fold(f64::NAN, r), 0.0);
        assert!(
            Range {
                min: 100.0,
                max: 150.0
            }
            .check()
            .is_err()
        );
        assert!(Range::default().check().is_ok());
    }

    #[test]
    fn silence_and_stubs_are_errors() {
        let r = Range::default();
        assert!(analyze_samples(vec![0.0; RATE as usize * 20], RATE, r).is_err());
        assert!(analyze_samples(vec![0.5; 100], RATE, r).is_err());
        let dir = tempfile::tempdir().unwrap();
        let broken = dir.path().join("broken.mp3");
        std::fs::write(&broken, b"not audio at all").unwrap();
        assert!(analyze_file(&broken, r).is_err());
    }
}
