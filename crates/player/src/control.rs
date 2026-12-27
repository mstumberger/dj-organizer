//! The calm side of the player: opens and closes the device, sends commands, reads positions.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{
            AtomicBool, AtomicU64,
            Ordering::{Acquire, Relaxed},
        },
        mpsc,
    },
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer};

use crate::{
    automix::{MixStatus, Mixer, TrackSource},
    engine::{Command, Engine, Loaded, MixPhase, Program, Shared, engine},
    plan::Transition,
    track::Track,
};

/// A paused player gives the device back after this long.
const IDLE: Duration = Duration::from_secs(5);
/// The callback takes a command in within a few hundredths of a second.
const ANSWER: Duration = Duration::from_millis(200);

/// Something that can play; the sound card, or a stand-in for tests.
pub trait Speaker: Send + Sync {
    /// Calls `seat.render` from its own thread until the stream is dropped. An error is text for
    /// the user.
    fn open(&self, seat: Seat) -> Result<Box<dyn Stream>, String>;
}

/// Plays until dropped. Dropping it must also drop the seat.
pub trait Stream: Send {}

/// The engine on loan to a speaker. It goes back to the player when this is dropped.
pub struct Seat {
    engine: Option<Engine>,
    home: mpsc::Sender<Engine>,
    alarm: Alarm,
}

impl Seat {
    /// Before the first `render`.
    pub fn set_rate(&mut self, rate: u32) {
        if let Some(e) = &mut self.engine {
            e.set_rate(rate);
        }
    }
    /// Left and right in turn.
    pub fn render(&mut self, out: &mut [f32]) {
        match &mut self.engine {
            Some(e) => e.render(out),
            None => out.fill(0.0),
        }
    }
    pub fn alarm(&self) -> Alarm {
        self.alarm.clone()
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        if let Some(e) = self.engine.take() {
            let _ = self.home.send(e);
        }
    }
}

/// How a speaker says that it is gone.
#[derive(Clone, Default)]
pub struct Alarm {
    raised: Arc<AtomicBool>,
    why: Arc<Mutex<Option<String>>>,
}

impl Alarm {
    pub fn raise(&self, why: String) {
        locked(&self.why).get_or_insert(why);
        self.raised.store(true, Relaxed);
    }
    fn take(&self) -> Option<String> {
        self.raised
            .swap(false, Relaxed)
            .then(|| locked(&self.why).take())
            .flatten()
    }
}

pub(crate) fn locked<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeckView {
    /// Changes with every load; 0 when empty.
    pub serial: u64,
    pub seconds: f64,
    pub tempo: f64,
    pub playing: bool,
    pub synced: bool,
    pub key_lock: bool,
    pub gain: f32,
    pub eq: [f32; 3],
    pub level: f32,
}

#[derive(Debug, Clone)]
pub struct View {
    pub decks: [DeckView; 2],
    pub crossfader: f32,
    pub mix: Option<MixStatus>,
    /// Said once.
    pub problem: Option<String>,
}

struct Inner {
    shared: Arc<Shared>,
    sent: u64,
    commands: Producer<Command>,
    done: Consumer<Loaded>,
    /// The engine while no device is open.
    engine: Option<Engine>,
    returned: mpsc::Receiver<Engine>,
    home: mpsc::Sender<Engine>,
    stream: Option<Box<dyn Stream>>,
    rate: u32,
    /// What is on the decks, without keeping it in memory.
    tracks: HashMap<u64, Weak<Track>>,
    alarm: Alarm,
    problem: Option<String>,
    quiet_since: Option<Instant>,
}

pub struct Player {
    speaker: Box<dyn Speaker>,
    shared: Arc<Shared>,
    inner: Mutex<Inner>,
    mixer: Mutex<Option<Mixer>>,
    serial: AtomicU64,
}

