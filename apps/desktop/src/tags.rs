//! Tags: the user's own, and those suggested from genres and folder names.

use std::collections::BTreeMap;

use dj_organizer_analysis as analysis;
use dj_organizer_core::rusqlite::{Connection, Transaction, TransactionBehavior};
use dj_organizer_tags as tags;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{App, lines, sets::shown, show_path};

/// Rows of one answer.
const PAGE: usize = 200;

#[derive(Deserialize)]
pub(crate) struct NameArgs {
    name: String,
}

#[derive(Deserialize)]
pub(crate) struct RenameArgs {
    id: i64,
    name: String,
}

#[derive(Deserialize)]
pub(crate) struct MergeArgs {
    from: i64,
    into: i64,
}

#[derive(Deserialize)]
pub(crate) struct TagArgs {
    id: i64,
}

#[derive(Deserialize)]
pub(crate) struct IdsArgs {
    ids: Vec<i64>,
}

#[derive(Deserialize)]
pub(crate) struct SetArgs {
    tag: i64,
    ids: Vec<i64>,
    on: bool,
}

#[derive(Deserialize)]
pub(crate) struct SettleArgs {
    tag: i64,
    /// All it is suggested for without.
    ids: Option<Vec<i64>>,
}

#[derive(Deserialize)]
#[serde(default)]
pub(crate) struct SearchArgs {
    search: String,
    /// Only tracks with this tag, or that it is suggested for.
    tag: Option<i64>,
    suggested: Option<i64>,
    untagged: bool,
    limit: usize,
}

impl Default for SearchArgs {
    fn default() -> Self {
        Self {
            search: String::new(),
            tag: None,
            suggested: None,
            untagged: false,
            limit: PAGE,
        }
    }
}

fn all(conn: &Connection) -> anyhow::Result<Value> {
    let rows: Vec<Value> = tags::list(conn)?
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": lines(&t.name),
                "own": t.own,
                "tracks": t.tracks,
                "suggested": t.suggested,
            })
        })
        .collect();
    Ok(json!(rows))
}

impl App {
    pub(crate) fn tags(&self) -> anyhow::Result<Value> {
        self.read()?.map_or(Ok(json!([])), |c| all(&c))
    }

    /// Saves one change, whole or not at all, and gives the tags as they are then.
    fn change_tags(
        &self,
        change: impl FnOnce(&Connection) -> Result<(), tags::TagError>,
    ) -> anyhow::Result<Value> {
        let _job = self.edit_job()?;
        let lib = self.job_library()?;
        let tx = Transaction::new_unchecked(lib.conn(), TransactionBehavior::Immediate)?;
        change(&tx)?;
        tx.commit()?;
        all(lib.conn())
    }

    pub(crate) fn tag_create(&self, a: NameArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::create(c, &a.name).map(drop))
    }

    pub(crate) fn tag_rename(&self, a: RenameArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::rename(c, a.id, &a.name))
    }

    pub(crate) fn tag_merge(&self, a: MergeArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::merge(c, a.from, a.into))
    }

    pub(crate) fn tag_delete(&self, a: TagArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::delete(c, a.id))
    }

    pub(crate) fn tag_set(&self, a: SetArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::set(c, &a.ids, a.tag, a.on))
    }

    pub(crate) fn tag_accept(&self, a: SettleArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::accept(c, a.tag, a.ids.as_deref()).map(drop))
    }

    pub(crate) fn tag_refuse(&self, a: SettleArgs) -> anyhow::Result<Value> {
        self.change_tags(|c| tags::refuse(c, a.tag, a.ids.as_deref()).map(drop))
    }

    pub(crate) fn tag_suggest(&self) -> anyhow::Result<Value> {
        let _job = self.edit_job()?;
        let lib = self.job_library()?;
        tags::suggest(lib.conn(), &self.layout())?;
        all(lib.conn())
    }

    /// For each tag, how many of these tracks have it and for how many it is only suggested.
    pub(crate) fn tags_of(&self, a: IdsArgs) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!({}));
        };
        let mut found: BTreeMap<i64, (usize, usize)> = BTreeMap::new();
        for id in a.ids {
            for t in tags::of(&conn, id)? {
                let n = found.entry(t.tag).or_default();
                *(if t.suggested { &mut n.1 } else { &mut n.0 }) += 1;
            }
        }
        let rows = found
            .into_iter()
            .map(|(tag, (has, maybe))| (tag.to_string(), json!({"has": has, "suggested": maybe})))
            .collect();
        Ok(Value::Object(rows))
    }

    /// Tracks with their tags, to give tags by hand.
    pub(crate) fn tag_tracks(&self, a: SearchArgs) -> anyhow::Result<Value> {
        let Some(conn) = self.read()? else {
            return Ok(json!({"total": 0, "rows": []}));
        };
        let words: Vec<String> = a.search.split_whitespace().map(str::to_lowercase).collect();
        let accepted = tags::by_track(&conn)?;
        let open = a.suggested.map(|t| tags::suggested(&conn, t)).transpose()?;
        let mut found = analysis::load_tracks(&conn, None)?;
        found.retain(|t| {
            let has = accepted.get(&t.id);
            let text = || {
                let path = t.path.to_string_lossy();
                format!("{} {} {path}", t.artist, t.title).to_lowercase()
            };
            (!a.untagged || has.is_none())
                && a.tag
                    .is_none_or(|tag| has.is_some_and(|h| h.contains(&tag)))
                && open.as_ref().is_none_or(|o| o.binary_search(&t.id).is_ok())
                && (words.is_empty() || {
                    let text = text();
                    words.iter().all(|w| text.contains(w))
                })
        });
        let total = found.len();
        let mut rows = Vec::new();
        for t in found.iter().take(a.limit.min(PAGE)) {
            let tags: Vec<Value> = tags::of(&conn, t.id)?
                .iter()
                .map(|x| json!({"id": x.tag, "suggested": x.suggested}))
                .collect();
            rows.push(json!({
                "id": t.id,
                "name": shown(t).to_string(),
                "folder": t.path.parent().map(show_path),
                "tags": tags,
            }));
        }
        Ok(json!({"total": total, "rows": rows}))
    }
}
