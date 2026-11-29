//! The fence: clippy run with charpente's deny-list and lint levels forced
//! from outside the app, in both profiles the verdict builds, listing every
//! disallowed use it sees at the line that makes it, every compiled file the
//! package does not ship, and every cargo setting or build script that could
//! keep that run from seeing a use at all.

use super::app::App;
use super::holes::{Hole, HoleKind};
use super::identity::package_files;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// charpente's own deny-list for apps, which the forced run reads instead of
/// the app's clippy.toml.
pub const DENY_LIST: &str = include_str!("../../templates/clippy.toml");

/// The name of a hole for a file rustc compiled that `cargo package` does not ship.
pub const UNPACKAGED: &str =
    "compiled but not in the package, so the source hash does not cover it";

/// The name of a hole for a file a judged package's build script wrote under
/// its `OUT_DIR`, which the hole names as `$OUT_DIR/<path>`: the directory
/// itself is named by a hash that moves with the toolchain, the dependencies
/// and the checkout's path, and differs between dev and release.
pub fn out_dir_name(package: &str) -> String {
    format!("written by {package}'s build script, so the source hash does not cover it")
}

/// The lints whose every report is a use of something the deny-list names.
const DISALLOWED: &[&str] = &["clippy::disallowed_methods", "clippy::disallowed_types"];

/// What the forced run hands clippy-driver. `--force-warn` reports every
/// disallowed use whatever an attribute, a `[lints]` table or a rustflag says,
/// and `-D warnings` cannot raise it, so the run's exit says only whether the
/// code compiles. clippy-driver always sets `cfg(clippy)`, so code under
/// `cfg(not(clippy))` is never linted: declaring `clippy` with a value no
/// predicate spells makes rustc report each such predicate as an unexpected cfg.
const FORCED: &[&str] = &[
    "-D",
    "warnings",
    "--force-warn",
    "clippy::disallowed_methods",
    "--force-warn",
    "clippy::disallowed_types",
    "--force-warn",
    "unexpected_cfgs",
    "--check-cfg",
    "cfg(clippy,values(\"charpente-verdict\"))",
];

/// rustflags that keep clippy from linting at all (`--cap-lints allow`), reach
/// an unstable option rustc would otherwise refuse, or declare cfgs: a
/// `--check-cfg` naming clippy makes `cfg(clippy)` expected, which silences the
/// forced run's report of code only a build without clippy compiles. A level
/// flag (`-A`, `-W`) is none of these: `--force-warn` outranks it.
const FENCE_FLAGS: &[&str] = &["--cap-lints", "-Z", "--check-cfg"];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clippy {
    pub passed: bool,
    pub command: String,
    /// The first 20 errors as `file:line: message`, sorted and deduplicated so
    /// the order parallel jobs finish in cannot change the record.
    pub errors: Vec<String>,
}

/// What the forced runs saw: clippy's result, each disallowed use and each
/// `cfg(clippy)` predicate as a hole, and every source file rustc read for the
/// judged packages, canonical.
#[derive(Debug)]
pub struct Forced {
    pub clippy: Clippy,
    pub uses: Vec<Hole>,
    pub compiled: BTreeSet<PathBuf>,
    /// What the non-test lib and bin units compiled, from rustc's own per-unit
    /// dep-info: never a build script's files, the files it watches, or a path
    /// dependency's, which cargo's uplifted dep-info lists too.
    pub units: BTreeSet<PathBuf>,
    /// Each judged package's build-script `OUT_DIR`, canonical, in each profile,
    /// with the package's name.
    pub out_dirs: Vec<(PathBuf, String)>,
}

/// The files the verdict's mutation run is checked against: every file a
/// judged package ships, and what its non-test lib and bin units compiled.
pub struct Sources {
    pub packaged: BTreeSet<PathBuf>,
    pub units: BTreeSet<PathBuf>,
}

fn fence_hole(file: &str, line: u32, name: String) -> Hole {
    Hole {
        kind: HoleKind::Fence,
        file: file.to_string(),
        line,
        name,
        argued: None,
    }
}

