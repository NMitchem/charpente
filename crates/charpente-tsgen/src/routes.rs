//! `Contract.routes` -> one method per non-stream route on `class Api`, plus
//! the pieces `events.rs` shares: the case helper, the path expression, and
//! the checks over the class's member namespace.
//!
//! Pure, like `types.rs`: every walk is over an ordered `Vec`, and the two
//! sets here are `BTree`s, so the output is a function of the contract alone
//! (spec §4). Route order is `describe()`'s MOUNT order and is deliberately
//! not sorted — an ordering guaranteed upstream is stronger than one a later
//! edit here can drop.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use charpente::describe::{Contract, RouteInfo};
use charpente::http::HeaderDecl;

use crate::runtime::APIBASE_MEMBERS;
use crate::types::ts_type;

/// The one line of generated doc that says a route needs a credential, shared
/// so the request and subscribe emitters cannot drift apart on its wording.
pub(crate) const AUTH_DOC: &str = "  /** Requires a session token: call `setToken` first. */\n";

/// snake_case -> camelCase (`capitalize_first: false`) or PascalCase (true).
///
/// The ONE case conversion in this crate (amendment D5), and the only
/// direction that is a function at all: `#[event]`'s acronym rule maps
/// `HTTPServer` to `http_server`, so nothing recovers a PascalCase name from
/// a snake_case one (ruling 46). Never write the inverse.
fn cased(snake: &str, capitalize_first: bool) -> String {
    let mut out = String::with_capacity(snake.len());
    let mut up = capitalize_first;
    for ch in snake.chars() {
        if ch == '_' {
            up = true;
        } else if up {
            out.push(ch.to_ascii_uppercase());
            up = false;
        } else {
            out.push(ch);
        }
    }
    out
}

pub(crate) fn camel(snake: &str) -> String {
    cased(snake, false)
}

pub(crate) fn pascal(snake: &str) -> String {
    cased(snake, true)
}

/// Every route contributes exactly one member to `class Api` — a request
/// method or a subscribe method — so both kinds share one namespace and are
/// checked together, before a byte is emitted. Both failures below render a
/// TypeScript file `tsc` rejects (or, worse, silently accepts with one route
/// gone) in an app author's build, pointing at generated code they did not
/// write; a named panic here is the better failure (hard rule 4).
pub(crate) fn check_member_names(c: &Contract) {
    let mut seen: BTreeMap<String, &'static str> = BTreeMap::new();
    for r in &c.routes {
        let m = camel(r.name);
        assert!(
            !m.is_empty(),
            "emit_client: route `{} {}` generates an empty client method name — its handler \
             name {:?} camel-cases to nothing; rename the Rust handler",
            r.method,
            r.pattern,
            r.name
        );
        assert!(
            !APIBASE_MEMBERS.contains(&m.as_str()),
            "emit_client: route `{}` (`{} {}`) generates a client method `{m}` that shadows a \
             member of the generated `ApiBase` ({}) — the generated class extends `ApiBase`, so \
             this route would replace the transport it is itself trying to call; rename the Rust \
             handler so its camelCase name differs",
            r.name,
            r.method,
            r.pattern,
            APIBASE_MEMBERS.join(", ")
        );
        if let Some(prev) = seen.insert(m.clone(), r.name) {
            panic!(
                "emit_client: two routes generate the same client method `{m}` — Rust handlers \
                 `{prev}` and `{}` (`{} {}`). TypeScript keeps only the last declaration of a \
                 class member, so one of the two routes would silently become unreachable from \
                 the client; rename one handler so their camelCase names differ",
                r.name, r.method, r.pattern
            );
        }
    }
}

