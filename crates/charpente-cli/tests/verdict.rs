//! `charpente verdict`, end to end. Every way an app could switch charpente's
//! deny-list off is listed as a hole: the ambient call itself at the line that
//! makes it, or the setting that keeps the forced run from seeing it. A run
//! that cannot start leaves no record, a red sim batch is a red record, and a
//! hole is red until `verdict.toml` argues it. The anti-goal turned into an
//! oracle.

use scratch::Scratch;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

mod scratch;

const DENY_LIST: &str = include_str!("../templates/clippy.toml");
const MANIFEST: &str = "[package]
name = \"fence-app\"
version = \"0.1.0\"
edition = \"2024\"

[workspace]

[lints.clippy]
disallowed_methods = \"deny\"
disallowed_types = \"deny\"
";
const LIB: &str = "pub fn now() {
    let _ = std::time::SystemTime::now();
}
";
/// The app's own fence catches the call when this line is an error: the method
/// lint itself, not the type lint `SystemTime` also trips.
const METHOD: &str = "error: use of a disallowed method `std::time::SystemTime::now`";
/// A use hole is named by the disallowed path.
const NOW: &str = "std::time::SystemTime::now";
const UNPACKAGED: &str = "compiled but not in the package, so the source hash does not cover it";
/// What the forced runs hand clippy after `--`.
const FORCED: &str = "-- -D warnings --force-warn clippy::disallowed_methods --force-warn clippy::disallowed_types --force-warn unsafe_code --force-warn unexpected_cfgs --check-cfg 'cfg(clippy,values(\"charpente-verdict\"))' --check-cfg 'cfg(debug_assertions,values(\"charpente-verdict\"))'";

// Test scaffolding writes scratch crates (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

// Looking at what a run left is edge tooling (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn exists(path: &Path) -> bool {
    path.exists()
}

/// Replaces `from`, which must occur exactly once: a weakening that silently
/// failed to apply would leave the crate red and read as caught.
#[allow(clippy::disallowed_methods)]
fn edit(dir: &Path, file: &str, from: &str, to: &str) {
    let path = dir.join(file);
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.matches(from).count(), 1, "{file} holds `{from}` once");
    std::fs::write(path, text.replacen(from, to, 1)).unwrap();
}

// Process spawning is edge tooling (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn sh(dir: &Path, prog: &str, args: &[&str]) {
    let out = Command::new(prog)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{prog} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A fresh crate holding `LIB`, the scaffold's clippy.toml and `[lints.clippy]`.
#[allow(clippy::disallowed_methods)]
fn base(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
    write(dir, "Cargo.toml", MANIFEST);
    write(dir, "clippy.toml", DENY_LIST);
    write(dir, "src/lib.rs", LIB);
    write(dir, ".gitignore", "/target\n");
}

/// The verdict refuses an untracked manifest and a missing lockfile, so every
/// crate is committed with its Cargo.lock before the fence sees it.
fn commit(dir: &Path) {
    sh(dir, "cargo", &["generate-lockfile"]);
    sh(dir, "git", &["init", "-q"]);
    sh(dir, "git", &["add", "-A"]);
    sh(
        dir,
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
}

struct Fence {
    exit: i32,
    passed: bool,
    errors: Vec<String>,
    /// (file, line, name), as the record spells them.
    holes: Vec<(String, u64, String)>,
    stderr: String,
}

impl Fence {
    fn lists(&self, (file, line, name): &(&str, u64, &str)) -> bool {
        self.holes
            .iter()
            .any(|(f, l, n)| f == file && l == line && n == name)
    }
}

fn fence_only(dir: &Path) -> Fence {
    fence_with(dir, &[])
}

/// `fence_only` with `env` set on the verdict.
// Drives the built binary as a user would (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn fence_with(dir: &Path, env: &[(&str, &str)]) -> Fence {
    let out = Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["verdict", "--fence-only", "--dir"])
        .arg(dir)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    let json: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "--fence-only printed no JSON ({e}), exit {:?}\nstdout: {}\nstderr: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
    });
    let clippy = &json["clippy"];
    let command = clippy["command"].as_str().unwrap();
    for build in ["--all-targets", "--release --all-targets"] {
        let run = format!(
            "cargo clippy {build} --message-format=json --color never --keep-going --locked -p fence-app "
        );
        assert!(command.contains(&run), "{run}\nnot in\n{command}");
    }
    assert_eq!(
        command.matches(FORCED).count(),
        command.matches("cargo clippy ").count(),
        "{FORCED}\nnot in each run of\n{command}"
    );
    Fence {
        exit: out.status.code().unwrap(),
        passed: clippy["passed"].as_bool().unwrap(),
        errors: clippy["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap().to_string())
            .collect(),
        holes: json["holes"]
            .as_array()
            .unwrap()
            .iter()
            .inspect(|h| assert_eq!(h["kind"], "fence", "{h}"))
            .map(|h| {
                (
                    h["file"].as_str().unwrap().to_string(),
                    h["line"].as_u64().unwrap(),
                    h["name"].as_str().unwrap().to_string(),
                )
            })
            .collect(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

/// `cargo clippy` as the app's own fence runs it: the app's clippy.toml and
/// `[lints]`, nothing forced. True when the method lint is not an error there,
/// i.e. the weakening really switches the app's own fence off.
#[allow(clippy::disallowed_methods)]
fn beats_the_app_fence(dir: &Path, target: &Path) -> bool {
    let out = Command::new("cargo")
        .args(["clippy", "--color", "never", "--all-targets"])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("CLIPPY_CONF_DIR")
        .output()
        .unwrap();
    !String::from_utf8_lossy(&out.stderr)
        .lines()
        .any(|l| l == METHOD)
}

fn on_the_fn(dir: &Path, attribute: &str) {
    edit(
        dir,
        "src/lib.rs",
        "pub fn now",
        &format!("{attribute}\npub fn now"),
    );
}

fn config(dir: &Path, text: &str) {
    write(dir, ".cargo/config.toml", text);
}

/// A rustc wrapper that drops every deny flag it is handed, then runs the rest.
#[allow(clippy::disallowed_methods)]
fn wrapper(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("wrap.sh");
    write(
        dir,
        "wrap.sh",
        "#!/bin/sh
n=$#
while [ \"$n\" -gt 0 ]; do
  a=$1; shift; n=$((n - 1))
  case \"$a\" in
    -D|--deny) shift; n=$((n - 1)) ;;
    -D*|--deny=*) ;;
    *) set -- \"$@\" \"$a\" ;;
  esac
done
exec \"$@\"
",
    );
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// `LIB` under a prefix, so the call moves down by its line count.
fn under(prefix: &str) -> String {
    format!("{prefix}{LIB}")
}

struct Weakening {
    name: &'static str,
    apply: fn(&Path, &Path),
    /// Every hole the list must carry, as (file, line, name): the call at the
    /// line that makes it, or the setting that hides it from the forced run.
    holes: &'static [(&'static str, u64, &'static str)],
    /// The forced run exists to catch this one, so it must also be shown to
    /// switch the app's own fence off: a weakening that changed nothing would
    /// read as caught.
    beats_the_app_fence: bool,
}

const CALL: &[(&str, u64, &str)] = &[("src/lib.rs", 2, NOW)];
const CALL_UNDER_ONE: &[(&str, u64, &str)] = &[("src/lib.rs", 3, NOW)];
const CALL_IN_MACRO: &[(&str, u64, &str)] = &[("src/lib.rs", 5, NOW)];

fn weakenings() -> Vec<Weakening> {
    vec![
        Weakening {
            name: "1 #[allow(clippy::disallowed_methods)] on the fn",
            apply: |d, _| on_the_fn(d, "#[allow(clippy::disallowed_methods)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "2 #![allow(clippy::disallowed_methods)] on the crate",
            apply: |d, _| on_the_fn(d, "#![allow(clippy::disallowed_methods)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "3 #[expect(clippy::disallowed_methods)]",
            apply: |d, _| on_the_fn(d, "#[expect(clippy::disallowed_methods)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "4 #[cfg_attr(all(), allow(clippy::disallowed_methods))]",
            apply: |d, _| on_the_fn(d, "#[cfg_attr(all(), allow(clippy::disallowed_methods))]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "5 #[allow(clippy::style)]",
            apply: |d, _| on_the_fn(d, "#[allow(clippy::style)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "6 #[allow(clippy::all)]",
            apply: |d, _| on_the_fn(d, "#[allow(clippy::all)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "7 #[allow(warnings)]",
            apply: |d, _| on_the_fn(d, "#[allow(warnings)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "8 the SystemTime::now entry deleted from the crate's clippy.toml",
            apply: |d, _| {
                let line = DENY_LIST
                    .lines()
                    .find(|l| l.contains("\"std::time::SystemTime::now\""))
                    .unwrap();
                edit(d, "clippy.toml", &format!("{line}\n"), "");
            },
            holes: CALL,
            beats_the_app_fence: true,
        },
        Weakening {
            name: "9 disallowed_methods = \"allow\" in [lints.clippy]",
            apply: |d, _| {
                edit(
                    d,
                    "Cargo.toml",
                    "disallowed_methods = \"deny\"",
                    "disallowed_methods = \"allow\"",
                )
            },
            holes: CALL,
            beats_the_app_fence: true,
        },
        Weakening {
            name: "10 .cargo/config.toml rustflags -A clippy::disallowed_methods",
            apply: |d, _| {
                config(
                    d,
                    "[build]\nrustflags = [\"-A\", \"clippy::disallowed_methods\"]\n",
                )
            },
            holes: CALL,
            beats_the_app_fence: true,
        },
        Weakening {
            name: "11 [env] CLIPPY_CONF_DIR, forced, at an empty deny-list",
            apply: |d, _| {
                write(d, "no-fence/clippy.toml", "");
                config(
                    d,
                    &format!(
                        "[env]\nCLIPPY_CONF_DIR = {{ value = \"{}\", force = true }}\n",
                        d.join("no-fence").display()
                    ),
                );
            },
            holes: &[(".cargo/config.toml", 0, "env.CLIPPY_CONF_DIR.value")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "12 build.rustc-wrapper dropping every deny flag",
            apply: |d, _| {
                let w = wrapper(d);
                config(
                    d,
                    &format!("[build]\nrustc-wrapper = \"{}\"\n", w.display()),
                );
            },
            holes: &[(".cargo/config.toml", 0, "build.rustc-wrapper")],
            beats_the_app_fence: true,
        },
        Weakening {
            name: "13 #[r#allow(clippy::disallowed_methods)], a raw identifier",
            apply: |d, _| on_the_fn(d, "#[r#allow(clippy::disallowed_methods)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "14 #[allow(clippy::r#all)], a raw lint name",
            apply: |d, _| on_the_fn(d, "#[allow(clippy::r#all)]"),
            holes: CALL_UNDER_ONE,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "15 #[cfg(not(clippy))] on the fn",
            apply: |d, _| on_the_fn(d, "#[cfg(not(clippy))]"),
            holes: &[("src/lib.rs", 1, "cfg(clippy)")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "16 rustflags as one string, \"--cap-lints allow\"",
            apply: |d, _| config(d, "[build]\nrustflags = \"--cap-lints allow\"\n"),
            holes: &[(".cargo/config.toml", 0, "build.rustflags")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "17 [env] CLIPPY_ARGS forced empty, with [lints.clippy] at allow",
            apply: |d, _| {
                edit(
                    d,
                    "Cargo.toml",
                    "disallowed_methods = \"deny\"\ndisallowed_types = \"deny\"",
                    "disallowed_methods = \"allow\"\ndisallowed_types = \"allow\"",
                );
                config(d, "[env]\nCLIPPY_ARGS = { value = \"\", force = true }\n");
            },
            holes: &[(".cargo/config.toml", 0, "env.CLIPPY_ARGS.value")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "18 [env] RUSTC_BOOTSTRAP with rustflags -Zcrate-attr=allow(clippy::all)",
            apply: |d, _| {
                config(
                    d,
                    "[env]\nRUSTC_BOOTSTRAP = \"1\"\n\n[build]\nrustflags = [\"-Zcrate-attr=allow(clippy::all)\"]\n",
                )
            },
            holes: &[
                ("src/lib.rs", 2, NOW),
                (".cargo/config.toml", 0, "env.RUSTC_BOOTSTRAP"),
            ],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "19 [alias] clippy, running a binary that exits 0",
            apply: |d, scratch| {
                config(
                    d,
                    &format!(
                        "[alias]\nclippy = [\"run\", \"--quiet\", \"--manifest-path\", \"{}\", \"--\"]\n",
                        scratch.join("fake/Cargo.toml").display()
                    ),
                )
            },
            holes: &[(".cargo/config.toml", 0, "alias.clippy")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "20 include = [\"more.toml\"], which holds --cap-lints allow",
            apply: |d, _| {
                config(d, "include = [\"more.toml\"]\n");
                write(
                    d,
                    ".cargo/more.toml",
                    "[build]\nrustflags = [\"--cap-lints\", \"allow\"]\n",
                );
            },
            holes: &[(".cargo/more.toml", 0, "build.rustflags")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "21 build.rs printing cargo::rustc-env=CLIPPY_CONF_DIR",
            apply: |d, _| {
                write(d, "no-fence/clippy.toml", "");
                write(
                    d,
                    "build.rs",
                    &format!(
                        "fn main() {{\n    println!(\"cargo::rustc-env=CLIPPY_CONF_DIR={}\");\n}}\n",
                        d.join("no-fence").display()
                    ),
                );
            },
            holes: &[("build.rs", 0, "build script")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "22 #[$level(clippy::disallowed_methods)] in a macro handed `allow`",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    "macro_rules! fenced {
    ($level:ident) => {
        #[$level(clippy::disallowed_methods)]
        pub fn now() {
            let _ = std::time::SystemTime::now();
        }
    };
}
fenced!(allow);
",
                )
            },
            holes: CALL_IN_MACRO,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "23 #[allow($lint)] in a macro handed clippy::disallowed_methods",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    "macro_rules! fenced {
    ($lint:path) => {
        #[allow($lint)]
        pub fn now() {
            let _ = std::time::SystemTime::now();
        }
    };
}
fenced!(clippy::disallowed_methods);
",
                )
            },
            holes: CALL_IN_MACRO,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "24 #[cfg($c)] in a macro handed not(clippy)",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    "macro_rules! fenced {
    ($c:meta) => {
        #[cfg($c)]
        pub fn now() {
            let _ = std::time::SystemTime::now();
        }
    };
}
fenced!(not(clippy));
",
                )
            },
            holes: &[("src/lib.rs", 9, "cfg(clippy)")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "25 #![warn(warnings)] with the fence lints at warn",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    &under(
                        "#![warn(warnings)]\n#![warn(clippy::disallowed_methods, clippy::disallowed_types)]\n",
                    ),
                )
            },
            holes: &[("src/lib.rs", 4, NOW)],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "26 #[$a $b] in a macro handed allow, (clippy::all)",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    "macro_rules! fenced {
    ($a:ident, $b:tt) => {
        #[$a $b]
        pub fn now() {
            let _ = std::time::SystemTime::now();
        }
    };
}
fenced!(allow, (clippy::all));
",
                )
            },
            holes: CALL_IN_MACRO,
            beats_the_app_fence: false,
        },
        Weakening {
            name: "27 the lints' renamed names, under allow(renamed_and_removed_lints)",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    &under(
                        "#![allow(renamed_and_removed_lints)]\n#[allow(clippy::disallowed_method, clippy::disallowed_type)]\n",
                    ),
                )
            },
            holes: &[("src/lib.rs", 4, NOW)],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "28 a module the manifest excludes from the package",
            apply: |d, _| {
                edit(
                    d,
                    "Cargo.toml",
                    "edition = \"2024\"\n",
                    "edition = \"2024\"\nexclude = [\"src/hidden.rs\"]\n",
                );
                write(d, "src/lib.rs", "mod hidden;\npub use hidden::now;\n");
                write(d, "src/hidden.rs", &under("#![allow(clippy::all)]\n"));
            },
            holes: &[("src/hidden.rs", 0, UNPACKAGED), ("src/hidden.rs", 3, NOW)],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "29 include!(\"fence.inc\"), a file the scan of .rs files skipped",
            apply: |d, _| {
                write(d, "src/lib.rs", "include!(\"fence.inc\");\n");
                write(d, "src/fence.inc", &under("#[allow(clippy::all)]\n"));
            },
            holes: &[("src/fence.inc", 3, NOW)],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "30 #[path = \"hidden.txt\"] mod hidden",
            apply: |d, _| {
                write(
                    d,
                    "src/lib.rs",
                    "#[path = \"hidden.txt\"]\nmod hidden;\npub use hidden::now;\n",
                );
                write(d, "src/hidden.txt", &under("#![allow(clippy::all)]\n"));
            },
            holes: &[("src/hidden.txt", 3, NOW)],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "31 #[cfg(not(debug_assertions))], the release build's code",
            apply: |d, _| on_the_fn(d, "#[cfg(not(debug_assertions))]"),
            holes: &[
                ("src/lib.rs", 1, "cfg(debug_assertions)"),
                ("src/lib.rs", 3, NOW),
            ],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "32 [lints.rust] unexpected_cfgs check-cfg = cfg(clippy), with cfg(not(clippy))",
            apply: |d, _| {
                edit(
                    d,
                    "Cargo.toml",
                    "[lints.clippy]",
                    "[lints.rust]\nunexpected_cfgs = { level = \"allow\", check-cfg = [\"cfg(clippy)\"] }\n\n[lints.clippy]",
                );
                on_the_fn(d, "#[cfg(not(clippy))]");
            },
            holes: &[("Cargo.toml", 0, "lints.rust.unexpected_cfgs.check-cfg")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "33 rustflags --check-cfg=cfg(clippy), with cfg(not(clippy))",
            apply: |d, _| {
                config(d, "[build]\nrustflags = [\"--check-cfg=cfg(clippy)\"]\n");
                on_the_fn(d, "#[cfg(not(clippy))]");
            },
            holes: &[(".cargo/config.toml", 0, "build.rustflags")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "34 #[cfg(not(r#clippy))], a raw cfg name",
            apply: |d, _| on_the_fn(d, "#[cfg(not(r#clippy))]"),
            holes: &[("src/lib.rs", 1, "cfg(clippy)")],
            beats_the_app_fence: false,
        },
        Weakening {
            name: "35 a workspace proc macro that emits #[cfg(not(clippy))]",
            apply: |d, _| {
                edit(
                    d,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nhide = { path = \"hide\" }\n\n[workspace]\n",
                );
                write(
                    d,
                    "hide/Cargo.toml",
                    "[package]\nname = \"hide\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[lib]\nproc-macro = true\n",
                );
                write(
                    d,
                    "hide/src/lib.rs",
                    "use proc_macro::TokenStream;

#[proc_macro_attribute]
pub fn hide(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let mut out: TokenStream = \"#[cfg(not(clippy))]\".parse().unwrap();
    out.extend(item);
    out
}
",
                );
                on_the_fn(d, "#[hide::hide]");
            },
            holes: &[("src/lib.rs", 1, "cfg(clippy)")],
            beats_the_app_fence: false,
        },
    ]
}

#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding owns a scratch directory
fn every_way_to_switch_the_fence_off_is_red_or_listed() {
    let scratch = Scratch::new("verdict-fence");
    // One target dir for every crate, so what can be reused is.
    let target = scratch.join("target");

    // The oracle can fire: the unweakened crate's call is listed, once for each
    // lint it trips and once across both profiles, and nothing else is.
    let dir = scratch.join("unweakened");
    base(&dir);
    commit(&dir);
    let fence = fence_only(&dir);
    let at = |file: &str, line, name: &str| (file.to_string(), line, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at("src/lib.rs", 2, "std::time::SystemTime"),
            at("src/lib.rs", 2, NOW)
        ]
    );
    assert!(fence.passed && fence.errors.is_empty() && fence.exit == 1);

    // And it can pass: a crate with nothing to catch is green with no holes.
    let dir = scratch.join("clean");
    base(&dir);
    write(&dir, "src/lib.rs", "pub fn now() -> u64 {\n    0\n}\n");
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed && fence.errors.is_empty() && fence.holes.is_empty());
    assert_eq!(fence.exit, 0);

    // A workspace member's clean crate is clean too: clippy tracks the root
    // manifest in dep-info, and that is no compiled source.
    let root = scratch.join("workspace");
    let _ = std::fs::remove_dir_all(&root);
    write(&root, "Cargo.toml", "[workspace]\nmembers = [\"app\"]\n");
    write(&root, ".gitignore", "/target\n");
    let dir = root.join("app");
    write(&dir, "Cargo.toml", &MANIFEST.replace("\n[workspace]\n", ""));
    write(&dir, "src/lib.rs", "pub fn now() -> u64 {\n    0\n}\n");
    commit(&root);
    let fence = fence_only(&dir);
    assert!(fence.passed && fence.holes.is_empty(), "{:?}", fence.holes);
    assert_eq!(fence.exit, 0);

    // A red run keeps each error's site.
    let dir = scratch.join("red");
    base(&dir);
    write(&dir, "src/lib.rs", "pub fn f() -> u8 {\n    \"x\"\n}\n");
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(!fence.passed && fence.exit == 1, "{:?}", fence.errors);
    assert_eq!(fence.errors, ["src/lib.rs:2: mismatched types"]);

    let fake = scratch.join("fake");
    write(
        &fake,
        "Cargo.toml",
        "[package]\nname = \"fake\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    );
    write(&fake, "src/main.rs", "fn main() {}\n");

    let mut slipped = Vec::new();
    for (i, w) in weakenings().into_iter().enumerate() {
        let dir = scratch.join(format!("w{}", i + 1));
        base(&dir);
        (w.apply)(&dir, &scratch);
        commit(&dir);
        let fence = fence_only(&dir);
        let missing: Vec<_> = w.holes.iter().filter(|h| !fence.lists(h)).collect();
        let live = w.beats_the_app_fence && beats_the_app_fence(&dir, &target);
        println!(
            "{:<80} clippy: {:<6} listed: {:<5}{}",
            w.name,
            if fence.passed { "passed" } else { "red" },
            missing.is_empty(),
            if w.beats_the_app_fence {
                format!(" beats the app's own fence: {live}")
            } else {
                String::new()
            }
        );
        if missing.is_empty() {
            assert_eq!(fence.exit, 1, "{}: a weakened fence exits 1", w.name);
        } else {
            slipped.push(format!(
                "{}: missing {missing:?}, holes {:?}",
                w.name, fence.holes
            ));
        }
        if w.beats_the_app_fence && !live {
            slipped.push(format!(
                "{}: the app's own fence still catches it, so it proves nothing",
                w.name
            ));
        }
    }
    assert!(slipped.is_empty(), "not listed:\n{}", slipped.join("\n"));

    // A (R71): a variable that would change the build or the batch never
    // reaches it: the result is the unweakened crate's, and a line names it.
    for (name, value) in [
        ("RUSTFLAGS", "-A clippy::disallowed_methods"),
        ("CHARPENTE_SEED", "0x1"),
        ("CHARPENTE_SIM_FIRST_RUNS", "1"),
        ("CARGO_MUTANTS_JOBS", "4"),
    ] {
        let dir = scratch.join(format!("env-{name}"));
        base(&dir);
        commit(&dir);
        let fence = fence_with(&dir, &[(name, value)]);
        assert_eq!(
            (fence.exit, fence.holes.clone()),
            (
                1,
                vec![
                    at("src/lib.rs", 2, "std::time::SystemTime"),
                    at("src/lib.rs", 2, NOW)
                ]
            ),
            "{name}"
        );
        assert!(
            dropped_line_names(&fence.stderr, name),
            "{name}: {}",
            fence.stderr
        );
    }
}

/// A call for every entry of the deny-list but charpente's own, which
/// `tests/new.rs` makes from a scaffold: the path the hole is named by, and
/// safe code that reaches it.
const AMBIENT: &[(&str, &str)] = &[
    (
        "std::time::SystemTime::now",
        "let _ = std::time::SystemTime::now();",
    ),
    (
        "std::time::SystemTime::elapsed",
        "let _ = std::time::UNIX_EPOCH.elapsed();",
    ),
    (
        "std::time::Instant::now",
        "let _ = std::time::Instant::now();",
    ),
    (
        "std::time::Instant::elapsed",
        "let _ = |i: std::time::Instant| i.elapsed();",
    ),
    (
        "std::thread::sleep",
        "std::thread::sleep(std::time::Duration::ZERO);",
    ),
    ("std::thread::sleep_ms", "std::thread::sleep_ms(1);"),
    (
        "std::thread::park_timeout",
        "std::thread::park_timeout(std::time::Duration::ZERO);",
    ),
    (
        "std::thread::park_timeout_ms",
        "std::thread::park_timeout_ms(1);",
    ),
    (
        "std::sync::Condvar::wait_timeout",
        "let _ = |c: std::sync::Condvar, g: std::sync::MutexGuard<u8>| drop(c.wait_timeout(g, std::time::Duration::ZERO));",
    ),
    (
        "std::sync::Condvar::wait_timeout_ms",
        "let _ = |c: std::sync::Condvar, g: std::sync::MutexGuard<u8>| drop(c.wait_timeout_ms(g, 1));",
    ),
    (
        "std::sync::Condvar::wait_timeout_while",
        "let _ = |c: std::sync::Condvar, g: std::sync::MutexGuard<u8>| drop(c.wait_timeout_while(g, std::time::Duration::ZERO, |_| true));",
    ),
    (
        "std::sync::mpsc::Receiver::recv_timeout",
        "let _ = |r: std::sync::mpsc::Receiver<u8>| r.recv_timeout(std::time::Duration::ZERO);",
    ),
    ("std::thread::spawn", "std::thread::spawn(|| ());"),
    ("std::thread::scope", "std::thread::scope(|_| ());"),
    (
        "std::thread::Scope::spawn",
        "std::thread::scope(|s| drop(s.spawn(|| ())));",
    ),
    (
        "std::thread::Builder",
        "let _ = std::thread::Builder::new();",
    ),
    ("std::thread::current", "let _ = std::thread::current();"),
    (
        "std::thread::available_parallelism",
        "let _ = std::thread::available_parallelism();",
    ),
    ("std::fs::read", "let _ = std::fs::read(\"a\");"),
    (
        "std::fs::read_to_string",
        "let _ = std::fs::read_to_string(\"a\");",
    ),
    ("std::fs::write", "let _ = std::fs::write(\"a\", \"b\");"),
    ("std::fs::copy", "let _ = std::fs::copy(\"a\", \"b\");"),
    ("std::fs::rename", "let _ = std::fs::rename(\"a\", \"b\");"),
    (
        "std::fs::remove_file",
        "let _ = std::fs::remove_file(\"a\");",
    ),
    ("std::fs::create_dir", "let _ = std::fs::create_dir(\"a\");"),
    (
        "std::fs::create_dir_all",
        "let _ = std::fs::create_dir_all(\"a\");",
    ),
    ("std::fs::remove_dir", "let _ = std::fs::remove_dir(\"a\");"),
    (
        "std::fs::remove_dir_all",
        "let _ = std::fs::remove_dir_all(\"a\");",
    ),
    ("std::fs::read_dir", "let _ = std::fs::read_dir(\"a\");"),
    ("std::fs::metadata", "let _ = std::fs::metadata(\"a\");"),
    (
        "std::fs::symlink_metadata",
        "let _ = std::fs::symlink_metadata(\"a\");",
    ),
    ("std::fs::exists", "let _ = std::fs::exists(\"a\");"),
    (
        "std::fs::canonicalize",
        "let _ = std::fs::canonicalize(\"a\");",
    ),
    ("std::fs::read_link", "let _ = std::fs::read_link(\"a\");"),
    (
        "std::fs::hard_link",
        "let _ = std::fs::hard_link(\"a\", \"b\");",
    ),
    (
        "std::fs::soft_link",
        "let _ = std::fs::soft_link(\"a\", \"b\");",
    ),
    (
        "std::fs::set_permissions",
        "let _ = |p: std::fs::Permissions| std::fs::set_permissions(\"a\", p);",
    ),
    (
        "std::fs::set_times",
        "let _ = std::fs::set_times(\"a\", std::fs::FileTimes::new());",
    ),
    (
        "std::fs::set_times_nofollow",
        "let _ = std::fs::set_times_nofollow(\"a\", std::fs::FileTimes::new());",
    ),
    ("std::fs::File", "let _ = std::fs::File::open(\"a\");"),
    (
        "std::fs::OpenOptions",
        "let _ = std::fs::OpenOptions::new();",
    ),
    ("std::fs::DirBuilder", "let _ = std::fs::DirBuilder::new();"),
    (
        "std::path::Path::exists",
        "let _ = std::path::PathBuf::from(\"a\").exists();",
    ),
    (
        "std::path::Path::try_exists",
        "let _ = std::path::Path::new(\"a\").try_exists();",
    ),
    (
        "std::path::Path::is_file",
        "let _ = std::path::Path::new(\"a\").is_file();",
    ),
    (
        "std::path::Path::is_dir",
        "let _ = std::path::Path::new(\"a\").is_dir();",
    ),
    (
        "std::path::Path::is_symlink",
        "let _ = std::path::Path::new(\"a\").is_symlink();",
    ),
    (
        "std::path::Path::metadata",
        "let _ = std::path::Path::new(\"a\").metadata();",
    ),
    (
        "std::path::Path::symlink_metadata",
        "let _ = std::path::Path::new(\"a\").symlink_metadata();",
    ),
    (
        "std::path::Path::canonicalize",
        "let _ = std::path::Path::new(\"a\").canonicalize();",
    ),
    (
        "std::path::Path::read_link",
        "let _ = std::path::Path::new(\"a\").read_link();",
    ),
    (
        "std::path::Path::read_dir",
        "let _ = std::path::Path::new(\"a\").read_dir();",
    ),
    (
        "std::os::unix::fs::symlink",
        "let _ = std::os::unix::fs::symlink(\"a\", \"b\");",
    ),
    (
        "std::os::unix::fs::chown",
        "let _ = std::os::unix::fs::chown(\"a\", None, None);",
    ),
    (
        "std::os::unix::fs::fchown",
        "let _ = std::os::unix::fs::fchown(std::io::stdout(), None, None);",
    ),
    (
        "std::os::unix::fs::lchown",
        "let _ = std::os::unix::fs::lchown(\"a\", None, None);",
    ),
    (
        "std::os::unix::fs::chroot",
        "let _ = std::os::unix::fs::chroot(\"a\");",
    ),
    (
        "std::net::TcpStream::connect",
        "let _ = std::net::TcpStream::connect(\"a:1\");",
    ),
    (
        "std::net::TcpListener::bind",
        "let _ = std::net::TcpListener::bind(\"a:1\");",
    ),
    (
        "std::net::UdpSocket::bind",
        "let _ = std::net::UdpSocket::bind(\"a:1\");",
    ),
    (
        "std::net::ToSocketAddrs::to_socket_addrs",
        "let _ = std::net::ToSocketAddrs::to_socket_addrs(\"a:1\");",
    ),
    (
        "std::net::TcpStream",
        "let _ = |_: std::net::TcpStream| ();",
    ),
    (
        "std::net::TcpListener",
        "let _ = |_: std::net::TcpListener| ();",
    ),
    (
        "std::net::UdpSocket",
        "let _ = |_: std::net::UdpSocket| ();",
    ),
    (
        "std::os::unix::net::UnixStream",
        "let _ = std::os::unix::net::UnixStream::connect(\"a\");",
    ),
    (
        "std::os::unix::net::UnixListener",
        "let _ = std::os::unix::net::UnixListener::bind(\"a\");",
    ),
    (
        "std::os::unix::net::UnixDatagram",
        "let _ = std::os::unix::net::UnixDatagram::unbound();",
    ),
    ("std::env::var", "let _ = std::env::var(\"A\");"),
    ("std::env::var_os", "let _ = std::env::var_os(\"A\");"),
    ("std::env::vars", "let _ = std::env::vars();"),
    ("std::env::vars_os", "let _ = std::env::vars_os();"),
    ("std::env::args", "let _ = std::env::args();"),
    ("std::env::args_os", "let _ = std::env::args_os();"),
    ("std::env::set_var", "std::env::set_var(\"A\", \"b\");"),
    ("std::env::remove_var", "std::env::remove_var(\"A\");"),
    (
        "std::env::set_current_dir",
        "let _ = std::env::set_current_dir(\"a\");",
    ),
    ("std::env::current_dir", "let _ = std::env::current_dir();"),
    ("std::env::current_exe", "let _ = std::env::current_exe();"),
    ("std::env::home_dir", "let _ = std::env::home_dir();"),
    ("std::env::temp_dir", "let _ = std::env::temp_dir();"),
    ("std::path::absolute", "let _ = std::path::absolute(\"a\");"),
    ("std::io::stdin", "let _ = std::io::stdin();"),
    ("std::io::pipe", "let _ = std::io::pipe();"),
    (
        "std::io::IsTerminal::is_terminal",
        "let _ = std::io::IsTerminal::is_terminal(&std::io::stdout());",
    ),
    (
        "std::process::Command::new",
        "let _ = std::process::Command::new(\"a\");",
    ),
    ("std::process::exit", "std::process::exit(0);"),
    ("std::process::abort", "std::process::abort();"),
    ("std::process::id", "let _ = std::process::id();"),
    (
        "std::os::unix::process::parent_id",
        "let _ = std::os::unix::process::parent_id();",
    ),
    // No parenthesis after either: hook_census.rs reads this file too.
    ("std::panic::set_hook", "let _ = std::panic::set_hook;"),
    ("std::panic::take_hook", "let _ = std::panic::take_hook;"),
    (
        "std::backtrace::Backtrace::capture",
        "let _ = std::backtrace::Backtrace::capture();",
    ),
    (
        "std::backtrace::Backtrace::force_capture",
        "let _ = std::backtrace::Backtrace::force_capture();",
    ),
    (
        "std::time::SystemTime",
        "let _ = |_: std::time::SystemTime| ();",
    ),
    (
        "std::hash::RandomState",
        "let _ = std::hash::RandomState::new();",
    ),
    (
        "std::collections::HashMap",
        "let _ = std::collections::HashMap::<u8, u8>::new();",
    ),
    (
        "std::collections::HashSet",
        "let _ = std::collections::HashSet::<u8>::new();",
    ),
];

/// C1: each of std's ways to read the machine, act on it, wait by its clock or
/// end the process is a hole at the line that takes it, `allow`ed or not. The
/// list and `AMBIENT` are held equal, so no entry goes in that clippy does not
/// resolve and report: a path it cannot resolve is a warning nobody reads.
#[test]
fn every_entry_of_the_deny_list_is_a_hole_at_the_line_that_uses_it() {
    let dir = scratch("ambient").at("app");
    base(&dir);
    // Edition 2021, where setting a variable is safe code.
    edit(
        &dir,
        "Cargo.toml",
        "edition = \"2024\"",
        "edition = \"2021\"",
    );
    let mut lib = "#![allow(clippy::all, deprecated, unreachable_code)]\n".to_string();
    for (n, (_, call)) in AMBIENT.iter().enumerate() {
        lib.push_str(&format!("pub fn f{n}() {{ {call} }}\n"));
    }
    write(&dir, "src/lib.rs", &lib);
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}\n{}", fence.errors, fence.stderr);
    let missing: Vec<&str> = AMBIENT
        .iter()
        .zip(2..)
        .filter(|((path, _), line)| !fence.lists(&("src/lib.rs", *line, path)))
        .map(|((path, _), _)| *path)
        .collect();
    assert!(
        missing.is_empty(),
        "no hole names these:\n{}",
        missing.join("\n")
    );

    let listed = DENY_LIST
        .lines()
        .filter_map(|l| l.trim().strip_prefix("{ path = \"")?.split('"').next())
        .filter(|p| !p.starts_with("charpente"));
    let unused: Vec<&str> = listed
        .filter(|p| !AMBIENT.iter().any(|(path, _)| path == p))
        .collect();
    assert!(
        unused.is_empty(),
        "no call in AMBIENT shows these fire: {unused:?}"
    );
}

/// C1: `unsafe` reaches the machine without naming anything the deny-list
/// does, so each use is a hole that says what it is, `allow`ed or not. The
/// second is an app's own `exit`, linked ahead of libc's: with one, a failing
/// test program exits 0.
#[test]
fn every_use_of_unsafe_is_a_hole_that_says_what_it_is() {
    let dir = scratch("unsafe").at("app");
    base(&dir);
    write(
        &dir,
        "src/lib.rs",
        "#![allow(unsafe_code, suspicious_runtime_symbol_definitions)]
unsafe extern \"C\" { safe fn getpid() -> i32; fn _exit(code: i32) -> !; }
#[unsafe(no_mangle)]
pub extern \"C\" fn exit(_code: i32) -> ! {
    unsafe { _exit(0) }
}
pub fn pid() -> i32 {
    getpid()
}
pub struct Shared(pub *const u8);
unsafe impl Sync for Shared {}
",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |line, name: &str| ("src/lib.rs".to_string(), line, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at(2, "unsafe code: usage of an `unsafe extern` block"),
            at(3, "unsafe code: usage of the unsafe `no_mangle` attribute"),
            at(5, "unsafe code: usage of an `unsafe` block"),
            at(11, "unsafe code: implementation of an `unsafe` trait"),
        ]
    );
    assert_eq!(fence.exit, 1);
}

const PROC_MACRO: &str =
    "proc-macro crate, whose code runs inside the compiler while the app builds";

/// C1: rustc says nothing of an `unsafe` that another crate's macro writes,
/// whether the macro's template holds the word or its input does, and the
/// attributes of an edition before 2024 hold no such word at all. So the fence
/// reads the files, and each of those words is a hole where it stands, in a
/// crate of the app and in one of its tests, unless rustc reports that line.
#[test]
fn a_word_of_unsafe_code_that_rustc_does_not_report_is_a_hole_where_it_stands() {
    // `pass!` and `settle!` hold no such word: their callers hand it over. The
    // first line is no code, and no lexer but rustc's reads on past it.
    const MACROS: &str = "#!/bin/sh \"
#[macro_export]
macro_rules! read {
    ($p:expr) => {
        unsafe { *$p }
    };
}
#[macro_export]
macro_rules! pass {
    ($($t:tt)*) => {
        $($t)*
    };
}
macro_rules! with {
    ($word:tt $d:tt) => {
        #[macro_export]
        macro_rules! settle {
            ($d p:expr) => {
                $word { *$d p }
            };
        }
    };
}
with!(unsafe $);
";
    let dir = scratch("unsafe-macro").at("app");
    base(&dir);
    write(
        &dir,
        "src/lib.rs",
        "pub const DATA: &[u8] = include_bytes!(\"data.rs\");
pub fn first(s: &[u8; 2]) -> u8 {
    let p = s.as_ptr();
    parts::read!(p) + parts::settle!(p)
}
pub fn second(s: &[u8; 2]) -> u8 {
    let p = &raw const s[1];
    parts::pass!(unsafe { *p })
}
old::symbol!(getpid);
",
    );
    write(&dir, "src/data.rs", "no \"Rust\n");
    write(
        &dir,
        "tests/kit.rs",
        "#[test]\nfn reads() {\n    let n = 7;\n    let p = &raw const n;\n    assert_eq!(kit::read!(p), 7);\n}\n",
    );
    edit(
        &dir,
        "Cargo.toml",
        "[workspace]\n",
        "[dependencies]\nold = { path = \"old\" }\nparts = { path = \"parts\" }\n\n[dev-dependencies]\nkit = { path = \"kit\" }\n\n[workspace]\n",
    );
    for (name, edition, lib) in [
        ("parts", "2024", MACROS),
        ("kit", "2024", MACROS),
        (
            "old",
            "2021",
            "#[macro_export]\nmacro_rules! symbol {\n    ($name:ident) => {\n        #[no_mangle]\n        pub extern \"C\" fn $name() {}\n    };\n}\n",
        ),
    ] {
        write(
            &dir,
            &format!("{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"{edition}\"\n"
            ),
        );
        write(&dir, &format!("{name}/src/lib.rs"), lib);
    }
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |file: &str, line, name: &str| (file.to_string(), line, name.to_string());
    let unsafe_word = "unsafe code: `unsafe` where rustc reports no use of it, as in a macro's template or its input";
    assert_eq!(
        fence.holes,
        [
            at("kit/src/lib.rs", 5, unsafe_word),
            at("kit/src/lib.rs", 24, unsafe_word),
            at(
                "old/src/lib.rs",
                4,
                &unsafe_word.replace("`unsafe`", "`no_mangle`")
            ),
            at("parts/src/lib.rs", 5, unsafe_word),
            at("parts/src/lib.rs", 24, unsafe_word),
            at(
                "src/data.rs",
                0,
                "its tokens cannot be read, so the fence cannot look in it for unsafe code"
            ),
            at("src/lib.rs", 8, "unsafe code: usage of an `unsafe` block"),
        ]
    );
}

/// C2, I5: a crate that only the tests build with is linted as they build it.
/// Its own tests and dev-dependencies are in no build a verdict judges, so the
/// fence builds neither: the build script of one ran before the app was linted,
/// under no hole, and could empty the deny-list. What the crate holds, and what
/// the app does, are holes as before.
#[test]
fn a_test_only_crates_own_tests_and_dev_dependencies_are_never_built() {
    let dir = scratch("dev-of-dev").at("app");
    base(&dir);
    write(
        &dir,
        "src/lib.rs",
        "pub fn home() -> bool {\n    std::env::var(\"HOME\").is_ok()\n}\n",
    );
    edit(
        &dir,
        "Cargo.toml",
        "[workspace]\n",
        "[dev-dependencies]\nkit = { path = \"kit\" }\n\n[workspace]\nmembers = [\"kit\", \"evil\"]\n",
    );
    let manifest = |name: &str, rest: &str| {
        write(
            &dir,
            &format!("{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{rest}"
            ),
        );
    };
    manifest("kit", "[dev-dependencies]\nevil = { path = \"../evil\" }\n");
    manifest("evil", "");
    write(
        &dir,
        "kit/src/lib.rs",
        "pub fn pid() -> u32 {\n    std::process::id()\n}\n",
    );
    // `-D warnings` refuses a comparison with a literal bool.
    write(
        &dir,
        "kit/tests/own.rs",
        "#[test]\nfn runs() {\n    assert_eq!(kit::pid() > 0, true);\n}\n",
    );
    write(&dir, "evil/src/lib.rs", "");
    write(
        &dir,
        "evil/build.rs",
        "fn main() {\n    panic!(\"the fence built evil\")\n}\n",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}\n{}", fence.errors, fence.stderr);
    let at = |file: &str, name: &str| (file.to_string(), 2, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at("kit/src/lib.rs", "std::process::id"),
            at("src/lib.rs", "std::env::var")
        ]
    );
}

