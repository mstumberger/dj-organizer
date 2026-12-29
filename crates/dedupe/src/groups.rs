//! Finds copies. Level 1: same file. 2: same audio, other tags. 3: same recording. 4: similar name.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use dj_organizer_core::Library;
use dj_organizer_export::names::fold;
use dj_organizer_scan::{
    audio, files,
    pipeline::{Source, read_all},
};
use rayon::prelude::*;
use rusty_chromaprint::{Configuration, match_fingerprints};

use crate::store::{self, Track};

/// Two encodes of one recording differ by padding and a trimmed end; an edit differs by more.
const LENGTH_WINDOW_MS: i64 = 3_000;
/// Mean number of different bits (of 32) allowed, and the share of the track that must match.
const MAX_BIT_ERRORS: f64 = 6.0;
const MIN_OVERLAP: f64 = 0.8;
/// About 12 seconds. Shorter fingerprints say too little.
const MIN_ITEMS: usize = 100;

/// Files with the same audio, best copy first.
#[derive(Debug, Clone, PartialEq)]
pub struct Unit {
    pub files: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Names exactly these files in this state, so that a confirmation cannot apply to something else.
    pub id: String,
    pub keeper: Track,
    /// With the level that ties each copy to the keeper.
    pub copies: Vec<(Track, u8)>,
}

impl Group {
    pub fn level(&self) -> u8 {
        self.copies.iter().map(|c| c.1).max().unwrap_or(0)
    }
    pub fn files(&self) -> impl Iterator<Item = &Track> {
        std::iter::once(&self.keeper).chain(self.copies.iter().map(|c| &c.0))
    }
}

/// What is on the disk right now, checked against the library.
#[derive(Debug, Default)]
pub struct Current {
    pub tracks: Vec<Track>,
    /// Further names of a file that is already in `tracks`: hard links use no space and stay.
    pub links: Vec<PathBuf>,
    /// Gone or different since the last scan.
    pub stale: Vec<PathBuf>,
}

pub fn current(lib: &Library, tracks_dir: &Path) -> anyhow::Result<Current> {
    let mut out = Current::default();
    let mut rows = store::active(lib.conn())?;
    // The name inside the master folder stands for the file.
    rows.sort_by_key(|t| !t.path.starts_with(tracks_dir));
    let mut seen = HashSet::new();
    for t in rows {
        match t.path.symlink_metadata() {
            Ok(m)
                if m.is_file() && m.len() as i64 == t.size && files::mtime_ns(&m) == t.mtime_ns =>
            {
                match files::id(&t.path) {
                    Ok(i) if seen.insert((i.drive, i.file)) => out.tracks.push(t),
                    Ok(_) => out.links.push(t.path),
                    Err(_) => out.stale.push(t.path),
                }
            }
            _ => out.stale.push(t.path),
        }
    }
    Ok(out)
}

#[derive(Debug, Default)]
pub struct Hashed {
    pub read: usize,
    pub failed: Vec<(PathBuf, String)>,
}

/// Fills in missing hashes, only for files that share a size or an audio length with another one.
pub fn hash_candidates(
    lib: &mut Library,
    tracks_dir: &Path,
    progress: &mut dyn FnMut(usize, usize),
) -> anyhow::Result<Hashed> {
    let tracks = current(lib, tracks_dir)?.tracks;
    let mut sizes: HashMap<i64, usize> = HashMap::new();
    let mut lengths: HashMap<&(String, i64), usize> = HashMap::new();
    for t in &tracks {
        *sizes.entry(t.size).or_default() += 1;
        if let Some(a) = &t.audio_len {
            *lengths.entry(a).or_default() += 1;
        }
    }
    let wanted = tracks
        .iter()
        .filter(|t| t.content.is_none())
        .filter(|t| sizes[&t.size] > 1 || t.audio_len.as_ref().is_some_and(|a| lengths[a] > 1))
        .map(Track::file_ref)
        .collect();
    let work = |mut s: Source| Ok((audio::hash(&mut s)?, None));
    store_results(lib, wanted, |_, s| work(s), progress)
}

