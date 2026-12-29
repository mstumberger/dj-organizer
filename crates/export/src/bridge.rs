//! Export to a CDJ stick through the separate program `dj-organizer-cdj`, checked afterwards with
//! rekordcrate, which shares no code with it.

mod cues;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env::consts::EXE_SUFFIX,
    fs::{self, File},
    io::{BufRead, BufReader, Cursor, Write},
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, anyhow, bail, ensure};
use binrw::BinRead;
use dj_organizer_analysis::cues as library_cues;
use dj_organizer_core::{
    CamelotKey, Library, Mode,
    paths::{bytes_path, plain},
    rusqlite::{Connection, params},
    structure::Mark,
};
use rekordcrate::{
    anlz::{ANLZ, Content},
    pdb::{self, DatabaseType, io::Database},
};
use serde::{Deserialize, Serialize};

/// FAT32 stores a file's size in 32 bits.
const MAX_FILE: u64 = u32::MAX as u64;
/// Formats that are copied as they are. Anything else would be converted.
const FORMATS: [&str; 6] = ["mp3", "m4a", "wav", "aif", "aiff", "flac"];
const DATABASE_DIR: &str = "PIONEER/rekordbox";
/// Databases, their growth and artwork.
const SPARE: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobCue {
    /// 0 to 7 for the pads A to H.
    pub slot: u8,
    pub position_ms: u32,
    pub name: String,
    /// 0xRRGGBB
    pub color: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobTrack {
    pub path: PathBuf,
    pub bpm: f64,
    /// Classic name, for example `F#m`.
    pub key: Option<String>,
    pub first_beat_ms: f64,
    pub cues: Vec<JobCue>,
    #[serde(skip)]
    pub size: u64,
    #[serde(skip)]
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobPlaylist {
    pub name: String,
    /// Positions in [`Job::tracks`].
    pub tracks: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub playlists: Vec<JobPlaylist>,
    pub tracks: Vec<JobTrack>,
    /// Things worth knowing that do not stop the export.
    pub notes: Vec<String>,
}

fn quoted(path: &Path) -> String {
    match path.to_str() {
        Some(text) if cfg!(windows) => format!("\"{}\"", plain(text)),
        _ => format!("{path:?}"),
    }
}

fn classic_key(key: CamelotKey) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let class = (0..12u8).find(|pc| CamelotKey::from_pitch_class(*pc, key.mode()) == key);
    let name = NAMES[usize::from(class.unwrap_or(0))];
    match key.mode() {
        Mode::Major => name.to_owned(),
        Mode::Minor => format!("{name}m"),
    }
}

/// Collects the playlists from the library. Every problem is reported at once.
pub fn plan(library: &Library, names: &[String]) -> anyhow::Result<Job> {
    let mut job = Job {
        playlists: Vec::new(),
        tracks: Vec::new(),
        notes: Vec::new(),
    };
    let mut problems = Vec::new();
    let mut positions: HashMap<i64, usize> = HashMap::new();
    let mut seen = HashSet::new();
    let (mut review, mut keyless, mut cueless) = (0, 0, 0);
    let mut query = library.conn().prepare(
        "SELECT f.id, f.path, f.state, COALESCE(f.duration_ms, 0), a.bpm, a.first_beat_ms, a.key,
                a.review_reason IS NOT NULL
         FROM playlists p JOIN playlist_items i ON i.playlist_id = p.id
         JOIN files f ON f.id = i.file_id LEFT JOIN analysis a ON a.file_id = f.id
         WHERE p.name = ?1 ORDER BY i.position",
    )?;
    for name in names {
        if !seen.insert(name.to_lowercase()) {
            problems.push(format!("{name:?} is given twice"));
            continue;
        }
        if name.trim() != name || name.chars().any(char::is_control) {
            problems.push(format!(
                "{name:?}: players cannot show this name, rename the playlist"
            ));
        }
        let mut rows = query.query(params![name])?;
        let mut tracks = Vec::new();
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if let Some(&at) = positions.get(&id) {
                tracks.push(at);
                continue;
            }
            let path = bytes_path(row.get(1)?);
            let state: String = row.get(2)?;
            let duration_ms = u64::try_from(row.get::<_, i64>(3)?).unwrap_or(0);
            let key: Option<String> = row.get(6)?;
            match track(
                path.clone(),
                &state,
                duration_ms,
                row.get(4)?,
                row.get(5)?,
                key,
            ) {
                Ok(mut t) => {
                    t.cues = cues_of(library.conn(), id)?;
                    let analysed = library_cues::load_structure(library.conn(), id)?.is_some();
                    cueless += usize::from(t.cues.is_empty() && !analysed);
                    review += usize::from(row.get::<_, bool>(7)?);
                    keyless += usize::from(t.key.is_none());
                    positions.insert(id, job.tracks.len());
                    tracks.push(job.tracks.len());
                    job.tracks.push(t);
                }
                Err(why) => problems.push(format!("{}: {why}", quoted(&path))),
            }
        }
        if tracks.is_empty() && problems.is_empty() {
            problems.push(format!("{name:?}: no such playlist, or it is empty"));
        }
        job.playlists.push(JobPlaylist {
            name: name.clone(),
            tracks,
        });
    }
    if names.is_empty() {
        problems.push("no playlist given".into());
    }
    if !problems.is_empty() {
        bail!("nothing was written:\n  {}", problems.join("\n  "));
    }
    if review > 0 {
        job.notes.push(format!(
            "{review} tracks are still on the review list, their grid may be wrong"
        ));
    }
    if keyless > 0 {
        job.notes.push(format!(
            "{keyless} tracks have no key here, dj-usb-tkit's detected key is used"
        ));
    }
    if cueless > 0 {
        job.notes.push(format!(
            "{cueless} of {} tracks go without cues: they were analysed before cues existed. \
             Analyse new tracks adds them, then export again",
            job.tracks.len()
        ));
    }
    Ok(job)
}

