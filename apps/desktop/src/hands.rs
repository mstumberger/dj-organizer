//! What the knobs and buttons of a MIDI controller do. Their messages go to the player from here, on the
//! thread of the port, so that they also work with the window in the background.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Instant};

use anyhow::{Context, ensure};
use dj_organizer_midi::{
    Binding, Book, How, Hub, Learned, Learner, Message, Move, Pickup, Reader, Source, Want,
};
use dj_organizer_player::Command;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    App,
    desk::{Action, Desk},
    lines, locked,
};

/// Percent of tempo at both ends, as in the page.
const TEMPO: f64 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Fader {
    Tempo,
    Gain,
    /// Low, mid and high are 0 to 2.
    Band(usize),
    Crossfader,
    Volume,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Switch {
    Play,
    Sync,
    KeyLock,
    Loop,
    Click,
}

/// Something of the mixer that can be bound.
#[derive(Debug, Clone, PartialEq)]
enum Part {
    Turn(Fader),
    Toggle(Switch),
    Press(Action),
    /// The track that is selected in the page.
    Load,
}

/// The names the page uses: "a.low", "b.loop:4", "crossfader". The number is the deck.
fn part(name: &str) -> Option<(usize, Part)> {
    use {Fader::*, Part::*};
    let (d, rest) = match name.split_once('.') {
        None => {
            let fader = match name {
                "crossfader" => Crossfader,
                "volume" => Volume,
                _ => return None,
            };
            return Some((0, Turn(fader)));
        }
        Some(("a", rest)) => (0, rest),
        Some(("b", rest)) => (1, rest),
        _ => return None,
    };
    let found = match rest {
        "tempo" => Turn(Tempo),
        "gain" => Turn(Gain),
        "low" => Turn(Band(0)),
        "mid" => Turn(Band(1)),
        "high" => Turn(Band(2)),
        "play" => Toggle(Switch::Play),
        "sync" => Toggle(Switch::Sync),
        "key_lock" => Toggle(Switch::KeyLock),
        "loop_on" => Toggle(Switch::Loop),
        "click" => Toggle(Switch::Click),
        "load" => Load,
        "cue" => Press(Action::Cue),
        "loop_in" => Press(Action::LoopIn),
        "loop_out" => Press(Action::LoopOut),
        "loop_halve" => Press(Action::LoopHalve),
        "loop_double" => Press(Action::LoopDouble),
        "grid_halve" => Press(Action::GridHalve),
        "grid_double" => Press(Action::GridDouble),
        "grid_here" => Press(Action::GridHere),
        "grid_tap" => Press(Action::GridTap),
        "grid_undo" => Press(Action::GridUndo),
        _ => {
            let (action, value) = rest.split_once(':')?;
            let v: f64 = value.parse().ok().filter(|v: &f64| v.is_finite())?;
            Press(match action {
                "jump" if v.abs() <= 64.0 => Action::Jump(v),
                "loop" if (0.03..=64.0).contains(&v) => Action::Loop(v),
                // The pads of the cues, 1 to 8.
                "cue" if (1.0..=8.0).contains(&v) && v.fract() == 0.0 => Action::Pad(v as u8 - 1),
                "loop_move" if v.abs() == 1.0 => Action::LoopMove(v),
                "grid_shift" if v.abs() <= 1000.0 => Action::GridShift(v),
                "grid_bpm" if v.abs() <= 10.0 => Action::GridBpm(v),
                _ => return None,
            })
        }
    };
    Some((d, found))
}

#[cfg(test)]
pub(crate) fn is_part(name: &str) -> bool {
    part(name).is_some()
}

/// A knob for a knob, a button for a button.
fn fits(b: &Binding) -> bool {
    let button = matches!(b.how, How::Press | How::Hold);
    part(&b.target).is_some_and(|(_, p)| matches!(p, Part::Turn(_)) != button)
}

struct Learning {
    target: String,
    learner: Learner,
    unclear: Option<(String, Source)>,
}

pub(crate) struct Hands {
    book: Book,
    path: PathBuf,
    /// By target.
    states: HashMap<String, (Reader, Pickup)>,
    learning: Option<Learning>,
    /// Changes with the bindings, so that the page asks for them only then.
    revision: u64,
    /// How often "load the selected track" was pressed, per deck.
    loads: [u64; 2],
}

/// What a message asks for, worked out under the lock and done without it.
enum Order {
    Turn(usize, Fader, f64),
    Do(usize, Action),
}

impl Hands {
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let (book, said) = Book::load(&path, fits);
        let hands = Self {
            book,
            path,
            states: HashMap::new(),
            learning: None,
            revision: 1,
            loads: [0; 2],
        };
        (hands, said)
    }

    fn save(&mut self) -> anyhow::Result<()> {
        self.revision += 1;
        self.book
            .save(&self.path)
            .context("The MIDI settings could not be saved")
    }

    fn bind(&mut self, port: String, source: Source, how: How) -> anyhow::Result<()> {
        let Some(l) = self.learning.take() else {
            return Ok(());
        };
        let new = Binding {
            port,
            source,
            how,
            target: l.target,
        };
        ensure!(new.sound() && fits(&new), "This control does not fit here.");
        self.states.remove(&new.target);
        self.book.bind(new);
        self.save()
    }

    /// Looks whether the control that is being learned has shown enough.
    fn learn(&mut self, now: Instant) -> anyhow::Result<()> {
        let Some(l) = self.learning.as_mut().filter(|l| l.unclear.is_none()) else {
            return Ok(());
        };
        match l.learner.result(now) {
            Some(Learned::Found { port, source, how }) => self.bind(port, source, how),
            Some(Learned::Unclear { port, source }) => {
                l.unclear = Some((port, source));
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl Fader {
    /// Where it is now, 0 to 1.
    fn get(self, desk: &Desk, d: usize) -> f64 {
        let deck = || desk.player.decks()[d].clone();
        match self {
            Self::Tempo => ((deck().tempo - 1.0) * 100.0 + TEMPO) / (2.0 * TEMPO),
            Self::Gain => f64::from(deck().gain) / 2.0,
            Self::Band(i) => f64::from(deck().eq[i]) / 2.0,
            Self::Crossfader => f64::from(desk.player.levels().0),
            Self::Volume => f64::from(desk.player.levels().1),
        }
    }

    fn set(self, d: usize, to: f64) -> Command {
        match self {
            Self::Tempo => Command::Tempo(d, 1.0 + (to * 2.0 - 1.0) * TEMPO / 100.0),
            Self::Gain => Command::Gain(d, (to * 2.0) as f32),
            Self::Band(i) => Command::Eq(d, i, (to * 2.0) as f32),
            Self::Crossfader => Command::Crossfade(to as f32),
            Self::Volume => Command::Master(to as f32),
        }
    }

    /// One step of an endless knob, the same as one notch of the mouse wheel.
    fn step(self) -> f64 {
        match self {
            Self::Tempo => 0.1 / (2.0 * TEMPO),
            _ => 0.01,
        }
    }
}

impl Switch {
    fn is_on(self, desk: &Desk, d: usize) -> bool {
        let v = &desk.player.decks()[d];
        match self {
            Self::Play => v.playing,
            Self::Sync => v.synced,
            Self::KeyLock => v.key_lock,
            Self::Loop => v.looped.is_some_and(|l| l.on),
            Self::Click => v.click > 0.0,
        }
    }

    fn action(self, on: bool) -> Action {
        match self {
            Self::Play if on => Action::Play,
            Self::Play => Action::Pause,
            Self::Sync => Action::Sync(on),
            Self::KeyLock => Action::KeyLock(on),
            Self::Loop => Action::LoopOn(on),
            Self::Click => Action::Click(if on { 0.5 } else { 0.0 }),
        }
    }
}

impl Desk {
    /// One message of a controller.
    pub fn midi(&self, port: &str, m: &Message) {
        let now = Instant::now();
        let mut orders = Vec::new();
        {
            let mut hands = locked(&self.hands);
            if let Some(l) = &mut hands.learning {
                if l.unclear.is_none() {
                    l.learner.hear(port, m, now);
                }
                if let Err(e) = hands.learn(now) {
                    self.say(lines(&format!("{e:#}")));
                }
                return;
            }
            let Hands {
                book,
                states,
                loads,
                ..
            } = &mut *hands;
            for b in book.bindings.iter().filter(|b| b.port == port) {
                let (reader, pickup) = states.entry(b.target.clone()).or_default();
                let Some(moved) = reader.read(b.source, b.how, m) else {
                    continue;
                };
                let Some((d, part)) = part(&b.target) else {
                    continue;
                };
                match (part, moved) {
                    (Part::Turn(f), Move::To(to)) => {
                        // Asked before the switch, so that the control is known when it is turned on.
                        if pickup.takes(to, f.get(self, d), now) || !book.pickup {
                            orders.push(Order::Turn(d, f, to));
                        }
                    }
                    (Part::Turn(f), Move::By(steps)) => {
                        let to = pickup.by(f64::from(steps) * f.step(), f.get(self, d), now);
                        orders.push(Order::Turn(d, f, to));
                    }
                    (Part::Toggle(s), Move::Press) => {
                        let on = b.how == How::Hold || !s.is_on(self, d);
                        orders.push(Order::Do(d, s.action(on)));
                    }
                    (Part::Toggle(s), Move::Release) if b.how == How::Hold => {
                        orders.push(Order::Do(d, s.action(false)));
                    }
                    (Part::Press(a), Move::Press) => orders.push(Order::Do(d, a)),
                    (Part::Load, Move::Press) => loads[d] += 1,
                    _ => {}
                }
            }
        }
        for order in orders {
            match order {
                // During a preview the faders belong to it; a knob that is touched then is no mistake.
                Order::Turn(d, f, to) => _ = self.player.post(f.set(d, to)),
                Order::Do(d, a) => {
                    if let Err(e) = self.act(d, &a, false) {
                        self.say(lines(&format!("{e:#}")));
                    }
                }
            }
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct LearnArgs {
    /// None: stop waiting.
    target: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct AnswerArgs {
    how: How,
}

#[derive(Deserialize)]
pub(crate) struct ForgetArgs {
    /// None: all of them.
    target: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct ChangeArgs {
    pickup: Option<bool>,
    target: Option<String>,
    how: Option<How>,
}

impl App {
    /// With the MIDI controllers of the system, or a stand-in.
    pub fn with_midi(mut self, ports: Box<dyn dj_organizer_midi::Ports>) -> Self {
        let desk = self.desk.clone();
        self.hub = Hub::new(ports, move |port, m| desk.midi(port, m));
        self
    }

    /// What has to be done now and then without the page.
    pub(crate) fn tick(&self, look_for_controllers: bool) {
        self.save_grids(false);
        self.save_cues(false);
        if let Err(e) = locked(&self.desk.hands).learn(Instant::now()) {
            self.desk.say(lines(&format!("{e:#}")));
        }
        if look_for_controllers {
            self.hub.refresh();
        }
    }

    /// Calls `tick` until the program ends.
    pub fn watch(self: &Arc<Self>) {
        let app = Arc::downgrade(self);
        std::thread::spawn(move || {
            for n in 0u32.. {
                let Some(app) = app.upgrade() else { return };
                app.tick(n.is_multiple_of(10));
                drop(app);
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        });
    }

    /// The part of `player` that is about controllers.
    pub(crate) fn midi_short(&self) -> Value {
        let ports = self.hub.count();
        let hands = locked(&self.desk.hands);
        let learning = hands
            .learning
            .as_ref()
            .map(|l| json!({"target": l.target, "unclear": l.unclear.is_some()}));
        json!({
            "ports": ports,
            "learning": learning,
            "revision": hands.revision,
            "loads": hands.loads,
        })
    }

    pub(crate) fn midi_view(&self) -> Value {
        let ports: Vec<Value> = self
            .hub
            .view()
            .into_iter()
            .map(|p| json!({"name": p.name, "active": p.active, "problem": p.problem}))
            .collect();
        let hands = locked(&self.desk.hands);
        json!({
            "ports": ports,
            "pickup": hands.book.pickup,
            "bindings": hands.book.bindings,
            "revision": hands.revision,
        })
    }

    pub(crate) fn midi_learn(&self, a: LearnArgs) -> anyhow::Result<Value> {
        let learning = match a.target {
            None => None,
            Some(target) => {
                let (_, part) = part(&target).context("This cannot be moved by MIDI.")?;
                let want = match part {
                    Part::Turn(_) => Want::Fader,
                    _ => Want::Button,
                };
                Some(Learning {
                    target,
                    learner: Learner::new(want),
                    unclear: None,
                })
            }
        };
        locked(&self.desk.hands).learning = learning;
        Ok(self.player_view())
    }

    /// How the control that could not be made out speaks.
    pub(crate) fn midi_answer(&self, a: AnswerArgs) -> anyhow::Result<Value> {
        let mut hands = locked(&self.desk.hands);
        let unclear = hands.learning.as_mut().and_then(|l| l.unclear.take());
        let (port, source) = unclear.context("No control is waiting for an answer.")?;
        hands.bind(port, source, a.how)?;
        drop(hands);
        Ok(self.player_view())
    }

    pub(crate) fn midi_forget(&self, a: ForgetArgs) -> anyhow::Result<Value> {
        let mut hands = locked(&self.desk.hands);
        match a.target {
            Some(t) => hands.book.bindings.retain(|b| b.target != t),
            None => hands.book.bindings.clear(),
        }
        hands.save()?;
        drop(hands);
        Ok(self.midi_view())
    }

    pub(crate) fn midi_change(&self, a: ChangeArgs) -> anyhow::Result<Value> {
        let mut hands = locked(&self.desk.hands);
        if let Some(on) = a.pickup {
            hands.book.pickup = on;
        }
        if let Some((target, how)) = a.target.zip(a.how) {
            let b = hands.book.bindings.iter_mut().find(|b| b.target == target);
            let b = b.context("Nothing is bound to this any more.")?;
            let new = Binding { how, ..b.clone() };
            ensure!(
                new.sound() && fits(&new),
                "This control cannot be used like that."
            );
            *b = new;
            hands.states.remove(&target);
        }
        hands.save()?;
        drop(hands);
        Ok(self.midi_view())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_names_can_be_bound() {
        assert_eq!(part("a.low"), Some((0, Part::Turn(Fader::Band(0)))));
        assert_eq!(
            part("b.loop:0.25"),
            Some((1, Part::Press(Action::Loop(0.25))))
        );
        assert_eq!(
            part("b.jump:-4"),
            Some((1, Part::Press(Action::Jump(-4.0))))
        );
        assert_eq!(part("crossfader"), Some((0, Part::Turn(Fader::Crossfader))));
        for bad in [
            "",
            ".",
            "a",
            "c.low",
            "a.crossfader",
            "low",
            "a.loop",
            "a.loop:",
            "a.loop:NaN",
            "a.loop:1e9",
            "a.jump:inf",
            "a.seek:3",
            "a.low:1",
            "a.a.low",
        ] {
            assert_eq!(part(bad), None, "{bad}");
        }
    }
}
