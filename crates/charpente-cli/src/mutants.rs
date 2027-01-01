//! `charpente test --mutants`: run `cargo-mutants` over a NAMED target set and
//! report caught / missed / unviable / timed-out **separately**.
//!
//! The ruling this implements is
//! `docs/superpowers/specs/2026-09-06-oracle-density-design.md`, "Mutation
//! mode, ruled": mutation happens by patching a scratch copy of the source,
//! never by a neutering mode compiled into the platform.
//!
//! **This module exists because the raw tool exits 0 in two situations where
//! nothing was measured**, and both were observed on this workspace rather
//! than assumed:
//!
//! - a filter that matches nothing prints "Found 0 mutants to test", writes no
//!   `outcomes.json` at all, and exits **0**;
//! - a failed baseline exits 4, but the `outcomes.json` it leaves behind reads
//!   `total_mutants: 0, missed: 0, caught: 0` — every counter zero, which to a
//!   reader of the JSON alone is indistinguishable from a clean sweep.
//!
//! Both are the "absent measurement wearing the shape of a passing one" shape
//! this sub-project exists to remove, so every one of them is turned into a
//! loud failure below rather than a green line. The same shape at function
//! grain, a function whose every mutant was unviable, is named as untested
//! instead, beside the totals: a return type the tool cannot build would
//! otherwise fail every run, so it is treated as the sim treats an untested
//! check. The exit code is read in ONE
//! place only: with no `outcomes.json` at all, exit 0 is the filter shape
//! above and anything else is the tool dying before it ran — which this verb
//! used to blame on the filter (observed 2026-09-12: a missing `--output`
//! parent, cargo-mutants exit 1, and "the usual cause is a --file or --re").
//!
//! `.cargo/mutants.toml` (read by cargo-mutants from the `--dir` root) hides
//! mutants PROVEN equivalent — unobservable through any surface the oracle may
//! see — by name, one rationale comment per entry; the list's size is pinned
//! by guide-examples' `mutants_exclusions` gate. Hiding is never the answer to
//! a MISSED: that is a property to write.
//!
//! Exit codes: 0 every viable mutant was caught, 1 the run produced a finding
//! (mutants missed) or failed to resolve (timeouts), 2 usage, infrastructure,
//! or a baseline that was not green.
//!
//! Over an app, a test package with a `sim_tests!` harness, the run is two
//! passes on one master seed (0.4.0 spec §4 E). Pass 1 judges every mutant on
//! the first `--first-runs` runs of each check, where only a failed run counts;
//! pass 2 judges what pass 1 missed or timed out at the full count. A quick
//! pass's runs are a prefix of the full count's for every check, and a mutant's
//! batch stops at its first failed run in an order whose quick prefix is the
//! full batch's (charpente-sim's `harness::until_failure`), so the verdicts are
//! the ones a single full pass gives. Before either pass the verb
//! runs the unmutated tests once at the full count, so the coverage rules and
//! the untested rule judge the baseline even when pass 2 has nothing to judge.

use crate::builds::{self, Built};
use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::process::Command;

/// How a process the verb starts is made: `inherited` under
/// `charpente test --mutants`, the verdict's fixed environment under its run.
pub(crate) type Spawn = fn(&str) -> Command;

/// `program` under the verb's own environment.
// Process spawning is edge tooling (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
pub(crate) fn inherited(program: &str) -> Command {
    Command::new(program)
}

/// Flags this verb recognizes. Every one takes exactly one value, which is
/// what lets a plain linear scan tell flags from values (`sim.rs`'s rule).
/// `--file` and `--re` may repeat; the rest are last-wins.
const KNOWN_FLAGS: &[&str] = &[
    "--file",
    "--re",
    "--dir",
    "--timeout",
    "--jobs",
    "--test-package",
    "--property",
    "--first-runs",
    "--master-seed",
];

/// Pass 1's runs per check when `--first-runs` is not given.
pub(crate) const DEFAULT_FIRST_RUNS: u64 = 32;

/// The default target set: the oracle-bearing files. A mutation run over the
/// whole workspace is 4193 mutants (measured 2026-09-07) and would take days,
/// so an unscoped default would be an instrument nobody runs — the ruling's
/// stated risk.
const DEFAULT_TARGETS: &[&str] = &[
    "crates/charpente-core/src/log.rs",
    "crates/charpente-sim/src/checks.rs",
];

/// The packages whose tests judge those mutants, and this is **not** a
/// convenience default — it corrects a systematic understatement. Without
/// this, the verb judges every mutant with `charpente-core` and
/// `charpente-sim`'s tests — the default target set's oracles — so a
/// `--file` in any other crate must name its own package here, or its
/// mutants are judged by suites that never exercise them and all report
/// MISSED. Most of `charpente-core`'s real oracle coverage lives
/// elsewhere: the WAL's properties are in `charpente-sim/tests/wal.rs`, not in
/// `charpente-core`. Measured 2026-09-07: the `||` -> `&&` mutant in
/// `parse_segment_name` is reported MISSED under the default package scope and
/// CAUGHT once `charpente-sim`'s tests are in scope — the same mutant, two
/// answers, decided entirely by which suites were allowed to run. A report that
/// did not say so would be claiming coverage it never measured.
///
/// Each package's suite is also hermetic inside `cargo-mutants`' scratch copy.
/// That matters because a non-hermetic suite fails the BASELINE and aborts the
/// run: `charpente-cli`'s `tests/ctl.rs` shells out through
/// `env!("CARGO_BIN_EXE_charpente")` and binds real ports, and its
/// `promote_against_a_dead_port_…` case was seen failing that way once on
/// 2026-09-07 and passing on a later identical run — INTERMITTENT, not a
/// standing failure, and recorded at that strength. A green `cargo test` in the
/// real tree does not guarantee a green baseline in a scratch copy.
const DEFAULT_TEST_PACKAGES: &[&str] = &["charpente-core", "charpente-sim"];

/// Set on cargo-mutants and on the timing run, so every test binary they run
/// inherits it: an app's sim harness then reports a failing check's first
/// failure unshrunk. A mutant needs only red or green, and a shrink of up to
/// 500 serial replays would spend the timeout a caught mutant is judged by.
/// An environment variable, not a harness flag: in a mixed test set a flag
/// would also reach libtest binaries, which refuse one they do not know.
/// charpente-sim's `harness::NO_SHRINK_ENV`, spelled out here because this
/// crate does not link charpente-sim; guide-examples' `hook_census` holds the
/// two spellings equal.
const NO_SHRINK_ENV: &str = "CHARPENTE_SIM_NO_SHRINK";

/// Set to the run's master seed on every process the verb starts, so every
/// sim batch in both passes draws the same runs, and the rerun line repeats
/// them. charpente-sim's `harness::MASTER_SEED_ENV`, spelled out for
/// `NO_SHRINK_ENV`'s reason and held equal by the same census.
const MASTER_SEED_ENV: &str = "CHARPENTE_SIM_MASTER_SEED";

/// Set on the full-count baseline's `cargo test` only (`full_count_baseline`),
/// so an app's sim harness writes its batch's JSON report into that directory
/// and the verdict reads the batch it judged against instead of running it
/// again. Never set in the verb's own environment: a timing run or a mutant's
/// batch inheriting it would overwrite that report. charpente-sim's
/// `harness::REPORT_DIR_ENV`, spelled out for `NO_SHRINK_ENV`'s reason.
const REPORT_DIR_ENV: &str = "CHARPENTE_SIM_REPORT_DIR";

/// Set on pass 1 only, and removed everywhere else, so a value exported in the
/// verb's own environment cannot make a full-count run a quick pass.
/// charpente-sim's `harness::FIRST_RUNS_ENV`, held equal the same way.
const FIRST_RUNS_ENV: &str = "CHARPENTE_SIM_FIRST_RUNS";

/// Set on every cargo-mutants pass and on nothing else, so an app's sim batch
/// stops at a mutant's first failed run: one catches it, and the runs left can
/// only repeat that. The verb's own `cargo test` runs judge the unmutated app,
/// so they run every run whatever fails. charpente-sim's
/// `harness::STOP_AT_FAILURE_ENV`, held equal the same way.
const STOP_AT_FAILURE_ENV: &str = "CHARPENTE_SIM_STOP_AT_FAILURE";

pub const USAGE: &str = "usage: charpente test --mutants [--file PATH]… [--re REGEX] \
[--dir PATH] [--timeout SECS] [--jobs N] [--first-runs N] [--master-seed 0x…]\n\
       --file PATH  a source file to mutate (repeatable; inside charpente's own workspace the \
default is the oracle-bearing set; outside it, --file is required)\n\
       --re REGEX   only mutants whose description matches\n\
       --dir PATH   the workspace directory to run in (default: .)\n\
       --jobs N     cargo-mutants' parallelism (also CARGO_MUTANTS_JOBS); each job \
builds in its own copy's target/\n\
       --test-package NAME  whose tests judge the mutants (repeatable). Required outside \
charpente's own workspace. Inside it, the default is charpente-core and charpente-sim's tests \
— the default target set's oracles — so a --file in any other crate must name its own package \
here, or its mutants are judged by suites that never exercise them and all report MISSED.\n\
       --property NAME  judge the mutants with ONE sim property only — the way to ask \
whether that property alone would notice. Without it every property runs, and one honest \
sibling is enough to report a mutant CAUGHT.\n\
       --timeout    per-mutant test timeout in seconds; a TIMEOUT IS NOT A CATCH. Without it, \
the test packages are timed with one `cargo test` first and the verb passes 5x that whenever \
they are not exactly the --files' one package (the default set is two), because \
cargo-mutants' own baseline times only the mutated file's package\n\
       --first-runs N  pass 1's runs per sim check (default 32). When a --test-package has \
a sim_tests! harness (tests/sim.rs, harness = false), pass 1 judges every mutant on the first N \
runs of each check, failed runs only, and pass 2 judges what it missed or timed out at the full \
count; the verdicts are a single full pass's. Packages without that harness run in full in \
both.\n\
       --master-seed 0x…  the master seed every sim batch in the run derives its runs from \
(default: drawn fresh and printed); the report's last line reruns the run with it\n\
       Every test the verb runs, the timing run's and each mutant's, sees \
CHARPENTE_SIM_NO_SHRINK=1, so a failing sim check reports its first failure unshrunk: a mutant \
needs only red or green, and a shrink would spend the timeout. Each also sees \
CHARPENTE_SIM_MASTER_SEED, each mutant's sees CHARPENTE_SIM_STOP_AT_FAILURE=1, so its sim batch \
stops at the first failed run, and pass 1's see CHARPENTE_SIM_FIRST_RUNS.";

/// The fields of `mutants.out/outcomes.json` this verb reads. Deserialized
/// rather than string-scanned (unlike `sim.rs`'s scan of cargo's message
/// stream) because these are the numbers the report states, and a silently
/// missing field must be an error rather than a zero.
#[derive(serde::Deserialize)]
pub(crate) struct Outcomes {
    pub(crate) total_mutants: u64,
    pub(crate) caught: u64,
    pub(crate) missed: u64,
    pub(crate) timeout: u64,
    pub(crate) unviable: u64,
    #[serde(default)]
    pub(crate) outcomes: Vec<Outcome>,
    /// When the run that wrote this record started; it tells a pass's own
    /// record from one an earlier pass or run left.
    #[serde(default)]
    pub(crate) start_time: Option<String>,
    /// The mutated crates that the tests don't build (`prove_builds`); set by
    /// the verb, not read.
    #[serde(skip)]
    unbuilt: Vec<String>,
}

#[derive(serde::Deserialize)]
pub(crate) struct Outcome {
    pub(crate) scenario: Scenario,
    pub(crate) summary: String,
    /// Relative to `mutants.out`; the baseline's is its build/test log.
    pub(crate) log_path: Option<String>,
    /// The pass this verdict came from; set by the verb, not read.
    #[serde(skip)]
    pass: Pass,
}

/// The pass that decided a mutant: a run's one full pass, or pass 1 or 2 of two.
#[derive(Clone, Copy, Default)]
enum Pass {
    #[default]
    Only,
    First,
    Second,
}

/// cargo-mutants' `scenario`: the unmutated baseline, or one mutant.
#[derive(serde::Deserialize)]
pub(crate) enum Scenario {
    Baseline,
    Mutant(Mutant),
}

/// A mutant's file, its name (file, line, column and change, the key pass 2's
/// `--iterate` matches on), and the function it sits in, absent for a mutant
/// outside any function.
#[derive(serde::Deserialize)]
pub(crate) struct Mutant {
    /// The crate it is in, which its build must compile (`prove_builds`).
    #[serde(default)]
    package: Option<String>,
    pub(crate) file: String,
    pub(crate) name: String,
    /// The kind of change, which says whether `--re` applied (`asked_for`).
    #[serde(default)]
    genre: String,
    pub(crate) function: Option<Function>,
}

#[derive(serde::Deserialize)]
pub(crate) struct Function {
    pub(crate) function_name: String,
    /// The whole function, as cargo-mutants spells it; absent from records
    /// that predate it.
    #[serde(default)]
    pub(crate) span: Option<Span>,
}

#[derive(serde::Deserialize)]
pub(crate) struct Span {
    pub(crate) start: LineCol,
    pub(crate) end: LineCol,
}

#[derive(serde::Deserialize)]
pub(crate) struct LineCol {
    pub(crate) line: u32,
    pub(crate) column: u32,
}

/// `cargo mutants --version` in `dir`, or how it failed (`exited 101`, `could
/// not run: …`).
pub(crate) fn mutants_installed(dir: &std::path::Path, spawn: Spawn) -> Result<(), String> {
    let probe = spawn("cargo")
        .args(["mutants", "--version"])
        .current_dir(dir)
        .output();
    match probe {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => Err(format!(
            "exited {}",
            out.status
                .code()
                .map_or("on a signal".to_string(), |c| c.to_string())
        )),
        Err(e) => Err(format!("could not run: {e}")),
    }
}

/// The tables cargo-mutants 27.1.0 does not rewrite a relative `path` in. It rewrites
/// `[dependencies]`, `[replace]` and `[patch]` only, so in these the copy under
/// the temp dir resolves `../outside` against itself and the unmutated baseline
/// fails with a bare "no matching package". Measured 2026-10-30: the same
/// manifest, with `outside` moved inside the workspace root, goes green, so the
/// copied tree is `workspace_root`; and a NON-test workspace member's entry
/// fails the baseline too, since cargo loads every member to resolve the workspace.
/// Cargo still reads the underscore spellings `[dev_dependencies]` and
/// `[build_dependencies]` in an edition-2021 manifest, and a real 27.1.0 baseline
/// fails on them the same way, so both spellings are scanned and the refusal
/// prints the table as the manifest spells it.
fn unrewritten_path_refusal(
    manifest: &std::path::Path,
    copied_root: &std::path::Path,
) -> Option<String> {
    // Reading manifests is edge tooling (DESIGN.md §1).
    #[allow(clippy::disallowed_methods)]
    let text = std::fs::read_to_string(manifest).ok()?;
    let doc: toml::Table = text.parse().ok()?;
    let mut tables: Vec<(String, &toml::Table)> = Vec::new();
    for kind in [
        "dev-dependencies",
        "dev_dependencies",
        "build-dependencies",
        "build_dependencies",
    ] {
        if let Some(t) = doc.get(kind).and_then(toml::Value::as_table) {
            tables.push((kind.to_string(), t));
        }
        if let Some(targets) = doc.get("target").and_then(toml::Value::as_table) {
            for (spec, body) in targets {
                if let Some(t) = body.get(kind).and_then(toml::Value::as_table) {
                    let bare = spec
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "_-".contains(c));
                    let spec = if bare {
                        spec.clone()
                    } else {
                        format!("'{spec}'")
                    };
                    tables.push((format!("target.{spec}.{kind}"), t));
                }
            }
        }
    }
    let base = manifest.parent()?;
    for (table, deps) in tables {
        for (name, dep) in deps {
            let Some(path) = dep.get("path").and_then(toml::Value::as_str) else {
                continue;
            };
            let path = std::path::Path::new(path);
            if path.is_absolute() {
                continue;
            }
            // Lexical: the target need not exist for the copy to miss it.
            let mut at = base.to_path_buf();
            for part in path.components() {
                match part {
                    std::path::Component::ParentDir => {
                        at.pop();
                    }
                    std::path::Component::CurDir => {}
                    part => at.push(part),
                }
            }
            if !at.starts_with(copied_root) {
                return Some(format!(
                    "error: {}: [{table}] {name} = {{ path = \"{}\" }} is a relative path outside \
                     the tree cargo-mutants copies ({}), and cargo-mutants 27.1.0 rewrites \
                     relative paths only in [dependencies], [replace] and [patch], so the copy \
                     cannot find it and the unmutated baseline fails. Give it an absolute path, \
                     or move it under [patch.crates-io].",
                    manifest.display(),
                    path.display(),
                    copied_root.display()
                ));
            }
        }
    }
    None
}

