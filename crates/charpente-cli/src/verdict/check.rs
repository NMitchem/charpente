//! `charpente verdict --check FILE`: what a re-run of a record on its seed may
//! and may not disagree with (spec §8).

use super::holes::HoleKind;
use super::identity::Identity;
use super::record::{MutantOutcome, Record};
use std::collections::BTreeMap;

#[derive(Debug, PartialEq)]
pub enum Comparison {
    Same,
    Differs(Vec<String>),
    TooSlow(Vec<String>),
}

/// The first identity field that differs, refused with the fix. `host`,
/// `master_seed` and `binaries` are never compared: the seed is the one the
/// re-run was given, and the other two are what a different machine changes.
pub fn compare_identity(recorded: &Identity, now: &Identity) -> Result<(), String> {
    let arguments = |i: &Identity| i.arguments.clone().unwrap_or_else(|| "absent".into());
    let fields = [
        (
            "charpente",
            recorded.charpente.clone(),
            now.charpente.clone(),
        ),
        (
            "rustc_release",
            recorded.rustc_release.clone(),
            now.rustc_release.clone(),
        ),
        (
            "rustc_commit",
            recorded.rustc_commit.clone(),
            now.rustc_commit.clone(),
        ),
        ("cargo", recorded.cargo.clone(), now.cargo.clone()),
        (
            "packages",
            recorded.packages.join(", "),
            now.packages.join(", "),
        ),
        ("source", recorded.source.clone(), now.source.clone()),
        ("lock", recorded.lock.clone(), now.lock.clone()),
        ("checks", recorded.checks.clone(), now.checks.clone()),
        ("arguments", arguments(recorded), arguments(now)),
    ];
    match fields.iter().find(|(_, a, b)| a != b) {
        None => Ok(()),
        Some((field, a, b)) => Err(format!(
            "charpente verdict: --check: the record's {field} is {a}, this checkout's is {b}: a re-check judges the same code, so check out the commit the record names ({}, or rebuild with its toolchain)",
            recorded.commit
        )),
    }
}

/// Binaries whose hash differs, as notes: rebuilt binaries are not
/// bit-reproducible across machines, so a difference is shown and never judged.
pub fn binary_notes(recorded: &Identity, now: &Identity) -> Vec<String> {
    let mut notes = Vec::new();
    for b in &recorded.binaries {
        let same_name = |n: &&super::identity::Binary| n.package == b.package && n.name == b.name;
        match now.binaries.iter().find(same_name) {
            Some(n) if n.sha256 == b.sha256 => {}
            Some(n) => notes.push(format!(
                "note: binary {}/{} hashes {} here and {} in the record (not a difference: builds are not compared)",
                b.package, b.name, n.sha256, b.sha256
            )),
            None => notes.push(format!(
                "note: binary {}/{} is in the record and not built here (not a difference)",
                b.package, b.name
            )),
        }
    }
    notes
}

/// The record's fields no two runs of one source on one seed need agree on:
/// `wall`, the machine (`host`), the built binaries, `commit` (where to find
/// the source; the source hash is the comparison) and clippy's `command`,
/// which holds an absolute path.
fn comparable(r: &Record) -> serde_json::Value {
    let mut v = serde_json::to_value(r).expect("a record serializes");
    let o = v.as_object_mut().expect("a record is an object");
    o.remove("wall");
    for k in ["host", "binaries", "commit"] {
        o["identity"]
            .as_object_mut()
            .expect("identity is an object")
            .remove(k);
    }
    o["clippy"]
        .as_object_mut()
        .expect("clippy is an object")
        .remove("command");
    v
}

