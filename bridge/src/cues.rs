//! Puts the cues of dj-organizer on their pads and keeps the ones set on a player.
//!
//! dj-usb-tkit numbers pads by position in the track, so the cue lists are written here. What
//! dj-organizer wrote is remembered on the stick itself: it may be exported to from several
//! computers. Everything else in the lists belongs to the player and stays byte for byte.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
};

use backend::{
    anlz::{AnlzCue, merge_cues_into_anlz, read_cue_chunks, read_cues_from_anlz},
    atomic_write::{atomic_write_bytes, copy_synced},
    edb::{self, EdbCue},
    service::cues::{HOTCUE_PALETTE, nearest_palette_color_id},
};
use serde::Serialize;

use crate::{Cue, Res, read, text};

const WRITTEN: &str = ".dj-organizer/cues.json";

/// (pad, ms). Pad 0 is a memory cue, 1 to 8 are A to H.
type Place = (u32, u32);

/// A cue that was set on the player.
#[derive(Serialize)]
pub struct Kept {
    /// Position in `ExportRequest::tracks`.
    pub track: usize,
    /// 0 for a memory cue, 1 to 8 for the pads A to H.
    pub pad: u32,
    pub position_ms: u32,
}

/// The cue lists of a track's `.DAT` and `.EXT` file.
#[derive(Default, Clone)]
pub struct Lists {
    dat: Vec<u8>,
    ext: Vec<u8>,
}

/// One entry of a cue list, as it is in the file.
struct Entry<'a> {
    extended: bool,
    bytes: &'a [u8],
}

fn number(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

impl Entry<'_> {
    fn place(&self) -> Option<Place> {
        let time = if self.extended { 20 } else { 32 };
        Some((number(self.bytes, 12)?, number(self.bytes, time)?))
    }

    fn loop_end(&self) -> Option<u32> {
        let (kind, end) = if self.extended { (16, 24) } else { (28, 36) };
        (self.bytes.get(kind) == Some(&2)).then(|| number(self.bytes, end))?
    }
}

/// The sections of a file or of a list, until one does not fit.
fn sections(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    while let Some(len) = number(bytes, 8).map(|n| n as usize) {
        if len < 12 || len > bytes.len() {
            break;
        }
        let (section, rest) = bytes.split_at(len);
        out.push(section);
        bytes = rest;
    }
    out
}

/// The length of a section's header, None when it is too short for a cue list's.
fn header(section: &[u8]) -> Option<usize> {
    let len = number(section, 4)? as usize;
    (20..=section.len()).contains(&len).then_some(len)
}

const HEAD: usize = 28;

fn entries(file: &[u8]) -> Vec<Entry<'_>> {
    let mut out = Vec::new();
    for section in sections(file.get(HEAD..).unwrap_or_default()) {
        let extended = section.starts_with(b"PCO2");
        if let Some(from) = header(section).filter(|_| extended || section.starts_with(b"PCOB")) {
            let bytes = sections(&section[from..]).into_iter();
            out.extend(bytes.map(|bytes| Entry { extended, bytes }));
        }
    }
    out
}

/// `file` with the entries of `old` that `keep` accepts and `ours` in its cue lists.
fn rewrite(file: &[u8], old: &[u8], keep: impl Fn(&Entry) -> bool, ours: &[AnlzCue]) -> Vec<u8> {
    let old = entries(old);
    let mut out = file.get(..HEAD).unwrap_or_default().to_vec();
    let mut done = out.len();
    for section in sections(&file[done..]) {
        done += section.len();
        let extended = section.starts_with(b"PCO2");
        let Some(from) = header(section).filter(|_| extended || section.starts_with(b"PCOB"))
        else {
            out.extend(section);
            continue;
        };
        let hot = number(section, 12) == Some(1);
        let start = out.len();
        out.extend(&section[..from]);
        for entry in old.iter().filter(|e| e.extended == extended && keep(e)) {
            if entry.place().is_some_and(|(pad, _)| (pad > 0) == hot) {
                out.extend(entry.bytes);
            }
        }
        let len = (out.len() - start) as u32;
        out[start + 8..start + 12].copy_from_slice(&len.to_be_bytes());
    }
    out.extend(&file[done..]);
    // It counts and numbers the lists again, but only when there is something to take out.
    merge_cues_into_anlz(&out, &HashSet::from([u32::MAX]), ours)
}

