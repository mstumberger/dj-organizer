//! Where one track goes over into the next. Only arithmetic: no sound, no files.

use crate::{
    engine::fold,
    track::{Grid, Track},
};

/// Without a grid: a plain crossfade of this many seconds.
const PLAIN: f64 = 8.0;
/// Heard before and after a transition.
const AROUND_BEATS: f64 = 16.0;
const AROUND_PLAIN: f64 = 6.0;
/// Tempos further apart than this are not matched: it would sound wrong.
const MOST_STRETCH: f64 = 0.10;

/// Times are seconds: `out_at` and `start` in the outgoing track, `in_at` in the incoming one, the
/// others in what is heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transition {
    pub out_at: f64,
    pub in_at: f64,
    pub length: f64,
    /// Tempo of the incoming track during the overlap; the outgoing one keeps its own.
    pub in_tempo: f64,
    /// The incoming track takes this long to come back to its own tempo.
    pub glide: f64,
    pub bass_swap: bool,
    /// Beats of the overlap, 0 for a plain crossfade.
    pub beats: u32,
    /// Jump here in the outgoing track first.
    pub start: Option<f64>,
    /// How long to play on after the overlap, before the next transition may start.
    pub tail: f64,
}

/// What the planner needs to know of a track.
#[derive(Debug, Clone, Copy)]
pub struct Item {
    /// Where the sound starts and ends, in seconds.
    pub sound: (f64, f64),
    pub grid: Option<Grid>,
}