/// Fingerprints one file of every unit.
pub fn fingerprint_units(
    lib: &mut Library,
    tracks_dir: &Path,
    progress: &mut dyn FnMut(usize, usize),
) -> anyhow::Result<Hashed> {
    let wanted = units(current(lib, tracks_dir)?.tracks, tracks_dir)
        .iter()
        .filter(|u| u.files.iter().all(|t| t.fingerprint.is_none()))
        .map(|u| u.files[0].file_ref())
        .collect();
    let work = |f: &dj_organizer_scan::pipeline::FileRef, mut s: Source| {
        let hashes = audio::hash(&mut s)?;
        let print = dj_organizer_scan::fingerprint(s, &files::extension(&f.path));
        Ok((hashes, Some(print)))
    };
    store_results(lib, wanted, work, progress)
}

type Work = (audio::Hashes, Option<Result<Vec<u32>, String>>);

fn store_results(
    lib: &mut Library,
    wanted: Vec<dj_organizer_scan::pipeline::FileRef>,
    work: impl Fn(&dj_organizer_scan::pipeline::FileRef, Source) -> io::Result<Work> + Sync,
    progress: &mut dyn FnMut(usize, usize),
) -> anyhow::Result<Hashed> {
    let total = wanted.len();
    let mut out = Hashed::default();
    let mut batch: Vec<(i64, Work)> = Vec::new();
    let mut last = Instant::now();
    let conn = lib.conn_mut();
    let mut flush = |batch: &mut Vec<(i64, Work)>| -> anyhow::Result<()> {
        let tx = conn.transaction()?;
        for (id, (h, print)) in batch.drain(..) {
            store::save_hashes(&tx, id, &h.content, h.audio.as_ref())?;
            if let Some(Ok(p)) = print {
                let bytes: Vec<u8> = p.iter().flat_map(|x| x.to_le_bytes()).collect();
                tx.execute(
                    "UPDATE files SET fingerprint=?2 WHERE id=?1",
                    dj_organizer_core::rusqlite::params![id, bytes],
                )?;
            }
        }
        Ok(tx.commit()?)
    };
    read_all(wanted, work, |f, r| {
        match r {
            Ok(w) => {
                out.read += 1;
                if let Some(Err(e)) = &w.1 {
                    out.failed.push((f.path, format!("no fingerprint: {e}")));
                }
                batch.push((f.id, w));
            }
            Err(e) => out.failed.push((f.path, e.to_string())),
        }
        if batch.len() >= 100 || last.elapsed() > Duration::from_secs(2) {
            flush(&mut batch)?;
            last = Instant::now();
            progress(out.read + out.failed.len(), total);
        }
        anyhow::Ok(())
    })?;
    flush(&mut batch)?;
    progress(total, total);
    Ok(out)
}

fn tag_count(t: &Track) -> usize {
    [&t.artist, &t.title, &t.album, &t.genre]
        .into_iter()
        .flatten()
        .count()
}

/// Lossless first, then the bitrate. Between lossless formats the bitrate says nothing about the sound.
fn quality(t: &Track) -> (bool, i64) {
    (t.lossless, if t.lossless { 0 } else { t.bitrate_kbps })
}

/// Best first among files with the same audio: where the user worked, then the best tags.
fn sort_exact(files: &mut [Track], tracks_dir: &Path) {
    files.sort_by_cached_key(|t| {
        let named = t.artist.is_some() && t.title.is_some();
        (
            !t.manual,
            !named,
            std::cmp::Reverse(tag_count(t)),
            !t.path.starts_with(tracks_dir),
            std::cmp::Reverse(t.size),
            t.path.clone(),
        )
    });
}

/// Levels 1 and 2: every track lands in exactly one unit, alone when it has no copy.
pub fn units(tracks: Vec<Track>, tracks_dir: &Path) -> Vec<Unit> {
    let mut by_hash = HashMap::new();
    let mut out: Vec<Unit> = Vec::new();
    for t in tracks {
        // Equal files have equal audio hashes, so one key covers both levels.
        let Some(key) = t.audio.or(t.content) else {
            out.push(Unit { files: vec![t] });
            continue;
        };
        let i = *by_hash.entry(key).or_insert_with(|| {
            out.push(Unit { files: vec![] });
            out.len() - 1
        });
        out[i].files.push(t);
    }
    for u in &mut out {
        sort_exact(&mut u.files, tracks_dir);
    }
    out.sort_by(|a, b| a.files[0].path.cmp(&b.files[0].path));
    out
}

