//! How a track is built: where its beat part starts and ends and where the breaks are. Worked out from
//! the sound and the beat grid alone, by the analysis and by the player.
//!
//! Every bar is compared with the loud part of its own track: the bass on the beat (the kick) and the
//! bass between the beats. Bars that have both are main parts, the others intro, break or outro.

use crate::wave::Levels;

/// Stored with the result; another name makes the analysis work it out again.
pub const METHOD: &str = "parts 1";

/// A stretch without a beat that is shorter is a fill, and a beat that is shorter no main part.
const SHORTEST: usize = 4;
/// Bars of a main part that is worth a point, and of a break.
const WORTH: usize = 8;
const PHRASE: usize = 8;
/// Points less sure than this are not given.
const SURE: f64 = 0.5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Intro,
    /// Steady kick and bass.
    Main,
    /// Kick or bass is gone.
    Break,
    Outro,
}

impl Part {
    pub const ALL: [Self; 4] = [Self::Intro, Self::Main, Self::Break, Self::Outro];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Intro => "intro",
            Self::Main => "main",
            Self::Break => "break",
            Self::Outro => "outro",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == text)
    }
}

/// Times are seconds, on the time line of the grid.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Section {
    pub part: Part,
    pub start: f64,
    pub end: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mark {
    MixIn,
    Drop,
    Break,
    MixOut,
}

