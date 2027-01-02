//! The package on Linux. `pkexec`, `dpkg-query` and `apt-get` are stand-ins, see `fake-deb`.

use std::{
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

use dj_organizer_update::{
    Installed, Refusal,
    deb::{SCRIPT, by_hand},
};

use super::*;

fn fakes() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/updates/fake-deb")
}

pub fn system(root: &Path) -> System {
    let tools = root.join("tools");
    for name in ["pkexec", "dpkg-query"] {
        symlink(fakes().join(name), tools.join(name)).unwrap();
    }
    let program = root.join("program/desktop.exe");
    fs::write(tools.join("state"), "installed").unwrap();
    let owner = format!("dj-organizer: {}\n", program.display());
    fs::write(tools.join("owner"), owner).unwrap();
    System {
        program,
        dpkg_query: tools.join("dpkg-query"),
        pkexec: tools.join("pkexec"),
    }
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o777
}

impl Bench {
    fn write(&self, name: &str, text: impl AsRef<[u8]>) {
        fs::write(self.path(name), text).unwrap();
    }

    fn password_asked(&self) -> bool {
        self.path("tools/arguments").exists()
    }

    /// The package puts another program in place; an offer for the old one is still at hand.
    fn installed_as(&self, program: &str) -> Verified {
        let new = self.load().unwrap();
        let exe = self.path("program/desktop.exe");
        fs::remove_file(&exe).unwrap();
        symlink(program, exe).unwrap();
        new
    }
}

#[test]
fn the_package_is_recognised_by_path_and_owner() {
    let b = Bench::new();
    assert!(b.offer().ours);
    let exe = b.path("program/desktop.exe");
    assert_eq!(
        fs::read_to_string(b.path("tools/questions")).unwrap(),
        format!(
            "-W -f=${{db:Status-Status}} dj-organizer\n-S {}\n",
            exe.display()
        )
    );
}

#[test]
fn another_path_is_not_the_package() {
    let mut b = Bench::new();
    b.write("copy", "old program");
    let own = b.path("program/desktop.exe");
    for exe in [b.path("copy"), b.path("program/./desktop.exe")] {
        b.engine.exe = Some(exe);
        assert!(!b.offer().ours, "{:?}", b.engine.exe);
    }
    // A link in the place of the program.
    b.engine.exe = Some(own.clone());
    fs::remove_file(&own).unwrap();
    symlink(b.path("copy"), &own).unwrap();
    assert!(!b.offer().ours);
    assert!(!b.path("tools/questions").exists());
}

#[test]
fn odd_answers_are_not_the_package() {
    let b = Bench::new();
    let exe = b.path("program/desktop.exe").display().to_string();
    for state in [
        "",
        "not-installed",
        "config-files",
        "half-installed",
        "unpacked",
        "installed\n",
        "installedinstalled",
    ] {
        b.write("tools/state", state);
        assert!(!b.offer().ours, "{state:?}");
    }
    b.write("tools/state", "installed");
    let owner = format!("dj-organizer: {exe}\n");
    for odd in [
        "",
        "other: /usr/bin/dj-organizer-desktop\n",
        owner.trim_end(),
        &owner.repeat(2),
        &format!("diversion by other from: {exe}\n{owner}"),
        &owner.repeat(500),
        &format!("dj-organizer, other: {exe}\n"),
    ] {
        b.write("tools/owner", odd);
        assert!(!b.offer().ours, "{odd:?}");
    }
    b.write("tools/owner", &owner);
    assert!(b.offer().ours);
    // An error in spite of the right answer.
    b.write("tools/error", "1");
    assert!(!b.offer().ours);
}

#[test]
fn a_missing_or_hanging_system_is_not_the_package() {
    let mut b = Bench::new();
    b.write("tools/hangs", "");
    let start = Instant::now();
    assert!(!b.offer().ours);
    assert!(start.elapsed() < Duration::from_secs(20));
    b.engine.system.dpkg_query = b.path("not-there");
    assert!(!b.offer().ours);
}