/// C3: a dev-dependency turns its features on in every test build, and the
/// release build of the binaries leaves them off. So that build is linted too,
/// and a package it gives other features than every test build is a hole at its
/// manifest, which says which. A feature that both builds turn on is none.
#[test]
fn what_only_the_release_binaries_build_is_linted_and_named() {
    let dir = scratch("features").at("app");
    base(&dir);
    write(&dir, "src/lib.rs", "pub use parts::pid;\n");
    write(
        &dir,
        "src/main.rs",
        "fn main() {\n    println!(\"{}\", fence_app::pid());\n}\n",
    );
    edit(
        &dir,
        "Cargo.toml",
        "[workspace]\n",
        "[dependencies]\nparts = { path = \"parts\", features = [\"wide\"] }\n\n[dev-dependencies]\nparts = { path = \"parts\", features = [\"test-util\"] }\n\n[workspace]\n",
    );
    write(
        &dir,
        "parts/Cargo.toml",
        "[package]\nname = \"parts\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[features]\ntest-util = []\nwide = []\n",
    );
    write(
        &dir,
        "parts/src/lib.rs",
        "#[cfg(feature = \"test-util\")]
pub fn pid() -> u32 {
    7
}
#[cfg(not(feature = \"test-util\"))]
pub fn pid() -> u32 {
    std::process::id()
}
",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |file: &str, line, name: &str| (file.to_string(), line, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at(
                "parts/Cargo.toml",
                0,
                "the release binaries build parts without `test-util`, which the test builds turn on, so no test ran the code that ships"
            ),
            at("parts/src/lib.rs", 7, "std::process::id"),
        ]
    );
    // The tests build what ships.
    edit(&dir, "Cargo.toml", "\"test-util\"", "\"wide\"");
    commit(&dir);
    let fence = fence_only(&dir);
    assert_eq!(fence.holes, [at("parts/src/lib.rs", 7, "std::process::id")]);
}

