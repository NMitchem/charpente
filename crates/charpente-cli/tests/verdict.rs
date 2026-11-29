//! `charpente verdict`, end to end. Every way an app could switch charpente's
//! deny-list off is listed as a hole: the ambient call itself at the line that
//! makes it, or the setting that keeps the forced run from seeing it. A run
//! that cannot start leaves no record, a red sim batch is a red record, and a
//! hole is red until `verdict.toml` argues it. The anti-goal turned into an
//! oracle.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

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
/// What the forced run hands clippy after `--`, in both profiles.
const FORCED: &str = "-- -D warnings --force-warn clippy::disallowed_methods --force-warn clippy::disallowed_types --force-warn unexpected_cfgs --check-cfg 'cfg(clippy,values(\"charpente-verdict\"))'";

// Test scaffolding writes scratch crates (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn write(dir: &Path, file: &str, text: &str) {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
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
}

impl Fence {
    fn lists(&self, (file, line, name): &(&str, u64, &str)) -> bool {
        self.holes
            .iter()
            .any(|(f, l, n)| f == file && l == line && n == name)
    }
}

// Drives the built binary as a user would (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn fence_only(dir: &Path, target: &Path) -> Fence {
    let out = Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["verdict", "--fence-only", "--dir"])
        .arg(dir)
        .env("CARGO_TARGET_DIR", target)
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
    for profile in ["cargo clippy ", "cargo clippy --release "] {
        let run = format!(
            "{profile}--message-format=json --color never --keep-going --all-targets --locked --no-deps -p fence-app "
        );
        assert!(command.contains(&run), "{run}\nnot in\n{command}");
    }
    assert_eq!(
        command.matches(FORCED).count(),
        2,
        "{FORCED}\nnot twice in\n{command}"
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
            holes: &[(".cargo/config.toml", 0, "[env] CLIPPY_CONF_DIR")],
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
            holes: &[(".cargo/config.toml", 0, "[env] CLIPPY_ARGS")],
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
                (".cargo/config.toml", 0, "[env] RUSTC_BOOTSTRAP"),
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
            holes: CALL_UNDER_ONE,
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
    let scratch =
        std::env::temp_dir().join(format!("charpente-verdict-fence-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    // One target dir for every crate, so what can be reused is.
    let target = scratch.join("target");

    // The oracle can fire: the unweakened crate's call is listed, once for each
    // lint it trips and once across both profiles, and nothing else is.
    let dir = scratch.join("unweakened");
    base(&dir);
    commit(&dir);
    let fence = fence_only(&dir, &target);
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
    let fence = fence_only(&dir, &target);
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
    let fence = fence_only(&dir, &target);
    assert!(fence.passed && fence.holes.is_empty(), "{:?}", fence.holes);
    assert_eq!(fence.exit, 0);

    // A red run keeps each error's site.
    let dir = scratch.join("red");
    base(&dir);
    write(&dir, "src/lib.rs", "pub fn f() -> u8 {\n    \"x\"\n}\n");
    commit(&dir);
    let fence = fence_only(&dir, &target);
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
        let fence = fence_only(&dir, &target);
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
}

/// `charpente verdict` as a user runs it, with the variables a mutation run
/// exports removed, so the batches below run as a plain verdict's do.
// Drives the built binary as a user would (edge tooling, DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn verdict() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_charpente"));
    command
        .arg("verdict")
        .env_remove("CHARPENTE_SIM_NO_SHRINK")
        .env_remove("CHARPENTE_SIM_MASTER_SEED")
        .env_remove("CHARPENTE_SIM_FIRST_RUNS")
        .env_remove("CHARPENTE_SIM_REPORT_DIR")
        .env_remove("CHARPENTE_SEED")
        .env_remove("CHARPENTE_BASE_SEED")
        .env_remove("CARGO_MUTANTS_JOBS");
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

/// A fresh, empty scratch directory named for the test.
#[allow(clippy::disallowed_methods)]
fn scratch(test: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("charpente-verdict-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::canonicalize(&dir).unwrap()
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

/// A batch report as `sim_tests!` writes one: one check that failed once.
const RED_REPORT: &str = r#"{"master_seed":"0x1","runs":4,"passed":3,"failed":1,"skipped":0,"coverage":{},"missing_coverage":[],"checks":[{"check":"holds","status":"FAILED","passed":3,"failed":1,"skipped":0,"distinct_inputs":1,"drew_inputs":false,"skipped_reasons":[]}],"failures":[{"check":"holds","seed":"0x2a","message":"it broke","inputs":[],"faults_off":[],"replays":0,"repro":"charpente test --sim --filter holds --seed 0x2a"}],"result":"FAILED","exit":1}"#;

/// The argument the stand-in's own `std::fs::write` needs.
const STAND_IN_ARGUMENT: &str = "a stand-in for the sim harness writes its report with std::fs";

/// A committed app whose `tests/sim.rs` (a `[[test]]` named `sim`, `harness =
/// false`) stands in for `sim_tests!`: it writes `report`, when given, where
/// CHARPENTE_SIM_REPORT_DIR points, then exits `exit`. It has no charpente
/// dependency, so it builds in seconds, and a binary, so the release build runs.
fn stand_in(test: &str, report: Option<&str>, exit: i32) -> PathBuf {
    let dir = scratch(test).join("app");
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
            "    if let Some(dir) = std::env::var_os(\"CHARPENTE_SIM_REPORT_DIR\") {{\n        std::fs::write(std::path::Path::new(&dir).join(\"stand-in.json\"), {r:?}).unwrap();\n    }}\n"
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
    assert!(!out.exists(), "the stale green record is gone");
    assert!(
        !dir.join("verdict.json.tmp").exists(),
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

/// R32: CHARPENTE_SEED collapses a `run_universes!` suite to one universe and
/// CHARPENTE_BASE_SEED re-bases it, each skipping every coverage requirement,
/// so either inherited would judge less than the record says.
#[test]
fn a_refused_environment_exits_2_before_building() {
    let app = stand_in("refused-env", Some(RED_REPORT), 1);
    for (name, value, why) in [
        ("RUSTFLAGS", "-Awarnings", "changes what is compiled"),
        ("CHARPENTE_SEED", "0x1", "replays one universe"),
        ("CHARPENTE_BASE_SEED", "0x1", "re-bases its batch"),
    ] {
        let r = run(verdict()
            .arg("--dir")
            .arg(&app)
            .env(name, value)
            .env_remove("CARGO_TARGET_DIR"));
        assert_eq!(r.code, 2, "{name}: {}", r.stderr);
        for want in [&format!("{name} is set"), why, "unset it"] {
            assert!(r.stderr.contains(want), "{name}: {want}: {}", r.stderr);
        }
        assert!(!app.join("target").exists(), "{name}: nothing was built");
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
        .env("PATH", mutants_shim(app.parent().unwrap(), 101))
        .env_remove("CARGO_TARGET_DIR"));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: cargo-mutants is not installed (`cargo mutants --version` exited 101)",
        "Fix: cargo install cargo-mutants --version 27.1.0 --locked",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!app.join("target").exists(), "nothing was built");
    assert!(!out.exists(), "and no record was written");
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
    assert_eq!(
        record["sim"],
        serde_json::json!([{ "package": "stand-in", "report": serde_json::from_str::<Value>(RED_REPORT).unwrap() }])
    );
    // The stand-in's std::fs::write is a fence hole, argued and kept in the record.
    let holes = record["holes"].as_array().unwrap();
    assert_eq!(holes.len(), 1, "{holes:?}");
    assert_eq!(
        (
            &holes[0]["kind"],
            &holes[0]["file"],
            &holes[0]["name"],
            &holes[0]["argued"]
        ),
        (
            &Value::from("fence"),
            &Value::from("tests/sim.rs"),
            &Value::from("std::fs::write"),
            &Value::from(STAND_IN_ARGUMENT)
        )
    );
    assert_eq!(record["arguments"][0]["table"], "fence");
    assert_eq!(record["clippy"]["passed"], true);
    let bin = std::fs::read(target.join("release/stand-in")).unwrap();
    assert_eq!(
        record["identity"]["binaries"],
        serde_json::json!([{ "package": "stand-in", "name": "stand-in", "sha256": format!("{:x}", sha2::Sha256::digest(&bin)) }])
    );
    for want in [
        "  check holds FAILED (3 passed, 1 failed, 0 skipped)".to_string(),
        "    first failure, seed 0x2a: it broke".to_string(),
        // R39: the whole batch again, on its count; `--filter` would draw
        // other seeds for every check but the first.
        format!(
            "    shrink it: charpente test --sim --dir {} --master-seed 0x1 --runs 4\n",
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
        .env("PATH", mutants_shim(app.parent().unwrap(), 0))
        .env("CARGO_TARGET_DIR", app.parent().unwrap().join("target")));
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

/// A batch whose one check passes exactly when `stand_in::one()` is 1.
const ONE_IS_ONE: &str = r#"fn main() {
    let (status, exit) = if stand_in::one() == 1 { ("ok", 0) } else { ("FAILED", 1) };
    let report = format!(
        "{{\"master_seed\":\"0x1\",\"runs\":1,\"checks\":[{{\"check\":\"one\",\"status\":\"{status}\",\"passed\":1,\"failed\":0,\"skipped\":0}}],\"failures\":[],\"result\":\"{status}\",\"exit\":{exit}}}"
    );
    if let Some(dir) = std::env::var_os("CHARPENTE_SIM_REPORT_DIR") {
        std::fs::write(std::path::Path::new(&dir).join("stand-in.json"), report).unwrap();
    }
    std::process::exit(exit);
}
"#;

/// cargo-mutants builds each mutant in a copy of the tree, and under an
/// inherited CARGO_TARGET_DIR into that directory, where cargo's artifact hash
/// does not vary by the copy's path or its bytes: the last mutant's build then
/// looks fresh to the real tree. The verdict's baseline must judge the bytes on
/// disk, never a build another tree left. The copy here stands in for a mutant
/// that passes where the real source fails.
#[test]
#[allow(clippy::disallowed_methods)] // test scaffolding builds a second tree
fn a_build_another_tree_left_in_a_shared_target_is_never_what_the_baseline_runs() {
    let app = stand_in("shared-target", None, 0);
    write(&app, "tests/sim.rs", ONE_IS_ONE);
    edit(&app, "src/lib.rs", "    1\n", "    2\n");
    commit(&app);
    let target = app.parent().unwrap().join("target");
    let copy = app.parent().unwrap().join("copy");
    for file in ["Cargo.toml", "Cargo.lock", "src/main.rs", "tests/sim.rs"] {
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
        "the real source fails, so a pass here is the copy's build"
    );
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
    assert_eq!(
        record["result"]["reasons"],
        serde_json::json!([
            "sim: stand-in: FAILED, 1 check(s) not ok (first: one FAILED)",
            "mutation did not run: the sim batch it would judge against is red"
        ])
    );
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
        .env("PATH", mutants_shim(app.parent().unwrap(), 0))
        .env("CARGO_TARGET_DIR", app.parent().unwrap().join("target")));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "stand-in has a sim harness",
        "its batch wrote no report to",
        "stand-in.json",
        "Fix: make tests/sim.rs a `charpente_sim::sim_tests!` harness",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!out.exists());
}

/// A one-check batch that passes.
const GREEN_REPORT: &str = r#"{"master_seed":"0x1","runs":4,"checks":[{"check":"holds","status":"ok","passed":4,"failed":0,"skipped":0}],"failures":[],"result":"ok","exit":0}"#;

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
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env(
            "PATH",
            mutants_shim_listing(app.parent().unwrap(), 0, Some("[]")),
        )
        .env("CARGO_TARGET_DIR", app.parent().unwrap().join("target")));
    assert_eq!(r.code, 2, "{}", r.stderr);
    for want in [
        "charpente verdict: cargo-mutants finds no file in the lib and bin targets of stand-in that `cargo package` ships for it",
        "Fix: keep each lib and bin target's source inside its package",
    ] {
        assert!(r.stderr.contains(want), "{want}: {}", r.stderr);
    }
    assert!(!out.exists(), "no record");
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
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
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
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
}

/// R43: a file the lib compiles that cargo-mutants never walks is a hole
/// whatever its name: code `include!`d from `gen/table.in` (an untested `tax`)
/// is red until argued, and so is a data file read by `include_str!`, which a
/// `[[file]]` entry with a why argues.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in twice: \
            cargo test -p charpente-cli --test verdict -- --ignored an_included_file"]
#[allow(clippy::disallowed_methods)] // removes its scratch app
fn an_included_file_of_any_name_is_a_hole_until_argued() {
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
        format!(
            "unmutated {file}:0 compiled but cargo-mutants does not mutate it: unargued (argue it in verdict.toml, or close it)"
        )
    };
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (
            1,
            vec![unwalked("gen/table.in"), unwalked("src/schema.sql")]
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
        (1, vec![unwalked("gen/table.in")]),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "  unmutated src/schema.sql:0 compiled but cargo-mutants does not mutate it: argued: {why}\n"
        )),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
}

