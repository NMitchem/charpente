//! `charpente verdict`: one run that judges an app whole and writes one record
//! of what it judged, how, and every place nothing judged, green only when
//! every hole is argued (docs/superpowers/specs/2026-11-28-verdict-design.md).

mod app;
mod check;
mod fence;
mod holes;
mod identity;
mod record;

use crate::mutants;
use app::App;
use identity::Binary;
use record::{ArgumentEntry, MutantOutcome, Mutation, Outcome, Record, SimSection, Wall};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const USAGE: &str = "usage: charpente verdict [--dir PATH] [--out FILE] [--jobs N] [--timeout SECS]
       charpente verdict --check FILE [--dir PATH] [--jobs N] [--timeout SECS]
       charpente verdict --fence-only [--dir PATH]   (for charpente's own tests)
       Judges the app at --dir (default .) whole, from a commit: its sim batch at the full count, \
clippy with charpente's fence forced, a mutation run over every source file, and its release \
binaries. Writes one record (default: <cargo's target directory>/charpente/verdict.json) and exits \
0 green, 1 red, 2 when it could not run. The master seed is drawn fresh and recorded; only --check \
replays a record's. --check re-runs the record on its seed and exits 0 when this checkout gives the \
same record, 1 when it differs, 2 when it could not run or a mutant timed out here; it writes no record.
       --jobs N        cargo-mutants' parallelism (each job builds in its own copy's target/;
                       refused above 1 when a cargo config sets build.target-dir)
       --timeout SECS  each mutant's test timeout (default: 5x the baseline's wall time)";

const MASTER_SEED_REFUSAL: &str = "charpente verdict: --master-seed is refused: a fresh verdict draws its own seed and records it, so a check that fails a few runs in a batch cannot be made green by trying seeds, each try costing a whole verdict instead. Only `charpente verdict --check FILE` replays a seed, the one its record names. Fix: drop --master-seed.";

/// What a run needs besides the app and its seed, so `--check` runs the same
/// `judge` as a fresh verdict.
pub struct RunOpts {
    /// Absolute; excluded from the source hash when it lies in a package.
    pub out: PathBuf,
    pub jobs: Option<String>,
    pub timeout: Option<String>,
}

#[derive(Debug, Default)]
struct Flags {
    dir: PathBuf,
    out: Option<PathBuf>,
    jobs: Option<String>,
    timeout: Option<String>,
    check: Option<PathBuf>,
    fence_only: bool,
}

fn parse(args: &[String]) -> Result<Flags, String> {
    let mut f = Flags {
        dir: PathBuf::from("."),
        ..Flags::default()
    };
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--fence-only" => {
                f.fence_only = true;
                continue;
            }
            "--master-seed" => return Err(MASTER_SEED_REFUSAL.to_string()),
            "--dir" | "--out" | "--jobs" | "--timeout" | "--check" => {}
            other => {
                return Err(format!(
                    "charpente verdict: unknown flag \"{other}\". Fix: use one of the flags below.\n\n{USAGE}"
                ));
            }
        }
        let Some(value) = it.next() else {
            return Err(format!(
                "charpente verdict: {flag} needs a value. Fix: give it one.\n\n{USAGE}"
            ));
        };
        match flag.as_str() {
            "--dir" => f.dir = PathBuf::from(value),
            "--out" => f.out = Some(PathBuf::from(value)),
            "--check" => f.check = Some(PathBuf::from(value)),
            "--jobs" if value.parse::<u64>().is_ok_and(|n| n > 0) => f.jobs = Some(value.clone()),
            "--timeout" if value.parse::<f64>().is_ok_and(|s| s > 0.0) => {
                f.timeout = Some(value.clone())
            }
            _ => {
                return Err(format!(
                    "charpente verdict: {flag} {value} is not a positive number. Fix: pass one, such as {flag} 4.\n\n{USAGE}"
                ));
            }
        }
    }
    let others = f.out.is_some() || f.jobs.is_some() || f.timeout.is_some() || f.check.is_some();
    if f.check.is_some() && f.out.is_some() {
        return Err(format!(
            "charpente verdict: --out is refused alongside --check: a re-check writes no record of its own, only the exit code and what differs. Fix: drop --out.\n\n{USAGE}"
        ));
    }
    if f.fence_only && others {
        return Err(format!(
            "charpente verdict: --fence-only takes --dir alone. Fix: drop the other flags.\n\n{USAGE}"
        ));
    }
    Ok(f)
}

pub fn run(args: &[String]) -> i32 {
    let flags = match parse(args) {
        Ok(flags) => flags,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    if flags.fence_only {
        return fence_only(&flags.dir);
    }
    if let Some(file) = &flags.check {
        return recheck(file, &flags);
    }
    fresh(&flags)
}

/// Passed to every process the verdict starts (`*` any run): where the tools are and what a fetch needs, never what changes a build.
const PASSED_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "TERM",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "http_proxy",
    "https_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "no_proxy",
    "NO_PROXY",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "SSH_AUTH_SOCK",
    "GIT_SSH_COMMAND",
    "GIT_SSH",
    "GIT_ASKPASS",
    "CARGO_REGISTRY_TOKEN",
    "CARGO_REGISTRIES_*_TOKEN",
    "CARGO_NET_*",
    "CARGO_HTTP_*",
    "CARGO_TERM_*",
];

fn passes(name: &str) -> bool {
    PASSED_ENV.iter().any(|p| match p.split_once('*') {
        Some((head, tail)) => {
            name.len() >= head.len() + tail.len() && name.starts_with(head) && name.ends_with(tail)
        }
        None => name == *p,
    })
}

/// `program` under the verdict's fixed environment: what `PASSED_ENV` names,
/// as the verdict inherited it, and nothing else. Every process the verdict
/// starts is made here; each caller sets what the verdict sets itself.
pub(crate) fn spawn(program: &str) -> Command {
    #[allow(clippy::disallowed_methods)] // edge tooling: the verdict's one spawn site
    let mut c = Command::new(program);
    c.env_clear()
        .envs(std::env::vars_os().filter(|(k, _)| k.to_str().is_some_and(passes)));
    c
}

/// Every variable of the verdict's own environment that `spawn` drops, sorted.
fn dropped() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .filter(|k| !passes(k))
        .collect();
    names.sort();
    names
}

/// The report's line naming the dropped variables a reader would expect to
/// reach the build, or none.
fn dropped_line(dropped: &[String]) -> Option<String> {
    let named: Vec<&str> = dropped
        .iter()
        .map(String::as_str)
        .filter(|n| {
            ["CARGO_", "RUST", "CLIPPY_", "CHARPENTE_"]
                .iter()
                .any(|p| n.starts_with(p))
        })
        .collect();
    (!named.is_empty()).then(|| {
        format!(
            "environment: the verdict builds with a fixed environment (GUIDE §8), so these never reached it: {}",
            named.join(", ")
        )
    })
}

/// What a refusal for a build that failed, or a report whose build or tests
/// failed, ends with: every variable the fixed environment dropped (`names`),
/// by name, and where a build that needs one sets it. cargo never reads its
/// own settings from `[env]`, so those go in their config keys.
fn build_note(names: &[String]) -> String {
    if names.is_empty() {
        return String::new();
    }
    format!(
        "\nThe verdict builds with a fixed environment (GUIDE §8), which dropped {}. Fix: if the build needs one of these, set it in the app's .cargo/config.toml, where the verdict lists it as a hole to argue: a variable the code, a build script or a test reads in [env], and one cargo reads itself in its config key (RUSTFLAGS or CARGO_ENCODED_RUSTFLAGS in build.rustflags, RUSTDOCFLAGS in build.rustdocflags, RUSTC in build.rustc, RUSTC_WRAPPER in build.rustc-wrapper, CARGO_<TABLE>_<KEY> in the key cargo's config reference gives it: target.<triple> with the triple as rustc spells it, and dashes in a key).",
        names.join(", ")
    )
}

