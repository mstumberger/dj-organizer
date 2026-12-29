use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::Context;
use clap::{Args, Subcommand};
use dj_organizer_analysis::{self as analysis, Expected, GridEdit, Range, Track, clean, eval};
use dj_organizer_core::rusqlite::{Connection, OptionalExtension, params};
use dj_organizer_core::{CamelotKey, Library, MasterLayout, paths};
use dj_organizer_setbuild::{Length, Options, Point, Slot, Wish, build_even};
use dj_organizer_tags::{self as tags, Sources};

#[derive(Subcommand)]
pub enum Command {
    /// Detect BPM, key, first downbeat and energy of the scanned files.
    Analyze {
        /// Also redo files that already have a result.
        #[arg(long)]
        all: bool,
        /// Expected tempo, as 145-165. A tempo outside it is kept and noted for review.
        #[arg(long, value_name = "FROM-TO", value_parser = bpm_range, conflicts_with_all = ["bpm_min", "bpm_max"])]
        bpm: Option<Expected>,
        #[arg(long, default_value_t = 80.0)]
        bpm_min: f64,
        #[arg(long, default_value_t = 200.0)]
        bpm_max: f64,
        /// Tracks analysed at once. Default: four cores less than there are, as memory allows.
        #[arg(long)]
        threads: Option<usize>,
        /// Files or folders; all of the library when none.
        paths: Vec<PathBuf>,
    },
    /// List the tracks whose analysis needs a look.
    Review(ReviewArgs),
    /// Fix a track's beatgrid by hand; analyze keeps it.
    Grid {
        /// Id, path, or a part of the name.
        track: String,
        #[arg(long)]
        bpm: Option<f64>,
        /// Position of beat 1 of a bar, in ms.
        #[arg(long)]
        first_beat: Option<f64>,
        #[arg(long, conflicts_with = "double")]
        half: bool,
        #[arg(long)]
        double: bool,
        /// Move the grid by this many ms.
        #[arg(long, allow_hyphen_values = true)]
        nudge: Option<f64>,
    },
    /// Set a track's key by hand, for example 8A; analyze keeps it.
    Key { track: String, key: CamelotKey },
    /// Build a set that rises in BPM and energy and stays in key.
    BuildSet(Box<SetArgs>),
    /// Compare the analysis with rekordbox's on a stick (reads only).
    Eval {
        stick: PathBuf,
        #[arg(long, default_value_t = 12)]
        threads: usize,
        /// Write one line per track and engine to this file.
        #[arg(long)]
        details: Option<PathBuf>,
    },
}

/// Without a flag every reason counts.
#[derive(Args, Default)]
#[group(skip)]
pub struct ReviewArgs {
    /// Only tracks with a note about the key.
    #[arg(long)]
    key: bool,
    /// Only tracks with a note about the beatgrid.
    #[arg(long)]
    grid: bool,
    /// Only tracks with a note about the tempo.
    #[arg(long)]
    bpm: bool,
}