/// The typed arguments a route's path params contribute, in path order, then
/// one per declared header, in declaration order. `trailing` names the
/// argument the caller appends after them (`body`, `opts`) so a path param
/// cannot collide with it; pass `""` when there is none.
pub(crate) fn param_args(r: &RouteInfo, trailing: &str) -> Vec<String> {
    assert!(
        !r.stream || r.headers.is_empty(),
        "emit_client: stream route `{}` (`{} {}`) declares the header `{}`, and a generated \
         subscribe method sends no declared header; `#[route]` refuses `headers(…)` on an SSE \
         route, so drop it from the hand-built `Route`",
        r.name,
        r.method,
        r.pattern,
        r.headers[0].name
    );
    // The names the generated method itself binds or calls, refused to an
    // argument only where the method has them (R14): `body` when the route
    // takes one, `intent` when the method takes `intent?`, and `newIntent`
    // when it calls `newIntent()` (`intent?`, or an own intent header the
    // caller may leave `undefined`).
    let has_body = r.request.is_some() || r.raw_body;
    let own = own_intent(r);
    let takes_intent = r.intent.is_some() && own.is_none();
    let calls_new_intent = r.intent.is_some() && !own.is_some_and(|d| d.required);
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut args = Vec::new();
    for p in &r.params {
        let n = camel(p.name);
        assert!(
            n != "intent" || !takes_intent,
            "emit_client: route `{}` (`{} {}`) has a path param `:{}` whose client argument is \
             `intent`, which collides with the `intent` argument the generated write method \
             already takes; rename the param in the route pattern and handler",
            r.name,
            r.method,
            r.pattern,
            p.name
        );
        assert!(
            n != "newIntent" || !calls_new_intent,
            "emit_client: route `{}` (`{} {}`) has a path param `:{}` whose client argument is \
             `newIntent`, which shadows the runtime's `newIntent()` that the generated write \
             method calls to mint an intent when none is passed; rename the param in the route \
             pattern and handler",
            r.name,
            r.method,
            r.pattern,
            p.name
        );
        assert!(
            n != trailing,
            "emit_client: route `{}` (`{} {}`) has a path param `:{}` whose client argument is \
             `{n}`, which collides with the `{trailing}` argument the generated method already \
             takes; rename the param in the route pattern and handler",
            r.name,
            r.method,
            r.pattern,
            p.name
        );
        assert!(
            seen.insert(n.clone()),
            "emit_client: route `{}` (`{} {}`) has two path params whose client arguments are \
             both `{n}` (`:{}` is one of them) — rename one in the route pattern and handler so \
             their camelCase names differ",
            r.name,
            r.method,
            r.pattern,
            p.name
        );
        let ctx = format!("path param `:{}` of route `{}`", p.name, r.name);
        args.push(format!("{n}: {}", ts_type(&p.schema, &ctx)));
    }
    for h in &r.headers {
        let n = camel(h.arg);
        let site = format!(
            "emit_client: route `{}` (`{} {}`) has a header argument `{}` (`{}`) whose client \
             argument",
            r.name, r.method, r.pattern, h.arg, h.name
        );
        let fix = "rename the argument in `headers(…)` and the handler";
        assert!(
            n != "body" || !has_body,
            "{site} is `body`, the name a generated method gives its request body; {fix}"
        );
        assert!(
            n != "intent" || !takes_intent,
            "{site} is `intent`, the name a generated write method gives its intent id; {fix}"
        );
        assert!(
            n != "newIntent" || !calls_new_intent,
            "{site} is `newIntent`, which would shadow the runtime's `newIntent()` that a \
             generated write method calls to mint an intent id; {fix}"
        );
        assert!(
            seen.insert(n.clone()),
            "{site} `{n}` is already a path param's or another header's; rename one so their \
             camelCase names differ (a header's argument in `headers(…)` and the handler, a \
             path param in the route pattern and the handler)"
        );
        // `string | undefined`, not `name?:`: a required body may follow.
        let ty = if h.required {
            "string"
        } else {
            "string | undefined"
        };
        args.push(format!("{n}: {ty}"));
    }
    args
}