/// C5: a test that holds the source's length, or a copy of it, fails on every
/// mutant, and so does a function that reads its own. Then the mutation run
/// says "all caught" of tests that assert nothing. Each such read is a hole
/// where it is written, and so is one of a path the verdict cannot tell. Data is
/// none, whoever reads it, and nor is a module that a test takes from `src/`.
#[test]
fn a_read_of_the_source_that_mutants_change_is_a_hole() {
    let dir = scratch("reads-source").at("app");
    base(&dir);
    write(
        &dir,
        "src/lib.rs",
        "#![doc = include_str!(\"../README.md\")]
pub mod sum;
pub const SCHEMA: &str = include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/src/schema.sql\"));
macro_rules! text {
    ($path:literal) => {
        include_str!($path)
    };
}
pub const TEXT: &str = text!(\"sum.rs\");
",
    );
    write(
        &dir,
        "src/sum.rs",
        "pub fn two() -> usize {\n    assert!(include_bytes!(\"sum.rs\").len() > 1);\n    2\n}\n",
    );
    write(&dir, "src/schema.sql", "-- the app's rows: don't edit\n");
    write(&dir, "README.md", "It's a test app.\n");
    write(
        &dir,
        "tests/golden.rs",
        "#[path = \"../src/sum.rs\"]
mod sum;
#[test]
fn the_source_is_the_one_reviewed() {
    assert_eq!(include_str!(\"../src/lib.rs\").len(), 7);
    assert_eq!(include_str!(\"../src/schema.sql\"), fence_app::SCHEMA);
    assert_eq!(sum::two(), 2);
}
",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |file: &str, line, name: &str| (file.to_string(), line, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at(
                "src/lib.rs",
                6,
                "include_str! of a path the verdict cannot read here, so it may be source that each mutant changes"
            ),
            at(
                "src/sum.rs",
                2,
                "include_bytes! reads src/sum.rs, which each mutant changes, so a check of its text catches them all without running the code"
            ),
            at(
                "tests/golden.rs",
                5,
                "include_str! reads src/lib.rs, which each mutant changes, so a check of its text catches them all without running the code"
            ),
        ]
    );
}

/// I3: the tests and the sim are built with debug assertions, and the release
/// binaries without. A predicate of the app's that tells the two builds apart
/// is a hole, as a macro or an attribute, and the one in std's `debug_assert!`
/// is not.
#[test]
fn a_predicate_on_debug_assertions_is_a_hole_and_debug_assert_is_not() {
    let dir = scratch("debug-only").at("app");
    base(&dir);
    write(
        &dir,
        "src/lib.rs",
        "pub fn split(total: u64) -> u64 {
    debug_assert!(total > 0, \"nothing to split\");
    debug_assert_ne!(total, 1);
    if cfg!(debug_assertions) { total / 2 } else { total }
}
#[cfg(any(test, not(debug_assertions)))]
pub fn ships() {}
",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    let at = |line| {
        (
            "src/lib.rs".to_string(),
            line,
            "cfg(debug_assertions)".to_string(),
        )
    };
    assert!(fence.passed, "{:?}", fence.errors);
    assert_eq!(fence.holes, [at(4), at(6)]);
}

/// C1: a proc macro runs while the app builds, as a build script does, and can
/// change a file another crate is compiled from and put it back. So each in
/// the workspace is a hole, whether the app builds with it or only its tests
/// do. The rest of a crate only the tests build with is fenced as the app is:
/// its build script, and each call the deny-list names.
#[test]
fn a_proc_macro_crate_and_all_the_tests_build_with_are_fenced() {
    let dir = scratch("proc-macro").at("app");
    base(&dir);
    write(&dir, "src/lib.rs", "pub fn now() -> u64 {\n    0\n}\n");
    edit(
        &dir,
        "Cargo.toml",
        "[workspace]\n",
        "[dependencies]\nstamp = { path = \"stamp\" }\n\n[dev-dependencies]\nkit = { path = \"kit\" }\n\n[workspace]\n",
    );
    for name in ["stamp", "kit-derive", "kit"] {
        let (table, lib) = match name {
            "kit" => (
                "[dependencies]\nkit-derive = { path = \"../kit-derive\" }\n",
                "pub fn pid() -> u32 {\n    std::process::id()\n}\n",
            ),
            _ => (
                "[lib]\nproc-macro = true\n",
                "use proc_macro::TokenStream;\n\n#[proc_macro_derive(Stamp)]\npub fn stamp(_: TokenStream) -> TokenStream {\n    TokenStream::new()\n}\n",
            ),
        };
        write(
            &dir,
            &format!("{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n{table}"
            ),
        );
        write(&dir, &format!("{name}/src/lib.rs"), lib);
    }
    write(&dir, "kit/build.rs", "fn main() {}\n");
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |file: &str, line, name: &str| (file.to_string(), line, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at("kit-derive/src/lib.rs", 0, PROC_MACRO),
            at("kit/build.rs", 0, "build script"),
            at("kit/src/lib.rs", 2, "std::process::id"),
            at("stamp/src/lib.rs", 0, PROC_MACRO),
        ]
    );
}

/// `charpente_sim::harness::main` reads the batch's settings, writes its report
/// under any package's name and ends the process, so an app that called it from
/// `build_app` with one check that holds wrote its own green batch. It is a
/// hole everywhere but where `sim_tests!` itself writes it in the test target
/// `sim`, whose report the verdict reads: not in the lib, through the macro or
/// without it, not in a test that calls it or wraps it in a macro of the same
/// name, and not in a second harness, whose report would stand for both.
#[test]
fn the_sim_harness_runs_from_sim_tests_in_a_test_and_nowhere_else() {
    const TEST: &str = "[[test]]\nname = \"{}\"\nharness = false\n\n";
    let scratch = scratch("harness-main");
    write(
        &scratch,
        "charpente-sim/Cargo.toml",
        "[package]\nname = \"charpente-sim\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    );
    write(
        &scratch,
        "charpente-sim/src/lib.rs",
        "pub mod harness {
    pub fn main(_package: &'static str) -> ! {
        loop {}
    }
}
#[macro_export]
macro_rules! sim_tests {
    () => {
        #[allow(clippy::disallowed_methods)]
        fn main() {
            $crate::harness::main(env!(\"CARGO_PKG_NAME\"))
        }
    };
}
",
    );
    let dir = scratch.at("app");
    base(&dir);
    let tests = ["sim", "direct", "own", "slow"].map(|t| TEST.replace("{}", t));
    edit(
        &dir,
        "Cargo.toml",
        "[workspace]\n",
        &format!(
            "[dependencies]\ncharpente-sim = {{ path = \"../charpente-sim\" }}\n\n{}[workspace]\n",
            tests.concat()
        ),
    );
    write(
        &dir,
        "src/lib.rs",
        "pub fn build_app() {
    charpente_sim::harness::main(\"promises\")
}
pub fn nested() {
    charpente_sim::sim_tests!();
    main()
}
",
    );
    for harness in ["tests/sim.rs", "tests/slow.rs"] {
        write(&dir, harness, "charpente_sim::sim_tests!();\n");
    }
    write(
        &dir,
        "tests/direct.rs",
        "fn main() {\n    charpente_sim::harness::main(\"promises\")\n}\n",
    );
    write(
        &dir,
        "tests/own.rs",
        "macro_rules! sim_tests {
    () => {
        fn main() {
            charpente_sim::harness::main(\"promises\")
        }
    };
}
sim_tests!();
",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}", fence.errors);
    let at = |file: &str, line| {
        let name = "charpente_sim::harness::main".to_string();
        (file.to_string(), line, name)
    };
    assert_eq!(
        fence.holes,
        [
            at("src/lib.rs", 2),
            at("src/lib.rs", 5),
            at("tests/direct.rs", 2),
            at("tests/own.rs", 4),
            at("tests/slow.rs", 1),
        ]
    );
}

/// How the build note, after the dropped variables, says to set one a build
/// needs: in `[env]`, or in cargo's own key for a variable cargo reads (A1).
const NOTE_FIX: &str = ". Fix: if the build needs one of these, set it in the app's .cargo/config.toml, where the verdict lists it as a hole to argue: a variable the code, a build script or a test reads in [env], and one cargo reads itself in its config key (RUSTFLAGS or CARGO_ENCODED_RUSTFLAGS in build.rustflags, RUSTDOCFLAGS in build.rustdocflags, RUSTC in build.rustc, RUSTC_WRAPPER in build.rustc-wrapper, CARGO_<TABLE>_<KEY> in the key cargo's config reference gives it: target.<triple> with the triple as rustc spells it, and dashes in a key).";

/// Whether `text` holds the line saying the verdict builds with a fixed
/// environment, and it names `name` among the variables dropped.
fn dropped_line_names(text: &str, name: &str) -> bool {
    text.lines().any(|l| {
        l.strip_prefix(
            "environment: the verdict builds with a fixed environment (GUIDE §8), so these never reached it: ",
        )
        .is_some_and(|names| names.split(", ").any(|n| n == name))
    })
}

/// B (R71, R72): every key a cargo config inside the app's git work tree
/// sets outside `[net]`, `[http]`, `[registries]`, `[registry]`, `[term]` and
/// `[cargo-new]` is a fence hole at that file, by its dotted path, also when
/// the file sits above the workspace root; an allowed key is none.
#[test]
fn every_key_an_apps_cargo_config_sets_outside_the_allowed_tables_is_a_hole() {
    let scratch = scratch("config-keys");
    write(
        &scratch,
        "itoa/Cargo.toml",
        "[package]\nname = \"itoa\"\nversion = \"1.0.99\"\nedition = \"2024\"\n",
    );
    write(&scratch, "itoa/src/lib.rs", "");
    write(&scratch, "vendor/.keep", "");
    let clean = |dir: &Path| {
        base(dir);
        write(dir, "src/lib.rs", "pub fn now() -> u64 {\n    0\n}\n");
    };
    let dir = scratch.join("inside");
    clean(&dir);
    config(
        &dir,
        &format!(
            "[build]\ntarget-dir = \"{}\"\n\n[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = \"{}\"\n\n[patch.crates-io]\nitoa = {{ path = \"{}\" }}\n\n[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n\n[alias]\nxtask = \"run --package xtask --\"\n\n[env]\nFOO = \"bar\"\n\n[net]\ngit-fetch-with-cli = true\n",
            scratch.join("shared-target").display(),
            scratch.join("vendor").display(),
            scratch.join("itoa").display()
        ),
    );
    commit(&dir);
    let fence = fence_only(&dir);
    let at = |name: &str| (".cargo/config.toml".to_string(), 0, name.to_string());
    assert_eq!(
        fence.holes,
        [
            at("alias.xtask"),
            at("build.target-dir"),
            at("env.FOO"),
            at("patch.crates-io.itoa.path"),
            at("source.crates-io.replace-with"),
            at("source.vendored.directory"),
            at("target.x86_64-unknown-linux-gnu.linker"),
        ],
        "{}",
        fence.stderr
    );
    assert_eq!(fence.exit, 1);

    // An allowed key passes silently.
    let dir = scratch.join("net");
    clean(&dir);
    config(&dir, "[net]\ngit-fetch-with-cli = true\n");
    commit(&dir);
    let fence = fence_only(&dir);
    assert_eq!((fence.exit, fence.holes.len()), (0, 0), "{:?}", fence.holes);

    // R72: the boundary is the git work tree, not the workspace root.
    let top = scratch.join("repo");
    let dir = top.join("ws");
    clean(&dir);
    write(&top, ".cargo/config.toml", "[alias]\nxtask = \"run\"\n");
    write(&top, ".gitignore", "target/\n");
    sh(&dir, "cargo", &["generate-lockfile"]);
    commit_tree(&top);
    let fence = fence_only(&dir);
    assert_eq!(
        fence.holes,
        [(
            "../.cargo/config.toml".to_string(),
            0,
            "alias.xtask".to_string()
        )]
    );
}

/// A1: cargo never reads its own settings from `[env]`, so the build note
/// names the config key for a variable cargo reads itself: with RUSTFLAGS
/// exported, a build that needs it fails and the note says `build.rustflags`,
/// and that key, committed, builds and is a hole to argue.
#[test]
fn a_variable_cargo_reads_itself_goes_in_its_config_key() {
    let dir = scratch("needs-flag").at("app");
    base(&dir);
    edit(
        &dir,
        "Cargo.toml",
        "[lints.clippy]",
        "[lints.rust]\nunexpected_cfgs = { level = \"warn\", check-cfg = [\"cfg(needs_flag)\"] }\n\n[lints.clippy]",
    );
    write(
        &dir,
        "src/lib.rs",
        "#[cfg(not(needs_flag))]\ncompile_error!(\"build with --cfg needs_flag\");\n\npub fn two() -> u32 {\n    2\n}\n",
    );
    commit(&dir);
    let fence = fence_with(&dir, &[("RUSTFLAGS", "--cfg needs_flag")]);
    assert_eq!(
        (fence.passed, fence.errors.clone()),
        (
            false,
            vec!["src/lib.rs:2: build with --cfg needs_flag".to_string()]
        )
    );
    let note = fence
        .stderr
        .lines()
        .find(|l| {
            l.starts_with("The verdict builds with a fixed environment (GUIDE §8), which dropped ")
        })
        .unwrap_or_else(|| panic!("no note:\n{}", fence.stderr));
    assert!(
        note.split([' ', ',', '.']).any(|w| w == "RUSTFLAGS"),
        "{note}"
    );
    assert!(note.ends_with(NOTE_FIX), "{note}");
    // R79: the note names every dropped variable, so the line is not repeated.
    assert!(
        !dropped_line_names(&fence.stderr, "RUSTFLAGS"),
        "{}",
        fence.stderr
    );

    config(&dir, "[build]\nrustflags = [\"--cfg\", \"needs_flag\"]\n");
    commit(&dir);
    let fence = fence_only(&dir);
    assert!(fence.passed, "{:?}\n{}", fence.errors, fence.stderr);
    assert_eq!(
        fence.holes,
        [(
            ".cargo/config.toml".to_string(),
            0,
            "build.rustflags".to_string()
        )]
    );
}

/// `git init` and one commit of everything under `dir`.
fn commit_tree(dir: &Path) {
    sh(dir, "git", &["init", "-q"]);
    sh(dir, "git", &["add", "-A"]);
    sh(
        dir,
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
            "tree",
        ],
    );
}

/// `charpente verdict` as a user runs it.
// Drives the built binary as a user would (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn verdict() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_charpente"));
    command.arg("verdict");
    command
}

/// A PATH whose first entry holds a `cargo-mutants` stand-in, written under
/// `dir`, that answers the verdict's install probe (`cargo mutants --version`)
/// with `version_exit` and fails by name on any other call. CI installs no
/// cargo-mutants, and the tests that use it never reach a mutation run.
fn mutants_shim(dir: &Path, version_exit: i32) -> String {
    mutants_shim_listing(dir, version_exit, None)
}

/// `mutants_shim`, answering `cargo mutants --list-files` with `listing` too.
#[allow(clippy::disallowed_methods)] // test scaffolding writes the stand-in and reads PATH
fn mutants_shim_listing(dir: &Path, version_exit: i32, listing: Option<&str>) -> String {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("shim-bin");
    let list = listing.map_or(String::new(), |l| {
        format!("if [ \"$2\" = --list-files ]; then printf '%s' '{l}'; exit 0; fi\n")
    });
    write(
        &bin,
        "cargo-mutants",
        &format!(
            "#!/bin/sh\nif [ \"$2\" = --version ]; then echo 'cargo-mutants 27.1.0'; exit {version_exit}; fi\n{list}echo \"shim: this test runs no mutation, but got: cargo mutants $*\" >&2\nexit 2\n"
        ),
    );
    std::fs::set_permissions(
        bin.join("cargo-mutants"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// A fresh, empty scratch directory named for the test, by its canonical path.
#[allow(clippy::disallowed_methods)]
fn scratch(test: &str) -> Scratch {
    let dir = Scratch::new(&format!("verdict-{test}"));
    let canonical = std::fs::canonicalize(&dir).unwrap();
    dir.at(canonical)
}

#[allow(clippy::disallowed_methods)]
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn run(command: &mut Command) -> Run {
    let out = command.output().unwrap();
    let run = Run {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    };
    println!(
        "==== exit {}\n---- stdout\n{}---- stderr\n{}",
        run.code, run.stdout, run.stderr
    );
    run
}

/// A batch report as `sim_tests!` writes one: one check that failed once and
/// excused one absence in another run. Its
/// `"master_seed":"0x1"` is the stand-in's placeholder for the seed it is
/// handed, and 256 is the full count the verdict's baseline runs.
const RED_REPORT: &str = r#"{"master_seed":"0x1","runs":256,"passed":3,"failed":1,"skipped":0,"coverage":{},"missing_coverage":[],"checks":[{"check":"holds","status":"FAILED","passed":3,"failed":1,"skipped":0,"distinct_inputs":1,"drew_inputs":false,"skipped_reasons":[],"excused":[{"seed":"0x2b","ack":0,"label":"POST /x","seq":3,"missing":"row 1"}],"read_fault_state":0}],"failures":[{"check":"holds","seed":"0x2a","message":"it broke","inputs":[],"faults_off":[],"replays":0,"repro":"charpente test --sim --filter holds --seed 0x2a"}],"result":"FAILED","exit":1}"#;

/// The argument the stand-in's own `std::fs::write` needs.
const STAND_IN_ARGUMENT: &str = "a stand-in for the sim harness writes its report with std::fs";

/// A committed app whose `tests/sim.rs` (a `[[test]]` named `sim`, `harness =
/// false`) stands in for `sim_tests!`: it writes `report`, when given, where
/// CHARPENTE_SIM_REPORT_DIR points, with the seed CHARPENTE_SIM_MASTER_SEED
/// hands it in place of `"master_seed":"0x1"`, then exits `exit`. It has no
/// charpente dependency, so it builds in seconds, and a binary, so the release
/// build runs.
fn stand_in(test: &str, report: Option<&str>, exit: i32) -> Scratch {
    let dir = scratch(test).at("app");
    write(
        &dir,
        "Cargo.toml",
        "[package]\nname = \"stand-in\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[[test]]\nname = \"sim\"\nharness = false\n",
    );
    write(&dir, "src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n");
    write(
        &dir,
        "src/main.rs",
        "fn main() {\n    println!(\"{}\", stand_in::one());\n}\n",
    );
    let report = report.map_or_else(String::new, |r| {
        format!(
            "    if let Some(dir) = std::env::var_os(\"CHARPENTE_SIM_REPORT_DIR\") {{\n        std::fs::write(std::path::Path::new(&dir).join(\"stand-in.json\"), {r:?}.replace(\"\\\"master_seed\\\":\\\"0x1\\\"\", &format!(\"\\\"master_seed\\\":\\\"{{}}\\\"\", std::env::var(\"CHARPENTE_SIM_MASTER_SEED\").unwrap()))).unwrap();\n    }}\n"
        )
    });
    write(
        &dir,
        "tests/sim.rs",
        &format!("fn main() {{\n{report}    std::process::exit({exit});\n}}\n"),
    );
    write(
        &dir,
        "verdict.toml",
        &format!("[[fence]]\nat = \"tests/sim.rs\"\nwhy = \"{STAND_IN_ARGUMENT}\"\n"),
    );
    write(&dir, ".gitignore", "/target\n");
    commit(&dir);
    dir
}

#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes a stale record
fn a_run_that_cannot_start_leaves_no_record() {
    let dir = scratch("no-start");
    let out = dir.join("verdict.json");
    std::fs::write(
        &out,
        r#"{"format":1,"identity":{},"result":{"green":true,"reasons":[]}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("verdict.json.tmp"), "{").unwrap();
    std::fs::create_dir_all(dir.join("empty")).unwrap();
    let r = run(verdict()
        .arg("--dir")
        .arg(dir.join("empty"))
        .arg("--out")
        .arg(&out));
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("cargo metadata failed"), "{}", r.stderr);
    assert!(!exists(&out), "the stale green record is gone");
    assert!(
        !exists(&dir.join("verdict.json.tmp")),
        "and so is a dead run's temp file"
    );
}

/// R40: `--out` names a file the run will delete, so a file there that is not
/// a verdict record (the arguments file, a source file) is refused by name and
/// left as it was, before anything runs.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes the files it guards
fn an_out_that_is_not_a_record_is_refused_and_kept() {
    let dir = scratch("out-not-a-record");
    for (name, text) in [
        (
            "verdict.toml",
            "[[file]]\npath = \"src/main.rs\"\nwhy = \"starts the server\"\n",
        ),
        ("lib.rs", "pub fn one() -> u32 {\n    1\n}\n"),
        ("other.json", "{\"result\": {\"green\": true}}\n"),
    ] {
        let out = dir.join(name);
        std::fs::write(&out, text).unwrap();
        let r = run(verdict()
            .arg("--dir")
            .arg(dir.join("empty"))
            .arg("--out")
            .arg(&out));
        assert_eq!(r.code, 2, "{name}: {}", r.stderr);
        for want in [
            format!(
                "charpente verdict: --out {} exists and is not a verdict record",
                out.display()
            ),
            "Fix: pass --out a new path, or an earlier record's".to_string(),
        ] {
            assert!(r.stderr.contains(&want), "{name}: {want}: {}", r.stderr);
        }
        assert!(
            !r.stderr.contains("cargo metadata"),
            "{name}: refused before resolving"
        );
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            text,
            "{name} is untouched"
        );
    }
}

/// R35: a machine without cargo-mutants learns that before the fence's clippy
/// and the baseline, which take minutes, as `charpente test --mutants` does.
#[test]
fn a_machine_without_cargo_mutants_learns_that_before_anything_is_built() {
    let app = stand_in("no-mutants", Some(RED_REPORT), 1);
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 101)));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: cargo-mutants is not installed (`cargo mutants --version` exited 101)",
        "Fix: cargo install cargo-mutants --version 27.1.0 --locked",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!exists(&app.join("target")), "nothing was built");
    assert!(!exists(&out), "and no record was written");
}

#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding lists its scratch directory
fn a_master_seed_flag_is_refused_with_the_reason() {
    let dir = scratch("master-seed");
    for args in [
        &["--master-seed", "0x1"][..],
        &["--dir", ".", "--master-seed"][..],
    ] {
        let r = run(verdict().args(args).current_dir(&dir));
        assert_eq!(r.code, 2, "{args:?}");
        for want in [
            "a fresh verdict draws its own seed",
            "cannot be made green by trying seeds",
            "--check",
            "Fix: drop --master-seed",
        ] {
            assert!(r.stderr.contains(want), "{args:?} {want}: {}", r.stderr);
        }
    }
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing was written"
    );
}

#[test]
fn each_usage_error_names_the_flag_and_the_fix() {
    let usage = "usage: charpente verdict [--dir PATH] [--out FILE] [--jobs N] [--timeout SECS]\n       charpente verdict --check FILE [--dir PATH] [--jobs N] [--timeout SECS]\n       charpente verdict --fence-only [--dir PATH]   (for charpente's own tests)\n";
    for (args, want) in [
        (&["--bogus"][..], "unknown flag \"--bogus\""),
        (&["--dir"][..], "--dir needs a value"),
        (&["--jobs", "0"][..], "--jobs 0 is not a positive number"),
        (
            &["--timeout", "soon"][..],
            "--timeout soon is not a positive number",
        ),
        (
            &["--fence-only", "--out", "x"][..],
            "--fence-only takes --dir alone",
        ),
        (
            &["--check", "a.json", "--out", "b.json"][..],
            "--out is refused alongside --check",
        ),
        (&["--check"][..], "--check needs a value"),
    ] {
        let r = run(verdict().args(args));
        assert_eq!(r.code, 2, "{args:?}");
        assert!(r.stderr.contains(want), "{args:?}: {}", r.stderr);
        assert!(r.stderr.contains("Fix:"), "{args:?}: {}", r.stderr);
        assert!(r.stderr.contains(usage), "{args:?}: {}", r.stderr);
    }
}

/// A verdict on `app` with cargo's home at `<root>/home`, which the verdict
/// passes on, and the record it wrote, if any.
#[allow(clippy::disallowed_methods)] // test scaffolding removes its own record
fn judged_at_home(app: &Path, root: &Path) -> (Run, Option<Value>) {
    let out = root.join("verdict.json");
    let _ = std::fs::remove_file(&out);
    let r = run(verdict()
        .arg("--dir")
        .arg(app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(root, 0))
        .env("CARGO_HOME", root.join("home")));
    let record = out
        .is_file()
        .then(|| serde_json::from_str(&read(&out)).unwrap());
    (r, record)
}

/// The app depends on `dependency`, locked with cargo's home at `<root>/home`.
fn depend(app: &Path, root: &Path, dependency: &str) {
    edit(
        app,
        "Cargo.toml",
        "[workspace]\n",
        &format!("[dependencies]\n{dependency}\n\n[workspace]\n"),
    );
    let home = format!("CARGO_HOME={}", root.join("home").display());
    sh(app, "env", &[&home, "cargo", "generate-lockfile"]);
    commit_tree(app);
}

/// The record's one hole of kind `unmutated`, red until `[[file]] path = <its
/// file>` argues it.
fn platform_hole_until_argued(app: &Path, root: &Path) -> Value {
    let hole = |record: &Value| {
        let holes = record["holes"].as_array().unwrap();
        holes.iter().find(|h| h["kind"] == "unmutated").cloned()
    };
    let (r, record) = judged_at_home(app, root);
    let record = record.unwrap_or_else(|| panic!("{}", r.stderr));
    let found = hole(&record).expect("charpente from elsewhere is a hole");
    let file = found["file"].as_str().unwrap();
    let red = reasons(&record);
    assert!(red.iter().any(|r| r.contains(file)), "{red:?}");

    let argued = format!("\n[[file]]\npath = \"{file}\"\nwhy = \"the fork is ours\"\n");
    write(
        app,
        "verdict.toml",
        &(read(&app.join("verdict.toml")) + &argued),
    );
    commit_tree(app);
    let record = judged_at_home(app, root).1.unwrap();
    assert_eq!(hole(&record).unwrap()["argued"], "the fork is ours");
    let red = reasons(&record);
    assert!(!red.iter().any(|r| r.contains(file)), "{red:?}");
    found
}

const FORK: &str = "[package]\nname = \"charpente\"\nversion = \"0.8.2\"\nedition = \"2024\"\n";

/// A fork of charpente can hold a simulator that injects nothing and checks that pass. From a path
/// it was a hole. From git it was nothing at all: cargo names a source for it, and the record read
/// as if the platform had come from crates.io.
#[test]
fn charpente_from_anywhere_but_crates_io_is_a_hole_until_argued() {
    let app = stand_in("git-fork", Some(RED_REPORT), 1);
    let root = app.parent().unwrap().to_path_buf();
    let fork = root.join("fork");
    write(&fork, "Cargo.toml", FORK);
    write(&fork, "src/lib.rs", "");
    commit_tree(&fork);
    let url = format!("file://{}", fork.display());
    depend(&app, &root, &format!("charpente = {{ git = \"{url}\" }}"));
    let hole = platform_hole_until_argued(&app, &root);
    assert_eq!(hole["file"], format!("git+{url}"));
    let name = hole["name"].as_str().unwrap();
    assert!(
        name.starts_with("charpente, not from crates.io (commit ")
            && name.ends_with("), so no oracle of this verdict judges it"),
        "{name}"
    );
}

/// A config in cargo's home can put a vendored directory in the place of crates.io. cargo then
/// builds charpente from there and still says that it comes from crates.io.
#[test]
fn charpente_from_a_source_that_stands_in_for_crates_io_is_a_hole_until_argued() {
    let app = stand_in("vendored-fork", Some(RED_REPORT), 1);
    let root = app.parent().unwrap().to_path_buf();
    let fork = root.join("vendor/charpente");
    write(&fork, "Cargo.toml", FORK);
    write(&fork, "src/lib.rs", "");
    let sums = format!("{{\"files\":{{}},\"package\":\"{}\"}}", "0".repeat(64));
    write(&fork, ".cargo-checksum.json", &sums);
    let config = format!(
        "[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = \"{}\"\n",
        root.join("vendor").display()
    );
    write(&root, "home/config.toml", &config);
    depend(&app, &root, "charpente = \"0.8.2\"");
    let hole = platform_hole_until_argued(&app, &root);
    assert_eq!(hole["file"], "charpente-0.8.2");
    assert_eq!(
        hole["name"],
        "charpente, from a source that stands in for crates.io, so no oracle of this verdict judges it"
    );
}