/// `cargo metadata --no-deps` for the tree `dir` belongs to, or `None` when
/// cargo cannot say: the next cargo command, the verb's own timing run or
/// cargo-mutants itself, then fails with cargo's own error.
fn workspace_metadata(dir: &str, spawn: Spawn) -> Option<serde_json::Value> {
    let out = spawn("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    serde_json::from_slice(&out.stdout).ok()
}

/// Where `charpente test --mutants` builds the unmutated tests it runs itself:
/// `<cargo's target directory>/charpente-mutants/build/<key>`
/// (`builds::own_dir`), beside the record (`output_dir`). Those runs judge the
/// coverage rules, so they must not run a build that another checkout left.
fn own_target(meta: &serde_json::Value) -> Option<PathBuf> {
    let at = |key: &str| Some(std::path::Path::new(meta.get(key)?.as_str()?));
    Some(builds::own_dir(
        at("workspace_root")?,
        &at("target_directory")?.join("charpente-mutants"),
    ))
}

/// The first refusal over every workspace member in `meta`.
fn unrewritten_path_refusal_in(meta: &serde_json::Value) -> Option<String> {
    let root = PathBuf::from(meta.get("workspace_root")?.as_str()?);
    meta.get("packages")?
        .as_array()?
        .iter()
        .filter_map(|p| p.get("manifest_path")?.as_str())
        .find_map(|m| unrewritten_path_refusal(std::path::Path::new(m), &root))
}

/// The refusal for a run that leans on `--test-package`'s or `--file`'s default
/// in a workspace with no `charpente-core` member, or `None`. The defaults are
/// charpente's own: outside its repository the default test packages' published
/// suites do not build (0.4.0: 21 compile errors, and nothing named the fix)
/// and the default files are not in the tree. `None` too when `meta` lacks the
/// fields, as `unrewritten_path_refusal_in` reads it. The command it suggests
/// is the run `args` asked for, so a paste keeps its `--dir` and its scope.
fn outside_workspace_refusal(
    meta: &serde_json::Value,
    opts: &Opts,
    args: &[String],
) -> Option<String> {
    if !opts.files_defaulted && !opts.test_packages_defaulted {
        return None;
    }
    let root = meta.get("workspace_root")?.as_str()?;
    let packages = meta.get("packages")?.as_array()?;
    fn name(p: &serde_json::Value) -> Option<&str> {
        p.get("name")?.as_str()
    }
    if packages.iter().any(|p| name(p) == Some("charpente-core")) {
        return None;
    }
    let missing = match (opts.test_packages_defaulted, opts.files_defaulted) {
        (true, true) => "--test-package and --file",
        (true, false) => "--test-package",
        _ => "--file",
    };
    let mut reasons = Vec::new();
    if opts.test_packages_defaulted {
        reasons.push(format!(
            "without --test-package it would judge every mutant with {}'s tests, and their \
             published suites do not build outside charpente's repository",
            DEFAULT_TEST_PACKAGES.join(" and ")
        ));
    }
    if opts.files_defaulted {
        reasons.push(format!(
            "without --file it would mutate {}, which are not in this tree",
            DEFAULT_TARGETS.join(" and ")
        ));
    }
    let pkg = if opts.test_packages_defaulted {
        #[allow(clippy::disallowed_methods)] // edge tooling: an absolute --dir
        let here = std::path::absolute(&opts.dir).ok();
        let at_dir = packages.iter().find(|p| {
            let parent = p
                .get("manifest_path")
                .and_then(serde_json::Value::as_str)
                .and_then(|m| std::path::Path::new(m).parent());
            parent.is_some() && parent == here.as_deref()
        });
        let only = match packages.as_slice() {
            [only] => Some(only),
            _ => None,
        };
        at_dir
            .or(only)
            .and_then(name)
            .map_or_else(|| "<your package>".to_string(), shell_word)
    } else {
        opts.test_packages
            .iter()
            .map(|p| shell_word(p))
            .collect::<Vec<_>>()
            .join(" --test-package ")
    };
    let files = if opts.files_defaulted {
        "--file <the file to mutate, such as src/jobs.rs>".to_string()
    } else {
        opts.files
            .iter()
            .map(|f| format!("--file {}", shell_word(f)))
            .collect::<Vec<_>>()
            .join(" ")
    };
    // Every other flag given, in order; `parse` has checked that `args` is
    // flag and value pairs. `--dir .` is the default, so it adds nothing.
    let mut command = "charpente test --mutants".to_string();
    for pair in args.chunks(2) {
        if pair[0] == "--test-package" || pair[0] == "--file" || pair == ["--dir", "."] {
            continue;
        }
        for word in pair {
            command.push(' ');
            command.push_str(&shell_word(word));
        }
    }
    Some(format!(
        "error: --mutants needs {missing} outside charpente's own workspace: {root} has no \
         member named charpente-core, so the verb's defaults do not exist here — {}. Run:\n  \
         {command} --test-package {pkg} {files}\n\
         (GUIDE §8, \"Finding a one-sided property\")",
        reasons.join("; ")
    ))
}

/// The verdict line for a baseline that failed because cargo-mutants' scratch
/// copy ran out of disk, or `None` for any other failure. `log` is the baseline's log.
fn out_of_disk_line(log: &str, tmp: &std::path::Path, tmpdir: Option<&str>) -> Option<String> {
    log.contains("No space left on device").then(|| {
        format!(
            "error: the unmutated baseline ran out of disk space in cargo-mutants' scratch copy \
             under {} — point TMPDIR at a disk with room for a full build of this workspace \
             (TMPDIR is {})",
            tmp.display(),
            tmpdir.unwrap_or("unset")
        )
    })
}

/// The first check a baseline's log reports as untested: the sim's check line,
/// `check <name> ... untested  (0 tested, N skipped)`, which cargo-mutants'
/// log carries as the sim binary printed it.
fn untested_check(log: &str) -> Option<&str> {
    log.lines().find_map(|line| {
        let (name, rest) = line.strip_prefix("check ")?.split_once(' ')?;
        rest.trim_start_matches('.')
            .starts_with(" untested  (")
            .then_some(name)
    })
}

/// The error for an unmutated baseline that a sim check testing nothing made
/// red, or `None` when `log` names no such check. One text for every baseline
/// the verb judges: cargo-mutants' own, read from its log, and the verb's own
/// `cargo test` runs, read from their output. A sim batch with an untested
/// check exits 1, so the baseline is red for that reason alone, and a generic
/// text would send the reader hunting for a failing test that does not exist.
fn untested_baseline(log: &str) -> Option<String> {
    untested_check(log).map(|check| {
        format!(
            "error: the UNMUTATED baseline was not green: check {check} tested nothing, and a \
             check that tested nothing fails the batch. Fix its setup, or scope --property to a \
             check that runs."
        )
    })
}

/// The test packages with a `sim_tests!` harness: a `[[test]]` named `sim` with
/// `harness = false`, the convention `sim.rs`'s `find_sim_executable` assumes.
/// Only that harness reads `FIRST_RUNS_ENV`, so only these take a quick pass,
/// and the rest run in full in both passes. Empty when `cargo metadata` cannot
/// say, which makes the run one full pass: slower, with a single full pass's
/// verdicts.
fn sim_harness_packages(meta: Option<&serde_json::Value>, test_packages: &[String]) -> Vec<String> {
    let Some(packages) = meta.and_then(|m| m.get("packages")?.as_array()) else {
        return Vec::new();
    };
    test_packages
        .iter()
        .filter(|name| {
            packages.iter().any(|p| {
                p.get("name").and_then(serde_json::Value::as_str) == Some(name.as_str())
                    && p.get("manifest_path")
                        .and_then(serde_json::Value::as_str)
                        .and_then(|path| {
                            // Reading manifests is edge tooling (DESIGN.md §1).
                            #[allow(clippy::disallowed_methods)]
                            std::fs::read_to_string(path).ok()
                        })
                        .is_some_and(|text| has_sim_harness(&text))
            })
        })
        .cloned()
        .collect()
}

/// Whether a manifest declares the `sim_tests!` target: `[[test]]` with
/// `name = "sim"` and `harness = false`.
pub(crate) fn has_sim_harness(manifest: &str) -> bool {
    let Ok(doc) = manifest.parse::<toml::Table>() else {
        return false;
    };
    doc.get("test")
        .and_then(toml::Value::as_array)
        .is_some_and(|tests| {
            tests.iter().any(|t| {
                t.get("name").and_then(toml::Value::as_str) == Some("sim")
                    && t.get("harness").and_then(toml::Value::as_bool) == Some(false)
            })
        })
}

/// A fresh master seed for a run given none, as charpente-sim's private
/// `ambient_base_seed` draws one: the verb prints it and its rerun line, so
/// freshness costs no reproducibility.
// Reading the wall clock is edge tooling, outside the deterministic core (DESIGN.md §1).
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
pub(crate) fn fresh_master_seed() -> u64 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos()) as u64;
    spread(nanos)
}

