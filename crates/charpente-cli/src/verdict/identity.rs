//! What a verdict judged, as hashes and versions: source, lockfile, checks,
//! arguments file and toolchain.

use super::app::{App, Package};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Binary {
    pub package: String,
    pub name: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub charpente: String,
    pub rustc_release: String,
    pub rustc_commit: String,
    pub host: String,
    pub cargo: String,
    pub packages: Vec<String>,
    pub source: String,
    pub lock: String,
    pub checks: String,
    pub arguments: Option<String>,
    pub master_seed: String,
    pub binaries: Vec<Binary>,
}

// Edge tooling: the identity names the toolchain a run's directory selects.
#[allow(clippy::disallowed_methods)]
fn run_in(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("charpente verdict: cannot run `{program} {}`: {e}. Fix: install the Rust toolchain.", args.join(" ")))?;
    if !out.status.success() {
        return Err(format!(
            "charpente verdict: `{program} {}` failed in {}: {}. Fix: repair the toolchain in that directory (rust-toolchain.toml).",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Files `cargo package --list` prints that exist under the package, relative
/// and sorted, minus the two files cargo generates and `.gitignore` files (listed only once tracked).
pub fn package_files(pkg: &Package) -> Result<Vec<PathBuf>, String> {
    let listing = run_in(
        &pkg.dir,
        "cargo",
        &[
            "package",
            "--list",
            "--allow-dirty",
            "--offline",
            "-p",
            &pkg.name,
        ],
    )?;
    let mut files: Vec<PathBuf> = listing
        .lines()
        // cargo lists a `.gitignore` only once git tracks it, so `git add` would move the hash
        .filter(|l| {
            !matches!(*l, "Cargo.toml.orig" | ".cargo_vcs_info.json") && !l.ends_with(".gitignore")
        })
        .map(PathBuf::from)
        .filter(|f| pkg.dir.join(f).is_file())
        .collect();
    files.sort();
    Ok(files)
}

/// sha256 over, for each entry in label order: label, a 0 byte, the length as
/// 8 little-endian bytes, the bytes.
pub fn hash_files(entries: &[(String, PathBuf)]) -> Result<String, String> {
    let mut sorted: Vec<&(String, PathBuf)> = entries.iter().collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h = Sha256::new();
    for (label, path) in sorted {
        #[allow(clippy::disallowed_methods)] // edge tooling reads what the verdict judges
        let bytes = std::fs::read(path).map_err(|e| {
            format!(
                "charpente verdict: cannot read {} to hash it: {e}. Fix: restore the file.",
                path.display()
            )
        })?;
        h.update(label.as_bytes());
        h.update([0]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Ok(format!("sha256:{:x}", h.finalize()))
}

fn labelled(
    pkg: &Package,
    exclude: &Path,
    only_tests: bool,
) -> Result<Vec<(String, PathBuf)>, String> {
    Ok(package_files(pkg)?
        .into_iter()
        .filter(|f| !only_tests || f.starts_with("tests"))
        .map(|f| (format!("{}/{}", pkg.name, f.display()), pkg.dir.join(f)))
        .filter(|(_, p)| p != exclude)
        .collect())
}

pub fn identify(app: &App, out: &Path, master_seed: u64) -> Result<Identity, String> {
    let rustc = run_in(&app.dir, "rustc", &["-Vv"])?;
    let field = |k: &str| {
        rustc
            .lines()
            .find_map(|l| l.strip_prefix(k))
            .map(|v| v.trim().to_string())
            .ok_or_else(|| format!("charpente verdict: `rustc -Vv` printed no `{k}` line. Fix: use a released rustc."))
    };
    let cargo = run_in(&app.dir, "cargo", &["-V"])?;
    // `out` may not exist yet, so canonicalize its directory and keep its file name; the
    // packages' paths are canonical, and a temp dir may sit behind a symlink.
    let out = if out.is_absolute() {
        out.to_path_buf()
    } else {
        app.dir.join(out)
    };
    #[allow(clippy::disallowed_methods)] // edge tooling resolves a path
    let out = match (
        out.parent().and_then(|d| std::fs::canonicalize(d).ok()),
        out.file_name(),
    ) {
        (Some(d), Some(f)) => d.join(f),
        _ => out,
    };

    let mut source = Vec::new();
    let mut checks = Vec::new();
    for p in &app.packages {
        source.extend(labelled(p, &out, false)?);
        checks.extend(labelled(p, &out, true)?);
    }
    for p in &app.check_packages {
        checks.extend(labelled(p, &out, false)?);
    }
    let lock = app.root.join("Cargo.lock");
    if !lock.is_file() {
        return Err(format!(
            "charpente verdict: no Cargo.lock at {}, so the dependencies a verdict judged are not pinned. Fix: run `cargo generate-lockfile` there and commit it.",
            lock.display()
        ));
    }
    let args = app.dir.join("verdict.toml");
    Ok(Identity {
        charpente: env!("CARGO_PKG_VERSION").to_string(),
        rustc_release: field("release:")?,
        rustc_commit: field("commit-hash:")?,
        host: field("host:")?,
        cargo,
        packages: app.packages.iter().map(|p| p.name.clone()).collect(),
        source: hash_files(&source)?,
        lock: hash_files(&[("Cargo.lock".into(), lock)])?,
        checks: hash_files(&checks)?,
        arguments: if args.is_file() {
            Some(hash_files(&[("verdict.toml".into(), args)])?)
        } else {
            None
        },
        master_seed: format!("{master_seed:#x}"),
        binaries: Vec::new(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::verdict::app::resolve;

    #[allow(clippy::disallowed_methods)] // test scaffolding builds a scratch package
    pub(crate) fn scratch_package(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("tests")).unwrap();
        let w = |p: &str, s: &str| std::fs::write(dir.join(p), s).unwrap();
        w(
            "Cargo.toml",
            "[package]\nname = \"scratch-app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[[test]]\nname = \"sim\"\nharness = false\n\n[workspace]\n",
        );
        w("src/lib.rs", "pub fn f() {}\n");
        w("tests/sim.rs", "fn main() {}\n");
        w(".gitignore", "/target\n/data\n");
        let sh = |prog: &str, args: &[&str]| {
            let s = Command::new(prog)
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(
                s.status.success(),
                "{prog} {args:?}: {}",
                String::from_utf8_lossy(&s.stderr)
            );
        };
        sh("git", &["init", "-q"]);
        sh("cargo", &["generate-lockfile", "--offline"]);
        dir
    }

    fn identity(dir: &Path, out: &Path) -> Identity {
        identify(&resolve(dir).unwrap(), out, 7).unwrap()
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn the_source_hash_covers_what_cargo_would_package_and_nothing_else() {
        let dir = scratch_package("source");
        let out = dir.join("verdict.json");
        let base = identity(&dir, &out);
        assert!(base.source.starts_with("sha256:"));
        Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/store.redb"), "x").unwrap();
        std::fs::write(&out, "{}").unwrap();
        assert_eq!(identity(&dir, &out).source, base.source);
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_ne!(identity(&dir, &out).source, base.source);
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_check_file_changes_the_checks_hash_and_not_the_source_hash_only() {
        let dir = scratch_package("checks");
        let out = dir.join("verdict.json");
        let base = identity(&dir, &out);
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        let edited_src = identity(&dir, &out);
        assert_eq!(edited_src.checks, base.checks);
        std::fs::write(dir.join("tests/sim.rs"), "fn main() { let _ = 1; }\n").unwrap();
        let edited_test = identity(&dir, &out);
        assert_ne!(edited_test.checks, base.checks);
        assert_ne!(edited_test.source, edited_src.source);
    }

    #[test]
    fn the_toolchain_is_read_from_rustc_and_the_host_is_kept_apart() {
        let dir = scratch_package("toolchain");
        let id = identity(&dir, &dir.join("verdict.json"));
        let digits: Vec<_> = id.rustc_release.splitn(3, '.').collect();
        assert!(
            digits.len() == 3
                && digits
                    .iter()
                    .all(|d| d.chars().next().is_some_and(|c| c.is_ascii_digit())),
            "{}",
            id.rustc_release
        );
        assert!(
            id.rustc_commit.len() == 40 && id.rustc_commit.chars().all(|c| c.is_ascii_hexdigit()),
            "{}",
            id.rustc_commit
        );
        assert!(!id.host.is_empty());
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn no_lockfile_is_refused_with_the_command_that_makes_one() {
        let dir = scratch_package("nolock");
        std::fs::remove_file(dir.join("Cargo.lock")).unwrap();
        let err = identify(&resolve(&dir).unwrap(), &dir.join("verdict.json"), 7).unwrap_err();
        for want in ["no Cargo.lock at", "cargo generate-lockfile", "commit it"] {
            assert!(err.contains(want), "{err}");
        }
    }
}