impl Player {
    /// Opens nothing yet: the device is used from the first play on.
    pub fn new(speaker: Box<dyn Speaker>) -> Self {
        let (engine, commands, done, shared) = engine(48_000);
        let (home, returned) = mpsc::channel();
        Self {
            speaker,
            shared: shared.clone(),
            inner: Mutex::new(Inner {
                shared,
                sent: 0,
                commands,
                done,
                rate: engine.rate(),
                engine: Some(engine),
                returned,
                home,
                stream: None,
                tracks: HashMap::new(),
                alarm: Alarm::default(),
                problem: None,
                quiet_since: None,
            }),
            mixer: Mutex::new(None),
            serial: AtomicU64::new(0),
        }
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.shared
    }

    fn serial(&self) -> u64 {
        self.serial.fetch_add(1, Relaxed) + 1
    }

    /// `d` is 0 or 1. Gives the serial of the load.
    pub fn load(&self, d: usize, track: &Arc<Track>) -> Result<u64, String> {
        self.stop_mix();
        let mut inner = locked(&self.inner);
        let l = inner.ready(self.serial(), track);
        let serial = l.serial;
        inner.send(Command::Load(d, l))?;
        Ok(serial)
    }

    /// The track on a deck, with the serial of its load.
    pub fn on_deck(&self, d: usize) -> Option<(u64, Arc<Track>)> {
        let serial = self.shared.decks[d].serial.load(Relaxed);
        let track = locked(&self.inner).tracks.get(&serial)?.upgrade()?;
        Some((serial, track))
    }

    /// A command for the decks by hand; a running mix has to be stopped first.
    pub fn send(&self, command: Command) -> Result<(), String> {
        if self.mixing() && !matches!(command, Command::Master(_) | Command::Stop) {
            return Err("Stop the mix preview first.".into());
        }
        let mut inner = locked(&self.inner);
        if matches!(command, Command::Play(_)) {
            self.open(&mut inner)?;
        }
        inner.send(command)
    }

    /// Ends the mix and all sound.
    pub fn stop(&self) {
        self.stop_mix();
        // Only fails when the callback hangs; then there is no sound to stop.
        let _ = locked(&self.inner).send(Command::Stop);
    }

    /// Stops and empties both decks.
    pub fn clear(&self) {
        self.stop();
        let mut inner = locked(&self.inner);
        for d in [0, 1] {
            let _ = inner.send(Command::Unload(d));
        }
    }

    pub fn mixing(&self) -> bool {
        locked(&self.mixer).as_ref().is_some_and(Mixer::running)
    }

    /// Plays the transitions of `source`, from the one after track `from` on.
    pub fn start_mix(
        self: &Arc<Self>,
        source: Box<dyn TrackSource>,
        from: usize,
        whole: bool,
    ) -> Result<(), String> {
        if source.count() < 2 {
            return Err("A mix needs at least two tracks.".into());
        }
        self.stop();
        self.open(&mut locked(&self.inner))?;
        let old = locked(&self.mixer).replace(Mixer::start(self.clone(), source, from, whole));
        drop(old);
        Ok(())
    }

    /// To another transition: 1 is the next one, -1 the one before.
    pub fn step_mix(&self, by: i32) -> Result<(), String> {
        match locked(&self.mixer).as_ref().filter(|m| m.running()) {
            Some(m) => {
                m.step(by);
                Ok(())
            }
            None => Err("No mix preview is running.".into()),
        }
    }

    fn stop_mix(&self) {
        // Taken out first: the mixer's thread uses the player while it ends.
        let mixer = locked(&self.mixer).take();
        if mixer.is_some() {
            drop(mixer);
            let _ = locked(&self.inner).send(Command::Stop);
        }
    }

    pub(crate) fn send_transition(
        &self,
        transition: Transition,
        outgoing: Option<&Arc<Track>>,
        incoming: &Arc<Track>,
    ) -> Result<u64, String> {
        let mut inner = locked(&self.inner);
        let outgoing = outgoing.map(|t| inner.ready(self.serial(), t));
        let incoming = inner.ready(self.serial(), incoming);
        let serial = self.serial();
        inner.send(Command::Mix(Program {
            serial,
            transition,
            outgoing,
            incoming,
        }))?;
        Ok(serial)
    }

    pub(crate) fn send_mix_end(&self) -> Result<(), String> {
        locked(&self.inner).send(Command::MixEnd)
    }

