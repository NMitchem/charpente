//! What nothing checked: each hole a verdict lists, and whether it is argued.

use crate::mutants::{Findings, Mutant, Outcomes, Scenario};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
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
    /// A sim check that read fault state itself in any of its runs (spec §7's
    /// accounting): named by the check, at its package, line 0.
    FaultRead,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hole {
    pub kind: HoleKind,
    /// Workspace-root-relative, as cargo-mutants spells files; a file outside
    /// the workspace (a cargo config, a platform crate) climbs out with `..`.
    /// A `faultread` hole's is its package's name instead, since a read of
    /// fault state is in no file (line 0).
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

/// A macro call the mutation run cannot judge, named `<path>!` as the source
/// spells it, or a `macro_rules! <name>` definition whose template defines
/// items; and its line.
#[derive(Debug, Clone, PartialEq)]
pub struct MacroCall {
    pub name: String,
    pub line: u32,
}

/// Every `fn` with a body in `source`, skipping `#[cfg(test)]` items and `#[test]`
/// fns; `Err` names the parse failure.
#[cfg(test)]
pub fn functions(source: &str) -> Result<Vec<FnSite>, String> {
    Ok(walk(source)?.0)
}

/// `functions`, and every macro call the mutation run cannot judge (R72,
/// R73), outside `#[cfg(test)]`. cargo-mutants mutates the source, never
/// what a macro expands to, so a call where an item goes (module level, an
/// impl, trait or extern block, a module inside a fn) is listed: it expands
/// to items no listing has. Any other call (an expression, a statement, an
/// initialiser, a type, an attribute's value) expands to code its neighbours
/// are judged with, unless its input holds an item keyword. A `macro_rules!`
/// is listed at its definition when its template holds one, and its calls by
/// that name in the file are not.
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
    let defined: BTreeSet<String> = walk
        .calls
        .iter()
        .filter_map(|c| c.name.strip_prefix("macro_rules! "))
        .map(|n| format!("{n}!"))
        .collect();
    walk.calls.retain(|c| !defined.contains(&c.name));
    Ok((walk.out, walk.calls))
}

/// Each name `walk` gave in `file` as one `unmutated` hole at its first line,
/// which `[[untested]] function = "<file>: <name>"` or `[[file]]` argues.
pub fn macro_holes(file: &str, calls: &[MacroCall]) -> Vec<Hole> {
    let mut first: BTreeMap<&str, u32> = BTreeMap::new();
    for c in calls {
        let line = first.entry(&c.name).or_insert(c.line);
        *line = (*line).min(c.line);
    }
    first
        .into_iter()
        .map(|(name, line)| Hole {
            kind: HoleKind::Unmutated,
            file: file.to_string(),
            line,
            name: name.to_string(),
            argued: None,
        })
        .collect()
}

/// The keywords that begin an item: input holding one defines code.
const ITEM_KEYWORDS: &[&str] = &[
    "fn", "impl", "struct", "enum", "trait", "mod", "static", "const", "type", "union", "use",
];

/// Whether `tokens`, at any depth, begin an item with a keyword: one followed
/// by a name (or a template's `$name`), or `impl` by `<`. An ident just after
/// a `'` is a lifetime (`'static`), and `type="checkbox"`, `fn(u32)` or
/// `const { 4 }` begins none.
fn defines_items(tokens: proc_macro2::TokenStream) -> bool {
    use proc_macro2::TokenTree::{Group, Ident, Punct};
    let tokens: Vec<proc_macro2::TokenTree> = tokens.into_iter().collect();
    tokens.iter().enumerate().any(|(n, t)| match t {
        Group(g) => defines_items(g.stream()),
        Ident(i) => {
            let lifetime = n > 0 && matches!(&tokens[n - 1], Punct(p) if p.as_char() == '\'');
            let begins = match tokens.get(n + 1) {
                Some(Ident(_)) => true,
                Some(Punct(p)) => p.as_char() == '$' || (i == "impl" && p.as_char() == '<'),
                _ => false,
            };
            !lifetime && begins && ITEM_KEYWORDS.iter().any(|k| i == k)
        }
        _ => false,
    })
}