/// Every section that differs, named, in the record's field order: a changed
/// mutant by name, any other key of `mutation` by key, a package's sim batch
/// by package, the rest by section. A field no one listed is still compared.
fn differences(recorded: &Record, now: &Record) -> Vec<String> {
    let (a, b) = (comparable(recorded), comparable(now));
    let (a, b) = (a.as_object().unwrap(), b.as_object().unwrap());
    let mut out = Vec::new();
    const ORDER: [&str; 8] = [
        "format",
        "identity",
        "sim",
        "clippy",
        "mutation",
        "holes",
        "arguments",
        "result",
    ];
    let mut keys: Vec<&str> = ORDER.to_vec();
    keys.extend(
        a.keys()
            .chain(b.keys())
            .map(String::as_str)
            .filter(|k| !ORDER.contains(k)),
    );
    for key in keys {
        let null = serde_json::Value::Null;
        let (x, y) = (a.get(key).unwrap_or(&null), b.get(key).unwrap_or(&null));
        if x == y {
            continue;
        }
        match key {
            "sim" => {
                for s in &recorded.sim {
                    if now.sim.iter().find(|n| n.package == s.package) != Some(s) {
                        out.push(format!("sim: {}", s.package));
                    }
                }
                for s in now
                    .sim
                    .iter()
                    .filter(|n| !recorded.sim.iter().any(|s| s.package == n.package))
                {
                    out.push(format!("sim: {}", s.package));
                }
            }
            "mutation" => {
                let (x, y) = (x.as_object().unwrap(), y.as_object().unwrap());
                for k in x.keys().filter(|k| *k != "mutants" && x[*k] != y[*k]) {
                    out.push(format!(
                        "mutation: {k} is {} in the record and {} here",
                        x[k], y[k]
                    ));
                }
                let index = |m: &[MutantOutcome]| -> BTreeMap<String, String> {
                    m.iter()
                        .map(|m| (m.name.clone(), m.outcome.clone()))
                        .collect()
                };
                let (was, is) = (
                    index(&recorded.mutation.mutants),
                    index(&now.mutation.mutants),
                );
                let names: std::collections::BTreeSet<&String> =
                    was.keys().chain(is.keys()).collect();
                for name in names {
                    let a = was.get(name).map_or("absent", String::as_str);
                    let b = is.get(name).map_or("absent", String::as_str);
                    if a != b {
                        out.push(format!("mutation: {name} {a} -> {b}"));
                    }
                }
                if recorded.mutation.mutants.len() != was.len()
                    || now.mutation.mutants.len() != is.len()
                {
                    out.push("mutation: a mutant is listed twice".into());
                }
            }
            other => out.push(other.to_string()),
        }
    }
    out
}