/// A path as a hole names it: workspace-root-relative when it lies under the
/// root, absolute otherwise.
fn rel(app: &App, path: &Path) -> String {
    path.strip_prefix(&app.root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// The canonical path, or the path itself when it does not resolve.
fn real(path: &Path) -> PathBuf {
    #[allow(clippy::disallowed_methods)] // edge tooling resolves a path
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The file and line a diagnostic names, followed out of any macro defined
/// outside the workspace to the first site under it. rustc spells a workspace
/// member's files relative to the workspace root.
fn site(app: &App, span: &Value) -> (String, u32) {
    let mut span = span;
    loop {
        let file = Path::new(span["file_name"].as_str().unwrap_or_default());
        let outside = file.is_absolute() && !file.starts_with(&app.root);
        match &span["expansion"]["span"] {
            next if outside && next.is_object() => span = next,
            _ => {
                let line = span["line_start"].as_u64().unwrap_or_default() as u32;
                return (rel(app, file), line);
            }
        }
    }
}

/// Whether rustc's unexpected-cfg report is about the `clippy` cfg. The name
/// comes from rustc's own note, never from the source text, which may spell it
/// `r#clippy` or be a proc macro's call site.
fn about_clippy(message: &Value) -> bool {
    message["children"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["message"].as_str())
        .any(|note| note.starts_with("expected values for `clippy` are:"))
}

/// Reads one run's `--message-format=json` stdout: each disallowed use and each
/// `cfg(clippy)` predicate into `uses`, each error into `errors`, the
/// artifacts it built for the judged packages (not their build scripts) into
/// `artifacts`, each marked when it is a non-test lib or bin unit, and each
/// judged package's build-script `OUT_DIR` into `out_dirs`. Lines that are
/// not cargo's JSON are not clippy's and are skipped.
fn read_run(
    stdout: &str,
    app: &App,
    uses: &mut Vec<Hole>,
    errors: &mut BTreeSet<String>,
    artifacts: &mut Vec<(PathBuf, bool)>,
    out_dirs: &mut Vec<(PathBuf, String)>,
) {
    let judged: BTreeSet<PathBuf> = app
        .packages
        .iter()
        .map(|p| p.dir.join("Cargo.toml"))
        .collect();
    for line in stdout.lines() {
        let Ok(j) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        match j["reason"].as_str() {
            Some("compiler-message") => {
                let m = &j["message"];
                let text = m["message"].as_str().unwrap_or_default();
                let spans = m["spans"].as_array().map(Vec::as_slice).unwrap_or_default();
                let primary = spans.iter().find(|s| s["is_primary"] == true);
                let code = m["code"]["code"].as_str().unwrap_or_default();
                match primary {
                    Some(span) if DISALLOWED.contains(&code) => {
                        let (file, line) = site(app, span);
                        // "use of a disallowed method `std::time::SystemTime::now`"
                        let path = text.split('`').nth(1).unwrap_or(text);
                        uses.push(fence_hole(&file, line, path.to_string()));
                    }
                    Some(span) if code == "unexpected_cfgs" && about_clippy(m) => {
                        let (file, line) = site(app, span);
                        uses.push(fence_hole(&file, line, "cfg(clippy)".into()));
                    }
                    _ if m["level"] == "error" && !text.starts_with("aborting due to") => {
                        errors.insert(match primary {
                            Some(span) => {
                                let (file, line) = site(app, span);
                                format!("{file}:{line}: {text}")
                            }
                            None => text.to_string(),
                        });
                    }
                    _ => {}
                }
            }
            Some("build-script-executed") => {
                let id = j["package_id"].as_str().unwrap_or_default();
                if let (Some(p), Some(dir)) = (
                    app.packages.iter().find(|p| p.id == id),
                    j["out_dir"].as_str(),
                ) {
                    out_dirs.push((real(Path::new(dir)), p.name.clone()));
                }
            }
            Some("compiler-artifact")
                if judged.contains(Path::new(j["manifest_path"].as_str().unwrap_or_default()))
                    && !j["target"]["kind"]
                        .as_array()
                        .is_some_and(|k| k.iter().any(|k| k == "custom-build")) =>
            {
                let kinds = j["target"]["kind"].as_array().cloned().unwrap_or_default();
                let unit = j["profile"]["test"] == false
                    && !kinds
                        .iter()
                        .any(|k| k == "test" || k == "bench" || k == "example");
                artifacts.extend(
                    j["filenames"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .map(|f| (PathBuf::from(f), unit)),
                );
            }
            _ => {}
        }
    }
}

/// The source files a rustc dep-info file lists: each `path:` line, with
/// make's `\ ` unescaped. The target lines carry `: ` and the env lines `#`.
fn dep_info_sources(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !l.starts_with('#') && !l.contains(": "))
        .filter_map(|l| l.strip_suffix(':'))
        .map(|p| p.replace("\\ ", " "))
        .collect()
}

/// The dep-info rustc wrote beside an artifact: `libname-hash.rmeta` has
/// `name-hash.d` next to it.
fn dep_info_of(artifact: &Path) -> Result<PathBuf, String> {
    let stem = artifact
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let dir = artifact.parent().unwrap_or(Path::new("."));
    [stem.strip_prefix("lib").unwrap_or(stem), stem]
        .into_iter()
        .map(|s| dir.join(format!("{s}.d")))
        .find(|d| d.is_file())
        .ok_or_else(|| {
            format!(
                "charpente verdict: clippy built {} but no dep-info lies beside it, so the fence cannot tell which files rustc compiled. Fix: `cargo clean` that target directory and rerun; if it recurs, run the verdict with a cargo that writes `<crate>-<hash>.d` next to each artifact (cargo 1.99 does).",
                artifact.display()
            )
        })
}

fn shell(arg: &str) -> String {
    if arg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_=:./,".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{arg}'")
    }
}

/// The target directory the verdict's own cargo commands build in:
/// `<scratch>/build/<key>`, the key the first 16 hex digits of the sha256 of
/// the workspace root's path. Nothing but a verdict of this checkout writes
/// there, so no build another tree left (a mutant's copy, or another checkout
/// of the app under a shared `CARGO_TARGET_DIR`, whose artifacts cargo names
/// the same) can look fresh to it, and the verdict never needs `cargo clean`,
/// which in a shared directory deletes other packages' same-named artifacts.
pub fn build_dir(app: &App, scratch: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let key = format!(
        "{:x}",
        Sha256::digest(app.root.as_os_str().as_encoded_bytes())
    );
    scratch.join("build").join(&key[..16])
}

fn sort_holes(holes: &mut Vec<Hole>) {
    holes.sort_by(|a, b| (&a.file, a.line, &a.name).cmp(&(&b.file, b.line, &b.name)));
    holes.dedup();
}

/// clippy over the judged packages, dev and release, each `--all-targets` with
/// default features: the builds the verdict judges. charpente's deny-list and
/// the lint levels come from outside (`CLIPPY_CONF_DIR`, `FORCED`), so neither
/// the app's clippy.toml, its `[lints]` tables, nor any attribute can hide a
/// use. It builds in the verdict's own target directory (`build_dir`).
/// `Err` means clippy could not run; code that does not compile is
/// `passed: false`.
pub fn forced_clippy(app: &App, scratch: &Path) -> Result<Forced, String> {
    let conf = scratch.join("clippy");
    #[allow(clippy::disallowed_methods)] // edge tooling writes the deny-list it forces
    std::fs::create_dir_all(&conf)
        .and_then(|()| std::fs::write(conf.join("clippy.toml"), DENY_LIST))
        .map_err(|e| {
            format!(
                "charpente verdict: cannot write charpente's deny-list to {}: {e}. Fix: make that directory writable.",
                conf.display()
            )
        })?;
    let mut commands = Vec::new();
    let mut passed = true;
    let mut uses = Vec::new();
    let mut errors = BTreeSet::new();
    let mut artifacts = Vec::new();
    let mut out_dirs = Vec::new();
    for profile in [None, Some("--release")] {
        // `--color never`: CARGO_TERM_COLOR=always would put escapes in cargo's
        // own lines. `--keep-going`: every target is judged however jobs race.
        let mut args = vec!["clippy"];
        args.extend(profile);
        args.extend([
            "--message-format=json",
            "--color",
            "never",
            "--keep-going",
            "--all-targets",
            "--locked",
            "--no-deps",
        ]);
        for p in &app.packages {
            args.extend(["-p", &p.name]);
        }
        args.push("--");
        args.extend(FORCED);
        let command = format!(
            "CLIPPY_CONF_DIR={} cargo {}",
            conf.display(),
            args.iter().map(|a| shell(a)).collect::<Vec<_>>().join(" ")
        );
        #[allow(clippy::disallowed_methods)] // edge tooling: clippy is a process spawn
        // From the root, as every cargo command the verdict runs (identity's toolchain too).
        let out = Command::new("cargo")
            .args(&args)
            .current_dir(&app.root)
            .env("CLIPPY_CONF_DIR", &conf)
            .env("CARGO_TARGET_DIR", build_dir(app, scratch))
            .output()
            .map_err(|e| {
                format!(
                    "charpente verdict: cannot run `{command}`: {e}. Fix: install the Rust toolchain."
                )
            })?;
        let stderr = String::from_utf8_lossy(&out.stderr);
        let dir = app.root.display();
        if !out.status.success() && !stderr.contains("error: could not compile") {
            if stderr.contains("--locked was passed") {
                return Err(format!(
                    "charpente verdict: Cargo.lock does not match the manifests in {dir} (`{command}` would have to rewrite it). Fix: run `cargo generate-lockfile` (or `cargo update -w`) and commit the result."
                ));
            }
            if stderr.contains("no such command: `clippy`") {
                return Err(format!(
                    "charpente verdict: clippy is not installed for the toolchain {dir} selects, so the fence cannot be checked. Fix: `rustup component add clippy`."
                ));
            }
            return Err(format!(
                "charpente verdict: `{command}` failed in {dir} before clippy judged any code: {}. Fix: repair what cargo names (the manifest, a cargo config, or the toolchain) and rerun.",
                stderr.trim()
            ));
        }
        passed &= out.status.success();
        read_run(
            &String::from_utf8_lossy(&out.stdout),
            app,
            &mut uses,
            &mut errors,
            &mut artifacts,
            &mut out_dirs,
        );
        commands.push(command);
    }
    // Not sources: the deny-list clippy read, and the workspace manifest clippy
    // tracks for its own metadata lints (it lists `Cargo.toml` from rustc's
    // working directory, the workspace root).
    let not_sources = [
        real(&conf.join("clippy.toml")),
        real(&app.root.join("Cargo.toml")),
    ];
    let mut compiled = BTreeSet::new();
    let mut units = BTreeSet::new();
    for (artifact, unit) in artifacts {
        let dep_info = dep_info_of(&artifact)?;
        #[allow(clippy::disallowed_methods)] // edge tooling reads what rustc compiled
        let text = std::fs::read_to_string(&dep_info).map_err(|e| {
            format!(
                "charpente verdict: cannot read {}: {e}. Fix: rerun; nothing else should write the target directory meanwhile.",
                dep_info.display()
            )
        })?;
        for source in dep_info_sources(&text) {
            let source = real(&app.root.join(source));
            if !not_sources.contains(&source) {
                if unit {
                    units.insert(source.clone());
                }
                compiled.insert(source);
            }
        }
    }
    sort_holes(&mut uses);
    Ok(Forced {
        clippy: Clippy {
            passed,
            command: commands.join(" && "),
            errors: errors.into_iter().take(20).collect(),
        },
        uses,
        compiled,
        units,
        out_dirs,
    })
}

/// Holes in a manifest's check-cfg lists (`<table>.rust.unexpected_cfgs.check-cfg`)
/// that name clippy: they make `cfg(clippy)` expected, which silences the
/// forced run's report of code only a build without clippy compiles.
fn check_cfg_holes(app: &App, manifest: &Path, table: &str) -> Result<Vec<Hole>, String> {
    #[allow(clippy::disallowed_methods)] // edge tooling reads the manifest it judges
    let Ok(text) = std::fs::read_to_string(manifest) else {
        return Ok(Vec::new());
    };
    let file = rel(app, manifest);
    let doc: toml::Table = text.parse().map_err(|e| {
        format!("charpente verdict: {file} is not valid TOML: {e}. Fix: repair it (cargo would refuse it too).")
    })?;
    let mut lints = Some(&doc);
    for key in table.split('.') {
        lints = lints.and_then(|t| t.get(key)?.as_table());
    }
    let names_clippy = lints
        .and_then(|l| {
            l.get("rust")?
                .get("unexpected_cfgs")?
                .get("check-cfg")?
                .as_array()
        })
        .is_some_and(|c| {
            c.iter()
                .any(|c| c.as_str().is_some_and(|c| c.contains("clippy")))
        });
    Ok(if names_clippy {
        vec![fence_hole(
            &file,
            0,
            format!("{table}.rust.unexpected_cfgs.check-cfg"),
        )]
    } else {
        Vec::new()
    })
}

/// The path a hole names for a config file: workspace-root-relative when it
/// lies under the root, so a re-checker in another checkout names it the same.
fn config_name(app: &App, path: &Path) -> String {
    path.strip_prefix(&app.root)
        .unwrap_or(path)
        .display()
        .to_string()
}

/// rustflags as cargo reads them: an array of flags, or one string it splits
/// at whitespace.
fn hides_from_clippy(flags: &toml::Value) -> bool {
    let flags: Vec<&str> = match flags {
        toml::Value::String(s) => s.split_whitespace().collect(),
        v => v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .collect(),
    };
    flags
        .iter()
        .any(|f| FENCE_FLAGS.iter().any(|l| f.starts_with(l)))
}

/// A TOML key as a config file would spell it, quoted when it is not bare.
fn key(k: &str) -> String {
    if k.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        k.to_string()
    } else {
        format!("'{k}'")
    }
}