/// The declared header that is also the route's intent header, if any. Its
/// argument then carries the intent id, and the method takes no `intent?`
/// (one writer per header, spec §8).
fn own_intent(r: &RouteInfo) -> Option<&HeaderDecl> {
    let intent = r.intent?;
    r.headers
        .iter()
        .find(|h| h.name.eq_ignore_ascii_case(intent))
}

/// The request path as a TypeScript expression: a plain string literal when
/// the pattern names no params, a template literal substituting each `:name`
/// otherwise.
///
/// Patterns are colon-prefixed and charpente has no brace syntax at all —
/// both `#[route]` (`charpente-macros/src/route.rs`) and the router
/// (`charpente/src/http/router.rs`) parse a segment with `strip_prefix(':')`
/// (amendment D2).
pub(crate) fn path_expr(r: &RouteInfo) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut substituted = 0usize;
    for seg in r.pattern.split('/') {
        match seg.strip_prefix(':') {
            Some(name) => {
                let p = r.params.iter().find(|p| p.name == name).unwrap_or_else(|| {
                    panic!(
                        "emit_client: route `{}` (`{} {}`) declares a `:param` the contract has \
                         no ParamInfo for: `:{name}`. The pattern and the handler's argument \
                         list disagree, so nothing could be substituted and the client would \
                         request the literal text `:{name}`; add the param to the handler \
                         signature, or drop `:{name}` from the pattern",
                        r.name, r.method, r.pattern
                    )
                });
                substituted += 1;
                parts.push(format!("${{encodeURIComponent({})}}", camel(p.name)));
            }
            None => parts.push(seg.to_string()),
        }
    }
    assert!(
        substituted == r.params.len(),
        "emit_client: route `{}` (`{} {}`) carries {} ParamInfo entries but its pattern names \
         {substituted} `:param`s — a param the pattern never mentions has no place to be \
         substituted, so the generated method would take an argument it silently drops",
        r.name,
        r.method,
        r.pattern,
        r.params.len()
    );
    if substituted == 0 {
        return format!("{:?}", r.pattern);
    }
    assert!(
        !r.pattern.contains('`') && !r.pattern.contains('\\') && !r.pattern.contains("${"),
        "emit_client: route `{}`'s pattern {:?} contains text a TypeScript template literal \
         would interpret (a backtick, a backslash, or `${{`), and the substituted path must be \
         a template literal; remove it from the route pattern",
        r.name,
        r.pattern
    );
    format!("`{}`", parts.join("/"))
}

