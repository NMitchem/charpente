//! What nothing checked: each hole a verdict lists, and whether it is argued.

use crate::mutants::{Findings, Mutant, Outcomes, Scenario};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoleKind {
    Survivor,
    TimedOut,
    Untested,
    Unmutated,
    Fence,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hole {
    pub kind: HoleKind,
    /// Workspace-root-relative, as cargo-mutants spells files; a file outside
    /// the workspace (a cargo config, a generated source) keeps its absolute path.
    pub file: String,
    pub line: u32,
    pub name: String,
    pub argued: Option<String>,
}

/// A function with a body, as cargo-mutants would name and span it.
#[derive(Debug, Clone, PartialEq)]
pub struct FnSite {
    pub name: String,
    pub line: u32,
    pub end_line: u32,
    pub end_column: u32,
}

/// Every `fn` with a body in `source`, skipping `#[cfg(test)]` items and `#[test]`
/// fns; `Err` names the parse failure.
pub fn functions(source: &str) -> Result<Vec<FnSite>, String> {
    let file = syn::parse_file(source).map_err(|e| format!("cannot parse the source: {e}"))?;
    let mut sites = Vec::new();
    items(&file.items, "", &mut sites);
    Ok(sites)
}

fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg")
                && a.parse_args::<syn::Meta>()
                    .is_ok_and(|m| m.path().is_ident("test")))
    })
}

fn site(prefix: &str, name: &syn::Ident, block: &syn::Block, out: &mut Vec<FnSite>) {
    let end = block.brace_token.span.close().end();
    out.push(FnSite {
        name: format!("{prefix}{name}"),
        line: name.span().start().line as u32,
        end_line: end.line as u32,
        // proc-macro2 counts columns from 0 and ends exclusive; cargo-mutants from 1.
        end_column: end.column as u32 + 1,
    });
}

fn items(list: &[syn::Item], prefix: &str, out: &mut Vec<FnSite>) {
    for item in list {
        match item {
            syn::Item::Fn(f) if !is_test(&f.attrs) => site(prefix, &f.sig.ident, &f.block, out),
            syn::Item::Mod(m) if !is_test(&m.attrs) => {
                if let Some((_, inner)) = &m.content {
                    items(inner, &format!("{prefix}{}::", m.ident), out);
                }
            }
            syn::Item::Impl(i) if !is_test(&i.attrs) => {
                let ty = match &*i.self_ty {
                    syn::Type::Path(p) => p
                        .path
                        .segments
                        .iter()
                        .map(|s| s.ident.to_string())
                        .collect::<Vec<_>>()
                        .join("::"),
                    _ => "_".to_string(),
                };
                let head = match &i.trait_ {
                    Some((_, t, _)) => {
                        let t = t.segments.iter().map(|s| s.ident.to_string());
                        format!(
                            "{prefix}<impl {} for {ty}>::",
                            t.collect::<Vec<_>>().join("::")
                        )
                    }
                    None => format!("{prefix}{ty}::"),
                };
                for it in &i.items {
                    if let syn::ImplItem::Fn(f) = it
                        && !is_test(&f.attrs)
                    {
                        site(&head, &f.sig.ident, &f.block, out);
                    }
                }
            }
            syn::Item::Trait(t) if !is_test(&t.attrs) => {
                for it in &t.items {
                    if let syn::TraitItem::Fn(f) = it
                        && let Some(block) = &f.default
                        && !is_test(&f.attrs)
                    {
                        site(&format!("{prefix}{}::", t.ident), &f.sig.ident, block, out);
                    }
                }
            }
            _ => {}
        }
    }
}

/// The sites no mutant reached: none of `file`'s mutants, unviable ones included,
/// sits in a function ending where the site's body does.
pub fn unmutated(file: &str, sites: &[FnSite], o: &Outcomes) -> Vec<Hole> {
    let ends: BTreeSet<(u32, u32)> = mutants(o)
        .filter(|m| m.file == file)
        .filter_map(|m| m.function.as_ref()?.span.as_ref())
        .map(|s| (s.end.line, s.end.column))
        .collect();
    sites
        .iter()
        .filter(|s| !ends.contains(&(s.end_line, s.end_column)))
        .map(|s| Hole {
            kind: HoleKind::Unmutated,
            file: file.to_string(),
            line: s.line,
            name: s.name.clone(),
            argued: None,
        })
        .collect()
}

fn mutants(o: &Outcomes) -> impl Iterator<Item = &Mutant> {
    o.outcomes.iter().filter_map(|x| match &x.scenario {
        Scenario::Mutant(m) => Some(m),
        Scenario::Baseline => None,
    })
}

