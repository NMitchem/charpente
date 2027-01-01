//! A test's scratch directory, for this crate's test binaries and its unit tests.

// Scratch directories are edge tooling, outside the deterministic core (DESIGN.md §1).
#![allow(clippy::disallowed_methods)]

use std::ffi::OsStr;
use std::ops::Deref;
use std::path::{Path, PathBuf};

/// A directory under the OS temp dir, standing for a path inside it. Dropping it removes
/// the whole directory, unless the test is failing: then the directory is evidence.
pub struct Scratch {
    root: PathBuf,
    path: PathBuf,
}

impl Scratch {
    /// A fresh, empty directory. The process id in its name keeps runs apart, so no later
    /// run finds this one and clears it: what isn't removed on drop stays for good.
    pub fn new(name: &str) -> Scratch {
        let root = std::env::temp_dir().join(format!("charpente-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        Scratch {
            path: root.clone(),
            root,
        }
    }

    /// The same directory, standing for `path`, which is relative to where it stood.
    /// `scratch.join(…)` borrows, so a helper that returned that path alone would drop the
    /// directory under it.
    pub fn at(mut self, path: impl AsRef<Path>) -> Scratch {
        self.path = self.path.join(path);
        self
    }
}

impl Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.path
    }
}

impl AsRef<Path> for Scratch {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

// A command takes it as an argument, as it takes a `PathBuf`.
impl AsRef<OsStr> for Scratch {
    fn as_ref(&self) -> &OsStr {
        self.path.as_os_str()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}
