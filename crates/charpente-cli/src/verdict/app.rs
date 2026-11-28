//! Which packages are "the app": the `--dir` package and the workspace path
//! dependencies it builds with, never the platform crates.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Packages the platform ships; a verdict judges an app, not charpente.
pub const PLATFORM_CRATES: &[&str] = &[
    "charpente",
    "charpente-core",
    "charpente-macros",
    "charpente-sim",
    "charpente-tsgen",
    "charpente-cli",
];

/// Variables that change what cargo compiles without changing a file the
/// verdict hashes.
pub const REFUSED_ENV: &[&str] = &[
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "CLIPPY_CONF_DIR",
    "RUSTC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
];

/// Variables `run_universes!` reads in every test that calls it, each with
/// what it does to that suite's batch; either also skips every coverage
/// requirement (`require:`, `floor:`, `ceiling:`).
pub const SEED_ENV: &[(&str, &str)] = &[
    (
        "CHARPENTE_SEED",
        "replays one universe instead of its batch",
    ),
    ("CHARPENTE_BASE_SEED", "re-bases its batch on another seed"),
];

#[derive(Debug, Clone)]
pub struct Package {
    pub name: String,
    pub dir: PathBuf,
    pub has_sim_harness: bool,
    pub bins: Vec<String>,
    /// Absolute paths of the package's build scripts, as cargo resolved them.
    pub build_scripts: Vec<PathBuf>,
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
}

/// The refusal for the first build-altering variable in `env`, or `None`:
/// every `REFUSED_ENV` name, `CARGO_BUILD_RUSTC`, `CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER`,
/// `CARGO_ALIAS_CLIPPY` (an alias shadows cargo-clippy, so the fence's clippy run
/// would run whatever it names), per-target `CARGO_TARGET_<triple>_RUSTFLAGS` and
/// `_RUNNER` (a runner wraps the test binaries and could fake a pass), and every
/// `SEED_ENV` name (it shrinks what an app's `run_universes!` suites judge).
pub fn environment_refusal(env: impl IntoIterator<Item = (String, String)>) -> Option<String> {
    let seed = |n: &str| {
        SEED_ENV
            .iter()
            .find(|(name, _)| *name == n)
            .map(|(_, does)| *does)
    };
    let refused = |n: &str| {
        seed(n).is_some()
            || REFUSED_ENV.contains(&n)
            || matches!(
                n,
                "CARGO_BUILD_RUSTC" | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER" | "CARGO_ALIAS_CLIPPY"
            )
            || (n.starts_with("CARGO_TARGET_")
                && (n.ends_with("_RUSTFLAGS") || n.ends_with("_RUNNER")))
    };
    env.into_iter().map(|(n, _)| n).filter(|n| refused(n)).min().map(|n| {
        if let Some(does) = seed(&n) {
            return format!(
                "charpente verdict: {n} is set, and every run_universes! suite under it {does}, \
                 skipping every coverage requirement, so the verdict would judge less than its \
                 record says. Fix: unset it (`env -u {n} charpente verdict ...`): a verdict judges \
                 the full batch."
            );
        }
        format!(
            "charpente verdict: {n} is set, and it changes what is compiled or run without changing any \
             file the verdict hashes, so the record could not say what it judged. Fix: unset it \
             (`env -u {n} charpente verdict ...`)."
        )
    })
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
    let bins = of_kind("bin")
        .filter_map(|t| Some(t.get("name")?.as_str()?.to_string()))
        .collect();
    let build_scripts = of_kind("custom-build")
        .filter_map(|t| Some(PathBuf::from(t.get("src_path")?.as_str()?)))
        .collect();
    #[allow(clippy::disallowed_methods)] // edge tooling reads the manifest it names
    let text = std::fs::read_to_string(manifest).unwrap_or_default();
    Some(Package {
        name: p.get("name")?.as_str()?.to_string(),
        dir: Path::new(manifest).parent()?.to_path_buf(),
        has_sim_harness: crate::mutants::has_sim_harness(&text),
        bins,
        build_scripts,
    })
}

