//! `charpente new` — the scaffold's oracles (spec 2026-09-13-publish-path §7).
//! Refusals by name; seven files and nothing else; no placeholder survives.
//! Tasks 4 and 5 add the end-to-end build and the GUIDE byte-diff below.

mod support;

use std::path::{Path, PathBuf};
use std::process::Command;

use scratch::Scratch;

mod scratch;

// Process spawning and scratch directories are edge tooling here, outside
// the deterministic core (DESIGN.md §1): this file drives the built binary
// as a real subprocess, exactly as a user would.
// `charpente test --mutants` exports CHARPENTE_SIM_NO_SHRINK,
// CHARPENTE_SIM_MASTER_SEED and, in its first pass, CHARPENTE_SIM_FIRST_RUNS
// to every test it runs, these included, with CHARPENTE_SIM_STOP_AT_FAILURE on
// a mutant's, and `charpente verdict`'s baseline adds
// CHARPENTE_SIM_REPORT_DIR; removed here, so the batches below shrink,
// draw their own seeds, run in full and write no report over the verdict's,
// asserting the same exit codes whatever runs them.
#[allow(clippy::disallowed_methods)]
fn charpente() -> Command {
    let mut command = support::without_package_env(Command::new(env!("CARGO_BIN_EXE_charpente")));
    command
        .env_remove("CHARPENTE_SIM_NO_SHRINK")
        .env_remove("CHARPENTE_SIM_MASTER_SEED")
        .env_remove("CHARPENTE_SIM_FIRST_RUNS")
        .env_remove("CHARPENTE_SIM_STOP_AT_FAILURE")
        .env_remove("CHARPENTE_SIM_REPORT_DIR");
    command
}

/// A fresh, empty scratch directory named for the test.
fn scratch(test: &str) -> Scratch {
    Scratch::new(&format!("new-{test}"))
}

