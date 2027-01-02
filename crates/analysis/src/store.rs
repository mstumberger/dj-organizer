//! The rows in `analysis`: what gets stored, what needs a look, and manual fixes.

use std::path::PathBuf;

use dj_organizer_core::paths::{bytes_path as path_of, folder};
use dj_organizer_core::rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params,
};
use dj_organizer_core::{CamelotKey, ShownName, shown_name, structure::METHOD, wave::Column};

use crate::keys::KeySource;
use crate::{AnalysisError, Both, Expected, Loudness, Sound, WAVE_BYTES, cues};

/// Stored with every row; raise the last number when stored values change meaning.
pub const ENGINE: &str = "stratum-dsp 2.2 + beatgrid 0.1, dj-organizer 2";

/// Review thresholds, chosen on half of the rekordbox test tracks (plans/analysis-eval.md).
/// Neither engine's tempo confidence told right from wrong, so tempo and grid are only checked by
/// comparing the two.
const MAX_BEAT_DIFFERENCE_MS: f64 = 50.0;

/// Detected keys less sure than this need a look. Chosen on half A of the test tracks (plans/analysis-eval.md).
pub const REVIEW_BELOW: f64 = 0.4;

/// The values to store for one file.
#[derive(Debug, Clone, PartialEq)]
pub struct Analysis {
    pub bpm: Option<f64>,
    pub bpm_confidence: f64,
    pub key: Option<CamelotKey>,
    pub key_confidence: Option<f64>,
    pub first_beat_ms: Option<f64>,
    pub energy: f64,
    /// Parts start with "bpm:", "grid:" or "key:", joined by "; ".
    pub review_reason: Option<String>,
    pub wave: Vec<Column>,
    pub loudness: Loudness,
    pub sound: Sound,
}

/// The small waveforms, with the loudness (LUFS) and true peak (dBTP) of the file, in a table of
/// their own, and the tables of the cues: a library without them still reads.
pub fn prepare(conn: &Connection) -> dj_organizer_core::rusqlite::Result<()> {
    conn.execute_batch(cues::TABLES)?;
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS waveforms (
            file_id INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
            columns BLOB NOT NULL,
            lufs    REAL,
            peak_db REAL
        );",
    )
}

pub fn has_waveforms(conn: &Connection) -> dj_organizer_core::rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'waveforms')",
        [],
        |r| r.get(0),
    )
}

/// Picks the values to store and notes what needs a look.
pub fn combine(both: &Both, expected: Expected) -> Analysis {
    // Tempo and grid from beatgrid, checked against stratum-dsp.
    let (a, b) = (&both.beatgrid, &both.stratum);
    let mut reasons = Vec::new();
    if a.bpm <= 0.0 {
        reasons.push("bpm: no tempo found".to_string());
    } else if b.bpm <= 0.0 || (a.bpm / b.bpm - 1.0).abs() > 0.005 {
        reasons.push(format!(
            "bpm: engines disagree ({:.2} / {:.2})",
            a.bpm, b.bpm
        ));
    }
    reasons.extend(expected.note(a.bpm));
    match (a.first_beat_ms, b.first_beat_ms) {
        (None, _) => reasons.push("grid: no first beat found".to_string()),
        (Some(x), Some(y)) if a.bpm > 0.0 => {
            let beat = 60_000.0 / a.bpm;
            let apart = (x - y).rem_euclid(beat).min((y - x).rem_euclid(beat));
            if apart > MAX_BEAT_DIFFERENCE_MS {
                reasons.push(format!("grid: engines disagree by {apart:.0} ms"));
            }
        }
        _ => {}
    }
    let (key, key_confidence) = both.key.unzip();
    reasons.extend(key_note(both.key, both.tag_key));
    let grid = &both.beatgrid;
    Analysis {
        bpm: (grid.bpm > 0.0).then_some(grid.bpm),
        bpm_confidence: grid.bpm_confidence,
        key,
        key_confidence,
        first_beat_ms: grid.first_beat_ms,
        energy: both.energy,
        review_reason: (!reasons.is_empty()).then(|| reasons.join("; ")),
        wave: both.wave.clone(),
        loudness: both.loudness,
        sound: both.sound.clone(),
    }
}

/// The review note for an unsure key. A different key in the file's tag is mentioned, never used.
fn key_note(found: Option<(CamelotKey, f64)>, tag: Option<CamelotKey>) -> Option<String> {
    let mut note = match found {
        None => "key: none found".to_string(),
        Some((_, sure)) if sure < REVIEW_BELOW => format!("key: only {:.0}% sure", sure * 100.0),
        Some(_) => return None,
    };
    if let Some(tag) = tag.filter(|&t| found.is_none_or(|(key, _)| key != t)) {
        note.push_str(&format!(", the file tag says {tag}"));
    }
    Some(note)
}

