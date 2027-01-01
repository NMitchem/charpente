//! The record a verdict writes: what it judged, how, every hole and whether
//! it is argued, and the one decision that makes the whole green or red.

use super::fence::{self, Clippy, Machine};
use super::holes::{self, Hole, HoleKind};
use super::identity::Identity;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// The record's shape version, its first field.
pub const FORMAT: u32 = 1;

/// Serialized in field order, `format` first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub format: u32,
    pub identity: Identity,
    /// Each cargo config outside the app's git work tree that sets a key the
    /// verdict does not allow, with those keys' names: machine state, recorded
    /// and never judged, so `--check` skips it.
    pub machine: Vec<Machine>,
    pub sim: Vec<SimSection>,
    pub clippy: Clippy,
    pub mutation: Mutation,
    pub holes: Vec<Hole>,
    pub arguments: Vec<ArgumentEntry>,
    pub wall: Wall,
    pub result: Outcome,
}

/// One package's sim batch: the JSON its `sim_tests!` harness wrote, read as
/// a JSON value, so its keys and values are the harness's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimSection {
    pub package: String,
    pub report: serde_json::Value,
}

/// The mutation run over every source file of the judged packages, or
/// `ran: false` with zeros when the baseline it would judge against was red.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mutation {
    pub ran: bool,
    pub total: u64,
    pub caught: u64,
    pub missed: u64,
    pub unviable: u64,
    pub timed_out: u64,
    pub two_passes: bool,
    /// Sorted by name.
    pub mutants: Vec<MutantOutcome>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MutantOutcome {
    pub name: String,
    /// `caught`, `missed`, `timeout` or `unviable`.
    pub outcome: String,
}

/// One `verdict.toml` entry: its table, the key it names, its why.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArgumentEntry {
    pub table: String,
    pub key: String,
    pub why: String,
}

/// The only fields two runs of one source on one seed may disagree on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Wall {
    pub baseline_secs: f64,
    pub timeout_quick: Option<String>,
    pub timeout_full: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outcome {
    pub green: bool,
    pub reasons: Vec<String>,
}

/// A hole kind as the record spells it.
pub fn word(kind: &HoleKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .expect("a hole kind serializes to its name")
}

/// Green exactly when nothing below is a reason: a sim batch ran, every batch
/// exited 0, clippy passed under the forced fence, the mutation run ran (its
/// baseline, every test of the app, was green), every hole carries a
/// non-blank argument, and `stale` (what `argue` returned) is empty.
pub fn decide(r: &Record, stale: &[String]) -> Outcome {
    let mut reasons = Vec::new();
    if r.sim.is_empty() {
        reasons.push(format!(
            "no sim_tests! harness in {}: nothing ran the app under faults",
            r.identity.packages.join(", ")
        ));
    }
    for s in r
        .sim
        .iter()
        .filter(|s| s.report["exit"].as_i64() != Some(0))
    {
        let not_ok: Vec<&serde_json::Value> = s.report["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["status"] != "ok")
            .collect();
        let first = not_ok.first().map_or_else(String::new, |c| {
            format!(
                " (first: {} {})",
                c["check"].as_str().unwrap_or("?"),
                c["status"].as_str().unwrap_or("?")
            )
        });
        reasons.push(format!(
            "sim: {}: {}, {} check(s) not ok{first}",
            s.package,
            s.report["result"].as_str().unwrap_or("no result"),
            not_ok.len()
        ));
    }
    if !r.clippy.passed {
        reasons.push(format!(
            "clippy with charpente's fence forced: {}",
            r.clippy.errors.first().map_or(
                "it failed and named no error; run the record's clippy command to see why",
                String::as_str
            )
        ));
    }
    // The mutation run's baseline is every test of the app, the sim batch among
    // them, so the reason names which part was red.
    if !r.mutation.ran && r.sim.iter().any(|s| s.report["exit"].as_i64() != Some(0)) {
        reasons.push("mutation did not run: the sim batch it would judge against is red".into());
    } else if !r.mutation.ran {
        reasons.push(format!(
            "mutation did not run: a test of {} outside the sim batch failed at the full count, and the mutation run judges against every test of the app",
            r.identity.packages.join(", ")
        ));
    }
    for h in &r.holes {
        if h.argued.as_deref().is_none_or(|why| why.trim().is_empty()) {
            // A read of fault state is closed only by the closers named here,
            // each one a `sim_tests!` app can use, so the reason names them.
            let how = match h.kind {
                HoleKind::Fence => fence::fix(&h.name).map_or(String::new(), |f| format!(": {f}")),
                HoleKind::FaultRead => {
                    ": the check reads fault state itself, so move that read into the check's require: list, or let the platform answer it (excuse_absence for an absence of an acked write, durable_refusal or boot_through_fallout for a refused boot, clock_fallout for a clock refusal, durable_jobs_or_give_up for a call that reached a remote with no durable job)".into()
                }
                _ => String::new(),
            };
            reasons.push(format!(
                "{} {}:{} {}: unargued: argue it in verdict.toml with {} and a why, or close it{how}",
                word(&h.kind),
                h.file,
                h.line,
                h.name,
                holes::entry(h)
            ));
        }
    }
    reasons.extend(stale.iter().cloned());
    Outcome {
        green: reasons.is_empty(),
        reasons,
    }
}

/// Holes in the order the record lists them, by file, line, kind and name, so
/// the order mutants or jobs finish in never moves one.
pub fn sort_holes(holes: &mut [Hole]) {
    holes.sort_by_cached_key(|h| (h.file.clone(), h.line, word(&h.kind), h.name.clone()));
}

/// `<path>.tmp`, where a record is written before it is renamed into place.
pub fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".tmp");
    PathBuf::from(name)
}

