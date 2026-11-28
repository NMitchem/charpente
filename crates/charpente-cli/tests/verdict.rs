//! `charpente verdict`'s fence, end to end. Every way an app could switch
//! charpente's deny-list off is listed as a hole: the ambient call itself at
//! the line that makes it, or the setting that keeps the forced run from
//! seeing it. The anti-goal turned into an oracle.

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

#[test]
#[allow(clippy::disallowed_methods)] // drives the built binary
fn the_verb_is_not_built_beyond_its_fence_stage() {
    for args in [
        &[][..],
        &["--dir", "."][..],
        &["--fence-only", "--out", "x"][..],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_charpente"))
            .arg("verdict")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(stderr.lines().count(), 1, "{stderr}");
        for want in [
            "charpente verdict is not built yet",
            "--fence-only [--dir PATH]",
            "(for charpente's own tests)",
        ] {
            assert!(stderr.contains(want), "{args:?}: {stderr}");
        }
    }
}