/// One splitmix64 step from state `nanos`, which spreads nearby clock reads
/// apart: charpente-sim's `rng::splitmix64`, spelled out because this crate
/// does not link charpente-sim.
fn spread(nanos: u64) -> u64 {
    let mut z = nanos.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Sets the environment every process the verb starts runs under: shrinking
/// off, the run's master seed, and pass 1's run count, or no run count at all.
/// A pass over mutants adds `STOP_AT_FAILURE_ENV` (`mutants_pass`), removed
/// here so an exported one cannot cut the unmutated tests short.
fn sim_env(command: &mut Command, master_seed: u64, first_runs: Option<u64>) -> &mut Command {
    command
        .env(NO_SHRINK_ENV, "1")
        .env(MASTER_SEED_ENV, format!("{master_seed:#x}"))
        .env_remove(STOP_AT_FAILURE_ENV)
        .env_remove(REPORT_DIR_ENV);
    match first_runs {
        Some(n) => command.env(FIRST_RUNS_ENV, n.to_string()),
        None => command.env_remove(FIRST_RUNS_ENV),
    }
}

/// `word` as a pasted command must spell it: bare when a shell would neither
/// split nor expand it, else single-quoted, so a `--re` holding `.*` pastes
/// whole.
pub(crate) fn shell_word(word: &str) -> String {
    if !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:,@+".contains(c))
    {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

/// The command that reruns this mutation run: the flags given, in order, less
/// any `--master-seed`, then `--master-seed` with the seed this run used, each
/// word as `shell_word` spells it.
fn rerun_line(args: &[String], master_seed: u64) -> String {
    let mut line = "rerun exactly this mutation run: charpente test --mutants".to_string();
    // `parse` has checked that `args` is flag and value pairs.
    for pair in args.chunks(2).filter(|pair| pair[0] != "--master-seed") {
        for word in pair {
            line.push(' ');
            line.push_str(&shell_word(word));
        }
    }
    line.push_str(&format!(" --master-seed {master_seed:#x}"));
    line
}

pub fn run(args: &[String]) -> i32 {
    let opts = match parse(args) {
        Ok(opts) => opts,
        Err(code) => return code,
    };
    let done = match execute(&opts, args) {
        Ok(done) => done,
        Err(code) => return code,
    };
    let run = Run {
        args,
        master_seed: done.master_seed,
        first_runs: done.first_runs,
        full_count: done.full_count,
        property: opts.property.as_deref(),
        res: &opts.res,
        where_: done.where_,
    };
    report(
        done.first,
        done.second,
        &run,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

/// What `execute` leaves for a report: each pass's record, read and checked
/// as `read_pass` checks one, with `second` only when pass 2 ran, and the run
/// around them. `first_runs` is `Some` for a run of two passes. The timeouts
/// are the `--timeout` each kind of pass was given, `None` where cargo-mutants
/// set its own: `timeout_quick` is pass 1's, and `timeout_full` a full-count
/// pass's, a one-pass run's or pass 2's, set even when pass 1 left pass 2
/// nothing to judge.
pub(crate) struct Executed {
    pub(crate) first: Outcomes,
    pub(crate) second: Option<Outcomes>,
    pub(crate) master_seed: u64,
    pub(crate) first_runs: Option<u64>,
    pub(crate) timeout_quick: Option<String>,
    pub(crate) timeout_full: Option<String>,
    /// `Run::full_count`, which only `cargo metadata` can say.
    full_count: Vec<String>,
    /// `Run::where_`.
    where_: String,
}

/// Everything `charpente test --mutants` does before its report: the
/// refusals, the install probe, the timing runs and the passes, each with its
/// progress line, up to the passes' records. `Err` is the exit code of a run
/// that stopped, its error already printed. `opts.baseline_secs` is the wall
/// time of a full-count `cargo test` over `opts.test_packages` that the caller
/// already ran green (`full_count_baseline`): the verb's own full-count timing
/// run is then not run, and the full-count timeout is derived from that time,
/// unless `--timeout` was given, which still wins.
pub(crate) fn execute(opts: &Opts, args: &[String]) -> Result<Executed, i32> {
    let meta = workspace_metadata(&opts.dir, opts.spawn);
    let opts = &Opts {
        target_dir: opts
            .target_dir
            .clone()
            .or_else(|| own_target(meta.as_ref()?)),
        ..opts.clone()
    };
    if let Some(refusal) = meta.as_ref().and_then(unrewritten_path_refusal_in) {
        eprintln!("{refusal}");
        return Err(2);
    }
    if let Some(refusal) = meta
        .as_ref()
        .and_then(|meta| outside_workspace_refusal(meta, opts, args))
    {
        eprintln!("{refusal}");
        return Err(2);
    }

    // The tool is checked for before anything that takes time: the timing run
    // below can take minutes, and a machine without cargo-mutants should
    // learn that first.
    if let Err(how) = mutants_installed(std::path::Path::new(&opts.dir), opts.spawn) {
        eprintln!(
            "error: cargo-mutants is not installed (`cargo mutants --version` {how}) — install \
             the pinned version with\n  cargo install cargo-mutants --version 27.1.0 --locked"
        );
        return Err(2);
    }

    let out_dir = match output_dir(opts) {
        Ok(path) => path,
        Err(e) => {
            eprintln!(
                "error: could not resolve --dir {} to an absolute path: {e}",
                opts.dir
            );
            return Err(2);
        }
    };
    let argv = mutants_argv(opts, &out_dir);

    // cargo-mutants needs `--output`'s parent to exist and dies with its own
    // error when it does not; under an exported CARGO_TARGET_DIR `./target`
    // is never created, so the verb makes the path it chose exist itself
    // (edge tooling, outside the deterministic core — DESIGN.md §1).
    #[allow(clippy::disallowed_methods)]
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!(
            "error: could not create the output directory {}: {e}",
            display(&out_dir)
        );
        return Err(2);
    }

    let master_seed = opts.master_seed.unwrap_or_else(fresh_master_seed);
    println!(
        "mutants: master seed {master_seed:#x}, set on every test this run starts as \
         {MASTER_SEED_ENV}"
    );
    let sims = sim_harness_packages(meta.as_ref(), &opts.test_packages);
    // cargo-mutants 27.1.0 times its baseline over ONE package, the mutated
    // file's, while every mutant runs all the test packages: its auto-timeout
    // is then too short whenever those differ, and a slow-but-caught mutant
    // reads TIMEOUT. So the verb times the set itself (`time_the_package_set`).
    let differs =
        opts.timeout.is_none() && baseline_differs(&opts.dir, &opts.files, &opts.test_packages);
    let outcomes = out_dir.join("mutants.out/outcomes.json");
    let mut stderr = std::io::stderr();
    let full_count: Vec<String> = opts
        .test_packages
        .iter()
        .filter(|pkg| !sims.contains(pkg))
        .cloned()
        .collect();
    let where_ = display(&outcomes);

    if sims.is_empty() {
        let timeout = pass_timeout(opts, differs, master_seed, None, "")?;
        let before = record_start(&outcomes);
        let code = mutants_pass(opts, &argv, &[], timeout.as_deref(), master_seed, None)?;
        let bound = PassTimeout::of(opts, timeout.as_deref());
        let only = read_pass(&outcomes, code, before.as_deref(), bound, &mut stderr)?;
        if let Some(refusal) = nothing_asked_for(&only, &opts.res) {
            eprintln!("{refusal}");
            return Err(2);
        }
        return Ok(Executed {
            first: only,
            second: None,
            master_seed,
            first_runs: None,
            timeout_quick: None,
            timeout_full: timeout,
            full_count,
            where_,
        });
    }

    let first_runs = opts.first_runs;
    println!(
        "mutants: this run is two passes, for the sim_tests! harness in {}: pass 1 judges every \
         mutant on the first {first_runs} runs of each check, failed runs only unless that is the \
         check's full count, and pass 2 judges what pass 1 missed or timed out at the full count",
        sims.join(", ")
    );
    // The unmutated tests at the full count, before either pass: the baseline
    // pass 2 judges against, which the coverage rules and the untested rule
    // must judge even when pass 1 leaves pass 2 nothing (spec §4 E). It runs
    // what each pass-2 mutant runs, so it also times pass 2. A caller that
    // ran it green already passes its time instead.
    let secs = match opts.baseline_secs {
        Some(secs) => secs,
        None => time_the_package_set(
            opts,
            &property_args(opts.property.as_deref()),
            master_seed,
            None,
            "at the full count, the baseline pass 2 judges against",
        )
        .map_err(|msg| {
            eprintln!("{msg}");
            2
        })?,
    };
    let over = format!("{} at the full count", opts.test_packages.join(", "));
    // `differs` is false under an explicit --timeout, so the line saying the
    // gate is green prints then too.
    let full_timeout = if differs {
        let derived = derived_timeout(secs);
        println!(
            "{}",
            timing_line(
                "pass 2: ",
                &over,
                secs,
                "that is what each mutant runs",
                derived
            )
        );
        Some(derived.to_string())
    } else {
        println!("mutants: `cargo test` over {over} is green ({secs:.1} s of wall time)");
        opts.timeout
            .clone()
            .or_else(|| opts.baseline_secs.map(auto_timeout))
    };
    let quick_timeout = pass_timeout(opts, differs, master_seed, Some(first_runs), "pass 1: ")?;
    println!(
        "mutants: pass 1 of 2, {FIRST_RUNS_ENV}={first_runs}: a MISSED or TIMEOUT line from it is \
         judged again in pass 2"
    );
    let before = record_start(&outcomes);
    let code = mutants_pass(
        opts,
        &argv,
        &[],
        quick_timeout.as_deref(),
        master_seed,
        Some(first_runs),
    )?;
    let bound = PassTimeout::of(opts, quick_timeout.as_deref());
    let first = read_pass(&outcomes, code, before.as_deref(), bound, &mut stderr)?;
    if let Some(refusal) = nothing_asked_for(&first, &opts.res) {
        eprintln!("{refusal}");
        return Err(2);
    }
    let left = first.missed + first.timeout;
    let second = if left == 0 {
        println!("mutants: pass 1 caught every viable mutant, so pass 2 has none to judge");
        None
    } else {
        // `--iterate` skips the mutants the record in `--output` lists as
        // caught or unviable, matching on each mutant's name, and moves that
        // record to `mutants.out.old`; pass 1's is already read.
        println!(
            "mutants: pass 2 of 2, at the full count: the {} pass 1 did not catch",
            count(left, "mutant")
        );
        // cargo-mutants runs the unmutated tests again first, and they must stay:
        // what a pass 1 mutant left behind, or a service that stopped, can turn
        // them red, and then every mutant here would read as caught.
        let code = mutants_pass(
            opts,
            &argv,
            &["--iterate"],
            full_timeout.as_deref(),
            master_seed,
            None,
        )?;
        let bound = PassTimeout::of(opts, full_timeout.as_deref());
        Some(read_pass(
            &outcomes,
            code,
            first.start_time.as_deref(),
            bound,
            &mut stderr,
        )?)
    };
    Ok(Executed {
        first,
        second,
        master_seed,
        first_runs: Some(first_runs),
        timeout_quick: quick_timeout,
        timeout_full: full_timeout,
        full_count,
        where_,
    })
}

/// Where cargo-mutants writes the run's record: `opts.out_dir` when the caller
/// names one, else `<--dir>/target/charpente-mutants`. Absolute, because the
/// verb and the tool resolve it from different places: the verb creates and
/// reads it from its own working directory, and cargo-mutants runs from
/// `--dir`, where a relative `<dir>/target/…` would name `<dir>/<dir>/target/…`
/// (outbound-effects final review, carry 16).
#[allow(clippy::disallowed_methods)] // edge tooling: an absolute path for two programs
fn output_dir(opts: &Opts) -> std::io::Result<PathBuf> {
    match &opts.out_dir {
        Some(dir) => std::path::absolute(dir),
        None => std::path::absolute(PathBuf::from(&opts.dir).join("target/charpente-mutants")),
    }
}

/// The words that scope a `cargo test` to one sim property, or none without
/// `--property`. The app-side convention this CLI already assumes elsewhere
/// (`sim.rs`'s `find_sim_executable`): the sim target is `tests/sim.rs` with
/// `harness = false`, so its own `--filter` reaches it only after a bare
/// `--`. Naming `--test sim` is not optional: without it the args also reach
/// the crate's libtest targets, which have no `--filter` flag and exit 101,
/// failing the BASELINE rather than filtering anything.
fn property_args(property: Option<&str>) -> Vec<&str> {
    match property {
        Some(prop) => vec!["--test", "sim", "--", "--filter", prop],
        None => Vec::new(),
    }
}

/// cargo-mutants' argv for every pass, before the flags each pass adds: the
/// record goes under `out_dir`, then `--no-config` when `opts.no_config`, so
/// a tree's own `.cargo/mutants.toml` cannot hide a mutant from the run, then
/// the packages to mutate, the run's files, filters, test packages and
/// property.
fn mutants_argv(opts: &Opts, out_dir: &std::path::Path) -> Vec<String> {
    let mut argv: Vec<String> = vec!["mutants".into(), "--output".into(), display(out_dir)];
    if opts.no_config {
        argv.push("--no-config".into());
    }
    for pkg in &opts.packages {
        argv.push("--package".into());
        argv.push(pkg.clone());
    }
    for file in &opts.files {
        argv.push("--file".into());
        argv.push(file.clone());
    }
    for re in &opts.res {
        argv.push("--re".into());
        argv.push(re.clone());
    }
    for pkg in &opts.test_packages {
        argv.push("--test-package".into());
        argv.push(pkg.clone());
    }
    let no_doctests = opts.no_doctests.then_some(NO_DOCTESTS);
    for arg in no_doctests
        .into_iter()
        .chain(property_args(opts.property.as_deref()))
    {
        argv.push("--cargo-test-arg".into());
        argv.push(arg.into());
    }
    argv
}

/// `cargo test`'s flag for every test it runs by default but the doctests.
/// clippy never reads a doc comment's example, so no fence covers one, and it
/// runs as a program of its own: one could write a batch's report, or fail on
/// any mutant without running the code. A verdict runs none.
const NO_DOCTESTS: &str = "--tests";

/// `n` and `noun`, plural unless `n` is 1.
fn count(n: u64, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// The `start_time` of the record at `path` before a pass runs, if there is
/// one: a pass whose record still carries it wrote none of its own.
// Reading cargo-mutants' run record is edge tooling (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn record_start(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let record: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(record.get("start_time")?.as_str()?.to_string())
}

/// One cargo-mutants pass: `argv`, then `extra` (pass 2's `--iterate`), the
/// pass's timeout and `--jobs`, under the pass's environment. Each job builds
/// in its scratch copy's own `target/` (`builds::build_in_each_copy`), so no
/// mutant's build can stand in for another's, for the verb's own, or, left
/// behind, for the app's in a later `cargo test`. `Ok`
/// carries the tool's exit code, which `read_pass` reads only when it left no
/// record.
fn mutants_pass(
    opts: &Opts,
    argv: &[String],
    extra: &[&str],
    timeout: Option<&str>,
    master_seed: u64,
    first_runs: Option<u64>,
) -> Result<Option<i32>, i32> {
    let mut command = (opts.spawn)("cargo");
    builds::build_in_each_copy(&mut command)
        .args(argv)
        .args(extra);
    if let Some(t) = timeout {
        command.args(["--timeout", t]);
    }
    if let Some(j) = &opts.jobs {
        command.args(["--jobs", j]);
    }
    match sim_env(&mut command, master_seed, first_runs)
        .env(STOP_AT_FAILURE_ENV, "1")
        .current_dir(&opts.dir)
        .status()
    {
        Ok(status) => Ok(status.code()),
        Err(e) => {
            eprintln!("error: failed to run cargo-mutants: {e}");
            Err(2)
        }
    }
}

/// The `--timeout` for a pass with no explicit one: five times a timed
/// `cargo test` over the whole test set, under the pass's environment, when
/// cargo-mutants' own baseline times another command (`differs`), else the
/// tool's own. `label` names the pass in the timing line. A full-count pass
/// takes `opts.baseline_secs` for that time when the caller gives one.
fn pass_timeout(
    opts: &Opts,
    differs: bool,
    master_seed: u64,
    first_runs: Option<u64>,
    label: &str,
) -> Result<Option<String>, i32> {
    if let Some(t) = &opts.timeout {
        return Ok(Some(t.clone()));
    }
    if !differs {
        return Ok(opts.baseline_secs.map(auto_timeout));
    }
    let timed = match (first_runs, opts.baseline_secs) {
        (None, Some(secs)) => Ok(secs),
        _ => time_the_package_set(
            opts,
            &[],
            master_seed,
            first_runs,
            "while timing the test set for --timeout",
        ),
    };
    match timed {
        Ok(secs) => {
            let derived = derived_timeout(secs);
            // Under --property each mutant runs one sim property, a subset of
            // what was timed, so the time only bounds it.
            let what = match &opts.property {
                None => "that is what each mutant runs".to_string(),
                Some(p) => format!(
                    "each mutant runs only the sim property `{p}`, so that is an upper bound on \
                     a mutant's run"
                ),
            };
            let over = match first_runs {
                Some(n) => format!(
                    "{} on the first {n} runs of each sim check",
                    opts.test_packages.join(", ")
                ),
                None => opts.test_packages.join(", "),
            };
            println!("{}", timing_line(label, &over, secs, &what, derived));
            Ok(Some(derived.to_string()))
        }
        Err(msg) => {
            eprintln!("{msg}");
            Err(2)
        }
    }
}

fn timing_line(label: &str, over: &str, secs: f64, what: &str, derived: u64) -> String {
    format!(
        "mutants: {label}`cargo test` over {over} took {secs:.1} s of wall time; {what}, and \
         cargo-mutants' own baseline times only the mutated file's package, so the verb is \
         passing --timeout {derived} (5x)"
    )
}

/// Whether cargo-mutants' own baseline times a different `cargo test` than the
/// one each mutant runs. The baseline runs the mutated file's package and each
/// mutant runs every `--test-package`, so they are the same command only when
/// there is one test package and every `--file` is in it. A file whose package
/// cannot be read counts as different: the timing run costs one `cargo test`,
/// and a timeout set too short reports caught mutants as TIMEOUT.
fn baseline_differs(dir: &str, files: &[String], test_packages: &[String]) -> bool {
    match test_packages {
        [only] => !files
            .iter()
            .all(|file| package_of(dir, file).as_deref() == Some(only.as_str())),
        _ => true,
    }
}

/// The package `file` belongs to: the `name` in the `[package]` table of the
/// nearest `Cargo.toml` above it inside `dir`, or `None` when there is none.
// Reading manifests is edge tooling, outside the deterministic core
// (DESIGN.md §1).
#[allow(clippy::disallowed_methods)]
fn package_of(dir: &str, file: &str) -> Option<String> {
    let text = std::path::Path::new(file)
        .ancestors()
        .skip(1)
        .find_map(|up| {
            std::fs::read_to_string(PathBuf::from(dir).join(up).join("Cargo.toml")).ok()
        })?;
    let mut in_package = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_package = line == "[package]";
        } else if in_package
            && let Some(value) = line
                .strip_prefix("name")
                .and_then(|rest| rest.trim_start().strip_prefix('='))
        {
            return Some(value.trim().trim_matches('"').to_string());
        }
    }
    None
}

/// cargo-mutants' own auto-timeout rule made explicit (5x its baseline, never
/// under its 20 s floor), for a caller that measured the baseline itself and
/// must record the timeout every mutant ran under.
fn auto_timeout(secs: f64) -> String {
    derived_timeout(secs).max(20).to_string()
}

/// Five times the measured wall time, rounded up to whole seconds: the
/// multiplier cargo-mutants 27.1.0 applies to its own baseline (13.5 s gave
/// "Auto-set test timeout to 68s").
fn derived_timeout(secs: f64) -> u64 {
    (secs * 5.0).ceil().max(1.0) as u64
}

/// Builds the package set's tests, then times one `cargo test` over all of
/// them, `tail` appended, under the pass's environment, in wall-clock seconds.
/// The build is outside the measurement, as it is in cargo-mutants' own
/// baseline. Wall time, not CPU time: `--timeout` is a wall-clock bound on
/// this same command, so wall time is its unit. CPU time would undershoot a
/// suite that sleeps or waits (the serve and edge tests do) and overshoot a
/// parallel one. And the error a wall-time measurement can carry (a machine
/// that slept or was busy mid-run) only lengthens it, the safe side for a
/// timeout.
///
/// The timed run's output is held, and printed only when the run is red,
/// above the error: a run red because a sim check tested nothing gets the
/// same error cargo-mutants' baseline would (`untested_baseline`). A line
/// before it names the run, so a long silent wait has a reason on screen.
/// `why` says what the run is for, in that line and in the error for any other
/// red.
fn time_the_package_set(
    opts: &Opts,
    tail: &[&str],
    master_seed: u64,
    first_runs: Option<u64>,
    why: &str,
) -> Result<f64, String> {
    let timed = test_the_package_set(
        &opts.dir,
        opts.target_dir.as_deref(),
        &opts.test_packages,
        tail,
        master_seed,
        first_runs,
        None,
        why,
        opts.spawn,
    )?;
    timed.red.map_or(Ok(timed.secs), Err)
}

/// A full-count `cargo test` over the package set that judges a run's
/// mutants: its wall time, and whether it was green.
pub(crate) struct Baseline {
    pub(crate) secs: f64,
    pub(crate) green: bool,
}

/// The unmutated tests over `packages` at the full count, built in `target`:
/// the build and the timed `cargo test` that `time_the_package_set` runs, with
/// `REPORT_DIR_ENV` set to `report_dir` on the test run alone, so each sim
/// harness among them writes its batch's JSON there, and no doctest runs
/// (`NO_DOCTESTS`). `--no-fail-fast`, so a test target that fails before a sim
/// harness's does not keep the batch from running and writing its report. A red run is `Ok` with `green: false`, its output
/// printed; `Err` is a build that failed or a run that did not start.
pub(crate) fn full_count_baseline(
    dir: &str,
    target: &std::path::Path,
    packages: &[String],
    master_seed: u64,
    report_dir: &std::path::Path,
    spawn: Spawn,
) -> Result<Baseline, String> {
    let timed = test_the_package_set(
        dir,
        Some(target),
        packages,
        &["--no-fail-fast", NO_DOCTESTS],
        master_seed,
        None,
        Some(report_dir),
        "at the full count, the sim batch and the baseline the mutation run judges against",
        spawn,
    )?;
    Ok(Baseline {
        secs: timed.secs,
        green: timed.red.is_none(),
    })
}

/// One timed `cargo test` over a package set: its wall time, and the error a
/// red run is, or `None` for a green one.
struct Timed {
    secs: f64,
    red: Option<String>,
}

/// `time_the_package_set`'s build and timed run, and its text, both building
/// in `target` when it is given (`builds::build_in`), and `REPORT_DIR_ENV` set
/// on the timed run when `report_dir` is given. `Err` is a build that failed
/// or a run that did not start; a red run is `Ok`, its output printed and its
/// error in `red`.
// Reading the wall clock is edge tooling, outside the deterministic core
// (DESIGN.md §1).
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
#[allow(clippy::too_many_arguments)] // one spawn's whole environment, each part a caller's
fn test_the_package_set(
    dir: &str,
    target: Option<&std::path::Path>,
    packages: &[String],
    tail: &[&str],
    master_seed: u64,
    first_runs: Option<u64>,
    report_dir: Option<&std::path::Path>,
    why: &str,
    spawn: Spawn,
) -> Result<Timed, String> {
    let mut args: Vec<&str> = vec!["test"];
    for pkg in packages {
        args.push("--package");
        args.push(pkg);
    }
    let build = [&args[..1], &["--no-run"], &args[1..]].concat();
    args.extend(tail);
    let cargo = |args: &[&str]| {
        let mut command = spawn("cargo");
        command.args(args).current_dir(dir);
        if let Some(target) = target {
            builds::build_in(&mut command, target);
        }
        sim_env(&mut command, master_seed, first_runs);
        command
    };
    let red = |args: &[&str], code: Option<i32>| {
        format!(
            "error: `cargo {}` exited {} {why} — the unmutated suite is not green, so no \
             mutant result would mean anything (cargo-mutants' own baseline refuses it too). \
             Fix the suite first.",
            args.join(" "),
            code.map_or("on a signal".to_string(), |c| c.to_string())
        )
    };
    let could_not = |args: &[&str], e: std::io::Error| {
        format!(
            "error: could not run `cargo {}` to time the test set: {e}",
            args.join(" ")
        )
    };
    let status = cargo(&build).status().map_err(|e| could_not(&build, e))?;
    if !status.success() {
        return Err(red(&build, status.code()));
    }
    // The run's output is held, so say what the wait is.
    println!(
        "mutants: running `cargo {}` {why}; its output shows only if it fails",
        args.join(" ")
    );
    let mut run = cargo(&args);
    if let Some(report_dir) = report_dir {
        run.env(REPORT_DIR_ENV, report_dir);
    }
    let start = std::time::Instant::now();
    let out = run.output().map_err(|e| could_not(&args, e))?;
    let secs = start.elapsed().as_secs_f64();
    if out.status.success() {
        return Ok(Timed { secs, red: None });
    }
    std::io::stdout()
        .write_all(&out.stdout)
        .expect("failed printing to stdout");
    std::io::stderr()
        .write_all(&out.stderr)
        .expect("failed printing to stderr");
    let log = [
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    ]
    .concat();
    Ok(Timed {
        secs,
        red: Some(untested_baseline(&log).unwrap_or_else(|| red(&args, out.status.code()))),
    })
}

/// What to say when the run left no `outcomes.json` at all. The tool's exit
/// code is ignored for the VERDICT (0 is a clean sweep and also a filter that
/// matched nothing), but here it is the one signal that separates "matched
/// nothing" from "died before running": observed 2026-09-12, a missing
/// `--output` parent made cargo-mutants exit 1 with its own error and this
/// verb blamed the filter. `code` is `None` when a signal killed the tool.
fn no_outcomes_diagnosis(code: Option<i32>, path: &str, err: &str) -> String {
    match code {
        Some(0) => format!(
            "error: cargo-mutants wrote no outcomes at {path} ({err}) — NOTHING WAS MEASURED. \
             The usual cause is a --file or --re that matched no mutants, which the tool \
             itself reports as success. Check the filter names a real path or function."
        ),
        Some(n) => format!(
            "error: cargo-mutants exited {n} before measuring anything (no outcomes at {path}: \
             {err}) — NOTHING WAS MEASURED; its own error is printed above this line and is \
             the diagnosis (a missing directory, a malformed --re, a usage error — not a \
             mutant's verdict)."
        ),
        None => format!(
            "error: cargo-mutants was killed by a signal before measuring anything (no outcomes \
             at {path}: {err}) — NOTHING WAS MEASURED."
        ),
    }
}

/// The run's record, or the error that names its path and the shape the verb
/// reads: another cargo-mutants version may write another one, and the install
/// probe checks only that the tool runs.
fn parse_outcomes(text: &str, path: &str) -> Result<Outcomes, String> {
    serde_json::from_str(text).map_err(|e| {
        format!(
            "error: could not parse {path}: {e}\n  the verb reads cargo-mutants 27.1.0's \
             outcomes.json, and this one has another shape: check `cargo mutants --version`, \
             and install the pinned version with\n  cargo install cargo-mutants --version \
             27.1.0 --locked"
        )
    })
}

/// The `--timeout` one pass ran under, which cargo-mutants 27.1.0 also bounds
/// its unmutated baseline by: one the verb derived from its own timing of the
/// test set (`pass_timeout`), or the one the run was given.
#[derive(Clone, Copy)]
enum PassTimeout<'a> {
    Derived(&'a str),
    Given(&'a str),
}

impl<'a> PassTimeout<'a> {
    /// `None` when the pass passed no `--timeout`: cargo-mutants then sets its
    /// own from its baseline, and bounds the baseline by none.
    fn of(opts: &Opts, timeout: Option<&'a str>) -> Option<Self> {
        let t = timeout?;
        Some(match opts.timeout {
            Some(_) => Self::Given(t),
            None => Self::Derived(t),
        })
    }
}

/// The error for an unmutated baseline that timed out at the pass's own
/// `--timeout`. A derived one times the test set, and the baseline runs the
/// mutated file's package, so the fix is a larger timeout or a test set that
/// holds that package (R-22; deriving from both is a PLAN row).
fn timed_out_baseline(timeout: PassTimeout, where_: &str) -> String {
    match timeout {
        PassTimeout::Derived(t) => format!(
            "error: the UNMUTATED baseline timed out at --timeout {t} (seconds), the timeout the \
             verb derived as 5x its own timed `cargo test` over the test set — cargo-mutants \
             27.1.0 bounds its baseline by the same --timeout but runs it over the mutated \
             file's own package, which can take longer than 5x the set; no mutant result from \
             this run means anything, and every counter in {where_} reads zero regardless. Pass \
             a larger --timeout, or a --test-package set that includes the --file's own package, \
             so the derived timeout covers its baseline."
        ),
        PassTimeout::Given(t) => format!(
            "error: the UNMUTATED baseline timed out at --timeout {t} (seconds), the timeout this \
             run was given — cargo-mutants 27.1.0 bounds its baseline by it, and runs that \
             baseline over the mutated file's own package; no mutant result from this run means \
             anything, and every counter in {where_} reads zero regardless. Pass a larger \
             --timeout, one the --file's own package's `cargo test` finishes inside."
        ),
    }
}

/// Reads one pass's record and turns every "nothing was measured" shape into a
/// loud failure, written to `err`, whose exit code is the `Err`. The tool's
/// exit code is NOT consulted for the verdict — it is 0 both for a clean sweep
/// and for a filter that selected nothing — and IS consulted in exactly one
/// place, when there is no record at all (`no_outcomes_diagnosis`).
///
/// `before` is the `start_time` of the record at `path` before the pass ran
/// (`record_start`). A record that still carries it is an earlier pass's or
/// run's: cargo-mutants died before moving it aside, and this pass measured
/// nothing. Read as this pass's, pass 1's quick verdicts would be tagged as
/// pass 2's full-count ones.
fn read_pass(
    path: &std::path::Path,
    code: Option<i32>,
    before: Option<&str>,
    timeout: Option<PassTimeout>,
    err: &mut dyn std::io::Write,
) -> Result<Outcomes, i32> {
    // Reading cargo-mutants' own run record is edge tooling, outside the
    // deterministic core (DESIGN.md §1) — nothing inside charpente-core
    // touches the filesystem directly.
    #[allow(clippy::disallowed_methods)]
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) => {
            writeln!(
                err,
                "{}",
                no_outcomes_diagnosis(code, &path.display().to_string(), &e.to_string())
            )
            .expect("failed printing to stderr");
            return Err(2);
        }
    };
    let o = match parse_outcomes(&text, &path.display().to_string()) {
        Ok(o) => o,
        Err(e) => {
            writeln!(err, "{e}").expect("failed printing to stderr");
            return Err(2);
        }
    };
    if let Some(start) = o.start_time.as_deref()
        && before == Some(start)
    {
        let how = match code {
            Some(n) => format!("exited {n}"),
            None => "was killed by a signal".to_string(),
        };
        writeln!(
            err,
            "error: cargo-mutants {how} and left {} as it found it (start_time {start}, an \
             earlier pass's or run's record) — NOTHING WAS MEASURED in this pass; its own error \
             is printed above this line.",
            path.display()
        )
        .expect("failed printing to stderr");
        return Err(2);
    }
    let baseline_log = o
        .outcomes
        .iter()
        .find(|x| matches!(x.scenario, Scenario::Baseline) && x.summary != "Success")
        .and_then(|x| x.log_path.as_deref())
        .and_then(|rel| {
            #[allow(clippy::disallowed_methods)]
            std::fs::read_to_string(path.parent()?.join(rel)).ok()
        });
    #[allow(clippy::disallowed_methods)] // edge tooling names the temp dir the tool used
    let full = baseline_log.as_deref().and_then(|log| {
        out_of_disk_line(
            log,
            &std::env::temp_dir(),
            std::env::var("TMPDIR").ok().as_deref(),
        )
    });
    if let Some(line) = full {
        writeln!(err, "{line}").expect("failed printing to stderr");
        return Err(2);
    }
    if let Some(timeout) = timeout
        && o.outcomes
            .iter()
            .any(|x| matches!(x.scenario, Scenario::Baseline) && x.summary == "Timeout")
    {
        writeln!(
            err,
            "{}",
            timed_out_baseline(timeout, &path.display().to_string())
        )
        .expect("failed printing to stderr");
        return Err(2);
    }
    let v = verdict(
        &o,
        &path.display().to_string(),
        None,
        baseline_log.as_deref(),
    );
    if v.code == 2 {
        for line in &v.lines {
            writeln!(err, "{line}").expect("failed printing to stderr");
        }
        return Err(2);
    }
    match prove_builds(&o, path.parent().unwrap_or(path)) {
        Ok(unbuilt) => Ok(Outcomes { unbuilt, ..o }),
        Err(e) => {
            writeln!(err, "{e}").expect("failed printing to stderr");
            Err(2)
        }
    }
}

/// The mutants a record lists, each with its outcome.
fn mutants_in(o: &Outcomes) -> impl Iterator<Item = (&Outcome, &Mutant)> + Clone {
    o.outcomes.iter().filter_map(|x| match &x.scenario {
        Scenario::Mutant(m) => Some((x, m)),
        Scenario::Baseline => None,
    })
}

/// Whether the run's `--re`s, `res`, asked for `m`, as far as the verb can
/// tell. cargo-mutants 27.1.0 holds every mutant to them but one that deletes a
/// field from a struct literal with a `..base` (genre `StructField`, in its
/// `visit_expr_struct`), and tests that one whatever they say. Such a mutant
/// was asked for if its name holds one of them word for word. Whether one
/// matches it as a pattern the verb can't tell, having no regex engine, and
/// then takes it for not asked for.
fn asked_for(m: &Mutant, res: &[String]) -> bool {
    res.is_empty() || m.genre != "StructField" || res.iter().any(|re| m.name.contains(re))
}

/// The refusal of a run given `--re` whose record is `o` when it tested no
/// mutant that was asked for, only others: cargo-mutants alone would call that
/// a success. One that did not compile was not tested.
fn nothing_asked_for(o: &Outcomes, res: &[String]) -> Option<String> {
    let (asked, others): (Vec<_>, Vec<_>) = mutants_in(o).partition(|(_, m)| asked_for(m, res));
    if others.is_empty() || asked.iter().any(|(x, _)| x.summary != "Unviable") {
        return None;
    }
    let others: Vec<&str> = others.iter().map(|(_, m)| m.name.as_str()).collect();
    Some(format!(
        "error: as far as the verb can tell, this run tested NOTHING --re ASKED FOR: no other \
         mutant matched, or none that did compiled. cargo-mutants 27.1.0 tests every mutant that \
         deletes a field from a struct literal with a `..base`, whatever --re says, and those are \
         all it tested:\n    {}\n  Check that --re names a real function. To ask for one of these, \
         give its name, or a part of it, word for word and not as a pattern.",
        others.join("\n    ")
    ))
}

/// Holds a pass, whose record is `o` in the directory `dir`, to its logs: each
/// mutant's crate was compiled for it, and each of those crates for the
/// unmutated baseline (`builds::built`). Else its tests ran another tree's
/// build, or may have, and the error refuses the whole pass: jobs that share a
/// build directory can also overwrite a build after it was compiled and before
/// its tests start, which no log shows, so the pass's other outcomes prove
/// nothing either. `Ok` names the mutated crates that the tests don't build,
/// where nothing can be mixed up and no test runs a mutant.
// Reads cargo-mutants' own run record, edge tooling as `read_pass` is.
#[allow(clippy::disallowed_methods)]
fn prove_builds(o: &Outcomes, dir: &std::path::Path) -> Result<Vec<String>, String> {
    let mutants = mutants_in(o);
    let listed = mutants.clone().count();
    let baselines = o.outcomes.len() - listed;
    if listed as u64 != o.total_mutants || (listed > 0 && baselines == 0) {
        return Err(format!(
            "error: the record in {} counts {} and lists {listed}, with {} — a mutant or a \
             baseline it doesn't list can't be shown to have run its own build, so NO RESULT OF \
             THIS RUN CAN BE TRUSTED. The verb reads cargo-mutants 27.1.0's outcomes.json: check \
             `cargo mutants --version`.",
            display(dir),
            count(o.total_mutants, "mutant"),
            count(baselines as u64, "unmutated baseline"),
        ));
    }
    let mut crates: Vec<&str> = mutants
        .clone()
        .filter_map(|(_, m)| m.package.as_deref())
        .collect();
    crates.sort_unstable();
    crates.dedup();
    let judge = |x: &Outcome, package: Option<&str>| {
        let Some(package) = package else {
            return Built::Unknown("the record does not name its crate");
        };
        match x.log_path.as_ref().map(|log| std::fs::read(dir.join(log))) {
            Some(Ok(log)) => builds::built(&String::from_utf8_lossy(&log), package),
            _ => Built::Unknown("its log can't be read"),
        }
    };
    let mut all = Vec::new();
    for x in &o.outcomes {
        if matches!(x.scenario, Scenario::Baseline) {
            all.extend(crates.iter().map(|&package| {
                let built = match judge(x, Some(package)) {
                    Built::NotInIt => Built::Unknown("its build does not name the crate"),
                    built => built,
                };
                (built, "the unmutated baseline", package, x)
            }));
        }
    }
    all.extend(mutants.map(|(x, m)| {
        let package = m.package.as_deref();
        (
            judge(x, package),
            m.name.as_str(),
            package.unwrap_or("the mutated crate"),
            x,
        )
    }));
    let log = |x: &Outcome| {
        let log = x.log_path.as_ref().map(|log| dir.join(log));
        log.map_or_else(
            || "(the record names none)".to_string(),
            |log| display(&log),
        )
    };
    let of = all.len();
    let mut found = all.iter().filter(|(built, ..)| *built == Built::Found);
    if let Some((_, what, package, x)) = found.next() {
        return Err(format!(
            "error: cargo did not compile {package} for `{what}`: it used a build it found, so the \
             tests may have run another mutant's code, or another checkout's. {} of this pass's {of} \
             builds are like that — NO RESULT OF THIS RUN MEANS ANYTHING, the other mutants' \
             included. Its log: {}\n  the verb tells cargo to build each copy in its own \
             `target/`, by CARGO_TARGET_DIR and CARGO_BUILD_BUILD_DIR, so look for what sends \
             builds to a shared directory all the same: a `cargo` wrapper on PATH, or a cargo \
             setting that outranks both.",
            found.count() + 1,
            log(x)
        ));
    }
    let mut unknown = all
        .iter()
        .filter_map(|(built, what, package, x)| match built {
            Built::Unknown(why) => Some((
                *why,
                "the verb goes by the `Compiling` and `Fresh` lines of `cargo test --verbose` in \
                 cargo-mutants 27.1.0's logs, so look for what silences or changes them: a \
                 `cargo` wrapper on PATH, or another version of either tool.",
                what,
                package,
                x,
            )),
            Built::ByNextest => Some((
                "nextest built the tests, and under it cargo names only the crates it compiles, \
                 not this one, so either no --test-package builds it or cargo used a build it found",
                "three ways out: leave its files out of --file; name a --test-package that depends \
                 on it; or take `test_tool = \"nextest\"` out of `.cargo/mutants.toml`, since \
                 `cargo test` names every crate.",
                what,
                package,
                x,
            )),
            _ => None,
        });
    if let Some((why, fix, what, package, x)) = unknown.next() {
        return Err(format!(
            "error: can't tell whether cargo compiled {package} for `{what}`: {why}. That goes for \
             {} of this pass's {of} builds — NO RESULT OF THIS RUN CAN BE TRUSTED, since a mutant \
             judged on another build can read as caught. Its log: {}\n  {fix}",
            unknown.count() + 1,
            log(x)
        ));
    }
    let mut unbuilt: Vec<String> = all
        .iter()
        .filter(|(built, ..)| *built == Built::NotInIt)
        .map(|(_, _, package, _)| (*package).to_string())
        .collect();
    unbuilt.sort_unstable();
    unbuilt.dedup();
    Ok(unbuilt)
}

/// What the report says about the run around its verdicts.
struct Run<'a> {
    /// The verb's own arguments, which the rerun line repeats.
    args: &'a [String],
    master_seed: u64,
    /// Pass 1's runs per check, or `None` for a run of one full pass.
    first_runs: Option<u64>,
    /// The test packages with no `sim_tests!` harness, judged at the full
    /// count in every pass.
    full_count: Vec<String>,
    property: Option<&'a str>,
    /// The run's `--re`s.
    res: &'a [String],
    /// Where the record is, for `verdict`'s text.
    where_: String,
}

