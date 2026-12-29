//! Downloading a new version. The order matters: the list of sums and its signature, the signature is
//! checked, only then the list is read, the file is downloaded into a new private folder and its sum
//! is compared. A file that is not checked is removed on every error.

use std::{
    fs::{self, File, OpenOptions},
    io::{self, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use sha2::{Digest, Sha256};

use crate::{
    Engine, Fault, Offer, Version,
    check::{MAX_FILE, SIGNATURE, SUMS},
    net::{self, DOWNLOAD_HOSTS},
    sign::{self, MAX_SUMS},
};

/// The private folder in the user's folder for temporary data. On Windows that folder also holds the
/// installed program under `dj-organizer`, so the name must stay a different one.
pub const FOLDER: &str = "dj-organizer-update";

const SMALL_TIME: Duration = Duration::from_secs(60);
/// 40 MB at 200 kbit/s take a good 25 minutes.
const FILE_TIME: Duration = Duration::from_secs(45 * 60);
const SIGNATURE_BYTES: u64 = 64;

/// The folder of a download, removed when nobody needs the file any more.
struct Folder(PathBuf);

impl Folder {
    /// New, empty and only for the user. A link or anything else in its place is not used.
    fn create(cache: &Path) -> io::Result<Folder> {
        fs::create_dir_all(cache)?;
        let path = cache.join(FOLDER);
        match fs::symlink_metadata(&path) {
            Ok(old) if old.is_dir() => fs::remove_dir_all(&path)?,
            Ok(_) => return Err(ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        #[cfg_attr(not(unix), expect(unused_mut))]
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        // Fails when anything has appeared there in the meantime.
        builder.create(&path)?;
        Ok(Folder(path))
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Removes the folder of an interrupted download. `false`: it is still there.
pub(crate) fn clean(cache: &Path) -> bool {
    let path = cache.join(FOLDER);
    !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) || fs::remove_dir_all(path).is_ok()
}

/// Never opens what is already there, nor a link in its place.
fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// A downloaded file with the right signature and sum.
pub struct Verified {
    path: PathBuf,
    sum: [u8; 32],
    version: Version,
    /// Removes the file with itself.
    _folder: Folder,
}

impl Verified {
    pub fn version(&self) -> Version {
        self.version
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// As small hexadecimal digits.
    #[cfg(target_os = "linux")]
    pub(crate) fn sum(&self) -> String {
        self.sum.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The program ends before the file is used up; the next start removes it.
    #[cfg(windows)]
    pub(crate) fn leave(self) {
        std::mem::forget(self._folder);
    }
}

pub(crate) fn download(
    engine: &Engine,
    offer: &Offer,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Verified, Fault> {
    if let Some(why) = engine.hindrance(offer) {
        return Err(why);
    }
    let key = engine.key.as_ref().ok_or(Fault::Unsigned)?;
    let net = engine.net.as_ref();
    let small = |name, max| {
        let body = net::fetch(net, &offer.url(name), &DOWNLOAD_HOSTS, SMALL_TIME)?;
        net::read_small(body, max)
    };
    let sums = small(SUMS, MAX_SUMS)?;
    let signature = small(SIGNATURE, SIGNATURE_BYTES)
        .map_err(|e| if e == Fault::Answer { Fault::Unsafe } else { e })?;
    if !key.verify(&sums, &signature) {
        return Err(Fault::Unsafe);
    }
    let name = engine.kind.file_name(offer.version);
    let (version, sum) = sign::read_sums(&sums, &name).ok_or(Fault::Unsafe)?;
    // The signed version decides: an old signed release cannot be passed off as a new one.
    if version != offer.version || version <= engine.current {
        return Err(Fault::Unsafe);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(Fault::Cancelled);
    }

    let body = net::fetch(net, &offer.url(&name), &DOWNLOAD_HOSTS, FILE_TIME)?;
    let folder = Folder::create(&engine.cache).map_err(|_| Fault::Disk)?;
    let path = folder.0.join(name);
    let mut out = create_new(&path).map_err(|_| Fault::Disk)?;
    let total = offer.size.min(MAX_FILE);
    let got = copy(body, &mut out, total, &mut |done| {
        progress(done, total);
        !cancel.load(Ordering::Relaxed)
    })?;
    if got != sum {
        return Err(Fault::Unsafe);
    }
    finish(&out, 0o400).map_err(|_| Fault::Disk)?;
    Ok(Verified {
        path,
        sum,
        version,
        _folder: folder,
    })
}

/// Copies exactly `total` bytes and works out their sum. `step` gives `false` to cancel.
fn copy(
    mut from: impl Read,
    to: &mut File,
    total: u64,
    step: &mut dyn FnMut(u64) -> bool,
) -> Result<[u8; 32], Fault> {
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    let mut done = 0;
    loop {
        if !step(done) {
            return Err(Fault::Cancelled);
        }
        let n = match from.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return Err(Fault::Broken),
        };
        done += n as u64;
        if done > total {
            return Err(Fault::Unsafe);
        }
        hash.update(&buffer[..n]);
        to.write_all(&buffer[..n]).map_err(|_| Fault::Disk)?;
    }
    if done < total {
        return Err(Fault::Broken);
    }
    Ok(hash.finalize().into())
}

/// Onto the disk, on Unix with the rights `mode`.
fn finish(file: &File, mode: u32) -> io::Result<()> {
    #[cfg(not(unix))]
    let _ = mode;
    #[cfg(unix)]
    file.set_permissions(std::os::unix::fs::PermissionsExt::from_mode(mode))?;
    file.sync_all()
}

impl Verified {
    /// Whether the file is still the one that was downloaded: some time may pass before it is used.
    pub(crate) fn unchanged(&self) -> bool {
        File::open(&self.path).is_ok_and(|file| self.matches(&file))
    }

    /// Whether an open file has the right sum, from its current place to the end.
    pub(crate) fn matches(&self, mut file: &File) -> bool {
        let mut hash = Sha256::new();
        let mut buffer = vec![0; 64 * 1024];
        loop {
            match file.read(&mut buffer) {
                Ok(0) => return <[u8; 32]>::from(hash.finalize()) == self.sum,
                Ok(n) => hash.update(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return false,
            }
        }
    }

    /// A checked copy in `dir` for the user, who must also be able to give it to the system.
    #[cfg(target_os = "linux")]
    pub(crate) fn keep_in(&self, dir: &Path) -> Result<PathBuf, Fault> {
        let name = self.path.file_name().ok_or(Fault::Disk)?;
        let place = dir.join(name);
        let mut part = place.clone().into_os_string();
        part.push(".part");
        let part = PathBuf::from(part);
        match fs::remove_file(&part) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(Fault::Disk),
            _ => {}
        }
        let write = || {
            let from = File::open(&self.path).map_err(|_| Fault::Disk)?;
            let total = from.metadata().map_err(|_| Fault::Disk)?.len();
            let mut out = create_new(&part).map_err(|_| Fault::Disk)?;
            if copy(from, &mut out, total, &mut |_| true)? != self.sum {
                return Err(Fault::Unsafe);
            }
            finish(&out, 0o644).map_err(|_| Fault::Disk)?;
            fs::rename(&part, &place).map_err(|_| Fault::Disk)
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(&part);
        })?;
        Ok(place)
    }
}
