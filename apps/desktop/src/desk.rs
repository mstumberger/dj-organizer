//! What the page and a MIDI controller do to the mixer. Both come through here, so that a knob and the mouse
//! do the same.

use std::{
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

use anyhow::{Context, bail, ensure};
use dj_organizer_player::{Command, Grid, Player, plan::Style, tapped};
use serde::{Deserialize, Serialize};

use crate::{cues::CueBook, grids::Grids, hands::Hands, locked};

/// Two taps further apart than this do not belong together.
const TAP_PAUSE: f64 = 2.5;
const MOST_TAPS: usize = 32;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
pub(crate) enum Action {
    Play,
    Pause,
    Cue,
    Sync(bool),
    KeyLock(bool),
    /// Seconds.
    Seek(f64),
    /// Beats.
    Jump(f64),
    /// Percent; 0 is the original.
    Tempo(f64),
    Gain(f32),
    Low(f32),
    Mid(f32),
    High(f32),
    /// Beats. The length that runs already ends the loop.
    Loop(f64),
    LoopIn,
    LoopOut,
    LoopHalve,
    LoopDouble,
    /// By its own length, 1 on and -1 back.
    LoopMove(f64),
    LoopOn(bool),
    /// Level of the metronome, 0 is off.
    Click(f32),
    /// Milliseconds.
    GridShift(f64),
    /// Beats per minute more.
    GridBpm(f64),
    GridHalve,
    GridDouble,
    /// Beat 1 is what is heard now.
    GridHere,
    GridTap,
    /// The grid as it was when the track was loaded.
    GridUndo,
    /// A cue, 0 to 7: go there, or make one here.
    Pad(u8),
    /// Move the cue here.
    PadSet(u8),
    PadDelete(u8),
    PadName {
        slot: u8,
        name: String,
    },
    /// 0xRRGGBB, or the colour of its kind.
    PadColor {
        slot: u8,
        color: Option<u32>,
    },
    /// "mix_in", "mix_out", or a plain cue.
    PadKind {
        slot: u8,
        kind: Option<String>,
    },
    /// Loop so many beats from the cue on.
    PadLoop {
        slot: u8,
        beats: f64,
    },
    /// Automatic cues that were taken away come back.
    PadRestore,
}

/// Remembered between starts.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub(crate) struct Choices {
    /// Of a transition of the preview, see `Style`.
    pub beats: u32,
    pub seconds: f64,
    pub hold: f64,
    pub bass_swap: bool,
    /// Of the crossfader, see `Command::Curve`.
    pub curve: f32,
    /// Waveforms in the colours of the bands.
    pub bands: bool,
    /// Both decks are zoomed together.
    pub linked: bool,
}

/// Those that are to change.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct ChoicesArgs {
    beats: Option<u32>,
    seconds: Option<f64>,
    hold: Option<f64>,
    bass_swap: Option<bool>,
    curve: Option<f32>,
    bands: Option<bool>,
    linked: Option<bool>,
}

impl Default for Choices {
    fn default() -> Self {
        let s = Style::default();
        Self {
            beats: s.beats,
            seconds: s.seconds,
            hold: s.hold,
            bass_swap: s.bass_swap,
            curve: 0.5,
            bands: true,
            linked: true,
        }
    }
}

impl Choices {
    pub fn style(&self) -> Style {
        Style {
            beats: self.beats,
            seconds: self.seconds,
            hold: self.hold,
            bass_swap: self.bass_swap,
        }
    }

    fn with(self, a: &ChoicesArgs) -> Option<Self> {
        let new = Self {
            beats: a.beats.unwrap_or(self.beats),
            seconds: a.seconds.unwrap_or(self.seconds),
            hold: a.hold.unwrap_or(self.hold),
            bass_swap: a.bass_swap.unwrap_or(self.bass_swap),
            curve: a.curve.unwrap_or(self.curve),
            bands: a.bands.unwrap_or(self.bands),
            linked: a.linked.unwrap_or(self.linked),
        };
        (new.style().is_valid() && (0.0..=0.95).contains(&new.curve)).then_some(new)
    }

    /// What cannot be understood counts as not chosen.
    fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice::<ChoicesArgs>(&b).ok())
            .and_then(|a| Self::default().with(&a))
            .unwrap_or_default()
    }
}

/// All or nothing: a crash leaves the old file.
pub(crate) fn write_whole(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut new = path.as_os_str().to_owned();
    new.push(".new");
    fs::write(&new, bytes)?;
    fs::rename(&new, path)
}

