//! A set whose transitions stay in key. It rises in BPM and energy, or follows a drawn wish. Pure logic, no I/O.

mod guide;
mod judge;
mod keys;
mod plan;
mod relax;
mod routes;
mod search;

use std::collections::BTreeMap;

use dj_organizer_core::CamelotKey;
use serde::{Deserialize, Serialize};

pub use judge::{Alternative, Gap, alternatives, check, fits, follow};
pub use plan::{MOST_PICKED, played, rise};
pub use relax::{Blocked, Fix, Place, Why, relax};
pub use search::{build, build_even, build_until};

pub(crate) const EPS: f64 = 1e-9;

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub artist: String,
    pub bpm: f64,
    pub key: CamelotKey,
    /// Any scale: only the order within the pool counts.
    pub energy: f64,
    pub duration_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Tracks(usize),
    Minutes(f64),
}

/// A point of a drawn curve.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    /// Place in the set, 0 to 1.
    pub at: f64,
    pub value: f64,
}

/// The flow the user drew. An empty curve asks for nothing: BPM and energy then rise all the way.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Wish {
    pub bpm: Vec<Point>,
    /// 1 to 10.
    pub energy: Vec<Point>,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub length: Length,
    /// The ends of a steady rise. Not used with a BPM curve.
    pub start_bpm: Option<f64>,
    pub end_bpm: Option<f64>,
    /// Largest BPM rise from one track to the next, in percent.
    pub max_step: f64,
    pub first: Option<i64>,
    pub last: Option<i64>,
    /// Position (from 1) to track id.
    pub locks: BTreeMap<usize, i64>,
    /// Tracks that must be in the set; the search chooses their places.
    pub around: Vec<i64>,
    pub master_tempo: bool,
    pub seed: u64,
    pub wish: Wish,
    /// Seconds a track is played, up to where the next one comes in. None: the whole track.
    pub each: Option<f64>,
    /// Tracks with a time of their own.
    pub times: BTreeMap<i64, f64>,
    /// Tracks of earlier tries, once for each try: others are taken where that is possible.
    pub tired: Vec<i64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            length: Length::Tracks(10),
            start_bpm: None,
            end_bpm: None,
            max_step: 3.0,
            first: None,
            last: None,
            locks: BTreeMap::new(),
            around: Vec::new(),
            master_tempo: true,
            seed: 0,
            wish: Wish::default(),
            each: None,
            times: BTreeMap::new(),
            tired: Vec::new(),
        }
    }
}

/// The allowed key moves, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Same,
    Switch,
    Up2,
    Semitone,
    Down,
}

impl Move {
    pub(crate) const ALL: [Self; 6] = [
        Self::Up,
        Self::Same,
        Self::Switch,
        Self::Up2,
        Self::Semitone,
        Self::Down,
    ];

    pub(crate) fn target(self, from: CamelotKey) -> CamelotKey {
        match self {
            Self::Up => from.step(1),
            Self::Same => from,
            Self::Switch => from.relative(),
            Self::Up2 => from.step(2),
            Self::Semitone => from.step(7),
            Self::Down => from.step(-1),
        }
    }

    pub fn between(from: CamelotKey, to: CamelotKey) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.target(from) == to)
    }

    pub fn targets(from: CamelotKey) -> [CamelotKey; 6] {
        Self::ALL.map(|m| m.target(from))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Up => "+1",
            Self::Same => "same key",
            Self::Switch => "A/B switch",
            Self::Up2 => "+2 energy jump",
            Self::Semitone => "+7, a semitone up",
            Self::Down => "-1, a step down",
        }
    }

    pub(crate) fn cost(self) -> f64 {
        match self {
            Self::Up => 0.0,
            Self::Same => 0.3,
            Self::Switch => 0.6,
            Self::Up2 => 1.0,
            Self::Semitone => 1.2,
            Self::Down => 6.0,
        }
    }

    pub(crate) fn jump(self) -> bool {
        matches!(self, Self::Up2 | Self::Semitone)
    }
}

/// Energy jumps (+2 and +7) a set of `n` tracks may hold.
pub fn jump_limit(n: usize) -> usize {
    (n.saturating_sub(1) / 5).max(1)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub id: i64,
    /// The BPM the track is played at.
    pub bpm: f64,
    /// The key heard at that BPM.
    pub key: CamelotKey,
    /// 1 to 10 within the pool.
    pub energy: u8,
    /// Why it follows the track before; empty for the first.
    pub reason: String,
    /// How long it is played, up to where the next track comes in.
    pub seconds: f64,
    /// The middle of its place in the set, 0 to 1.
    pub at: f64,
    /// What the drawn curves ask for here.
    pub wish_bpm: Option<f64>,
    pub wish_energy: Option<f64>,
    /// What is wrong with the step from the track before; empty when nothing is.
    pub problem: String,
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum BuildError {
    #[error("the set needs {need} tracks and only {have} have a BPM and a key")]
    NotEnoughTracks { need: usize, have: usize },
    #[error("{0}")]
    Invalid(String),
    /// A newer request took over.
    #[error("the search was stopped")]
    Stopped,
    #[error("the picked tracks cannot all be in one set")]
    Around,
    #[error("{}", no_path(*position, *after, need_keys, *bpm_min, *bpm_max))]
    NoPath {
        /// The first position that could not be filled, from 1.
        position: usize,
        /// Key and BPM of the track before it.
        after: Option<(CamelotKey, f64)>,
        need_keys: Vec<CamelotKey>,
        bpm_min: f64,
        bpm_max: f64,
    },
}

fn no_path(
    position: usize,
    after: Option<(CamelotKey, f64)>,
    keys: &[CamelotKey],
    min: f64,
    max: f64,
) -> String {
    let bpm = if max.is_finite() {
        format!("{min:.1} to {max:.1} BPM")
    } else {
        format!("at least {min:.1} BPM")
    };
    match after {
        None => format!("no track can open the set: missing one at {bpm}"),
        Some((key, from)) => {
            let keys: Vec<String> = keys.iter().map(ToString::to_string).collect();
            format!(
                "no track can follow at position {position} (after {key}, {from:.1} BPM): missing one in {} at {bpm}",
                keys.join(", ")
            )
        }
    }
}

/// The semitones a track is shifted when played at `played` instead of `native` BPM without Master Tempo.
pub fn semitones(native: f64, played: f64) -> i32 {
    (12.0 * (played / native).log2()).round() as i32
}