// Reading back what the verb wrote is edge tooling (DESIGN.md §1): the
// oracle inspects the filesystem, the core under test never does.
#[allow(clippy::disallowed_methods)]
fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn run_in(dir: &Path, args: &[&str]) -> (i32, String, String) {
    let out = charpente().current_dir(dir).args(args).output().unwrap();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn no_name_is_a_usage_error() {
    let dir = scratch("no-name");
    let (code, _, err) = run_in(&dir, &["new"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(err.contains("usage: charpente new <name>"), "{err}");
}

// Looking at what a run left is edge tooling (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn exists(path: &Path) -> bool {
    path.exists()
}

#[test]
fn a_name_cargo_would_reject_is_refused_with_the_rule_and_an_example() {
    let dir = scratch("bad-name");
    let (code, _, err) = run_in(&dir, &["new", "123app"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(
        err.contains("`123app` is not a crate name — cargo needs `[a-zA-Z][a-zA-Z0-9_-]*`; write `charpente new my-app`"),
        "{err}"
    );
    assert!(
        !exists(&dir.join("123app")),
        "a refused name must write nothing"
    );
}

#[test]
fn a_rust_keyword_is_refused_because_the_ident_cannot_be_used() {
    let dir = scratch("keyword");
    let (code, _, err) = run_in(&dir, &["new", "match"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(
        err.contains("`match` is a Rust keyword, so `use match::…` cannot compile — pick another name, e.g. `charpente new match-app`"),
        "{err}"
    );
}

#[test]
fn a_reserved_crate_or_build_dir_name_is_refused_because_the_scaffold_cannot_build() {
    let dir = scratch("reserved");
    let (code, _, err) = run_in(&dir, &["new", "deps"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(
        err.contains(
            "`deps` is reserved — `deps` names a built-in crate or one of cargo's build \
             directories, so the scaffold cannot build; pick another name, e.g. `charpente new \
             deps-app`"
        ),
        "{err}"
    );
    assert!(
        !exists(&dir.join("deps")),
        "a refused name must write nothing"
    );
}

#[test]
fn a_second_positional_argument_is_a_usage_error() {
    let dir = scratch("second-arg");
    let (code, _, err) = run_in(&dir, &["new", "foo", "bar"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(
        err.contains("error: `charpente new` takes one name, got 2 arguments"),
        "{err}"
    );
    assert!(err.contains("usage: charpente new <name>"), "{err}");
    assert!(
        !exists(&dir.join("foo")),
        "a refused invocation must write nothing"
    );
}

#[test]
// Seeding the target path before refusing it is edge tooling (DESIGN.md
// §1): setup for the oracle, not a write the verb under test performs.
#[allow(clippy::disallowed_methods)]
fn an_existing_path_is_never_written_into() {
    let dir = scratch("exists");
    std::fs::create_dir_all(dir.join("taken")).unwrap();
    std::fs::write(dir.join("taken/keep.txt"), "untouched").unwrap();
    let (code, _, err) = run_in(&dir, &["new", "taken"]);
    assert_eq!(code, 2, "stderr: {err}");
    assert!(
        err.contains("already exists — `charpente new` never writes into an existing directory; pick another name or remove it"),
        "{err}"
    );
    assert_eq!(read(&dir.join("taken/keep.txt")), "untouched");
    assert!(!exists(&dir.join("taken/Cargo.toml")));
}

const SEVEN: [&str; 7] = [
    "Cargo.toml",
    "clippy.toml",
    ".gitignore",
    "src/lib.rs",
    "src/main.rs",
    "tests/sim.rs",
    "verdict.toml",
];

#[test]
#[allow(clippy::disallowed_methods)] // read_dir: counting what the verb wrote, edge tooling
fn success_writes_exactly_seven_files_and_names_them() {
    let dir = scratch("success");
    let (code, out, err) = run_in(&dir, &["new", "my-app"]);
    assert_eq!(code, 0, "stderr: {err}");
    let app = dir.join("my-app");
    for rel in SEVEN {
        assert!(app.join(rel).is_file(), "missing {rel}");
        assert!(out.contains(rel), "stdout must list {rel}:\n{out}");
    }
    assert!(
        out.contains("cargo clippy")
            && out.contains("charpente test --sim")
            && out.contains("charpente test --mutants --file src/lib.rs --test-package my-app"),
        "{out}"
    );
    // Exactly seven: nothing else at the top level or under src/ and tests/.
    let mut found = Vec::new();
    for sub in ["", "src", "tests"] {
        for entry in std::fs::read_dir(app.join(sub)).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_file() {
                let rel = if sub.is_empty() {
                    entry.file_name().to_string_lossy().into_owned()
                } else {
                    format!("{sub}/{}", entry.file_name().to_string_lossy())
                };
                found.push(rel);
            }
        }
    }
    found.sort();
    let mut expected: Vec<String> = SEVEN.iter().map(|s| s.to_string()).collect();
    expected.sort();
    assert_eq!(found, expected);
    assert_eq!(
        read(&app.join("verdict.toml")),
        include_str!("../templates/verdict.toml")
    );
}

#[test]
fn no_placeholder_survives_rendering_and_the_ident_is_underscored() {
    let dir = scratch("render");
    let (code, _, err) = run_in(&dir, &["new", "my-app"]);
    assert_eq!(code, 0, "stderr: {err}");
    let app = dir.join("my-app");
    for rel in SEVEN {
        let text = read(&app.join(rel));
        assert!(
            !text.contains("{{"),
            "{rel} still carries a placeholder:\n{text}"
        );
    }
    assert!(read(&app.join("Cargo.toml")).contains("name = \"my-app\""));
    assert!(read(&app.join("src/main.rs")).contains("my_app::build_app"));
    assert!(read(&app.join("tests/sim.rs")).contains("use my_app::"));
    assert!(read(&app.join("Cargo.toml")).contains("charpente = \"0.9\""));
    assert!(read(&app.join("Cargo.toml")).contains("rust-version = \"1.99\""));
}

/// The workspace's target directory, derived from the binary under test so
/// the scaffold's build shares the dependency graph already compiled here
/// (`target/<profile>/charpente` → `target`).
fn target_dir() -> PathBuf {
    Path::new(env!("CARGO_BIN_EXE_charpente"))
        .parent()
        .and_then(Path::parent)
        .expect("the test binary lives at <target>/<profile>/charpente")
        .to_path_buf()
}

fn run_ok(cmd: &mut Command, what: &str) {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{what} failed (exit {:?})\nstdout:\n{}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The scaffold, built against THIS workspace rather than crates.io. The
/// Cargo book's own mechanism for an unpublished version: `[patch.crates-io]`
/// satisfies the app's `charpente = "0.9"` with the path crate's 0.9.0
/// whether or not the registry has it yet. The only delta from a stranger's
/// build is the registry itself, which scripts/publish.sh's dry-run covers.
#[test]
// Rewriting the scaffold's Cargo.toml to add [patch.crates-io] is edge
// tooling (DESIGN.md §1): the test rig setting up the build, not the
// verb or the app code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn a_scaffolded_app_is_fmt_clean_clippy_clean_under_the_fence_and_green_under_the_sim() {
    let dir = scratch("e2e");
    let (code, _, err) = run_in(&dir, &["new", "e2e"]);
    assert_eq!(code, 0, "stderr: {err}");
    let app = dir.join("e2e");

    let ws = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str(&format!(
        "\n[patch.crates-io]\ncharpente = {{ path = {:?} }}\ncharpente-sim = {{ path = {:?} }}\n",
        ws.join("crates/charpente"),
        ws.join("crates/charpente-sim")
    ));
    std::fs::write(app.join("Cargo.toml"), manifest).unwrap();
    pin_to_workspace_lock(&ws, &app);

    let target = target_dir();
    run_ok(
        support::without_package_env(Command::new("cargo"))
            .current_dir(&app)
            .env("CARGO_TARGET_DIR", &target)
            .args(["fmt", "--check"]),
        "cargo fmt --check on the scaffold",
    );
    // `-D warnings` with the emitted clippy.toml in force: the fence is live
    // against the template's own code, and any unused import fails here.
    run_ok(
        support::without_package_env(Command::new("cargo"))
            .current_dir(&app)
            .env("CARGO_TARGET_DIR", &target)
            .args(["clippy", "--all-targets", "--", "-D", "warnings"]),
        "cargo clippy under the scaffold's fence",
    );
    run_ok(
        charpente()
            .current_dir(&app)
            .env("CARGO_TARGET_DIR", &target)
            .args(["test", "--sim", "--runs", "64"]),
        "charpente test --sim on the scaffold",
    );

    // One batch per process. Each of these checks fails by what it finds and
    // hides it: it starts a batch of its own, whose one check holds, or the
    // file's own main again. Either would report green and end the process.
    let checks = read(&app.join("tests/sim.rs"));
    for (hides, batch) in [
        ("by a second harness", "again::batch()"),
        ("by its own main", "(main as fn())()"),
    ] {
        let sim = format!(
            "fn hides(_: &mut charpente_sim::Sim) -> Result<(), String> {{\n    {batch};\n    Ok(())\n}}\n\ncharpente_sim::sim_tests!(hides);\n\n#[allow(dead_code)]\nmod again {{\n    fn hides(_: &mut charpente_sim::Sim) -> Result<(), String> {{\n        Ok(())\n    }}\n    charpente_sim::sim_tests!(hides);\n    pub fn batch() {{\n        main()\n    }}\n}}\n"
        );
        std::fs::write(app.join("tests/sim.rs"), sim).unwrap();
        let out = support::without_package_env(Command::new("cargo"))
            .current_dir(&app)
            .env("CARGO_TARGET_DIR", &target)
            .args(["test", "--test", "sim", "--", "--runs", "2"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("error: a second sim batch was started inside the first")
                && err.contains("(exit status: 2)"),
            "{hides}: {err}"
        );
    }
    std::fs::write(app.join("tests/sim.rs"), checks).unwrap();

    // The app's fence stands between it and charpente's own production edge,
    // and the harness its sim runs in: each entry that names one is an error
    // where the lib uses it.
    let edge: Vec<String> = read(&app.join("clippy.toml"))
        .lines()
        .filter_map(|l| l.trim().strip_prefix("{ path = \"")?.split('"').next())
        .filter(|p| p.starts_with("charpente"))
        .map(str::to_string)
        .collect();
    assert!(edge.len() > 10, "the fence lost charpente's edge: {edge:?}");
    let mut lib = read(&app.join("src/lib.rs"));
    for (n, path) in edge.iter().enumerate() {
        let used = match path.rsplit("::").next().unwrap() {
            "new" if path.contains("Disk") || path.contains("Store") => format!("{path}(\"a\")"),
            _ => path.clone(),
        };
        lib.push_str(&format!(
            "\npub fn edge_{n}() {{\n    let _ = {used};\n}}\n"
        ));
    }
    std::fs::write(app.join("src/lib.rs"), lib).unwrap();
    let manifest = read(&app.join("Cargo.toml"));
    let sim = manifest
        .lines()
        .find(|l| l.starts_with("charpente-sim = \""))
        .unwrap();
    let with_sim = format!("[dependencies]\n{sim}\n");
    let manifest = manifest.replacen("[dependencies]\n", &with_sim, 1);
    std::fs::write(app.join("Cargo.toml"), manifest).unwrap();
    let out = support::without_package_env(Command::new("cargo"))
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", &target)
        // CARGO_TERM_COLOR=always, as on CI, would put escapes into "error: ".
        .args(["clippy", "--lib", "--color", "never"])
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    for path in &edge {
        let want = ["method", "type"].map(|w| format!("error: use of a disallowed {w} `{path}`"));
        assert!(want.iter().any(|w| err.contains(w)), "{path}:\n{err}");
    }
}

/// README's "Use", red half: delete the scaffold's `tx.enqueue` and
/// `charpente test --sim` goes red on the second property with a seed, and
/// the seed replays. Until the launch-run spec (2026-10-06, §5) nothing ran
/// it, and the e2e test above proves only the green half. The master seed
/// fixes the batch, and the assertions name the reason (ack-durability), so a
/// re-keyed fault stream that still fails for this reason keeps the pin
/// meaningful.
#[test]
// Rewriting the scaffold's manifest and src/lib.rs is edge tooling
// (DESIGN.md §1): the rig making README's edit, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn deleting_the_scaffolds_enqueue_turns_the_second_property_red_with_a_seed_that_replays() {
    let dir = scratch("red");
    let (code, _, err) = run_in(&dir, &["new", "red"]);
    assert_eq!(code, 0, "stderr: {err}");
    let app = dir.join("red");

    let ws = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str(&format!(
        "\n[patch.crates-io]\ncharpente = {{ path = {:?} }}\ncharpente-sim = {{ path = {:?} }}\n",
        ws.join("crates/charpente"),
        ws.join("crates/charpente-sim")
    ));
    std::fs::write(app.join("Cargo.toml"), manifest).unwrap();
    pin_to_workspace_lock(&ws, &app);

    // README: "delete the `tx.enqueue` line in `src/lib.rs`".
    let lib = read(&app.join("src/lib.rs"));
    let line = "    tx.enqueue(Echo { note: id });\n";
    assert_eq!(
        lib.matches("tx.enqueue").count(),
        1,
        "README names one `tx.enqueue` line in the scaffold's src/lib.rs:\n{lib}"
    );
    std::fs::write(app.join("src/lib.rs"), lib.replacen(line, "", 1)).unwrap();

    let target = target_dir();
    let batch = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", &target)
        .args(["test", "--sim", "--master-seed", "0x1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&batch.stdout);
    assert_eq!(
        batch.status.code(),
        Some(1),
        "README: the second property goes red\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&batch.stderr)
    );
    assert!(
        !stdout.contains("sim failure in acked_note_survives_a_restart"),
        "the first property does not depend on the enqueue:\n{stdout}"
    );
    let start = stdout
        .find("sim failure in acked_post_implies_the_echo_after_recovery: ")
        .unwrap_or_else(|| panic!("the second property is the one that fails:\n{stdout}"));
    let rest = &stdout[start..];
    let repro_at = rest
        .find("  repro:  ")
        .expect("a failure block ends with its repro line");
    let end = repro_at + rest[repro_at..].find('\n').expect("the repro line ends");
    let block = &rest[..end];
    assert!(
        block.contains("ack-durability violated"),
        "and it fails for the reason the deletion causes:\n{block}"
    );

    let repro = block[repro_at..]
        .trim_start()
        .strip_prefix("repro:  ")
        .unwrap();
    let args: Vec<&str> = repro.split_whitespace().collect();
    assert_eq!(args[0], "charpente", "{repro}");
    let replay = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", &target)
        .args(&args[1..])
        .output()
        .unwrap();
    let replayed = String::from_utf8_lossy(&replay.stdout);
    assert_eq!(
        replay.status.code(),
        Some(1),
        "the seed replays red:\n{replayed}"
    );
    // A replay is one run, so it shrinks nothing: its block is the batch's,
    // less the lines only shrinking prints, byte for byte.
    let unshrunk = block
        .lines()
        .filter(|l| !l.starts_with("  shrunk: ") && !l.starts_with("  before shrinking: "))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        block.contains("\n  shrunk: "),
        "the batch shrinks the check's first failure:\n{block}"
    );
    assert!(
        replayed.contains(&unshrunk),
        "README: the seed replays — the same block, byte for byte\nbatch:\n{block}\nreplay:\n{replayed}"
    );
}

/// The first ```toml block after GUIDE §1's heading, verbatim.
fn guide_section_1_cargo_toml() -> String {
    let guide = read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/GUIDE.md"));
    let section = guide
        .split("## 1. Project setup")
        .nth(1)
        .expect("docs/GUIDE.md has a `## 1. Project setup` heading");
    let block = section
        .split("```toml\n")
        .nth(1)
        .expect("GUIDE §1 has a ```toml block");
    block
        .split("```")
        .next()
        .expect("the ```toml block is closed")
        .to_string()
}

/// The doc is the spec: the file the verb writes and the file the guide
/// shows are one file, held together here (the describe_contract pattern).
#[test]
fn the_rendered_cargo_toml_is_guide_section_1s_block_byte_for_byte() {
    let dir = scratch("guide-diff");
    let (code, _, err) = run_in(&dir, &["new", "myapp"]);
    assert_eq!(code, 0, "stderr: {err}");
    let rendered = read(&dir.join("myapp/Cargo.toml"));
    let documented = guide_section_1_cargo_toml();
    assert_eq!(
        rendered, documented,
        "\n`charpente new myapp` writes a Cargo.toml that is not the block GUIDE §1 shows — \
         the doc is the spec (hard rule 6); update whichever one drifted.\n"
    );
}

/// Every entry in the emitted clippy.toml is an entry in the workspace's,
/// character for character — the app's fence is a subset of the platform's,
/// never a paraphrase of it.
#[test]
fn the_emitted_clippy_toml_is_a_subset_of_the_workspace_fence() {
    let dir = scratch("clippy-subset");
    let (code, _, err) = run_in(&dir, &["new", "myapp"]);
    assert_eq!(code, 0, "stderr: {err}");
    let emitted = read(&dir.join("myapp/clippy.toml"));
    let workspace = read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clippy.toml"));
    let entries: Vec<&str> = emitted
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("{ path = "))
        .collect();
    assert!(
        entries.len() >= 20,
        "the emitted fence lost its entries: {}",
        entries.len()
    );
    for entry in entries {
        assert!(
            workspace.contains(entry),
            "emitted clippy.toml carries an entry the workspace fence does not:\n{entry}"
        );
    }
}

/// A pinned replay depends on the resolved storage-engine version, so a patched
/// scaffold resolves against the workspace's Cargo.lock, not crates.io's newest.
#[allow(clippy::disallowed_methods)]
fn pin_to_workspace_lock(ws: &Path, app: &Path) {
    std::fs::copy(ws.join("Cargo.lock"), app.join("Cargo.lock")).unwrap();
}

/// A scaffold named `name`, its manifest patched to build against THIS
/// workspace.
// Rewriting the scaffold's manifest is edge tooling (DESIGN.md §1): the rig
// setting up the build, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn patched_scaffold(name: &str) -> Scratch {
    let dir = scratch(name);
    let (code, _, err) = run_in(&dir, &["new", name]);
    assert_eq!(code, 0, "stderr: {err}");
    let app = dir.at(name);
    let ws = std::fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")).unwrap();
    let mut manifest = read(&app.join("Cargo.toml"));
    manifest.push_str(&format!(
        "\n[patch.crates-io]\ncharpente = {{ path = {:?} }}\ncharpente-sim = {{ path = {:?} }}\n",
        ws.join("crates/charpente"),
        ws.join("crates/charpente-sim")
    ));
    std::fs::write(app.join("Cargo.toml"), manifest).unwrap();
    pin_to_workspace_lock(&ws, &app);
    app
}

/// The seed the scaffold replays in both build modes below, chosen because it
/// tells them apart without the redb table, which few seeds do: 1 of 2500
/// random ones, each replayed on 2026-12-23 in release with the table and
/// without it. So a seed picked at random would let this test pass with the
/// table gone. This one came from the scaffold's batch, `--runs 4000
/// --master-seed 0x1`, run both ways: its run gave up with the table and
/// passed without it, the one outcome of 16000 that moved.
const MODES_SEED: &str = "0x52d5d22eb51aa6c3";

/// `app`'s JSON report of `MODES_SEED`, from `cargo test` in `mode`, its release
/// profile's `opt-level` set to `opt_level` when given.
#[allow(clippy::disallowed_methods)] // running cargo over the scaffold is edge tooling
fn replay_modes_seed(app: &Path, mode: &[&str], opt_level: Option<&str>) -> String {
    let mut cargo = support::without_package_env(Command::new("cargo"));
    cargo
        .current_dir(app)
        .env("CARGO_TARGET_DIR", target_dir())
        .env_remove("CARGO_PROFILE_RELEASE_OPT_LEVEL")
        .env_remove("CHARPENTE_SIM_NO_SHRINK");
    if let Some(level) = opt_level {
        cargo.env("CARGO_PROFILE_RELEASE_OPT_LEVEL", level);
    }
    let out = cargo
        .arg("test")
        .args(mode)
        .args(["--test", "sim", "--", "--format", "json", "--seed"])
        .arg(MODES_SEED)
        .output()
        .unwrap();
    let report = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        report.starts_with(&format!("{{\"seed\":\"{MODES_SEED}\"")),
        "cargo test {mode:?} ran the seed (exit {:?})\nstdout:\n{report}\nstderr:\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    report
}

/// The scaffold's release table holds a seed to the run it is in dev. Cargo
/// takes profiles from the root manifest alone, so the scaffold carries the
/// root `Cargo.toml`'s redb tables itself. The report is the run's whole
/// record, every fault that fired included. Without the release table redb
/// skips a page check at open, and where that check reads the disk the same
/// seed draws other faults: the last build below shows that the table is what
/// holds the two together, and that this seed can tell. The scaffold's text is
/// held elsewhere; only building it both ways shows that cargo applies the
/// table and that redb still needs it.
///
/// Its release builds are not optimised, so it says nothing about what an
/// optimiser does to a run: `a_scaffolds_seed_is_one_run_in_dev_and_in_an_optimised_release_build`
/// does, by hand, and CI's "Cross-build-mode seed replay" steps
/// (`.github/workflows/ci.yml`) replay this workspace's pinned seeds so.
#[test]
// Rewriting the scaffold's manifest and running cargo over it are edge tooling
// (DESIGN.md §1): the rig setting up the builds, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn the_scaffolds_redb_table_holds_a_seed_to_one_run_in_an_unoptimised_release_build() {
    let app = patched_scaffold("modes");
    // The table is about debug assertions, and optimising is most of a release
    // build's time.
    let replay = |mode: &[&str]| replay_modes_seed(&app, mode, Some("0"));
    let dev = replay(&[]);
    assert_eq!(
        dev,
        replay(&["--release"]),
        "seed {MODES_SEED} is one run in dev and another in release: the scaffold's Cargo.toml \
         must keep [profile.release.package.redb] debug-assertions = true"
    );

    let manifest = read(&app.join("Cargo.toml"));
    let table = "[profile.release.package.redb]\ndebug-assertions = true\n";
    assert_eq!(manifest.matches(table).count(), 1, "{manifest}");
    std::fs::write(app.join("Cargo.toml"), manifest.replace(table, "")).unwrap();
    assert_ne!(
        dev,
        replay(&["--release"]),
        "seed {MODES_SEED} no longer tells the two builds apart without the table, so this test \
         proves nothing: pin a seed that does, or, if none does, drop the table and this test"
    );
}

/// The build a user ships: the scaffold's release profile as it is written,
/// optimised, replays dev's run of the seed. CI replays only this workspace's
/// seeds that way, never a new app's.
#[test]
#[ignore = "builds a scaffold optimised: cargo test -p charpente-cli --test new -- --ignored \
            a_scaffolds_seed_is_one_run_in_dev_and_in_an_optimised_release_build"]
fn a_scaffolds_seed_is_one_run_in_dev_and_in_an_optimised_release_build() {
    let app = patched_scaffold("optimised");
    assert_eq!(
        replay_modes_seed(&app, &[], None),
        replay_modes_seed(&app, &["--release"], None),
        "seed {MODES_SEED} is one run in dev and another in an optimised release build"
    );
}

/// A patched scaffold with `delete` (whole lines of `src/lib.rs`) removed,
/// and the sim run over the batch `--master-seed 0x1`.
fn sim_with_line_deleted(name: &str, delete: &str) -> (Scratch, std::process::Output) {
    sim_with_line_replaced(name, delete, "")
}

/// A patched scaffold with `from` (whole lines of `src/lib.rs`) replaced by
/// `to`, and the sim run over the batch `--master-seed 0x1`.
// Rewriting the scaffold's src/lib.rs is edge tooling (DESIGN.md §1): the
// rig making README's edit, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn sim_with_line_replaced(name: &str, from: &str, to: &str) -> (Scratch, std::process::Output) {
    let app = patched_scaffold(name);
    let lib = read(&app.join("src/lib.rs"));
    assert_eq!(
        lib.matches(from).count(),
        1,
        "the scaffold's src/lib.rs holds one {from:?} line:\n{lib}"
    );
    std::fs::write(app.join("src/lib.rs"), lib.replacen(from, to, 1)).unwrap();
    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args(["test", "--sim", "--master-seed", "0x1"])
        .output()
        .unwrap();
    (app, out)
}

/// The failure block for `check`, from its header to its repro line.
fn failure_block(stdout: &str, check: &str) -> String {
    let start = stdout
        .find(&format!("sim failure in {check}: "))
        .unwrap_or_else(|| panic!("{check} is the check that fails:\n{stdout}"));
    let rest = &stdout[start..];
    let repro_at = rest
        .find("  repro:  ")
        .expect("a block ends with its repro");
    let end = repro_at + rest[repro_at..].find('\n').expect("the repro line ends");
    rest[..end].to_string()
}

/// The scaffold's `tx.emit` line is the one an outside agent found nothing
/// noticing the loss of: the event commits with the note and the job, and the
/// third check reads the durable event log to prove it. Its failure block also
/// pins that the notes, their order and their bodies are drawn, not written:
/// the shrunk run's `inputs:` line names each draw.
#[test]
fn deleting_the_emit_line_turns_the_event_check_red() {
    let (_, out) = sim_with_line_deleted("noemit", "    tx.emit(NoteAdded { note: id });\n");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(1),
        "deleting tx.emit goes red\nstdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let block = failure_block(&stdout, "acked_post_implies_its_event_after_recovery");
    assert!(
        block.contains("event-durability violated"),
        "and it fails for the reason the deletion causes:\n{block}"
    );
    let inputs = block
        .lines()
        .find(|l| l.starts_with("  inputs: "))
        .unwrap_or_else(|| panic!("a failure block names the inputs it drew:\n{block}"));
    for name in ["notes", "order", "body"] {
        assert!(
            inputs.contains(&format!(" {name}=")),
            "`{name}` is drawn:\n{block}"
        );
    }
    for other in [
        "acked_note_survives_a_restart",
        "acked_post_implies_the_echo_after_recovery",
    ] {
        assert!(
            !stdout.contains(&format!("sim failure in {other}")),
            "{other} does not depend on the emit:\n{stdout}"
        );
    }
}

/// README's step, on the echo check: with the enqueue gone the echo check
/// names the ack-durability reason and the event check stays green.
#[test]
fn deleting_the_enqueue_line_turns_the_echo_check_red() {
    let (_, out) = sim_with_line_deleted("noenqueue", "    tx.enqueue(Echo { note: id });\n");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    let block = failure_block(&stdout, "acked_post_implies_the_echo_after_recovery");
    assert!(block.contains("ack-durability violated"), "{block}");
    assert!(
        !stdout.contains("sim failure in acked_post_implies_its_event_after_recovery"),
        "the event check does not depend on the enqueue:\n{stdout}"
    );
}

/// `add_note`'s guard, whole: a stored note's id answered as added for the
/// same body, refused for another.
const ADD_NOTE_GUARD: &str = "    if let Some(note) = tx.get(id)? {
        if note.body == body.body {
            return Ok(id);
        }
        return Err(ApiError::BadRequest(format!(
            \"note {} already holds another body — a note is written once; post the new body under a new id\",
            id.raw()
        )));
    }
";

/// The route's guard, now that charpente answers a re-sent POST from its
/// record (GUIDE §5, "Retry-safe writes"). `Drive` re-sends each note under the
/// `Idempotency-Key` its first copy carried, so with the guard gone the echo
/// check stays green: what the guard still holds is a note to one body. The
/// fourth check posts note 1 three times, each POST under its own key, twice
/// with one body and once with another, and names the body answered as added
/// where the conflict's 400 was due. Until 0.7.0 the same deletion turned the
/// echo check red on a re-send (0.4.0, named step N3: 5 runs of the batch at
/// master seed 0x1 failed, one of them seed 0x6f623889546ec486).
#[test]
fn deleting_the_guard_leaves_resends_to_the_platform_but_loses_the_conflict_refusal() {
    let (_, out) = sim_with_line_deleted("noguard", ADD_NOTE_GUARD);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    assert!(
        stdout.lines().any(|l| {
            l.starts_with("check acked_post_implies_the_echo_after_recovery ")
                && l.contains(" ok  (")
        }),
        "the echo check stays green, since charpente answers the tail's re-sends:\n{stdout}"
    );
    let block = failure_block(
        &stdout,
        "a_resent_note_changes_nothing_and_a_conflict_is_refused",
    );
    assert!(
        block.contains(
            "was answered 200 \"1\", not 400 {\"error\":\"note 1 already holds another body — a \
             note is written once; post the new body under a new id\"}"
        ) && block.contains(
            " — a repeat of the stored body is answered 200 with its id, and another body is \
             refused with a 400 (src/lib.rs, add_note)"
        ),
        "the fourth check names the conflict that went unrefused:\n{block}"
    );
    assert!(
        !block.contains("exactly-once violated"),
        "it names the conflict, not a duplicate:\n{block}"
    );
    for other in [
        "acked_note_survives_a_restart",
        "acked_post_implies_the_echo_after_recovery",
        "acked_post_implies_its_event_after_recovery",
    ] {
        assert!(
            !stdout.contains(&format!("sim failure in {other}")),
            "{other} posts each note once, so the guard is never reached:\n{stdout}"
        );
    }
}

/// The echo check's duplicate, which the guard's deletion reached until 0.7.0:
/// two `Echo` jobs for one note now name the route enqueueing more than once
/// in one add, not a re-send, which charpente answers from its record.
#[test]
fn enqueueing_twice_turns_the_echo_check_red_naming_the_route() {
    let enqueue = "    tx.enqueue(Echo { note: id });\n";
    let (_, out) = sim_with_line_replaced("twoenqueues", enqueue, &enqueue.repeat(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    let block = failure_block(&stdout, "acked_post_implies_the_echo_after_recovery");
    assert!(
        block.contains("exactly-once violated: note ")
            && block.contains(
                " has 2 Echo jobs — the route enqueued it more than once in one add: each note is \
                 posted once, and charpente answers its re-send from the record without running \
                 the route (src/lib.rs, add_note)"
            ),
        "the echo check names the route as the cause:\n{block}"
    );
}

/// The event check's other half: an acked note whose `NoteAdded` is in the
/// log more than once names the route, as the echo check's duplicate does,
/// and not the platform's commit. The tail never re-sends an acked note, and
/// charpente answers a re-sent one from its record, so the edit that reaches
/// it is a route that emits twice for one note.
#[test]
fn emitting_twice_turns_the_event_check_red_naming_the_route() {
    let emit = "    tx.emit(NoteAdded { note: id });\n";
    let (_, out) = sim_with_line_replaced("twoemits", emit, &emit.repeat(2));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    let block = failure_block(&stdout, "acked_post_implies_its_event_after_recovery");
    assert!(
        block.contains("exactly-once violated: note ")
            && block.contains(
                " has 2 NoteAdded events — the route emitted it more than once in one add: each \
                 note is posted once, and charpente answers its re-send from the record without \
                 running the route (src/lib.rs, add_note)"
            ),
        "the event check names the route as the cause:\n{block}"
    );
}

/// The guard's comparison, the mutant `charpente test --mutants` makes at
/// `src/lib.rs:59:22`: with `==` turned into `!=`, a repeat of the stored body
/// is refused and another body is answered as added. The fourth check posts
/// note 1 twice with one body and once with another, each POST under its own
/// key, so each one reaches the route, and names the answer and the route. The other three judge no answer to a repeat, only the tail's end
/// state, which the mutant leaves alone, so it passes them: before the fourth
/// it survived the scaffold's advertised mutation run (rehearsal finding F5).
#[test]
fn turning_the_guards_eq_into_ne_turns_the_resend_check_red() {
    let (_, out) = sim_with_line_replaced(
        "noteq",
        "        if note.body == body.body {\n",
        "        if note.body != body.body {\n",
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(1), "stdout:\n{stdout}");
    let block = failure_block(
        &stdout,
        "a_resent_note_changes_nothing_and_a_conflict_is_refused",
    );
    assert!(
        block.contains(
            "was answered 400 {\"error\":\"note 1 already holds another body — a note is \
             written once; post the new body under a new id\"}, not 200 \"1\""
        ) && block.contains(
            " — a repeat of the stored body is answered 200 with its id, and another body is \
             refused with a 400 (src/lib.rs, add_note)"
        ),
        "the check names the answer and the route:\n{block}"
    );
    for other in [
        "acked_note_survives_a_restart",
        "acked_post_implies_the_echo_after_recovery",
        "acked_post_implies_its_event_after_recovery",
    ] {
        assert!(
            !stdout.contains(&format!("sim failure in {other}")),
            "{other} judges no answer to a repeat, so the mutant passes it:\n{stdout}"
        );
    }
}

/// The scaffold's inputs vary: over the green batch at master seed 0x1, each
/// check's line counts more than one distinct input among its tested runs.
/// The count alone would hold with only the note count drawn, so which draws
/// there are is pinned by name in `deleting_the_emit_line_turns_the_event_check_red`.
#[test]
fn the_scaffold_draws_its_inputs() {
    let app = patched_scaffold("drawn");
    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args(["test", "--sim", "--master-seed", "0x1"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(0),
        "the scaffold is green:\n{stdout}"
    );
    for check in [
        "acked_note_survives_a_restart",
        "acked_post_implies_the_echo_after_recovery",
        "acked_post_implies_its_event_after_recovery",
        "a_resent_note_changes_nothing_and_a_conflict_is_refused",
    ] {
        let line = stdout
            .lines()
            .find(|l| l.starts_with(&format!("check {check} ")))
            .unwrap_or_else(|| panic!("no check line for {check}:\n{stdout}"));
        let distinct: u64 = line
            .split_once(" tested over ")
            .and_then(|(_, rest)| rest.split_once(" distinct inputs"))
            .unwrap_or_else(|| panic!("{check} draws its inputs: {line}"))
            .0
            .parse()
            .unwrap();
        assert!(distinct > 1, "{line}");
    }
    assert!(!stdout.contains("these checks draw no inputs"), "{stdout}");
}

/// `stdout` parsed as `--format json`'s report.
fn report_of(stdout: &[u8]) -> serde_json::Value {
    let text = String::from_utf8_lossy(stdout);
    serde_json::from_str(text.trim()).unwrap_or_else(|e| panic!("not a JSON report ({e}):\n{text}"))
}

/// The report's line for `check`.
fn check_in<'r>(report: &'r serde_json::Value, check: &str) -> &'r serde_json::Value {
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["check"] == check)
        .unwrap_or_else(|| panic!("no check {check} in the report:\n{report}"))
}

/// `app`'s `file` with `line` inserted after `anchor`, which it holds once: a
/// diagnostic the rig prints to stderr, since the report carries no request's
/// answer. It draws nothing and judges nothing, so the run is the one the
/// unpatched file runs.
// Rewriting the scaffold's tests/sim.rs is edge tooling (DESIGN.md §1): the
// rig reading what a run did, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn print_after(app: &Path, file: &str, anchor: &str, line: &str) {
    let text = read(&app.join(file));
    assert_eq!(
        text.matches(anchor).count(),
        1,
        "{file} holds {anchor:?} once:\n{text}"
    );
    std::fs::write(
        app.join(file),
        text.replacen(anchor, &format!("{anchor}{line}"), 1),
    )
    .unwrap();
}

/// The one stderr line `print_after`'s diagnostic printed, by its prefix.
fn printed(stderr: &[u8], prefix: &str) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text.lines().filter(|l| l.starts_with(prefix)).collect();
    assert_eq!(lines.len(), 1, "one {prefix:?} line:\n{text}");
    lines[0].to_string()
}

/// Hard rule 3: the seed that once failed the echo check falsely, and then
/// gave the run up. An ack was followed by media corruption (a misdirected
/// write) that cut the note's commit, and with it the note's row, its `Echo`
/// job and its `NoteAdded` event, which one record carries. The platform says
/// which acked commit recovery cut (`excuse_absence`), so each of the first
/// three checks excuses that one note's absence, names it on the run's
/// record, and passes. The reason is asserted before the outcome: the
/// misdirected write fired, and all three name the same request. A re-keyed
/// fault stream that no longer reaches the cut fails here rather than passing
/// quietly.
// Seed chosen at the workspace Cargo.lock's versions (the patched scaffold builds against
// it): `--runs 300` batches under master seeds 1..5, the first run the old universe-wide
// excuse gave up with a misdirected write fired (master 5).
#[test]
fn the_echo_checks_false_red_seed_passes_with_the_cut_notes_absence_excused() {
    const SEED: &str = "0x48a1018f057f9dc9";
    let app = patched_scaffold("pinned");
    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args([
            "test", "--sim", "--format", "json", "--filter", "acked_", "--seed", SEED,
        ])
        .output()
        .unwrap();
    let report = report_of(&out.stdout);
    assert!(
        report["coverage"]["fault:misdirected_write"].as_u64() >= Some(1),
        "the corruption that cut the note fired:\n{report}"
    );
    let echo = check_in(&report, "acked_post_implies_the_echo_after_recovery");
    let excused = echo["excused"].as_array().unwrap();
    assert_eq!(excused.len(), 1, "one note's commit was cut:\n{report}");
    let (ack, label, seq) = (&excused[0]["ack"], &excused[0]["label"], &excused[0]["seq"]);
    let id = label
        .as_str()
        .and_then(|l| l.strip_prefix("POST /notes/"))
        .unwrap_or_else(|| panic!("an acked note's POST: {label}"));
    for (check, missing) in [
        ("acked_note_survives_a_restart", format!("note {id}")),
        (
            "acked_post_implies_the_echo_after_recovery",
            format!("note {id}'s Echo job"),
        ),
        (
            "acked_post_implies_its_event_after_recovery",
            format!("note {id}'s NoteAdded event"),
        ),
    ] {
        let line = check_in(&report, check);
        assert_eq!(
            line["excused"],
            serde_json::json!([{ "seed": SEED, "ack": ack, "label": label, "seq": seq, "missing": missing }]),
            "{check} excuses the same cut request:\n{report}"
        );
        assert_eq!(
            (
                &line["status"],
                &line["passed"],
                &line["failed"],
                &line["skipped"]
            ),
            (
                &serde_json::json!("ok"),
                &serde_json::json!(1),
                &serde_json::json!(0),
                &serde_json::json!(0)
            ),
            "{check} passes, the absence excused:\n{report}"
        );
        assert_eq!(
            line["read_fault_state"], 0,
            "{check} reads no fault state:\n{report}"
        );
    }
    assert_eq!(report["failures"], serde_json::json!([]), "{report}");
    assert_eq!(out.status.code(), Some(0), "{report}");
    // The human replay prints the excuse under the check's line.
    let human = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args([
            "test",
            "--sim",
            "--filter",
            "acked_post_implies_the_echo_after_recovery",
            "--seed",
            SEED,
        ])
        .output()
        .unwrap();
    let human = String::from_utf8_lossy(&human.stdout);
    assert!(
        human.contains(&format!(
            "check acked_post_implies_the_echo_after_recovery ... ok\n  excused: ack {ack} POST /notes/{id} (seq {seq}): note {id}'s Echo job\n"
        )),
        "{human}"
    );
}

/// The fourth check's diagnostic: the drawn order, the phase's and the tail's
/// answers, and what note 1 holds after the tail.
const RESEND_SCENARIO: &str = r#"    eprintln!(
        "scenario: {bodies:?} phase {:?} tail {:?} stored {stored:?}",
        (0..bodies.len()).map(|i| phase.status(i)).collect::<Vec<_>>(),
        (0..bodies.len()).map(|i| recovered.status(i)).collect::<Vec<_>>(),
    );
"#;

/// Census E1: a cut can leave answers no single request's absence explains.
/// Only the first POST to reach note 1 writes; a repeat answered 200 and a
/// conflict answered 400 commit nothing, so once recovery cuts that first
/// write, the answers given before the crash rest on a note that is gone. The
/// fourth check judges each answer in its own timeline: the phase's against
/// the first body answered, note 1 against that body unless `excuse_absence`
/// says recovery cut its commit, and the tail's re-sends against the note as
/// they found it. Each case pins its universe's reason (the order, the
/// answers, note 1 after the tail, and the one request whose commit was cut)
/// before the outcome: a pass, the absence excused. Under the universe-wide
/// excuse each of these runs gave up.
/// - [alpha, alpha, bravo], all answered before the crash, alpha's commit cut:
///   a repeat answered 200 and a conflict answered 400, both resting on a
///   note recovery cut, and note 1 absent.
/// - [alpha, bravo, alpha], alpha's commit cut, the other two re-sent: bravo
///   lands in the tail and the second alpha is refused against it. (The
///   census's [alpha, bravo, bravo] is this case; the check draws two alphas
///   and one bravo, so its own order is this one.)
/// - [bravo, alpha, alpha], the first alpha refused with a 400 before the
///   crash, bravo's commit cut, and note 1 absent.
/// - [bravo, alpha, alpha], bravo's commit cut and both alphas re-sent: spec
///   §7's case, where alpha lands and its presence needs no excuse.
// Seeds from a one-off search at the workspace Cargo.lock's versions: the
// check's own drive, the first run of each shape in a `--runs 20000` batch at
// master seed 0x7a5e0001 (24 runs cut an acked POST; every cut was the first
// POST's). A second batch of 120000 at 0x7a5e0002 (156 cuts) found no
// [bravo, alpha, alpha] whose first alpha was refused and whose second was
// re-sent.
const RESEND_CUTS: [(&str, &str); 4] = [
    (
        "0xadb196b378f116f4",
        r#"scenario: ["alpha", "alpha", "bravo"] phase [Some(200), Some(200), Some(400)] tail [None, None, None] stored None"#,
    ),
    (
        "0x2fb31ad47085300e",
        r#"scenario: ["alpha", "bravo", "alpha"] phase [Some(200), None, None] tail [None, Some(200), Some(400)] stored Some("bravo")"#,
    ),
    (
        "0x5c65f98fc8199e96",
        r#"scenario: ["bravo", "alpha", "alpha"] phase [Some(200), Some(400), Some(400)] tail [None, None, None] stored None"#,
    ),
    (
        "0xbcf32716659feac6",
        r#"scenario: ["bravo", "alpha", "alpha"] phase [Some(200), None, None] tail [None, Some(200), Some(200)] stored Some("alpha")"#,
    ),
];

#[test]
fn the_resend_checks_cut_orders_pass_with_the_first_posts_absence_excused() {
    let check = "a_resent_note_changes_nothing_and_a_conflict_is_refused";
    let app = patched_scaffold("cutorders");
    print_after(
        &app,
        "tests/sim.rs",
        "        .map(|note| note.body);\n",
        RESEND_SCENARIO,
    );
    for (seed, scenario) in RESEND_CUTS {
        let out = charpente()
            .current_dir(&app)
            .env("CARGO_TARGET_DIR", target_dir())
            .args([
                "test", "--sim", "--format", "json", "--filter", check, "--seed", seed,
            ])
            .output()
            .unwrap();
        let report = report_of(&out.stdout);
        assert_eq!(printed(&out.stderr, "scenario: "), scenario, "{seed}");
        let first = scenario
            .split('"')
            .nth(1)
            .expect("the scenario names the first body");
        let line = check_in(&report, check);
        let excused = line["excused"].as_array().unwrap();
        assert_eq!(excused.len(), 1, "{seed}:\n{report}");
        assert_eq!(
            (
                &excused[0]["ack"],
                &excused[0]["label"],
                &excused[0]["missing"]
            ),
            (
                &serde_json::json!(0),
                &serde_json::json!("POST /notes/1"),
                &serde_json::json!(format!("note 1 with body {first:?}"))
            ),
            "{seed}: the first POST's commit was cut:\n{report}"
        );
        assert!(
            report["coverage"]["fault:bit_flip"].as_u64() >= Some(1)
                || report["coverage"]["fault:misdirected_write"].as_u64() >= Some(1),
            "{seed}: durable corruption fired:\n{report}"
        );
        assert_eq!(
            (
                &line["status"],
                &line["passed"],
                &line["failed"],
                &line["skipped"]
            ),
            (
                &serde_json::json!("ok"),
                &serde_json::json!(1),
                &serde_json::json!(0),
                &serde_json::json!(0)
            ),
            "{seed} passes:\n{report}"
        );
        assert_eq!(line["read_fault_state"], 0, "{seed}:\n{report}");
        assert_eq!(out.status.code(), Some(0), "{seed}:\n{report}");
    }
}

/// `add_note`'s conflict refusal, whole. Deleting it plants a latest-wins
/// route: a POST of another body overwrites note 1 instead of being refused.
const ADD_NOTE_REFUSAL: &str = "        return Err(ApiError::BadRequest(format!(
            \"note {} already holds another body — a note is written once; post the new body under a new id\",
            id.raw()
        )));