/// Whether any arm's transcriber, the group after each `=>`, of a
/// `macro_rules!` body holds an item keyword.
fn template_defines_items(body: proc_macro2::TokenStream) -> bool {
    let mut arrow = false;
    let mut eq = false;
    body.into_iter().any(|t| match t {
        proc_macro2::TokenTree::Punct(p) => {
            arrow = eq && p.as_char() == '>';
            eq = p.as_char() == '=';
            false
        }
        proc_macro2::TokenTree::Group(g) if std::mem::take(&mut arrow) => defines_items(g.stream()),
        _ => {
            (arrow, eq) = (false, false);
            false
        }
    })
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

    fn named(&mut self, name: String, line: proc_macro2::Span) {
        self.calls.push(MacroCall {
            name,
            line: line.start().line as u32,
        });
    }

    /// `visit`, its macro calls dropped when `attrs` mark test code: a
    /// test-gated initialiser's calls are test code, but cargo-mutants 27.1.0
    /// mutates the fns in it, so those stay sites.
    fn unless_test(&mut self, attrs: &[syn::Attribute], visit: impl FnOnce(&mut Self)) {
        let calls = self.calls.len();
        visit(self);
        if is_test(attrs) {
            self.calls.truncate(calls);
        }
    }

    /// A call where an item goes: a hole whatever its input.
    fn item_call(&mut self, attrs: &[syn::Attribute], m: &syn::Macro) {
        if !is_test(attrs) {
            self.named(format!("{}!", spell(&m.path)), m.bang_token.span);
        }
    }
}

impl<'ast> syn::visit::Visit<'ast> for Walk {
    fn visit_macro(&mut self, m: &'ast syn::Macro) {
        if defines_items(m.tokens.clone()) {
            self.named(format!("{}!", spell(&m.path)), m.bang_token.span);
        }
    }

    fn visit_item_macro(&mut self, m: &'ast syn::ItemMacro) {
        if is_test(&m.attrs) {
            return;
        }
        match &m.ident {
            // `macro_rules! name { … }` defines; only its template can define items.
            Some(name) => {
                if template_defines_items(m.mac.tokens.clone()) {
                    self.named(format!("macro_rules! {name}"), name.span());
                }
            }
            None => self.item_call(&m.attrs, &m.mac),
        }
    }

    fn visit_stmt_macro(&mut self, m: &'ast syn::StmtMacro) {
        if !is_test(&m.attrs) {
            self.visit_macro(&m.mac);
        }
    }

    fn visit_impl_item_macro(&mut self, m: &'ast syn::ImplItemMacro) {
        self.item_call(&m.attrs, &m.mac);
    }

    fn visit_trait_item_macro(&mut self, m: &'ast syn::TraitItemMacro) {
        self.item_call(&m.attrs, &m.mac);
    }

    fn visit_foreign_item_macro(&mut self, m: &'ast syn::ForeignItemMacro) {
        self.item_call(&m.attrs, &m.mac);
    }

    fn visit_item_const(&mut self, i: &'ast syn::ItemConst) {
        self.unless_test(&i.attrs, |w| syn::visit::visit_item_const(w, i));
    }

    fn visit_item_static(&mut self, i: &'ast syn::ItemStatic) {
        self.unless_test(&i.attrs, |w| syn::visit::visit_item_static(w, i));
    }

    fn visit_impl_item_const(&mut self, i: &'ast syn::ImplItemConst) {
        self.unless_test(&i.attrs, |w| syn::visit::visit_impl_item_const(w, i));
    }

    fn visit_trait_item_const(&mut self, i: &'ast syn::TraitItemConst) {
        self.unless_test(&i.attrs, |w| syn::visit::visit_trait_item_const(w, i));
    }