fn point(cue: &Cue, pad: u32) -> AnlzCue {
    let id = nearest_palette_color_id(cue.color);
    let color = HOTCUE_PALETTE.iter().find(|c| c.id == id);
    AnlzCue {
        position_ms: cue.position_ms,
        hot_cue: pad,
        color_id: id,
        color_rgb: color.map_or((0, 0, 0), |c| c.rgb),
        color_code: color.map_or(0, |c| c.color_code),
        comment: cue.name.clone(),
    }
}

/// Every place the cues of a track may take.
fn places(cues: &[Cue]) -> impl Iterator<Item = Place> {
    cues.iter()
        .flat_map(|c| [(0, c.position_ms), (u32::from(c.slot) + 1, c.position_ms)])
}

/// The rows of `exportLibrary.db`. It has no pads: players go by the order.
fn rows(dat: &[u8], ext: &[u8]) -> Vec<EdbCue> {
    let mut seen = HashSet::new();
    let mut cues = read_cues_from_anlz(ext);
    cues.extend(read_cues_from_anlz(dat));
    cues.retain(|c| seen.insert((c.hot_cue, c.position_ms)));
    cues.sort_by_key(|c| (c.hot_cue, c.position_ms));
    cues.into_iter()
        .map(|c| {
            let (r, g, b) = c.color_rgb;
            let color = match (c.color_id, c.color_rgb) {
                (1..=8, _) => i64::from(c.color_id),
                (_, (0, 0, 0)) => i64::from(c.hot_cue > 0) - 1,
                _ => nearest_palette_color_id(u32::from_be_bytes([0, r, g, b])).into(),
            };
            EdbCue {
                kind: i64::from(c.hot_cue > 0),
                color_table_index: color,
                position_ms: c.position_ms,
                comment: c.comment,
            }
        })
        .collect()
}

struct Changed {
    path: String,
    rows: Vec<EdbCue>,
    loops: Vec<(Place, u32)>,
    before: usize,
    edits: usize,
}

/// The cues of a stick during one export.
pub struct Keeper {
    /// By the track's path on the stick, in lower case as FAT32 has no other difference.
    before: HashMap<String, Lists>,
    written: HashMap<String, BTreeSet<Place>>,
    changed: Vec<Changed>,
    pub kept: Vec<Kept>,
}

impl Keeper {
    /// Remembers the cues of the stick before anything is written.
    pub fn look(mount: &Path, data_dir: &Path, warnings: &mut Vec<String>) -> Res<Self> {
        let mut before = HashMap::new();
        if mount.join(read::DATABASE).is_file() {
            for track in read::read(mount, data_dir, Vec::new())?.tracks {
                let Ok(dat) = read::on_stick(mount, &track.analysis_path) else {
                    continue;
                };
                let lists = Lists {
                    ext: read_cue_chunks(&dat.with_extension("EXT")).unwrap_or_default(),
                    dat: read_cue_chunks(&dat).unwrap_or_default(),
                };
                before.insert(track.path.to_lowercase(), lists);
            }
        }
        let written = match fs::read(mount.join(WRITTEN)) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                warnings.push(format!(
                    "{WRITTEN} on the stick is damaged: all its cues count as set on a player"
                ));
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        Ok(Self {
            before,
            written,
            changed: Vec::new(),
            kept: Vec::new(),
        })
    }

    fn remember(&self, mount: &Path) -> Res<()> {
        let bytes = serde_json::to_vec(&self.written).map_err(text)?;
        atomic_write_bytes(&mount.join(WRITTEN), &bytes).map_err(text)
    }

