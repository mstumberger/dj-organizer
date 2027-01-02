//! Versions, the check for a release, the signature, the download and the installation. Everything
//! against a network in memory and temporary folders; keys are made when a test starts.

#[cfg(target_os = "linux")]
mod deb;
#[cfg(windows)]
mod setup;

use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use base64::Engine as _;
use dj_organizer_update::{
    Engine, Fault, Kind, News, Offer, System, Verified, Version,
    check::{MAX_FILE, RELEASES_URL, SIGNATURE, SUMS, due, plain_notes},
    download::FOLDER,
    install::{remember_news, take_news},
    net::{Net, Reply, Unreachable, https_host},
    sign::{KEY_FILE, NO_KEY, PublicKey, read_sums},
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const LATEST: &str = "https://api.github.com/repos/mstumberger/dj-organizer/releases/latest";
const FILES: &str = "https://github.com/mstumberger/dj-organizer/releases/download";
const CDN: &str = "https://release-assets.githubusercontent.com/x";
const DEB: &str = "dj-organizer_1.0.3_amd64.deb";
const SETUP: &str = "dj-organizer_1.0.3_x64-setup.exe";
const ASSET: &str = if cfg!(windows) { SETUP } else { DEB };
const OTHER: &str = if cfg!(windows) { DEB } else { SETUP };
const PACKAGE: &[u8] = b"!<arch>\npackage";
const NOW: Version = Version(1, 0, 2);
const NEW: Version = Version(1, 0, 3);

// ---- a network in memory

#[derive(Clone)]
struct Answer {
    status: u16,
    location: Option<String>,
    body: Vec<u8>,
    /// The connection breaks after so many bytes.
    breaks: Option<usize>,
}

#[derive(Clone, Default)]
struct Fake {
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Bytes read of the last answer.
    read: Arc<AtomicU64>,
}

struct Body {
    data: io::Cursor<Vec<u8>>,
    breaks: Option<usize>,
    read: Arc<AtomicU64>,
}

impl Read for Body {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let at = self.data.position() as usize;
        let limit = match self.breaks {
            Some(b) if at >= b => return Err(io::ErrorKind::ConnectionReset.into()),
            Some(b) => out.len().min(b - at),
            None => out.len(),
        };
        let n = self.data.read(&mut out[..limit])?;
        self.read.fetch_add(n as u64, Ordering::Relaxed);
        Ok(n)
    }
}

impl Net for Fake {
    fn get(&self, url: &str, _: Duration) -> Result<Reply, Unreachable> {
        self.asked.lock().unwrap().push(url.to_owned());
        let a = self.answers.lock().unwrap().get(url).cloned();
        let a = a.ok_or(Unreachable)?;
        let read = self.read.clone();
        read.store(0, Ordering::Relaxed);
        Ok(Reply {
            status: a.status,
            location: a.location,
            body: Box::new(Body {
                data: io::Cursor::new(a.body),
                breaks: a.breaks,
                read,
            }),
        })
    }
}

impl Fake {
    fn put(&self, url: &str, body: impl AsRef<[u8]>) {
        self.answer(url, 200, None, body.as_ref());
    }

    fn put_status(&self, url: &str, status: u16, location: Option<&str>) {
        self.answer(url, status, location, b"");
    }

    fn answer(&self, url: &str, status: u16, location: Option<&str>, body: &[u8]) {
        let answer = Answer {
            status,
            location: location.map(str::to_owned),
            body: body.to_vec(),
            breaks: None,
        };
        self.answers.lock().unwrap().insert(url.into(), answer);
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().clone()
    }
}

/// An answer about a release, made after GitHub's REST documentation, not recorded.
fn release(tag: &str, assets: &[(&str, usize)]) -> Value {
    let assets: Vec<_> = assets
        .iter()
        .map(|(name, size)| {
            json!({
                "name": name, "size": size, "state": "uploaded",
                "browser_download_url": format!("https://github.com/{name}"),
            })
        })
        .collect();
    json!({"tag_name": tag, "draft": false, "prerelease": false, "body": "* New pads", "assets": assets})
}

fn named(tag: &str) -> String {
    ASSET.replace("1.0.3", tag.trim_start_matches('v'))
}

