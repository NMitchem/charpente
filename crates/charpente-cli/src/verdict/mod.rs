//! `charpente verdict`: one run that judges an app whole and writes one record
//! of what it judged, how, and every place nothing judged, green only when
//! every hole is argued (docs/superpowers/specs/2026-11-28-verdict-design.md).

mod app;
mod fence;
mod holes;
mod identity;
mod record;

use crate::mutants;
use app::App;
use identity::Binary;
use record::{ArgumentEntry, MutantOutcome, Mutation, Outcome, Record, SimSection, Wall};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

pub const USAGE: &str = "usage: charpente verdict [--dir PATH] [--out FILE] [--jobs N] [--timeout SECS]
       charpente verdict --check FILE [--dir PATH] [--jobs N] [--timeout SECS]
       charpente verdict --fence-only [--dir PATH]   (for charpente's own tests)
       Judges the app at --dir (default .) whole, from a commit: its sim batch at the full count, \
clippy with charpente's fence forced, a mutation run over every source file, and its release \
binaries. Writes one record (default: <cargo's target directory>/charpente/verdict.json) and exits \
0 green, 1 red, 2 when it could not run. The master seed is drawn fresh and recorded; only --check \
replays a record's.
       --jobs N        cargo-mutants' parallelism; refused above 1 when CARGO_TARGET_DIR is inherited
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
    if flags.check.is_some() {
        eprintln!(
            "charpente verdict: --check is not built in this charpente yet, so no record can be re-checked. Fix: run a fresh verdict, without --check."
        );
        return 2;
    }
    fresh(&flags)
}

/// A fresh verdict: the old record goes first, so a run that stops leaves
/// none to be read as its own, then the app resolves, the environment is
/// judged, the seed is drawn, and `judge` runs. `resolve` comes before the
/// environment check because the default `--out` lies under cargo's target
/// directory, which only `cargo metadata` can name; that compiles nothing and
/// runs no rustc, so no refused variable reaches anything.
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
    // Every variable, by name, however it is spelled: `std::env::vars` panics
    // on one that is not Unicode.
    let env = std::env::vars_os().map(|(k, v)| {
        (
            k.to_string_lossy().into_owned(),
            v.to_string_lossy().into_owned(),
        )
    });
    if let Some(refusal) = app::environment_refusal(env) {
        return fail(refusal);
    }
    // Before the fence's clippy and the baseline, which take minutes, as
    // `charpente test --mutants` does. Here and not in `judge`, which unit tests
    // call on machines without the tool, so a re-check must probe before its
    // `judge` the same way.
    if let Err(how) = mutants::mutants_installed(&app.root) {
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
    print!("{}", human(&record, &out, &app.dir));
    if record.result.green { 0 } else { 1 }
}

