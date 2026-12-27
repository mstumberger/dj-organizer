use std::{
    io::{Seek, SeekFrom},
    panic::{AssertUnwindSafe, catch_unwind},
};

use rusty_chromaprint::{Configuration, Fingerprinter};
use symphonia::core::{
    audio::SampleBuffer, codecs::DecoderOptions, errors::Error, formats::FormatOptions,
    io::MediaSource, io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
};

use crate::pipeline::Source;

/// Chromaprint looks at the first two minutes, like the original tool.
const SECONDS: u64 = 120;

impl MediaSource for Source {
    fn is_seekable(&self) -> bool {
        true
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len())
    }
}

pub fn fingerprint(mut source: Source, extension: &str) -> Result<Vec<u32>, String> {
    source.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    catch_unwind(AssertUnwindSafe(|| decode(source, extension)))
        .unwrap_or_else(|_| Err("the decoder crashed on this file".into()))
}

fn decode(source: Source, extension: &str) -> Result<Vec<u32>, String> {
    let text = |e: Error| e.to_string();
    let stream = MediaSourceStream::new(Box::new(source), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let mut format = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(text)?
        .format;
    let track = format.default_track().ok_or("no audio track")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .map_err(text)?;

    let mut printer = Fingerprinter::new(&Configuration::default());
    let mut shape = None;
    let mut frames = 0u64;
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(_) | Error::ResetRequired) => break,
            Err(e) => return Err(text(e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let audio = match decoder.decode(&packet) {
            Ok(a) => a,
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(text(e)),
        };
        let spec = *audio.spec();
        let found = (spec.rate, spec.channels.count() as u32);
        match shape {
            None => {
                printer.start(found.0, found.1).map_err(|e| e.to_string())?;
                shape = Some(found);
            }
            Some(s) if s != found => return Err("the format changes inside the file".into()),
            _ => {}
        }
        let mut samples = SampleBuffer::<i16>::new(audio.capacity() as u64, spec);
        samples.copy_interleaved_ref(audio);
        printer.consume(samples.samples());
        frames += samples.len() as u64 / u64::from(found.1.max(1));
        if frames >= SECONDS * u64::from(found.0) {
            break;
        }
    }
    if shape.is_none() {
        return Err("nothing could be decoded".into());
    }
    printer.finish();
    Ok(printer.fingerprint().to_vec())
}
