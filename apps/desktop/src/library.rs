//! Scanning, the track table, manual fixes and analysis.

use std::{
    cmp::Ordering,
    collections::{BTreeMap, HashMap, HashSet},
    fmt::Write,
    path::{Path, PathBuf},
    sync::atomic::Ordering::SeqCst,
    time::{Duration, Instant},
};

use anyhow::{Context, ensure};
use dj_organizer_analysis::{self as analysis, AnalysisError, Expected, GridEdit, KeySource};
use dj_organizer_core::{
    CamelotKey, MasterLayout,
    paths::typed,
    rusqlite::{self, Connection, OptionalExtension, Transaction, TransactionBehavior, params},
    shown_name,
};
use dj_organizer_scan::{
    self as scan, ScanOptions,
    files::{Mounts, bytes_path},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{App, Progress, Report, cues, lines, locked, show_path};

#[derive(Deserialize)]
pub(crate) struct ScanArgs {
    folders: Vec<String>,
}

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct TracksArgs {
    search: String,
    /// Only tracks with a note to check: "any", "key", "grid" or "bpm". Empty: all.
    review: String,
    sort: String,
    descending: bool,
    offset: usize,
    limit: usize,
}

impl Default for TracksArgs {
    fn default() -> Self {
        Self {
            search: String::new(),
            review: String::new(),
            sort: "artist".into(),
            descending: false,
            offset: 0,
            limit: 100,
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct EditArgs {
    id: i64,
    bpm: Option<f64>,
    first_beat_ms: Option<f64>,
    nudge_ms: Option<f64>,
    #[serde(default)]
    half: bool,
    #[serde(default)]
    double: bool,
    key: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct AnalyzeArgs {
    /// Only these tracks, redone. Empty: every track without a result.
    #[serde(default)]
    ids: Vec<i64>,
    /// Also tracks that have a result.
    #[serde(default)]
    all: bool,
    /// Only tracks in and below the folder of this track.
    folder: Option<i64>,
    /// The expected tempo; both or neither.
    from: Option<f64>,
    to: Option<f64>,
}

/// One analysis the user asked for.
pub(crate) struct Request {
    ids: HashSet<i64>,
    all: bool,
    folder: Option<i64>,
    expected: Expected,
}

impl Request {
    fn new(a: AnalyzeArgs) -> anyhow::Result<Self> {
        let expected = match (a.from, a.to) {
            (None, None) => Expected::default(),
            (from, to) => {
                let given = from.zip(to).context("Give both tempos of the range.")?;
                Expected::new(given.0, given.1)?
            }
        };
        Ok(Self {
            ids: a.ids.into_iter().collect(),
            all: a.all,
            folder: a.folder,
            expected,
        })
    }

    /// Asked for all new tracks, also those a scan finds while this runs.
    fn takes_new_ones(&self) -> bool {
        self.ids.is_empty() && self.folder.is_none() && !self.all
    }

    fn files(&self, conn: &Connection) -> anyhow::Result<Vec<(i64, PathBuf)>> {
        let folder = match self.folder {
            Some(id) => vec![folder_of(conn, id)?],
            None => Vec::new(),
        };
        let all = self.all || !self.ids.is_empty();
        let (mut files, _) = analysis::targets(conn, all, &folder)?;
        if !self.ids.is_empty() {
            files.retain(|f| self.ids.contains(&f.0));
        }
        Ok(files)
    }
}

fn folder_of(conn: &Connection, id: i64) -> anyhow::Result<PathBuf> {
    let path = bytes_path(
        conn.query_row("SELECT path FROM files WHERE id = ?1", [id], |r| r.get(0))
            .context("This folder is not in the library any more.")?,
    );
    Ok(path.parent().map(Path::to_owned).unwrap_or(path))
}

/// Folders of the program's own inside the master folder.
pub(crate) fn not_scanned(layout: &MasterLayout) -> Vec<PathBuf> {
    let root = layout.root();
    vec![
        root.join("_quarantine"),
        root.join(".dj-organizer"),
        layout.playlists(),
    ]
}

fn time_left(spent: Duration, done: usize, total: usize) -> String {
    if done == 0 || done >= total {
        return String::new();
    }
    let minutes = (spent.as_secs_f64() / done as f64 * (total - done) as f64 / 60.0).ceil() as u64;
    match minutes {
        0 | 1 => ", less than a minute left".into(),
        2..90 => format!(", about {minutes} min left"),
        _ => format!(", about {} h {} min left", minutes / 60, minutes % 60),
    }
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Row {
    pub id: i64,
    /// Artist and title as they are shown; from the file name when the file has no title.
    pub artist: String,
    pub title: String,
    pub file: String,
    pub folder: String,
    pub seconds: Option<i64>,
    pub bpm: Option<f64>,
    pub key: Option<String>,
    /// Where the key comes from: "manual", "detected", or nothing for a key of an earlier version.
    pub key_source: Option<&'static str>,
    /// The analysis is not sure of the key: check it by ear.
    pub guess: bool,
    /// 1 to 10 among the analysed tracks.
    pub energy: Option<i64>,
    pub first_beat_ms: Option<f64>,
    pub review: Option<String>,
    pub manual: bool,
    /// The small waveform as hex text, four bytes a column; only for the rows of the table.
    pub wave: Option<String>,
    /// How many cue points; only for the rows of the table.
    pub cues: Option<i64>,
}

const ROWS: &str = "SELECT f.id, f.path, f.artist, f.title, f.duration_ms, a.bpm, a.key,
    CASE WHEN a.energy IS NOT NULL THEN
        1 + CAST(round(9 * percent_rank() OVER (PARTITION BY a.energy IS NULL ORDER BY a.energy)) AS INTEGER)
    END,
    a.first_beat_ms, a.review_reason, coalesce(a.grid_manual OR a.key_manual, 0), a.key_source,
    a.key_confidence, coalesce(a.engine, '')
    FROM files f LEFT JOIN analysis a ON a.file_id = f.id
    WHERE f.state = 'present' AND f.skip_reason IS NULL";

fn read_row(r: &rusqlite::Row) -> rusqlite::Result<Row> {
    let text = |t: &str| lines(t).replace('\n', " ");
    let tag = |i| r.get::<_, Option<String>>(i).map(Option::unwrap_or_default);
    let path: PathBuf = bytes_path(r.get(1)?);
    let name = shown_name(&path, &tag(2)?, &tag(3)?);
    let key: Option<String> = r.get(6)?;
    let source = r
        .get::<_, Option<String>>(11)?
        .and_then(|s| KeySource::parse(&s));
    Ok(Row {
        id: r.get(0)?,
        artist: text(&name.artist),
        title: text(&name.title),
        file: path
            .file_name()
            .map(|n| show_path(n.as_ref()))
            .unwrap_or_default(),
        folder: path.parent().map(show_path).unwrap_or_default(),
        seconds: r.get::<_, Option<i64>>(4)?.map(|ms| ms / 1000),
        bpm: r.get(5)?,
        guess: key.is_some() && !analysis::trusted(source, r.get(12)?, &r.get::<_, String>(13)?),
        key_source: source.map(KeySource::as_str),
        key,
        energy: r.get(7)?,
        first_beat_ms: r.get(8)?,
        review: r.get(9)?,
        manual: r.get(10)?,
        wave: None,
        cues: None,
    })
}

/// Every track of the library, the ones left out of it not included.
pub(crate) fn rows(conn: &Connection) -> anyhow::Result<Vec<Row>> {
    let mut q = conn.prepare(ROWS)?;
    let rows = q.query_map([], read_row)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// One row, with its waveform, without reading the whole library.
fn row(conn: &Connection, id: i64) -> anyhow::Result<Option<Row>> {
    let mut q = conn.prepare_cached(&format!("{ROWS} AND f.id = ?1"))?;
    let Some(row) = q.query_map([id], read_row)?.next() else {
        return Ok(None);
    };
    let mut row = row?;
    // Alone in the query, the track has no rank: counted the way percent_rank does.
    if row.energy.is_some() {
        let (below, all): (i64, i64) = conn.query_row(
            "SELECT count(*) FILTER (WHERE a.energy < (SELECT energy FROM analysis WHERE file_id = ?1)),
                    count(*)
             FROM files f JOIN analysis a ON a.file_id = f.id
             WHERE f.state = 'present' AND f.skip_reason IS NULL AND a.energy IS NOT NULL",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let rank = below as f64 / (all - 1).max(1) as f64;
        row.energy = Some(1 + (9.0 * rank).round() as i64);
    }
    add_waves(conn, std::slice::from_mut(&mut row))?;
    add_cues(conn, std::slice::from_mut(&mut row))?;
    Ok(Some(row))
}

fn add_waves(conn: &Connection, rows: &mut [Row]) -> anyhow::Result<()> {
    if !analysis::has_waveforms(conn)? {
        return Ok(());
    }
    let mut q = conn.prepare_cached("SELECT columns FROM waveforms WHERE file_id = ?1")?;
    for row in rows {
        let mut found = q.query([row.id])?;
        if let Some(r) = found.next()? {
            let bytes: Vec<u8> = r.get(0)?;
            if bytes.len() != analysis::WAVE_BYTES {
                continue;
            }
            let mut hex = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                write!(hex, "{b:02x}")?;
            }
            row.wave = Some(hex);
        }
    }
    Ok(())
}

fn add_cues(conn: &Connection, rows: &mut [Row]) -> anyhow::Result<()> {
    if !analysis::cues::has_cues(conn)? {
        return Ok(());
    }
    let mut q = conn.prepare_cached("SELECT count(*) FROM cues WHERE file_id = ?1")?;
    for row in rows {
        row.cues = Some(q.query_row([row.id], |r| r.get(0))?);
    }
    Ok(())
}

/// Wheel order: 1A, 1B, 2A and so on.
fn wheel(key: &Option<String>) -> Option<(u8, bool)> {
    let key: CamelotKey = key.as_deref()?.parse().ok()?;
    Some((key.number(), key.mode() == dj_organizer_core::Mode::Major))
}

fn name_order(row: &Row) -> (bool, String, String) {
    (
        row.artist.is_empty(),
        row.artist.to_lowercase(),
        row.title.to_lowercase(),
    )
}

/// Review notes are "key: ...", "grid: ..." and "bpm: ...", joined by "; ".
fn to_check(row: &Row, kind: &str) -> bool {
    let Some(reason) = &row.review else {
        return kind.is_empty();
    };
    matches!(kind, "" | "any")
        || reason
            .split("; ")
            .any(|part| part.split(':').next() == Some(kind))
}

/// Empty values come last in both directions.
fn compare<T: PartialOrd>(a: Option<T>, b: Option<T>, descending: bool) -> Ordering {
    match (a, b) {
        (Some(a), Some(b)) => {
            let order = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
            if descending { order.reverse() } else { order }
        }
        (a, b) => b.is_some().cmp(&a.is_some()),
    }
}

fn sort(rows: &mut [Row], by: &str, descending: bool) {
    rows.sort_by_cached_key(name_order);
    let text = |t: &str| (!t.is_empty()).then(|| t.to_lowercase());
    match by {
        "title" => rows.sort_by(|a, b| compare(text(&a.title), text(&b.title), descending)),
        "bpm" => rows.sort_by(|a, b| compare(a.bpm, b.bpm, descending)),
        "key" => rows.sort_by(|a, b| compare(wheel(&a.key), wheel(&b.key), descending)),
        "energy" => rows.sort_by(|a, b| compare(a.energy, b.energy, descending)),
        "review" => rows.sort_by(|a, b| compare(a.review.clone(), b.review.clone(), descending)),
        _ if descending => rows.reverse(),
        _ => {}
    }
}

impl App {
    pub(crate) fn scan(&self, a: ScanArgs, report: &mut Report) -> anyhow::Result<Value> {
        ensure!(!a.folders.is_empty(), "Add a folder to scan first.");
        let _job = self.scan_job()?;
        let mut lib = self.job_library()?;
        self.memory().plan = None;
        let dirs: Vec<PathBuf> = a.folders.iter().map(|f| typed(f)).collect();
        let mut progress = |p: scan::Progress| {
            report(match p {
                scan::Progress::Looking { current, .. } => Progress {
                    step: p.line(&show_path(current)),
                    done: 0,
                    total: 0,
                    waiting: self.waiting(),
                    ..Progress::default()
                },
                scan::Progress::Reading { done, total } => Progress {
                    step: "Reading tags".into(),
                    done,
                    total,
                    waiting: self.waiting(),
                    ..Progress::default()
                },
            });
            self.stop_if_cancelled();
        };
        let opt = ScanOptions {
            excluded: not_scanned(&self.layout()),
            mounts: Mounts::read().context("reading the mounted drives")?,
            progress: &mut progress,
        };
        let Some(done) = self.cancellable(|| scan::scan(&mut lib, &dirs, opt)) else {
            return Ok(json!({"cancelled": true}));
        };
        let r = done?;
        Ok(json!({
            "cancelled": false,
            "found": r.found,
            "read": r.read,
            "unchanged": r.unchanged,
            "left_out": r.skipped,
            "broken": r.broken,
            "missing": r.missing,
            "warnings": r.warnings.iter().map(|w| lines(w)).collect::<Vec<_>>(),
        }))
    }

    pub(crate) fn tracks(&self, a: TracksArgs) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!({"total": 0, "rows": []}));
        };
        let all = matching(&conn, &a)?;
        let total = all.len();
        let mut page: Vec<Row> = all
            .into_iter()
            .skip(a.offset)
            .take(a.limit.min(500))
            .collect();
        add_waves(&conn, &mut page)?;
        add_cues(&conn, &mut page)?;
        Ok(json!({"total": total, "rows": page}))
    }

    /// Every track the table lists, in its order; for selecting rows that are not loaded.
    pub(crate) fn track_ids(&self, a: TracksArgs) -> anyhow::Result<Value> {
        let ids: Vec<i64> = match self.read()? {
            Some(conn) => matching(&conn, &a)?.iter().map(|r| r.id).collect(),
            None => Vec::new(),
        };
        Ok(json!(ids))
    }

    /// How many tracks wait for the analysis, and the folders that can be chosen.
    pub(crate) fn analysis_choices(&self) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!({"new": 0, "all": 0, "folders": []}));
        };
        let (all, _) = analysis::targets(&conn, true, &[])?;
        let new: HashSet<i64> = analysis::targets(&conn, false, &[])?
            .0
            .into_iter()
            .map(|f| f.0)
            .collect();
        // The folders that hold tracks, each counting what is below it too.
        let holding: HashMap<&Path, i64> = all
            .iter()
            .filter_map(|(id, path)| Some((path.parent()?, *id)))
            .collect();
        let mut folders: BTreeMap<&Path, (i64, usize, usize)> = BTreeMap::new();
        for (id, path) in &all {
            for dir in path.ancestors().skip(1) {
                if let Some(&one) = holding.get(dir) {
                    let f = folders.entry(dir).or_insert((one, 0, 0));
                    f.1 += usize::from(new.contains(id));
                    f.2 += 1;
                }
            }
        }
        let folders: Vec<Value> = folders
            .into_iter()
            .map(|(dir, (id, new, all))| json!({"id": id, "path": show_path(dir), "new": new, "all": all}))
            .collect();
        Ok(json!({"new": new.len(), "all": all.len(), "folders": folders}))
    }

    pub(crate) fn edit_track(&self, a: EditArgs) -> anyhow::Result<Value> {
        let key: Option<CamelotKey> = match &a.key {
            Some(k) => Some(k.parse().ok().context("A key looks like 8A or 11B.")?),
            None => None,
        };
        let grid = GridEdit {
            bpm: a.bpm,
            first_beat_ms: a.first_beat_ms,
            half: a.half,
            double: a.double,
            nudge_ms: a.nudge_ms,
        };
        let moves_grid = a.bpm.is_some()
            || a.first_beat_ms.is_some()
            || a.nudge_ms.is_some()
            || a.half
            || a.double;
        ensure!(moves_grid || key.is_some(), "Nothing was changed.");
        let _job = self.edit_job()?;
        let lib = self.job_library()?;
        let conn = lib.conn();
        let known: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE id = ?1 AND state = 'present')",
            params![a.id],
            |r| r.get(0),
        )?;
        ensure!(known, "This track is not in the library any more.");
        // Both or neither.
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        if moves_grid {
            analysis::edit_grid(&tx, a.id, grid)?;
        }
        if let Some(key) = key {
            analysis::set_key(&tx, a.id, key)?;
        }
        tx.commit()?;
        if moves_grid {
            let (db, new) = (self.layout().database(), cues::stored(conn, a.id));
            locked(&self.desk.cues).renewed(&db, a.id, new);
        }
        Ok(json!(row(conn, a.id)?))
    }

    pub(crate) fn analyze(&self, a: AnalyzeArgs, report: &mut Report) -> anyhow::Result<Value> {
        let request = Request::new(a)?;
        let (job, mut request) = match self.analysis_job(request)? {
            Ok(start) => start,
            Err(waiting) => return Ok(json!({"queued": true, "waiting": waiting})),
        };
        let lib = self.job_library()?;
        let conn = lib.conn();
        let db = self.layout().database();
        let started = Instant::now();
        let (mut done, mut total, mut failed) = (0, 0, Vec::new());
        let mut cancelled = false;
        // Tried in this run: a track that fails is not tried again as a new one.
        let mut tried = HashSet::new();
        loop {
            let mut files = request.files(conn)?;
            while !files.is_empty() {
                total += files.len();
                tried.extend(files.iter().map(|f| f.0));
                let workers = self.workers;
                report(Progress {
                    step: "Analysing".into(),
                    done: done + failed.len(),
                    total,
                    waiting: self.waiting(),
                    ..Progress::default()
                });
                analysis::analyze_many(
                    files,
                    request.expected.search(),
                    workers,
                    &|| self.stop_analysis.load(SeqCst),
                    |_, id, path, result| {
                        let name = show_path(path);
                        let mut finished = None;
                        match result {
                            Ok(both) => {
                                analysis::save(
                                    conn,
                                    id,
                                    &analysis::combine(&both, request.expected),
                                )?;
                                done += 1;
                                finished = row(conn, id)
                                    .map_err(|e| AnalysisError::Input(e.to_string()))?;
                                let found = conn
                                    .query_row(
                                        "SELECT bpm, first_beat_ms FROM analysis
                                         WHERE file_id = ?1 AND NOT grid_manual
                                             AND bpm IS NOT NULL AND first_beat_ms IS NOT NULL",
                                        [id],
                                        |r| Ok((r.get(0)?, r.get(1)?)),
                                    )
                                    .optional()?;
                                self.desk.analysed(&db, id, found);
                                let new = cues::stored(conn, id);
                                locked(&self.desk.cues).renewed(&db, id, new);
                            }
                            Err(e) => {
                                failed.push(json!({"file": name, "why": lines(&e.to_string())}));
                            }
                        }
                        let ready = done + failed.len();
                        report(Progress {
                            step: "Analysing".into(),
                            done: ready,
                            total,
                            // No guess before every worker had its first track.
                            message: if ready >= workers {
                                time_left(started.elapsed(), ready, total)
                            } else {
                                String::new()
                            },
                            row: finished.map(|r| json!(r)),
                            waiting: self.waiting(),
                        });
                        Ok::<(), AnalysisError>(())
                    },
                )?;
                if self.stop_analysis.load(SeqCst) || !request.takes_new_ones() {
                    break;
                }
                files = request.files(conn)?;
                files.retain(|f| !tried.contains(&f.0));
            }
            cancelled |= self.stop_analysis.load(SeqCst);
            match self.next_request(&job) {
                Some(next) => request = next,
                None => break,
            }
        }
        Ok(json!({
            "queued": false,
            "done": done,
            "total": total,
            "failed": failed,
            "cancelled": cancelled,
        }))
    }
}

/// The rows the table lists, filtered and in order.
fn matching(conn: &Connection, a: &TracksArgs) -> anyhow::Result<Vec<Row>> {
    let mut all = rows(conn)?;
    let words: Vec<String> = a.search.split_whitespace().map(str::to_lowercase).collect();
    all.retain(|r| {
        if !to_check(r, &a.review) {
            return false;
        }
        let text = format!(
            "{} {} {}/{} {}",
            r.artist,
            r.title,
            r.folder,
            r.file,
            r.key.as_deref().unwrap_or("")
        )
        .to_lowercase();
        words.iter().all(|w| text.contains(w))
    });
    sort(&mut all, &a.sort, a.descending);
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_follows_the_pace() {
        let left = |s, done| time_left(Duration::from_secs(s), done, 560);
        assert_eq!(left(60, 120), ", about 4 min left");
        assert_eq!(left(1, 559), ", less than a minute left");
        assert_eq!(left(560, 558), ", less than a minute left");
        assert_eq!(left(600, 10), ", about 9 h 10 min left");
        assert_eq!(left(5, 0), "");
        assert_eq!(left(5, 560), "");
    }
}
