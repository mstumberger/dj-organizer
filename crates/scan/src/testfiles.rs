//! Small made-up audio files with correct headers. The dedupe tests use this file too.

/// Repeatable noise that is different for every seed.
pub fn noise(seed: u64, n: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            // Never 0xFF: no false MPEG sync.
            (x >> 32) as u8 & 0x7F
        })
        .collect()
}

/// `tags` are Vorbis comments such as ("ARTIST", "x").
pub fn flac(seed: u64, seconds: u64, tags: &[(&str, &str)]) -> Vec<u8> {
    let mut comments = vec![0, 0, 0, 0];
    comments.extend((tags.len() as u32).to_le_bytes());
    for (k, v) in tags {
        let c = format!("{k}={v}");
        comments.extend((c.len() as u32).to_le_bytes());
        comments.extend(c.as_bytes());
    }
    let format = (44_100u64 << 44) | (1 << 41) | (15 << 36) | (44_100 * seconds);
    let mut f = b"fLaC\0\0\0\x22\x10\0\x10\0\0\0\0\0\0\0".to_vec();
    f.extend(format.to_be_bytes());
    f.extend(noise(seed, 16));
    f.push(0x84);
    f.extend(&(comments.len() as u32).to_be_bytes()[1..]);
    f.extend(comments);
    f.extend([0xFF, 0xF8]);
    f.extend(noise(seed, 5000));
    f
}

/// 8 kbit/s MPEG 2.5 layer III with an ID3v2.4 tag.
pub fn mp3(seed: u64, seconds: usize, artist: &str, title: &str) -> Vec<u8> {
    let mut frames = Vec::new();
    for (id, text) in [(b"TPE1", artist), (b"TIT2", title)] {
        frames.extend(id);
        frames.extend((text.len() as u32 + 1).to_be_bytes());
        frames.extend([0, 0, 3]);
        frames.extend(text.as_bytes());
    }
    let n = frames.len();
    let mut f = b"ID3\x04\0\0".to_vec();
    f.extend([0, 0, (n >> 7) as u8, (n & 0x7F) as u8]);
    f.extend(frames);
    for i in 0..(seconds * 1000).div_ceil(72) {
        f.extend([0xFF, 0xE3, 0x18, 0xC0]);
        f.extend(noise(seed * 100_003 + i as u64, 68));
    }
    f
}

pub fn symlink(to: &std::path::Path, at: &std::path::Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, at).unwrap();
    #[cfg(windows)]
    if to.is_dir() {
        std::os::windows::fs::symlink_dir(to, at).unwrap();
    } else {
        std::os::windows::fs::symlink_file(to, at).unwrap();
    }
}
