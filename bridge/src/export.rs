use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::Path,
};

use backend::{
    atomic_write::atomic_write_bytes,
    error::BackendError,
    models::{
        AnalyzeNewTracksRequest, DeletePlaylistRequest, ExportPlaylistsToUsbRequest, ExportSource,
        ExportToUsbOptions, GetPlaylistTracksRequest, ImportM3uPlaylistsRequest,
        InitializeUsbRequest, RenamePlaylistRequest, SaveTrackAnalysisEditsRequest,
        SelectUsbRequest, WarningEntry,
    },
    service::{BackendService, usb::staging},
};

use crate::{
    ExportRequest, Playlist, Res, Track,
    cues::{Keeper, Kept},
    grid, progress, read, text,
};

const DATABASES: [&str; 2] = ["export.pdb", "exportLibrary.db"];

/// Writes the playlists. Other playlists, and tracks that leave a playlist, stay on the stick.
/// Returns warnings, and the cues of players that were kept.
pub fn export(req: &ExportRequest) -> Res<(Vec<String>, Vec<Kept>)> {
    check(req)?;
    let mount = utf8(&req.mount)?;
    prepare_databases_dir(&req.mount)?;
    fs::create_dir_all(&req.data_dir).map_err(text)?;
    let mut warnings = Vec::new();
    let mut cues = Keeper::look(&req.mount, &req.data_dir, &mut warnings)?;
    // Its copy of the stick's databases may be older than what `cues` wrote last time.
    let cache = req.data_dir.join("usb_cache");
    if cache.exists() {
        fs::remove_dir_all(&cache).map_err(text)?;
    }
    // Databases are changed in a local copy and replaced on the stick in one step.
    staging::init_cache_root(&req.data_dir);
    let service = BackendService::new(&req.data_dir).map_err(english)?;

    let playlist_ids = import(&service, req, &mut warnings)?;
    analyze(&service, req, &playlist_ids, &mut warnings)?;
    apply_grids(&service, req, &playlist_ids)?;

    service
        .initialize_usb(InitializeUsbRequest {
            usb_root: mount.clone(),
        })
        .map_err(english)?;
    let selected = service
        .select_usb(SelectUsbRequest {
            path: mount.clone(),
            device_id: None,
        })
        .map_err(english)?;
    if !selected.usb.valid {
        return Err(selected.usb.status_text);
    }
    let done = service
        .export_playlists_to_usb_with_progress(
            ExportPlaylistsToUsbRequest {
                usb_root: Some(mount),
                source: ExportSource::default(),
                playlist_ids,
                force_playlist_order: false,
                // Without pruning, this alone makes a playlist equal to ours.
                force_track_order: true,
                purge: false,
                options: Some(ExportToUsbOptions {
                    prune_stale: false,
                    // dj-organizer has already made its own backup.
                    backup_before_export: false,
                    ..ExportToUsbOptions::default()
                }),
            },
            |done, total, message: &str| {
                progress("export", done, total, backend::progress::split(message).0);
            },
        )
        .map_err(english)?;
    note(&mut warnings, done.warnings);
    if done.skipped_tracks > 0 {
        return Err(format!(
            "{} tracks were left out: {}",
            done.skipped_tracks,
            warnings.join("; ")
        ));
    }
    finish(req, &mut cues)?;
    Ok((warnings, cues.kept))
}

fn english(e: BackendError) -> String {
    e.english()
}

