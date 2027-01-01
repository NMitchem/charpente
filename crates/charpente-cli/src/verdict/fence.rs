//! The fence: clippy run with charpente's deny-list and lint levels forced
//! from outside the app, in both profiles the verdict builds, listing every
//! disallowed use and every use of `unsafe` it sees at the line that makes it,
//! every compiled file the package does not ship, every build script and
//! proc-macro crate, and every cargo config key the verdict does not allow.

use super::app::App;
use super::holes::{Hole, HoleKind};
use super::identity::package_files;
use crate::builds;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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

/// The name of a hole for a workspace crate of proc macros.
pub const PROC_MACRO: &str =
    "proc-macro crate, whose code runs inside the compiler while the app builds";

/// What the name of a hole for a use of `unsafe` starts with; rustc's own words
/// for the use follow.
const UNSAFE: &str = "unsafe code: ";

/// The lints whose every report is a use of something the deny-list names.
const DISALLOWED: &[&str] = &["clippy::disallowed_methods", "clippy::disallowed_types"];

/// What closes the fence hole named `name`, when there is more to say than the
/// name does: the deny-list's own reason for a path it lists, since an app's
/// own copy of the list may be older and say nothing.
pub fn fix(name: &str) -> Option<String> {
    if name.starts_with(UNSAFE) {
        return Some("unsafe code reaches the machine with no name the deny-list could hold, so write it in safe Rust".into());
    }
    if name == PROC_MACRO {
        return Some("a proc macro can change what any crate of the build is compiled from, so use macro_rules!, or a published macro crate that Cargo.lock pins".into());
    }
    let list: toml::Table = DENY_LIST.parse().expect("the template is valid TOML");
    ["disallowed-methods", "disallowed-types"]
        .iter()
        .filter_map(|lint| list.get(*lint)?.as_array())
        .flatten()
        .find(|entry| entry.get("path").and_then(toml::Value::as_str) == Some(name))
        .and_then(|entry| Some(entry.get("reason")?.as_str()?.to_string()))
}

/// What the forced run hands clippy-driver. `--force-warn` reports every
/// disallowed use, and every use of `unsafe`, whatever an attribute, a
/// `[lints]` table or a rustflag says, and `-D warnings` cannot raise it, so the
/// run's exit says only whether the code compiles. clippy-driver always sets `cfg(clippy)`, so code under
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
    "unsafe_code",
    "--force-warn",
    "unexpected_cfgs",
    "--check-cfg",
    "cfg(clippy,values(\"charpente-verdict\"))",
];

/// The top-level tables of a cargo config a verdict accepts unlisted: how
/// cargo reaches the network and registries, prints, and scaffolds, none of
/// which changes what is built or run.
const ALLOWED_CONFIG: &[&str] = &["net", "http", "registries", "registry", "term", "cargo-new"];

/// A cargo config outside the app's git work tree that sets a key the verdict
/// does not allow: its path and those keys' names, never their values, which a
/// machine's `[env]` can hold secrets in.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Machine {
    pub file: String,
    pub keys: Vec<String>,
}