/// Same, or what differs. A mutant the record has `caught` or `missed` that
/// timed out here is too slow, not different, when that is all: the counters it
/// moves, its survivor or timed-out hole and the reasons that hole gives are
/// what a timeout implies, so they are set aside, and anything else that differs
/// is a difference. The identity was judged by `compare_identity` before the
/// re-run started.
pub fn compare(recorded: &Record, now: &Record) -> Comparison {
    let was: BTreeMap<&str, &str> = recorded
        .mutation
        .mutants
        .iter()
        .map(|m| (m.name.as_str(), m.outcome.as_str()))
        .collect();
    let slow: Vec<(String, String)> = now
        .mutation
        .mutants
        .iter()
        .filter(|m| m.outcome == "timeout")
        .filter_map(|m| match was.get(m.name.as_str()) {
            Some(&a @ ("caught" | "missed")) => Some((m.name.clone(), a.to_string())),
            _ => None,
        })
        .collect();
    if slow.is_empty() {
        let d = differences(recorded, now);
        return if d.is_empty() {
            Comparison::Same
        } else {
            Comparison::Differs(d)
        };
    }

    // The record as this run would have written it had only those mutants
    // timed out.
    let slow_name = |n: &str| slow.iter().any(|(s, _)| s == n);
    let mut expected = recorded.clone();
    for m in &mut expected.mutation.mutants {
        if slow_name(&m.name) {
            m.outcome = "timeout".into();
        }
    }
    for (_, outcome) in &slow {
        let counter = if outcome == "caught" {
            &mut expected.mutation.caught
        } else {
            &mut expected.mutation.missed
        };
        *counter = counter.saturating_sub(1);
        expected.mutation.timed_out += 1;
    }
    let implied = |h: &super::holes::Hole| {
        matches!(h.kind, HoleKind::Survivor | HoleKind::TimedOut) && slow_name(&h.name)
    };
    let mut now_cmp = now.clone();
    expected.holes.retain(|h| !implied(h));
    now_cmp.holes.retain(|h| !implied(h));
    let moved: Vec<&String> = recorded
        .result
        .reasons
        .iter()
        .filter(|r| !now.result.reasons.contains(r))
        .chain(
            now.result
                .reasons
                .iter()
                .filter(|r| !recorded.result.reasons.contains(r)),
        )
        .collect();
    if moved
        .iter()
        .all(|r| slow.iter().any(|(s, _)| r.contains(s.as_str())))
    {
        expected.result = now.result.clone();
    }
    let d = differences(&expected, &now_cmp);
    if !d.is_empty() {
        return Comparison::Differs(d);
    }

    let timeout = |r: &Record| {
        r.wall
            .timeout_full
            .as_deref()
            .and_then(|t| t.parse::<f64>().ok())
    };
    let rerun = match (timeout(recorded), timeout(now)) {
        (None, None) => format!("{}", (now.wall.baseline_secs * 10.0).ceil()),
        (a, b) => format!("{}", a.into_iter().chain(b).fold(0.0, f64::max) * 2.0),
    };
    Comparison::TooSlow(
        slow.into_iter()
            .map(|(name, outcome)| {
                format!(
                    "{name} timed out here and was {outcome} in the record: this machine is too slow for the derived timeout; rerun with --timeout {rerun}"
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verdict::holes::Hole;
    use crate::verdict::record::{self, tests::green};

    #[test]
    fn each_identity_field_that_must_match_is_named() {
        let base = green().identity;
        type Edit = (&'static str, fn(&mut Identity));
        let edits: [Edit; 9] = [
            ("charpente", |i| i.charpente = "9".into()),
            ("rustc_release", |i| i.rustc_release = "9".into()),
            ("rustc_commit", |i| i.rustc_commit = "9".into()),
            ("cargo", |i| i.cargo = "9".into()),
            ("packages", |i| i.packages = vec!["other".into()]),
            ("source", |i| i.source = "9".into()),
            ("lock", |i| i.lock = "9".into()),
            ("checks", |i| i.checks = "9".into()),
            ("arguments", |i| i.arguments = None),
        ];
        for (field, edit) in edits {
            let mut now = base.clone();
            edit(&mut now);
            let e = compare_identity(&base, &now).unwrap_err();
            assert!(
                e.contains(&format!("--check: the record's {field} is ")),
                "{field}: {e}"
            );
            assert!(e.contains("check out the commit the record names"), "{e}");
        }
        let mut now = base.clone();
        now.host = "other".into();
        now.master_seed = "0x2".into();
        now.binaries.clear();
        assert_eq!(compare_identity(&base, &now), Ok(()));
    }

    /// `rec` as a slower machine would record it: mutant `i` timed out, so its
    /// counter moves, its survivor hole (if any) becomes an unargued timed-out
    /// one, and `decide` gives the result.
    fn slowed(rec: &Record, i: usize) -> Record {
        let mut now = rec.clone();
        let m = &mut now.mutation.mutants[i];
        let was = std::mem::replace(&mut m.outcome, "timeout".into());
        let name = m.name.clone();
        match was.as_str() {
            "caught" => now.mutation.caught -= 1,
            _ => now.mutation.missed -= 1,
        }
        now.mutation.timed_out += 1;
        now.holes.retain(|h| h.name != name);
        let (file, line) = name
            .split_once(':')
            .map(|(f, r)| (f, r.split(':').next().unwrap()))
            .unwrap();
        now.holes.push(Hole {
            kind: HoleKind::TimedOut,
            file: file.into(),
            line: line.parse().unwrap(),
            name,
            argued: None,
        });
        record::sort_holes(&mut now.holes);
        now.result = record::decide(&now, &[]);
        now
    }

    #[test]
    fn a_timeout_where_the_record_has_a_result_is_too_slow_not_a_difference() {
        let mut rec = green();
        rec.result = record::decide(&rec, &[]);
        assert!(rec.result.green);
        for (i, was) in ["caught", "missed"].into_iter().enumerate() {
            let now = slowed(&rec, i);
            assert_eq!(rec.mutation.mutants[i].outcome, was);
            assert!(
                !now.result.green,
                "{was}: the timeout turned the result red"
            );
            let name = &rec.mutation.mutants[i].name;
            assert_eq!(
                compare(&rec, &now),
                Comparison::TooSlow(vec![format!(
                    "{name} timed out here and was {was} in the record: this machine is too slow for the derived timeout; rerun with --timeout 40"
                )]),
                "{was}"
            );
            // What a timeout does not imply still shows.
            let mut other = now.clone();
            other.clippy.passed = false;
            assert_eq!(
                compare(&rec, &other),
                Comparison::Differs(vec!["clippy".into()])
            );
            let mut other = now.clone();
            other.result.reasons.push("something else".into());
            assert_eq!(
                compare(&rec, &other),
                Comparison::Differs(vec!["result".into()])
            );
            let mut other = now.clone();
            other.mutation.timed_out += 1;
            assert!(matches!(compare(&rec, &other), Comparison::Differs(_)));
        }
    }

    #[test]
    fn every_part_of_a_record_outside_the_exempt_list_is_compared() {
        let rec = green();
        type Edit = (&'static str, fn(&mut Record));
        let edits: [Edit; 9] = [
            ("arguments", |r| {
                r.arguments[0].why = "another reason".into()
            }),
            ("mutation: total", |r| r.mutation.total = 12),
            ("mutation: caught", |r| r.mutation.caught = 12),
            ("mutation: two_passes", |r| r.mutation.two_passes = false),
            ("format", |r| r.format = 2),
            ("holes", |r| r.holes[0].argued = None),
            ("holes", |r| r.holes.push(r.holes[0].clone())),
            ("identity", |r| r.identity.source = "sha256:other".into()),
            ("clippy", |r| r.clippy.errors.push("src/lib.rs:1: x".into())),
        ];
        for (section, edit) in edits {
            let mut now = rec.clone();
            edit(&mut now);
            match compare(&rec, &now) {
                Comparison::Differs(d) => {
                    assert!(d.iter().any(|x| x.starts_with(section)), "{section}: {d:?}")
                }
                other => panic!("{section}: {other:?}"),
            }
        }
    }

    #[test]
    fn the_timeout_advice_always_names_a_number() {
        let rec = green();
        let advice = |rec: &Record, now: &Record| match compare(rec, now) {
            Comparison::TooSlow(v) => v[0].rsplit("--timeout ").next().unwrap().to_string(),
            other => panic!("{other:?}"),
        };
        // The record's own timeout, none passed here: twice it.
        let mut now = slowed(&rec, 0);
        now.wall.timeout_full = None;
        assert_eq!(advice(&rec, &now), "40");
        // This run's own is larger: twice that, so following the advice moves on.
        let mut now = slowed(&rec, 0);
        now.wall.timeout_full = Some("50".into());
        assert_eq!(advice(&rec, &now), "100");
        // Neither run was given one: ten times this run's baseline, rounded up.
        let mut rec = green();
        rec.wall.timeout_full = None;
        let mut now = slowed(&rec, 0);
        now.wall.timeout_full = None;
        now.wall.baseline_secs = 2.04;
        assert_eq!(advice(&rec, &now), "21");
    }

    #[test]
    fn a_changed_outcome_is_a_difference_naming_the_mutant() {
        let rec = green();
        let mut now = rec.clone();
        now.mutation.mutants[1].outcome = "caught".into();
        let name = &rec.mutation.mutants[1].name;
        assert_eq!(
            compare(&rec, &now),
            Comparison::Differs(vec![format!("mutation: {name} missed -> caught")])
        );
        let mut now = rec.clone();
        now.sim[0].report["result"] = "FAILED".into();
        now.result.green = true;
        assert_eq!(
            compare(&rec, &now),
            Comparison::Differs(vec!["sim: app".into(), "result".into()])
        );
    }

    #[test]
    fn wall_never_differs() {
        let rec = green();
        let mut now = rec.clone();
        now.wall.baseline_secs = 99.0;
        now.wall.timeout_quick = None;
        now.wall.timeout_full = Some("1".into());
        now.clippy.command = "/elsewhere/cargo clippy".into();
        now.identity.binaries.clear();
        assert_eq!(compare(&rec, &now), Comparison::Same);
        assert_eq!(binary_notes(&rec.identity, &now.identity).len(), 1);
    }
}
