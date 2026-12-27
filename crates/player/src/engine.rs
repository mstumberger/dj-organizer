//! Everything between two tracks in memory and the loudspeaker. `render` runs in the audio
//! callback: it does not allocate, free, lock or wait. Tracks it is done with go back through a queue.

use std::sync::{
    Arc,
    atomic::{
        AtomicBool, AtomicU8, AtomicU32, AtomicU64,
        Ordering::{Acquire, Relaxed, Release},
    },
};

use rtrb::{Consumer, Producer, RingBuffer};

use crate::{
    dsp::{Bands, Kernel, Limiter, Slew},
    plan::Transition,
    track::Track,
    voice::{Stretch, Voice},
};

/// Gains, tempo and the mix are looked at once per block.
const BLOCK: usize = 32;
/// One command gives back at most this many tracks.
const ROOM: usize = 8;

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
    Gain(usize, f32),
    /// Band 0 to 2 for low, mid and high.
    Eq(usize, usize, f32),
    /// 0 is deck A, 1 is deck B.
    Crossfade(f32),
    Master(f32),
    Mix(Program),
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
#[derive(Default)]
pub struct Shared {
    pub(crate) decks: [DeckShared; 2],
    pub(crate) crossfader: AtomicU32,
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
}

impl Shared {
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
    voice: Voice,
    /// `None`: the track that is still on the deck.
    track: Option<Loaded>,
    fade: f32,
}

struct Deck {
    loaded: Option<Loaded>,
    voice: Voice,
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
            voice: Voice::new(0.0, 1.0, true),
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
            .map_or(0.0, |t| self.voice.at / f64::from(t.rate))
    }

    /// Beats played per second, now.
    fn beats(&self) -> Option<f64> {
        Some(self.track()?.grid?.bpm / 60.0 * self.tempo)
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
    master: Slew,
    limiter: Limiter,
    stretch: Stretch,
    mix: Option<Mix>,
    next: Option<Program>,
    mix_ends: bool,
    commands: Consumer<Command>,
    done: Producer<Loaded>,
    shared: Arc<Shared>,
}

