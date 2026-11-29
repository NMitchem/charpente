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
            "charpente verdict: --check: the record's {field} is {a}, this checkout's is {b}: a re-check judges the same code, so check out the commit the record names (or rebuild with its toolchain)"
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

/// `wall` and `identity` are not compared here; `compare_identity` judged the
/// identity before the re-run started.
pub fn compare(recorded: &Record, now: &Record) -> Comparison {
    let mut other = Vec::new();
    for s in &recorded.sim {
        if now.sim.iter().find(|n| n.package == s.package) != Some(s) {
            other.push(format!("sim: {}", s.package));
        }
    }
    for s in now
        .sim
        .iter()
        .filter(|n| !recorded.sim.iter().any(|s| s.package == n.package))
    {
        other.push(format!("sim: {}", s.package));
    }
    // Never `clippy.command`: it holds an absolute path of the machine that ran it.
    if recorded.clippy.passed != now.clippy.passed || recorded.clippy.errors != now.clippy.errors {
        other.push("clippy".into());
    }

    let mut mutation = Vec::new();
    let mut slow = Vec::new();
    if recorded.mutation.ran != now.mutation.ran {
        mutation.push(format!(
            "mutation: ran {} -> {}",
            recorded.mutation.ran, now.mutation.ran
        ));
    }
    let index = |m: &[MutantOutcome]| -> BTreeMap<String, String> {
        m.iter()
            .map(|x| (x.name.clone(), x.outcome.clone()))
            .collect()
    };
    let (was, is) = (
        index(&recorded.mutation.mutants),
        index(&now.mutation.mutants),
    );
    let names: std::collections::BTreeSet<&String> = was.keys().chain(is.keys()).collect();
    for name in names {
        let a = was.get(name).map_or("absent", String::as_str);
        let b = is.get(name).map_or("absent", String::as_str);
        if a == b {
            continue;
        }
        if b == "timeout" && matches!(a, "caught" | "missed") {
            slow.push((name.clone(), a.to_string()));
        } else {
            mutation.push(format!("mutation: {name} {a} -> {b}"));
        }
    }

    // A mutant that timed out here and was judged there moves a hole (its
    // survivor hole goes, a timed-out one comes) and the verdict's reasons
    // with it; those moves are the timeout's, so they are not differences.
    let slow_names: Vec<&str> = slow.iter().map(|(n, _)| n.as_str()).collect();
    let hole_moved = |h: &super::holes::Hole| {
        !(matches!(h.kind, HoleKind::Survivor | HoleKind::TimedOut)
            && slow_names.contains(&h.name.as_str()))
    };
    let holes_differ = recorded
        .holes
        .iter()
        .any(|h| !now.holes.contains(h) && hole_moved(h))
        || now
            .holes
            .iter()
            .any(|h| !recorded.holes.contains(h) && hole_moved(h));
    if holes_differ {
        other.push("holes".into());
    }
    other.extend(mutation);
    if slow.is_empty() && recorded.result != now.result {
        other.push("result".into());
    }

    if !other.is_empty() {
        return Comparison::Differs(other);
    }
    if slow.is_empty() {
        return Comparison::Same;
    }
    let rerun = recorded
        .wall
        .timeout_full
        .as_deref()
        .and_then(|t| t.parse::<f64>().ok())
        .map_or("a larger value".to_string(), |t| format!("{}", t * 2.0));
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
    use crate::verdict::record::tests::green;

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

    #[test]
    fn a_timeout_where_the_record_has_a_result_is_too_slow_not_a_difference() {
        let rec = green();
        for (i, was) in ["caught", "missed"].into_iter().enumerate() {
            let mut now = rec.clone();
            now.mutation.mutants[i].outcome = "timeout".into();
            let name = rec.mutation.mutants[i].name.clone();
            assert_eq!(rec.mutation.mutants[i].outcome, was);
            assert_eq!(
                compare(&rec, &now),
                Comparison::TooSlow(vec![format!(
                    "{name} timed out here and was {was} in the record: this machine is too slow for the derived timeout; rerun with --timeout 40"
                )])
            );
        }
        // Its other differences still show.
        let mut now = rec.clone();
        now.mutation.mutants[0].outcome = "timeout".into();
        now.clippy.passed = false;
        assert_eq!(
            compare(&rec, &now),
            Comparison::Differs(vec!["clippy".into()])
        );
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
