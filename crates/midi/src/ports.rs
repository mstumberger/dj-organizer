//! The controllers that are plugged in, also those that come later.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant},
};

use crate::{Message, Parser};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortInfo {
    /// Good until it is unplugged.
    pub id: String,
    /// The same when it is plugged in again.
    pub name: String,
}

/// Takes the bytes of one port, on a thread of the system.
pub type Sink = Box<dyn FnMut(&[u8]) + Send>;

/// Open until dropped.
pub trait Connection: Send {}

/// The MIDI inputs of the system, or a stand-in for tests.
pub trait Ports: Send + Sync {
    fn list(&self) -> Vec<PortInfo>;
    fn open(&self, port: &PortInfo, sink: Sink) -> Result<Box<dyn Connection>, String>;
}

/// No MIDI at all.
pub struct NoPorts;

impl Ports for NoPorts {
    fn list(&self) -> Vec<PortInfo> {
        Vec::new()
    }
    fn open(&self, _: &PortInfo, _: Sink) -> Result<Box<dyn Connection>, String> {
        Err("There is no MIDI here.".into())
    }
}

/// The real ones. Only listens.
#[derive(Default)]
pub struct SystemPorts {
    /// Kept to look for new controllers, so that the system does not get a new client each time.
    looking: Mutex<Option<midir::MidiInput>>,
}

const CLIENT: &str = "dj-organizer";

impl Connection for midir::MidiInputConnection<()> {}