/// `path` relative to `root`, climbing with `..` when it lies outside, so a
/// name holds in any checkout with the same layout; a relative `path` is
/// already relative to `root`.
fn relative(root: &Path, path: &Path) -> String {
    let path = &root.join(path);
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

/// `--check FILE`: read the record, refuse what cannot be re-run, run
/// `judge` on the record's seed, and compare. 0 the same, 1 it differs, 2 it
/// could not run or this machine timed out a mutant the record judged. The
/// record's own path is excluded from the source hash, as the original run
/// excluded its `--out`, so a record committed inside the package does not move
/// the hash it is checked against.
fn recheck(file: &Path, flags: &Flags) -> i32 {
    let fail = |e: String| {
        eprintln!("{e}");
        2
    };
    #[allow(clippy::disallowed_methods)] // edge tooling reads the record it re-checks
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) => {
            return fail(format!(
                "charpente verdict: --check: cannot read {}: {e}. Fix: pass the record a verdict wrote (its --out, or <target>/charpente/verdict.json).",
                file.display()
            ));
        }
    };
    let unreadable = |why: String| {
        format!(
            "charpente verdict: --check: {} is not a verdict record ({why}). Fix: pass the JSON file `charpente verdict` wrote.",
            file.display()
        )
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return fail(unreadable(format!("it does not parse: {e}"))),
    };
    let Some(format) = value["format"].as_u64() else {
        return fail(unreadable("it has no \"format\" number".into()));
    };
    if format != u64::from(record::FORMAT) {
        return fail(format!(
            "charpente verdict: --check: {} is format {format}; this charpente reads format {}. Fix: re-check it with the charpente that wrote it, or run a fresh verdict.",
            file.display(),
            record::FORMAT
        ));
    }
    let recorded: Record = match serde_json::from_value(value.clone()) {
        Ok(r) => r,
        Err(e) => return fail(unreadable(format!("its fields do not read: {e}"))),
    };
    let seed = recorded
        .identity
        .master_seed
        .strip_prefix("0x")
        .and_then(|h| u64::from_str_radix(h, 16).ok());
    let Some(seed) = seed else {
        return fail(unreadable(format!(
            "its master seed {} is not 0x followed by hex",
            recorded.identity.master_seed
        )));
    };
    let record_path = match std::path::absolute(file) {
        Ok(p) => p,
        Err(e) => {
            return fail(format!(
                "charpente verdict: --check: cannot resolve {} to an absolute path: {e}. Fix: pass an absolute path.",
                file.display()
            ));
        }
    };
    let app = match app::resolve(&flags.dir) {
        Ok(app) => app,
        Err(e) => return fail(e),
    };
    if let Err(how) = mutants::mutants_installed(&app.root, spawn) {
        return fail(format!(
            "charpente verdict: cargo-mutants is not installed (`cargo mutants --version` {how}), \
             and the verdict's mutation run needs it. Fix: cargo install cargo-mutants --version \
             27.1.0 --locked"
        ));
    }
    // Before the fence's clippy and the baseline, which take minutes.
    let now = match identity::identify(&app, &record_path, seed) {
        Ok(now) => now,
        Err(e) => return fail(e),
    };
    if let Err(e) = check::compare_identity(&recorded.identity, &now) {
        return fail(e);
    }
    println!(
        "verdict: re-checking {} on its master seed {}",
        file.display(),
        recorded.identity.master_seed
    );
    if let Some(line) = dropped_line(&dropped()) {
        println!("{line}");
    }
    let opts = RunOpts {
        out: record_path,
        jobs: flags.jobs.clone(),
        timeout: flags.timeout.clone(),
    };
    let again = match judge(&app, seed, &opts) {
        Ok(record) => record,
        Err(code) => return code,
    };
    for note in check::binary_notes(&recorded.identity, &again.identity) {
        println!("{note}");
    }
    match check::compare(&value, &recorded, &again) {
        check::Comparison::Same => {
            println!(
                "verdict --check: the same: this checkout judged on seed {} gives the record's sim, clippy, holes, mutation outcomes and result",
                recorded.identity.master_seed
            );
            0
        }
        check::Comparison::Differs(what) => {
            eprintln!("verdict --check: DIFFERS from the record:");
            for w in what {
                eprintln!("  {w}");
            }
            1
        }
        check::Comparison::TooSlow(what) => {
            for w in what {
                eprintln!("  {w}");
            }
            eprintln!("verdict --check: could not decide: see above");
            2
        }
    }
}

/// A fresh verdict: the old record goes first, so a run that stops leaves
/// none to be read as its own, then the app resolves, the seed is drawn, and
/// `judge` runs.
fn fresh(flags: &Flags) -> i32 {
    let fail = |e: String| {
        eprintln!("{e}");
        2
    };
    let given = match flags.out.as_deref().map(std::path::absolute).transpose() {
        Ok(given) => given,
        Err(e) => {
            return fail(format!(
                "charpente verdict: cannot resolve --out to an absolute path: {e}. Fix: pass an absolute --out."
            ));
        }
    };
    if let Some(out) = &given
        && let Err(e) = record::remove(out)
    {
        return fail(e);
    }
    let app = match app::resolve(&flags.dir) {
        Ok(app) => app,
        Err(e) => return fail(e),
    };
    let out = match given {
        Some(out) => out,
        None => {
            let out = app.target_dir.join("charpente/verdict.json");
            if let Err(e) = record::remove(&out) {
                return fail(e);
            }
            out
        }
    };
    // Before the fence's clippy and the baseline, which take minutes, as
    // `charpente test --mutants` does. Here and not in `judge`, which unit tests
    // call on machines without the tool, so a re-check must probe before its
    // `judge` the same way.
    if let Err(how) = mutants::mutants_installed(&app.root, spawn) {
        return fail(format!(
            "charpente verdict: cargo-mutants is not installed (`cargo mutants --version` {how}), \
             and the verdict's mutation run needs it. Fix: cargo install cargo-mutants --version \
             27.1.0 --locked"
        ));
    }
    let seed = mutants::fresh_master_seed();
    println!(
        "verdict: master seed {seed:#x}, drawn fresh and recorded; only `charpente verdict --check` replays a record's seed"
    );
    let opts = RunOpts {
        out: out.clone(),
        jobs: flags.jobs.clone(),
        timeout: flags.timeout.clone(),
    };
    let record = match judge(&app, seed, &opts) {
        Ok(record) => record,
        Err(code) => return code,
    };
    let text = serde_json::to_string_pretty(&record).expect("a record always serializes") + "\n";
    if let Err(e) = record::write_atomically(&out, &text) {
        return fail(e);
    }
    print!("{}", human(&record, &out, &app.dir, &dropped()));
    if record.result.green { 0 } else { 1 }
}

/// Where the verdict's scratch files go: under cargo's target directory, never
/// a member's own `target/` (which `git add -A` would commit into the source
/// hash), one directory per app so two apps sharing a target directory never
/// clear each other's reports. Its `build/` holds the verdict's own target
/// directory (`fence::build_dir`).
fn scratch_dir(app: &App) -> PathBuf {
    let name = app
        .packages
        .iter()
        .find(|p| p.dir == app.dir)
        .map(|p| p.name.as_str())
        .expect("resolve judges the package at --dir");
    app.target_dir.join("charpente").join(name)
}