/// The run's result, from its one pass, or from pass 1 with pass 2's verdicts
/// in place of the mutants pass 2 judged again: each mutant's verdict and the
/// pass that decided it, the totals and their findings (`verdict`), the
/// packages judged at the full count, the master seed and the command that
/// reruns the run. It goes to `out`; `err` gets the one error, two passes that
/// do not add up to one run.
fn report(
    first: Outcomes,
    second: Option<Outcomes>,
    run: &Run,
    out: &mut dyn std::io::Write,
    err: &mut dyn std::io::Write,
) -> i32 {
    let judged_again = second.as_ref().map(|s| s.total_mutants);
    let o = match merge(first, second, run.first_runs.is_some()) {
        Ok(o) => o,
        Err(e) => {
            writeln!(err, "{e}").expect("failed printing to stderr");
            return 2;
        }
    };
    let mut lines = Vec::new();
    for x in &o.outcomes {
        let Scenario::Mutant(m) = &x.scenario else {
            continue;
        };
        if lines.is_empty() {
            lines.push("mutants: each mutant's verdict, and the pass that decided it:".to_string());
        }
        let word = match x.summary.as_str() {
            "CaughtMutant" => "caught",
            "MissedMutant" => "MISSED",
            "Timeout" => "TIMEOUT",
            "Unviable" => "unviable",
            other => other,
        };
        let pass = match x.pass {
            Pass::Only => "one full pass",
            Pass::First => "pass 1",
            Pass::Second => "pass 2",
        };
        lines.push(format!("  {word:<8} {} ({pass})", m.name));
    }
    let v = verdict(&o, &run.where_, run.property, None);
    lines.extend(v.lines);
    if !o.unbuilt.is_empty() {
        lines.push(format!(
            "  no test package builds {}, so no test runs a mutant there: name a --test-package \
             that depends on it",
            o.unbuilt.join(", ")
        ));
    }
    let others: Vec<&str> = mutants_in(&o)
        .filter(|(_, m)| !asked_for(m, run.res))
        .map(|(_, m)| m.name.as_str())
        .collect();
    if !others.is_empty() {
        lines.push(format!(
            "  {} may not be among those --re asks for: cargo-mutants 27.1.0 tests every mutant \
             that deletes a field from a struct literal with a `..base`, whatever --re says:\n    {}",
            count(others.len() as u64, "mutant"),
            others.join("\n    ")
        ));
    }
    let seed = run.master_seed;
    match run.first_runs {
        Some(n) => {
            let second = match judged_again {
                Some(k) => format!("pass 2 judged the {k} it did not catch at the full count"),
                None => "it caught every viable one, so pass 2 had none to judge".to_string(),
            };
            lines.push(format!(
                "  two passes on master seed {seed:#x}: pass 1 judged every mutant on the first \
                 {n} runs of each sim check, failed runs only unless that is the check's full \
                 count, and {second}"
            ));
            if !run.full_count.is_empty() {
                lines.push(format!(
                    "  judged at the full count in both passes, with no sim_tests! harness to \
                     take a quick pass: {}",
                    run.full_count.join(", ")
                ));
            }
        }
        None => lines.push(format!(
            "  one full pass on master seed {seed:#x}: no test package has a sim_tests! harness \
             to take a quick pass ({})",
            run.full_count.join(", ")
        )),
    }
    lines.push(rerun_line(run.args, seed));
    for line in &lines {
        writeln!(out, "{line}").expect("failed printing to stdout");
    }
    v.code
}

/// Pass 1's record, each mutant tagged with its pass, with pass 2's verdict in
/// place of each mutant pass 2 judged again: the verdicts one full pass gives.
/// Pass 2 judges exactly the mutants pass 1 missed or timed out, matched by
/// name, so anything else is refused, and so is pass 2 calling one of them
/// unviable: pass 1 built it.
pub(crate) fn merge(
    mut first: Outcomes,
    second: Option<Outcomes>,
    two: bool,
) -> Result<Outcomes, String> {
    for x in &mut first.outcomes {
        x.pass = if two { Pass::First } else { Pass::Only };
    }
    let Some(second) = second else {
        return Ok(first);
    };
    let left = first.missed + first.timeout;
    let mut matched = 0;
    for x in second.outcomes {
        let Scenario::Mutant(m) = &x.scenario else {
            continue;
        };
        let Some(slot) = first.outcomes.iter_mut().find(|y| {
            matches!(&y.scenario, Scenario::Mutant(n) if n.name == m.name)
                && matches!(y.summary.as_str(), "MissedMutant" | "Timeout")
        }) else {
            continue;
        };
        if x.summary == "Unviable" {
            return Err(format!(
                "error: pass 2 called {} unviable, but pass 1 built it and did not catch it, and \
                 a mutant pass 1 built cannot be unviable in pass 2: pass 2's build failed for a \
                 reason outside the mutation (its scratch copy, the disk, the toolchain), so its \
                 verdict is not one run's. Read as one, it would put an unviable, which does not \
                 fail the run, in place of pass 1's uncaught verdict, which does. Rerun with the \
                 same --master-seed under cargo-mutants 27.1.0, on a tree nothing edits meanwhile.",
                m.name
            ));
        }
        *slot = Outcome {
            pass: Pass::Second,
            ..x
        };
        matched += 1;
    }
    if second.total_mutants != left || matched != left {
        return Err(format!(
            "error: pass 2 did not judge exactly the mutants pass 1 left: pass 1 left {} \
             uncaught, and pass 2 judged {}, {matched} of them among those, so the two passes' \
             verdicts are not one run's. The source changed between the passes (a mutant's name \
             carries its line and column), pass 2's record is not its own, or this \
             cargo-mutants' --iterate skipped another set than 27.1.0's, which skips the names \
             caught.txt and unviable.txt list. Rerun with the same --master-seed under \
             cargo-mutants 27.1.0, on a tree nothing edits meanwhile.",
            count(left, "mutant"),
            count(second.total_mutants, "mutant")
        ));
    }
    first.caught += second.caught;
    first.missed = second.missed;
    first.timeout = second.timeout;
    // Pass 2 judged only mutants pass 1 built, and an unviable among them is
    // refused above, so pass 1's unviable count is the run's.
    assert_eq!(
        second.unviable, 0,
        "pass 2's record counts an unviable mutant its outcomes do not list"
    );
    Ok(first)
}

struct Verdict {
    code: i32,
    lines: Vec<String>,
}

/// The decision, split out of `report`'s IO so the ruling's two anti-vacuity
/// rules are TESTED rather than merely intended — the spec requires exactly
/// that, and an untested honesty gate is the thing it is guarding against.
/// `baseline_log` is a failed baseline's log, which `report` reads.
fn verdict(
    o: &Outcomes,
    where_: &str,
    property: Option<&str>,
    baseline_log: Option<&str>,
) -> Verdict {
    if let Some(bad) = o
        .outcomes
        .iter()
        .find(|x| matches!(x.scenario, Scenario::Baseline) && x.summary != "Success")
    {
        if let Some(line) = baseline_log.and_then(untested_baseline) {
            return Verdict {
                code: 2,
                lines: vec![line],
            };
        }
        return Verdict {
            code: 2,
            lines: vec![format!(
                "error: the UNMUTATED baseline was not green ({}) — no mutant result from this \
                 run means anything, and every counter in {where_} reads zero regardless. Fix \
                 the suite, or scope --file to a package whose tests pass inside cargo-mutants' \
                 scratch copy (tests that shell out via env!(\"CARGO_BIN_EXE_…\") may not).",
                bad.summary
            )],
        };
    }

    if o.total_mutants == 0 {
        return Verdict {
            code: 2,
            lines: vec![
                "error: 0 mutants were generated — a zero-mutant run is NOT a clean run. \
                 \"0 missed\" here means the filter selected nothing, not that the oracles held."
                    .to_string(),
            ],
        };
    }

    let mut lines = vec![format!(
        "mutants: {} total — {} caught, {} missed, {} unviable, {} timed out",
        o.total_mutants, o.caught, o.missed, o.unviable, o.timeout
    )];
    let mut code = 0;
    if o.missed > 0 {
        lines.push(match property {
            // Hard rule 5: name the contract, the site, and the fix.
            Some(prop) => format!(
                "  {} MISSED, judged by \"{prop}\" ALONE: that property runs, reaches a \
                 verdict, and does not notice this change — it is ONE-SIDED with respect to \
                 the mutated code, and would pass just the same if the code were deleted. \
                 Fix: assert the EFFECT the mutated code produces (a value that differs when \
                 it does not run), not merely that the surrounding state is still readable. \
                 The surviving diff is in the run directory.",
                o.missed
            ),
            None => format!(
                "  {} MISSED: no test IN THE PACKAGES UNDER TEST caught this mutant. That is \
                 either a one-sided property, or an oracle that lives in a package outside \
                 --test-package. Without --test-package the verb judges every mutant with \
                 charpente-core and charpente-sim's tests — the default target set's oracles \
                 — so a --file in any other crate must name its own package here, or its \
                 mutants are judged by suites that never exercise them and all report \
                 MISSED; the scope is part of the claim. Re-run with \
                 --property NAME to ask which single property is blind to it. See the run \
                 directory for the surviving diffs.",
                o.missed
            ),
        });
        code = 1;
    }
    if o.timeout > 0 {
        // The ruling's second anti-vacuity rule: an unresolved mutant is not a
        // caught one, and summing it into `caught` would be the same lie the
        // simulator's give-up accounting exists to prevent.
        lines.push(format!(
            "  {} TIMED OUT: unresolved, NOT caught — raise --timeout and rerun before reading \
             this batch as clean.",
            o.timeout
        ));
        code = 1;
    }
    // A function whose every mutant was unviable was never measured: the
    // zero-mutant run's absent measurement, at function grain. It is named,
    // as the sim names an untested check, and is never a failure on its own,
    // since a return type the tool cannot build would fail every run.
    let untested = findings(o).untested;
    if !untested.is_empty() {
        lines.push(match untested.len() {
            1 => "  1 function had no viable mutant, so this run says nothing about it (untested):"
                .to_string(),
            n => format!(
                "  {n} functions had no viable mutant, so this run says nothing about them \
                 (untested):"
            ),
        });
        let mut file = "";
        for (at, function) in &untested {
            if at != file {
                lines.push(format!("    {at}"));
                file = at;
            }
            lines.push(format!("      {function}"));
        }
        lines.push(
            "  To measure one, give its return type a value cargo-mutants can build, such as a \
             derived Default, or check its effect in a property (GUIDE §8 \"Finding a one-sided \
             property\")."
                .to_string(),
        );
    }
    Verdict { code, lines }
}

