//! Puts beat 1 where dj-organizer says it is.
//!
//! dj-usb-tkit wraps the first beat into one beat interval and always numbers that beat 1, so
//! a bar that starts on any other beat is shown wrong. Tempo and beat times are right; only the
//! numbers (1 to 4) in `PQTZ` and in `PQT2`'s first/last beat and checksum need to change.

use std::ops::Range;

type Res<T> = Result<T, String>;

const TAG: Range<usize> = 0..4;
const PQTZ_BEATS: usize = 24;
const PQT2_FIRST: usize = 24;
const PQT2_LAST: usize = 32;
const PQT2_SUM: usize = 44;

fn u16_at(d: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// The byte range of the chunk `tag`; an error when the file does not parse to its end.
fn chunk(d: &[u8], tag: &[u8; 4]) -> Res<Option<Range<usize>>> {
    let bad = || "damaged analysis file".to_owned();
    if d.get(TAG) != Some(b"PMAI") {
        return Err(bad());
    }
    let mut at = u32_at(d, 4).ok_or_else(bad)? as usize;
    let mut found = None;
    while at < d.len() {
        let len = u32_at(d, at + 8).ok_or_else(bad)? as usize;
        let end = at.checked_add(len).filter(|e| len >= 12 && *e <= d.len());
        let end = end.ok_or_else(bad)?;
        if &d[at..at + 4] == tag {
            found = Some(at..end);
        }
        at = end;
    }
    Ok(found)
}

struct Beats {
    range: Range<usize>,
    count: usize,
}

fn beats(dat: &[u8]) -> Res<Beats> {
    let range = chunk(dat, b"PQTZ")?.ok_or("no beatgrid in the .DAT file")?;
    if range.len() < PQTZ_BEATS + 8 || !(range.len() - PQTZ_BEATS).is_multiple_of(8) {
        return Err("empty or damaged beatgrid".into());
    }
    let count = (range.len() - PQTZ_BEATS) / 8;
    Ok(Beats { range, count })
}

impl Beats {
    fn at(&self, i: usize) -> usize {
        self.range.start + PQTZ_BEATS + i * 8
    }
}

/// The number the first beat of a grid starting at `first_ms` needs, so that the beat at
/// `downbeat_ms` is beat 1.
fn first_number(first_ms: f64, downbeat_ms: f64, bpm: f64) -> u16 {
    let steps = ((downbeat_ms - first_ms) / (60_000.0 / bpm)).round() as i64;
    (-steps).rem_euclid(4) as u16 + 1
}

/// Renumbers the beats of a `.DAT` and its `.EXT`. Returns whether anything changed.
pub fn set_downbeat(dat: &mut [u8], ext: &mut [u8], downbeat_ms: f64, bpm: f64) -> Res<bool> {
    let grid = beats(dat)?;
    let first_ms = u32_at(dat, grid.at(0) + 4).ok_or("damaged beatgrid")?;
    let first = first_number(f64::from(first_ms), downbeat_ms, bpm);
    let number = |i: usize| ((usize::from(first) - 1 + i) % 4 + 1) as u16;

    let extended = chunk(ext, b"PQT2")?.ok_or("no beatgrid in the .EXT file")?;
    if extended.len() < 56 || u32_at(ext, extended.start + 40) != Some(grid.count as u32) {
        return Err("the .DAT and .EXT beatgrids differ".into());
    }

    let before = u16_at(dat, grid.at(0));
    let mut sum = 0u32;
    for i in 0..grid.count {
        let at = grid.at(i);
        dat[at..at + 2].copy_from_slice(&number(i).to_be_bytes());
        for value in [
            u32::from(number(i)),
            u32::from(u16_at(dat, at + 2).unwrap_or(0)),
            u32_at(dat, at + 4).unwrap_or(0),
        ] {
            sum = sum.wrapping_add(value);
        }
    }
    let start = extended.start;
    for (at, i) in [(PQT2_FIRST, 0), (PQT2_LAST, grid.count - 1)] {
        ext[start + at..start + at + 2].copy_from_slice(&number(i).to_be_bytes());
    }
    ext[start + PQT2_SUM..start + PQT2_SUM + 4].copy_from_slice(&sum.to_be_bytes());
    Ok(before != Some(first))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(first: u32, interval: u32, n: u32) -> (Vec<u8>, Vec<u8>) {
        let entry = |i: u32| {
            let mut e = Vec::new();
            e.extend(((i % 4 + 1) as u16).to_be_bytes());
            e.extend(12_000u16.to_be_bytes());
            e.extend((first + i * interval).to_be_bytes());
            e
        };
        let file = |tag: &[u8; 4], header: Vec<u8>, body: Vec<u8>| {
            let mut c = tag.to_vec();
            c.extend((12 + header.len() as u32).to_be_bytes());
            c.extend((12 + (header.len() + body.len()) as u32).to_be_bytes());
            c.extend(header);
            c.extend(body);
            let mut f = b"PMAI".to_vec();
            f.extend(28u32.to_be_bytes());
            f.extend((28 + c.len() as u32).to_be_bytes());
            f.extend([0; 16]);
            f.extend(c);
            f
        };
        let mut h = vec![0; 8];
        h.extend(n.to_be_bytes());
        let dat = file(b"PQTZ", h, (0..n).flat_map(entry).collect());
        let mut h = vec![0; 12];
        h.extend(entry(0));
        h.extend(entry(n - 1));
        h.extend(n.to_be_bytes());
        h.extend([0; 12]);
        let ext = file(b"PQT2", h, vec![0; n as usize * 2]);
        (dat, ext)
    }

    fn numbers(dat: &[u8]) -> Vec<(u16, u32)> {
        let g = beats(dat).unwrap();
        (0..g.count)
            .map(|i| {
                (
                    u16_at(dat, g.at(i)).unwrap(),
                    u32_at(dat, g.at(i) + 4).unwrap(),
                )
            })
            .collect()
    }

    #[test]
    fn downbeat_gets_number_one_and_times_stay() {
        for beat in 0..8u32 {
            let (mut dat, mut ext) = bundle(200, 500, 16);
            let times: Vec<u32> = numbers(&dat).iter().map(|b| b.1).collect();
            let changed =
                set_downbeat(&mut dat, &mut ext, f64::from(200 + beat * 500), 120.0).unwrap();
            assert_eq!(changed, beat % 4 != 0);
            let after = numbers(&dat);
            assert_eq!(after[beat as usize].0, 1);
            assert!(after.windows(2).all(|w| w[1].0 == w[0].0 % 4 + 1));
            assert_eq!(after.iter().map(|b| b.1).collect::<Vec<_>>(), times);
            let sum: u32 = after.iter().map(|b| u32::from(b.0) + 12_000 + b.1).sum();
            assert_eq!(u32_at(&ext, 28 + PQT2_SUM), Some(sum));
            assert_eq!(u16_at(&ext, 28 + PQT2_FIRST), Some(after[0].0));
            assert_eq!(u16_at(&ext, 28 + PQT2_LAST), Some(after[15].0));
        }
    }

    #[test]
    fn damaged_files_are_errors_and_never_panic() {
        let (dat, ext) = bundle(0, 500, 8);
        for cut in 0..dat.len() {
            assert!(set_downbeat(&mut dat[..cut].to_vec(), &mut ext.clone(), 0.0, 120.0).is_err());
        }
        for cut in 0..ext.len() {
            assert!(set_downbeat(&mut dat.clone(), &mut ext[..cut].to_vec(), 0.0, 120.0).is_err());
        }
        for i in 0..dat.len() {
            let mut bad = dat.clone();
            bad[i] = 0xff;
            let _ = set_downbeat(&mut bad, &mut ext.clone(), 0.0, 120.0);
        }
    }
}
