//! MIDI controllers: finds them, reads what they send and remembers what each knob and button is for.
//! What comes in is untrusted: any bytes are taken without a panic, and nothing is sent.

mod bindings;
mod learn;
mod message;
mod ports;
mod turn;

pub use bindings::{Binding, Book, How};
pub use learn::{Learned, Learner, Want};
pub use message::{Kind, Message, Parser, Source};
pub use ports::{Connection, Hub, NoPorts, PortInfo, PortView, Ports, Sink, SystemPorts};
pub use turn::{Move, Pickup, Reader};
