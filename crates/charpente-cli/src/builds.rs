//! Where the cargo commands of `charpente verdict` and `charpente test
//! --mutants` build: in directories that nothing else writes.
//!
//! cargo names an artifact of a workspace's own crates the same whatever tree
//! it was built from, and takes one no older than the sources for built. So in
//! a directory that two trees share (two checkouts of an app, or two mutants'
//! copies), one tree's tests can run the other's build, and a mutant that
//! nothing notices can read as caught.
//!
//! cargo builds in two directories. Test programs, and what cargo tells a
//! fresh build by, lie in the second, the build directory. It is the target
//! directory unless a cargo config sets `build.build-dir`, and then
//! `CARGO_TARGET_DIR` no longer moves it. Observed 2026-12-26 with 0.8.1 under
//! one `build.build-dir` and `--jobs 4`: 26 of 40 mutants got the wrong
//! outcome, and an app with a surviving mutant got a green verdict. So every
//! command that builds gets both variables, which cargo reads before any
//! config.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Makes `command`, a cargo command, build in `dir`, whatever a cargo config
/// or the environment it inherits says. cargo reads a relative `dir` from the
/// directory it runs in.
pub(crate) fn build_in<'a>(command: &'a mut Command, dir: &Path) -> &'a mut Command {
    command
        .env("CARGO_TARGET_DIR", dir)
        .env("CARGO_BUILD_BUILD_DIR", dir)
}

/// `build_in` for a cargo-mutants pass. cargo-mutants runs cargo at the root
/// of each scratch copy, so each copy builds in its own `target/`, and deletes
/// it with the copy.
pub(crate) fn build_in_each_copy(command: &mut Command) -> &mut Command {
    build_in(command, Path::new("target"))
}

/// The directory for the builds of the workspace at `root` itself:
/// `<scratch>/build/<key>`, the key the first 16 hex digits of the sha256 of
/// `root`. Nothing but these builds of this checkout writes there, so no build
/// another tree left can look fresh to them, and they never need `cargo
/// clean`, which in a shared directory deletes other packages' same-named
/// artifacts.
pub(crate) fn own_dir(root: &Path, scratch: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let key = format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()));
    scratch.join("build").join(&key[..16])
}

/// What cargo's own lines say of one crate in a build that cargo-mutants
/// logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Built {
    /// cargo compiled it for this build.
    Compiled,
    /// cargo found a finished build of it and used that.
    Found,
    /// The build succeeded, and the crate is not among those it names.
    NotInIt,
    /// The same of a build by nextest, which proves nothing: under it cargo
    /// names only what it compiles, so it may have found the crate.
    ByNextest,
    /// Nothing to go by, and why.
    Unknown(&'static str),
}

/// Whether the build in `log`, one scenario's log by cargo-mutants 27.1.0, was
/// of `package` as it stood then. cargo-mutants builds with `cargo test
/// --no-run --verbose`, and under `--verbose` cargo names every crate of the
/// build in one line, `Compiling` or `Fresh`, a crate of the workspace with
/// its path. Only that phase counts: after it come the tests' own lines, and a
/// test can print anything. Where a `.cargo/mutants.toml` sets `test_tool` to
/// nextest, the build is `cargo nextest run --no-run --verbose`
/// (`Built::ByNextest`).
pub(crate) fn built(log: &str, package: &str) -> Built {
    let mut lines = log.lines().map(plain);
    let Some(command) = lines.find(|l| l.starts_with("*** ") && l.contains(" --no-run ")) else {
        return Built::Unknown("its log holds no `cargo test --no-run`");
    };
    let (mut named, mut found, mut done) = (false, false, false);
    for line in lines {
        if let Some(result) = line.strip_prefix("*** result: ") {
            done = result.trim() == "Success";
            break;
        }
        let mut words = line.split_whitespace();
        let compiled = match words.next() {
            Some("Compiling") => true,
            Some("Fresh") => false,
            _ => continue,
        };
        let (Some(name), Some(version)) = (words.next(), words.next()) else {
            continue;
        };
        if !version.starts_with('v') {
            continue;
        }
        named = true;
        if name == package && words.next().is_some_and(|path| path.starts_with('(')) {
            if compiled {
                return Built::Compiled;
            }
            found = true;
        }
    }
    // A build is asked for its test packages by name, so it names those.
    let asked = command.contains(&format!(" --package={package}@"));
    let by_test = command.contains(" test --no-run ");
    match (named, found, done) {
        (_, true, _) => Built::Found,
        (_, _, true) if !asked && !by_test => Built::ByNextest,
        (false, ..) => Built::Unknown("its build names no crate as Compiling or Fresh"),
        _ if asked => Built::Unknown("its build was asked for the crate and does not name it"),
        (.., true) => Built::NotInIt,
        (.., false) => Built::Unknown("its build stopped before it reached the crate"),
    }
}