/// Joins units into one group; the first unit has the keeper.
pub fn group(units: &[&Unit]) -> Group {
    let mut files = units.iter().flat_map(|u| &u.files);
    let keeper = files.next().expect("a unit has files").clone();
    let mut copies: Vec<_> = files
        .map(|t| {
            let same = |a: Option<_>, b: Option<_>| a.is_some() && a == b;
            let level = if same(t.content, keeper.content) {
                1
            } else if same(t.audio, keeper.audio) {
                2
            } else {
                3
            };
            (t.clone(), level)
        })
        .collect();
    copies.sort_by(|a, b| (a.1, &a.0.path).cmp(&(b.1, &b.0.path)));
    let mut h = blake3::Hasher::new();
    for t in std::iter::once(&keeper).chain(copies.iter().map(|c| &c.0)) {
        h.update(files::path_bytes(&t.path));
        h.update(&[0]);
        h.update(&t.size.to_le_bytes());
        h.update(&t.mtime_ns.to_le_bytes());
    }
    Group {
        id: h.finalize().to_hex()[..12].to_owned(),
        keeper,
        copies,
    }
}

fn words(t: &Track) -> Vec<String> {
    let stem = t.path.file_stem().unwrap_or_default().to_string_lossy();
    let text = match (&t.artist, &t.title) {
        (Some(a), Some(b)) => format!("{a} {b}"),
        _ => stem
            .trim_start_matches(|c: char| c.is_ascii_digit() || " ._-()[]".contains(c))
            .to_owned(),
    };
    fold(&text)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Words that tell versions of one track apart.
fn version(t: &Track) -> BTreeSet<String> {
    const VERSION: &[&str] = &[
        "acapella",
        "acappella",
        "bootleg",
        "dub",
        "edit",
        "extended",
        "instrumental",
        "live",
        "mashup",
        "radio",
        "remix",
        "rework",
        "rmx",
        "vip",
    ];
    words(t)
        .into_iter()
        .filter(|w| VERSION.contains(&w.as_str()))
        .collect()
}

/// Level 3. Every other unit in a group matches the first one directly, so a chain of small differences
/// cannot join two different tracks. Uses only fingerprints already in the library.
pub fn similar(units: &[Unit]) -> Vec<Vec<usize>> {
    struct Print<'a> {
        unit: usize,
        ms: i64,
        items: &'a [u32],
        sorted: Vec<u32>,
        version: BTreeSet<String>,
    }
    let mut prints: Vec<Print> = units
        .iter()
        .enumerate()
        .filter_map(|(unit, u)| {
            let t = u.files.iter().find(|t| t.fingerprint.is_some())?;
            let items = t.fingerprint.as_deref()?;
            let mut sorted = items.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            (items.len() >= MIN_ITEMS).then_some(Print {
                unit,
                ms: t.duration_ms?,
                items,
                sorted,
                version: version(&u.files[0]),
            })
        })
        .collect();
    prints.sort_by_key(|p| p.ms);

    let edges: Vec<(usize, usize)> = (0..prints.len())
        .into_par_iter()
        .flat_map_iter(|i| {
            let a = &prints[i];
            prints[i + 1..]
                .iter()
                .take_while(|b| b.ms - a.ms <= LENGTH_WINDOW_MS)
                .filter(|b| {
                    a.version == b.version
                        && share_items(&a.sorted, &b.sorted)
                        && same_recording(a.items, b.items)
                })
                .map(|b| (a.unit, b.unit))
                .collect::<Vec<_>>()
        })
        .collect();

    let mut near: HashMap<usize, Vec<usize>> = HashMap::new();
    for (a, b) in edges {
        near.entry(a).or_default().push(b);
        near.entry(b).or_default().push(a);
    }
    let mut order: Vec<usize> = near.keys().copied().collect();
    order.sort_by_cached_key(|i| {
        let t = &units[*i].files[0];
        (
            std::cmp::Reverse((quality(t), tag_count(t))),
            t.path.clone(),
        )
    });
    let mut used: HashSet<usize> = HashSet::new();
    let mut out = Vec::new();
    for i in order {
        if used.contains(&i) {
            continue;
        }
        let mut members: Vec<usize> = near[&i]
            .iter()
            .copied()
            .filter(|j| !used.contains(j))
            .collect();
        if members.is_empty() {
            continue;
        }
        members.sort_unstable();
        members.insert(0, i);
        used.extend(&members);
        out.push(members);
    }
    out
}

