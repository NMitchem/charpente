//! `charpente verdict --check FILE`: what a re-run of a record on its seed may
//! and may not disagree with (spec §8).

use super::holes::HoleKind;
use super::identity::Identity;
use super::record::Record;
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
    let platform = |i: &Identity| {
        i.platform
            .clone()
            .unwrap_or_else(|| "absent (from the registry)".into())
    };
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
        ("platform", platform(recorded), platform(now)),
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

/// `record` without the fields no two runs of one source on one seed need agree
/// on: `wall`, the machine (`host`, and the cargo configs outside the app,
/// `machine`), the built binaries, `commit` (where to find the source; the
/// source hash is the comparison) and clippy's `command`, which holds an
/// absolute path. Everything else stays, in order, with its duplicates and any
/// key this charpente's `Record` does not know.
fn comparable(record: &serde_json::Value) -> serde_json::Value {
    let mut v = record.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("wall");
        o.remove("machine");
        for (section, keys) in [
            ("identity", &["host", "binaries", "commit"][..]),
            ("clippy", &["command"][..]),
        ] {
            if let Some(inner) = o.get_mut(section).and_then(|s| s.as_object_mut()) {
                for k in keys {
                    inner.remove(*k);
                }
            }
        }
    }
    v
}

/// A JSON value as a reader pastes it: a string's own text, anything else as
/// JSON.
fn text(v: &serde_json::Value) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_string)
}

/// The records' values as `name -> every outcome listed for it`, so a
/// duplicate shows.
fn outcomes(mutants: &serde_json::Value) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for m in mutants.as_array().into_iter().flatten() {
        out.entry(text(&m["name"]))
            .or_default()
            .push(text(&m["outcome"]));
    }
    out
}