/// Whether a stored key can be relied on: set by the user, or found by this engine with enough
/// confidence. Older engines measured confidence differently.
pub fn trusted(source: Option<KeySource>, confidence: Option<f64>, engine: &str) -> bool {
    match source {
        Some(KeySource::Manual) => true,
        Some(KeySource::Detected) => {
            engine == ENGINE && confidence.is_some_and(|c| c >= REVIEW_BELOW)
        }
        None => false,
    }
}

/// The reasons left after dropping those the user has settled by hand.
fn unsettled(reason: Option<&str>, grid_manual: bool, key_manual: bool) -> Option<String> {
    let left: Vec<&str> = reason?
        .split("; ")
        .filter(|part| {
            !(grid_manual && (part.starts_with("bpm:") || part.starts_with("grid:"))
                || key_manual && part.starts_with("key:"))
        })
        .collect();
    (!left.is_empty()).then(|| left.join("; "))
}

/// Stores a result. Values the user set by hand stay.
pub fn save(conn: &Connection, file_id: i64, a: &Analysis) -> Result<(), AnalysisError> {
    prepare(conn)?;
    // All of it or nothing, and no edit by hand in between.
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let (grid_manual, key_manual) = tx
        .query_row(
            "SELECT grid_manual, key_manual FROM analysis WHERE file_id = ?1",
            [file_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .unwrap_or((false, false));
    tx.execute(
        "INSERT OR REPLACE INTO waveforms(file_id, columns, lufs, peak_db) VALUES (?1, ?2, ?3, ?4)",
        params![
            file_id,
            a.wave.as_flattened(),
            a.loudness.lufs,
            a.loudness.peak_db
        ],
    )?;
    tx.execute(
        "INSERT INTO analysis(file_id, bpm, bpm_confidence, key, key_confidence, key_source, first_beat_ms, energy, engine, review_reason)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(file_id) DO UPDATE SET
             bpm = IIF(grid_manual, bpm, excluded.bpm),
             bpm_confidence = IIF(grid_manual, bpm_confidence, excluded.bpm_confidence),
             first_beat_ms = IIF(grid_manual, first_beat_ms, excluded.first_beat_ms),
             key = IIF(key_manual, key, excluded.key),
             key_confidence = IIF(key_manual, NULL, excluded.key_confidence),
             key_source = IIF(key_manual, 'manual', excluded.key_source),
             energy = excluded.energy, engine = excluded.engine, review_reason = excluded.review_reason",
        params![
            file_id,
            a.bpm,
            a.bpm_confidence,
            a.key.map(|k| k.to_string()),
            a.key_confidence,
            a.key.map(|_| KeySource::Detected.as_str()),
            a.first_beat_ms,
            a.energy,
            ENGINE,
            unsettled(a.review_reason.as_deref(), grid_manual, key_manual),
        ],
    )?;
    // The parts go with the grid that is stored now, which may be the user's.
    let (bpm, first) = grid(&tx, file_id)?.unwrap_or_default();
    let parts = a.sound.structure(bpm, first);
    cues::store_structure(&tx, file_id, &parts)?;
    let mut mine = cues::load(&tx, file_id)?;
    mine.refresh(&parts.points);
    cues::store(&tx, file_id, &mine)?;
    tx.commit()?;
    Ok(())
}

/// Gives a file the whole result of another one with exactly the same audio, corrections by hand
/// included. False when the user has already corrected something on it: then nothing changes.
pub fn copy(conn: &Connection, from: i64, to: i64) -> Result<bool, AnalysisError> {
    prepare(conn)?;
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    let by_hand: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM analysis WHERE file_id = ?1 AND (grid_manual OR key_manual))
             OR EXISTS(SELECT 1 FROM cues WHERE file_id = ?1 AND manual)",
        [to],
        |r| r.get(0),
    )?;
    if by_hand {
        return Ok(false);
    }
    for (table, columns) in [
        ("waveforms", "columns, lufs, peak_db"),
        ("structures", "method, sections, points, phrase_ms, note"),
        (
            "analysis",
            "bpm, bpm_confidence, key, key_confidence, key_source, first_beat_ms, energy, engine,
             review_reason, grid_manual, key_manual",
        ),
    ] {
        let copied = tx.execute(
            &format!(
                "INSERT OR REPLACE INTO {table}(file_id, {columns})
                 SELECT ?2, {columns} FROM {table} WHERE file_id = ?1"
            ),
            params![from, to],
        )?;
        if copied == 0 {
            return Ok(false);
        }
    }
    if let Some(parts) = cues::load_structure(&tx, to)? {
        let mut mine = cues::load(&tx, to)?;
        mine.refresh(&parts.points);
        cues::store(&tx, to, &mine)?;
    }
    tx.commit()?;
    Ok(true)
}

