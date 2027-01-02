use std::collections::HashMap;

use dj_organizer_core::rusqlite::{Connection, OptionalExtension, Result as SqlResult, params};
use dj_organizer_export::names::{fold, printable};

use crate::{TagError, input, ready};

const LONGEST: usize = 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Tag {
    pub id: i64,
    pub name: String,
    /// The user made or accepted it.
    pub own: bool,
    /// Tracks that have it.
    pub tracks: i64,
    /// Tracks it is only suggested for.
    pub suggested: i64,
}

/// Names that differ only in case, spaces, `-` or `_` are the same tag.
pub(crate) fn key(name: &str) -> String {
    fold(&name.replace(['-', '_'], " "))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A name fit for a tag, or None. Text of tags and folders comes in here.
pub fn clean_name(text: &str) -> Option<String> {
    let name = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let fits = !key(&name).is_empty()
        && name.chars().count() <= LONGEST
        && printable(&name) == name
        && name.chars().any(char::is_alphanumeric);
    fits.then_some(name)
}

fn checked(name: &str) -> Result<String, TagError> {
    clean_name(name).map_or_else(
        || {
            input(format!(
                "A tag needs a name of 1 to {LONGEST} letters or digits."
            ))
        },
        Ok,
    )
}

pub fn list(conn: &Connection) -> SqlResult<Vec<Tag>> {
    if !ready(conn)? {
        return Ok(Vec::new());
    }
    let present = "SELECT count(*) FROM track_tags t JOIN files f ON f.id = t.file_id
                   WHERE t.tag_id = tags.id AND f.state = 'present' AND f.skip_reason IS NULL";
    let mut tags = conn
        .prepare(&format!(
            "SELECT id, name, own, ({present} AND t.source = 'manual'), ({present} AND t.source = 'suggested')
             FROM tags"
        ))?
        .query_map([], |r| {
            Ok(Tag {
                id: r.get(0)?,
                name: r.get(1)?,
                own: r.get(2)?,
                tracks: r.get(3)?,
                suggested: r.get(4)?,
            })
        })?
        .collect::<SqlResult<Vec<_>>>()?;
    tags.sort_by_cached_key(|t| fold(&t.name));
    Ok(tags)
}

/// The tag with this name, or the one it was renamed to or merged into.
pub fn find(conn: &Connection, name: &str) -> SqlResult<Option<i64>> {
    if !ready(conn)? {
        return Ok(None);
    }
    conn.query_row(
        "SELECT id FROM tags WHERE folded = ?1 UNION ALL
         SELECT tag_id FROM tag_names WHERE folded = ?1 AND tag_id IS NOT NULL LIMIT 1",
        [key(name)],
        |r| r.get(0),
    )
    .optional()
}

fn known(conn: &Connection, id: i64) -> Result<String, TagError> {
    conn.query_row("SELECT name FROM tags WHERE id = ?1", [id], |r| r.get(0))
        .optional()?
        .map_or_else(|| input("This tag does not exist any more."), Ok)
}

/// Gives the id. A tag that was only suggested so far becomes the user's own.
pub fn create(conn: &Connection, name: &str) -> Result<i64, TagError> {
    let name = checked(name)?;
    let folded = key(&name);
    let taken: Option<bool> = conn
        .query_row("SELECT own FROM tags WHERE folded = ?1", [&folded], |r| {
            r.get(0)
        })
        .optional()?;
    if taken == Some(true) {
        return input(format!("There is a tag {name} already."));
    }
    conn.execute("DELETE FROM tag_names WHERE folded = ?1", [&folded])?;
    Ok(conn.query_row(
        "INSERT INTO tags(name, folded, own) VALUES (?1, ?2, 1)
         ON CONFLICT(folded) DO UPDATE SET name = excluded.name, own = 1 RETURNING id",
        params![name, folded],
        |r| r.get(0),
    )?)
}

/// Music that carries the old name in its genre is suggested the new one.
pub fn rename(conn: &Connection, id: i64, name: &str) -> Result<(), TagError> {
    let old = known(conn, id)?;
    let name = checked(name)?;
    let folded = key(&name);
    let other: Option<i64> = conn
        .query_row(
            "SELECT id FROM tags WHERE folded = ?1 AND id <> ?2",
            params![folded, id],
            |r| r.get(0),
        )
        .optional()?;
    if other.is_some() {
        return input(format!(
            "There is a tag {name} already. Merge the two instead."
        ));
    }
    conn.execute("DELETE FROM tag_names WHERE folded = ?1", [&folded])?;
    conn.execute(
        "UPDATE tags SET name = ?2, folded = ?3, own = 1 WHERE id = ?1",
        params![id, name, folded],
    )?;
    if key(&old) != folded {
        lead(conn, &key(&old), Some(id))?;
    }
    Ok(())
}

fn lead(conn: &Connection, folded: &str, to: Option<i64>) -> SqlResult<()> {
    conn.execute(
        "INSERT OR REPLACE INTO tag_names(folded, tag_id) VALUES (?1, ?2)",
        params![folded, to],
    )?;
    Ok(())
}

/// When a track has a tag twice, the user's own word wins over a refusal, and a refusal over a suggestion.
const STRONGER: &str = "DO UPDATE SET source = excluded.source
    WHERE CASE excluded.source WHEN 'manual' THEN 2 WHEN 'refused' THEN 1 ELSE 0 END
        > CASE source WHEN 'manual' THEN 2 WHEN 'refused' THEN 1 ELSE 0 END";

/// Every track of `from` gets `into`, and `from` is gone.
pub fn merge(conn: &Connection, from: i64, into: i64) -> Result<(), TagError> {
    if from == into {
        return input("Choose two different tags to merge.");
    }
    let old = known(conn, from)?;
    known(conn, into)?;
    conn.execute(
        &format!(
            "INSERT INTO track_tags(file_id, tag_id, source)
             SELECT file_id, ?2, source FROM track_tags WHERE tag_id = ?1
             ON CONFLICT(file_id, tag_id) {STRONGER}"
        ),
        [from, into],
    )?;
    conn.execute(
        "UPDATE tag_names SET tag_id = ?2 WHERE tag_id = ?1",
        [from, into],
    )?;
    conn.execute("DELETE FROM tags WHERE id = ?1", [from])?;
    conn.execute("UPDATE tags SET own = 1 WHERE id = ?1", [into])?;
    lead(conn, &key(&old), Some(into))?;
    Ok(())
}

/// Takes it off every track. It is not suggested again until the user makes a tag of this name.
pub fn delete(conn: &Connection, id: i64) -> Result<(), TagError> {
    let name = known(conn, id)?;
    conn.execute("DELETE FROM tags WHERE id = ?1", [id])?;
    lead(conn, &key(&name), None)?;
    Ok(())
}

/// Gives tracks a tag or takes it off. Taken off, it is not suggested for them again.
pub fn set(conn: &Connection, files: &[i64], tag: i64, on: bool) -> Result<(), TagError> {
    known(conn, tag)?;
    let mut present = conn.prepare("SELECT EXISTS(SELECT 1 FROM files WHERE id = ?1)")?;
    let mut q = conn.prepare(
        "INSERT INTO track_tags(file_id, tag_id, source) VALUES (?1, ?2, ?3)
         ON CONFLICT(file_id, tag_id) DO UPDATE SET source = excluded.source",
    )?;
    for &file in files {
        if !present.query_row([file], |r| r.get(0))? {
            return input("A track is not in the library any more.");
        }
        q.execute(params![file, tag, if on { "manual" } else { "refused" }])?;
    }
    if on {
        conn.execute("UPDATE tags SET own = 1 WHERE id = ?1", [tag])?;
    }
    Ok(())
}

/// Turns suggestions of one tag into real ones: for `files`, or for all it is suggested for.
pub fn accept(conn: &Connection, tag: i64, files: Option<&[i64]>) -> Result<usize, TagError> {
    let n = settle(conn, tag, files, "manual")?;
    conn.execute("UPDATE tags SET own = 1 WHERE id = ?1", [tag])?;
    Ok(n)
}

pub fn refuse(conn: &Connection, tag: i64, files: Option<&[i64]>) -> Result<usize, TagError> {
    settle(conn, tag, files, "refused")
}

fn settle(conn: &Connection, tag: i64, files: Option<&[i64]>, to: &str) -> Result<usize, TagError> {
    known(conn, tag)?;
    let sql = "UPDATE track_tags SET source = ?2 WHERE tag_id = ?1 AND source = 'suggested'";
    let Some(files) = files else {
        return Ok(conn.execute(sql, params![tag, to])?);
    };
    let mut q = conn.prepare(&format!("{sql} AND file_id = ?3"))?;
    let mut n = 0;
    for file in files {
        n += q.execute(params![tag, to, file])?;
    }
    Ok(n)
}

/// Tracks a tag is suggested for.
pub fn suggested(conn: &Connection, tag: i64) -> SqlResult<Vec<i64>> {
    if !ready(conn)? {
        return Ok(Vec::new());
    }
    conn.prepare("SELECT file_id FROM track_tags WHERE tag_id = ?1 AND source = 'suggested' ORDER BY file_id")?
        .query_map([tag], |r| r.get(0))?
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tagged {
    pub tag: i64,
    /// Not accepted yet.
    pub suggested: bool,
}

/// What one track is tagged with or could be.
pub fn of(conn: &Connection, file: i64) -> SqlResult<Vec<Tagged>> {
    if !ready(conn)? {
        return Ok(Vec::new());
    }
    conn.prepare_cached(
        "SELECT tag_id, source = 'suggested' FROM track_tags WHERE file_id = ?1 AND source <> 'refused' ORDER BY tag_id",
    )?
    .query_map([file], |r| {
        Ok(Tagged {
            tag: r.get(0)?,
            suggested: r.get(1)?,
        })
    })?
    .collect()
}

/// The accepted tags of every track that has any.
pub fn by_track(conn: &Connection) -> SqlResult<HashMap<i64, Vec<i64>>> {
    let mut all: HashMap<i64, Vec<i64>> = HashMap::new();
    if !ready(conn)? {
        return Ok(all);
    }
    let mut q = conn.prepare("SELECT file_id, tag_id FROM track_tags WHERE source = 'manual'")?;
    let mut rows = q.query([])?;
    while let Some(r) = rows.next()? {
        all.entry(r.get(0)?).or_default().push(r.get(1)?);
    }
    Ok(all)
}

/// A copy was replaced by `keeper`: the keeper gets its tags and its place in saved sets.
pub fn follow(conn: &Connection, copy: i64, keeper: i64) -> SqlResult<()> {
    if !ready(conn)? {
        return Ok(());
    }
    conn.execute(
        &format!(
            "INSERT INTO track_tags(file_id, tag_id, source)
             SELECT ?2, tag_id, source FROM track_tags WHERE file_id = ?1
             ON CONFLICT(file_id, tag_id) {STRONGER}"
        ),
        [copy, keeper],
    )?;
    conn.execute(
        "DELETE FROM set_slots WHERE file_id = ?1
         AND playlist_id IN (SELECT playlist_id FROM set_slots WHERE file_id = ?2)",
        [copy, keeper],
    )?;
    conn.execute(
        "UPDATE set_slots SET file_id = ?2 WHERE file_id = ?1",
        [copy, keeper],
    )?;
    Ok(())
}