#[test]
fn the_package_is_downloaded_into_a_private_folder() {
    let b = Bench::new();
    let folder = b.path(&format!("cache/{FOLDER}"));
    // What an earlier download left, with loose rights.
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("left"), "x").unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o777)).unwrap();
    let mut seen = Vec::new();
    let new = b
        .engine
        .download(&b.offer(), &AtomicBool::new(false), &mut |_, _| {
            seen.push((mode(&folder), mode(&folder.join(DEB))));
        })
        .unwrap();
    assert!(!seen.is_empty() && seen.iter().all(|m| *m == (0o700, 0o600)));
    assert_eq!(b.files(&format!("cache/{FOLDER}")), [DEB]);
    assert_eq!((mode(&folder), mode(&folder.join(DEB))), (0o700, 0o400));
    assert!(!b.password_asked());
    drop(new);
    b.untouched();
}

#[test]
fn a_planted_folder_is_not_used() {
    let b = Bench::new();
    fs::create_dir(b.path("foreign")).unwrap();
    b.write("foreign/file", "theirs");
    symlink(b.path("foreign"), b.path(&format!("cache/{FOLDER}"))).unwrap();
    assert_eq!(b.load().err(), Some(Fault::Disk));
    b.engine.clean();
    assert_eq!(b.files("foreign"), ["file"]);
    assert!(!b.password_asked());
}

#[test]
fn the_system_gets_one_fixed_command_and_the_checked_package() {
    let b = Bench::new();
    let mut json = full("v1.0.3");
    json["body"] = "$(reboot); --option".into();
    b.net.put(LATEST, json.to_string());
    let new = b.installed_as("/bin/true");
    let Ok(Installed::Ready(restart)) = b.engine.install(new) else {
        panic!()
    };
    let args = fs::read_to_string(b.path("tools/arguments")).unwrap();
    assert_eq!(
        args.lines().collect::<Vec<_>>(),
        [
            "--disable-internal-agent",
            "/bin/sh",
            "-c",
            SCRIPT,
            "dj-organizer",
            &hex(PACKAGE)
        ]
    );
    assert_eq!(fs::read(b.path("tools/input")).unwrap(), PACKAGE);
    assert_eq!(restart.start(&[], &[]), Ok(()));
    assert!(b.files("downloads").is_empty() && b.files("cache").is_empty());
}

#[test]
fn a_refused_installation_keeps_the_package_in_downloads() {
    for (code, why) in [
        ("126", Refusal::Cancelled),
        ("127", Refusal::Cancelled),
        ("64", Refusal::Failed),
        ("65", Refusal::Failed),
        ("66", Refusal::Failed),
        ("1", Refusal::Failed),
    ] {
        let b = Bench::new();
        b.write("tools/code", code);
        // A link that somebody planted is not followed.
        symlink(
            b.path("program/desktop.exe"),
            b.path(&format!("downloads/{DEB}.part")),
        )
        .unwrap();
        let Ok(Installed::Saved(path, reason)) = b.engine.install(b.load().unwrap()) else {
            panic!()
        };
        assert_eq!(reason, why, "{code}");
        assert!(why.text().ends_with('.'));
        assert_eq!(path, b.path("downloads").join(DEB));
        assert_eq!(
            (fs::read(&path).unwrap(), mode(&path)),
            (PACKAGE.into(), 0o644)
        );
        assert_eq!(b.files("downloads"), [DEB]);
        assert!(b.files("cache").is_empty());
        let program = fs::read(b.path("program/desktop.exe")).unwrap();
        assert_eq!(program, b"old program");
    }
    assert_eq!(by_hand(DEB), format!("sudo apt install ./{DEB}"));
}

#[test]
fn without_pkexec_the_package_is_kept_in_downloads() {
    let b = Bench::new();
    fs::remove_file(b.path("tools/pkexec")).unwrap();
    let done = b.engine.install(b.load().unwrap());
    assert!(matches!(done, Ok(Installed::Saved(_, Refusal::NoPrompt))));
    assert_eq!(b.files("downloads"), [DEB]);
}

