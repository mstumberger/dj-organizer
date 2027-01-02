use std::collections::{HashMap, HashSet};

use dj_organizer_core::rusqlite::{Connection, Result};
use serde::{Deserialize, Serialize};

use crate::tags::by_track;

/// Which tracks a set may use. Empty: the whole library.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Sources {
    /// A track needs one of these tags, or all of them with `all`.
    pub tags: Vec<i64>,
    pub all: bool,
    /// A track with one of these is out, whatever else it has.
    pub not_tags: Vec<i64>,
    /// Only tracks of these playlists.
    pub playlists: Vec<i64>,
    /// Tracks of these playlists are used up.
    pub played: Vec<i64>,
}

/// Why a track cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Out {
    NotListed,
    /// A tag is asked for and it has none at all.
    Untagged,
    OtherTag,
    LeftOutTag,
    Played,
}

/// `Sources` with what the library says about them.
pub struct Filter<'a> {
    sources: &'a Sources,
    tags: HashMap<i64, Vec<i64>>,
    listed: HashSet<i64>,
    played: HashSet<i64>,
}

impl Sources {
    pub fn load(&self, conn: &Connection) -> Result<Filter<'_>> {
        let files = |lists: &[i64]| -> Result<HashSet<i64>> {
            let mut q =
                conn.prepare("SELECT file_id FROM playlist_items WHERE playlist_id = ?1")?;
            let mut all = HashSet::new();
            for list in lists {
                for id in q.query_map([list], |r| r.get(0))? {
                    all.insert(id?);
                }
            }
            Ok(all)
        };
        Ok(Filter {
            sources: self,
            tags: if self.tags.is_empty() && self.not_tags.is_empty() {
                HashMap::new()
            } else {
                by_track(conn)?
            },
            listed: files(&self.playlists)?,
            played: files(&self.played)?,
        })
    }
}

impl Filter<'_> {
    pub fn out(&self, file: i64) -> Option<Out> {
        let s = self.sources;
        let tags = self.tags.get(&file).map_or(&[][..], Vec::as_slice);
        if !s.playlists.is_empty() && !self.listed.contains(&file) {
            return Some(Out::NotListed);
        }
        if tags.iter().any(|t| s.not_tags.contains(t)) {
            return Some(Out::LeftOutTag);
        }
        if !s.tags.is_empty() {
            if tags.is_empty() {
                return Some(Out::Untagged);
            }
            let has = |t: &i64| tags.contains(t);
            let fits = if s.all {
                s.tags.iter().all(has)
            } else {
                s.tags.iter().any(has)
            };
            if !fits {
                return Some(Out::OtherTag);
            }
        }
        self.played.contains(&file).then_some(Out::Played)
    }
}