/// The engine, where its commands go in, and where tracks it is done with come out. Those must be
/// taken out now and then: a full queue makes the engine wait with new commands.
pub fn engine(rate: u32) -> (Engine, Producer<Command>, Consumer<Loaded>, Arc<Shared>) {
    let (send, commands) = RingBuffer::new(256);
    let (done, garbage) = RingBuffer::new(64);
    let shared = Arc::new(Shared::default());
    let rate = f64::from(rate);
    let mut engine = Engine {
        rate,
        decks: [Deck::new(1.0, rate), Deck::new(1.0, rate)],
        crossfader: 0.5,
        master: Slew::new(0.8),
        limiter: Limiter::new(rate),
        stretch: Stretch::new(rate),
        mix: None,
        next: None,
        mix_ends: false,
        commands,
        done,
        shared: shared.clone(),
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
                d.voice = Voice::new(d.voice.at, step, d.voice.lock);
            }
        }
    }

    /// Silence at once, for when nothing listens any more. Not for the callback.
    pub fn halt(&mut self) {
        self.command(Command::Stop);
        for d in &mut self.decks {
            d.fade.finish();
            d.ghost = None;
        }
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
            rest = more;
        }
        rest.fill(0.0);
        self.publish();
    }

    fn block(&mut self, out: &mut [f32]) {
        self.follow();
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
            for sum in &mut sum[..frames] {
                let mut x = [0.0; 2];
                let fade = d.fade.next();
                if fade > 0.0 {
                    x = d.voice.next(&own.track, &own.kernel, stretch, d.tempo);
                    x = x.map(|v| v * fade * trim);
                }
                if let Some(g) = &mut d.ghost
                    && g.fade > 0.0
                {
                    let l = g.track.as_ref().unwrap_or(own);
                    let y = g.voice.next(&l.track, &l.kernel, stretch, d.tempo);
                    x = [0, 1].map(|c| x[c] + y[c] * g.fade * l.track.trim);
                    g.fade = (g.fade - ghost_step).max(0.0);
                }
                let eq = [0, 1, 2].map(|i| d.eq[i].next());
                let gain = d.gain.next();
                let y = d.bands.run(x, eq).map(|v| v * gain);
                d.level = d.level.max(y[0].abs()).max(y[1].abs());
                let side = d.side.next();
                *sum = [0, 1].map(|c| sum[c] + y[c] * side);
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
            if d.playing && d.voice.at >= end - 0.006 * d.voice.step * *rate * d.tempo {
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
        for (d, out) in self.decks.iter().zip(&s.decks) {
            out.serial
                .store(d.loaded.as_ref().map_or(0, |l| l.serial), Relaxed);
            out.seconds.store(d.seconds().to_bits(), Relaxed);
            out.tempo.store(d.tempo.to_bits(), Relaxed);
            out.playing.store(d.playing, Relaxed);
            out.synced.store(d.synced, Relaxed);
            out.key_lock.store(d.voice.lock, Relaxed);
            out.gain.store(d.gain.target.to_bits(), Relaxed);
            out.level.store(d.level.to_bits(), Relaxed);
            for (e, out) in d.eq.iter().zip(&out.eq) {
                out.store(e.target.to_bits(), Relaxed);
            }
        }
        s.crossfader.store(self.crossfader.to_bits(), Relaxed);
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
            Command::Play(d) => self.play(d),
            Command::Pause(d) => self.pause(d),
            Command::Cue(d) => {
                self.pause(d);
                let first = self.decks[d]
                    .track()
                    .and_then(|t| t.grid)
                    .map_or(0.0, |g| g.first());
                self.seek(d, first);
                // The old place fades as a ghost; the new one waits in silence.
                self.decks[d].fade.finish();
            }
            Command::Seek(d, s) => {
                self.seek(d, s);
                self.align(d);
            }
            Command::Jump(d, beats) => {
                if let Some(g) = self.decks[d].track().and_then(|t| t.grid) {
                    self.seek(d, self.decks[d].seconds() + beats * g.beat());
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
                if deck.voice.lock != on {
                    let voice = Voice::new(deck.voice.at, deck.voice.step, on);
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
            Command::Gain(d, g) => self.decks[d].gain.target = level(g, 2.0),
            Command::Eq(d, band, g) => {
                if let Some(e) = self.decks[d].eq.get_mut(band) {
                    e.target = level(g, 2.0);
                }
            }
            Command::Crossfade(x) => self.crossfade(level(x, 1.0)),
            Command::Master(g) => self.master.target = level(g, 1.0),
            Command::Mix(p) => {
                if let Some(old) = self.next.take() {
                    self.release(old.outgoing);
                    self.release(Some(old.incoming));
                }
                self.mix_ends = false;
                if p.outgoing.is_some() {
                    self.start_mix(p);
                } else {
                    self.next = Some(p);
                }
            }
            Command::MixEnd => self.mix_ends = true,
            Command::Stop => {
                if let Some(old) = self.next.take() {
                    self.release(old.outgoing);
                    self.release(Some(old.incoming));
                }
                if self.mix.take().is_some() {
                    self.end_mix();
                    self.decks.iter_mut().for_each(|d| d.glide = 0.0);
                }
                self.pause(0);
                self.pause(1);
            }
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
                voice: deck.voice,
                track: old,
                fade: deck.fade.value,
            });
        } else {
            give_back_one(old, &mut self.done);
        }
        let from = l.as_ref().map_or(1.0, |l| f64::from(l.track.rate));
        deck.voice = Voice::new(start.max(0.0) * from, from / rate, deck.voice.lock);
        deck.loaded = l;
        deck.synced = false;
        deck.tempo = 1.0;
        deck.glide = 0.0;
    }

    fn play(&mut self, d: usize) {
        let deck = &mut self.decks[d];
        let Some(t) = &deck.loaded else { return };
        if deck.voice.at >= t.track.frames.len() as f64 - 0.01 * f64::from(t.track.rate) {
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
        let voice = Voice::new(at, deck.voice.step, deck.voice.lock);
        self.jump(d, voice);
    }

    /// Goes on with another voice on the same track, without a click.
    fn jump(&mut self, d: usize, voice: Voice) {
        let deck = &mut self.decks[d];
        let quieter = |g: &Ghost| g.track.is_none() && g.fade < deck.fade.value;
        if deck.fade.value > 0.0 && deck.ghost.as_ref().is_none_or(quieter) {
            deck.ghost = Some(Ghost {
                voice: deck.voice,
                track: None,
                fade: deck.fade.value,
            });
            deck.fade.value = 0.0;
        }
        deck.voice = voice;
    }

    fn crossfade(&mut self, x: f32) {
        self.crossfader = x;
        let a = x * std::f32::consts::FRAC_PI_2;
        // Exactly 0 at the ends.
        self.decks[0].side.target = if x >= 1.0 { 0.0 } else { a.cos() };
        self.decks[1].side.target = if x <= 0.0 { 0.0 } else { a.sin() };
    }

    /// The tempo of a synced deck.
    fn follow(&mut self) {
        for d in 0..2 {
            if !self.decks[d].synced {
                continue;
            }
            let bpm = self.decks[d].track().and_then(|t| t.grid).map(|g| g.bpm);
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
        let grid = |d: &Deck| d.track().and_then(|t| t.grid);
        let (Some(g), Some(lead_grid)) = (grid(own), grid(lead)) else {
            return;
        };
        // 1, or 2 or a half when one BPM is about twice the other.
        let k = own.beats().unwrap_or(1.0) / lead.beats().unwrap_or(1.0);
        let wanted = lead_grid.beats_at(lead.seconds()) * k;
        let now = g.beats_at(own.seconds());
        let mut beat = wanted + 4.0 * ((now - wanted) / 4.0).round();
        if g.seconds_at(beat) < 0.0 {
            beat += 4.0;
        }
        let at = g.seconds_at(beat);
        if (at - own.seconds()).abs() > 1e-6 {
            self.seek(d, at);
        }
    }

    fn start_mix(&mut self, p: Program) {
        let t = p.transition;
        let fresh = p.outgoing.is_some();
        let out = match (&self.mix, &p.outgoing) {
            (Some(m), None) => 1 - m.out,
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
            deck.gain.target = 1.0;
            deck.eq.iter_mut().for_each(|e| e.target = 1.0);
            // A mix always keeps the key.
            if !deck.voice.lock {
                deck.voice = Voice::new(deck.voice.at, deck.voice.step, true);
            }
        }
        self.crossfade(out as f32);
        if t.start.is_some() || fresh {
            self.play(out);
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
                let toward = if into == 1 { x } else { 1.0 - x };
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
                        self.start_mix(next);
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