fn full(tag: &str) -> Value {
    release(
        tag,
        &[(&named(tag), PACKAGE.len()), (SUMS, 200), (SIGNATURE, 64)],
    )
}

// ---- a key and a signed release

/// Only for this run.
fn key() -> SigningKey {
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let n = N.fetch_add(1, Ordering::Relaxed);
    SigningKey::from_bytes(&Sha256::digest(format!("{t}-{}-{n}", std::process::id())).into())
}

fn pem(raw: &[u8; 32]) -> String {
    let mut der = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    der.extend(raw);
    let text = base64::engine::general_purpose::STANDARD.encode(der);
    format!("-----BEGIN PUBLIC KEY-----\n{text}\n-----END PUBLIC KEY-----\n")
}

fn public(key: &SigningKey) -> PublicKey {
    PublicKey::from_pem(&pem(key.verifying_key().as_bytes())).unwrap()
}

fn hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn sums(tag: &str, package: &[u8]) -> String {
    format!(
        "# dj-organizer {tag}\n{}  {OTHER}\n{}  {}\n",
        hex(b"other"),
        hex(package),
        named(tag)
    )
}

struct Bench {
    dir: TempDir,
    net: Fake,
    key: SigningKey,
    engine: Engine,
}

impl Bench {
    /// An installed program in `<folder>/program`, a Downloads folder and the signed release v1.0.3.
    fn new() -> Bench {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["program", "downloads", "tools", "cache"] {
            fs::create_dir(root.join(name)).unwrap();
        }
        let exe = root.join("program/desktop.exe");
        fs::write(&exe, "old program").unwrap();
        let (net, key) = (Fake::default(), key());
        let engine = Engine {
            net: Box::new(net.clone()),
            key: Some(public(&key)),
            current: NOW,
            kind: Kind::here().unwrap(),
            exe: Some(exe),
            cache: root.join("cache"),
            downloads: Some(root.join("downloads")),
            system: system(root),
            loading: Mutex::default(),
        };
        let bench = Bench {
            dir,
            net,
            key,
            engine,
        };
        bench.publish("v1.0.3", &sums("v1.0.3", PACKAGE));
        bench
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// The file comes after a redirect, as it does in real life.
    fn publish(&self, tag: &str, text: &str) {
        self.net.put(LATEST, full(tag).to_string());
        self.sign(tag, text);
        let file = format!("{FILES}/{tag}/{}", named(tag));
        self.net.put_status(&file, 302, Some(CDN));
        self.net.put(CDN, PACKAGE);
    }

    fn sign(&self, tag: &str, text: &str) {
        self.net.put(&format!("{FILES}/{tag}/{SUMS}"), text);
        let signature = self.key.sign(text.as_bytes()).to_bytes();
        self.net
            .put(&format!("{FILES}/{tag}/{SIGNATURE}"), signature);
    }

    fn offer(&self) -> Offer {
        self.engine.check().unwrap().unwrap()
    }

    fn load(&self) -> Result<Verified, Fault> {
        self.engine
            .download(&self.offer(), &AtomicBool::new(false), &mut |_, _| {})
    }

    /// The fault of a download that must leave nothing behind.
    #[track_caller]
    fn refused(&self) -> Fault {
        let fault = self.load().err().expect("the download should be refused");
        self.untouched();
        fault
    }

    #[track_caller]
    fn untouched(&self) {
        assert!(self.files("cache").is_empty());
        assert!(self.files("downloads").is_empty());
        assert_eq!(
            fs::read(self.path("program/desktop.exe")).unwrap(),
            b"old program"
        );
    }

    fn files(&self, dir: &str) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.path(dir))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn file_asked(&self) -> bool {
        self.net
            .asked()
            .iter()
            .any(|u| u.ends_with(ASSET) || u == CDN)
    }
}

#[cfg(target_os = "linux")]
fn system(root: &std::path::Path) -> System {
    deb::system(root)
}

#[cfg(windows)]
fn system(root: &std::path::Path) -> System {
    setup::system(root)
}

// ---- versions

