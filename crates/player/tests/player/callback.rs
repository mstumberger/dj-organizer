//! The audio callback must not allocate or free: the program aborts if it does.

use assert_no_alloc::{AllocDisabler, assert_no_alloc};
use dj_organizer_player::{Command, Program, plan};

use crate::common::*;

#[global_allocator]
static ALLOCATOR: AllocDisabler = AllocDisabler;

#[test]
fn rendering_does_not_allocate_or_free() {
    let mut rig = Rig::new();
    let mut out = vec![0.0f32; 1024];
    let mut render = |rig: &mut Rig, commands: Vec<Command>| {
        for c in commands {
            rig.send(c);
        }
        for _ in 0..40 {
            assert_no_alloc(|| rig.engine.render(&mut out));
        }
    };
    // Every track has no other owner than the engine, so letting one go in there would free it.
    let song = |bpm| clicks(44_100, 40.0, bpm, 0.2);
    for round in 0..3 {
        let loads = [0, 1].map(|d| Command::Load(d, rig.loaded(&song(120.0 + f64::from(round)))));
        render(&mut rig, loads.into());
        render(
            &mut rig,
            vec![Command::Play(0), Command::Sync(1, true), Command::Play(1)],
        );
        render(
            &mut rig,
            vec![
                Command::Seek(0, 9.0),
                Command::Jump(1, 4.0),
                Command::Tempo(0, 1.05),
                Command::KeyLock(1, false),
                Command::Eq(0, 0, 0.0),
                Command::Gain(1, 0.5),
                Command::Crossfade(0.3),
                Command::Master(0.9),
            ],
        );
        let g = |bpm| dj_organizer_player::Grid::new(bpm, 0.21);
        for beats in [0.25, 4.0] {
            render(
                &mut rig,
                vec![
                    Command::Click(0, 0.5),
                    Command::Loop(0, beats),
                    Command::LoopIn(1),
                    Command::Grid(0, g(121.0)),
                ],
            );
            render(
                &mut rig,
                vec![
                    Command::LoopOut(1),
                    Command::LoopScale(0, 0.5),
                    Command::LoopMove(0, 1.0),
                    Command::Grid(1, g(126.0)),
                ],
            );
            render(
                &mut rig,
                vec![
                    Command::LoopOn(0, false),
                    Command::LoopOn(1, false),
                    Command::LoopOn(0, true),
                    Command::LoopScale(0, 2.0),
                    Command::Seek(1, 3.0),
                ],
            );
        }
        render(&mut rig, vec![Command::Cue(0), Command::Pause(1)]);
        let (a, b, c) = (song(126.0), song(128.0), song(125.0));
        let style = plan::Style::default();
        let first = plan::pair(&(&*a).into(), &(&*b).into(), 0.0, false, &style);
        let second = plan::pair(&(&*b).into(), &(&*c).into(), first.free_from, false, &style);
        let start = Program {
            serial: 1,
            transition: first.transition,
            outgoing: Some(rig.loaded(&a)),
            incoming: rig.loaded(&b),
            after: None,
        };
        let next = Program {
            serial: 2,
            transition: second.transition,
            outgoing: None,
            incoming: rig.loaded(&c),
            after: Some(1),
        };
        drop((a, b, c));
        render(
            &mut rig,
            vec![Command::Mix(start), Command::Mix(next), Command::MixEnd],
        );
        for _ in 0..120 {
            render(&mut rig, vec![]);
        }
        assert_eq!(rig.shared.mix_serial(), 2);
        render(&mut rig, vec![Command::Stop, Command::Unload(0)]);
        while rig.done.pop().is_ok() {}
    }
}
