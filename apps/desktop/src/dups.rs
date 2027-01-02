//! Copies: show them, plan, apply, take back, delete.

use std::path::Path;

use anyhow::{Context, ensure};
use dj_organizer_dedupe::{
    RunReport, Session,
    groups::{self, Group},
    plan::{PlanOptions, Target, plan},
    runs,
    store::Track,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, Report, Stop, counter, lines, show_path};

/// More rows than this help nobody.
const SHOWN: usize = 300;

#[derive(Deserialize)]
pub(crate) struct DuplicatesArgs {
    /// Also compare how the tracks sound.
    #[serde(default)]
    listen: bool,
}

#[derive(Deserialize)]
pub(crate) struct PlanArgs {
    /// Ids of the level 3 groups the user agreed with.
    #[serde(default)]
    confirmed: Vec<String>,
    /// Only files below these folders; empty for all.
    #[serde(default)]
    folders: Vec<String>,
}

#[derive(Deserialize)]
pub(crate) struct ApplyArgs {
    token: u64,
    #[serde(default)]
    without_playlists: bool,
}

#[derive(Deserialize)]
pub(crate) struct UndoArgs {
    run: i64,
    #[serde(default)]
    changed: bool,
}

#[derive(Deserialize)]
pub(crate) struct PurgeArgs {
    run: i64,
    typed: String,
}

fn tags(t: &Track) -> usize {
    [&t.artist, &t.title, &t.album, &t.genre]
        .into_iter()
        .flatten()
        .count()
}

/// The first rule of the crate's ordering in which the kept file beats the next one.
fn why_kept(g: &Group, tracks: &Path) -> &'static str {
    let keep = &g.keeper;
    if let Some((other, _)) = g.copies.iter().find(|c| c.1 == 3) {
        return if keep.lossless && !other.lossless {
            "it is lossless"
        } else if !keep.lossless && keep.bitrate_kbps > other.bitrate_kbps {
            "it has the higher bitrate"
        } else if tags(keep) > tags(other) {
            "it has more tags"
        } else {
            "both sound equally good, it is first by name"
        };
    }
    let Some((other, _)) = g.copies.first() else {
        return "";
    };
    let named = |t: &Track| t.artist.is_some() && t.title.is_some();
    if keep.manual && !other.manual {
        "you corrected its grid or key"
    } else if named(keep) && !named(other) {
        "it has artist and title"
    } else if tags(keep) > tags(other) {
        "it has more tags"
    } else if keep.path.starts_with(tracks) && !other.path.starts_with(tracks) {
        "it is already in Tracks"
    } else if keep.size > other.size {
        "it is the larger file"
    } else {
        "the files are equal, it is first by name"
    }
}

fn file(t: &Track, keep: bool, level: u8) -> Value {
    json!({
        "keep": keep,
        "level": level,
        "path": show_path(&t.path),
        "artist": lines(t.artist.as_deref().unwrap_or("")),
        "title": lines(t.title.as_deref().unwrap_or("")),
        "seconds": t.duration_ms.map(|ms| ms / 1000),
        "codec": t.codec,
        "kbps": t.bitrate_kbps,
        "bytes": t.size,
    })
}

fn group(g: &Group, tracks: &Path) -> Value {
    let mut files = vec![file(&g.keeper, true, 0)];
    files.extend(g.copies.iter().map(|(t, level)| file(t, false, *level)));
    let bytes: i64 = g.copies.iter().map(|c| c.0.size).sum();
    json!({
        "id": g.id,
        "level": g.level(),
        "why": why_kept(g, tracks),
        "bytes": bytes,
        "files": files,
    })
}

fn run_result(r: &RunReport) -> Value {
    let skipped: Vec<Value> = r
        .skipped
        .iter()
        .take(SHOWN)
        .map(|(p, why)| json!({"file": show_path(p), "why": lines(why)}))
        .collect();
    json!({
        "run": r.run,
        "moved": r.moved,
        "skipped": skipped,
        "skipped_total": r.skipped.len(),
        "problems": r.problems.iter().take(SHOWN).map(|p| lines(p)).collect::<Vec<_>>(),
    })
}

impl App {
    /// Reads the files that could be copies. `None` when cancelled.
    fn compare(
        &self,
        s: &mut Session,
        listen: bool,
        report: &mut Report,
    ) -> anyhow::Result<Option<Vec<Value>>> {
        let tracks = s.layout.tracks();
        let mut failed = Vec::new();
        let steps: &[(&str, bool)] = &[("Comparing contents", false), ("Listening", true)];
        for (step, sound) in steps {
            if *sound && !listen {
                continue;
            }
            let mut count = counter(report, step);
            let mut progress = |done, total| {
                count(done, total);
                self.stop_if_cancelled();
            };
            let done = self.cancellable(|| {
                if *sound {
                    groups::fingerprint_units(&mut s.lib, &tracks, &mut progress)
                } else {
                    groups::hash_candidates(&mut s.lib, &tracks, &mut progress)
                }
            });
            let Some(done) = done else { return Ok(None) };
            failed.extend(
                done?
                    .failed
                    .iter()
                    .map(|(p, why)| json!({"file": show_path(p), "why": lines(why)})),
            );
        }
        Ok(Some(failed))
    }

