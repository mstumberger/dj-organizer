//! How long a search takes in a large library: cargo run --release -p dj-organizer-setbuild --example speed

use std::{collections::BTreeMap, time::Instant};

use dj_organizer_core::{CamelotKey, Mode};
use dj_organizer_setbuild::{
    Length, Options, Point, Track, Wish, alternatives, build, build_even, relax,
};

fn main() {
    let mut random = 7u64;
    let mut below = |n: u64| {
        random = random
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (random >> 33) % n
    };
    let pool: Vec<Track> = (0..23_000)
        .map(|id| Track {
            id,
            artist: format!("artist {}", below(4000)),
            // As in a library of hard techno: most between 145 and 160.
            bpm: 145.0 + (below(150) + below(100)) as f64 / 10.0 - 5.0,
            key: CamelotKey::new(
                1 + below(12) as u8,
                if below(4) == 0 {
                    Mode::Major
                } else {
                    Mode::Minor
                },
            )
            .unwrap_or_else(|| CamelotKey::from_pitch_class(0, Mode::Minor)),
            energy: below(1_000_000) as f64,
            duration_s: 200.0 + below(200) as f64,
        })
        .collect();
    let curve = |points: &[(f64, f64)]| {
        points
            .iter()
            .map(|&(at, value)| Point { at, value })
            .collect::<Vec<_>>()
    };
    let steady = Options {
        length: Length::Tracks(20),
        ..Options::default()
    };
    let drawn = Options {
        wish: Wish {
            bpm: curve(&[(0.0, 145.0), (0.5, 158.0), (1.0, 146.0)]),
            energy: curve(&[(0.0, 2.0), (0.5, 10.0), (1.0, 3.0)]),
        },
        ..steady.clone()
    };
    let set: Vec<i64> = build(&pool, &drawn)
        .map(|s| s.iter().map(|s| s.id).collect())
        .unwrap_or_default();
    let kept = Options {
        locks: [2, 8, 15].iter().map(|&p| (p, set[p - 1])).collect(),
        tired: set.clone(),
        seed: 1,
        ..drawn.clone()
    };
    // The fastest of the pool early and a slow one right after it.
    let fastest = pool.iter().max_by(|a, b| a.bpm.total_cmp(&b.bpm));
    let slowest = pool.iter().min_by(|a, b| a.bpm.total_cmp(&b.bpm));
    let mut blocked = drawn.clone();
    if let (Some(a), Some(b)) = (fastest, slowest) {
        blocked.locks = BTreeMap::from([(8, a.id), (10, b.id)]);
    }
    let long = Options {
        length: Length::Tracks(100),
        ..drawn.clone()
    };
    let around = |opts: &Options, count: i64| Options {
        around: (1..=count).map(|i| i * 1789).collect(),
        ..opts.clone()
    };
    for (name, opts) in [
        ("steady rise, 20 tracks", &steady),
        ("drawn, 20 tracks", &drawn),
        ("drawn, 3 kept, others changed", &kept),
        ("drawn, 100 tracks", &long),
        ("drawn, no way through", &blocked),
        ("steady, around 5", &around(&steady, 5)),
        ("drawn, around 5", &around(&drawn, 5)),
        ("drawn, around 12", &around(&drawn, 12)),
    ] {
        let start = Instant::now();
        let found = build_even(&pool, opts, &|| false).is_ok();
        println!(
            "{name}: {} in {:.2} s",
            if found { "found" } else { "nothing" },
            start.elapsed().as_secs_f64()
        );
    }
    let start = Instant::now();
    let fixes = relax(&pool, &blocked, &|| false).map_or(0, |b| b.fixes.len());
    println!("{fixes} ways out in {:.2} s", start.elapsed().as_secs_f64());
    let start = Instant::now();
    let count = alternatives(&pool, &drawn, &set, 7, 10).map_or(0, |a| a.len());
    println!(
        "{count} alternatives in {:.2} s",
        start.elapsed().as_secs_f64()
    );
}
