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
    /// `git rev-parse HEAD` of the repo holding the `--dir` package, `+dirty` when a
    /// packaged file differs from it. Never compared by `--check`: the source
    /// hash is the comparison, this is where to find that source.
    pub commit: String,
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
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("--locked was passed") {
            return Err(format!(
                "charpente verdict: Cargo.lock does not match the manifests in {} (`{program} {}` would have to rewrite it). Fix: run `cargo generate-lockfile` (or `cargo update -w`) and commit the result.",
                dir.display(),
                args.join(" ")
            ));
        }
        return Err(format!(
            "charpente verdict: `{program} {}` failed in {}: {}. Fix: read cargo's message above, repair what it names (the manifest, the lockfile, network access to the registry, or the toolchain in rust-toolchain.toml) and rerun.",
            args.join(" "),
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Files `cargo package --list` prints that exist under the package, relative
/// and sorted, minus the two files cargo generates. Refuses a package whose
/// Cargo.toml git does not track: cargo then walks the directory (ignored files
/// in, dotfiles out) instead of listing through git.
pub fn package_files(pkg: &Package) -> Result<Vec<PathBuf>, String> {
    #[allow(clippy::disallowed_methods)] // edge tooling asks git about the tree it hashes
    let tracked = Command::new("git")
        .args(["ls-files", "--error-unmatch", "Cargo.toml"])
        .current_dir(&pkg.dir)
        .output()
        .is_ok_and(|o| o.status.success());
    if !tracked {
        return Err(format!(
            "charpente verdict: {}/Cargo.toml is not tracked by git, so cargo would list this package by walking the directory (ignored files in, dotfiles out) and the source hash would not name what a re-checker checks out. Fix: commit the app (git init, git add -A, git commit) and rerun.",
            pkg.dir.display()
        ));
    }
    let listing = run_in(
        &pkg.dir,
        "cargo",
        &[
            "package",
            "--list",
            "--allow-dirty",
            "--locked",
            "-p",
            &pkg.name,
        ],
    )?;
    let mut files: Vec<PathBuf> = listing
        .lines()
        .filter(|l| !matches!(*l, "Cargo.toml.orig" | ".cargo_vcs_info.json"))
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

/// The commit the app is judged from, `+dirty` when any of the `covered` files
/// (what the hashes cover) has bytes that differ from HEAD's, or is not in HEAD.
/// Bytes, not `git status`: a staged-only change or a mode change is the same
/// source, and no path's spelling can fail a parse.
fn commit_of<'a>(dir: &Path, covered: impl Iterator<Item = &'a Path>) -> Result<String, String> {
    let head = run_in(dir, "git", &["rev-parse", "HEAD"]).map_err(|e| {
        format!("{e} Fix: commit the app (git add -A, git commit); a verdict names the commit it judged.")
    })?;
    let dirty = covered.into_iter().any(|path| {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return true;
        };
        let mut spec = std::ffi::OsString::from("HEAD:./");
        spec.push(name);
        #[allow(clippy::disallowed_methods)] // edge tooling compares the tree with its commit
        let committed = Command::new("git")
            .arg("show")
            .arg(spec)
            .current_dir(parent)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| o.stdout);
        #[allow(clippy::disallowed_methods)] // edge tooling reads what the hashes cover
        let now = std::fs::read(path).ok();
        committed.is_none() || committed != now
    });
    Ok(if dirty { format!("{head}+dirty") } else { head })
}