/// The stored grid, in seconds.
fn grid(
    conn: &Connection,
    file_id: i64,
) -> dj_organizer_core::rusqlite::Result<Option<cues::Grid>> {
    let sql = "SELECT bpm, first_beat_ms FROM analysis WHERE file_id = ?1";
    let row = conn.query_row(sql, [file_id], |r| {
        let (bpm, first) = (r.get::<_, Option<f64>>(0)?, r.get::<_, Option<f64>>(1)?);
        Ok(bpm.zip(first.map(|ms| ms / 1000.0)))
    });
    Ok(row.optional()?.flatten())
}

/// Library ids with their paths.
pub type Files = Vec<(i64, PathBuf)>;

/// Files to analyse. `paths` (files or folders) restrict the choice; without `all`, files that
/// already have a result from this engine, a waveform and their parts are left out. Also returns the paths that
/// match nothing. Reads only.
pub fn targets(
    conn: &Connection,
    all: bool,
    paths: &[PathBuf],
) -> Result<(Files, Vec<PathBuf>), AnalysisError> {
    let drawn = if has_waveforms(conn)? {
        format!(
            "EXISTS(SELECT 1 FROM waveforms w WHERE w.file_id = f.id AND length(w.columns) = {WAVE_BYTES})"
        )
    } else {
        "0".to_owned()
    };
    let parts = if cues::has_cues(conn)? {
        format!(
            "EXISTS(SELECT 1 FROM structures s WHERE s.file_id = f.id AND s.method = '{METHOD}')"
        )
    } else {
        "0".to_owned()
    };
    let mut stmt = conn.prepare(&format!(
        "SELECT f.id, f.path, a.engine, {drawn} AND {parts} FROM files f LEFT JOIN analysis a ON a.file_id = f.id
         WHERE f.state = 'present' AND f.skip_reason IS NULL ORDER BY f.path",
    ))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                path_of(r.get(1)?),
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    let unmatched = paths
        .iter()
        .filter(|p| !rows.iter().any(|(_, path, ..)| path.starts_with(p)))
        .cloned()
        .collect();
    let chosen = rows
        .into_iter()
        .filter(|(_, path, engine, drawn)| {
            (paths.is_empty() || paths.iter().any(|p| path.starts_with(p)))
                && (all || engine.as_deref() != Some(ENGINE) || !drawn)
        })
        .map(|(id, path, ..)| (id, path))
        .collect();
    Ok((chosen, unmatched))
}

/// A library file with its analysis.
#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub id: i64,
    pub path: PathBuf,
    pub artist: String,
    pub title: String,
    pub duration_s: Option<f64>,
    pub bpm: Option<f64>,
    pub key: Option<CamelotKey>,
    pub key_source: Option<KeySource>,
    key_trusted: bool,
    pub first_beat_ms: Option<f64>,
    /// Its power, see [`power`]; comparable only among tracks.
    pub energy: Option<f64>,
    pub review_reason: Option<String>,
}

impl Track {
    /// See [`trusted`].
    pub fn trusted_key(&self) -> bool {
        self.key_trusted
    }

    /// What it is called on screen; from the file name when the file has no title.
    pub fn shown(&self) -> ShownName {
        shown_name(&self.path, &self.artist, &self.title)
    }

    /// [`Self::shown`] in one line, safe to print.
    pub fn name(&self) -> String {
        crate::clean(&self.shown().to_string())
    }

    /// Who made it: the artist in the file, or else the one its name gives.
    pub fn known_artist(&self) -> String {
        if self.artist.trim().is_empty() {
            return self.shown().artist;
        }
        self.artist.clone()
    }
}

const SELECT: &str = "SELECT f.id, f.path, f.artist, f.title, f.duration_ms, a.bpm, a.key, a.first_beat_ms, a.energy, a.review_reason, a.key_source, a.key_confidence, coalesce(a.engine, '')";

