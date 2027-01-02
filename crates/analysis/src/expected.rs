//! The tempo range the user expects of the music.

use crate::{AnalysisError, Range};

/// A tempo from `from` to `to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Expected {
    from: f64,
    to: f64,
}

impl Default for Expected {
    fn default() -> Self {
        let Range { min, max } = Range::default();
        Self { from: min, to: max }
    }
}

impl Expected {
    pub fn new(from: f64, to: f64) -> Result<Self, AnalysisError> {
        if 20.0 <= from && from < to && to <= 400.0 {
            Ok(Self { from, to })
        } else {
            Err(AnalysisError::Input(format!(
                "BPM range {from}-{to}: give two tempos from 20 to 400, the lower one first"
            )))
        }
    }

    /// Where the detectors look and what half and double readings are folded into. A range narrower
    /// than an octave would leave some tempos with no place, so the octave around its middle is used.
    pub fn search(self) -> Range {
        if self.to >= 2.0 * self.from {
            Range {
                min: self.from,
                max: self.to,
            }
        } else {
            let middle = (self.from * self.to).sqrt();
            Range {
                min: middle / std::f64::consts::SQRT_2,
                max: middle * std::f64::consts::SQRT_2,
            }
        }
    }

    /// The review note for a tempo outside the range. The tempo itself is kept: bent into the range
    /// it would give a wrong grid, and a mix would drift without a warning.
    pub fn note(self, bpm: f64) -> Option<String> {
        // To the tenth that is shown.
        let shown = (bpm * 10.0).round() / 10.0;
        (bpm > 0.0 && (shown < self.from || shown > self.to)).then(|| {
            format!(
                "bpm: {shown:.1} is outside the expected {}-{}",
                self.from, self.to
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fold;

    #[test]
    fn half_and_double_readings_come_into_a_narrow_range() {
        let e = Expected::new(145.0, 165.0).unwrap();
        let range = e.search();
        assert!((range.max / range.min - 2.0).abs() < 1e-9);
        for bpm in [77.5, 155.0, 310.0] {
            assert!((fold(bpm, range) - 155.0).abs() < 1e-9, "{bpm}");
        }
        assert_eq!(e.note(fold(155.0, range)), None);
    }

    #[test]
    fn a_tempo_outside_the_range_is_kept_and_noted() {
        let e = Expected::new(145.0, 165.0).unwrap();
        assert_eq!(fold(128.0, e.search()), 128.0);
        assert_eq!(
            e.note(128.0).as_deref(),
            Some("bpm: 128.0 is outside the expected 145-165")
        );
        // What rounds into the range is in it, and no tempo is another note's business.
        assert_eq!(e.note(144.98), None);
        assert_eq!(e.note(165.02), None);
        assert_eq!(e.note(0.0), None);
    }

    #[test]
    fn an_octave_or_wider_is_used_as_it_is() {
        for (from, to) in [(80.0, 160.0), (80.0, 200.0), (20.0, 400.0)] {
            let range = Expected::new(from, to).unwrap().search();
            assert_eq!((range.min, range.max), (from, to));
        }
        assert_eq!(Expected::default().search(), Range::default());
        let narrower = Expected::new(80.0, 159.0).unwrap().search();
        assert!(narrower.max > 159.0 && narrower.min < 80.0);
    }

    #[test]
    fn ranges_that_make_no_sense_are_refused() {
        for (from, to) in [
            (19.9, 100.0),
            (100.0, 100.0),
            (160.0, 140.0),
            (100.0, 401.0),
            (f64::NAN, 100.0),
            (100.0, f64::INFINITY),
        ] {
            assert!(Expected::new(from, to).is_err(), "{from}-{to}");
        }
        assert!(Expected::new(20.0, 400.0).is_ok());
    }
}
