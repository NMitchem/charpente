//! What this crate's tests share when they start a build.

use std::process::Command;

/// `command` without the variables cargo set for this test's own package,
/// which a person's shell does not hold. `ring`'s build script watches them,
/// so a build that inherits them recompiles `ring` and every crate above it,
/// `charpente` included, and the next build without them does it again.
#[allow(clippy::disallowed_methods)] // edge tooling reads what it inherited
pub fn without_package_env(mut command: Command) -> Command {
    for (name, _) in std::env::vars_os() {
        let name = name.to_string_lossy();
        if name.starts_with("CARGO_PKG_") || name.starts_with("CARGO_MANIFEST_") {
            command.env_remove(&*name);
        }
    }
    command
}
