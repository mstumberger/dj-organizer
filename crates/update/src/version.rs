//! Version numbers, read strictly.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl Version {
    /// `1.0.2`: exactly three numbers without leading zeros and nothing else.
    pub fn parse(s: &str) -> Option<Version> {
        let number = |p: &str| {
            let plain = !p.is_empty()
                && p.len() <= 6
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p == "0" || !p.starts_with('0'));
            plain.then(|| p.parse().ok()).flatten()
        };
        let mut parts = s.split('.').map(number);
        let version = Version(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    /// `v1.0.2`
    pub fn parse_tag(s: &str) -> Option<Version> {
        Version::parse(s.strip_prefix('v')?)
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}
