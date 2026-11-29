//! What nothing checked: each hole a verdict lists, and whether it is argued.

use crate::mutants::{Findings, Mutant, Outcomes, Scenario};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use syn::visit::Visit;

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

/// An item-position macro invocation: its path as the source spells it, and
/// its line.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroCall {
    pub path: String,
    pub line: u32,
}

/// Every `fn` with a body in `source`, skipping `#[cfg(test)]` items and `#[test]`
/// fns; `Err` names the parse failure.
#[cfg(test)]
pub fn functions(source: &str) -> Result<Vec<FnSite>, String> {
    Ok(walk(source)?.0)
}

/// `functions`, and every macro invoked where an item goes (in a module, an
/// impl or a trait, at any depth `functions` walks), outside `#[cfg(test)]`.
/// A `macro_rules!` definition is not one: its invocations are. cargo-mutants
/// never mutates what a macro expands to, so a fn a macro defines is in no
/// listing to compare against, and only the call can name it.
pub fn walk(source: &str) -> Result<(Vec<FnSite>, Vec<MacroCall>), String> {
    let file = syn::parse_file(source).map_err(|e| format!("cannot parse the source: {e}"))?;
    let mut walk = Walk {
        prefix: Vec::new(),
        out: Vec::new(),
        calls: Vec::new(),
    };
    for item in &file.items {
        walk.visit_item(item);
    }
    Ok((walk.out, walk.calls))
}

/// R55: each item-position macro call in `file` as an `unmutated` hole named
/// `<path>!`, which `[[untested]] function = "<file>: <path>!"` or `[[file]]`
/// argues.
pub fn macro_holes(file: &str, calls: &[MacroCall]) -> Vec<Hole> {
    calls
        .iter()
        .map(|c| Hole {
            kind: HoleKind::Unmutated,
            file: file.to_string(),
            line: c.line,
            name: format!("{}!", c.path),
            argued: None,
        })
        .collect()
}

fn is_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("test")
            || (a.path().is_ident("cfg")
                && a.parse_args::<syn::Meta>()
                    .is_ok_and(|m| m.path().is_ident("test")))
    })
}

/// A type or path as cargo-mutants prints it: the token text with the spaces
/// `to_string` puts around punctuation taken out again.
fn spell(t: &impl quote::ToTokens) -> String {
    let mut s = t.to_token_stream().to_string();
    for (from, to) in [
        (" :: ", "::"),
        (" ::", "::"),
        (":: ", "::"),
        (" < ", "<"),
        (" <", "<"),
        ("< ", "<"),
        (" >", ">"),
        (" ,", ","),
        ("& ", "&"),
        ("( ", "("),
        (" )", ")"),
        ("[ ", "["),
        (" ]", "]"),
        (" ;", ";"),
    ] {
        s = s.replace(from, to);
    }
    s
}

/// Walks every item position cargo-mutants does: modules, impls, trait default
/// methods, and everything inside a fn body or a const/static initialiser.
struct Walk {
    prefix: Vec<String>,
    out: Vec<FnSite>,
    calls: Vec<MacroCall>,
}

impl Walk {
    fn site(&mut self, name: &syn::Ident, block: &syn::Block) {
        let end = block.brace_token.span.close().end();
        self.out.push(FnSite {
            name: format!("{}{name}", self.prefix.concat()),
            line: name.span().start().line as u32,
            end_line: end.line as u32,
            // proc-macro2 counts columns from 0 and ends exclusive; cargo-mutants from 1.
            end_column: end.column as u32 + 1,
        });
        self.prefix.push(format!("{name}::"));
        self.visit_block(block);
        self.prefix.pop();
    }

    fn within(&mut self, segment: String, f: impl FnOnce(&mut Self)) {
        self.prefix.push(segment);
        f(self);
        self.prefix.pop();
    }

    fn call(&mut self, attrs: &[syn::Attribute], mac: &syn::Macro) {
        if !is_test(attrs) {
            self.calls.push(MacroCall {
                path: spell(&mac.path),
                line: mac.bang_token.span.start().line as u32,
            });
        }
    }
}

impl<'ast> syn::visit::Visit<'ast> for Walk {
    fn visit_item_macro(&mut self, m: &'ast syn::ItemMacro) {
        // `macro_rules! name { … }` defines; only an invocation expands.
        if m.ident.is_none() {
            self.call(&m.attrs, &m.mac);
        }
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_test(&f.attrs) {
            self.site(&f.sig.ident, &f.block);
        }
    }