";

/// The universe for `an_overwrite_in_the_tail_fails_the_resend_check_by_the_first_post`.
// Found with the check's own draws and drive copied into a search check under
// the planted overwrite, at the workspace Cargo.lock's versions: `--runs 4000`
// at master seed 0x1a7e0001. 39 runs drew [alpha, alpha, bravo] and had the
// phase answer only the first alpha; in every one the tail answered both
// re-sends 200, recovery cut no commit and note 1 held bravo. This seed was
// the first listed.
const OVERWRITE_SEED: &str = "0xb1ba277efba42313";

/// Final review I2: the fourth check's stored-note branch, seen to fail. With
/// `add_note` latest-wins, [alpha, alpha, bravo] whose phase answers only the
/// first alpha before the crash leaves the other two to the tail, which
/// re-sends them: the second alpha is answered 200, and bravo overwrites note
/// 1 and is answered 200. Note 1 then holds a body a POST the tail answered
/// 200 carried, so the branch's first text passes it, but recovery cut no
/// commit of the first alpha, so nothing excuses the body it stored being
/// gone. The scenario (the order, both timelines' answers, note 1, and no
/// excuse) is asserted before the text.
#[test]
#[allow(clippy::disallowed_methods)] // plants the overwrite in the scaffold's src/lib.rs
fn an_overwrite_in_the_tail_fails_the_resend_check_by_the_first_post() {
    let check = "a_resent_note_changes_nothing_and_a_conflict_is_refused";
    let app = patched_scaffold("overwrite");
    let lib = read(&app.join("src/lib.rs"));
    assert_eq!(
        lib.matches(ADD_NOTE_REFUSAL).count(),
        1,
        "the scaffold's add_note holds its refusal once:\n{lib}"
    );
    std::fs::write(
        app.join("src/lib.rs"),
        lib.replacen(ADD_NOTE_REFUSAL, "", 1),
    )
    .unwrap();
    print_after(
        &app,
        "tests/sim.rs",
        "        .map(|note| note.body);\n",
        RESEND_SCENARIO,
    );
    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args([
            "test",
            "--sim",
            "--format",
            "json",
            "--filter",
            check,
            "--seed",
            OVERWRITE_SEED,
        ])
        .output()
        .unwrap();
    let report = report_of(&out.stdout);
    assert_eq!(
        printed(&out.stderr, "scenario: "),
        r#"scenario: ["alpha", "alpha", "bravo"] phase [Some(200), None, None] tail [None, Some(200), Some(200)] stored Some("bravo")"#,
        "the first alpha answered before the crash, the rest re-sent, and bravo stored last"
    );
    let line = check_in(&report, check);
    assert_eq!(
        line["excused"],
        serde_json::json!([]),
        "recovery cut no commit, so nothing is excused:\n{report}"
    );
    assert_eq!(
        report["failures"][0]["message"],
        "note 1 holds Some(\"bravo\"), but POST /notes/1 \"alpha\" was answered 200 before the \
         crash and recovery cut no commit of it — the first POST to reach an empty note stores \
         its body, through any crash (src/lib.rs, add_note)",
        "{report}"
    );
    assert_eq!(
        (
            &line["status"],
            &line["passed"],
            &line["failed"],
            &line["skipped"]
        ),
        (
            &serde_json::json!("FAILED"),
            &serde_json::json!(0),
            &serde_json::json!(1),
            &serde_json::json!(0)
        ),
        "{report}"
    );
    assert_eq!(line["read_fault_state"], 0, "{report}");
    assert_eq!(out.status.code(), Some(1), "{report}");
}