    pub(crate) fn duplicates(
        &self,
        a: DuplicatesArgs,
        report: &mut Report,
    ) -> anyhow::Result<Value> {
        let _job = self.job("Looking for copies", Stop::Cancel)?;
        let mut s = self.session()?;
        self.memory().plan = None;
        let Some(failed) = self.compare(&mut s, a.listen, report)? else {
            return Ok(json!({"cancelled": true}));
        };
        let tracks = s.layout.tracks();
        let f = groups::find(&s.lib, &tracks)?;
        let names: Vec<Vec<String>> = f
            .names
            .iter()
            .take(SHOWN)
            .map(|g| g.iter().map(|t| show_path(&t.path)).collect())
            .collect();
        Ok(json!({
            "cancelled": false,
            "exact": f.exact.iter().map(|g| group(g, &tracks)).collect::<Vec<_>>(),
            "similar": f.similar.iter().map(|g| group(g, &tracks)).collect::<Vec<_>>(),
            "names": names,
            "names_total": f.names.len(),
            "exact_bytes": f.exact_bytes(),
            "links": f.links.len(),
            "stale": f.stale.len(),
            "failed": failed,
        }))
    }

    /// What applying would do. Changes no music file.
    pub(crate) fn plan(&self, a: PlanArgs, report: &mut Report) -> anyhow::Result<Value> {
        let _job = self.job("Making the summary", Stop::Cancel)?;
        let mut s = self.session()?;
        self.memory().plan = None;
        let from = a
            .folders
            .iter()
            .map(|d| {
                dj_organizer_core::paths::typed(d)
                    .canonicalize()
                    .context(d.clone())
            })
            .collect::<Result<_, _>>()?;
        if self.compare(&mut s, false, report)?.is_none() {
            return Ok(json!({"cancelled": true}));
        }
        let opt = PlanOptions {
            from,
            confirmed: a.confirmed.into_iter().collect(),
        };
        let p = plan(&s.lib, &s.layout, &opt)?;
        let (mut copies, mut copy_bytes) = (0, 0);
        let mut moves = Vec::new();
        for m in &p.moves {
            let to = match &m.target {
                Target::Track(to) => {
                    Some(show_path(to.strip_prefix(s.layout.root()).unwrap_or(to)))
                }
                Target::Quarantine { .. } => {
                    copies += 1;
                    copy_bytes += m.track.size;
                    None
                }
            };
            if moves.len() < SHOWN {
                moves.push(json!({"from": show_path(&m.track.path), "to": to}));
            }
        }
        let summary = json!({
            "cancelled": false,
            "into_tracks": p.moves.len() - copies,
            "copies": copies,
            "copy_bytes": copy_bytes,
            "not_imported": p.not_imported.iter().map(|d| show_path(d)).collect::<Vec<_>>(),
            "loose_files": p.loose.values().sum::<usize>(),
            "loose_folders": p.loose.len(),
            "stale": p.stale.len(),
            "moves": moves,
            "total": p.moves.len(),
        });
        let mut memory = self.memory();
        let token = memory.next();
        memory.plan = Some((token, p));
        let mut summary = summary;
        summary["token"] = json!(token);
        Ok(summary)
    }

    pub(crate) fn apply(&self, a: ApplyArgs, report: &mut Report) -> anyhow::Result<Value> {
        let _job = self.job("Moving files", Stop::No)?;
        let _quiet = self.quiet();
        let mut s = self.session()?;
        let p = {
            let mut memory = self.memory();
            let shown = memory.plan.as_ref().filter(|p| p.0 == a.token);
            let shown = shown.context("Make the summary again, the library has changed since.")?;
            ensure!(
                shown.1.not_imported.is_empty() || a.without_playlists,
                "Nothing was moved. Some folders with copies are not playlists yet: import them \
                 first, or choose to go on without playlists."
            );
            memory.plan.take().context("no summary")?.1
        };
        let r = s.apply(&p, &mut counter(report, "Moving files"))?;
        Ok(run_result(&r))
    }

    pub(crate) fn runs(&self) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!([]));
        };
        let all: Vec<Value> = runs(&conn)?
            .into_iter()
            .rev()
            .map(|r| {
                json!({
                    "id": r.id,
                    "started": r.started,
                    "state": r.state,
                    "moved": r.moved,
                    "quarantined": r.quarantined,
                    "bytes": r.quarantined_bytes,
                })
            })
            .collect();
        Ok(json!(all))
    }

    pub(crate) fn undo(&self, a: UndoArgs, report: &mut Report) -> anyhow::Result<Value> {
        let _job = self.job("Moving files back", Stop::No)?;
        let _quiet = self.quiet();
        let mut s = self.session()?;
        self.memory().plan = None;
        let r = s.undo(a.run, a.changed, &mut counter(report, "Moving back"))?;
        Ok(run_result(&r))
    }

    /// Deletes for good, so the run number must be typed.
    pub(crate) fn purge(&self, a: PurgeArgs) -> anyhow::Result<Value> {
        ensure!(
            a.typed.trim() == a.run.to_string(),
            "Nothing was deleted. Type the run number, {}, to delete its copies.",
            a.run
        );
        let _job = self.job("Deleting copies", Stop::No)?;
        let _quiet = self.quiet();
        let mut s = self.session()?;
        self.memory().plan = None;
        let r = s.purge(a.run)?;
        Ok(run_result(&r))
    }
}