impl Mark {
    pub const ALL: [Self; 4] = [Self::MixIn, Self::Drop, Self::Break, Self::MixOut];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::MixIn => "mix_in",
            Self::Drop => "drop",
            Self::Break => "break",
            Self::MixOut => "mix_out",
        }
    }
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == text)
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::MixIn => "Mix in",
            Self::Drop => "Drop",
            Self::Break => "Break",
            Self::MixOut => "Mix out",
        }
    }
    /// 0xRRGGBB, the same as `KINDS` in the page's cues.js.
    pub fn color(self) -> u32 {
        match self {
            Self::MixIn => 0x6f_ce_8a,
            Self::Drop => 0xff_b0_20,
            Self::Break => 0xc7_8b_ea,
            Self::MixOut => 0xff_7a_a8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub mark: Mark,
    pub at: f64,
    /// 0 to 1.
    pub sure: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Structure {
    /// One after the other over the whole track, or none.
    pub sections: Vec<Section>,
    /// In the order of the track.
    pub points: Vec<Point>,
    /// Any line between two phrases of 8 bars, in seconds.
    pub phrase: Option<f64>,
    /// What was not found, and why.
    pub note: Option<String>,
}

impl Structure {
    fn unknown(why: &str) -> Self {
        Self {
            note: Some(why.to_owned()),
            ..Self::default()
        }
    }

    pub fn find(&self, mark: Mark) -> Option<&Point> {
        self.points.iter().find(|p| p.mark == mark)
    }

    /// The same on a time line that starts `seconds` earlier.
    pub fn later(mut self, seconds: f64) -> Self {
        for s in &mut self.sections {
            s.start += seconds;
            s.end += seconds;
        }
        self.points.iter_mut().for_each(|p| p.at += seconds);
        self.phrase = self.phrase.map(|p| p + seconds);
        self
    }

    /// Every time through `to`, for a grid that was moved.
    pub fn moved(mut self, to: impl Fn(f64) -> f64) -> Self {
        for i in 0..self.sections.len() {
            // The ends of the track are no lines of the grid.
            if i > 0 {
                let line = to(self.sections[i].start);
                (self.sections[i - 1].end, self.sections[i].start) = (line, line);
            }
        }
        self.sections.retain(|s| s.end > s.start);
        self.points.iter_mut().for_each(|p| p.at = to(p.at));
        self.phrase = self.phrase.map(to);
        self
    }
}

/// `blocks`: the levels of every few ms, `step` seconds each. `first`: any beat 1, in seconds.
pub fn structure(blocks: &[Levels], step: f64, bpm: f64, first: f64) -> Structure {
    let sound = blocks.len() as f64 * step;
    if !((20.0..=400.0).contains(&bpm) && first.is_finite() && step > 0.0 && step < 0.1) {
        return Structure::unknown("no beat grid");
    }
    let beat = 60.0 / bpm;
    // The first beat, which may start a moment before the sound.
    let begin = (first + 0.1 * beat).rem_euclid(beat) - 0.1 * beat;
    let one = ((first - begin) / beat).round().rem_euclid(4.0) as usize;
    let beats = Beats::measure(blocks, step, beat, begin);
    if beats.on.len() < 4 * WORTH {
        return Structure::unknown("the track is too short");
    }
    let (phase, steady) = beats.phase(one);
    let start = (one + phase) % 4;
    let bars = Bars::new(&beats, start);
    let zero = begin + start as f64 * beat;
    let time = |bar: usize| zero + (bar * 4) as f64 * beat;
    // Counted from the beat 1 of the grid, which need not be the first in the track.
    let from_one = ((first - zero) / (4.0 * beat)).round() as i64;
    let usual = from_one.rem_euclid(PHRASE as i64) as usize;
    let phrase = bars.phrase(usual);
    let runs = bars.runs(phrase);
    if !runs.iter().any(|r| r.main) {
        return Structure::unknown("no steady beat found");
    }
    if !follows(blocks, step, zero, beat, &bars.loud) {
        return Structure::unknown("the music does not follow the beat grid");
    }

    let last = runs.len() - 1;
    let sections = runs
        .iter()
        .enumerate()
        .map(|(i, r)| Section {
            part: match (r.main, i) {
                (true, _) => Part::Main,
                (false, 0) => Part::Intro,
                (false, _) if i == last => Part::Outro,
                _ => Part::Break,
            },
            start: if i == 0 { 0.0 } else { time(r.from) },
            end: if i == last { sound } else { time(r.to) },
        })
        .collect();
    let mut found = Structure {
        sections,
        points: Vec::new(),
        phrase: Some(time(phrase)),
        note: None,
    };
    if !steady {
        found.note = Some("the parts of the track do not start on the beats of its grid".into());
        return found;
    }
    let (points, unsure) = points(&bars, &runs);
    found.points = points
        .into_iter()
        .map(|(mark, bar, sure)| Point {
            mark,
            // The first and the last bar may be cut off.
            at: if time(bar) < 0.0 {
                time(bar + 1)
            } else {
                time(bar).min(sound)
            },
            sure,
        })
        .collect();
    let mut notes: Vec<String> = unsure
        .iter()
        .map(|m| format!("{} is not clear", m.name()))
        .collect();
    if phase > 0 {
        notes.push(format!(
            "the music starts its bars on beat {} of the grid: check beat 1",
            phase + 1
        ));
    }
    found.note = (!notes.is_empty()).then(|| notes.join("; "));
    found
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len().max(1) as f64
}

/// The level of the loud part of a track.
fn loud(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    v.get(v.len() * 85 / 100).copied().unwrap_or(0.0)
}

/// Places in a beat at which its course is looked at.
const PLACES: usize = 16;

/// Per beat: the bass on the beat, the bass between this one and the next, and its course.
struct Beats {
    on: Vec<f64>,
    off: Vec<f64>,
    course: Vec<[f64; PLACES]>,
}

impl Beats {
    fn measure(blocks: &[Levels], step: f64, beat: f64, begin: f64) -> Self {
        // One wave of a low bass is longer than a block.
        let wave = ((0.02 / step).round() as usize).max(1);
        let low: Vec<f64> = (0..blocks.len())
            .map(|i| {
                let some = &blocks[i..(i + wave).min(blocks.len())];
                let top = some.iter().map(|b| b[1]).fold(0.0, f32::max);
                if top.is_finite() { f64::from(top) } else { 0.0 }
            })
            .collect();
        let part = |at: f64, from: f64, to: f64| {
            let i = |share: f64| (((at + share * beat) / step).max(0.0) as usize).min(low.len());
            &low[i(from)..i(to)]
        };
        let power =
            |v: &[f64]| (v.iter().map(|x| x * x).sum::<f64>() / v.len().max(1) as f64).sqrt();
        let count = ((low.len() as f64 * step - begin) / beat).max(0.0) as usize;
        let mut out = Self {
            on: Vec::with_capacity(count),
            off: Vec::with_capacity(count),
            course: Vec::with_capacity(count),
        };
        for i in 0..count {
            let at = begin + i as f64 * beat;
            out.on.push(power(part(at, -0.05, 0.3)));
            out.off.push(power(part(at, 0.45, 0.93)));
            out.course.push(std::array::from_fn(|place| {
                let at = (at + place as f64 / PLACES as f64 * beat) / step;
                low.get(at as usize).copied().unwrap_or(0.0)
            }));
        }
        out
    }

    /// The beat of the grid's bars on which the parts of the track start, and whether they agree on one.
    fn phase(&self, one: usize) -> (usize, bool) {
        let edge = 0.6 * loud(&self.on);
        let is_loud: Vec<bool> = self.on.iter().map(|v| *v > edge).collect();
        let mut votes = [0usize; 4];
        for (i, w) in is_loud.windows(12).enumerate() {
            if w[4..].iter().all(|l| *l) && !w[..4].iter().any(|l| *l) {
                votes[(i + 4 - one) % 4] += 1;
            }
        }
        let all: usize = votes.iter().sum();
        let best = (0..4).rev().max_by_key(|p| votes[*p]).unwrap_or(0);
        if all < 3 || votes[0] * 2 >= all {
            return (0, true);
        }
        (best, votes[best] * 3 >= all * 2)
    }
}

/// Whether the beats of the loud bars, laid on each other, still are a beat: with a wrong tempo they blur.
fn follows(blocks: &[Levels], step: f64, zero: f64, beat: f64, loud: &[bool]) -> bool {
    let mut sums = [[0.0f64; PLACES]; 3];
    for bar in (0..loud.len()).filter(|b| loud[*b]) {
        for place in 0..4 * PLACES {
            let at = zero + (4.0 * bar as f64 + place as f64 / PLACES as f64) * beat;
            let i = ((at / step).max(0.0) as usize).min(blocks.len());
            for block in &blocks[i..(i + 3).min(blocks.len())] {
                for (sums, v) in sums.iter_mut().zip(&block[1..]) {
                    sums[place % PLACES] += f64::from(*v);
                }
            }
        }
    }
    // A band with next to nothing in it says nothing.
    let most = sums.iter().map(|s| mean(s)).fold(0.0, f64::max);
    sums.iter().filter(|s| mean(*s) > 0.02 * most).any(|s| {
        let top = s.iter().copied().fold(0.0, f64::max);
        let low = s.iter().copied().fold(f64::INFINITY, f64::min);
        // What comes once per beat. At 3/4 of the tempo the kicks fall on four places of it.
        let turn = std::f64::consts::TAU / PLACES as f64;
        let part = |f: fn(f64) -> f64| -> f64 {
            let all = s.iter().enumerate();
            all.map(|(i, v)| v * f(i as f64 * turn)).sum()
        };
        let once = 2.0 * part(f64::cos).hypot(part(f64::sin)) / PLACES as f64;
        top - low > 0.6 * mean(s) && once > 0.1 * mean(s)
    })
}

/// Bars one after the other with, or without, kick and bass. `to` is not in it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Run {
    main: bool,
    from: usize,
    to: usize,
}

impl Run {
    fn bars(&self) -> usize {
        self.to - self.from
    }
}

struct Bars {
    /// From -1, no kick or no bass, to 1, both as in the loud part.
    score: Vec<f64>,
    /// As loud as a main part, whatever the bass does.
    loud: Vec<bool>,
}

impl Bars {
    /// `start`: the beat on which the first bar starts.
    fn new(beats: &Beats, start: usize) -> Self {
        let bars = |v: &[f64]| -> Vec<f64> {
            v[start..]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|b| mean(b))
                .collect()
        };
        let [on, off] = [&beats.on, &beats.off].map(|v| bars(v));
        // Without its even part only what the kick does to the bass is left.
        let courses: Vec<[f64; PLACES]> = beats.course[start..]
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bar| {
                let all: [f64; PLACES] = std::array::from_fn(|p| bar.iter().map(|b| b[p]).sum());
                let even = mean(&all);
                all.map(|v| v - even)
            })
            .collect();
        // The bass of a break may be louder than the one under the kick: only bars with a kick count.
        let swing: Vec<f64> = courses
            .iter()
            .map(|c| c.iter().map(|v| v * v).sum::<f64>().sqrt())
            .collect();
        let kicks = 0.35 * loud(&swing);
        let with_kick = |v: &[f64]| -> Vec<f64> {
            let some = v.iter().zip(&swing).filter(|(_, s)| **s >= kicks);
            some.map(|(v, _)| *v).collect()
        };
        let (kick, bass) = (loud(&with_kick(&on)), loud(&with_kick(&off)));
        if kick <= 0.0 {
            return Self {
                score: vec![-1.0; on.len()],
                loud: vec![false; on.len()],
            };
        }
        let levels: Vec<f64> = on
            .iter()
            .zip(&off)
            .map(|(on, off)| {
                // A track without any bass is judged by its kick.
                if bass > 0.2 * kick {
                    (on / kick).min(1.05 * off / bass)
                } else {
                    on / kick
                }
            })
            .collect();
        let usual: [f64; PLACES] = std::array::from_fn(|p| {
            let loud = courses.iter().zip(&levels).filter(|(_, l)| **l > 0.8);
            loud.map(|(c, _)| c[p]).sum::<f64>()
        });
        let count = levels.iter().filter(|l| **l > 0.8).count() as f64;
        let same = |a: &[f64; PLACES]| a.iter().zip(&usual).map(|(a, b)| a * b).sum::<f64>();
        let whole = same(&usual) / count.max(1.0);
        let score = levels.iter().zip(&courses).map(|(level, course)| {
            // A bass that holds on, or a roll, is no steady kick.
            let steady = whole <= 0.0 || same(course) >= 0.3 * whole;
            let level = if steady { *level } else { level.min(0.45) };
            ((level - 0.65) / 0.2).clamp(-1.0, 1.0)
        });
        Self {
            score: score.collect(),
            loud: levels.iter().map(|l| *l > 0.65).collect(),
        }
    }

    /// Mean of the bars from `from` to `to`, as far as there are any.
    fn mean(&self, from: usize, to: usize) -> Option<f64> {
        let to = to.min(self.score.len());
        (from < to).then(|| mean(&self.score[from..to]))
    }

    /// The bar of 8 on which the parts change; `usual` unless another one is clearly better.
    fn phrase(&self, usual: usize) -> usize {
        let mut votes = [0.0; PHRASE];
        for b in 3..self.score.len().saturating_sub(2) {
            let (before, after) = (mean(&self.score[b - 3..b]), mean(&self.score[b..b + 3]));
            if (after - before).abs() > 1.2 && self.score[b] * self.score[b - 1] < 0.0 {
                votes[b % PHRASE] += (after - before).abs();
            }
        }
        let of = |p: usize| votes[p] + 0.7 * votes[(p + PHRASE / 2) % PHRASE];
        let best = (0..PHRASE).fold(usual, |a, b| if of(b) > of(a) { b } else { a });
        if of(best) > 1.3 * of(usual) + 1.0 {
            best
        } else {
            usual
        }
    }

    /// The most likely course of main parts and others: a change costs something, less between phrases.
    fn runs(&self, phrase: usize) -> Vec<Run> {
        let Some(first) = self.score.first() else {
            return Vec::new();
        };
        let off_line = |b: usize| (b + PHRASE - phrase) % PHRASE;
        let mut best = [-first, *first];
        let mut came: Vec<[bool; 2]> = Vec::with_capacity(self.score.len());
        for (b, score) in self.score.iter().enumerate().skip(1) {
            let cost = match off_line(b) {
                0 => 1.4,
                4 => 1.8,
                _ => 2.2,
            };
            let change = [best[1] - cost > best[0], best[0] - cost > best[1]];
            let of = |i: usize| {
                if change[i] {
                    best[1 - i] - cost
                } else {
                    best[i]
                }
            };
            best = [of(0) - score, of(1) + score];
            came.push(change);
        }
        let mut main = best[1] > best[0];
        let mut course = vec![main];
        for change in came.iter().rev() {
            main ^= change[usize::from(main)];
            course.push(main);
        }
        course.reverse();

        let mut runs = joined(course.iter().enumerate().map(|(i, main)| Run {
            main: *main,
            from: i,
            to: i + 1,
        }));
        // First the fills inside main parts, then what is left of beats that do not last.
        let last = self.score.len();
        for main in [false, true] {
            let short = |r: &Run| {
                let inside = main || (r.from > 0 && r.to < last);
                r.main == main && r.bars() < SHORTEST && inside
            };
            runs = joined(runs.into_iter().map(|r| Run {
                main: r.main != short(&r),
                ..r
            }));
        }
        // The kick often stops one bar before the phrase ends.
        for i in 1..runs.len() {
            let line = runs[i].from + 1;
            if runs[i - 1].main && off_line(line) % 4 == 0 && runs[i].bars() > SHORTEST {
                (runs[i - 1].to, runs[i].from) = (line, line);
            }
        }
        self.trim(&mut runs, phrase);
        runs
    }

    /// Where the beat fades in or out, only its full part is a main part: up to 16 bars, line by line.
    fn trim(&self, runs: &mut [Run], phrase: usize) {
        // One full bar says that the others hold a fill.
        let faded = |from: usize| self.score[from..from + 4].iter().all(|s| *s < 0.8);
        let line = |b: usize| (b + PHRASE - phrase).is_multiple_of(4);
        for i in 0..runs.len() {
            let r = runs[i];
            if !r.main || r.bars() < 2 * WORTH {
                continue;
            }
            let most = 16.min(r.bars() - WORTH);
            let unclear = |bar: usize, at: usize| self.score[bar] < 0.8 && !line(at);
            if i > 0 && (faded(r.from) || unclear(r.from, r.from)) {
                let to = (r.from + 1..=r.from + most).find(|b| line(*b) && !faded(*b));
                if let Some(to) = to {
                    (runs[i - 1].to, runs[i].from) = (to, to);
                }
            }
            if i + 1 < runs.len() && (faded(r.to - 4) || unclear(r.to - 1, r.to)) {
                let to = (r.to - most..r.to)
                    .rev()
                    .find(|b| line(*b) && !faded(*b - 4));
                if let Some(to) = to {
                    (runs[i].to, runs[i + 1].from) = (to, to);
                }
            }
        }
    }

    /// How clear the change at one end of a main part is, 0 to 1: against the emptiest 4 of the 16 bars
    /// outside. The start and the end of the track count as empty.
    fn edge(&self, main: Run, at_start: bool) -> f64 {
        let inside = if at_start {
            self.mean(main.from, (main.from + 4).min(main.to))
        } else {
            self.mean(main.to.saturating_sub(5).max(main.from), main.to)
        };
        let outside = (0..13).map(|away| {
            let from = if at_start {
                main.from.checked_sub(4 + away)
            } else {
                Some(main.to + away)
            };
            from.and_then(|from| self.mean(from, from + 4))
                .unwrap_or(-1.0)
        });
        let outside = outside.fold(1.0, f64::min);
        ((inside.unwrap_or(0.0) - outside) / 2.0).clamp(0.0, 1.0)
    }
}

