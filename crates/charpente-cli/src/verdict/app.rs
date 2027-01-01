//! Which packages are "the app": the `--dir` package and the workspace path
//! dependencies it builds with, charpente's own crates when it builds them
//! from anywhere but crates.io (each a hole, never judged), and the refusal
//! for any other package built from a path.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Packages the platform ships: a verdict judges an app, not charpente, and
/// lists each it doesn't build from crates.io as a hole (R66).
pub const PLATFORM_CRATES: &[&str] = &[
    "charpente",
    "charpente-core",
    "charpente-macros",
    "charpente-sim",
    "charpente-tsgen",
    "charpente-cli",
];

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    /// cargo's package id, as its JSON messages name the package.
    pub id: String,
    pub dir: PathBuf,
    pub has_sim_harness: bool,
    /// The `[[bin]]` targets a default-features build compiles.
    pub bins: Vec<String>,
    /// The `[[bin]]` targets that need a feature off by default: no build the
    /// verdict judges compiles them.
    pub gated_bins: Vec<GatedBin>,
    /// Absolute paths of the package's build scripts, as cargo resolved them.
    pub build_scripts: Vec<PathBuf>,
    /// The root file of the package's lib when it is a crate of proc macros.
    pub proc_macros: Vec<PathBuf>,
}

/// The oldest charpente-sim a verdict judges an app with, as major and minor:
/// the first whose `sim_tests!` runs `harness::main`. An older one writes its
/// reads of the arguments and the environment, and its exit, into the app's own
/// `tests/sim.rs`, where the fence would name three holes the app never wrote.
const OLDEST_SIM: [u64; 2] = [0, 9];

/// The refusal for a published charpente-sim older than `OLDEST_SIM`.
fn old_sim(published: &[Published]) -> Option<String> {
    let old = published
        .iter()
        .filter(|p| p.name == "charpente-sim" && p.source == CRATES_IO)
        .find(|p| {
            let parts = p.version.split('.').take(2);
            let version: Vec<u64> = parts.filter_map(|n| n.parse().ok()).collect();
            version.as_slice() < OLDEST_SIM.as_slice()
        })?;
    let [major, minor] = OLDEST_SIM;
    Some(format!(
        "charpente verdict: Cargo.lock holds charpente-sim {}, and this CLI judges an app built on {major}.{minor} or later. Fix: set charpente and charpente-sim to one version, {major}.{minor} or later, together in Cargo.toml, let cargo write the lock (`cargo check`), and commit both; or judge this app with the CLI of its own version, `cargo install charpente-cli --version {} --locked`.",
        old.version, old.version
    ))
}

/// How cargo names crates.io, whichever protocol it uses to reach it.
pub const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";

/// One of charpente's own crates from git or another registry, where anyone can
/// publish under its name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Foreign {
    pub name: String,
    /// cargo's name for the source, without the commit.
    pub source: String,
    /// The commit `Cargo.lock` pins, for a git source.
    pub commit: Option<String>,
}

/// A crate the app builds that cargo says comes from a registry.
#[derive(Debug, Clone)]
pub struct Published {
    pub name: String,
    pub version: String,
    /// cargo's name for the registry.
    pub source: String,
    /// The copy cargo builds.
    pub dir: PathBuf,
    /// The download's SHA-256, from `Cargo.lock`.
    pub checksum: Option<String>,
}

#[derive(Debug, Clone)]
pub struct GatedBin {
    pub name: String,
    pub src: PathBuf,
    pub features: Vec<String>,
}