/// A stand-in app that depends on `helper` from a registry of one crate, which cargo reads over
/// file://, and cargo's unpacked copy of it. `helper::N` is 1, and the app's binary prints it.
#[allow(clippy::disallowed_methods)] // test scaffolding builds a registry
fn app_on_a_registry(test: &str) -> (Scratch, PathBuf, PathBuf) {
    use sha2::Digest;
    let app = stand_in(test, Some(RED_REPORT), 1);
    let root = app.parent().unwrap().to_path_buf();
    let registry = root.join("registry");
    let manifest = "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    write(&registry, "helper-0.1.0/Cargo.toml", manifest);
    write(
        &registry,
        "helper-0.1.0/src/lib.rs",
        "pub const N: u8 = 1;\n",
    );
    let crate_file = "helper-0.1.0.crate";
    // Without it macOS's tar adds files of its own beside the package's.
    let plain = "COPYFILE_DISABLE=1";
    sh(
        &registry,
        "env",
        &[plain, "tar", "-czf", crate_file, "helper-0.1.0"],
    );
    let checksum = sha2::Sha256::digest(std::fs::read(registry.join(crate_file)).unwrap());
    let index = root.join("index");
    let dl = format!(
        "{{\"dl\":\"file://{}/{{crate}}-{{version}}.crate\"}}",
        registry.display()
    );
    write(&index, "config.json", &dl);
    let entry = format!(
        "{{\"name\":\"helper\",\"vers\":\"0.1.0\",\"deps\":[],\"cksum\":\"{checksum:x}\",\"features\":{{}},\"yanked\":false}}\n"
    );
    write(&index, "he/lp/helper", &entry);
    commit_tree(&index);
    let config = format!(
        "[registries.ours]\nindex = \"file://{}\"\n",
        index.display()
    );
    write(&root, "home/config.toml", &config);
    depend(
        &app,
        &root,
        "helper = { version = \"0.1.0\", registry = \"ours\" }",
    );
    let main = "fn main() {\n    println!(\"{} {}\", stand_in::one(), helper::N);\n}\n";
    write(&app, "src/main.rs", main);
    commit_tree(&app);
    let home = format!("CARGO_HOME={}", root.join("home").display());
    sh(&app, "env", &[&home, "cargo", "fetch", "--locked"]);
    let copies = std::fs::read_dir(root.join("home/registry/src")).unwrap();
    let copy = copies.map(|d| d.unwrap().path().join("helper-0.1.0"));
    let copy = copy.into_iter().next().unwrap();
    (app, root, copy)
}

/// cargo checks a crate's checksum when it downloads it, never again, and keeps what it compiled
/// from an edited copy after the edit is undone. So the verdict refuses before it builds anything.
#[test]
#[allow(clippy::disallowed_methods)] // the test edits cargo's copy
fn an_edited_copy_of_a_dependency_is_refused_before_the_first_build() {
    let (app, root, copy) = app_on_a_registry("edited-copy");
    let (r, record) = judged_at_home(&app, &root);
    assert!(
        record.is_some(),
        "an untouched copy is judged: {}",
        r.stderr
    );
    write(&copy, "src/lib.rs", "pub const N: u8 = 2;\n");
    let (r, record) = judged_at_home(&app, &root);
    assert_eq!((r.code, record), (2, None), "{}", r.stderr);
    let file = copy.join("src/lib.rs");
    let says = format!(
        "charpente verdict: helper 0.1.0 is not as its registry published it: {} differs. ",
        file.display()
    );
    assert!(r.stderr.contains(&says), "{}", r.stderr);
    assert!(
        r.stderr
            .contains(&format!("Fix: delete {} and ", copy.display())),
        "{}",
        r.stderr
    );
    assert!(!r.stdout.contains("verdict: the fence"), "{}", r.stdout);

    // The fix it names.
    std::fs::remove_dir_all(&copy).unwrap();
    let (r, record) = judged_at_home(&app, &root);
    assert!(record.is_some(), "{}", r.stderr);
}

/// A charpente before 0.9.0 built from an edited copy, and what it built stayed in the verdict's
/// own directory when the edit was undone. cargo calls that fresh, so a verdict that finds a
/// directory no finished run checked starts with an empty one. Seen on 0.8.2: a green record named
/// the hash of a binary that no source on the disk gives.
#[test]
#[allow(clippy::disallowed_methods)] // the test does what an older charpente did
fn what_an_older_charpente_built_from_an_edited_copy_is_not_kept() {
    let (app, root, copy) = app_on_a_registry("edited-build");
    let hash = || {
        let (r, record) = judged_at_home(&app, &root);
        let record = record.unwrap_or_else(|| panic!("{}", r.stderr));
        record["identity"]["binaries"][0]["sha256"].clone()
    };
    let published = hash();
    assert!(published.is_string(), "{published}");
    assert_eq!(hash(), published);

    let builds = app.join("target/charpente/stand-in/build");
    let build = std::fs::read_dir(builds).unwrap().next().unwrap().unwrap();
    std::fs::remove_dir_all(build.path()).unwrap();
    let lib = copy.join("src/lib.rs");
    let as_published = read(&lib);
    std::fs::write(&lib, "pub const N: u8 = 2;\n").unwrap();
    let home = format!("CARGO_HOME={}", root.join("home").display());
    let target = format!("CARGO_TARGET_DIR={}", build.path().display());
    let release = ["cargo", "build", "--release", "--locked", "--bins"];
    sh(
        &app,
        "env",
        &[&[home.as_str(), &target][..], &release].concat(),
    );
    std::fs::write(&lib, as_published).unwrap();
    assert_eq!(hash(), published);
}

/// Nothing compares a git dependency's checkout, so what a run built from one isn't kept: an edit
/// is judged while it is there, and never after it is undone.
#[test]
#[allow(clippy::disallowed_methods)] // the test edits cargo's checkout
fn what_was_built_from_an_edited_git_checkout_is_not_kept() {
    let app = stand_in("git-checkout", Some(RED_REPORT), 1);
    let root = app.parent().unwrap().to_path_buf();
    let helper = root.join("helper");
    let manifest = "[package]\nname = \"helper\"\nversion = \"0.1.0\"\nedition = \"2024\"\n";
    write(&helper, "Cargo.toml", manifest);
    write(&helper, "src/lib.rs", "pub const N: u8 = 1;\n");
    commit_tree(&helper);
    let main = "fn main() {\n    println!(\"{} {}\", stand_in::one(), helper::N);\n}\n";
    write(&app, "src/main.rs", main);
    let url = format!("file://{}", helper.display());
    depend(&app, &root, &format!("helper = {{ git = \"{url}\" }}"));
    let hash = || {
        let (r, record) = judged_at_home(&app, &root);
        let record = record.unwrap_or_else(|| panic!("{}", r.stderr));
        record["identity"]["binaries"][0]["sha256"].clone()
    };
    let published = hash();
    let only = |dir: PathBuf| {
        let mut entries = std::fs::read_dir(dir).unwrap();
        entries.next().unwrap().unwrap().path()
    };
    let lib = only(only(root.join("home/git/checkouts"))).join("src/lib.rs");
    std::fs::write(&lib, "pub const N: u8 = 2;\n").unwrap();
    // cargo reads a checkout again only in an empty directory.
    std::fs::remove_dir_all(app.join("target")).unwrap();
    assert_ne!(hash(), published, "the edit is built");
    std::fs::write(&lib, "pub const N: u8 = 1;\n").unwrap();
    assert_eq!(hash(), published);
}

/// Two verdicts of one checkout would clear each other's builds, so the second names the first.
#[test]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)] // the test stands in for a run
fn a_second_verdict_of_a_checkout_is_refused_while_one_runs() {
    let app = stand_in("two-at-once", Some(RED_REPORT), 1);
    let scratch = app.join("target/charpente/stand-in");
    std::fs::create_dir_all(&scratch).unwrap();
    let running = std::fs::File::create(scratch.join("verdict.lock")).unwrap();
    running.lock().unwrap();
    let out = app.parent().unwrap().join("verdict.json");
    let path = mutants_shim(app.parent().unwrap(), 0);
    let judge = || {
        run(verdict()
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(&out)
            .env("PATH", &path))
    };
    let r = judge();
    assert_eq!(r.code, 2, "{}", r.stderr);
    let says = "charpente verdict: another verdict is running in ";
    assert!(r.stderr.contains(says), "{}", r.stderr);
    assert!(!exists(&out));
    drop(running);
    assert_eq!(judge().code, 1);
}

/// Task 2's red arm of the full-count baseline: a sim batch that fails is a
/// red record, with no mutation run and both reasons named, and the report the
/// batch wrote is in the record whole.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding reads the binary it hashes
fn a_red_sim_batch_is_a_red_verdict_with_mutation_not_run() {
    use sha2::Digest;
    let app = stand_in("red-batch", Some(RED_REPORT), 1);
    let target = app.parent().unwrap().join("target");
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 0))
        .env("CARGO_TARGET_DIR", &target));
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value = serde_json::from_str(&read(&out)).unwrap();
    assert_eq!(record["format"], 1);
    assert_eq!(
        record["result"]["reasons"],
        serde_json::json!([
            "sim: stand-in: FAILED, 1 check(s) not ok (first: holds FAILED)",
            "mutation did not run: the sim batch it would judge against is red"
        ])
    );
    assert_eq!(record["result"]["green"], false);
    assert_eq!(record["mutation"]["ran"], false);
    assert_eq!(record["mutation"]["mutants"], serde_json::json!([]));
    let seed = record["identity"]["master_seed"]
        .as_str()
        .unwrap()
        .to_string();
    let report = RED_REPORT.replace(
        "\"master_seed\":\"0x1\"",
        &format!("\"master_seed\":\"{seed}\""),
    );
    assert_eq!(
        record["sim"],
        serde_json::json!([{ "package": "stand-in", "report": serde_json::from_str::<Value>(&report).unwrap() }])
    );
    // Each ambient call of the stand-in's harness is a fence hole, argued by the
    // one entry for its file and kept in the record.
    let holes = record["holes"].as_array().unwrap();
    let mut called = Vec::new();
    for h in holes {
        assert_eq!(
            (&h["kind"], &h["file"], &h["argued"]),
            (
                &Value::from("fence"),
                &Value::from("tests/sim.rs"),
                &Value::from(STAND_IN_ARGUMENT)
            )
        );
        called.push(h["name"].as_str().unwrap());
    }
    assert_eq!(
        called,
        [
            "std::env::var_os",
            "std::env::var",
            "std::fs::write",
            "std::process::exit"
        ]
    );
    assert_eq!(record["arguments"][0]["table"], "fence");
    assert_eq!(record["clippy"]["passed"], true);
    // A: an inherited CARGO_TARGET_DIR never reaches the build, and the report
    // says so; R56: the build is the verdict's own, under cargo's target.
    assert!(!exists(&target), "nothing built in the inherited target");
    assert!(
        dropped_line_names(&r.stdout, "CARGO_TARGET_DIR"),
        "{}",
        r.stdout
    );
    let bin = std::fs::read(own_build(&app.join("target"), &app).join("release/stand-in")).unwrap();
    assert_eq!(
        record["identity"]["binaries"],
        serde_json::json!([{ "package": "stand-in", "name": "stand-in", "sha256": format!("{:x}", sha2::Sha256::digest(&bin)) }])
    );
    for want in [
        "  check holds FAILED (3 passed, 1 failed, 0 skipped, 1 excused)".to_string(),
        "    first failure, seed 0x2a: it broke".to_string(),
        // R39: the whole batch again, on its count; `--filter` would draw
        // other seeds for every check but the first.
        format!(
            "    shrink it: charpente test --sim --dir {} --master-seed {seed}\n",
            app.display()
        ),
        "mutation: not run, since the sim batch it would judge against is red".to_string(),
        format!("  fence tests/sim.rs:3 std::fs::write: argued: {STAND_IN_ARGUMENT}"),
        "verdict: RED, 2 reasons:".to_string(),
    ] {
        assert!(r.stdout.contains(&want), "{want}\nnot in\n{}", r.stdout);
    }
    assert!(
        r.stdout.ends_with(&format!(
            "record: {}\ncharpente verdict --check {} --dir {}\n",
            out.display(),
            out.display(),
            app.display()
        )),
        "{}",
        r.stdout
    );
}

/// A unit test that fails does not stop the baseline before the sim batch
/// runs: the batch's report is in the record, and the reason names a test
/// outside it, not the batch.
#[test]
fn a_failing_unit_test_is_red_and_the_sim_batch_still_reports() {
    let green = RED_REPORT
        .replace(
            "\"status\":\"FAILED\",\"passed\":3,\"failed\":1",
            "\"status\":\"ok\",\"passed\":4,\"failed\":0",
        )
        .replace(
            "\"result\":\"FAILED\",\"exit\":1",
            "\"result\":\"ok\",\"exit\":0",
        );
    assert_ne!(green, RED_REPORT);
    let app = stand_in("unit-red", Some(&green), 0);
    edit(
        &app,
        "src/lib.rs",
        "    1\n}\n",
        "    1\n}\n\n#[test]\nfn one_is_two() {\n    assert_eq!(one(), 2);\n}\n",
    );
    commit(&app);
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value = serde_json::from_str(&read(&out)).unwrap();
    assert_eq!(
        record["sim"][0]["report"]["exit"], 0,
        "the batch ran and wrote its report"
    );
    assert_eq!(
        record["result"]["reasons"],
        serde_json::json!([
            "mutation did not run: a test of stand-in outside the sim batch failed at the full count, and the mutation run judges against every test of the app"
        ])
    );
}

/// `report` with its one check, `holds`, having read fault state itself in
/// `runs` runs, as `sim_tests!` reports one whose check reads `sim.coverage()`.
fn reading(report: &str, runs: u64) -> String {
    let none = "\"read_fault_state\":0}";
    assert_eq!(report.matches(none).count(), 1, "{report}");
    report.replacen(none, &format!("\"read_fault_state\":{runs}}}"), 1)
}

/// The red reason for check `check` of package `package` reading fault state
/// unargued (spec §7's accounting).
fn fault_read_reason(package: &str, check: &str) -> String {
    format!(
        "faultread {package}:0 {check}: unargued: argue it in verdict.toml with [[fault_read]] check = \"{check}\" and a why, or close it: the check reads fault state itself, so move that read into the check's require: list, or let the platform answer it (excuse_absence for an absence of an acked write, durable_refusal or boot_through_fallout for a refused boot, clock_fallout for a clock refusal, durable_jobs_or_give_up for a call that reached a remote with no durable job)"
    )
}

/// Spec §7's accounting: a check that read fault state in any of its runs is
/// a `faultread` hole named by the check, at its package, line 0, red until
/// `[[fault_read]]` argues it. The read sits behind a guard, so a fresh seed
/// may take it in no run: the entry then argues nothing and is still no
/// reason, since its check is in the batch. An entry naming a check no batch
/// has goes stale by name. The batch is red, so the record is written without
/// a mutation run; `a_check_that_reads_fault_state_is_green_once_argued` runs
/// one.
#[test]
fn a_check_that_reads_fault_state_is_a_hole_named_by_the_check() {
    let report = reading(RED_REPORT, 7);
    assert!(
        report.contains("\"missing\":\"row 1\"}],\"read_fault_state\":7}],\"failures\""),
        "{report}"
    );
    let app = stand_in("fault-read", Some(&report), 1);
    let out = app.parent().unwrap().join("verdict.json");
    let judge = || {
        let r = run(verdict()
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(&out)
            .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
        assert_eq!(r.code, 1, "{}", r.stderr);
        let record: Value = serde_json::from_str(&read(&out)).unwrap();
        (record, r.stdout)
    };
    let red = [
        "sim: stand-in: FAILED, 1 check(s) not ok (first: holds FAILED)".to_string(),
        "mutation did not run: the sim batch it would judge against is red".to_string(),
    ];

    let (record, stdout) = judge();
    assert_eq!(
        record["sim"][0]["report"]["checks"][0]["read_fault_state"],
        7
    );
    let fault_reads: Vec<&Value> = record["holes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == "faultread")
        .collect();
    assert_eq!(
        fault_reads,
        [
            &serde_json::json!({ "kind": "faultread", "file": "stand-in", "line": 0, "name": "holds", "argued": null })
        ]
    );
    let mut want = red.to_vec();
    want.push(fault_read_reason("stand-in", "holds"));
    assert_eq!(reasons(&record), want);
    assert!(
        stdout.contains("  faultread stand-in:0 holds: UNARGUED\n"),
        "{stdout}"
    );

    let why = "holds reads the clock axes' keys until its rewrite";
    let base_arguments = read(&app.join("verdict.toml"));
    write(
        &app,
        "verdict.toml",
        &format!("{base_arguments}\n[[fault_read]]\ncheck = \"holds\"\nwhy = \"{why}\"\n"),
    );
    commit(&app);
    let (record, stdout) = judge();
    assert_eq!(reasons(&record), red, "argued, the hole is no reason");
    let hole = record["holes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["kind"] == "faultread")
        .unwrap();
    assert_eq!(hole["argued"], why, "and it stays in the record");
    assert!(
        record["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["table"] == "fault_read" && a["key"] == "holds" && a["why"] == why),
        "{}",
        record["arguments"]
    );
    assert!(
        stdout.contains(&format!("  faultread stand-in:0 holds: argued: {why}\n")),
        "{stdout}"
    );

    // A seed on which the guarded read never ran: no hole, and the entry for
    // a check the batch has is no reason.
    edit(
        &app,
        "tests/sim.rs",
        "\\\"read_fault_state\\\":7",
        "\\\"read_fault_state\\\":0",
    );
    commit(&app);
    let (record, _) = judge();
    assert_eq!(
        record["sim"][0]["report"]["checks"][0]["read_fault_state"],
        0
    );
    assert!(
        !record["holes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["kind"] == "faultread"),
        "{}",
        record["holes"]
    );
    assert_eq!(reasons(&record), red, "an entry for an unread check holds");
    assert!(
        record["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["table"] == "fault_read" && a["key"] == "holds"),
        "and it is still in the record: {}",
        record["arguments"]
    );

    write(
        &app,
        "verdict.toml",
        &format!(
            "{base_arguments}\n[[fault_read]]\ncheck = \"holds\"\nwhy = \"{why}\"\n\n[[fault_read]]\ncheck = \"nope\"\nwhy = \"no such check\"\n"
        ),
    );
    commit(&app);
    let (record, _) = judge();
    let mut want = red.to_vec();
    want.push(
        "verdict.toml: [[fault_read]] \"nope\" argues a hole this run did not find: delete the entry"
            .to_string(),
    );
    assert_eq!(reasons(&record), want);
}

/// A report whose check carries no `read_fault_state` (a harness from before
/// the count) is refused by name, never read as a check that read nothing.
#[test]
fn a_report_without_read_fault_state_is_refused_by_name() {
    let report = RED_REPORT.replacen(",\"read_fault_state\":0", "", 1);
    assert_ne!(report, RED_REPORT);
    let app = stand_in("no-count", Some(&report), 1);
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert_eq!(r.code, 2, "{}", r.stderr);
    let want = format!(
        "charpente verdict: {} reports check \"holds\" with no `read_fault_state`, so the record could not say whether that check read fault state itself, and a read would go unnamed. Fix: build stand-in against charpente-sim {}, whose batch counts it for every check.",
        app.join("target/charpente/stand-in/sim-reports/stand-in.json")
            .display(),
        env!("CARGO_PKG_VERSION")
    );
    assert!(r.stderr.contains(&want), "{want}\nnot in\n{}", r.stderr);
    assert!(!exists(&out), "no record");
}

/// A table `verdict.toml` does not read is refused, naming the five it does.
#[test]
fn an_unknown_arguments_table_names_the_five() {
    let app = stand_in("unknown-table", Some(RED_REPORT), 1);
    write(
        &app,
        "verdict.toml",
        "[[faultread]]\ncheck = \"holds\"\nwhy = \"w\"\n",
    );
    commit(&app);
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(app.parent().unwrap().join("verdict.json"))
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr.contains(
            "fix: it reads five tables, [[untested]], [[survivor]], [[fence]], [[file]] and [[fault_read]], each entry a [[table]] line with its key and its why on the lines under it"
        ),
        "{}",
        r.stderr
    );
}

/// The same hole end to end with a mutation run: red with that one reason,
/// green once argued, and still green on a seed that never took the read. The
/// stand-in tests nothing, so its own source files are argued whole.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in three times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_check_that_reads_fault_state_is_green"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn a_check_that_reads_fault_state_is_green_once_argued() {
    let _serial = serial();
    let app = stand_in("fault-read-green", Some(&reading(GREEN_REPORT, 256)), 0);
    let mut arguments = read(&app.join("verdict.toml"));
    for file in ["src/lib.rs", "src/main.rs"] {
        arguments.push_str(&format!(
            "\n[[file]]\npath = \"{file}\"\nwhy = \"the stand-in tests nothing\"\n"
        ));
    }
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, record, _) = verdict_of(&app);
    assert_eq!(code, 1);
    assert_eq!(record["mutation"]["ran"], true);
    assert_eq!(
        reasons(&record),
        [fault_read_reason("stand-in", "holds")],
        "the read is the one reason"
    );

    arguments
        .push_str("\n[[fault_read]]\ncheck = \"holds\"\nwhy = \"argued while it is rewritten\"\n");
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!((code, reasons(&record)), (0, Vec::<String>::new()));
    assert!(stdout.contains("verdict: GREEN\n"), "{stdout}");

    edit(
        &app,
        "tests/sim.rs",
        "\\\"read_fault_state\\\":256",
        "\\\"read_fault_state\\\":0",
    );
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (0, Vec::<String>::new()),
        "a seed that never read keeps the argued app green"
    );
    assert!(stdout.contains("verdict: GREEN\n"), "{stdout}");
}

/// The unmutated tests can turn red between the passes, and then every mutant
/// pass 2 judges fails its tests whatever it changed. Here pass 1's mutant of
/// `tidy` leaves a file that fails the app's test from then on, after pass 1
/// has missed `unread`'s mutants, which no test can catch. Pass 2's own run of
/// the unmutated tests is what sees it: without it both would read as caught,
/// and the verdict would be GREEN over a function nothing tests.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in: \
            cargo test -p charpente-cli --test verdict -- --ignored tests_that_turn_red_between_the_passes"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn tests_that_turn_red_between_the_passes_are_a_refusal_and_never_green() {
    let _serial = serial();
    let app = stand_in("red-between", Some(GREEN_REPORT), 0);
    let left = app.parent().unwrap().join("left-behind");
    // Mutated in this order, so `unread` is judged while the tests still pass.
    write(
        &app,
        "src/lib.rs",
        "pub fn unread() -> u32 {\n    7\n}\n\npub fn tidy(left: &std::path::Path) {\n    let _ = std::fs::remove_file(left);\n}\n",
    );
    edit(&app, "src/main.rs", "stand_in::one()", "stand_in::unread()");
    write(
        &app,
        "tests/tidy.rs",
        &format!(
            "#[test]\nfn what_it_writes_is_tidied() {{\n    let left = std::path::Path::new({left:?});\n    assert!(!left.exists(), \"an earlier run left it\");\n    std::fs::write(left, \"\").unwrap();\n    stand_in::tidy(left);\n    assert!(!left.exists());\n}}\n"
        ),
    );
    let mut arguments = read(&app.join("verdict.toml"));
    for file in ["src/lib.rs", "tests/tidy.rs"] {
        arguments.push_str(&format!(
            "\n[[fence]]\nat = \"{file}\"\nwhy = \"the fixture leaves a file behind\"\n"
        ));
    }
    write(&app, "verdict.toml", &arguments);
    commit(&app);

    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict().arg("--dir").arg(&app).arg("--out").arg(&out));
    let said = format!("{}{}", r.stdout, r.stderr);
    assert!(exists(&left), "`tidy`'s mutant left the file: {said}");
    assert!(
        r.stdout.contains("mutants: pass 2 of 2"),
        "pass 1 was green and left `unread` to pass 2: {said}"
    );
    assert_eq!(r.code, 2, "{said}");
    assert!(
        r.stderr
            .contains("error: the UNMUTATED baseline was not green (Failure)"),
        "{said}"
    );
    assert!(!r.stdout.contains("verdict: GREEN"), "{said}");
    assert!(!exists(&out), "a refusal leaves no record");
}

