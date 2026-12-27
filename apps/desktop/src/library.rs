//! Scanning, the track table, manual fixes and analysis.

use std::{cmp::Ordering, path::PathBuf, thread};

use anyhow::{Context, ensure};
use dj_organizer_analysis::{self as analysis, AnalysisError, GridEdit, KeySource, Range};
use dj_organizer_core::{
    CamelotKey,
    rusqlite::{Connection, params},
};
use dj_organizer_scan::{
    ScanOptions,
    files::{Mounts, bytes_path},
    scan,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{App, Progress, Report, Stop, counter, lines, show_path};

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
    #[serde(default)]
    all: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Row {
    pub id: i64,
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
}

const ROWS: &str = "SELECT f.id, f.path, f.artist, f.title, f.duration_ms, a.bpm, a.key,
    CASE WHEN a.energy IS NOT NULL THEN
        1 + CAST(round(9 * percent_rank() OVER (PARTITION BY a.energy IS NULL ORDER BY a.energy)) AS INTEGER)
    END,
    a.first_beat_ms, a.review_reason, coalesce(a.grid_manual OR a.key_manual, 0), a.key_source,
    a.key_confidence, coalesce(a.engine, '')
    FROM files f LEFT JOIN analysis a ON a.file_id = f.id
    WHERE f.state = 'present' AND f.skip_reason IS NULL";

/// Every track of the library, the ones left out of it not included.
pub(crate) fn rows(conn: &Connection) -> anyhow::Result<Vec<Row>> {
    let text = |t: Option<String>| lines(&t.unwrap_or_default()).replace('\n', " ");
    let mut q = conn.prepare(ROWS)?;
    let rows = q.query_map([], |r| {
        let path: PathBuf = bytes_path(r.get(1)?);
        let key: Option<String> = r.get(6)?;
        let source = r
            .get::<_, Option<String>>(11)?
            .and_then(|s| KeySource::parse(&s));
        Ok(Row {
            id: r.get(0)?,
            artist: text(r.get(2)?),
            title: text(r.get(3)?),
            file: path
                .file_name()
                .map(|n| show_path(n.as_ref()))
                .unwrap_or_default(),
            folder: path.parent().map(show_path).unwrap_or_default(),
            seconds: r.get::<_, Option<i64>>(4)?.map(|ms| ms / 1000),
            bpm: r.get(5)?,
            guess: key.is_some()
                && !analysis::trusted(source, r.get(12)?, &r.get::<_, String>(13)?),
            key_source: source.map(KeySource::as_str),
            key,
            energy: r.get(7)?,
            first_beat_ms: r.get(8)?,
            review: r.get(9)?,
            manual: r.get(10)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Wheel order: 1A, 1B, 2A and so on.
fn wheel(key: &Option<String>) -> Option<(u8, bool)> {
    let key: CamelotKey = key.as_deref()?.parse().ok()?;
    Some((key.number(), key.mode() == dj_organizer_core::Mode::Major))
}

fn name_order(row: &Row) -> (bool, String, String) {
    let shown = if row.title.is_empty() {
        &row.file
    } else {
        &row.title
    };
    (
        row.artist.is_empty(),
        row.artist.to_lowercase(),
        shown.to_lowercase(),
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
        "title" => rows.sort_by(|a, b| {
            let of = |r: &Row| text(&r.title).or_else(|| text(&r.file));
            compare(of(a), of(b), descending)
        }),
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
        let _job = self.job("Scanning", Stop::Cancel)?;
        let mut s = self.session()?;
        self.memory().plan = None;
        let dirs: Vec<PathBuf> = a.folders.iter().map(PathBuf::from).collect();
        let root = s.layout.root().to_owned();
        let mut count = counter(report, "Reading tags");
        let mut progress = |done, total| {
            count(done, total);
            self.stop_if_cancelled();
        };
        let opt = ScanOptions {
            excluded: vec![
                root.join("_quarantine"),
                root.join(".dj-organizer"),
                s.layout.playlists(),
            ],
            mounts: Mounts::read().context("reading the mounted drives")?,
            progress: &mut progress,
        };
        let Some(done) = self.cancellable(|| scan(&mut s.lib, &dirs, opt)) else {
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
        let mut all = rows(&conn)?;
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
        let total = all.len();
        let page: Vec<&Row> = all.iter().skip(a.offset).take(a.limit.min(500)).collect();
        Ok(json!({"total": total, "rows": page}))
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
        let _job = self.job("Saving", Stop::No)?;
        let s = self.session()?;
        let conn = s.lib.conn();
        let known: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM files WHERE id = ?1 AND state = 'present')",
            params![a.id],
            |r| r.get(0),
        )?;
        ensure!(known, "This track is not in the library any more.");
        // Both or neither.
        let tx = conn.unchecked_transaction()?;
        if moves_grid {
            analysis::edit_grid(&tx, a.id, grid)?;
        }
        if let Some(key) = key {
            analysis::set_key(&tx, a.id, key)?;
        }
        tx.commit()?;
        let row = rows(conn)?.into_iter().find(|r| r.id == a.id);
        Ok(json!(row))
    }

    pub(crate) fn analyze(&self, a: AnalyzeArgs, report: &mut Report) -> anyhow::Result<Value> {
        let _job = self.job("Analysing", Stop::Cancel)?;
        let s = self.session()?;
        let conn = s.lib.conn();
        let (mut files, _) = analysis::targets(conn, a.all || !a.ids.is_empty(), &[])?;
        if !a.ids.is_empty() {
            files.retain(|f| a.ids.contains(&f.0));
        }
        let range = Range::default();
        let threads = thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(2));
        let threads = threads.clamp(1, 12);
        let total = files.len();
        let (mut done, mut failed) = (0, Vec::new());
        // In small parts, because a part that has started runs to its end.
        for part in files.chunks(threads * 2) {
            if self.cancelled() {
                break;
            }
            analysis::analyze_many(part.to_vec(), range, threads, |_, id, path, result| {
                let name = show_path(path);
                match result {
                    Ok(both) => {
                        analysis::save(conn, id, &analysis::combine(&both))?;
                        done += 1;
                    }
                    Err(e) => failed.push(json!({"file": name, "why": lines(&e.to_string())})),
                }
                report(Progress {
                    step: "Analysing".into(),
                    done: done + failed.len(),
                    total,
                    message: name,
                });
                Ok::<(), AnalysisError>(())
            })?;
        }
        Ok(json!({
            "done": done,
            "total": total,
            "failed": failed,
            "cancelled": self.cancelled(),
        }))
    }
}
