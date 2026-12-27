//! How much of a processor core the audio callback needs. Renders to memory, without a sound device.
//! With files as arguments it also says how long decoding takes and what the tracks weigh.

use std::{f64::consts::TAU, path::Path, sync::Arc, sync::atomic::AtomicBool, time::Instant};

use dj_organizer_player::{Command, Grid, Loaded, Track, decode, engine};

const RATE: u32 = 48_000;
const FRAMES: usize = 480;

fn made_up(bpm: f64) -> Arc<Track> {
    let frames = (0..44_100 * 90)
        .map(|i| {
            let t = f64::from(i) / 44_100.0;
            let kick = (TAU * 55.0 * t).sin() * (-(t * bpm / 60.0).fract() * 6.0).exp();
            [((0.6 * kick + 0.2 * (TAU * 330.0 * t).sin()) * 32_000.0) as i16; 2]
        })
        .collect();
    Arc::new(Track::new(0, frames, 44_100, Grid::new(bpm, 0.0), false))
}

fn main() {
    for path in std::env::args_os().skip(1) {
        let start = Instant::now();
        match decode(Path::new(&path), &AtomicBool::new(false)) {
            Ok(d) => {
                let decoded = start.elapsed();
                let t = Track::new(0, d.frames, d.rate, None, d.cut);
                println!(
                    "{:.0} s of sound, {:.1} MB: decoded in {decoded:.2?}, measured in {:.2?}",
                    t.seconds(),
                    t.bytes() as f64 / 1e6,
                    start.elapsed() - decoded
                );
            }
            Err(why) => println!("{why}"),
        }
    }
    for lock in [true, false] {
        let (mut engine, mut send, _done, _) = engine(RATE);
        for (d, bpm) in [(0, 128.0), (1, 133.0)] {
            let l = Loaded::new(made_up(bpm), RATE, d as u64 + 1);
            for c in [
                Command::Load(d, l),
                Command::KeyLock(d, lock),
                Command::Tempo(d, 1.04),
                Command::Play(d),
            ] {
                assert!(send.push(c).is_ok());
            }
        }
        let mut out = [0.0f32; FRAMES * 2];
        let mut times: Vec<f64> = (0..60 * RATE as usize / FRAMES)
            .map(|_| {
                let start = Instant::now();
                engine.render(&mut out);
                start.elapsed().as_secs_f64()
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let slot = FRAMES as f64 / f64::from(RATE);
        println!(
            "two decks, key lock {lock}: {:.2}% of a core, 99.9% of the 10 ms callbacks under {:.0} us, slowest {:.0} us",
            times.iter().sum::<f64>() / (slot * times.len() as f64) * 100.0,
            times[times.len() * 999 / 1000] * 1e6,
            times[times.len() - 1] * 1e6
        );
    }
}