pub(crate) struct Desk {
    pub player: Arc<Player>,
    pub grids: Mutex<Grids>,
    /// Taken after `grids`.
    pub cues: Mutex<CueBook>,
    /// Held while corrected grids and cues are saved. Taken before `grids`.
    pub saving: Mutex<()>,
    pub hands: Mutex<Hands>,
    choices: Mutex<Choices>,
    taps: Mutex<[Vec<f64>; 2]>,
    clock: Instant,
    /// What went wrong where no page was waiting for an answer.
    said: Mutex<Vec<String>>,
    dir: PathBuf,
}

const NO_GRID: &str = "has no beat grid. Press Analyse on the deck, set its BPM and first beat in the Library, or tap it in.";

impl Desk {
    /// `dir` is where the settings are.
    pub fn new(player: Arc<Player>, dir: PathBuf) -> Self {
        let choices = Choices::load(&dir.join("mixer.json"));
        player.set_style(choices.style());
        // Without a sound device it is taken in with the next command.
        let _ = player.post(Command::Curve(choices.curve));
        let (hands, problem) = Hands::load(dir.join("midi.json"));
        Self {
            player,
            grids: Mutex::new(Grids::load(dir.join("grids.json"))),
            cues: Mutex::new(CueBook::new(dir.join("cues.db"))),
            saving: Mutex::default(),
            hands: Mutex::new(hands),
            choices: Mutex::new(choices),
            taps: Mutex::default(),
            clock: Instant::now(),
            said: Mutex::new(problem.into_iter().collect()),
            dir,
        }
    }

    pub fn say(&self, text: String) {
        let mut said = locked(&self.said);
        if !said.contains(&text) && said.len() < 5 {
            said.push(text);
        }
    }

    pub fn take_said(&self) -> Option<String> {
        let mut said = locked(&self.said);
        (!said.is_empty()).then(|| said.drain(..).collect::<Vec<_>>().join("\n"))
    }

    pub fn choose(&self, a: &ChoicesArgs) -> anyhow::Result<Choices> {
        let mut choices = locked(&self.choices);
        let new = choices.with(a).context(
            "A transition is 8 to 128 beats or 2 to 30 seconds long, with up to 75% of rest.",
        )?;
        if new != *choices {
            *choices = new;
            self.player.set_style(new.style());
            self.send(Command::Curve(new.curve), false)?;
            write_whole(&self.dir.join("mixer.json"), &serde_json::to_vec(&new)?)
                .context("the choice could not be saved")?;
        }
        Ok(new)
    }

    /// `wait`: until the sound has taken it in. A controller does not wait.
    pub fn send(&self, command: Command, wait: bool) -> anyhow::Result<()> {
        let done = if wait {
            self.player.send(command)
        } else {
            self.player.post(command)
        };
        done.map_err(|why| anyhow::anyhow!(why))
    }

    pub fn act(&self, d: usize, action: &Action, wait: bool) -> anyhow::Result<()> {
        let views = self.player.decks();
        let own = &views[d];
        ensure!(own.serial != 0, "Load a track on this deck first.");
        let on_grid = || {
            ensure!(own.grid.is_some(), "This track {NO_GRID}");
            Ok(())
        };
        let command = match *action {
            Action::Play => Command::Play(d),
            Action::Pause => Command::Pause(d),
            Action::Cue => Command::Cue(d),
            Action::Sync(on) => {
                if on {
                    let other = &views[1 - d];
                    ensure!(other.serial != 0, "Load a track on the other deck first.");
                    on_grid()?;
                    ensure!(
                        other.grid.is_some(),
                        "The track on the other deck {NO_GRID}"
                    );
                }
                Command::Sync(d, on)
            }
            Action::KeyLock(on) => Command::KeyLock(d, on),
            Action::Seek(s) => Command::Seek(d, s),
            Action::Jump(beats) => {
                on_grid()?;
                Command::Jump(d, beats)
            }
            Action::Tempo(percent) => Command::Tempo(d, 1.0 + percent / 100.0),
            Action::Gain(g) => Command::Gain(d, g),
            Action::Low(g) => Command::Eq(d, 0, g),
            Action::Mid(g) => Command::Eq(d, 1, g),
            Action::High(g) => Command::Eq(d, 2, g),
            Action::Loop(beats) => {
                on_grid()?;
                match own.looped {
                    Some(l) if l.on && l.beats == beats => Command::LoopOn(d, false),
                    _ => Command::Loop(d, beats),
                }
            }
            Action::LoopIn => Command::LoopIn(d),
            Action::LoopOut => {
                let started = own.loop_in.is_some() || own.looped.is_some_and(|l| l.on);
                ensure!(started, "Press In where the loop starts first.");
                Command::LoopOut(d)
            }
            Action::LoopHalve => Command::LoopScale(d, 0.5),
            Action::LoopDouble => Command::LoopScale(d, 2.0),
            Action::LoopMove(by) => Command::LoopMove(d, by),
            Action::LoopOn(on) => {
                ensure!(!on || own.looped.is_some(), "Set a loop first.");
                Command::LoopOn(d, on)
            }
            Action::Click(level) => {
                if level > 0.0 {
                    on_grid()?;
                }
                Command::Click(d, level)
            }
            Action::GridShift(_)
            | Action::GridBpm(_)
            | Action::GridHalve
            | Action::GridDouble
            | Action::GridHere
            | Action::GridTap
            | Action::GridUndo => return self.correct(d, action, wait),
            Action::Pad(_)
            | Action::PadSet(_)
            | Action::PadDelete(_)
            | Action::PadName { .. }
            | Action::PadColor { .. }
            | Action::PadKind { .. }
            | Action::PadLoop { .. }
            | Action::PadRestore => return self.cue(d, action, wait),
        };
        self.send(command, wait)
    }