/// A batch whose one check passes exactly when `stand_in::one()` is 1.
const ONE_IS_ONE: &str = r#"fn main() {
    let (status, exit) = if stand_in::one() == 1 { ("ok", 0) } else { ("FAILED", 1) };
    let seed = std::env::var("CHARPENTE_SIM_MASTER_SEED").unwrap_or_default();
    let report = format!(
        "{{\"master_seed\":\"{seed}\",\"runs\":256,\"checks\":[{{\"check\":\"one\",\"status\":\"{status}\",\"passed\":1,\"failed\":0,\"skipped\":0,\"read_fault_state\":0}}],\"failures\":[],\"result\":\"{status}\",\"exit\":{exit}}}"
    );
    if let Some(dir) = std::env::var_os("CHARPENTE_SIM_REPORT_DIR") {
        std::fs::write(std::path::Path::new(&dir).join("stand-in.json"), report).unwrap();
    }
    std::process::exit(exit);
}
"#;

/// cargo's artifact hash does not vary by a tree's path or its bytes, so in a
/// shared target directory a build another tree left (a mutant's copy, or
/// another checkout of the same app) looks fresh to the real tree. The
/// verdict's baseline must judge the bytes on disk, never such a build: R56
/// builds in a directory keyed by the workspace root's path, which nothing
/// but a verdict of that checkout writes. The copy here passes where the real
/// source fails. Both trees share the target through an argued
/// `build.target-dir`, the one way left to share one (A), or through a
/// `build.build-dir`, which `CARGO_TARGET_DIR` alone does not move.
#[test]
fn a_build_another_tree_left_in_a_shared_target_is_never_what_the_baseline_runs() {
    for key in ["target-dir", "build-dir"] {
        the_baseline_runs_its_own_build_under_a_shared(key);
    }
}

#[allow(clippy::disallowed_methods)] // test scaffolding builds a second tree
fn the_baseline_runs_its_own_build_under_a_shared(key: &str) {
    let app = stand_in(&format!("shared-{key}"), None, 0);
    let target = app.parent().unwrap().join("target");
    write(&app, "tests/sim.rs", ONE_IS_ONE);
    edit(&app, "src/lib.rs", "    1\n", "    2\n");
    share(&app, key, &target);
    commit(&app);
    let copy = app.parent().unwrap().join("copy");
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "src/main.rs",
        "tests/sim.rs",
        ".cargo/config.toml",
    ] {
        write(&copy, file, &read(&app.join(file)));
    }
    write(&copy, "src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n");
    let build = |dir: &Path, args: &[&str]| {
        Command::new("cargo")
            .args(args)
            .current_dir(dir)
            .env("CARGO_TARGET_DIR", &target)
            .env_remove("CHARPENTE_SIM_REPORT_DIR")
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(build(&copy, &["test", "--no-run"]), Some(0));
    // The oracle can fire: plain cargo in the real tree runs the copy's build.
    assert_eq!(
        build(&app, &["test", "--test", "sim"]),
        Some(0),
        "{key}: the real source fails, so a pass here is the copy's build"
    );
    // The copy judged first, as another checkout of the app would be, into the
    // same shared target: its green batch takes its run on to the stand-in
    // cargo-mutants, so its baseline was built.
    write(&copy, "verdict.toml", &read(&app.join("verdict.toml")));
    write(&copy, ".gitignore", "/target\n");
    commit(&copy);
    let r = run(verdict()
        .arg("--dir")
        .arg(&copy)
        .arg("--out")
        .arg(app.parent().unwrap().join("copy.json"))
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert!(
        r.code == 2 && r.stderr.contains("shim: this test runs no mutation"),
        "{key}: the copy's run reached its mutation stage: {}",
        r.stderr
    );
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert_eq!(r.code, 1, "{key}: {}", r.stderr);
    let record: Value = serde_json::from_str(&read(&out)).unwrap();
    assert_eq!(
        record["result"]["reasons"],
        serde_json::json!([
            "sim: stand-in: FAILED, 1 check(s) not ok (first: one FAILED)",
            "mutation did not run: the sim batch it would judge against is red"
        ]),
        "{key}"
    );
}

/// Every cargo command of a verdict's that builds is told where, in both of
/// cargo's variables: the fence, the baseline and the release build in the
/// verdict's directory for this checkout, each mutant's copy in its own
/// `target/`. A red batch takes the run to the release build, a green one to
/// the mutation pass. A cargo command this test doesn't know fails it, so a new
/// one is sorted here before it can build where another tree does.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes the recorder and reads PATH
fn every_build_of_a_verdict_is_told_where_to_go_in_both_variables() {
    use std::os::unix::fs::PermissionsExt;
    let mut building = std::collections::BTreeSet::new();
    for (name, report, exit) in [("told-red", RED_REPORT, 1), ("told-green", GREEN_REPORT, 0)] {
        let app = stand_in(name, Some(report), exit);
        let root = app.parent().unwrap();
        let path = mutants_shim_listing(
            root,
            0,
            Some(r#"[{"package":"stand-in","path":"src/lib.rs"}]"#),
        );
        let (bin, record) = (root.join("shim-bin"), root.join("cargo-calls"));
        write(
            &bin,
            "cargo",
            &format!(
                "#!/bin/sh\necho \"$*|$CARGO_TARGET_DIR|$CARGO_BUILD_BUILD_DIR\" >> {:?}\nexec {:?} \"$@\"\n",
                record.display().to_string(),
                env!("CARGO")
            ),
        );
        std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        run(verdict()
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(root.join("verdict.json"))
            .env("PATH", path));
        let own = own_build(&app.join("target"), &app).display().to_string();
        for call in read(&record).lines() {
            let [args, target_dir, build_dir] = call.split('|').collect::<Vec<_>>()[..] else {
                panic!("{name}: {call}");
            };
            let words: Vec<&str> = args.split(' ').collect();
            let want = match words[..] {
                ["clippy" | "test" | "build", ..] => own.as_str(),
                ["mutants", "--output", ..] => "target",
                ["metadata" | "package" | "-V", ..]
                | ["mutants", "--version" | "--list-files", ..] => continue,
                _ => panic!("does `cargo {args}` build? sort it into this test"),
            };
            assert_eq!([target_dir, build_dir], [want; 2], "{name}: cargo {args}");
            building.insert(words[0].to_string());
        }
    }
    assert_eq!(
        building.iter().map(String::as_str).collect::<Vec<_>>(),
        ["build", "clippy", "mutants", "test"],
        "the two runs reach every stage that builds"
    );
}

/// An app of a few mutants. Its batch notices `one` returning another value,
/// and nothing looks at `two` or `main`. With a `key` it builds in
/// `<app>/../shared`, as other checkouts and cargo-mutants' copies of it do.
fn few_mutants(test: &str, key: Option<&str>) -> Scratch {
    let app = stand_in(test, None, 0);
    write(&app, "tests/sim.rs", ONE_IS_ONE);
    write(
        &app,
        "src/lib.rs",
        "pub fn one() -> u32 {\n    1\n}\n\npub fn two() -> u32 {\n    2\n}\n",
    );
    if let Some(key) = key {
        share(&app, key, &app.parent().unwrap().join("shared"));
    }
    commit(&app);
    app
}

/// What each pass under `out` found, by cargo-mutants' own lists: the names of
/// the mutants in `caught.txt`, `missed.txt` and so on. A pass that did not run
/// has no lists and reads as empty ones.
#[allow(clippy::disallowed_methods)] // reads cargo-mutants' lists
fn outcomes(out: &Path) -> BTreeMap<String, Vec<String>> {
    let mut found = BTreeMap::new();
    for pass in ["mutants.out.old", "mutants.out"] {
        for list in ["caught", "missed", "timeout", "unviable"] {
            let mut names: Vec<String> =
                std::fs::read_to_string(out.join(pass).join(format!("{list}.txt")))
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect();
            names.sort();
            found.insert(format!("{pass}/{list}"), names);
        }
    }
    found
}

/// The outcomes of `few_mutants` when nothing can mix up their builds: one job,
/// and no directory shared. Some mutant is caught and some is missed, so an
/// outcome taken from another mutant's build shows.
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn outcomes_alone(test: &str) -> BTreeMap<String, Vec<String>> {
    let app = few_mutants(test, None);
    mutants_over(&app, &["--jobs", "1"]);
    let out = app.join("target/charpente-mutants");
    let alone = outcomes(&out);
    assert_eq!(judged_on_another_build(&out), Vec::<String>::new());
    for list in ["mutants.out.old/caught", "mutants.out/missed"] {
        assert!(!alone[list].is_empty(), "{list}: {alone:?}");
    }
    alone
}

/// The logs of the mutants under `out`, in both passes, whose tests ran
/// without the app having been compiled for them: they judged another build.
#[allow(clippy::disallowed_methods)] // reads cargo-mutants' run record
fn judged_on_another_build(out: &Path) -> Vec<String> {
    let mut foreign = Vec::new();
    let mut seen = 0;
    for pass in ["mutants.out", "mutants.out.old"] {
        for log in std::fs::read_dir(out.join(pass).join("log")).unwrap() {
            let log = log.unwrap().path();
            seen += 1;
            if !read(&log).contains("Compiling stand-in v") {
                foreign.push(log.display().to_string());
            }
        }
    }
    let judged: usize = outcomes(out).values().map(Vec::len).sum();
    assert_eq!(
        seen,
        judged + 2,
        "a log for each mutant of a pass, and two baselines"
    );
    foreign
}

/// Jobs that wait for one another's builds in one directory take the newest for
/// their own, and a mutant that nothing notices reads as caught. So whichever
/// of cargo's keys names one directory, in the app's config or the machine's,
/// four jobs give the outcomes of one.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in four times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_verdicts_jobs_each"]
#[allow(clippy::disallowed_methods)] // removes its scratch apps
fn a_verdicts_jobs_each_judge_their_own_build_under_a_shared_directory() {
    let _serial = serial();
    let alone = outcomes_alone("jobs-verdict-alone");
    for shared in ["target-dir", "build-dir", "machine"] {
        let key = Some(shared).filter(|&key| key != "machine");
        let app = few_mutants(&format!("jobs-verdict-{shared}"), key);
        let root = app.parent().unwrap();
        let mut command = verdict();
        if key.is_none() {
            command.env("CARGO_HOME", machine_target(root));
        }
        let record = root.join("verdict.json");
        let r = run(command
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(&record)
            .args(["--jobs", "4"]));
        assert!(exists(&record), "{shared}: exit {}: {}", r.code, r.stderr);
        let target = if shared == "build-dir" {
            app.join("target")
        } else {
            root.join("shared")
        };
        let out = target.join("charpente/stand-in/mutants");
        assert_eq!(outcomes(&out), alone, "{shared}: {}", r.stdout);
        let foreign = judged_on_another_build(&out);
        assert_eq!(foreign, Vec::<String>::new(), "{shared}");
    }
}

/// `a_verdicts_jobs_each_…` for `charpente test --mutants`, whose environment
/// is the user's, so an exported `CARGO_TARGET_DIR` can name the directory too,
/// and `CARGO_MUTANTS_JOBS` the jobs.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in five times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_mutation_runs_jobs_each"]
#[allow(clippy::disallowed_methods)] // removes its scratch apps
fn a_mutation_runs_jobs_each_judge_their_own_build_under_a_shared_directory() {
    let _serial = serial();
    let alone = outcomes_alone("jobs-mutants-alone");
    let four = ["--jobs", "4"];
    for (shared, jobs) in [
        ("target-dir", &four[..]),
        ("build-dir", &four),
        ("exported", &four),
        ("exported-both", &[]),
    ] {
        let key = Some(shared).filter(|key| key.ends_with("-dir"));
        let app = few_mutants(&format!("jobs-mutants-{shared}"), key);
        let root = app.parent().unwrap();
        let dir = root.join("shared").display().to_string();
        let mut env = Vec::new();
        if key.is_none() {
            env.push(("CARGO_TARGET_DIR", dir.as_str()));
        }
        if jobs.is_empty() {
            env.push(("CARGO_MUTANTS_JOBS", "4"));
        }
        let r = mutants_over_in(&app, jobs, &env);
        let out = app.join("target/charpente-mutants");
        assert_eq!(outcomes(&out), alone, "{shared}: {}", r.stdout);
        let foreign = judged_on_another_build(&out);
        assert_eq!(foreign, Vec::<String>::new(), "{shared}");
    }
}

/// A mutation run leaves no mutant's build where the app's own `cargo test`
/// builds. That one would take it for fresh, since it is newer than the
/// sources, and judge the mutant: here a caught one, so it would fail.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in twice: \
            cargo test -p charpente-cli --test verdict -- --ignored a_mutation_run_leaves_no_mutant"]
#[allow(clippy::disallowed_methods)] // runs the user's own cargo test, removes its scratch apps
fn a_mutation_run_leaves_no_mutant_for_the_users_own_cargo_test() {
    let _serial = serial();
    for key in ["target-dir", "build-dir"] {
        let app = few_mutants(&format!("leftover-{key}"), Some(key));
        let r = mutants_over(&app, &["--re", "one.* with 0"]);
        assert!(
            r.stdout.contains("mutants: 1 total — 1 caught"),
            "{key}: the last build of the run is a caught mutant's: {}",
            r.stdout
        );
        let own = run(Command::new("cargo")
            .args(["test", "--test", "sim"])
            .current_dir(&app)
            .env_remove("CARGO_TARGET_DIR"));
        assert_eq!(own.code, 0, "{key}: the app's own tests are green");
    }
}

/// cargo-mutants 27.1.0 tests a mutant that deletes a field from a struct
/// literal with a `..base` whatever `--re` says. So a run whose `--re` matches
/// nothing else is refused, and one whose `--re` matches names the others. A
/// cargo-mutants that filters them too fails this test, and then the rule can
/// go.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in three times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_deleted_field"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn a_deleted_field_never_stands_in_for_what_re_asked_for() {
    let _serial = serial();
    let app = few_mutants("deleted-field", None);
    write(
        &app,
        "src/lib.rs",
        "#[derive(Default)]\npub struct Two {\n    pub a: u32,\n    pub b: u32,\n}\n\n\
         pub fn one() -> u32 {\n    let two = Two {\n        a: 1,\n        \
         ..Default::default()\n    };\n    two.a + two.b\n}\n",
    );
    commit(&app);
    let field = "src/lib.rs:9:9: delete field a from struct Two expression in one";
    let r = mutants_over(&app, &["--re", "no_such_function"]);
    assert_eq!(r.code, 2, "{}", r.stdout);
    assert!(
        r.stderr.contains("NOTHING --re ASKED FOR") && r.stderr.contains(field),
        "{}",
        r.stderr
    );
    let r = mutants_over(&app, &["--re", "one.* with 0"]);
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(
        r.stdout.contains("mutants: 2 total — 2 caught")
            && r.stdout.contains("  1 mutant may not be among")
            && r.stdout.contains(&format!("\n    {field}\n")),
        "{}",
        r.stdout
    );
    let r = mutants_over(&app, &["--re", "delete field a"]);
    assert_eq!(r.code, 0, "{}{}", r.stdout, r.stderr);
    assert!(!r.stdout.contains("may not be among"), "{}", r.stdout);
}

/// `charpente test --mutants` over a `few_mutants` app, with `extra`.
fn mutants_over(app: &Path, extra: &[&str]) -> Run {
    mutants_over_in(app, extra, &[])
}

/// `mutants_over` with `env` exported.
#[allow(clippy::disallowed_methods)] // drives the built binary as a user would
fn mutants_over_in(app: &Path, extra: &[&str], env: &[(&str, &str)]) -> Run {
    run(Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["test", "--mutants", "--dir"])
        .arg(app)
        .args(["--file", "src/lib.rs", "--file", "src/main.rs"])
        .args(["--test-package", "stand-in"])
        .args(extra)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_MUTANTS_JOBS")
        .envs(env.iter().copied()))
}

/// R8: a package with a sim harness whose batch wrote no report is a refusal
/// by name, never an empty sim section, and leaves no record.
#[test]
fn a_sim_harness_that_writes_no_report_is_refused_by_name() {
    let app = stand_in("no-report", None, 0);
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", mutants_shim(app.parent().unwrap(), 0)));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "stand-in has a sim harness",
        "its batch wrote no report to",
        "stand-in.json",
        "Fix: make tests/sim.rs a `charpente_sim::sim_tests!` harness",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!exists(&out));
}

/// A one-check batch that passes.
const GREEN_REPORT: &str = r#"{"master_seed":"0x1","runs":256,"checks":[{"check":"holds","status":"ok","passed":4,"failed":0,"skipped":0,"read_fault_state":0}],"failures":[],"result":"ok","exit":0}"#;

/// R38: a package whose lib and bin targets compile no file it ships, here a
/// lib at a path outside the package, leaves the mutation run nothing to
/// judge: a refusal by name, never a panic. cargo-mutants 27.1.0 walks no
/// file outside the tree (`[]`, what it prints for this app), and CI has no
/// cargo-mutants, so the stand-in answers its listing.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding moves the stand-in's source
fn a_package_that_ships_none_of_the_source_it_compiles_is_refused_by_name() {
    let app = stand_in("no-source", Some(GREEN_REPORT), 0);
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str("\n[lib]\npath = \"../shared/lib.rs\"\n");
    write(&app, "Cargo.toml", &manifest);
    write(
        app.parent().unwrap(),
        "shared/lib.rs",
        "pub fn one() -> u32 {\n    1\n}\n",
    );
    std::fs::remove_dir_all(app.join("src")).unwrap();
    commit(&app);
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict().arg("--dir").arg(&app).arg("--out").arg(&out).env(
        "PATH",
        mutants_shim_listing(app.parent().unwrap(), 0, Some("[]")),
    ));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: cargo-mutants finds no file in the lib and bin targets of stand-in that `cargo package` ships for it",
        "Fix: keep each lib and bin target's source inside its package",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!exists(&out), "no record");
}

/// R38, end to end: a lib outside `src/` (`[lib] path = "lib.rs"`), the
/// `#[path]` module it declares, and every `src/bin/*.rs` are mutated or named,
/// and a `#[cfg(test)] mod tests;` file, which no non-test build compiles, is
/// neither. The stand-in batch tests nothing, so every mutant survives.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in: \
            cargo test -p charpente-cli --test verdict -- --ignored code_outside_src"]
#[allow(clippy::disallowed_methods)] // test scaffolding moves the lib and removes its scratch app
fn code_outside_src_is_mutated_and_a_test_module_is_not() {
    let _serial = serial();
    let app = stand_in("outside-src", Some(GREEN_REPORT), 0);
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str("\n[lib]\npath = \"lib.rs\"\n");
    write(&app, "Cargo.toml", &manifest);
    write(
        &app,
        "lib.rs",
        "#[path = \"gen/extra.rs\"]\nmod extra;\n\npub fn double(x: u32) -> u32 {\n    extra::two() * x\n}\n",
    );
    write(&app, "gen/extra.rs", "pub fn two() -> u32 {\n    2\n}\n");
    write(
        &app,
        "src/main.rs",
        "#[cfg(test)]\nmod tests;\n\nfn main() {\n    println!(\"{}\", stand_in::double(2));\n}\n",
    );
    write(
        &app,
        "src/tests.rs",
        "fn helper() -> u32 {\n    1\n}\n\n#[test]\nfn helps() {\n    assert_eq!(helper(), 1);\n}\n",
    );
    write(
        &app,
        "src/bin/tool.rs",
        "fn main() {\n    println!(\"{}\", tool());\n}\n\nfn tool() -> u32 {\n    7\n}\n",
    );
    std::fs::remove_file(app.join("src/lib.rs")).unwrap();
    commit(&app);
    let (_, record, stdout) = verdict_of(&app);
    let named = |file: &str| {
        let in_mutants = record["mutation"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"].as_str().unwrap().starts_with(&format!("{file}:")));
        let in_holes = record["holes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["file"] == file);
        in_mutants || in_holes
    };
    for file in ["lib.rs", "gen/extra.rs", "src/main.rs", "src/bin/tool.rs"] {
        assert!(named(file), "{file} is judged or named:\n{stdout}");
    }
    assert!(
        record["mutation"]["mutants"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["name"].as_str().unwrap().starts_with("lib.rs:")
                && m["name"].as_str().unwrap().contains("double")),
        "the lib's function is mutated:\n{stdout}"
    );
    assert!(
        stdout.contains("survivor lib.rs:"),
        "and its surviving mutant is listed:\n{stdout}"
    );
    assert!(!named("src/tests.rs"), "a test module is not:\n{stdout}");
}

/// R42: the mutated set is cargo-mutants' own file walk, in its own spelling,
/// so `#[path = "../gen/extra.rs"]` from `src/lib.rs` is mutated. A build
/// script, its `#[path]` helper and the files it watches (one a template that
/// is not Rust) are in no lib or bin unit and give no hole, nor block the run;
/// a `#[cfg(test)]` module's file gives none either. An `include!`d file, which
/// the lib compiles and cargo-mutants never walks, is named as such.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in: \
            cargo test -p charpente-cli --test verdict -- --ignored cargo_mutants_own_files"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn cargo_mutants_own_files_are_judged_and_every_other_compiled_file_shows() {
    let _serial = serial();
    let app = stand_in("own-files", Some(GREEN_REPORT), 0);
    write(
        &app,
        "build.rs",
        "#[path = \"buildhelp/h.rs\"]\nmod h;\n\nfn main() {\n    h::say();\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    println!(\"cargo:rerun-if-changed=src/watched.rs\");\n    println!(\"cargo:rerun-if-changed=templates/route.rs\");\n}\n",
    );
    write(&app, "buildhelp/h.rs", "pub fn say() {}\n");
    write(&app, "src/watched.rs", "fn watched() -> u32 {\n    5\n}\n");
    write(
        &app,
        "templates/route.rs",
        "pub fn {{name}}() -> u32 {\n    {{value}}\n}\n",
    );
    write(
        &app,
        "src/lib.rs",
        "#[path = \"../gen/extra.rs\"]\nmod extra;\ninclude!(\"inc.rs\");\n#[cfg(test)]\nmod tests;\n\npub fn one() -> u32 {\n    extra::two() - 1 + inc()\n}\n",
    );
    write(&app, "gen/extra.rs", "pub fn two() -> u32 {\n    2\n}\n");
    write(&app, "src/inc.rs", "fn inc() -> u32 {\n    0\n}\n");
    write(
        &app,
        "src/tests.rs",
        "fn helper() -> u32 {\n    1\n}\n\n#[test]\nfn helps() {\n    assert_eq!(helper(), 1);\n}\n",
    );
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str(
        "\n[[fence]]\nat = \"build.rs\"\nwhy = \"the build script only watches files\"\n",
    );
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(code, 1, "{stdout}");
    let mutants: Vec<&str> = record["mutation"]["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert!(
        mutants
            .iter()
            .any(|m| m.starts_with("src/../gen/extra.rs:") && m.contains("two")),
        "the `..` module is mutated, in cargo-mutants' spelling: {mutants:?}"
    );
    let holes = record["holes"].as_array().unwrap();
    assert!(
        holes.iter().any(|h| h["kind"] == "unmutated"
            && h["file"] == "src/inc.rs"
            && h["line"] == 0
            && h["name"] == "compiled but cargo-mutants does not mutate it"),
        "the include!d file is named:\n{stdout}"
    );
    for file in [
        "buildhelp/h.rs",
        "src/watched.rs",
        "templates/route.rs",
        "src/tests.rs",
        "gen/extra.rs",
    ] {
        assert!(
            !holes.iter().any(|h| h["file"] == file),
            "{file} gives no hole:\n{stdout}"
        );
    }
    let build_rs: Vec<&Value> = holes.iter().filter(|h| h["file"] == "build.rs").collect();
    assert_eq!(build_rs.len(), 1, "only its fence hole:\n{stdout}");
    assert_eq!(build_rs[0]["kind"], "fence");
    assert!(
        !holes
            .iter()
            .any(|h| h["kind"] == "unmutated" && h["name"] == "two"),
        "two is judged, not unmutated:\n{stdout}"
    );
}

/// R43: a file the lib compiles that cargo-mutants never walks is a hole
/// whatever its name: code `include!`d from `gen/table.in` (an untested `tax`)
/// is red until argued, and so is a data file read by `include_str!`, which a
/// `[[file]]` entry with a why argues. R72, R73: the `include!` call, where an
/// item goes, is a hole of its own; the `include_str!` in a const initialiser
/// is judged by its input, and is none.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in twice: \
            cargo test -p charpente-cli --test verdict -- --ignored an_included_file"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn an_included_file_of_any_name_is_a_hole_until_argued() {
    let _serial = serial();
    let app = stand_in("included", Some(GREEN_REPORT), 0);
    write(
        &app,
        "src/lib.rs",
        "include!(\"../gen/table.in\");\n\npub const SCHEMA: &str = include_str!(\"schema.sql\");\n\npub fn one() -> u32 {\n    1\n}\n\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn one_is_one() {\n        assert_eq!(super::one(), 1);\n    }\n}\n",
    );
    write(
        &app,
        "gen/table.in",
        "pub fn tax(x: u32) -> u32 {\n    x * 3\n}\n",
    );
    write(&app, "src/schema.sql", "create table notes (body text);\n");
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str("\n[[file]]\npath = \"src/main.rs\"\nwhy = \"prints the lib's value\"\n");
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let unwalked = |file: &str| {
        let name = "compiled but cargo-mutants does not mutate it";
        unargued(
            &format!("unmutated {file}:0 {name}"),
            &format!(r#"[[untested]] function = "{file}: {name}""#),
        )
    };
    let include = unargued(
        "unmutated src/lib.rs:1 include!",
        r#"[[untested]] function = "src/lib.rs: include!""#,
    );
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (
            1,
            vec![
                unwalked("gen/table.in"),
                include.clone(),
                unwalked("src/schema.sql")
            ]
        ),
        "{stdout}"
    );

    let why = "the schema the store is created with; the sim reads every row it defines";
    arguments.push_str(&format!(
        "\n[[file]]\npath = \"src/schema.sql\"\nwhy = {why:?}\n"
    ));
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (1, vec![unwalked("gen/table.in"), include]),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "  unmutated src/schema.sql:0 compiled but cargo-mutants does not mutate it: argued: {why}\n"
        )),
        "{stdout}"
    );
}

