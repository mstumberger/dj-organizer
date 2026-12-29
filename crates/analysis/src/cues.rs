//! Cue points and the parts of a track in the library. Times are seconds on the line of the grid,
//! in the tables milliseconds.
//!
//! Automatic cues follow the analysis. A cue the user made or touched is never replaced, and an
//! automatic one the user took away does not come back by itself.

use dj_organizer_core::{
    rusqlite::{self, Connection, OptionalExtension, Row, params},
    structure::{METHOD, Mark, Part, Point, Section, Structure},
};

/// Pads of a deck, A to H.
pub const SLOTS: u8 = 8;
/// Two drops or breaks closer than this are the same one.
const SAME_S: f64 = 5.0;
const NAME_LENGTH: usize = 40;

#[derive(Debug, Clone, PartialEq)]
pub struct Cue {
    /// 0 to 7.
    pub slot: u8,
    /// None: a plain cue.
    pub kind: Option<Mark>,
    pub at: f64,
    pub name: String,
    /// 0xRRGGBB; None: the colour of its kind.
    pub color: Option<u32>,
    /// Made or changed by the user.
    pub manual: bool,
    /// 0 to 1 for an automatic one.
    pub sure: Option<f64>,
}

/// The cues of one track, by slot.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cues {
    list: Vec<Cue>,
    /// Automatic ones the user moved or took away.
    dropped: Vec<(Mark, f64)>,
}

fn same(a: (Mark, f64), b: (Mark, f64)) -> bool {
    let only_one = matches!(a.0, Mark::MixIn | Mark::MixOut);
    a.0 == b.0 && (only_one || (a.1 - b.1).abs() < SAME_S)
}

impl Cues {
    pub fn list(&self) -> &[Cue] {
        &self.list
    }

    pub fn get(&self, slot: u8) -> Option<&Cue> {
        self.list.iter().find(|c| c.slot == slot)
    }

    /// The point a mix uses: the user's own by kind or name, else the automatic one.
    pub fn mix(&self, mark: Mark) -> Option<&Cue> {
        let named = |c: &&Cue| c.manual && c.name.trim().eq_ignore_ascii_case(mark.name());
        let own = |c: &&Cue| c.manual && c.kind == Some(mark);
        let list = || self.list.iter();
        list()
            .find(own)
            .or_else(|| list().find(named))
            .or_else(|| list().find(|c| c.kind == Some(mark)))
    }

    /// Puts the points of a new analysis in the place of the automatic cues.
    pub fn refresh(&mut self, points: &[Point]) {
        self.list.retain(|c| c.manual);
        let nth = |mark: Mark, n: usize| points.iter().filter(move |p| p.mark == mark).nth(n);
        // Older players only show A, B and C.
        let wanted = [
            nth(Mark::MixIn, 0),
            nth(Mark::Drop, 0),
            nth(Mark::MixOut, 0),
            nth(Mark::Break, 0),
            nth(Mark::Drop, 1),
            nth(Mark::Break, 1),
        ];
        for (slot, point) in (0..).zip(wanted) {
            let Some(p) = point.filter(|p| p.at.is_finite()) else {
                continue;
            };
            let this = (p.mark, p.at);
            let mine = self.list.iter().filter(|c| c.manual);
            let taken = mine.filter_map(|c| Some((c.kind?, c.at)));
            if taken
                .chain(self.dropped.iter().copied())
                .any(|o| same(o, this))
            {
                continue;
            }
            let free = |s: &u8| self.get(*s).is_none();
            // A place that belongs to another point only when there is no other.
            let Some(slot) = std::iter::once(slot).chain(6..SLOTS).chain(0..6).find(free) else {
                continue;
            };
            self.put(Cue {
                slot,
                kind: Some(p.mark),
                at: p.at.max(0.0),
                name: p.mark.name().to_owned(),
                color: None,
                manual: false,
                sure: Some(p.sure),
            });
        }
    }