/// ALSA puts "client:port" numbers at the end, which change with every plugging in.
fn stable(name: &str) -> String {
    let (start, end) = name.rsplit_once(' ').unwrap_or((name, ""));
    let number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let name = match end.split_once(':') {
        Some((a, b)) if number(a) && number(b) => start,
        _ => name,
    };
    // A device chooses its name: no control characters, not endless.
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

impl Ports for SystemPorts {
    fn list(&self) -> Vec<PortInfo> {
        let mut looking = locked(&self.looking);
        if looking.is_none() {
            *looking = midir::MidiInput::new(CLIENT).ok();
        }
        let Some(input) = &*looking else {
            return Vec::new();
        };
        let ports = input.ports();
        let named = ports.iter().filter_map(|p| {
            let name = stable(&input.port_name(p).ok()?);
            // The system's own loop, not a controller.
            (!name.starts_with("Midi Through")).then(|| PortInfo { id: p.id(), name })
        });
        named.collect()
    }

    fn open(&self, port: &PortInfo, mut sink: Sink) -> Result<Box<dyn Connection>, String> {
        let mut input = midir::MidiInput::new(CLIENT).map_err(|e| e.to_string())?;
        input.ignore(midir::Ignore::All);
        let found = input
            .find_port_by_id(&port.id)
            .ok_or("It was unplugged again.")?;
        input
            .connect(&found, "controls", move |_, bytes, ()| sink(bytes), ())
            .map(|c| Box::new(c) as Box<dyn Connection>)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PortView {
    pub name: String,
    /// Something came in just now.
    pub active: bool,
    /// Why it cannot be used.
    pub problem: Option<String>,
}

struct Open {
    name: String,
    heard: Arc<Mutex<Option<Instant>>>,
    connection: Result<Box<dyn Connection>, String>,
}

type Handler = Arc<dyn Fn(&str, &Message) + Send + Sync>;

/// Keeps every controller open.
pub struct Hub {
    ports: Box<dyn Ports>,
    handler: Handler,
    open: Mutex<HashMap<String, Open>>,
}

const LIGHT: Duration = Duration::from_millis(250);

fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Hub {
    /// `handler` gets the name of the port and the message, on the thread of the port.
    pub fn new(
        ports: Box<dyn Ports>,
        handler: impl Fn(&str, &Message) + Send + Sync + 'static,
    ) -> Self {
        Self {
            ports,
            handler: Arc::new(handler),
            open: Mutex::default(),
        }
    }

    /// Opens what is new and lets go of what is gone.
    pub fn refresh(&self) {
        let found = self.ports.list();
        let mut open = locked(&self.open);
        // Taken out first and dropped at the end: closing waits for the port's thread.
        let gone: Vec<Open> = open
            .extract_if(|id, o| !found.iter().any(|p| p.id == *id && p.name == o.name))
            .map(|(_, o)| o)
            .collect();
        for port in found {
            if open.contains_key(&port.id) {
                continue;
            }
            let heard = Arc::new(Mutex::new(None));
            let (light, handler) = (heard.clone(), self.handler.clone());
            let (name, mut parser) = (port.name.clone(), Parser::default());
            let sink: Sink = Box::new(move |bytes| {
                parser.feed(bytes, |m| {
                    *locked(&light) = Some(Instant::now());
                    handler(&name, &m);
                });
            });
            let connection = self.ports.open(&port, sink);
            open.insert(
                port.id,
                Open {
                    name: port.name,
                    heard,
                    connection,
                },
            );
        }
        drop(open);
        drop(gone);
    }

    pub fn view(&self) -> Vec<PortView> {
        let mut all: Vec<PortView> = locked(&self.open)
            .values()
            .map(|o| PortView {
                name: o.name.clone(),
                active: locked(&o.heard).is_some_and(|t| t.elapsed() < LIGHT),
                problem: o.connection.as_ref().err().cloned(),
            })
            .collect();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        all
    }

    pub fn count(&self) -> usize {
        locked(&self.open).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default, Clone)]
    struct Fake {
        plugged: Arc<Mutex<Vec<PortInfo>>>,
        sinks: Arc<Mutex<HashMap<String, Sink>>>,
    }
    struct Plug(Fake, String);
    impl Connection for Plug {}
    impl Drop for Plug {
        fn drop(&mut self) {
            locked(&self.0.sinks).remove(&self.1);
        }
    }
    impl Ports for Fake {
        fn list(&self) -> Vec<PortInfo> {
            locked(&self.plugged).clone()
        }
        fn open(&self, port: &PortInfo, sink: Sink) -> Result<Box<dyn Connection>, String> {
            if port.name == "Busy" {
                return Err("busy".into());
            }
            locked(&self.sinks).insert(port.id.clone(), sink);
            Ok(Box::new(Plug(self.clone(), port.id.clone())))
        }
    }

    fn port(id: &str, name: &str) -> PortInfo {
        PortInfo {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn controllers_come_and_go() {
        let fake = Fake::default();
        let got = Arc::new(Mutex::new(Vec::new()));
        let seen = got.clone();
        let hub = Hub::new(Box::new(fake.clone()), move |port, m| {
            locked(&seen).push((port.to_owned(), m.value));
        });
        hub.refresh();
        assert_eq!(hub.count(), 0);
        *locked(&fake.plugged) = vec![
            port("20:0", "Knobs"),
            port("24:0", "Pads"),
            port("1", "Busy"),
        ];
        hub.refresh();
        hub.refresh();
        let say = |id: &str, bytes: &[u8]| (locked(&fake.sinks).get_mut(id).unwrap())(bytes);
        say("20:0", &[0xb0, 1]);
        say("24:0", &[0x90, 5, 100]);
        say("20:0", &[77]);
        let want = [("Pads".to_owned(), 100), ("Knobs".to_owned(), 77)];
        assert_eq!(*locked(&got), want);
        let view = hub.view();
        assert_eq!(view[0].problem.as_deref(), Some("busy"));
        assert!(view[1].active && view[2].active);
        // Unplugged, then again under another number.
        *locked(&fake.plugged) = vec![port("28:0", "Knobs")];
        hub.refresh();
        assert_eq!(locked(&fake.sinks).keys().collect::<Vec<_>>(), ["28:0"]);
        assert!(!hub.view()[0].active);
    }

    #[test]
    fn names_stay_the_same_when_plugged_in_again() {
        let korg = "nanoKONTROL2:nanoKONTROL2 MIDI 1";
        assert_eq!(stable(&format!("{korg} 20:0")), korg);
        assert_eq!(stable("X:Y 128:0"), stable("X:Y 24:0"));
        assert_eq!(stable("DJ Mixer"), "DJ Mixer");
        assert_eq!(stable("bad\u{1b}[2J\n 1:"), "bad[2J 1:");
        assert_eq!(stable(""), "");
        assert_eq!(stable(&"x".repeat(9999)).len(), 64);
    }
}