/// The cues of a track. They are on the players' timeline, as the grid.
fn cues_of(conn: &Connection, id: i64) -> anyhow::Result<Vec<JobCue>> {
    const PLAIN: u32 = 0x6f_c3_ff;
    let cues = library_cues::load(conn, id)?;
    let cues = cues.list().iter().map(|c| JobCue {
        slot: c.slot,
        position_ms: (c.at * 1000.0).round() as u32,
        name: c
            .name
            .chars()
            .filter(|c| !c.is_control())
            .take(40)
            .collect(),
        color: c.color.unwrap_or(c.kind.map_or(PLAIN, Mark::color)),
    });
    Ok(cues.collect())
}

fn track(
    path: PathBuf,
    state: &str,
    duration_ms: u64,
    bpm: Option<f64>,
    first_beat_ms: Option<f64>,
    key: Option<String>,
) -> anyhow::Result<JobTrack> {
    ensure!(state == "present", "the file is {state}");
    let text = path
        .to_str()
        .context("the name is not valid UTF-8, rename the file")?;
    ensure!(
        !text.chars().any(char::is_control),
        "the name has control characters, rename the file"
    );
    ensure!(path.is_absolute(), "the path is not absolute");
    let extension = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default();
    ensure!(
        FORMATS.contains(&extension.to_ascii_lowercase().as_str()),
        "players do not play this format"
    );
    let meta = fs::metadata(&path)?;
    ensure!(meta.is_file() && meta.len() > 0, "not a file with content");
    ensure!(
        meta.len() <= MAX_FILE,
        "over 4 GB, the FAT32 limit for one file"
    );
    let (Some(bpm), Some(first_beat_ms)) = (bpm, first_beat_ms) else {
        bail!("no beatgrid yet, run `dj-organizer analyze`");
    };
    ensure!(
        bpm > 0.0 && bpm < 655.0 && first_beat_ms >= 0.0,
        "the beatgrid is not usable"
    );
    let key = key
        .map(|k| k.parse::<CamelotKey>())
        .transpose()?
        .map(classic_key);
    Ok(JobTrack {
        path,
        bpm,
        key,
        first_beat_ms,
        cues: Vec::new(),
        size: meta.len(),
        duration_ms,
    })
}

// The stick, read back ---------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct StickTrack {
    path: String,
    analysis: String,
    size: u64,
    bpm_x100: u32,
    key: String,
}

type Entries = Vec<Option<StickTrack>>;