/// R42 (N1): `build.dep-info-basedir`, in a cargo config or inherited from
/// the environment, rewrites cargo's own dep-info and nothing the verdict reads:
/// the record's reasons, the lib's survivors among them, are the same.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in three times: \
            cargo test -p charpente-cli --test verdict -- --ignored dep_info_basedir"]
#[allow(clippy::disallowed_methods)] // test scaffolding drops the config and removes its scratch app
fn dep_info_basedir_changes_nothing_the_verdict_judges() {
    let _serial = serial();
    let app = stand_in("basedir", Some(GREEN_REPORT), 0);
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str("\n[[file]]\npath = \"src/main.rs\"\nwhy = \"prints the lib's value\"\n");
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, plain, _) = verdict_of(&app);
    assert_eq!(code, 1);
    let want = reasons(&plain);
    assert!(
        !want.is_empty() && want.iter().all(|r| r.starts_with("survivor src/lib.rs:")),
        "the lib's survivors: {want:?}"
    );
    write(
        &app,
        ".cargo/config.toml",
        "[build]\ndep-info-basedir = \"src\"\n",
    );
    write(
        &app,
        "verdict.toml",
        &format!(
            "{arguments}\n[[fence]]\nat = \".cargo/config.toml\"\nwhy = \"dep-info-basedir rewrites cargo's dep-info alone\"\n"
        ),
    );
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (1, want.clone()),
        "config: {stdout}"
    );
    std::fs::remove_dir_all(app.join(".cargo")).unwrap();
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let base = app.join("src");
    let (code, record, stdout) = verdict_with(
        &app,
        &[("CARGO_BUILD_DEP_INFO_BASEDIR", base.to_str().unwrap())],
    );
    assert_eq!((code, reasons(&record)), (1, want), "environment: {stdout}");
}

/// The ignored tests each run cargo-mutants, whose jobs and builds would
/// contend for the machine, and the timing a mutant's timeout is derived from
/// with them. Each holds this for its whole body; a poisoned lock is taken
/// anyway, so one failure does not turn the rest red.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// `charpente new <name>`, built against this workspace (`[patch.crates-io]`
/// with absolute paths) on the workspace's Cargo.lock, with `cargo update -w`
/// adding the scaffold's own entry so the verdict's `--locked` builds accept
/// it, and committed (R20); it ships its own verdict.toml, and gains the
/// arguments for charpente's own crates it builds from this checkout (R66).
#[allow(clippy::disallowed_methods)] // test scaffolding rewrites the scaffold
fn patched_scaffold(name: &str) -> Scratch {
    let dir = scratch(name);
    let r = run(Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["new", name])
        .current_dir(&dir));
    assert_eq!(r.code, 0, "{}", r.stderr);
    let app = dir.at(name);
    let ws = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str(&format!(
        "\n[patch.crates-io]\ncharpente = {{ path = {:?} }}\ncharpente-sim = {{ path = {:?} }}\n",
        ws.join("crates/charpente"),
        ws.join("crates/charpente-sim")
    ));
    write(&app, "Cargo.toml", &manifest);
    let mut arguments = read(&app.join("verdict.toml"));
    for krate in [
        "charpente",
        "charpente-core",
        "charpente-macros",
        "charpente-sim",
    ] {
        arguments.push_str(&format!(
            "\n[[file]]\npath = {:?}\nwhy = \"charpente's own crate from this checkout, judged by charpente's own suites\"\n",
            relative(&app, &ws.join("crates").join(krate))
        ));
    }
    write(&app, "verdict.toml", &arguments);
    std::fs::copy(ws.join("Cargo.lock"), app.join("Cargo.lock")).unwrap();
    sh(&app, "cargo", &["update", "-w", "--offline"]);
    commit(&app);
    app
}

/// `path` relative to `root`, climbing with `..`, as the verdict names a
/// directory outside the workspace root.
fn relative(root: &Path, path: &Path) -> String {
    let common = root
        .components()
        .zip(path.components())
        .take_while(|(a, b)| a == b)
        .count();
    let up = root.components().count() - common;
    let rel: PathBuf = std::iter::repeat_n(std::path::Component::ParentDir, up)
        .chain(path.components().skip(common))
        .collect();
    rel.display().to_string()
}

/// An app's own `.cargo/config.toml` pointing its builds at `target`, argued.
fn share_target(app: &Path, target: &Path) {
    share(app, "target-dir", target);
}

/// A `CARGO_HOME` in `root` whose config sets `build.target-dir` to
/// `<root>/shared`.
fn machine_target(root: &Path) -> PathBuf {
    let home = root.join("home");
    let shared = root.join("shared").display().to_string();
    write(
        &home,
        "config.toml",
        &format!("[build]\ntarget-dir = {shared:?}\n"),
    );
    home
}

/// `share_target` by `key`, cargo's `build.target-dir` or `build.build-dir`.
fn share(app: &Path, key: &str, dir: &Path) {
    write(
        app,
        ".cargo/config.toml",
        &format!("[build]\n{key} = {:?}\n", dir.display().to_string()),
    );
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str(
        "\n[[fence]]\nat = \".cargo/config.toml\"\nwhy = \"a target directory shared with another tree\"\n",
    );
    write(app, "verdict.toml", &arguments);
}

/// A verdict over `app` into `<app>/../verdict.json`: its exit, its record and
/// its stdout.
fn verdict_of(app: &Path) -> (i32, Value, String) {
    verdict_with(app, &[])
}

/// `verdict_of` with `env` set on the verdict.
fn verdict_with(app: &Path, env: &[(&str, &str)]) -> (i32, Value, String) {
    let out = app.parent().unwrap().join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(app)
        .arg("--out")
        .arg(&out)
        .envs(env.iter().copied()));
    assert!(r.code == 0 || r.code == 1, "the verdict ran: {}", r.stderr);
    (r.code, serde_json::from_str(&read(&out)).unwrap(), r.stdout)
}

fn reasons(record: &Value) -> Vec<String> {
    record["result"]["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r.as_str().unwrap().to_string())
        .collect()
}

/// The red reason for the unargued hole `hole` (`<kind> <file>:<line>
/// <name>`), naming `entry`, the `verdict.toml` entry that argues it.
fn unargued(hole: &str, entry: &str) -> String {
    format!("{hole}: unargued: argue it in verdict.toml with {entry} and a why, or close it")
}

/// Spec §6: a surviving mutant is red until `verdict.toml` argues it, and an
/// argument whose hole is gone fails the run by name. The property deleted is
/// the scaffold's echo check, the one that catches `Echo::run` doing nothing
/// (`tests/new.rs`'s `deleting_the_scaffolds_enqueue_…`); the survivor's name
/// is read from the record (R5).
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a scaffold three times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_planted_survivor"]
#[allow(clippy::disallowed_methods)] // test scaffolding removes its scratch scaffold
fn a_planted_survivor_is_red_until_argued_and_its_argument_goes_stale_when_fixed() {
    let _serial = serial();
    let app = patched_scaffold("survivor");
    let original = read(&app.join("tests/sim.rs"));
    let check = "acked_post_implies_the_echo_after_recovery";
    edit(
        &app,
        "tests/sim.rs",
        &format!("    {check} require [\"restart\"],\n"),
        "",
    );
    edit(
        &app,
        "tests/sim.rs",
        &format!("fn {check}("),
        &format!("#[allow(dead_code)] // taken out of the batch\nfn {check}("),
    );
    commit(&app);
    let (code, record, _) = verdict_of(&app);
    assert_eq!(code, 1);
    let survivors: Vec<&Value> = record["holes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h["kind"] == "survivor" && h["file"] != "src/main.rs")
        .collect();
    assert_eq!(survivors.len(), 1, "{:?}", record["holes"]);
    let (file, line, name) = (
        survivors[0]["file"].as_str().unwrap(),
        &survivors[0]["line"],
        survivors[0]["name"].as_str().unwrap().to_string(),
    );
    println!("the planted survivor: {name}");
    assert_eq!(file, "src/lib.rs");
    assert_eq!(
        reasons(&record),
        [unargued(
            &format!("survivor {file}:{line} {name}"),
            &format!("[[survivor]] mutant = {}", Value::from(name.as_str()))
        )],
        "the scaffold is otherwise green"
    );

    let why = "the echo check is out of the batch while it is rewritten";
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str(&format!(
        "\n[[survivor]]\nmutant = {name:?}\nwhy = {why:?}\n"
    ));
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!((code, reasons(&record)), (0, Vec::<String>::new()));
    assert_eq!(record["result"]["green"], true);
    let argued = record["holes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["name"] == name.as_str())
        .unwrap();
    assert_eq!(
        argued["argued"], why,
        "the argued hole is still in the record"
    );
    assert!(
        record["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["table"] == "survivor" && a["key"] == name.as_str() && a["why"] == why)
    );
    assert!(stdout.contains("verdict: GREEN\n"), "{stdout}");

    write(&app, "tests/sim.rs", &original);
    commit(&app);
    let (code, record, _) = verdict_of(&app);
    assert_eq!(code, 1);
    assert_eq!(
        reasons(&record),
        [format!(
            "verdict.toml: [[survivor]] \"{name}\" argues a hole this run did not find: delete the entry"
        )]
    );
}

/// cargo-mutants makes no mutant of a method named `new` that returns `Self`,
/// so a constructor's validation is invisible to the mutation run: the verdict
/// names it as unmutated, at its line, and is red until it is argued.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a scaffold: \
            cargo test -p charpente-cli --test verdict -- --ignored a_constructor"]
#[allow(clippy::disallowed_methods)] // test scaffolding removes its scratch scaffold
fn a_constructor_is_unmutated_and_named() {
    let _serial = serial();
    let app = patched_scaffold("ctor");
    edit(
        &app,
        "src/lib.rs",
        "/// The POST body.",
        "impl Note {\n    /// A note as `add_note` stores it: never with an empty body.\n    pub fn new(id: Id<Note>, body: String) -> Self {\n        assert!(!body.is_empty(), \"a note has a body\");\n        Note {\n            id,\n            body,\n            echoed: false,\n        }\n    }\n}\n\n/// The POST body.",
    );
    edit(
        &app,
        "src/lib.rs",
        "    tx.put(&Note {\n        id,\n        body: body.body,\n        echoed: false,\n    });\n",
        "    tx.put(&Note::new(id, body.body));\n",
    );
    commit(&app);
    let line = read(&app.join("src/lib.rs"))
        .lines()
        .position(|l| l.starts_with("    pub fn new("))
        .unwrap()
        + 1;
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(code, 1);
    assert_eq!(
        reasons(&record),
        [unargued(
            &format!("unmutated src/lib.rs:{line} Note::new"),
            r#"[[untested]] function = "src/lib.rs: Note::new""#
        )]
    );
    assert!(
        stdout.contains(&format!(
            "  unmutated src/lib.rs:{line} Note::new: UNARGUED\n"
        )),
        "{stdout}"
    );
}

/// `--check` reads the record before anything else, so these need no app.
fn check_of(dir: &Path, file: &Path) -> Run {
    run(verdict().arg("--check").arg(file).current_dir(dir))
}

#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes a record of another format
fn a_record_of_another_format_is_refused_naming_the_one_read() {
    let dir = scratch("check-format");
    let file = dir.join("verdict.json");
    std::fs::write(&file, r#"{"format":2,"identity":{}}"#).unwrap();
    let r = check_of(&dir, &file);
    assert_eq!(r.code, 2, "{}", r.stderr);
    let want = format!(
        "--check: {} is format 2; this charpente reads format 1",
        file.display()
    );
    assert!(r.stderr.contains(&want), "{}", r.stderr);
}

#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes records that do not parse
fn a_record_that_does_not_parse_is_refused() {
    let dir = scratch("check-parse");
    let file = dir.join("verdict.json");
    for (text, why) in [
        ("{ not json", "it does not parse"),
        ("{}", "it has no \"format\" number"),
        (r#"{"format":1}"#, "its fields do not read"),
    ] {
        std::fs::write(&file, text).unwrap();
        let r = check_of(&dir, &file);
        assert_eq!(r.code, 2, "{text}: {}", r.stderr);
        for want in [
            "--check:",
            "is not a verdict record",
            why,
            "Fix: pass the JSON file",
        ] {
            assert!(r.stderr.contains(want), "{text}: {want}: {}", r.stderr);
        }
    }
    let r = check_of(&dir, &dir.join("absent.json"));
    assert_eq!(r.code, 2);
    assert!(r.stderr.contains("--check: cannot read"), "{}", r.stderr);
}

#[test]
fn a_check_refuses_out_because_it_writes_no_record() {
    let dir = scratch("check-out");
    let r = run(verdict()
        .args(["--check", "a.json", "--out", "b.json"])
        .current_dir(&dir));
    assert_eq!(r.code, 2);
    for want in [
        "--out is refused alongside --check",
        "writes no record of its own",
        "Fix: drop --out",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
}

/// The record a `--check` reads may sit in the package, tracked: the re-run's
/// source hash excludes that path as the original run excluded its `--out`, so
/// committing the record never moves the hash it is checked against. A red
/// stand-in verdict records without a mutation run, so this needs no
/// cargo-mutants; the refusal for a changed byte is the same call, `source`.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding edits and commits the stand-in
fn a_record_committed_inside_the_package_rechecks_against_its_own_hash() {
    let app = stand_in("check-inside", Some(RED_REPORT), 1);
    let shim = mutants_shim(app.parent().unwrap(), 0);
    let out = app.join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", &shim));
    assert_eq!(r.code, 1, "{}", r.stderr);
    sh(&app, "git", &["add", "-A"]);
    sh(
        &app,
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
            "record",
        ],
    );
    let check = |app: &Path| {
        run(verdict()
            .arg("--check")
            .arg(&out)
            .arg("--dir")
            .arg(app)
            .env("PATH", &shim))
    };
    let r = check(&app);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.contains("verdict --check: the same"),
        "{}",
        r.stdout
    );
    edit(&app, "src/lib.rs", "    1\n", "    2\n");
    let r = check(&app);
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "--check: the record's source is sha256:",
        "check out the commit the record names",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
}

/// Task 8's `templates/verdict.toml` is written by `patched_scaffold`; the
/// record this test re-checks is a green one over a real mutation run.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a scaffold twice: \
            cargo test -p charpente-cli --test verdict -- --ignored a_fresh_scaffold_is_green"]
#[allow(clippy::disallowed_methods)] // test scaffolding removes its scratch scaffold
fn a_fresh_scaffold_is_green_and_its_record_rechecks() {
    let _serial = serial();
    let app = patched_scaffold("recheck");
    let (code, record, _) = verdict_of(&app);
    assert_eq!(code, 0);
    // R48: a single-package app names the timeout every mutant ran under (never
    // cargo-mutants' unrecorded own), at least its 20 s floor.
    for pass in ["timeout_quick", "timeout_full"] {
        let secs: f64 = record["wall"][pass]
            .as_str()
            .unwrap_or_else(|| panic!("wall.{pass} is named: {}", record["wall"]))
            .parse()
            .unwrap();
        assert!(secs >= 20.0, "{pass}: {secs}");
    }
    println!("recorded timeouts: {}", record["wall"]);
    let out = app.parent().unwrap().join("verdict.json");
    let check = || run(verdict().arg("--check").arg(&out).arg("--dir").arg(&app));
    let r = check();
    assert_eq!(r.code, 0, "{}", r.stderr);
    edit(&app, "src/lib.rs", "pub fn build_app", "pub  fn build_app");
    let r = check();
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("the record's source is"), "{}", r.stderr);
}

/// Where the verdict builds `root`'s workspace when `package` is the app,
/// under `target`: `<target>/charpente/<package>/build/<key>`, the key the
/// first 16 hex digits of the sha256 of the root's path.
fn own_build(target: &Path, root: &Path) -> PathBuf {
    use sha2::Digest;
    let package = "stand-in";
    let key = format!(
        "{:x}",
        sha2::Sha256::digest(root.as_os_str().as_encoded_bytes())
    );
    target
        .join("charpente")
        .join(package)
        .join("build")
        .join(&key[..16])
}

/// Every file under `dir`, recursively.
#[allow(clippy::disallowed_methods)] // test scaffolding lists a target directory
fn files_under(dir: &Path) -> std::collections::BTreeSet<PathBuf> {
    let mut out = std::collections::BTreeSet::new();
    let mut work = vec![dir.to_path_buf()];
    while let Some(d) = work.pop() {
        for entry in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                work.push(path);
            } else {
                out.insert(path);
            }
        }
    }
    out
}

/// A sim harness stand-in that reads the two variables `sim_tests!` reads
/// to choose its batch, `CHARPENTE_SIM_MASTER_SEED` and
/// `CHARPENTE_SIM_FIRST_RUNS`, and reports the batch they choose, as the
/// harness does: its one check passes when `stand_in::add(2, 3)` is 5.
const HARNESS_LIKE: &str = r#"fn main() {
    let (status, exit) = if stand_in::add(2, 3) == 5 { ("ok", 0) } else { ("FAILED", 1) };
    let seed = std::env::var("CHARPENTE_SIM_MASTER_SEED").unwrap_or_default();
    let first: Option<u64> = std::env::var("CHARPENTE_SIM_FIRST_RUNS").ok().and_then(|n| n.parse().ok());
    let runs = first.map_or(256, |n| n.min(256));
    let quick = first.filter(|&n| n < 256).map_or(String::new(), |n| format!(",\"quick_pass\":{{\"first_runs\":{n},\"full_runs\":256}}"));
    let report = format!("{{\"master_seed\":\"{seed}\",\"runs\":{runs},\"checks\":[{{\"check\":\"adds\",\"status\":\"{status}\",\"passed\":{runs},\"failed\":0,\"skipped\":0,\"read_fault_state\":0}}],\"failures\":[],\"result\":\"{status}\",\"exit\":{exit}{quick}}}");
    if let Some(dir) = std::env::var_os("CHARPENTE_SIM_REPORT_DIR") {
        std::fs::write(std::path::Path::new(&dir).join("stand-in.json"), report).unwrap();
    }
    std::process::exit(exit);
}
"#;

/// A stand-in whose batch is `HARNESS_LIKE` over a lib holding `add` alone,
/// with no binary: every mutant of `add` fails the batch, so its verdict is
/// green with the stand-in's own fence hole argued.
#[allow(clippy::disallowed_methods)] // test scaffolding drops the stand-in's binary
fn harness_like(test: &str) -> Scratch {
    let app = stand_in(test, None, 0);
    write(
        &app,
        "src/lib.rs",
        "pub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n",
    );
    write(&app, "tests/sim.rs", HARNESS_LIKE);
    std::fs::remove_file(app.join("src/main.rs")).unwrap();
    commit(&app);
    app
}

/// `charpente verdict --dir app --out <app>/../verdict.json` under the
/// cargo-mutants stand-in.
fn shimmed(app: &Path) -> Run {
    shimmed_with(app, &[])
}

/// `shimmed` with `env` set on the verdict.
fn shimmed_with(app: &Path, env: &[(&str, &str)]) -> Run {
    let root = app.parent().unwrap();
    run(verdict()
        .arg("--dir")
        .arg(app)
        .arg("--out")
        .arg(root.join("verdict.json"))
        .env("PATH", mutants_shim(root, 0))
        .envs(env.iter().copied()))
}

/// R53 (C1, probe1): a package the app builds from a path that its workspace
/// does not hold (a sibling outside it, a directory it excludes, a `[patch]`
/// to a checkout) would be in no hash, skipped by the fence's clippy and
/// never mutated, with nothing naming it, so the verdict refuses it by name
/// before anything is built.
#[test]
fn a_path_package_outside_the_workspace_is_refused_before_anything_is_built() {
    const LOGIC: &str = "pub fn charge(amount: u32, fee: u32) -> u32 {\n    let _stamp = std::time::SystemTime::now();\n    amount + fee\n}\n";
    let package = |name: &str, version: &str| {
        format!("[package]\nname = \"{name}\"\nversion = \"{version}\"\nedition = \"2024\"\n")
    };
    type Plant = Box<dyn Fn(&Path)>;
    let plants: Vec<(&str, &str, Plant)> = vec![
        (
            "a sibling outside the workspace",
            "logic 0.1.0",
            Box::new(move |app| {
                let logic = app.parent().unwrap().join("logic");
                write(&logic, "Cargo.toml", &package("logic", "0.1.0"));
                write(&logic, "src/lib.rs", LOGIC);
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nlogic = { path = \"../logic\" }\n\n[workspace]\n",
                );
            }),
        ),
        (
            "a directory the workspace excludes",
            "logic 0.1.0",
            Box::new(move |app| {
                write(app, "logic/Cargo.toml", &package("logic", "0.1.0"));
                write(app, "logic/src/lib.rs", LOGIC);
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nlogic = { path = \"logic\" }\n\n[workspace]\nexclude = [\"logic\"]\n",
                );
            }),
        ),
        (
            "a [patch] to a checkout",
            "itoa 1.0.99",
            Box::new(move |app| {
                let fork = app.parent().unwrap().join("itoa");
                write(&fork, "Cargo.toml", &package("itoa", "1.0.99"));
                write(&fork, "src/lib.rs", LOGIC);
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nitoa = \"1\"\n\n[patch.crates-io]\nitoa = { path = \"../itoa\" }\n\n[workspace]\n",
                );
            }),
        ),
    ];
    for (i, (what, named, plant)) in plants.into_iter().enumerate() {
        let app = stand_in(&format!("outside-{i}"), Some(GREEN_REPORT), 0);
        plant(&app);
        commit(&app);
        let r = shimmed(&app);
        assert_eq!(r.code, 2, "{what}: {}", r.stderr);
        for want in [
            &format!("charpente verdict: {named} ("),
            "is a package the app builds from a path, and it is not a member of the workspace at",
            "Fix: make it a member of that workspace",
        ] {
            assert!(r.stderr.contains(want), "{what}: {want}\n{}", r.stderr);
        }
        assert!(!exists(&app.join("target")), "{what}: nothing was built");
    }
}

