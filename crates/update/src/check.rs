//! Asks whether there is a new version.

use std::time::Duration;

use serde::Deserialize;

use crate::{
    Fault, Version,
    net::{self, API_HOST, Net},
};

/// The addresses are constants; none is taken from an answer.
const LATEST_URL: &str = "https://api.github.com/repos/mstumberger/dj-organizer/releases/latest";
const DOWNLOAD_URL: &str = "https://github.com/mstumberger/dj-organizer/releases/download";
/// The page for a download by hand.
pub const RELEASES_URL: &str = "https://github.com/mstumberger/dj-organizer/releases/latest";

pub const SUMS: &str = "SHA256SUMS.txt";
pub const SIGNATURE: &str = "SHA256SUMS.txt.sig";

const MAX_JSON: u64 = 1024 * 1024;
/// The largest package or installer, 150 MiB. The three programs are 86 MB before they are packed.
pub const MAX_FILE: u64 = 150 * 1024 * 1024;
const MAX_NOTES: usize = 2000;
const MAX_NOTE_LINES: usize = 40;
const CHECK_TIME: Duration = Duration::from_secs(45);
const DAY: i64 = 86_400;

/// Which file of a release belongs to a system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Deb,
    Setup,
}

impl Kind {
    /// `None`: there is no release for this system.
    pub fn here() -> Option<Kind> {
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Kind::Deb)
        } else if cfg!(all(windows, target_arch = "x86_64")) {
            Some(Kind::Setup)
        } else {
            None
        }
    }

    /// Made of constants and a checked version only.
    pub fn file_name(self, version: Version) -> String {
        match self {
            Kind::Deb => format!("dj-organizer_{version}_amd64.deb"),
            Kind::Setup => format!("dj-organizer_{version}_x64-setup.exe"),
        }
    }
}

/// A newer version.
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub version: Version,
    /// What is new, as cleaned plain text.
    pub notes: String,
    /// As the server says; for the progress and as an upper limit.
    pub size: u64,
    /// The release has a list of sums and a signature.
    pub signed: bool,
    /// The program that runs belongs to the installed package.
    pub ours: bool,
}

impl Offer {
    /// The address of a file of this release, made of constants and the checked version.
    pub(crate) fn url(&self, name: &str) -> String {
        format!("{DOWNLOAD_URL}/v{}/{name}", self.version)
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    #[serde(default)]
    body: Option<String>,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    state: String,
}

/// `None`: there is no newer version for this system.
pub(crate) fn check(net: &dyn Net, current: Version, kind: Kind) -> Result<Option<Offer>, Fault> {
    let body = net::fetch(net, LATEST_URL, &[API_HOST], CHECK_TIME)?;
    // For the user a connection that breaks in this small answer is no connection.
    let bytes = net::read_small(body, MAX_JSON).map_err(|e| {
        if e == Fault::Broken {
            Fault::Offline
        } else {
            e
        }
    })?;
    let release: Release = serde_json::from_slice(&bytes).map_err(|_| Fault::Answer)?;
    let newer = Version::parse_tag(&release.tag_name)
        .filter(|v| *v > current && !release.draft && !release.prerelease);
    let Some(version) = newer else {
        return Ok(None);
    };
    let size = |name: &str| {
        let found = release
            .assets
            .iter()
            .find(|a| a.name == name && a.state == "uploaded");
        found.map(|a| a.size)
    };
    let Some(size_of_file) = size(&kind.file_name(version)) else {
        return Ok(None);
    };
    if size_of_file == 0 || size_of_file > MAX_FILE {
        return Err(Fault::Answer);
    }
    Ok(Some(Offer {
        version,
        notes: plain_notes(release.body.as_deref().unwrap_or_default()),
        size: size_of_file,
        signed: size(SUMS).is_some() && size(SIGNATURE).is_some(),
        ours: false,
    }))
}

/// Whether it is time for the automatic check. A clock that was set back must not stop it for ever.
pub fn due(last: i64, now: i64) -> bool {
    !(0..DAY).contains(&now.saturating_sub(last))
}

/// A character that may be shown: no control characters, no invisible ones, none for the direction
/// of writing.
fn visible(c: char) -> bool {
    !c.is_control()
        && !matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e007f}')
}

/// The notes of a release as short plain text, without web addresses and Markdown signs.
pub fn plain_notes(body: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    // Cut before any work is done on it.
    let start: String = body.chars().take(4 * MAX_NOTES).collect();
    for line in start.lines() {
        let line: String = line
            .chars()
            .map(|c| if c == '\t' { ' ' } else { c })
            .filter(|c| visible(*c))
            .collect();
        let line = line.trim();
        // The fixed lines of GitHub's own notes say nothing new.
        if line.contains("Full Changelog") || line.ends_with("# What's Changed") {
            continue;
        }
        // GitHub's own notes: "* Title by @name in https://..."
        let line = line.split(" by @").next().unwrap_or_default();
        let line = match line.strip_prefix("* ").or(line.strip_prefix("- ")) {
            Some(rest) => format!("- {rest}"),
            None => line.trim_start_matches('#').trim_start().to_owned(),
        };
        let words: Vec<&str> = line
            .split_whitespace()
            .filter(|w| !w.contains("://"))
            .collect();
        let line = words.join(" ").replace("**", "");
        if !line.is_empty() && line != "-" {
            out.push(line);
        }
    }
    let long = out.len() > MAX_NOTE_LINES;
    out.truncate(MAX_NOTE_LINES);
    let text = out.join("\n");
    if long || text.chars().count() > MAX_NOTES {
        return text.chars().take(MAX_NOTES).collect::<String>() + "...";
    }
    text
}