/// How hard a track hits, 0 to 1: its tempo, how far kick and bass drop out and slam back in, and how
/// much they weigh. All against the track's own peaks, so neither the volume nor a squashed master
/// counts, as they do in the stored energy. That one stands in where there is no waveform.
fn power(energy: f64, columns: Option<Vec<u8>>, bpm: Option<f64>) -> f64 {
    let columns = columns.unwrap_or_default();
    let (columns, _) = columns.as_chunks::<4>();
    if columns.len() < 2 {
        return energy;
    }
    let band = |b: usize| columns.iter().map(move |c| f64::from(c[b]));
    let part = |b: usize, share: f64| {
        let mut all: Vec<f64> = band(b).collect();
        all.sort_by(f64::total_cmp);
        all[(all.len() as f64 * share) as usize]
    };
    let count = columns.len() as f64;
    let top = part(0, 0.9).max(1.0);
    let slam = band(1)
        .zip(band(1).skip(1))
        .map(|(a, b)| (b - a).abs())
        .sum::<f64>()
        / count
        / top;
    let weight = band(1).sum::<f64>() / band(3).sum::<f64>().max(count);
    let unit = |v: f64, lo: f64, hi: f64| ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    0.4 * unit(bpm.unwrap_or(135.0), 100.0, 165.0)
        + 0.3 * unit(slam, 0.03, 0.10)
        + 0.15 * unit(weight, 0.8, 1.5)
        + 0.15 * unit(part(1, 0.5) / top, 0.6, 1.0)
}