/// `drawn_inputs`' diagnostic: each bid's lab, amount and statuses, one line
/// each, and the amount each lab holds after the tail.
const BIDS_SCENARIO: &str = r#"    for (i, b) in bids.iter().enumerate() {
        eprintln!(
            "bid {i}: lab {} amount {} phase {:?} tail {:?}",
            b.lab.raw(),
            b.amount,
            phase.status(i),
            recovered.status(i)
        );
    }
    eprintln!(
        "held: {:?}",
        [1u64, 2].map(|lab| snap.get::<Best>(Id::from_raw(lab)).ok().flatten().map(|b| b.amount))
    );
"#;

/// The bounded search for `drawn_inputs`' counter-case: a batch's master seed
/// and run count.
const BIDS_SEARCH: (&str, &str) = ("0xb1d0001", "8000");

/// Census B/E2, with `examples/drawn_inputs.rs` copied to a scaffold's
/// `tests/sim.rs`, as its header says to: a bid acked as a no-op (its lab
/// already held as much) commits nothing, so its claim, that the lab holds at
/// least its amount, rests on the earlier bid it found. Once recovery cuts that
/// earlier bid's commit, the no-op's claim is excused by that bid's cut, and
/// the run passes. The search runs the batch `BIDS_SEARCH` names and takes the
/// first excuse that cites another bid's commit than the claim's own; the
/// replay pins its reason (both bids acked before the crash and neither
/// re-sent, one lab, the earlier one at least as high, the lab holding less
/// than the later one) before the outcome. Under the universe-wide excuse the
/// run gave up.
#[test]
#[allow(clippy::disallowed_methods)] // copies the example over the scaffold's tests/sim.rs
fn a_no_op_bids_claim_is_excused_by_the_cut_bid_it_rested_on() {
    let app = patched_scaffold("noopbid");
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::fs::copy(
        ws.join("crates/charpente/examples/drawn_inputs.rs"),
        app.join("tests/sim.rs"),
    )
    .unwrap();
    print_after(
        &app,
        "tests/sim.rs",
        "        .snapshot()\n        .map_err(|e| e.to_string())?;\n",
        BIDS_SCENARIO,
    );
    let (base, runs) = BIDS_SEARCH;
    let batch = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args([
            "test",
            "--sim",
            "--format",
            "json",
            "--master-seed",
            base,
            "--runs",
            runs,
        ])
        .output()
        .unwrap();
    let report = report_of(&batch.stdout);
    let line = check_in(&report, "the_highest_acked_bid_stands");
    assert_eq!(line["status"], "ok", "{report}");
    // `missing` is `bid <j>'s claim: lab <lab> holds at least <amount>`.
    let claim = |missing: &str| -> (usize, u64, u64) {
        let w: Vec<&str> = missing.split_whitespace().collect();
        (
            w[1].trim_end_matches("'s").parse().unwrap(),
            w[4].parse().unwrap(),
            w[8].parse().unwrap(),
        )
    };
    let Some(found) = line["excused"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| claim(e["missing"].as_str().unwrap()).0 as u64 != e["ack"].as_u64().unwrap())
    else {
        panic!(
            "no run of the {runs} at master seed {base} excused a bid's claim by an earlier bid's cut:\n{report}"
        );
    };
    let seed = found["seed"].as_str().unwrap();
    let k = found["ack"].as_u64().unwrap() as usize;
    let missing = found["missing"].as_str().unwrap();
    let (j, lab, amount) = claim(missing);
    println!("the counter-case: seed {seed}, bid {k}'s cut excuses {missing}");

    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args(["test", "--sim", "--format", "json", "--seed", seed])
        .output()
        .unwrap();
    let report = report_of(&out.stdout);
    // `bid <i>: lab <lab> amount <amount> phase <status> tail <status>`.
    let bid = |i: usize| -> (u64, u64, String) {
        let line = printed(&out.stderr, &format!("bid {i}: "));
        let w: Vec<&str> = line.split_whitespace().collect();
        (
            w[3].parse().unwrap(),
            w[5].parse().unwrap(),
            format!("{} {}", w[7], w[9]),
        )
    };
    let (earlier, later) = (bid(k), bid(j));
    let held = printed(&out.stderr, "held: ");
    println!("bid {k}: {earlier:?}; bid {j}: {later:?}; {held}");
    assert!(k < j, "the cut bid came first");
    assert_eq!((earlier.0, later.0, later.1), (lab, lab, amount), "one lab");
    assert!(earlier.1 >= later.1, "the earlier bid is at least as high");
    assert_eq!(
        (earlier.2.as_str(), later.2.as_str()),
        ("Some(200) None", "Some(200) None"),
        "both acked before the crash, neither re-sent"
    );
    let held_at = held
        .trim_start_matches("held: [")
        .trim_end_matches(']')
        .split(", ")
        .nth(lab as usize - 1)
        .unwrap()
        .to_string();
    assert!(
        held_at == "None"
            || held_at
                .strip_prefix("Some(")
                .and_then(|h| h.strip_suffix(')'))
                .and_then(|h| h.parse::<u64>().ok())
                .is_some_and(|h| h < amount),
        "lab {lab} holds less than bid {j}'s {amount}: {held}"
    );
    let line = check_in(&report, "the_highest_acked_bid_stands");
    assert!(
        line["excused"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["ack"] == k && e["missing"] == missing),
        "the replay excuses bid {j}'s claim by bid {k}'s cut:\n{report}"
    );
    assert_eq!(
        (
            &line["status"],
            &line["passed"],
            &line["failed"],
            &line["skipped"]
        ),
        (
            &serde_json::json!("ok"),
            &serde_json::json!(1),
            &serde_json::json!(0),
            &serde_json::json!(0)
        ),
        "and passes:\n{report}"
    );
    assert_eq!(line["read_fault_state"], 0, "{report}");
    assert_eq!(out.status.code(), Some(0), "{report}");
}