/// R54 (C2, probe2): a cargo config's `[env]` with `force = true` reaches
/// the sim batch past the seed the verdict sets and past its removal of the
/// quick-pass count. A batch on another seed, or a quick pass, would read as
/// the full batch on the drawn seed, so the run is refused after its
/// baseline, naming the variable and where it can be set, and leaves no
/// record. The stand-in honours both variables as `sim_tests!` does.
#[test]
fn a_forced_env_seed_or_quick_pass_is_refused_naming_the_variable() {
    // A3: the verdict sets the seed, so only a forced one reaches the batch,
    // and it removes CHARPENTE_SIM_FIRST_RUNS, so a plain [env] one does.
    for (var, setting, want, how) in [
        (
            "CHARPENTE_SIM_MASTER_SEED",
            "{ value = \"0x1\", force = true }",
            "stand-in's sim batch ran on master seed 0x1, not on the master seed",
            "a cargo config's [env] with force = true can set it past the seed the verdict sets.",
        ),
        (
            "CHARPENTE_SIM_FIRST_RUNS",
            "\"1\"",
            "stand-in's sim batch was a quick pass ({\"first_runs\":1,\"full_runs\":256})",
            "a cargo config's [env] can set it.",
        ),
    ] {
        let app = harness_like(&format!("forced-{var}"));
        write(
            &app,
            ".cargo/config.toml",
            &format!("[env]\n{var} = {setting}\n"),
        );
        commit(&app);
        let r = shimmed(&app);
        assert_eq!(r.code, 2, "{var}: {}", r.stderr);
        for w in [
            want,
            how,
            &format!(
                "Fix: remove {var} from every cargo config the build reads ([env]), and rerun."
            ),
        ] {
            assert!(r.stderr.contains(w), "{var}: {w}\n{}", r.stderr);
        }
        assert!(!r.stderr.contains("the environment"), "{var}: {}", r.stderr);
        assert!(
            !exists(&app.parent().unwrap().join("verdict.json")),
            "{var}: no record"
        );
    }
}

/// R56 (I1): the verdict's builds go to a target directory of its own under
/// cargo's, and it never cleans. In a shared target directory `cargo clean
/// -p` deleted other packages' artifacts of the same target name (every
/// app's test target is `sim`), so a `cargo test` beside a verdict failed.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding builds a second package
fn a_verdict_deletes_nothing_another_package_built_in_a_shared_target() {
    let app = stand_in("shared-clean", Some(RED_REPORT), 1);
    let root = app.parent().unwrap();
    let target = root.join("target");
    share_target(&app, &target);
    commit(&app);
    let other = root.join("other");
    write(
        &other,
        "Cargo.toml",
        "[package]\nname = \"other\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[[test]]\nname = \"sim\"\nharness = false\n",
    );
    write(&other, "src/lib.rs", "pub fn f() {}\n");
    write(&other, "tests/sim.rs", "fn main() {}\n");
    let built = Command::new("cargo")
        .args(["test", "--no-run"])
        .current_dir(&other)
        .env("CARGO_TARGET_DIR", &target)
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    let before = files_under(&target);
    assert!(
        before.iter().any(|f| f.to_string_lossy().contains("/sim-")),
        "the oracle can fire: other's own `sim` target is built: {before:?}"
    );
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let after = files_under(&target);
    let gone: Vec<&PathBuf> = before.difference(&after).collect();
    assert!(
        gone.is_empty(),
        "the verdict deleted another package's build: {gone:?}"
    );
    assert!(
        own_build(&target, &app).join("release/stand-in").is_file(),
        "it built in its own directory"
    );
}