    fn put(&mut self, cue: Cue) {
        self.list.retain(|c| c.slot != cue.slot);
        self.list.push(cue);
        self.list.sort_by_key(|c| c.slot);
    }

    /// The cue in the slot, from now on the user's own.
    fn touch(&mut self, slot: u8) -> Option<&mut Cue> {
        let cue = self.list.iter_mut().find(|c| c.slot == slot)?;
        if !cue.manual {
            self.dropped.extend(cue.kind.map(|k| (k, cue.at)));
            cue.manual = true;
            cue.sure = None;
        }
        Some(cue)
    }

    /// Makes a cue, or moves the one in the slot. All changes say whether there was one.
    pub fn set(&mut self, slot: u8, at: f64) -> bool {
        if slot >= SLOTS || !at.is_finite() {
            return false;
        }
        if let Some(cue) = self.touch(slot) {
            cue.at = at.max(0.0);
            return true;
        }
        self.put(Cue {
            slot,
            kind: None,
            at: at.max(0.0),
            name: String::new(),
            color: None,
            manual: true,
            sure: None,
        });
        true
    }

    pub fn remove(&mut self, slot: u8) -> bool {
        let found = self.touch(slot).is_some();
        self.list.retain(|c| c.slot != slot);
        found
    }

    pub fn rename(&mut self, slot: u8, name: &str) -> bool {
        let clean = name.chars().filter(|c| !c.is_control());
        let name: String = clean.take(NAME_LENGTH).collect();
        let Some(cue) = self.touch(slot) else {
            return false;
        };
        cue.name = name.trim().to_owned();
        true
    }

    pub fn color(&mut self, slot: u8, color: Option<u32>) -> bool {
        let Some(cue) = self.touch(slot) else {
            return false;
        };
        cue.color = color.map(|c| c & 0xff_ffff);
        true
    }

    /// Makes the cue the Mix in or Mix out of the track, or a plain one. There is one of each.
    pub fn kind(&mut self, slot: u8, kind: Option<Mark>) -> bool {
        if self.get(slot).is_none() {
            return false;
        }
        if let Some(mark @ (Mark::MixIn | Mark::MixOut)) = kind {
            let others: Vec<(u8, bool)> = self
                .list
                .iter()
                .filter(|c| c.slot != slot && c.kind == Some(mark))
                .map(|c| (c.slot, c.manual))
                .collect();
            for (other, manual) in others {
                if manual {
                    self.unname(other);
                } else {
                    self.remove(other);
                }
            }
        }
        self.unname(slot);
        if let Some(cue) = self.touch(slot) {
            cue.kind = kind;
            if let Some(kind) = kind.filter(|_| cue.name.is_empty()) {
                cue.name = kind.name().to_owned();
            }
        }
        true
    }

    /// Takes the kind away, and the name when it only says the kind.
    fn unname(&mut self, slot: u8) {
        if let Some(cue) = self.touch(slot) {
            cue.kind = None;
            if Mark::ALL
                .iter()
                .any(|m| cue.name.eq_ignore_ascii_case(m.name()))
            {
                cue.name.clear();
            }
        }
    }

    /// Lets the automatic cues the user took away come back.
    pub fn restore(&mut self, points: &[Point]) {
        self.dropped.clear();
        self.refresh(points);
    }

    /// The automatic cues through `to`, after the grid was moved.
    fn moved(&mut self, to: impl Fn(f64) -> f64) {
        for c in self.list.iter_mut().filter(|c| !c.manual) {
            c.at = to(c.at).max(0.0);
        }
        for (_, at) in &mut self.dropped {
            *at = to(*at);
        }
    }
}

