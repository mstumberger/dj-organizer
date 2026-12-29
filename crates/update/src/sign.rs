//! The signature of a release. The whole list of sums `SHA256SUMS.txt` is signed (Ed25519, RFC 8032)
//! and its first line names the version, so an old release with a right signature cannot be offered
//! as a new one.

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use ed25519_dalek::{Signature, VerifyingKey};

use crate::Version;

/// The public key (PEM, as `openssl pkey -pubout` writes it). While the file says "NO KEY", no update
/// is installed.
pub const KEY_FILE: &str = include_str!("../public-key.txt");
pub const NO_KEY: &str = "NO KEY";

pub(crate) const MAX_SUMS: u64 = 8 * 1024;
/// The first line of the signed list is `# dj-organizer v1.0.3`.
const HEAD: &str = "# dj-organizer ";
const MAX_FILES: usize = 32;
/// The start of an Ed25519 key in DER (RFC 8410); the 32 bytes of the key follow.
const DER_HEAD: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
];

pub struct PublicKey(VerifyingKey);

pub fn built_in_key() -> Option<PublicKey> {
    PublicKey::from_pem(KEY_FILE)
}

impl PublicKey {
    /// Exactly one public Ed25519 key; everything else, also a weak key, is `None`.
    pub fn from_pem(text: &str) -> Option<PublicKey> {
        let body = text
            .trim()
            .strip_prefix("-----BEGIN PUBLIC KEY-----")?
            .strip_suffix("-----END PUBLIC KEY-----")?;
        let der = BASE64.decode(body.trim()).ok()?;
        let raw: [u8; 32] = der.strip_prefix(&DER_HEAD)?.try_into().ok()?;
        let key = VerifyingKey::from_bytes(&raw).ok()?;
        (!key.is_weak()).then_some(PublicKey(key))
    }

    pub fn verify(&self, text: &[u8], signature: &[u8]) -> bool {
        Signature::from_slice(signature).is_ok_and(|s| self.0.verify_strict(text, &s).is_ok())
    }
}

/// The signed version and the sum of `file`. Read only after the signature was checked, and still
/// strictly: any line that is not expected refuses the whole list.
pub fn read_sums(text: &[u8], file: &str) -> Option<(Version, [u8; 32])> {
    let text = std::str::from_utf8(text).ok()?.strip_suffix('\n')?;
    let (head, rest) = text.split_once('\n')?;
    let version = Version::parse_tag(head.strip_prefix(HEAD)?)?;
    let mut names: Vec<&str> = Vec::new();
    let mut found = None;
    for line in rest.split('\n') {
        let (sum, name) = line.split_once("  ")?;
        let plain = !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
        if !plain || names.contains(&name) || names.len() >= MAX_FILES {
            return None;
        }
        names.push(name);
        let sum = digest(sum)?;
        if name == file {
            found = Some(sum);
        }
    }
    Some((version, found?))
}

/// 64 small hexadecimal digits.
fn digest(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0; 32];
    for (byte, pair) in out.iter_mut().zip(hex.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}