/// The universe and the bids for `a_bid_the_tail_answered_is_never_excused`:
/// a seed, and `--inputs` drawing three bids for lab 1 of 500, 300 and 100,
/// each with the memo "rush".
// Found with those bids written into the check rather than drawn, under the
// latest-wins mutation. Bids written in draw nothing, and input draws have a
// stream of their own, so the faults are the ones `--inputs` replays. 16 of
// 200,000 runs at master seed 0x7a11e0007 acked bid 0 and cut its commit, and
// re-sent bids 1 and 2. This is the first of them listed.
const TAIL_BIDS: (&str, &str) = ("0x93891ea0c5f938a0", "01000000000000f3030000ab020000630000");

/// Review of Task 7: a bid the tail answered ran after recovery's cut, on the
/// store recovery kept, so its claim is never excused. Here
/// `examples/drawn_inputs.rs` is copied to a scaffold with its header's
/// mutation applied (delete `place_bid`'s `>=` arm, so the latest bid wins).
/// Bid 0 (500) is acked and its commit cut. Bids 1 (300) and 2 (100) go
/// unanswered, and the tail re-sends them, so the mutant writes 300 and then
/// 100. Bid 0's claim is excused by its own cut. Bid 1's claim of 300 is
/// judged, and a correct app holds it. An excuse borrowed from bid 0's cut
/// passed this run. The reason is asserted before the outcome.
#[test]
#[allow(clippy::disallowed_methods)] // writes the mutated example over the scaffold's tests/sim.rs
fn a_bid_the_tail_answered_is_never_excused() {
    let app = patched_scaffold("tailbid");
    let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let example = read(&ws.join("crates/charpente/examples/drawn_inputs.rs"));
    let arm = "        Some(best) if best.amount >= amount => {}\n";
    assert_eq!(
        example.matches(arm).count(),
        1,
        "drawn_inputs' place_bid holds its >= arm once:\n{example}"
    );
    std::fs::write(app.join("tests/sim.rs"), example.replacen(arm, "", 1)).unwrap();
    print_after(
        &app,
        "tests/sim.rs",
        "        .snapshot()\n        .map_err(|e| e.to_string())?;\n",
        BIDS_SCENARIO,
    );
    let (seed, inputs) = TAIL_BIDS;
    let out = charpente()
        .current_dir(&app)
        .env("CARGO_TARGET_DIR", target_dir())
        .args([
            "test", "--sim", "--format", "json", "--seed", seed, "--inputs", inputs,
        ])
        .output()
        .unwrap();
    let report = report_of(&out.stdout);
    let bids: Vec<String> = (0..3)
        .map(|i| printed(&out.stderr, &format!("bid {i}: ")))
        .collect();
    assert_eq!(
        bids,
        [
            "bid 0: lab 1 amount 500 phase Some(200) tail None",
            "bid 1: lab 1 amount 300 phase Some(500) tail Some(200)",
            "bid 2: lab 1 amount 100 phase None tail Some(200)",
        ],
        "bid 0 acked before the crash, bids 1 and 2 re-sent and acked by the tail"
    );
    assert_eq!(
        printed(&out.stderr, "held: "),
        "held: [Some(100), None]",
        "the latest bid won"
    );
    let line = check_in(&report, "the_highest_acked_bid_stands");
    let excused: Vec<(&serde_json::Value, &str)> = line["excused"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| (&e["ack"], e["missing"].as_str().unwrap()))
        .collect();
    assert_eq!(
        excused,
        [(
            &serde_json::json!(0),
            "bid 0's claim: lab 1 holds at least 500"
        )],
        "recovery cut bid 0's commit, and only bid 0's own claim is excused:\n{report}"
    );
    assert_eq!(
        report["failures"][0]["message"],
        "lab 1 holds 100 but a bid of 300 was acked: the highest bid must stand, whatever order bids arrive in",
        "{report}"
    );
    assert_eq!(
        (
            &line["status"],
            &line["passed"],
            &line["failed"],
            &line["skipped"]
        ),
        (
            &serde_json::json!("FAILED"),
            &serde_json::json!(0),
            &serde_json::json!(1),
            &serde_json::json!(0)
        ),
        "{report}"
    );
    assert_eq!(out.status.code(), Some(1), "{report}");
}