pub(crate) const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS structures (
        file_id  INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
        method   TEXT NOT NULL,
        sections TEXT NOT NULL,
        points   TEXT NOT NULL,
        phrase_ms REAL,
        note     TEXT
    );
    CREATE TABLE IF NOT EXISTS cues (
        file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
        slot        INTEGER NOT NULL,
        kind        TEXT,
        position_ms REAL NOT NULL,
        name        TEXT NOT NULL DEFAULT '',
        color       INTEGER,
        manual      INTEGER NOT NULL DEFAULT 0,
        confidence  REAL,
        PRIMARY KEY (file_id, slot)
    );
    CREATE TABLE IF NOT EXISTS dropped_cues (
        file_id     INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
        kind        TEXT NOT NULL,
        position_ms REAL NOT NULL
    );
    CREATE INDEX IF NOT EXISTS dropped_cues_file ON dropped_cues(file_id);";

/// Whether the library has these tables: one that was never analysed with them still reads.
pub fn has_cues(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT count(*) = 3 FROM sqlite_master
         WHERE type = 'table' AND name IN ('structures', 'cues', 'dropped_cues')",
        [],
        |r| r.get(0),
    )
}

/// A time of the table. The rows may come from anywhere: odd ones are left out.
fn seconds(r: &Row, column: &str) -> Option<f64> {
    let ms: f64 = r.get(column).ok()?;
    (ms.is_finite() && ms.abs() < 1e9).then_some(ms / 1000.0)
}

fn mark(r: &Row) -> Option<Mark> {
    Mark::parse(&r.get::<_, String>("kind").ok()?)
}

pub fn load(conn: &Connection, file_id: i64) -> rusqlite::Result<Cues> {
    if !has_cues(conn)? {
        return Ok(Cues::default());
    }
    let list = conn
        .prepare("SELECT * FROM cues WHERE file_id = ?1 AND slot BETWEEN 0 AND 7 ORDER BY slot")?
        .query_map([file_id], |r| {
            let Some(at) = seconds(r, "position_ms").filter(|at| *at >= 0.0) else {
                return Ok(None);
            };
            Ok(Some(Cue {
                slot: r.get("slot")?,
                kind: mark(r),
                at,
                name: r.get("name").unwrap_or_default(),
                color: r.get("color").ok(),
                manual: r.get("manual").unwrap_or(true),
                sure: r.get("confidence").ok(),
            }))
        })?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<_>>()?;
    let dropped = conn
        .prepare("SELECT kind, position_ms FROM dropped_cues WHERE file_id = ?1")?
        .query_map([file_id], |r| Ok(mark(r).zip(seconds(r, "position_ms"))))?
        .filter_map(Result::transpose)
        .collect::<rusqlite::Result<_>>()?;
    Ok(Cues { list, dropped })
}

/// Stores the cues of a track in the place of the ones it had. Belongs into a transaction.
pub fn store(conn: &Connection, file_id: i64, cues: &Cues) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM cues WHERE file_id = ?1", [file_id])?;
    conn.execute("DELETE FROM dropped_cues WHERE file_id = ?1", [file_id])?;
    let mut add = conn.prepare_cached(
        "INSERT INTO cues(file_id, slot, kind, position_ms, name, color, manual, confidence)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    for c in &cues.list {
        let (kind, ms) = (c.kind.map(Mark::as_str), c.at * 1000.0);
        add.execute(params![
            file_id, c.slot, kind, ms, c.name, c.color, c.manual, c.sure
        ])?;
    }
    let mut add = conn.prepare_cached(
        "INSERT INTO dropped_cues(file_id, kind, position_ms) VALUES (?1, ?2, ?3)",
    )?;
    for (mark, at) in &cues.dropped {
        add.execute(params![file_id, mark.as_str(), at * 1000.0])?;
    }
    Ok(())
}