/// Playlists as (folders and name, tracks in order), and every track.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Stick {
    playlists: BTreeMap<(Vec<String>, String), Entries>,
    tracks: Vec<StickTrack>,
}

struct Node {
    id: u32,
    parent: u32,
    folder: bool,
    name: String,
}

impl Stick {
    fn new(
        nodes: &[Node],
        tracks: HashMap<i64, StickTrack>,
        mut entries: HashMap<u32, Vec<i64>>,
    ) -> anyhow::Result<Self> {
        let by_id: HashMap<u32, &Node> = nodes.iter().map(|n| (n.id, n)).collect();
        let mut playlists = BTreeMap::new();
        for node in nodes.iter().filter(|n| !n.folder) {
            let mut folders = Vec::new();
            let mut parent = node.parent;
            // The limit ends a damaged tree that points back to itself.
            while let Some(up) = by_id.get(&parent).filter(|_| folders.len() < 64) {
                folders.insert(0, up.name.clone());
                parent = up.parent;
            }
            let own = entries.remove(&node.id).unwrap_or_default();
            let own = own.iter().map(|id| tracks.get(id).cloned()).collect();
            let twice = playlists.insert((folders, node.name.clone()), own);
            ensure!(
                twice.is_none(),
                "playlist {:?} is on the stick twice",
                node.name
            );
        }
        Ok(Self {
            playlists,
            tracks: tracks.into_values().collect(),
        })
    }
}

/// `export.pdb` through rekordcrate.
fn read_pdb(mount: &Path) -> anyhow::Result<Stick> {
    let bytes = fs::read(mount.join(DATABASE_DIR).join("export.pdb")).context("export.pdb")?;
    // The reader is young: a panic on a damaged file must not end the program.
    catch_unwind(AssertUnwindSafe(|| parse_pdb(&bytes)))
        .unwrap_or_else(|_| Err(anyhow!("damaged")))
        .context("export.pdb cannot be read")
}

/// Every row of one table. Follows the page chain itself: rekordcrate's own iterator wants the
/// pages in rising order, which a stick that was exported to often need not have.
fn rows<T: pdb::RowVariant, O>(
    db: &mut Database<Cursor<&[u8]>>,
    take: impl Fn(&T) -> O,
) -> anyhow::Result<Vec<O>> {
    let (_, table) = db
        .get_header()
        .find_table(T::PAGE_TYPE)
        .context("a table is missing")?;
    let (mut index, last) = (table.first_page, table.last_page);
    let mut out = Vec::new();
    let mut visited = HashSet::new();
    loop {
        ensure!(visited.insert(index.0), "a table's pages form a circle");
        let page = db.load_page(index)?;
        if let Some(data) = page.content.as_data() {
            out.extend(
                data.rows
                    .values()
                    .filter_map(|row| row.as_variant())
                    .map(&take),
            );
        }
        if index == last {
            return Ok(out);
        }
        index = page.header.next_page;
    }
}

fn parse_pdb(bytes: &[u8]) -> anyhow::Result<Stick> {
    let mut db = Database::open_non_persistent(Cursor::new(bytes), DatabaseType::Plain)?;
    let keys = rows(&mut db, |k: &pdb::Key| (k.id, k.name.to_string()))?;
    let keys: HashMap<_, _> = keys.into_iter().collect();
    let tracks = rows(&mut db, |t: &pdb::Track| {
        let track = StickTrack {
            path: t.offsets.file_path.to_string(),
            analysis: t.offsets.analyze_path.to_string(),
            size: u64::from(t.file_size),
            bpm_x100: t.tempo,
            key: keys.get(&t.key_id).cloned().unwrap_or_default(),
        };
        (i64::from(t.id.0), track)
    })?;
    let mut order = rows(&mut db, |e: &pdb::PlaylistEntry| {
        (e.playlist_id.0, e.entry_index, i64::from(e.track_id.0))
    })?;
    order.sort_unstable();
    let mut entries: HashMap<u32, Vec<i64>> = HashMap::new();
    for (playlist, _, track) in order {
        entries.entry(playlist).or_default().push(track);
    }
    let nodes = rows(&mut db, |n: &pdb::PlaylistTreeNode| Node {
        id: n.id.0,
        parent: n.parent_id.0,
        folder: n.is_folder(),
        name: n.name.to_string(),
    })?;
    Stick::new(&nodes, tracks.into_iter().collect(), entries)
}

