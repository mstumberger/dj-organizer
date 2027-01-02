//! The calm side of the player: opens and closes the device, sends commands, reads positions.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{
            AtomicBool, AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, SeqCst},
        },
        mpsc,
    },
    time::{Duration, Instant},
};

use rtrb::{Consumer, Producer};

use crate::{
    automix::{MixStatus, Mixer, TrackSource},
    engine::{Command, Engine, Loaded, MixPhase, Program, Shared, engine},
    plan::{Style, Transition},
    track::{Grid, Track},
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
    /// How long from now until the last frame of the next `render` is heard.
    pub fn due_in(&mut self, wait: Duration) {
        if let Some(e) = &mut self.engine {
            e.due_in(wait);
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
    /// Where the listener is now: `seconds` is ahead of that by what the device holds.
    pub heard: f64,
    pub grid: Option<Grid>,
    /// The loop that runs, or the last one.
    pub looped: Option<LoopView>,
    pub loop_in: Option<f64>,
    pub click: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoopView {
    pub start: f64,
    pub end: f64,
    /// 0 when it was set without a grid.
    pub beats: f64,
    pub on: bool,
}

#[derive(Debug, Clone)]
pub struct View {
    pub decks: [DeckView; 2],
    pub crossfader: f32,
    pub master: f32,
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
    style: Mutex<Style>,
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
            style: Mutex::default(),
            serial: AtomicU64::new(0),
        }
    }

    pub(crate) fn shared(&self) -> &Shared {
        &self.shared
    }

    fn serial(&self) -> u64 {
        self.serial.fetch_add(1, Relaxed) + 1
    }

    /// `d` is 0 or 1. Gives the serial of the load. A running mix ends; the other deck plays on.
    pub fn load(&self, d: usize, track: &Arc<Track>) -> Result<u64, String> {
        self.leave_mix();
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
        self.post(command)?;
        self.wait();
        Ok(())
    }

    /// The same without waiting until it is done.
    pub fn post(&self, command: Command) -> Result<(), String> {
        if self.mixing()
            && !matches!(
                command,
                Command::Master(_) | Command::Curve(_) | Command::Stop
            )
        {
            return Err("Stop the mix preview first.".into());
        }
        let mut inner = locked(&self.inner);
        if matches!(command, Command::Play(_)) {
            self.open(&mut inner)?;
        }
        inner.push(command)
    }

    /// So that a look at the decks right after a command shows what it did. Without the lock, which a
    /// controller may need meanwhile.
    fn wait(&self) {
        let sent = locked(&self.inner).sent;
        wait(&self.shared, sent);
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
        let old =
            locked(&self.mixer).replace(Mixer::start(self.clone(), source, from, whole, None));
        drop(old);
        Ok(())
    }

    /// The same, from the track on deck `on`, which is track `from` and just plays on.
    pub fn take_over(
        self: &Arc<Self>,
        source: Box<dyn TrackSource>,
        from: usize,
        on: usize,
    ) -> Result<(), String> {
        if from + 1 >= source.count() {
            return Err("No track comes after the one that plays.".into());
        }
        self.leave_mix();
        self.open(&mut locked(&self.inner))?;
        let new = Mixer::start(self.clone(), source, from, true, Some(on));
        let old = locked(&self.mixer).replace(new);
        drop(old);
        Ok(())
    }

    /// Ends the mix. What plays goes on, and the decks are free for the hand.
    pub fn leave_mix(&self) {
        // Taken out first: see `stop_mix`.
        let mixer = locked(&self.mixer).take();
        if mixer.is_some() {
            drop(mixer);
            let _ = locked(&self.inner).send(Command::MixLeave);
            self.wait();
        }
    }

    pub fn style(&self) -> Style {
        *locked(&self.style)
    }

    /// How the next transitions go. False when it makes no sense; then nothing changes.
    pub fn set_style(&self, style: Style) -> bool {
        if style.is_valid() {
            *locked(&self.style) = style;
        }
        style.is_valid()
    }

    /// To another transition: 1 is the next one, -1 the one before, 0 this one again.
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
        after: Option<u64>,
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
            after,
        }))?;
        Ok(serial)
    }

    /// From the track on deck `on` into `incoming`.
    pub(crate) fn send_take_over(
        &self,
        transition: Transition,
        on: usize,
        incoming: &Arc<Track>,
    ) -> Result<u64, String> {
        let mut inner = locked(&self.inner);
        let incoming = inner.ready(self.serial(), incoming);
        let serial = self.serial();
        inner.send(Command::MixFrom(
            on,
            Program {
                serial,
                transition,
                outgoing: None,
                incoming,
                after: None,
            },
        ))?;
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
        let decks = self.decks();
        let (crossfader, master) = self.levels();
        View {
            decks,
            crossfader,
            master,
            problem: inner.problem.take(),
            mix: locked(&self.mixer).as_ref().map(Mixer::status),
        }
    }

    /// The crossfader and the volume.
    pub fn levels(&self) -> (f32, f32) {
        let f = |a: &AtomicU32| f32::from_bits(a.load(Relaxed));
        (f(&self.shared.crossfader), f(&self.shared.master))
    }

    pub fn decks(&self) -> [DeckView; 2] {
        [0, 1].map(|d| self.shared.deck(d))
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

impl Shared {
    /// The numbers of a deck, all from the same moment.
    pub fn deck(&self, d: usize) -> DeckView {
        // The callback writes for less than a microsecond.
        for _ in 0..1000 {
            let version = self.version.load(SeqCst);
            let view = deck_view(self, d);
            if version.is_multiple_of(2) && self.version.load(SeqCst) == version {
                return view;
            }
            std::hint::spin_loop();
        }
        deck_view(self, d)
    }
}

fn deck_view(s: &Shared, d: usize) -> DeckView {
    let d = &s.decks[d];
    let f = |a: &AtomicU32| f32::from_bits(a.load(Relaxed));
    let g = |a: &AtomicU64| f64::from_bits(a.load(Relaxed));
    let (seconds, tempo, playing) = (g(&d.seconds), g(&d.tempo), d.playing.load(Relaxed));
    let [start, end, beats] = [0, 1, 2].map(|i| g(&d.looped[i]));
    let looped = (end > 0.0).then(|| LoopView {
        start,
        end,
        beats,
        on: d.looping.load(Relaxed),
    });
    let mut heard = seconds;
    let due = g(&s.due);
    if playing && due > 0.0 {
        let ahead = (due - s.clock.elapsed().as_secs_f64()).clamp(0.0, 2.0);
        heard -= ahead * tempo;
        // The way back at the end of a loop is not heard yet.
        if let Some(l) = looped.filter(|l| l.on && heard < l.start && seconds >= l.start - 0.006) {
            heard = l.start + (heard - l.start).rem_euclid(l.end - l.start);
        }
    }
    DeckView {
        serial: d.serial.load(Relaxed),
        seconds,
        tempo,
        playing,
        synced: d.synced.load(Relaxed),
        key_lock: d.key_lock.load(Relaxed),
        gain: f(&d.gain),
        eq: [0, 1, 2].map(|i| f(&d.eq[i])),
        level: f(&d.level),
        heard: heard.max(0.0),
        grid: Grid::new(g(&d.grid[0]), g(&d.grid[1])),
        looped,
        loop_in: Some(g(&d.mark)).filter(|m| *m >= 0.0),
        click: f(&d.click),
    }
}

fn wait(shared: &Shared, sent: u64) {
    let start = Instant::now();
    while shared.taken.load(Acquire) < sent && start.elapsed() < ANSWER {
        std::thread::sleep(Duration::from_millis(1));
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
        self.push(command)?;
        wait(&self.shared, self.sent);
        Ok(())
    }

    fn push(&mut self, command: Command) -> Result<(), String> {
        self.empty_queue();
        self.commands
            .push(command)
            .map_err(|_| "The sound device does not answer.".to_owned())?;
        self.sent += 1;
        if let Some(e) = &mut self.engine {
            e.take_commands();
            self.empty_queue();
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
