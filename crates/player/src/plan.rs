//! Where one track goes over into the next. Only arithmetic: no sound, no files.

use dj_organizer_core::structure::{Part, Structure};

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

/// A place for a mix, in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub at: f64,
    /// Set by the user: used exactly.
    pub own: bool,
}

/// What a mix goes by, besides the beats. Times are on the time line of the decoded sound.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Marks {
    pub parts: Structure,
    pub mix_in: Option<Spot>,
    /// Where a mix out of the track is over.
    pub mix_out: Option<Spot>,
    /// How long the set plays the track, until the next one comes in.
    pub wish: Option<f64>,
}

/// What the planner needs to know of a track.
#[derive(Debug, Clone, Copy)]
pub struct Item<'a> {
    /// Where the sound starts and ends, in seconds.
    pub sound: (f64, f64),
    pub grid: Option<Grid>,
    pub marks: &'a Marks,
}

impl<'a> From<&'a Track> for Item<'a> {
    fn from(t: &'a Track) -> Self {
        Self {
            sound: t.sound,
            grid: t.grid,
            marks: &t.marks,
        }
    }
}

impl Item<'_> {
    /// Where the track comes in, and why there.
    fn way_in(&self) -> (f64, &'static str) {
        match (self.marks.mix_in, self.grid) {
            (Some(s), _) if s.at < self.sound.1 && s.own => (s.at, "your Mix in"),
            (Some(s), _) if s.at < self.sound.1 => (s.at, "beat starts"),
            (_, Some(g)) => (g.first(), "Mix in not found, starts at the first beat"),
            _ => (self.sound.0, "Mix in not found, starts with the sound"),
        }
    }

    /// Where an overlap of `length` seconds starts that ends at the user's Mix out, and why there.
    fn own_way_out(&self, length: f64, from: f64) -> Option<(f64, String)> {
        let own = self.marks.mix_out.filter(|s| s.own)?;
        let at = own.at - length;
        let fits = at >= from.max(0.0) && own.at <= self.sound.1 + 0.01;
        fits.then(|| (at, format!("your Mix out {}", clock(own.at))))
    }

    /// Where an overlap of `length` seconds starts that is all in a main part, on a phrase, not before `from`:
    /// as near as it goes to the time the set gives, else as late as it goes.
    fn main_way_out(&self, length: f64, from: f64, whole: bool) -> Option<(f64, String)> {
        let (parts, grid) = (&self.marks.parts, self.grid?);
        if parts.points.is_empty() {
            return None;
        }
        let wish = self.marks.wish.filter(|_| !whole);
        let target = wish.map(|w| self.way_in().0 + w);
        let far = |at: f64| target.map_or(0.0, |t| (at - t).abs());
        let (base, near) = (parts.phrase.unwrap_or(grid.first()), 64.0 * grid.beat());
        let best = |phrase: f64| {
            let (step, slack) = (phrase * grid.beat(), 0.01 * grid.beat());
            let mains = parts.sections.iter().filter(|s| s.part == Part::Main);
            let all = mains.flat_map(|s| {
                let start = s.start.max(from).max(0.0);
                let first = ((start - slack - base) / step).ceil() as i64;
                let last =
                    ((s.end.min(self.sound.1) + slack - length - base) / step).floor() as i64;
                (first..=last).map(move |k| (base + k as f64 * step, s.end))
            });
            all.filter(|(at, _)| *at >= from)
                .min_by(|a, b| far(a.0).total_cmp(&far(b.0)).then(b.0.total_cmp(&a.0)))
        };
        let on_phrase = best(32.0);
        let (at, end) = on_phrase
            .filter(|(at, _)| far(*at) <= near)
            .or_else(|| best(16.0).filter(|(at, _)| on_phrase.is_none() || far(*at) <= near))
            .or(on_phrase)?;
        let mut why = format!("main part ends {}", clock(end));
        if let Some(wish) = wish.filter(|_| far(at) > near) {
            why += &format!(", the nearest to the {} of the set", clock(wish));
        }
        Some((at, why))
    }
}

/// "4:05"
fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

#[derive(Debug, Clone, PartialEq)]
pub struct Planned {
    pub transition: Transition,
    /// Why it is not a beat-matched mix, or a shorter one than was asked for.
    pub note: Option<String>,
    /// The points it goes by, like "out at 4:12 (main part ends 4:25), in at 0:31 (beat starts)".
    pub used: String,
    /// A little before the transition, in the outgoing track.
    pub lead: f64,
    /// From here on the incoming track is free for its own transition.
    pub free_from: f64,
}

