//! The duplicate report as HTML and CSV. Tags and file names are untrusted text.

use std::fmt::Write;

use dj_organizer_export::names::printable;

use crate::{
    groups::{Found, Group},
    store::Track,
};

const LEVELS: [(&str, &str); 4] = [
    ("Same file", "Handled by organize."),
    (
        "Same audio, other tags",
        "Handled by organize; the copy with the best tags stays.",
    ),
    (
        "Same recording, other encode",
        "Nothing happens unless you confirm: put the group ids you agree with into a text file, one per \
         line, and run organize --confirmed FILE.",
    ),
    ("Similar name only", "A hint. Never acted on."),
];

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in printable(s).chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Quoted, and text that a spreadsheet would run as a formula gets a leading apostrophe.
fn field(s: &str) -> String {
    let s = printable(s);
    let formula = s.starts_with(['=', '+', '-', '@']);
    format!(
        "\"{}{}\"",
        if formula { "'" } else { "" },
        s.replace('"', "\"\"")
    )
}

fn quality(t: &Track) -> String {
    format!(
        "{} {} kbit/s",
        t.codec.as_deref().unwrap_or("?"),
        t.bitrate_kbps
    )
}

fn length(t: &Track) -> String {
    let s = t.duration_ms.unwrap_or(0) / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// (level, group id, role, track) for every line of the report.
fn lines(f: &Found) -> Vec<(u8, String, &'static str, &Track)> {
    let of_group = |g: &'_ Group| (g.level(), g.id.clone());
    let mut out = Vec::new();
    for g in f.exact.iter().chain(&f.similar) {
        let (level, id) = of_group(g);
        out.push((level, id.clone(), "keep", &g.keeper));
        out.extend(g.copies.iter().map(|c| (level, id.clone(), "copy", &c.0)));
    }
    for (i, m) in f.names.iter().enumerate() {
        out.extend(m.iter().map(|t| (4, format!("name-{}", i + 1), "hint", t)));
    }
    out.sort_by_key(|l| l.0);
    out
}

pub fn csv(f: &Found) -> String {
    let mut out = String::from("level,group,role,path,artist,title,length,quality,bytes\n");
    for (level, id, role, t) in lines(f) {
        let _ = writeln!(
            out,
            "{level},{id},{role},{},{},{},{},{},{}",
            field(&t.path.to_string_lossy()),
            field(t.artist.as_deref().unwrap_or("")),
            field(t.title.as_deref().unwrap_or("")),
            length(t),
            field(&quality(t)),
            t.size
        );
    }
    out
}

pub fn html(f: &Found) -> String {
    let mut out = String::from(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>dj-organizer duplicates</title>\
         <meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; style-src 'unsafe-inline'\">\
         <style>body{font:14px system-ui;margin:2em;max-width:1200px}table{border-collapse:collapse;width:100%}\
         td{padding:3px 8px;border-top:1px solid #ddd;vertical-align:top;overflow-wrap:anywhere}\
         .keep{font-weight:600}.first td{border-top:2px solid #888}code{user-select:all}</style>\
         <h1>Duplicates</h1>\n",
    );
    let all = lines(f);
    for (i, (name, what)) in LEVELS.iter().enumerate() {
        let level = i as u8 + 1;
        let rows: Vec<_> = all.iter().filter(|l| l.0 == level).collect();
        let _ = writeln!(
            out,
            "<h2>{level}. {name}: {} files</h2><p>{what}</p><table>",
            rows.len()
        );
        let mut last = "";
        for (_, id, role, t) in rows {
            let first = id != last;
            last = id;
            let _ = writeln!(
                out,
                "<tr class=\"{role}{}\"><td>{}</td><td>{role}</td><td>{}</td><td>{} - {}</td><td>{}</td><td>{}</td></tr>",
                if first { " first" } else { "" },
                if first {
                    format!("<code>{}</code>", escape(id))
                } else {
                    String::new()
                },
                escape(&t.path.to_string_lossy()),
                escape(t.artist.as_deref().unwrap_or("?")),
                escape(t.title.as_deref().unwrap_or("?")),
                length(t),
                escape(&quality(t)),
            );
        }
        out.push_str("</table>\n");
    }
    out.push_str("</html>\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_are_harmless() {
        let bad = Track {
            path: "/x/<img src=x onerror=alert(1)>\".mp3".into(),
            artist: Some("=cmd|' /C calc'!A0".into()),
            title: Some("a\"b,\nc\u{1b}".into()),
            ..Track::default()
        };
        let f = Found {
            exact: vec![Group {
                id: "abc".into(),
                keeper: bad.clone(),
                copies: vec![(bad.clone(), 1)],
            }],
            names: vec![vec![bad.clone(), bad]],
            ..Found::default()
        };
        let h = html(&f);
        assert!(!h.contains("<img") && h.contains("&lt;img") && !h.contains('\u{1b}'));
        let c = csv(&f);
        assert_eq!(
            c.lines().count(),
            5,
            "a line break in a tag starts no new row"
        );
        assert!(c.contains("\"'=cmd") && c.contains("\"a\"\"b,?c?\""));
    }
}
