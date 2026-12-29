//! Where one track goes over into the next. Only arithmetic: no sound, no files.

use crate::{
    engine::fold,
    track::{Grid, Track},
};

/// Lengths of a mix on the beat.
pub const LENGTHS: [u32; 5] = [128, 64, 32, 16, 8];
/// Heard before and after a transition.
const AROUND_BEATS: f64 = 16.0;
const AROUND_PLAIN: f64 = 6.0;
/// Tempos further apart than this are not matched: it would sound wrong.
const MOST_STRETCH: f64 = 0.10;

/// How the user wants a transition.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Style {
    /// One of [`LENGTHS`].
    pub beats: u32,
    /// Length of a plain crossfade, for tracks that cannot be matched.
    pub seconds: f64,
    /// Share of the length during which the crossfader rests in the middle.
    pub hold: f64,
    pub bass_swap: bool,
}

impl Default for Style {
    fn default() -> Self {
        Self {
            beats: 32,
            seconds: 8.0,
            hold: 0.5,
            bass_swap: true,
        }
    }
}

impl Style {
    pub fn is_valid(&self) -> bool {
        LENGTHS.contains(&self.beats)
            && (2.0..=30.0).contains(&self.seconds)
            && (0.0..=0.75).contains(&self.hold)
    }

    /// The share of the length for each of the two moves of the crossfader. On the beat, and when
    /// they are long enough in whole bars.
    pub fn moves(&self, beats: u32) -> f64 {
        let (all, raw) = (f64::from(beats), (1.0 - self.hold) / 2.0);
        let beats = if raw * all >= 3.0 {
            ((raw * all / 4.0).round() * 4.0).max(4.0)
        } else {
            (raw * all).round().max(1.0)
        };
        beats / all
    }
}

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
    /// Share of the length in which the crossfader goes to the middle, and again from there on. It
    /// rests in between.
    pub moves: f64,
    /// Beats of the overlap, 0 for a plain crossfade.
    pub beats: u32,
    /// Jump here in the outgoing track first.
    pub start: Option<f64>,
    /// How long to play on after the overlap, before the next transition may start.
    pub tail: f64,
}

impl Transition {
    /// The crossfader after the share `x` of the overlap: 0 is the outgoing track, 1 the incoming one.
    pub fn crossfader(&self, x: f64) -> f64 {
        let moves = self.moves.clamp(1e-6, 0.5);
        if x < moves {
            0.5 * x / moves
        } else if x > 1.0 - moves {
            1.0 - 0.5 * (1.0 - x) / moves
        } else {
            0.5
        }
    }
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
    /// Why it is not a beat-matched mix, or a shorter one than was asked for.
    pub note: Option<String>,
    /// From here on the incoming track is free for its own transition.
    pub free_from: f64,
}