pub fn resolve(dir: &Path) -> Result<App, String> {
    #[allow(clippy::disallowed_methods)] // edge tooling: resolving the tree is a process spawn
    let out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(dir)
        .output()
        .map_err(|e| format!("charpente verdict: cannot run cargo metadata in {}: {e}. Fix: install cargo or pass --dir to a package.", dir.display()))?;
    if !out.status.success() {
        return Err(format!(
            "charpente verdict: cargo metadata failed in {}: {}. Fix: pass --dir a directory holding a Cargo.toml.",
            dir.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("charpente verdict: cargo metadata printed unreadable JSON: {e}."))?;
    #[allow(clippy::disallowed_methods)] // edge tooling: an absolute --dir
    let dir = std::fs::canonicalize(dir).map_err(|e| {
        format!(
            "charpente verdict: cannot read --dir {}: {e}.",
            dir.display()
        )
    })?;
    let root = PathBuf::from(
        meta.get("workspace_root")
            .and_then(|r| r.as_str())
            .ok_or("charpente verdict: cargo metadata named no workspace_root.")?,
    );
    let target_dir = PathBuf::from(
        meta.get("target_directory")
            .and_then(|r| r.as_str())
            .ok_or("charpente verdict: cargo metadata named no target_directory.")?,
    );
    let members = meta
        .get("packages")
        .and_then(|p| p.as_array())
        .ok_or("charpente verdict: cargo metadata listed no packages.")?;
    let find = |name: &str| members.iter().find(|p| p["name"] == name);
    let start = members
        .iter()
        .find(|p| {
            p["manifest_path"]
                .as_str()
                .is_some_and(|m| Path::new(m).parent() == Some(dir.as_path()))
        })
        .ok_or_else(|| {
            format!(
                "charpente verdict: {} is not a package of its workspace (it is a virtual manifest or a subdirectory). Fix: pass --dir the app package's own directory.",
                dir.display()
            )
        })?;
    let dep_names = |p: &serde_json::Value, dev: bool| -> Vec<String> {
        p["dependencies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|d| d.get("path").is_some_and(|x| !x.is_null()))
            .filter(|d| (d["kind"].as_str() == Some("dev")) == dev)
            .filter_map(|d| d["name"].as_str().map(str::to_string))
            .filter(|n| !PLATFORM_CRATES.contains(&n.as_str()) && find(n).is_some())
            .collect()
    };
    let mut judged = BTreeSet::new();
    let mut work = vec![start["name"].as_str().unwrap_or_default().to_string()];
    while let Some(name) = work.pop() {
        if judged.insert(name.clone())
            && let Some(p) = find(&name)
        {
            work.extend(dep_names(p, false));
        }
    }
    let checks: BTreeSet<String> = judged
        .iter()
        .filter_map(|n| find(n))
        .flat_map(|p| dep_names(p, true))
        .filter(|n| !judged.contains(n))
        .collect();
    let build = |names: &BTreeSet<String>| -> Vec<Package> {
        names
            .iter()
            .filter_map(|n| find(n))
            .filter_map(package_of)
            .collect()
    };
    Ok(App {
        root,
        dir,
        target_dir,
        packages: build(&judged),
        check_packages: build(&checks),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::identity::tests::scratch_package;

    #[test]
    fn each_refused_variable_is_named_with_the_fix() {
        let extra = [
            "CARGO_BUILD_RUSTC",
            "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
            "CARGO_ALIAS_CLIPPY",
            "CARGO_TARGET_AARCH64_APPLE_DARWIN_RUSTFLAGS",
            "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER",
        ];
        for name in REFUSED_ENV.iter().chain(&extra) {
            let msg = environment_refusal([(name.to_string(), "x".to_string())]).unwrap();
            assert!(msg.contains(name), "{msg}");
            assert!(msg.contains("changes what is compiled"), "{msg}");
            assert!(msg.contains("unset it"), "{msg}");
        }
        for (name, why) in [
            (
                "CHARPENTE_SEED",
                "replays one universe instead of its batch",
            ),
            ("CHARPENTE_BASE_SEED", "re-bases its batch on another seed"),
        ] {
            let msg = environment_refusal([(name.to_string(), "0x1".to_string())]).unwrap();
            for want in [
                &format!("{name} is set"),
                why,
                "skipping every coverage requirement",
                &format!("Fix: unset it (`env -u {name} charpente verdict ...`)"),
                "a verdict judges the full batch",
            ] {
                assert!(msg.contains(want), "{want}: {msg}");
            }
        }
        let benign = [
            ("PATH", "/bin"),
            ("CARGO_TARGET_DIR", "t"),
            ("CARGO_HOME", "h"),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()));
        assert_eq!(environment_refusal(benign), None);
        assert_eq!(environment_refusal([]), None);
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