/// What `dj-organizer-cdj` read from `exportLibrary.db`.
#[derive(Deserialize)]
struct EdbDump {
    playlists: Vec<EdbPlaylist>,
    tracks: Vec<EdbTrack>,
    warnings: Vec<String>,
    /// Cues that were set on a player and stay.
    kept: Vec<Kept>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize)]
struct Kept {
    /// Position in [`Job::tracks`].
    track: usize,
    /// 0 for a memory cue, 1 to 8 for the pads A to H.
    pad: u32,
    position_ms: u32,
}

#[derive(Deserialize)]
struct EdbPlaylist {
    id: u32,
    parent_id: u32,
    is_folder: bool,
    name: String,
    tracks: Vec<i64>,
}

#[derive(Deserialize)]
struct EdbTrack {
    id: i64,
    path: String,
    analysis_path: String,
    size: Option<i64>,
    bpm_x100: Option<i64>,
    key: Option<String>,
}

impl EdbDump {
    fn stick(self) -> anyhow::Result<Stick> {
        let tracks = self.tracks.into_iter().map(|t| {
            let track = StickTrack {
                path: t.path,
                analysis: t.analysis_path,
                size: t.size.and_then(|n| n.try_into().ok()).unwrap_or(0),
                bpm_x100: t.bpm_x100.and_then(|n| n.try_into().ok()).unwrap_or(0),
                key: t.key.unwrap_or_default(),
            };
            (t.id, track)
        });
        let entries = self
            .playlists
            .iter()
            .map(|p| (p.id, p.tracks.clone()))
            .collect();
        let nodes: Vec<Node> = self
            .playlists
            .into_iter()
            .map(|p| Node {
                id: p.id,
                parent: p.parent_id,
                folder: p.is_folder,
                name: p.name,
            })
            .collect();
        Stick::new(&nodes, tracks.collect(), entries)
    }
}

/// A path from the stick's databases. None when it could lead off the stick.
fn on_stick(mount: &Path, path: &str) -> Option<PathBuf> {
    let relative = Path::new(path.trim_start_matches('/'));
    let inside = relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)));
    (inside && !relative.as_os_str().is_empty()).then(|| mount.join(relative))
}

fn file_size(mount: &Path, path: &str) -> Option<u64> {
    let meta = fs::symlink_metadata(on_stick(mount, path)?).ok()?;
    meta.is_file().then_some(meta.len())
}

/// Files the stick's databases name that are not there, or audio of another size.
fn broken_files(mount: &Path, stick: &Stick) -> HashSet<String> {
    let mut broken = HashSet::new();
    for t in &stick.tracks {
        if file_size(mount, &t.path) != Some(t.size) {
            broken.insert(t.path.clone());
        }
        // Tracks rekordbox did not analyse have no analysis file.
        if !t.analysis.is_empty() && file_size(mount, &t.analysis).is_none() {
            broken.insert(t.analysis.clone());
        }
    }
    broken
}

// Verification -----------------------------------------------------------------------------

struct Before {
    pdb: Stick,
    edb: Stick,
    broken: HashSet<String>,
}