fn config_holes(
    app: &App,
    path: &Path,
    seen: &mut BTreeSet<PathBuf>,
    holes: &mut Vec<Hole>,
) -> Result<(), String> {
    #[allow(clippy::disallowed_methods)] // edge tooling: which config files cargo would read
    let Ok(real) = std::fs::canonicalize(path) else {
        return Ok(());
    };
    if !real.is_file() || !seen.insert(real) {
        return Ok(());
    }
    let file = config_name(app, path);
    #[allow(clippy::disallowed_methods)] // edge tooling reads the config cargo reads
    let text = std::fs::read_to_string(path).map_err(|e| {
        format!(
            "charpente verdict: cannot read the cargo config {file}: {e}. Fix: make it readable, or remove it."
        )
    })?;
    let doc: toml::Table = text.parse().map_err(|e| {
        format!(
            "charpente verdict: the cargo config {file} is not valid TOML: {e}. Fix: repair it (cargo would refuse it too)."
        )
    })?;
    let table = |name: &str| doc.get(name).and_then(toml::Value::as_table);
    let mut names = Vec::new();
    // `[env]` reaches clippy-driver itself: CLIPPY_CONF_DIR swaps the deny-list,
    // CLIPPY_ARGS drops the forced levels, RUSTC_BOOTSTRAP unlocks `-Z` on stable.
    // It reaches every test binary too, and `force = true` beats the variable
    // the verdict sets: a CHARPENTE_ entry can pick the batch's seed, shrink it
    // to a quick pass, or collapse a `run_universes!` suite to one universe.
    if let Some(env) = table("env") {
        names.extend(
            env.keys()
                .filter(|k| {
                    k.starts_with("CLIPPY_")
                        || k.starts_with("CHARPENTE_")
                        || *k == "RUSTC_BOOTSTRAP"
                })
                .map(|k| format!("[env] {k}")),
        );
    }
    if let Some(build) = table("build") {
        for k in ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"] {
            if build.contains_key(k) {
                names.push(format!("build.{k}"));
            }
        }
        if build.get("rustflags").is_some_and(hides_from_clippy) {
            names.push("build.rustflags".into());
        }
    }
    if let Some(targets) = table("target") {
        for (t, body) in targets {
            if body.get("rustflags").is_some_and(hides_from_clippy) {
                names.push(format!("target.{}.rustflags", key(t)));
            }
            // A runner wraps the test binaries, so it could fake a sim pass.
            if body.get("runner").is_some() {
                names.push(format!("target.{}.runner", key(t)));
            }
        }
    }
    // An alias named clippy shadows cargo-clippy, so `cargo clippy` runs whatever it says.
    if table("alias").is_some_and(|a| a.contains_key("clippy")) {
        names.push("alias.clippy".into());
    }
    holes.extend(names.into_iter().map(|n| fence_hole(&file, 0, n)));
    // cargo reads an included file as if it were written here, relative to this file.
    let includes = match doc.get("include") {
        Some(toml::Value::String(s)) => vec![s.as_str()],
        Some(toml::Value::Array(a)) => a
            .iter()
            .filter_map(|i| i.as_str().or_else(|| i.get("path")?.as_str()))
            .collect(),
        _ => Vec::new(),
    };
    let here = path.parent().expect("a config file sits in a directory");
    for i in includes {
        config_holes(app, &here.join(i), seen, holes)?;
    }
    Ok(())
}