    fn visit_item_fn(&mut self, f: &'ast syn::ItemFn) {
        if !is_test(&f.attrs) {
            self.visit_signature(&f.sig);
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
        self.visit_type(&i.self_ty);
        self.within(head, |w| {
            for it in &i.items {
                w.visit_impl_item(it);
            }
        });
    }

    fn visit_impl_item_fn(&mut self, f: &'ast syn::ImplItemFn) {
        if !is_test(&f.attrs) {
            self.visit_signature(&f.sig);
            self.site(&f.sig.ident, &f.block);
        }
    }

    fn visit_item_trait(&mut self, t: &'ast syn::ItemTrait) {
        if is_test(&t.attrs) {
            return;
        }
        self.within(format!("{}::", t.ident), |w| {
            for it in &t.items {
                w.visit_trait_item(it);
            }
        });
    }

    fn visit_trait_item_fn(&mut self, f: &'ast syn::TraitItemFn) {
        if !is_test(&f.attrs) {
            self.visit_signature(&f.sig);
            if let Some(block) = &f.default {
                self.site(&f.sig.ident, block);
            }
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
    #[serde(default)]
    pub fault_read: Vec<FaultReadArg>,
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

/// Argues every hole of any kind in `path`, but a `fault_read` one, which is
/// in no file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileArg {
    pub path: String,
    pub why: String,
}

/// `check` is a sim check's name, as its batch names it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FaultReadArg {
    pub check: String,
    pub why: String,
}

pub fn parse_arguments(text: &str) -> Result<Arguments, String> {
    toml::from_str(text).map_err(|e| {
        format!(
            "verdict.toml: {e}\nfix: it reads five tables, [[untested]], [[survivor]], [[fence]], [[file]] and [[fault_read]], each entry a [[table]] line with its key and its why on the lines under it"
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

/// The `verdict.toml` entry that argues `h`, as `argue` matches it (a
/// `[[fence]]` entry argues every fence hole in its file): the table and its
/// key on one line, the value a TOML basic string, which a JSON
/// string is (TOML would pick `"""` for a name holding `"`).
pub fn entry(h: &Hole) -> String {
    let (table, key, value) = match h.kind {
        HoleKind::Untested | HoleKind::Unmutated => {
            ("untested", "function", format!("{}: {}", h.file, h.name))
        }
        HoleKind::Survivor | HoleKind::TimedOut => ("survivor", "mutant", h.name.clone()),
        HoleKind::Fence => ("fence", "at", h.file.clone()),
        HoleKind::FaultRead => ("fault_read", "check", h.name.clone()),
    };
    format!("[[{table}]] {key} = {}", serde_json::Value::String(value))
}

/// Sets `argued` on each hole an entry matches. Returns a reason for each entry
/// whose `why` is blank, and for each that matched nothing when the stages
/// that find its kinds of hole completed: the fence's clippy (`fence_ran`) for
/// `[[fence]]`, the mutation run for `[[survivor]]`, both for `[[untested]]`
/// (a compiled file no walk reaches is read from clippy's build) and
/// `[[file]]`. Where one did not, a hole it would have found is missing, so
/// the entry may be valid. A `[[fault_read]]` entry is stale only when its
/// check is in none of the sim batches that ran (`sim_checks`, `None` when
/// none ran): its read sits behind a guard that a fresh seed may take in no
/// run, so an entry that matched no hole this time may still be needed.
pub fn argue(
    holes: &mut [Hole],
    args: &Arguments,
    fence_ran: bool,
    mutation_ran: bool,
    sim_checks: Option<&BTreeSet<String>>,
) -> Vec<String> {
    let mut reasons = Vec::new();
    let mut entry = |table: &str,
                     key: &str,
                     why: &str,
                     stale_if_unmatched: bool,
                     hit: &mut dyn FnMut(&mut Hole) -> bool| {
        let mut matched = false;
        for h in holes.iter_mut() {
            if hit(h) {
                matched = true;
                if h.argued.is_none() {
                    h.argued = Some(why.to_string());
                }
            }
        }
        if !matched && stale_if_unmatched {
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
        entry(
            "untested",
            &a.function,
            &a.why,
            fence_ran && mutation_ran,
            &mut |h| {
                matches!(h.kind, HoleKind::Untested | HoleKind::Unmutated)
                    && format!("{}: {}", h.file, h.name) == a.function
            },
        );
    }
    for a in &args.survivor {
        entry("survivor", &a.mutant, &a.why, mutation_ran, &mut |h| {
            matches!(h.kind, HoleKind::Survivor | HoleKind::TimedOut) && h.name == a.mutant
        });
    }
    for a in &args.fence {
        entry("fence", &a.at, &a.why, fence_ran, &mut |h| {
            h.kind == HoleKind::Fence && h.file == a.at
        });
    }
    for a in &args.file {
        entry(
            "file",
            &a.path,
            &a.why,
            fence_ran && mutation_ran,
            &mut |h| h.kind != HoleKind::FaultRead && h.file == a.path,
        );
    }
    for a in &args.fault_read {
        let absent = sim_checks.is_some_and(|checks| !checks.contains(&a.check));
        entry("fault_read", &a.check, &a.why, absent, &mut |h| {
            h.kind == HoleKind::FaultRead && h.name == a.check
        });
    }
    reasons
}

/// The first check of a sim batch `report`, in registry order, that carries
/// no `read_fault_state` count: a report from a harness older than the count,
/// which the verdict refuses rather than read as checks that read nothing.
pub fn uncounted(report: &serde_json::Value) -> Option<&str> {
    report["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|c| c["read_fault_state"].as_u64().is_none())
        .map(|c| c["check"].as_str().unwrap_or("?"))
}

/// One `faultread` hole per check of `package`'s sim batch `report` whose
/// `read_fault_state` is above 0: its runs read fault state themselves, which
/// the platform could have answered for them (spec §7). A report with a check
/// that carries no count is refused before this (`uncounted`).
pub fn fault_reads(package: &str, report: &serde_json::Value) -> Vec<Hole> {
    report["checks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|c| c["read_fault_state"].as_u64().is_some_and(|n| n > 0))
        .map(|c| Hole {
            kind: HoleKind::FaultRead,
            file: package.to_string(),
            line: 0,
            name: c["check"].as_str().unwrap_or("?").to_string(),
            argued: None,
        })
        .collect()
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
        assert!(argue(&mut holes, &args, true, true, Some(&batch(&[]))).is_empty());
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
        assert!(argue(&mut holes, &args, true, true, Some(&batch(&[]))).is_empty());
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
            argue(&mut holes, &args, true, true, Some(&batch(&[]))),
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
            argue(&mut holes, &args, true, true, Some(&batch(&[]))),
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
            argue(&mut holes, &args, true, true, Some(&batch(&[]))),
            ["verdict.toml: [[file]] \"src/b.rs\" has no why: say why the hole is acceptable"]
        );
    }

    /// O1: an entry that matched nothing is named stale only when every stage
    /// that finds its kinds of hole completed; a blank why is named always.
    #[test]
    fn a_stale_entry_is_named_only_when_the_stages_that_find_its_holes_completed() {
        let args = parse_arguments(
            "[[untested]]\nfunction = \"src/a.rs: f\"\nwhy = \"w\"\n\n[[survivor]]\nmutant = \"m\"\nwhy = \"w\"\n\n[[fence]]\nat = \"tests/sim.rs\"\nwhy = \"w\"\n\n[[file]]\npath = \"src/z.rs\"\nwhy = \" \"\n\n[[fault_read]]\ncheck = \"c\"\nwhy = \"w\"\n",
        )
        .unwrap();
        let stale = |table: &str, key: &str| {
            format!(
                "verdict.toml: [[{table}]] \"{key}\" argues a hole this run did not find: delete the entry"
            )
        };
        let blank =
            "verdict.toml: [[file]] \"src/z.rs\" has no why: say why the hole is acceptable"
                .to_string();
        assert_eq!(
            argue(&mut [], &args, true, true, Some(&batch(&[]))),
            [
                stale("untested", "src/a.rs: f"),
                stale("survivor", "m"),
                stale("fence", "tests/sim.rs"),
                stale("file", "src/z.rs"),
                blank.clone(),
                stale("fault_read", "c"),
            ]
        );
        assert_eq!(
            argue(&mut [], &args, false, true, Some(&batch(&[]))),
            [
                stale("survivor", "m"),
                blank.clone(),
                stale("fault_read", "c")
            ]
        );
        assert_eq!(
            argue(&mut [], &args, true, false, Some(&batch(&[]))),
            [
                stale("fence", "tests/sim.rs"),
                blank.clone(),
                stale("fault_read", "c")
            ]
        );
        assert_eq!(
            argue(&mut [], &args, true, true, None),
            [
                stale("untested", "src/a.rs: f"),
                stale("survivor", "m"),
                stale("fence", "tests/sim.rs"),
                stale("file", "src/z.rs"),
                blank.clone(),
            ]
        );
        assert_eq!(argue(&mut [], &args, false, false, None), [blank]);
    }

    /// O2: the entry a red reason gives for each kind of hole, pasted with its
    /// key on the line under the table and a why, argues that hole and none in
    /// another file, its value quoted as TOML whatever the name holds.
    #[test]
    fn each_kinds_entry_argues_its_hole() {
        let survivor = r#"src/lib.rs:63:5: replace RxState::as_str -> &'static str with """#;
        let cases = [
            (
                hole(HoleKind::Survivor, "src/lib.rs", survivor),
                r#"[[survivor]] mutant = "src/lib.rs:63:5: replace RxState::as_str -> &'static str with \"\"""#,
            ),
            (
                hole(
                    HoleKind::TimedOut,
                    "src/a.rs",
                    "src/a.rs:4:9: replace < with <=",
                ),
                r#"[[survivor]] mutant = "src/a.rs:4:9: replace < with <=""#,
            ),
            (
                hole(HoleKind::Untested, "src/a.rs", "build_app"),
                r#"[[untested]] function = "src/a.rs: build_app""#,
            ),
            (
                hole(
                    HoleKind::Unmutated,
                    "../logic",
                    "charpente-tsgen, built from a path, so no oracle of this verdict judges it",
                ),
                r#"[[untested]] function = "../logic: charpente-tsgen, built from a path, so no oracle of this verdict judges it""#,
            ),
            (
                hole(HoleKind::Fence, ".cargo/config.toml", "build.rustflags"),
                r#"[[fence]] at = ".cargo/config.toml""#,
            ),
            (
                hole(HoleKind::FaultRead, "app", "reads_coverage"),
                r#"[[fault_read]] check = "reads_coverage""#,
            ),
        ];
        for (h, want) in cases {
            assert_eq!(entry(&h), want);
            let pasted = entry(&h).replacen("]] ", "]]\n", 1) + "\nwhy = \"w\"\n";
            let mut holes = vec![h.clone(), hole(HoleKind::Fence, "src/other.rs", "x")];
            let args = parse_arguments(&pasted).unwrap_or_else(|e| panic!("{pasted}\n{e}"));
            assert!(
                argue(&mut holes, &args, true, true, Some(&batch(&[]))).is_empty(),
                "{pasted}"
            );
            assert_eq!(
                holes.iter().map(|h| h.argued.is_some()).collect::<Vec<_>>(),
                [true, false],
                "{pasted}"
            );
        }
    }

    /// The names of the checks a sim batch ran.
    fn batch(names: &[&str]) -> BTreeSet<String> {
        names.iter().map(|n| n.to_string()).collect()
    }

    /// A `[[fault_read]]` entry is stale only when no batch has its check. A
    /// read behind a guard runs on some seeds and not others, so an entry
    /// whose check took it in no run this time argues nothing and is still no
    /// reason; one naming a check no batch has is, by name. Where no batch ran,
    /// none is named.
    #[test]
    fn a_fault_read_entry_is_stale_only_when_no_batch_has_its_check() {
        let args = parse_arguments(
            "[[fault_read]]\ncheck = \"guarded\"\nwhy = \"w\"\n\n[[fault_read]]\ncheck = \"gone\"\nwhy = \"w\"\n",
        )
        .unwrap();
        let stale = "verdict.toml: [[fault_read]] \"gone\" argues a hole this run did not find: delete the entry";
        let ran = batch(&["guarded", "other"]);
        assert_eq!(argue(&mut [], &args, true, true, Some(&ran)), [stale]);
        let mut holes = vec![hole(HoleKind::FaultRead, "app", "guarded")];
        assert_eq!(argue(&mut holes, &args, true, true, Some(&ran)), [stale]);
        assert_eq!(holes[0].argued.as_deref(), Some("w"));
        assert!(argue(&mut [], &args, true, true, None).is_empty());
    }

    /// The check a report names with no `read_fault_state`, the first in
    /// registry order, which the verdict refuses: a harness from before the
    /// count would otherwise read as one whose checks read nothing.
    #[test]
    fn a_check_without_the_count_is_named() {
        let counted = serde_json::json!({ "checks": [
            { "check": "a", "read_fault_state": 0 },
            { "check": "b", "read_fault_state": 2 },
        ]});
        assert_eq!(uncounted(&counted), None);
        let older = serde_json::json!({ "checks": [
            { "check": "a", "read_fault_state": 0 },
            { "check": "b" },
            { "check": "c", "read_fault_state": "1" },
        ]});
        assert_eq!(uncounted(&older), Some("b"));
    }

    /// Spec §7's accounting: each check whose runs read fault state is one
    /// `faultread` hole at its package, line 0; a check that read in no run
    /// gives none.
    #[test]
    fn a_check_that_read_fault_state_is_one_hole_at_its_package() {
        let report = serde_json::json!({ "checks": [
            { "check": "reads", "read_fault_state": 3 },
            { "check": "never", "read_fault_state": 0 },
        ]});
        assert_eq!(
            fault_reads("app", &report),
            [Hole {
                kind: HoleKind::FaultRead,
                file: "app".into(),
                line: 0,
                name: "reads".into(),
                argued: None,
            }]
        );
        assert_eq!(
            serde_json::to_value(HoleKind::FaultRead).unwrap(),
            "faultread"
        );
    }

    /// A `faultread` hole is in no file, so `[[file]]` never argues it, even
    /// one whose path is the package's name; only `[[fault_read]]` does.
    #[test]
    fn only_fault_read_argues_a_fault_read_hole() {
        let mut holes = vec![hole(HoleKind::FaultRead, "app", "reads")];
        let args = parse_arguments("[[file]]\npath = \"app\"\nwhy = \"w\"\n").unwrap();
        assert_eq!(
            argue(&mut holes, &args, true, true, Some(&batch(&[]))),
            [
                "verdict.toml: [[file]] \"app\" argues a hole this run did not find: delete the entry"
            ]
        );
        assert_eq!(holes[0].argued, None);
    }

    /// F1: an entry pasted on one line, as a red reason prints it, does not
    /// parse, and the fix line says how an entry is laid out.
    #[test]
    fn an_entry_on_one_line_is_refused_saying_how_to_lay_it_out() {
        let pasted = entry(&hole(
            HoleKind::Fence,
            ".cargo/config.toml",
            "build.rustflags",
        )) + "\nwhy = \"w\"\n";
        let e = parse_arguments(&pasted).unwrap_err();
        assert!(
            e.ends_with("\nfix: it reads five tables, [[untested]], [[survivor]], [[fence]], [[file]] and [[fault_read]], each entry a [[table]] line with its key and its why on the lines under it"),
            "{e}"
        );
    }

    #[test]
    fn an_unknown_table_is_refused_naming_the_five_it_reads() {
        let e = parse_arguments("[[survivors]]\nmutant = \"m\"\nwhy = \"w\"\n").unwrap_err();
        for t in ["untested", "survivor", "fence", "file", "fault_read"] {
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

    /// Each macro hole `walk` finds in `source`, as (line, name).
    fn macro_names(source: &str) -> Vec<(u32, String)> {
        let (_, calls) = walk(source).unwrap();
        macro_holes("src/lib.rs", &calls)
            .into_iter()
            .inspect(|h| {
                assert_eq!(
                    (&h.kind, h.file.as_str()),
                    (&HoleKind::Unmutated, "src/lib.rs")
                )
            })
            .map(|h| (h.line, h.name))
            .collect()
    }

    /// R72 (C), R73: a macro called where an item goes (module level, an
    /// extern block), or anywhere with an item keyword in its input, is a hole
    /// named `<path>!` once per file at its first line, and so is a
    /// `macro_rules!` whose template defines items, at its definition, whose
    /// calls add none, at item level or not. Every other call, std's or any
    /// crate's, in a fn body, an initialiser or an attribute's value, is judged
    /// with its neighbours and is none, nor is test code. The fns the listed
    /// calls define are in no listing, so only the hole can show them.
    #[test]
    fn a_macro_call_where_an_item_goes_or_that_defines_items_is_a_hole() {
        let source = r#"#![doc = include_str!("../README.md")]

macro_rules! define {
    ($($i:item)*) => { $($i)* };
}

macro_rules! define_impl {
    ($t:ty) => {
        impl $t {
            pub fn total(amount: u32, fee: u32) -> u32 {
                amount + fee
            }
        }
    };
}

macro_rules! double {
    ($e:expr) => { $e * 2 };
}

pub struct Charge;
pub struct Fee;

define_impl!(Fee);

const _: () = {
    define! {
        impl Charge {
            pub fn total(amount: u32, fee: u32) -> u32 {
                amount + fee
            }
        }
    }
};

std::thread_local! {
    static N: u32 = 0;
}

other::routes! { a, b }

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const _: () = assert!(N > 0);

extern "C" {
    other::decls! {}
}

pub fn host(a: u32, x: u32) -> u32 {
    other::passthrough! {
        impl Charge {
            pub fn fee(amount: u32) -> u32 {
                amount / 10
            }
        }
    }
    define_impl!(Charge);
    tracing::info!("{}", a * 10);
    let _ = serde_json::json!({"type": 1, "s": x});
    let _: &'static str = other::name!(&'static str);
    other::passthrough!(a);
    macro_rules! triple {
        ($e:expr) => { $e * 3 };
    }
    println!("{}", double!(a) + triple!(a));
    double!(x)
}

#[cfg(test)]
define! {}

#[cfg(test)]
mod tests {
    std::thread_local! {
        static T: u32 = 0;
    }
}
"#;
        assert_eq!(
            macro_names(source),
            [
                (27, "define!".to_string()),
                (7, "macro_rules! define_impl".to_string()),
                (46, "other::decls!".to_string()),
                (50, "other::passthrough!".to_string()),
                (40, "other::routes!".to_string()),
                (36, "std::thread_local!".to_string()),
            ]
        );
        // `[[untested]]` argues one by `<file>: <name>`.
        let (_, calls) = walk(source).unwrap();
        let mut holes = macro_holes("src/lib.rs", &calls);
        let args = parse_arguments(
            "[[untested]]\nfunction = \"src/lib.rs: macro_rules! define_impl\"\nwhy = \"its impls are the store's schema\"\n",
        )
        .unwrap();
        assert!(argue(&mut holes, &args, true, true, Some(&batch(&[]))).is_empty());
        let argued: Vec<bool> = holes.iter().map(|h| h.argued.is_some()).collect();
        assert_eq!(argued, [false, true, false, false, false, false]);
    }

    /// R72 (C), R73: a call where an item goes, in a module or an impl inside
    /// a fn body, is no part of that body, so it is a hole; a local const's
    /// initialiser is judged by its input, a hole only when that defines items.
    #[test]
    fn an_item_position_call_inside_a_fn_body_is_a_hole() {
        let source = "pub fn host() -> u32 {\n    struct L;\n    impl L {\n        other::methods! {}\n    }\n    mod inner {\n        other::items! {}\n    }\n    const K: u32 = other::value!();\n    const J: u32 = other::make! { fn f() -> u32 { 1 } };\n    K + J\n}\n";
        assert_eq!(
            macro_names(source),
            [
                (7, "other::items!".to_string()),
                (10, "other::make!".to_string()),
                (4, "other::methods!".to_string()),
            ]
        );
    }

    /// A4: an item keyword counts only where it begins an item: followed by a
    /// name or a template's `$name`, or `impl` by `<`. An HTML attribute, a fn
    /// pointer type, an inline const, a method named like a keyword and a
    /// `use<..>` bound begin none.
    #[test]
    fn an_item_keyword_counts_only_where_it_begins_an_item() {
        let source = r#"pub fn page(a: S, b: S) -> u32 {
    let _ = maud::html! { input type="checkbox" name="done"; };
    assert_eq!(std::mem::size_of::<fn(u32) -> u32>(), 8);
    let _ = vec![0u8; const { 4 }];
    assert_eq!(a.union(&b).count(), 3);
    let _ = other::bound!(T: Copy + use<'a>);
    other::make! { impl<T> Tr for T {} }
    0
}

macro_rules! named_fn {
    ($n:ident) => { fn $n() {} };
}
"#;
        assert_eq!(
            macro_names(source),
            [
                (11, "macro_rules! named_fn".to_string()),
                (7, "other::make!".to_string()),
            ]
        );
    }

    /// A5, F5: a `#[cfg(test)]` const or static initialiser, an impl's or a
    /// trait's const among them, is test code, so its macro calls are no hole;
    /// cargo-mutants 27.1.0 still lists the fns in one, so they stay sites.
    #[test]
    fn a_test_gated_initialisers_macros_are_test_code_and_its_fns_stay_sites() {
        let source = "#[cfg(test)]\nconst _: () = {\n    other::passthrough! { impl S { fn t() {} } }\n    fn in_test_const() -> u32 {\n        2\n    }\n};\n\n#[cfg(test)]\nstatic S: u32 = other::make! { fn x() -> u32 { 1 } };\n\nimpl S {\n    #[cfg(test)]\n    const K: u32 = other::make! { fn x() -> u32 { 1 } };\n}\n\ntrait T {\n    #[cfg(test)]\n    const K: u32 = other::make! { fn x() -> u32 { 1 } };\n}\n";
        assert_eq!(macro_names(source), Vec::<(u32, String)>::new());
        let names: Vec<String> = functions(source)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(names, ["in_test_const"]);
    }

    /// R72 (C): the seven repo apps and the four agent-built ones call every
    /// macro where a fn body judges it, so none is a hole.
    #[test]
    #[allow(clippy::disallowed_methods)] // reads the apps' sources
    fn no_repo_app_or_agent_built_app_has_a_macro_hole() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut dirs: Vec<std::path::PathBuf> = [
            "crates/sim-fixture",
            "crates/merge-fixture",
            "crates/outbound-fixture",
            "crates/clock-fixture",
            "crates/ts-fixture-app",
            "examples/invoicing",
            "examples/double-charge",
        ]
        .iter()
        .map(|d| repo.join(d).join("src"))
        .collect();
        for experiment in std::fs::read_dir(repo.join("docs/experiments")).unwrap() {
            for attempt in std::fs::read_dir(experiment.unwrap().path())
                .into_iter()
                .flatten()
            {
                let attempt = attempt.unwrap().path();
                if attempt
                    .file_name()
                    .is_some_and(|n| n.to_string_lossy().starts_with("attempt-"))
                {
                    for app in std::fs::read_dir(&attempt).unwrap() {
                        let src = app.unwrap().path().join("src");
                        if src.is_dir() {
                            dirs.push(src);
                        }
                    }
                }
            }
        }
        assert_eq!(dirs.len(), 11, "{dirs:?}");
        let mut files = 0;
        let mut found = Vec::new();
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    files += 1;
                    let (_, calls) = walk(&std::fs::read_to_string(&path).unwrap()).unwrap();
                    found.extend(
                        calls
                            .into_iter()
                            .map(|c| format!("{}:{} {}", path.display(), c.line, c.name)),
                    );
                }
            }
        }
        assert!(files > 20, "{files} files walked");
        assert!(found.is_empty(), "{found:#?}");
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