#[derive(Args)]
#[group(skip)]
pub struct SetArgs {
    /// Take tracks from this playlist instead of the whole library. Can be given several times.
    #[arg(long)]
    from: Vec<String>,
    /// Only tracks with this tag. Several: any of them, or all with --all-tags.
    #[arg(long)]
    tag: Vec<String>,
    /// A track must have all of the tags, not only one of them.
    #[arg(long, requires = "tag")]
    all_tags: bool,
    /// No track with this tag.
    #[arg(long)]
    not_tag: Vec<String>,
    /// No track of this playlist, because it was played already.
    #[arg(long)]
    played: Vec<String>,
    /// Minutes and seconds played of each track, for example 3:00. Whole tracks without.
    #[arg(long, value_parser = seconds)]
    each: Option<f64>,
    /// BPM over the set, as percent=BPM: 0=145,50=156,100=148. Goes down where it is drawn down.
    #[arg(long, value_parser = curve, conflicts_with_all = ["start_bpm", "end_bpm"])]
    bpm_curve: Option<Curve>,
    /// Energy from 1 to 10 over the set: 0=2,60=10,100=4.
    #[arg(long, value_parser = curve)]
    energy_curve: Option<Curve>,
    #[arg(long, conflicts_with = "tracks", required_unless_present = "tracks")]
    minutes: Option<f64>,
    #[arg(long)]
    tracks: Option<usize>,
    #[arg(long)]
    start_bpm: Option<f64>,
    #[arg(long)]
    end_bpm: Option<f64>,
    /// Largest BPM rise between two tracks, in percent.
    #[arg(long, default_value_t = 3.0)]
    max_step: f64,
    #[arg(long)]
    first: Option<String>,
    #[arg(long)]
    last: Option<String>,
    /// Keep a track at a position, as 3=name.
    #[arg(long, value_name = "POS=TRACK")]
    lock: Vec<String>,
    /// Save the set as a playlist with this name.
    #[arg(long)]
    name: Option<String>,
    /// The key changes with the tempo, as on a player without Master Tempo.
    #[arg(long)]
    no_master_tempo: bool,
    #[arg(long, default_value_t = 0)]
    seed: u64,
    /// Leave out tracks whose key the analysis is not sure of.
    #[arg(long)]
    trusted_keys: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Curve(Vec<Point>);

fn curve(text: &str) -> Result<Curve, String> {
    let point = |part: &str| {
        let (at, value) = part.split_once('=')?;
        let at = at.trim().trim_end_matches('%').parse::<f64>().ok()? / 100.0;
        Some(Point {
            at,
            value: value.trim().parse().ok()?,
        })
    };
    let points: Option<Vec<Point>> = text.split(',').map(point).collect();
    points
        .map(Curve)
        .ok_or_else(|| "write percent=value, for example 0=145,50=156,100=148".into())
}

fn seconds(text: &str) -> Result<f64, String> {
    let (minutes, rest) = text.split_once(':').unwrap_or((text, "0"));
    match (minutes.parse::<u32>(), rest.parse::<u32>()) {
        (Ok(m), Ok(s)) if s < 60 && m <= 1440 => Ok(f64::from(m * 60 + s)),
        _ => Err("write minutes and seconds, for example 3:00".into()),
    }
}

fn sources(conn: &Connection, args: &SetArgs) -> anyhow::Result<Sources> {
    let tag = |name: &String| -> anyhow::Result<i64> {
        tags::find(conn, name)?.with_context(|| format!("there is no tag {}", clean(name)))
    };
    let list = |name: &String| -> anyhow::Result<i64> {
        conn.query_row("SELECT id FROM playlists WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .optional()?
        .with_context(|| format!("no playlist named {}", clean(name)))
    };
    Ok(Sources {
        tags: args.tag.iter().map(tag).collect::<Result<_, _>>()?,
        all: args.all_tags,
        not_tags: args.not_tag.iter().map(tag).collect::<Result<_, _>>()?,
        playlists: args.from.iter().map(list).collect::<Result<_, _>>()?,
        played: args.played.iter().map(list).collect::<Result<_, _>>()?,
    })
}

pub fn run(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    let open = || Library::open(&layout.database());
    match command {
        Command::Analyze {
            all,
            bpm,
            bpm_min,
            bpm_max,
            threads,
            paths,
        } => {
            let expected = match bpm {
                Some(given) => given,
                None => Expected::new(bpm_min, bpm_max)?,
            };
            let threads = threads.unwrap_or_else(analysis::default_workers);
            analyze(open()?.conn(), all, expected, threads, &paths)
        }
        Command::Review(args) => review(open()?.conn(), &args),
        Command::Grid {
            track,
            bpm,
            first_beat,
            half,
            double,
            nudge,
        } => {
            let lib = open()?;
            let track = analysis::resolve(lib.conn(), &track)?;
            let edit = GridEdit {
                bpm,
                first_beat_ms: first_beat,
                half,
                double,
                nudge_ms: nudge,
            };
            let (bpm, first) = analysis::edit_grid(lib.conn(), track.id, edit)?;
            println!(
                "{}: {bpm:.2} BPM, first beat at {first:.0} ms",
                track.name()
            );
            Ok(())
        }
        Command::Key { track, key } => {
            let lib = open()?;
            let track = analysis::resolve(lib.conn(), &track)?;
            analysis::set_key(lib.conn(), track.id, key)?;
            println!("{}: key {key}", track.name());
            Ok(())
        }
        Command::BuildSet(args) => build_set(open()?.conn_mut(), &args),
        Command::Eval {
            stick,
            threads,
            details,
        } => evaluate(&stick, threads, details),
    }
}

fn bpm_range(text: &str) -> Result<Expected, String> {
    let tempo = |t: &str| t.trim().parse::<f64>().ok();
    let (from, to) = text
        .split_once('-')
        .and_then(|(a, b)| Some((tempo(a)?, tempo(b)?)))
        .ok_or("write it as 145-165")?;
    Expected::new(from, to).map_err(|e| e.to_string())
}

fn analyze(
    conn: &Connection,
    all: bool,
    expected: Expected,
    threads: usize,
    paths: &[PathBuf],
) -> anyhow::Result<()> {
    let paths = paths
        .iter()
        .map(|p| paths::given(p.clone()))
        .map(|p| p.canonicalize().or_else(|_| std::path::absolute(p)))
        .collect::<Result<Vec<_>, _>>()?;
    let (files, unmatched) = analysis::targets(conn, all, &paths)?;
    for p in unmatched {
        println!(
            "not in the library (run scan first): {}",
            clean(&p.to_string_lossy())
        );
    }
    let total = files.len();
    let (mut done, mut failed) = (0, 0);
    // Each result is saved as it arrives, so an interrupted run keeps what it has.
    analysis::analyze_many(
        files,
        expected.search(),
        threads,
        &|| false,
        |number, id, path, result| {
            let name = clean(&path.to_string_lossy());
            match result {
                Ok(both) => {
                    let found = analysis::combine(&both, expected);
                    analysis::save(conn, id, &found)?;
                    done += 1;
                    println!(
                        "{number}/{total} {:.2} BPM, {}: {name}",
                        found.bpm.unwrap_or(0.0),
                        found.key.map_or("no key".into(), |k| format!(
                            "{k} ({:.0}% sure)",
                            found.key_confidence.unwrap_or(0.0) * 100.0
                        )),
                    );
                }
                Err(e) => {
                    failed += 1;
                    println!("{number}/{total} failed: {name}: {}", clean(&e.to_string()));
                }
            }
            Ok(())
        },
    )?;
    println!("{done} analysed, {failed} failed");
    Ok(())
}

fn review(conn: &Connection, args: &ReviewArgs) -> anyhow::Result<()> {
    let tracks = filtered_review(conn, args)?;
    for t in &tracks {
        println!(
            "{} {}: {}",
            t.id,
            t.name(),
            t.review_reason.as_deref().unwrap_or("")
        );
    }
    println!("{} to check", tracks.len());
    Ok(())
}

fn filtered_review(conn: &Connection, args: &ReviewArgs) -> anyhow::Result<Vec<Track>> {
    let kinds: Vec<&str> = [(args.key, "key:"), (args.grid, "grid:"), (args.bpm, "bpm:")]
        .iter()
        .filter_map(|&(on, kind)| on.then_some(kind))
        .collect();
    let mut tracks = analysis::review_list(conn)?;
    if !kinds.is_empty() {
        tracks.retain(|t| {
            t.review_reason.as_deref().is_some_and(|r| {
                r.split("; ")
                    .any(|part| kinds.iter().any(|k| part.starts_with(k)))
            })
        });
    }
    Ok(tracks)
}

fn build_set(conn: &mut Connection, args: &SetArgs) -> anyhow::Result<()> {
    let mut tracks = analysis::load_tracks(conn, None)?;
    let sources = sources(conn, args)?;
    if sources != Sources::default() {
        let filter = sources.load(conn)?;
        tracks.retain(|t| filter.out(t.id).is_none());
        println!("{} tracks fit the tags and playlists", tracks.len());
    }
    if args.trusted_keys {
        let all = tracks.len();
        tracks.retain(Track::trusted_key);
        println!(
            "{} tracks without a sure key are left out",
            all - tracks.len()
        );
    }
    let pool: Vec<dj_organizer_setbuild::Track> = tracks
        .iter()
        .filter_map(|t| {
            Some(dj_organizer_setbuild::Track {
                id: t.id,
                artist: t.known_artist(),
                bpm: t.bpm?,
                key: t.key?,
                energy: t.energy.unwrap_or(0.0),
                duration_s: t.duration_s.unwrap_or(300.0),
            })
        })
        .collect();
    if pool.len() < tracks.len() {
        println!(
            "{} tracks have no BPM or key and are left out",
            tracks.len() - pool.len()
        );
    }
    let id = |spec: &str| analysis::resolve(conn, spec).map(|t| t.id);
    let mut locks = BTreeMap::new();
    for lock in &args.lock {
        let parsed = lock
            .split_once('=')
            .and_then(|(p, t)| Some((p.parse::<usize>().ok()?, t)));
        let Some((position, spec)) = parsed else {
            anyhow::bail!("--lock takes POS=TRACK, for example 3=12");
        };
        if locks.insert(position, id(spec)?).is_some() {
            anyhow::bail!("position {position} is locked twice");
        }
    }
    let options = Options {
        length: match args.tracks {
            Some(n) => Length::Tracks(n),
            None => Length::Minutes(args.minutes.unwrap_or(0.0)),
        },
        start_bpm: args.start_bpm,
        end_bpm: args.end_bpm,
        max_step: args.max_step,
        first: args.first.as_deref().map(id).transpose()?,
        last: args.last.as_deref().map(id).transpose()?,
        locks,
        master_tempo: !args.no_master_tempo,
        seed: args.seed,
        wish: Wish {
            bpm: args.bpm_curve.clone().map_or_else(Vec::new, |c| c.0),
            energy: args.energy_curve.clone().map_or_else(Vec::new, |c| c.0),
        },
        each: args.each,
        ..Options::default()
    };
    let set = build_even(&pool, &options, &|| false)?;
    print_set(&set, &tracks, args.each.is_none());
    if let Some(name) = &args.name {
        save_playlist(conn, name, &set)?;
        println!("saved as playlist {}", clean(name));
    }
    Ok(())
}

fn print_set(set: &[Slot], tracks: &[Track], whole: bool) {
    let mut seconds = 0.0;
    for (i, slot) in set.iter().enumerate() {
        let Some(t) = tracks.iter().find(|t| t.id == slot.id) else {
            continue;
        };
        seconds += slot.seconds;
        let mark = if t.trusted_key() { "" } else { "?" };
        let check = t
            .review_reason
            .as_ref()
            .map_or(String::new(), |r| format!("  (check {r})"));
        println!(
            "{:>3}. {:<4} {:.2} BPM  energy {:>2}  {}{check}",
            i + 1,
            format!("{}{mark}", slot.key),
            slot.bpm,
            slot.energy,
            t.name()
        );
        if !slot.reason.is_empty() {
            println!("       {}", slot.reason);
        }
    }
    println!(
        "{} tracks, {:.0} minutes{}",
        set.len(),
        seconds / 60.0,
        if whole {
            " of whole tracks (transitions not taken off)"
        } else {
            ""
        }
    );
    let unsure = unsure_keys(set, tracks);
    if unsure > 0 {
        println!("{unsure} of the keys are not sure (marked ?), check them by ear");
    }
}

fn unsure_keys(set: &[Slot], tracks: &[Track]) -> usize {
    set.iter()
        .filter(|s| tracks.iter().any(|t| t.id == s.id && !t.trusted_key()))
        .count()
}

/// An existing playlist is never overwritten.
fn save_playlist(conn: &mut Connection, name: &str, set: &[Slot]) -> anyhow::Result<()> {
    anyhow::ensure!(
        !name.trim().is_empty() && !name.chars().any(char::is_control),
        "the playlist name must be text"
    );
    let tx = conn.transaction()?;
    let added = tx.execute("INSERT OR IGNORE INTO playlists(name) VALUES (?1)", [name])?;
    anyhow::ensure!(added == 1, "a playlist named {name} already exists");
    let playlist = tx.last_insert_rowid();
    for (position, slot) in set.iter().enumerate() {
        tx.execute(
            "INSERT INTO playlist_items(playlist_id, position, file_id) VALUES (?1, ?2, ?3)",
            params![playlist, position as i64, slot.id],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn evaluate(
    stick: &std::path::Path,
    threads: usize,
    details: Option<PathBuf>,
) -> anyhow::Result<()> {
    if let Some(path) = &details {
        anyhow::ensure!(
            !std::path::absolute(path)?.starts_with(std::path::absolute(stick)?),
            "--details must not be on the stick"
        );
    }
    let start = std::time::Instant::now();
    let run = eval::run(stick, Range::default(), threads.max(1))?;
    for (path, error) in &run.failed {
        println!("failed: {}: {}", clean(path), clean(error));
    }
    println!(
        "{} tracks analysed, {} failed, {:.0} s",
        run.rows.len(),
        run.failed.len(),
        start.elapsed().as_secs_f64()
    );
    for (title, parts) in [
        ("all", 0..2),
        ("half A (tuning)", 0..1),
        ("half B (report)", 1..2),
    ] {
        let rows: Vec<_> = run
            .rows
            .iter()
            .enumerate()
            .filter(|(i, _)| parts.contains(&(i % 2)))
            .map(|(_, r)| r)
            .collect();
        let scores: Vec<_> = eval::NAMES
            .iter()
            .enumerate()
            .map(|(e, n)| (*n, eval::score(rows.iter().copied(), e)))
            .collect();
        println!(
            "\n## {title}, {} tracks\n\n{}",
            rows.len(),
            eval::table(&scores)
        );
        println!(
            "{}\n{}",
            eval::key_table(&rows),
            eval::confidence_table(&rows)
        );
    }
    if let Some(path) = details {
        std::fs::write(path, eval::details(&run.rows))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bpm_ranges_are_read() {
        assert_eq!(
            super::bpm_range("145-165").unwrap(),
            super::Expected::new(145.0, 165.0).unwrap()
        );
        assert!(super::bpm_range(" 80 - 200 ").is_ok());
        for bad in ["145", "165-145", "a-b", "10-20", ""] {
            assert!(super::bpm_range(bad).is_err(), "{bad}");
        }
    }

    use super::*;

    #[test]
    fn a_built_set_is_saved_once() {
        let mut lib = Library::open_in_memory().unwrap();
        for (id, bpm, key) in [(1, 140.0, "8A"), (2, 141.0, "9A"), (3, 142.0, "10A")] {
            lib.conn()
                .execute(
                    "INSERT INTO files(id, path, size, mtime_ns) VALUES (?1, ?2, 1, 1)",
                    params![id, format!("/m/{id}.mp3").into_bytes()],
                )
                .unwrap();
            lib.conn()
                .execute(
                    "INSERT INTO analysis(file_id, bpm, key, energy, engine) VALUES (?1, ?2, ?3, ?1, 'test')",
                    params![id, bpm, key],
                )
                .unwrap();
        }
        let args = SetArgs {
            from: Vec::new(),
            tag: Vec::new(),
            all_tags: false,
            not_tag: Vec::new(),
            played: Vec::new(),
            each: Some(180.0),
            bpm_curve: None,
            energy_curve: None,
            minutes: None,
            tracks: Some(3),
            start_bpm: None,
            end_bpm: None,
            max_step: 3.0,
            first: Some("1".into()),
            last: None,
            lock: vec!["3=/m/3.mp3".into()],
            name: Some("night".into()),
            no_master_tempo: false,
            seed: 0,
            trusted_keys: false,
        };
        build_set(lib.conn_mut(), &args).unwrap();
        let ids: Vec<i64> = analysis::load_tracks(lib.conn(), Some("night"))
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, [1, 2, 3]);
        assert!(build_set(lib.conn_mut(), &args).is_err(), "name taken");

        lib.conn()
            .execute(
                "UPDATE analysis SET key_source = 'detected', engine = ?1, key_confidence = IIF(file_id < 3, 0.9, 0.1),
                     review_reason = IIF(file_id < 3, NULL, 'grid: x; key: only 10% sure')",
                [analysis::ENGINE],
            )
            .unwrap();
        let trusted = SetArgs {
            trusted_keys: true,
            name: None,
            lock: Vec::new(),
            ..args
        };
        let error = build_set(lib.conn_mut(), &trusted).unwrap_err();
        assert!(error.to_string().contains("only 2"), "{error}");
        let count = |key, grid, bpm| {
            filtered_review(lib.conn(), &ReviewArgs { key, grid, bpm })
                .unwrap()
                .len()
        };
        assert_eq!(count(false, false, false), 1);
        assert_eq!(count(true, false, false), 1);
        assert_eq!(count(false, true, false), 1);
        assert_eq!(count(false, false, true), 0);
    }

    #[test]
    fn curves_and_times_are_read_from_text() {
        assert_eq!(seconds("3:05"), Ok(185.0));
        assert_eq!(seconds("4"), Ok(240.0));
        assert!(
            ["", "x", "3:75", "-1", "1:2:3"]
                .iter()
                .all(|t| seconds(t).is_err())
        );
        let points = curve("0=145, 50%=156,100=148").unwrap().0;
        assert_eq!(
            (points.len(), points[1].at, points[1].value),
            (3, 0.5, 156.0)
        );
        assert!(
            ["", "5", "0=x", "0=1;5=2"]
                .iter()
                .all(|t| curve(t).is_err())
        );
    }

    #[test]
    fn a_set_takes_only_tagged_tracks() {
        let mut lib = Library::open_in_memory().unwrap();
        tags::prepare(lib.conn()).unwrap();
        for id in 1..=6 {
            lib.conn()
                .execute(
                    "INSERT INTO files(id, path, size, mtime_ns) VALUES (?1, ?2, 1, 1)",
                    params![id, format!("/m/{id}.mp3").into_bytes()],
                )
                .unwrap();
            lib.conn()
                .execute(
                    "INSERT INTO analysis(file_id, bpm, key, energy, engine) VALUES (?1, 140 + ?1, '8A', ?1, 'test')",
                    [id],
                )
                .unwrap();
        }
        let tag = tags::create(lib.conn(), "Schranz").unwrap();
        tags::set(lib.conn(), &[2, 4, 6], tag, true).unwrap();
        #[derive(clap::Parser)]
        struct Line {
            #[command(flatten)]
            args: SetArgs,
        }
        let parse = |more: &[&str]| {
            let words = ["x", "--tracks", "2", "--name", "s"].iter().chain(more);
            <Line as clap::Parser>::try_parse_from(words).map(|l| l.args)
        };
        build_set(
            lib.conn_mut(),
            &parse(&["--tag", "schranz", "--bpm-curve", "0=146,100=142"]).unwrap(),
        )
        .unwrap();
        let ids: Vec<i64> = analysis::load_tracks(lib.conn(), Some("s"))
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect();
        assert!(ids.iter().all(|id| [2, 4, 6].contains(id)), "{ids:?}");
        assert!(build_set(lib.conn_mut(), &parse(&["--tag", "nope"]).unwrap()).is_err());
        assert!(parse(&["--all-tags"]).is_err());
    }
}