    fn visit_item_mod(&mut self, m: &'ast syn::ItemMod) {
        if let (false, Some((_, inner))) = (is_test(&m.attrs), &m.content) {
            self.within(format!("{}::", m.ident), |w| {
                for item in inner {
                    w.visit_item(item);
                }
            });
        }
    }

    fn visit_item_impl(&mut self, i: &'ast syn::ItemImpl) {
        if is_test(&i.attrs) {
            return;
        }
        let ty = spell(&i.self_ty);
        let head = match &i.trait_ {
            Some((_, t, _)) => format!("<impl {} for {ty}>::", spell(t)),
            None => format!("{ty}::"),
        };
        self.within(head, |w| {
            for it in &i.items {
                match it {
                    syn::ImplItem::Fn(f) if !is_test(&f.attrs) => w.site(&f.sig.ident, &f.block),
                    syn::ImplItem::Const(c) => w.visit_expr(&c.expr),
                    syn::ImplItem::Macro(m) => w.call(&m.attrs, &m.mac),
                    _ => {}
                }
            }
        });
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        if is_test(&t.attrs) {
            return;
        }
        self.within(format!("{}::", t.ident), |w| {
            for it in &t.items {
                match it {
                    syn::TraitItem::Fn(f) if !is_test(&f.attrs) => {
                        if let Some(block) = &f.default {
                            w.site(&f.sig.ident, block);
                        }
                    }
                    syn::TraitItem::Const(c) => {
                        if let Some((_, expr)) = &c.default {
                            w.visit_expr(expr);
                        }
                    }
                    syn::TraitItem::Macro(m) => w.call(&m.attrs, &m.mac),
                    _ => {}
                }
            }
        });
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
    fn each_table_argues_only_its_own_kinds() {
        let mut holes = vec![
            hole(HoleKind::Untested, "src/a.rs", "h"),
            hole(HoleKind::Unmutated, "src/a.rs", "h2"),
            hole(HoleKind::Survivor, "src/a.rs", "h"),
            hole(HoleKind::Fence, "src/a.rs", "h"),
            hole(HoleKind::Fence, "src/b.rs", "std::time::SystemTime::now"),
            hole(HoleKind::Fence, "src/b.rs", "std::env::var"),
            hole(HoleKind::Fence, "src/c.rs", "std::time::SystemTime::now"),
            hole(HoleKind::Survivor, "src/b.rs", "k1"),
            hole(HoleKind::TimedOut, "src/b.rs", "k2"),
            hole(HoleKind::Fence, "src/d.rs", "k1"),
            hole(HoleKind::Untested, "src/d.rs", "k1"),
            hole(HoleKind::Untested, "src/b.rs", "q"),
            hole(HoleKind::Survivor, "src/b.rs", "unlisted"),
        ];
        let args = parse_arguments(
            r#"
[[untested]]
function = "src/a.rs: h"
why = "u"
[[untested]]
function = "src/a.rs: h2"
why = "u2"
[[fence]]
at = "src/b.rs"
why = "f"
[[survivor]]
mutant = "k1"
why = "s1"
[[survivor]]
mutant = "k2"
why = "s2"
"#,
        )
        .unwrap();
        assert!(argue(&mut holes, &args).is_empty());
        let argued: Vec<Option<&str>> = holes.iter().map(|h| h.argued.as_deref()).collect();
        assert_eq!(
            argued,
            [
                Some("u"),
                Some("u2"),
                None,
                None,
                Some("f"),
                Some("f"),
                None,
                Some("s1"),
                Some("s2"),
                None,
                None,
                None,
                None
            ]
        );
    }

    #[test]
    fn a_file_entry_that_matches_nothing_is_a_reason() {
        let mut holes = vec![hole(HoleKind::Fence, "src/b.rs", "x")];
        let args = parse_arguments("[[file]]\npath = \"src/z.rs\"\nwhy = \"w\"\n").unwrap();
        assert_eq!(
            argue(&mut holes, &args),
            [
                "verdict.toml: [[file]] \"src/z.rs\" argues a hole this run did not find: delete the entry"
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

    /// Every shape the walk must reach, each with a body cargo-mutants mutates.
    const FIXTURE: &str = r#"use std::fmt::{Display, Formatter};

pub struct Charge(pub u32);
pub struct W<X>(pub X);
pub struct MyError;
pub trait T {
    fn d(&self) -> u32 {
        1
    }
    fn on_dyn(&self) -> u32 {
        2
    }
}

pub fn free() -> u32 {
    fn inner() -> u32 {
        3
    }
    struct L;
    impl L {
        fn v(&self) -> u32 {
            4
        }
    }
    inner() + L.v()
}

pub async fn a() -> u32 {
    5
}

const _: () = {
    impl Charge {
        pub fn k(&self) -> u32 {
            6
        }
    }
};

pub static S: u32 = {
    fn in_static() -> u32 {
        7
    }
    in_static()
};

impl Charge {
    pub fn plan(&self) -> u32 {
        8
    }
}

impl<X> W<X> {
    pub fn g(&self) -> u32 {
        9
    }
}

impl W<u8> {
    pub fn same(&self) -> u32 {
        10
    }
}

impl W<u16> {
    pub fn same(&self) -> u32 {
        11
    }
}

impl From<u8> for MyError {
    fn from(_: u8) -> Self {
        let _ = 12u32;
        MyError
    }
}

impl From<u16> for MyError {
    fn from(_: u16) -> Self {
        let _ = 13u32;
        MyError
    }
}

impl<X: Copy> From<X> for W<X> {
    fn from(x: X) -> Self {
        let _ = 14u32;
        W(x)
    }
}

impl T for [u8] {
    fn d(&self) -> u32 {
        15
    }
}

impl T for (u8, u8) {
    fn d(&self) -> u32 {
        16
    }
}

impl<'a> T for &'a Charge {
    fn d(&self) -> u32 {
        17
    }
}

impl dyn T {
    pub fn on_d(&self) -> u32 {
        18
    }
}

pub trait WithConst {
    const C: u32 = {
        fn in_trait_const() -> u32 {
            24
        }
        in_trait_const()
    };
}

impl Charge {
    pub const K: u32 = {
        fn in_impl_const() -> u32 {
            25
        }
        in_impl_const()
    };
}

impl Display for Charge {
    fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
        write!(f, "{}", 19u32)
    }
}

pub mod outer {
    pub mod deeper {
        pub fn x() -> u32 {
            20
        }
    }
    pub fn y() -> u32 {
        fn z() -> u32 {
            21
        }
        mod in_fn {
            pub fn h() -> u32 {
                22
            }
        }
        z() + in_fn::h()
    }
}

#[cfg(test)]
mod tests {
    fn t() -> u32 {
        23
    }
}

#[test]
fn u() {}
"#;

    #[test]
    fn two_distinct_generic_impls_in_one_file_have_distinct_names() {
        let sites = functions(
            "struct W<X>(X);\nimpl W<u8> {\n    fn new() {\n        1;\n    }\n}\nimpl W<u16> {\n    fn new() {\n        2;\n    }\n}\nimpl From<u8> for W<u8> {\n    fn from(_: u8) -> Self {\n        loop {}\n    }\n}\nimpl From<u16> for W<u8> {\n    fn from(_: u16) -> Self {\n        loop {}\n    }\n}\n",
        )
        .unwrap();
        let names: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "W<u8>::new",
                "W<u16>::new",
                "<impl From<u8> for W<u8>>::from",
                "<impl From<u16> for W<u8>>::from"
            ]
        );
    }

    /// R55: a macro invoked where an item goes is listed at its line, in a
    /// module, an impl and a trait; a `macro_rules!` definition, a call in
    /// statement position and a `#[cfg(test)]` one are not. The fn the first
    /// call defines is in no listing, so only the call can show it.
    #[test]
    fn an_item_position_macro_call_is_an_unmutated_hole_named_for_its_path() {
        let source = "macro_rules! define {\n    ($($i:item)*) => { $($i)* };\n}\n\ndefine! {\n    pub fn charge(amount: u32, fee: u32) -> u32 {\n        amount + fee\n    }\n}\n\nstd::thread_local! {\n    static N: u32 = 0;\n}\n\nstruct S;\n\nimpl S {\n    define! {}\n}\n\ntrait T {\n    define! {}\n}\n\nmod inner {\n    super::define! {}\n}\n\npub fn host() -> u32 {\n    println!(\"x\");\n    1\n}\n\n#[cfg(test)]\ndefine! {}\n";
        let (sites, calls) = walk(source).unwrap();
        let names: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["host"], "charge is inside the call");
        let mut holes = macro_holes("src/lib.rs", &calls);
        let got: Vec<(&HoleKind, &str, u32, &str)> = holes
            .iter()
            .map(|h| (&h.kind, h.file.as_str(), h.line, h.name.as_str()))
            .collect();
        let u = &HoleKind::Unmutated;
        assert_eq!(
            got,
            [
                (u, "src/lib.rs", 5, "define!"),
                (u, "src/lib.rs", 11, "std::thread_local!"),
                (u, "src/lib.rs", 18, "define!"),
                (u, "src/lib.rs", 22, "define!"),
                (u, "src/lib.rs", 26, "super::define!"),
            ]
        );
        // `[[untested]]` argues a call by `<file>: <path>!`.
        let args = parse_arguments(
            "[[untested]]\nfunction = \"src/lib.rs: define!\"\nwhy = \"its items are the store's schema\"\n",
        )
        .unwrap();
        assert!(argue(&mut holes, &args).is_empty());
        let argued: Vec<bool> = holes.iter().map(|h| h.argued.is_some()).collect();
        assert_eq!(argued, [true, false, true, true, false]);
    }