    fn correct(&self, d: usize, action: &Action, wait: bool) -> anyhow::Result<()> {
        ensure!(!self.player.mixing(), "Stop the mix preview first.");
        let (_, track) = self
            .player
            .on_deck(d)
            .context("Load a track on this deck first.")?;
        let mut grids = locked(&self.grids);
        // Read under the lock, so that two changes at once both count.
        let view = self.player.decks()[d].clone();
        let grid = || view.grid.with_context(|| format!("This track {NO_GRID}"));
        let new = if *action == Action::GridUndo {
            grids.undo(track.id)?
        } else {
            let changed = match *action {
                Action::GridShift(ms) => grid()?.shifted(ms / 1000.0),
                Action::GridBpm(by) => {
                    let g = grid()?;
                    g.with_bpm(g.bpm + by, view.heard)
                }
                Action::GridHalve => grid()?.scaled(0.5),
                Action::GridDouble => grid()?.scaled(2.0),
                Action::GridHere => grid()?.with_one_at(view.heard),
                Action::GridTap => {
                    let Some(bpm) = self.tap(d) else {
                        return Ok(());
                    };
                    // Tapped to what is heard, which may be faster than the track.
                    let bpm = (bpm / view.tempo * 100.0).round() / 100.0;
                    match view.grid {
                        Some(g) => g.with_bpm(bpm, view.heard),
                        None => Grid::new(bpm, 0.0)
                            .and_then(|g| Grid::new(bpm, view.heard.rem_euclid(4.0 * g.beat()))),
                    }
                }
                _ => bail!("not a change of the grid"),
            };
            let new = changed
                .filter(|g| g.first() < track.seconds())
                .context("The grid cannot be like that: 20 to 400 BPM, and beat 1 in the track.")?;
            grids.change(track.id, new)?;
            Some(new)
        };
        locked(&self.cues).grid_moved(&track, new);
        self.set_grid(track.id, new, wait)
    }

    /// The same track may be on both decks.
    fn set_grid(&self, id: i64, grid: Option<Grid>, wait: bool) -> anyhow::Result<()> {
        for d in 0..2 {
            if self.player.on_deck(d).is_some_and(|(_, t)| t.id == id) {
                self.send(Command::Grid(d, grid), wait)?;
            }
        }
        Ok(())
    }

    /// A track was analysed, maybe while it is on a deck. `row`: BPM and first beat, unless they were set
    /// by hand.
    pub fn analysed(&self, db: &Path, id: i64, row: Option<(f64, f64)>) {
        let mut grids = locked(&self.grids);
        let new = row.and_then(|(bpm, first)| grids.analysed(db, id, bpm, first));
        // A preview keeps the grids it was planned with.
        if new.is_some() && !self.player.mixing() {
            // Fails only without a sound thread; the next load has the grid.
            let _ = self.set_grid(id, new, false);
        }
    }

    /// The tempo of the taps so far, once there are enough.
    fn tap(&self, d: usize) -> Option<f64> {
        let now = self.clock.elapsed().as_secs_f64();
        let taps = &mut locked(&self.taps)[d];
        if taps.last().is_some_and(|t| now - t > TAP_PAUSE) {
            taps.clear();
        }
        if taps.len() >= MOST_TAPS {
            taps.remove(0);
        }
        taps.push(now);
        tapped(taps)
    }

    /// Taps so far, for the page.
    pub fn tapped(&self, d: usize) -> usize {
        let now = self.clock.elapsed().as_secs_f64();
        let taps = &locked(&self.taps)[d];
        match taps.last() {
            Some(t) if now - t <= TAP_PAUSE => taps.len(),
            _ => 0,
        }
    }
}