fn query(
    conn: &Connection,
    tail: &str,
    args: impl dj_organizer_core::rusqlite::Params,
) -> Result<Vec<Track>, AnalysisError> {
    let (loud, join) = if has_waveforms(conn)? {
        ("w.columns", "LEFT JOIN waveforms w ON w.file_id = f.id")
    } else {
        ("NULL", "")
    };
    let mut stmt = conn.prepare(&format!(
        "{SELECT}, {loud} FROM files f LEFT JOIN analysis a ON a.file_id = f.id {join} {tail}"
    ))?;
    let rows = stmt.query_map(args, |r| {
        let source = r
            .get::<_, Option<String>>(10)?
            .and_then(|s| KeySource::parse(&s));
        Ok(Track {
            id: r.get(0)?,
            path: path_of(r.get(1)?),
            artist: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
            title: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
            duration_s: r.get::<_, Option<i64>>(4)?.map(|ms| ms as f64 / 1000.0),
            bpm: r.get(5)?,
            key: r.get::<_, Option<String>>(6)?.and_then(|k| k.parse().ok()),
            first_beat_ms: r.get(7)?,
            energy: r
                .get::<_, Option<f64>>(8)?
                .map(|e| {
                    Ok::<_, dj_organizer_core::rusqlite::Error>(power(e, r.get(13)?, r.get(5)?))
                })
                .transpose()?,
            review_reason: r.get(9)?,
            key_source: source,
            key_trusted: trusted(source, r.get(11)?, &r.get::<_, String>(12)?),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Present files, optionally only those of one playlist.
pub fn load_tracks(conn: &Connection, playlist: Option<&str>) -> Result<Vec<Track>, AnalysisError> {
    let Some(name) = playlist else {
        return query(
            conn,
            "WHERE f.state = 'present' AND f.skip_reason IS NULL ORDER BY f.id",
            [],
        );
    };
    let id: i64 = conn
        .query_row("SELECT id FROM playlists WHERE name = ?1", [name], |r| {
            r.get(0)
        })
        .optional()?
        .ok_or_else(|| AnalysisError::Input(format!("no playlist named {}", crate::clean(name))))?;
    query(
        conn,
        "WHERE f.state = 'present' AND f.id IN (SELECT file_id FROM playlist_items WHERE playlist_id = ?1) ORDER BY f.id",
        [id],
    )
}

pub fn review_list(conn: &Connection) -> Result<Vec<Track>, AnalysisError> {
    query(
        conn,
        "WHERE f.state = 'present' AND a.review_reason IS NOT NULL ORDER BY f.path",
        [],
    )
}

/// A track given as its id, its path, or a piece of its path or name that only one track has.
pub fn resolve(conn: &Connection, spec: &str) -> Result<Track, AnalysisError> {
    let tracks = query(conn, "WHERE f.state = 'present' ORDER BY f.path", [])?;
    if let Ok(id) = spec.parse::<i64>()
        && let Some(t) = tracks.iter().find(|t| t.id == id)
    {
        return Ok(t.clone());
    }
    let exact = folder(spec.into());
    if let Some(t) = tracks
        .iter()
        .find(|t| t.path.as_os_str() == exact.as_os_str())
    {
        return Ok(t.clone());
    }
    let needle = spec.to_lowercase();
    let found: Vec<&Track> = tracks
        .iter()
        .filter(|t| {
            !needle.is_empty()
                && (t.path.to_string_lossy().to_lowercase().contains(&needle)
                    || t.name().to_lowercase().contains(&needle))
        })
        .collect();
    match found[..] {
        [t] => Ok(t.clone()),
        [] => Err(AnalysisError::Input(format!(
            "no track matches {}",
            crate::clean(spec)
        ))),
        _ => {
            let list: Vec<String> = found
                .iter()
                .take(10)
                .map(|t| format!("  {} {}", t.id, t.name()))
                .collect();
            Err(AnalysisError::Input(format!(
                "{} tracks match {}, use an id:\n{}",
                found.len(),
                crate::clean(spec),
                list.join("\n")
            )))
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GridEdit {
    pub bpm: Option<f64>,
    pub first_beat_ms: Option<f64>,
    pub half: bool,
    pub double: bool,
    pub nudge_ms: Option<f64>,
}

/// Applies a manual grid fix and marks the grid as set by the user.
pub fn edit_grid(
    conn: &Connection,
    file_id: i64,
    edit: GridEdit,
) -> Result<(f64, f64), AnalysisError> {
    let bad = |m: &str| Err(AnalysisError::Input(m.to_string()));
    let changes = edit.bpm.is_some()
        || edit.first_beat_ms.is_some()
        || edit.nudge_ms.is_some()
        || edit.half
        || edit.double;
    if !changes || (edit.half && edit.double) {
        return bad("give --bpm, --first-beat, --nudge, --half or --double");
    }
    ensure_row(conn, file_id)?;
    let (bpm, first, reason, key_manual) = conn.query_row(
        "SELECT bpm, first_beat_ms, review_reason, key_manual FROM analysis WHERE file_id = ?1",
        [file_id],
        |r| {
            Ok((
                r.get::<_, Option<f64>>(0)?,
                r.get::<_, Option<f64>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
            ))
        },
    )?;
    let Some(mut bpm) = edit.bpm.or(bpm) else {
        return bad("the track has no BPM yet, give --bpm");
    };
    if edit.half {
        bpm /= 2.0;
    }
    if edit.double {
        bpm *= 2.0;
    }
    if !(20.0..=400.0).contains(&bpm) {
        return bad("the BPM must be between 20 and 400");
    }
    let mut first = edit.first_beat_ms.or(first).unwrap_or(0.0) + edit.nudge_ms.unwrap_or(0.0);
    if !first.is_finite() {
        return bad("the first beat must be a number");
    }
    if first < 0.0 {
        // Keep it beat 1: move on by whole bars.
        first = first.rem_euclid(240_000.0 / bpm);
    }
    let old = grid(conn, file_id)?;
    // Several edits may already be one transaction.
    let single = conn.is_autocommit();
    let tx = single.then(|| conn.unchecked_transaction()).transpose()?;
    conn.execute(
        "UPDATE analysis SET bpm = ?2, first_beat_ms = ?3, grid_manual = 1, review_reason = ?4 WHERE file_id = ?1",
        params![file_id, bpm, first, unsettled(reason.as_deref(), true, key_manual)],
    )?;
    cues::grid_moved(conn, file_id, old, (bpm, first / 1000.0))?;
    if let Some(tx) = tx {
        tx.commit()?;
    }
    Ok((bpm, first))
}

pub fn set_key(conn: &Connection, file_id: i64, key: CamelotKey) -> Result<(), AnalysisError> {
    ensure_row(conn, file_id)?;
    let (reason, grid_manual) = conn.query_row(
        "SELECT review_reason, grid_manual FROM analysis WHERE file_id = ?1",
        [file_id],
        |r| Ok((r.get::<_, Option<String>>(0)?, r.get::<_, bool>(1)?)),
    )?;
    conn.execute(
        "UPDATE analysis SET key = ?2, key_manual = 1, key_source = 'manual', key_confidence = NULL, review_reason = ?3 WHERE file_id = ?1",
        params![
            file_id,
            key.to_string(),
            unsettled(reason.as_deref(), grid_manual, true)
        ],
    )?;
    Ok(())
}

/// A row for a file that was never analysed; its empty engine makes `analyze` still pick it up.
fn ensure_row(conn: &Connection, file_id: i64) -> Result<(), AnalysisError> {
    conn.execute(
        "INSERT OR IGNORE INTO analysis(file_id, engine) VALUES (?1, '')",
        [file_id],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use dj_organizer_core::Library;

    use super::*;
    use crate::{Estimate, arrange};

    fn library() -> Library {
        let lib = Library::open_in_memory().unwrap();
        for (id, path) in [
            (1, "/m/a/one.mp3"),
            (2, "/m/a/two.mp3"),
            (3, "/m/b/three.mp3"),
        ] {
            lib.conn()
                .execute(
                    "INSERT INTO files(id, path, size, mtime_ns) VALUES (?1, ?2, 1, 1)",
                    params![id, path.as_bytes()],
                )
                .unwrap();
        }
        lib
    }

    #[test]
    fn a_track_without_a_waveform_counts_as_new() {
        let lib = library();
        let new = || targets(lib.conn(), false, &[]).unwrap().0;
        let all = new().len();
        let id = new()[0].0;
        assert!(!has_waveforms(lib.conn()).unwrap());
        save(lib.conn(), id, &result(140.0, "8A")).unwrap();
        assert_eq!(new().len(), all - 1);
        let stored: (Option<f64>, Option<f64>) = lib
            .conn()
            .query_row("SELECT lufs, peak_db FROM waveforms", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(stored, (Some(-9.5), None));
        // A blob of another format is no waveform.
        lib.conn()
            .execute("UPDATE waveforms SET columns = x'0102'", [])
            .unwrap();
        assert_eq!(new().len(), all);
        // Analysed by a version that stored none.
        lib.conn().execute("DELETE FROM waveforms", []).unwrap();
        assert_eq!(new().len(), all);
        lib.conn().execute("DROP TABLE waveforms", []).unwrap();
        assert_eq!(new().len(), all);
        // Without its parts, or with the ones another method found.
        for sql in [
            "UPDATE structures SET method = 'parts 0'",
            "DELETE FROM structures",
            "DROP TABLE structures",
        ] {
            save(lib.conn(), id, &result(140.0, "8A")).unwrap();
            assert_eq!(new().len(), all - 1);
            lib.conn().execute(sql, []).unwrap();
            assert_eq!(new().len(), all, "{sql}");
        }
    }

    #[test]
    fn parts_and_cues_are_stored_with_the_grid_that_counts() {
        let lib = library();
        let c = lib.conn();
        let sound = arrange::track("16p 64kbh 16p", 150.0, 0.5, 0.9, 11_025);
        let mut a = result(150.0, "8A");
        a.sound = Sound {
            blocks: dj_organizer_core::wave::of_mono(sound.into_iter(), 11_025),
            step: 55.0 / 11_025.0,
            start: 0.026,
        };
        a.first_beat_ms = Some(526.0);
        save(c, 1, &a).unwrap();
        let at = |slot| cues::load(c, 1).unwrap().get(slot).map(|c| c.at);
        let is = |slot, want: f64| (at(slot).unwrap() - want).abs() < 1e-6;
        assert!(is(0, 0.526 + 25.6) && is(2, 0.526 + 128.0));
        // Set by hand two beats later: the next analysis keeps that grid.
        let first_beat_ms = Some(1326.0);
        let edit = GridEdit {
            first_beat_ms,
            ..GridEdit::default()
        };
        edit_grid(c, 1, edit).unwrap();
        save(c, 1, &a).unwrap();
        let parts = cues::load_structure(c, 1).unwrap().unwrap();
        assert!(
            parts
                .phrase
                .is_some_and(|p| ((p - 1.326) / 1.6 - ((p - 1.326) / 1.6).round()).abs() < 1e-6)
        );
        assert!(at(0).is_some() && at(2).is_some());
        // A track without a grid has no parts, and is done.
        a.bpm = None;
        save(c, 2, &a).unwrap();
        assert_eq!(cues::load(c, 2).unwrap(), cues::Cues::default());
        assert!(cues::load_structure(c, 2).unwrap().unwrap().note.is_some());
    }

    #[test]
    fn a_tempo_outside_the_expected_range_is_noted_and_kept() {
        let found = Estimate {
            bpm: 128.0,
            first_beat_ms: Some(0.0),
            ..Estimate::default()
        };
        let both = Both {
            stratum: found.clone(),
            beatgrid: found,
            key: Some(("8A".parse().unwrap(), 0.9)),
            energy: 0.5,
            tag_key: None,
            wave: vec![[1, 2, 3, 4]],
            loudness: Loudness {
                lufs: Some(-9.0),
                peak_db: Some(0.5),
            },
            sound: Sound::default(),
        };
        let a = combine(&both, Expected::new(145.0, 165.0).unwrap());
        assert_eq!(a.bpm, Some(128.0));
        assert_eq!(
            a.review_reason.as_deref(),
            Some("bpm: 128.0 is outside the expected 145-165")
        );
        assert_eq!(a.wave, [[1, 2, 3, 4]]);
        assert_eq!(a.loudness, both.loudness);
        assert_eq!(combine(&both, Expected::default()).review_reason, None);
    }

    fn result(bpm: f64, key: &str) -> Analysis {
        Analysis {
            bpm: Some(bpm),
            bpm_confidence: 0.9,
            key: key.parse().ok(),
            key_confidence: Some(0.9),
            first_beat_ms: Some(10.0),
            energy: 0.5,
            review_reason: Some("bpm: x; key: y".into()),
            wave: vec![[200, 100, 50, 25]; crate::WAVE_COLUMNS],
            loudness: Loudness {
                lufs: Some(-9.5),
                peak_db: None,
            },
            sound: Sound::default(),
        }
    }

    #[test]
    fn manual_values_survive_reanalysis() {
        let lib = library();
        let c = lib.conn();
        save(c, 1, &result(140.0, "8A")).unwrap();
        let edit = GridEdit {
            double: true,
            nudge_ms: Some(-30.0),
            ..GridEdit::default()
        };
        let (bpm, first) = edit_grid(c, 1, edit).unwrap();
        assert_eq!(bpm, 280.0);
        assert!((first - (240_000.0 / 280.0 - 20.0)).abs() < 1e-6, "{first}");
        assert_eq!(
            resolve(c, "1").unwrap().review_reason.as_deref(),
            Some("key: y")
        );
        set_key(c, 1, "3B".parse().unwrap()).unwrap();
        save(c, 1, &result(141.0, "9A")).unwrap();
        let t = resolve(c, "1").unwrap();
        assert_eq!(t.bpm, Some(280.0));
        assert_eq!(t.key, "3B".parse().ok());
        assert_eq!(t.first_beat_ms, Some(first));
        assert_eq!(t.review_reason, None);
        assert!(review_list(c).unwrap().is_empty());

        save(c, 2, &result(140.0, "8A")).unwrap();
        save(c, 2, &result(141.0, "9A")).unwrap();
        assert_eq!(resolve(c, "two").unwrap().bpm, Some(141.0));
    }

    #[test]
    fn targets_skip_done_files_unless_asked() {
        let lib = library();
        let c = lib.conn();
        save(c, 1, &result(140.0, "8A")).unwrap();
        set_key(c, 2, "8A".parse().unwrap()).unwrap();
        let ids = |all, paths: &[PathBuf]| -> Vec<i64> {
            targets(c, all, paths)
                .unwrap()
                .0
                .iter()
                .map(|t| t.0)
                .collect()
        };
        assert_eq!(ids(false, &[]), [2, 3]);
        assert_eq!(ids(true, &[]), [1, 2, 3]);
        assert_eq!(ids(true, &["/m/a".into()]), [1, 2]);
        let (_, unmatched) = targets(c, true, &["/m/c".into()]).unwrap();
        assert_eq!(unmatched, [PathBuf::from("/m/c")]);
    }

    #[test]
    fn resolving_and_bad_edits() {
        let lib = library();
        let c = lib.conn();
        assert_eq!(resolve(c, "/m/b/three.mp3").unwrap().id, 3);
        assert!(resolve(c, "mp3").is_err());
        assert!(resolve(c, "nothing").is_err());
        assert!(resolve(c, "").is_err());
        assert!(edit_grid(c, 1, GridEdit::default()).is_err());
        let half = GridEdit {
            half: true,
            ..GridEdit::default()
        };
        assert!(edit_grid(c, 1, half).is_err(), "no BPM to halve");
        let nan = GridEdit {
            bpm: Some(f64::NAN),
            ..GridEdit::default()
        };
        assert!(edit_grid(c, 1, nan).is_err());
    }

    /// What earlier versions stored: keys from tags and rekordbox, and another meaning of confidence.
    #[test]
    fn a_track_without_a_title_is_named_after_its_file() {
        let lib = library();
        lib.conn()
            .execute(
                "INSERT INTO files(id, path, size, mtime_ns) VALUES (77, ?1, 1, 1)",
                [b"/x/01 - DYEN - Break\x1bdown [www.slider.kz].mp3".as_slice()],
            )
            .unwrap();
        let t = resolve(lib.conn(), "77").unwrap();
        assert_eq!(t.name(), "DYEN - Break?down");
        assert_eq!((t.artist.as_str(), t.title.as_str()), ("", ""));
    }

    #[test]
    fn older_rows_are_analysed_again_and_give_way_to_our_key() {
        let lib = library();
        let c = lib.conn();
        for (id, source, manual) in [
            (1, "rekordbox", false),
            (2, "tag", false),
            (3, "manual", true),
        ] {
            c.execute(
                "INSERT INTO analysis(file_id, bpm, key, key_confidence, key_source, key_manual, engine)
                 VALUES (?1, 140, '2B', 0.99, ?2, ?3, 'stratum-dsp 2.2 + beatgrid 0.1, dj-organizer 1')",
                params![id, source, manual],
            )
            .unwrap();
        }
        assert_eq!(targets(c, false, &[]).unwrap().0.len(), 3);
        let of = |id: &str| {
            let t = resolve(c, id).unwrap();
            (t.key.unwrap().to_string(), t.key_source, t.trusted_key())
        };
        assert_eq!(of("1"), ("2B".into(), None, false));
        assert_eq!(of("3"), ("2B".into(), Some(KeySource::Manual), true));
        for id in [1, 2, 3] {
            save(c, id, &result(140.0, "8A")).unwrap();
        }
        assert_eq!(of("1"), ("8A".into(), Some(KeySource::Detected), true));
        assert_eq!(of("2"), ("8A".into(), Some(KeySource::Detected), true));
        assert_eq!(of("3"), ("2B".into(), Some(KeySource::Manual), true));
        assert!(targets(c, false, &[]).unwrap().0.is_empty());
    }

    #[test]
    fn trust_follows_our_confidence() {
        use KeySource::*;
        assert!(trusted(Some(Manual), None, ""));
        assert!(trusted(Some(Detected), Some(REVIEW_BELOW), ENGINE));
        assert!(!trusted(Some(Detected), Some(REVIEW_BELOW - 0.01), ENGINE));
        assert!(!trusted(Some(Detected), None, ENGINE));
        assert!(!trusted(Some(Detected), Some(1.0), "older"));
        assert!(!trusted(None, Some(1.0), ENGINE));
    }

    #[test]
    fn disagreement_and_missing_values_ask_for_review() {
        let e = |bpm, key: &str| Estimate {
            bpm,
            bpm_confidence: 1.0,
            key: key.parse().ok(),
            key_confidence: 1.0,
            first_beat_ms: Some(1.0),
        };
        let both = |a: Estimate, b: Estimate| Both {
            beatgrid: a,
            stratum: b,
            key: Some(("9A".parse().unwrap(), 0.8)),
            energy: 0.5,
            tag_key: "4A".parse().ok(),
            wave: Vec::new(),
            loudness: Loudness::default(),
            sound: Sound::default(),
        };
        // Neither the tag nor the other engines have a say in the key.
        let sure = combine(&both(e(140.0, "8A"), e(140.0, "2B")), Expected::default());
        assert_eq!(sure.review_reason, None);
        assert_eq!(
            (sure.key, sure.key_confidence),
            ("9A".parse().ok(), Some(0.8))
        );
        let mut unsure = both(e(140.0, "8A"), e(140.0, "9A"));
        unsure.key = Some(("9A".parse().unwrap(), 0.23));
        let found = combine(&unsure, Expected::default());
        assert_eq!(found.key, "9A".parse().ok());
        assert_eq!(
            found.review_reason.as_deref(),
            Some("key: only 23% sure, the file tag says 4A")
        );
        unsure.tag_key = found.key;
        assert_eq!(
            combine(&unsure, Expected::default())
                .review_reason
                .as_deref(),
            Some("key: only 23% sure")
        );
        let mut shifted = e(140.0, "8A");
        shifted.first_beat_ms = Some(1.0 + 200.0);
        let r = combine(&both(e(140.0, "8A"), shifted), Expected::default())
            .review_reason
            .unwrap();
        assert!(r.starts_with("grid:"), "{r}");
        let r = combine(&both(e(140.0, "8A"), e(93.3, "8A")), Expected::default())
            .review_reason
            .unwrap();
        assert!(r.starts_with("bpm: engines"), "{r}");
        let mut silent = both(Estimate::default(), Estimate::default());
        (silent.key, silent.tag_key) = (None, None);
        let none = combine(&silent, Expected::default());
        assert_eq!((none.bpm, none.key), (None, None));
        let r = none.review_reason.unwrap();
        assert!(r.contains("grid:") && r.contains("key: none"), "{r}");
    }
}