/// Every cargo config the build reads, judged by `ALLOWED_CONFIG`.
#[derive(Debug, Default)]
pub struct Configs {
    /// Each key outside it in a file inside the app's git work tree.
    pub holes: Vec<Hole>,
    /// Each file outside the work tree that sets such a key, sorted.
    pub machine: Vec<Machine>,
    /// Every config file inside the work tree, canonical, for the identity.
    pub files: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clippy {
    pub passed: bool,
    pub command: String,
    /// The first 20 errors as `file:line: message`, sorted and deduplicated so
    /// the order parallel jobs finish in cannot change the record.
    pub errors: Vec<String>,
}

/// What the forced runs saw: clippy's result, each disallowed use, each use of
/// `unsafe` and each `cfg(clippy)` predicate as a hole, and every source file
/// rustc read for the judged packages, canonical.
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

/// Each `macro_rules!` in `tokens`, at any depth, whose body writes `unsafe`:
/// its name and the line of the first. rustc reports no `unsafe` that a macro
/// of another crate writes, and the crate that defines the macro holds none
/// outside the template.
fn unsafe_templates(tokens: proc_macro2::TokenStream, out: &mut Vec<(String, u32)>) {
    use proc_macro2::TokenTree::{self, Group, Ident, Punct};
    fn first(tokens: proc_macro2::TokenStream) -> Option<usize> {
        tokens.into_iter().find_map(|t| match t {
            Ident(i) => (i == "unsafe").then(|| i.span().start().line),
            Group(g) => first(g.stream()),
            _ => None,
        })
    }
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    for (n, t) in tokens.iter().enumerate() {
        let Group(g) = t else { continue };
        match &tokens[..n] {
            [.., Ident(m), Punct(_), Ident(name)] if m == "macro_rules" => {
                if let Some(line) = first(g.stream()) {
                    out.push((name.to_string(), line as u32));
                }
            }
            _ => unsafe_templates(g.stream(), out),
        }
    }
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
                return (super::relative(&app.root, file), line);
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

/// The function `sim_tests!` runs a batch with, which writes the batch's report
/// under the package name it is given and ends the process.
const HARNESS_MAIN: &str = "charpente_sim::harness::main";

/// Whether a use of `HARNESS_MAIN` is the one `sim_tests!` writes in a test
/// target. The macro is charpente-sim's when no crate of the app holds the call
/// it expanded to; one the app defines under that name is not.
fn runs_the_batch(app: &App, target: &Value, span: &Value) -> bool {
    let file = app
        .root
        .join(span["file_name"].as_str().unwrap_or_default());
    let mut own = app.packages.iter().chain(&app.check_packages);
    let of_a_test = |kinds: &Vec<Value>| kinds.iter().any(|k| k == "test");
    target["kind"].as_array().is_some_and(of_a_test)
        && !own.any(|p| file.starts_with(&p.dir))
        && span["expansion"]["macro_decl_name"]
            .as_str()
            .is_some_and(|name| name.ends_with("sim_tests!"))
}

/// Reads one run's `--message-format=json` stdout: each disallowed use, each use
/// of `unsafe` and each `cfg(clippy)` predicate into `uses`, each error into
/// `errors`, the artifacts it built for the judged packages (not their build scripts) into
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
                        if path != HARNESS_MAIN || !runs_the_batch(app, &j["target"], span) {
                            uses.push(fence_hole(&file, line, path.to_string()));
                        }
                    }
                    Some(span) if code == "unsafe_code" => {
                        let (file, line) = site(app, span);
                        // "usage of an `unsafe` block": rustc's words say which use it is.
                        uses.push(fence_hole(&file, line, format!("{UNSAFE}{text}")));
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
#[allow(clippy::disallowed_methods)] // edge tooling looks beside what rustc built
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

fn sort_holes(holes: &mut Vec<Hole>) {
    holes.sort_by(|a, b| (&a.file, a.line, &a.name).cmp(&(&b.file, b.line, &b.name)));
    holes.dedup();
}

/// clippy over the judged packages and the workspace crates their tests build
/// with, dev and release, each `--all-targets` with default features: the builds
/// the verdict judges. charpente's deny-list and the lint levels come from outside (`CLIPPY_CONF_DIR`, `FORCED`), so neither
/// the app's clippy.toml, its `[lints]` tables, nor any attribute can hide a
/// use. It builds in the verdict's own target directory (`builds::own_dir`).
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
        for p in app.packages.iter().chain(&app.check_packages) {
            args.extend(["-p", &p.name]);
        }
        args.push("--");
        args.extend(FORCED);
        let command = format!(
            "CLIPPY_CONF_DIR={} cargo {}",
            conf.display(),
            args.iter().map(|a| shell(a)).collect::<Vec<_>>().join(" ")
        );
        // From the root, as every cargo command the verdict runs (identity's toolchain too).
        let mut cargo = super::spawn("cargo");
        builds::build_in(&mut cargo, &builds::own_dir(&app.root, scratch));
        let out = cargo
            .args(&args)
            .current_dir(&app.root)
            .env("CLIPPY_CONF_DIR", &conf)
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
                "charpente verdict: `{command}` failed in {dir} before clippy judged any code: {}. Fix: repair what cargo names (the manifest, a cargo config, or the toolchain) and rerun.{}",
                stderr.trim(),
                super::build_note(&super::dropped())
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
    let file = super::relative(&app.root, manifest);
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

/// Each dotted path from `prefix` to a value that is not a table.
fn leaves(prefix: String, value: &toml::Value, out: &mut Vec<String>) {
    match value.as_table() {
        Some(t) => {
            for (k, v) in t {
                leaves(format!("{prefix}.{}", key(k)), v, out);
            }
        }
        None => out.push(prefix),
    }
}

/// One config file and every file it includes: a key outside `ALLOWED_CONFIG`
/// is a fence hole when the file lies in `top`, the app's git work tree, and
/// is recorded as `machine` state when it does not. `path` is the one cargo
/// reads: a committed symlink out of the tree is the app's, named and hashed
/// at the link, and an include is relative to the link, as cargo reads it.
fn read_config(
    app: &App,
    top: &Path,
    path: &Path,
    seen: &mut BTreeSet<PathBuf>,
    out: &mut Configs,
) -> Result<(), String> {
    let real = real(path);
    #[allow(clippy::disallowed_methods)] // edge tooling looks for the config cargo reads
    let found = real.is_file();
    if !found || !seen.insert(real.clone()) {
        return Ok(());
    }
    #[allow(clippy::disallowed_methods)] // edge tooling reads the config cargo reads
    let text = std::fs::read_to_string(&real).map_err(|e| {
        format!(
            "charpente verdict: cannot read the cargo config {}: {e}. Fix: make it readable, or remove it.",
            real.display()
        )
    })?;
    let doc: toml::Table = text.parse().map_err(|e| {
        format!(
            "charpente verdict: the cargo config {} is not valid TOML: {e}. Fix: repair it (cargo would refuse it too).",
            real.display()
        )
    })?;
    let mut keys = Vec::new();
    for (k, v) in doc
        .iter()
        .filter(|(k, _)| !ALLOWED_CONFIG.contains(&k.as_str()))
    {
        leaves(key(k), v, &mut keys);
    }
    let at = if real.starts_with(top) { &real } else { path };
    if at.starts_with(top) {
        let file = super::relative(&app.root, at);
        out.holes
            .extend(keys.into_iter().map(|k| fence_hole(&file, 0, k)));
        out.files.push(at.to_path_buf());
    } else if !keys.is_empty() {
        out.machine.push(Machine {
            file: real.display().to_string(),
            keys,
        });
    }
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
        read_config(app, top, &here.join(i), seen, out)?;
    }
    Ok(())
}

/// Every cargo config the build reads, judged by allowlist: each
/// `.cargo/config.toml` and `.cargo/config` from `app.dir` up to the
/// filesystem root, then `home`'s (`$CARGO_HOME`), and every file those
/// include. `top` is the app's git work tree, the boundary between the app's
/// configs and the machine's.
pub fn read_configs(app: &App, top: &Path, home: Option<PathBuf>) -> Result<Configs, String> {
    let mut files: Vec<PathBuf> = app
        .dir
        .ancestors()
        .flat_map(|d| [d.join(".cargo/config.toml"), d.join(".cargo/config")])
        .collect();
    if let Some(home) = home {
        files.extend([home.join("config.toml"), home.join("config")]);
    }
    let mut seen = BTreeSet::new();
    let mut out = Configs::default();
    for f in files {
        read_config(app, top, &f, &mut seen, &mut out)?;
    }
    out.machine.sort_by(|a, b| a.file.cmp(&b.file));
    Ok(out)
}

/// `read_configs` for this machine: the work tree git names for `app.dir`,
/// and `$CARGO_HOME` (default `~/.cargo`).
pub fn configs(app: &App) -> Result<Configs, String> {
    let top = super::identity::work_tree(&app.dir)?;
    #[allow(clippy::disallowed_methods)] // edge tooling finds the config cargo reads
    let home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cargo")));
    read_configs(app, &top, home)
}

/// The fence stage: the forced clippy runs' uses and `cfg(clippy)` predicates,
/// every file they compiled that no judged package ships (a build script's
/// output named under `$OUT_DIR`, once for both profiles), each build script
/// and proc-macro crate of the app and of its tests, each `macro_rules!` of
/// theirs whose template writes `unsafe`, each manifest check-cfg naming clippy,
/// and each key the app's own cargo configs set that the verdict does not allow;
/// sorted by file, line and name. The forced deny-list lands in
/// `<scratch>/clippy`, and the builds in `builds::own_dir`.
pub fn check(app: &App, scratch: &Path) -> Result<(Vec<Hole>, Clippy, Sources), String> {
    let mut holes = Vec::new();
    let mut packaged = BTreeSet::new();
    for pkg in &app.packages {
        for f in package_files(pkg, false)? {
            packaged.insert(real(&pkg.dir.join(f)));
        }
    }
    for pkg in app.packages.iter().chain(&app.check_packages) {
        // A build script's `cargo::rustc-env=CLIPPY_CONF_DIR=…` reaches the
        // compiler for this package, and it can spell that line any way it
        // likes. A proc macro runs as the compiler, and either can write a file
        // that another crate is compiled from.
        let scripts = pkg.build_scripts.iter().map(|s| (s, "build script"));
        let macros = pkg.proc_macros.iter().map(|m| (m, PROC_MACRO));
        for (src, name) in scripts.chain(macros) {
            holes.push(fence_hole(&super::relative(&app.root, src), 0, name.into()));
        }
        holes.extend(check_cfg_holes(app, &pkg.dir.join("Cargo.toml"), "lints")?);
    }
    holes.extend(check_cfg_holes(
        app,
        &app.root.join("Cargo.toml"),
        "workspace.lints",
    )?);
    holes.extend(configs(app)?.holes);
    let forced = forced_clippy(app, scratch)?;
    holes.extend(forced.uses);
    // What a judged package compiled, but for a build script's output, which is
    // a hole whole; and the Rust files of a crate only the tests build with.
    let in_out_dir = |f: &Path| forced.out_dirs.iter().any(|(d, _)| f.starts_with(d));
    let mut written: BTreeSet<PathBuf> = forced.compiled.iter().cloned().collect();
    written.retain(|f| !in_out_dir(f));
    for pkg in &app.check_packages {
        let files = package_files(pkg, false)?.into_iter();
        let rust = files.filter(|f| f.extension().is_some_and(|e| e == "rs"));
        written.extend(rust.map(|f| real(&pkg.dir.join(f))));
    }
    for f in &written {
        // Data that code includes holds no macro, whether or not it reads as text.
        #[allow(clippy::disallowed_methods)] // edge tooling reads the source it judges
        let text = std::fs::read_to_string(f).unwrap_or_default();
        let mut found = Vec::new();
        unsafe_templates(text.parse().unwrap_or_default(), &mut found);
        holes.extend(found.into_iter().map(|(name, line)| {
            let name = format!("{UNSAFE}written by the template of macro_rules! {name}");
            fence_hole(&super::relative(&app.root, f), line, name)
        }));
    }
    for f in forced.compiled.difference(&packaged) {
        let hole = match forced.out_dirs.iter().find(|(d, _)| f.starts_with(d)) {
            Some((d, package)) => fence_hole(
                &format!("$OUT_DIR/{}", f.strip_prefix(d).unwrap_or(f).display()),
                0,
                out_dir_name(package),
            ),
            None => fence_hole(&super::relative(&app.root, f), 0, UNPACKAGED.into()),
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
    use crate::scratch::Scratch;
    use crate::verdict::app::{App, Package, resolve};
    use crate::verdict::identity::tests::scratch_package;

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
                proc_macros: Vec::new(),
            }],
            check_packages: Vec::new(),
            platform: Vec::new(),
            foreign: Vec::new(),
            published: Vec::new(),
            from_git: false,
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
        let dir = Scratch::new("verdict-depinfo");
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

    // Test scaffolding writes a scratch tree of cargo configs (DESIGN.md §1 edge tooling).
    #[allow(clippy::disallowed_methods)]
    fn scratch_configs(test: &str, files: &[(&str, &str)]) -> Scratch {
        let dir = Scratch::new(&format!("verdict-config-{test}"));
        for (file, text) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        std::fs::create_dir_all(dir.join("repo/ws/app")).unwrap();
        let canonical = std::fs::canonicalize(&dir).unwrap();
        dir.at(canonical)
    }

    /// The app at `<dir>/repo/ws/app` in the workspace `<dir>/repo/ws`, whose
    /// git work tree is `<dir>/repo` and whose `$CARGO_HOME` is `<dir>/home`.
    fn configs_of(dir: &Path) -> Configs {
        let mut app = app_at(dir.join("repo/ws").to_str().unwrap());
        app.dir = dir.join("repo/ws/app");
        read_configs(&app, &dir.join("repo"), Some(dir.join("home"))).unwrap()
    }

    fn names(c: &Configs, file: &str) -> Vec<String> {
        c.holes
            .iter()
            .filter(|h| h.file == file)
            .inspect(|h| assert_eq!((&h.kind, h.line), (&HoleKind::Fence, 0)))
            .map(|h| h.name.clone())
            .collect()
    }

    const EVERY_FORM: &str =
        "include = [\"more.toml\", { path = \"absent.toml\", optional = true }]

[build]
target-dir = \"/shared\"

[source.crates-io]
replace-with = \"vendored\"

[patch.crates-io]
itoa = { path = \"../itoa\" }

[target.x86_64-unknown-linux-gnu]
linker = \"clang\"

[target.'cfg(unix)']
runner = \"r\"

[alias]
xtask = \"run --package xtask --\"

[env]
FOO = \"secret-value\"
BAR = { value = \"x\", force = true }

[net]
git-fetch-with-cli = true
";

    /// B: every key outside `[net]`, `[http]`, `[registries]`, `[registry]`,
    /// `[term]` and `[cargo-new]` in a config inside the app's work tree is a
    /// fence hole at that file, named by its dotted path, a target quoted as a
    /// config spells it; an included file's keys are its own holes, and an
    /// include cycle ends.
    #[test]
    fn every_key_outside_the_allowed_tables_in_the_apps_configs_is_a_hole() {
        let dir = scratch_configs(
            "app",
            &[
                ("repo/ws/app/.cargo/config.toml", EVERY_FORM),
                (
                    "repo/ws/app/.cargo/more.toml",
                    "include = [\"config.toml\"]\n\n[build]\nrustc = \"fake-rustc\"\n",
                ),
            ],
        );
        let c = configs_of(&dir);
        assert_eq!(
            names(&c, "app/.cargo/config.toml"),
            [
                "alias.xtask",
                "build.target-dir",
                "env.BAR.force",
                "env.BAR.value",
                "env.FOO",
                "include",
                "patch.crates-io.itoa.path",
                "source.crates-io.replace-with",
                "target.'cfg(unix)'.runner",
                "target.x86_64-unknown-linux-gnu.linker",
            ]
        );
        assert_eq!(
            names(&c, "app/.cargo/more.toml"),
            ["build.rustc", "include"]
        );
        assert_eq!(c.files.len(), 2);
        assert!(c.machine.is_empty());
    }

    /// B, with R72's boundary: a config between the workspace root and the
    /// git work tree's top is the app's, named from the root; the allowed
    /// tables name nothing.
    #[test]
    fn a_config_above_the_workspace_inside_the_work_tree_is_the_apps() {
        let dir = scratch_configs(
            "between",
            &[
                ("repo/.cargo/config.toml", "[alias]\nxtask = \"run\"\n"),
                (
                    "repo/ws/.cargo/config",
                    "[net]\ngit-fetch-with-cli = true\n\n[http]\ntimeout = 30\n\n[registries.mine]\nindex = \"sparse+https://r.example/\"\n\n[registry]\ndefault = \"mine\"\n\n[term]\ncolor = \"never\"\n\n[cargo-new]\nvcs = \"none\"\n",
                ),
            ],
        );
        let c = configs_of(&dir);
        assert_eq!(names(&c, "../.cargo/config.toml"), ["alias.xtask"]);
        assert_eq!(c.holes.len(), 1, "{:?}", c.holes);
        assert_eq!(c.files.len(), 2, "both are the app's, hashed");
    }

    /// R72: a config outside the work tree, `$CARGO_HOME`'s here, is the
    /// machine's: its keys are recorded by name, never its values, and are no
    /// hole.
    #[test]
    fn a_config_outside_the_work_tree_is_machine_state_named_by_its_keys() {
        let dir = scratch_configs("machine", &[("home/config.toml", EVERY_FORM)]);
        let c = configs_of(&dir);
        assert!(c.holes.is_empty() && c.files.is_empty(), "{:?}", c.holes);
        assert_eq!(c.machine.len(), 1);
        assert_eq!(
            c.machine[0].file,
            dir.join("home/config.toml").display().to_string()
        );
        assert!(c.machine[0].keys.contains(&"env.FOO".to_string()));
        assert!(c.machine[0].keys.contains(&"build.target-dir".to_string()));
        let json = serde_json::to_string(&c.machine).unwrap();
        assert!(
            !json.contains("secret-value") && !json.contains("/shared"),
            "{json}"
        );
    }

    /// D1: the path cargo reads decides whose a config is, so a committed
    /// `.cargo/config.toml` that links out of the work tree is the app's: its
    /// keys are holes at the link, its content is hashed through it, and its
    /// include is read beside the link, as cargo reads it.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding links a config out of the tree
    fn a_config_linked_out_of_the_work_tree_is_the_apps_at_the_link() {
        let cfg = "include = [\"more.toml\"]\n\n[build]\nrustflags = [\"--cfg\", \"probe_flag\"]\n";
        let dir = scratch_configs(
            "linked",
            &[
                ("outside/cfg.toml", cfg),
                ("outside/more.toml", "[alias]\nwrong = \"x\"\n"),
                (
                    "repo/ws/app/.cargo/more.toml",
                    "[alias]\nhi = \"version\"\n",
                ),
            ],
        );
        let link = dir.join("repo/ws/app/.cargo/config.toml");
        std::os::unix::fs::symlink(dir.join("outside/cfg.toml"), &link).unwrap();
        let c = configs_of(&dir);
        assert_eq!(
            names(&c, "app/.cargo/config.toml"),
            ["build.rustflags", "include"]
        );
        assert_eq!(names(&c, "app/.cargo/more.toml"), ["alias.hi"]);
        assert_eq!(c.holes.len(), 3, "{:?}", c.holes);
        assert!(c.machine.is_empty(), "{:?}", c.machine);
        assert_eq!(
            c.files,
            [link.clone(), dir.join("repo/ws/app/.cargo/more.toml")]
        );
        assert_eq!(
            std::fs::read_to_string(&link).unwrap(),
            cfg,
            "hashed through the link"
        );
    }

    #[test]
    fn a_config_that_does_not_parse_is_refused_with_the_file_and_the_fix() {
        let dir = scratch_configs(
            "unparsable",
            &[("repo/ws/app/.cargo/config.toml", "[build\n")],
        );
        let mut app = app_at(dir.join("repo/ws").to_str().unwrap());
        app.dir = dir.join("repo/ws/app");
        let err = read_configs(&app, &dir.join("repo"), None).unwrap_err();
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
