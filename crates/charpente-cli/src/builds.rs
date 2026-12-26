//! Where the cargo commands of `charpente verdict` and `charpente test
//! --mutants` build: in directories that nothing else writes.
//!
//! cargo names an artifact of a workspace's own crates the same whatever tree
//! it was built from, and takes one no older than the sources for built. So in
//! a directory that two trees share (two checkouts of an app, or two mutants'
//! copies), one tree's tests can run the other's build, and a mutant that
//! nothing notices can read as caught.
//!
//! cargo builds in two directories. Test programs, and what cargo tells a
//! fresh build by, lie in the second, the build directory. It is the target
//! directory unless a cargo config sets `build.build-dir`, and then
//! `CARGO_TARGET_DIR` no longer moves it. Observed 2026-12-26 with 0.8.1 under
//! one `build.build-dir` and `--jobs 4`: 26 of 40 mutants got the wrong
//! outcome, and an app with a surviving mutant got a green verdict. So every
//! command that builds gets both variables, which cargo reads before any
//! config.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Makes `command`, a cargo command, build in `dir`, whatever a cargo config
/// or the environment it inherits says. cargo reads a relative `dir` from the
/// directory it runs in.
pub(crate) fn build_in<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
    command
        .env("CARGO_TARGET_DIR", dir)
        .env("CARGO_BUILD_BUILD_DIR", dir)
}

/// `build_in` for a cargo-mutants pass. cargo-mutants runs cargo at the root
/// of each scratch copy, so each copy builds in its own `target/`, and deletes
/// it with the copy.
pub(crate) fn build_in_each_copy(command: &mut Command) -> &mut Command {
    build_in(command, Path::new("target"))
}

/// The directory for the builds of the workspace at `root` itself:
/// `<scratch>/build/<key>`, the key the first 16 hex digits of the sha256 of
/// `root`. Nothing but these builds of this checkout writes there, so no build
/// another tree left can look fresh to them, and they never need `cargo
/// clean`, which in a shared directory deletes other packages' same-named
/// artifacts.
pub(crate) fn own_dir(root: &Path, scratch: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    scratch.join("build").join(&key[..16])
}