/// Puts neighbours of the same kind together.
fn joined(runs: impl Iterator<Item = Run>) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for r in runs {
        match out.last_mut() {
            Some(l) if l.main == r.main => l.to = r.to,
            _ => out.push(r),
        }
    }
    out
}

/// Marks with their bar, in order, and the ones that would be there but are not sure enough.
fn points(bars: &Bars, runs: &[Run]) -> (Vec<(Mark, usize, f64)>, Vec<Mark>) {
    let mut all = Vec::new();
    let worth = |r: &&Run| r.main && r.bars() >= WORTH;
    match (runs.iter().find(worth), runs.iter().rev().find(|r| r.main)) {
        (Some(a), Some(b)) => {
            all.push((Mark::MixIn, a.from, bars.edge(*a, true)));
            all.push((Mark::MixOut, b.to, bars.edge(*b, false)));
        }
        _ => return (Vec::new(), vec![Mark::MixIn, Mark::MixOut]),
    }
    // The longest two breaks, each with the beat that comes back after it.
    let mut breaks: Vec<&[Run]> = runs
        .windows(3)
        .filter(|w| !w[1].main && w[1].bars() >= WORTH)
        .collect();
    breaks.sort_by_key(|w| std::cmp::Reverse(w[1].bars()));
    for w in breaks.into_iter().take(2) {
        all.push((Mark::Break, w[1].from, bars.edge(w[0], false)));
        if worth(&&w[2]) {
            all.push((Mark::Drop, w[2].from, bars.edge(w[2], true)));
        }
    }
    all.sort_by_key(|p| p.1);
    let (sure, unsure): (Vec<_>, Vec<_>) = all.into_iter().partition(|p| p.2 >= SURE);
    let mut unsure: Vec<Mark> = unsure.into_iter().map(|p| p.0).collect();
    unsure.dedup();
    (sure, unsure)
}