/// A cargo-mutants mutant name is `<file>:<line>:<column>: <change>`.
fn name_line(name: &str, file: &str) -> u32 {
    name.strip_prefix(file)
        .and_then(|r| r.strip_prefix(':'))
        .and_then(|r| r.split(':').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

/// A hole for each missed and timed-out mutant, and for each function whose every
/// mutant was unviable.
pub fn mutation_holes(f: &Findings, o: &Outcomes) -> Vec<Hole> {
    let file_of = |name: &str| {
        mutants(o)
            .find(|m| m.name == name)
            .map_or_else(String::new, |m| m.file.clone())
    };
    let mut holes = Vec::new();
    for (kind, names) in [
        (HoleKind::Survivor, &f.missed),
        (HoleKind::TimedOut, &f.timed_out),
    ] {
        for name in names {
            let file = file_of(name);
            holes.push(Hole {
                kind: kind.clone(),
                line: name_line(name, &file),
                file,
                name: name.clone(),
                argued: None,
            });
        }
    }
    for (file, function) in &f.untested {
        let line = mutants(o)
            .filter(|m| &m.file == file)
            .filter_map(|m| m.function.as_ref())
            .find(|g| &g.function_name == function)
            .and_then(|g| g.span.as_ref())
            .map_or(0, |s| s.start.line);
        holes.push(Hole {
            kind: HoleKind::Untested,
            file: file.clone(),
            line,
            name: function.clone(),
            argued: None,
        });
    }
    holes
}

/// `verdict.toml`: where an app argues each hole it accepts, one reason per entry.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arguments {
    #[serde(default)]
    pub untested: Vec<UntestedArg>,
    #[serde(default)]
    pub survivor: Vec<SurvivorArg>,
    #[serde(default)]
    pub fence: Vec<FenceArg>,
    #[serde(default)]
    pub file: Vec<FileArg>,
}

/// `function` is `"<file>: <name>"`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UntestedArg {
    pub function: String,
    pub why: String,
}

/// `mutant` is the full cargo-mutants name, as the report prints it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurvivorArg {
    pub mutant: String,
    pub why: String,
}

/// `at` is a file; the entry argues every fence hole in it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FenceArg {
    pub at: String,
    pub why: String,
}

/// Argues every hole of any kind in `path`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileArg {
    pub path: String,
    pub why: String,
}

pub fn parse_arguments(text: &str) -> Result<Arguments, String> {
    toml::from_str(text).map_err(|e| {
        format!(
            "verdict.toml: {e}\nfix: it reads four tables, [[untested]], [[survivor]], [[fence]] and [[file]]"
        )
    })
}

/// `<dir>/verdict.toml`; an absent file is no arguments.
// Edge tooling reads the app's arguments file, outside the deterministic core.
#[allow(clippy::disallowed_methods)]
pub fn read_arguments(dir: &Path) -> Result<Arguments, String> {
    let path = dir.join("verdict.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse_arguments(&text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Arguments::default()),
        Err(e) => Err(format!(
            "cannot read {}: {e}\nfix: make it a readable file, or delete it",
            path.display()
        )),
    }
}

/// Sets `argued` on each hole an entry matches. Returns a reason for each entry
/// that matched nothing and for each whose `why` is blank.
pub fn argue(holes: &mut [Hole], args: &Arguments) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut entry = |table: &str, key: &str, why: &str, hit: &mut dyn FnMut(&mut Hole) -> bool| {
        let mut matched = false;
        for h in holes.iter_mut() {
            if hit(h) {
                matched = true;
                if h.argued.is_none() {
                    h.argued = Some(why.to_string());
                }
            }
        }
        if !matched {
            reasons.push(format!(
                "verdict.toml: [[{table}]] \"{key}\" argues a hole this run did not find: delete the entry"
            ));
        }
        if why.trim().is_empty() {
            reasons.push(format!(
                "verdict.toml: [[{table}]] \"{key}\" has no why: say why the hole is acceptable"
            ));
        }
    };
    for a in &args.untested {
        entry("untested", &a.function, &a.why, &mut |h| {
            matches!(h.kind, HoleKind::Untested | HoleKind::Unmutated)
                && format!("{}: {}", h.file, h.name) == a.function
        });
    }
    for a in &args.survivor {
        entry("survivor", &a.mutant, &a.why, &mut |h| {
            matches!(h.kind, HoleKind::Survivor | HoleKind::TimedOut) && h.name == a.mutant
        });
    }
    for a in &args.fence {
        entry("fence", &a.at, &a.why, &mut |h| {
            h.kind == HoleKind::Fence && h.file == a.at
        });
    }
    for a in &args.file {
        entry("file", &a.path, &a.why, &mut |h| h.file == a.path);
    }
    reasons
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"use std::fmt::{Display, Formatter, Result};