    /// Before the first file is written: cues of an export that is cut short must not look like
    /// the player's.
    pub fn announce<'a>(
        &mut self,
        mount: &Path,
        tracks: impl Iterator<Item = (&'a str, &'a [Cue])>,
    ) -> Res<()> {
        for (path, cues) in tracks {
            let own = self.written.entry(path.to_lowercase()).or_default();
            own.extend(places(cues));
        }
        self.remember(mount)
    }

    /// Puts the cues of `track` into its two files.
    pub fn apply(
        &mut self,
        track: usize,
        path: &str,
        cues: &[Cue],
        dat: &mut Vec<u8>,
        ext: &mut Vec<u8>,
    ) {
        let key = path.to_lowercase();
        let old = self.before.get(&key).cloned().unwrap_or_default();
        let mut own = self.written.remove(&key).unwrap_or_default();
        own.extend(places(cues));
        // A loop is always the player's: dj-organizer writes none.
        let players = |e: &Entry| {
            e.loop_end().is_some() || e.place().is_some_and(|place| !own.contains(&place))
        };
        let mut taken: BTreeSet<Place> = [&old.dat, &old.ext]
            .into_iter()
            .flat_map(|file| entries(file))
            .filter(|e| players(e))
            .filter_map(|e| e.place())
            .collect();

        let kept = |&(pad, position_ms): &Place| Kept {
            track,
            pad,
            position_ms,
        };
        self.kept.extend(taken.iter().map(kept));

        let mut ours = Vec::new();
        for cue in cues {
            let pad = u32::from(cue.slot) + 1;
            if taken.range((pad, 0)..=(pad, u32::MAX)).next().is_none() {
                ours.push(point(cue, pad));
            }
            if taken.insert((0, cue.position_ms)) {
                ours.push(point(cue, 0));
            }
        }
        *dat = rewrite(dat, &old.dat, players, &ours);
        *ext = rewrite(ext, &old.ext, players, &ours);

        let set = |d: &[u8], e: &[u8]| -> HashSet<Vec<u8>> {
            let both = entries(d).into_iter().chain(entries(e));
            both.filter(|e| e.extended)
                .map(|e| e.bytes.to_vec())
                .collect()
        };
        let (was, is) = (set(&old.dat, &old.ext), set(dat, ext));
        self.changed.push(Changed {
            path: path.to_owned(),
            rows: rows(dat, ext),
            loops: entries(ext)
                .iter()
                .chain(&entries(dat))
                .filter_map(|e| e.place().zip(e.loop_end()))
                .collect(),
            before: was.len(),
            edits: was.symmetric_difference(&is).count(),
        });
        let places = ours.iter().map(|c| (c.hot_cue, c.position_ms)).collect();
        self.written.insert(key, places);
    }

    /// Brings `exportLibrary.db` in step with the files.
    pub fn finish(&self, mount: &Path, data_dir: &Path) -> Res<()> {
        let database = mount.join(read::DATABASE);
        let copy = data_dir.join(format!("cues-{}.db", std::process::id()));
        fs::copy(&database, &copy).map_err(text)?;
        let done = self.write_rows(&copy).and_then(|()| {
            let new = database.with_extension("new");
            copy_synced(&copy, &new)
                .and_then(|()| fs::rename(&new, &database))
                .map_err(text)
        });
        fs::remove_file(&copy).map_err(text)?;
        done?;
        self.remember(mount)
    }

    fn write_rows(&self, copy: &Path) -> Res<()> {
        let conn = edb::open_edb_rw_at(copy).ok_or("exportLibrary.db cannot be opened")?;
        let columns = edb::load_table_column_set(&conn, "content").map_err(text)?;
        conn.execute_batch("BEGIN").map_err(text)?;
        for track in &self.changed {
            let id = edb::find_content_id_by_path(&conn, &track.path).map_err(text)?;
            let id = id.ok_or("a track is missing in exportLibrary.db")?;
            edb::replace_edb_cues(&conn, id, &track.rows).map_err(text)?;
            if edb::table_exists(&conn, "cue") {
                for ((pad, start), end) in &track.loops {
                    let (start, end) = (i64::from(*start), i64::from(*end));
                    conn.execute(
                        "UPDATE cue SET outUsec = ?1, out150FramePerSec = ?2
                         WHERE content_id = ?3 AND inUsec = ?4 AND kind = ?5",
                        (
                            end * 1000,
                            end * 150 / 1000,
                            id,
                            start * 1000,
                            i64::from(*pad > 0),
                        ),
                    )
                    .map_err(text)?;
                }
            }
            if track.rows.iter().any(|r| r.kind == 1) {
                edb::set_hot_cue_auto_load(&conn, id, &columns).map_err(text)?;
            }
            edb::add_cue_updates(&conn, id, track.before, track.edits, &columns).map_err(text)?;
        }
        conn.execute_batch("COMMIT").map_err(text)?;
        conn.close().map_err(|(_, e)| text(e))
    }
}
