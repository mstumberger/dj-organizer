//! The cues on the stick, read back. Not with rekordcrate: 0.4 reads past the end of a cue that
//! has no name.

use std::collections::HashSet;

use anyhow::{Context, bail, ensure};

use super::{Job, JobCue, Kept};

#[derive(Debug, Clone, PartialEq, Eq)]
struct Found {
    /// 0 for a memory cue, 1 to 8 for the pads A to H.
    pad: u32,
    position_ms: u32,
    /// Only the extended lists have names.
    name: Option<String>,
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(four.try_into().ok()?))
}

/// The parts of a chain of sections: tag, length of the header, length of all.
fn sections(mut bytes: &[u8]) -> anyhow::Result<Vec<&[u8]>> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        let len = number(bytes, 8).context("damaged analysis file")? as usize;
        ensure!((12..=bytes.len()).contains(&len), "damaged analysis file");
        let (section, rest) = bytes.split_at(len);
        out.push(section);
        bytes = rest;
    }
    Ok(out)
}

fn body(section: &[u8]) -> Option<&[u8]> {
    section.get(number(section, 4)? as usize..)
}

fn cue(entry: &[u8]) -> Option<Found> {
    let extended = entry.starts_with(b"PCP2");
    let name = || {
        let len = number(entry, 40)? as usize;
        let (units, _) = entry.get(44..44usize.checked_add(len)?)?.as_chunks::<2>();
        let units: Vec<u16> = units.iter().map(|u| u16::from_be_bytes(*u)).collect();
        Some(String::from_utf16_lossy(
            units.strip_suffix(&[0]).unwrap_or(&units),
        ))
    };
    Some(Found {
        pad: number(entry, 12)?,
        position_ms: number(entry, if extended { 20 } else { 32 })?,
        name: if extended { Some(name()?) } else { None },
    })
}

/// The cues of all lists of one kind: `PCOB`, or `PCO2` with names.
fn read(file: &[u8], kind: &[u8; 4]) -> anyhow::Result<Vec<Found>> {
    let whole = number(file, 8) == u32::try_from(file.len()).ok();
    ensure!(whole && file.starts_with(b"PMAI"), "damaged analysis file");
    let mut out = Vec::new();
    for section in sections(body(file).context("damaged analysis file")?)? {
        if section.starts_with(kind) {
            for entry in sections(body(section).context("damaged cue list")?)? {
                out.push(cue(entry).context("damaged cue")?);
            }
        }
    }
    Ok(out)
}

fn letter(pad: u32) -> char {
    char::from_u32(64 + pad).unwrap_or('?')
}

/// Every cue must be on its pad and in the memory list, in both files, except where
/// the player has one on the pad. That one must be there, too.
pub(super) fn check(dat: &[u8], ext: &[u8], cues: &[JobCue], kept: &[&Kept]) -> anyhow::Result<()> {
    let mut wrong = Vec::new();
    let lists = [
        (".DAT", read(dat, b"PCOB")?),
        (".EXT", read(ext, b"PCOB")?),
        (".EXT with names", read(ext, b"PCO2")?),
    ];
    for k in kept {
        let same = |f: &Found| (f.pad, f.position_ms) == (k.pad, k.position_ms);
        // Older players write only some of the lists.
        if !lists.iter().any(|(_, found)| found.iter().any(same)) {
            wrong.push(format!("the player's cue at {} ms is gone", k.position_ms));
        }
    }
    for (list, found) in &lists {
        for want in cues {
            let pad = u32::from(want.slot) + 1;
            let near = |f: &Found| f.position_ms.abs_diff(want.position_ms) <= 1;
            let named = |f: &Found| f.name.as_ref().is_none_or(|n| *n == want.name);
            let on_pad: Vec<&Found> = found.iter().filter(|f| f.pad == pad).collect();
            let players: Vec<_> = kept.iter().filter(|k| k.pad == pad).collect();
            let good = if players.is_empty() {
                matches!(on_pad[..], [f] if near(f) && named(f))
            } else {
                let players = |f: &&Found| players.iter().any(|k| k.position_ms == f.position_ms);
                on_pad.iter().all(players)
            };
            if !good {
                wrong.push(format!(
                    "cue {} {:?} at {} ms is {on_pad:?} in {list}",
                    letter(pad),
                    want.name,
                    want.position_ms
                ));
            }
            if !found.iter().any(|f| f.pad == 0 && near(f)) {
                wrong.push(format!(
                    "no memory cue at {} ms in {list}",
                    want.position_ms
                ));
            }
        }
        if let Some(f) = found.iter().find(|f| f.pad > 8) {
            wrong.push(format!("a cue on pad {} in {list}", f.pad));
        }
    }
    if !wrong.is_empty() {
        bail!("its cues are not right: {}", wrong.join("; "));
    }
    Ok(())
}

/// What the user must know about the cues of a player.
pub(super) fn notes(kept: &[Kept], job: &Job) -> Vec<String> {
    const SHOWN: usize = 5;
    let mut out = Vec::new();
    if !kept.is_empty() {
        let tracks: HashSet<usize> = kept.iter().map(|k| k.track).collect();
        out.push(format!(
            "{} cues that were set on a player stay, on {} tracks",
            kept.len(),
            tracks.len()
        ));
    }
    let mut pads: Vec<String> = kept
        .iter()
        .filter_map(|k| {
            let track = job.tracks.get(k.track)?;
            let both = track.cues.iter().any(|c| u32::from(c.slot) + 1 == k.pad);
            let name = track.path.file_name().filter(|_| both)?;
            Some(format!("{} of {}", letter(k.pad), name.to_string_lossy()))
        })
        .collect();
    let more = pads.len().saturating_sub(SHOWN);
    pads.truncate(SHOWN);
    if more > 0 {
        pads.push(format!("{more} more"));
    }
    if !pads.is_empty() {
        out.push(format!(
            "Where the player has its own cue on a pad, the one of the library is only a memory \
             cue: {}",
            pads.join(", ")
        ));
    }
    out
}

#[cfg(test)]
mod tests;
