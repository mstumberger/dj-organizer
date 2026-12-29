use super::*;

fn section(tag: &[u8; 4], header: &[u8], body: &[u8]) -> Vec<u8> {
    let mut out = tag.to_vec();
    out.extend((12 + header.len() as u32).to_be_bytes());
    out.extend((12 + (header.len() + body.len()) as u32).to_be_bytes());
    out.extend(header);
    out.extend(body);
    out
}

fn entry(kind: &[u8; 4], pad: u32, ms: u32, name: &str) -> Vec<u8> {
    if kind == b"PCOB" {
        let mut rest = [0; 40];
        rest[16..20].copy_from_slice(&ms.to_be_bytes());
        return section(b"PCPT", &pad.to_be_bytes(), &rest);
    }
    let mut rest = vec![0; 28];
    rest[4..8].copy_from_slice(&ms.to_be_bytes());
    if !name.is_empty() {
        let text: Vec<u8> = name
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_be_bytes)
            .collect();
        rest[24..28].copy_from_slice(&(text.len() as u32).to_be_bytes());
        rest.extend(text);
    }
    rest.extend([0; 4]);
    section(b"PCP2", &pad.to_be_bytes(), &rest)
}

/// A file with both kinds of lists.
fn file(cues: &[(u32, u32, &str)]) -> Vec<u8> {
    let mut body = section(b"PPTH", &[0; 4], b"x");
    for kind in [b"PCOB", b"PCO2"] {
        for hot in [true, false] {
            let of_kind = cues.iter().filter(|c| (c.0 > 0) == hot);
            let entries: Vec<u8> = of_kind.flat_map(|c| entry(kind, c.0, c.1, c.2)).collect();
            body.extend(section(kind, &[0; 8], &entries));
        }
    }
    section(b"PMAI", &[0; 16], &body)
}

fn wanted() -> Vec<JobCue> {
    [(0, 700, "Mix in"), (2, 90_000, "Žar"), (3, 40_000, "")]
        .map(|(slot, position_ms, name)| JobCue {
            slot,
            position_ms,
            name: name.into(),
            color: 0,
        })
        .to_vec()
}

/// (pad, ms, name)
type Wanted = (u32, u32, &'static str);

const GOOD: [Wanted; 6] = [
    (1, 700, "Mix in"),
    (3, 90_000, "Žar"),
    (4, 40_000, ""),
    (0, 700, "Mix in"),
    (0, 40_000, ""),
    (0, 90_000, "Žar"),
];

#[test]
fn a_cue_that_is_not_as_in_the_library_is_noticed() {
    let test = |change: &dyn Fn(&mut Vec<Wanted>)| {
        let mut cues = GOOD.to_vec();
        change(&mut cues);
        let (good, bad) = (file(&GOOD), file(&cues));
        let one = check(&good, &bad, &wanted(), &[]);
        let other = check(&bad, &good, &wanted(), &[]);
        (other.is_ok(), one.is_ok())
    };
    assert_eq!(test(&|_| ()), (true, true));
    assert_eq!(test(&|c| c[1].1 += 1), (true, true), "1 ms is allowed");
    assert_eq!(test(&|c| c[1].1 += 2), (false, false), "2 ms");
    assert_eq!(test(&|c| c[1].0 = 2), (false, false), "another pad");
    assert_eq!(test(&|c| c[3].1 = 9), (false, false), "no memory cue");
    assert_eq!(
        test(&|c| c.push((3, 5, ""))),
        (false, false),
        "two on one pad"
    );
    // Only the .EXT file has names.
    assert_eq!(test(&|c| c[1].2 = "Zar"), (true, false), "another name");
    assert_eq!(test(&|c| c[2].2 = "x"), (true, false), "a name");
    assert!(check(&file(&[]), &file(&[]), &[], &[]).is_ok());
    assert!(check(&file(&[]), &file(&[]), &wanted(), &[]).is_err());
}

#[test]
fn a_cue_of_the_player_must_be_where_it_was() {
    let mut cues = GOOD;
    cues[1] = (3, 12_345, "");
    let bytes = file(&cues);
    let test = |pad, position_ms| {
        let kept = Kept {
            track: 0,
            pad,
            position_ms,
        };
        check(&bytes, &bytes, &wanted(), &[&kept]).is_ok()
    };
    assert!(test(3, 12_345));
    assert!(!test(3, 12_346));
    assert!(!test(8, 12_345));
    assert!(check(&bytes, &bytes, &wanted(), &[]).is_err());
}

#[test]
fn damaged_files_are_errors_and_never_panic() {
    let good = file(&GOOD);
    for cut in 0..good.len() {
        assert!(check(&good[..cut], &good, &wanted(), &[]).is_err());
        assert!(check(&good, &good[..cut], &wanted(), &[]).is_err());
    }
    for at in 0..good.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut bad = good.clone();
            bad[at] = value;
            let _ = check(&bad, &bad, &wanted(), &[]);
        }
    }
}