#[test]
fn versions_are_parsed_strictly() {
    // The release workflow compares its input with this version.
    assert!(Version::parse(env!("CARGO_PKG_VERSION")).is_some());
    assert_eq!(Version::parse_tag("v1.0.2"), Some(Version(1, 0, 2)));
    assert_eq!(Version::parse_tag("v10.20.300"), Some(Version(10, 20, 300)));
    let long = format!("v{}.0.0", "9".repeat(400));
    for bad in [
        "",
        "v",
        "1.0.2",
        "V1.0.2",
        "v1.0",
        "v1.0.2.3",
        "v1.0.2-rc1",
        "v1.0.2+x",
        "v01.0.2",
        "v1.00.2",
        "v1..2",
        "v1.0.",
        "v.1.0",
        "v-1.0.2",
        "v+1.0.2",
        "v1.0.2 ",
        " v1.0.2",
        "v1.0.2\n",
        "v1.0.2/../../x",
        "v1.0.\u{0662}",
        "v1.0.2\0",
        "vv1.0.2",
        "v4294967296.0.0",
        &long,
    ] {
        assert_eq!(Version::parse_tag(bad), None, "{bad:?}");
    }
}

#[test]
fn versions_are_compared_as_numbers() {
    let v = |s| Version::parse(s).unwrap();
    assert!(v("1.0.10") > v("1.0.9") && v("1.10.0") > v("1.9.9") && v("2.0.0") > v("1.99.99"));
    assert_eq!(v("1.0.3").to_string(), "1.0.3");
}

// ---- the check for a release

#[test]
fn only_a_newer_release_is_offered() {
    let b = Bench::new();
    let offer = b.offer();
    assert_eq!((offer.version, offer.signed, offer.ours), (NEW, true, true));
    assert_eq!(offer.notes, "- New pads");
    assert_eq!(offer.size, PACKAGE.len() as u64);
    assert_eq!(b.engine.hindrance(&offer), None);
    for tag in [
        "v1.0.2",
        "v1.0.1",
        "v0.9.9",
        "v1.0.3-rc1",
        "1.0.3",
        "latest",
        "v9.9.9.9",
        "",
    ] {
        b.net.put(LATEST, full(tag).to_string());
        assert_eq!(b.engine.check(), Ok(None), "{tag}");
    }
}

#[test]
fn drafts_and_prereleases_are_not_offered() {
    let b = Bench::new();
    for flag in ["draft", "prerelease"] {
        let mut json = full("v1.0.3");
        json[flag] = true.into();
        b.net.put(LATEST, json.to_string());
        assert_eq!(b.engine.check(), Ok(None), "{flag}");
        json.as_object_mut().unwrap().remove(flag);
        b.net.put(LATEST, json.to_string());
        assert_eq!(b.engine.check(), Err(Fault::Answer), "without {flag}");
    }
}

#[test]
fn strange_answers_are_errors() {
    let b = Bench::new();
    let whole = full("v1.0.3").to_string();
    for body in [
        "",
        "null",
        "[]",
        "{}",
        "<html></html>",
        &whole[..whole.len() - 5],
        "{\"tag_name\": 5}",
    ] {
        b.net.put(LATEST, body);
        assert_eq!(b.engine.check(), Err(Fault::Answer), "{body}");
    }
    for (status, fault) in [
        (403, Fault::Busy),
        (429, Fault::Busy),
        (404, Fault::Missing),
        (410, Fault::Answer),
        (500, Fault::Answer),
        (204, Fault::Answer),
    ] {
        b.net.put_status(LATEST, status, None);
        assert_eq!(b.engine.check(), Err(fault), "{status}");
    }
    b.net.answers.lock().unwrap().clear();
    assert_eq!(b.engine.check(), Err(Fault::Offline));
}

#[test]
fn an_oversized_answer_is_refused() {
    let b = Bench::new();
    let mut json = full("v1.0.3");
    json["body"] = "a".repeat(1024 * 1024).into();
    b.net.put(LATEST, json.to_string());
    assert_eq!(b.engine.check(), Err(Fault::Answer));
    assert_eq!(b.net.read.load(Ordering::Relaxed), 1024 * 1024 + 1);
}

