//! Made-up trees of files, some of which can't be read, for tests.

use std::path::Path;
use std::path::PathBuf;

/// A file with this text, with the directories above it.
pub fn write(path: &Path, text: &str) -> PathBuf {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();

    path.to_path_buf()
}

/// A file or a directory that can't be read until this is dropped.
#[cfg(unix)]
pub struct Locked(PathBuf);

#[cfg(unix)]
impl Locked {
    /// Takes away every permission on `path`, or gives `None` for a user, such as root, who
    /// can read it all the same.
    pub fn new(path: &Path) -> Option<Self> {
        let locked = Self(path.to_path_buf());
        locked.set_mode(0);

        let is_read = path.read_dir().is_ok() || std::fs::read(path).is_ok();

        (!is_read).then_some(locked)
    }

    fn set_mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt as _;

        let permissions = std::fs::Permissions::from_mode(mode);

        std::fs::set_permissions(&self.0, permissions).unwrap();
    }
}

#[cfg(unix)]
impl Drop for Locked {
    fn drop(&mut self) {
        self.set_mode(0o700);
    }
}
