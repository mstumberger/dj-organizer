//! When an update may happen and what is kept over the restart. The network is made up, and so are the
//! tools of the system (crates/update/tests/updates/fake-deb); nothing is ever installed. On Windows no
//! password is asked for, and the installer would start only when the window ends the program.

use std::{
    collections::HashMap,
    fs,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use base64::Engine as _;
use dj_organizer_update::{
    Engine, Kind, System, Version,
    net::{Net, Reply, Unreachable},
    sign::PublicKey,
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Stop,
    deck_tests::{library, until},
    tests::Fixture,
};

const LATEST: &str = "https://api.github.com/repos/mstumberger/dj-organizer/releases/latest";
const FILES: &str = "https://github.com/mstumberger/dj-organizer/releases/download/v1.0.3";
const ASSET: &str = if cfg!(windows) {
    "dj-organizer_1.0.3_x64-setup.exe"
} else {
    "dj-organizer_1.0.3_amd64.deb"
};
const PACKAGE: &[u8] = b"!<arch>\npackage";

type OnGet = Box<dyn Fn(&str) + Send>;

#[derive(Clone, Default)]
struct Web {
    answers: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    asked: Arc<Mutex<Vec<String>>>,
    /// Called for every address.
    then: Arc<Mutex<Option<OnGet>>>,
}

impl Net for Web {
    fn get(&self, url: &str, _: Duration) -> Result<Reply, Unreachable> {
        self.asked.lock().unwrap().push(url.to_owned());
        if let Some(then) = &*self.then.lock().unwrap() {
            then(url);
        }
        let body = self.answers.lock().unwrap().get(url).cloned();
        Ok(Reply {
            status: 200,
            location: None,
            body: Box::new(std::io::Cursor::new(body.ok_or(Unreachable)?)),
        })
    }
}

impl Web {
    fn put(&self, url: &str, body: impl Into<Vec<u8>>) {
        self.answers.lock().unwrap().insert(url.into(), body.into());
    }
}

fn now() -> i64 {
    1_798_286_824
}

/// The system says that its package has put the program here.
#[cfg(target_os = "linux")]
fn installed(f: &Fixture, program: &Path) -> System {
    use std::os::unix::fs::symlink;

    symlink("/bin/true", f.path("new")).unwrap();
    let fakes =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/update/tests/updates/fake-deb");
    for name in ["pkexec", "dpkg-query"] {
        symlink(fakes.join(name), f.path("tools").join(name)).unwrap();
    }
    fs::write(f.path("tools/state"), "installed").unwrap();
    let owner = format!("dj-organizer: {}\n", program.display());
    fs::write(f.path("tools/owner"), owner).unwrap();
    System {
        program: program.to_owned(),
        dpkg_query: f.path("tools/dpkg-query"),
        pkexec: f.path("tools/pkexec"),
    }
}

/// The registry names the uninstaller beside the program.
#[cfg(windows)]
fn installed(_: &Fixture, program: &Path) -> System {
    let uninstaller = program.with_file_name("uninstall.exe");
    fs::write(&uninstaller, "x").unwrap();
    System {
        uninstaller: Some(format!("\"{}\"", uninstaller.display())),
    }
}

/// A desktop whose program is installed, with the signed release v1.0.3.
struct Desk {
    f: Fixture,
    web: Web,
}

impl Desk {
    fn new() -> Self {
        Self::from(Fixture::new())
    }

    fn from(f: Fixture) -> Self {
        for name in ["program", "tools", "cache", "downloads"] {
            fs::create_dir(f.path(name)).unwrap();
        }
        let web = Web::default();
        let key = SigningKey::from_bytes(
            &Sha256::digest(f.path("key").as_os_str().as_encoded_bytes()).into(),
        );
        let sum: String = Sha256::digest(PACKAGE)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let sums = format!("# dj-organizer v1.0.3\n{sum}  {ASSET}\n");
        web.put(&format!("{FILES}/SHA256SUMS.txt"), sums.as_bytes());
        web.put(
            &format!("{FILES}/SHA256SUMS.txt.sig"),
            key.sign(sums.as_bytes()).to_bytes(),
        );
        web.put(&format!("{FILES}/{ASSET}"), PACKAGE);
        let asset =
            |name: &str, size: usize| json!({"name": name, "size": size, "state": "uploaded"});
        let release = json!({
            "tag_name": "v1.0.3", "draft": false, "prerelease": false, "body": "* New <b>pads</b>",
            "assets": [asset(ASSET, PACKAGE.len()), asset("SHA256SUMS.txt", 9), asset("SHA256SUMS.txt.sig", 64)],
        });
        web.put(LATEST, release.to_string());

        let program = f.path("program").join("desktop");
        fs::write(&program, "old").unwrap();
        let system = installed(&f, &program);

        let mut der = vec![
            0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
        ];
        der.extend(key.verifying_key().as_bytes());
        let pem = format!(
            "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----",
            base64::engine::general_purpose::STANDARD.encode(der)
        );
        let engine = Engine {
            net: Box::new(web.clone()),
            key: PublicKey::from_pem(&pem),
            current: Version(1, 0, 2),
            kind: Kind::here().unwrap(),
            exe: Some(program),
            cache: f.path("cache"),
            downloads: Some(f.path("downloads")),
            system,
            loading: Mutex::default(),
        };
        let f = f.with(|app| app.with_updates(Some(engine)).updates_at(now));
        Self { f, web }
    }

    fn asked(&self) -> usize {
        self.web.asked.lock().unwrap().len()
    }

    fn offered(self) -> Self {
        let view = self.f.ok("update_check", json!({}));
        assert_eq!(view["offer"]["version"], "1.0.3");
        self
    }

    fn install(&self) -> Result<Value, String> {
        let set = json!({"home": "/DJ", "now": {"slots": [1]}});
        self.f
            .run("update_install", json!({"version": "1.0.3", "set": set}))
    }

    /// Never on Windows.
    fn password_asked(&self) -> bool {
        self.f.path("tools").join("arguments").exists()
    }

    /// While the network is asked for the package.
    fn during_download(&self, then: impl Fn() + Send + 'static) {
        *self.web.then.lock().unwrap() = Some(Box::new(move |url| {
            if url.ends_with(ASSET) {
                then();
            }
        }));
    }
}

#[test]
fn without_updates_nothing_is_offered() {
    let f = Fixture::new();
    let view = f.ok("update", json!({}));
    assert_eq!(view["on"], false);
    assert_eq!(view["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(
        f.ok("update_check", json!({"daily": true}))["offer"],
        Value::Null
    );
    assert!(f.refused("update_check", json!({})).contains("no updates"));
    f.refused("update_install", json!({"version": "1.0.3"}));
}

#[test]
fn the_daily_check_runs_once_and_can_be_switched_off() {
    let d = Desk::new();
    let daily = || d.f.ok("update_check", json!({"daily": true}));
    d.f.ok("update_auto", json!({"on": false}));
    daily();
    assert_eq!(d.asked(), 0);
    assert_eq!(d.f.ok("update_auto", json!({"on": true}))["auto"], true);
    let view = daily();
    assert_eq!(
        (&view["newer"], &view["offer"]["notes"]),
        (&json!("1.0.3"), &json!("- New <b>pads</b>"))
    );
    daily();
    assert_eq!(d.asked(), 1);
    // By hand it always asks.
    d.f.ok("update_check", json!({}));
    assert_eq!(d.asked(), 2);
    let kept: Value = serde_json::from_slice(&fs::read(d.f.path("config.json")).unwrap()).unwrap();
    assert_eq!(kept["update_checked"], now());
    assert_eq!(kept["update_known"], "1.0.3");
    let home = d.f.path("DJ");
    assert_eq!(
        kept["home"],
        dj_organizer_core::paths::plain(home.to_str().unwrap())
    );
}

#[test]
fn without_a_connection_the_daily_check_is_quiet_and_tried_again() {
    let d = Desk::new();
    d.web.answers.lock().unwrap().remove(LATEST);
    for _ in 0..2 {
        d.f.ok("update_check", json!({"daily": true}));
    }
    assert_eq!(d.asked(), 2);
    let why = d.f.refused("update_check", json!({}));
    assert!(why.contains("cannot be reached"), "{why}");
}

#[test]
fn an_update_keeps_the_open_set_and_tells_the_news_once() {
    let d = Desk::new().offered();
    assert!(!d.password_asked());
    let mut steps = Vec::new();
    let set = json!({"home": "/DJ", "now": {"slots": [1]}});
    let done = d.f.app.dispatch(
        "update_install",
        json!({"version": "1.0.3", "set": set}),
        &mut |p| steps.push(p.step),
    );
    assert_eq!(done, Ok(json!({"restarts": true})));
    assert_eq!(steps.first().unwrap(), "Downloading");
    assert_eq!(steps.last().unwrap(), "Installing");
    #[cfg(target_os = "linux")]
    assert_eq!(fs::read(d.f.path("tools/input")).unwrap(), PACKAGE);
    // The window ends the program: once.
    assert!(d.f.app.take_restart().is_some());
    assert!(d.f.app.take_restart().is_none());
    assert!(!d.f.app.keeps_window_open());
    assert_eq!(d.f.ok("kept_set", json!({})), set);
    assert_eq!(d.f.ok("kept_set", json!({})), Value::Null);
    let news = dj_organizer_update::install::take_news(&d.f.path(""), Version(1, 0, 3));
    assert_eq!(
        news,
        Some(dj_organizer_update::News::Updated(
            "- New <b>pads</b>".into()
        ))
    );
}

/// On Windows the installer opens the old version again when a program is in use.
#[test]
fn an_update_that_was_not_installed_is_told_and_offered_again() {
    let f = Fixture::new();
    let dir = f.path("");
    dj_organizer_update::install::remember_news(&dir, Version(1, 0, 3), "- Pads");
    // The set that was open, and what the last check found.
    fs::write(dir.join("open-set.json"), r#"{"home":"/DJ"}"#).unwrap();
    crate::settings::save(&dir.join("config.json"), "update_known", json!("1.0.3")).unwrap();
    let d = Desk::from(f);
    let view = d.f.ok("update", json!({}));
    assert_eq!(view["news"], json!({"updated": false, "version": "1.0.3"}));
    assert_eq!(view["newer"], "1.0.3");
    assert_eq!(d.f.ok("kept_set", json!({})), json!({"home": "/DJ"}));
    d.f.ok("update_seen", json!({}));
    let d = d.offered();
    assert_eq!(d.install(), Ok(json!({"restarts": true})));
}

#[test]
fn news_is_shown_until_it_was_seen() {
    let f = Fixture::new();
    dj_organizer_update::install::remember_news(&f.path(""), Version(1, 0, 2), "- Pads");
    let d = Desk::from(f);
    for _ in 0..2 {
        let news = d.f.ok("update", json!({}))["news"].clone();
        assert_eq!(news, json!({"updated": true, "notes": "- Pads"}));
    }
    d.f.ok("update_seen", json!({}));
    assert_eq!(d.f.ok("update", json!({}))["news"], Value::Null);
}

#[test]
fn an_update_waits_for_every_job() {
    let d = Desk::new().offered();
    let asked = d.asked();
    for name in [
        "Scanning",
        "Analysing",
        "Moving files",
        "Formatting",
        "Writing the stick",
    ] {
        let job = d.f.app.job(name, Stop::KeepWindow).unwrap();
        let why = d.install().unwrap_err();
        assert!(why.contains(name), "{why}");
        drop(job);
    }
    // A scan and an analysis run beside others.
    let job = d.f.app.scan_job().unwrap();
    assert!(d.install().unwrap_err().contains("Scanning"));
    drop(job);
    // Refused before anything was downloaded.
    assert_eq!(d.asked(), asked);
    assert!(!d.password_asked());
}

#[test]
fn an_update_waits_for_the_music() {
    let f = Fixture::new();
    let ids = library(&f);
    let d = Desk::from(f).offered();
    let asked = d.asked();
    d.f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    d.f.ok("deck", json!({"deck": 0, "action": "play"}));
    until(&d.f, "playing", |v| v["decks"][0]["playing"] == true);
    let why = d.install().unwrap_err();
    assert!(why.contains("Music is playing"), "{why}");
    assert_eq!(d.asked(), asked);
    d.f.ok("player_stop", json!({}));
    until(&d.f, "quiet", |v| v["decks"][0]["playing"] == false);
    assert_eq!(d.install(), Ok(json!({"restarts": true})));
}

/// A controller starts the music during the download: the file waits and is not downloaded again.
#[test]
fn what_starts_during_the_download_is_not_interrupted() {
    let f = Fixture::new();
    let ids = library(&f);
    let d = Arc::new(Desk::from(f).offered());
    d.f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    let inner = Arc::downgrade(&d);
    d.during_download(move || {
        let d = inner.upgrade().unwrap();
        d.f.ok("deck", json!({"deck": 0, "action": "play"}));
        until(&d.f, "playing", |v| v["decks"][0]["playing"] == true);
    });
    let why = d.install().unwrap_err();
    assert!(
        why.contains("Music is playing") && why.contains("waits"),
        "{why}"
    );
    assert!(!d.password_asked());
    let asked = d.asked();
    d.f.ok("player_stop", json!({}));
    until(&d.f, "quiet", |v| v["decks"][0]["playing"] == false);
    assert_eq!(d.install(), Ok(json!({"restarts": true})));
    assert_eq!(d.asked(), asked);
}

#[cfg(target_os = "linux")]
#[test]
fn while_the_system_installs_nothing_starts_and_the_window_stays() {
    let f = Fixture::new();
    let ids = library(&f);
    let d = Desk::from(f).offered();
    d.f.ok("deck_load", json!({"deck": 0, "id": ids[0]}));
    fs::write(d.f.path("tools/wait"), "").unwrap();
    let done = std::thread::scope(|s| {
        let update = s.spawn(|| d.install());
        while !d.password_asked() {
            assert!(!update.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(d.f.app.keeps_window_open());
        let why = d.f.refused("scan", json!({"folders": [d.f.path("music")]}));
        assert!(why.contains("Updating is still running"), "{why}");
        assert!(d.install().unwrap_err().contains("already running"));
        // A controller is not stopped by the window.
        d.f.ok("deck", json!({"deck": 0, "action": "play"}));
        until(&d.f, "playing", |v| v["decks"][0]["playing"] == true);
        fs::remove_file(d.f.path("tools/wait")).unwrap();
        update.join().unwrap()
    });
    // Installed, but the restart waits for the end of the music.
    assert!(done.unwrap()["waits"].as_str().unwrap().contains("Music"));
    assert!(d.f.app.take_restart().is_none());
    assert_eq!(d.f.ok("update", json!({}))["installed"], "1.0.3");
    assert!(d.install().unwrap_err().contains("Restart"));
    d.f.ok("player_stop", json!({}));
    until(&d.f, "quiet", |v| v["decks"][0]["playing"] == false);
    assert_eq!(
        d.f.ok("update_restart", json!({})),
        json!({"restarts": true})
    );
    assert!(d.f.app.take_restart().is_some());
}

#[test]
fn a_cancelled_download_changes_nothing() {
    let d = Arc::new(Desk::new().offered());
    let inner = Arc::downgrade(&d);
    d.during_download(move || {
        inner.upgrade().unwrap().f.ok("update_cancel", json!({}));
    });
    assert_eq!(d.install(), Ok(json!({"cancelled": true})));
    assert!(!d.password_asked() && d.f.app.take_restart().is_none());
    *d.web.then.lock().unwrap() = None;
    // The next try is not cancelled by the last one.
    assert_eq!(d.install(), Ok(json!({"restarts": true})));
}

#[cfg(target_os = "linux")]
#[test]
fn a_refused_password_leaves_the_package_for_the_user() {
    let d = Desk::new().offered();
    fs::write(d.f.path("tools/code"), "126").unwrap();
    let done = d.install().unwrap();
    assert_eq!(done["saved"], json!(d.f.path("downloads").join(ASSET)));
    assert_eq!(done["command"], format!("sudo apt install ./{ASSET}"));
    assert!(done["why"].as_str().unwrap().contains("not confirmed"));
    assert!(d.f.app.take_restart().is_none() && !d.f.app.keeps_window_open());
    assert!(!d.f.path("update.json").exists() && !d.f.path("open-set.json").exists());
}

#[test]
fn an_unsafe_release_or_another_version_is_not_installed() {
    let d = Desk::new().offered();
    let why = d.f.refused("update_install", json!({"version": "1.0.4"}));
    assert!(why.contains("not offered"), "{why}");
    d.web
        .put(&format!("{FILES}/{ASSET}"), &b"!<arch>\nplanted"[..]);
    let why = d.install().unwrap_err();
    assert!(why.contains("not safe"), "{why}");
    assert!(!d.password_asked());
}

/// For example one that runs from target/release.
#[test]
fn a_program_that_was_not_installed_only_shows_the_page() {
    let d = Desk::new();
    if cfg!(windows) {
        fs::remove_file(d.f.path("program").join("uninstall.exe")).unwrap();
    } else {
        fs::write(d.f.path("tools/state"), "not-installed").unwrap();
    }
    let view = d.offered();
    let shown = view.f.ok("update", json!({}));
    let why = shown["offer"]["why_not"].as_str().unwrap();
    assert!(why.contains("release page"), "{why}");
    assert_eq!(view.install().unwrap_err(), why);
    assert!(!view.password_asked());
}