/// `line` without the colours a `term.color` of `always` puts into it.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some((before, after)) = rest.split_once("\x1b[") {
        out.push_str(before);
        rest = after
            .find(|c: char| c.is_ascii_alphabetic())
            .map_or("", |end| &after[end + 1..]);
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mutant's log by cargo-mutants 27.1.0 (cargo 1.100, 2026-12-26), less
    /// most of its lines: `lines` are cargo's in the build phase, and the
    /// tests' own output follows.
    fn log(lines: &str, result: &str) -> String {
        format!(
            "\n*** src/main.rs:2:5: replace main -> std::io::Result<()> with Ok(())\n\n\
             *** mutation diff:\n--- src/main.rs\n+++ replace main\n@@ -1,3 +1,3 @@\n\
             \x20    Compiling app v0.1.0 (/a/line/of/the/source)\n\n\
             *** /bin/cargo test --no-run --verbose --package=app@0.1.0\n{lines}\n\
             *** result: {result}\n\n\
             *** /bin/cargo test --verbose --package=app@0.1.0\n\
             \x20  Compiling app v0.1.0 (/what/a/test/prints)\n\n*** result: Success\n"
        )
    }

    const COMPILED: &str = "       Fresh serde v1.0.230
       Dirty app v0.1.0 (/tmp/copy.tmp): the file `src/main.rs` has changed (1798295297.185304591s)
   Compiling app v0.1.0 (/tmp/copy.tmp)
     Running `/bin/rustc --crate-name app --edition=2024 src/lib.rs`
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.13s";
    const FOUND: &str = "       Fresh serde v1.0.230
       Fresh app v0.1.0 (/tmp/copy.tmp)
    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.03s";
    const MODEL_AND_APP: &str = "   Compiling model v0.1.0 (/tmp/copy.tmp/model)
   Compiling app v0.1.0 (/tmp/copy.tmp/app)";

    #[test]
    fn a_build_counts_by_cargos_line_for_the_mutated_crate_and_by_no_other() {
        let app = |lines, result| built(&log(lines, result), "app");
        assert_eq!(app(COMPILED, "Success"), Built::Compiled);
        assert_eq!(
            app(FOUND, "Success"),
            Built::Found,
            "neither the diff nor a test counts"
        );
        assert_eq!(
            app(
                &format!("{COMPILED}\nerror[E0277]: no Default"),
                "Failure(101)"
            ),
            Built::Compiled,
            "a mutant that does not compile was built from its own source"
        );
        let found_model = MODEL_AND_APP.replace("Compiling model", "    Fresh model");
        let model = |lines: &str| built(&log(lines, "Success"), "model");
        assert_eq!(model(MODEL_AND_APP), Built::Compiled);
        assert_eq!(
            model(&found_model),
            Built::Found,
            "app's line says nothing of model's"
        );
        assert_eq!(model(COMPILED), Built::NotInIt);
        assert_eq!(
            model("   Compiling model v0.1.0\n   Compiling app v0.1.0 (/tmp/copy.tmp)"),
            Built::NotInIt,
            "a registry crate of that name has no path"
        );
    }

    #[test]
    fn a_build_whose_log_does_not_say_is_unknown_never_compiled() {
        let unknown = |log: &str| matches!(built(log, "app"), Built::Unknown(_));
        assert!(unknown(""), "an empty log");
        assert!(unknown(&COMPILED.replace("Dirty", "")), "no build phase");
        assert!(unknown(&log("", "Success")), "a cargo that names no crate");
        assert!(unknown(&log("   Building app\n   Compiled app", "Success")));
        let no_app = "   Compiling serde v1.0.230";
        assert!(
            unknown(&log(no_app, "Success")),
            "asked for app, and does not name it"
        );
        for result in ["Failure(101)", "Timeout"] {
            assert!(
                matches!(built(&log(no_app, result), "model"), Built::Unknown(_)),
                "stopped before the crate: {result}"
            );
        }
    }

    #[test]
    fn under_nextest_only_a_compiled_crate_is_proven() {
        let nextest = |lines| {
            log(lines, "Success").replace(
                "cargo test --no-run --verbose",
                "cargo nextest run --no-run --verbose",
            )
        };
        let app = "   Compiling app v0.1.0 (/tmp/copy.tmp)";
        assert_eq!(built(&nextest(app), "app"), Built::Compiled);
        for lines in [app, ""] {
            assert_eq!(built(&nextest(lines), "model"), Built::ByNextest, "{lines}");
        }
        assert!(
            matches!(built(&nextest(""), "app"), Built::Unknown(_)),
            "asked for app, so cargo found it"
        );
    }

    #[test]
    fn colours_do_not_hide_cargos_lines() {
        let colour = |lines: &str| {
            let lines = lines.replace("   Compiling", "\x1b[1m\x1b[92m   Compiling\x1b[0m");
            lines.replace("       Fresh", "\x1b[1m\x1b[92m       Fresh\x1b[0m")
        };
        assert_eq!(
            built(&log(&colour(COMPILED), "Success"), "app"),
            Built::Compiled
        );
        assert_eq!(built(&log(&colour(FOUND), "Success"), "app"), Built::Found);
    }
}