#[test]
fn a_new_version_that_does_not_start_is_told() {
    for program in ["/bin/false", "/not/there"] {
        let b = Bench::new();
        let new = b.installed_as(program);
        let Ok(Installed::Ready(restart)) = b.engine.install(new) else {
            panic!()
        };
        let error = restart.start(&[], &[]).unwrap_err();
        assert!(error.contains("installed but did not start"), "{error}");
    }
}

#[test]
fn the_new_version_gets_the_arguments_but_not_our_marks() {
    let b = Bench::new();
    let script = b.path("program/new");
    fs::write(
        &script,
        "#!/bin/sh\necho \"$@ ${PATH:+path} ${CARGO_PKG_NAME:-gone}\" > \"${0%/*}/started\"\n",
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let new = b.installed_as(script.to_str().unwrap());
    let Ok(Installed::Ready(restart)) = b.engine.install(new) else {
        panic!()
    };
    let done = restart.start(&["--x".into(), "/a b".into()], &["CARGO_PKG_NAME"]);
    assert_eq!(done, Ok(()));
    assert_eq!(
        fs::read_to_string(b.path("program/started")).unwrap(),
        "--x /a b path gone\n"
    );
}

/// The fixed command without the rights of the administrator and with a stand-in for `apt-get`: its
/// code and what was written down.
fn run_script(b: &Bench, input: &[u8], sum: &str) -> (Option<i32>, Option<String>) {
    b.write("input", input);
    let log = b.path("tools/apt");
    let _ = fs::remove_file(&log);
    assert_eq!(SCRIPT.matches("PATH=/usr/sbin:").count(), 1);
    let path = format!("PATH={}:/usr/sbin:", fakes().display());
    let script = SCRIPT.replace("PATH=/usr/sbin:", &path);
    let status = Command::new("/bin/sh")
        .args(["-c", &script, "dj-organizer", sum])
        .env("DJ_ORGANIZER_APT_LOG", &log)
        .stdin(Stdio::from(fs::File::open(b.path("input")).unwrap()))
        .status()
        .unwrap();
    (status.code(), fs::read_to_string(log).ok())
}

#[test]
fn root_checks_its_own_copy_before_installing() {
    let b = Bench::new();
    assert!(SCRIPT.contains(&format!("head -c {MAX_FILE} ")));
    for (input, sum) in [
        (&b"planted"[..], hex(PACKAGE)),
        (PACKAGE, hex(b"other")),
        (PACKAGE, String::new()),
        (PACKAGE, "$(touch /not/allowed)".into()),
    ] {
        assert_eq!(run_script(&b, input, &sum), (Some(65), None), "{sum}");
    }
    let (code, log) = run_script(&b, PACKAGE, &hex(PACKAGE));
    let log = log.unwrap();
    let lines: Vec<&str> = log.lines().collect();
    assert_eq!(code, Some(0));
    assert_eq!(
        lines[..11],
        [
            "noninteractive",
            "700",
            "0022",
            &hex(PACKAGE),
            "-q",
            "-y",
            "--no-remove",
            "--no-install-recommends",
            "-o",
            "DPkg::Lock::Timeout=60",
            "install"
        ]
    );
    assert_eq!(lines.len(), 12);
    let file = lines[11];
    assert!(
        file.starts_with("/var/tmp/dj-organizer.") && file.ends_with("/package.deb"),
        "{file}"
    );
    // The command leaves nothing behind.
    assert!(!Path::new(file).parent().unwrap().exists());
}

#[test]
fn a_failed_installation_has_its_own_code() {
    let b = Bench::new();
    for code in ["1", "100", "126", "127"] {
        b.write("tools/apt.code", code);
        assert_eq!(run_script(&b, PACKAGE, &hex(PACKAGE)).0, Some(66), "{code}");
    }
}
