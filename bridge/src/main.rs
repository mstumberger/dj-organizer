//! dj-organizer-cdj: writes a rekordbox-style stick with dj-usb-tkit.
//!
//! One JSON request on stdin; JSON lines on stdout: any number of
//! `{"event":"progress"}`, then exactly one `{"event":"result"}` or `{"event":"error"}`.
//! It is a program of its own because dj-usb-tkit is AGPL.

mod export;
mod grid;
mod read;

use std::{io::Write, path::PathBuf, process::ExitCode};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    /// Writes playlists to the stick, then answers what `read` answers.
    Export(ExportRequest),
    /// Reads `exportLibrary.db`. Writes nothing to the stick.
    Read { mount: PathBuf, data_dir: PathBuf },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportRequest {
    pub mount: PathBuf,
    /// Working data of dj-usb-tkit: never the folder of the user's own installation.
    pub data_dir: PathBuf,
    pub playlists: Vec<Playlist>,
    pub tracks: Vec<Track>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playlist {
    pub name: String,
    /// Positions in `ExportRequest::tracks`.
    pub tracks: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Track {
    pub path: PathBuf,
    pub bpm: f64,
    /// Classic name with sharps (`Am`, `F#`). Without one the detected key stays.
    pub key: Option<String>,
    /// The first downbeat, from the start of the decoded audio: encoder delay kept, the
    /// header frame of an MP3 not counted.
    /// Beat 1 of a bar on the players' timeline, on which the LAME header frame of an MP3 is
    /// 26 ms of silence. It is written as given.
    pub first_beat_ms: f64,
}

pub type Res<T> = Result<T, String>;

pub fn text<E: std::fmt::Display>(e: E) -> String {
    e.to_string()
}

fn emit(value: &Value) {
    let mut out = std::io::stdout().lock();
    // A closed pipe must not stop an export half way.
    let _ = writeln!(out, "{value}").and_then(|()| out.flush());
}

pub fn progress(step: &str, done: usize, total: usize, message: &str) {
    emit(
        &json!({"event": "progress", "step": step, "done": done, "total": total, "message": message}),
    );
}

fn run() -> Res<impl Serialize> {
    let request = serde_json::from_reader(std::io::stdin().lock()).map_err(text)?;
    match request {
        Request::Export(r) => {
            let warnings = export::export(&r)?;
            read::read(&r.mount, &r.data_dir, warnings)
        }
        Request::Read { mount, data_dir } => read::read(&mount, &data_dir, Vec::new()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(result) => {
            emit(&json!({"event": "result", "result": result}));
            ExitCode::SUCCESS
        }
        Err(message) => {
            emit(&json!({"event": "error", "message": message}));
            ExitCode::FAILURE
        }
    }
}