    /// Whether the device is still there. Closes one that is gone.
    pub(crate) fn check(&self) -> bool {
        let mut inner = locked(&self.inner);
        inner.empty_queue();
        if let Some(why) = inner.alarm.take() {
            inner.close();
            inner.problem.get_or_insert(why);
        }
        inner.stream.is_some()
    }

    pub fn view(&self) -> View {
        if !self.check() && self.mixing() {
            self.stop_mix();
        }
        let mut inner = locked(&self.inner);
        if self.shared.playing() || self.shared.mix_phase() != MixPhase::Off || self.mixing() {
            inner.quiet_since = None;
        } else if inner.stream.is_some()
            && inner.quiet_since.get_or_insert_with(Instant::now).elapsed() > IDLE
        {
            inner.close();
        }
        let f = |a: &std::sync::atomic::AtomicU32| f32::from_bits(a.load(Relaxed));
        let decks = [0, 1].map(|d| {
            let d = &self.shared.decks[d];
            DeckView {
                serial: d.serial.load(Relaxed),
                seconds: f64::from_bits(d.seconds.load(Relaxed)),
                tempo: f64::from_bits(d.tempo.load(Relaxed)),
                playing: d.playing.load(Relaxed),
                synced: d.synced.load(Relaxed),
                key_lock: d.key_lock.load(Relaxed),
                gain: f(&d.gain),
                eq: [0, 1, 2].map(|i| f(&d.eq[i])),
                level: f(&d.level),
            }
        });
        View {
            decks,
            crossfader: f(&self.shared.crossfader),
            problem: inner.problem.take(),
            mix: locked(&self.mixer).as_ref().map(Mixer::status),
        }
    }

    fn open(&self, inner: &mut Inner) -> Result<(), String> {
        if let Some(why) = inner.alarm.take() {
            inner.close();
            inner.problem = Some(why);
        }
        if inner.stream.is_some() {
            return Ok(());
        }
        inner.alarm = Alarm::default();
        inner.quiet_since = None;
        if inner.engine.is_none() {
            inner.engine = inner.returned.try_recv().ok();
        }
        if inner.engine.is_none() {
            return Err("The sound device does not answer. Restart dj-organizer.".into());
        }
        let seat = Seat {
            engine: inner.engine.take(),
            home: inner.home.clone(),
            alarm: inner.alarm.clone(),
        };
        match self.speaker.open(seat) {
            Ok(stream) => {
                inner.stream = Some(stream);
                Ok(())
            }
            Err(why) => {
                inner.take_back();
                Err(why)
            }
        }
    }
}

impl Inner {
    fn ready(&mut self, serial: u64, track: &Arc<Track>) -> Loaded {
        self.tracks.retain(|_, t| t.strong_count() > 0);
        self.tracks.insert(serial, Arc::downgrade(track));
        // The engine makes it anew if the device turns out to have another rate.
        Loaded::new(track.clone(), self.rate, serial)
    }

    fn send(&mut self, command: Command) -> Result<(), String> {
        self.empty_queue();
        self.commands
            .push(command)
            .map_err(|_| "The sound device does not answer.".to_owned())?;
        self.sent += 1;
        if let Some(e) = &mut self.engine {
            e.take_commands();
            self.empty_queue();
        }
        // So that a look at the decks right after this shows what it did.
        let start = Instant::now();
        while self.shared.taken.load(Acquire) < self.sent && start.elapsed() < ANSWER {
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// Frees the tracks the engine is done with.
    fn empty_queue(&mut self) {
        while self.done.pop().is_ok() {}
    }

    fn close(&mut self) {
        self.stream = None;
        self.take_back();
    }

    /// The engine after its stream is gone, silent, with its tracks still on the decks.
    fn take_back(&mut self) {
        self.quiet_since = None;
        if let Ok(mut e) = self.returned.recv_timeout(Duration::from_secs(3)) {
            e.take_commands();
            e.halt();
            self.rate = e.rate();
            self.engine = Some(e);
        }
        self.empty_queue();
    }
}