/// `not_before`: the outgoing track is still busy with the transition before until there.
/// `whole`: the tracks are played in full, not only around the transitions.
pub fn pair(out: &Item, into: &Item, not_before: f64, whole: bool, style: &Style) -> Planned {
    // Rather a shorter mix in a main part than a long one that leaves it.
    let on_the_beat = matched(out, into, not_before, whole, true, style)
        .or_else(|_| matched(out, into, not_before, whole, false, style));
    let ((mut t, why_out), note) = match on_the_beat {
        Ok((t, short)) => (
            t,
            short.map(|which| format!("{which} for {} beats", style.beats)),
        ),
        Err(mut why) => {
            let found = plain(out, into, not_before, whole, style);
            if found.0.length < style.seconds - 0.01 {
                why += &format!(", and too short for {} s", style.seconds);
            }
            (found, Some(why))
        }
    };
    let around = |g: Option<Grid>| match g {
        Some(g) if t.beats > 0 => AROUND_BEATS * g.beat(),
        _ => AROUND_PLAIN,
    };
    let (lead, tail) = ((t.out_at - around(out.grid)).max(0.0), around(into.grid));
    if !whole {
        t.start = Some(lead);
        t.tail = tail;
    }
    let used = format!(
        "out at {} ({why_out}), in at {} ({})",
        clock(t.out_at),
        clock(t.in_at),
        into.way_in().1
    );
    let mixed = t.in_at + t.length * t.in_tempo;
    let free_from = mixed + t.glide * (t.in_tempo + 1.0) / 2.0;
    Planned {
        transition: t,
        note,
        used,
        lead,
        free_from,
    }
}

/// A transition, and why it is there in the outgoing track.
type Found = (Transition, String);

/// `strict`: tracks whose main parts are known are only left in one. Also says which track made it shorter
/// than wanted.
fn matched(
    out: &Item,
    into: &Item,
    not_before: f64,
    whole: bool,
    strict: bool,
    style: &Style,
) -> Result<(Found, Option<&'static str>), String> {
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
    let way_out = |item: &Item, grid: Grid, beats: u32, from: f64| {
        let length = f64::from(beats) * grid.beat();
        let known = item
            .own_way_out(length, from)
            .or_else(|| item.main_way_out(length, from, whole));
        if known.is_some() || strict && !item.marks.parts.points.is_empty() {
            return known;
        }
        let at = last_phrase(grid, item.sound.1, beats, from)?;
        Some((at, "Mix out not found, near the end".to_owned()))
    };
    let mut short = None;
    for beats in LENGTHS.into_iter().filter(|b| *b <= style.beats) {
        let length = f64::from(beats) * go.beat();
        let Some((mut out_at, why)) = way_out(out, go, beats, not_before) else {
            short.get_or_insert("the first track is too short");
            continue;
        };
        // The user's points may lie between two beats: the other track gives way, by half a beat at most.
        let mut in_at = into.way_in().0;
        // One track may have half the tempo of the other.
        let scale = go.bpm / (gi.bpm * in_tempo);
        let apart = go.beats_at(out_at) - gi.beats_at(in_at) * scale;
        let apart = apart - apart.round();
        let own = |s: Option<Spot>| s.is_some_and(|s| s.own);
        let moved = in_at + apart / scale * gi.beat();
        if own(out.marks.mix_out) && !own(into.marks.mix_in) && moved >= 0.0 {
            in_at = moved;
        } else {
            out_at = (out_at - apart * go.beat()).max(0.0);
        }
        let mixed = in_at + length * in_tempo;
        let glide = if (in_tempo - 1.0).abs() < 1e-6 {
            0.0
        } else {
            (AROUND_BEATS * gi.beat()).min((into.sound.1 - mixed).max(0.0) / 4.0)
        };
        // The incoming track needs a place for a way out as long as this one.
        let free = mixed + glide * (in_tempo + 1.0) / 2.0;
        if way_out(into, gi, beats, free).is_none() {
            short.get_or_insert("the second track is too short");
            continue;
        }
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
        return Ok(((transition, why), short));
    }
    Err("a track is too short for a mix on the beat".into())
}

/// The last start of a phrase with `beats` left after it, not before `from`.
fn last_phrase(grid: Grid, end: f64, beats: u32, from: f64) -> Option<f64> {
    let last = grid.beats_at(end) - f64::from(beats);
    [32.0, 16.0].into_iter().find_map(|phrase| {
        let beat = ((last + 0.01) / phrase).floor() * phrase;
        let at = grid.seconds_at(beat);
        (beat >= 0.0 && at >= from).then_some(at)
    })
}

fn plain(out: &Item, into: &Item, not_before: f64, whole: bool, style: &Style) -> Found {
    let end = out.sound.1;
    let in_at = into.way_in().0;
    let length = style
        .seconds
        .min((end - not_before) / 2.0)
        .min((into.sound.1 - in_at) / 3.0)
        .max(0.5);
    let (out_at, why) = out
        .own_way_out(length, not_before)
        .or_else(|| out.main_way_out(length, not_before, whole))
        .unwrap_or_else(|| {
            (
                (end - length).max(0.0),
                "Mix out not found, at the end".into(),
            )
        });
    let transition = Transition {
        out_at,
        in_at,
        length,
        in_tempo: 1.0,
        glide: 0.0,
        bass_swap: false,
        moves: (1.0 - style.hold) / 2.0,
        beats: 0,
        start: None,
        tail: 0.0,
    };
    (transition, why)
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

    static NONE: std::sync::LazyLock<Marks> = std::sync::LazyLock::new(Marks::default);

    fn item(bpm: f64, first: f64, end: f64) -> Item<'static> {
        Item {
            marks: &NONE,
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
            marks: &NONE,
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
            assert!(p.used.contains("not found"));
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
            marks: &NONE,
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