/// Compares both databases with the job, each other and the state before.
fn verify(
    mount: &Path,
    job: &Job,
    before: Option<&Before>,
    edb: &Stick,
    kept: &[Kept],
) -> anyhow::Result<Vec<String>> {
    let pdb = read_pdb(mount)?;
    let mut problems = Vec::new();
    for (name, stick) in [("export.pdb", &pdb), ("exportLibrary.db", edb)] {
        let mut ours = Vec::new();
        for playlist in &job.playlists {
            match find(stick, &playlist.name) {
                Ok((key, entries)) => {
                    ours.push(key);
                    check_entries(name, playlist, job, entries, &mut problems);
                }
                Err(e) => problems.push(format!("{name}: {e}")),
            }
        }
        let old = before.map(|b| if name == "export.pdb" { &b.pdb } else { &b.edb });
        check_others(name, old, stick, &ours, &mut problems);
    }
    for playlist in &job.playlists {
        if let (Ok((a, x)), Ok((b, y))) = (find(&pdb, &playlist.name), find(edb, &playlist.name))
            && (a != b || x != y)
        {
            problems.push(format!(
                "{:?} differs between the two databases",
                playlist.name
            ));
        }
        if let Ok((_, entries)) = find(&pdb, &playlist.name) {
            for (entry, &at) in entries.iter().zip(&playlist.tracks) {
                let Some(entry) = entry else { continue };
                let kept: Vec<_> = kept.iter().filter(|k| k.track == at).collect();
                if let Err(e) = check_files(mount, entry, &job.tracks[at], &kept) {
                    problems.push(format!("{}: {e:#}", quoted(&job.tracks[at].path)));
                }
            }
        }
    }
    let mut broken = broken_files(mount, &pdb);
    broken.extend(broken_files(mount, edb));
    let old = before.map(|b| b.broken.clone()).unwrap_or_default();
    problems.extend(
        broken
            .difference(&old)
            .map(|f| format!("{f:?} is missing or has another size")),
    );
    if !problems.is_empty() {
        bail!("the stick is NOT good:\n  {}", problems.join("\n  "));
    }
    Ok(match broken.len() {
        0 => Vec::new(),
        n => vec![format!(
            "{n} files of other playlists were already missing before this export"
        )],
    })
}

type Key = (Vec<String>, String);

fn find<'a>(stick: &'a Stick, name: &str) -> anyhow::Result<(&'a Key, &'a Entries)> {
    let mut found = stick.playlists.iter().filter(|((_, n), _)| n == name);
    let one = found
        .next()
        .with_context(|| format!("playlist {name:?} is missing"))?;
    ensure!(
        found.next().is_none(),
        "playlist {name:?} is in more than one folder"
    );
    Ok(one)
}

fn check_entries(
    db: &str,
    playlist: &JobPlaylist,
    job: &Job,
    entries: &Entries,
    problems: &mut Vec<String>,
) {
    let (want, got) = (playlist.tracks.len(), entries.len());
    if want != got {
        problems.push(format!(
            "{db}: {:?} has {got} tracks, not {want}",
            playlist.name
        ));
        return;
    }
    for (entry, &at) in entries.iter().zip(&playlist.tracks) {
        let track = &job.tracks[at];
        let same = entry.as_ref().is_some_and(|e| {
            e.size == track.size
                && e.bpm_x100 == (track.bpm * 100.0).round() as u32
                && track.key.as_ref().is_none_or(|k| *k == e.key)
        });
        if !same {
            problems.push(format!(
                "{db}: {} has other values: {entry:?}",
                quoted(&track.path)
            ));
        }
    }
}

/// Playlists that were not exported must be as they were.
fn check_others(
    db: &str,
    old: Option<&Stick>,
    new: &Stick,
    ours: &[&Key],
    problems: &mut Vec<String>,
) {
    let paths = |e: &Entries| -> Vec<Option<String>> {
        e.iter()
            .map(|t| t.as_ref().map(|t| t.path.clone()))
            .collect()
    };
    let none = BTreeMap::new();
    let old = old.map_or(&none, |s| &s.playlists);
    for (key, entries) in old.iter().filter(|(k, _)| !ours.contains(k)) {
        if new.playlists.get(key).map(paths) != Some(paths(entries)) {
            problems.push(format!("{db}: the other playlist {:?} changed", key.1));
        }
    }
    let extra = new
        .playlists
        .keys()
        .filter(|k| !ours.contains(k) && !old.contains_key(*k));
    problems.extend(extra.map(|k| format!("{db}: unexpected playlist {:?}", k.1)));
}

fn check_files(
    mount: &Path,
    entry: &StickTrack,
    track: &JobTrack,
    kept: &[&Kept],
) -> anyhow::Result<()> {
    let size = file_size(mount, &entry.path);
    ensure!(
        size == Some(track.size),
        "its copy has {size:?} bytes, not {}",
        track.size
    );
    let dat = on_stick(mount, &entry.analysis).context("no analysis file")?;
    let extended =
        fs::read(dat.with_extension("EXT")).context("the .EXT analysis file is missing")?;
    let bytes = fs::read(&dat).with_context(|| entry.analysis.clone())?;
    let beats = catch_unwind(AssertUnwindSafe(|| beatgrid(&bytes)))
        .unwrap_or_else(|_| Err(anyhow!("damaged analysis file")))?;
    ensure!(
        grid_matches(&beats, track),
        "beat 1 or the tempo is not where dj-organizer put it"
    );
    cues::check(&bytes, &extended, &track.cues, kept)
}