/// The run behind a record, from the identity to the decision: what `--check`
/// re-runs. `Err` is the exit code of a stage that could not run, its error
/// already printed; nothing is written then.
pub fn judge(app: &App, master_seed: u64, opts: &RunOpts) -> Result<Record, i32> {
    let fail = |e: String| {
        eprintln!("{e}");
        2
    };
    let names: Vec<String> = app.packages.iter().map(|p| p.name.clone()).collect();
    println!(
        "verdict: judging {} in {}",
        names.join(", "),
        app.root.display()
    );
    let mut identity = identity::identify(app, &opts.out, master_seed).map_err(fail)?;
    // Read now, so a verdict.toml that does not parse costs no run.
    let arguments = holes::read_arguments(&app.dir).map_err(fail)?;
    let configs = fence::configs(app).map_err(fail)?;
    shared_target(opts.jobs.as_deref(), &configs).map_err(fail)?;
    let scratch = scratch_dir(app);
    let build = fence::build_dir(app, &scratch);
    println!(
        "verdict: the fence: clippy over {} with charpente's deny-list and lint levels forced, dev and release",
        names.join(", ")
    );
    let (mut holes, clippy, sources) = fence::check(app, &scratch).map_err(fail)?;
    holes.extend(gated_bins(app));
    holes.extend(platform_holes(app));

    let report_dir = scratch.join("sim-reports");
    clear(&report_dir).map_err(fail)?;
    let root = app.root.to_string_lossy().into_owned();
    let baseline =
        mutants::full_count_baseline(&root, &build, &names, master_seed, &report_dir, spawn)
            .map_err(|e| fail(e + &build_note(&dropped())))?;
    let sim = reports(app, &report_dir, master_seed).map_err(fail)?;
    for s in &sim {
        holes.extend(holes::fault_reads(&s.package, &s.report));
    }

    let (mutation, timeout_quick, timeout_full) = if baseline.green {
        let files = mutant_files(app, &sources.packaged).map_err(fail)?;
        holes.extend(not_mutated(app, &sources, &files));
        let mopts = mutants::Opts {
            dir: root,
            files: files.clone(),
            files_defaulted: false,
            res: Vec::new(),
            test_packages: names.clone(),
            test_packages_defaulted: false,
            property: None,
            timeout: opts.timeout.clone(),
            jobs: opts.jobs.clone(),
            first_runs: mutants::DEFAULT_FIRST_RUNS,
            master_seed: Some(master_seed),
            no_config: true,
            baseline_secs: Some(baseline.secs),
            packages: names.clone(),
            bin_only: files
                .iter()
                .filter(|f| sources.bin_only.contains(&canonical(app.root.join(f))))
                .cloned()
                .collect(),
            out_dir: Some(scratch.join("mutants")),
            target_dir: Some(build.clone()),
            spawn,
        };
        let done = mutants::execute(&mopts, &[]).inspect_err(|_| {
            let note = build_note(&dropped());
            if !note.is_empty() {
                eprintln!("{}", note.trim_start());
            }
        })?;
        let two = done.first_runs.is_some();
        // Pass 2's `--iterate` moves pass 1's run directory aside.
        let listing = scratch.join(if done.second.is_some() {
            "mutants/mutants.out.old/mutants.json"
        } else {
            "mutants/mutants.out/mutants.json"
        });
        let o = mutants::merge(done.first, done.second, two).map_err(fail)?;
        holes.extend(holes::mutation_holes(&mutants::findings(&o), &o));
        for file in &files {
            #[allow(clippy::disallowed_methods)] // edge tooling reads the source it judged
            let text = std::fs::read_to_string(app.root.join(file)).map_err(|e| {
                fail(format!(
                    "charpente verdict: cannot read {file}, which the mutation run just judged: {e}. Fix: rerun; nothing else should edit the app meanwhile."
                ))
            })?;
            let (sites, calls) = holes::walk(&text).map_err(|e| {
                fail(format!(
                    "charpente verdict: {file}: {e}, though it compiled. Fix: report it; the verdict cannot name its functions."
                ))
            })?;
            holes.extend(holes::unmutated(file, &sites, &o));
            holes.extend(holes::macro_holes(file, &calls));
        }
        let mut list = Vec::new();
        for x in &o.outcomes {
            let mutants::Scenario::Mutant(m) = &x.scenario else {
                continue;
            };
            let outcome = match x.summary.as_str() {
                "CaughtMutant" => "caught",
                "MissedMutant" => "missed",
                "Timeout" => "timeout",
                "Unviable" => "unviable",
                other => {
                    return Err(fail(format!(
                        "charpente verdict: cargo-mutants judged {} `{other}`, an outcome 27.1.0 does not write. Fix: install the pinned version with `cargo install cargo-mutants --version 27.1.0 --locked`.",
                        m.name
                    )));
                }
            };
            list.push(MutantOutcome {
                name: m.name.clone(),
                outcome: outcome.to_string(),
            });
        }
        list.sort_by(|a, b| a.name.cmp(&b.name));
        #[allow(clippy::disallowed_methods)] // edge tooling reads cargo-mutants' run record
        let listed = std::fs::read_to_string(&listing).map_err(|e| {
            fail(format!(
                "charpente verdict: cannot read {}, cargo-mutants' list of the run's mutants: {e}, so the record could not show every one was judged. Fix: rerun; nothing else should write the target directory meanwhile.",
                listing.display()
            ))
        })?;
        unjudged(&listed, &list, &listing).map_err(fail)?;
        let mutation = Mutation {
            ran: true,
            total: o.total_mutants,
            caught: o.caught,
            missed: o.missed,
            unviable: o.unviable,
            timed_out: o.timeout,
            two_passes: two,
            mutants: list,
        };
        (mutation, done.timeout_quick, done.timeout_full)
    } else {
        let mutation = Mutation {
            ran: false,
            total: 0,
            caught: 0,
            missed: 0,
            unviable: 0,
            timed_out: 0,
            two_passes: false,
            mutants: Vec::new(),
        };
        (mutation, None, None)
    };

    identity.binaries = binaries(app, &build).map_err(fail)?;
    // R58: every stage read the tree at its own time, so the record may name
    // only bytes that held still from the first stage to the last.
    let after = identity::identify(app, &opts.out, master_seed).map_err(fail)?;
    moved(&identity, &after).map_err(fail)?;
    // Every check a batch ran, which a `[[fault_read]]` entry must name.
    let sim_checks: Option<BTreeSet<String>> = (!sim.is_empty()).then(|| {
        sim.iter()
            .flat_map(|s| s.report["checks"].as_array().into_iter().flatten())
            .filter_map(|c| c["check"].as_str().map(str::to_string))
            .collect()
    });
    let stale = holes::argue(
        &mut holes,
        &arguments,
        clippy.passed,
        mutation.ran,
        sim_checks.as_ref(),
    );
    record::sort_holes(&mut holes);
    let mut record = Record {
        format: record::FORMAT,
        identity,
        machine: configs.machine,
        sim,
        clippy,
        mutation,
        holes,
        arguments: entries(&arguments),
        wall: Wall {
            baseline_secs: baseline.secs,
            timeout_quick,
            timeout_full,
        },
        result: Outcome {
            green: false,
            reasons: Vec::new(),
        },
    };
    record.result = record::decide(&record, &stale);
    Ok(record)
}

/// R58: the refusal when a hashed input differs between the identity a run
/// took first and the one it took last.
fn moved(first: &identity::Identity, last: &identity::Identity) -> Result<(), String> {
    let fields = [
        ("source", &first.source, &last.source),
        ("checks", &first.checks, &last.checks),
        ("lock", &first.lock, &last.lock),
    ];
    let named = fields
        .iter()
        .find(|(_, a, b)| a != b)
        .map(|(f, a, b)| (*f, a.to_string(), b.to_string()))
        .or_else(|| {
            let shown = |v: &Option<String>| v.clone().unwrap_or_else(|| "absent".into());
            [
                ("arguments", &first.arguments, &last.arguments),
                ("platform", &first.platform, &last.platform),
            ]
            .into_iter()
            .find(|(_, a, b)| a != b)
            .map(|(f, a, b)| (f, shown(a), shown(b)))
        });
    match named {
        None => Ok(()),
        Some((field, a, b)) => Err(format!(
            "charpente verdict: the app's {field} hash moved during the run, from {a} to {b}, so its stages judged different bytes and no record could say which. Fix: let nothing edit the app (its source, tests, Cargo.lock or verdict.toml) while a verdict runs, and rerun."
        )),
    }
}

/// R68: `--jobs` above 1 when a cargo config sets `build.target-dir`, argued
/// or not, is refused: every cargo-mutants job would build in that one
/// directory.
fn shared_target(jobs: Option<&str>, configs: &fence::Configs) -> Result<(), String> {
    let n = jobs.and_then(|j| j.parse::<u64>().ok()).unwrap_or(1);
    let key = "build.target-dir";
    let file = configs
        .holes
        .iter()
        .filter(|h| h.name == key)
        .map(|h| h.file.as_str())
        .chain(
            configs
                .machine
                .iter()
                .filter(|m| m.keys.iter().any(|k| k == key))
                .map(|m| m.file.as_str()),
        )
        .next();
    match file {
        Some(file) if n > 1 => Err(format!(
            "charpente verdict: --jobs {n} is refused, because {file} sets {key}: every cargo-mutants job would build in that one directory, where cargo names an artifact the same whichever mutant it was built from, so one mutant's tests could run against another's build and a missed mutant read as caught. Fix: run with --jobs 1 (the default), or remove {key} from {file}."
        )),
        _ => Ok(()),
    }
}

/// R66: each of charpente's own crates the app builds from a path, as a hole
/// named by its directory: the verdict hashes its files as `platform`, and no
/// stage judges its code.
fn platform_holes(app: &App) -> Vec<holes::Hole> {
    app.platform
        .iter()
        .map(|p| holes::Hole {
            kind: holes::HoleKind::Unmutated,
            file: relative(&app.root, &p.dir),
            line: 0,
            name: format!(
                "{}, built from a path, so no oracle of this verdict judges it",
                p.name
            ),
            argued: None,
        })
        .collect()
}

/// I5: each `[[bin]]` that needs a feature off by default as a hole: the
/// release build and the tests are default-features builds, so none of them
/// contains it.
fn gated_bins(app: &App) -> Vec<holes::Hole> {
    app.packages
        .iter()
        .flat_map(|p| {
            p.gated_bins.iter().map(|b| holes::Hole {
                kind: holes::HoleKind::Unmutated,
                file: b
                    .src
                    .strip_prefix(&app.root)
                    .unwrap_or(&b.src)
                    .display()
                    .to_string(),
                line: 0,
                name: format!(
                    "[[bin]] {} requires the features {}, so no build the verdict judges contains it",
                    b.name,
                    b.features.join(", ")
                ),
                argued: None,
            })
        })
        .collect()
}

