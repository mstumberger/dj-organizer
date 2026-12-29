//! Makes tracks whose arrangement is known. Also used by the tests of the player.

/// `text`: parts like "16p 32kbh", a number of bars and what plays in them: k kick on every beat, K on every other
/// one, b bass between the beats, d a bass that holds on, h hats, p a pad. "/" fades the part in and "\" out.
/// The first part starts at `first` seconds, silence before it.
pub fn track(text: &str, bpm: f64, first: f64, gain: f64, rate: u32) -> Vec<f32> {
    let (sr, beat) = (f64::from(rate), 60.0 / bpm);
    let tau = std::f64::consts::TAU;
    let mut bars: Vec<(&str, f64, f64)> = Vec::new();
    for part in text.split_whitespace() {
        let digits = part.find(|c: char| !c.is_ascii_digit()).unwrap();
        let count: usize = part[..digits].parse().unwrap();
        let plays = &part[digits..];
        for i in 0..count {
            let (a, b) = (i as f64 / count as f64, (i + 1) as f64 / count as f64);
            bars.push(match plays.chars().last() {
                Some('/') => (plays, a, b),
                Some('\\') => (plays, 1.0 - a, 1.0 - b),
                _ => (plays, 1.0, 1.0),
            });
        }
    }
    let mut noise = 1u32;
    let total = first + bars.len() as f64 * 4.0 * beat;
    (0..(total * sr) as usize)
        .map(|i| {
            let t = i as f64 / sr - first;
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let hiss = f64::from(noise) / f64::from(u32::MAX) * 2.0 - 1.0;
            let beats = t / beat;
            let Some((plays, a, b)) = bars.get((beats / 4.0) as usize).filter(|_| t >= 0.0) else {
                return 0.0;
            };
            let has = |c| plays.contains(c);
            let (number, place) = (beats as usize, beats.fract() * beat);
            let mut x = 0.0;
            if has('k') || has('K') && number.is_multiple_of(2) {
                x += 0.8 * (tau * 55.0 * place).sin() * (-place * 14.0).exp();
                x += 0.1 * hiss * (-place * 200.0).exp();
            }
            let sixteenth = beats.fract() * 4.0;
            if has('b') && sixteenth >= 1.0 {
                x += 0.35 * (tau * 75.0 * t).sin() * (1.0 - 0.5 * sixteenth.fract());
            }
            if has('d') {
                x += 0.5 * (tau * 65.0 * t).sin();
            }
            if has('h') && (2.0..2.5).contains(&sixteenth) {
                x += 0.12 * hiss;
            }
            if has('p') {
                let slow = 0.8 + 0.2 * (tau * 0.13 * t).sin();
                x += 0.05
                    * slow
                    * [330.0, 415.0, 494.0]
                        .map(|f| (tau * f * t).sin())
                        .iter()
                        .sum::<f64>();
            }
            let level = a + (b - a) * (beats / 4.0).fract();
            (x * level * gain) as f32
        })
        .collect()
}