/// The parts found by this version, if any.
pub fn load_structure(conn: &Connection, file_id: i64) -> rusqlite::Result<Option<Structure>> {
    if !has_cues(conn)? {
        return Ok(None);
    }
    let row = conn
        .query_row(
            "SELECT * FROM structures WHERE file_id = ?1 AND method = ?2",
            params![file_id, METHOD],
            |r| {
                Ok((
                    r.get::<_, String>("sections")?,
                    r.get::<_, String>("points")?,
                    seconds(r, "phrase_ms"),
                    r.get::<_, Option<String>>("note")?,
                ))
            },
        )
        .optional()?;
    Ok(row.and_then(|(sections, points, phrase, note)| {
        Some(Structure {
            sections: read(&sections, |part, start, end| {
                let part = Part::parse(part)?;
                (start <= end).then_some(Section { part, start, end })
            })?,
            points: read(&points, |mark, at, sure| {
                let mark = Mark::parse(mark)?;
                let sure = sure * 1000.0;
                Some(Point { mark, at, sure })
            })?,
            phrase,
            note,
        })
    }))
}

/// Lines of a word and two numbers in ms. None when one of them is odd.
fn read<T>(text: &str, make: impl Fn(&str, f64, f64) -> Option<T>) -> Option<Vec<T>> {
    let number = |v: Option<&str>| v?.parse::<f64>().ok().filter(|v| v.is_finite());
    text.lines()
        .map(|line| {
            let mut words = line.split(' ');
            let word = words.next()?;
            let (a, b) = (number(words.next())?, number(words.next())?);
            make(word, a / 1000.0, b / 1000.0)
        })
        .collect()
}

pub fn store_structure(conn: &Connection, file_id: i64, s: &Structure) -> rusqlite::Result<()> {
    let line = |word: &str, a: f64, b: f64| format!("{word} {a} {b}\n");
    let sections: String = s
        .sections
        .iter()
        .map(|s| line(s.part.as_str(), s.start * 1000.0, s.end * 1000.0))
        .collect();
    let points: String = s
        .points
        .iter()
        .map(|p| line(p.mark.as_str(), p.at * 1000.0, p.sure))
        .collect();
    conn.execute(
        "INSERT OR REPLACE INTO structures(file_id, method, sections, points, phrase_ms, note)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            file_id,
            METHOD,
            sections,
            points,
            s.phrase.map(|p| p * 1000.0),
            s.note
        ],
    )?;
    Ok(())
}

/// A tempo and the time of a beat 1, in seconds.
pub type Grid = (f64, f64);