pub fn identify(app: &App, out: &Path, master_seed: u64) -> Result<Identity, String> {
    let lock = app.root.join("Cargo.lock");
    if !lock.is_file() {
        return Err(format!(
            "charpente verdict: no Cargo.lock at {}, so the dependencies a verdict judged are not pinned. Fix: run `cargo generate-lockfile` there and commit it.",
            lock.display()
        ));
    }
    // From the root, where every cargo command the verdict runs starts, so a
    // rust-toolchain.toml selects the same toolchain here as for the build.
    let rustc = run_in(&app.root, "rustc", &["-Vv"])?;
    let field = |k: &str| {
        rustc
            .lines()
            .find_map(|l| l.strip_prefix(k))
            .map(|v| v.trim().to_string())
            .ok_or_else(|| format!("charpente verdict: `rustc -Vv` printed no `{k}` line. Fix: use a released rustc."))
    };
    let cargo = run_in(&app.root, "cargo", &["-V"])?;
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
    let args = app.dir.join("verdict.toml");
    let commit = commit_of(
        &app.dir,
        source
            .iter()
            .chain(&checks)
            .map(|(_, p)| p.as_path())
            .chain([lock.as_path()])
            .chain(args.is_file().then_some(args.as_path())),
    )?;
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
        commit,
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
        w(".gitignore", "/target\n/data\n/.cache\n");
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
        sh("cargo", &["generate-lockfile"]);
        sh("git", &["add", "-A"]);
        sh(
            "git",
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "app",
            ],
        );
        dir
    }

    fn identity(dir: &Path, out: &Path) -> Identity {
        identify(&resolve(dir).unwrap(), out, 7).unwrap()
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding writes and stages scratch files
    fn the_source_hash_covers_what_cargo_would_package_and_nothing_else() {
        let dir = scratch_package("source");
        let out = dir.join("verdict.json");
        let git_add = || {
            Command::new("git")
                .args(["add", "-A"])
                .current_dir(&dir)
                .output()
                .unwrap();
        };
        let base = identity(&dir, &out);
        assert!(
            base.source.starts_with("sha256:") && base.source.len() == 71,
            "{}",
            base.source
        );
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/store.redb"), "x").unwrap();
        std::fs::write(dir.join(".cache"), "x").unwrap();
        std::fs::write(&out, "{}").unwrap();
        assert_eq!(identity(&dir, &out).source, base.source);
        git_add();
        assert_eq!(identity(&dir, &out).source, base.source);
        // a new source file is in the hash whether or not it is staged
        std::fs::write(dir.join("src/extra.rs"), "// x\n").unwrap();
        let untracked = identity(&dir, &out).source;
        assert_ne!(untracked, base.source);
        git_add();
        assert_eq!(identity(&dir, &out).source, untracked);
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_ne!(identity(&dir, &out).source, untracked);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits and reads a scratch repo
    fn the_commit_is_head_and_dirty_only_when_a_packaged_file_is() {
        let dir = scratch_package("commit");
        let out = dir.join("verdict.json");
        let git = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(o.status.success(), "{args:?}");
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let head = git(&["rev-parse", "HEAD"]);
        assert_eq!(identity(&dir, &out).commit, head);
        std::fs::write(&out, "{}").unwrap();
        std::fs::create_dir_all(dir.join("data")).unwrap();
        std::fs::write(dir.join("data/store.redb"), "x").unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            head,
            "the record and an unpackaged file are not the source"
        );
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        assert_eq!(identity(&dir, &out).commit, format!("{head}+dirty"));
        std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        std::fs::write(dir.join("src/extra.rs"), "// x\n").unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            format!("{head}+dirty"),
            "untracked packaged file"
        );
    }

    /// R49: `+dirty` is bytes differing from HEAD's in a file the hashes
    /// cover, and no path's spelling can fail it.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits and reads a scratch repo
    fn dirty_is_a_byte_difference_in_a_covered_file_whatever_the_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch_package("dirty-bytes");
        let out = dir.join("verdict.json");
        let git = |args: &[&str]| {
            let o = Command::new("git")
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(
                o.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&o.stderr)
            );
            String::from_utf8_lossy(&o.stdout).trim().to_string()
        };
        let commit = |what: &str| {
            git(&["add", "-A"]);
            git(&[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                what,
            ]);
            git(&["rev-parse", "HEAD"])
        };
        // A staged rename of a non-ASCII name: a value, not a panic.
        std::fs::write(dir.join("a\u{65e5}.txt"), "x").unwrap();
        let head = commit("add");
        assert_eq!(identity(&dir, &out).commit, head);
        git(&["mv", "a\u{65e5}.txt", "b.txt"]);
        assert_eq!(identity(&dir, &out).commit, format!("{head}+dirty"));
        let head = commit("rename");
        // A mode-only change is the same source.
        std::fs::set_permissions(
            dir.join("src/lib.rs"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        assert_eq!(identity(&dir, &out).commit, head, "mode only");
        // So is an index-only one: staged, then the file put back.
        std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
        git(&["add", "src/lib.rs"]);
        std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        assert_eq!(identity(&dir, &out).commit, head, "index only");
        // The lock actually hashed counts, and so does an unpackaged verdict.toml.
        let lock = dir.join("Cargo.lock");
        let text = std::fs::read_to_string(&lock).unwrap();
        std::fs::write(&lock, format!("{text}# edited\n")).unwrap();
        assert_eq!(identity(&dir, &out).commit, format!("{head}+dirty"), "lock");
        std::fs::write(&lock, text).unwrap();
        std::fs::write(dir.join("verdict.toml"), "").unwrap();
        let head = commit("arguments");
        std::fs::write(dir.join("verdict.toml"), "# edited\n").unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            format!("{head}+dirty"),
            "verdict.toml"
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits the scratch manifest
    fn a_stale_lockfile_is_refused_by_name_and_left_untouched() {
        let dir = scratch_package("stalelock");
        let lock = std::fs::read(dir.join("Cargo.lock")).unwrap();
        let mut manifest = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        manifest.push_str("\n[dependencies]\nhelper = { path = \"helper\" }\n");
        std::fs::write(dir.join("Cargo.toml"), manifest).unwrap();
        std::fs::create_dir_all(dir.join("helper/src")).unwrap();
        std::fs::write(
            dir.join("helper/Cargo.toml"),
            "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("helper/src/lib.rs"), "").unwrap();
        Command::new("git")
            .args(["add", "-A"])
            .current_dir(&dir)
            .output()
            .unwrap();
        let err = identify(&resolve(&dir).unwrap(), &dir.join("verdict.json"), 7).unwrap_err();
        for want in [
            "Cargo.lock does not match the manifests",
            "cargo generate-lockfile",
            "commit",
        ] {
            assert!(err.contains(want), "{err}");
        }
        assert_eq!(std::fs::read(dir.join("Cargo.lock")).unwrap(), lock);
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits the scratch repo
    fn an_untracked_manifest_is_refused_with_the_site_and_the_fix() {
        let dir = scratch_package("untracked");
        Command::new("git")
            .args(["rm", "-rq", "--cached", "."])
            .current_dir(&dir)
            .output()
            .unwrap();
        let err = identify(&resolve(&dir).unwrap(), &dir.join("verdict.json"), 7).unwrap_err();
        for want in [
            "Cargo.toml is not tracked by git",
            "walking the directory",
            "git add -A",
            "git commit",
        ] {
            assert!(err.contains(want), "{err}");
        }
        std::fs::remove_dir_all(dir.join(".git")).unwrap();
        let err = identify(&resolve(&dir).unwrap(), &dir.join("verdict.json"), 7).unwrap_err();
        assert!(err.contains("Cargo.toml is not tracked by git"), "{err}");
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