#[test]
fn a_release_without_our_file_is_not_offered() {
    let b = Bench::new();
    let path = format!("../{ASSET}");
    let wrong = ASSET.replace("1.0.3", "1.0.4");
    let assets = [
        (OTHER, 5),
        (&path, 5),
        (&wrong, 5),
        (SUMS, 5),
        (SIGNATURE, 64),
    ];
    b.net.put(LATEST, release("v1.0.3", &assets).to_string());
    assert_eq!(b.engine.check(), Ok(None));
    // Still being uploaded.
    let mut json = full("v1.0.3");
    json["assets"][0]["state"] = "open".into();
    b.net.put(LATEST, json.to_string());
    assert_eq!(b.engine.check(), Ok(None));
    for size in [0, MAX_FILE as usize + 1] {
        b.net
            .put(LATEST, release("v1.0.3", &[(ASSET, size)]).to_string());
        assert_eq!(b.engine.check(), Err(Fault::Answer), "{size}");
    }
}

#[test]
fn addresses_are_read_strictly() {
    assert_eq!(https_host("https://github.com/a?b=1"), Some("github.com"));
    for bad in [
        "http://github.com/a",
        "HTTPS://github.com/a",
        "https://github.com",
        "https://github.com:444/a",
        "https://github.com@evil.invalid/a",
        "https://evil.invalid\\@github.com/a",
        "https://GitHub.com/a",
        "https:///a",
        "https://github.com/a b",
        "https://github.com/\n",
        "https://github.com?/a",
        "https://github.com#/a",
        "//github.com/a",
        "/a",
        "",
        "https://g\u{0456}thub.com/a",
        "file:///etc/passwd",
    ] {
        assert_eq!(https_host(bad), None, "{bad:?}");
    }
    let long = format!("https://github.com/{}", "a".repeat(5000));
    assert_eq!(https_host(&long), None);
    // The page for a download by hand is ours too.
    assert_eq!(https_host(RELEASES_URL), Some("github.com"));
}

#[test]
fn the_check_stays_on_the_api_server() {
    let b = Bench::new();
    let moved = "https://api.github.com/repositories/1/releases/latest";
    b.net.put(moved, full("v1.0.3").to_string());
    b.net.put_status(LATEST, 301, Some(moved));
    assert!(b.engine.check().unwrap().is_some());
    for foreign in [
        "https://evil.invalid/x",
        "http://api.github.com/x",
        "https://github.com/x",
        "https://api.github.com.evil.invalid/x",
        "/relative",
    ] {
        b.net.put(foreign, full("v1.0.3").to_string());
        b.net.put_status(LATEST, 302, Some(foreign));
        assert_eq!(b.engine.check(), Err(Fault::Answer), "{foreign}");
        assert!(!b.net.asked().iter().any(|u| u == foreign), "{foreign}");
    }
    b.net.put_status(LATEST, 302, None);
    assert_eq!(b.engine.check(), Err(Fault::Answer));
    // A circle of redirects.
    let before = b.net.asked().len();
    b.net.put_status(LATEST, 302, Some(LATEST));
    assert_eq!(b.engine.check(), Err(Fault::Answer));
    assert_eq!(b.net.asked().len() - before, 4);
}

#[test]
fn notes_are_plain_and_short() {
    let notes = plain_notes(
        "## New\r\n\r\n* **Bold** by @someone in https://x.invalid/1\n- Click https://evil.invalid now\n\u{202e}turned\u{1b}[31m\0\n**Full Changelog**: https://x.invalid\n",
    );
    assert_eq!(notes, "New\n- Bold\n- Click now\nturned[31m");
    assert_eq!(plain_notes(&notes), notes);
    assert!(plain_notes(&"č".repeat(100_000)).chars().count() <= 2003);
    assert!(plain_notes(&"a\n".repeat(100_000)).lines().count() <= 41);
    assert_eq!(plain_notes(""), "");
}

#[test]
fn the_automatic_check_runs_once_a_day() {
    let now = 1_798_286_824;
    assert!(due(0, now));
    assert!(!due(now, now) && !due(now - 86_399, now));
    assert!(due(now - 86_400, now));
    // The clock was changed.
    assert!(due(now + 1000, now) && due(i64::MAX, now) && due(i64::MIN, now));
}

// ---- the signature

/// RFC 8032, section 7.1, test 3: key, message and signature are from the standard, not from here.
#[test]
fn the_test_vector_of_the_standard_is_accepted() {
    let bytes = |s: &str| -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    };
    let raw = bytes("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025");
    let signature = bytes(
        "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
    );
    let key = PublicKey::from_pem(&pem(&raw.try_into().unwrap())).unwrap();
    assert!(key.verify(&[0xaf, 0x82], &signature));
    assert!(!key.verify(&[0xaf, 0x83], &signature));
}