/// After a grid fix without the sound at hand: automatic cues and parts go to the nearest bar of the new
/// grid. Where that is no answer the parts are forgotten, and the track counts as not analysed.
pub(crate) fn grid_moved(
    conn: &Connection,
    file_id: i64,
    old: Option<Grid>,
    (bpm, first): Grid,
) -> rusqlite::Result<()> {
    if !has_cues(conn)? {
        return Ok(());
    }
    let bar = 240.0 / bpm;
    let to = |t: f64| first + ((t - first) / bar).round() * bar;
    let mut cues = load(conn, file_id)?;
    cues.moved(to);
    store(conn, file_id, &cues)?;
    let same_tempo = old.is_some_and(|(old, _)| (old / bpm - 1.0).abs() < 0.001);
    match load_structure(conn, file_id)? {
        Some(s) if same_tempo && !s.points.is_empty() => {
            let mut s = s.moved(to);
            s.note = None;
            store_structure(conn, file_id, &s)
        }
        _ => conn
            .execute("DELETE FROM structures WHERE file_id = ?1", [file_id])
            .map(drop),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_organizer_core::Library;

    fn point(mark: Mark, at: f64) -> Point {
        Point {
            mark,
            at,
            sure: 0.9,
        }
    }

    fn six() -> Vec<Point> {
        vec![
            point(Mark::MixIn, 20.0),
            point(Mark::Break, 80.0),
            point(Mark::Drop, 100.0),
            point(Mark::Break, 160.0),
            point(Mark::Drop, 180.0),
            point(Mark::MixOut, 300.0),
        ]
    }

    /// "A mix_in 20" for every cue, "*" behind the user's own.
    fn shown(cues: &Cues) -> Vec<String> {
        cues.list()
            .iter()
            .map(|c| {
                let slot = char::from(b'A' + c.slot);
                let kind = c.kind.map_or("cue", Mark::as_str);
                let own = if c.manual { "*" } else { "" };
                format!("{slot} {kind} {}{own}", c.at)
            })
            .collect()
    }

    fn found() -> Cues {
        let mut cues = Cues::default();
        cues.refresh(&six());
        cues
    }

    #[test]
    fn automatic_cues_have_their_places_and_leave_the_users_alone() {
        let all = [
            "A mix_in 20",
            "B drop 100",
            "C mix_out 300",
            "D break 80",
            "E drop 180",
            "F break 160",
        ];
        let mut cues = found();
        assert_eq!(shown(&cues), all);
        cues.refresh(&six());
        assert_eq!(shown(&cues), all);
        // The user was there first: the drop goes to a free pad.
        let mut cues = Cues::default();
        assert!(cues.set(1, 5.0));
        cues.refresh(&six());
        assert_eq!(cues.get(1).unwrap().at, 5.0);
        assert_eq!(cues.get(6).unwrap().kind, Some(Mark::Drop));
        // All pads taken.
        let mut cues = Cues::default();
        (0..SLOTS).for_each(|s| assert!(cues.set(s, f64::from(s))));
        cues.refresh(&six());
        assert!(cues.list().len() == 8 && cues.list().iter().all(|c| c.manual));
        assert!(!cues.set(8, 1.0) && !cues.set(0, f64::NAN));
    }

    #[test]
    fn what_the_user_moved_or_took_away_stays_so() {
        let mut cues = found();
        assert!(cues.set(0, 25.0) && cues.remove(3) && !cues.remove(3));
        assert!(cues.rename(1, " The\ndrop "));
        let after = [
            "A mix_in 25*",
            "B drop 100*",
            "C mix_out 300",
            "E drop 180",
            "F break 160",
        ];
        assert_eq!(shown(&cues), after);
        assert_eq!(cues.get(1).unwrap().name, "Thedrop");
        // The next analysis is a little off.
        let next: Vec<Point> = six().iter().map(|p| point(p.mark, p.at + 1.0)).collect();
        cues.refresh(&next);
        assert_eq!(
            shown(&cues),
            [
                "A mix_in 25*",
                "B drop 100*",
                "C mix_out 301",
                "E drop 181",
                "F break 161"
            ]
        );
        cues.restore(&six());
        assert_eq!(cues.get(3).unwrap().at, 80.0);
        assert_eq!(cues.get(0).unwrap().at, 25.0);
    }

    #[test]
    fn the_users_mix_points_win() {
        let mut cues = found();
        assert_eq!(cues.mix(Mark::MixIn).unwrap().at, 20.0);
        cues.set(6, 40.0);
        cues.rename(6, "mix IN");
        assert_eq!(cues.mix(Mark::MixIn).unwrap().at, 40.0);
        cues.set(7, 280.0);
        assert!(cues.kind(7, Some(Mark::MixOut)));
        assert_eq!(cues.mix(Mark::MixOut).unwrap().at, 280.0);
        assert_eq!(cues.get(7).unwrap().name, "Mix out");
        assert!(cues.get(2).is_none(), "there is one Mix out");
        cues.refresh(&six());
        assert!(cues.get(2).is_none());
        // Another one takes over: the first stays as a plain cue.
        cues.set(2, 290.0);
        cues.kind(2, Some(Mark::MixOut));
        let old = cues.get(7).unwrap();
        assert_eq!((old.kind, old.name.as_str()), (None, ""));
        assert_eq!(cues.mix(Mark::MixOut).unwrap().at, 290.0);
        assert!(cues.color(2, Some(0xff12_3456)));
        assert_eq!(cues.get(2).unwrap().color, Some(0x12_3456));
    }

    fn library() -> Library {
        let lib = Library::open_in_memory().unwrap();
        let sql = "INSERT INTO files(id, path, size, mtime_ns) VALUES (1, x'2f61', 1, 1)";
        lib.conn().execute(sql, []).unwrap();
        lib
    }

    fn parts() -> Structure {
        Structure {
            sections: vec![
                Section {
                    part: Part::Intro,
                    start: 0.0,
                    end: 20.0,
                },
                Section {
                    part: Part::Main,
                    start: 20.0,
                    end: 300.125,
                },
            ],
            points: six(),
            phrase: Some(4.5),
            note: Some("x".into()),
        }
    }

    #[test]
    fn cues_and_parts_come_back_from_the_library() {
        let lib = library();
        let c = lib.conn();
        assert_eq!(load(c, 1).unwrap(), Cues::default());
        assert_eq!(load_structure(c, 1).unwrap(), None);
        crate::store::prepare(c).unwrap();
        let mut cues = found();
        cues.set(0, 25.5);
        cues.color(0, Some(0xff_0000));
        store(c, 1, &cues).unwrap();
        assert_eq!(load(c, 1).unwrap(), cues);
        store_structure(c, 1, &parts()).unwrap();
        assert_eq!(load_structure(c, 1).unwrap(), Some(parts()));
        c.execute("UPDATE structures SET method = 'older'", [])
            .unwrap();
        assert_eq!(load_structure(c, 1).unwrap(), None);
    }

    #[test]
    fn odd_rows_are_left_out() {
        let lib = library();
        let c = lib.conn();
        crate::store::prepare(c).unwrap();
        c.execute_batch(
            "INSERT INTO cues(file_id, slot, kind, position_ms, name, color, manual) VALUES
                (1, 0, 'what', 1000, x'ff', -5, 'x'), (1, 1, 'drop', 'text', 'a', NULL, 1),
                (1, 2, 'drop', 9e999, 'a', NULL, 1), (1, 3, 'drop', -5, 'a', NULL, 1),
                (1, 99, 'drop', 1, 'a', NULL, 1), (1, -1, 'drop', 1, 'a', NULL, 1);
             INSERT INTO dropped_cues VALUES (1, 'what', 1), (1, 'drop', 'x');",
        )
        .unwrap();
        let cues = load(c, 1).unwrap();
        assert_eq!(shown(&cues), ["A cue 1*"]);
        assert!(cues.dropped.is_empty());
        for sections in ["main 1", "main x 2", "main 5 2", "what 1 2", "main NaN 2"] {
            store_structure(c, 1, &parts()).unwrap();
            c.execute("UPDATE structures SET sections = ?1", [sections])
                .unwrap();
            assert_eq!(load_structure(c, 1).unwrap(), None, "{sections}");
        }
    }

    #[test]
    fn automatic_cues_follow_a_moved_grid() {
        let lib = library();
        let c = lib.conn();
        crate::store::prepare(c).unwrap();
        let mut cues = found();
        cues.set(1, 100.0);
        let fresh = || {
            store(c, 1, &cues).unwrap();
            store_structure(c, 1, &parts()).unwrap();
        };
        fresh();
        // 120 BPM: a bar is two seconds.
        grid_moved(c, 1, Some((120.0, 0.0)), (120.0, 0.25)).unwrap();
        let after = load(c, 1).unwrap();
        assert_eq!(after.get(0).unwrap().at, 20.25);
        assert_eq!(after.get(1).unwrap().at, 100.0, "the user's own stays");
        let s = load_structure(c, 1).unwrap().unwrap();
        assert_eq!((s.sections[1].start, s.sections[1].end), (20.25, 300.125));
        // Another tempo: the parts need the sound.
        fresh();
        grid_moved(c, 1, Some((120.0, 0.0)), (128.0, 0.0)).unwrap();
        assert_eq!(load_structure(c, 1).unwrap(), None);
        assert_eq!(load(c, 1).unwrap().list().len(), 6);
    }
}
