//! Comparison of the engines with rekordbox's analysis, and of keys also with the file tags, on an exported stick. The stick is only read.

use std::collections::HashMap;
use std::io::{Cursor, Read, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Component, Path, PathBuf};

use binrw::BinRead;
use dj_organizer_core::{CamelotKey, Mode};
use fallible_iterator::FallibleIterator;
use rayon::prelude::*;
use rekordcrate::anlz::{ANLZ, Content};
use rekordcrate::pdb::io::Database;
use rekordcrate::pdb::{DatabaseType, Key, Track as PdbTrack};

use crate::keys::open_quietly;
pub use crate::keys::parse_key;
use crate::{AnalysisError, Both, Estimate, Range, analyze_file};

const MAX_AUDIO: u64 = 2 << 30;
const MAX_META: u64 = 64 << 20;

fn read(path: &Path, limit: u64) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_quietly(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// A device path from the database, kept inside the stick.
fn inside(root: &Path, device_path: &str) -> Option<PathBuf> {
    let relative = Path::new(device_path.trim_start_matches('/'));
    let normal = relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    (normal && relative.components().next().is_some()).then(|| root.join(relative))
}

/// Same key, one step either way on the wheel, or the relative major or minor.
pub fn compatible(a: CamelotKey, b: CamelotKey) -> bool {
    a == b || a.relative() == b || a.step(1) == b || a.step(-1) == b
}

/// rekordbox's values for one track.
#[derive(Debug, Clone)]
pub struct Reference {
    pub device_path: String,
    pub bpm: f64,
    pub key: Option<CamelotKey>,
    pub first_beat_ms: Option<f64>,
    analyze_path: String,
}

fn references(stick: &Path) -> Result<Vec<Reference>, AnalysisError> {
    let bytes = read(&stick.join("PIONEER/rekordbox/export.pdb"), MAX_META)?;
    let parsed = catch_unwind(AssertUnwindSafe(|| -> rekordcrate::Result<_> {
        let mut db = Database::open_non_persistent(Cursor::new(bytes), DatabaseType::Plain)?;
        let mut keys = HashMap::new();
        db.iter_rows::<Key>()?.for_each(|k| {
            keys.insert(k.id.0, k.name.clone().into_string().unwrap_or_default());
            Ok(())
        })?;
        let mut tracks = Vec::new();
        db.iter_rows::<PdbTrack>()?.for_each(|t| {
            let text = |s: &rekordcrate::pdb::string::DeviceSQLString| {
                s.clone().into_string().unwrap_or_default()
            };
            tracks.push(Reference {
                device_path: text(&t.offsets.file_path),
                bpm: f64::from(t.tempo) / 100.0,
                key: keys.get(&t.key_id.0).and_then(|k| parse_key(k)),
                first_beat_ms: None,
                analyze_path: text(&t.offsets.analyze_path),
            });
            Ok(())
        })?;
        Ok(tracks)
    }));
    let mut tracks = match parsed {
        Ok(Ok(t)) => t,
        Ok(Err(e)) => return Err(AnalysisError::Input(format!("export.pdb: {e}"))),
        Err(_) => {
            return Err(AnalysisError::Input(
                "export.pdb could not be parsed".into(),
            ));
        }
    };
    for t in &mut tracks {
        t.first_beat_ms = inside(stick, &t.analyze_path).and_then(|p| first_downbeat(&p));
    }
    tracks.sort_by(|a, b| a.device_path.cmp(&b.device_path));
    Ok(tracks)
}

/// The first beat numbered 1 in the beatgrid of an ANLZ .DAT file.
fn first_downbeat(path: &Path) -> Option<f64> {
    let bytes = read(path, MAX_META).ok()?;
    let anlz = catch_unwind(AssertUnwindSafe(|| ANLZ::read(&mut Cursor::new(bytes))))
        .ok()?
        .ok()?;
    anlz.sections.iter().find_map(|s| match &s.content {
        Content::BeatGrid(grid) => grid
            .beats
            .iter()
            .find(|b| b.beat_number == 1)
            .map(|b| f64::from(b.time)),
        _ => None,
    })
}

#[derive(Debug, Clone)]
pub struct Row {
    pub reference: Reference,
    /// In the order of [`NAMES`].
    pub engines: [Estimate; 2],
    /// Our own key and its confidence.
    pub key: Option<(CamelotKey, f64)>,
    pub tag: Option<CamelotKey>,
}

impl Row {
    /// The key rekordbox and the file's tag agree on, the nearest thing to a known answer.
    fn consensus(&self) -> Option<CamelotKey> {
        self.reference
            .key
            .filter(|_| self.reference.key == self.tag)
    }
}

pub const NAMES: [&str; 2] = ["stratum", "beatgrid"];

pub struct Run {
    pub rows: Vec<Row>,
    /// Tracks in the database that could not be read or analysed.
    pub failed: Vec<(String, String)>,
}

pub fn run(stick: &Path, range: Range, threads: usize) -> Result<Run, AnalysisError> {
    let tracks = references(stick)?;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()
        .map_err(|e| AnalysisError::Input(e.to_string()))?;
    let results: Vec<Result<Row, (String, String)>> = pool.install(|| {
        tracks
            .into_par_iter()
            .map(|reference| {
                one(stick, &reference, range)
                    .map(|both| Row {
                        engines: [both.stratum, both.beatgrid],
                        key: both.key,
                        tag: both.tag_key,
                        reference: reference.clone(),
                    })
                    .map_err(|e| (reference.device_path, e.to_string()))
            })
            .collect()
    });
    let mut run = Run {
        rows: Vec::new(),
        failed: Vec::new(),
    };
    for r in results {
        match r {
            Ok(row) => run.rows.push(row),
            Err(f) => run.failed.push(f),
        }
    }
    Ok(run)
}

fn one(stick: &Path, reference: &Reference, range: Range) -> Result<Both, AnalysisError> {
    let path = inside(stick, &reference.device_path)
        .ok_or_else(|| AnalysisError::Input("path leaves the stick".into()))?;
    // The decoder opens by path and would touch the access date, so it gets a copy.
    let suffix = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    let mut copy = tempfile::Builder::new().suffix(&suffix).tempfile()?;
    copy.write_all(&read(&path, MAX_AUDIO)?)?;
    analyze_file(copy.path(), range)
}

/// `a - b` in ms, moved by whole periods into -period/2 .. period/2.
fn wrap(difference: f64, period: f64) -> f64 {
    (difference + period / 2.0).rem_euclid(period) - period / 2.0
}

/// One engine against rekordbox. Every share is `(hits, tracks that have the reference value)`.
#[derive(Debug, Default, Clone)]
pub struct Score {
    pub bpm_005: (usize, usize),
    pub bpm_05pct: (usize, usize),
    pub half_double: (usize, usize),
    pub beat_20ms: (usize, usize),
    pub beat_50ms: (usize, usize),
    pub bar_start: (usize, usize),
    /// Signed offsets modulo one beat, in ms.
    pub offsets: Vec<f64>,
}

impl Score {
    pub fn median_abs_offset(&self) -> f64 {
        median(self.offsets.iter().map(|o| o.abs()).collect())
    }
    pub fn median_offset(&self) -> f64 {
        median(self.offsets.clone())
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(f64::NAN)
}

fn tally(share: &mut (usize, usize), hit: bool) {
    share.0 += usize::from(hit);
    share.1 += 1;
}

pub fn score<'a>(rows: impl IntoIterator<Item = &'a Row>, engine: usize) -> Score {
    let mut s = Score::default();
    for row in rows {
        let (r, e) = (&row.reference, &row.engines[engine]);
        if r.bpm > 0.0 {
            let within = |bpm: f64, share: f64| (bpm / r.bpm - 1.0).abs() <= share;
            tally(&mut s.bpm_005, (e.bpm - r.bpm).abs() <= 0.05 + 1e-9);
            tally(&mut s.bpm_05pct, within(e.bpm, 0.005));
            tally(
                &mut s.half_double,
                within(e.bpm * 2.0, 0.01) || within(e.bpm / 2.0, 0.01),
            );
        }
        if let Some(first) = r.first_beat_ms.filter(|_| r.bpm > 0.0) {
            let beat = 60_000.0 / r.bpm;
            let offset = e.first_beat_ms.map(|x| wrap(x - first, beat));
            tally(&mut s.beat_20ms, offset.is_some_and(|o| o.abs() <= 20.0));
            tally(&mut s.beat_50ms, offset.is_some_and(|o| o.abs() <= 50.0));
            tally(
                &mut s.bar_start,
                e.first_beat_ms
                    .is_some_and(|x| wrap(x - first, 4.0 * beat).abs() < beat / 2.0),
            );
            s.offsets.extend(offset);
        }
    }
    s
}

/// How a found key relates to the right one.
fn relation(found: CamelotKey, right: CamelotKey) -> usize {
    // A minor is 8A, A major 11B.
    let parallel = match right.mode() {
        Mode::Minor => right.step(3).relative(),
        Mode::Major => right.step(-3).relative(),
    };
    [
        right == found,
        right.step(1) == found || right.step(-1) == found,
        right.relative() == found,
        parallel == found,
        right.transpose(1) == found || right.transpose(-1) == found,
        true,
    ]
    .iter()
    .position(|&hit| hit)
    .unwrap_or(5)
}

const RELATIONS: [&str; 6] = [
    "exact", "fifth", "relative", "parallel", "semitone", "other",
];

/// The keys of every detector against rekordbox, the file tags, and the tracks where those two agree.
pub fn key_table(rows: &[&Row]) -> String {
    type Pick = fn(&Row) -> Option<CamelotKey>;
    let detectors: [(&str, Pick); 4] = [
        ("dj-organizer", |r| r.key.map(|k| k.0)),
        ("stratum", |r| r.engines[0].key),
        ("beatgrid", |r| r.engines[1].key),
        // What a detector that hears nothing would score here.
        ("always 8A", |_| "8A".parse().ok()),
    ];
    let references: [(&str, Pick); 3] = [
        ("both agree", Row::consensus),
        ("rekordbox", |r| r.reference.key),
        ("file tag", |r| r.tag),
    ];
    let mut out = format!(
        "| keys against | detector | tracks | {} | compatible |\n|---|---|---|{}---|\n",
        RELATIONS.join(" | "),
        "---|".repeat(RELATIONS.len())
    );
    for (reference, right) in references {
        for (name, found) in detectors {
            let mut counts = [0usize; 6];
            let known = rows.iter().filter_map(|r| Some((found(r), right(r)?)));
            for (found, right) in known {
                counts[found.map_or(5, |f| relation(f, right))] += 1;
            }
            let all: usize = counts.iter().sum();
            let share = |n: usize| format!("{n} ({:.0}%)", 100.0 * n as f64 / all.max(1) as f64);
            let kinds: Vec<String> = counts[1..].iter().map(usize::to_string).collect();
            out.push_str(&format!(
                "| {reference} | {name} | {all} | {} | {} | {} |\n",
                share(counts[0]),
                kinds.join(" | "),
                share(counts[..3].iter().sum()),
            ));
        }
    }
    out
}

/// How often our key is right in each band of its confidence.
pub fn confidence_table(rows: &[&Row]) -> String {
    let mut out = String::from(
        "| confidence | tracks | same as rekordbox or the tag | right where both agree |\n|---|---|---|---|\n",
    );
    for (from, to) in [(0.0, 0.2), (0.2, 0.3), (0.3, 0.4), (0.4, 0.6), (0.6, 1.1)] {
        let band: Vec<_> = rows
            .iter()
            .filter_map(|r| r.key.map(|(key, sure)| (r, Some(key), sure)))
            .filter(|(_, _, sure)| (from..to).contains(sure))
            .collect();
        let either = band
            .iter()
            .filter(|(r, key, _)| *key == r.reference.key || *key == r.tag)
            .count();
        let agreed: Vec<bool> = band
            .iter()
            .filter_map(|(r, key, _)| Some(Some(r.consensus()?) == *key))
            .collect();
        out.push_str(&format!(
            "| {from:.1} to {:.1} | {} | {either} | {}/{} |\n",
            f64::min(to, 1.0),
            band.len(),
            agreed.iter().filter(|&&hit| hit).count(),
            agreed.len()
        ));
    }
    out
}

/// One line per track and engine, for choosing thresholds. Fields are tab separated.
pub fn details(rows: &[Row]) -> String {
    let key = |k: Option<CamelotKey>| k.map_or("-".to_string(), |k| k.to_string());
    let ms = |m: Option<f64>| m.map_or("-".to_string(), |m| format!("{m:.1}"));
    let mut out = String::from(
        "track\tengine\tref_bpm\tbpm\tbpm_conf\tref_key\tkey\tkey_conf\tref_first\tfirst\tfile\n",
    );
    for (i, row) in rows.iter().enumerate() {
        let r = &row.reference;
        for (name, e) in NAMES.iter().zip(&row.engines) {
            out.push_str(&format!(
                "{i}\t{name}\t{:.2}\t{:.3}\t{:.3}\t{}\t{}\t{:.3}\t{}\t{}\t{}\n",
                r.bpm,
                e.bpm,
                e.bpm_confidence,
                key(r.key),
                key(e.key),
                e.key_confidence,
                ms(r.first_beat_ms),
                ms(e.first_beat_ms),
                crate::clean(&r.device_path),
            ));
        }
        let (own, sure) = row.key.unzip();
        out.push_str(&format!(
            "{i}\tdj-organizer\t{:.2}\t-\t-\t{}\t{}\t{:.3}\t-\t-\t{}\n{i}\ttag\t{:.2}\t-\t-\t{}\t{}\t-\t-\t-\t{}\n",
            r.bpm,
            key(r.key),
            key(own),
            sure.unwrap_or(0.0),
            crate::clean(&r.device_path),
            r.bpm,
            key(r.key),
            key(row.tag),
            crate::clean(&r.device_path),
        ));
    }
    out
}

pub fn table(scores: &[(&str, Score)]) -> String {
    let pct = |(hit, all): (usize, usize)| {
        if all == 0 {
            "-".to_string()
        } else {
            format!("{:.0}% ({hit}/{all})", 100.0 * hit as f64 / all as f64)
        }
    };
    type Line = (&'static str, fn(&Score) -> (usize, usize));
    let lines: [Line; 6] = [
        ("BPM within 0.05", |s| s.bpm_005),
        ("BPM within 0.5%", |s| s.bpm_05pct),
        ("half or double", |s| s.half_double),
        ("beat within 20 ms", |s| s.beat_20ms),
        ("beat within 50 ms", |s| s.beat_50ms),
        ("same bar start", |s| s.bar_start),
    ];
    let mut out = String::from("| measure |");
    for (name, _) in scores {
        out.push_str(&format!(" {name} |"));
    }
    out.push_str(&format!("\n|---|{}\n", "---|".repeat(scores.len())));
    for (label, get) in lines {
        out.push_str(&format!("| {label} |"));
        for (_, s) in scores {
            out.push_str(&format!(" {} |", pct(get(s))));
        }
        out.push('\n');
    }
    for (label, get) in [
        (
            "median beat offset, absolute ms",
            Score::median_abs_offset as fn(&Score) -> f64,
        ),
        ("median beat offset, signed ms", Score::median_offset),
    ] {
        out.push_str(&format!("| {label} |"));
        for (_, s) in scores {
            out.push_str(&format!(" {:.1} |", get(s)));
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_on_the_stick() {
        let root = Path::new("/stick");
        assert_eq!(
            inside(root, "/Contents/a.mp3"),
            Some(PathBuf::from("/stick/Contents/a.mp3"))
        );
        for bad in ["/../etc/passwd", "Contents/../../x", "", "/"] {
            assert_eq!(inside(root, bad), None, "{bad}");
        }
    }

    #[test]
    fn scores() {
        let estimate = |bpm, key: &str, first| Estimate {
            bpm,
            key: key.parse().ok(),
            first_beat_ms: Some(first),
            ..Estimate::default()
        };
        let row = Row {
            reference: Reference {
                device_path: "/a.mp3".into(),
                bpm: 150.0,
                key: "8A".parse().ok(),
                first_beat_ms: Some(100.0),
                analyze_path: String::new(),
            },
            engines: [
                estimate(150.02, "9A", 110.0), // beat and bar right
                estimate(75.0, "8A", 490.0),   // half tempo, one beat late
            ],
            key: Some(("9A".parse().unwrap(), 0.5)),
            tag: "8A".parse().ok(),
        };
        let mut late = row.clone(); // a bar late, 10 ms early
        late.engines[0] = estimate(151.0, "3B", 1690.0);
        let rows = [row];
        let keys = key_table(&[&rows[0]]);
        let line = |start: &str| keys.lines().find(|l| l.starts_with(start)).unwrap();
        assert!(
            line("| both agree | dj-organizer")
                .ends_with("| 1 | 0 (0%) | 1 | 0 | 0 | 0 | 0 | 1 (100%) |")
        );
        assert!(line("| file tag | beatgrid").contains("| 1 | 1 (100%) |"));
        assert!(confidence_table(&[&rows[0]]).contains("| 0.4 to 0.6 | 1 | 0 | 0/1 |"));
        let a = score(&rows, 0);
        assert_eq!((a.bpm_005.0, a.bpm_05pct.0, a.half_double.0), (1, 1, 0));
        assert_eq!((a.beat_20ms.0, a.bar_start.0), (1, 1));
        let b = score(&rows, 1);
        assert_eq!((b.half_double.0, b.beat_20ms.0, b.bar_start.0), (1, 1, 0));
        let c = score(&[late], 0);
        assert_eq!((c.bpm_05pct.0, c.bar_start.0), (0, 1));
        assert!((c.median_offset() + 10.0).abs() < 1e-6);
    }

    #[test]
    fn relations_between_keys() {
        for (found, name) in [
            ("8A", "exact"),
            ("7A", "fifth"),
            ("9A", "fifth"),
            ("8B", "relative"),
            ("11B", "parallel"), // A major
            ("3A", "semitone"),
            ("1A", "semitone"),
            ("5B", "other"),
        ] {
            let at = relation(found.parse().unwrap(), "8A".parse().unwrap());
            assert_eq!(RELATIONS[at], name, "{found}");
        }
        let (a_minor, a_major) = ("8A".parse().unwrap(), "11B".parse().unwrap());
        assert_eq!(RELATIONS[relation(a_minor, a_major)], "parallel");
    }

    #[test]
    fn a_stick_without_a_database_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run(dir.path(), Range::default(), 1).is_err());
        std::fs::create_dir_all(dir.path().join("PIONEER/rekordbox")).unwrap();
        std::fs::write(dir.path().join("PIONEER/rekordbox/export.pdb"), [7u8; 64]).unwrap();
        assert!(run(dir.path(), Range::default(), 1).is_err());
    }
}