/// The command that reruns a batch whole and shrinks each check's first
/// failure: the batch's master seed, at the default count, which is the only
/// one a verdict keeps (`weaker_batch`). Never `--filter`: it selects checks
/// before the seeds are drawn, so every check but the first would run other
/// universes.
fn shrink_command(dir_word: &str, report: &serde_json::Value) -> String {
    let seed = match &report["master_seed"] {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    format!("charpente test --sim --dir {dir_word} --master-seed {seed}")
}

/// `charpente test --sim`'s count when `--runs` is not given (charpente-sim's
/// harness, `DEFAULT_RUNS`): the full count the verdict's baseline runs, since
/// it passes the harness no `--runs`.
const SIM_DEFAULT_RUNS: u64 = 256;

/// R54: the refusal for a report of a batch weaker than the one the record
/// names: run on a seed the verdict did not draw, at a count short of the full
/// one, or as a quick pass, which judges failed runs only. A cargo config's
/// `[env]` reaches the harness, past the seed the verdict sets with `force =
/// true`, so this reads what the batch says it ran.
fn weaker_batch(package: &str, report: &serde_json::Value, master_seed: u64) -> Option<String> {
    let seed = format!("{master_seed:#x}");
    if report["master_seed"].as_str() != Some(seed.as_str()) {
        let ran = match (report["master_seed"].as_str(), report["seed"].as_str()) {
            (Some(other), _) => format!("master seed {other}"),
            (None, Some(one)) => format!("the one seed {one}, a replay"),
            (None, None) => "no master seed it names".to_string(),
        };
        return Some(format!(
            "charpente verdict: {package}'s sim batch ran on {ran}, not on the master seed {seed} this verdict drew and records, so a seed someone chose would be judged as the drawn one. CHARPENTE_SIM_MASTER_SEED picks it, and a cargo config's [env] with force = true can set it past the seed the verdict sets. Fix: remove CHARPENTE_SIM_MASTER_SEED from every cargo config the build reads ([env]), and rerun."
        ));
    }
    if let Some(quick) = report.get("quick_pass") {
        return Some(format!(
            "charpente verdict: {package}'s sim batch was a quick pass ({quick}), which judges failed runs only, not the full-count batch a verdict judges. CHARPENTE_SIM_FIRST_RUNS makes one, and a cargo config's [env] can set it. Fix: remove CHARPENTE_SIM_FIRST_RUNS from every cargo config the build reads ([env]), and rerun."
        ));
    }
    if report["runs"].as_u64() != Some(SIM_DEFAULT_RUNS) {
        return Some(format!(
            "charpente verdict: {package}'s sim batch ran {} runs, not the full count of {SIM_DEFAULT_RUNS} a verdict judges. Fix: let the harness run its default count: no --runs reaches it from a [target] runner, and tests/sim.rs is a plain `charpente_sim::sim_tests!` harness.",
            report["runs"]
        ));
    }
    None
}

/// R41: every mutant cargo-mutants listed for the run (`listing`, its
/// `mutants.json`) must have an outcome. A worker that died (a full disk) leaves
/// the outcomes short while every counter still adds up, so only the listing
/// can show it.
fn unjudged(listing: &str, judged: &[MutantOutcome], at: &Path) -> Result<(), String> {
    let listed: Vec<String> = serde_json::from_str::<serde_json::Value>(listing)
        .ok()
        .and_then(|v| {
            v.as_array()?
                .iter()
                .map(|m| m["name"].as_str().map(str::to_string))
                .collect()
        })
        .ok_or_else(|| {
            format!(
                "charpente verdict: cannot read {} as cargo-mutants 27.1.0's list of the run's mutants, so the record could not show every listed mutant was judged. Fix: install the pinned version with `cargo install cargo-mutants --version 27.1.0 --locked`, and rerun.",
                at.display()
            )
        })?;
    let have: BTreeSet<&str> = judged.iter().map(|m| m.name.as_str()).collect();
    match listed.iter().find(|n| !have.contains(n.as_str())) {
        None => Ok(()),
        Some(first) => Err(format!(
            "charpente verdict: cargo-mutants listed {} mutants for this run ({}) and judged {}, so the rest have no outcome (first unjudged: {first}). A worker that died, on a full disk say, leaves that behind, and the record could not say what they would have shown. Fix: free space under the target directory (`df -h` it), and rerun.",
            listed.len(),
            at.display(),
            judged.len()
        )),
    }
}

/// Every `verdict.toml` entry, in the file's tables' order.
fn entries(a: &holes::Arguments) -> Vec<ArgumentEntry> {
    let entry = |table: &str, key: &str, why: &str| ArgumentEntry {
        table: table.into(),
        key: key.into(),
        why: why.into(),
    };
    let untested = a
        .untested
        .iter()
        .map(|e| entry("untested", &e.function, &e.why));
    let survivor = a
        .survivor
        .iter()
        .map(|e| entry("survivor", &e.mutant, &e.why));
    let fence = a.fence.iter().map(|e| entry("fence", &e.at, &e.why));
    let file = a.file.iter().map(|e| entry("file", &e.path, &e.why));
    let fault_read = a
        .fault_read
        .iter()
        .map(|e| entry("fault_read", &e.check, &e.why));
    untested
        .chain(survivor)
        .chain(fence)
        .chain(file)
        .chain(fault_read)
        .collect()
}

/// Empties `dir`, creating it if it is absent.
fn clear(dir: &Path) -> Result<(), String> {
    // Edge tooling owns its scratch directory (DESIGN.md §1).
    #[allow(clippy::disallowed_methods)]
    let removed = match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => std::fs::create_dir_all(dir),
    };
    removed.map_err(|e| {
        format!(
            "charpente verdict: cannot empty {}: {e}. Fix: make it writable, or remove it by hand.",
            dir.display()
        )
    })
}

/// Each judged package's sim batch report, as its harness wrote it. A package
/// with a `sim_tests!` harness and no report is a refusal, never an empty
/// section: a record without it would read as nothing to report. So is a
/// report of any batch but the full one on `master_seed` (`weaker_batch`).
fn reports(app: &App, dir: &Path, master_seed: u64) -> Result<Vec<SimSection>, String> {
    let mut sections = Vec::new();
    for p in app.packages.iter().filter(|p| p.has_sim_harness) {
        let path = dir.join(format!("{}.json", p.name));
        #[allow(clippy::disallowed_methods)] // edge tooling reads the report the batch wrote
        let text = std::fs::read_to_string(&path).map_err(|e| {
            format!(
                "charpente verdict: {} has a sim harness (tests/sim.rs, harness = false), but its batch wrote no report to {} ({e}), so the record could not say what the sim judged. Fix: make tests/sim.rs a `charpente_sim::sim_tests!` harness built against charpente-sim {} (whose batch writes the report under CHARPENTE_SIM_REPORT_DIR), and run nothing else in that directory while the verdict runs.",
                p.name,
                path.display(),
                env!("CARGO_PKG_VERSION")
            )
        })?;
        let report: serde_json::Value = serde_json::from_str(&text)
            .ok()
            .filter(|r: &serde_json::Value| {
                r["exit"].is_i64() && r["result"].is_string() && r["checks"].is_array()
            })
            .ok_or_else(|| {
                format!(
                    "charpente verdict: {} is not a sim batch report (no `exit`, `result` and `checks`). Fix: build {} against charpente-sim {}, whose batch writes one.",
                    path.display(),
                    p.name,
                    env!("CARGO_PKG_VERSION")
                )
            })?;
        if let Some(check) = holes::uncounted(&report) {
            return Err(format!(
                "charpente verdict: {} reports check \"{check}\" with no `read_fault_state`, so the record could not say whether that check read fault state itself, and a read would go unnamed. Fix: build {} against charpente-sim {}, whose batch counts it for every check.",
                path.display(),
                p.name,
                env!("CARGO_PKG_VERSION")
            ));
        }
        if let Some(refusal) = weaker_batch(&p.name, &report, master_seed) {
            return Err(refusal);
        }
        sections.push(SimSection {
            package: p.name.clone(),
            report,
        });
    }
    Ok(sections)
}

/// The files the mutation run judges: cargo-mutants' own walk of the judged
/// packages' lib and bin targets (`cargo mutants --list-files`), in its own
/// spelling (`src/../gen/x.rs` for a `#[path]` that climbs), so `--file`
/// matches what it walks and `unmutated` reads exactly the files it mutated.
/// A walked file its package does not ship is left out: the fence names it.
fn mutant_files(app: &App, packaged: &BTreeSet<PathBuf>) -> Result<Vec<String>, String> {
    let mut args = vec!["mutants", "--list-files", "--json", "--no-config"];
    for p in &app.packages {
        args.extend(["--package", &p.name]);
    }
    let command = format!("cargo {}", args.join(" "));
    let out = spawn("cargo")
        .args(&args)
        .current_dir(&app.root)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run `{command}`: {e}. Fix: install the Rust toolchain."
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "charpente verdict: `{command}` failed in {}: {}. Fix: install the pinned version with `cargo install cargo-mutants --version 27.1.0 --locked`, and rerun.",
            app.root.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    discovered(
        &String::from_utf8_lossy(&out.stdout),
        app,
        packaged,
        &command,
    )
}

/// `cargo mutants --list-files --json`'s files of the judged packages that
/// they ship, as cargo-mutants spells them; none is a refusal by name.
fn discovered(
    listing: &str,
    app: &App,
    packaged: &BTreeSet<PathBuf>,
    command: &str,
) -> Result<Vec<String>, String> {
    let entries: Vec<(String, String)> = serde_json::from_str::<serde_json::Value>(listing)
        .ok()
        .and_then(|v| {
            v.as_array()?
                .iter()
                .map(|f| Some((f["package"].as_str()?.to_string(), f["path"].as_str()?.to_string())))
                .collect()
        })
        .ok_or_else(|| {
            format!(
                "charpente verdict: `{command}` printed no list of files in cargo-mutants 27.1.0's shape, so the verdict cannot tell which files the mutation run judges. Fix: install the pinned version with `cargo install cargo-mutants --version 27.1.0 --locked`, and rerun."
            )
        })?;
    let files: Vec<String> = entries
        .into_iter()
        .filter(|(package, path)| {
            app.packages.iter().any(|p| &p.name == package)
                && packaged.contains(&canonical(app.root.join(path)))
        })
        .map(|(_, path)| path)
        .collect();
    if files.is_empty() {
        let names: Vec<&str> = app.packages.iter().map(|p| p.name.as_str()).collect();
        return Err(format!(
            "charpente verdict: cargo-mutants finds no file in the lib and bin targets of {} that `cargo package` ships for {}, so the mutation run would judge nothing and the record could not say what the app does. Fix: keep each lib and bin target's source inside its package and committed to git (a target path outside the package, or a file git ignores, is not shipped).",
            names.join(", "),
            if names.len() == 1 { "it" } else { "them" }
        ));
    }
    Ok(files)
}

