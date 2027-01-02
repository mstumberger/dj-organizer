//! Finds the audio bytes of a file, so that two copies with different tags can be recognised.
//! Anything not understood gives `None`: such a file is only ever compared as a whole.

use std::io::{self, Read, Seek, SeekFrom};

/// Less than this is too little to call two files the same music.
const MIN_AUDIO: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioRange {
    pub kind: &'static str,
    /// Byte ranges (start, end) in file order.
    pub parts: Vec<(u64, u64)>,
}

impl AudioRange {
    pub fn len(&self) -> u64 {
        self.parts.iter().map(|(a, b)| b - a).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn read_at<const N: usize>(r: &mut (impl Read + Seek), pos: u64) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    r.seek(SeekFrom::Start(pos))?;
    r.read_exact(&mut b)?;
    Ok(b)
}

/// Where the audio is, for a file of `len` bytes.
pub fn audio_range(r: &mut (impl Read + Seek), len: u64) -> io::Result<Option<AudioRange>> {
    let found = match locate(r, len) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => None,
        other => other?,
    };
    Ok(found.filter(|a| a.len() >= MIN_AUDIO))
}

fn locate(r: &mut (impl Read + Seek), len: u64) -> io::Result<Option<AudioRange>> {
    let start = skip_id3v2(r, len)?;
    if start + 12 > len {
        return Ok(None);
    }
    let magic: [u8; 12] = read_at(r, start)?;
    match &magic {
        [b'f', b'L', b'a', b'C', ..] => flac(r, start, len),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'A', b'V', b'E'] => {
            chunks(r, start, len, "wav", u32::from_le_bytes, *b"fmt ", *b"data")
        }
        [
            b'F',
            b'O',
            b'R',
            b'M',
            _,
            _,
            _,
            _,
            b'A',
            b'I',
            b'F',
            b'F' | b'C',
        ] => chunks(
            r,
            start,
            len,
            "aiff",
            u32::from_be_bytes,
            *b"COMM",
            *b"SSND",
        ),
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => mp4(r, start, len),
        [0xFF, ..] => mpeg(r, start, len),
        // Some taggers leave zeros between the tag and the music.
        [0, ..] if start > 0 => {
            let mut gap = Vec::new();
            r.seek(SeekFrom::Start(start))?;
            r.take(1 << 16).read_to_end(&mut gap)?;
            match gap.iter().position(|b| *b != 0) {
                Some(n) => mpeg(r, start + n as u64, len),
                None => Ok(None),
            }
        }
        _ => Ok(None),
    }
}

fn mpeg(r: &mut (impl Read + Seek), start: u64, len: u64) -> io::Result<Option<AudioRange>> {
    let sync: [u8; 2] = read_at(r, start)?;
    if sync[0] != 0xFF || sync[1] & 0xE0 != 0xE0 {
        return Ok(None);
    }
    let end = trim_trailing_tags(r, start, len)?;
    let kind = if sync[1] & 0x06 == 0 { "adts" } else { "mpeg" };
    Ok(Some(AudioRange {
        kind,
        parts: vec![(start, end)],
    }))
}

pub(crate) fn skip_id3v2(r: &mut (impl Read + Seek), len: u64) -> io::Result<u64> {
    let mut pos = 0;
    while pos + 10 <= len {
        let h: [u8; 10] = read_at(r, pos)?;
        if &h[..3] != b"ID3" || h[6..].iter().any(|b| b & 0x80 != 0) {
            break;
        }
        let size = h[6..].iter().fold(0u64, |n, b| n << 7 | u64::from(*b));
        let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
        pos += 10 + size + footer;
    }
    Ok(pos)
}