#[test]
fn only_a_whole_public_key_is_a_key() {
    let good = pem(key().verifying_key().as_bytes());
    // Git on Windows may change the ends of lines.
    assert!(PublicKey::from_pem(&good).is_some());
    assert!(PublicKey::from_pem(&good.replace('\n', "\r\n")).is_some());
    assert!(PublicKey::from_pem(NO_KEY).is_none());
    let mut identity = [0; 32];
    identity[0] = 1;
    for bad in [
        "",
        "-----BEGIN PUBLIC KEY-----\n-----END PUBLIC KEY-----",
        &good.replace("PUBLIC", "PRIVATE"),
        &format!("{good}{good}"),
        &good[..60],
        &pem(&identity),
        &pem(&[0; 32]),
    ] {
        assert!(PublicKey::from_pem(bad).is_none(), "{bad}");
    }
}

/// The repository holds "NO KEY" or a real key, never something broken.
#[test]
fn the_key_file_is_empty_or_valid() {
    assert!(KEY_FILE.trim() == NO_KEY || PublicKey::from_pem(KEY_FILE).is_some());
}

#[test]
fn the_signed_list_is_read_strictly() {
    let good = sums("v1.0.3", PACKAGE);
    assert_eq!(
        read_sums(good.as_bytes(), ASSET),
        Some((NEW, Sha256::digest(PACKAGE).into()))
    );
    let line = format!("{}  {ASSET}\n", hex(PACKAGE));
    for bad in [
        String::new(),
        good.trim_end().to_owned(),
        good.replace(ASSET, "other"),
        good.replace("# dj-organizer v1.0.3\n", ""),
        good.replace("# dj-organizer", "# other-program"),
        good.replace("# dj-organizer v1.0.3", "# dj-organizer v1.0.3-rc1"),
        good.replace('\n', "\r\n"),
        good.replace("  ", " *"),
        good.to_uppercase(),
        format!("{good}{line}"),
        format!("{good}\n"),
        format!("{good}# dj-organizer v9.9.9\n"),
        format!("{good}{}  ../x\n", hex(b"x")),
        format!("{good}abc  x\n"),
    ] {
        assert!(read_sums(bad.as_bytes(), ASSET).is_none(), "{bad}");
    }
    assert!(read_sums(&[0xff, b'\n'], ASSET).is_none());
}

// ---- the download

#[test]
fn a_signed_release_is_downloaded_and_checked() {
    let b = Bench::new();
    let new = b.load().unwrap();
    assert_eq!(new.version(), NEW);
    assert_eq!(b.files(&format!("cache/{FOLDER}")), [ASSET]);
    let file = b.path(&format!("cache/{FOLDER}/{ASSET}"));
    assert_eq!(fs::read(file).unwrap(), PACKAGE);
    // Only addresses made of constants, and an allowed file server.
    assert_eq!(
        b.net.asked(),
        [
            LATEST.to_owned(),
            format!("{FILES}/v1.0.3/{SUMS}"),
            format!("{FILES}/v1.0.3/{SIGNATURE}"),
            format!("{FILES}/v1.0.3/{ASSET}"),
            CDN.to_owned()
        ]
    );
    // What nobody installs is removed.
    drop(new);
    b.untouched();
}

#[test]
fn an_address_from_the_answer_is_never_used() {
    let b = Bench::new();
    let mut json = full("v1.0.3");
    for asset in json["assets"].as_array_mut().unwrap() {
        asset["browser_download_url"] = "https://evil.invalid/program".into();
    }
    b.net.put(LATEST, json.to_string());
    assert!(b.load().is_ok());
    assert!(!b.net.asked().iter().any(|u| u.contains("evil")));
}