/// The exactness test's master seed. Under it, the first 32 runs of
/// `a_value_in_the_band_marks` draw no `v` below 2 and its 256 runs draw one 4
/// times, so only the full count catches `mark_in_band`'s mutant. Found by hand
/// on 2026-11-01 with that function emptied, all three checks unfiltered as the
/// verb runs them: `CHARPENTE_SIM_FIRST_RUNS=32 CHARPENTE_SIM_MASTER_SEED=0x3`
/// exits 0, and the full count exits 1 with `4 failed`. 0x1 and 0x2 land in
/// the band within 32 runs, so under them the passes would agree for no reason.
const EXACT_SEED: &str = "0x3";

/// Spec §4 E and §6.4: the quick pass is exact. The fixture
/// (`tests/fixtures/mutants-exact/`) holds three mutants: one every run
/// catches, one only a run past the 32nd catches (the band, under
/// `EXACT_SEED`), and one only an unmet `require` catches, which a quick pass
/// never judges. The verb at `--first-runs 32` must decide the first in pass 1
/// and the other two in pass 2; at `--first-runs 256`, the full count, pass 1
/// is one full pass and decides all three. Each mutant's verdict is the same
/// in both. Neither run shares a target dir: each pass builds in its own
/// scratch copy, as an app author's run does, so no pass can judge another
/// tree's build.
#[test]
#[ignore = "runs cargo-mutants 27.1.0 over a scratch app three times, a full build each: \
            cargo test -p charpente-cli --test new -- --ignored the_quick_pass_matches"]