#[derive(Debug)]
pub struct App {
    pub root: PathBuf,
    pub dir: PathBuf,
    /// cargo metadata's `target_directory`: every scratch file the verdict
    /// writes lives under it, since a member's own `target/` is not ignored.
    pub target_dir: PathBuf,
    pub packages: Vec<Package>,
    pub check_packages: Vec<Package>,
    /// charpente's own crates when the app builds them from a path (charpente's
    /// own workspace, or a `[patch]` to a checkout): no registry checksum pins
    /// them, so the identity hashes their files, and no stage judges them, so
    /// each is a hole.
    pub platform: Vec<Package>,
    /// Those it builds from git or another registry. `Cargo.lock` pins what they
    /// are, and the `lock` hash covers that, but not that they are charpente's.
    pub foreign: Vec<Foreign>,
    /// Every crate it builds from a registry, charpente's own among them.
    pub published: Vec<Published>,
    /// Whether it builds a crate from git, whose checkout nothing compares.
    pub from_git: bool,
}

fn package_of(p: &serde_json::Value) -> Option<Package> {
    let manifest = p.get("manifest_path")?.as_str()?;
    let targets = p.get("targets")?.as_array()?;
    let of_kind = |kind: &'static str| {
        targets.iter().filter(move |t| {
            t.get("kind")
                .and_then(|k| k.as_array())
                .is_some_and(|k| k.iter().any(|k| k.as_str() == Some(kind)))
        })
    };
    let features = |t: &serde_json::Value| -> Vec<String> {
        t["required-features"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|f| f.as_str().map(str::to_string))
            .collect()
    };
    // R65: what a default build enables, `default` followed through
    // `[features]`, an optional dependency a feature of its own name.
    let table = p["features"].as_object();
    let mut on = BTreeSet::new();
    let mut work = vec!["default".to_string()];
    while let Some(f) = work.pop() {
        let entries = table.and_then(|t| t.get(&f)?.as_array());
        if on.insert(f) {
            for e in entries.into_iter().flatten().filter_map(|e| e.as_str()) {
                let e = e.strip_prefix("dep:").unwrap_or(e);
                if let Some((dep, _)) = e.split_once('/').filter(|(d, _)| !d.ends_with('?')) {
                    work.push(dep.to_string());
                }
                work.push(e.to_string());
            }
        }
    }
    let (gated, plain): (Vec<&serde_json::Value>, Vec<&serde_json::Value>) =
        of_kind("bin").partition(|t| features(t).iter().any(|f| !on.contains(f)));
    let bins = plain
        .iter()
        .filter_map(|t| Some(t.get("name")?.as_str()?.to_string()))
        .collect();
    let gated_bins = gated
        .iter()
        .filter_map(|t| {
            Some(GatedBin {
                name: t.get("name")?.as_str()?.to_string(),
                src: PathBuf::from(t.get("src_path")?.as_str()?),
                features: features(t),
            })
        })
        .collect();
    let sources = |kind| {
        of_kind(kind)
            .filter_map(|t| Some(PathBuf::from(t.get("src_path")?.as_str()?)))
            .collect()
    };
    #[allow(clippy::disallowed_methods)] // edge tooling reads the manifest it names
    let text = std::fs::read_to_string(manifest).unwrap_or_default();
    Some(Package {
        name: p.get("name")?.as_str()?.to_string(),
        id: p.get("id")?.as_str()?.to_string(),
        dir: Path::new(manifest).parent()?.to_path_buf(),
        has_sim_harness: crate::mutants::has_sim_harness(&text),
        bins,
        gated_bins,
        build_scripts: sources("custom-build"),
        proc_macros: sources("proc-macro"),
    })
}

/// The refusal for a lockfile `--locked` would have to rewrite: the same text
/// every `--locked` command the verdict runs gives.
pub fn stale_lock(dir: &Path, command: &str) -> String {
    format!(
        "charpente verdict: Cargo.lock does not match the manifests in {} (`{command}` would have to rewrite it). Fix: run `cargo generate-lockfile` (or `cargo update -w`) and commit the result.",
        dir.display()
    )
}

