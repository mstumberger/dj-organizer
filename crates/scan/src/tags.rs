use std::{
    fs::File,
    io::{BufReader, Seek},
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
};

use lofty::{
    config::ParseOptions,
    file::{AudioFile, FileType, TaggedFileExt},
    mp4::{Mp4Codec, Mp4File},
    probe::Probe,
    tag::{Accessor, Tag},
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub duration_ms: Option<i64>,
    pub codec: Option<String>,
    pub lossless: Option<bool>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate: Option<u32>,
    pub artist: Option<String>,
    pub title: Option<String>,
    pub album: Option<String>,
    pub genre: Option<String>,
}

/// Reads tags and format. The parser sees untrusted bytes, so a panic in it is one bad file, not the end.
pub fn read(file: &File, path: &Path) -> Result<Tags, String> {
    catch_unwind(AssertUnwindSafe(|| parse(file, path)))
        .unwrap_or_else(|_| Err("the tag parser crashed on this file".into()))
}

fn parse(mut file: &File, path: &Path) -> Result<Tags, String> {
    let text = |e: &dyn std::fmt::Display| e.to_string();
    let options = ParseOptions::new().read_cover_art(false);
    let mut probe = Probe::new(BufReader::new(file))
        .guess_file_type()
        .map_err(|e| text(&e))?;
    if probe.file_type().is_none() {
        let by_name = FileType::from_path(path).ok_or("unknown format")?;
        probe = probe.set_file_type(by_name);
    }
    let kind = probe.file_type();
    let tagged = probe.options(options).read().map_err(|e| text(&e))?;
    let p = tagged.properties();

    let (codec, lossless) = match kind {
        Some(FileType::Mp4) => {
            file.rewind().map_err(|e| text(&e))?;
            let mp4 = Mp4File::read_from(
                &mut BufReader::new(file),
                ParseOptions::new().read_tags(false),
            )
            .map_err(|e| text(&e))?;
            match mp4.properties().codec() {
                Some(Mp4Codec::ALAC) => ("alac".into(), true),
                Some(Mp4Codec::FLAC) => ("flac".into(), true),
                Some(c) => (format!("{c:?}").to_lowercase(), false),
                None => ("mp4".into(), false),
            }
        }
        Some(FileType::Mpeg) => ("mp3".into(), false),
        Some(k) => (
            format!("{k:?}").to_lowercase(),
            matches!(
                k,
                FileType::Flac | FileType::Wav | FileType::Aiff | FileType::Ape | FileType::WavPack
            ),
        ),
        None => return Err("unknown format".into()),
    };

    let first = |get: fn(&Tag) -> Option<std::borrow::Cow<'_, str>>| {
        tagged
            .primary_tag()
            .into_iter()
            .chain(tagged.tags())
            .filter_map(get)
            .map(|s| {
                s.trim_matches(|c: char| c.is_whitespace() || c == '\0')
                    .to_owned()
            })
            .find(|s| !s.is_empty())
    };
    let ms = i64::try_from(p.duration().as_millis()).unwrap_or(0);
    Ok(Tags {
        duration_ms: (ms > 0).then_some(ms),
        codec: Some(codec),
        lossless: Some(lossless),
        bitrate_kbps: p.audio_bitrate().or(p.overall_bitrate()),
        sample_rate: p.sample_rate(),
        artist: first(Accessor::artist),
        title: first(Accessor::title),
        album: first(Accessor::album),
        genre: first(Accessor::genre),
    })
}