/// Every section that differs, named, in the record's field order: a changed
/// mutant by name, any other key of `mutation` by key, a package's sim batch
/// by package, the rest by top-level key. The records are raw JSON, so array
/// order, duplicates and keys no type knows all count, and a difference
/// nothing above can name is still named by its section.
fn differences(recorded: &serde_json::Value, now: &serde_json::Value) -> Vec<String> {
    let (a, b) = (comparable(recorded), comparable(now));
    let null = serde_json::Value::Null;
    let (a, b) = (
        a.as_object().unwrap_or(&Default::default()).clone(),
        b.as_object().unwrap_or(&Default::default()).clone(),
    );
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
    let mut out = Vec::new();
    for key in keys {
        let (x, y) = (a.get(key).unwrap_or(&null), b.get(key).unwrap_or(&null));
        if x == y {
            continue;
        }
        let before = out.len();
        match key {
            "sim" => {
                let by_package =
                    |v: &'_ serde_json::Value| -> BTreeMap<String, Vec<serde_json::Value>> {
                        let mut m: BTreeMap<String, Vec<serde_json::Value>> = BTreeMap::new();
                        for s in v.as_array().into_iter().flatten() {
                            m.entry(text(&s["package"])).or_default().push(s.clone());
                        }
                        m
                    };
                let (p, q) = (by_package(x), by_package(y));
                let names: std::collections::BTreeSet<&String> = p.keys().chain(q.keys()).collect();
                for name in names {
                    if p.get(name) != q.get(name) {
                        out.push(format!("sim: {name}"));
                    }
                }
                if out.len() == before {
                    out.push("sim: the sections' order or fields differ".into());
                }
            }
            "mutation" if x.is_object() && y.is_object() => {
                let (xo, yo) = (x.as_object().unwrap(), y.as_object().unwrap());
                let mut ks: Vec<&String> = xo.keys().chain(yo.keys()).collect();
                ks.sort();
                ks.dedup();
                for k in ks.into_iter().filter(|k| *k != "mutants") {
                    if xo.get(k) != yo.get(k) {
                        out.push(format!(
                            "mutation: {k} is {} in the record and {} here",
                            xo.get(k).unwrap_or(&null),
                            yo.get(k).unwrap_or(&null)
                        ));
                    }
                }
                let (was, is) = (outcomes(&xo["mutants"]), outcomes(&yo["mutants"]));
                let names: std::collections::BTreeSet<&String> =
                    was.keys().chain(is.keys()).collect();
                let join =
                    |v: Option<&Vec<String>>| v.map_or("absent".to_string(), |v| v.join("+"));
                let mut named = false;
                for name in names {
                    let (p, q) = (join(was.get(name)), join(is.get(name)));
                    if p != q {
                        out.push(format!("mutation: {name} {p} -> {q}"));
                        named = true;
                    }
                }
                if !named && xo.get("mutants") != yo.get("mutants") {
                    out.push("mutation: the mutants' order or fields differ".into());
                }
            }
            other => out.push(other.to_string()),
        }
        if out.len() == before {
            out.push(key.to_string());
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
pub fn compare(file: &serde_json::Value, recorded: &Record, now: &Record) -> Comparison {
    let now_value = serde_json::to_value(now).expect("a record serializes");
    let outside = differences(file, &now_value);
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
    if outside.is_empty() {
        return Comparison::Same;
    }
    // What the typed record dropped on reading (a key no type knows) or
    // reshaped is a difference whatever the timeouts say.
    let typed = serde_json::to_value(recorded).expect("a record serializes");
    if slow.is_empty() || !differences(file, &typed).is_empty() {
        return Comparison::Differs(outside);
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
    let d = differences(
        &serde_json::to_value(&expected).expect("a record serializes"),
        &serde_json::to_value(&now_cmp).expect("a record serializes"),
    );
    if !d.is_empty() {
        return Comparison::Differs(d);
    }

    let timeout = |r: &Record| {
        r.wall
            .timeout_full
            .as_deref()
            .and_then(|t| t.parse::<f64>().ok())
    };
    // A run that ran mutation always names the timeout its mutants ran under.
    let longest = timeout(recorded)
        .into_iter()
        .chain(timeout(now))
        .fold(0.0, f64::max);
    assert!(
        longest > 0.0,
        "a record that ran mutation names its timeout"
    );
    let rerun = format!("{}", longest * 2.0);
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
fn compare_records(recorded: &Record, now: &Record) -> Comparison {
    compare(&serde_json::to_value(recorded).unwrap(), recorded, now)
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
        let edits: [Edit; 10] = [
            ("charpente", |i| i.charpente = "9".into()),
            ("rustc_release", |i| i.rustc_release = "9".into()),
            ("rustc_commit", |i| i.rustc_commit = "9".into()),
            ("cargo", |i| i.cargo = "9".into()),
            ("packages", |i| i.packages = vec!["other".into()]),
            ("source", |i| i.source = "9".into()),
            ("lock", |i| i.lock = "9".into()),
            ("checks", |i| i.checks = "9".into()),
            ("arguments", |i| i.arguments = None),
            ("platform", |i| i.platform = Some("sha256:p".into())),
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
                compare_records(&rec, &now),
                Comparison::TooSlow(vec![format!(
                    "{name} timed out here and was {was} in the record: this machine is too slow for the derived timeout; rerun with --timeout 40"
                )]),
                "{was}"
            );
            // What a timeout does not imply still shows.
            let mut other = now.clone();
            other.clippy.passed = false;
            assert_eq!(
                compare_records(&rec, &other),
                Comparison::Differs(vec!["clippy".into()])
            );
            let mut other = now.clone();
            other.result.reasons.push("something else".into());
            assert_eq!(
                compare_records(&rec, &other),
                Comparison::Differs(vec!["result".into()])
            );
            let mut other = now.clone();
            other.mutation.timed_out += 1;
            assert!(matches!(
                compare_records(&rec, &other),
                Comparison::Differs(_)
            ));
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
            match compare_records(&rec, &now) {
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
        let advice = |rec: &Record, now: &Record| match compare_records(rec, now) {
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
        // A single-package app: the record names the 20 s timeout its mutants ran
        // under, and the advice for a mutant that timed out at it is 40.
        let mut rec = green();
        rec.wall.timeout_full = Some("20".into());
        let mut now = slowed(&rec, 0);
        now.wall.timeout_full = Some("20".into());
        assert_eq!(advice(&rec, &now), "40");
    }

    #[test]
    fn a_changed_outcome_is_a_difference_naming_the_mutant() {
        let rec = green();
        let mut now = rec.clone();
        now.mutation.mutants[1].outcome = "caught".into();
        let name = &rec.mutation.mutants[1].name;
        assert_eq!(
            compare_records(&rec, &now),
            Comparison::Differs(vec![format!("mutation: {name} missed -> caught")])
        );
        let mut now = rec.clone();
        now.sim[0].report["result"] = "FAILED".into();
        now.result.green = true;
        assert_eq!(
            compare_records(&rec, &now),
            Comparison::Differs(vec!["sim: app".into(), "result".into()])
        );
    }

    /// M3: a differing mutant is printed as cargo-mutants names it, quotes and
    /// all, so the name pastes into a `[[survivor]]` entry.
    #[test]
    fn a_differing_mutant_is_named_exactly_as_cargo_mutants_names_it() {
        for name in [
            "src/lib.rs:2:5: replace f -> String with \"xyzzy\".into()",
            "src/lib.rs:7:5: replace g -> &str with \"\"",
        ] {
            let mut rec = green();
            rec.mutation.mutants[1].name = name.into();
            let mut now = rec.clone();
            now.mutation.mutants[1].outcome = "caught".into();
            assert_eq!(
                compare_records(&rec, &now),
                Comparison::Differs(vec![format!("mutation: {name} missed -> caught")])
            );
        }
    }

    #[test]
    fn wall_and_the_machine_never_differ() {
        let rec = green();
        let mut now = rec.clone();
        now.wall.baseline_secs = 99.0;
        now.wall.timeout_quick = None;
        now.wall.timeout_full = Some("1".into());
        now.clippy.command = "/elsewhere/cargo clippy".into();
        now.identity.binaries.clear();
        now.machine.push(crate::verdict::fence::Machine {
            file: "/home/u/.cargo/config.toml".into(),
            keys: vec!["build.target-dir".into()],
        });
        assert_eq!(compare_records(&rec, &now), Comparison::Same);
        assert_eq!(binary_notes(&rec.identity, &now.identity).len(), 1);
    }

    /// The checked file as the raw JSON `edit` leaves it, against a re-run that
    /// wrote the record unedited.
    fn raw_differs(rec: &Record, edit: impl FnOnce(&mut serde_json::Value)) -> Comparison {
        let mut raw = serde_json::to_value(rec).unwrap();
        edit(&mut raw);
        compare(&raw, rec, rec)
    }

    fn two_sims() -> Record {
        let mut rec = green();
        let mut second = rec.sim[0].clone();
        second.package = "lib".into();
        rec.sim.push(second);
        rec
    }

    #[test]
    fn what_the_types_would_drop_or_reorder_still_differs() {
        let rec = two_sims();
        let named = |c: Comparison, want: &str| match c {
            Comparison::Differs(d) => {
                assert!(d.iter().any(|x| x.starts_with(want)), "{want}: {d:?}")
            }
            other => panic!("{want}: {other:?}"),
        };
        // A duplicated identical sim section.
        named(
            raw_differs(&rec, |r| {
                let s = r["sim"][0].clone();
                r["sim"].as_array_mut().unwrap().push(s);
            }),
            "sim: app",
        );
        // Reordered sim sections.
        named(
            raw_differs(&rec, |r| r["sim"].as_array_mut().unwrap().reverse()),
            "sim",
        );
        // Reordered mutants.
        named(
            raw_differs(&rec, |r| {
                r["mutation"]["mutants"].as_array_mut().unwrap().reverse()
            }),
            "mutation",
        );
        // A key the record's types do not have, at the top and inside a section.
        named(
            raw_differs(&rec, |r| r["approved_by"] = "someone".into()),
            "approved_by",
        );
        named(
            raw_differs(&rec, |r| r["clippy"]["waived"] = true.into()),
            "clippy",
        );
        // Unedited, and with only exempt fields changed, it is the same.
        assert_eq!(raw_differs(&rec, |_| {}), Comparison::Same);
        assert_eq!(
            raw_differs(&rec, |r| {
                r["wall"]["baseline_secs"] = 99.0.into();
                r["identity"]["commit"] = "x".into();
            }),
            Comparison::Same
        );
    }
}
