//! Which files hold exactly the same audio, whatever their tags and names say. Quick: of the files whose
//! audio is equally long and that share a size, a title or a name, a piece from the middle is compared.
//! That is enough to share an analysis or to hide a row; before a file is moved, dedupe reads all of it.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    sync::Mutex,
    thread,
};

use dj_organizer_core::rusqlite::{self, Connection, Transaction, TransactionBehavior, params};

use crate::{audio, files};

/// Some seconds of music, in one go of the drive.
const PIECE: u64 = 96 << 10;
/// More at once only makes a hard drive jump about.
const READERS: usize = 4;
/// Written down together.
const BATCH: usize = 64;

struct Wanted {
    id: i64,
    path: PathBuf,
    size: i64,
    mtime_ns: i64,
    kind: String,
    length: i64,
    title: String,
}

impl Wanted {
    /// Many tracks of one length are as long by chance. A copy also shares one of these.
    fn like(&self, other: &Self) -> bool {
        self.size == other.size
            || !self.title.is_empty() && self.title == other.title
            || self.path.file_name() == other.path.file_name()
    }
}

pub fn prepare(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS audio_marks (
            file_id  INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
            size     INTEGER NOT NULL,
            mtime_ns INTEGER NOT NULL,
            mark     BLOB                 -- NULL: the audio says too little to compare
        );",
    )
}

/// The marks of all present files that have one: the same mark, the same audio.
pub fn marks(conn: &Connection) -> rusqlite::Result<HashMap<i64, Vec<u8>>> {
    let known: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'audio_marks')",
        [],
        |r| r.get(0),
    )?;
    if !known {
        return Ok(HashMap::new());
    }
    conn.prepare(
        "SELECT f.id, m.mark FROM files f JOIN audio_marks m ON m.file_id = f.id
         WHERE f.state = 'present' AND f.skip_reason IS NULL AND m.mark IS NOT NULL
             AND m.size = f.size AND m.mtime_ns = f.mtime_ns",
    )?
    .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

/// Files that need a mark: their audio is as long as that of another one. `among`: only where one of
/// these is concerned.
fn wanted(conn: &Connection, among: Option<&HashSet<i64>>) -> rusqlite::Result<Vec<Wanted>> {
    let mut q = conn.prepare(
        "SELECT f.id, f.path, f.size, f.mtime_ns, s.audio_kind, s.audio_len, m.file_id IS NOT NULL,
             coalesce(f.title, '')
         FROM files f JOIN scan_audio s ON s.file_id = f.id
             LEFT JOIN audio_marks m ON m.file_id = f.id AND m.size = f.size AND m.mtime_ns = f.mtime_ns
         WHERE f.state = 'present' AND f.skip_reason IS NULL AND s.audio_len IS NOT NULL
         ORDER BY f.path",
    )?;
    let mut alike: HashMap<(String, i64), Vec<(Wanted, bool)>> = HashMap::new();
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        let file = Wanted {
            id: r.get(0)?,
            path: files::bytes_path(r.get(1)?),
            size: r.get(2)?,
            mtime_ns: r.get(3)?,
            kind: r.get(4)?,
            length: r.get(5)?,
            title: r.get::<_, String>(7)?.trim().to_lowercase(),
        };
        let length = (file.kind.clone(), file.length);
        alike.entry(length).or_default().push((file, r.get(6)?));
    }
    let mut all: Vec<Wanted> = alike
        .into_values()
        .flat_map(|g| {
            let needed: Vec<bool> = g
                .iter()
                .map(|(f, marked)| {
                    let mine = among.is_none_or(|a| a.contains(&f.id));
                    let copy = |(o, _): &(Wanted, bool)| {
                        o.id != f.id
                            && (mine || among.is_some_and(|a| a.contains(&o.id)))
                            && f.like(o)
                    };
                    !marked && g.iter().any(copy)
                })
                .collect();
            g.into_iter()
                .zip(needed)
                .filter_map(|((f, _), needed)| needed.then_some(f))
        })
        .collect();
    all.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(all)
}

/// Reads the marks that are missing. `ready` is called before each time something is written.
pub fn mark(
    conn: &Connection,
    among: Option<&HashSet<i64>>,
    stop: &dyn Fn() -> bool,
    ready: &dyn Fn(),
    progress: &mut dyn FnMut(usize, usize),
) -> anyhow::Result<()> {
    prepare(conn)?;
    let wanted = wanted(conn, among)?;
    let mut done = 0;
    for batch in wanted.chunks(BATCH) {
        if stop() {
            break;
        }
        progress(done, wanted.len());
        let next = Mutex::new(batch.iter());
        let take = || next.lock().unwrap_or_else(|e| e.into_inner()).next();
        let read = || {
            let mut found = Vec::new();
            while let Some(f) = take() {
                // A file that cannot be read or has changed is tried again another time.
                if let Ok(Some(mark)) = read_mark(f) {
                    found.push((f, mark));
                }
            }
            found
        };
        let found: Vec<_> = thread::scope(|s| {
            let readers: Vec<_> = (0..READERS).map(|_| s.spawn(read)).collect();
            readers
                .into_iter()
                .flat_map(|r| r.join().unwrap_or_default())
                .collect()
        });
        ready();
        let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
        for (f, mark) in found {
            tx.execute(
                "INSERT OR REPLACE INTO audio_marks(file_id, size, mtime_ns, mark)
                 SELECT id, ?2, ?3, ?4 FROM files WHERE id = ?1",
                params![f.id, f.size, f.mtime_ns, mark],
            )?;
        }
        tx.commit()?;
        done += batch.len();
    }
    Ok(())
}