/// The name of a hole for a file a lib or bin unit compiled that cargo-mutants
/// never walks, so never mutates: code `include!`d under any name, or data an
/// `include_str!` or `include_bytes!` reads (argued with `[[file]]`).
const NOT_WALKED: &str = "compiled but cargo-mutants does not mutate it";

/// Each file a judged package ships that its non-test lib and bin units
/// compiled (rustc's per-unit dep-info, from the fence's clippy run) and that
/// cargo-mutants' walk (`files`) does not reach, as a hole: it shows, rather
/// than reading as judged. Whatever its name, since `include!` takes code from
/// any file and no reading of a file's text can tell every such use.
fn not_mutated(app: &App, sources: &fence::Sources, files: &[String]) -> Vec<holes::Hole> {
    let walked: BTreeSet<PathBuf> = files.iter().map(|f| canonical(app.root.join(f))).collect();
    sources
        .units
        .intersection(&sources.packaged)
        .filter(|f| !walked.contains(*f))
        .map(|f| holes::Hole {
            kind: holes::HoleKind::Unmutated,
            file: f.strip_prefix(&app.root).unwrap_or(f).display().to_string(),
            line: 0,
            name: NOT_WALKED.into(),
            argued: None,
        })
        .collect()
}

/// `path` with every symlink and `..` resolved, so cargo-mutants' spelling and
/// the package's compare; as given when it cannot be (it is then in no set).
fn canonical(path: PathBuf) -> PathBuf {
    #[allow(clippy::disallowed_methods)] // edge tooling resolves a path
    std::fs::canonicalize(&path).unwrap_or(path)
}

/// `cargo build --release --locked --bins` over the judged packages that have
/// binaries, in `build`, and each binary's sha256, so a deploy can be matched
/// to its verdict. A bin that needs a feature off by default is in no such
/// build, and `gated_bins` lists it as a hole instead.
fn binaries(app: &App, build: &Path) -> Result<Vec<Binary>, String> {
    let with_bins: Vec<&app::Package> =
        app.packages.iter().filter(|p| !p.bins.is_empty()).collect();
    if with_bins.is_empty() {
        return Ok(Vec::new());
    }
    let mut args = vec![
        "build",
        "--release",
        "--locked",
        "--bins",
        "--message-format=json",
    ];
    for p in &with_bins {
        args.extend(["-p", &p.name]);
    }
    let command = format!("cargo {}", args.join(" "));
    println!("verdict: running `{command}`, to hash the binaries");
    let out = spawn("cargo")
        .args(&args)
        .current_dir(&app.root)
        .env("CARGO_TARGET_DIR", build)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run `{command}`: {e}. Fix: install the Rust toolchain."
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "charpente verdict: `{command}` failed in {}: {}. Fix: repair what cargo names and rerun; the sim and clippy compiled this code, so look for a difference the release profile makes.{}",
            app.root.display(),
            String::from_utf8_lossy(&out.stderr).trim(),
            build_note(&dropped())
        ));
    }
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(j) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let is_bin = j["target"]["kind"]
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == "bin"));
        let manifest = Path::new(j["manifest_path"].as_str().unwrap_or_default());
        let (Some(exe), Some(pkg), true) = (
            j["executable"].as_str(),
            with_bins
                .iter()
                .find(|p| p.dir.join("Cargo.toml") == manifest),
            j["reason"] == "compiler-artifact" && is_bin,
        ) else {
            continue;
        };
        #[allow(clippy::disallowed_methods)] // edge tooling reads the binary it hashes
        let bytes = std::fs::read(exe).map_err(|e| {
            format!(
                "charpente verdict: cannot read the binary {exe} cargo just built: {e}. Fix: rerun; nothing else should write the target directory meanwhile."
            )
        })?;
        found.push(Binary {
            package: pkg.name.clone(),
            name: j["target"]["name"].as_str().unwrap_or_default().to_string(),
            sha256: format!("{:x}", Sha256::digest(&bytes)),
        });
    }
    found.sort_by(|a, b| (&a.package, &a.name).cmp(&(&b.package, &b.name)));
    let mut want: Vec<(&str, &str)> = with_bins
        .iter()
        .flat_map(|p| p.bins.iter().map(|b| (p.name.as_str(), b.as_str())))
        .collect();
    want.sort();
    let got: Vec<(&str, &str)> = found
        .iter()
        .map(|b| (b.package.as_str(), b.name.as_str()))
        .collect();
    if got != want {
        return Err(format!(
            "charpente verdict: `{command}` reported binaries {got:?}, not the {want:?} the manifests declare, so the record could not name them all. Fix: rerun; if it recurs, report it with cargo's version."
        ));
    }
    Ok(found)
}