/// R42 (N1): `build.dep-info-basedir`, in a cargo config or inherited from
/// the environment, rewrites cargo's own dep-info and nothing the verdict reads:
/// the record's reasons, the lib's survivors among them, are the same.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a stand-in three times: \
            cargo test -p charpente-cli --test verdict -- --ignored dep_info_basedir"]
#[allow(clippy::disallowed_methods)] // test scaffolding drops the config and removes its scratch app
fn dep_info_basedir_changes_nothing_the_verdict_judges() {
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
    commit(&app);
    let (code, record, stdout) = verdict_of(&app);
    assert_eq!(
        (code, reasons(&record)),
        (1, want.clone()),
        "config: {stdout}"
    );
    std::fs::remove_dir_all(app.join(".cargo")).unwrap();
    commit(&app);
    let base = app.join("src");
    let (code, record, stdout) = verdict_with(
        &app,
        &[("CARGO_BUILD_DEP_INFO_BASEDIR", base.to_str().unwrap())],
    );
    assert_eq!((code, reasons(&record)), (1, want), "environment: {stdout}");
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
}

/// Task 8's `templates/verdict.toml`, written by each scaffold test until Task
/// 8 ships it (ruling R3), and what Task 8's rule adds to it: the one hole no
/// property can reach.
const TEMPLATE: &str = "# What `charpente verdict` may leave unjudged in this app, each with why
# (GUIDE §8, \"Accepting a change: charpente verdict\"). Every entry is copied
# into the record, and one that matches nothing fails the verdict.