#[test]
fn a_wrong_signature_stops_before_the_file_is_downloaded() {
    let good = sums("v1.0.3", PACKAGE);
    let b = Bench::new();
    let right = b.key.sign(good.as_bytes()).to_bytes();
    let foreign = key().sign(good.as_bytes()).to_bytes();
    let mut flipped = right;
    flipped[10] ^= 1;
    let other = b.key.sign(sums("v1.0.3", b"other").as_bytes()).to_bytes();
    let long = [&right[..], &[0]].concat();
    // The same signature with an s that is not reduced would be a second form of it.
    let huge = [&right[..32], &[0xff; 32]].concat();
    for (name, signature) in [
        ("another key", &foreign[..]),
        ("one bit", &flipped),
        ("for another text", &other),
        ("cut", &right[..63]),
        ("too long", &long),
        ("empty", &[]),
        ("not reduced", &huge),
    ] {
        b.net.put(&format!("{FILES}/v1.0.3/{SIGNATURE}"), signature);
        assert_eq!(b.refused(), Fault::Unsafe, "{name}");
        assert!(!b.file_asked(), "{name}");
    }
}

#[test]
fn a_changed_list_is_refused() {
    let b = Bench::new();
    let list = format!("{FILES}/v1.0.3/{SUMS}");
    b.net.put(&list, sums("v1.0.3", b"planted"));
    assert_eq!(b.refused(), Fault::Unsafe);
    b.net.put(&list, [b'a'; 9000]);
    assert_eq!(b.refused(), Fault::Answer);
    assert!(!b.file_asked());
}

/// An old release with a right signature, offered as a new one.
#[test]
fn a_replayed_old_release_is_refused() {
    let b = Bench::new();
    for signed in ["v1.0.1", "v1.0.2", "v1.0.3"] {
        b.publish("v1.0.9", &sums(signed, PACKAGE));
        assert_eq!(b.refused(), Fault::Unsafe, "{signed}");
        // Also when the list names the file of the offered version.
        let text = sums("v1.0.9", PACKAGE)
            .replace("# dj-organizer v1.0.9", &format!("# dj-organizer {signed}"));
        b.publish("v1.0.9", &text);
        assert_eq!(b.refused(), Fault::Unsafe, "{signed}");
    }
    assert!(!b.file_asked());
}

#[test]
fn an_offer_that_is_not_newer_is_refused_at_the_download_too() {
    let mut b = Bench::new();
    let offer = b.offer();
    b.engine.current = NEW;
    let done = b
        .engine
        .download(&offer, &AtomicBool::new(false), &mut |_, _| {});
    assert_eq!(done.err(), Some(Fault::Unsafe));
    b.untouched();
}

#[test]
fn a_list_without_our_file_is_refused() {
    let b = Bench::new();
    b.publish(
        "v1.0.3",
        &format!("# dj-organizer v1.0.3\n{}  {OTHER}\n", hex(b"other")),
    );
    assert_eq!(b.refused(), Fault::Unsafe);
}

#[test]
fn a_wrong_file_is_refused() {
    let b = Bench::new();
    let mut other = PACKAGE.to_vec();
    other[3] ^= 1;
    b.net.put(CDN, other);
    assert_eq!(b.refused(), Fault::Unsafe);
}

#[test]
fn an_interrupted_download_leaves_nothing() {
    let b = Bench::new();
    b.net.answers.lock().unwrap().get_mut(CDN).unwrap().breaks = Some(5);
    assert_eq!(b.refused(), Fault::Broken);
    // The server ends too early, without an error.
    b.net.put(CDN, &PACKAGE[..5]);
    assert_eq!(b.refused(), Fault::Broken);
}

#[test]
fn a_longer_download_stops_at_the_announced_size() {
    let b = Bench::new();
    b.net.put(CDN, vec![7; 5 * 1024 * 1024]);
    assert_eq!(b.refused(), Fault::Unsafe);
    // While downloading, not only at the end.
    assert!(b.net.read.load(Ordering::Relaxed) <= 64 * 1024);
}

#[test]
fn a_download_goes_only_to_known_servers() {
    let b = Bench::new();
    let file = format!("{FILES}/v1.0.3/{ASSET}");
    for foreign in [
        "https://evil.invalid/x",
        "http://github.com/x",
        "https://githubusercontent.com/x",
        "https://release-assets.githubusercontent.com.evil.invalid/x",
        "https://api.github.com/x",
    ] {
        b.net.put(foreign, PACKAGE);
        b.net.put_status(&file, 302, Some(foreign));
        assert_eq!(b.refused(), Fault::Answer, "{foreign}");
        assert!(!b.net.asked().iter().any(|u| u == foreign));
    }
}

