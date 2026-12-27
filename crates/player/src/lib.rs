//! Two decks and the preview of a set's transitions. Everything audible comes out of
//! [`Engine::render`], which needs no sound device.

mod automix;
mod control;
mod decode;
mod device;
mod dsp;
mod engine;
pub mod plan;
mod track;
mod voice;

pub use automix::{MixStatus, TrackSource};
pub use control::{Alarm, DeckView, Player, Seat, Speaker, Stream, View};
pub use decode::{Decoded, decode};
pub use device::SoundCard;
pub use engine::{Command, Engine, Loaded, MixPhase, Program, Shared, engine};
pub use track::{Grid, MAX_FRAMES, Track, WAVE_COLUMNS};