/// The human report: what was judged, under what environment and machine
/// config, each sim check, clippy, the mutation totals, every hole with its
/// argument or UNARGUED, and the result with each reason; its last line
/// re-checks the record.
fn human(r: &Record, out: &Path, dir: &Path, dropped: &[String]) -> String {
    let id = &r.identity;
    let dir_word = mutants::shell_word(&dir.to_string_lossy());
    let mut lines = vec![
        format!(
            "verdict: judged {} on master seed {}, with charpente {}, rustc {} ({}) and {}",
            id.packages.join(", "),
            id.master_seed,
            id.charpente,
            id.rustc_release,
            id.rustc_commit,
            id.cargo
        ),
        format!(
            "  source {}, Cargo.lock {}, checks {}, verdict.toml {}",
            id.source,
            id.lock,
            id.checks,
            id.arguments.as_deref().unwrap_or("absent")
        ),
    ];
    if let Some(platform) = &id.platform {
        lines.push(format!("  charpente's own crates, from a path: {platform}"));
    }
    for b in &id.binaries {
        lines.push(format!(
            "  binary {}/{}: sha256 {}",
            b.package, b.name, b.sha256
        ));
    }
    lines.extend(dropped_line(dropped));
    for m in &r.machine {
        lines.push(format!(
            "machine: {} sets {}, outside the app's repository: recorded, not judged (a re-check on a clean machine is what shows one that changes results)",
            m.file,
            m.keys.join(", ")
        ));
    }
    let text = |v: &serde_json::Value| match v {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    for s in &r.sim {
        let rep = &s.report;
        lines.push(format!(
            "sim {}: {} on master seed {}, {} runs",
            s.package,
            text(&rep["result"]),
            text(&rep["master_seed"]),
            text(&rep["runs"])
        ));
        for c in rep["checks"].as_array().into_iter().flatten() {
            lines.push(format!(
                "  check {} {} ({} passed, {} failed, {} skipped, {} excused)",
                text(&c["check"]),
                text(&c["status"]),
                text(&c["passed"]),
                text(&c["failed"]),
                text(&c["skipped"]),
                c["excused"].as_array().map_or(0, Vec::len)
            ));
            let first = rep["failures"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|f| f["check"] == c["check"]);
            if let Some(f) = first {
                lines.push(format!(
                    "    first failure, seed {}: {}",
                    text(&f["seed"]),
                    text(&f["message"])
                ));
                lines.push(format!(
                    "    replay it, unshrunk: {} --dir {dir_word}",
                    text(&f["repro"])
                ));
                lines.push(format!("    shrink it: {}", shrink_command(&dir_word, rep)));
            }
        }
    }
    if r.sim.is_empty() {
        lines.push("sim: no sim_tests! harness ran".into());
    }
    lines.push(if r.clippy.passed {
        "clippy with charpente's fence forced, dev and release: clean".into()
    } else {
        "clippy with charpente's fence forced, dev and release: FAILED".into()
    });
    for e in &r.clippy.errors {
        lines.push(format!("  {e}"));
    }
    let m = &r.mutation;
    lines.push(if m.ran {
        format!(
            "mutation: {} mutants: {} caught, {} missed, {} unviable, {} timed out, in {}",
            m.total,
            m.caught,
            m.missed,
            m.unviable,
            m.timed_out,
            if m.two_passes {
                "two passes"
            } else {
                "one full pass"
            }
        )
    } else if r.sim.iter().any(|s| s.report["exit"].as_i64() != Some(0)) {
        "mutation: not run, since the sim batch it would judge against is red".into()
    } else {
        format!(
            "mutation: not run, since a test of {} outside the sim batch failed at the full count",
            r.identity.packages.join(", ")
        )
    });
    // R74, A2: a build or a test that failed may have needed a dropped
    // variable. `ran` is false exactly when the baseline, every test, was red.
    let note = build_note(dropped);
    if (!r.clippy.passed || !m.ran) && !note.is_empty() {
        lines.push(note.trim_start().to_string());
    }
    let argued = r
        .holes
        .iter()
        .filter(|h| h.argued.as_deref().is_some_and(|w| !w.trim().is_empty()))
        .count();
    lines.push(format!("holes: {}, {argued} argued", r.holes.len()));
    for h in &r.holes {
        lines.push(format!(
            "  {} {}:{} {}: {}",
            record::word(&h.kind),
            h.file,
            h.line,
            h.name,
            match h.argued.as_deref() {
                Some(why) if !why.trim().is_empty() => format!("argued: {why}"),
                _ => "UNARGUED".into(),
            }
        ));
    }
    if r.result.green {
        lines.push("verdict: GREEN".into());
    } else {
        lines.push(format!(
            "verdict: RED, {} reason{}:",
            r.result.reasons.len(),
            if r.result.reasons.len() == 1 { "" } else { "s" }
        ));
        for reason in &r.result.reasons {
            lines.push(format!("  {reason}"));
        }
    }
    lines.push(format!("record: {}", out.display()));
    lines.push(format!(
        "charpente verdict --check {} --dir {dir_word}",
        mutants::shell_word(&out.to_string_lossy())
    ));
    lines.join("\n") + "\n"
}

/// The fence stage alone, for charpente's own tests: the holes and the forced
/// clippy run as JSON, exit 0 when both are clean, 1 when not, 2 when it could
/// not run.
fn fence_only(dir: &Path) -> i32 {
    let fence = app::resolve(dir).and_then(|app| fence::check(&app, &scratch_dir(&app)));
    // R79: the note names every dropped variable, so where it prints the line would repeat it.
    let note = build_note(&dropped());
    let line = match &fence {
        Ok((_, clippy, _)) if !clippy.passed && !note.is_empty() => {
            Some(note.trim_start().to_string())
        }
        Err(e) if !note.is_empty() && e.ends_with(&note) => None,
        _ => dropped_line(&dropped()),
    };
    if let Some(line) = line {
        eprintln!("{line}");
    }
    match fence {
        Ok((holes, clippy, _)) => {
            let clean = clippy.passed && holes.is_empty();
            let json = serde_json::json!({ "holes": holes, "clippy": clippy });
            println!(
                "{}",
                serde_json::to_string_pretty(&json).expect("a JSON value always serializes")
            );
            if clean { 0 } else { 1 }
        }
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in for `sim_tests!` that reports the master seed it was handed
    /// and one failed check, and exits 1.
    const STAND_IN_SIM: &str = r#"fn main() {
    let seed = std::env::var("CHARPENTE_SIM_MASTER_SEED").unwrap();
    let report = format!(
        "{{\"master_seed\":\"{seed}\",\"runs\":256,\"checks\":[{{\"check\":\"holds\",\"status\":\"FAILED\",\"passed\":1,\"failed\":1,\"skipped\":0,\"read_fault_state\":0}}],\"failures\":[],\"result\":\"FAILED\",\"exit\":1}}"
    );
    let dir = std::env::var_os("CHARPENTE_SIM_REPORT_DIR").unwrap();
    std::fs::write(std::path::Path::new(&dir).join("twice.json"), report).unwrap();
    std::process::exit(1);
}
"#;

    /// Spec §2's anti-goal: two runs of one source on one seed write records
    /// that differ only in `wall`. Over a stand-in whose batch is red, so no
    /// cargo-mutants runs; the mutation section's half is `--check`'s.
    #[test]
    #[allow(clippy::disallowed_methods)] // a scratch app and cargo over it are edge tooling
    fn two_runs_on_one_seed_differ_only_in_wall() {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-twice-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in [
            (
                "Cargo.toml",
                "[package]\nname = \"twice\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[[test]]\nname = \"sim\"\nharness = false\n",
            ),
            ("src/lib.rs", "pub fn one() -> u32 {\n    1\n}\n"),
            (
                "src/main.rs",
                "fn main() {\n    println!(\"{}\", twice::one());\n}\n",
            ),
            ("tests/sim.rs", STAND_IN_SIM),
            (
                "verdict.toml",
                "[[fence]]\nat = \"tests/sim.rs\"\nwhy = \"a stand-in writes its report with std::fs\"\n",
            ),
            (".gitignore", "/target\n"),
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        for (prog, args) in [
            ("cargo", &["generate-lockfile"][..]),
            ("git", &["init", "-q"][..]),
            ("git", &["add", "-A"][..]),
            (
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
                ][..],
            ),
        ] {
            let out = Command::new(prog)
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{prog} {args:?}: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let app = app::resolve(&dir).unwrap();
        let opts = RunOpts {
            out: app.dir.join("verdict.json"),
            jobs: None,
            timeout: None,
        };
        let first = judge(&app, 0x5eed, &opts).unwrap();
        let second = judge(&app, 0x5eed, &opts).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(first.identity.master_seed, "0x5eed");
        assert_eq!(
            first.sim[0].report["master_seed"], "0x5eed",
            "the batch ran on the record's seed"
        );
        assert!(!first.result.green && !first.mutation.ran);
        assert_eq!(first.identity.binaries.len(), 1);
        let unwalled = |mut r: Record| {
            r.wall = Wall {
                baseline_secs: 0.0,
                timeout_quick: None,
                timeout_full: None,
            };
            r
        };
        assert_eq!(unwalled(first), unwalled(second));
    }

    /// A committed scratch package of `files`, its lockfile generated.
    #[allow(clippy::disallowed_methods)] // a scratch app and git over it are edge tooling
    fn committed(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        for (prog, args) in [
            ("cargo", &["generate-lockfile"][..]),
            ("git", &["init", "-q"][..]),
            ("git", &["add", "-A"][..]),
            (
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
                ][..],
            ),
        ] {
            let out = Command::new(prog)
                .args(args)
                .current_dir(&dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{prog} {args:?}");
        }
        std::fs::canonicalize(dir).unwrap()
    }

    /// The lib and bin units' own sources, workspace-root-relative, as the fence
    /// read them from rustc's per-unit dep-info, less what the package ships not.
    fn unit_sources(app: &App) -> Vec<String> {
        let scratch = std::env::temp_dir().join(format!(
            "charpente-verdict-units-{}-{}",
            app.packages[0].name,
            std::process::id()
        ));
        let (_, _, sources) = fence::check(app, &scratch).unwrap();
        let mut files: Vec<String> = sources
            .units
            .intersection(&sources.packaged)
            .map(|f| f.strip_prefix(&app.root).unwrap().display().to_string())
            .collect();
        files.sort();
        files
    }

    /// R38: the mutation run is checked against what the lib and bin units
    /// compile in a non-test build, where they live: a lib outside `src/`, the
    /// `#[path]` module it declares and each `src/bin/*.rs`, and never the file
    /// of a `#[cfg(test)] mod tests;`, which only a test build compiles.
    #[test]
    #[allow(clippy::disallowed_methods)] // removes its scratch app
    fn the_lib_and_bin_units_compile_a_lib_outside_src_and_no_test_module() {
        let dir = committed(
            "compiled",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"dx\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n\n[lib]\npath = \"lib.rs\"\n",
                ),
                (
                    "lib.rs",
                    "#[path = \"gen/extra.rs\"]\nmod extra;\n\npub fn double(x: u32) -> u32 {\n    extra::two() * x\n}\n",
                ),
                ("gen/extra.rs", "pub fn two() -> u32 {\n    2\n}\n"),
                (
                    "src/main.rs",
                    "#[cfg(test)]\nmod tests;\n\nfn main() {\n    println!(\"{}\", dx::double(2));\n}\n",
                ),
                (
                    "src/tests.rs",
                    "fn helper() -> u32 {\n    1\n}\n\n#[test]\nfn helps() {\n    assert_eq!(helper(), 1);\n}\n",
                ),
                ("src/bin/tool.rs", "fn main() {}\n"),
                (".gitignore", "/target\n"),
            ],
        );
        let app = app::resolve(&dir).unwrap();
        let files = unit_sources(&app);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            files,
            ["gen/extra.rs", "lib.rs", "src/bin/tool.rs", "src/main.rs"]
        );
    }

    /// The files pass 2 may skip: what bin targets alone compile. A module the
    /// lib compiles too is not one, and nothing is once a sim batch could reach
    /// a bin's file some other way: through the built binary, a build script, a
    /// denied call, or a batch the bin's own tests run.
    #[test]
    #[allow(clippy::disallowed_methods)] // removes its scratch apps
    fn only_a_file_no_test_can_reach_is_bin_only() {
        let app = [
            (
                "Cargo.toml",
                "[package]\nname = \"bx\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
            ),
            (
                "src/lib.rs",
                "mod shared;\n\npub fn double(x: u32) -> u32 {\n    shared::two() * x\n}\n",
            ),
            ("src/shared.rs", "pub fn two() -> u32 {\n    2\n}\n"),
            (
                "src/main.rs",
                "mod own;\nmod shared;\n\nfn main() {\n    println!(\"{}\", bx::double(shared::two()) + own::one());\n}\n",
            ),
            ("src/own.rs", "pub fn one() -> u32 {\n    1\n}\n"),
            ("src/bin/tool.rs", "fn main() {}\n"),
            (
                "tests/sim.rs",
                "#[test]\nfn doubles() {\n    assert_eq!(bx::double(2), 4);\n}\n",
            ),
            (".gitignore", "/target\n"),
        ];
        let bin_only = |name: &str, more: &[(&str, &str)]| -> Vec<String> {
            let dir = committed(name, &[&app[..], more].concat());
            let app = app::resolve(&dir).unwrap();
            let scratch = dir.join("target/scratch");
            let (_, _, sources) = fence::check(&app, &scratch).unwrap();
            let files = sources
                .bin_only
                .iter()
                .map(|f| f.strip_prefix(&app.root).unwrap().display().to_string())
                .collect();
            let _ = std::fs::remove_dir_all(&dir);
            files
        };
        assert_eq!(
            bin_only("bin-only", &[]),
            ["src/bin/tool.rs", "src/main.rs", "src/own.rs"]
        );
        let none: [String; 0] = [];
        assert_eq!(
            bin_only(
                "bin-run",
                &[(
                    "tests/runs.rs",
                    "#[test]\nfn names_the_binary() {\n    assert!(!env!(\"CARGO_BIN_EXE_bx\").is_empty());\n}\n",
                )]
            ),
            none,
            "a test that names the binary can run it"
        );
        assert_eq!(
            bin_only("bin-scripted", &[("build.rs", "fn main() {}\n")]),
            none,
            "a build script can read it"
        );
        for (name, body, why) in [
            (
                "bin-found",
                "let _ = std::process::Command::new(\"target/debug/bx\");",
                "a test can find the binary with no name in its dep-info",
            ),
            (
                "bin-read",
                "#[allow(clippy::disallowed_methods)]\n    let _ = std::fs::read(\"src/main.rs\");",
                "a test can read the source with a denied call",
            ),
        ] {
            let test = format!("#[test]\nfn reaches_it() {{\n    {body}\n}}\n");
            assert_eq!(
                bin_only(name, &[("tests/reaches.rs", &test)]),
                none,
                "{why}"
            );
        }
        assert_eq!(
            bin_only(
                "bin-batch",
                &[(
                    "src/bin/batch.rs",
                    "// its own unit tests run charpente_sim's harness\nfn main() {}\n",
                )]
            ),
            none,
            "a bin's own tests can run a sim batch"
        );
    }

    /// R42: the units' own dep-info, unlike cargo's uplifted file, holds no
    /// build script, no `#[path]` helper of one, no file it watches and no
    /// `#[cfg(test)]` module's file, whatever `build.dep-info-basedir` says; a
    /// `..` module and an `include!`d file are in it. Fed cargo-mutants' own
    /// listing of this app (27.1.0, verbatim), the mutated set is that listing
    /// in its spelling, and the `include!`d file, which it never walks, is the
    /// one hole.
    #[test]
    #[allow(clippy::disallowed_methods)] // writes a cargo config and removes its scratch app
    fn the_mutated_set_is_cargo_mutants_walk_and_an_unwalked_compiled_file_shows() {
        let dir = committed(
            "walk",
            &[
                (
                    "Cargo.toml",
                    "[package]\nname = \"px\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
                ),
                (
                    "build.rs",
                    "#[path = \"buildhelp/h.rs\"]\nmod h;\n\nfn main() {\n    h::say();\n    println!(\"cargo:rerun-if-changed=build.rs\");\n    println!(\"cargo:rerun-if-changed=src/watched.rs\");\n    println!(\"cargo:rerun-if-changed=templates/route.rs\");\n}\n",
                ),
                ("buildhelp/h.rs", "pub fn say() {}\n"),
                ("src/watched.rs", "fn watched() -> u32 {\n    5\n}\n"),
                (
                    "templates/route.rs",
                    "pub fn {{name}}() -> u32 {\n    {{value}}\n}\n",
                ),
                (
                    "src/lib.rs",
                    "#[path = \"../gen/extra.rs\"]\nmod extra;\ninclude!(\"inc.rs\");\ninclude!(\"../gen/table.in\");\n#[cfg(test)]\nmod tests;\n\npub const SCHEMA: &str = include_str!(\"schema.sql\");\n\npub fn double(x: u32) -> u32 {\n    extra::two() * x + inc() + tax(0)\n}\n",
                ),
                ("gen/extra.rs", "pub fn two() -> u32 {\n    2\n}\n"),
                ("src/inc.rs", "fn inc() -> u32 {\n    0\n}\n"),
                ("gen/table.in", "fn tax(x: u32) -> u32 {\n    x * 3\n}\n"),
                ("src/schema.sql", "create table notes (body text);\n"),
                (
                    "src/tests.rs",
                    "fn helper() -> u32 {\n    1\n}\n\n#[test]\nfn helps() {\n    assert_eq!(helper(), 1);\n}\n",
                ),
                (
                    "src/main.rs",
                    "fn main() {\n    println!(\"{}\", px::double(2));\n}\n",
                ),
                ("src/bin/tool.rs", "fn main() {}\n"),
                (".gitignore", "/target\n"),
            ],
        );
        let app = app::resolve(&dir).unwrap();
        let want = [
            "gen/extra.rs",
            "gen/table.in",
            "src/bin/tool.rs",
            "src/inc.rs",
            "src/lib.rs",
            "src/main.rs",
            "src/schema.sql",
        ];
        assert_eq!(unit_sources(&app), want, "plain");
        std::fs::create_dir_all(dir.join(".cargo")).unwrap();
        std::fs::write(
            dir.join(".cargo/config.toml"),
            "[build]\ndep-info-basedir = \"src\"\n",
        )
        .unwrap();
        assert_eq!(unit_sources(&app), want, "under dep-info-basedir");
        std::fs::remove_dir_all(dir.join(".cargo")).unwrap();

        let listing = r#"[{"package":"px","path":"src/bin/tool.rs"},{"package":"px","path":"src/lib.rs"},{"package":"px","path":"src/main.rs"},{"package":"px","path":"src/../gen/extra.rs"},{"package":"other","path":"other/src/lib.rs"}]"#;
        let scratch =
            std::env::temp_dir().join(format!("charpente-verdict-walk-{}", std::process::id()));
        let (_, _, sources) = fence::check(&app, &scratch).unwrap();
        let files = discovered(
            listing,
            &app,
            &sources.packaged,
            "cargo mutants --list-files",
        )
        .unwrap();
        assert_eq!(
            files,
            [
                "src/bin/tool.rs",
                "src/lib.rs",
                "src/main.rs",
                "src/../gen/extra.rs"
            ],
            "cargo-mutants' own spelling, judged packages only"
        );
        // R43: whatever its name, a file the lib compiles and cargo-mutants never
        // walks is a hole: code `include!`d from `table.in`, data read by
        // `include_str!`.
        let holes: Vec<(String, u32, String)> = not_mutated(&app, &sources, &files)
            .into_iter()
            .inspect(|h| assert_eq!((&h.kind, &h.argued), (&holes::HoleKind::Unmutated, &None)))
            .map(|h| (h.file, h.line, h.name))
            .collect();
        let hole = |f: &str| (f.to_string(), 0, NOT_WALKED.to_string());
        assert_eq!(
            holes,
            [
                hole("gen/table.in"),
                hole("src/inc.rs"),
                hole("src/schema.sql")
            ]
        );
        // A walk that ships nothing is a refusal by name; a listing in another
        // shape is refused, never read as listing nothing.
        let err = discovered(
            r#"[{"package":"px","path":"../out/lib.rs"}]"#,
            &app,
            &sources.packaged,
            "cargo mutants --list-files",
        )
        .unwrap_err();
        assert!(
            err.contains("charpente verdict: cargo-mutants finds no file in the lib and bin targets of px that `cargo package` ships for it"),
            "{err}"
        );
        let err =
            discovered("{}", &app, &sources.packaged, "cargo mutants --list-files").unwrap_err();
        assert!(err.contains("cargo mutants --list-files"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R54: the record's sim section is the full batch on the drawn seed or
    /// nothing: a report on another seed, of a replay, of a quick pass, or of
    /// a short count is refused, naming the variable and where it can be set.
    #[test]
    fn a_weaker_batch_than_the_one_recorded_is_refused_naming_its_variable() {
        let report = |extra: &str| -> serde_json::Value {
            serde_json::from_str(&format!(
                r#"{{"master_seed":"0x5eed","runs":256,"checks":[],"failures":[],"result":"ok","exit":0{extra}}}"#
            ))
            .unwrap()
        };
        assert_eq!(weaker_batch("app", &report(""), 0x5eed), None);
        let cases: [(serde_json::Value, &[&str]); 4] = [
            (
                report(""),
                &[
                    "charpente verdict: app's sim batch ran on master seed 0x5eed, not on the master seed 0x1 this verdict drew and records",
                    "CHARPENTE_SIM_MASTER_SEED picks it, and a cargo config's [env] with force = true can set it past the seed the verdict sets.",
                    "Fix: remove CHARPENTE_SIM_MASTER_SEED from every cargo config the build reads ([env]), and rerun.",
                ],
            ),
            (
                serde_json::json!({ "seed": "0x2", "runs": 1, "exit": 0 }),
                &["app's sim batch ran on the one seed 0x2, a replay, not on the master seed 0x1"],
            ),
            (
                report(r#","quick_pass":{"first_runs":1,"full_runs":256}"#),
                &[
                    "charpente verdict: app's sim batch was a quick pass ({\"first_runs\":1,\"full_runs\":256}), which judges failed runs only",
                    "CHARPENTE_SIM_FIRST_RUNS makes one, and a cargo config's [env] can set it.",
                    "Fix: remove CHARPENTE_SIM_FIRST_RUNS from every cargo config the build reads ([env]), and rerun.",
                ],
            ),
            (
                report("")
                    .as_object()
                    .map(|o| {
                        let mut o = o.clone();
                        o.insert("runs".into(), 4.into());
                        serde_json::Value::Object(o)
                    })
                    .unwrap(),
                &[
                    "charpente verdict: app's sim batch ran 4 runs, not the full count of 256 a verdict judges",
                    "Fix: let the harness run its default count",
                ],
            ),
        ];
        for (i, (r, wants)) in cases.iter().enumerate() {
            // The first two against a verdict that drew 0x1, the rest on their own seed.
            let seed = if i < 2 { 0x1 } else { 0x5eed };
            let err = weaker_batch("app", r, seed).unwrap_or_else(|| panic!("case {i}: {r}"));
            for want in *wants {
                assert!(err.contains(want), "case {i}: {want}\n{err}");
            }
            // A3: the verdict's own environment never reaches the batch.
            assert!(!err.contains("the environment"), "case {i}: {err}");
        }
    }

    /// A: a process the verdict starts sees exactly the variables `PASSED_ENV`
    /// names that the verdict has, plus what its caller sets; the rest, the
    /// variables cargo sets for this test among them, never reach it.
    #[test]
    fn a_spawned_process_sees_only_the_passed_variables_and_what_the_verdict_sets() {
        let out = spawn("env")
            .arg("-0")
            .env("CHARPENTE_SIM_MASTER_SEED", "0x1")
            .output()
            .unwrap();
        assert!(out.status.success());
        let seen: BTreeSet<String> = out
            .stdout
            .split(|b| *b == 0)
            .filter_map(|r| r.iter().position(|b| *b == b'=').map(|i| &r[..i]))
            .map(|k| String::from_utf8_lossy(k).into_owned())
            .collect();
        let mut want: BTreeSet<String> = std::env::vars_os()
            .filter_map(|(k, _)| k.into_string().ok())
            .filter(|k| passes(k))
            .collect();
        want.insert("CHARPENTE_SIM_MASTER_SEED".into());
        assert!(
            dropped().iter().any(|n| n == "CARGO_MANIFEST_DIR") && want.contains("PATH"),
            "the oracle can fire: cargo sets CARGO_MANIFEST_DIR for a test, and PATH passes"
        );
        assert_eq!(seen, want);
        for (name, passed) in [
            ("CARGO_REGISTRIES_MINE_TOKEN", true),
            ("CARGO_NET_OFFLINE", true),
            ("CARGO_HTTP_TIMEOUT", true),
            ("CARGO_TERM_COLOR", true),
            ("GIT_SSH_COMMAND", true),
            ("GIT_SSH", true),
            ("GIT_ASKPASS", true),
            ("GIT_DIR", false),
            ("GIT_CONFIG_PARAMETERS", false),
            ("GIT_SSH_VARIANT", false),
            ("CARGO_REGISTRIES_MINE_INDEX", false),
            ("CARGO_TARGET_DIR", false),
            ("CARGO_MUTANTS_JOBS", false),
            ("RUSTFLAGS", false),
            ("CHARPENTE_SEED", false),
            ("PATHS", false),
        ] {
            assert_eq!(passes(name), passed, "{name}");
        }
    }

    /// A: the report's line names the dropped variables that start `CARGO_`,
    /// `RUST`, `CLIPPY_` or `CHARPENTE_`, sorted, and no other.
    #[test]
    fn the_dropped_line_names_the_build_variables_and_no_other() {
        let names: Vec<String> = [
            "CARGO_MUTANTS_JOBS",
            "CHARPENTE_SEED",
            "OPENSSL_DIR",
            "RUSTFLAGS",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(
            dropped_line(&names).unwrap(),
            "environment: the verdict builds with a fixed environment (GUIDE §8), so these never reached it: CARGO_MUTANTS_JOBS, CHARPENTE_SEED, RUSTFLAGS"
        );
        assert_eq!(dropped_line(&["OPENSSL_DIR".into()]), None);
    }

    /// A config above the workspace root, or a crate outside it, is named
    /// relative to the root, climbing with `..`.
    #[test]
    fn a_path_outside_the_root_is_named_climbing_from_it() {
        assert_eq!(
            relative(Path::new("/r/ws"), Path::new("/r/ws/crates/a")),
            "crates/a"
        );
        assert_eq!(
            relative(Path::new("/r/ws"), Path::new("/r/.cargo/config.toml")),
            "../.cargo/config.toml"
        );
        assert_eq!(
            relative(Path::new("/r/ws"), Path::new("/o/logic")),
            "../../o/logic"
        );
        // rustc spells a member's file relative to the root already.
        assert_eq!(
            relative(Path::new("/r/ws"), Path::new("src/lib.rs")),
            "src/lib.rs"
        );
    }

    /// R53: the report names the platform's hash when charpente's crates came
    /// from a path, and says nothing of it when they came from the registry.
    #[test]
    fn the_report_names_the_platform_only_when_it_is_hashed() {
        let mut r = record::tests::green();
        let line = "  charpente's own crates, from a path: sha256:p\n";
        let out = Path::new("/w/verdict.json");
        assert!(!human(&r, out, Path::new("/w"), &[]).contains("charpente's own crates"));
        r.identity.platform = Some("sha256:p".into());
        assert!(human(&r, out, Path::new("/w"), &[]).contains(line));
    }

    /// R58: a hashed input that differs between a run's first identity and its
    /// last is refused by name, both hashes given.
    #[test]
    fn an_input_that_moved_during_the_run_is_refused_by_name() {
        let first = record::tests::green().identity;
        assert_eq!(moved(&first, &first), Ok(()));
        let mut last = first.clone();
        last.binaries.clear();
        last.commit = "e".repeat(40);
        assert_eq!(
            moved(&first, &last),
            Ok(()),
            "what a run may change is not an input"
        );
        type Edit = (&'static str, fn(&mut identity::Identity));
        let edits: [Edit; 5] = [
            ("source", |i| i.source = "sha256:t".into()),
            ("checks", |i| i.checks = "sha256:t".into()),
            ("lock", |i| i.lock = "sha256:t".into()),
            ("arguments", |i| i.arguments = None),
            ("platform", |i| i.platform = Some("sha256:t".into())),
        ];
        for (field, edit) in edits {
            let mut last = first.clone();
            edit(&mut last);
            let err = moved(&first, &last).unwrap_err();
            for want in [
                &format!("charpente verdict: the app's {field} hash moved during the run, from "),
                "Fix: let nothing edit the app (its source, tests, Cargo.lock or verdict.toml) while a verdict runs, and rerun.",
            ] {
                assert!(err.contains(want), "{field}: {want}\n{err}");
            }
        }
    }

    /// R41: a run that judged fewer mutants than cargo-mutants listed for it (a
    /// worker that died, on a full disk say) leaves every counter adding up, so
    /// the listing is the only witness: a shortfall is refused, naming both
    /// counts and the first mutant left unjudged.
    #[test]
    fn a_short_mutation_run_is_refused_naming_both_counts() {
        let (a, b, c) = (
            "src/lib.rs:2:5: replace one -> u32 with 0",
            "src/lib.rs:2:5: replace one -> u32 with 1",
            "src/lib.rs:6:5: replace two -> u32 with 0",
        );
        let listing = format!(
            r#"[{{"name":"{a}","file":"src/lib.rs"}},{{"name":"{b}","file":"src/lib.rs"}},{{"name":"{c}","file":"src/lib.rs"}}]"#
        );
        let judged = |names: &[&str]| -> Vec<MutantOutcome> {
            names
                .iter()
                .map(|n| MutantOutcome {
                    name: n.to_string(),
                    outcome: "caught".into(),
                })
                .collect()
        };
        let at = Path::new("/r/mutants.out/mutants.json");
        assert_eq!(unjudged(&listing, &judged(&[c, b, a]), at), Ok(()));
        let err = unjudged(&listing, &judged(&[a, c]), at).unwrap_err();
        for want in [
            "charpente verdict: cargo-mutants listed 3 mutants for this run (/r/mutants.out/mutants.json) and judged 2",
            &format!("first unjudged: {b}"),
            "Fix: free space under the target directory",
        ] {
            assert!(err.contains(want), "{want}: {err}");
        }
        // A listing in another shape is refused, never read as listing nothing.
        let err = unjudged("{}", &judged(&[a]), at).unwrap_err();
        assert!(err.contains("/r/mutants.out/mutants.json"), "{err}");
    }
}