impl From<&Track> for Item {
    fn from(t: &Track) -> Self {
        Self {
            sound: t.sound,
            grid: t.grid,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub transition: Transition,
    /// Why it is not a beat-matched mix.
    pub note: Option<String>,
    /// From here on the incoming track is free for its own transition.
    pub free_from: f64,
}

/// `not_before`: the outgoing track is still busy with the transition before until there.
/// `whole`: the tracks are played in full, not only around the transitions.
pub fn pair(out: &Item, into: &Item, not_before: f64, whole: bool) -> Planned {
    let (mut t, note) = match matched(out, into, not_before) {
        Ok(t) => (t, None),
        Err(why) => (plain(out, into, not_before), Some(why)),
    };
    let around = |g: Option<Grid>| match g {
        Some(g) if t.beats > 0 => AROUND_BEATS * g.beat(),
        _ => AROUND_PLAIN,
    };
    let (lead, tail) = (around(out.grid), around(into.grid));
    if !whole {
        t.start = Some((t.out_at - lead).max(0.0));
        t.tail = tail;
    }
    let mixed = t.in_at + t.length * t.in_tempo;
    let free_from = mixed + t.glide * (t.in_tempo + 1.0) / 2.0;
    Planned {
        transition: t,
        note,
        free_from,
    }
}

fn matched(out: &Item, into: &Item, not_before: f64) -> Result<Transition, String> {
    let (go, gi) = match (out.grid, into.grid) {
        (Some(a), Some(b)) => (a, b),
        (None, None) => return Err("both tracks have no beat grid".into()),
        (None, _) => return Err("the first track has no beat grid".into()),
        (_, None) => return Err("the second track has no beat grid".into()),
    };
    let in_tempo = fold(go.bpm / gi.bpm);
    if (in_tempo - 1.0).abs() > MOST_STRETCH {
        return Err(format!(
            "{:.0} and {:.0} BPM are too far apart to match",
            go.bpm, gi.bpm
        ));
    }
    let in_at = gi.first();
    let room = into.sound.1 - in_at;
    for beats in [32u32, 16, 8] {
        let length = f64::from(beats) * go.beat();
        // The incoming track needs as much again for its own way out.
        if length * in_tempo * 2.0 > room {
            continue;
        }
        let last = go.beats_at(out.sound.1) - f64::from(beats);
        for phrase in [32.0, 16.0] {
            let beat = ((last + 0.01) / phrase).floor() * phrase;
            let out_at = go.seconds_at(beat);
            if beat < 0.0 || out_at < not_before {
                continue;
            }
            let after = into.sound.1 - in_at - length * in_tempo;
            return Ok(Transition {
                out_at,
                in_at,
                length,
                in_tempo,
                glide: if (in_tempo - 1.0).abs() < 1e-6 {
                    0.0
                } else {
                    (AROUND_BEATS * gi.beat()).min(after / 4.0)
                },
                bass_swap: true,
                beats,
                start: None,
                tail: 0.0,
            });
        }
    }
    Err("a track is too short for a mix on the beat".into())
}

fn plain(out: &Item, into: &Item, not_before: f64) -> Transition {
    let end = out.sound.1;
    let length = PLAIN
        .min((end - not_before) / 2.0)
        .min((into.sound.1 - into.sound.0) / 3.0)
        .max(0.5);
    Transition {
        out_at: (end - length).max(0.0),
        in_at: into.sound.0,
        length,
        in_tempo: 1.0,
        glide: 0.0,
        bass_swap: false,
        beats: 0,
        start: None,
        tail: 0.0,
    }
}

/// The whole set, in its order.
pub fn plan(tracks: &[Item], whole: bool) -> Vec<Planned> {
    let mut free = 0.0;
    tracks
        .windows(2)
        .map(|w| {
            let p = pair(&w[0], &w[1], free, whole);
            free = p.free_from;
            p
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(bpm: f64, first: f64, end: f64) -> Item {
        Item {
            sound: (0.0, end),
            grid: Grid::new(bpm, first),
        }
    }

    #[test]
    fn mixes_start_on_phrases_near_the_end_and_keep_the_order() {
        let set = [
            item(126.0, 0.3, 301.0),
            item(128.0, 0.02, 280.0),
            item(130.0, 1.1, 350.0),
            item(65.0, 0.5, 300.0),
        ];
        for whole in [true, false] {
            let plans = plan(&set, whole);
            assert_eq!(plans.len(), 3);
            for (i, p) in plans.iter().enumerate() {
                let t = &p.transition;
                let (a, b) = (set[i].grid.unwrap(), set[i + 1].grid.unwrap());
                assert_eq!((p.note.clone(), t.beats, t.bass_swap), (None, 32, true));
                let beat = a.beats_at(t.out_at);
                assert!((beat / 32.0 - (beat / 32.0).round()).abs() < 1e-6, "{beat}");
                assert!((t.length - 32.0 * a.beat()).abs() < 1e-9);
                assert!(t.out_at + t.length <= set[i].sound.1 + 0.01);
                assert!(set[i].sound.1 - t.out_at < 64.0 * a.beat(), "near the end");
                assert_eq!(t.in_at, b.first());
                let heard = b.bpm * t.in_tempo;
                assert!((heard - a.bpm).abs() < 1e-9 || (heard * 2.0 - a.bpm).abs() < 1e-9);
                assert_eq!(t.start.is_none(), whole);
                assert_eq!(t.tail == 0.0, whole);
                if let Some(s) = t.start {
                    assert!((t.out_at - s - 16.0 * a.beat()).abs() < 1e-9);
                }
            }
        }
    }

    #[test]
    fn silence_at_the_end_is_not_mixed() {
        let mut a = item(120.0, 0.0, 200.0);
        a.sound.1 = 150.0;
        let p = pair(&a, &item(120.0, 0.0, 200.0), 0.0, true);
        assert!(p.transition.out_at + p.transition.length <= 150.01);
        assert_eq!(p.transition.glide, 0.0);
    }

    #[test]
    fn short_tracks_get_short_mixes_that_do_not_run_into_each_other() {
        let set = [
            item(120.0, 0.0, 200.0),
            item(122.0, 0.0, 26.0),
            item(121.0, 0.0, 200.0),
        ];
        let plans = plan(&set, true);
        assert_eq!(
            (plans[0].transition.beats, plans[1].transition.beats),
            (16, 16)
        );
        assert!(plans[1].transition.out_at >= plans[0].free_from);
        let tiny = plan(&[item(120.0, 0.0, 200.0), item(120.0, 0.0, 5.0)], true);
        let t = tiny[0].transition;
        assert_eq!(t.beats, 0);
        assert!(t.length > 0.4 && t.length < 2.0);
        assert!(tiny[0].note.as_ref().unwrap().contains("short"));
    }

    #[test]
    fn without_a_grid_or_with_far_tempos_it_is_a_plain_fade() {
        let none = Item {
            sound: (0.5, 200.0),
            grid: None,
        };
        let a = item(128.0, 0.0, 200.0);
        for (x, y, why) in [
            (none, a, "first track has no beat grid"),
            (a, none, "second track has no beat grid"),
            (none, none, "both"),
            (a, item(150.0, 0.0, 200.0), "too far apart"),
        ] {
            let p = pair(&x, &y, 0.0, true);
            let t = p.transition;
            assert_eq!((t.length, t.beats, t.bass_swap), (8.0, 0, false));
            assert_eq!((t.out_at, t.in_tempo), (192.0, 1.0));
            assert!(p.note.unwrap().contains(why));
        }
    }
}