/// Every setting in a cargo config the forced run would read that could switch
/// the fence off: each `.cargo/config.toml` and `.cargo/config` from `app.dir`
/// up to the filesystem root, then `$CARGO_HOME`'s (default `~/.cargo`), and
/// every file those include.
pub fn cargo_config_holes(app: &App) -> Result<Vec<Hole>, String> {
    let mut files: Vec<PathBuf> = app
        .dir
        .ancestors()
        .flat_map(|d| [d.join(".cargo/config.toml"), d.join(".cargo/config")])
        .collect();
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    if let Some(home) = home {
        files.extend([home.join("config.toml"), home.join("config")]);
    }
    let mut seen = BTreeSet::new();
    let mut holes = Vec::new();
    for f in files {
        config_holes(app, &f, &mut seen, &mut holes)?;
    }
    Ok(holes)
}

/// The fence stage: the forced clippy runs' uses and `cfg(clippy)` predicates,
/// every file they compiled that no judged package ships (a build script's
/// output named under `$OUT_DIR`, once for both profiles), each build script,
/// each manifest check-cfg naming clippy, and the cargo configs the run reads;
/// sorted by file, line and name. The forced deny-list lands in
/// `<scratch>/clippy`, and the builds in `build_dir`.
pub fn check(app: &App, scratch: &Path) -> Result<(Vec<Hole>, Clippy, Sources), String> {
    let mut holes = Vec::new();
    let mut packaged = BTreeSet::new();
    for pkg in &app.packages {
        for f in package_files(pkg)? {
            packaged.insert(real(&pkg.dir.join(f)));
        }
        // A build script's `cargo::rustc-env=CLIPPY_CONF_DIR=…` reaches the
        // compiler for this package, and it can spell that line any way it likes.
        for script in &pkg.build_scripts {
            holes.push(fence_hole(&rel(app, script), 0, "build script".into()));
        }
        holes.extend(check_cfg_holes(app, &pkg.dir.join("Cargo.toml"), "lints")?);
    }
    holes.extend(check_cfg_holes(
        app,
        &app.root.join("Cargo.toml"),
        "workspace.lints",
    )?);
    holes.extend(cargo_config_holes(app)?);
    let forced = forced_clippy(app, scratch)?;
    holes.extend(forced.uses);
    for f in forced.compiled.difference(&packaged) {
        let hole = match forced.out_dirs.iter().find(|(d, _)| f.starts_with(d)) {
            Some((d, package)) => fence_hole(
                &format!("$OUT_DIR/{}", f.strip_prefix(d).unwrap_or(f).display()),
                0,
                out_dir_name(package),
            ),
            None => fence_hole(&rel(app, f), 0, UNPACKAGED.into()),
        };
        holes.push(hole);
    }
    sort_holes(&mut holes);
    let sources = Sources {
        packaged,
        units: forced.units,
    };
    Ok((holes, forced.clippy, sources))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::app::{App, Package, resolve};
    use crate::verdict::identity::tests::scratch_package;

    const CONFIG: &str = ".cargo/config.toml";

    fn app_at(root: &str) -> App {
        App {
            root: PathBuf::from(root),
            dir: PathBuf::from(root),
            target_dir: PathBuf::from(root).join("target"),
            packages: vec![Package {
                name: "app".into(),
                id: "path+file:///w#0.1.0".into(),
                dir: PathBuf::from(root),
                has_sim_harness: false,
                bins: Vec::new(),
                gated_bins: Vec::new(),
                build_scripts: Vec::new(),
            }],
            check_packages: Vec::new(),
            platform: Vec::new(),
        }
    }

    #[test]
    fn a_use_a_clippy_cfg_and_an_error_are_read_at_the_site_that_makes_them() {
        let use_in_a_foreign_macro = r##"{"reason":"compiler-message","message":{"message":"use of a disallowed method `std::time::SystemTime::now`","code":{"code":"clippy::disallowed_methods"},"level":"warning","spans":[{"file_name":"/registry/dep/src/lib.rs","line_start":40,"is_primary":true,"expansion":{"span":{"file_name":"src/lib.rs","line_start":7,"is_primary":false,"expansion":null}}}]}}"##;
        let type_use = r##"{"reason":"compiler-message","message":{"message":"use of a disallowed type `std::time::SystemTime`","code":{"code":"clippy::disallowed_types"},"level":"error","spans":[{"file_name":"/w/src/a.rs","line_start":3,"is_primary":true,"expansion":null}]}}"##;
        let raw_clippy_cfg = r##"{"reason":"compiler-message","message":{"message":"unexpected `cfg` condition value: (none)","code":{"code":"unexpected_cfgs"},"level":"warning","children":[{"message":"expected values for `clippy` are: `charpente-verdict`","children":[],"spans":[]}],"spans":[{"file_name":"src/lib.rs","line_start":1,"is_primary":true,"text":[{"text":"#[cfg(not(r#clippy))]","highlight_start":11,"highlight_end":19}],"expansion":null}]}}"##;
        // A proc macro's output carries its call site, so the source text is the invocation.
        let emitted_clippy_cfg = r##"{"reason":"compiler-message","message":{"message":"unexpected `cfg` condition value: (none)","code":{"code":"unexpected_cfgs"},"level":"warning","children":[{"message":"expected values for `clippy` are: `charpente-verdict`","children":[],"spans":[]}],"spans":[{"file_name":"src/lib.rs","line_start":4,"is_primary":true,"text":[{"text":"#[hide::hide]","highlight_start":1,"highlight_end":14}],"expansion":{"span":{"file_name":"src/lib.rs","line_start":4,"is_primary":false,"expansion":null}}}]}}"##;
        let other_cfg = r##"{"reason":"compiler-message","message":{"message":"unexpected `cfg` condition name: `clipy`","code":{"code":"unexpected_cfgs"},"level":"warning","children":[{"message":"there is a config with a similar name: `clippy`","children":[],"spans":[]}],"spans":[{"file_name":"src/lib.rs","line_start":2,"is_primary":true,"text":[{"text":"#[cfg(clipy)]","highlight_start":7,"highlight_end":12}],"expansion":null}]}}"##;
        let error = r##"{"reason":"compiler-message","message":{"message":"mismatched types","code":{"code":"E0308"},"level":"error","spans":[{"file_name":"src/lib.rs","line_start":9,"is_primary":true,"expansion":null}]}}"##;
        let aborting = r##"{"reason":"compiler-message","message":{"message":"aborting due to 1 previous error","code":null,"level":"error","spans":[]}}"##;
        let artifact = r##"{"reason":"compiler-artifact","manifest_path":"/w/Cargo.toml","target":{"kind":["lib"]},"profile":{"test":false},"filenames":["/t/debug/deps/libapp-1.rmeta"]}"##;
        let test_unit = r##"{"reason":"compiler-artifact","manifest_path":"/w/Cargo.toml","target":{"kind":["lib"]},"profile":{"test":true},"filenames":["/t/debug/deps/libapp-4.rmeta"]}"##;
        let build_script = r##"{"reason":"compiler-artifact","manifest_path":"/w/Cargo.toml","target":{"kind":["custom-build"]},"filenames":["/t/debug/build/app-2/build_script_build-2"]}"##;
        let dependency = r##"{"reason":"compiler-artifact","manifest_path":"/registry/dep/Cargo.toml","target":{"kind":["lib"]},"filenames":["/t/debug/deps/libdep-3.rmeta"]}"##;
        let out_dir = r##"{"reason":"build-script-executed","package_id":"path+file:///w#0.1.0","out_dir":"/t/debug/build/app/5/out"}"##;
        let dependency_out_dir = r##"{"reason":"build-script-executed","package_id":"registry+https://github.com/rust-lang/crates.io-index#dep@1.0.0","out_dir":"/t/debug/build/dep/6/out"}"##;
        let stdout = [
            use_in_a_foreign_macro,
            type_use,
            raw_clippy_cfg,
            emitted_clippy_cfg,
            other_cfg,
            error,
            aborting,
            artifact,
            test_unit,
            build_script,
            dependency,
            out_dir,
            dependency_out_dir,
            "not cargo's JSON",
        ]
        .join("\n");
        let (mut uses, mut errors, mut artifacts) = (Vec::new(), BTreeSet::new(), Vec::new());
        let mut out_dirs = Vec::new();
        read_run(
            &stdout,
            &app_at("/w"),
            &mut uses,
            &mut errors,
            &mut artifacts,
            &mut out_dirs,
        );
        // R59: only a judged package's OUT_DIR, with the package it belongs to.
        assert_eq!(
            out_dirs,
            [(PathBuf::from("/t/debug/build/app/5/out"), "app".to_string())]
        );
        let found: Vec<(&str, u32, &str)> = uses
            .iter()
            .map(|h| (h.file.as_str(), h.line, h.name.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("src/lib.rs", 7, "std::time::SystemTime::now"),
                ("src/a.rs", 3, "std::time::SystemTime"),
                ("src/lib.rs", 1, "cfg(clippy)"),
                ("src/lib.rs", 4, "cfg(clippy)"),
            ]
        );
        assert!(
            uses.iter()
                .all(|h| h.kind == HoleKind::Fence && h.argued.is_none())
        );
        assert_eq!(
            errors.into_iter().collect::<Vec<_>>(),
            ["src/lib.rs:9: mismatched types"]
        );
        assert_eq!(
            artifacts,
            [
                (PathBuf::from("/t/debug/deps/libapp-1.rmeta"), true),
                (PathBuf::from("/t/debug/deps/libapp-4.rmeta"), false),
            ]
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding writes a scratch artifact
    fn dep_info_is_found_beside_its_artifact_or_refused_with_the_fix() {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-depinfo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("libapp-1.rmeta"), "").unwrap();
        std::fs::write(dir.join("app-1.d"), "").unwrap();
        assert_eq!(
            dep_info_of(&dir.join("libapp-1.rmeta")).unwrap(),
            dir.join("app-1.d")
        );
        let err = dep_info_of(&dir.join("libgone-2.rmeta")).unwrap_err();
        for want in [
            "libgone-2.rmeta",
            "no dep-info lies beside it",
            "Fix: `cargo clean`",
        ] {
            assert!(err.contains(want), "{err}");
        }
    }

    #[test]
    fn dep_info_names_every_source_rustc_read() {
        let text = "/t/deps/app-1.d: src/lib.rs src/my\\ file.rs src/x.inc Cargo.toml

/t/deps/libapp-1.rmeta: src/lib.rs src/my\\ file.rs src/x.inc Cargo.toml

src/lib.rs:
src/my\\ file.rs:
src/x.inc:
Cargo.toml:

# env-dep:CLIPPY_ARGS=--no-deps
# env-dep:CLIPPY_CONF_DIR
";
        assert_eq!(
            dep_info_sources(text),
            ["src/lib.rs", "src/my file.rs", "src/x.inc", "Cargo.toml"]
        );
    }

    // Test scaffolding writes a scratch cargo config (DESIGN.md §1 edge tooling).
    #[allow(clippy::disallowed_methods)]
    fn scratch_config(test: &str, config: &str) -> App {
        let dir = std::env::temp_dir().join(format!(
            "charpente-verdict-config-{test}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(dir.join(".cargo/config.toml"), config).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        App {
            root: dir.clone(),
            target_dir: dir.join("target"),
            dir,
            packages: Vec::new(),
            check_packages: Vec::new(),
            platform: Vec::new(),
        }
    }

    /// The names of the holes in one of the scratch app's own config files,
    /// sorted: configs above it on this machine are none of this test's business.
    fn own_holes(app: &App, file: &str) -> Vec<String> {
        let mut names: Vec<String> = cargo_config_holes(app)
            .unwrap()
            .into_iter()
            .filter(|h| h.file == file)
            .inspect(|h| {
                assert_eq!(h.kind, HoleKind::Fence);
                assert_eq!(h.line, 0);
            })
            .map(|h| h.name)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_cargo_config_that_switches_the_fence_off_is_named() {
        let app = scratch_config(
            "named",
            "[build]
rustflags = [\"-A\", \"clippy::disallowed_methods\"]
rustc-wrapper = \"w\"

[env]
CLIPPY_CONF_DIR = { value = \"x\", force = true }
CHARPENTE_SIM_MASTER_SEED = { value = \"0x1\", force = true }
CHARPENTE_SIM_FIRST_RUNS = \"1\"
CHARPENTE_SEED = \"0x2\"

[target.'cfg(all())']
runner = \"r\"
",
        );
        // `-A` is no hole: the forced run's `--force-warn` outranks it. R54: a
        // CHARPENTE_ entry reaches the sim batch, past the seed the verdict sets.
        assert_eq!(
            own_holes(&app, CONFIG),
            [
                "[env] CHARPENTE_SEED",
                "[env] CHARPENTE_SIM_FIRST_RUNS",
                "[env] CHARPENTE_SIM_MASTER_SEED",
                "[env] CLIPPY_CONF_DIR",
                "build.rustc-wrapper",
                "target.'cfg(all())'.runner",
            ]
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding writes the included config
    fn every_other_config_form_around_the_fence_is_named_and_includes_are_followed() {
        let app = scratch_config(
            "forms",
            "include = [\"more.toml\", { path = \"absent.toml\", optional = true }]

[build]
rustflags = \"--cap-lints allow\"

[env]
CLIPPY_ARGS = { value = \"\", force = true }
RUSTC_BOOTSTRAP = \"1\"

[alias]
clippy = \"check\"

[target.aarch64-apple-darwin]
rustflags = [\"-Zcrate-attr=allow(clippy::all)\"]

[target.'cfg(unix)']
rustflags = [\"--check-cfg\", \"cfg(clippy)\"]
",
        );
        // An include cycle ends: config.toml is not read twice.
        std::fs::write(
            app.dir.join(".cargo/more.toml"),
            "include = [\"config.toml\"]\n\n[build]\nrustc = \"fake-rustc\"\n",
        )
        .unwrap();
        assert_eq!(
            own_holes(&app, CONFIG),
            [
                "[env] CLIPPY_ARGS",
                "[env] RUSTC_BOOTSTRAP",
                "alias.clippy",
                "build.rustflags",
                "target.'cfg(unix)'.rustflags",
                "target.aarch64-apple-darwin.rustflags",
            ]
        );
        assert_eq!(own_holes(&app, ".cargo/more.toml"), ["build.rustc"]);
    }

    #[test]
    fn a_config_that_leaves_the_fence_alone_names_nothing() {
        let app = scratch_config(
            "benign",
            "[build]
rustflags = [\"-D\", \"warnings\", \"-A\", \"dead_code\", \"-Wmissing_docs\", \"--force-warn\", \"unused\", \"--cfg\", \"tokio_unstable\", \"-C\", \"target-cpu=native\"]
jobs = 4

[env]
RUST_LOG = \"info\"

[target.x86_64-unknown-linux-gnu]
linker = \"clang\"

[alias]
t = \"test\"
",
        );
        assert_eq!(own_holes(&app, CONFIG), Vec::<String>::new());
    }

    #[test]
    fn a_config_that_does_not_parse_is_refused_with_the_file_and_the_fix() {
        let app = scratch_config("unparsable", "[build\n");
        let err = cargo_config_holes(&app).unwrap_err();
        for want in [".cargo/config.toml", "is not valid TOML", "Fix:"] {
            assert!(err.contains(want), "{err}");
        }
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding edits the scratch manifest
    fn a_cargo_failure_is_an_error_and_never_a_red_run() {
        let dir = scratch_package("clippy-cargo-failure");
        let scratch = dir.join("target/charpente");
        let resolved = resolve(&dir).unwrap();
        let mut app = resolve(&dir).unwrap();
        app.packages = vec![Package {
            name: "no-such-package".into(),
            ..app.packages[0].clone()
        }];
        let err = forced_clippy(&app, &scratch).unwrap_err();
        for want in [
            "CLIPPY_CONF_DIR=",
            "cargo clippy",
            "-p no-such-package",
            "before clippy judged any code",
            "no-such-package",
            "Fix:",
        ] {
            assert!(err.contains(want), "{err}");
        }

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
        // Resolved before the manifest changed: `resolve` refuses a stale lock itself.
        let err = forced_clippy(&resolved, &scratch).unwrap_err();
        for want in [
            "Cargo.lock does not match the manifests",
            "cargo generate-lockfile",
            "commit",
        ] {
            assert!(err.contains(want), "{err}");
        }
        assert_eq!(
            std::fs::read_to_string(scratch.join("clippy/clippy.toml")).unwrap(),
            DENY_LIST
        );
    }
}