/// `cargo metadata --format-version 1` with `args`, in `dir`. `what` says what
/// the call is for, in the refusal when cargo fails.
fn metadata(dir: &Path, args: &[&str], what: &str) -> Result<serde_json::Value, String> {
    let command = format!("cargo metadata {} --format-version 1", args.join(" "));
    let out = super::spawn("cargo")
        .arg("metadata")
        .args(args)
        .args(["--format-version", "1"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("charpente verdict: cannot run cargo metadata in {}: {e}. Fix: install cargo or pass --dir to a package.", dir.display()))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("--locked was passed") {
            return Err(stale_lock(dir, &command));
        }
        return Err(format!(
            "charpente verdict: cargo metadata failed in {}{}: {}. Fix: {}.",
            dir.display(),
            if what.is_empty() {
                String::new()
            } else {
                format!(" {what}")
            },
            stderr.trim(),
            if args.contains(&"--no-deps") {
                "pass --dir a directory holding a Cargo.toml"
            } else {
                "repair what cargo names (a manifest, or network access to the registry) and rerun"
            }
        ));
    }
    read_metadata(&out.stdout, &command)
}

/// `cargo metadata`'s stdout as JSON with the fields the verdict reads, or a
/// refusal naming the command.
fn read_metadata(stdout: &[u8], command: &str) -> Result<serde_json::Value, String> {
    let meta: serde_json::Value = serde_json::from_slice(stdout).map_err(|e| {
        format!("charpente verdict: `{command}` printed JSON the verdict cannot read: {e}. Fix: run the verdict with a released cargo, whose `--format-version 1` output it reads.")
    })?;
    for field in ["workspace_root", "target_directory"] {
        if !meta[field].is_string() {
            return Err(format!(
                "charpente verdict: `{command}` named no {field}, so the verdict cannot tell where the workspace is. Fix: run the verdict with a released cargo, whose `--format-version 1` output names it."
            ));
        }
    }
    if !meta["packages"].is_array() {
        return Err(format!(
            "charpente verdict: `{command}` listed no packages. Fix: run the verdict with a released cargo, whose `--format-version 1` output lists them."
        ));
    }
    Ok(meta)
}

/// The packages a resolve node depends on through an edge of a dev kind
/// (`dev`) or of any other (`!dev`: normal and build), by id.
fn deps<'a>(node: Option<&&'a serde_json::Value>, dev: bool) -> Vec<&'a str> {
    node.and_then(|n| n["deps"].as_array())
        .into_iter()
        .flatten()
        .filter(|d| {
            d["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|k| (k["kind"].as_str() == Some("dev")) == dev)
        })
        .filter_map(|d| d["pkg"].as_str())
        .collect()
}

