//! Made-up tracks and a small rig around the engine. Nothing here makes a sound.

use std::{f64::consts::TAU, sync::Arc};

use dj_organizer_player::{Command, Engine, Grid, Shared, Track, engine};

pub const RATE: u32 = 48_000;

pub fn track(
    rate: u32,
    seconds: f64,
    grid: Option<(f64, f64)>,
    f: impl Fn(f64) -> f64,
) -> Arc<Track> {
    let frames = (0..(seconds * f64::from(rate)) as usize)
        .map(|i| [(f(i as f64 / f64::from(rate)).clamp(-1.0, 1.0) * 32767.0) as i16; 2])
        .collect();
    let grid = grid.and_then(|(bpm, first)| Grid::new(bpm, first));
    Arc::new(Track::new(1, frames, rate, grid, false))
}

/// A short click on every beat, twice as loud on beat 1 of a bar.
pub fn click(t: f64, bpm: f64, first: f64) -> f64 {
    let beat = (t - first) * bpm / 60.0;
    if beat < -1e-6 {
        return 0.0;
    }
    let into = (beat - (beat + 1e-6).floor()) * 60.0 / bpm;
    let loud = if ((beat + 1e-6).floor() as i64) % 4 == 0 {
        0.8
    } else {
        0.4
    };
    if into < 0.004 {
        loud * (TAU * 1500.0 * into).cos() * (1.0 - into / 0.004)
    } else {
        0.0
    }
}

pub fn clicks(rate: u32, seconds: f64, bpm: f64, first: f64) -> Arc<Track> {
    track(rate, seconds, Some((bpm, first)), |t| click(t, bpm, first))
}

pub fn sine(rate: u32, seconds: f64, hz: f64) -> Arc<Track> {
    track(rate, seconds, Some((120.0, 0.0)), |t| {
        0.5 * (TAU * hz * t).sin()
    })
}

pub struct Rig {
    pub engine: Engine,
    pub send: rtrb::Producer<Command>,
    pub done: rtrb::Consumer<dj_organizer_player::Loaded>,
    pub shared: Arc<Shared>,
    serial: u64,
}

impl Rig {
    pub fn new() -> Self {
        let (engine, send, done, shared) = engine(RATE);
        Self {
            engine,
            send,
            done,
            shared,
            serial: 0,
        }
    }

    pub fn loaded(&mut self, t: &Arc<Track>) -> dj_organizer_player::Loaded {
        self.serial += 1;
        dj_organizer_player::Loaded::new(t.clone(), RATE, self.serial)
    }

    pub fn load(&mut self, d: usize, t: &Arc<Track>) {
        let l = self.loaded(t);
        self.send(Command::Load(d, l));
    }

    pub fn send(&mut self, c: Command) {
        assert!(self.send.push(c).is_ok());
    }

    /// The left channel, rendered in odd pieces as a device would.
    pub fn run(&mut self, seconds: f64) -> Vec<f32> {
        let mut out = vec![0.0f32; (seconds * f64::from(RATE)) as usize * 2];
        for part in out.chunks_mut(2 * 441) {
            self.engine.render(part);
            while self.done.pop().is_ok() {}
        }
        assert!(out.iter().all(|x| x.is_finite() && x.abs() <= 1.0));
        out.as_chunks::<2>().0.iter().map(|x| x[0]).collect()
    }
}

/// Seconds and height of every click.
pub fn onsets(x: &[f32]) -> Vec<(f64, f32)> {
    let top = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    let mut out: Vec<(f64, f32)> = Vec::new();
    let mut i = 0;
    while i < x.len() {
        if x[i].abs() > 0.15 * top {
            let end = (i + 400).min(x.len());
            let height = x[i..end].iter().fold(0.0f32, |m, v| m.max(v.abs()));
            out.push((i as f64 / f64::from(RATE), height));
            i += RATE as usize / 8;
        } else {
            i += 1;
        }
    }
    out
}

pub fn rms(x: &[f32]) -> f64 {
    (x.iter().map(|v| f64::from(*v).powi(2)).sum::<f64>() / x.len().max(1) as f64).sqrt()
}

/// Mean frequency from the upward zero crossings.
pub fn pitch(x: &[f32]) -> f64 {
    let ups: Vec<f64> = x
        .windows(2)
        .enumerate()
        .filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0)
        .map(|(i, w)| i as f64 + f64::from(-w[0] / (w[1] - w[0])))
        .collect();
    (ups.len() - 1) as f64 * f64::from(RATE) / (ups[ups.len() - 1] - ups[0])
}