#[test]
fn nothing_is_installed_without_a_key() {
    let mut b = Bench::new();
    b.engine.key = PublicKey::from_pem(NO_KEY);
    let offer = b.offer();
    assert!(offer.signed);
    assert_eq!(b.engine.hindrance(&offer), Some(Fault::Unsigned));
    assert_eq!(b.refused(), Fault::Unsigned);
    // Without a key the files of the release are not even asked for.
    assert!(b.net.asked().iter().all(|u| u == LATEST));
}

#[test]
fn an_unsigned_release_is_not_installed() {
    let b = Bench::new();
    for missing in [SUMS, SIGNATURE] {
        let assets: Vec<_> = [(ASSET, PACKAGE.len()), (SUMS, 5), (SIGNATURE, 64)]
            .into_iter()
            .filter(|a| a.0 != missing)
            .collect();
        b.net.put(LATEST, release("v1.0.3", &assets).to_string());
        assert_eq!(b.engine.hindrance(&b.offer()), Some(Fault::Unsigned));
        assert_eq!(b.refused(), Fault::Unsigned);
    }
}

/// For example one that runs from target/release: the new version is known, and nothing is replaced.
#[test]
fn a_program_that_was_not_installed_is_not_replaced() {
    let mut b = Bench::new();
    let copy = b.path("cache/../copy.exe");
    fs::write(&copy, "old program").unwrap();
    for exe in [Some(copy), Some(b.path("program/not-there")), None] {
        b.engine.exe = exe;
        let offer = b.offer();
        assert_eq!(b.engine.hindrance(&offer), Some(Fault::Foreign));
        assert_eq!(b.refused(), Fault::Foreign);
    }
    assert!(b.net.asked().iter().all(|u| u == LATEST));
}

#[test]
fn a_cancelled_download_leaves_nothing() {
    let b = Bench::new();
    let offer = b.offer();
    let cancel = AtomicBool::new(false);
    let result = b.engine.download(&offer, &cancel, &mut |_, _| {
        cancel.store(true, Ordering::Relaxed);
    });
    assert_eq!(result.err(), Some(Fault::Cancelled));
    b.untouched();
}

#[test]
fn a_file_changed_after_the_check_is_not_installed() {
    let b = Bench::new();
    let new = b.load().unwrap();
    let file = b.path(&format!("cache/{FOLDER}/{ASSET}"));
    fs::remove_file(&file).unwrap();
    fs::write(&file, "planted").unwrap();
    assert_eq!(b.engine.install(new).err(), Some(Fault::Unsafe));
    b.untouched();
}

#[test]
fn leftovers_are_removed_and_nothing_else() {
    let b = Bench::new();
    assert!(b.engine.clean());
    fs::create_dir(b.path(&format!("cache/{FOLDER}"))).unwrap();
    fs::write(b.path(&format!("cache/{FOLDER}/half")), "x").unwrap();
    fs::write(b.path("cache/mine"), "x").unwrap();
    assert!(b.engine.clean());
    assert_eq!(b.files("cache"), ["mine"]);
}

// ---- told after the update

#[test]
fn news_is_told_once_and_only_when_it_is_true() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let file = dir.join("update.json");
    assert_eq!(take_news(dir, NEW), None);
    remember_news(dir, NEW, "- New\u{202e}\n## https://evil.invalid x");
    assert_eq!(take_news(dir, NEW), Some(News::Updated("- New\nx".into())));
    assert_eq!(take_news(dir, NEW), None);
    // The installer did not get through.
    remember_news(dir, NEW, "- New");
    assert_eq!(take_news(dir, NOW), Some(News::NotInstalled(NEW)));
    assert!(!file.exists());
    // Something newer is there already.
    remember_news(dir, NOW, "- New");
    assert_eq!(take_news(dir, NEW), None);
    for odd in ["", "broken", r#"{"version": "x", "notes": ""}"#] {
        fs::write(&file, odd).unwrap();
        assert_eq!(take_news(dir, NOW), None);
    }
}

#[test]
fn every_fault_has_a_sentence() {
    for fault in [
        Fault::Offline,
        Fault::Busy,
        Fault::Missing,
        Fault::Answer,
        Fault::Broken,
        Fault::Unsafe,
        Fault::Unsigned,
        Fault::Foreign,
        Fault::Disk,
        Fault::Cancelled,
    ] {
        assert!(fault.text().ends_with('.'), "{fault:?}");
    }
}