fn check(req: &ExportRequest) -> Res<()> {
    let mut names: Vec<String> = req
        .playlists
        .iter()
        .map(|p| p.name.to_lowercase())
        .collect();
    names.sort();
    if names.windows(2).any(|w| w[0] == w[1]) {
        return Err("two playlists have the same name".into());
    }
    if req.playlists.is_empty() {
        return Err("no playlists".into());
    }
    for p in &req.playlists {
        if p.name.trim() != p.name || p.name.is_empty() || p.tracks.is_empty() {
            return Err(format!("playlist {:?} has a bad name or no tracks", p.name));
        }
        if p.tracks.iter().any(|&t| t >= req.tracks.len()) {
            return Err(format!(
                "playlist {:?} names a track that was not sent",
                p.name
            ));
        }
    }
    for t in &req.tracks {
        let path = utf8(&t.path)?;
        if !t.path.is_absolute() || path.contains(['\n', '\r']) {
            return Err(format!("{path:?}: not a usable path"));
        }
        if !(t.bpm > 0.0 && t.bpm <= 655.0 && t.first_beat_ms >= 0.0 && t.first_beat_ms < 1e9) {
            return Err(format!("{path:?}: bad bpm or first beat"));
        }
        let slots: HashSet<u8> = t.cues.iter().map(|c| c.slot).collect();
        if slots.len() != t.cues.len()
            || slots.iter().any(|s| *s > 7)
            || t.cues.iter().any(|c| c.name.chars().any(char::is_control))
        {
            return Err(format!("{path:?}: bad cues"));
        }
    }
    Ok(())
}

fn utf8(path: &Path) -> Res<String> {
    let text = path
        .to_str()
        .ok_or_else(|| format!("{path:?}: name is not UTF-8"))?;
    Ok(text.to_owned())
}

/// A stick with only one database would get an empty second one, without its old playlists.
fn prepare_databases_dir(mount: &Path) -> Res<()> {
    if !mount.is_dir() {
        return Err(format!("{}: no such folder", mount.display()));
    }
    let dir = mount.join("PIONEER/rekordbox");
    let found = DATABASES.iter().filter(|n| dir.join(n).exists()).count();
    if found == 1 || mount.join(".PIONEER").exists() {
        return Err(
            "the stick has only a part of a rekordbox export; export it again with \
                    rekordbox or format it"
                .into(),
        );
    }
    Ok(())
}

fn note(warnings: &mut Vec<String>, entries: Vec<WarningEntry>) {
    warnings.extend(
        entries
            .into_iter()
            .filter(|w| w.level != "info")
            .map(|w| w.message),
    );
}

/// Makes the playlists in dj-usb-tkit's own library through its M3U import.
fn import(
    service: &BackendService,
    req: &ExportRequest,
    warnings: &mut Vec<String>,
) -> Res<Vec<String>> {
    for old in service.list_playlists().map_err(english)?.items {
        service
            .delete_playlist(DeletePlaylistRequest {
                playlist_id: old.id,
            })
            .map_err(english)?;
    }
    let dir = req.data_dir.join("lists");
    fs::create_dir_all(&dir).map_err(text)?;
    let mut ids = Vec::new();
    for (i, playlist) in req.playlists.iter().enumerate() {
        progress("import", i, req.playlists.len(), &playlist.name);
        let file = dir.join(format!("{i}.m3u8"));
        let mut list = String::from("#EXTM3U\n");
        for track in tracks(req, playlist) {
            list.push_str(&utf8(&track.path)?);
            list.push('\n');
        }
        fs::write(&file, list).map_err(text)?;
        let done = service
            .import_m3u_playlists(ImportM3uPlaylistsRequest {
                files: vec![utf8(&file)?],
            })
            .map_err(english)?;
        note(warnings, done.warnings);
        let [id] = done.playlist_ids.as_slice() else {
            return Err(format!(
                "playlist {:?}: {}",
                playlist.name, done.status_text
            ));
        };
        service
            .rename_playlist(RenamePlaylistRequest {
                playlist_id: id.clone(),
                name: playlist.name.clone(),
            })
            .map_err(english)?;
        ids.push(id.clone());
    }
    Ok(ids)
}

fn tracks<'a>(req: &'a ExportRequest, playlist: &'a Playlist) -> impl Iterator<Item = &'a Track> {
    playlist.tracks.iter().map(|&t| &req.tracks[t])
}

