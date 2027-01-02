//! Everything between two tracks in memory and the loudspeaker. `render` runs in the audio
//! callback: it does not allocate, free, lock or wait. Tracks it is done with go back through a queue.

use std::{
    sync::{
        Arc,
        atomic::{
            AtomicBool, AtomicU8, AtomicU32, AtomicU64,
            Ordering::{Acquire, Relaxed, Release, SeqCst},
        },
    },
    time::Instant,
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::{
    dsp::{Bands, Kernel, Limiter, Slew},
    plan::Transition,
    track::{Grid, Track},
    voice::{Head, Stretch, Voice},
};

/// Seconds in which a track a mix takes over goes back to its original tempo.
pub(crate) const HOME_SECONDS: f64 = 6.0;
/// Gains, tempo and the mix are looked at once per block.
const BLOCK: usize = 32;
/// One command gives back at most this many tracks.
const ROOM: usize = 8;
/// The shortest and the longest loop, in beats, and the shortest in seconds.
const LOOP_BEATS: std::ops::RangeInclusive<f64> = 1.0 / 32.0..=512.0;
const LOOP_SECONDS: f64 = 0.02;

/// A track made ready for one output rate, outside the callback.
#[derive(Clone)]
pub struct Loaded {
    track: Arc<Track>,
    kernel: Arc<Kernel>,
    /// Tells two loads of the same track apart.
    pub serial: u64,
}

impl Loaded {
    pub fn new(track: Arc<Track>, rate: u32, serial: u64) -> Self {
        let kernel = Arc::new(Kernel::new(f64::from(track.rate) / f64::from(rate)));
        Self {
            track,
            kernel,
            serial,
        }
    }
}

/// One transition to play.
pub struct Program {
    pub serial: u64,
    pub transition: Transition,
    /// Starts at once with this track, whatever plays now. Without it, the mix goes on from the
    /// track that is playing as soon as the transition before has ended.
    pub outgoing: Option<Loaded>,
    pub incoming: Loaded,
    /// Only good after the transition with this serial; dropped when that one is over.
    pub after: Option<u64>,
}

/// `usize` is the deck, 0 or 1. Times are seconds in the track.
pub enum Command {
    Load(usize, Loaded),
    Unload(usize),
    Play(usize),
    Pause(usize),
    /// Stops at the first downbeat.
    Cue(usize),
    Seek(usize, f64),
    /// By beats.
    Jump(usize, f64),
    /// 1 is the original tempo. Ends sync.
    Tempo(usize, f64),
    KeyLock(usize, bool),
    /// Follow the other deck.
    Sync(usize, bool),
    /// Another beat grid for the track on the deck, without a break in the sound.
    Grid(usize, Option<Grid>),
    /// A click on every beat, this loud. 0 is off.
    Click(usize, f32),
    /// Goes round in so many beats from here, or makes the running loop that long.
    Loop(usize, f64),
    LoopIn(usize),
    LoopOut(usize),
    /// Times its length: 0.5 or 2.
    LoopScale(usize, f64),
    /// By its own length, 1 on and -1 back.
    LoopMove(usize, f64),
    /// Leaves the loop, or goes back into the last one.
    LoopOn(usize, bool),
    Gain(usize, f32),
    /// Band 0 to 2 for low, mid and high.
    Eq(usize, usize, f32),
    /// 0 is deck A, 1 is deck B.
    Crossfade(f32),
    /// The share of its way in which the crossfader leaves a deck at full level: 0 keeps the power the
    /// same all along, 0.5 has both decks full in the middle, close to 1 is a cut.
    Curve(f32),
    Master(f32),
    Mix(Program),
    /// The same, going out of the track that is on this deck, from where it is.
    MixFrom(usize, Program),
    /// Ends the mix and nothing else: what plays goes on, all as it is now.
    MixLeave,
    /// No transition comes after the ones already sent.
    MixEnd,
    Stop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum MixPhase {
    Off,
    /// Before the overlap.
    Before,
    Overlap,
    After,
}

/// What the callback tells the outside, as plain numbers.
pub struct Shared {
    /// Times in `due` count from here.
    pub(crate) clock: Instant,
    /// Odd while the numbers of the decks are being written.
    pub(crate) version: AtomicU64,
    /// When the last frame that was made will be heard, if the device says so.
    pub(crate) due: AtomicU64,
    pub(crate) decks: [DeckShared; 2],
    pub(crate) crossfader: AtomicU32,
    pub(crate) master: AtomicU32,
    pub(crate) mix: AtomicU8,
    pub(crate) mix_serial: AtomicU64,
    /// Commands taken in so far.
    pub(crate) taken: AtomicU64,
}

#[derive(Default)]
pub(crate) struct DeckShared {
    /// 0: empty.
    pub serial: AtomicU64,
    pub seconds: AtomicU64,
    pub tempo: AtomicU64,
    pub playing: AtomicBool,
    pub synced: AtomicBool,
    pub key_lock: AtomicBool,
    pub gain: AtomicU32,
    pub level: AtomicU32,
    pub eq: [AtomicU32; 3],
    /// BPM and first downbeat; BPM 0 is no grid.
    pub grid: [AtomicU64; 2],
    /// Start, end and beats; an end of 0 is no loop.
    pub looped: [AtomicU64; 3],
    pub looping: AtomicBool,
    /// Where Loop in was pressed; -1 is nowhere.
    pub mark: AtomicU64,
    pub click: AtomicU32,
}

impl Shared {
    fn new() -> Self {
        Self {
            clock: Instant::now(),
            version: AtomicU64::new(0),
            due: AtomicU64::new(0),
            decks: Default::default(),
            crossfader: AtomicU32::new(0),
            master: AtomicU32::new(0),
            mix: AtomicU8::new(0),
            mix_serial: AtomicU64::new(0),
            taken: AtomicU64::new(0),
        }
    }
    pub fn mix_phase(&self) -> MixPhase {
        match self.mix.load(Acquire) {
            1 => MixPhase::Before,
            2 => MixPhase::Overlap,
            3 => MixPhase::After,
            _ => MixPhase::Off,
        }
    }
    /// The transition that is playing or was played last.
    pub fn mix_serial(&self) -> u64 {
        self.mix_serial.load(Acquire)
    }
    pub fn playing(&self) -> bool {
        self.decks.iter().any(|d| d.playing.load(Relaxed))
    }
}

/// What sounded before a jump, on its way to silence.
struct Ghost {
    head: Head,
    /// `None`: the track that is still on the deck.
    track: Option<Loaded>,
    fade: f32,
}

/// Seconds in the track.
#[derive(Clone, Copy)]
struct Loop {
    start: f64,
    end: f64,
    /// 0 when it was set without a grid.
    beats: f64,
    on: bool,
}

impl Loop {
    fn length(&self) -> f64 {
        self.end - self.start
    }
    /// The place in the loop with the same part of a beat.
    fn wrap(&self, seconds: f64) -> f64 {
        self.start + (seconds - self.start).rem_euclid(self.length())
    }
    fn holds(&self, seconds: f64) -> bool {
        // The crossfade at the end starts a little before the start.
        (self.start - 0.006..self.end).contains(&seconds)
    }
}

/// The metronome of a deck.
struct Click {
    level: f32,
    /// The beat it was heard on last.
    beat: f64,
    /// Output frames since then.
    since: f64,
    loud: f32,
    hz: f64,
}

impl Click {
    /// `beats`: where the deck is on its grid.
    fn next(&mut self, beats: Option<f64>, bpm: f64, rate: f64) -> f32 {
        self.since += 1.0;
        if let Some(b) = beats {
            let beat = (b + 1e-6).floor();
            // Only on a beat that is reached, not after a jump into the middle of one.
            if beat != self.beat {
                self.beat = beat;
                if (b - beat) * 60.0 / bpm < 0.003 && self.since > 0.08 * rate {
                    self.since = 0.0;
                    self.loud = self.level;
                    self.hz = if beat.rem_euclid(4.0) == 0.0 {
                        1800.0
                    } else {
                        1200.0
                    };
                }
            }
        }
        let t = self.since / rate;
        if t > 0.06 || self.loud == 0.0 {
            return 0.0;
        }
        let wave = (std::f64::consts::TAU * self.hz * t).sin() * (-t / 0.008).exp();
        wave as f32 * self.loud
    }
}

struct Deck {
    loaded: Option<Loaded>,
    grid: Option<Grid>,
    looped: Option<Loop>,
    /// Where Loop in was pressed.
    mark: Option<f64>,
    /// Beats that looping has held the deck back.
    skipped: f64,
    /// Track seconds to catch up with the other deck, and the change of tempo that does it.
    behind: f64,
    bend: f64,
    click: Click,
    head: Head,
    ghost: Option<Ghost>,
    playing: bool,
    /// 1 while playing, with a short way up and down.
    fade: Slew,
    tempo: f64,
    /// Change of tempo per output frame, on the way back to the original.
    glide: f64,
    synced: bool,
    gain: Slew,
    eq: [Slew; 3],
    /// Set by the crossfader.
    side: Slew,
    bands: Bands,
    /// Output frames in which the filters still ring after the sound has ended.
    ringing: f64,
    level: f32,
}

impl Deck {
    fn new(side: f32, rate: f64) -> Self {
        let mut d = Self {
            loaded: None,
            grid: None,
            looped: None,
            mark: None,
            skipped: 0.0,
            behind: 0.0,
            bend: 0.0,
            click: Click {
                level: 0.0,
                beat: -1.0,
                since: 1e9,
                loud: 0.0,
                hz: 0.0,
            },
            head: Head::new(Voice::new(0.0, 1.0, true)),
            ghost: None,
            playing: false,
            fade: Slew::new(0.0),
            tempo: 1.0,
            glide: 0.0,
            synced: false,
            gain: Slew::new(1.0),
            eq: [Slew::new(1.0); 3],
            side: Slew::new(side),
            bands: Bands::new(rate),
            ringing: 0.0,
            level: 0.0,
        };
        d.set_rate(rate);
        d
    }

    fn set_rate(&mut self, rate: f64) {
        let step = (1.0 / (0.01 * rate)) as f32;
        self.gain.step = step;
        self.side.step = step;
        self.eq.iter_mut().for_each(|e| e.step = step);
        self.bands = Bands::new(rate);
    }

    fn track(&self) -> Option<&Track> {
        self.loaded.as_ref().map(|l| &*l.track)
    }

    fn seconds(&self) -> f64 {
        self.track()
            .map_or(0.0, |t| self.head.voice.at / f64::from(t.rate))
    }

    /// Beats played per second, now.
    fn beats(&self) -> Option<f64> {
        Some(self.grid?.bpm / 60.0 * self.tempo)
    }

    /// Where it would be on its grid if it had not looped.
    fn beat(&self) -> Option<f64> {
        Some(self.grid?.beats_at(self.seconds()) + self.skipped)
    }

    fn running_loop(&self) -> Option<Loop> {
        self.looped.filter(|l| l.on)
    }

    /// Moves to `seconds`, which may be outside a running loop; the beat goes on. Gives the place in it.
    fn held(&mut self, seconds: f64) -> f64 {
        self.skipped = 0.0;
        let Some(l) = self.running_loop() else {
            return seconds;
        };
        let at = l.wrap(seconds);
        if let Some(g) = self.grid {
            self.skipped = (seconds - at) / g.beat();
        }
        at
    }

    fn sounds(&self) -> bool {
        self.ghost.is_some() || self.fade.value > 0.0 || self.playing
    }
}

struct Mix {
    serial: u64,
    t: Transition,
    out: usize,
    phase: MixPhase,
    /// Output frames into the overlap, or left after it.
    frames: f64,
}

pub struct Engine {
    rate: f64,
    decks: [Deck; 2],
    crossfader: f32,
    curve: f32,
    /// After a preview: to the middle as soon as nothing sounds.
    recenter: bool,
    master: Slew,
    limiter: Limiter,
    stretch: Stretch,
    mix: Option<Mix>,
    next: Option<Program>,
    mix_ends: bool,
    commands: Consumer<Command>,
    done: Producer<Loaded>,
    shared: Arc<Shared>,
    due: Option<f64>,
}

/// The engine, where its commands go in, and where tracks it is done with come out. Those must be
/// taken out now and then: a full queue makes the engine wait with new commands.
pub fn engine(rate: u32) -> (Engine, Producer<Command>, Consumer<Loaded>, Arc<Shared>) {
    let (send, commands) = RingBuffer::new(256);
    let (done, garbage) = RingBuffer::new(64);
    let shared = Arc::new(Shared::new());
    let rate = f64::from(rate);
    let mut engine = Engine {
        rate,
        decks: [Deck::new(1.0, rate), Deck::new(1.0, rate)],
        crossfader: 0.5,
        curve: 0.0,
        recenter: false,
        master: Slew::new(0.8),
        limiter: Limiter::new(rate),
        stretch: Stretch::new(rate),
        mix: None,
        next: None,
        mix_ends: false,
        commands,
        done,
        shared: shared.clone(),
        due: None,
    };
    engine.crossfade(0.5);
    engine.decks.iter_mut().for_each(|d| d.side.finish());
    engine.publish();
    (engine, send, garbage, shared)
}

impl Engine {
    pub fn rate(&self) -> u32 {
        self.rate as u32
    }

    /// For another device. Allocates, so never in the callback.
    pub fn set_rate(&mut self, rate: u32) {
        if rate == self.rate() || rate == 0 {
            return;
        }
        self.rate = f64::from(rate);
        self.limiter = Limiter::new(self.rate);
        self.stretch = Stretch::new(self.rate);
        for d in &mut self.decks {
            d.set_rate(self.rate);
            d.ghost = None;
            if let Some(l) = &mut d.loaded {
                *l = Loaded::new(l.track.clone(), rate, l.serial);
                let step = f64::from(l.track.rate) / self.rate;
                d.head = Head::new(Voice::new(d.head.voice.at, step, d.head.voice.lock));
            }
        }
    }

    /// How long from now until the last frame of the next `render` is heard.
    pub fn due_in(&mut self, wait: std::time::Duration) {
        self.due = Some((self.shared.clock.elapsed() + wait).as_secs_f64());
    }

    /// Silence at once, for when nothing listens any more. Not for the callback.
    pub fn halt(&mut self) {
        self.command(Command::Stop);
        for d in &mut self.decks {
            d.fade.finish();
            d.ghost = None;
        }
        self.settle();
        self.due = None;
        self.publish();
    }

    /// Takes in what was sent. `render` does this too.
    pub fn take_commands(&mut self) {
        let mut taken = 0;
        while self.done.slots() >= ROOM {
            let Ok(command) = self.commands.pop() else {
                break;
            };
            self.command(command);
            taken += 1;
        }
        self.publish();
        if taken > 0 {
            self.shared.taken.fetch_add(taken, Release);
        }
    }

    /// Fills `out` with left and right, one after the other.
    pub fn render(&mut self, out: &mut [f32]) {
        self.take_commands();
        let mut rest = out;
        while rest.len() >= 2 {
            let frames = self.until_mix().min(BLOCK).min(rest.len() / 2);
            let (block, more) = rest.split_at_mut(frames * 2);
            self.block(block);
            self.advance_mix(frames);
            self.settle();
            rest = more;
        }
        rest.fill(0.0);
        self.publish();
    }

    fn block(&mut self, out: &mut [f32]) {
        self.follow();
        self.catch_up(out.len() / 2);
        let Self {
            decks,
            stretch,
            master,
            limiter,
            done,
            rate,
            ..
        } = self;
        let mut sum = [[0.0f32; 2]; BLOCK];
        let frames = out.len() / 2;
        for d in decks.iter_mut() {
            d.level *= 0.985;
            if d.sounds() {
                d.ringing = 0.03 * *rate;
            } else {
                d.ringing -= frames as f64;
            }
            if d.ringing <= 0.0 {
                d.gain.finish();
                d.side.finish();
                d.eq.iter_mut().for_each(Slew::finish);
                continue;
            }
            let Some(own) = &d.loaded else {
                d.playing = false;
                d.fade = Slew::new(0.0);
                give_back(&mut d.ghost, done);
                continue;
            };
            let trim = own.track.trim;
            let end = own.track.frames.len() as f64;
            // Up fast, so that a first kick keeps its edge.
            d.fade.step = (1.0 / (rate_seconds(d.fade.target) * *rate)) as f32;
            let ghost_step = (1.0 / (0.006 * *rate)) as f32;
            let from = f64::from(own.track.rate);
            let region = d
                .looped
                .filter(|l| l.on)
                .map(|l| (l.start * from, l.end * from));
            for sum in &mut sum[..frames] {
                let mut x = [0.0; 2];
                let fade = d.fade.next();
                let speed = d.tempo + d.bend;
                let mut click = None;
                if fade > 0.0 {
                    if d.click.level > 0.0 && d.playing {
                        click = d.grid.map(|g| g.beats_at(d.head.voice.at / from));
                    }
                    let rounds;
                    (x, rounds) = d.head.next(&own.track, &own.kernel, stretch, speed, region);
                    x = x.map(|v| v * fade * trim);
                    if rounds > 0.0 {
                        d.skipped += rounds * d.looped.map_or(0.0, |l| l.beats);
                    }
                }
                if let Some(g) = &mut d.ghost
                    && g.fade > 0.0
                {
                    let l = g.track.as_ref().unwrap_or(own);
                    let (y, _) = g.head.next(&l.track, &l.kernel, stretch, speed, None);
                    x = [0, 1].map(|c| x[c] + y[c] * g.fade * l.track.trim);
                    g.fade = (g.fade - ghost_step).max(0.0);
                }
                let eq = [0, 1, 2].map(|i| d.eq[i].next());
                let gain = d.gain.next();
                let y = d.bands.run(x, eq).map(|v| v * gain);
                d.level = d.level.max(y[0].abs()).max(y[1].abs());
                let side = d.side.next();
                let click = d.click.next(click, d.grid.map_or(1.0, |g| g.bpm), *rate);
                *sum = [0, 1].map(|c| sum[c] + y[c] * side + click);
                if d.glide != 0.0 {
                    let left = 1.0 - d.tempo;
                    if left.abs() <= d.glide.abs() {
                        (d.tempo, d.glide) = (1.0, 0.0);
                    } else {
                        d.tempo += d.glide;
                    }
                }
            }
            d.bands.flush();
            // A short way down before the last frame.
            if d.playing && d.head.voice.at >= end - 0.006 * d.head.voice.step * *rate * d.tempo {
                d.playing = false;
                d.fade.target = 0.0;
            }
            if d.ghost.as_ref().is_some_and(|g| g.fade <= 0.0) {
                give_back(&mut d.ghost, done);
            }
        }
        for (out, x) in out.as_chunks_mut::<2>().0.iter_mut().zip(sum) {
            let m = master.next();
            *out = limiter.run(x.map(|v| v * m));
        }
    }

    fn publish(&self) {
        let s = &self.shared;
        s.version.fetch_add(1, SeqCst);
        s.due.store(self.due.unwrap_or(0.0).to_bits(), Relaxed);
        for (d, out) in self.decks.iter().zip(&s.decks) {
            out.serial
                .store(d.loaded.as_ref().map_or(0, |l| l.serial), Relaxed);
            out.seconds.store(d.seconds().to_bits(), Relaxed);
            out.tempo.store(d.tempo.to_bits(), Relaxed);
            out.playing.store(d.playing, Relaxed);
            out.synced.store(d.synced, Relaxed);
            out.key_lock.store(d.head.voice.lock, Relaxed);
            out.gain.store(d.gain.target.to_bits(), Relaxed);
            out.level.store(d.level.to_bits(), Relaxed);
            for (e, out) in d.eq.iter().zip(&out.eq) {
                out.store(e.target.to_bits(), Relaxed);
            }
            let put = |to: &[AtomicU64], from: &[f64]| {
                for (to, v) in to.iter().zip(from) {
                    to.store(v.to_bits(), Relaxed);
                }
            };
            put(&out.grid, &d.grid.map_or([0.0; 2], |g| [g.bpm, g.first()]));
            put(
                &out.looped,
                &d.looped.map_or([0.0; 3], |l| [l.start, l.end, l.beats]),
            );
            out.looping.store(d.running_loop().is_some(), Relaxed);
            put(std::slice::from_ref(&out.mark), &[d.mark.unwrap_or(-1.0)]);
            out.click.store(d.click.level.to_bits(), Relaxed);
        }
        s.version.fetch_add(1, SeqCst);
        s.crossfader.store(self.crossfader.to_bits(), Relaxed);
        s.master.store(self.master.target.to_bits(), Relaxed);
        let phase = self.mix.as_ref().map_or(MixPhase::Off, |m| m.phase);
        // The serial goes first: whoever sees `Off` with the last serial knows that mix is over.
        if let Some(m) = &self.mix {
            s.mix_serial.store(m.serial, Release);
        }
        s.mix.store(phase as u8, Release);
    }

    fn command(&mut self, command: Command) {
        match command {
            Command::Load(d, l) => {
                let start = l.track.grid.map_or(0.0, |g| g.first());
                self.put(d, Some(l), start);
                self.decks[d].playing = false;
                self.decks[d].fade = Slew::new(0.0);
            }
            Command::Unload(d) => {
                self.put(d, None, 0.0);
                self.decks[d].playing = false;
                self.decks[d].fade = Slew::new(0.0);
            }
            Command::Play(d) => {
                self.recenter = false;
                self.play(d);
            }
            Command::Pause(d) => self.pause(d),
            Command::Cue(d) => {
                self.pause(d);
                let first = self.decks[d].grid.map_or(0.0, |g| g.first());
                self.go(d, first);
                // The old place fades as a ghost; the new one waits in silence.
                self.decks[d].fade.finish();
            }
            Command::Seek(d, s) => {
                self.go(d, s);
                self.align(d);
            }
            Command::Jump(d, beats) => {
                let deck = &self.decks[d];
                if let Some(g) = deck.grid
                    && beats.is_finite()
                {
                    let mut to = deck.seconds() + beats * g.beat();
                    let inside = deck.running_loop().is_some_and(|l| l.holds(to));
                    if inside {
                        self.seek(d, to);
                    } else {
                        to += deck.skipped.rem_euclid(1.0) * g.beat();
                        self.go(d, to);
                    }
                }
            }
            Command::Tempo(d, tempo) => {
                if tempo.is_finite() {
                    let deck = &mut self.decks[d];
                    deck.tempo = tempo.clamp(0.5, 2.0);
                    deck.glide = 0.0;
                    deck.synced = false;
                }
            }
            Command::KeyLock(d, on) => {
                let deck = &mut self.decks[d];
                if deck.head.voice.lock != on {
                    let voice = Voice::new(deck.head.voice.at, deck.head.voice.step, on);
                    self.jump(d, voice);
                }
            }
            Command::Sync(d, on) => {
                self.decks[d].synced = on;
                if on {
                    self.decks[1 - d].synced = false;
                    self.decks[d].glide = 0.0;
                    self.follow();
                    self.align(d);
                }
            }
            Command::Grid(d, grid) => self.set_grid(d, grid),
            Command::Click(d, g) => self.decks[d].click.level = level(g, 1.0),
            Command::Loop(d, beats) => self.loop_beats(d, beats),
            Command::LoopIn(d) => {
                let deck = &mut self.decks[d];
                if deck.loaded.is_some() {
                    let now = deck.seconds();
                    deck.mark = Some(deck.grid.map_or(now, |g| g.nearest(now, 1.0)).max(0.0));
                }
            }
            Command::LoopOut(d) => self.loop_out(d),
            Command::LoopScale(d, by) => {
                if let Some(l) = self.decks[d].looped {
                    self.set_loop(d, l.start, l.length() * by, l.beats * by, l.on);
                }
            }
            Command::LoopMove(d, by) => {
                if let Some(l) = self.decks[d].looped
                    && by.abs() <= 1024.0
                {
                    let away = by * l.length();
                    let deck = &self.decks[d];
                    let inside = l.on && l.holds(deck.seconds());
                    let end = deck.track().map_or(0.0, Track::seconds);
                    if l.start + away >= -1e-9 && l.end + away <= end - LOOP_SECONDS {
                        self.set_loop(d, l.start + away, l.length(), l.beats, l.on);
                        if inside {
                            self.seek(d, self.decks[d].seconds() + away);
                            self.decks[d].skipped -= by * l.beats;
                        }
                    }
                }
            }
            Command::LoopOn(d, on) => {
                let deck = &mut self.decks[d];
                if on {
                    let now = deck.seconds();
                    if let Some(l) = &mut deck.looped
                        && !l.on
                    {
                        l.on = true;
                        if !l.holds(now) {
                            let at = deck.held(now);
                            self.seek(d, at);
                        }
                    }
                } else {
                    self.leave(d);
                }
            }
            Command::Gain(d, g) => self.decks[d].gain.target = level(g, 2.0),
            Command::Eq(d, band, g) => {
                if let Some(e) = self.decks[d].eq.get_mut(band) {
                    e.target = level(g, 2.0);
                }
            }
            Command::Crossfade(x) => self.crossfade(level(x, 1.0)),
            Command::Curve(c) => {
                self.curve = level(c, 0.95);
                let recenter = self.recenter;
                self.crossfade(self.crossfader);
                self.recenter = recenter;
            }
            Command::Master(g) => self.master.target = level(g, 1.0),
            Command::Mix(p) => {
                let now = self.mix.as_ref().map(|m| m.serial);
                if p.after.is_some() && p.after != now {
                    self.release(p.outgoing);
                    self.release(Some(p.incoming));
                    return;
                }
                self.drop_next();
                self.mix_ends = false;
                if p.outgoing.is_some() {
                    self.start_mix(p, None);
                } else {
                    self.next = Some(p);
                }
            }
            Command::MixFrom(d, p) => {
                self.drop_next();
                self.mix_ends = false;
                self.start_mix(p, Some(d));
            }
            Command::MixLeave => {
                self.drop_next();
                self.mix = None;
                self.decks.iter_mut().for_each(|d| d.glide = 0.0);
            }
            Command::MixEnd => self.mix_ends = true,
            Command::Stop => {
                self.drop_next();
                if self.mix.take().is_some() {
                    self.end_mix();
                    self.decks.iter_mut().for_each(|d| d.glide = 0.0);
                }
                self.pause(0);
                self.pause(1);
            }
        }
    }

    fn drop_next(&mut self) {
        if let Some(old) = self.next.take() {
            self.release(old.outgoing);
            self.release(Some(old.incoming));
        }
    }

    fn release(&mut self, l: Option<Loaded>) {
        give_back_one(l, &mut self.done);
    }

    /// Another track on a deck. What played there fades out.
    fn put(&mut self, d: usize, l: Option<Loaded>, start: f64) {
        let rate = self.rate;
        let deck = &mut self.decks[d];
        give_back(&mut deck.ghost, &mut self.done);
        let old = deck.loaded.take();
        if deck.fade.value > 0.0 && old.is_some() {
            deck.ghost = Some(Ghost {
                head: deck.head,
                track: old,
                fade: deck.fade.value,
            });
        } else {
            give_back_one(old, &mut self.done);
        }
        let from = l.as_ref().map_or(1.0, |l| f64::from(l.track.rate));
        let lock = deck.head.voice.lock;
        deck.head = Head::new(Voice::new(start.max(0.0) * from, from / rate, lock));
        deck.grid = l.as_ref().and_then(|l| l.track.grid);
        (deck.looped, deck.mark) = (None, None);
        (deck.skipped, deck.behind) = (0.0, 0.0);
        deck.loaded = l;
        deck.synced = false;
        deck.tempo = 1.0;
        deck.glide = 0.0;
    }

    fn play(&mut self, d: usize) {
        let deck = &mut self.decks[d];
        let Some(t) = &deck.loaded else { return };
        if deck.head.voice.at >= t.track.frames.len() as f64 - 0.01 * f64::from(t.track.rate) {
            self.seek(d, 0.0);
        }
        self.decks[d].playing = true;
        self.decks[d].fade.target = 1.0;
        self.align(d);
    }

    fn pause(&mut self, d: usize) {
        self.decks[d].playing = false;
        self.decks[d].fade.target = 0.0;
    }

    fn seek(&mut self, d: usize, seconds: f64) {
        let deck = &self.decks[d];
        let Some(t) = deck.track() else { return };
        if !seconds.is_finite() {
            return;
        }
        let at = seconds.clamp(0.0, t.seconds()) * f64::from(t.rate);
        let voice = Voice::new(at, deck.head.voice.step, deck.head.voice.lock);
        self.jump(d, voice);
    }

    /// To another place; one outside a running loop ends the loop.
    fn go(&mut self, d: usize, seconds: f64) {
        let deck = &mut self.decks[d];
        if let Some(l) = &mut deck.looped
            && !l.holds(seconds)
        {
            l.on = false;
        }
        deck.skipped = 0.0;
        self.seek(d, seconds);
    }

    /// Out of the loop. After one shorter than a beat the deck goes on where the beat is.
    fn leave(&mut self, d: usize) {
        let deck = &mut self.decks[d];
        let Some(l) = deck.looped.as_mut().filter(|l| l.on) else {
            return;
        };
        l.on = false;
        let part = std::mem::take(&mut deck.skipped).rem_euclid(1.0);
        if let Some(g) = deck.grid
            && deck.playing
            && (1e-6..1.0 - 1e-6).contains(&part)
        {
            let at = deck.seconds() + part * g.beat();
            self.seek(d, at);
        }
    }

    fn loop_beats(&mut self, d: usize, beats: f64) {
        let deck = &self.decks[d];
        let (Some(g), Some(t)) = (deck.grid, deck.track()) else {
            return;
        };
        if !LOOP_BEATS.contains(&beats) {
            return;
        }
        let length = beats * g.beat();
        let start = match deck.running_loop() {
            Some(l) => l.start,
            None => {
                let every = beats.min(1.0);
                let mut start = g.nearest(deck.seconds(), every);
                if start < 0.0 {
                    start += every * g.beat();
                }
                // The end of the track is no place for a loop.
                let most = t.seconds() - LOOP_SECONDS - length;
                if start > most {
                    start -= ((start - most) / (every * g.beat())).ceil() * every * g.beat();
                }
                start
            }
        };
        if !deck.looped.is_some_and(|l| l.on) {
            self.decks[d].skipped = 0.0;
        }
        self.set_loop(d, start, length, beats, true);
    }

    fn loop_out(&mut self, d: usize) {
        let deck = &self.decks[d];
        let Some(start) = deck.running_loop().map(|l| l.start).or(deck.mark) else {
            return;
        };
        let now = deck.seconds();
        let (length, beats) = match deck.grid {
            Some(g) => {
                let beats = ((now - start) / g.beat()).round().max(1.0);
                (beats * g.beat(), beats)
            }
            None => (now - start, 0.0),
        };
        if now > start || deck.grid.is_some() {
            if deck.running_loop().is_none() {
                self.decks[d].skipped = 0.0;
            }
            self.set_loop(d, start, length, beats, true);
        }
    }

    /// Nothing changes when it would be too short, too long or not in the track.
    fn set_loop(&mut self, d: usize, start: f64, length: f64, beats: f64, on: bool) {
        let deck = &mut self.decks[d];
        let Some(end) = deck.track().map(Track::seconds) else {
            return;
        };
        let fits = start >= -1e-9 && start + length <= end - LOOP_SECONDS;
        if fits && length >= LOOP_SECONDS && (beats == 0.0 || LOOP_BEATS.contains(&beats)) {
            deck.looped = Some(Loop {
                start: start.max(0.0),
                end: start + length,
                beats,
                on,
            });
        }
    }

    /// The deck plays on; a loop stays on the lines, and a synced deck goes softly to its new place.
    fn set_grid(&mut self, d: usize, grid: Option<Grid>) {
        let deck = &mut self.decks[d];
        let Some(end) = deck.track().map(Track::seconds) else {
            return;
        };
        let old = deck.grid;
        deck.grid = grid.filter(|g| g.first() < end);
        // Beats counted before do not fit the new grid; only parts of one matter.
        deck.skipped = deck.skipped.rem_euclid(1.0);
        if let (Some(old), Some(new), Some(l)) = (old, deck.grid, deck.looped)
            && l.beats > 0.0
        {
            let ratio = new.bpm / old.bpm;
            let beats = match ratio {
                1.9..2.1 => l.beats * 2.0,
                0.48..0.52 => l.beats / 2.0,
                _ => l.beats,
            };
            let start = new.nearest(l.start, beats.min(1.0)).max(0.0);
            self.set_loop(d, start, beats * new.beat(), beats, l.on);
        }
        self.follow();
        for d in 0..2 {
            if let Some((error, beat)) = self.apart(d) {
                self.decks[d].behind = (error - error.round()) * beat;
            }
        }
    }

    /// For a synced deck that plays with the other one: how many beats it is behind, and its beat in seconds.
    fn apart(&self, d: usize) -> Option<(f64, f64)> {
        let (own, lead) = (&self.decks[d], &self.decks[1 - d]);
        if !own.synced || !own.playing || !lead.playing {
            return None;
        }
        let k = own.beats()? / lead.beats()?;
        Some((lead.beat()? * k - own.beat()?, own.grid?.beat()))
    }

    /// Takes a synced deck to the beat of the other one by 1 to 4% of tempo.
    fn catch_up(&mut self, frames: usize) {
        let time = frames as f64 / self.rate;
        for deck in &mut self.decks {
            if !deck.synced || !deck.playing {
                deck.behind = 0.0;
            }
            let most = (deck.behind.abs() / 2.0).clamp(0.01, 0.04) * time;
            let step = deck.behind.clamp(-most, most);
            deck.behind -= step;
            deck.bend = step / time;
        }
    }

    /// Goes on with another voice on the same track, without a click.
    fn jump(&mut self, d: usize, voice: Voice) {
        let deck = &mut self.decks[d];
        let quieter = |g: &Ghost| g.track.is_none() && g.fade < deck.fade.value;
        if deck.fade.value > 0.0 && deck.ghost.as_ref().is_none_or(quieter) {
            deck.ghost = Some(Ghost {
                head: deck.head,
                track: None,
                fade: deck.fade.value,
            });
            deck.fade.value = 0.0;
        }
        deck.head = Head::new(voice);
    }

    fn crossfade(&mut self, x: f32) {
        self.crossfader = x;
        self.recenter = false;
        // `away`: how far the crossfader is from the side of the deck. Exactly 0 at the other end.
        let side = |away: f32| {
            let down = ((away - self.curve) / (1.0 - self.curve)).max(0.0);
            if away >= 1.0 {
                0.0
            } else {
                (down * std::f32::consts::FRAC_PI_2).cos()
            }
        };
        let sides = [side(x), side(1.0 - x)];
        for (deck, to) in self.decks.iter_mut().zip(sides) {
            deck.side.target = to;
        }
    }

    /// Where a preview left the crossfader one deck cannot be heard. It moves when that changes no sound.
    fn settle(&mut self) {
        if self.recenter && self.mix.is_none() && !self.decks.iter().any(Deck::sounds) {
            self.crossfade(0.5);
        }
    }

    /// The tempo of a synced deck.
    fn follow(&mut self) {
        for d in 0..2 {
            if !self.decks[d].synced {
                continue;
            }
            let bpm = self.decks[d].grid.map(|g| g.bpm);
            if let (Some(bpm), Some(lead)) = (bpm, self.decks[1 - d].beats()) {
                self.decks[d].tempo = fold(lead * 60.0 / bpm);
            }
        }
    }

    /// Puts a deck on the other one's beat, at the nearest place with the same beat of the bar.
    fn align(&mut self, d: usize) {
        let (own, lead) = (&self.decks[d], &self.decks[1 - d]);
        if !(own.synced || lead.synced) || !(own.playing && lead.playing) {
            return;
        }
        let (Some(g), Some(now), Some(lead_beat)) = (own.grid, own.beat(), lead.beat()) else {
            return;
        };
        // 1, or 2 or a half when one BPM is about twice the other.
        let k = own.beats().unwrap_or(1.0) / lead.beats().unwrap_or(1.0);
        let wanted = lead_beat * k;
        let mut beat = wanted + 4.0 * ((now - wanted) / 4.0).round();
        if g.seconds_at(beat) < 0.0 {
            beat += 4.0;
        }
        let at = self.decks[d].held(g.seconds_at(beat));
        self.decks[d].behind = 0.0;
        let own = &self.decks[d];
        if (at - own.seconds()).abs() > 1e-6 {
            self.seek(d, at);
        }
    }

    /// `on`: the deck that goes out, when no mix is running and its track just plays on.
    fn start_mix(&mut self, p: Program, on: Option<usize>) {
        let t = p.transition;
        let fresh = p.outgoing.is_some();
        let out = match (on, &self.mix, &p.outgoing) {
            (Some(d), ..) => d,
            (_, Some(m), None) => 1 - m.out,
            _ => 0,
        };
        if let Some(l) = p.outgoing {
            self.put(out, Some(l), t.start.unwrap_or(0.0));
            self.decks[out].fade.value = 0.0;
        } else if let Some(s) = t.start {
            self.seek(out, s);
            self.decks[out].tempo = 1.0;
            self.decks[out].glide = 0.0;
        }
        self.put(1 - out, Some(p.incoming), t.in_at);
        self.decks[1 - out].playing = false;
        self.decks[1 - out].fade = Slew::new(0.0);
        for deck in &mut self.decks {
            deck.synced = false;
            (deck.looped, deck.mark, deck.skipped) = (None, None, 0.0);
            deck.click.level = 0.0;
            deck.gain.target = 1.0;
            deck.eq.iter_mut().for_each(|e| e.target = 1.0);
            // A mix always keeps the key.
            let voice = deck.head.voice;
            if !voice.lock {
                deck.head = Head::new(Voice::new(voice.at, voice.step, true));
            }
        }
        self.crossfade(out as f32);
        if t.start.is_some() || fresh {
            self.play(out);
        }
        if on.is_some() {
            // The transition is planned at the original tempo.
            let deck = &mut self.decks[out];
            deck.glide = (1.0 - deck.tempo) / (HOME_SECONDS * self.rate);
            if !deck.playing {
                self.play(out);
            }
        }
        self.mix = Some(Mix {
            serial: p.serial,
            t,
            out,
            phase: MixPhase::Before,
            frames: 0.0,
        });
    }

    fn end_mix(&mut self) {
        self.recenter = true;
        self.decks.iter_mut().for_each(|d| d.eq[0].target = 1.0);
    }

    /// Output frames until the overlap has to start; at least 1.
    fn until_mix(&self) -> usize {
        match &self.mix {
            Some(m) if m.phase == MixPhase::Before => {
                let d = &self.decks[m.out];
                let left = (m.t.out_at - d.seconds()) * self.rate / d.tempo;
                left.ceil().max(1.0) as usize
            }
            _ => BLOCK,
        }
    }

    fn advance_mix(&mut self, frames: usize) {
        let Some(mut m) = self.mix.take() else { return };
        let (out, into) = (m.out, 1 - m.out);
        let length = (m.t.length * self.rate).max(1.0);
        match m.phase {
            MixPhase::Before => {
                let late = self.decks[out].seconds() - m.t.out_at;
                // A track that ended early must not stop the mix.
                if late >= -1e-9 || !self.decks[out].playing {
                    m.phase = MixPhase::Overlap;
                    let late = late.max(0.0) / self.decks[out].tempo;
                    m.frames = late * self.rate;
                    let deck = &mut self.decks[into];
                    deck.tempo = m.t.in_tempo;
                    let at = m.t.in_at + late * m.t.in_tempo;
                    self.seek(into, at);
                    self.play(into);
                    if m.t.bass_swap {
                        self.decks[into].eq[0] = Slew {
                            value: 0.0,
                            target: 0.0,
                            ..self.decks[into].eq[0]
                        };
                    }
                }
            }
            MixPhase::Overlap => {
                m.frames += frames as f64;
                let x = (m.frames / length).min(1.0);
                let at = m.t.crossfader(x);
                let toward = if into == 1 { at } else { 1.0 - at };
                self.crossfade(toward as f32);
                if m.t.bass_swap {
                    // Within about one beat around the middle.
                    let s = ((x - 0.5) * f64::from(m.t.beats.max(1)) + 0.5).clamp(0.0, 1.0) as f32;
                    self.decks[into].eq[0].target = s;
                    self.decks[out].eq[0].target = 1.0 - s;
                }
                if x >= 1.0 {
                    self.pause(out);
                    let deck = &mut self.decks[into];
                    deck.glide = if m.t.glide > 0.0 {
                        (1.0 - deck.tempo) / (m.t.glide * self.rate)
                    } else {
                        deck.tempo = 1.0;
                        0.0
                    };
                    m.phase = MixPhase::After;
                    m.frames = m.t.tail * self.rate;
                }
            }
            MixPhase::After => {
                m.frames -= frames as f64;
                if m.frames <= 0.0 {
                    if let Some(next) = self.next.take() {
                        self.mix = Some(m);
                        self.start_mix(next, None);
                        return;
                    }
                    // Until the next one is loaded the track just plays on.
                    if self.mix_ends {
                        if m.t.tail > 0.0 {
                            self.pause(into);
                        }
                        self.end_mix();
                        return;
                    }
                }
            }
            MixPhase::Off => return,
        }
        self.mix = Some(m);
    }
}

/// Seconds a deck takes to come up or go down.
fn rate_seconds(target: f32) -> f64 {
    if target > 0.0 { 0.002 } else { 0.006 }
}

fn give_back(ghost: &mut Option<Ghost>, done: &mut Producer<Loaded>) {
    // With a full queue the silent ghost waits for its turn.
    if done.slots() > 0 {
        give_back_one(ghost.take().and_then(|g| g.track), done);
    }
}

fn give_back_one(l: Option<Loaded>, done: &mut Producer<Loaded>) {
    // `take_commands` keeps ROOM slots free, so this cannot fail and drop the track here.
    if let Some(l) = l {
        let _ = done.push(l);
    }
}

/// The octave of a tempo ratio that is nearest to 1.
pub(crate) fn fold(ratio: f64) -> f64 {
    let mut r = ratio;
    if !(0.01..=100.0).contains(&r) {
        return 1.0;
    }
    while r > std::f64::consts::SQRT_2 {
        r /= 2.0;
    }
    while r < std::f64::consts::FRAC_1_SQRT_2 {
        r *= 2.0;
    }
    r
}

fn level(v: f32, most: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, most)
    } else {
        0.0
    }
}
