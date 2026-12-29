//! The installer on Windows. A copy of this very test program stands in for it.

use std::path::Path;

use dj_organizer_update::{Installed, setup::SWITCHES};

use super::*;

pub fn system(root: &Path) -> System {
    let uninstaller = root.join("program").join("uninstall.exe");
    fs::write(&uninstaller, "x").unwrap();
    System {
        uninstaller: Some(format!("\"{}\"", uninstaller.display())),
    }
}

#[test]
fn only_the_installed_folder_is_ours() {
    let mut b = Bench::new();
    assert!(b.offer().ours);
    // Another form of the same path is the same folder.
    b.engine.exe = Some(b.path("downloads").join(r"..\program\DESKTOP.EXE"));
    assert!(b.offer().ours);
    let good = b.path("program").join("uninstall.exe");
    let good = good.display();
    for odd in [
        None,
        Some(String::new()),
        Some("\"".into()),
        Some(good.to_string()),
        Some(format!("\"{good}\" /S")),
        Some("\"uninstall.exe\"".into()),
        Some(format!("\"{}\"", b.path("program").display())),
        Some(format!(
            "\"{}\"",
            b.path("tools").join("uninstall.exe").display()
        )),
    ] {
        b.engine.system.uninstaller = odd.clone();
        assert!(!b.offer().ours, "{odd:?}");
    }
    // The registry names another folder that has an uninstaller too.
    fs::write(b.path("tools").join("uninstall.exe"), "x").unwrap();
    let other = b.path("tools").join("uninstall.exe");
    b.engine.system.uninstaller = Some(format!("\"{}\"", other.display()));
    assert!(!b.offer().ours);
}

/// A release whose installer is `program`.
fn release_of(program: &[u8]) -> Bench {
    let b = Bench::new();
    b.publish("v1.0.3", &sums("v1.0.3", program));
    let assets = [(ASSET, program.len()), (SUMS, 200), (SIGNATURE, 64)];
    b.net.put(LATEST, release("v1.0.3", &assets).to_string());
    b.net.put(CDN, program);
    b
}

#[test]
fn the_installer_runs_with_the_silent_switches() {
    let own = fs::read(std::env::current_exe().unwrap()).unwrap();
    let b = release_of(&own);
    let Ok(Installed::Ready(restart)) = b.engine.install(b.load().unwrap()) else {
        panic!()
    };
    assert_eq!(SWITCHES, ["/S", "/UPDATE", "/R"]);
    // The test program takes the switches for names of tests, finds none and ends.
    assert_eq!(restart.start(&[], &[]), Ok(()));
    // The file is still needed; the next start removes it.
    assert_eq!(b.files(&format!("cache/{FOLDER}")), [ASSET]);
    let end = std::time::Instant::now() + Duration::from_secs(20);
    while !b.engine.clean() {
        assert!(std::time::Instant::now() < end, "the installer never ended");
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(b.files("cache").is_empty());
}

#[test]
fn an_installer_exchanged_at_the_last_moment_is_not_started() {
    let b = Bench::new();
    let Ok(Installed::Ready(restart)) = b.engine.install(b.load().unwrap()) else {
        panic!()
    };
    let file = b.path("cache").join(FOLDER).join(ASSET);
    fs::write(&file, "planted").unwrap();
    assert_eq!(restart.start(&[], &[]), Err(Fault::Unsafe.text()));
    assert!(b.files("cache").is_empty());
}

#[test]
fn an_installer_that_is_no_program_changes_nothing() {
    let b = Bench::new();
    let Ok(Installed::Ready(restart)) = b.engine.install(b.load().unwrap()) else {
        panic!()
    };
    let error = restart.start(&[], &[]).unwrap_err();
    assert!(error.contains("nothing was changed"), "{error}");
    b.untouched();
}
