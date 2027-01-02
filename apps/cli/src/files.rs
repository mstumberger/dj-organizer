//! A playlist as plain files in a new folder, for other programs.

use std::{
    io::{IsTerminal, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, ensure};
use clap::Subcommand;
use dj_organizer_core::{MasterLayout, paths, rusqlite::params};
use dj_organizer_dedupe::{Session, playlists};
use dj_organizer_export::{
    folder::{self, FAT32_MAX, Options, Volume},
    names::{printable, printable_path},
};
use dj_organizer_usb::mounts;

#[derive(Subcommand)]
pub enum Command {
    /// Copy a playlist into a new folder as plain music files. Never changes the library's files.
    Files {
        playlist: String,
        /// The folder the new one is made in.
        #[arg(long, value_name = "FOLDER")]
        to: PathBuf,
        /// Add an .m3u8 that rekordbox imports, and leave out what it cannot read.
        #[arg(long)]
        rekordbox: bool,
        /// Keep the names free of their place in the list.
        #[arg(long)]
        no_numbers: bool,
        /// The new folder as the rekordbox computer sees it, for example E:\Friday.
        #[arg(long, value_name = "PATH", requires = "rekordbox")]
        there: Option<String>,
    },
}

/// Only Linux says here which file system a folder is on.
fn volume(to: &Path) -> anyhow::Result<Volume> {
    #[cfg(unix)]
    let fat32 = mounts::read()?
        .iter()
        .filter(|m| to.starts_with(&m.path))
        // Of two at one place the later one is on top, and is the one taken here.
        .max_by_key(|m| m.path.as_os_str().len())
        .is_some_and(|m| m.filesystem == "vfat");
    #[cfg(windows)]
    let fat32 = false;
    Ok(Volume {
        free: mounts::space(to)?.free,
        max_file: fat32.then_some(FAT32_MAX),
    })
}

pub fn run(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    // Errors name files; their names must not reach the terminal raw.
    execute(layout, command).map_err(|e| {
        let lines: Vec<String> = format!("{e:#}").lines().map(printable).collect();
        anyhow::anyhow!(lines.join("\n"))
    })
}

fn execute(layout: &MasterLayout, command: Command) -> anyhow::Result<()> {
    let Command::Files {
        playlist,
        to,
        rekordbox,
        no_numbers,
        there,
    } = command;
    ensure!(
        layout.database().is_file(),
        "There is no library in {}",
        layout.root().display()
    );
    let s = Session::open(layout)?;
    for note in &s.recovered {
        println!("Note: {}", printable(note));
    }
    let conn = s.lib.conn();
    let list = playlists::list(conn)?
        .into_iter()
        .find(|l| l.name == playlist)
        .with_context(|| format!("there is no playlist {playlist}"))?;
    let ids = conn
        .prepare("SELECT file_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")?
        .query_map(params![list.id], |r| r.get(0))?
        .collect::<Result<Vec<i64>, _>>()?;
    let to = std::path::absolute(paths::given(to))?;
    let options = Options {
        name: &list.name,
        to: &to,
        rekordbox,
        numbered: !no_numbers,
        there: there.as_deref(),
    };
    let shown = std::io::stderr().is_terminal();
    let mut at = None;
    let done = folder::write(
        &folder::tracks(conn, &ids)?,
        &options,
        volume,
        &mut |done, total| {
            if shown && at != Some(done) {
                at = Some(done);
                eprint!("\rCopying: {done} of {total}");
                let _ = std::io::stderr().flush();
            }
            true
        },
    );
    if shown {
        eprintln!();
    }
    let done = done?.context("stopped")?;
    println!("{} files in {}", done.files, printable_path(&done.folder));
    for warning in &done.warnings {
        println!("Warning: {}", printable(warning));
    }
    for left in &done.left {
        println!(
            "Left out: {}: {}",
            printable(&left.name),
            printable(&left.why)
        );
    }
    if let Some(list) = &done.list {
        let name = list.file_name().unwrap_or_default();
        println!(
            "In rekordbox: turn on Auto Analysis, then File > Import > Import Playlist, and choose {}.",
            printable_path(Path::new(name))
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use dj_organizer_core::paths::path_bytes;

    use super::*;

    #[test]
    fn a_playlist_becomes_a_folder() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let layout = MasterLayout::new(root.join("DJ"));
        fs::create_dir(layout.root()).unwrap();
        let song = root.join("song.mp3");
        fs::write(&song, "music").unwrap();
        {
            let s = Session::open(&layout).unwrap();
            let conn = s.lib.conn();
            conn.execute(
                "INSERT INTO files(id, path, size, mtime_ns, artist, title) VALUES (1, ?1, 5, 1, 'A', 'B')",
                params![path_bytes(&song)],
            )
            .unwrap();
            conn.execute("INSERT INTO playlists(id, name) VALUES (1, 'Friday')", [])
                .unwrap();
            conn.execute(
                "INSERT INTO playlist_items(playlist_id, position, file_id) VALUES (1, 1, 1)",
                [],
            )
            .unwrap();
        }
        let ask = |playlist: &str| Command::Files {
            playlist: playlist.into(),
            to: root.clone(),
            rekordbox: true,
            no_numbers: false,
            there: None,
        };
        run(&layout, ask("Friday")).unwrap();
        assert_eq!(
            fs::read(root.join("Friday/01 - A - B.mp3")).unwrap(),
            b"music"
        );
        assert_eq!(
            fs::read_to_string(root.join("Friday/Friday.m3u8")).unwrap(),
            "#EXTM3U\n#EXTINF:-1,A - B\n01 - A - B.mp3\n"
        );
        let why = run(&layout, ask("Monday")).unwrap_err().to_string();
        assert!(why.contains("no playlist Monday"), "{why}");
    }
}