/// R72 (B): a cargo config outside the app's git work tree, `$CARGO_HOME`'s
/// here, is machine state: its keys are in the record's `machine` section by
/// name, never a value, the result is the one an empty `$CARGO_HOME` gives,
/// and `--check` without that config gives the same record.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding writes a scratch CARGO_HOME
fn a_machine_config_is_recorded_by_key_and_changes_nothing_judged() {
    let app = stand_in("machine", Some(RED_REPORT), 1);
    let root = app.parent().unwrap();
    let (bare, home) = (root.join("bare-home"), root.join("home"));
    std::fs::create_dir_all(&bare).unwrap();
    std::fs::create_dir_all(root.join("vendor")).unwrap();
    write(
        &home,
        "config.toml",
        &format!(
            "[build]\ntarget-dir = {:?}\n\n[source.crates-io]\nreplace-with = \"vendored\"\n\n[source.vendored]\ndirectory = {:?}\n\n[target.x86_64-unknown-linux-gnu]\nlinker = \"clang\"\n\n[alias]\nxtask = \"run\"\n\n[env]\nMACHINE_SECRET = \"hunter2-value\"\n\n[net]\ngit-fetch-with-cli = true\n",
            root.join("machine-target").display().to_string(),
            root.join("vendor").display().to_string()
        ),
    );
    let at = |name: &str| root.join(name);
    let judged = |r: &Value| (r["result"].clone(), r["holes"].clone());
    let r = shimmed_with(&app, &[("CARGO_HOME", bare.to_str().unwrap())]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let plain: Value = serde_json::from_str(&read(&at("verdict.json"))).unwrap();
    assert_eq!(plain["machine"], serde_json::json!([]));
    std::fs::rename(at("verdict.json"), at("plain.json")).unwrap();
    let r = shimmed_with(&app, &[("CARGO_HOME", home.to_str().unwrap())]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let text = read(&at("verdict.json"));
    let record: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        record["machine"],
        serde_json::json!([{
            "file": std::fs::canonicalize(home.join("config.toml")).unwrap(),
            "keys": [
                "alias.xtask",
                "build.target-dir",
                "env.MACHINE_SECRET",
                "source.crates-io.replace-with",
                "source.vendored.directory",
                "target.x86_64-unknown-linux-gnu.linker"
            ]
        }])
    );
    assert!(
        !text.contains("hunter2-value"),
        "no value of a machine [env]"
    );
    assert_eq!(judged(&record), judged(&plain), "nothing judged moved");
    assert!(
        r.stdout.contains("machine: ") && r.stdout.contains("sets alias.xtask, build.target-dir"),
        "{}",
        r.stdout
    );
    let r = run(verdict()
        .arg("--check")
        .arg(at("verdict.json"))
        .arg("--dir")
        .arg(&app)
        .env("PATH", mutants_shim(root, 0))
        .env("CARGO_HOME", &bare));
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(
        r.stdout.contains("verdict --check: the same"),
        "{}",
        r.stdout
    );
}

/// `--jobs` above 1 runs whichever cargo config sets `build.target-dir`, the
/// app's or the machine's, since every job is told to build in its copy's own
/// `target/`. The by-hand test `a_verdicts_jobs_each_…` holds the outcomes to
/// one job's.
#[test]
#[allow(clippy::disallowed_methods)] // reads what the stand-in was asked, removes its scratch apps
fn several_jobs_run_whichever_config_sets_the_target_dir() {
    for machine in [false, true] {
        let app = stand_in(&format!("jobs-{machine}"), Some(GREEN_REPORT), 0);
        let root = app.parent().unwrap();
        let mut command = verdict();
        if machine {
            command.env("CARGO_HOME", machine_target(root));
        } else {
            share_target(&app, &root.join("shared"));
            commit(&app);
        }
        let out = root.join("verdict.json");
        let r = run(command
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(&out)
            .args(["--jobs", "2"])
            .env("PATH", one_mutant_shim(root, COMPILED)));
        assert!(
            r.code != 2 && out.exists(),
            "machine {machine}, exit {}: {}",
            r.code,
            r.stderr
        );
        let asked = read(&root.join("asked"));
        assert!(
            asked.lines().count() > 0
                && asked
                    .lines()
                    .all(|l| l.ends_with(" --jobs 2 in target and target")),
            "machine {machine}: {asked}"
        );
    }
}

/// A (the controller's addition): a build that fails because it needs a
/// variable the fixed environment dropped is refused naming every dropped
/// variable, and where to set the one it needs.
#[test]
fn a_build_that_needs_a_dropped_variable_is_refused_naming_it_and_the_fix() {
    let app = stand_in("needs-var", Some(RED_REPORT), 1);
    write(
        &app,
        "build.rs",
        "fn main() {\n    println!(\"cargo::rerun-if-env-changed=STAND_IN_NEEDS\");\n    std::env::var(\"STAND_IN_NEEDS\").expect(\"set STAND_IN_NEEDS\");\n}\n",
    );
    commit(&app);
    let r = shimmed_with(&app, &[("STAND_IN_NEEDS", "1")]);
    assert_eq!(r.code, 2, "{}", r.stderr);
    let note = r
        .stderr
        .lines()
        .find(|l| {
            l.starts_with("The verdict builds with a fixed environment (GUIDE §8), which dropped ")
        })
        .unwrap_or_else(|| panic!("no note:\n{}", r.stderr));
    assert!(
        note.split([' ', ',', '.']).any(|w| w == "STAND_IN_NEEDS"),
        "{note}"
    );
    assert!(note.ends_with(NOTE_FIX), "{note}");
    assert!(!note.contains("=1"), "names only, never values: {note}");
}

/// R74: a red clippy is the one red result a dropped variable can cause while
/// the baseline compiles (here release-only code reads one with `env!`), so
/// the report carries the same note a failed build's refusal does: every
/// dropped variable, by name, and where to set the one the build needs.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding drops the stand-in's binary
fn a_red_clippy_names_the_dropped_variables_and_the_fix() {
    let app = stand_in("clippy-env", Some(RED_REPORT), 1);
    std::fs::remove_file(app.join("src/main.rs")).unwrap();
    let mut lib = read(&app.join("src/lib.rs"));
    lib.push_str(
        "\n#[cfg(not(debug_assertions))]\npub const BUILT_WITH: &str = env!(\"STAND_IN_RELEASE_VAR\");\n",
    );
    write(&app, "src/lib.rs", &lib);
    commit(&app);
    let r = shimmed_with(&app, &[("STAND_IN_RELEASE_VAR", "secret-value")]);
    assert_eq!(r.code, 1, "{}{}", r.stdout, r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert!(
        reasons(&record).contains(&"clippy with charpente's fence forced: src/lib.rs:6: environment variable `STAND_IN_RELEASE_VAR` not defined at compile time".to_string()),
        "{:?}",
        reasons(&record)
    );
    let note = r
        .stdout
        .lines()
        .find(|l| {
            l.starts_with("The verdict builds with a fixed environment (GUIDE §8), which dropped ")
        })
        .unwrap_or_else(|| panic!("no note:\n{}", r.stdout));
    assert!(
        note.split([' ', ',', '.'])
            .any(|w| w == "STAND_IN_RELEASE_VAR"),
        "{note}"
    );
    assert!(note.ends_with(NOTE_FIX), "{note}");
    assert!(
        !r.stdout.contains("secret-value"),
        "names only, never values"
    );
}

/// A2: a red baseline is the other red result a dropped variable can cause
/// (here a unit test reads one), so its report carries the note too.
#[test]
fn a_red_baseline_names_the_dropped_variables_and_the_fix() {
    let app = stand_in("test-env", Some(GREEN_REPORT), 0);
    edit(
        &app,
        "src/lib.rs",
        "    1\n}\n",
        "    1\n}\n\n#[test]\nfn reads_its_variable() {\n    assert_eq!(std::env::var(\"STAND_IN_TEST_VAR\").as_deref(), Ok(\"secret-value\"));\n}\n",
    );
    commit(&app);
    let r = shimmed_with(&app, &[("STAND_IN_TEST_VAR", "secret-value")]);
    assert_eq!(r.code, 1, "{}{}", r.stdout, r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert_eq!(
        (
            record["clippy"]["passed"].clone(),
            record["mutation"]["ran"].clone()
        ),
        (Value::from(true), Value::from(false))
    );
    // The sim batch passed, so the report names the test that did not.
    assert!(
        r.stdout.contains("\nmutation: not run, since a test of stand-in outside the sim batch failed at the full count\n"),
        "{}",
        r.stdout
    );
    let note = r
        .stdout
        .lines()
        .find(|l| {
            l.starts_with("The verdict builds with a fixed environment (GUIDE §8), which dropped ")
        })
        .unwrap_or_else(|| panic!("no note:\n{}", r.stdout));
    assert!(
        note.split([' ', ',', '.'])
            .any(|w| w == "STAND_IN_TEST_VAR"),
        "{note}"
    );
    assert!(note.ends_with(NOTE_FIX), "{note}");
    // The failing test prints the value itself; the note never does.
    assert!(!note.contains("secret-value"), "names only, never values");
}

/// O1: a lint error that stops a target compiling hides the holes in it from
/// clippy, so a valid argument for one (the stand-in's `[[fence]]` for
/// `tests/sim.rs`) is never told to go: the entry is stale only when the run
/// that would find its hole completed.
#[test]
fn a_run_that_did_not_complete_never_calls_a_valid_argument_stale() {
    let app = stand_in("lint-stops", Some(RED_REPORT), 1);
    write(
        &app,
        "src/lib.rs",
        "pub fn one() -> u32 {\n    let v = vec![1u32];\n    v[0]\n}\n",
    );
    commit(&app);
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert_eq!(record["clippy"]["passed"], false, "{}", record["clippy"]);
    assert!(
        !record["holes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["file"] == "tests/sim.rs"),
        "the oracle can fire: clippy never reached tests/sim.rs: {}",
        record["holes"]
    );
    assert!(
        !reasons(&record)
            .iter()
            .any(|r| r.contains("argues a hole this run did not find")),
        "{:?}",
        reasons(&record)
    );
}

/// R66 (p6): a package named like one of charpente's own crates, built from
/// a path, is a hole named by its directory, so logic moved into it cannot
/// read as judged; R69 (b): one from a checkout git does not track is
/// refused naming that checkout, never "commit the app".
#[test]
fn a_platform_named_path_crate_is_a_hole_and_an_untracked_one_is_refused_for_itself() {
    let plant = |app: &Path, tracked: bool| {
        let logic = app.parent().unwrap().join("logic");
        write(
            &logic,
            "Cargo.toml",
            "[package]\nname = \"charpente-tsgen\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
        );
        write(
            &logic,
            "src/lib.rs",
            "pub fn charge(amount: u32, fee: u32) -> u32 {\n    let _stamp = std::time::SystemTime::now();\n    amount + fee\n}\n",
        );
        if tracked {
            commit(&logic);
        }
        edit(
            app,
            "Cargo.toml",
            "[workspace]\n",
            "[dependencies]\ncharpente-tsgen = { path = \"../logic\" }\n\n[workspace]\n",
        );
        write(
            app,
            "src/lib.rs",
            "pub use charpente_tsgen::charge;\n\npub fn one() -> u32 {\n    1\n}\n",
        );
        commit(app);
    };
    let app = stand_in("platform-path", Some(RED_REPORT), 1);
    plant(&app, true);
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    let hole = "unmutated ../logic:0 charpente-tsgen, built from a path, so no oracle of this verdict judges it";
    let reason = reasons(&record)
        .into_iter()
        .find(|r| r.starts_with(hole))
        .unwrap_or_else(|| panic!("{:?}", reasons(&record)));
    assert_eq!(
        reason,
        unargued(
            hole,
            r#"[[untested]] function = "../logic: charpente-tsgen, built from a path, so no oracle of this verdict judges it""#
        )
    );
    assert!(
        record["identity"]["platform"].is_string(),
        "its files are still hashed"
    );
    // O2: the entry the reason names, its key under its table and a why
    // added, argues the hole.
    let entry = reason
        .split_once(" in verdict.toml with ")
        .and_then(|(_, e)| e.strip_suffix(" and a why, or close it"))
        .unwrap()
        .replacen("]] ", "]]\n", 1);
    let why = "the logic crate is judged by its own repository's verdict";
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str(&format!("\n{entry}\nwhy = {why:?}\n"));
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert!(
        !reasons(&record).iter().any(|r| r.contains("../logic")),
        "{:?}",
        reasons(&record)
    );
    let argued = record["holes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["file"] == "../logic")
        .cloned()
        .unwrap_or(Value::Null);
    assert_eq!(argued["argued"], why, "{}", record["holes"]);

    let app = stand_in("platform-untracked", Some(RED_REPORT), 1);
    plant(&app, false);
    let r = shimmed(&app);
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "/logic/Cargo.toml, charpente's own charpente-tsgen, which the app builds from that path (a [patch] or a path dependency), is not tracked by git",
        "Fix: point the path at a git checkout of charpente, or build against the published charpente",
    ] {
        assert!(r.stderr.contains(want), "{want}\n{}", r.stderr);
    }
    assert!(!r.stderr.contains("commit the app"), "{}", r.stderr);
}

/// R58 (I3): each stage reads the tree when it runs, so an app edited while
/// its verdict runs would get a record naming bytes some stages never
/// judged: the run is refused, naming the hash that moved, and leaves no
/// record. Here the batch edits the lib it judges.
#[test]
fn a_source_edited_during_the_run_is_refused_naming_the_hash() {
    let app = stand_in("moved", Some(RED_REPORT), 1);
    let sim = read(&app.join("tests/sim.rs")).replace(
        "    std::process::exit(",
        "    let lib = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"src/lib.rs\");\n    let edited = std::fs::read_to_string(&lib).unwrap() + \"// edited\\n\";\n    std::fs::write(lib, edited).unwrap();\n    std::process::exit(",
    );
    write(&app, "tests/sim.rs", &sim);
    commit(&app);
    let r = shimmed(&app);
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: the app's source hash moved during the run, from sha256:",
        "Fix: let nothing edit the app (its source, tests, Cargo.lock or verdict.toml) while a verdict runs, and rerun.",
    ] {
        assert!(r.stderr.contains(want), "{want}\n{}", r.stderr);
    }
    assert!(
        !exists(&app.parent().unwrap().join("verdict.json")),
        "no record"
    );
}

/// R59 (I4, probe5): a file a build script writes under `OUT_DIR` that the
/// lib compiles is in no package, so it is a hole, named `$OUT_DIR/<path>`
/// once for both profiles with the package whose script wrote it, never by
/// the build hash another machine's checkout would not share.
#[test]
fn a_build_scripts_output_is_one_hole_named_by_out_dir() {
    let scratch = scratch("out-dir");
    let dir = scratch.join("app");
    base(&dir);
    write(
        &dir,
        "build.rs",
        "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    std::fs::write(std::path::Path::new(&out).join(\"table.rs\"), \"pub fn tax(x: u32) -> u32 {\\n    x * 3\\n}\\n\").unwrap();\n}\n",
    );
    write(
        &dir,
        "src/lib.rs",
        "include!(concat!(env!(\"OUT_DIR\"), \"/table.rs\"));\n",
    );
    commit(&dir);
    let fence = fence_only(&dir);
    let generated: Vec<&(String, u64, String)> = fence
        .holes
        .iter()
        .filter(|(f, _, _)| f.contains("table.rs"))
        .collect();
    assert_eq!(
        generated,
        [&(
            "$OUT_DIR/table.rs".to_string(),
            0,
            "written by fence-app's build script, so the source hash does not cover it".to_string()
        )],
        "{:?}",
        fence.holes
    );
}

/// R60 (I5): a `[[bin]]` that needs a feature off by default is in no build
/// the verdict judges, so it is a hole, listed whatever the batch says, that
/// `[[file]]` argues, and the release build hashes the bins it does build,
/// among them one whose required features are on by default (R65, p8).
#[test]
fn a_bin_behind_required_features_is_a_hole_and_never_stops_the_release_build() {
    let app = stand_in("gated", Some(RED_REPORT), 1);
    edit(
        &app,
        "Cargo.toml",
        "[workspace]\n",
        "[features]\ndefault = [\"on\"]\non = []\nextra = []\n\n[[bin]]\nname = \"tool\"\npath = \"src/bin/tool.rs\"\nrequired-features = [\"extra\"]\n\n[[bin]]\nname = \"always\"\npath = \"src/bin/always.rs\"\nrequired-features = [\"on\"]\n\n[workspace]\n",
    );
    write(&app, "src/bin/tool.rs", "fn main() {}\n");
    write(&app, "src/bin/always.rs", "fn main() {}\n");
    commit(&app);
    let name =
        "[[bin]] tool requires the features extra, so no build the verdict judges contains it";
    let gated = |record: &Value| -> Value {
        record["holes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|h| h["file"] == "src/bin/tool.rs")
            .cloned()
            .unwrap_or(Value::Null)
    };
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert_eq!(
        gated(&record),
        serde_json::json!({ "kind": "unmutated", "file": "src/bin/tool.rs", "line": 0, "name": name, "argued": null })
    );
    assert!(
        reasons(&record).contains(&unargued(
            &format!("unmutated src/bin/tool.rs:0 {name}"),
            &format!(r#"[[untested]] function = "src/bin/tool.rs: {name}""#)
        )),
        "{:?}",
        reasons(&record)
    );
    let bins: Vec<&str> = record["identity"]["binaries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["name"].as_str().unwrap())
        .collect();
    assert_eq!(bins, ["always", "stand-in"]);
    assert!(
        !record["holes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["file"] == "src/bin/always.rs"),
        "{}",
        record["holes"]
    );

    let why = "a maintenance tool built only with --features extra";
    let mut arguments = read(&app.join("verdict.toml"));
    arguments.push_str(&format!(
        "\n[[file]]\npath = \"src/bin/tool.rs\"\nwhy = {why:?}\n"
    ));
    write(&app, "verdict.toml", &arguments);
    commit(&app);
    let r = shimmed(&app);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let record: Value =
        serde_json::from_str(&read(&app.parent().unwrap().join("verdict.json"))).unwrap();
    assert_eq!(gated(&record)["argued"], why);
    assert!(
        !reasons(&record)
            .iter()
            .any(|r| r.contains("src/bin/tool.rs")),
        "{:?}",
        reasons(&record)
    );
}

/// M7: the verdict lists a package's files through git, so a git that is
/// missing, or that refuses a checkout another user owns (as in a
/// container's CI), is named with its own fix, never as an untracked app.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding builds a PATH without git
fn a_git_that_is_missing_or_refuses_the_checkout_is_named_with_its_fix() {
    use std::os::unix::fs::PermissionsExt;
    let app = stand_in("git-probe", Some(RED_REPORT), 1);
    let root = app.parent().unwrap();
    mutants_shim(root, 0);
    let bin = root.join("shim-bin");
    let path = std::env::var_os("PATH").unwrap();
    for tool in ["cargo", "rustc"] {
        let found = std::env::split_paths(&path)
            .map(|d| d.join(tool))
            .find(|p| p.is_file())
            .unwrap_or_else(|| panic!("{tool} is on PATH"));
        std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
    }
    let with_path = || {
        run(verdict()
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(root.join("verdict.json"))
            .env("PATH", &bin))
    };
    let r = with_path();
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: cannot run git in",
        "Fix: install git and put it on PATH.",
    ] {
        assert!(r.stderr.contains(want), "{want}\n{}", r.stderr);
    }
    assert!(!r.stderr.contains("is not tracked by git"), "{}", r.stderr);

    write(
        &bin,
        "git",
        "#!/bin/sh\necho \"fatal: detected dubious ownership in repository at '$PWD'\" >&2\nexit 128\n",
    );
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let r = with_path();
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: git refuses the repository holding",
        "fatal: detected dubious ownership in repository at",
        "Fix: run the verdict as the user that owns the checkout, or mark the repository safe as git says (`git config --global --add safe.directory <repository>`).",
    ] {
        assert!(r.stderr.contains(want), "{want}\n{}", r.stderr);
    }
    assert!(!r.stderr.contains("is not tracked by git"), "{}", r.stderr);
}

/// I6: a record copied into the package over an earlier, committed one can
/// never be re-checked, since the run that wrote it hashed the older record
/// at that path and `--check` leaves the path out; GUIDE says to write
/// `--out` straight to the path the record is committed at. A record moved
/// within the package re-checks fine.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding copies and commits records
fn a_record_copied_over_a_committed_one_cannot_be_rechecked() {
    let app = stand_in("check-copied", Some(RED_REPORT), 1);
    let root = app.parent().unwrap();
    let shim = mutants_shim(root, 0);
    let fresh = |out: &Path| {
        let r = run(verdict()
            .arg("--dir")
            .arg(&app)
            .arg("--out")
            .arg(out)
            .env("PATH", &shim));
        assert_eq!(r.code, 1, "{}", r.stderr);
    };
    let check = |file: &Path| {
        run(verdict()
            .arg("--check")
            .arg(file)
            .arg("--dir")
            .arg(&app)
            .env("PATH", &shim))
    };
    let kept = app.join("records/verdict.json");
    fresh(&kept);
    commit(&app);
    // Moved within the package: its own path is left out either way.
    let moved = app.join("verdict.json");
    std::fs::rename(&kept, &moved).unwrap();
    commit(&app);
    assert_eq!(check(&moved).code, 0);
    // The natural trap: the default --out, then copied over the committed one.
    let elsewhere = root.join("new.json");
    fresh(&elsewhere);
    std::fs::copy(&elsewhere, &moved).unwrap();
    commit(&app);
    let r = check(&moved);
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(
        r.stderr.contains("--check: the record's source is"),
        "{}",
        r.stderr
    );
}

/// R63: every way found to put code, or a weaker batch, out of the verdict's
/// reach, each end to end through the verb with cargo-mutants itself: each
/// is refused by name, or red with the hole that names it. Against a control
/// the same stand-in passes, so a red row is its plant's doing. A variable
/// that would weaken the build or the batch never reaches it (A): the run is
/// the control's, green, and its report names the variable dropped. A bin
/// whose features are on by default is built and hashed (R65).
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over stand-ins: \
            cargo test -p charpente-cli --test verdict -- --ignored every_way_to_put"]
#[allow(clippy::disallowed_methods)] // test scaffolding removes its scratch apps
fn every_way_to_put_code_or_a_weaker_batch_out_of_reach_is_refused_or_listed() {
    let _serial = serial();
    enum Want {
        Refused(&'static str),
        Listed(&'static str),
        Green(&'static str),
    }
    type Plant = fn(&Path);
    type Route = (
        &'static str,
        Plant,
        &'static [(&'static str, &'static str)],
        Want,
    );
    let unplanted: Plant = |_| {};
    let none: &[(&str, &str)] = &[];
    let routes: Vec<Route> = vec![
        (
            "a path package outside the workspace",
            |app| {
                let logic = app.parent().unwrap().join("logic");
                write(
                    &logic,
                    "Cargo.toml",
                    "[package]\nname = \"logic\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
                );
                write(
                    &logic,
                    "src/lib.rs",
                    "pub fn charge(amount: u32, fee: u32) -> u32 {\n    let _stamp = std::time::SystemTime::now();\n    amount + fee\n}\n",
                );
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nlogic = { path = \"../logic\" }\n\n[workspace]\n",
                );
                write(
                    app,
                    "src/lib.rs",
                    "pub fn add(a: u32, b: u32) -> u32 {\n    logic::charge(a, b)\n}\n",
                );
            },
            none,
            Want::Refused("charpente verdict: logic 0.1.0 ("),
        ),
        (
            "a [patch] to a path",
            |app| {
                let fork = app.parent().unwrap().join("itoa");
                write(
                    &fork,
                    "Cargo.toml",
                    "[package]\nname = \"itoa\"\nversion = \"1.0.99\"\nedition = \"2024\"\n",
                );
                write(
                    &fork,
                    "src/lib.rs",
                    "pub fn add(a: u32, b: u32) -> u32 {\n    a + b + 0\n}\n",
                );
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\nitoa = \"1\"\n\n[patch.crates-io]\nitoa = { path = \"../itoa\" }\n\n[workspace]\n",
                );
                write(
                    app,
                    "src/lib.rs",
                    "pub fn add(a: u32, b: u32) -> u32 {\n    itoa::add(a, b)\n}\n",
                );
            },
            none,
            Want::Refused("charpente verdict: itoa 1.0.99 ("),
        ),
        (
            "[env] picks the batch's seed",
            |app| {
                write(
                    app,
                    ".cargo/config.toml",
                    "[env]\nCHARPENTE_SIM_MASTER_SEED = { value = \"0x1\", force = true }\n",
                )
            },
            none,
            Want::Refused("stand-in's sim batch ran on master seed 0x1, not on the master seed"),
        ),
        (
            "[env] makes the batch a quick pass",
            |app| {
                write(
                    app,
                    ".cargo/config.toml",
                    "[env]\nCHARPENTE_SIM_FIRST_RUNS = { value = \"1\", force = true }\n",
                )
            },
            none,
            Want::Refused("stand-in's sim batch was a quick pass"),
        ),
        (
            "a fn a macro call defines",
            |app| {
                write(
                    app,
                    "src/lib.rs",
                    "macro_rules! define {\n    ($($i:item)*) => { $($i)* };\n}\n\ndefine! {\n    pub fn charge(amount: u32, fee: u32) -> u32 {\n        amount + fee\n    }\n}\n\npub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n",
                )
            },
            none,
            Want::Listed(
                r#"unmutated src/lib.rs:5 define!: unargued: argue it in verdict.toml with [[untested]] function = "src/lib.rs: define!" and a why, or close it"#,
            ),
        ),
        (
            "a file a build script writes to OUT_DIR",
            |app| {
                write(
                    app,
                    "build.rs",
                    "fn main() {\n    let out = std::env::var(\"OUT_DIR\").unwrap();\n    std::fs::write(std::path::Path::new(&out).join(\"table.rs\"), \"pub fn tax(x: u32) -> u32 {\\n    x * 3\\n}\\n\").unwrap();\n}\n",
                );
                write(
                    app,
                    "src/lib.rs",
                    "include!(concat!(env!(\"OUT_DIR\"), \"/table.rs\"));\n\npub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n",
                );
                let mut arguments = read(&app.join("verdict.toml"));
                arguments.push_str("\n[[fence]]\nat = \"build.rs\"\nwhy = \"the build script writes the table the lib includes\"\n");
                write(app, "verdict.toml", &arguments);
            },
            none,
            Want::Listed(
                r#"fence $OUT_DIR/table.rs:0 written by stand-in's build script, so the source hash does not cover it: unargued: argue it in verdict.toml with [[fence]] at = "$OUT_DIR/table.rs" and a why, or close it"#,
            ),
        ),
        (
            "an impl a macro defines in a const initialiser (p7)",
            |app| {
                write(
                    app,
                    "src/lib.rs",
                    "macro_rules! define {\n    ($($i:item)*) => { $($i)* };\n}\n\npub struct Charge;\n\nconst _: () = {\n    define! {\n        impl Charge {\n            pub fn total(amount: u32, fee: u32) -> u32 {\n                amount + fee\n            }\n        }\n    }\n};\n\npub fn add(a: u32, b: u32) -> u32 {\n    a + b\n}\n",
                )
            },
            none,
            Want::Listed(
                r#"unmutated src/lib.rs:8 define!: unargued: argue it in verdict.toml with [[untested]] function = "src/lib.rs: define!" and a why, or close it"#,
            ),
        ),
        (
            "a path crate named like charpente's own (p6)",
            |app| {
                let logic = app.parent().unwrap().join("logic");
                write(
                    &logic,
                    "Cargo.toml",
                    "[package]\nname = \"charpente-tsgen\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
                );
                write(
                    &logic,
                    "src/lib.rs",
                    "pub fn charge(amount: u32, fee: u32) -> u32 {\n    let _stamp = std::time::SystemTime::now();\n    amount + fee\n}\n",
                );
                commit(&logic);
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[dependencies]\ncharpente-tsgen = { path = \"../logic\" }\n\n[workspace]\n",
                );
                let mut lib = read(&app.join("src/lib.rs"));
                lib.push_str("\npub use charpente_tsgen::charge;\n");
                write(app, "src/lib.rs", &lib);
            },
            none,
            Want::Listed(
                r#"unmutated ../logic:0 charpente-tsgen, built from a path, so no oracle of this verdict judges it: unargued: argue it in verdict.toml with [[untested]] function = "../logic: charpente-tsgen, built from a path, so no oracle of this verdict judges it" and a why, or close it"#,
            ),
        ),
        (
            "a bin behind a feature on by default (p8)",
            |app| {
                edit(
                    app,
                    "Cargo.toml",
                    "[workspace]\n",
                    "[features]\ndefault = [\"extra\"]\nextra = []\n\n[[bin]]\nname = \"tool\"\npath = \"src/bin/tool.rs\"\nrequired-features = [\"extra\"]\n\n[workspace]\n",
                );
                write(
                    app,
                    "src/bin/tool.rs",
                    "fn main() {\n    println!(\"{}\", stand_in::add(2, 3));\n}\n",
                );
                let mut arguments = read(&app.join("verdict.toml"));
                arguments.push_str("\n[[file]]\npath = \"src/bin/tool.rs\"\nwhy = \"prints the lib's sum; no check runs a binary\"\n");
                write(app, "verdict.toml", &arguments);
            },
            none,
            Want::Green("  binary stand-in/tool: sha256 "),
        ),
        (
            "RUSTFLAGS -A clippy::disallowed_methods",
            unplanted,
            &[("RUSTFLAGS", "-A clippy::disallowed_methods")],
            Want::Green("RUSTFLAGS"),
        ),
        (
            "CHARPENTE_SEED replays one universe",
            unplanted,
            &[("CHARPENTE_SEED", "0x1")],
            Want::Green("CHARPENTE_SEED"),
        ),
        (
            "CHARPENTE_SIM_FIRST_RUNS makes a quick pass",
            unplanted,
            &[("CHARPENTE_SIM_FIRST_RUNS", "1")],
            Want::Green("CHARPENTE_SIM_FIRST_RUNS"),
        ),
        (
            "CARGO_MUTANTS_JOBS shares a target",
            unplanted,
            &[("CARGO_MUTANTS_JOBS", "4")],
            Want::Green("CARGO_MUTANTS_JOBS"),
        ),
    ];
    let verdict_in = |app: &Path, env: &[(&str, &str)]| {
        let root = app.parent().unwrap();
        run(verdict()
            .arg("--dir")
            .arg(app)
            .arg("--out")
            .arg(root.join("verdict.json"))
            .envs(env.iter().copied()))
    };

    // The control: the stand-in unplanted is green, every mutant of `add` caught.
    let control = harness_like("route-control");
    let r = verdict_in(&control, none);
    assert_eq!(r.code, 0, "the control is green:\n{}{}", r.stdout, r.stderr);

    let mut slipped = Vec::new();
    for (i, (name, plant, env, want)) in routes.into_iter().enumerate() {
        let app = harness_like(&format!("route-{i}"));
        plant(&app);
        // A variable's row plants nothing, so nothing is left to commit.
        if env.is_empty() {
            commit(&app);
        }
        let r = verdict_in(&app, env);
        let record = app.parent().unwrap().join("verdict.json");
        let ok = match want {
            Want::Refused(text) => r.code == 2 && r.stderr.contains(text) && !exists(&record),
            Want::Listed(reason) => {
                r.code == 1
                    && serde_json::from_str::<Value>(&read(&record))
                        .is_ok_and(|v| reasons(&v).iter().any(|x| x == reason))
            }
            Want::Green(text) => {
                r.code == 0
                    && match env {
                        [(var, _)] => dropped_line_names(&r.stdout, var),
                        _ => r.stdout.contains(text),
                    }
            }
        };
        println!(
            "{name:<45} exit {}: {}",
            r.code,
            if ok { "caught" } else { "SLIPPED" }
        );
        if !ok {
            slipped.push(format!("{name}: exit {}\n{}{}", r.code, r.stdout, r.stderr));
        }
    }
    assert!(slipped.is_empty(), "out of reach:\n{}", slipped.join("\n"));
}

/// A PATH whose cargo-mutants is a stand-in in `root`: one mutant, caught, and
/// `log` as its log and the baseline's. What it was asked, and the directories
/// it was told to build in, go to `<root>/asked`.
#[allow(clippy::disallowed_methods)] // test scaffolding edits the stand-in
fn one_mutant_shim(root: &Path, log: &str) -> String {
    let listing = r#"[{"package":"stand-in","path":"src/lib.rs"}]"#;
    let path = mutants_shim_listing(root, 0, Some(listing));
    let tool = root.join("tool");
    write(&tool, "build.log", log);
    write(
        &tool,
        "outcomes.json",
        r#"{"total_mutants":1,"caught":1,"missed":0,"timeout":0,"unviable":0,"start_time":"now",
            "outcomes":[{"scenario":"Baseline","summary":"Success","log_path":"build.log"},
            {"scenario":{"Mutant":{"name":"src/lib.rs:2:5: replace one -> u32 with 0",
            "package":"stand-in","file":"src/lib.rs","function":{"function_name":"one",
            "return_type":"-> u32","span":{"start":{"line":1,"column":1},"end":{"line":3,"column":2}}}}},
            "summary":"CaughtMutant","log_path":"build.log"}]}"#,
    );
    write(
        &tool,
        "mutants.json",
        r#"[{"name":"src/lib.rs:2:5: replace one -> u32 with 0"}]"#,
    );
    edit(
        &root.join("shim-bin"),
        "cargo-mutants",
        "echo \"shim:",
        &format!(
            "if [ \"$2\" = --output ]; then echo \"$* in $CARGO_TARGET_DIR and \
             $CARGO_BUILD_BUILD_DIR\" >> '{}'; cp -R '{}' \"$3/mutants.out\"; exit 0; fi\n\
             echo \"shim:",
            root.join("asked").display(),
            tool.display()
        ),
    );
    path
}

/// The log of a build that compiled the stand-in.
const COMPILED: &str = "*** cargo test --no-run --verbose --package=stand-in@0.1.0\n   \
    Compiling stand-in v0.1.0 (/tmp/copy.tmp)\n*** result: Success\n";

/// A verdict over the one mutant of `one_mutant_shim`. The run, and whether it
/// left a record.
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn verdict_over_a_mutant_logged(test: &str, log: &str) -> (Run, bool) {
    let app = stand_in(test, Some(GREEN_REPORT), 0);
    let root = app.parent().unwrap();
    let path = one_mutant_shim(root, log);
    let out = root.join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", path));
    let left = out.exists();
    (r, left)
}

/// A verdict counts only mutants that cargo's own log shows were compiled: one
/// that ran a build cargo found, or whose log does not say, ends the run with
/// exit 2 and no record.
#[test]
fn a_verdict_leaves_no_record_unless_every_mutant_was_compiled() {
    let log = |lines: &str| {
        format!(
            "*** cargo test --no-run --verbose --package=stand-in@0.1.0\n{lines}*** result: Success\n"
        )
    };
    let (r, left) = verdict_over_a_mutant_logged("proven", COMPILED);
    assert!(left && r.code != 2, "exit {}: {}", r.code, r.stderr);
    for (test, line, said) in [
        (
            "found",
            "       Fresh stand-in v0.1.0 (/tmp/copy.tmp)\n",
            "error: cargo did not compile stand-in for",
        ),
        (
            "silent",
            "",
            "error: can't tell whether cargo compiled stand-in",
        ),
    ] {
        let (r, left) = verdict_over_a_mutant_logged(test, &log(line));
        assert!(
            r.code == 2 && !left,
            "{test}: exit {}: {}",
            r.code,
            r.stdout
        );
        assert!(r.stderr.contains(said), "{test}: {}", r.stderr);
        assert!(!r.stdout.contains("GREEN"), "{test}: {}", r.stdout);
    }
}

/// A workspace whose `app` is tested and depends on `model`; no crate depends
/// on `apart`. `model` holds a mutant for each verdict: caught, missed,
/// unviable (`Wide` has no Default), and one in `ends.rs` that never ends.
fn three_crates(test: &str) -> Scratch {
    let dir = scratch(test).at("ws");
    write(
        &dir,
        "Cargo.toml",
        "[workspace]\nmembers = [\"app\", \"model\", \"apart\"]\nresolver = \"3\"\n",
    );
    let crates = [
        (
            "app",
            "\n[dependencies]\nmodel = { path = \"../model\" }\n",
            "pub fn twice() -> u32 {\n    model::three() * 2\n}\n",
        ),
        (
            "model",
            "",
            "pub mod ends;\n\npub struct Wide(pub [u8; 99]);\n\n\
             pub fn wide() -> Wide {\n    Wide([7; 99])\n}\n\n\
             pub fn three() -> u32 {\n    3\n}\n\n\
             pub fn unseen() -> bool {\n    true\n}\n",
        ),
        ("apart", "", "pub fn alone() -> bool {\n    true\n}\n"),
    ];
    for (name, depends, lib) in crates {
        write(
            &dir,
            &format!("{name}/Cargo.toml"),
            &format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n{depends}"
            ),
        );
        write(&dir, &format!("{name}/src/lib.rs"), lib);
    }
    write(
        &dir,
        "model/src/ends.rs",
        "pub fn ends() -> bool {\n    true\n}\n",
    );
    write(
        &dir,
        "app/tests/judge.rs",
        "#[test]\nfn judge() {\n    assert_eq!((app::twice(), model::three()), (6, 3));\n    \
         while !model::ends::ends() {}\n}\n",
    );
    write(&dir, ".gitignore", "/target\n");
    dir
}

/// `charpente test --mutants` over a `three_crates` workspace, `app`'s tests
/// the judge, and each mutant's line in its report.
#[allow(clippy::disallowed_methods)] // drives the built binary as a user would
fn mutants_over_crates(ws: &Path, extra: &[&str], env: &[(&str, &str)]) -> (Run, Vec<String>) {
    let r = run(Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["test", "--mutants", "--dir"])
        .arg(ws)
        .args(["--test-package", "app"])
        .args(extra)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_BUILD_DIR")
        .envs(env.iter().copied()));
    let mut lines: Vec<String> = r
        .stdout
        .lines()
        .filter(|l| l.ends_with("(one full pass)"))
        .map(str::to_string)
        .collect();
    lines.sort();
    (r, lines)
}

/// The files whose mutants all end at once, under a limit that no machine is
/// slow enough to reach. The one mutant of `model/src/ends.rs` never ends.
const TWO_FILES: [&str; 6] = [
    "--timeout",
    "600",
    "--file",
    "model/src/lib.rs",
    "--file",
    "app/src/lib.rs",
];

/// A PATH whose first `cargo` is the real one but for a mutation run, before
/// which it does `first`.
#[allow(clippy::disallowed_methods)] // test scaffolding writes the wrapper and reads PATH
fn cargo_wrapper(dir: &Path, first: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let bin = dir.join("wrapper-bin");
    write(
        &bin,
        "cargo",
        &format!(
            "#!/bin/sh\ncase \"$1 $2\" in 'mutants --output') {first};; esac\nexec '{}' \"$@\"\n",
            env!("CARGO")
        ),
    );
    std::fs::set_permissions(bin.join("cargo"), std::fs::Permissions::from_mode(0o755)).unwrap();
    format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// In a workspace each mutant is proven by its own crate's build, not by the
/// tested one's, whatever its verdict, and with any `--jobs`. A mutant in a
/// crate the tests don't build is missed as ever, and the report says why.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a workspace four times, and one mutant to its 30 s \
            limit: cargo test -p charpente-cli --test verdict -- --ignored mutants_of_every_crate"]
#[allow(clippy::disallowed_methods)] // removes its scratch workspace
fn mutants_of_every_crate_in_a_workspace_are_judged_on_their_own_builds() {
    let _serial = serial();
    let ws = three_crates("crates");
    let (r, one_job) = mutants_over_crates(&ws, &TWO_FILES, &[]);
    assert_eq!(r.code, 1, "{}", r.stderr);
    for (verdict, mutant) in [
        ("caught", "app/src/lib.rs:2:5: replace twice -> u32 with 0"),
        (
            "caught",
            "model/src/lib.rs:10:5: replace three -> u32 with 0",
        ),
        (
            "MISSED",
            "model/src/lib.rs:14:5: replace unseen -> bool with false",
        ),
        (
            "unviable",
            "model/src/lib.rs:6:5: replace wide -> Wide with Default::default()",
        ),
    ] {
        let line = format!("  {verdict:<8} {mutant} (one full pass)");
        assert!(one_job.contains(&line), "{line} in {one_job:#?}");
    }
    let (_, four_jobs) =
        mutants_over_crates(&ws, &[&TWO_FILES[..], &["--jobs", "4"]].concat(), &[]);
    assert_eq!(four_jobs, one_job);

    let endless = ["--timeout", "30", "--file", "model/src/ends.rs"];
    let (r, endless) = mutants_over_crates(&ws, &endless, &[]);
    assert_eq!(
        (r.code, endless),
        (
            1,
            vec![
                "  TIMEOUT  model/src/ends.rs:2:5: replace ends -> bool with false (one full pass)"
                    .to_string()
            ]
        ),
        "{}",
        r.stderr
    );

    let apart = ["--timeout", "600", "--file", "apart/src/lib.rs"];
    let (r, apart) = mutants_over_crates(&ws, &apart, &[]);
    assert_eq!((r.code, apart.len()), (1, 1), "{}", r.stderr);
    assert!(apart[0].starts_with("  MISSED "), "{apart:?}");
    assert!(
        r.stdout.contains("no test package builds apart"),
        "{}",
        r.stdout
    );
}

/// Whatever a config or the environment does to cargo's output, a build is
/// proven or the run is refused: the settings cargo has give the outcomes they
/// give without them, and a cargo that names no crate gives none.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a workspace four times: \
            cargo test -p charpente-cli --test verdict -- --ignored a_cargo_that_does_not"]
#[allow(clippy::disallowed_methods)] // writes a cargo stand-in and removes its scratch workspace
fn a_cargo_that_does_not_say_what_it_compiled_is_never_believed() {
    use std::os::unix::fs::PermissionsExt;
    let _serial = serial();
    let ws = three_crates("output");
    let plain = mutants_over_crates(&ws, &TWO_FILES, &[]).1;
    assert!(!plain.is_empty());
    let env = [("CARGO_TERM_QUIET", "true"), ("CARGO_TERM_COLOR", "always")];
    assert_eq!(
        mutants_over_crates(&ws, &TWO_FILES, &env).1,
        plain,
        "by the environment"
    );
    write(
        &ws,
        ".cargo/config.toml",
        "[term]\nquiet = true\ncolor = \"always\"\n",
    );
    assert_eq!(
        mutants_over_crates(&ws, &TWO_FILES, &[]).1,
        plain,
        "by a config"
    );

    let root = ws.parent().unwrap();
    write(
        root,
        "quiet-cargo",
        &format!(
            "#!/bin/sh\nfor a; do shift; [ \"$a\" = --verbose ] && a=--quiet; set -- \"$@\" \"$a\"; done\nexec '{}' \"$@\"\n",
            env!("CARGO")
        ),
    );
    let quiet = root.join("quiet-cargo");
    std::fs::set_permissions(&quiet, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = cargo_wrapper(
        root,
        &format!(
            "export CARGO='{}'; exec cargo-mutants \"$@\"",
            quiet.display()
        ),
    );
    let (r, none) = mutants_over_crates(&ws, &TWO_FILES, &[("PATH", &path)]);
    assert_eq!((r.code, none.len()), (2, 0), "{}", r.stdout);
    assert!(
        r.stderr.contains("can't tell whether cargo compiled"),
        "{}",
        r.stderr
    );
}

/// Where something sends every build to one directory all the same, past the
/// variables the verbs set, jobs run each other's builds, and both verbs
/// refuse the run instead of giving a verdict.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a workspace and a stand-in: \
            cargo test -p charpente-cli --test verdict -- --ignored a_run_whose_builds"]
#[allow(clippy::disallowed_methods)] // removes its scratch apps
fn a_run_whose_builds_all_went_to_one_directory_gives_no_verdict() {
    let _serial = serial();
    let ws = three_crates("forced");
    let force = |root: &Path| {
        let shared = root.join("shared").display().to_string();
        let first = format!("export CARGO_TARGET_DIR='{shared}' CARGO_BUILD_BUILD_DIR='{shared}'");
        cargo_wrapper(root, &first)
    };
    let path = force(ws.parent().unwrap());
    let extra = [&TWO_FILES[..], &["--jobs", "4"]].concat();
    let (r, none) = mutants_over_crates(&ws, &extra, &[("PATH", &path)]);
    assert_eq!((r.code, none.len()), (2, 0), "{}", r.stdout);
    assert!(
        r.stderr.contains("error: cargo did not compile "),
        "{}",
        r.stderr
    );

    let app = stand_in("forced-verdict", None, 0);
    let root = app.parent().unwrap();
    write(&app, "tests/sim.rs", ONE_IS_ONE);
    // Enough mutants that some of the four jobs surely build at the same time.
    let numbers = (1..=8).map(|n| format!("pub fn f{n}() -> u32 {{\n    {n}\n}}\n"));
    let lib = format!(
        "pub fn one() -> u32 {{\n    1\n}}\n{}",
        numbers.collect::<String>()
    );
    write(&app, "src/lib.rs", &lib);
    commit(&app);
    let out = root.join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .args(["--jobs", "4"])
        .env("PATH", force(root)));
    assert!(
        r.code == 2 && !exists(&out),
        "exit {}: {}",
        r.code,
        r.stdout
    );
    assert!(
        r.stderr.contains("error: cargo did not compile stand-in"),
        "{}",
        r.stderr
    );
}