fn free() {
    let _ = 1;
}

struct Charge;

impl Charge {
    fn new() -> Self {
        Charge
    }
    fn plan(&self) -> u32 {
        1
    }
}

impl Display for Charge {
    fn fmt(&self, f: &mut Formatter) -> Result {
        write!(f, "c")
    }
}

mod inner {
    pub fn helper() {}
}

#[cfg(test)]
mod tests {
    fn t() {}
}

#[test]
fn u() {}
"#;

    fn span_json(
        file: &str,
        function: &str,
        start: (u32, u32),
        end: (u32, u32),
        summary: &str,
    ) -> String {
        format!(
            r#"{{"scenario":{{"Mutant":{{"name":"{file}:{}:9: replace {function} -> u32 with 0","package":"app","file":"{file}","function":{{"function_name":"{function}","return_type":"-> u32","span":{{"start":{{"line":{},"column":{}}},"end":{{"line":{},"column":{}}}}}}},"replacement":"0","genre":"FnValue"}}}},"summary":"{summary}"}}"#,
            start.0 + 1,
            start.0,
            start.1,
            end.0,
            end.1
        )
    }

    fn outcomes_of(mutants: &[String]) -> Outcomes {
        serde_json::from_str(&format!(
            r#"{{"total_mutants":{n},"caught":0,"missed":0,"timeout":0,"unviable":0,"outcomes":[{{"scenario":"Baseline","summary":"Success"}},{}]}}"#,
            mutants.join(","),
            n = mutants.len()
        ))
        .unwrap()
    }

    fn hole(kind: HoleKind, file: &str, name: &str) -> Hole {
        Hole {
            kind,
            file: file.into(),
            line: 1,
            name: name.into(),
            argued: None,
        }
    }

    #[test]
    fn functions_are_named_as_cargo_mutants_names_them() {
        let sites = functions(SOURCE).unwrap();
        let got: Vec<(&str, u32, u32)> = sites
            .iter()
            .map(|s| (s.name.as_str(), s.end_line, s.end_column))
            .collect();
        assert_eq!(
            got,
            [
                ("free", 5, 2),
                ("Charge::new", 12, 6),
                ("Charge::plan", 15, 6),
                ("<impl Display for Charge>::fmt", 21, 6),
                ("inner::helper", 25, 23),
            ]
        );
    }

    #[test]
    fn a_function_no_mutant_reached_is_unmutated_and_an_unviable_one_is_not() {
        let sites = functions(SOURCE).unwrap();
        let o = outcomes_of(&[
            span_json("src/lib.rs", "Charge::plan", (13, 5), (15, 6), "Unviable"),
            span_json(
                "src/lib.rs",
                "<impl Display for Charge>::fmt",
                (19, 5),
                (21, 6),
                "CaughtMutant",
            ),
            span_json("src/lib.rs", "free", (3, 1), (5, 2), "CaughtMutant"),
            span_json(
                "src/other.rs",
                "Charge::new",
                (10, 5),
                (12, 6),
                "CaughtMutant",
            ),
        ]);
        let names: Vec<String> = unmutated("src/lib.rs", &sites, &o)
            .into_iter()
            .map(|h| {
                assert_eq!(h.kind, HoleKind::Unmutated);
                h.name
            })
            .collect();
        assert_eq!(names, ["Charge::new", "inner::helper"]);
    }

    #[test]
    fn each_entry_argues_its_kind_and_a_file_entry_argues_all() {
        let mut holes = vec![
            hole(
                HoleKind::Survivor,
                "src/a.rs",
                "src/a.rs:1:1: replace f with 0",
            ),
            hole(
                HoleKind::Survivor,
                "src/a.rs",
                "src/a.rs:2:1: replace g with 0",
            ),
            hole(HoleKind::Untested, "src/a.rs", "h"),
            hole(HoleKind::Unmutated, "src/a.rs", "k"),
            hole(HoleKind::Fence, "src/b.rs", "std::time::SystemTime::now"),
            hole(
                HoleKind::Untested,
                "src/c.rs",
                "src/a.rs:1:1: replace f with 0",
            ),
        ];
        let args = parse_arguments(
            r#"
[[survivor]]
mutant = "src/a.rs:1:1: replace f with 0"
why = "equivalent"
[[untested]]
function = "src/a.rs: h"
why = "never viable"
[[file]]
path = "src/b.rs"
why = "edge file"
"#,
        )
        .unwrap();
        assert!(argue(&mut holes, &args).is_empty());
        let argued: Vec<Option<&str>> = holes.iter().map(|h| h.argued.as_deref()).collect();
        assert_eq!(
            argued,
            [
                Some("equivalent"),
                None,
                Some("never viable"),
                None,
                Some("edge file"),
                None
            ]
        );
    }

    #[test]
    fn an_entry_that_matches_nothing_is_a_reason_by_name() {
        let mut holes = vec![hole(HoleKind::Fence, "src/b.rs", "x")];
        let args = parse_arguments("[[survivor]]\nmutant = \"m\"\nwhy = \"w\"\n").unwrap();
        assert_eq!(
            argue(&mut holes, &args),
            [
                "verdict.toml: [[survivor]] \"m\" argues a hole this run did not find: delete the entry"
            ]
        );
    }

    #[test]
    fn an_empty_why_is_a_reason() {
        let mut holes = vec![hole(HoleKind::Fence, "src/b.rs", "x")];
        let args = parse_arguments("[[file]]\npath = \"src/b.rs\"\nwhy = \"  \"\n").unwrap();
        assert_eq!(
            argue(&mut holes, &args),
            ["verdict.toml: [[file]] \"src/b.rs\" has no why: say why the hole is acceptable"]
        );
    }

    #[test]
    fn an_unknown_table_is_refused_naming_the_four_it_reads() {
        let e = parse_arguments("[[survivors]]\nmutant = \"m\"\nwhy = \"w\"\n").unwrap_err();
        for t in ["untested", "survivor", "fence", "file"] {
            assert!(e.contains(t), "{e}");
        }
        assert!(e.contains("survivors"), "{e}");
    }

    #[test]
    fn an_absent_file_is_no_arguments() {
        let a = read_arguments(Path::new("/nonexistent-verdict-dir")).unwrap();
        assert!(a.file.is_empty() && a.untested.is_empty());
    }

    #[test]
    fn mutation_holes_name_each_finding_with_its_line() {
        let o = outcomes_of(&[
            span_json("src/a.rs", "f", (4, 1), (6, 2), "MissedMutant"),
            span_json("src/a.rs", "g", (8, 1), (9, 2), "Unviable"),
        ]);
        let f = crate::mutants::findings(&o);
        let holes = mutation_holes(&f, &o);
        assert_eq!(holes.len(), 2);
        assert_eq!(
            (holes[0].kind.clone(), holes[0].line, holes[0].file.as_str()),
            (HoleKind::Survivor, 5, "src/a.rs")
        );
        assert_eq!(
            (holes[1].kind.clone(), holes[1].line, holes[1].name.as_str()),
            (HoleKind::Untested, 8, "g")
        );
    }

    /// Run by hand: `cargo test -p charpente-cli --bin charpente -- --ignored the_names_match`.
    #[test]
    #[ignore = "needs cargo-mutants 27.1.0; run by hand"]
    #[allow(clippy::disallowed_methods)] // runs cargo-mutants on a scratch crate
    fn the_names_match_cargo_mutants_on_a_fixture() {
        let dir = std::env::temp_dir().join(format!("verdict-names-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"fx\"\nversion = \"0.0.0\"\nedition = \"2021\"\n[workspace]\n",
        )
        .unwrap();
        let src = SOURCE
            .replace(
                "fn free() {\n    let _ = 1;\n}",
                "fn free() -> u32 {\n    1\n}",
            )
            .replace("pub fn helper() {}", "pub fn helper() -> u32 { 1 }")
            .replace("fn t() {}", "fn t() -> u32 { 1 }");
        std::fs::write(dir.join("src/lib.rs"), &src).unwrap();
        let out = std::process::Command::new("cargo")
            .args(["mutants", "--list", "--json", "--no-config"])
            .current_dir(&dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let listed: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        let sites = functions(&src).unwrap();
        let ours: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
        let ends: Vec<(u64, u64)> = sites
            .iter()
            .map(|s| (s.end_line.into(), s.end_column.into()))
            .collect();
        let mut seen = 0;
        for m in &listed {
            let name = m["function"]["function_name"].as_str().unwrap();
            assert!(
                ours.contains(&name),
                "cargo-mutants lists {name}, we list {ours:?}"
            );
            let end = &m["function"]["span"]["end"];
            let end = (
                end["line"].as_u64().unwrap(),
                end["column"].as_u64().unwrap(),
            );
            assert!(
                ends.contains(&end),
                "cargo-mutants ends {name} at {end:?}, we list {ends:?}"
            );
            seen += 1;
        }
        assert!(seen > 0, "cargo-mutants listed nothing");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
