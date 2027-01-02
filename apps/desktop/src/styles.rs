//! The styles of the tracks, from the user's own tags and the genres in the files, and how much power a
//! track has among those of its style.

use std::collections::{HashMap, HashSet};

use dj_organizer_analysis as analysis;
use dj_organizer_core::rusqlite::Connection;
use dj_organizer_tags as tags;
use serde_json::{Value, json};

/// A style needs so many analysed tracks for a rank of its own; the others are ranked among all tracks.
const ENOUGH: usize = 20;
/// Rarer ones are not offered.
const OFFERED: usize = 5;

/// "Hard Techno", "hardtechno" and "HARD-TECHNO" are one style.
fn squash(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub(crate) struct Styles {
    /// The styles of a track, the user's tags first.
    of: HashMap<i64, Vec<String>>,
    /// Every spelling with its number of tracks.
    names: HashMap<String, HashMap<String, usize>>,
}

impl Styles {
    pub fn read(conn: &Connection) -> anyhow::Result<Self> {
        let mut found: HashMap<i64, Vec<String>> = HashMap::new();
        let names: HashMap<i64, String> = tags::list(conn)?
            .into_iter()
            .map(|t| (t.id, t.name))
            .collect();
        for (file, own) in tags::by_track(conn)? {
            let own = own.iter().filter_map(|t| names.get(t).cloned());
            found.entry(file).or_default().extend(own);
        }
        let mut q = conn.prepare(
            "SELECT id, genre FROM files WHERE state = 'present' AND skip_reason IS NULL AND genre IS NOT NULL",
        )?;
        let mut rows = q.query([])?;
        while let Some(r) = rows.next()? {
            let genre: String = r.get(1)?;
            found
                .entry(r.get(0)?)
                .or_default()
                .extend(tags::genres(&genre));
        }
        let mut styles = Self {
            of: HashMap::new(),
            names: HashMap::new(),
        };
        for (file, names) in found {
            let mut seen = HashSet::new();
            for name in names {
                let style = squash(&name);
                if style.is_empty() || !seen.insert(style.clone()) {
                    continue;
                }
                let spelled = styles.names.entry(style.clone()).or_default();
                *spelled.entry(name).or_default() += 1;
                styles.of.entry(file).or_default().push(style);
            }
        }
        Ok(styles)
    }

    pub fn has(&self, file: i64, style: &str) -> bool {
        self.of
            .get(&file)
            .is_some_and(|all| all.iter().any(|s| s == style))
    }

    /// For the choice on the page, the biggest first.
    pub fn list(&self) -> Value {
        let mut all: Vec<(usize, &str, &str)> = self
            .names
            .iter()
            .filter_map(|(style, spelled)| {
                let name = spelled.iter().max_by_key(|(name, n)| (**n, *name))?.0;
                Some((spelled.values().sum(), name.as_str(), style.as_str()))
            })
            .filter(|s| s.0 >= OFFERED)
            .collect();
        all.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
        json!(
            all.iter()
                .map(|(tracks, name, style)| json!({"id": style, "name": name, "tracks": tracks}))
                .collect::<Vec<_>>()
        )
    }

    /// 1 to 10 for every analysed track: among the tracks of `style`, or without one among those of
    /// its own.
    pub fn power(&self, conn: &Connection, style: &str) -> anyhow::Result<HashMap<i64, i64>> {
        let tracks: Vec<(i64, f64)> = analysis::load_tracks(conn, None)?
            .into_iter()
            .filter_map(|t| Some((t.id, t.energy?)))
            .collect();
        let mut groups: HashMap<&str, Vec<f64>> = HashMap::new();
        for &(id, power) in &tracks {
            groups.entry("").or_default().push(power);
            for s in self.of.get(&id).into_iter().flatten() {
                groups.entry(s).or_default().push(power);
            }
        }
        groups.values_mut().for_each(|g| g.sort_by(f64::total_cmp));
        let mut ranks = HashMap::new();
        for (id, power) in tracks {
            let group = if style.is_empty() {
                self.of
                    .get(&id)
                    .into_iter()
                    .flatten()
                    .map(String::as_str)
                    .find(|s| groups[s].len() >= ENOUGH)
                    .unwrap_or("")
            } else if self.has(id, style) {
                style
            } else {
                continue;
            };
            let all = &groups[group];
            let below = all.partition_point(|&p| p < power);
            let rank = below as f64 / (all.len() - 1).max(1) as f64;
            ranks.insert(id, 1 + (9.0 * rank).round() as i64);
        }
        Ok(ranks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dj_organizer_core::{Library, rusqlite::params};

    #[test]
    fn a_track_is_ranked_among_its_style_whatever_its_volume() {
        let lib = Library::open_in_memory().unwrap();
        let conn = lib.conn();
        analysis::prepare(conn).unwrap();
        let add = |id: i64, genre: &str, volume: f64, bpm: f64| {
            let wave: Vec<u8> = (0..300)
                .flat_map(|i| [200.0, if i % 8 == 0 { 90.0 } else { 190.0 }, 100.0, 120.0])
                .map(|level| (level * volume) as u8)
                .collect();
            conn.execute(
                "INSERT INTO files(id, path, size, mtime_ns, state, genre) VALUES (?1, ?2, 1, 1, 'present', ?3)",
                params![id, format!("/{id}.mp3").into_bytes(), genre],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO analysis(file_id, bpm, energy, engine) VALUES (?1, ?2, 0.5, 'x')",
                params![id, bpm],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO waveforms(file_id, columns) VALUES (?1, ?2)",
                params![id, wave],
            )
            .unwrap();
        };
        for i in 0..21 {
            let spelled = ["Hard Techno", "hardtechno", "Hard-Techno; Schranz"][i as usize % 3];
            // The faster, the quieter.
            add(i + 1, spelled, 1.0 - i as f64 / 50.0, 140.0 + i as f64);
            add(i + 101, "Minimal", 1.0, 110.0 + i as f64);
        }
        let styles = Styles::read(conn).unwrap();
        let list = styles.list();
        let hard = list
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "hardtechno");
        assert_eq!(hard.unwrap()["tracks"], 21);
        let own = styles.power(conn, "").unwrap();
        // Both styles use the whole scale.
        assert_eq!([own[&1], own[&21], own[&101], own[&121]], [1, 10, 1, 10]);
        let hard = styles.power(conn, "hardtechno").unwrap();
        assert_eq!((hard.len(), hard[&1], hard[&21]), (21, 1, 10));
    }
}
