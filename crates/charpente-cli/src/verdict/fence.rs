//! The fence: every attribute and cargo setting that could switch charpente's
//! deny-list off, and clippy run with that deny-list forced from outside the app.

use super::app::App;
use super::holes::{Hole, HoleKind};
use super::identity::package_files;
use proc_macro2::{Delimiter, Ident, TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;

/// The lints an `allow` or `expect` switches the fence off with: the two
/// deny-list lints and every group holding them.
pub const FENCE_LINTS: &[&str] = &[
    "clippy::disallowed_methods",
    "clippy::disallowed_types",
    "clippy::style",
    "clippy::all",
    "warnings",
];

/// charpente's own deny-list for apps, which the forced run reads instead of
/// the app's clippy.toml.
pub const DENY_LIST: &str = include_str!("../../templates/clippy.toml");

/// rustflags entries that lower a lint level, cap every level, or reach an
/// unstable option (`-Zcrate-attr=allow(…)` injects an attribute no source holds).
const FENCE_FLAGS: &[&str] = &[
    "-A",
    "--allow",
    "-W",
    "--warn",
    "--force-warn",
    "--cap-lints",
    "-Z",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Clippy {
    pub passed: bool,
    pub command: String,
    /// The first 20 `error` lines clippy printed, sorted and deduplicated so the
    /// order parallel jobs finish in cannot change the record.
    pub errors: Vec<String>,
}

/// An identifier as rustc reads it: `r#allow` is `allow`.
fn bare(i: &Ident) -> String {
    let s = i.to_string();
    s.strip_prefix("r#").map(str::to_string).unwrap_or(s)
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

/// The group's tokens as text with the whitespace removed, split at its own
/// commas: one entry per lint (or `reason = "…"`) an attribute names.
fn entries(group: TokenStream) -> Vec<String> {
    fn flat(tokens: TokenStream, out: &mut String) {
        for tt in tokens {
            match tt {
                TokenTree::Group(g) => {
                    let (open, close) = match g.delimiter() {
                        Delimiter::Parenthesis => ("(", ")"),
                        Delimiter::Bracket => ("[", "]"),
                        Delimiter::Brace => ("{", "}"),
                        Delimiter::None => ("", ""),
                    };
                    out.push_str(open);
                    flat(g.stream(), out);
                    out.push_str(close);
                }
                TokenTree::Ident(i) => out.push_str(&bare(&i)),
                TokenTree::Punct(p) => out.push(p.as_char()),
                TokenTree::Literal(l) => out.push_str(&l.to_string()),
            }
        }
    }
    let mut entries = vec![String::new()];
    for tt in group {
        match tt {
            TokenTree::Punct(p) if p.as_char() == ',' => entries.push(String::new()),
            tt => flat(tt.into(), entries.last_mut().expect("never empty")),
        }
    }
    entries
}

/// Whether a cfg predicate names `clippy` itself (not a `clippy::` path): code
/// under `cfg(not(clippy))` is compiled into the app and never linted.
fn names_clippy(tokens: TokenStream) -> bool {
    let mut tokens = tokens.into_iter().peekable();
    while let Some(tt) = tokens.next() {
        match tt {
            TokenTree::Ident(i) if bare(&i) == "clippy" => {
                if !matches!(tokens.peek(), Some(TokenTree::Punct(p)) if p.as_char() == ':') {
                    return true;
                }
            }
            TokenTree::Group(g) if names_clippy(g.stream()) => return true,
            _ => {}
        }
    }
    false
}

/// `in_attr`: these tokens sit inside `#[…]` or `#![…]`, where a `macro_rules!`
/// metavariable can stand for the level (`#[$level(clippy::all)]`), the lint
/// (`#[allow($lint)]`) or the cfg predicate (`#[cfg($c)]`) the macro is handed,
/// so no call site spells the attribute.
fn scan(tokens: TokenStream, file: &str, in_attr: bool, holes: &mut Vec<Hole>) {
    let mut tokens = tokens.into_iter().peekable();
    let mut after_dollar = false;
    let mut attr_next = false;
    while let Some(tt) = tokens.next() {
        match &tt {
            TokenTree::Ident(ident) => {
                if let Some(TokenTree::Group(g)) = tokens.peek()
                    && g.delimiter() == Delimiter::Parenthesis
                {
                    let line = ident.span().start().line as u32;
                    let word = bare(ident);
                    let entries = entries(g.stream());
                    let name = |e: &str| format!("{word}({e})");
                    match word.as_str() {
                        _ if in_attr && after_dollar => {
                            holes.push(fence_hole(
                                file,
                                line,
                                format!("${}", name(&entries.join(","))),
                            ));
                        }
                        "allow" | "expect" => {
                            for e in &entries {
                                if FENCE_LINTS.contains(&e.as_str()) || (in_attr && e.contains('$'))
                                {
                                    holes.push(fence_hole(file, line, name(e)));
                                }
                            }
                        }
                        "cfg" | "cfg_attr" if names_clippy(g.stream()) => {
                            holes.push(fence_hole(file, line, name("clippy")));
                        }
                        // The predicate a macro is handed can be `not(clippy)`.
                        "cfg" | "cfg_attr" if in_attr && entries[0].contains('$') => {
                            holes.push(fence_hole(file, line, name(&entries[0])));
                        }
                        _ => {}
                    }
                }
            }
            TokenTree::Group(g) => {
                let attr = attr_next && g.delimiter() == Delimiter::Bracket;
                scan(g.stream(), file, in_attr || attr, holes);
            }
            _ => {}
        }
        let punct = match &tt {
            TokenTree::Punct(p) => Some(p.as_char()),
            _ => None,
        };
        after_dollar = punct == Some('$');
        attr_next = punct == Some('#') || (attr_next && punct == Some('!'));
    }
}

/// Every attribute in `source` that switches the fence off, wherever it sits:
/// on an item, in a `cfg_attr`, inside a `macro_rules!` body, or assembled
/// there from the macro's arguments, and every `cfg` that names clippy. Comments
/// and string literals are not tokens, so a lint named in one is never a hole.
pub fn source_allows(file: &str, source: &str) -> Result<Vec<Hole>, String> {
    let tokens = TokenStream::from_str(source).map_err(|e| {
        format!(
            "charpente verdict: {file}:{} does not lex as Rust ({e}), so the fence check cannot see its attributes. Fix: make it compile, or move it out of the package (`exclude` in its Cargo.toml) if it is not Rust.",
            e.span().start().line
        )
    })?;
    let mut holes = Vec::new();
    scan(tokens, file, false, &mut holes);
    Ok(holes)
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
fn lowers_a_level(flags: &toml::Value) -> bool {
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
    if let Some(env) = table("env") {
        names.extend(
            env.keys()
                .filter(|k| k.starts_with("CLIPPY_") || *k == "RUSTC_BOOTSTRAP")
                .map(|k| format!("[env] {k}")),
        );
    }
    if let Some(build) = table("build") {
        for k in ["rustc", "rustc-wrapper", "rustc-workspace-wrapper"] {
            if build.contains_key(k) {
                names.push(format!("build.{k}"));
            }
        }
        if build.get("rustflags").is_some_and(lowers_a_level) {
            names.push("build.rustflags".into());
        }
    }
    if let Some(targets) = table("target") {
        for (t, body) in targets {
            if body.get("rustflags").is_some_and(lowers_a_level) {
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

/// clippy over the judged packages with charpente's deny-list and the lint
/// levels forced from outside, so neither the app's clippy.toml nor its
/// `[lints]` tables can weaken it. `Err` means clippy could not run; red lints
/// are `passed: false`.
pub fn forced_clippy(app: &App, scratch: &Path) -> Result<Clippy, String> {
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
    // `--color never`: CARGO_TERM_COLOR=always would put escapes before every
    // `error`. `--keep-going`: every target is judged however the jobs race.
    let mut args = vec![
        "clippy",
        "--color",
        "never",
        "--keep-going",
        "--all-targets",
        "--locked",
        "--no-deps",
    ];
    for p in &app.packages {
        args.extend(["-p", &p.name]);
    }
    args.extend([
        "--",
        "-D",
        "warnings",
        "-D",
        "clippy::disallowed_methods",
        "-D",
        "clippy::disallowed_types",
    ]);
    let command = format!(
        "CLIPPY_CONF_DIR={} cargo {}",
        conf.display(),
        args.join(" ")
    );
    #[allow(clippy::disallowed_methods)] // edge tooling: clippy is a process spawn
    let out = Command::new("cargo")
        .args(&args)
        .current_dir(&app.dir)
        .env("CLIPPY_CONF_DIR", &conf)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run `{command}`: {e}. Fix: install the Rust toolchain."
            )
        })?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    let errors: BTreeSet<&str> = stderr
        .lines()
        .filter(|l| l.starts_with("error") && !l.starts_with("error: could not compile"))
        .collect();
    let errors: Vec<String> = errors.into_iter().take(20).map(str::to_string).collect();
    if out.status.success() || stderr.contains("error: could not compile") {
        return Ok(Clippy {
            passed: out.status.success(),
            command,
            errors,
        });
    }
    let dir = app.dir.display();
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
    Err(format!(
        "charpente verdict: `{command}` failed in {dir} before clippy judged any code: {}. Fix: repair what cargo names (the manifest, a cargo config, or the toolchain) and rerun.",
        stderr.trim()
    ))
}

/// The fence stage: the holes in every `.rs` file the judged packages ship,
/// their build scripts, and the cargo configs the run reads, then the forced
/// clippy run, whose deny-list lands in `<scratch>/clippy`.
pub fn check(app: &App, scratch: &Path) -> Result<(Vec<Hole>, Clippy), String> {
    let mut holes = Vec::new();
    for pkg in &app.packages {
        let under = pkg
            .dir
            .strip_prefix(&app.root)
            .expect("a workspace member lies under its workspace root");
        for f in package_files(pkg)? {
            if f.extension().is_some_and(|e| e == "rs") {
                let path = pkg.dir.join(&f);
                #[allow(clippy::disallowed_methods)] // edge tooling reads the source it judges
                let source = std::fs::read_to_string(&path).map_err(|e| {
                    format!(
                        "charpente verdict: cannot read {} to check its attributes: {e}. Fix: make it readable UTF-8.",
                        path.display()
                    )
                })?;
                holes.extend(source_allows(
                    &under.join(&f).display().to_string(),
                    &source,
                )?);
            }
        }
        // A build script's `cargo::rustc-env=CLIPPY_CONF_DIR=…` reaches the
        // compiler for this package, and it can spell that line any way it likes.
        for script in &pkg.build_scripts {
            let file = script.strip_prefix(&app.root).unwrap_or(script);
            holes.push(fence_hole(
                &file.display().to_string(),
                0,
                "build script".into(),
            ));
        }
    }
    holes.extend(cargo_config_holes(app)?);
    let clippy = forced_clippy(app, scratch)?;
    Ok((holes, clippy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::app::{App, Package, resolve};
    use crate::verdict::holes::HoleKind;
    use crate::verdict::identity::tests::scratch_package;

    #[test]
    fn each_attribute_spelling_is_found() {
        let source = "#![expect(clippy::disallowed_types)]
#[allow(clippy::disallowed_methods)]
fn a() {}
#[cfg_attr(all(), allow(clippy :: style))]
fn b() {}
macro_rules! m {
    () => {
        #[allow(warnings)]
        fn c() {}
    };
}
// allow(clippy::all)
const S: &str = \"allow(clippy::all)\";
";
        let holes = source_allows("src/lib.rs", source).unwrap();
        let found: Vec<(u32, &str)> = holes.iter().map(|h| (h.line, h.name.as_str())).collect();
        assert_eq!(
            found,
            [
                (1, "expect(clippy::disallowed_types)"),
                (2, "allow(clippy::disallowed_methods)"),
                (4, "allow(clippy::style)"),
                (8, "allow(warnings)"),
            ]
        );
        for h in &holes {
            assert_eq!(h.kind, HoleKind::Fence);
            assert_eq!(h.file, "src/lib.rs");
            assert_eq!(h.argued, None);
        }
        // Lines count from each file's own start, however many came before it.
        let next = source_allows("src/b.rs", "#[allow(warnings)]\nfn f() {}\n").unwrap();
        assert_eq!((next[0].line, next[0].file.as_str()), (1, "src/b.rs"));
    }

    #[test]
    fn a_source_that_does_not_lex_is_refused_with_the_file_and_the_fix() {
        let err = source_allows("src/broken.rs", "fn f() {\n    let s = \"open;\n").unwrap_err();
        for want in ["src/broken.rs", "does not lex as Rust", "Fix:"] {
            assert!(err.contains(want), "{err}");
        }
    }

    const CONFIG: &str = ".cargo/config.toml";

    #[test]
    fn raw_identifiers_and_a_clippy_cfg_are_found_and_lookalikes_are_not() {
        let source = "#[r#allow(clippy::disallowed_methods)]
fn a() {}
#[allow(clippy::r#all)]
fn b() {}
#[cfg(not(clippy))]
fn c() {}
#[cfg_attr(any(test, clippy), derive(Debug))]
struct D;
#[allow(clippy::allow_attributes, dead_code, reason = \"a, warnings\")]
#[deny(clippy::all)]
#[cfg(feature = \"clippy\")]
#[cfg_attr(all(), clippy::msrv = \"1.0\")]
fn e() { let _ = Some(1).expect(\"warnings\"); }
";
        let holes = source_allows("src/lib.rs", source).unwrap();
        let found: Vec<(u32, &str)> = holes.iter().map(|h| (h.line, h.name.as_str())).collect();
        assert_eq!(
            found,
            [
                (1, "allow(clippy::disallowed_methods)"),
                (3, "allow(clippy::all)"),
                (5, "cfg(clippy)"),
                (7, "cfg_attr(clippy)"),
            ]
        );
    }

    #[test]
    fn an_attribute_a_macro_assembles_from_its_arguments_is_found() {
        let source = "macro_rules! level {
    ($level:ident) => {
        #[$level(clippy::disallowed_methods)]
        fn a() {}
    };
}
macro_rules! lint {
    ($lint:path) => {
        #[cfg_attr(all(), allow($lint))]
        fn b() {}
    };
}
macro_rules! hidden {
    ($c:meta) => {
        #[cfg($c)]
        fn d() {}
    };
}
macro_rules! forward {
    ($(#[$m:meta])* $f:ident, $e:expr, $x:expr) => {
        $(#[$m])*
        fn $f() { $f($x); $e.expect($x); }
    };
}
";
        let holes = source_allows("src/lib.rs", source).unwrap();
        let found: Vec<(u32, &str)> = holes.iter().map(|h| (h.line, h.name.as_str())).collect();
        assert_eq!(
            found,
            [
                (3, "$level(clippy::disallowed_methods)"),
                (9, "allow($lint)"),
                (15, "cfg($c)"),
            ]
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
            dir,
            packages: Vec::new(),
            check_packages: Vec::new(),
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

[target.'cfg(all())']
runner = \"r\"
",
        );
        assert_eq!(
            own_holes(&app, CONFIG),
            [
                "[env] CLIPPY_CONF_DIR",
                "build.rustc-wrapper",
                "build.rustflags",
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
rustflags = [\"-D\", \"warnings\", \"--cfg\", \"tokio_unstable\", \"-C\", \"target-cpu=native\"]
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
        let err = forced_clippy(&resolve(&dir).unwrap(), &scratch).unwrap_err();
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