/// ID3v1, APE and Lyrics3v2 at the end, in any order.
fn trim_trailing_tags(r: &mut (impl Read + Seek), start: u64, len: u64) -> io::Result<u64> {
    let mut end = len;
    loop {
        let room = end - start;
        let tag = if room >= 128 && &read_at::<3>(r, end - 128)? == b"TAG" {
            128
        } else if room >= 32 && &read_at::<8>(r, end - 32)? == b"APETAGEX" {
            let f: [u8; 32] = read_at(r, end - 32)?;
            let size = u32::from_le_bytes([f[12], f[13], f[14], f[15]]);
            let header = if f[23] & 0x80 != 0 { 32 } else { 0 };
            u64::from(size).max(32) + header
        } else if room >= 15 && &read_at::<9>(r, end - 9)? == b"LYRICS200" {
            let digits: [u8; 6] = read_at(r, end - 15)?;
            match std::str::from_utf8(&digits)
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
            {
                Some(n) => n + 15,
                None => return Ok(end),
            }
        } else {
            return Ok(end);
        };
        if tag > room {
            return Ok(end);
        }
        end -= tag;
    }
}

fn flac(r: &mut (impl Read + Seek), start: u64, len: u64) -> io::Result<Option<AudioRange>> {
    let mut parts = Vec::new();
    let mut pos = start + 4;
    loop {
        let h: [u8; 4] = read_at(r, pos)?;
        let size = u64::from(u32::from_be_bytes([0, h[1], h[2], h[3]]));
        let kind = h[0] & 0x7F;
        if kind == 127 || pos + 4 + size > len {
            return Ok(None);
        }
        // STREAMINFO: sample rate, length and the checksum of the decoded audio.
        if kind == 0 {
            parts.push((pos + 4, pos + 4 + size));
        }
        pos += 4 + size;
        if h[0] & 0x80 != 0 {
            break;
        }
    }
    let end = trim_trailing_tags(r, pos, len)?;
    if parts.len() != 1 || end == pos {
        return Ok(None);
    }
    parts.push((pos, end));
    Ok(Some(AudioRange {
        kind: "flac",
        parts,
    }))
}

fn chunks(
    r: &mut (impl Read + Seek),
    start: u64,
    len: u64,
    kind: &'static str,
    number: fn([u8; 4]) -> u32,
    format: [u8; 4],
    data: [u8; 4],
) -> io::Result<Option<AudioRange>> {
    let mut parts = Vec::new();
    let (mut has_format, mut has_data) = (false, false);
    let mut pos = start + 12;
    while pos + 8 <= len {
        let h: [u8; 8] = read_at(r, pos)?;
        let id = [h[0], h[1], h[2], h[3]];
        let size = u64::from(number([h[4], h[5], h[6], h[7]]));
        let body = pos + 8;
        if id == format || id == data {
            // A cut-off or streamed file: compare it only as a whole.
            if body + size > len {
                return Ok(None);
            }
            has_format |= id == format;
            has_data |= id == data;
            parts.push((body, body + size));
        }
        pos = body + size + (size & 1);
    }
    Ok((has_format && has_data).then_some(AudioRange { kind, parts }))
}