/// Cheap first look: an encode keeps many items bit for bit, two different tracks share hardly any.
fn share_items(a: &[u32], b: &[u32]) -> bool {
    let (mut i, mut j, mut same) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                same += 1;
                if same >= 3 {
                    return true;
                }
                i += 1;
                j += 1;
            }
        }
    }
    false
}

fn same_recording(a: &[u32], b: &[u32]) -> bool {
    let Ok(segments) = match_fingerprints(a, b, &Configuration::default()) else {
        return false;
    };
    let good: usize = segments
        .iter()
        .filter(|s| s.score <= MAX_BIT_ERRORS)
        .map(|s| s.items_count)
        .sum();
    good as f64 >= a.len().min(b.len()) as f64 * MIN_OVERLAP
}

/// Level 4: equal artist and title, not already in one group. Only a hint.
pub fn same_name(units: &[Unit], grouped: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let group_of: HashMap<usize, usize> = grouped
        .iter()
        .enumerate()
        .flat_map(|(g, m)| m.iter().map(move |i| (*i, g)))
        .collect();
    let mut names: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, u) in units.iter().enumerate() {
        let name = words(&u.files[0]).join(" ").replace(" original mix", "");
        // One short word is a file name such as "track", not a match.
        if name.len() >= 6 && name.contains(' ') {
            names.entry(name).or_default().push(i);
        }
    }
    let mut out: Vec<_> = names
        .into_values()
        .filter(|m| {
            let first = group_of.get(&m[0]);
            m.len() > 1 && !(first.is_some() && m.iter().all(|i| group_of.get(i) == first))
        })
        .collect();
    out.sort();
    out
}

/// Everything `dups` shows.
#[derive(Debug, Default)]
pub struct Found {
    /// Levels 1 and 2.
    pub exact: Vec<Group>,
    /// Level 3, including the exact copies of each member.
    pub similar: Vec<Group>,
    /// Level 4.
    pub names: Vec<Vec<Track>>,
    pub links: Vec<PathBuf>,
    pub stale: Vec<PathBuf>,
}

impl Found {
    /// Bytes that levels 1 and 2 would free.
    pub fn exact_bytes(&self) -> i64 {
        let copies = self.exact.iter().flat_map(|g| &g.copies);
        copies.map(|c| c.0.size).sum()
    }
}

pub fn find(lib: &Library, tracks_dir: &Path) -> anyhow::Result<Found> {
    let now = current(lib, tracks_dir)?;
    let units = units(now.tracks, tracks_dir);
    let clusters = similar(&units);
    let pick = |m: &Vec<usize>| m.iter().map(|i| &units[*i]).collect::<Vec<_>>();
    Ok(Found {
        exact: units
            .iter()
            .filter(|u| u.files.len() > 1)
            .map(|u| group(&[u]))
            .collect(),
        similar: clusters.iter().map(|m| group(&pick(m))).collect(),
        names: same_name(&units, &clusters)
            .iter()
            .map(|m| pick(m).iter().map(|u| u.files[0].clone()).collect())
            .collect(),
        links: now.links,
        stale: now.stale,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_order() {
        let q = |lossless, bitrate_kbps| {
            quality(&Track {
                lossless,
                bitrate_kbps,
                ..Track::default()
            })
        };
        assert!(q(true, 700) > q(false, 320));
        assert!(q(false, 320) > q(false, 192));
        assert_eq!(q(true, 700), q(true, 1411), "FLAC and WAV are equally good");
    }
}