/// `not_before`: the outgoing track is still busy with the transition before until there.
/// `whole`: the tracks are played in full, not only around the transitions.
pub fn pair(out: &Item, into: &Item, not_before: f64, whole: bool, style: &Style) -> Planned {
    let (mut t, note) = match matched(out, into, not_before, style) {
        Ok((t, short)) => (
            t,
            short.map(|which| format!("{which} track is too short for {} beats", style.beats)),
        ),
        Err(mut why) => {
            let t = plain(out, into, not_before, style);
            if t.length < style.seconds - 0.01 {
                why += &format!(", and too short for {} s", style.seconds);
            }
            (t, Some(why))
        }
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

/// Also says which track made it shorter than wanted.
fn matched(
    out: &Item,
    into: &Item,
    not_before: f64,
    style: &Style,
) -> Result<(Transition, Option<&'static str>), String> {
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
    let mut short = None;
    for beats in LENGTHS.into_iter().filter(|b| *b <= style.beats) {
        let length = f64::from(beats) * go.beat();
        let mixed = in_at + length * in_tempo;
        let glide = if (in_tempo - 1.0).abs() < 1e-6 {
            0.0
        } else {
            (AROUND_BEATS * gi.beat()).min((into.sound.1 - mixed).max(0.0) / 4.0)
        };
        // The incoming track needs a place for a way out as long as this one.
        let free = mixed + glide * (in_tempo + 1.0) / 2.0;
        if way_out(gi, into.sound.1, beats, free).is_none() {
            short.get_or_insert("the second");
            continue;
        }
        let Some(out_at) = way_out(go, out.sound.1, beats, not_before) else {
            short.get_or_insert("the first");
            continue;
        };
        let transition = Transition {
            out_at,
            in_at,
            length,
            in_tempo,
            glide,
            bass_swap: style.bass_swap,
            moves: style.moves(beats),
            beats,
            start: None,
            tail: 0.0,
        };
        return Ok((transition, short));
    }
    Err("a track is too short for a mix on the beat".into())
}

/// The last start of a phrase with `beats` left after it, not before `from`.
fn way_out(grid: Grid, end: f64, beats: u32, from: f64) -> Option<f64> {
    let last = grid.beats_at(end) - f64::from(beats);
    [32.0, 16.0].into_iter().find_map(|phrase| {
        let beat = ((last + 0.01) / phrase).floor() * phrase;
        let at = grid.seconds_at(beat);
        (beat >= 0.0 && at >= from).then_some(at)
    })
}

fn plain(out: &Item, into: &Item, not_before: f64, style: &Style) -> Transition {
    let end = out.sound.1;
    let length = style
        .seconds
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
        moves: (1.0 - style.hold) / 2.0,
        beats: 0,
        start: None,
        tail: 0.0,
    }
}

/// The whole set, in its order.
pub fn plan(tracks: &[Item], whole: bool, style: &Style) -> Vec<Planned> {
    let mut free = 0.0;
    tracks
        .windows(2)
        .map(|w| {
            let p = pair(&w[0], &w[1], free, whole, style);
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
            let plans = plan(&set, whole, &Style::default());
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
        let p = pair(&a, &item(120.0, 0.0, 200.0), 0.0, true, &Style::default());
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
        let plans = plan(&set, true, &Style::default());
        assert_eq!(
            (plans[0].transition.beats, plans[1].transition.beats),
            (16, 16)
        );
        assert!(plans[1].transition.out_at >= plans[0].free_from);
        let pair_of = [item(120.0, 0.0, 200.0), item(120.0, 0.0, 5.0)];
        let tiny = plan(&pair_of, true, &Style::default());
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
            let p = pair(&x, &y, 0.0, true, &Style::default());
            let t = p.transition;
            assert_eq!((t.length, t.beats, t.bass_swap), (8.0, 0, false));
            assert_eq!((t.out_at, t.in_tempo), (192.0, 1.0));
            assert!(p.note.unwrap().contains(why));
        }
    }

    #[test]
    fn a_length_that_does_not_fit_gives_way_to_the_next_and_is_said() {
        let style = |beats| Style {
            beats,
            ..Style::default()
        };
        let long = item(128.0, 0.0, 600.0);
        for beats in LENGTHS {
            for whole in [true, false] {
                let p = pair(&long, &long, 0.0, whole, &style(beats));
                assert_eq!((p.transition.beats, p.note), (beats, None));
            }
        }
        // 100 s are 213 beats: 128 do not leave a way out, 64 do.
        let short = item(128.0, 0.0, 100.0);
        let p = pair(&long, &short, 0.0, true, &style(128));
        assert_eq!(p.transition.beats, 64);
        assert_eq!(
            p.note.unwrap(),
            "the second track is too short for 128 beats"
        );
        let p = pair(&short, &long, 40.0, true, &style(128));
        assert_eq!(p.transition.beats, 64);
        assert!(p.note.unwrap().contains("the first track"));
        // In a set every track finds its way out after its way in.
        let set = [long, short, short, long, short];
        for beats in LENGTHS {
            let plans = plan(&set, true, &style(beats));
            for (i, two) in plans.windows(2).enumerate() {
                assert!(two[1].transition.beats > 0, "{beats} {i}");
                assert!(two[1].transition.out_at >= two[0].free_from - 1e-9);
            }
        }
        let plain = Style {
            seconds: 30.0,
            ..Style::default()
        };
        let none = Item {
            sound: (0.0, 40.0),
            grid: None,
        };
        let p = pair(&none, &none, 0.0, true, &plain);
        assert!(p.transition.length < 20.0);
        assert!(p.note.unwrap().ends_with("too short for 30 s"));
    }

    #[test]
    fn the_crossfader_rests_in_the_middle_from_bar_to_bar() {
        for beats in LENGTHS {
            for hold in [0.0, 0.2, 0.37, 0.5, 0.75] {
                let style = Style {
                    beats,
                    hold,
                    ..Style::default()
                };
                assert!(style.is_valid());
                let long = item(128.0, 0.0, 600.0);
                let t = pair(&long, &long, 0.0, true, &style).transition;
                let move_beats = t.moves * f64::from(beats);
                assert!((move_beats - move_beats.round()).abs() < 1e-9 && move_beats >= 1.0);
                if move_beats >= 4.0 {
                    assert_eq!(move_beats % 4.0, 0.0, "{beats} {hold}");
                }
                assert!((1.0 - 2.0 * t.moves - hold).abs() <= 4.0 / f64::from(beats) + 1e-9);
                assert_eq!([0.0, 0.5, 1.0].map(|x| t.crossfader(x)), [0.0, 0.5, 1.0]);
                let mut last = 0.0;
                for i in 0..=1000 {
                    let now = t.crossfader(f64::from(i) / 1000.0);
                    assert!(now >= last && now - last < 0.05);
                    last = now;
                }
            }
        }
        for bad in [
            (7, 8.0, 0.5),
            (32, 1.0, 0.5),
            (32, f64::NAN, 0.5),
            (32, 8.0, 0.76),
            (32, 8.0, -0.1),
        ] {
            let style = Style {
                beats: bad.0,
                seconds: bad.1,
                hold: bad.2,
                bass_swap: true,
            };
            assert!(!style.is_valid(), "{bad:?}");
        }
    }
}