fn mp4(r: &mut (impl Read + Seek), start: u64, len: u64) -> io::Result<Option<AudioRange>> {
    let mut parts = Vec::new();
    let mut pos = start;
    while pos + 8 <= len {
        let h: [u8; 8] = read_at(r, pos)?;
        let (size, header) = match u32::from_be_bytes([h[0], h[1], h[2], h[3]]) {
            0 => (len - pos, 8),
            1 => (u64::from_be_bytes(read_at(r, pos + 8)?), 16),
            n => (u64::from(n), 8),
        };
        if size < header || size > len - pos {
            return Ok(None);
        }
        if &h[4..] == b"mdat" {
            parts.push((pos + header, pos + size));
        }
        pos += size;
    }
    Ok((!parts.is_empty()).then_some(AudioRange { kind: "mp4", parts }))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hashes {
    /// BLAKE3 of the whole file.
    pub content: [u8; 32],
    /// BLAKE3 of the audio without tags.
    pub audio: Option<[u8; 32]>,
    pub size: u64,
}

/// Reads the file once and gives both hashes.
pub fn hash(r: &mut (impl Read + Seek)) -> io::Result<Hashes> {
    let len = r.seek(SeekFrom::End(0))?;
    let range = audio_range(r, len)?;
    let mut content = blake3::Hasher::new();
    let mut audio = blake3::Hasher::new();
    if let Some(a) = &range {
        audio.update(a.kind.as_bytes());
    }
    r.seek(SeekFrom::Start(0))?;
    let mut buf = vec![0; 1 << 20];
    let mut pos = 0u64;
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        content.update(&buf[..n]);
        for (a, b) in range.iter().flat_map(|a| &a.parts) {
            let from = (*a).max(pos);
            let to = (*b).min(pos + n as u64);
            if from < to {
                audio.update(&buf[(from - pos) as usize..(to - pos) as usize]);
            }
        }
        pos += n as u64;
    }
    if pos != len {
        return Err(io::Error::other("the file changed while it was read"));
    }
    Ok(Hashes {
        content: content.finalize().into(),
        audio: range.map(|_| audio.finalize().into()),
        size: len,
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn audio(b: &[u8]) -> Option<[u8; 32]> {
        hash(&mut Cursor::new(b)).unwrap().audio
    }
    fn body(seed: u8, n: usize) -> Vec<u8> {
        (0..n)
            .map(|i| (i as u8).wrapping_mul(31) ^ seed ^ (i >> 8) as u8)
            .collect()
    }
    fn mp3(seed: u8) -> Vec<u8> {
        [vec![0xFF, 0xFB, 0x90, 0x00], body(seed, 9000)].concat()
    }
    fn id3v2(n: usize) -> Vec<u8> {
        let size = [
            (n >> 21) as u8,
            (n >> 14) as u8 & 127,
            (n >> 7) as u8 & 127,
            n as u8 & 127,
        ];
        [&b"ID3\x04\0\0"[..], &size, &vec![b'x'; n]].concat()
    }
    fn id3v1() -> Vec<u8> {
        [&b"TAG"[..], &[b'y'; 125]].concat()
    }
    fn ape(n: usize, header: bool) -> Vec<u8> {
        let mut f = b"APETAGEX\xd0\x07\0\0".to_vec();
        f.extend((n as u32 + 32).to_le_bytes());
        f.extend([1, 0, 0, 0, 0, 0, 0, if header { 0x80 } else { 0 }]);
        f.extend([0; 8]);
        let head = if header { f.clone() } else { vec![] };
        [head, vec![b'z'; n], f].concat()
    }

    #[test]
    fn mp3_tags_do_not_count() {
        let plain = audio(&mp3(1)).unwrap();
        for tagged in [
            [id3v2(300), mp3(1)].concat(),
            [id3v2(300), id3v2(5), mp3(1), id3v1()].concat(),
            [mp3(1), ape(77, true), id3v1()].concat(),
            [mp3(1), ape(77, false)].concat(),
            [id3v2(300), vec![0; 522], mp3(1)].concat(),
            [
                mp3(1),
                b"LYRICSBEGIN".to_vec(),
                b"000011LYRICS200".to_vec(),
                id3v1(),
            ]
            .concat(),
        ] {
            assert_eq!(audio(&tagged), Some(plain));
        }
        assert_ne!(audio(&mp3(2)), Some(plain));
    }

    #[test]
    fn a_single_changed_or_missing_byte_counts() {
        let plain = audio(&mp3(1));
        let mut m = mp3(1);
        m[5000] ^= 1;
        assert_ne!(audio(&m), plain);
        assert_ne!(audio(&mp3(1)[..9000]), plain);
    }

    #[test]
    fn a_file_of_only_tags_has_no_audio() {
        assert_eq!(audio(&id3v2(9000)), None);
        assert_eq!(audio(&[id3v2(9000), id3v1()].concat()), None);
        assert_eq!(audio(&[]), None);
        assert_eq!(audio(&[0xFF, 0xFB, 0x90, 0]), None);
    }

    fn flac_file(comment: usize, seed: u8) -> Vec<u8> {
        let mut f = b"fLaC".to_vec();
        f.extend([0, 0, 0, 34]);
        f.extend([7; 34]);
        f.extend([0x84, 0, (comment >> 8) as u8, comment as u8]);
        f.extend(vec![b'c'; comment]);
        f.extend(body(seed, 8000));
        f
    }

    #[test]
    fn flac_metadata_does_not_count() {
        assert_eq!(audio(&flac_file(10, 1)), audio(&flac_file(900, 1)));
        assert!(audio(&flac_file(10, 1)).is_some());
        assert_ne!(audio(&flac_file(10, 1)), audio(&flac_file(10, 2)));
    }

    fn atom(id: &[u8], b: &[u8]) -> Vec<u8> {
        [&(b.len() as u32 + 8).to_be_bytes()[..], id, b].concat()
    }

    #[test]
    fn mp4_only_mdat_counts() {
        let make = |moov: usize, seed| {
            [
                atom(b"ftyp", b"M4A \0\0\0\0"),
                atom(b"moov", &vec![0; moov]),
                atom(b"mdat", &body(seed, 7000)),
            ]
            .concat()
        };
        assert_eq!(audio(&make(100, 1)), audio(&make(500, 1)));
        assert!(audio(&make(100, 1)).is_some());
        assert_ne!(audio(&make(100, 1)), audio(&make(100, 2)));
    }

    #[test]
    fn wav_and_aiff_other_chunks_do_not_count() {
        fn chunk(id: &[u8], b: &[u8], le: bool) -> Vec<u8> {
            let n = b.len() as u32;
            let n = if le { n.to_le_bytes() } else { n.to_be_bytes() };
            [id, &n, b, &vec![0; b.len() % 2]].concat()
        }
        for (form, kind, fmt, data, le) in [
            (b"RIFF", b"WAVE", b"fmt ", b"data", true),
            (b"FORM", b"AIFF", b"COMM", b"SSND", false),
        ] {
            let make = |rate: u8, extra: usize| {
                let inner = [
                    kind.to_vec(),
                    chunk(fmt, &[rate; 18], le),
                    chunk(b"LIST", &vec![1; extra], le),
                    chunk(data, &body(3, 6001), le),
                ]
                .concat();
                chunk(form, &inner, le)
            };
            assert!(audio(&make(1, 3)).is_some());
            assert_eq!(audio(&make(1, 3)), audio(&make(1, 40)));
            assert_ne!(audio(&make(1, 3)), audio(&make(2, 3)), "other sample rate");
        }
    }

    #[test]
    fn broken_input_never_panics() {
        let full = [
            [id3v2(300), mp3(1), ape(77, true), id3v1()].concat(),
            flac_file(50, 1),
            [atom(b"ftyp", b"M4A "), atom(b"mdat", &body(1, 5000))].concat(),
        ];
        for f in full {
            for cut in (0..f.len()).step_by(97).chain(0..200.min(f.len())) {
                let _ = hash(&mut Cursor::new(&f[..cut])).unwrap();
            }
            for i in 0..f.len().min(600) {
                let mut g = f.clone();
                g[i] = 0xFF;
                let _ = hash(&mut Cursor::new(&g)).unwrap();
            }
        }
        for size in [0u64, 1, 15, u64::MAX] {
            let mut f = atom(b"ftyp", b"M4A \0\0\0\0");
            f.extend(1u32.to_be_bytes());
            f.extend(b"mdat");
            f.extend(size.to_be_bytes());
            f.extend([0; 5000]);
            assert_eq!(audio(&f), None);
        }
    }
}