/// What a run's record found, by name: each MISSED and each TIMEOUT mutant,
/// in the record's order, and each `(file, function)` with no viable mutant,
/// sorted, `(outside any function)` standing in for a mutant outside one.
/// `verdict` names the untested from it, so a verb that reads these instead
/// of the report reads the same functions.
pub(crate) struct Findings {
    pub(crate) missed: Vec<String>,
    pub(crate) timed_out: Vec<String>,
    pub(crate) untested: Vec<(String, String)>,
}

pub(crate) fn findings(o: &Outcomes) -> Findings {
    let (mut missed, mut timed_out) = (Vec::new(), Vec::new());
    let mut measured: BTreeMap<(&str, &str), bool> = BTreeMap::new();
    for x in &o.outcomes {
        let Scenario::Mutant(m) = &x.scenario else {
            continue;
        };
        match x.summary.as_str() {
            "MissedMutant" => missed.push(m.name.clone()),
            "Timeout" => timed_out.push(m.name.clone()),
            _ => {}
        }
        let function = m
            .function
            .as_ref()
            .map_or("(outside any function)", |f| f.function_name.as_str());
        *measured.entry((m.file.as_str(), function)).or_insert(false) |= x.summary != "Unviable";
    }
    let untested = measured
        .into_iter()
        .filter(|&(_, measured)| !measured)
        .map(|((file, function), _)| (file.to_string(), function.to_string()))
        .collect();
    Findings {
        missed,
        timed_out,
        untested,
    }
}

#[derive(Clone)]
pub(crate) struct Opts {
    pub(crate) dir: String,
    pub(crate) files: Vec<String>,
    /// `files` is `DEFAULT_TARGETS` because no `--file` was given.
    pub(crate) files_defaulted: bool,
    pub(crate) res: Vec<String>,
    pub(crate) test_packages: Vec<String>,
    /// `test_packages` is `DEFAULT_TEST_PACKAGES` because no `--test-package`
    /// was given.
    pub(crate) test_packages_defaulted: bool,
    pub(crate) property: Option<String>,
    pub(crate) timeout: Option<String>,
    pub(crate) jobs: Option<String>,
    pub(crate) first_runs: u64,
    pub(crate) master_seed: Option<u64>,
    /// Pass `--no-config` to cargo-mutants, so the tree's own
    /// `.cargo/mutants.toml` hides nothing. No flag sets it.
    pub(crate) no_config: bool,
    /// Judge the mutants with no doctest (`NO_DOCTESTS`), as the baseline the
    /// caller ran did. No flag sets it.
    pub(crate) no_doctests: bool,
    /// The wall time of a full-count `cargo test` over `test_packages` the
    /// caller ran green, in place of the verb's own (`execute`). No flag sets
    /// it.
    pub(crate) baseline_secs: Option<f64>,
    /// The packages cargo-mutants mutates (`--package`), empty for its own
    /// choice. No flag sets it.
    pub(crate) packages: Vec<String>,
    /// Where the run's record goes, `None` for `<dir>/target/charpente-mutants`
    /// (`output_dir`). No flag sets it.
    pub(crate) out_dir: Option<PathBuf>,
    /// Where the verb's own `cargo test` runs build, when the caller keeps a
    /// directory for that. `None` for `own_target`. No flag sets it.
    pub(crate) target_dir: Option<PathBuf>,
    /// How each process the verb starts is made. No flag sets it.
    pub(crate) spawn: Spawn,
}

fn parse(args: &[String]) -> Result<Opts, i32> {
    let mut dir = ".".to_string();
    let mut files = Vec::new();
    let mut res = Vec::new();
    let mut test_packages = Vec::new();
    let mut property = None;
    let mut timeout = None;
    let mut jobs = None;
    let mut first_runs = DEFAULT_FIRST_RUNS;
    let mut master_seed = None;

    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        if !KNOWN_FLAGS.contains(&flag.as_str()) {
            eprintln!(
                "error: unknown flag \"{flag}\" — valid flags: {}\n\n{USAGE}",
                KNOWN_FLAGS.join(", ")
            );
            return Err(2);
        }
        let Some(value) = iter.next() else {
            eprintln!("error: {flag} requires a value\n\n{USAGE}");
            return Err(2);
        };
        match flag.as_str() {
            "--dir" => dir = value.clone(),
            "--file" => files.push(value.clone()),
            "--re" => res.push(value.clone()),
            "--test-package" => test_packages.push(value.clone()),
            "--property" => property = Some(value.clone()),
            "--timeout" => timeout = Some(value.clone()),
            "--jobs" => jobs = Some(value.clone()),
            "--first-runs" => match value.parse() {
                Ok(n) if n > 0 => first_runs = n,
                _ => {
                    eprintln!(
                        "error: --first-runs expects a number of runs, 1 or more, got \
                         \"{value}\"\n\n{USAGE}"
                    );
                    return Err(2);
                }
            },
            "--master-seed" => {
                let digits = value
                    .strip_prefix("0x")
                    .or_else(|| value.strip_prefix("0X"))
                    .unwrap_or(value);
                match u64::from_str_radix(digits, 16) {
                    Ok(seed) => master_seed = Some(seed),
                    Err(_) => {
                        eprintln!(
                            "error: --master-seed expects a hex value like 0xdeadbeef, got \
                             \"{value}\"\n\n{USAGE}"
                        );
                        return Err(2);
                    }
                }
            }
            _ => unreachable!("KNOWN_FLAGS and this match are the same list"),
        }
    }

    let files_defaulted = files.is_empty();
    if files_defaulted {
        files = DEFAULT_TARGETS.iter().map(|s| (*s).to_string()).collect();
    }
    let test_packages_defaulted = test_packages.is_empty();
    if test_packages_defaulted {
        test_packages = DEFAULT_TEST_PACKAGES
            .iter()
            .map(|s| (*s).to_string())
            .collect();
    }
    Ok(Opts {
        dir,
        files,
        files_defaulted,
        res,
        test_packages,
        test_packages_defaulted,
        property,
        timeout,
        jobs,
        first_runs,
        master_seed,
        no_config: false,
        no_doctests: false,
        baseline_secs: None,
        packages: Vec::new(),
        out_dir: None,
        target_dir: None,
        spawn: inherited,
    })
}

