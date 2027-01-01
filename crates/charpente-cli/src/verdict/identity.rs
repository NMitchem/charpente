//! What a verdict judged, as hashes and versions: source, lockfile, checks,
//! arguments file, charpente's own crates when built from a path, and
//! toolchain.

use super::app::{App, Package};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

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
    /// charpente's own crates' files, when the app builds them from a path
    /// (`App::platform`); `None` when none does: `Cargo.lock` pins the
    /// others, and `App::foreign` names those that are not from crates.io.
    pub platform: Option<String>,
    /// `git rev-parse HEAD` of the repo holding the `--dir` package, `+dirty` when
    /// a file the hashes cover (the packages' files, `Cargo.lock`,
    /// `verdict.toml`, the workspace manifest and the cargo configs in the work
    /// tree) has bytes that differ from HEAD's, is not in HEAD, or was deleted.
    /// Never compared by `--check`: the source hash is the comparison, this is
    /// where to find that source.
    pub commit: String,
    pub master_seed: String,
    pub binaries: Vec<Binary>,
}

fn run_in(dir: &Path, program: &str, args: &[&str]) -> Result<String, String> {
    let out = super::spawn(program)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("charpente verdict: cannot run `{program} {}`: {e}. Fix: install the Rust toolchain.", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("--locked was passed") {
            return Err(super::app::stale_lock(
                dir,
                &format!("{program} {}", args.join(" ")),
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
/// in, dotfiles out) instead of listing through git. `platform` says the
/// package is one of charpente's own crates from a path, whose refusal names
/// that checkout rather than the app.
#[allow(clippy::disallowed_methods)] // edge tooling lists the files it hashes
pub fn package_files(pkg: &Package, platform: bool) -> Result<Vec<PathBuf>, String> {
    Ok(listed_files(pkg, platform)?
        .into_iter()
        .filter(|f| pkg.dir.join(f).is_file())
        .collect())
}

/// Whether git tracks the package's `Cargo.toml`, or the refusal: git missing,
/// git refusing the checkout (another user owns it), or the manifest untracked.
fn tracked(pkg: &Package, platform: bool) -> Result<(), String> {
    let dir = pkg.dir.display();
    let probe = super::spawn("git")
        .args(["ls-files", "--error-unmatch", "Cargo.toml"])
        .current_dir(&pkg.dir)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run git in {dir} ({e}), and the verdict lists each package's files through git, so the source hash names what a re-checker checks out. Fix: install git and put it on PATH."
            )
        })?;
    if probe.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&probe.stderr).trim().to_string();
    if stderr.contains("dubious ownership") {
        return Err(format!(
            "charpente verdict: git refuses the repository holding {dir}, which another user owns: {stderr}\nFix: run the verdict as the user that owns the checkout, or mark the repository safe as git says (`git config --global --add safe.directory <repository>`)."
        ));
    }
    if platform
        && (stderr.contains("did not match any file") || stderr.contains("not a git repository"))
    {
        return Err(format!(
            "charpente verdict: {dir}/Cargo.toml, charpente's own {}, which the app builds from that path (a [patch] or a path dependency), is not tracked by git, so cargo would list it by walking the directory and the identity's platform hash would not name what a re-checker checks out. Fix: point the path at a git checkout of charpente, or build against the published charpente (drop the [patch] or the path).",
            pkg.name
        ));
    }
    if stderr.contains("did not match any file") || stderr.contains("not a git repository") {
        return Err(format!(
            "charpente verdict: {dir}/Cargo.toml is not tracked by git, so cargo would list this package by walking the directory (ignored files in, dotfiles out) and the source hash would not name what a re-checker checks out. Fix: commit the app (git init, git add -A, git commit) and rerun."
        ));
    }
    Err(format!(
        "charpente verdict: `git ls-files --error-unmatch Cargo.toml` failed in {dir}: {stderr}\nFix: repair what git names and rerun; the verdict lists each package's files through git."
    ))
}

/// Every file `cargo package --list` names for the package, relative and
/// sorted, minus the two files cargo generates, whether or not it is still on
/// disk: cargo lists a tracked file deleted from the worktree too.
fn listed_files(pkg: &Package, platform: bool) -> Result<Vec<PathBuf>, String> {
    tracked(pkg, platform)?;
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
    platform: bool,
) -> Result<Vec<(String, PathBuf)>, String> {
    Ok(package_files(pkg, platform)?
        .into_iter()
        .filter(|f| !only_tests || f.starts_with("tests"))
        .map(|f| (format!("{}/{}", pkg.name, f.display()), pkg.dir.join(f)))
        .filter(|(_, p)| p != exclude)
        .collect())
}

/// `path` with its symlinks resolved, or, for a path that no longer exists,
/// its parent's joined with its name.
fn real(path: &Path) -> PathBuf {
    #[allow(clippy::disallowed_methods)] // edge tooling resolves a path
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    canonical(path)
        .or_else(|| Some(canonical(path.parent()?)?.join(path.file_name()?)))
        .unwrap_or_else(|| path.to_path_buf())
}

/// A path git printed, byte for byte.
fn path_of(bytes: &[u8]) -> PathBuf {
    #[cfg(unix)]
    let path = PathBuf::from(<std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(bytes));
    #[cfg(not(unix))]
    let path = PathBuf::from(String::from_utf8_lossy(bytes).into_owned());
    path
}

/// git's NUL-separated records, the empty ones dropped.
fn records(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes.split(|b| *b == 0).filter(|r| !r.is_empty())
}

/// `git <args>` in `dir`, its stdout, or a refusal naming the command and git's
/// own message.
fn git(dir: &Path, args: &[&std::ffi::OsStr]) -> Result<Vec<u8>, String> {
    let shown = args
        .iter()
        .map(|a| a.to_string_lossy())
        .collect::<Vec<_>>()
        .join(" ");
    let out = super::spawn("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run `git {shown}` in {}: {e}. Fix: install git and put it on PATH.",
                dir.display()
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "charpente verdict: `git {shown}` failed in {}: {}\nFix: repair what git names and rerun.",
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// The commit the app is judged from, `+dirty` when the tree under `specs` (the
/// package directories and the other files the hashes read) differs from HEAD
/// in the content of a file the hashes cover (`covered`), lost a file HEAD
/// has, or holds a covered file HEAD has not. git's own comparison of HEAD
/// with the worktree, so a staged-only change, a symlink and an `eol=crlf`
/// file read as the source they are, and the paths are read as bytes. A
/// difference of mode alone, staged or not, changes no line, so `--numstat`
/// counts none for it.
#[allow(clippy::disallowed_methods)] // edge tooling looks at the files git names
fn commit_of(
    dir: &Path,
    top: &Path,
    specs: &[PathBuf],
    covered: &[PathBuf],
) -> Result<String, String> {
    let head = run_in(dir, "git", &["rev-parse", "HEAD"]).map_err(|e| {
        format!("{e} Fix: commit the app (git add -A, git commit); a verdict names the commit it judged.")
    })?;
    // A path outside this repository (charpente's own crates from another
    // checkout) is named by its hash alone.
    let within = |p: PathBuf| p.strip_prefix(top).ok().map(Path::to_path_buf);
    // git refuses an empty pathspec; the repository's root is `.`.
    let mut specs: Vec<PathBuf> = specs
        .iter()
        .filter_map(|p| within(real(p)))
        .map(|s| {
            if s.as_os_str().is_empty() {
                ".".into()
            } else {
                s
            }
        })
        .collect();
    // A covered file is compared at its own path and at the file it resolves
    // to: git tracks a symlink as the link, and the hash reads the bytes it
    // points at, which can lie outside every package (charpente's GUIDE.md).
    let covered: BTreeSet<PathBuf> = covered
        .iter()
        .flat_map(|p| {
            let link = p.parent().zip(p.file_name()).map(|(d, f)| real(d).join(f));
            [link, Some(real(p))]
        })
        .flatten()
        .filter_map(within)
        .collect();
    let outside: Vec<PathBuf> = covered
        .iter()
        .filter(|c| {
            !specs
                .iter()
                .any(|s| s.as_os_str() == "." || c.starts_with(s))
        })
        .cloned()
        .collect();
    specs.extend(outside);
    if specs.is_empty() {
        return Ok(head);
    }
    let run = |front: &[&str]| -> Result<Vec<u8>, String> {
        let mut args: Vec<&std::ffi::OsStr> = front.iter().map(|a| a.as_ref()).collect();
        args.push("--".as_ref());
        args.extend(specs.iter().map(|s| s.as_os_str()));
        git(top, &args)
    };
    let numstat = run(&[
        "--literal-pathspecs",
        "-c",
        "core.fileMode=false",
        "diff",
        "--no-renames",
        "--numstat",
        "-z",
        "HEAD",
    ])?;
    // Each record is `<added>\t<deleted>\t<path>`, `-` for a binary count.
    let changed = records(&numstat).filter_map(|r| {
        let mut parts = r.splitn(3, |b| *b == b'\t');
        let (added, deleted, path) = (parts.next()?, parts.next()?, parts.next()?);
        Some((added != b"0" || deleted != b"0", path_of(path)))
    });
    // Each record is `<mode> blob <id>\t<path>`.
    let in_head: BTreeMap<PathBuf, Vec<u8>> = records(&run(&[
        "--literal-pathspecs",
        "ls-tree",
        "-r",
        "-z",
        "HEAD",
    ])?)
    .filter_map(|r| {
        let (meta, path) = r.split_at(r.iter().position(|b| *b == b'\t')?);
        Some((
            path_of(&path[1..]),
            meta.rsplit(|b| *b == b' ').next()?.to_vec(),
        ))
    })
    .collect();
    let mut dirty = covered.iter().any(|p| !in_head.contains_key(p));
    for (lines, path) in changed {
        dirty |= top.join(&path).symlink_metadata().is_err() || (lines && covered.contains(&path));
    }
    // R69: git's diff trusts the index for a file flagged assume-unchanged (a
    // lower-case tag) or skip-worktree (`S`), so such a covered file is hashed
    // as git would store it and compared with HEAD's blob.
    let flagged: Vec<PathBuf> = records(&run(&["--literal-pathspecs", "ls-files", "-v", "-z"])?)
        .filter(|r| {
            r.first()
                .is_some_and(|t| t.is_ascii_lowercase() || *t == b'S')
        })
        .filter_map(|r| r.get(2..).map(path_of))
        .filter(|p| covered.contains(p))
        .collect();
    for path in &flagged {
        dirty |= match top.join(path).symlink_metadata() {
            Err(_) => true,
            Ok(_) => {
                let id = git(
                    top,
                    &["hash-object".as_ref(), "--".as_ref(), path.as_os_str()],
                )?;
                in_head.get(path).map(Vec::as_slice) != Some(id.trim_ascii_end())
            }
        };
    }
    Ok(if dirty { format!("{head}+dirty") } else { head })
}

/// The git work tree holding `dir`, canonical: the line between an app's own
/// cargo configs and the machine's.
pub fn work_tree(dir: &Path) -> Result<PathBuf, String> {
    let top = git(dir, &["rev-parse".as_ref(), "--show-toplevel".as_ref()])?;
    Ok(real(Path::new(String::from_utf8_lossy(&top).trim())))
}

/// Where the workspace-level files a member's build reads, and its package
/// does not ship, can be: the root `Cargo.toml` (profiles, `[patch]`,
/// `[workspace.dependencies]`) when `--dir` is not the root, and a
/// `.cargo/config.toml` and `.cargo/config` in each directory from `--dir` up
/// to `top`, the git work tree. Configs outside it are the machine's. Each is
/// a path git compares, so deleting one reads `+dirty`.
fn workspace_paths(app: &App, top: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if app.dir != app.root {
        files.push(app.root.join("Cargo.toml"));
    }
    for d in app.dir.ancestors().take_while(|d| d.starts_with(top)) {
        files.extend([d.join(".cargo/config.toml"), d.join(".cargo/config")]);
    }
    files
}

#[allow(clippy::disallowed_methods)] // edge tooling looks for the files it hashes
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
    let mut platform = Vec::new();
    for p in &app.packages {
        source.extend(labelled(p, &out, false, false)?);
        checks.extend(labelled(p, &out, true, false)?);
    }
    for p in &app.check_packages {
        checks.extend(labelled(p, &out, false, false)?);
    }
    for p in &app.platform {
        platform.extend(labelled(p, &out, false, true)?);
    }
    let top = work_tree(&app.dir)?;
    // The app's own cargo configs, included files too, and the root manifest.
    let mut workspace: BTreeSet<PathBuf> = super::fence::configs(app)?.files.into_iter().collect();
    workspace.extend(
        (app.dir != app.root)
            .then(|| app.root.join("Cargo.toml"))
            .filter(|m| m.is_file()),
    );
    source.extend(workspace.iter().map(|f| {
        (
            format!("workspace:{}", super::relative(&app.root, f)),
            f.clone(),
        )
    }));
    let args = app.dir.join("verdict.toml");
    let mut specs: Vec<PathBuf> = app
        .packages
        .iter()
        .chain(&app.check_packages)
        .chain(&app.platform)
        .map(|p| p.dir.clone())
        .collect();
    specs.extend([lock.clone(), args.clone()]);
    specs.extend(workspace_paths(app, &top));
    specs.extend(workspace);
    let mut covered: Vec<PathBuf> = source
        .iter()
        .chain(&checks)
        .chain(&platform)
        .map(|(_, p)| p.clone())
        .collect();
    covered.push(lock.clone());
    if args.is_file() {
        covered.push(args.clone());
    }
    let commit = commit_of(&app.dir, &top, &specs, &covered)?;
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
        platform: if platform.is_empty() {
            None
        } else {
            Some(hash_files(&platform)?)
        },
        commit,
        master_seed: format!("{master_seed:#x}"),
        binaries: Vec::new(),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use crate::verdict::app::resolve;
    use std::process::Command;

    #[allow(clippy::disallowed_methods)] // test scaffolding builds a scratch package
    pub(crate) fn scratch_package(test: &str) -> Scratch {
        let dir = Scratch::new(&format!("verdict-{test}"));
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

    /// A scratch repo's `git <args>`, asserted to succeed, its stdout trimmed.
    #[allow(clippy::disallowed_methods)] // test scaffolding drives git over a scratch repo
    fn git_in(dir: &Path, args: &[&str]) -> String {
        let o = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        String::from_utf8_lossy(&o.stdout).trim().to_string()
    }

    fn commit_all(dir: &Path, what: &str) -> String {
        git_in(dir, &["add", "-A"]);
        git_in(
            dir,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                what,
            ],
        );
        git_in(dir, &["rev-parse", "HEAD"])
    }

    /// R62: `+dirty` is git's own comparison of HEAD with the worktree over
    /// what the hashes cover, so a committed symlink and an `eol=crlf` file
    /// read clean on a clean tree, and a deleted covered file, or a deleted
    /// verdict.toml, reads dirty.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits a scratch repo
    fn dirty_is_gits_comparison_so_links_and_crlf_are_clean_and_deletion_is_not() {
        let dir = scratch_package("dirty-git");
        let out = dir.join("verdict.json");
        std::fs::write(dir.join("src/shared.rs"), "pub fn s() {}\n").unwrap();
        std::os::unix::fs::symlink("shared.rs", dir.join("src/link.rs")).unwrap();
        std::fs::write(dir.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        std::fs::write(dir.join("notes.txt"), "one\r\ntwo\r\n").unwrap();
        std::fs::write(dir.join("src/gone.rs"), "pub fn g() {}\n").unwrap();
        std::fs::write(dir.join("verdict.toml"), "").unwrap();
        let head = commit_all(&dir, "links, crlf");
        let listed = package_files(&resolve(&dir).unwrap().packages[0], false).unwrap();
        for f in ["src/link.rs", "notes.txt"] {
            assert!(
                listed.contains(&PathBuf::from(f)),
                "{f} is packaged: {listed:?}"
            );
        }
        assert_eq!(
            std::fs::read(dir.join("notes.txt")).unwrap(),
            b"one\r\ntwo\r\n",
            "the worktree holds CRLF, HEAD's blob LF"
        );
        assert_eq!(identity(&dir, &out).commit, head, "a clean tree is clean");
        std::fs::remove_file(dir.join("src/gone.rs")).unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            format!("{head}+dirty"),
            "a deleted source file"
        );
        git_in(&dir, &["checkout", "--", "src/gone.rs"]);
        assert_eq!(identity(&dir, &out).commit, head);
        std::fs::remove_file(dir.join("verdict.toml")).unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            format!("{head}+dirty"),
            "a deleted verdict.toml"
        );
        git_in(&dir, &["checkout", "--", "verdict.toml"]);
        assert_eq!(identity(&dir, &out).commit, head);
        // A link pointed at other bytes is the link git tracks changed.
        std::fs::remove_file(dir.join("src/link.rs")).unwrap();
        std::os::unix::fs::symlink("gone.rs", dir.join("src/link.rs")).unwrap();
        assert_eq!(
            identity(&dir, &out).commit,
            format!("{head}+dirty"),
            "a retargeted link"
        );
    }

    /// R69 (a): git's diff trusts the index for a file flagged assume-unchanged
    /// or skip-worktree, so a covered file under either flag is compared with
    /// HEAD's blob: edited, it reads `+dirty`, and unedited, clean.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits a scratch repo
    fn an_edited_file_git_is_told_to_ignore_still_reads_dirty() {
        let dir = scratch_package("dirty-flags");
        let out = dir.join("verdict.json");
        let head = git_in(&dir, &["rev-parse", "HEAD"]);
        for (flag, unflag) in [
            ("--assume-unchanged", "--no-assume-unchanged"),
            ("--skip-worktree", "--no-skip-worktree"),
        ] {
            git_in(&dir, &["update-index", flag, "src/lib.rs"]);
            assert_eq!(identity(&dir, &out).commit, head, "{flag}: unedited");
            std::fs::write(dir.join("src/lib.rs"), "pub fn g() {}\n").unwrap();
            assert_eq!(
                identity(&dir, &out).commit,
                format!("{head}+dirty"),
                "{flag}: edited"
            );
            std::fs::write(dir.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
            git_in(&dir, &["update-index", unflag, "src/lib.rs"]);
        }
    }

    /// R57: a member's build reads the workspace root's `Cargo.toml` and every
    /// cargo config from its directory up to the root, which its package does
    /// not ship: each is in the source hash and in `+dirty`.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding builds and edits a scratch workspace
    fn a_members_workspace_manifest_and_configs_are_in_the_identity() {
        let root = std::env::temp_dir().join(format!(
            "charpente-verdict-workspace-files-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        let app = root.join("crates/app");
        std::fs::create_dir_all(app.join("src")).unwrap();
        let manifest = "[workspace]\nmembers = [\"crates/app\"]\nresolver = \"3\"\n";
        std::fs::write(root.join("Cargo.toml"), manifest).unwrap();
        std::fs::write(root.join(".gitignore"), "/target\n").unwrap();
        std::fs::write(
            app.join("Cargo.toml"),
            "[package]\nname = \"member-app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )
        .unwrap();
        std::fs::write(app.join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        git_in(&root, &["init", "-q"]);
        let status = Command::new("cargo")
            .arg("generate-lockfile")
            .current_dir(&root)
            .status()
            .unwrap();
        assert!(status.success());
        let head = commit_all(&root, "workspace");
        let root = std::fs::canonicalize(root).unwrap();
        let app = root.join("crates/app");
        let out = root.join("verdict.json");
        let base = identity(&app, &out);
        assert_eq!(base.commit, head);
        for (file, text) in [
            (
                "Cargo.toml",
                format!("{manifest}\n[profile.dev]\noverflow-checks = false\n"),
            ),
            (".cargo/config.toml", "[build]\njobs = 2\n".to_string()),
            (
                "crates/.cargo/config.toml",
                "[build]\njobs = 3\n".to_string(),
            ),
        ] {
            let path = root.join(file);
            let before = std::fs::read_to_string(&path).ok();
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            let now = identity(&app, &out);
            assert_ne!(now.source, base.source, "{file} is in the source hash");
            assert_eq!(now.commit, format!("{head}+dirty"), "{file} is in +dirty");
            match before {
                Some(text) => std::fs::write(&path, text).unwrap(),
                None => std::fs::remove_dir_all(path.parent().unwrap()).unwrap(),
            }
            assert_eq!(identity(&app, &out), base, "{file} restored");
        }
        // A packaged symlink to a file outside the package (as charpente's
        // GUIDE.md is): clean on a clean tree, dirty when its target changes.
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("docs/notes.md"), "notes\n").unwrap();
        std::os::unix::fs::symlink("../../docs/notes.md", app.join("notes.md")).unwrap();
        let head = commit_all(&root, "a link out of the package");
        let linked = identity(&app, &out);
        assert_eq!(linked.commit, head, "a link out of the package is clean");
        std::fs::write(root.join("docs/notes.md"), "edited\n").unwrap();
        let edited = identity(&app, &out);
        assert_ne!(
            edited.source, linked.source,
            "the hash reads the link's target"
        );
        assert_eq!(edited.commit, format!("{head}+dirty"), "its target edited");
        git_in(&root, &["checkout", "--", "docs/notes.md"]);
        std::fs::create_dir_all(root.join(".cargo")).unwrap();
        std::fs::write(root.join(".cargo/config.toml"), "[build]\njobs = 2\n").unwrap();
        let head = commit_all(&root, "a config");
        assert_eq!(identity(&app, &out).commit, head);
        std::fs::remove_file(root.join(".cargo/config.toml")).unwrap();
        assert_eq!(
            identity(&app, &out).commit,
            format!("{head}+dirty"),
            "a deleted workspace config"
        );
        // D1: a committed config that links out of the repository is the
        // app's, hashed through the link, so editing its target moves the source.
        let outside = root.with_extension("outside.toml");
        std::fs::write(&outside, "[build]\njobs = 2\n").unwrap();
        std::os::unix::fs::symlink(&outside, root.join(".cargo/config.toml")).unwrap();
        let head = commit_all(&root, "a config linked out of the repository");
        let linked = identity(&app, &out);
        assert_eq!(linked.commit, head);
        std::fs::write(&outside, "[build]\njobs = 3\n").unwrap();
        assert_ne!(
            identity(&app, &out).source,
            linked.source,
            "the link's target is hashed"
        );
        let _ = std::fs::remove_file(&outside);
        let _ = std::fs::remove_dir_all(&root);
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
        // `resolve` reads the whole graph `--locked`, so it refuses first.
        let err = resolve(&dir).unwrap_err();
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
        let err = resolve(&dir).unwrap_err();
        for want in ["no Cargo.lock at", "cargo generate-lockfile", "commit it"] {
            assert!(err.contains(want), "{err}");
        }
    }
}