/// One `async` method per non-stream route, in mount order.
pub(crate) fn emit_methods(c: &Contract) -> String {
    let types = crate::revive::type_map(c);
    let mut out = String::new();
    for r in c.routes.iter().filter(|r| !r.stream) {
        let ok = ts_type(&r.response, &format!("response of route `{}`", r.name));
        let mut err = ts_type(&r.error, &format!("error of route `{}`", r.name));
        if let Some(c) = &r.conflict {
            let ctx = format!("conflict of route `{}`", r.name);
            err = format!("{err} | Conflict<{}>", ts_type(c, &ctx));
        }
        let has_body = r.request.is_some() || r.raw_body;
        let mut args = param_args(r, if has_body { "body" } else { "" });
        if let Some(req) = &r.request {
            let ctx = format!("request body of route `{}`", r.name);
            args.push(format!("body: {}", ts_type(req, &ctx)));
        } else if r.raw_body {
            // `<ArrayBuffer>`: tsc 5.9.3 refuses a bare `Uint8Array` as
            // `BodyInit`, and fetch sends a view over a `SharedArrayBuffer`
            // as its comma-joined decimal text (Node v24.13.1, run).
            args.push("body: string | Uint8Array<ArrayBuffer>".to_string());
        }
        // `request`'s trailing arguments, in order: the body, the intent
        // tuple, the declared headers, `raw`. A route with no body must not
        // pass one: `ApiBase.request` keys `content-type: application/json`
        // off `body !== undefined`, so forwarding an absent body would
        // announce a body it does not send. An empty slot is `undefined`,
        // and trailing empty slots are dropped, so a route that declares no
        // header and takes no raw body calls `request` exactly as it did
        // before F2.
        let own = own_intent(r);
        let intent = match (r.intent, own) {
            (None, _) => "undefined".to_string(),
            (Some(h), None) => {
                args.push("intent?: string".to_string());
                format!("[{:?}, intent ?? newIntent()]", h.to_lowercase())
            }
            (Some(h), Some(d)) if d.required => {
                format!("[{:?}, {}]", h.to_lowercase(), camel(d.arg))
            }
            (Some(h), Some(d)) => {
                format!("[{:?}, {} ?? newIntent()]", h.to_lowercase(), camel(d.arg))
            }
        };
        let record: Vec<String> = r
            .headers
            .iter()
            .filter(|h| !own.is_some_and(|d| std::ptr::eq(d, *h)))
            .map(|h| format!("{:?}: {}", h.name.to_lowercase(), camel(h.arg)))
            .collect();
        let mut slots = vec![
            if has_body { "body" } else { "undefined" }.to_string(),
            intent,
            if record.is_empty() {
                "undefined".to_string()
            } else {
                format!("{{ {} }}", record.join(", "))
            },
            if r.raw_body { "true" } else { "undefined" }.to_string(),
        ];
        while slots.last().is_some_and(|s| s == "undefined") {
            slots.pop();
        }
        let tail: String = slots.iter().map(|s| format!(", {s}")).collect();
        if r.auth {
            out.push_str(AUTH_DOC);
        }
        let _ = writeln!(
            out,
            "  async {}({}): Promise<Result<{ok}, {err}>> {{",
            camel(r.name),
            args.join(", ")
        );
        // Chunk B1b: a route whose response or error transitively contains
        // an `Int64` (chunk-b1a-brief.md's decision, restated in
        // chunk-b1b-brief.md A2) gets its result revived HERE, in the
        // generated method — `request()` itself keeps its plain
        // `parsed as T` / `parsed as E` verbatim, unchanged since B1a. The
        // common case (no `Int64` anywhere in either half) stays the exact
        // one-line `return this.request(...)` it always was (A5).
        // `__r`, not `r`: every argument is a camelCased Rust name, which
        // never holds `_`, so no path param or header can shadow it (R17).
        let ok_expr = crate::revive::revive_expr(&r.response, "__r.data", &types, 0);
        let mut err_expr = crate::revive::revive_expr(&r.error, "__r.error", &types, 0);
        if let Some(c) = &r.conflict {
            // `ApiError` never needs reviving, so a body without `conflict`
            // passes through untouched.
            if let Some(v) = crate::revive::revive_expr(c, "__r.error.conflict", &types, 0) {
                let base = err_expr.unwrap_or_else(|| "__r.error".to_string());
                err_expr = Some(format!(
                    "(\"conflict\" in __r.error ? {{ conflict: {v} }} : {base})"
                ));
            }
        }
        if ok_expr.is_none() && err_expr.is_none() {
            let _ = writeln!(
                out,
                "    return this.request<{ok}, {err}>({:?}, {}{tail});",
                r.method,
                path_expr(r)
            );
        } else {
            let _ = writeln!(
                out,
                "    const __r = await this.request<{ok}, {err}>({:?}, {}{tail});",
                r.method,
                path_expr(r)
            );
            let data = ok_expr.unwrap_or_else(|| "__r.data".to_string());
            let error = err_expr.unwrap_or_else(|| "__r.error".to_string());
            let _ = writeln!(
                out,
                "    return __r.ok ? {{ ok: true, data: {data} }} : {{ ok: false, status: __r.status, error: {error} }};"
            );
        }
        out.push_str("  }\n\n");
    }
    out
}