/// (number in the bar, tempo x 100, ms)
type Beat = (u16, u16, u32);

fn beatgrid(bytes: &[u8]) -> anyhow::Result<Vec<Beat>> {
    let file = ANLZ::read(&mut Cursor::new(bytes))?;
    let grid = file.sections.iter().find_map(|s| match &s.content {
        Content::BeatGrid(g) => Some(
            g.beats
                .iter()
                .map(|b| (b.beat_number, b.tempo, b.time))
                .collect(),
        ),
        _ => None,
    });
    grid.context("no beatgrid")
}

/// The library's grid is on the players' timeline already (see `info_frame_ms` in the
/// analysis), so only rounding to whole ms is allowed.
fn grid_matches(beats: &[Beat], track: &JobTrack) -> bool {
    let window = track.first_beat_ms - 1.5..=track.first_beat_ms + 1.5;
    let tempo = (track.bpm * 100.0).round();
    beats
        .iter()
        .any(|b| b.0 == 1 && window.contains(&f64::from(b.2)))
        && beats.iter().all(|b| f64::from(b.1) == tempo)
}

// Export -----------------------------------------------------------------------------------

/// The part of the environment that `dj-organizer-cdj` gets.
#[cfg(unix)]
const PASSED_ON: [&str; 4] = ["HOME", "PATH", "LANG", "TZ"];
/// Without `SystemRoot` parts of Windows do not work, and it says where temporary files go.
#[cfg(windows)]
const PASSED_ON: [&str; 8] = [
    "SystemRoot",
    "SystemDrive",
    "PATH",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

/// The program `dj-organizer-cdj`.
#[derive(Debug, Clone)]
pub struct Bridge {
    program: PathBuf,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Progress {
        step: String,
        done: usize,
        total: usize,
        message: String,
    },
    Result {
        result: EdbDump,
    },
    Error {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub step: String,
    pub done: usize,
    pub total: usize,
    pub message: String,
}

/// Where to export and what is free there.
#[derive(Debug, Clone)]
pub struct Target {
    pub mount: PathBuf,
    pub free: u64,
    pub cluster: u64,
}

#[derive(Debug)]
pub struct Report {
    pub playlists: usize,
    pub tracks: usize,
    /// Copy of the databases from before, when the stick had any.
    pub backup: Option<PathBuf>,
    pub notes: Vec<String>,
}

impl Bridge {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
        }
    }

    /// `DJ_ORGANIZER_CDJ`, else next to this program.
    pub fn find() -> anyhow::Result<Self> {
        let program = match std::env::var_os("DJ_ORGANIZER_CDJ") {
            Some(path) => PathBuf::from(path),
            None => {
                std::env::current_exe()?.with_file_name(format!("dj-organizer-cdj{EXE_SUFFIX}"))
            }
        };
        ensure!(
            program.is_file(),
            "{} is missing: build it with `cargo build --release` in bridge/ and copy it there, \
             or set DJ_ORGANIZER_CDJ",
            program.display()
        );
        Ok(Self { program })
    }

    fn run(
        &self,
        request: &serde_json::Value,
        progress: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<EdbDump> {
        let mut command = Command::new(&self.program);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Its log; what matters comes back as warnings or an error.
            .stderr(Stdio::null())
            // The exporter would take a USB folder from its environment.
            .env_clear()
            .envs(
                std::env::vars_os()
                    .filter(|(k, _)| PASSED_ON.iter().any(|n| k.eq_ignore_ascii_case(n))),
            )
            .spawn()
            .with_context(|| self.program.display().to_string())?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        // A program that ended early says why on stdout.
        let sent = stdin.write_all(request.to_string().as_bytes());
        drop(stdin);
        let mut last = Err(anyhow!("dj-organizer-cdj ended without an answer"));
        for line in BufReader::new(child.stdout.take().context("no stdout")?).lines() {
            match serde_json::from_str(&line?) {
                Ok(Event::Progress {
                    step,
                    done,
                    total,
                    message,
                }) => {
                    progress(Progress {
                        step,
                        done,
                        total,
                        message,
                    });
                }
                Ok(Event::Result { result }) => last = Ok(result),
                Ok(Event::Error { message }) => last = Err(anyhow!(message)),
                Err(e) => last = Err(anyhow!("dj-organizer-cdj answered nonsense: {e}")),
            }
        }
        let status = child.wait()?;
        let result = last?;
        sent?;
        ensure!(status.success(), "dj-organizer-cdj failed: {status}");
        Ok(result)
    }

    /// Writes the job and verifies the stick. `work` is a folder of dj-organizer's own for the
    /// backup and dj-usb-tkit's working data.
    pub fn export(
        &self,
        job: &Job,
        target: &Target,
        work: &Path,
        progress: &mut dyn FnMut(Progress),
    ) -> anyhow::Result<Report> {
        let mount = &target.mount;
        // The top of a drive needs no `\\?\`, and dj-usb-tkit compares it with what Windows lists.
        let shown = PathBuf::from(plain(&mount.to_string_lossy()));
        let named = if cfg!(windows) { &shown } else { mount };
        let data = work.join("cdj");
        let databases = mount.join(DATABASE_DIR);
        let existing =
            databases.join("export.pdb").exists() || databases.join("exportLibrary.db").exists();
        let mut backup_dir = None;
        let mut before = None;
        if existing {
            backup_dir = Some(backup(&databases, &work.join("stick-backups"))?);
            let read = serde_json::json!({"op": "read", "mount": named, "data_dir": data});
            let edb = self.run(&read, &mut |_| ())?.stick()?;
            let pdb = read_pdb(mount)?;
            let mut broken = broken_files(mount, &pdb);
            broken.extend(broken_files(mount, &edb));
            before = Some(Before { pdb, edb, broken });
        }
        check_space(job, target, before.as_ref())?;
        let request = serde_json::json!({
            "op": "export", "mount": named, "data_dir": data,
            "playlists": job.playlists, "tracks": job.tracks,
        });
        let hint = || match &backup_dir {
            Some(dir) => format!("the old databases are in {}", dir.display()),
            None => "the stick was empty before".into(),
        };
        let mut dump = self.run(&request, progress).with_context(hint)?;
        let mut notes = job.notes.clone();
        notes.append(&mut dump.warnings);
        let kept = std::mem::take(&mut dump.kept);
        notes.extend(cues::notes(&kept, job));
        let verified = verify(mount, job, before.as_ref(), &dump.stick()?, &kept);
        notes.extend(verified.with_context(hint)?);
        Ok(Report {
            playlists: job.playlists.len(),
            tracks: job.tracks.len(),
            backup: backup_dir,
            notes,
        })
    }
}

/// A quick check before anything is written. The exporter does an exact one later.
fn check_space(job: &Job, target: &Target, before: Option<&Before>) -> anyhow::Result<()> {
    // Same size: most likely the same track, which is not copied again.
    let there: HashSet<u64> = before
        .iter()
        .flat_map(|b| &b.pdb.tracks)
        .map(|t| t.size)
        .collect();
    let cluster = target.cluster.max(1);
    let new = job.tracks.iter().filter(|t| !there.contains(&t.size));
    // Waveforms take about 1 KB per second, in three files.
    let needed: u64 = new
        .map(|t| t.size.next_multiple_of(cluster) + t.duration_ms + 3 * cluster)
        .sum::<u64>()
        + SPARE;
    ensure!(
        needed <= target.free,
        "not enough space: about {} MB needed, {} MB free",
        needed / 1_000_000,
        target.free / 1_000_000
    );
    Ok(())
}

/// Copies the databases into a new folder and compares the copies.
fn backup(databases: &Path, backups: &Path) -> anyhow::Result<PathBuf> {
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
    let dir = backups.join(now.to_string());
    fs::create_dir_all(backups)?;
    fs::create_dir(&dir)?;
    for entry in fs::read_dir(databases)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let bytes = fs::read(entry.path())?;
        let copy = dir.join(entry.file_name());
        let mut file = File::create_new(&copy)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        ensure!(
            fs::read(&copy)? == bytes,
            "the backup {} is not equal",
            copy.display()
        );
    }
    Ok(dir)
}

#[cfg(test)]
mod tests;