// Rewriting the scaffold's sources is edge tooling (DESIGN.md §1): the rig
// setting up the fixture, not code the sim exercises.
#[allow(clippy::disallowed_methods)]
fn the_quick_pass_matches_a_single_full_pass_mutant_by_mutant() {
    let app = patched_scaffold("exact");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mutants-exact");
    for (from, to) in [("lib.rs", "src/lib.rs"), ("sim.rs", "tests/sim.rs")] {
        std::fs::write(app.join(to), read(&fixtures.join(from))).unwrap();
    }
    // The fixture's lib.rs has no `build_app` for the scaffold's binary to
    // call, and a binary would add mutants of its own.
    std::fs::remove_file(app.join("src/main.rs")).unwrap();
    // Each mutant's (function, verdict, pass), as the verb's report lists them.
    let run = |first_runs: &str| -> Vec<(String, String, String)> {
        let out = charpente()
            .current_dir(&app)
            .env_remove("CARGO_TARGET_DIR")
            .env_remove("CARGO_MUTANTS_JOBS")
            .args([
                "test",
                "--mutants",
                "--file",
                "src/lib.rs",
                "--test-package",
            ])
            .args([
                "exact",
                "--first-runs",
                first_runs,
                "--master-seed",
                EXACT_SEED,
            ])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        println!(
            "==== --first-runs {first_runs}: exit {:?}\n---- stdout\n{stdout}---- stderr\n{stderr}",
            out.status.code()
        );
        assert_eq!(
            out.status.code(),
            Some(0),
            "every mutant is caught:\n{stdout}"
        );
        stdout
            .lines()
            .filter_map(|line| {
                let (word, rest) = line.strip_prefix("  ")?.split_once(' ')?;
                let (name, pass) = rest.trim_start().rsplit_once(" (")?;
                let pass = pass.strip_suffix(')')?;
                let function = name.split("replace ").nth(1)?.split(' ').next()?;
                pass.starts_with("pass ")
                    .then(|| (function.to_string(), word.to_string(), pass.to_string()))
            })
            .collect()
    };
    let owned = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(f, w, p)| (f.to_string(), w.to_string(), p.to_string()))
            .collect()
    };
    let quick = run("32");
    assert_eq!(
        quick,
        owned(&[
            ("mark_every_run", "caught", "pass 1"),
            ("mark_in_band", "caught", "pass 2"),
            ("mark_covered", "caught", "pass 2"),
        ]),
        "at 32 runs pass 1 misses the band and judges no `require`"
    );
    let full = run("256");
    assert_eq!(
        full,
        owned(&[
            ("mark_every_run", "caught", "pass 1"),
            ("mark_in_band", "caught", "pass 1"),
            ("mark_covered", "caught", "pass 1"),
        ]),
        "at the full count, one pass decides all three"
    );
    let verdicts = |rows: &[(String, String, String)]| -> Vec<(String, String)> {
        rows.iter()
            .map(|(f, w, _)| (f.clone(), w.clone()))
            .collect()
    };
    assert_eq!(verdicts(&quick), verdicts(&full), "mutant by mutant");
}