fn display(p: &std::path::Path) -> String {
    p.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn outcomes(json: &str) -> Outcomes {
        serde_json::from_str(json).expect("fixture parses")
    }

    const OK_BASELINE: &str = r#""outcomes":[{"scenario":"Baseline","summary":"Success"}]"#;

    /// A run's context for `report`: master seed 0x1, no flags given, and
    /// `first_runs` for two passes or `None` for one.
    fn run_ctx(first_runs: Option<u64>, full_count: &[&str]) -> Run<'static> {
        Run {
            args: &[],
            master_seed: 0x1,
            first_runs,
            full_count: full_count.iter().map(|s| (*s).to_string()).collect(),
            property: None,
            res: &[],
            where_: "out".to_string(),
        }
    }

    /// `path`'s record read as the verb reads a pass's, then reported as a run
    /// of that one pass: the exit code, stdout and stderr.
    fn one_pass_report(path: &std::path::Path, code: Option<i32>) -> (i32, String, String) {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = match read_pass(path, code, None, None, &mut err) {
            Ok(only) => report(only, None, &run_ctx(None, &["app"]), &mut out, &mut err),
            Err(code) => code,
        };
        (
            code,
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        )
    }

    /// R50: a run that measured nothing (code 2) is reported on stderr, and a
    /// result, a clean one or a finding, on stdout, so a script reading the
    /// verb's stdout never takes an error for a result.
    // Writing the records `report` reads is edge tooling, as `report` is.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_run_that_measured_nothing_is_reported_on_stderr_and_a_result_on_stdout() {
        let dir =
            std::env::temp_dir().join(format!("charpente-mutants-report-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let report_of = |name: &str, record: Option<&str>| {
            let path = dir.join(name);
            if let Some(record) = record {
                let record = serde_json::from_str::<Outcomes>(record)
                    .map_or_else(|_| record.to_string(), |_| logged(&dir, record));
                std::fs::write(&path, record).expect("write the record");
            }
            one_pass_report(&path, Some(0))
        };
        let failed_baseline = r#"{"total_mutants":3,"caught":0,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{"scenario":"Baseline","summary":"Failure"}]}"#;
        let (code, out, err) = report_of("failed-baseline.json", Some(failed_baseline));
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert!(
            err.starts_with("error: the UNMUTATED baseline was not green (Failure)")
                && err.ends_with(" may not).\n")
                && err.lines().count() == 1,
            "{err}"
        );
        for (name, record) in [
            ("missing.json", None),
            ("another-shape.json", Some(r#"{"total_mutants":1}"#)),
        ] {
            let (code, out, err) = report_of(name, record);
            assert_eq!((code, out.as_str()), (2, ""), "{name}: {err}");
            assert!(err.starts_with("error: "), "{name}: {err}");
        }
        let clean = record([1, 1, 0, 0, 0], &[named(3, "f", "CaughtMutant")]);
        let (code, out, err) = report_of("clean.json", Some(&clean));
        assert_eq!(
            (code, out.as_str(), err.as_str()),
            (
                0,
                "mutants: each mutant's verdict, and the pass that decided it:\n  caught   \
                 src/lib.rs:3:5: replace f with () (one full pass)\nmutants: 1 total — 1 caught, \
                 0 missed, 0 unviable, 0 timed out\n  one full pass on master seed 0x1: no test \
                 package has a sim_tests! harness to take a quick pass (app)\nrerun exactly \
                 this mutation run: charpente test --mutants --master-seed 0x1\n",
                ""
            )
        );
        let missed = record([1, 0, 1, 0, 0], &[named(3, "f", "MissedMutant")]);
        let (code, out, err) = report_of("missed.json", Some(&missed));
        assert_eq!((code, err.as_str()), (1, ""), "{out}");
        assert!(
            out.contains(
                "\nmutants: 1 total — 0 caught, 1 missed, 0 unviable, 0 timed out\n  1 MISSED: "
            ),
            "{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A record in another shape than 27.1.0's, here a mutant with no `file`,
    /// is refused with its path, the version the verb reads and the line that
    /// installs it (CLAUDE.md hard rule 5).
    #[test]
    fn a_record_in_another_shape_names_the_version_the_verb_reads() {
        let record = r#"{"total_mutants":1,"caught":1,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{"scenario":"Baseline","summary":"Success"},
            {"scenario":{"Mutant":{"path":"src/lib.rs"}},"summary":"CaughtMutant"}]}"#;
        let Err(e) = parse_outcomes(record, "out/outcomes.json") else {
            panic!("a mutant with no `file` parses");
        };
        let (first, rest) = e.split_once('\n').unwrap_or_else(|| panic!("{e}"));
        assert!(
            first.starts_with("error: could not parse out/outcomes.json: missing field `file`"),
            "{e}"
        );
        assert_eq!(
            rest,
            "  the verb reads cargo-mutants 27.1.0's outcomes.json, and this one has another \
             shape: check `cargo mutants --version`, and install the pinned version with\n  \
             cargo install cargo-mutants --version 27.1.0 --locked",
        );
    }

    #[test]
    fn every_viable_mutant_caught_is_the_only_green() {
        let v = verdict(
            &outcomes(&format!(
                r#"{{"total_mutants":5,"caught":5,"missed":0,"timeout":0,"unviable":0,{OK_BASELINE}}}"#
            )),
            "out",
            None,
            None,
        );
        assert_eq!(v.code, 0, "{:?}", v.lines);
    }

    #[test]
    fn a_timeout_is_not_a_catch() {
        let v = verdict(
            &outcomes(&format!(
                r#"{{"total_mutants":5,"caught":4,"missed":0,"timeout":1,"unviable":0,{OK_BASELINE}}}"#
            )),
            "out",
            None,
            None,
        );
        assert_eq!(
            v.code, 1,
            "an UNRESOLVED mutant must not let the batch read as clean"
        );
        assert!(
            v.lines.iter().any(|l| l.contains("TIMED OUT")),
            "the timeout must be named in its own right: {:?}",
            v.lines
        );
        assert!(
            v.lines[0].contains("4 caught") && v.lines[0].contains("1 timed out"),
            "a timeout must be reported BESIDE caught, never summed into it: {:?}",
            v.lines
        );
    }

    /// The fixture is the real artifact, not an invention: a run whose baseline
    /// failed leaves every counter at zero, so "0 missed" is what a reader of
    /// the JSON alone would see. Observed on this workspace 2026-09-07.
    #[test]
    fn a_failed_baseline_is_never_a_result() {
        let v = verdict(
            &outcomes(
                r#"{"total_mutants":0,"caught":0,"missed":0,"timeout":0,"unviable":0,
                   "outcomes":[{"scenario":"Baseline","summary":"Failure"}]}"#,
            ),
            "out",
            None,
            None,
        );
        assert_eq!(v.code, 2, "{:?}", v.lines);
        assert!(
            v.lines[0].contains("baseline"),
            "the diagnosis must be the baseline, not the zero count it also produces: {:?}",
            v.lines
        );
    }

    /// Step 3: a baseline that failed for lack of disk names the scratch location and
    /// TMPDIR; any other failed baseline is left to `verdict`'s generic text.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_baseline_that_ran_out_of_disk_names_tmpdir() {
        let dir = std::env::temp_dir().join(format!("charpente-disk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("log")).expect("scratch");
        let json = r#"{"total_mutants":0,"caught":0,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{"scenario":"Baseline","summary":"Failure","log_path":"log/baseline.log"}]}"#;
        std::fs::write(dir.join("outcomes.json"), json).expect("outcomes");
        let report_of = || {
            let (code, _, err) = one_pass_report(&dir.join("outcomes.json"), Some(2));
            (code, err)
        };
        std::fs::write(
            dir.join("log/baseline.log"),
            "error: No space left on device (os error 28)\n",
        )
        .expect("log");
        let (code, err) = report_of();
        assert_eq!(code, 2);
        // The whole line, written out rather than rebuilt with `out_of_disk_line`,
        // so `read_pass` passing another path or dropping the variable is red here.
        // A known TMPDIR is set in a child process by tests/cli.rs, since setting
        // it here would move every other test's `temp_dir()`.
        assert_eq!(
            err,
            format!(
                "error: the unmutated baseline ran out of disk space in cargo-mutants' scratch \
                 copy under {} — point TMPDIR at a disk with room for a full build of this \
                 workspace (TMPDIR is {})\n",
                std::env::temp_dir().display(),
                std::env::var("TMPDIR").as_deref().unwrap_or("unset")
            )
        );
        assert_eq!(
            out_of_disk_line("No space left on device", std::path::Path::new("/t"), None)
                .as_deref(),
            Some(
                "error: the unmutated baseline ran out of disk space in cargo-mutants' scratch copy \
                 under /t — point TMPDIR at a disk with room for a full build of this workspace \
                 (TMPDIR is unset)"
            )
        );
        assert_eq!(
            out_of_disk_line(
                "No space left on device",
                std::path::Path::new("/big/T"),
                Some("/big")
            )
            .as_deref(),
            Some(
                "error: the unmutated baseline ran out of disk space in cargo-mutants' scratch copy \
                 under /big/T — point TMPDIR at a disk with room for a full build of this \
                 workspace (TMPDIR is /big)"
            )
        );
        std::fs::write(
            dir.join("log/baseline.log"),
            "error: no matching package named `x`\n",
        )
        .expect("log");
        let (code, err) = report_of();
        assert_eq!(code, 2);
        assert!(
            err.starts_with("error: the UNMUTATED baseline was not green"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only a failed baseline's log is read for its cause. A green baseline
    /// whose log says it ran out of disk (a test that prints the words, say)
    /// is green, and the run reports its verdicts.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_green_baseline_is_never_read_as_out_of_disk() {
        let dir = std::env::temp_dir().join(format!("charpente-green-disk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("log")).expect("scratch");
        std::fs::write(
            dir.join("log/baseline.log"),
            log_of(&[("Compiling", "app")], "Success")
                + "error: No space left on device (os error 28)\n",
        )
        .expect("log");
        let json = format!(
            r#"{{"total_mutants":1,"caught":1,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{{"scenario":"Baseline","summary":"Success","log_path":"log/baseline.log"}},{}]}}"#,
            named(3, "every_run", "CaughtMutant")
        );
        std::fs::write(dir.join("outcomes.json"), logged(&dir, &json)).expect("outcomes");
        let (code, out, err) = one_pass_report(&dir.join("outcomes.json"), Some(0));
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(
            out.starts_with(
                "mutants: each mutant's verdict, and the pass that decided it:\n  caught   \
                 src/lib.rs:3:5: replace every_run with () (one full pass)\nmutants: 1 total — 1 \
                 caught, 0 missed, 0 unviable, 0 timed out\n"
            ),
            "{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sim batch with an untested check exits 1, so an unmutated baseline can
    /// be red for that alone. The error names the check, read from the baseline's
    /// own log through `log_path`, and no other cause: the fixture log also holds
    /// an `ok` check and a red `test result:` that would point elsewhere.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_baseline_red_for_an_untested_check_names_the_check() {
        let dir = std::env::temp_dir().join(format!("charpente-untested-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("log")).expect("scratch");
        let json = r#"{"total_mutants":0,"caught":0,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{"scenario":"Baseline","summary":"Failure","log_path":"log/baseline.log"}]}"#;
        std::fs::write(dir.join("outcomes.json"), json).expect("outcomes");
        let report_of = || one_pass_report(&dir.join("outcomes.json"), Some(2));
        std::fs::write(
            dir.join("log/baseline.log"),
            "*** baseline\n\n*** cargo test --package=app\n     Running tests/sim.rs \
             (target/debug/deps/sim-0123456789abcdef)\n\
             running 2 sim checks, 256 runs each, under random injected faults (master seed 0x1)\n\
             \n\
             skipped runs hit an injected fault before reaching the check, so they prove nothing \
             either way:\n\
             \x20 note_survives — never tested: every run was skipped\n\
             \x20   256  no POST /notes became durable (first: --seed 0x2)\n\
             \n\
             check echo_matches .... ok  (256 tested)\n\
             check note_survives ... untested  (0 tested, 256 skipped)\n\
             \n\
             sim result: FAILED. 1 passed; 0 failed; 1 untested. Runs tested per check, in the \
             order above: 256, 0 of 256.\n\
             error: test failed, to rerun pass `--test sim`\n",
        )
        .expect("log");
        let (code, out, err) = report_of();
        assert_eq!((code, out.as_str()), (2, ""), "{err}");
        assert_eq!(
            err,
            "error: the UNMUTATED baseline was not green: check note_survives tested nothing, \
             and a check that tested nothing fails the batch. Fix its setup, or scope --property \
             to a check that runs.\n"
        );
        // A red baseline whose log names no untested check keeps the generic text.
        std::fs::write(
            dir.join("log/baseline.log"),
            "check echo_matches ... FAILED  (256 tested: 3 failed)\n",
        )
        .expect("log");
        let (code, _, err) = report_of();
        assert_eq!(code, 2);
        assert!(
            err.starts_with("error: the UNMUTATED baseline was not green (Failure) — "),
            "{err}"
        );
        assert_eq!(
            untested_check("check a ... untested  (0 tested, 4 skipped)"),
            Some("a")
        );
        assert_eq!(untested_check("check untested ... ok  (4 tested)"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R-22: cargo-mutants bounds its unmutated baseline by the pass's
    /// `--timeout`, and runs it over the mutated file's own package, which a
    /// timeout the verb derived from the test set may not cover (0.5.0's
    /// mutation run: kernel/mod.rs under charpente-sim, a 69 s timeout and a
    /// 101 s charpente baseline). The refusal names the timeout and the fix,
    /// not the suite. A pass with no `--timeout` of its own keeps the generic
    /// text: cargo-mutants then bounds its baseline by none.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_baseline_that_timed_out_names_the_timeout_and_the_fix() {
        let dir = std::env::temp_dir().join(format!("charpente-timedout-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("outcomes.json");
        std::fs::write(
            &path,
            r#"{"total_mutants":0,"caught":0,"missed":0,"timeout":0,"unviable":0,
            "outcomes":[{"scenario":"Baseline","summary":"Timeout"}]}"#,
        )
        .expect("outcomes");
        let refusal = |timeout| {
            let mut err = Vec::new();
            let read = read_pass(&path, Some(4), None, timeout, &mut err);
            assert_eq!(read.err(), Some(2));
            String::from_utf8(err).unwrap()
        };
        assert_eq!(
            refusal(Some(PassTimeout::Derived("69"))),
            format!(
                "error: the UNMUTATED baseline timed out at --timeout 69 (seconds), the timeout \
                 the verb derived as 5x its own timed `cargo test` over the test set \u{2014} \
                 cargo-mutants 27.1.0 bounds its baseline by the same --timeout but runs it over \
                 the mutated file's own package, which can take longer than 5x the set; no \
                 mutant result from this run means anything, and every counter in {} reads zero \
                 regardless. Pass a larger --timeout, or a --test-package set that includes the \
                 --file's own package, so the derived timeout covers its baseline.\n",
                path.display()
            )
        );
        assert_eq!(
            refusal(Some(PassTimeout::Given("600"))),
            format!(
                "error: the UNMUTATED baseline timed out at --timeout 600 (seconds), the timeout \
                 this run was given \u{2014} cargo-mutants 27.1.0 bounds its baseline by it, and \
                 runs that baseline over the mutated file's own package; no mutant result from \
                 this run means anything, and every counter in {} reads zero regardless. Pass a \
                 larger --timeout, one the --file's own package's `cargo test` finishes \
                 inside.\n",
                path.display()
            )
        );
        assert!(
            refusal(None).starts_with("error: the UNMUTATED baseline was not green (Timeout) — "),
            "a pass with no timeout of its own keeps the generic text"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn zero_mutants_is_not_a_clean_run() {
        let v = verdict(
            &outcomes(&format!(
                r#"{{"total_mutants":0,"caught":0,"missed":0,"timeout":0,"unviable":0,{OK_BASELINE}}}"#
            )),
            "out",
            None,
            None,
        );
        assert_eq!(v.code, 2, "{:?}", v.lines);
    }

    /// Hard rule 5: the report names the property, says what is wrong with it,
    /// and says what to do. A bare "1 missed" would name neither.
    #[test]
    fn a_missed_mutant_under_one_property_names_that_property_and_the_fix() {
        let v = verdict(
            &outcomes(&format!(
                r#"{{"total_mutants":1,"caught":0,"missed":1,"timeout":0,"unviable":0,{OK_BASELINE}}}"#
            )),
            "out",
            Some("counter_bump_job_leaves_the_row_readable"),
            None,
        );
        assert_eq!(v.code, 1);
        let text = v.lines.join(" ");
        assert!(
            text.contains("counter_bump_job_leaves_the_row_readable"),
            "must name the property judged: {text}"
        );
        assert!(text.contains("ONE-SIDED"), "must say what is wrong: {text}");
        assert!(text.contains("Fix:"), "must say what to do: {text}");
    }

    #[test]
    fn a_missed_mutant_is_a_finding() {
        let v = verdict(
            &outcomes(&format!(
                r#"{{"total_mutants":5,"caught":4,"missed":1,"timeout":0,"unviable":0,{OK_BASELINE}}}"#
            )),
            "out",
            None,
            None,
        );
        assert_eq!(v.code, 1);
        assert!(
            v.lines.iter().any(|l| l.contains("MISSED")),
            "{:?}",
            v.lines
        );
    }

    /// One mutant's record in cargo-mutants 27.1.0's `outcomes.json` shape,
    /// the fields this verb reads where a real record carries them (the
    /// `Prices::lowest` record below is one, verbatim but for its timings).
    fn mutant(file: &str, function: &str, summary: &str) -> String {
        format!(
            r#"{{"scenario":{{"Mutant":{{"name":"{file}:1:1: replace {function}","package":"app","file":"{file}","function":{{"function_name":"{function}","return_type":"-> T"}},"replacement":"Default::default()","genre":"FnValue"}}}},"summary":"{summary}"}}"#
        )
    }

    fn run_of(counts: &str, mutants: &[String]) -> Outcomes {
        outcomes(&format!(
            r#"{{{counts},"outcomes":[{{"scenario":"Baseline","summary":"Success"}},{}]}}"#,
            mutants.join(",")
        ))
    }

    /// From the T22 build's run (cargo-mutants 27.1.0), less `phase_results`.
    const REAL_UNVIABLE: &str = r#"{"scenario":{"Mutant":{"name":"src/lib.rs:88:9: replace Prices::lowest -> Obs with Default::default()","package":"pricewatch","file":"src/lib.rs","function":{"function_name":"Prices::lowest","return_type":"-> Obs","span":{"start":{"line":87,"column":5},"end":{"line":93,"column":6}}},"span":{"start":{"line":88,"column":9},"end":{"line":92,"column":10}},"replacement":"Default::default()","genre":"FnValue"}},"summary":"Unviable","log_path":"log/src__lib.rs_line_88_col_9.log","diff_path":"diff/src__lib.rs_line_88_col_9.diff"}"#;

    /// R45: a function whose every mutant was unviable was never measured,
    /// so the verb names it below the totals, grouped by file, and the run
    /// still exits by its missed and timed-out mutants alone (none here).
    #[test]
    fn a_function_whose_every_mutant_is_unviable_is_named_untested() {
        let v = verdict(
            &run_of(
                r#""total_mutants":6,"caught":3,"missed":0,"timeout":0,"unviable":3"#,
                &[
                    mutant("src/merge.rs", "lowest", "Unviable"),
                    mutant("src/merge.rs", "lowest", "Unviable"),
                    mutant("src/lib.rs", "submit_report", "CaughtMutant"),
                    REAL_UNVIABLE.to_string(),
                    mutant("src/lib.rs", "read_product", "CaughtMutant"),
                    mutant("src/lib.rs", "read_product", "CaughtMutant"),
                ],
            ),
            "out",
            None,
            None,
        );
        assert_eq!(
            v.code, 0,
            "untested is named, never a failure: {:?}",
            v.lines
        );
        assert_eq!(
            v.lines,
            [
                "mutants: 6 total — 3 caught, 0 missed, 3 unviable, 0 timed out",
                "  2 functions had no viable mutant, so this run says nothing about them \
                 (untested):",
                "    src/lib.rs",
                "      Prices::lowest",
                "    src/merge.rs",
                "      lowest",
                "  To measure one, give its return type a value cargo-mutants can build, such \
                 as a derived Default, or check its effect in a property (GUIDE §8 \"Finding \
                 a one-sided property\").",
            ]
        );
    }

    /// `findings` is what another verb reads where this one prints, so the two
    /// must name the same mutants: each MISSED and TIMEOUT line `report` prints
    /// is one `findings` lists, and the untested block `verdict` prints is
    /// `findings.untested`, both ways round.
    #[test]
    fn findings_and_the_report_lines_name_the_same_mutants() {
        let record = || {
            run_of(
                r#""total_mutants":4,"caught":1,"missed":1,"timeout":1,"unviable":1"#,
                &[
                    mutant("src/lib.rs", "submit_report", "MissedMutant"),
                    mutant("src/lib.rs", "read_product", "Timeout"),
                    mutant("src/merge.rs", "lowest", "Unviable"),
                    mutant("src/lib.rs", "every_run", "CaughtMutant"),
                ],
            )
        };
        let f = findings(&record());
        assert_eq!(f.missed, ["src/lib.rs:1:1: replace submit_report"]);
        assert_eq!(f.timed_out, ["src/lib.rs:1:1: replace read_product"]);
        assert_eq!(
            f.untested,
            [("src/merge.rs".to_string(), "lowest".to_string())]
        );

        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = report(record(), None, &run_ctx(None, &["app"]), &mut out, &mut err);
        let out = String::from_utf8(out).unwrap();
        assert_eq!((code, err.as_slice()), (1, &b""[..]), "{out}");
        let named = |word: &str| -> Vec<String> {
            out.lines()
                .filter_map(|l| l.strip_prefix(&format!("  {word:<8} ")))
                .map(|l| {
                    l.strip_suffix(" (one full pass)")
                        .expect("a pass tag")
                        .to_string()
                })
                .collect()
        };
        assert_eq!(named("MISSED"), f.missed, "{out}");
        assert_eq!(named("TIMEOUT"), f.timed_out, "{out}");

        let lines = verdict(&record(), "out", None, None).lines;
        let block: Vec<&str> = lines
            .iter()
            .skip_while(|l| !l.contains("no viable mutant"))
            .skip(1)
            .take_while(|l| !l.starts_with("  To measure one"))
            .map(String::as_str)
            .collect();
        let mut listed = Vec::new();
        let mut file = "";
        for line in block {
            match line.strip_prefix("      ") {
                Some(function) => listed.push((file.to_string(), function.to_string())),
                None => file = line.trim_start(),
            }
        }
        assert_eq!(listed, f.untested, "{lines:?}");
        assert!(
            out.contains(&lines.join("\n")),
            "the report prints verdict()'s lines whole: {out}"
        );
    }

    /// The verdict verb runs cargo-mutants with `--no-config`, so an app's own
    /// `.cargo/mutants.toml` cannot hide a mutant from it; `test --mutants`
    /// reads that file, and its argv is the one it built before the split.
    #[test]
    fn no_config_reaches_cargo_mutants_argv() {
        let mut opts = parse(&["--file", "src/lib.rs", "--property", "acked"].map(String::from))
            .expect("parses");
        assert_eq!((opts.no_config, opts.baseline_secs), (false, None));
        let out = std::path::Path::new("/out");
        assert_eq!(
            mutants_argv(&opts, out),
            [
                "mutants",
                "--output",
                "/out",
                "--file",
                "src/lib.rs",
                "--test-package",
                "charpente-core",
                "--test-package",
                "charpente-sim",
                "--cargo-test-arg",
                "--test",
                "--cargo-test-arg",
                "sim",
                "--cargo-test-arg",
                "--",
                "--cargo-test-arg",
                "--filter",
                "--cargo-test-arg",
                "acked",
            ]
        );
        opts.no_config = true;
        let argv = mutants_argv(&opts, out);
        assert_eq!(
            argv.iter().filter(|a| *a == "--no-config").count(),
            1,
            "{argv:?}"
        );
        // The verdict names the packages to mutate: from a root that is itself a
        // package, cargo-mutants would otherwise mutate that package alone.
        assert!(!argv.contains(&"--package".to_string()), "{argv:?}");
        opts.packages = vec!["app".into(), "app-core".into()];
        let argv = mutants_argv(&opts, out);
        let at = argv.iter().position(|a| a == "--package").expect("named");
        assert_eq!(
            argv[at..at + 4],
            ["--package", "app", "--package", "app-core"]
        );
        assert_eq!(argv.iter().filter(|a| *a == "--package").count(), 2);
        // A verdict runs no doctest, which no fence covers; `test --mutants` does.
        assert!(!argv.contains(&"--tests".to_string()), "{argv:?}");
        opts.no_doctests = true;
        opts.property = None;
        let argv = mutants_argv(&opts, out);
        assert_eq!(argv[argv.len() - 2..], ["--cargo-test-arg", "--tests"]);
    }

    /// `test --mutants` writes its run directory under `--dir`'s `target/`, and a
    /// caller that names its own (the verdict, under cargo's target directory)
    /// gets that one.
    #[test]
    fn the_output_directory_is_the_callers_when_it_names_one() {
        let mut opts = parse(&["--dir".to_string(), "/w".to_string()]).expect("parses");
        assert_eq!(opts.out_dir, None);
        assert_eq!(
            output_dir(&opts).unwrap(),
            std::path::Path::new("/w/target/charpente-mutants")
        );
        opts.out_dir = Some(PathBuf::from("/t/charpente/app/mutants"));
        assert_eq!(
            output_dir(&opts).unwrap(),
            std::path::Path::new("/t/charpente/app/mutants")
        );
    }

    /// Every process the verb starts runs without an exported
    /// CHARPENTE_SIM_REPORT_DIR: a timing run or a mutant's batch that kept it
    /// would overwrite the verdict's report. `full_count_baseline` sets it
    /// again on its own test run, after this.
    #[test]
    #[allow(clippy::disallowed_methods)] // builds a Command to read its environment; spawns nothing
    fn the_report_dir_is_removed_from_every_process_the_verb_starts() {
        for first_runs in [None, Some(32)] {
            let mut command = Command::new("cargo");
            sim_env(&mut command, 0x1, first_runs);
            let removed = command
                .get_envs()
                .any(|(k, v)| k == REPORT_DIR_ENV && v.is_none());
            assert!(
                removed,
                "{first_runs:?}: {:?}",
                command.get_envs().collect::<Vec<_>>()
            );
        }
        let mut command = Command::new("cargo");
        sim_env(&mut command, 0x1, None).env(REPORT_DIR_ENV, "/r");
        assert!(
            command
                .get_envs()
                .any(|(k, v)| k == REPORT_DIR_ENV && v == Some(std::ffi::OsStr::new("/r"))),
            "a later set wins"
        );
    }

    /// A caller's green full-count baseline stands in for the verb's own
    /// full-count timing run, and for nothing else: pass 1's quick timing run
    /// still runs (in a directory that does not exist, so it fails to start),
    /// and an explicit --timeout wins over both.
    #[test]
    #[allow(clippy::disallowed_methods)] // names a directory that does not exist
    fn a_given_baseline_replaces_only_the_full_count_timing_run() {
        let mut opts = parse(&[
            "--dir".to_string(),
            std::env::temp_dir()
                .join(format!("charpente-no-such-dir-{}", std::process::id()))
                .to_string_lossy()
                .into_owned(),
        ])
        .expect("parses");
        opts.baseline_secs = Some(13.5);
        assert_eq!(
            pass_timeout(&opts, true, 0x1, None, ""),
            Ok(Some("68".to_string()))
        );
        // Where cargo-mutants would pick its own, a caller that measured the
        // baseline gets cargo-mutants' rule made explicit (5x, never under its
        // 20 s floor), so the record names the timeout every mutant ran under;
        // one that did not measure it is left to cargo-mutants.
        assert_eq!(
            pass_timeout(&opts, false, 0x1, None, ""),
            Ok(Some("68".to_string()))
        );
        opts.baseline_secs = Some(1.36);
        assert_eq!(
            pass_timeout(&opts, false, 0x1, None, ""),
            Ok(Some("20".to_string()))
        );
        opts.baseline_secs = None;
        assert_eq!(pass_timeout(&opts, false, 0x1, None, ""), Ok(None));
        opts.baseline_secs = Some(13.5);
        assert_eq!(pass_timeout(&opts, true, 0x1, Some(32), "pass 1: "), Err(2));
        opts.timeout = Some("600".to_string());
        assert_eq!(
            pass_timeout(&opts, true, 0x1, None, ""),
            Ok(Some("600".to_string()))
        );
    }

    /// The full-count baseline over a one-test package whose test writes into
    /// the directory `REPORT_DIR_ENV` hands it, and over a directory that does
    /// not exist, where cargo cannot start, which is `Err`, not a red run. A
    /// red run and a failed build are not run here: each puts cargo's
    /// `error: …` lines into this suite's log, which reads green otherwise.
    // A scratch package and cargo over it are edge tooling, as the function is.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn the_full_count_baseline_hands_its_test_run_the_report_dir() {
        let root =
            std::env::temp_dir().join(format!("charpente-mutants-baseline-{}", std::process::id()));
        let (dir, reports) = (root.join("green"), root.join("reports"));
        std::fs::create_dir_all(dir.join("src")).expect("scratch");
        std::fs::create_dir_all(&reports).expect("scratch");
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"green\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n",
        )
        .expect("manifest");
        std::fs::write(
            dir.join("src/lib.rs"),
            format!(
                "/// A doc comment's example, which a verdict never runs.\n/// ```\n/// panic!(\"ran\")\n/// ```\npub fn documented() {{}}\n#[test]\nfn writes() {{\n    let dir = std::env::var(\"{REPORT_DIR_ENV}\").unwrap();\n    \
                 std::fs::write(std::path::Path::new(&dir).join(\"green.json\"), \"{{}}\").unwrap();\n}}\n"
            ),
        )
        .expect("source");
        let packages = ["green".to_string()];
        let target = root.join("own-target");
        let green =
            full_count_baseline(&display(&dir), &target, &packages, 0x1, &reports, inherited)
                .expect("ran");
        assert!(green.green && green.secs > 0.0);
        assert!(
            reports.join("green.json").exists(),
            "the test run saw the dir"
        );
        assert!(
            target.join("debug").is_dir() && !dir.join("target").exists(),
            "it built in the target it was given"
        );
        let nowhere = display(&root.join("nowhere"));
        let err = full_count_baseline(&nowhere, &target, &packages, 0x1, &reports, inherited)
            .err()
            .expect("cargo that cannot start is not a red run");
        assert!(
            err.starts_with("error: could not run `cargo test --no-run --package green`"),
            "{err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A single viable mutant measures its function, whatever the tool made
    /// of the rest: caught, missed and timed out each count as viable.
    #[test]
    fn a_function_with_one_viable_mutant_is_not_named() {
        for viable in ["CaughtMutant", "MissedMutant", "Timeout"] {
            let v = verdict(
                &run_of(
                    r#""total_mutants":3,"caught":1,"missed":0,"timeout":0,"unviable":2"#,
                    &[
                        mutant("src/merge.rs", "latest", "Unviable"),
                        mutant("src/merge.rs", "latest", viable),
                        mutant("src/merge.rs", "latest", "Unviable"),
                    ],
                ),
                "out",
                None,
                None,
            );
            assert!(
                !v.lines.iter().any(|l| l.contains("no viable mutant")),
                "{viable}: {:?}",
                v.lines
            );
        }
        // One function per name: `latest` in another file is its own.
        let v = verdict(
            &run_of(
                r#""total_mutants":2,"caught":1,"missed":0,"timeout":0,"unviable":1"#,
                &[
                    mutant("src/merge.rs", "latest", "CaughtMutant"),
                    mutant("src/lib.rs", "latest", "Unviable"),
                ],
            ),
            "out",
            None,
            None,
        );
        assert_eq!(
            v.lines[1..3],
            [
                "  1 function had no viable mutant, so this run says nothing about it \
                 (untested):",
                "    src/lib.rs",
            ],
            "{:?}",
            v.lines
        );
    }

    /// The multiplier and rounding are cargo-mutants' own, read off its logs:
    /// a 13.5 s baseline became 68 s and a 32.4 s one 162 s.
    #[test]
    fn the_derived_timeout_is_five_times_the_measurement_rounded_up() {
        assert_eq!(derived_timeout(13.5), 68);
        assert_eq!(derived_timeout(32.4), 162);
        assert_eq!(derived_timeout(40.0), 200);
        assert_eq!(derived_timeout(0.001), 1, "never a zero timeout");
    }

    #[test]
    fn a_tool_that_died_is_named_by_its_exit_not_blamed_on_the_filter() {
        let msg = no_outcomes_diagnosis(Some(1), "x/outcomes.json", "No such file");
        assert!(msg.starts_with("error: cargo-mutants exited 1 before measuring anything"));
        assert!(msg.contains("NOTHING WAS MEASURED"));
        assert!(msg.contains("its own error is printed above"));
        assert!(!msg.contains("matched no mutants"));
        // A malformed --re also exits 1, so the verb must not rule the
        // filter out; the tool's own line above is the diagnosis.
        assert!(!msg.contains("not a filter"));
        assert!(no_outcomes_diagnosis(Some(4), "x", "e").contains("exited 4 before"));
    }

    #[test]
    fn a_tool_that_exited_zero_with_no_outcomes_is_the_filter_shape() {
        let msg = no_outcomes_diagnosis(Some(0), "x/outcomes.json", "No such file");
        assert!(msg.starts_with("error: cargo-mutants wrote no outcomes at x/outcomes.json"));
        assert!(msg.contains("matched no mutants"));
        assert!(!msg.contains("exited 0"));
    }

    #[test]
    fn a_tool_killed_by_a_signal_says_so() {
        let msg = no_outcomes_diagnosis(None, "x", "e");
        assert!(msg.starts_with("error: cargo-mutants was killed by a signal before measuring"));
        assert!(!msg.contains("matched no mutants"));
    }

    /// One mutant's record, named as cargo-mutants names it.
    fn named(line: u32, function: &str, summary: &str) -> String {
        format!(
            r#"{{"scenario":{{"Mutant":{{"name":"src/lib.rs:{line}:5: replace {function} with ()","package":"app","file":"src/lib.rs","function":{{"function_name":"{function}"}}}}}},"summary":"{summary}"}}"#
        )
    }

    /// A pass's record with these counters and mutants, after a green baseline.
    fn record(counts: [u64; 5], mutants: &[String]) -> String {
        let [total, caught, missed, timeout, unviable] = counts;
        format!(
            r#"{{"total_mutants":{total},"caught":{caught},"missed":{missed},"timeout":{timeout},"unviable":{unviable},"outcomes":[{{"scenario":"Baseline","summary":"Success"}},{}]}}"#,
            mutants.join(",")
        )
    }

    /// `record` with a log for each outcome that names none, written under
    /// `dir`: cargo compiled the mutant's crate, or all of them for the
    /// baseline.
    #[allow(clippy::disallowed_methods)] // writes the record `read_pass` reads
    fn logged(dir: &std::path::Path, record: &str) -> String {
        let mut record: serde_json::Value = serde_json::from_str(record).expect("a record");
        let of = |x: &serde_json::Value| {
            let package = &x["scenario"]["Mutant"]["package"];
            package.as_str().map(str::to_string)
        };
        let outcomes = record["outcomes"].as_array_mut().expect("outcomes");
        let crates: Vec<String> = outcomes.iter().filter_map(of).collect();
        std::fs::create_dir_all(dir.join("log")).expect("log dir");
        for (n, x) in outcomes.iter_mut().enumerate() {
            if x.get("log_path").is_none() {
                let built = of(x).map_or_else(|| crates.clone(), |package| vec![package]);
                let lines: Vec<(&str, &str)> =
                    built.iter().map(|p| ("Compiling", p.as_str())).collect();
                std::fs::write(dir.join(format!("log/{n}.log")), log_of(&lines, "Success"))
                    .expect("log");
                x["log_path"] = format!("log/{n}.log").into();
            }
        }
        record.to_string()
    }

    /// A build's log as cargo-mutants 27.1.0 writes it: `lines` are cargo's
    /// word and the crate, of the workspace.
    fn log_of(lines: &[(&str, &str)], result: &str) -> String {
        let lines: String = lines
            .iter()
            .map(|(word, package)| format!("{word:>12} {package} v0.1.0 (/tmp/copy.tmp)\n"))
            .collect();
        format!(
            "\n*** a scenario\n\n*** /bin/cargo test --no-run --verbose --package=app@0.1.0\n\
             \x20      Fresh serde v1.0.230\n{lines}\n*** result: {result}\n\n\
             *** /bin/cargo test --verbose --package=app@0.1.0\n\n*** result: Success\n"
        )
    }

    /// Writes each record to its own `outcomes.json` and reads it back as the
    /// verb reads a pass's.
    // Writing the records `read_pass` reads is edge tooling, as `read_pass` is.
    #[allow(clippy::disallowed_methods)]
    fn passes_from_files(tag: &str, records: &[String]) -> Vec<Outcomes> {
        let dir =
            std::env::temp_dir().join(format!("charpente-mutants-{tag}-{}", std::process::id()));
        let read = records
            .iter()
            .enumerate()
            .map(|(n, text)| {
                let path = dir.join(format!("pass-{n}/outcomes.json"));
                std::fs::create_dir_all(path.parent().unwrap()).expect("scratch");
                std::fs::write(&path, logged(path.parent().unwrap(), text)).expect("record");
                let mut err = Vec::new();
                read_pass(&path, Some(0), None, None, &mut err)
                    .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&err)))
            })
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        read
    }

    /// A pass of two mutants, in `app` and `model`, whose logs are `logs`: the
    /// baseline's, then theirs.
    #[allow(clippy::disallowed_methods)] // writes the record `read_pass` reads
    fn pass_with_logs(tag: &str, logs: [&str; 3]) -> (i32, String, String) {
        let dir =
            std::env::temp_dir().join(format!("charpente-mutants-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("log")).expect("scratch");
        for (name, log) in ["base", "app", "model"].iter().zip(logs) {
            std::fs::write(dir.join(format!("log/{name}.log")), log).expect("log");
        }
        let of = |package: &str| {
            let mutant = mutant("src/lib.rs", package, "CaughtMutant")
                .replace("\"package\":\"app\"", &format!("\"package\":\"{package}\""));
            format!(
                "{},\"log_path\":\"log/{package}.log\"}}",
                &mutant[..mutant.len() - 1]
            )
        };
        let path = dir.join("outcomes.json");
        std::fs::write(
            &path,
            format!(
                r#"{{"total_mutants":2,"caught":2,"missed":0,"timeout":0,"unviable":0,"outcomes":[{{"scenario":"Baseline","summary":"Success","log_path":"log/base.log"}},{},{}]}}"#,
                of("app"),
                of("model")
            ),
        )
        .expect("record");
        let read = one_pass_report(&path, Some(0));
        let _ = std::fs::remove_dir_all(&dir);
        read
    }

    /// A mutant whose crate cargo did not compile ran another tree's build, and
    /// then nothing in the pass counts: jobs that share a directory can also
    /// overwrite a build that was compiled. A log that does not say is refused
    /// too, in other words, and so is a baseline that proves nothing.
    #[test]
    fn a_pass_counts_only_if_every_mutants_crate_was_compiled_for_it() {
        let both = [("Compiling", "model"), ("Compiling", "app")];
        let (all, app) = (log_of(&both, "Success"), log_of(&both[1..], "Success"));
        let found = log_of(&[("Fresh", "model"), ("Compiling", "app")], "Success");
        let (code, out, err) = pass_with_logs("proven", [&all, &app, &all]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(!out.contains("no test package builds"), "{out}");

        let void = |tag: &str, logs, words: &[&str]| {
            let (code, out, err) = pass_with_logs(tag, logs);
            assert_eq!((code, out.as_str()), (2, ""), "{tag}: {err}");
            for word in words {
                assert!(err.contains(word), "{tag}: {word}: {err}");
            }
        };
        void(
            "found",
            [&all, &app, &found],
            &[
                "cargo did not compile model for `src/lib.rs:1:1: replace model`",
                "1 of this pass's 4 builds",
                "log/model.log",
                "shared directory",
            ],
        );
        void(
            "found-baseline",
            [&found, &app, &all],
            &["cargo did not compile model for `the unmutated baseline`"],
        );
        let quiet = log_of(&[], "Success").replace("       Fresh serde v1.0.230\n", "");
        void(
            "quiet",
            [&all, &quiet, &quiet],
            &[
                "can't tell whether cargo compiled app",
                "2 of this pass's 4 builds",
                "log/app.log",
            ],
        );
        void(
            "baseline-without-model",
            [&app, &app, &all],
            &["can't tell whether cargo compiled model for `the unmutated baseline`"],
        );
        let stopped = log_of(&[], "Failure(101)");
        void(
            "stopped",
            [&all, &app, &stopped],
            &["stopped before it reached the crate"],
        );
        let no_app = log_of(&both[..1], "Success");
        void(
            "app-not-named",
            [&all, &no_app, &all],
            &[
                "can't tell whether cargo compiled app",
                "was asked for the crate",
            ],
        );
    }

    /// Under nextest the refusal names it and the three ways out, since nothing
    /// is wrong with the tools, and under `cargo test` it names neither.
    #[test]
    fn a_crate_that_nextest_does_not_name_ends_the_run_with_the_ways_out() {
        let by_nextest = |lines: &[(&str, &str)]| {
            log_of(lines, "Success")
                .replace("cargo test --no-run", "cargo nextest run --no-run")
                .replace("       Fresh serde v1.0.230\n", "")
        };
        let both = by_nextest(&[("Compiling", "model"), ("Compiling", "app")]);
        let (app, none) = (by_nextest(&[("Compiling", "app")]), by_nextest(&[]));
        let ways_out = [
            "nextest built the tests",
            "leave its files out of --file",
            "a --test-package that depends on it",
            "`test_tool = \"nextest\"` out of `.cargo/mutants.toml`",
        ];
        for (tag, logs, what) in [
            (
                "nextest-baseline",
                [&app, &app, &none],
                "the unmutated baseline",
            ),
            (
                "nextest-mutant",
                [&both, &app, &none],
                "src/lib.rs:1:1: replace model",
            ),
        ] {
            let (code, out, err) = pass_with_logs(tag, logs.map(String::as_str));
            assert_eq!((code, out.as_str()), (2, ""), "{tag}: {err}");
            let first = format!("can't tell whether cargo compiled model for `{what}`");
            assert!(err.contains(&first), "{tag}: {err}");
            for way in ways_out {
                assert!(err.contains(way), "{tag}: {way}: {err}");
            }
        }
        let quiet = log_of(&[], "Success").replace("       Fresh serde v1.0.230\n", "");
        let (code, _, err) = pass_with_logs("by-cargo", [&quiet; 3]);
        assert!(code == 2 && !err.contains("nextest"), "{err}");
    }

    /// A crate that no test package builds has no build to mix up: its mutants
    /// are judged as they were, and the report says why nothing notices them.
    #[test]
    fn a_mutant_in_a_crate_the_tests_do_not_build_is_judged_and_said() {
        let both = [("Compiling", "model"), ("Compiling", "app")];
        let (all, app) = (log_of(&both, "Success"), log_of(&both[1..], "Success"));
        let (code, out, err) = pass_with_logs("apart", [&all, &app, &app]);
        assert_eq!((code, err.as_str()), (0, ""), "{out}");
        assert!(
            out.contains("no test package builds model, so no test runs a mutant there"),
            "{out}"
        );
    }

    /// A record that names no crate, counts a mutant it does not list, or has
    /// no baseline proves no build.
    #[test]
    fn a_record_that_leaves_out_what_a_proof_needs_is_refused() {
        let dir = std::path::Path::new("no-such-dir");
        let one = mutant("src/lib.rs", "f", "CaughtMutant");
        let counts = r#""total_mutants":1,"caught":1,"missed":0,"timeout":0,"unviable":0"#;
        let refused = |o: &Outcomes, words: &str| {
            let e = prove_builds(o, dir).expect_err("a refusal");
            assert!(e.contains(words), "{words}: {e}");
        };
        refused(
            &run_of(counts, &[one.replace("\"package\":\"app\",", "")]),
            "the record does not name its crate",
        );
        refused(
            &run_of(counts, std::slice::from_ref(&one)),
            "its log can't be read",
        );
        refused(
            &outcomes(&format!(
                r#"{{{counts},"outcomes":[{{"scenario":"Baseline","summary":"Success"}}]}}"#
            )),
            "counts 1 mutant and lists 0, with 1 unmutated baseline",
        );
        refused(
            &outcomes(&format!(r#"{{{counts},"outcomes":[{one}]}}"#)),
            "counts 1 mutant and lists 1, with 0 unmutated baselines",
        );
    }

    /// `named`'s mutant, as the one kind cargo-mutants applies no `--re` to.
    fn field(line: u32, field: &str, summary: &str) -> String {
        named(line, "make", summary)
            .replace(
                "replace make with ()",
                &format!("delete field {field} from struct Conf expression in make"),
            )
            .replace("\"package\"", "\"genre\":\"StructField\",\"package\"")
    }

    /// A run given `--re` answers for what `--re` asked for. cargo-mutants
    /// tests a deleted field whatever `--re` says, so a run that tested no
    /// other mutant measured nothing that was asked for.
    #[test]
    fn a_run_that_tested_nothing_re_asked_for_is_refused() {
        let res = |res: &[&str]| res.iter().map(|re| (*re).to_string()).collect::<Vec<_>>();
        let of = |mutants: &[String]| {
            let n = mutants.len() as u64;
            outcomes(&record([n, n, 0, 0, 0], mutants))
        };
        let fields = [field(3, "a", "CaughtMutant"), field(4, "b", "Unviable")];
        let refused = nothing_asked_for(&of(&fields), &res(&["no_such.*"])).expect("a refusal");
        for words in [
            "NOTHING --re ASKED FOR",
            "\n    src/lib.rs:3:5: delete field a from struct Conf expression in make\n    \
             src/lib.rs:4:5: delete field b from struct Conf expression in make\n",
            "word for word",
        ] {
            assert!(refused.contains(words), "{words}: {refused}");
        }
        let unviable = [&fields[..], &[named(9, "asked", "Unviable")]].concat();
        assert!(
            nothing_asked_for(&of(&unviable), &res(&["asked"])).is_some(),
            "one that did not compile was not tested"
        );

        let with =
            |mutants: &[String], given: &[&str]| nothing_asked_for(&of(mutants), &res(given));
        assert_eq!(
            with(&fields, &[]),
            None,
            "no --re, so everything was asked for"
        );
        assert_eq!(with(&fields, &["no_such", "delete field a"]), None);
        let missed = [&fields[..], &[named(9, "asked", "MissedMutant")]].concat();
        assert_eq!(with(&missed, &["asked"]), None);
        assert_eq!(
            with(&[named(9, "asked", "Unviable")], &["asked"]),
            None,
            "a function with no viable mutant is the report's to name"
        );
    }

    /// Beside mutants that were asked for, the others count as they come out,
    /// and the report says which they are.
    #[test]
    fn the_report_names_the_mutants_that_re_did_not_ask_for() {
        let said = |given: &[&str], summary: &str| {
            let given: Vec<String> = given.iter().map(|re| (*re).to_string()).collect();
            let missed = u64::from(summary == "MissedMutant");
            let mutants = [
                named(9, "asked", "CaughtMutant"),
                field(3, "a", summary),
                field(4, "b", "CaughtMutant"),
            ];
            let o = outcomes(&record([3, 3 - missed, missed, 0, 0], &mutants));
            let run = Run {
                res: &given,
                ..run_ctx(None, &["app"])
            };
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = report(o, None, &run, &mut out, &mut err);
            (code, String::from_utf8(out).unwrap())
        };
        let (code, out) = said(&["asked"], "CaughtMutant");
        assert_eq!(code, 0, "{out}");
        assert!(
            out.contains(
                "  2 mutants may not be among those --re asks for: cargo-mutants 27.1.0 tests \
                 every mutant that deletes a field from a struct literal with a `..base`, whatever \
                 --re says:\n    \
                 src/lib.rs:3:5: delete field a from struct Conf expression in make\n    \
                 src/lib.rs:4:5: delete field b from struct Conf expression in make\n"
            ),
            "{out}"
        );
        assert_eq!(
            said(&["asked"], "MissedMutant").0,
            1,
            "a missed mutant is a finding, asked for or not"
        );
        let (_, out) = said(&["asked", "field a from"], "CaughtMutant");
        assert!(out.contains("  1 mutant may not be among"), "{out}");
        let (_, out) = said(&[], "CaughtMutant");
        assert!(!out.contains("--re"), "{out}");
    }

    /// Spec §4 E: pass 2's verdict replaces pass 1's for each mutant pass 2
    /// judged again, each mutant is tagged with the pass that decided it, and
    /// the totals, the findings and the tail are one run's. The rerun line
    /// repeats the flags given with this run's seed in place of the one given.
    #[test]
    fn two_passes_report_as_one_run_each_mutant_tagged_with_the_pass_that_decided_it() {
        let mut passes = passes_from_files(
            "merge",
            &[
                record(
                    [5, 1, 2, 1, 1],
                    &[
                        named(3, "every_run", "CaughtMutant"),
                        named(7, "in_band", "MissedMutant"),
                        named(11, "covered", "MissedMutant"),
                        named(15, "slow", "Timeout"),
                        named(19, "opaque", "Unviable"),
                    ],
                ),
                record(
                    [3, 2, 1, 0, 0],
                    &[
                        named(7, "in_band", "CaughtMutant"),
                        named(11, "covered", "MissedMutant"),
                        named(15, "slow", "CaughtMutant"),
                    ],
                ),
            ],
        );
        let second = passes.pop();
        let first = passes.pop().expect("two records");
        let args = [
            "--file",
            "src/lib.rs",
            "--re",
            "in|cov",
            "--master-seed",
            "0x5",
        ]
        .map(String::from);
        let run = Run {
            args: &args,
            master_seed: 0xabc,
            ..run_ctx(Some(32), &["charpente-core"])
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = report(first, second, &run, &mut out, &mut err);
        let (out, err) = (
            String::from_utf8(out).unwrap(),
            String::from_utf8(err).unwrap(),
        );
        assert_eq!((code, err.as_str()), (1, ""), "{out}");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(
            lines[..7],
            [
                "mutants: each mutant's verdict, and the pass that decided it:",
                "  caught   src/lib.rs:3:5: replace every_run with () (pass 1)",
                "  caught   src/lib.rs:7:5: replace in_band with () (pass 2)",
                "  MISSED   src/lib.rs:11:5: replace covered with () (pass 2)",
                "  caught   src/lib.rs:15:5: replace slow with () (pass 2)",
                "  unviable src/lib.rs:19:5: replace opaque with () (pass 1)",
                "mutants: 5 total — 3 caught, 1 missed, 1 unviable, 0 timed out",
            ],
            "{out}"
        );
        assert!(lines[7].starts_with("  1 MISSED: "), "{out}");
        assert!(
            !out.contains("TIMED OUT"),
            "pass 2 resolved the timeout: {out}"
        );
        assert_eq!(
            lines[lines.len() - 3..],
            [
                "  two passes on master seed 0xabc: pass 1 judged every mutant on the first 32 \
                 runs of each sim check, failed runs only unless that is the check's full count, \
                 and pass 2 judged the 3 it did not catch at the full count",
                "  judged at the full count in both passes, with no sim_tests! harness to take a \
                 quick pass: charpente-core",
                "rerun exactly this mutation run: charpente test --mutants --file src/lib.rs --re \
                 'in|cov' --master-seed 0xabc",
            ],
            "{out}"
        );
        // Pass 1 alone, when it left pass 2 nothing: every tag is pass 1's.
        let first = passes_from_files(
            "merge-one",
            &[record(
                [1, 1, 0, 0, 0],
                &[named(3, "every_run", "CaughtMutant")],
            )],
        )
        .pop()
        .expect("one record");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = report(first, None, &run_ctx(Some(32), &[]), &mut out, &mut err);
        let out = String::from_utf8(out).unwrap();
        assert_eq!((code, err.as_slice()), (0, &b""[..]), "{out}");
        assert!(
            out.contains("  caught   src/lib.rs:3:5: replace every_run with () (pass 1)\n")
                && !out.contains("judged at the full count in both passes"),
            "{out}"
        );
        // Review M4: a run whose pass 2 never ran does not say pass 2 judged.
        assert!(
            out.contains(
                "\n  two passes on master seed 0x1: pass 1 judged every mutant on the first 32 \
                 runs of each sim check, failed runs only unless that is the check's full count, \
                 and it caught every viable one, so pass 2 had none to judge\n"
            ),
            "{out}"
        );
    }

    /// Two passes add up to one run only when pass 2 judged exactly the
    /// mutants pass 1 left, by name; a tree edited between them moves a name,
    /// and the report refuses rather than mix two trees' verdicts. The text
    /// names the count each pass had and every cause (review M5).
    #[test]
    fn passes_that_do_not_add_up_are_refused() {
        let mut passes = passes_from_files(
            "shifted",
            &[
                record(
                    [2, 1, 1, 0, 0],
                    &[
                        named(3, "every_run", "CaughtMutant"),
                        named(7, "in_band", "MissedMutant"),
                    ],
                ),
                record([1, 1, 0, 0, 0], &[named(8, "in_band", "CaughtMutant")]),
            ],
        );
        let second = passes.pop();
        let first = passes.pop().expect("two records");
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = report(first, second, &run_ctx(Some(32), &[]), &mut out, &mut err);
        let err = String::from_utf8(err).unwrap();
        assert_eq!((code, out.as_slice()), (2, &b""[..]), "{err}");
        assert_eq!(
            err,
            "error: pass 2 did not judge exactly the mutants pass 1 left: pass 1 left 1 mutant \
             uncaught, and pass 2 judged 1 mutant, 0 of them among those, so the two passes' \
             verdicts are not one run's. The source changed between the passes (a mutant's name \
             carries its line and column), pass 2's record is not its own, or this \
             cargo-mutants' --iterate skipped another set than 27.1.0's, which skips the names \
             caught.txt and unviable.txt list. Rerun with the same --master-seed under \
             cargo-mutants 27.1.0, on a tree nothing edits meanwhile.\n"
        );
        assert_eq!(
            (count(1, "mutant"), count(2, "mutant"), count(0, "mutant")),
            ("1 mutant".into(), "2 mutants".into(), "0 mutants".into())
        );
    }

    /// A mutant pass 1 built and did not catch cannot be unviable in pass 2: its
    /// build failed there for a reason outside the mutation. Merged, pass 2's
    /// unviable replaced pass 1's MISSED and the run exited 0, where a single
    /// full pass exits 1 (found by the 0.4.0 mutation step through `+= -> -=` on
    /// the unviable count), so the report refuses it, after a pass-1 TIMEOUT too.
    #[test]
    fn pass_2_calling_a_mutant_pass_1_built_unviable_is_refused() {
        for (tag, pass_1, counts) in [
            ("unviable-missed", "MissedMutant", [2, 1, 1, 0, 0]),
            ("unviable-timeout", "Timeout", [2, 1, 0, 1, 0]),
        ] {
            let mut passes = passes_from_files(
                tag,
                &[
                    record(
                        counts,
                        &[
                            named(3, "every_run", "CaughtMutant"),
                            named(7, "in_band", pass_1),
                        ],
                    ),
                    record([1, 0, 0, 0, 1], &[named(7, "in_band", "Unviable")]),
                ],
            );
            let second = passes.pop();
            let first = passes.pop().expect("two records");
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = report(first, second, &run_ctx(Some(32), &[]), &mut out, &mut err);
            let (out, err) = (
                String::from_utf8(out).unwrap(),
                String::from_utf8(err).unwrap(),
            );
            assert_eq!((code, out.as_str()), (2, ""), "{pass_1}: {err}");
            assert_eq!(
                err,
                "error: pass 2 called src/lib.rs:7:5: replace in_band with () unviable, but pass \
                 1 built it and did not catch it, and a mutant pass 1 built cannot be unviable in \
                 pass 2: pass 2's build failed for a reason outside the mutation (its scratch \
                 copy, the disk, the toolchain), so its verdict is not one run's. Read as one, it \
                 would put an unviable, which does not fail the run, in place of pass 1's uncaught \
                 verdict, which does. Rerun with the same --master-seed under cargo-mutants \
                 27.1.0, on a tree nothing edits meanwhile.\n",
                "{pass_1}"
            );
        }
    }

    /// Review M3: a pass whose cargo-mutants died before writing its own record
    /// leaves the one an earlier pass or run wrote, still carrying the
    /// `start_time` the verb read before the pass. That pass measured nothing,
    /// so it is exit 2, not that record's verdicts read as this pass's.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn a_record_the_pass_did_not_write_is_refused() {
        let dir =
            std::env::temp_dir().join(format!("charpente-mutants-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("outcomes.json");
        let left = record([1, 0, 1, 0, 0], &[named(3, "f", "MissedMutant")]).replacen(
            '{',
            r#"{"start_time":"2026-11-01T05:04:18.099487Z","#,
            1,
        );
        std::fs::write(&path, logged(&dir, &left)).expect("record");
        assert_eq!(
            record_start(&path).as_deref(),
            Some("2026-11-01T05:04:18.099487Z")
        );
        let mut err = Vec::new();
        let read = read_pass(
            &path,
            Some(1),
            Some("2026-11-01T05:04:18.099487Z"),
            None,
            &mut err,
        );
        assert_eq!(read.err(), Some(2));
        assert_eq!(
            String::from_utf8(err).unwrap(),
            format!(
                "error: cargo-mutants exited 1 and left {} as it found it (start_time \
                 2026-11-01T05:04:18.099487Z, an earlier pass's or run's record) — NOTHING WAS \
                 MEASURED in this pass; its own error is printed above this line.\n",
                path.display()
            )
        );
        let mut err = Vec::new();
        assert!(
            read_pass(
                &path,
                Some(0),
                Some("2026-11-01T05:04:31.54708Z"),
                None,
                &mut err
            )
            .is_ok()
                && read_pass(&path, Some(0), None, None, &mut err).is_ok(),
            "{}",
            String::from_utf8_lossy(&err)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Spec §4 E: only a `sim_tests!` harness reads the quick pass's variable,
    /// so only a package declaring one takes a quick pass; the rest, and every
    /// package when `cargo metadata` cannot say, run in full.
    #[test]
    #[allow(clippy::disallowed_methods)]
    fn only_a_package_with_a_sim_tests_harness_takes_a_quick_pass() {
        let app = "[package]\nname = \"app\"\n\n[[test]]\nname = \"sim\"\nharness = false\n";
        assert!(has_sim_harness(app));
        for platform in [
            "[package]\nname = \"core\"\n",
            "[[test]]\nname = \"sim\"\n",
            "[[test]]\nname = \"sim\"\nharness = true\n",
            "[[test]]\nname = \"wal\"\nharness = false\n",
            "[[test\n",
        ] {
            assert!(!has_sim_harness(platform), "{platform}");
        }
        let dir =
            std::env::temp_dir().join(format!("charpente-mutants-split-{}", std::process::id()));
        let mut packages = Vec::new();
        for (name, manifest) in [("app", app), ("core", "[package]\nname = \"core\"\n")] {
            let path = dir.join(name).join("Cargo.toml");
            std::fs::create_dir_all(path.parent().unwrap()).expect("scratch");
            std::fs::write(&path, manifest).expect("manifest");
            packages.push(serde_json::json!({"name": name, "manifest_path": display(&path)}));
        }
        let meta = serde_json::json!({ "packages": packages });
        let test_packages = ["core", "app", "absent"].map(String::from);
        assert_eq!(sim_harness_packages(Some(&meta), &test_packages), ["app"]);
        assert!(sim_harness_packages(None, &test_packages).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_rerun_line_quotes_what_a_shell_would_expand() {
        let args = [
            "--re",
            "BumpCounter::run.*Ok",
            "--master-seed",
            "0X5",
            "--property",
            "it's",
            "--dir",
            "../app",
        ]
        .map(String::from);
        assert_eq!(
            rerun_line(&args, 0xbeef),
            "rerun exactly this mutation run: charpente test --mutants --re \
             'BumpCounter::run.*Ok' --property 'it'\\''s' --dir ../app --master-seed 0xbeef"
        );
        assert_eq!(
            rerun_line(&[], 0x1),
            "rerun exactly this mutation run: charpente test --mutants --master-seed 0x1"
        );
    }

    #[test]
    fn first_runs_defaults_to_32_and_the_master_seed_reads_as_hex() {
        let opts = parse(&[]).expect("no flags parse");
        assert_eq!((opts.first_runs, opts.master_seed), (32, None));
        let opts = parse(&["--first-runs", "8", "--master-seed", "0xBEEF"].map(String::from))
            .expect("parses");
        assert_eq!((opts.first_runs, opts.master_seed), (8, Some(0xbeef)));
        for bad in [
            ["--first-runs", "0"],
            ["--first-runs", "x"],
            ["--master-seed", "zz"],
        ] {
            assert_eq!(parse(&bad.map(String::from)).err(), Some(2), "{bad:?}");
        }
    }

    /// A seed drawn for a run given none differs from the last one drawn, once
    /// the clock has moved. The bound keeps a constant seed from looping
    /// forever; the clock ticks long before it.
    #[test]
    fn a_fresh_master_seed_is_fresh() {
        let first = fresh_master_seed();
        assert!(
            (0..1_000_000).any(|_| fresh_master_seed() != first),
            "a million draws of the master seed all gave {first:#x}"
        );
    }

    /// `spread` is one splitmix64 step, so it gives splitmix64's published
    /// outputs. From state 0, the first two are 0xe220a8397b1dcdaf and
    /// 0x6e789e6aa1b965f4 (Vigna's reference splitmix64.c, prng.di.unimi.it).
    /// The second is the step from state 0 plus one golden gamma.
    #[test]
    fn spread_is_one_splitmix64_step() {
        assert_eq!(spread(0), 0xe220_a839_7b1d_cdaf);
        assert_eq!(spread(0x9e37_79b9_7f4a_7c15), 0x6e78_9e6a_a1b9_65f4);
    }

    /// An app workspace `<tmp>/<tag>` with members `api` and `worker`, as
    /// `cargo metadata` reports it. Returns `(<tmp>/<tag>, meta)`.
    #[allow(clippy::disallowed_methods)] // names a scratch directory
    fn two_crate_app(tag: &str) -> (std::path::PathBuf, serde_json::Value) {
        let t = std::env::temp_dir().join(format!(
            "charpente-mutants-outside-{}-{tag}",
            std::process::id()
        ));
        let meta = serde_json::json!({
            "workspace_root": display(&t),
            "packages": [
                {"name": "api", "manifest_path": display(&t.join("api/Cargo.toml"))},
                {"name": "worker", "manifest_path": display(&t.join("worker/Cargo.toml"))},
            ],
        });
        (t, meta)
    }

    /// The refusal `run` prints for `args` (the words after `--mutants`) over
    /// `meta`.
    fn refusal_for(meta: &serde_json::Value, args: &[String]) -> Option<String> {
        let opts = parse(args).expect("parses");
        outside_workspace_refusal(meta, &opts, args)
    }

    /// The refusal's suggested command: the line after `Run:`.
    fn run_line(refusal: &str) -> &str {
        refusal.lines().nth(1).expect("a line after Run:")
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // a scratch directory is edge tooling (DESIGN.md §1)
    fn outside_refusal_names_the_package_at_dir_in_a_multi_crate_app() {
        let (t, meta) = two_crate_app("at-dir");
        let dir = t.join("worker");
        std::fs::create_dir_all(&dir).expect("scratch dir");
        let refusal = refusal_for(&meta, &["--dir".into(), display(&dir)]).expect("refused");
        let _ = std::fs::remove_dir_all(&t);
        assert!(refusal.contains("--test-package worker"), "{refusal}");
        assert!(!refusal.contains("--test-package api"), "{refusal}");
    }

    #[test]
    fn outside_refusal_is_none_inside_charpentes_workspace() {
        let (t, mut meta) = two_crate_app("inside");
        let core = t.join("crates/charpente-core/Cargo.toml");
        meta["packages"]
            .as_array_mut()
            .expect("packages")
            .push(serde_json::json!({"name": "charpente-core", "manifest_path": display(&core)}));
        assert_eq!(refusal_for(&meta, &["--dir".into(), display(&t)]), None);
    }

    #[test]
    fn outside_refusal_says_your_package_when_none_is_at_dir() {
        let (t, meta) = two_crate_app("none-at-dir");
        let refusal = refusal_for(&meta, &["--dir".into(), display(&t)]).expect("refused");
        assert!(
            refusal.contains("--test-package <your package>"),
            "{refusal}"
        );
    }

    /// The suggested command is the run the agent asked for plus what it
    /// lacked: a paste that dropped `--dir` would run somewhere else, and one
    /// that dropped `--re` or `--property` would widen the scope unasked.
    #[test]
    fn outside_refusals_command_keeps_every_flag_given() {
        let (t, meta) = two_crate_app("flags");
        let dir = display(&t.join("worker"));
        let args = [
            "--dir",
            &dir,
            "--re",
            "add_note.*Ok",
            "--property",
            "acked",
            "--timeout",
            "60",
            "--jobs",
            "1",
            "--first-runs",
            "8",
            "--master-seed",
            "0xbeef",
        ]
        .map(String::from);
        let refusal = refusal_for(&meta, &args).expect("refused");
        assert_eq!(
            run_line(&refusal),
            format!(
                "  charpente test --mutants --dir {} --re 'add_note.*Ok' --property acked \
                 --timeout 60 --jobs 1 --first-runs 8 --master-seed 0xbeef --test-package worker \
                 --file <the file to mutate, such as src/jobs.rs>",
                shell_word(&dir)
            ),
            "{refusal}"
        );
        let refusal =
            refusal_for(&meta, &["--dir", ".", "--re", "x"].map(String::from)).expect("refused");
        assert_eq!(
            run_line(&refusal),
            "  charpente test --mutants --re x --test-package <your package> --file <the file to \
             mutate, such as src/jobs.rs>",
            "--dir . is the default and adds nothing: {refusal}"
        );
    }

    #[test]
    fn outside_refusal_renders_given_files_and_asks_only_for_the_package() {
        let (t, meta) = two_crate_app("files");
        let dir = display(&t.join("worker"));
        let args = [
            "--dir",
            &dir,
            "--file",
            "src/lib.rs",
            "--file",
            "src/jobs.rs",
        ]
        .map(String::from);
        let refusal = refusal_for(&meta, &args).expect("refused");
        assert!(
            refusal.starts_with("error: --mutants needs --test-package outside"),
            "{refusal}"
        );
        assert!(!refusal.contains("without --file"), "{refusal}");
        assert_eq!(
            run_line(&refusal),
            format!(
                "  charpente test --mutants --dir {} --test-package worker --file src/lib.rs \
                 --file src/jobs.rs",
                shell_word(&dir)
            ),
            "{refusal}"
        );
    }

    #[test]
    fn outside_refusal_quotes_a_file_with_a_space() {
        let (t, meta) = two_crate_app("quoted");
        let dir = display(&t.join("worker"));
        let args = ["--dir", &dir, "--file", "src/my jobs.rs"].map(String::from);
        let refusal = refusal_for(&meta, &args).expect("refused");
        assert!(
            run_line(&refusal).ends_with(" --test-package worker --file 'src/my jobs.rs'"),
            "{refusal}"
        );
    }
}