/// Writes `<path>.tmp`, then renames it to `path`, so a reader finds the old
/// record, no record, or the whole new one, never part of one.
pub fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let tmp = tmp_path(path);
    let parent = path.parent().unwrap_or(Path::new("."));
    // Edge tooling writes the record it reports (DESIGN.md §1).
    #[allow(clippy::disallowed_methods)]
    std::fs::create_dir_all(parent)
        .and_then(|()| std::fs::write(&tmp, text))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            #[allow(clippy::disallowed_methods)] // a half-written temp file is never left behind
            let _ = std::fs::remove_file(&tmp);
            format!(
                "charpente verdict: cannot write the record to {}: {e}. Fix: make {} a writable directory, or pass --out a path in one.",
                path.display(),
                parent.display()
            )
        })
}

/// Removes the record at `path` and any temp file a dead run left beside it,
/// so a run that stops before writing leaves no record to be read as its own.
/// A file at `path` that is not a record is refused and kept.
pub fn remove(path: &Path) -> Result<(), String> {
    // Only a record is ever deleted: `--out verdict.toml` or `--out src/lib.rs`
    // must not cost the file it names.
    #[allow(clippy::disallowed_methods)] // edge tooling reads what it would delete
    match std::fs::read(path) {
        Ok(bytes) => {
            let is_record = serde_json::from_slice::<serde_json::Value>(&bytes)
                .is_ok_and(|v| v.as_object().is_some_and(|o| o.contains_key("format")));
            if !is_record {
                return Err(format!(
                    "charpente verdict: --out {} exists and is not a verdict record (a JSON object with a \"format\" field), and a run deletes its --out first. Fix: pass --out a new path, or an earlier record's.",
                    path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!(
                "charpente verdict: cannot read --out {} to check it is an earlier record before deleting it: {e}. Fix: pass --out a new path, or an earlier record's.",
                path.display()
            ));
        }
    }
    for p in [path.to_path_buf(), tmp_path(path)] {
        // Edge tooling deletes the record it is about to replace (DESIGN.md §1).
        #[allow(clippy::disallowed_methods)]
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(format!(
                    "charpente verdict: cannot remove the earlier record {}: {e}, and a run that stopped would leave it to be read as this run's. Fix: remove it by hand, or pass --out another path.",
                    p.display()
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::verdict::identity::Binary;
    use serde_json::json;

    fn hole(kind: HoleKind, file: &str, line: u32, name: &str, argued: Option<&str>) -> Hole {
        Hole {
            kind,
            file: file.into(),
            line,
            name: name.into(),
            argued: argued.map(str::to_string),
        }
    }

    fn check(name: &str, status: &str) -> serde_json::Value {
        json!({ "check": name, "status": status, "passed": 1, "failed": 0, "skipped": 0 })
    }

    /// A record every rule holds for: one green batch, clippy clean, the
    /// mutation run ran, and its one hole argued.
    pub(crate) fn green() -> Record {
        Record {
            format: FORMAT,
            identity: Identity {
                charpente: "0.7.0".into(),
                rustc_release: "1.99.0".into(),
                rustc_commit: "c".repeat(40),
                host: "aarch64-apple-darwin".into(),
                cargo: "cargo 1.99.0".into(),
                packages: vec!["app".into()],
                source: "sha256:s".into(),
                lock: "sha256:l".into(),
                checks: "sha256:c".into(),
                arguments: Some("sha256:a".into()),
                platform: None,
                commit: "d".repeat(40),
                master_seed: "0x1".into(),
                binaries: vec![Binary {
                    package: "app".into(),
                    name: "app".into(),
                    sha256: "b".repeat(64),
                }],
            },
            machine: Vec::new(),
            sim: vec![SimSection {
                package: "app".into(),
                report: json!({ "master_seed": "0x1", "checks": [check("c", "ok")], "result": "ok", "exit": 0 }),
            }],
            clippy: Clippy {
                passed: true,
                command: "cargo clippy".into(),
                errors: Vec::new(),
            },
            mutation: Mutation {
                ran: true,
                total: 2,
                caught: 1,
                missed: 1,
                unviable: 0,
                timed_out: 0,
                two_passes: true,
                mutants: vec![
                    MutantOutcome {
                        name: "src/lib.rs:3:5: replace f -> u32 with 0".into(),
                        outcome: "caught".into(),
                    },
                    MutantOutcome {
                        name: "src/main.rs:2:5: replace main with ()".into(),
                        outcome: "missed".into(),
                    },
                ],
            },
            holes: vec![hole(
                HoleKind::Survivor,
                "src/main.rs",
                2,
                "src/main.rs:2:5: replace main with ()",
                Some("starts the server"),
            )],
            arguments: vec![ArgumentEntry {
                table: "file".into(),
                key: "src/main.rs".into(),
                why: "starts the server".into(),
            }],
            wall: Wall {
                baseline_secs: 1.5,
                timeout_quick: Some("10".into()),
                timeout_full: Some("20".into()),
            },
            result: Outcome {
                green: false,
                reasons: Vec::new(),
            },
        }
    }

    #[test]
    fn decide_is_green_only_when_every_rule_holds() {
        assert_eq!(
            decide(&green(), &[]),
            Outcome {
                green: true,
                reasons: Vec::new()
            }
        );
        // O2: each kind's reason names the entry that argues it, as `argue` matches it.
        let unargued = |entry: &str| {
            format!("unargued: argue it in verdict.toml with {entry} and a why, or close it")
        };
        let failed = json!({ "checks": [check("a", "ok"), check("b", "FAILED"), check("c", "FAILED")], "result": "FAILED", "exit": 1 });
        let untested = json!({ "checks": [check("a", "ok"), check("u", "untested")], "result": "FAILED", "exit": 1 });
        type Break = Box<dyn Fn(&mut Record)>;
        let broken: Vec<(&str, Break, Vec<String>)> = vec![
            (
                "a failed sim report",
                Box::new(move |r| r.sim[0].report = failed.clone()),
                vec!["sim: app: FAILED, 2 check(s) not ok (first: b FAILED)".into()],
            ),
            (
                "an untested check, exit 1",
                Box::new(move |r| r.sim[0].report = untested.clone()),
                vec!["sim: app: FAILED, 1 check(s) not ok (first: u untested)".into()],
            ),
            (
                "no sim sections",
                Box::new(|r| {
                    r.sim.clear();
                    r.identity.packages = vec!["app".into(), "app-core".into()];
                }),
                vec!["no sim_tests! harness in app, app-core: nothing ran the app under faults".into()],
            ),
            (
                "clippy failed",
                Box::new(|r| {
                    r.clippy.passed = false;
                    r.clippy.errors = vec!["src/lib.rs:9: mismatched types".into(), "src/lib.rs:12: x".into()];
                }),
                vec!["clippy with charpente's fence forced: src/lib.rs:9: mismatched types".into()],
            ),
            (
                "mutation not run, with the sim batch red",
                Box::new(move |r| {
                    r.sim[0].report = json!({ "checks": [check("b", "FAILED")], "result": "FAILED", "exit": 1 });
                    r.mutation.ran = false;
                }),
                vec![
                    "sim: app: FAILED, 1 check(s) not ok (first: b FAILED)".into(),
                    "mutation did not run: the sim batch it would judge against is red".into(),
                ],
            ),
            (
                "mutation not run, with every sim batch green",
                Box::new(|r| r.mutation.ran = false),
                vec!["mutation did not run: a test of app outside the sim batch failed at the full count, and the mutation run judges against every test of the app".into()],
            ),
            (
                "an unargued survivor",
                Box::new(|r| r.holes.push(hole(HoleKind::Survivor, "src/a.rs", 3, "src/a.rs:3:5: replace f with ()", None))),
                vec![format!(
                    "survivor src/a.rs:3 src/a.rs:3:5: replace f with (): {}",
                    unargued(r#"[[survivor]] mutant = "src/a.rs:3:5: replace f with ()""#)
                )],
            ),
            (
                "an unargued timeout",
                Box::new(|r| r.holes.push(hole(HoleKind::TimedOut, "src/a.rs", 4, "src/a.rs:4:9: replace < with <=", None))),
                vec![format!(
                    "timedout src/a.rs:4 src/a.rs:4:9: replace < with <=: {}",
                    unargued(r#"[[survivor]] mutant = "src/a.rs:4:9: replace < with <=""#)
                )],
            ),
            (
                "an unargued untested function",
                Box::new(|r| r.holes.push(hole(HoleKind::Untested, "src/a.rs", 7, "build_app", None))),
                vec![format!(
                    "untested src/a.rs:7 build_app: {}",
                    unargued(r#"[[untested]] function = "src/a.rs: build_app""#)
                )],
            ),
            (
                "an unargued unmutated function",
                Box::new(|r| r.holes.push(hole(HoleKind::Unmutated, "src/a.rs", 9, "Note::new", None))),
                vec![format!(
                    "unmutated src/a.rs:9 Note::new: {}",
                    unargued(r#"[[untested]] function = "src/a.rs: Note::new""#)
                )],
            ),
            (
                "an unargued fence hole",
                Box::new(|r| r.holes.push(hole(HoleKind::Fence, ".cargo/config.toml", 0, "build.rustc-wrapper", None))),
                vec![format!(
                    "fence .cargo/config.toml:0 build.rustc-wrapper: {}",
                    unargued(r#"[[fence]] at = ".cargo/config.toml""#)
                )],
            ),
            (
                "an unargued use of what the deny-list names",
                Box::new(|r| r.holes.push(hole(HoleKind::Fence, "src/a.rs", 5, "std::env::var", None))),
                vec![format!(
                    "fence src/a.rs:5 std::env::var: {}: ambient environment — read it at the edge (main.rs) and pass the value in (DESIGN.md §1)",
                    unargued(r#"[[fence]] at = "src/a.rs""#)
                )],
            ),
            (
                "an unargued use of unsafe",
                Box::new(|r| r.holes.push(hole(HoleKind::Fence, "src/a.rs", 6, "unsafe code: usage of an `unsafe` block", None))),
                vec![format!(
                    "fence src/a.rs:6 unsafe code: usage of an `unsafe` block: {}: unsafe code reaches the machine with no name the deny-list could hold, so write it in safe Rust",
                    unargued(r#"[[fence]] at = "src/a.rs""#)
                )],
            ),
            (
                "an unargued proc-macro crate",
                Box::new(|r| r.holes.push(hole(HoleKind::Fence, "stamp/src/lib.rs", 0, fence::PROC_MACRO, None))),
                vec![format!(
                    "fence stamp/src/lib.rs:0 proc-macro crate, whose code runs inside the compiler while the app builds: {}: a proc macro can change what any crate of the build is compiled from, so use macro_rules!, or a published macro crate that Cargo.lock pins",
                    unargued(r#"[[fence]] at = "stamp/src/lib.rs""#)
                )],
            ),
            (
                "an unargued read of fault state",
                Box::new(|r| r.holes.push(hole(HoleKind::FaultRead, "app", 0, "reads_coverage", None))),
                vec![format!(
                    "faultread app:0 reads_coverage: {}: the check reads fault state itself, so move that read into the check's require: list, or let the platform answer it (excuse_absence for an absence of an acked write, durable_refusal or boot_through_fallout for a refused boot, clock_fallout for a clock refusal, durable_jobs_or_give_up for a call that reached a remote with no durable job)",
                    unargued(r#"[[fault_read]] check = "reads_coverage""#)
                )],
            ),
            (
                "a hole argued with a blank why",
                Box::new(|r| r.holes[0].argued = Some(" \t".into())),
                vec![format!(
                    "survivor src/main.rs:2 src/main.rs:2:5: replace main with (): {}",
                    unargued(r#"[[survivor]] mutant = "src/main.rs:2:5: replace main with ()""#)
                )],
            ),
        ];
        for (what, brk, want) in broken {
            let mut r = green();
            brk(&mut r);
            assert_eq!(
                decide(&r, &[]),
                Outcome {
                    green: false,
                    reasons: want
                },
                "{what}"
            );
        }
        let stale = "verdict.toml: [[survivor]] \"m\" argues a hole this run did not find: delete the entry".to_string();
        assert_eq!(
            decide(&green(), std::slice::from_ref(&stale)),
            Outcome {
                green: false,
                reasons: vec![stale]
            }
        );
    }

    #[test]
    fn every_reason_is_given_in_order_when_every_rule_breaks() {
        let mut r = green();
        r.sim[0].report =
            json!({ "checks": [check("b", "FAILED")], "result": "FAILED", "exit": 1 });
        r.sim.push(SimSection {
            package: "app-core".into(),
            report: json!({ "checks": [check("u", "untested")], "result": "nothing tested", "exit": 1 }),
        });
        r.clippy.passed = false;
        r.clippy.errors = vec!["src/lib.rs:9: mismatched types".into()];
        r.mutation.ran = false;
        r.holes[0].argued = None;
        assert_eq!(
            decide(&r, &["stale".to_string()]).reasons,
            [
                "sim: app: FAILED, 1 check(s) not ok (first: b FAILED)",
                "sim: app-core: nothing tested, 1 check(s) not ok (first: u untested)",
                "clippy with charpente's fence forced: src/lib.rs:9: mismatched types",
                "mutation did not run: the sim batch it would judge against is red",
                r#"survivor src/main.rs:2 src/main.rs:2:5: replace main with (): unargued: argue it in verdict.toml with [[survivor]] mutant = "src/main.rs:2:5: replace main with ()" and a why, or close it"#,
                "stale",
            ]
        );
    }

    #[test]
    fn an_argued_hole_is_not_a_reason_and_still_appears_in_the_record() {
        let r = green();
        assert!(decide(&r, &[]).green);
        let text = serde_json::to_string_pretty(&r).unwrap();
        assert!(
            text.starts_with("{\n  \"format\": 1,\n  \"identity\": {"),
            "{text}"
        );
        let keys: Vec<String> = serde_json::from_str::<serde_json::Value>(&text)
            .unwrap()
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        let order: Vec<usize> = [
            "format",
            "identity",
            "machine",
            "sim",
            "clippy",
            "mutation",
            "holes",
            "arguments",
            "wall",
            "result",
        ]
        .iter()
        .map(|k| {
            text.find(&format!("\n  \"{k}\": "))
                .unwrap_or_else(|| panic!("{k} in {text}"))
        })
        .collect();
        assert_eq!(keys.len(), order.len(), "{keys:?}");
        let sorted = {
            let mut s = order.clone();
            s.sort();
            s
        };
        assert_eq!(order, sorted, "fields in record order");
        let back: Record = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
        let hole = &back.holes[0];
        assert_eq!(
            (hole.kind.clone(), hole.argued.as_deref()),
            (HoleKind::Survivor, Some("starts the server"))
        );
        assert_eq!(back.arguments[0].key, "src/main.rs");
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding reads and writes a scratch record
    fn a_record_is_written_whole_or_not_at_all() {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-write-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("nested/verdict.json");
        write_atomically(&path, "{\"format\":1}\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{\"format\":1}\n");
        write_atomically(&path, "{\"format\":1,\"x\":2}\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "{\"format\":1,\"x\":2}\n"
        );
        assert!(!tmp_path(&path).exists(), "no temp file is left");
        // A parent that is a file: nothing is written, and the error names the site and the fix.
        std::fs::write(dir.join("file"), "").unwrap();
        let blocked = dir.join("file/verdict.json");
        let err = write_atomically(&blocked, "{}").unwrap_err();
        for want in ["cannot write the record to", "file/verdict.json", "Fix:"] {
            assert!(err.contains(want), "{err}");
        }
        assert!(!tmp_path(&blocked).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// R40: only a verdict record (a JSON object with a `format` field) is
    /// ever removed; any other file at the path is refused by name and kept.
    #[test]
    #[allow(clippy::disallowed_methods)] // test scaffolding writes the files it guards
    fn a_file_that_is_not_a_record_is_never_removed() {
        let dir =
            std::env::temp_dir().join(format!("charpente-verdict-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [
            ("verdict.toml", "[[file]]\npath = \"src/main.rs\"\n"),
            ("lib.rs", "pub fn one() {}\n"),
            ("object.json", "{\"result\": {\"green\": true}}\n"),
            ("array.json", "[{\"format\": 1}]\n"),
            ("empty.json", ""),
        ] {
            let path = dir.join(name);
            std::fs::write(&path, text).unwrap();
            let err = remove(&path).unwrap_err();
            for want in [
                &format!(
                    "charpente verdict: --out {} exists and is not a verdict record",
                    path.display()
                ),
                "Fix: pass --out a new path, or an earlier record's",
            ] {
                assert!(err.contains(want), "{name}: {want}: {err}");
            }
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "{name} is kept"
            );
        }
        let record = dir.join("verdict.json");
        std::fs::write(&record, "{\"format\": 1}\n").unwrap();
        std::fs::write(tmp_path(&record), "{").unwrap();
        remove(&record).unwrap();
        assert!(!record.exists() && !tmp_path(&record).exists());
        remove(&record).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
