//! Unreadable files for the tests of every system.

use std::{fs, path::Path};

/// Nobody can read the file or folder while this lives.
pub struct Closed {
    #[cfg(unix)]
    was: (std::path::PathBuf, fs::Permissions),
    #[cfg(windows)]
    _open: fs::File,
}

impl Closed {
    #[cfg(unix)]
    pub fn new(p: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let was = p.metadata().unwrap().permissions();
        fs::set_permissions(p, fs::Permissions::from_mode(0o0)).unwrap();
        Self {
            was: (p.to_owned(), was),
        }
    }

    /// As another program that shares it with nobody.
    #[cfg(windows)]
    pub fn new(p: &Path) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let open = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(p);
        Self {
            _open: open.unwrap(),
        }
    }
}

#[cfg(unix)]
impl Drop for Closed {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.was.0, self.was.1.clone());
    }
}