/// Their analysis is needed for waveforms and length; its bpm, key and grid are replaced after.
fn analyze(
    service: &BackendService,
    req: &ExportRequest,
    playlist_ids: &[String],
    warnings: &mut Vec<String>,
) -> Res<()> {
    let mut done = 0;
    let result = service
        .analyze_new_tracks_with_progress(
            AnalyzeNewTracksRequest {
                playlist_ids: playlist_ids.to_vec(),
                ..Default::default()
            },
            |p| {
                if p.track_ready {
                    done += 1;
                    progress("analyze", done, req.tracks.len(), "waveforms");
                }
            },
        )
        .map_err(english)?;
    note(warnings, result.warnings);
    if result.failed > 0 {
        return Err(format!(
            "{} tracks could not be read: {}",
            result.failed,
            warnings.join("; ")
        ));
    }
    Ok(())
}

fn apply_grids(service: &BackendService, req: &ExportRequest, playlist_ids: &[String]) -> Res<()> {
    for (id, playlist) in playlist_ids.iter().zip(&req.playlists) {
        let rows = service
            .get_playlist_tracks(GetPlaylistTracksRequest {
                playlist_id: id.clone(),
                ..Default::default()
            })
            .map_err(english)?
            .items;
        if rows.len() != playlist.tracks.len() {
            return Err(format!(
                "playlist {:?}: {} of {} tracks were taken",
                playlist.name,
                rows.len(),
                playlist.tracks.len()
            ));
        }
        for (row, track) in rows.iter().zip(tracks(req, playlist)) {
            if Path::new(&row.file_path) != track.path {
                return Err(format!("{:?} was taken as {:?}", track.path, row.file_path));
            }
            service
                .save_track_analysis_edits(SaveTrackAnalysisEditsRequest {
                    track_id: row.id.clone(),
                    first_beat_ms: Some(track.first_beat_ms.round() as u32),
                    cues: None,
                    bpm: Some(track.bpm),
                    key: track.key.clone(),
                })
                .map_err(|e| format!("{:?}: {}", track.path, english(e)))?;
        }
    }
    Ok(())
}

/// Corrects the beat numbers on the stick, see [`grid`], and puts the cues there.
fn finish(req: &ExportRequest, cues: &mut Keeper) -> Res<()> {
    let stick = read::read(&req.mount, &req.data_dir, Vec::new())?;
    let mut rows = BTreeMap::new();
    for playlist in &req.playlists {
        let written = stick
            .playlists
            .iter()
            .find(|p| !p.is_folder && p.name == playlist.name)
            .filter(|p| p.tracks.len() == playlist.tracks.len())
            .ok_or_else(|| format!("playlist {:?} is not complete on the stick", playlist.name))?;
        for (id, &track) in written.tracks.iter().zip(&playlist.tracks) {
            let row = stick.tracks.iter().find(|t| t.id == *id);
            rows.insert(track, row.ok_or("a playlist names a missing track")?);
        }
    }
    let with_cues = rows
        .iter()
        .map(|(&i, row)| (row.path.as_str(), req.tracks[i].cues.as_slice()));
    cues.announce(&req.mount, with_cues)?;
    for (&i, row) in &rows {
        let track = &req.tracks[i];
        let dat = read::on_stick(&req.mount, &row.analysis_path)?;
        let ext = dat.with_extension("EXT");
        let bytes = |p: &Path| fs::read(p).map_err(|e| format!("{}: {e}", p.display()));
        let (mut d, mut e) = (bytes(&dat)?, bytes(&ext)?);
        let old = (d.clone(), e.clone());
        grid::set_downbeat(&mut d, &mut e, track.first_beat_ms, track.bpm)
            .map_err(|e| format!("{}: {e}", dat.display()))?;
        cues.apply(i, &row.path, &track.cues, &mut d, &mut e);
        if (&d, &e) != (&old.0, &old.1) {
            atomic_write_bytes(&dat, &d).map_err(text)?;
            atomic_write_bytes(&ext, &e).map_err(text)?;
        }
    }
    cues.finish(&req.mount, &req.data_dir)
}