[[file]]
path = \"src/main.rs\"
why = \"starts the server from the environment; no sim check runs a binary, and the app it serves is the one the sim judges\"

[[untested]]
function = \"src/lib.rs: build_app\"
why = \"its one mutant, Ok(Default::default()), cannot compile, since an App has no Default; every sim check boots the app through it, so a route or job it failed to mount fails them\"
";

/// The workspace's target directory, from the binary under test, so a
/// scaffold's build reuses the dependency graph already compiled here. The
/// verdict cleans the scaffold's own artifacts around its mutation run, so the
/// next build never runs the last mutant.
fn target_dir() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_charpente"))
        .parent()
        .and_then(Path::parent)
        .expect("the binary lives at <target>/<profile>/charpente")
        .to_path_buf()
}

/// `charpente new <name>`, built against this workspace (`[patch.crates-io]`
/// with absolute paths) on the workspace's Cargo.lock, with `cargo update -w`
/// adding the scaffold's own entry so the verdict's `--locked` builds accept
/// it, `TEMPLATE` as its verdict.toml, and committed (R20).
#[allow(clippy::disallowed_methods)] // test scaffolding rewrites the scaffold
fn patched_scaffold(name: &str) -> PathBuf {
    let dir = scratch(name);
    let r = run(Command::new(env!("CARGO_BIN_EXE_charpente"))
        .args(["new", name])
        .current_dir(&dir));
    assert_eq!(r.code, 0, "{}", r.stderr);
    let app = dir.join(name);
    let ws = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str(&format!(
        "\n[patch.crates-io]\ncharpente = {{ path = {:?} }}\ncharpente-sim = {{ path = {:?} }}\n",
        ws.join("crates/charpente"),
        ws.join("crates/charpente-sim")
    ));
    write(&app, "Cargo.toml", &manifest);
    std::fs::copy(ws.join("Cargo.lock"), app.join("Cargo.lock")).unwrap();
    sh(&app, "cargo", &["update", "-w", "--offline"]);
    write(&app, "verdict.toml", TEMPLATE);
    commit(&app);
    app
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
        .envs(env.iter().copied())
        .env("CARGO_TARGET_DIR", target_dir()));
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
        [format!(
            "survivor {file}:{line} {name}: unargued (argue it in verdict.toml, or close it)"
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
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
}

/// cargo-mutants makes no mutant of a method named `new` that returns `Self`,
/// so a constructor's validation is invisible to the mutation run: the verdict
/// names it as unmutated, at its line, and is red until it is argued.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a scaffold: \
            cargo test -p charpente-cli --test verdict -- --ignored a_constructor"]
#[allow(clippy::disallowed_methods)] // test scaffolding removes its scratch scaffold
fn a_constructor_is_unmutated_and_named() {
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
        [format!(
            "unmutated src/lib.rs:{line} Note::new: unargued (argue it in verdict.toml, or close it)"
        )]
    );
    assert!(
        stdout.contains(&format!(
            "  unmutated src/lib.rs:{line} Note::new: UNARGUED\n"
        )),
        "{stdout}"
    );
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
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
    let target = app.parent().unwrap().join("target");
    let shim = mutants_shim(app.parent().unwrap(), 0);
    let out = app.join("verdict.json");
    let r = run(verdict()
        .arg("--dir")
        .arg(&app)
        .arg("--out")
        .arg(&out)
        .env("PATH", &shim)
        .env("CARGO_TARGET_DIR", &target));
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
            .env("PATH", &shim)
            .env("CARGO_TARGET_DIR", &target))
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
    let check = || {
        run(verdict()
            .arg("--check")
            .arg(&out)
            .arg("--dir")
            .arg(&app)
            .env("CARGO_TARGET_DIR", target_dir()))
    };
    let r = check();
    assert_eq!(r.code, 0, "{}", r.stderr);
    edit(&app, "src/lib.rs", "pub fn build_app", "pub  fn build_app");
    let r = check();
    assert_eq!(r.code, 2, "{}", r.stderr);
    assert!(r.stderr.contains("the record's source is"), "{}", r.stderr);
    let _ = std::fs::remove_dir_all(app.parent().unwrap());
}
