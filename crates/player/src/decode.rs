//! A whole file into memory. The file is closed when this returns.

use std::{
    fs::File,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

use symphonia::core::{
    codecs::{CodecParameters, audio::AudioDecoderOptions},
    errors::Error,
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

use crate::track::MAX_FRAMES;

pub struct Decoded {
    /// Left and right.
    pub frames: Vec<[i16; 2]>,
    pub rate: u32,
    /// The track is longer than what is kept.
    pub cut: bool,
}

/// `stop` ends a long decode early, with an error.
pub fn decode(path: &Path, stop: &AtomicBool) -> Result<Decoded, String> {
    // A decoder panic on a broken file must not reach the window.
    catch_unwind(AssertUnwindSafe(|| read(path, stop, MAX_FRAMES)))
        .unwrap_or_else(|_| Err("the decoder crashed on this file".into()))
}

fn read(path: &Path, stop: &AtomicBool, most: usize) -> Result<Decoded, String> {
    let file = File::open(path).map_err(|e| format!("the file cannot be opened: {e}"))?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(
            &hint,
            MediaSourceStream::new(Box::new(file), Default::default()),
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| format!("the file is not music this program can read: {e}"))?;
    let track = format
        .first_track_known_codec(TrackType::Audio)
        .ok_or("the file has no sound in it")?;
    let id = track.id;
    let Some(CodecParameters::Audio(params)) = track.codec_params.clone() else {
        return Err("the file has no sound in it".into());
    };
    let mut frames: Vec<[i16; 2]> = Vec::new();
    // The length comes from the file, so it is only believed up to the limit.
    let expected = usize::try_from(track.num_frames.unwrap_or(0)).unwrap_or(usize::MAX);
    frames
        .try_reserve_exact(expected.saturating_add(8192).min(most))
        .map_err(|_| "there is not enough memory for this track")?;
    // Gapless off, as in the analyser: the grid counts from the encoder's first sample.
    let mut decoder = symphonia::default::get_codecs()
        .make_audio_decoder(&params, &AudioDecoderOptions::default().gapless(false))
        .map_err(|e| format!("this kind of sound cannot be decoded: {e}"))?;
    let mut rate = None;
    let mut packet_frames = 0;
    let mut samples: Vec<f32> = Vec::new();
    let mut cut = false;
    while !cut {
        if stop.load(Ordering::Relaxed) {
            return Err("stopped".into());
        }
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) => break,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("reading failed: {e}")),
        };
        if packet.track_id != id {
            continue;
        }
        match decoder.decode(&packet) {
            Ok(sound) => {
                let found = sound.spec().rate();
                if *rate.get_or_insert(found) != found {
                    return Err("the sample rate changes inside the file".into());
                }
                let channels = sound.spec().channels().count().max(1);
                sound.copy_to_vec_interleaved(&mut samples);
                packet_frames = sound.frames();
                frames.extend(samples.chunks_exact(channels).map(|c| {
                    let int = |s: f32| (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                    [int(c[0]), int(c[usize::from(channels > 1)])]
                }));
            }
            // A broken packet becomes silence, so that later beats stay in place.
            Err(Error::DecodeError(_) | Error::IoError(_)) => {
                frames.resize(frames.len() + packet_frames, [0; 2]);
            }
            Err(e) => return Err(format!("decoding failed: {e}")),
        }
        cut = frames.len() > most;
    }
    frames.truncate(most);
    frames.shrink_to_fit();
    let rate = rate.ok_or("the file has no sound in it")?;
    if !(8_000..=192_000).contains(&rate) {
        return Err(format!("a sample rate of {rate} Hz is not supported"));
    }
    Ok(Decoded { frames, rate, cut })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(channels: u16, rate: u32, samples: &[i16]) -> Vec<u8> {
        let bytes = samples.len() as u32 * 2;
        let mut out = b"RIFF".to_vec();
        out.extend((36 + bytes).to_le_bytes());
        out.extend(b"WAVEfmt \x10\0\0\0\x01\0");
        out.extend(channels.to_le_bytes());
        out.extend(rate.to_le_bytes());
        out.extend((rate * u32::from(channels) * 2).to_le_bytes());
        out.extend((channels * 2).to_le_bytes());
        out.extend(b"\x10\0data");
        out.extend(bytes.to_le_bytes());
        out.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        out
    }

    #[test]
    fn mono_and_stereo_become_two_channels_and_long_files_are_cut() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let run = |most| read(&path, &AtomicBool::new(false), most).unwrap();
        let samples: Vec<i16> = (0..20_000).map(|i| (i % 7) * 1000).collect();
        std::fs::write(&path, wav(1, 22_050, &samples)).unwrap();
        let mono = run(1 << 20);
        assert_eq!(
            (mono.frames.len(), mono.rate, mono.cut),
            (20_000, 22_050, false)
        );
        assert!(mono.frames.iter().all(|f| f[0] == f[1]));
        assert!((i32::from(mono.frames[3][0]) - 3000).abs() <= 1);
        std::fs::write(&path, wav(2, 44_100, &samples)).unwrap();
        let stereo = run(1 << 20);
        assert_eq!(stereo.frames.len(), 10_000);
        assert!((i32::from(stereo.frames[1][1]) - 3000).abs() <= 1);
        let short = run(4_000);
        assert_eq!((short.frames.len(), short.cut), (4_000, true));
    }

    #[test]
    fn bad_files_are_errors_and_stay_closed() {
        let dir = tempfile::tempdir().unwrap();
        let go = AtomicBool::new(false);
        assert!(decode(&dir.path().join("none.mp3"), &go).is_err());
        assert!(decode(dir.path(), &go).is_err());
        let whole = wav(2, 44_100, &[500; 9000]);
        for (name, bytes) in [
            ("text.mp3", b"not audio".to_vec()),
            ("empty.flac", vec![]),
            ("head.wav", whole[..44].to_vec()),
            ("rate.wav", wav(1, 100, &[1; 9000])),
        ] {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            assert!(decode(&path, &go).is_err(), "{name}");
        }
        for at in 0..60 {
            let mut broken = whole.clone();
            broken[at] ^= 0xFF;
            let path = dir.path().join("broken.wav");
            std::fs::write(&path, broken).unwrap();
            let _ = decode(&path, &go);
        }
        let path = dir.path().join("good.wav");
        std::fs::write(&path, whole).unwrap();
        assert!(decode(&path, &go).is_ok());
        assert!(decode(&path, &AtomicBool::new(true)).is_err());
        #[cfg(unix)]
        {
            let open = std::fs::read_dir("/proc/self/fd").unwrap().flatten();
            let ours = open.filter_map(|e| std::fs::read_link(e.path()).ok());
            assert_eq!(ours.filter(|p| p.starts_with(dir.path())).count(), 0);
        }
        // Nobody may write to a file that is still open somewhere.
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let mut alone = std::fs::OpenOptions::new();
            alone.write(true).share_mode(0).open(&path).unwrap();
        }
    }
}