/// Where the verdict's scratch files go: under cargo's target directory, never
/// a member's own `target/` (which `git add -A` would commit into the source
/// hash), one directory per app so two apps sharing a target directory never
/// clear each other's reports.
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
    let scratch = scratch_dir(app);
    println!(
        "verdict: the fence: clippy over {} with charpente's deny-list and lint levels forced, dev and release",
        names.join(", ")
    );
    let (mut holes, clippy) = fence::check(app, &scratch).map_err(fail)?;

    clean(app).map_err(fail)?;
    let report_dir = scratch.join("sim-reports");
    clear(&report_dir).map_err(fail)?;
    let root = app.root.to_string_lossy().into_owned();
    let baseline =
        mutants::full_count_baseline(&root, &names, master_seed, &report_dir).map_err(fail)?;
    let sim = reports(app, &report_dir).map_err(fail)?;

    let (mutation, timeout_quick, timeout_full) = if baseline.green {
        let files = sources(app).map_err(fail)?;
        assert!(
            !files.is_empty(),
            "every package has a src/lib.rs or a src/main.rs"
        );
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
            out_dir: Some(scratch.join("mutants")),
        };
        let done = mutants::execute(&mopts, &[]);
        // Whatever the run did, the last mutant's build must not outlive it.
        let cleaned = clean(app);
        let done = done?;
        cleaned.map_err(fail)?;
        let two = done.first_runs.is_some();
        let o = mutants::merge(done.first, done.second, two).map_err(fail)?;
        holes.extend(holes::mutation_holes(&mutants::findings(&o), &o));
        for file in &files {
            #[allow(clippy::disallowed_methods)] // edge tooling reads the source it judged
            let text = std::fs::read_to_string(app.root.join(file)).map_err(|e| {
                fail(format!(
                    "charpente verdict: cannot read {file}, which the mutation run just judged: {e}. Fix: rerun; nothing else should edit the app meanwhile."
                ))
            })?;
            let sites = holes::functions(&text).map_err(|e| {
                fail(format!(
                    "charpente verdict: {file}: {e}, though it compiled. Fix: report it; the verdict cannot name its functions."
                ))
            })?;
            holes.extend(holes::unmutated(file, &sites, &o));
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

    identity.binaries = binaries(app).map_err(fail)?;
    let stale = holes::argue(&mut holes, &arguments);
    record::sort_holes(&mut holes);
    let mut record = Record {
        format: record::FORMAT,
        identity,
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
    untested.chain(survivor).chain(fence).chain(file).collect()
}

/// `cargo clean -p` for every judged package. Under an inherited
/// CARGO_TARGET_DIR, cargo-mutants builds each mutant into that directory, and
/// cargo's artifact hash does not vary by mutation content, so the last
/// mutant's build looks fresh to the next build of the real tree: a baseline
/// after it would run a mutant. So the verdict cleans before its baseline and
/// after its mutation run, and its baseline compiles the bytes on disk.
fn clean(app: &App) -> Result<(), String> {
    let mut args = vec!["clean"];
    for p in &app.packages {
        args.extend(["-p", &p.name]);
    }
    #[allow(clippy::disallowed_methods)] // edge tooling: cargo is a process spawn
    let out = Command::new("cargo")
        .args(&args)
        .current_dir(&app.root)
        .output()
        .map_err(|e| {
            format!(
                "charpente verdict: cannot run `cargo {}`: {e}. Fix: install the Rust toolchain.",
                args.join(" ")
            )
        })?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!(
        "charpente verdict: `cargo {}` failed in {}: {}. Fix: repair what cargo names and rerun; the baseline must not run a build an earlier mutation run left.",
        args.join(" "),
        app.root.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    ))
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
/// section: a record without it would read as nothing to report.
fn reports(app: &App, dir: &Path) -> Result<Vec<SimSection>, String> {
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
        sections.push(SimSection {
            package: p.name.clone(),
            report,
        });
    }
    Ok(sections)
}

/// Every `.rs` file under each judged package's `src/`, binaries included, as
/// `cargo package` lists it, workspace-root-relative as cargo-mutants names
/// files.
fn sources(app: &App) -> Result<Vec<String>, String> {
    let mut files = Vec::new();
    for p in &app.packages {
        let at = p.dir.strip_prefix(&app.root).unwrap_or(&p.dir);
        for f in identity::package_files(p)? {
            if f.starts_with("src") && f.extension().is_some_and(|e| e == "rs") {
                files.push(at.join(f).to_string_lossy().into_owned());
            }
        }
    }
    Ok(files)
}

/// `cargo build --release --locked --bins` over the judged packages that have
/// binaries, and each binary's sha256, so a deploy can be matched to its
/// verdict.
fn binaries(app: &App) -> Result<Vec<Binary>, String> {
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
    #[allow(clippy::disallowed_methods)] // edge tooling: the build is a process spawn
    let out = Command::new("cargo")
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
            "charpente verdict: `{command}` failed in {}: {}. Fix: repair what cargo names and rerun; the sim and clippy compiled this code, so look for a difference the release profile makes.",
            app.root.display(),
            String::from_utf8_lossy(&out.stderr).trim()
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

/// The human report: what was judged, each sim check, clippy, the mutation
/// totals, every hole with its argument or UNARGUED, and the result with each
/// reason; its last line re-checks the record.
fn human(r: &Record, out: &Path, dir: &Path) -> String {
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
    for b in &id.binaries {
        lines.push(format!(
            "  binary {}/{}: sha256 {}",
            b.package, b.name, b.sha256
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
                "  check {} {} ({} passed, {} failed, {} skipped)",
                text(&c["check"]),
                text(&c["status"]),
                text(&c["passed"]),
                text(&c["failed"]),
                text(&c["skipped"])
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
                lines.push(format!(
                    "    shrink it: charpente test --sim --dir {dir_word} --master-seed {} --filter {}",
                    text(&rep["master_seed"]),
                    text(&c["check"])
                ));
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
    } else {
        "mutation: not run, since the sim batch it would judge against is red".into()
    });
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
    match fence {
        Ok((holes, clippy)) => {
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
        "{{\"master_seed\":\"{seed}\",\"runs\":2,\"checks\":[{{\"check\":\"holds\",\"status\":\"FAILED\",\"passed\":1,\"failed\":1,\"skipped\":0}}],\"failures\":[],\"result\":\"FAILED\",\"exit\":1}}"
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
}
