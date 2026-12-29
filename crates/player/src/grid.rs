//! Corrections of a beat grid by hand. Each gives a new grid, or `None` when it would make no sense.

use crate::track::Grid;

impl Grid {
    /// Later by `seconds`.
    pub fn shifted(&self, seconds: f64) -> Option<Self> {
        Self::new(self.bpm, self.in_track(self.first() + seconds))
    }

    /// Another tempo; the beat at `seconds` stays where it is.
    pub fn with_bpm(&self, bpm: f64, seconds: f64) -> Option<Self> {
        let new = Self::new(bpm, 0.0)?;
        Self::new(
            bpm,
            new.in_track(seconds - self.beats_at(seconds) * new.beat()),
        )
    }

    /// Half (0.5) or twice (2) as many beats; the first one stays.
    pub fn scaled(&self, by: f64) -> Option<Self> {
        Self::new(self.bpm * by, self.first())
    }

    /// Beat 1 of a bar is at `seconds`. The first one stays as near as it can to where it was.
    pub fn with_one_at(&self, seconds: f64) -> Option<Self> {
        let bar = 4.0 * self.beat();
        let bars = ((self.first() - seconds) / bar).round();
        Self::new(self.bpm, self.in_track(seconds + bars * bar))
    }

    /// The line nearest to `seconds`, with a line every `every` beats.
    pub fn nearest(&self, seconds: f64, every: f64) -> f64 {
        self.seconds_at((self.beats_at(seconds) / every).round() * every)
    }

    /// Moved on by whole bars until it is not before the start.
    fn in_track(&self, first: f64) -> f64 {
        if first < 0.0 {
            first.rem_euclid(4.0 * self.beat())
        } else {
            first
        }
    }
}

/// The tempo of at least 4 taps, in beats per minute: the median over all pairs, so that one bad tap does
/// no harm. Times in seconds, rising.
pub fn tapped(taps: &[f64]) -> Option<f64> {
    if taps.len() < 4 {
        return None;
    }
    let mut beats: Vec<f64> = Vec::new();
    for (i, a) in taps.iter().enumerate() {
        for (n, b) in taps[i + 1..].iter().enumerate() {
            beats.push((b - a) / (n + 1) as f64);
        }
    }
    beats.sort_by(f64::total_cmp);
    let bpm = 60.0 / beats[beats.len() / 2];
    (20.0..=400.0).contains(&bpm).then_some(bpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: Grid = Grid {
        bpm: 120.0,
        downbeat: 0.3,
    };

    /// How far `seconds` is from a line, in beats.
    fn off(g: Grid, seconds: f64) -> f64 {
        let b = g.beats_at(seconds);
        (b - b.round()).abs()
    }

    #[test]
    fn a_shift_moves_every_line_and_stays_in_the_track() {
        let g = GRID.shifted(0.001).unwrap();
        assert!((g.first() - 0.301).abs() < 1e-12);
        let g = GRID.shifted(-0.4).unwrap();
        assert!((g.first() - 1.9).abs() < 1e-9, "a whole bar later: {g:?}");
        assert!(GRID.shifted(f64::NAN).is_none());
    }

    #[test]
    fn another_tempo_keeps_the_beat_that_is_heard() {
        for (bpm, at) in [(120.01, 200.3), (119.9, 200.3), (121.0, 77.8)] {
            let g = GRID.with_bpm(bpm, at).unwrap();
            assert_eq!(g.bpm, bpm);
            assert!(off(g, at) < 1e-6, "{bpm}: {}", off(g, at));
            assert!(g.first() >= 0.0);
            // Also the same beat of the bar.
            let bar = |g: Grid| g.beats_at(at).round().rem_euclid(4.0);
            assert_eq!(bar(g), bar(GRID));
        }
        assert!(GRID.with_bpm(0.0, 1.0).is_none());
        assert!(GRID.with_bpm(401.0, 1.0).is_none());
        assert!(GRID.scaled(0.1).is_none());
        assert_eq!(GRID.scaled(2.0).unwrap().first(), GRID.first());
    }

    #[test]
    fn beat_one_is_where_it_was_said() {
        let g = GRID.with_one_at(100.4).unwrap();
        let beats = g.beats_at(100.4);
        assert!((beats / 4.0 - (beats / 4.0).round()).abs() < 1e-9);
        assert!((g.first() - GRID.first()).abs() <= 1.0 + 1e-9);
        assert!((GRID.nearest(0.62, 1.0) - 0.8).abs() < 1e-9);
        assert!((GRID.nearest(0.62, 0.5) - 0.55).abs() < 1e-9);
    }

    #[test]
    fn taps_give_the_tempo_and_a_bad_one_does_no_harm() {
        let beat = 60.0 / 150.0;
        let mut taps: Vec<f64> = (0..8).map(|i| 5.0 + f64::from(i) * beat).collect();
        assert!((tapped(&taps).unwrap() - 150.0).abs() < 1e-6);
        taps[3] += 0.06;
        assert!((tapped(&taps).unwrap() - 150.0).abs() < 1.0);
        assert!(tapped(&taps[..3]).is_none());
        assert!(tapped(&[1.0, 1.0, 1.0, 1.0]).is_none());
    }
}