    /// M5: a fn inside a trait's associated-const default, and inside an
    /// impl's associated const, is walked, as cargo-mutants walks it.
    #[test]
    fn functions_inside_associated_consts_are_found() {
        let sites = functions(
            "trait T {\n    const C: u32 = {\n        fn in_trait() -> u32 {\n            1\n        }\n        in_trait()\n    };\n}\n\nstruct S;\n\nimpl S {\n    const K: u32 = {\n        fn in_impl() -> u32 {\n            2\n        }\n        in_impl()\n    };\n}\n",
        )
        .unwrap();
        let names: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["T::in_trait", "S::in_impl"]);
    }

    #[test]
    fn functions_inside_bodies_and_initialisers_are_found() {
        let sites = functions(
            "const _: () = {\n    impl C {\n        fn k() {}\n    }\n};\nfn host() {\n    unsafe fn add() {}\n    impl L {\n        fn v() {}\n    }\n}\n",
        )
        .unwrap();
        let names: Vec<&str> = sites.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["C::k", "host", "host::add", "host::L::v"]);
    }

    /// Run by hand: `cargo test -p charpente-cli --bin charpente -- --ignored the_names_match`.
    /// Two directions: every function cargo-mutants lists is among ours, and every
    /// site of ours that cargo-mutants mutated carries its name and its span end.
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
        std::fs::write(dir.join("src/lib.rs"), FIXTURE).unwrap();
        let out = std::process::Command::new("cargo")
            .args(["mutants", "--list", "--json", "--no-config"])
            .current_dir(&dir)
            .output()
            .unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let listed: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        let sites = functions(FIXTURE).unwrap();
        let theirs: BTreeSet<(String, u64, u64)> = listed
            .iter()
            .map(|m| {
                let f = &m["function"];
                (
                    f["function_name"].as_str().unwrap().to_string(),
                    f["span"]["end"]["line"].as_u64().unwrap(),
                    f["span"]["end"]["column"].as_u64().unwrap(),
                )
            })
            .collect();
        let ours: BTreeSet<(String, u64, u64)> = sites
            .iter()
            .map(|s| (s.name.clone(), s.end_line.into(), s.end_column.into()))
            .collect();
        assert!(theirs.len() > 20, "cargo-mutants listed {theirs:?}");
        let missing: Vec<_> = theirs.difference(&ours).collect();
        assert!(
            missing.is_empty(),
            "cargo-mutants lists, we do not: {missing:?}"
        );
        // Our sites cargo-mutants did not mutate (the `u`-style empty bodies) are the
        // only ones allowed to differ: each such site's span end is absent from theirs.
        let their_ends: BTreeSet<(u64, u64)> = theirs.iter().map(|t| (t.1, t.2)).collect();
        let extra: Vec<_> = ours
            .difference(&theirs)
            .filter(|o| their_ends.contains(&(o.1, o.2)))
            .collect();
        assert!(extra.is_empty(), "same span end, different name: {extra:?}");
    }
}