/// None: another file than the library knows. Some(None): it cannot be told from others.
fn read_mark(f: &Wanted) -> std::io::Result<Option<Option<Vec<u8>>>> {
    let mut file = File::open(&f.path)?;
    let meta = file.metadata()?;
    if meta.len() as i64 != f.size || files::mtime_ns(&meta) != f.mtime_ns {
        return Ok(None);
    }
    let length = f.length.unsigned_abs();
    // The scan has measured the audio; where it starts is in front, so one more jump is enough.
    let from = match f.kind.as_str() {
        "mpeg" | "adts" => audio::skip_id3v2(&mut file, meta.len())?,
        _ => match audio::audio_range(&mut file, meta.len())? {
            Some(range) => range
                .parts
                .iter()
                .max_by_key(|(a, b)| b - a)
                .map_or(0, |p| p.0),
            None => return Ok(Some(None)),
        },
    };
    let mut piece = Vec::new();
    file.seek(SeekFrom::Start(from + length / 2))?;
    file.take(PIECE).read_to_end(&mut piece)?;
    if !tells(&piece) {
        return Ok(Some(None));
    }
    let mut mark = blake3::Hasher::new();
    mark.update(f.kind.as_bytes());
    mark.update(&length.to_le_bytes());
    mark.update(&piece);
    Ok(Some(Some(mark.finalize().as_bytes().to_vec())))
}

/// Silence repeats itself and is the same in every track.
fn tells(piece: &[u8]) -> bool {
    let (parts, _) = piece.as_chunks::<16>();
    let different: HashSet<&[u8; 16]> = parts.iter().collect();
    !parts.is_empty() && different.len() * 2 > parts.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_organizer_core::Library;

    /// Bytes that do not repeat, another row for every `seed`.
    fn sound(seed: u64) -> Vec<u8> {
        let mut x = seed;
        let mut all = vec![0xFF, 0xFB];
        all.extend((0..300_000).map(|_| {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (x >> 40) as u8
        }));
        all
    }

    #[test]
    fn copies_are_found_whatever_their_tags_and_chance_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open_in_memory().unwrap();
        let conn = lib.conn();
        crate::prepare(conn).unwrap();
        let tag = |n: u8| [b"ID3\x03\0\0\0\0\0".as_slice(), &[n], &vec![7; n.into()]].concat();
        let silent = [vec![0xFF, 0xFB], vec![0; 300_000]].concat();
        let all = [
            ("a", "Song", sound(1)),
            ("b", "song", [tag(90), sound(1)].concat()),
            ("c", "Song", sound(2)),
            ("d", "Other", [tag(20), sound(1)].concat()),
            ("e", "Quiet", silent.clone()),
            ("f", "Quiet", silent),
        ];
        for (id, (name, title, bytes)) in (1..).zip(&all) {
            let path = dir.path().join(format!("{name}.mp3"));
            std::fs::write(&path, bytes).unwrap();
            let meta = path.metadata().unwrap();
            conn.execute(
                "INSERT INTO files(id, path, size, mtime_ns, title) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    id,
                    path.to_str().unwrap().as_bytes(),
                    meta.len() as i64,
                    files::mtime_ns(&meta),
                    title
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO scan_audio(file_id, audio_kind, audio_len, mount) VALUES (?1, 'mpeg', 300002, x'')",
                [id],
            )
            .unwrap();
        }
        let run = |among: Option<&HashSet<i64>>| {
            mark(conn, among, &|| false, &|| (), &mut |_, _| ()).unwrap();
            marks(conn).unwrap()
        };
        assert!(
            run(Some(&HashSet::from([4]))).is_empty(),
            "nothing is like it"
        );
        let found = run(None);
        assert_eq!(found[&1], found[&2]);
        assert_ne!(found[&1], found[&3]);
        assert!(!found.contains_key(&5), "silence tells nothing");
        // A changed file has no mark until it is scanned and read again.
        conn.execute("UPDATE files SET mtime_ns = 1 WHERE id = 1", [])
            .unwrap();
        assert!(!marks(conn).unwrap().contains_key(&1));
    }
}