/// The app: the `--dir` package and the workspace members it builds with
/// (`packages`), the members its tests build with (`check_packages`), and
/// charpente's own crates when they come from a path (`platform`), member or
/// not, or from any other source but crates.io (`foreign`). Every other
/// package built from a path is refused by name: its source is in no hash and
/// no stage of the verdict judges its code. `published` holds every crate
/// from a registry. Resolved `--locked` over the whole graph, so a stale
/// lockfile is refused rather than rewritten.
pub fn resolve(dir: &Path) -> Result<App, String> {
    let flat = metadata(dir, &["--no-deps"], "")?;
    #[allow(clippy::disallowed_methods)] // edge tooling: an absolute --dir
    let dir = std::fs::canonicalize(dir).map_err(|e| {
        format!(
            "charpente verdict: cannot read --dir {}: {e}. Fix: pass --dir an existing directory.",
            dir.display()
        )
    })?;
    let root = PathBuf::from(flat["workspace_root"].as_str().unwrap_or_default());
    let target_dir = PathBuf::from(flat["target_directory"].as_str().unwrap_or_default());
    let lock = root.join("Cargo.lock");
    #[allow(clippy::disallowed_methods)] // edge tooling looks for the lock it pins
    let locked = lock.is_file();
    if !locked {
        return Err(format!(
            "charpente verdict: no Cargo.lock at {}, so the dependencies a verdict judged are not pinned. Fix: run `cargo generate-lockfile` there and commit it.",
            lock.display()
        ));
    }
    let meta = metadata(&dir, &["--locked"], "resolving the app's dependencies")?;
    let by_id: BTreeMap<&str, &serde_json::Value> = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let members: BTreeSet<&str> = meta["workspace_members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str())
        .collect();
    let nodes: BTreeMap<&str, &serde_json::Value> = meta["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let field = |id: &str, key: &str| {
        by_id
            .get(id)
            .and_then(|p| p[key].as_str())
            .unwrap_or_default()
            .to_string()
    };
    let parent = |id: &str| {
        Path::new(&field(id, "manifest_path"))
            .parent()
            .map(Path::to_path_buf)
    };
    let platform = |id: &str| PLATFORM_CRATES.contains(&field(id, "name").as_str());
    let Some(start) = members
        .iter()
        .copied()
        .find(|m| parent(m).as_deref() == Some(dir.as_path()))
    else {
        let mut dirs: Vec<String> = members
            .iter()
            .filter_map(|m| parent(m))
            .map(|d| d.strip_prefix(&root).unwrap_or(&d).display().to_string())
            .collect();
        dirs.sort();
        return Err(format!(
            "charpente verdict: {} is not a package of its workspace (it is a virtual manifest or a subdirectory). Fix: pass --dir the app package's own directory, one of the workspace's members under {}: {}.",
            dir.display(),
            root.display(),
            dirs.join(", ")
        ));
    };
    // The members `start` builds with through normal and build dependencies,
    // never charpente's own crates.
    let mut judged: BTreeSet<&str> = BTreeSet::new();
    let mut work = vec![start];
    while let Some(id) = work.pop() {
        if judged.insert(id) {
            work.extend(
                deps(nodes.get(id), false)
                    .into_iter()
                    .filter(|d| members.contains(d) && !platform(d)),
            );
        }
    }
    // The members the judged packages' tests build with: their dev-dependencies
    // and what those build with.
    let mut checks: BTreeSet<&str> = BTreeSet::new();
    let mut work: Vec<&str> = judged
        .iter()
        .flat_map(|id| deps(nodes.get(id), true))
        .collect();
    while let Some(id) = work.pop() {
        if members.contains(id) && !platform(id) && !judged.contains(id) && checks.insert(id) {
            work.extend(deps(nodes.get(id), false));
        }
    }
    // Everything `cargo test` over the judged packages compiles: each of their
    // dependencies, and the normal and build dependencies of every other.
    let mut reached: BTreeSet<&str> = BTreeSet::new();
    let mut work: Vec<&str> = judged.iter().copied().collect();
    while let Some(id) = work.pop() {
        if reached.insert(id) {
            work.extend(deps(nodes.get(id), false));
            if judged.contains(id) {
                work.extend(deps(nodes.get(id), true));
            }
        }
    }
    let mut platform_ids = BTreeSet::new();
    for id in reached
        .iter()
        .copied()
        .filter(|id| by_id.get(id).is_some_and(|p| p["source"].is_null()))
        .filter(|id| !judged.contains(id) && !checks.contains(id))
    {
        if platform(id) {
            platform_ids.insert(id);
            continue;
        }
        let at = parent(id).unwrap_or_default();
        return Err(if members.contains(id) {
            format!(
                "charpente verdict: {} ({}) is a workspace member the app builds only through another package's dependencies, so the verdict judges none of it: neither its hashes, nor the fence, nor the mutation run cover it. Fix: depend on it from {} directly, as a path dependency (judged with the app) or a path dev-dependency (hashed as a check).",
                field(id, "name"),
                at.display(),
                field(start, "name")
            )
        } else {
            format!(
                "charpente verdict: {} {} ({}) is a package the app builds from a path, and it is not a member of the workspace at {}, so the verdict would judge none of it: no hash covers its source, the fence's clippy skips it, and the mutation run never mutates it. Fix: make it a member of that workspace (list it in `[workspace] members`, and not in `exclude`), so the verdict judges it with the app, or build against a published version (drop the path, or the `[patch]` entry that names it).",
                field(id, "name"),
                field(id, "version"),
                at.display(),
                root.display()
            )
        });
    }
    let mut foreign: Vec<Foreign> = reached
        .iter()
        .copied()
        .filter(|id| platform(id))
        .filter_map(|id| {
            let source = by_id.get(id)?["source"].as_str()?;
            let (at, commit) = match source.split_once('#') {
                Some((at, commit)) => (at, Some(commit.to_string())),
                None => (source, None),
            };
            (at != CRATES_IO).then(|| Foreign {
                name: field(id, "name"),
                source: at.to_string(),
                commit,
            })
        })
        .collect();
    foreign.sort_by(|a, b| (&a.name, &a.source).cmp(&(&b.name, &b.source)));
    let checksums = checksums(&lock)?;
    let mut published: Vec<Published> = reached
        .iter()
        .copied()
        .map(|id| {
            let of = |key| field(id, key);
            (id, [of("name"), of("version"), of("source")])
        })
        .filter(|(_, [_, _, source])| {
            source.starts_with("registry+") || source.starts_with("sparse+")
        })
        .map(|(id, key)| {
            let checksum = checksums.get(&key).cloned();
            let [name, version, source] = key;
            Published {
                name,
                version,
                source,
                dir: parent(id).unwrap_or_default(),
                checksum,
            }
        })
        .collect();
    published.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    if let Some(refusal) = old_sim(&published) {
        return Err(refusal);
    }
    let build = |ids: &BTreeSet<&str>| -> Vec<Package> {
        let mut out: Vec<Package> = ids
            .iter()
            .filter_map(|id| by_id.get(id))
            .filter_map(|p| package_of(p))
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        out
    };
    Ok(App {
        root,
        dir,
        target_dir,
        packages: build(&judged),
        check_packages: build(&checks),
        platform: build(&platform_ids),
        foreign,
        published,
        from_git: reached
            .iter()
            .any(|id| field(id, "source").starts_with("git+")),
    })
}

/// The checksum `Cargo.lock` holds for each registry package, by name, version
/// and source.
fn checksums(lock: &Path) -> Result<BTreeMap<[String; 3], String>, String> {
    #[allow(clippy::disallowed_methods)] // edge tooling reads the lockfile
    let text = std::fs::read_to_string(lock).map_err(|e| e.to_string());
    let lockfile: toml::Table = text
        .and_then(|t| t.parse().map_err(|e: toml::de::Error| e.to_string()))
        .map_err(|e| {
            format!(
                "charpente verdict: cannot read {}: {e}. Fix: run `cargo generate-lockfile` there and commit it.",
                lock.display()
            )
        })?;
    let packages = lockfile.get("package").and_then(|p| p.as_array());
    Ok(packages
        .into_iter()
        .flatten()
        .filter_map(|p| {
            let text = |key: &str| Some(p.get(key)?.as_str()?.to_string());
            let key = [text("name")?, text("version")?, text("source")?];
            Some((key, text("checksum")?))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::Scratch;
    use crate::verdict::identity::tests::scratch_package;
    use std::process::Command;

    /// A scratch tree of `files`, its lockfile generated in `lock_in`, canonical.
    #[allow(clippy::disallowed_methods)] // test scaffolding builds a scratch tree
    fn tree(test: &str, lock_in: &str, files: &[(&str, &str)]) -> Scratch {
        let dir = Scratch::new(&format!("verdict-app-{test}"));
        for (file, text) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let out = Command::new("cargo")
            .arg("generate-lockfile")
            .current_dir(dir.join(lock_in))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let canonical = std::fs::canonicalize(&dir).unwrap();
        dir.at(canonical)
    }

    const LIB: &str = "pub fn f() {}\n";

    fn manifest(name: &str, extra: &str) -> String {
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{extra}")
    }

    /// M6: run from a monorepo's virtual root, the refusal names the fix and
    /// the members to pick from.
    /// An app on a charpente-sim older than this CLI judges is refused in one
    /// line that says what to upgrade. The first release after 0.8.2 must be one
    /// it accepts, or the CLI would refuse the apps it scaffolds.
    #[test]
    fn a_charpente_sim_older_than_the_cli_judges_is_refused_with_the_upgrade() {
        let sim = |version: &str, source: &str| Published {
            name: "charpente-sim".into(),
            version: version.into(),
            source: source.into(),
            dir: PathBuf::new(),
            checksum: None,
        };
        let refusal = old_sim(&[sim("0.8.2", CRATES_IO)]).expect("refused");
        for want in [
            "charpente-sim 0.8.2",
            "set charpente and charpente-sim to one version, 0.9 or later, together",
            "`cargo install charpente-cli --version 0.8.2 --locked`",
        ] {
            assert!(refusal.contains(want), "{want}: {refusal}");
        }
        for version in ["0.9.0", "0.10.1", "1.0.0"] {
            assert_eq!(old_sim(&[sim(version, CRATES_IO)]), None, "{version}");
        }
        // A fork is a hole by its source, whatever number it gives itself.
        assert_eq!(
            old_sim(&[sim("0.1.0", "git+https://example.invalid/x")]),
            None
        );
        let this = env!("CARGO_PKG_VERSION");
        assert!(
            this == "0.8.2" || old_sim(&[sim(this, CRATES_IO)]).is_none(),
            "this CLI, {this}, refuses an app on its own charpente-sim: set OLDEST_SIM to this release"
        );
    }

    #[test]
    fn a_virtual_workspace_root_is_refused_naming_its_members() {
        let root = tree(
            "virtual",
            ".",
            &[
                (
                    "Cargo.toml",
                    "[workspace]\nmembers = [\"crates/a\", \"crates/b\"]\nresolver = \"3\"\n",
                ),
                ("crates/a/Cargo.toml", &manifest("a", "")),
                ("crates/a/src/lib.rs", LIB),
                ("crates/b/Cargo.toml", &manifest("b", "")),
                ("crates/b/src/lib.rs", LIB),
            ],
        );
        let err = resolve(&root).unwrap_err();
        for want in [
            &format!(
                "charpente verdict: {} is not a package of its workspace (it is a virtual manifest or a subdirectory)",
                root.display()
            ),
            "Fix: pass --dir the app package's own directory, one of the workspace's members under",
            ": crates/a, crates/b.",
        ] {
            assert!(err.contains(want), "{want}: {err}");
        }
    }

    /// M6: what cargo metadata printed, when the verdict cannot read it, is
    /// refused with a fix, never a bare complaint.
    #[test]
    fn unreadable_metadata_is_refused_with_the_fix() {
        for (stdout, want) in [
            (&b"{"[..], "printed JSON the verdict cannot read"),
            (b"{}", "named no workspace_root"),
            (br#"{"workspace_root":"/w"}"#, "named no target_directory"),
            (
                br#"{"workspace_root":"/w","target_directory":"/t"}"#,
                "listed no packages",
            ),
        ] {
            let err = read_metadata(stdout, "cargo metadata --format-version 1").unwrap_err();
            for w in [
                want,
                "`cargo metadata --format-version 1`",
                "Fix: run the verdict with a released cargo",
            ] {
                assert!(err.contains(w), "{w}: {err}");
            }
        }
    }

    /// R53, with the members a dev-dependency builds with: the app's tests
    /// build `testkit` and, through it, `helpers`, so both are check packages
    /// hashed as such, and neither is judged or refused.
    #[test]
    fn a_dev_dependencys_own_members_are_check_packages() {
        let dir = tree(
            "checks",
            ".",
            &[
                (
                    "Cargo.toml",
                    &manifest(
                        "app",
                        "\n[dev-dependencies]\ntestkit = { path = \"testkit\" }\n\n[workspace]\n",
                    ),
                ),
                ("src/lib.rs", LIB),
                (
                    "testkit/Cargo.toml",
                    &manifest(
                        "testkit",
                        "\n[dependencies]\nhelpers = { path = \"../helpers\" }\n",
                    ),
                ),
                ("testkit/src/lib.rs", LIB),
                ("helpers/Cargo.toml", &manifest("helpers", "")),
                ("helpers/src/lib.rs", LIB),
            ],
        );
        let app = resolve(&dir).unwrap();
        let names = |ps: &[Package]| ps.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&app.packages), ["app"]);
        assert_eq!(names(&app.check_packages), ["helpers", "testkit"]);
        assert!(app.platform.is_empty());
    }

    /// R53: a path package the app builds that its workspace does not hold is
    /// refused by name, a `[[bin]]` that needs a feature off by default is kept
    /// apart from the bins a build compiles while one whose features `default`
    /// turns on, through another feature, is one of them (R65), and charpente's
    /// own crates from a path are the platform, never judged.
    #[test]
    fn a_path_package_outside_the_workspace_is_refused_and_the_platform_is_named() {
        let dir = tree(
            "outside",
            "app",
            &[
                (
                    "app/Cargo.toml",
                    &manifest(
                        "app",
                        "\n[dependencies]\nlogic = { path = \"../logic\" }\n\n[workspace]\n",
                    ),
                ),
                ("app/src/lib.rs", LIB),
                ("logic/Cargo.toml", &manifest("logic", "")),
                ("logic/src/lib.rs", LIB),
            ],
        );
        let err = resolve(&dir.join("app")).unwrap_err();
        for want in [
            &format!(
                "charpente verdict: logic 0.1.0 ({}) is a package the app builds from a path, and it is not a member of the workspace at {}",
                dir.join("logic").display(),
                dir.join("app").display()
            ),
            "no hash covers its source, the fence's clippy skips it, and the mutation run never mutates it",
            "Fix: make it a member of that workspace (list it in `[workspace] members`, and not in `exclude`)",
            "or build against a published version (drop the path, or the `[patch]` entry that names it)",
        ] {
            assert!(err.contains(want), "{want}: {err}");
        }

        let dir = tree(
            "gated",
            ".",
            &[
                (
                    "Cargo.toml",
                    &manifest(
                        "gated",
                        "\n[features]\ndefault = [\"nested\"]\nnested = [\"on\"]\non = []\nextra = []\n\n[[bin]]\nname = \"tool\"\npath = \"src/bin/tool.rs\"\nrequired-features = [\"extra\"]\n\n[[bin]]\nname = \"always\"\npath = \"src/bin/always.rs\"\nrequired-features = [\"on\"]\n\n[workspace]\n",
                    ),
                ),
                ("src/lib.rs", LIB),
                ("src/main.rs", "fn main() {}\n"),
                ("src/bin/tool.rs", "fn main() {}\n"),
                ("src/bin/always.rs", "fn main() {}\n"),
            ],
        );
        let app = resolve(&dir).unwrap();
        let p = &app.packages[0];
        let mut bins = p.bins.clone();
        bins.sort();
        assert_eq!(bins, ["always", "gated"]);
        let gated: Vec<(&str, PathBuf, &[String])> = p
            .gated_bins
            .iter()
            .map(|b| (b.name.as_str(), b.src.clone(), b.features.as_slice()))
            .collect();
        assert_eq!(
            gated,
            [(
                "tool",
                dir.join("src/bin/tool.rs"),
                &["extra".to_string()][..]
            )]
        );

        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sim-fixture");
        let app = resolve(&fixture).unwrap();
        let platform: Vec<&str> = app.platform.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            platform,
            [
                "charpente",
                "charpente-core",
                "charpente-macros",
                "charpente-sim"
            ]
        );
    }

    #[test]
    fn a_standalone_app_is_one_package_and_a_fixture_excludes_the_platform() {
        let dir = scratch_package("standalone");
        let app = resolve(&dir).unwrap();
        let names: Vec<_> = app.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["scratch-app"]);
        assert!(app.packages[0].has_sim_harness);

        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../sim-fixture");
        let app = resolve(&fixture).unwrap();
        let names: Vec<_> = app.packages.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["sim-fixture"]);
        assert!(
            app.check_packages
                .iter()
                .all(|p| !PLATFORM_CRATES.contains(&p.name.as_str()))
        );
    }
}
