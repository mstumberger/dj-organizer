//! Updating a program that was installed from the Debian package. The program cannot and may not
//! replace files in `/usr/bin`: it hands the checked package to the system, which asks the user for a
//! password first (`pkexec`).
//!
//! SECURITY: only the constant `SCRIPT` runs with the rights of the administrator. No data is put into
//! it; the only argument that changes is the sum from the signed list. It gets the package as an open
//! file, not as a path, copies it into a folder that only the administrator can reach, checks the sum
//! there again and installs exactly that copy. Whoever exchanges the user's file after our check gets
//! a refusal and nothing else.

use std::{
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read, Seek},
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    Fault, Verified,
    install::{Installed, Next, Refusal, Restart},
};

const PACKAGE: &str = "dj-organizer";
/// Where the package puts the window; it lies beside the other two programs.
const PROGRAM: &str = "/usr/bin/dj-organizer-desktop";
const DPKG_QUERY: &str = "/usr/bin/dpkg-query";
const PKEXEC: &str = "/usr/bin/pkexec";

/// So long the system may take to say whether the program is from the package.
const QUERY_TIME: Duration = Duration::from_secs(5);
const QUERY_STEP: Duration = Duration::from_millis(10);
const MAX_QUERY: u64 = 4096;

/// Runs with the rights of the administrator. The input is the package, `$1` is its sum.
/// `apt-get` and not `dpkg -i`, which would unpack the package before it notices that something is
/// missing, and leave a program that does not start. It asks nothing; the answers of the first
/// installation stay. The codes 64 to 66 are its own, so 126 and 127 always mean `pkexec`.
/// The limit is `MAX_FILE`.
pub const SCRIPT: &str = concat!(
    "PATH=/usr/sbin:/usr/bin:/sbin:/bin; export PATH; umask 022; ",
    "d=$(mktemp -d /var/tmp/dj-organizer.XXXXXXXXXX) || exit 64; ",
    "trap 'rm -rf -- \"$d\"' EXIT; ",
    "head -c 157286400 >\"$d/package.deb\" || exit 64; ",
    "printf '%s  %s\\n' \"$1\" \"$d/package.deb\" | sha256sum -c --status - || exit 65; ",
    "DEBIAN_FRONTEND=noninteractive apt-get -q -y --no-remove --no-install-recommends ",
    "-o DPkg::Lock::Timeout=60 install \"$d/package.deb\" </dev/null || exit 66"
);

/// The command for an installation by hand, in the folder with the package.
pub fn by_hand(name: &str) -> String {
    format!("sudo apt install ./{name}")
}

/// Tools and paths of the system; tests bring their own.
pub struct System {
    /// Where the program is when it comes from the package.
    pub program: PathBuf,
    pub dpkg_query: PathBuf,
    pub pkexec: PathBuf,
}

impl System {
    /// The paths are constants and are not looked for in `PATH`.
    pub(crate) fn real() -> System {
        System {
            program: PROGRAM.into(),
            dpkg_query: DPKG_QUERY.into(),
            pkexec: PKEXEC.into(),
        }
    }

    /// Whether `exe` is the program of the installed package. With any doubt `false`.
    pub(crate) fn owns(&self, exe: &Path) -> bool {
        // Compared as written: `Path` would also take `/usr//bin/./...` for the same.
        if exe.as_os_str() != self.program.as_os_str()
            || !fs::symlink_metadata(exe).is_ok_and(|m| m.is_file())
        {
            return false;
        }
        let state = ["-W", "-f=${db:Status-Status}", PACKAGE].map(OsStr::new);
        if self.query(&state).as_deref() != Some(b"installed") {
            return false;
        }
        let expected = [
            PACKAGE.as_bytes(),
            b": ",
            self.program.as_os_str().as_encoded_bytes(),
            b"\n",
        ]
        .concat();
        self.query(&[OsStr::new("-S"), self.program.as_os_str()]) == Some(expected)
    }

    /// A short answer of `dpkg-query`; `None` on an error, a long answer or a slow system.
    fn query(&self, args: &[&OsStr]) -> Option<Vec<u8>> {
        let mut child = Command::new(&self.dpkg_query)
            .args(args)
            .env_clear()
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let end = Instant::now() + QUERY_TIME;
        // A short answer fits into the pipe, so it is enough to read it at the end.
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) if Instant::now() < end => thread::sleep(QUERY_STEP),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        let mut out = Vec::new();
        let answer = child.stdout.take()?;
        answer.take(MAX_QUERY + 1).read_to_end(&mut out).ok()?;
        (status.success() && out.len() as u64 <= MAX_QUERY).then_some(out)
    }

    pub(crate) fn install(
        &self,
        new: Verified,
        downloads: Option<&Path>,
    ) -> Result<Installed, Fault> {
        match self.ask(&new) {
            Ok(()) => Ok(Installed::Ready(Restart(Next::Start(self.program.clone())))),
            // The copy is compared with the sum once more.
            Err(why) => {
                let path = new.keep_in(downloads.ok_or(Fault::Disk)?)?;
                Ok(Installed::Saved(path, why))
            }
        }
    }

    /// The system asks for the password and installs the package. Once the command runs nothing stops
    /// it and there is no time limit: a broken installation would be worse than a slow one.
    fn ask(&self, new: &Verified) -> Result<(), Refusal> {
        if !self.pkexec.is_file() {
            return Err(Refusal::NoPrompt);
        }
        // The very file that is checked here is the input of the command.
        let mut package = File::open(new.path()).map_err(|_| Refusal::Failed)?;
        if !new.matches(&package) || package.rewind().is_err() {
            return Err(Refusal::Failed);
        }
        let status = Command::new(&self.pkexec)
            // No question in a terminal that the user of a window does not see.
            .args([
                "--disable-internal-agent",
                "/bin/sh",
                "-c",
                SCRIPT,
                PACKAGE,
                &new.sum(),
            ])
            .current_dir("/")
            .stdin(package)
            // What the installation prints goes to the log of errors, never into the window.
            .stdout(io::stderr())
            .stderr(Stdio::inherit())
            // Ctrl+C in the terminal this program runs in must not stop the installation.
            .process_group(0)
            .status();
        match status.map(|s| s.code()) {
            Ok(Some(0)) => Ok(()),
            Ok(Some(126 | 127)) => Err(Refusal::Cancelled),
            other => {
                eprintln!("The package was not installed: {other:?}");
                Err(Refusal::Failed)
            }
        }
    }
}

/// So long the old program watches whether the new one stops at once.
const WATCH: Duration = Duration::from_secs(3);
const WATCH_STEP: Duration = Duration::from_millis(100);
const NOT_STARTED: &str =
    "The new version is installed but did not start. Your work is saved. Start dj-organizer again.";

pub(crate) fn start(
    program: &Path,
    args: &[OsString],
    without: &[&str],
) -> Result<(), &'static str> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).process_group(0);
    for name in without {
        command.env_remove(name);
    }
    let mut child = command.spawn().map_err(|_| NOT_STARTED)?;
    let end = Instant::now() + WATCH;
    while Instant::now() < end {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(NOT_STARTED),
            Ok(None) => thread::sleep(WATCH_STEP),
            Err(_) => break,
        }
    }
    Ok(())
}
