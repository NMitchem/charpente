//! `#[route(METHOD "/path/:param", auth | public | public(Scope)[, cross_tenant][, emits(Ev, …)]
//! [, intent = header("…")][, headers(arg = "Name", …)][, status = 200 | 201 | 202])]`
//! (DESIGN.md §3, specs 2026-07-02-http-layer, 2026-08-20-ts-client-codegen §2,
//! 2026-08-30-tenant-scoping §3, 2026-11-22-retry-safe-writes §4.1,
//! 2026-12-02-route-headers-raw-body §4 and 2026-12-02-route-status-conflict
//! §4): validates the handler signature against the path and emits typed
//! extraction glue plus a `RouteDef` marker struct. The argument convention
//! — `tx`, one arg per `:param` by name in path order, one arg per declared
//! header by its binding in declaration order, at most one body arg (JSON, or
//! `RawBody`), an optional `cap: &CrossTenant` on a `cross_tenant` route,
//! optional trailing `ctx`, and a return type of `Result<T, ApiError>` or
//! `Result<T, Conflict<C>>` — is enforced here with errors that name the
//! contract and the fix.

use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{
    Error, FnArg, GenericArgument, Ident, ItemFn, LitInt, LitStr, Pat, PatType, PathArguments,
    ReturnType, Token, Type, parenthesized,
};

pub(crate) struct RouteArgs {
    method: Ident,
    path: LitStr,
    auth: bool,
    /// `public` — the explicit declaration that anonymous callers reach this
    /// handler (default-secure spec §2). Expands to nothing: a `public` route
    /// is what a bare route was before absence became a refusal. Exactly one
    /// of `auth`/`public` is required (checked in `expand`, where the handler
    /// name is known for the message).
    public: bool,
    /// `public(Scope)` — the declaration that every caller, credentialed or
    /// not, may act inside the `Scope` tenant this route opens, with no
    /// `authorize` (job-tenancy spec §4). `Some` implies `public`.
    public_scope: Option<syn::Path>,
    /// `cross_tenant` — the declared capability to enumerate a scoped table
    /// across every tenant (tenant-scoping spec §3). Drives two things: the
    /// `cap: &CrossTenant` argument the glue may fill, and the flag
    /// `charpente describe` lists so the audit is an inventory.
    cross_tenant: bool,
    /// The event types a stream route declares with `emits(Ev, …)`
    /// (TS-codegen spec §2) — empty when the attribute carries none, which
    /// is every non-stream route and any stream route that has not adopted
    /// the declaration.
    emits: Vec<Ident>,
    /// `intent = header("…")` — the header a webhook route reads its intent
    /// id from, its sender's own (retry-safe writes spec §4.1). `None` reads
    /// `Idempotency-Key`. Refused on a GET or SSE route in `expand`.
    intent: Option<LitStr>,
    /// `headers(arg = "Name", …)` — each request header the handler reads,
    /// as (binding, name) in declaration order (route-headers spec §4). Empty
    /// when the clause is absent: `headers()` is refused, so non-empty also
    /// means the clause was given.
    pub(crate) headers: Vec<(Ident, LitStr)>,
    /// `status = 200 | 201 | 202` — the status a success answers (route
    /// status and conflict spec §4). `None` answers 200. `Parse` admits only
    /// those three values; 201 and 202 are refused on a GET or SSE route in
    /// `expand`.
    status: Option<LitInt>,
}

impl Parse for RouteArgs {
    fn parse(input: ParseStream) -> syn::Result<RouteArgs> {
        let method: Ident = input.parse().map_err(|e| {
            Error::new(
                e.span(),
                "write `#[route(METHOD \"/path\", auth | public | public(<Scope>))]` — e.g. \
                 #[route(GET \"/notes/:id\", auth)]",
            )
        })?;
        let path: LitStr = input.parse().map_err(|e| {
            Error::new(
                e.span(),
                "the route path must be a string literal — e.g. #[route(GET \"/notes/:id\", auth)]",
            )
        })?;
        let mut auth = false;
        let mut public = false;
        let mut public_scope: Option<syn::Path> = None;
        let mut cross_tenant = false;
        let mut emits: Vec<Ident> = Vec::new();
        let mut intent: Option<LitStr> = None;
        let mut headers: Vec<(Ident, LitStr)> = Vec::new();
        let mut status: Option<LitInt> = None;
        while input.peek(Token![,]) {
            input.parse::<Token![,]>()?;
            let flag: Ident = input.parse().map_err(|e| Error::new(e.span(), FLAGS))?;
            if flag == "auth" {
                if auth {
                    return Err(Error::new(
                        flag.span(),
                        "`auth` given twice — write it once",
                    ));
                }
                if public {
                    return Err(Error::new(flag.span(), ONE_OR_THE_OTHER));
                }
                auth = true;
            } else if flag == "public" {
                if public {
                    return Err(Error::new(
                        flag.span(),
                        "`public` given twice — write it once",
                    ));
                }
                if auth {
                    return Err(Error::new(flag.span(), ONE_OR_THE_OTHER));
                }
                public = true;
                if input.peek(syn::token::Paren) {
                    let content;
                    parenthesized!(content in input);
                    let mut scopes = content.parse_terminated(syn::Path::parse, Token![,])?;
                    if scopes.len() != 1 {
                        return Err(Error::new(flag.span(), PUBLIC_SCOPE_ARITY));
                    }
                    public_scope = scopes.pop().map(|pair| pair.into_value());
                }
            } else if flag == "cross_tenant" {
                if cross_tenant {
                    return Err(Error::new(
                        flag.span(),
                        "`cross_tenant` given twice — write it once",
                    ));
                }
                cross_tenant = true;
            } else if flag == "emits" {
                // Non-empty means an earlier `emits(...)` clause landed:
                // `emits()` is refused below, so the vector cannot be
                // non-empty for any other reason.
                if !emits.is_empty() {
                    return Err(Error::new(
                        flag.span(),
                        "`emits(...)` given twice — a route declares one set, so name every \
                         event in one list: `emits(NoteAdded, NoteRemoved)`",
                    ));
                }
                // Peeked, not left to `parenthesized!`: that macro's own
                // early return is syn's generic "expected parentheses",
                // which names no fix (hard rule 5). `emits` with the
                // parentheses forgotten is a realistic typo, so it gets a
                // charpente message like every other branch here.
                if !input.peek(syn::token::Paren) {
                    return Err(Error::new(
                        flag.span(),
                        "emits takes a parenthesized list of #[event] types — write \
                         `emits(NoteAdded, NoteRemoved)`",
                    ));
                }
                let content;
                parenthesized!(content in input);
                let names = content.parse_terminated(Ident::parse, Token![,])?;
                if names.is_empty() {
                    return Err(Error::new(
                        flag.span(),
                        "emits(...) must name at least one #[event] type — write \
                         `emits(NoteAdded, NoteRemoved)`, or drop it",
                    ));
                }
                for name in names {
                    if emits.contains(&name) {
                        return Err(Error::new(
                            name.span(),
                            format!(
                                "`{name}` is named twice in emits(...) — a stream declares each \
                                 event type once, and a repeat would put the same member in a \
                                 generated client's union twice; write it once"
                            ),
                        ));
                    }
                    emits.push(name);
                }
            } else if flag == "intent" {
                if intent.is_some() {
                    return Err(Error::new(
                        flag.span(),
                        "`intent` given twice — write it once",
                    ));
                }
                // Each step's error is the house form, spanned at what broke
                // it: syn's own ("expected `=`", "expected parentheses")
                // name no fix (hard rule 5). The paren is peeked, as
                // `emits` does, since `parenthesized!` returns syn's text.
                let form = |e: Error| Error::new(e.span(), INTENT_FORM);
                input.parse::<Token![=]>().map_err(form)?;
                let source: Ident = input.parse().map_err(form)?;
                if source != "header" || !input.peek(syn::token::Paren) {
                    return Err(Error::new(source.span(), INTENT_FORM));
                }
                let content;
                parenthesized!(content in input);
                let name: LitStr = content.parse().map_err(form)?;
                if !content.is_empty() {
                    return Err(content.error(INTENT_FORM));
                }
                // A name no request can carry would refuse every write with a
                // 400 its sender cannot fix.
                let value = name.value();
                if !is_header_name(&value) {
                    return Err(Error::new(
                        name.span(),
                        format!(
                            "`intent = header(\"{value}\")` names no valid header: a header name \
                             is letters, digits and !#$%&'*+-.^_`|~"
                        ),
                    ));
                }
                // The id is stored raw in the record of answered writes, so
                // a credential header's value would sit on disk as it was
                // sent (DESIGN §8). A sender's event id is never one.
                if is_credential_header(&value) {
                    return Err(Error::new(
                        name.span(),
                        format!(
                            "`intent = header(\"{value}\")` names a credential header: charpente \
                             stores a write's intent id raw in its record of answered writes, \
                             and a credential must never reach disk (DESIGN §8) — a webhook \
                             names its sender's event-id header, such as \
                             `intent = header(\"X-Event-Id\")`, never a credential header"
                        ),
                    ));
                }
                intent = Some(name);
            } else if flag == "headers" {
                if !headers.is_empty() {
                    return Err(Error::new(
                        flag.span(),
                        "`headers` given twice — write it once",
                    ));
                }
                // A stream's handler shape is fixed and its path reads no
                // declared header, so the clause would be dropped in silence.
                if method == "SSE" {
                    return Err(Error::new(
                        flag.span(),
                        "`headers(…)` is for a GET, POST, PUT, PATCH or DELETE route; an SSE \
                         route reads no declared header",
                    ));
                }
                // Peeked, as `emits` does: `parenthesized!`'s own error is
                // syn's, which names no fix (hard rule 5).
                if !input.peek(syn::token::Paren) {
                    return Err(Error::new(flag.span(), HEADERS_FORM));
                }
                let content;
                parenthesized!(content in input);
                if content.is_empty() {
                    return Err(Error::new(
                        flag.span(),
                        "`headers()` names no header — bind one, such as \
                         `headers(sig = \"X-Signature\")`, or drop it",
                    ));
                }
                let form = |e: Error| Error::new(e.span(), HEADERS_FORM);
                loop {
                    let arg: Ident = content.parse().map_err(form)?;
                    content.parse::<Token![=]>().map_err(form)?;
                    let name: LitStr = content.parse().map_err(form)?;
                    let value = name.value();
                    if RESERVED_ARGS.contains(&arg.to_string().as_str()) {
                        return Err(Error::new(
                            arg.span(),
                            format!(
                                "`headers({arg} = …)` binds a name the argument convention \
                                 already uses (`tx`, `cap`, `ctx`) — bind the header to another \
                                 name"
                            ),
                        ));
                    }
                    if !is_header_name(&value) {
                        return Err(Error::new(
                            name.span(),
                            format!(
                                "`headers({arg} = \"{value}\")` names no valid header: a header \
                                 name is letters, digits and !#$%&'*+-.^_`|~"
                            ),
                        ));
                    }
                    // The auth ladder resolves a credential and keeps only
                    // its hash (DESIGN §8); an argument bound to one would
                    // hand the raw value to app code the ladder never vouched
                    // for.
                    if is_credential_header(&value) {
                        return Err(Error::new(
                            name.span(),
                            format!(
                                "`headers({arg} = \"{value}\")` names a credential header: \
                                 charpente reads credentials in one place, the auth ladder, and \
                                 never keeps one raw (DESIGN §8) — declare the route `auth` and \
                                 read the caller through `ctx.principal()`"
                            ),
                        ));
                    }
                    if headers
                        .iter()
                        .any(|(_, bound)| bound.value().eq_ignore_ascii_case(&value))
                    {
                        return Err(Error::new(
                            name.span(),
                            format!(
                                "`headers(…)` names `{value}` twice — one header binds one \
                                 argument"
                            ),
                        ));
                    }
                    headers.push((arg, name));
                    if content.is_empty() {
                        break;
                    }
                    content.parse::<Token![,]>().map_err(form)?;
                    if content.is_empty() {
                        break;
                    }
                }
            } else if flag == "status" {
                if status.is_some() {
                    return Err(Error::new(
                        flag.span(),
                        "`status` given twice — write it once",
                    ));
                }
                // syn's own "expected `=`" and "expected integer literal"
                // name no fix (hard rule 5).
                let form = |e: Error| Error::new(e.span(), STATUS_FORM);
                input.parse::<Token![=]>().map_err(form)?;
                let value: LitInt = input.parse().map_err(form)?;
                // A route answers its value as JSON, so its success is a
                // status that carries a body; 204 is the likeliest slip.
                if !matches!(value.base10_parse::<u16>(), Ok(200..=202)) {
                    return Err(Error::new(
                        value.span(),
                        format!(
                            "`status = {}`: a #[route] answers 200, 201 or 202 on success, with \
                             its value as JSON — write one of those, or drop `status` for 200",
                            value.base10_digits()
                        ),
                    ));
                }
                status = Some(value);
            } else {
                return Err(Error::new(flag.span(), FLAGS));
            }
        }
        if !input.is_empty() {
            return Err(input.error("unexpected tokens after the route flags"));
        }
        Ok(RouteArgs {
            method,
            path,
            auth,
            public,
            public_scope,
            cross_tenant,
            emits,
            intent,
            headers,
            status,
        })
    }
}

/// The one wording for "that isn't a route flag", shared by the two sites
/// that can reach it (a non-identifier token, and an identifier that isn't
/// one of the flags) so they cannot drift apart. Pinned by
/// `docs/GUIDE.md`'s error catalog (hard rule 5).
const FLAGS: &str = "a route flag is `auth`, `public`, `public(<Scope>)`, `cross_tenant`, \
                     `emits(Ev, …)`, `intent = header(\"…\")`, `headers(arg = \"…\")` or \
                     `status = 201` — write \
                     `#[route(GET \"/path\", auth)]`, \
                     `#[route(GET \"/path\", public)]`, \
                     `#[route(GET \"/orgs/:org/status\", public(Org))]`, \
                     `#[route(SSE \"/path\", emits(NoteAdded, NoteRemoved))]`, \
                     `#[route(POST \"/hooks/deliveries\", public, intent = header(\"X-Event-Id\"))]`, \
                     `#[route(POST \"/hooks/deliveries\", public, headers(sig = \"X-Signature\"))]`, \
                     or `#[route(POST \"/notes\", auth, status = 201)]`";

/// `status` written as anything but `status = <integer>`, spanned at
/// whatever broke the form.
const STATUS_FORM: &str =
    "`status` takes the success status a route answers: `status = 201` (or 200, 202)";

/// `Conflict` with no type argument, or more than one.
const CONFLICT_ARITY: &str =
    "`Conflict` takes the type of the route's conflict body: `Conflict<YourConflict>`";

/// `intent` written as anything but `intent = header("<name>")`, the one
/// source of a webhook's id in v1 (retry-safe writes spec §4.1).
const INTENT_FORM: &str =
    "`intent` takes the header a sender's id arrives in: `intent = header(\"X-Event-Id\")`";

/// `headers` written as anything but `headers(arg = "Name", …)`, spanned at
/// whatever broke the form.
const HEADERS_FORM: &str = "`headers` binds each header a route reads to an argument: \
                            `headers(sig = \"X-Signature\")`";

/// The argument names the convention already gives a meaning, which a header
/// binding may not take.
const RESERVED_ARGS: [&str; 3] = ["tx", "cap", "ctx"];

/// The headers that carry a credential, lowercase. Neither `intent` nor
/// `headers(…)` may name one: charpente reads a credential only through the
/// auth ladder, which keeps its hash, never the value (DESIGN §8).
const CREDENTIAL_HEADERS: [&str; 3] = ["authorization", "proxy-authorization", "cookie"];

fn is_credential_header(name: &str) -> bool {
    CREDENTIAL_HEADERS
        .iter()
        .any(|credential| name.eq_ignore_ascii_case(credential))
}

/// RFC 9110's token: the bytes a header name is made of.
fn is_header_name(name: &str) -> bool {
    let tchar = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
    !name.is_empty() && name.bytes().all(tchar)
}

/// A route answers "who reaches this handler" once. Shared by the two
/// branches that can see both flags so the wording cannot drift.
const ONE_OR_THE_OTHER: &str =
    "`auth` and `public` on one route — a route is one or the other; drop one";

/// `public(...)` with no path, or with several. Spanned at the flag, the one
/// token both shapes share.
const PUBLIC_SCOPE_ARITY: &str = "`public(...)` names exactly one tenant scope type — write \
                                  `public(Org)`, or plain `public` if anonymous callers enter \
                                  no tenant here";

/// The refusal for a handler that takes the capability token on a route
/// that never declared it — the compile error tenant-scoping spec §3 calls
/// for. Names the contract, the site (the argument's own span, and the route
/// by its method and path) and the fix (hard rule 5). The fix names the one
/// flag to add and restates no attribute, so the route's other flags — its
/// stance, `emits(…)`, any later one — cannot drop out of a pasted fix
/// (tenancy-completion spec §7, item 12). Shared by both route flavors so the
/// two cannot drift.
fn undeclared_capability(name: &str, args: &RouteArgs, pat: &PatType) -> Error {
    let method = &args.method;
    let path = args.path.value();
    Error::new(
        pat.span(),
        format!(
            "`{name}` takes `cap: &CrossTenant`, but its `#[route({method} \"{path}\", …)]` \
             does not declare `cross_tenant` — enumerating a scoped table across every \
             tenant (`tx.across_tenants`) and fanning a job out into a tenant the route \
             names (`tx.enqueue_in`) are one declared capability, and `charpente describe` \
             lists every route that declared it. Add `cross_tenant` to that attribute's \
             flags, keeping the others, or drop the `cap` argument and read or enqueue in \
             one tenant through `tx.scope::<Org>(org, ctx)?`"
        ),
    )
}

fn arg_name(pat: &PatType) -> Option<String> {
    match &*pat.pat {
        Pat::Ident(ident) => Some(ident.ident.to_string()),
        _ => None,
    }
}

/// The marker struct's visibility (0.4.0 A.5): `pub` as written, and
/// `pub(crate)` for every other handler, since `routes![…]` may name the
/// marker from anywhere in the crate. A private, `pub(self)`, `pub(super)` or
/// `pub(in path)` handler's own visibility would give E0603 on a struct the
/// app never wrote. Widening is safe: the marker is inert, and the impl that
/// calls the handler stays in the handler's module.
fn marker_vis(vis: &syn::Visibility) -> TokenStream {
    match vis {
        syn::Visibility::Public(_) => quote!(#vis),
        _ => quote!(pub(crate)),
    }
}

/// `public(Scope)`'s emission: the `PublicScope` the `Route` carries. `name`
/// is read through `::charpente::tenant::tenant_name`. Its `TenantScope`
/// bound refuses a scope type with no membership check, with the same
/// diagnostic `#[table(scoped_by = …)]` gives, spanned at the path inside
/// `public(...)`.
fn public_scope_tokens(args: &RouteArgs) -> TokenStream {
    let Some(path) = &args.public_scope else {
        return quote! { ::std::option::Option::None };
    };
    quote! {
        ::std::option::Option::Some(::charpente::http::PublicScope {
            name: ::charpente::tenant::tenant_name::<#path>(),
            type_id: ::std::any::TypeId::of::<#path>,
            type_name: ::std::any::type_name::<#path>,
        })
    }
}

pub(crate) fn expand(args: RouteArgs, func: ItemFn) -> syn::Result<TokenStream> {
    if !args.auth && !args.public {
        let name = &func.sig.ident;
        let method = &args.method;
        let path = args.path.value();
        return Err(Error::new(
            args.path.span(),
            format!(
                "`{name}` declares neither `auth` nor `public` — a route says which callers \
                 reach it. Add one of these to the flags of its \
                 `#[route({method} \"{path}\", …)]`, keeping any it already has: `auth` to \
                 require a principal (`ctx.principal()` is `Some`), `public` to serve anonymous \
                 callers, or `public(Org)` to also let every caller act inside the `Org` tenant \
                 it opens. None is the default."
            ),
        ));
    }
    if !args.emits.is_empty() && args.method != "SSE" {
        return Err(Error::new(
            args.path.span(),
            "emits(...) applies to SSE routes only — a plain route returns one response, \
             not a stream of events; drop emits(...), or change this route's method to `SSE`, \
             keeping its path and flags",
        ));
    }
    // An SSE route registers as a GET (`expand_sse`), and the request path
    // reads no intent on either, so the word would be dropped in silence.
    if let Some(header) = &args.intent
        && (args.method == "GET" || args.method == "SSE")
    {
        return Err(Error::new(
            header.span(),
            "`intent` is for a write route (POST, PUT, PATCH or DELETE); a GET route carries no \
             intent",
        ));
    }
    // A read creates and accepts nothing. `status = 200` is redundant on one,
    // not wrong, so only 201 and 202 are refused (spec §4).
    if let Some(status) = &args.status
        && (args.method == "GET" || args.method == "SSE")
        && status_code(&args) != 200
    {
        let route = if args.method == "GET" {
            "a GET route"
        } else {
            "an SSE route"
        };
        return Err(Error::new(
            status.span(),
            format!(
                "`status = {}` on {route}: a read creates and accepts nothing, so it answers 200 \
                 — drop `status`",
                status.base10_digits()
            ),
        ));
    }
    if args.method == "SSE" {
        return expand_sse(args, func);
    }
    expand_http(args, func)
}

/// The success status a route declared, 200 when it wrote none.
fn status_code(args: &RouteArgs) -> u16 {
    args.status.as_ref().map_or(200, |status| {
        status
            .base10_parse()
            .expect("`Parse` admits only 200, 201 and 202")
    })
}

fn expand_http(args: RouteArgs, func: ItemFn) -> syn::Result<TokenStream> {
    let method_variant = match args.method.to_string().as_str() {
        "GET" => quote!(Get),
        "POST" => quote!(Post),
        "PUT" => quote!(Put),
        "PATCH" => quote!(Patch),
        "DELETE" => quote!(Delete),
        other => {
            return Err(Error::new(
                args.method.span(),
                format!("unknown method {other} — one of GET, POST, PUT, PATCH, DELETE, SSE"),
            ));
        }
    };
    let pattern = args.path.value();
    if !pattern.starts_with('/') {
        return Err(Error::new(
            args.path.span(),
            format!("route path must start with '/' — got \"{pattern}\""),
        ));
    }
    let params: Vec<String> = pattern[1..]
        .split('/')
        .filter_map(|s| s.strip_prefix(':').map(str::to_string))
        .collect();
    if params.iter().any(String::is_empty) {
        return Err(Error::new(
            args.path.span(),
            format!("empty :param name in \"{pattern}\""),
        ));
    }

    let name = &func.sig.ident;
    let name_str = name.to_string();
    let vis = marker_vis(&func.vis);

    let mut inputs = func.sig.inputs.iter();
    let tx_ok = matches!(
        inputs.next(),
        Some(FnArg::Typed(pat)) if arg_name(pat).as_deref() == Some("tx")
    );
    if !tx_ok {
        return Err(Error::new(
            func.sig.span(),
            format!(
                "a #[route] handler's first argument must be `tx: &mut Tx` — `{name_str}` is missing it"
            ),
        ));
    }
    let rest: Vec<&PatType> = inputs
        .map(|arg| match arg {
            FnArg::Typed(pat) => Ok(pat),
            FnArg::Receiver(r) => Err(Error::new(
                r.span(),
                "#[route] handlers are free functions — no `self`",
            )),
        })
        .collect::<syn::Result<_>>()?;

    let has_ctx = rest
        .last()
        .is_some_and(|p| arg_name(p).as_deref() == Some("ctx"));
    let non_ctx = if has_ctx {
        &rest[..rest.len() - 1]
    } else {
        &rest[..]
    };

    // The capability token, if the handler takes one: the argument named
    // `cap`, after the :params, headers and any body, before the optional
    // `ctx`. Only a SPARE argument can be it — with exactly one argument per
    // :param and bound header there is nothing left over, so a route with a
    // `:cap` param still binds that param, not a token. (No header binds
    // `cap`: the parser refuses it.)
    let bound = params.len() + args.headers.len();
    let has_cap = non_ctx.len() > bound
        && non_ctx
            .last()
            .is_some_and(|p| arg_name(p).as_deref() == Some("cap"));
    if has_cap && !args.cross_tenant {
        return Err(undeclared_capability(
            &name_str,
            &args,
            non_ctx[non_ctx.len() - 1],
        ));
    }
    let non_ctx = if has_cap {
        &non_ctx[..non_ctx.len() - 1]
    } else {
        non_ctx
    };

    if non_ctx.len() < bound || non_ctx.len() > bound + 1 {
        // A route with no `headers(…)` keeps the text it always had.
        let message = if args.headers.is_empty() {
            format!(
                "`{name_str}` takes {} argument(s) after `tx` (excluding `ctx`) but the path \
                 \"{pattern}\" has {} :param(s) — write one argument per :param (same name, \
                 path order) plus at most one JSON body argument",
                non_ctx.len(),
                params.len()
            )
        } else {
            format!(
                "`{name_str}` takes {} argument(s) after `tx` (excluding `ctx`) but the path \
                 \"{pattern}\" has {} :param(s) and `headers(…)` binds {} — write one argument \
                 per :param (same name, path order), then one per bound header (its name, \
                 declaration order), plus at most one body argument (JSON or `RawBody`)",
                non_ctx.len(),
                params.len(),
                args.headers.len()
            )
        };
        return Err(Error::new(func.sig.span(), message));
    }
    for (i, param) in params.iter().enumerate() {
        let got = arg_name(non_ctx[i]);
        if got.as_deref() != Some(param.as_str()) {
            return Err(Error::new(
                non_ctx[i].span(),
                format!(
                    "this argument must be named `{param}` to match :{param} in \"{pattern}\" — \
                     got `{}`",
                    got.unwrap_or_else(|| "<pattern>".to_string())
                ),
            ));
        }
    }
    for (j, (arg, header)) in args.headers.iter().enumerate() {
        let at = non_ctx[params.len() + j];
        let got = arg_name(at);
        if got.as_deref() != Some(arg.to_string().as_str()) {
            return Err(Error::new(
                at.span(),
                format!(
                    "`{name_str}` declares the header `{}` as `{arg}`, so this argument must be \
                     named `{arg}` — got `{}`",
                    header.value(),
                    got.unwrap_or_else(|| "<pattern>".to_string())
                ),
            ));
        }
    }
    let has_body = non_ctx.len() == bound + 1;
    // By the type as written, as `Subscription` is read: an alias of
    // `RawBody` goes down the JSON path, where `RawBody`'s missing
    // `Deserialize` and `Wire` refuse it, and a type of the app's own named
    // `RawBody` meets `charpente::http::RawBody::from` and a mismatched type.
    let raw_body = has_body && last_segment_is(&non_ctx[bound].ty, "RawBody");

    let glue_name = format_ident!("__charpente_route_{name}");
    let param_lets: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let ident = format_ident!("{p}");
            let ty = &non_ctx[i].ty;
            quote! {
                let #ident = <#ty as ::charpente::http::FromParam>::from_param(
                    #p, &__charpente_captures[#i]
                )?;
            }
        })
        .collect();
    let route_label = format!("{} {pattern}", args.method);
    let header_lets: Vec<TokenStream> = args
        .headers
        .iter()
        .enumerate()
        .map(|(j, (arg, header))| {
            let ty = &non_ctx[params.len() + j].ty;
            let arg_str = arg.to_string();
            quote! {
                let #arg: #ty = ::charpente::http::header_arg::<#ty>(
                    __charpente_request, #route_label, #header, #arg_str
                )?;
            }
        })
        .collect();
    let header_decls: Vec<TokenStream> = args
        .headers
        .iter()
        .enumerate()
        .map(|(j, (arg, header))| {
            let ty = &non_ctx[params.len() + j].ty;
            let arg_str = arg.to_string();
            quote! {
                ::charpente::http::HeaderDecl {
                    name: #header,
                    arg: #arg_str,
                    required: <#ty as ::charpente::http::HeaderArg>::REQUIRED,
                }
            }
        })
        .collect();
    let body_let = if has_body {
        let pat = non_ctx[bound];
        let ident = format_ident!(
            "{}",
            arg_name(pat)
                .ok_or_else(|| Error::new(pat.span(), "the body argument must be a plain name"))?
        );
        let ty = &pat.ty;
        if raw_body {
            quote! {
                let #ident: #ty =
                    ::charpente::http::RawBody::from(__charpente_request.body.clone());
            }
        } else {
            quote! { let #ident: #ty = ::charpente::http::decode_body(__charpente_body)?; }
        }
    } else {
        quote!()
    };
    let mut call_args: Vec<TokenStream> = vec![quote!(tx)];
    for p in &params {
        let ident = format_ident!("{p}");
        call_args.push(quote!(#ident));
    }
    for (arg, _) in &args.headers {
        call_args.push(quote!(#arg));
    }
    if has_body {
        let ident = format_ident!("{}", arg_name(non_ctx[bound]).expect("checked above"));
        call_args.push(quote!(#ident));
    }
    if has_cap {
        call_args.push(quote!(cap));
    }
    if has_ctx {
        call_args.push(quote!(ctx));
    }
    // The token comes from the same `Ctx` field `Ctx::cap()` reads — one
    // source of truth, with the argument as its typed spelling. `expect` is
    // an invariant, not a fallible read: this `let` is emitted only for a
    // route whose `Route.cross_tenant` this same expansion set, and the
    // kernel mints the token from exactly that flag.
    let cap_let = if has_cap {
        quote! {
            let cap = ctx.cap().expect(
                "route declares cross_tenant but the kernel minted no CrossTenant — \
                 the flag on Route and the token in Ctx come from the same expansion"
            );
        }
    } else {
        quote!()
    };
    let auth = args.auth;
    let public_scope = public_scope_tokens(&args);
    let cross_tenant = args.cross_tenant;
    let pattern_lit = &args.path;
    let intent = match &args.intent {
        Some(header) => quote! { ::std::option::Option::Some(#header) },
        None => quote! { ::std::option::Option::None },
    };

    let ok_ty = result_ok_type(&func.sig.output)?;
    let err_ty = result_err_type(&func.sig.output)?;
    // The error type is read as written, as `RawBody` is: a renamed import
    // or an alias of either name is refused here, since expansion cannot see
    // what it stands for, and an app's own type that happens to be named
    // `ApiError` or `Conflict` meets the glue's typed `let`, which names the
    // platform's.
    let conflict_ty: Option<Type> = match &err_ty {
        Type::Path(p) if p.qself.is_none() && last_segment_is(&err_ty, "ApiError") => None,
        Type::Path(p) if p.qself.is_none() && last_segment_is(&err_ty, "Conflict") => {
            let arguments = &p.path.segments.last().expect("a last segment").arguments;
            match arguments {
                PathArguments::AngleBracketed(a) if a.args.len() == 1 => match &a.args[0] {
                    GenericArgument::Type(c_ty) => Some(c_ty.clone()),
                    _ => return Err(Error::new_spanned(&err_ty, CONFLICT_ARITY)),
                },
                _ => return Err(Error::new_spanned(&err_ty, CONFLICT_ARITY)),
            }
        }
        _ => {
            return Err(Error::new_spanned(
                &err_ty,
                format!(
                    "`{name_str}` returns Result<_, {}>: a #[route] handler's error type is \
                     `ApiError`, or `Conflict<C>` when it can refuse with a typed 409 — write \
                     `-> Result<YourResponseType, ApiError>` or \
                     `-> Result<YourResponseType, Conflict<YourConflict>>`; an alias or a \
                     renamed import of either is refused too, so write the name out",
                    crate::fingerprint::path_as_written(&err_ty)
                ),
            ));
        }
    };
    let status = status_code(&args);
    // The handler's result is pinned to the platform's own types, then each
    // arm answers exactly what the route declares: the kernel refuses an `Ok`
    // whose status is not `status`, and a conflict from a route whose
    // `conflict` is `None`.
    let (res_err_ty, err_arms, conflict_tok, conflict_register) = match &conflict_ty {
        None => (
            quote! { ::charpente::http::ApiError },
            quote! {
                ::std::result::Result::Err(__charpente_error) => ::std::result::Result::Err(
                    ::charpente::http::GlueError::Api(__charpente_error)
                ),
            },
            quote! { ::std::option::Option::None },
            quote! {},
        ),
        Some(c_ty) => (
            quote! { ::charpente::http::Conflict<#c_ty> },
            quote! {
                ::std::result::Result::Err(
                    ::charpente::http::Conflict::Refused(__charpente_conflict)
                ) => ::std::result::Result::Err(::charpente::http::GlueError::Conflict(
                    ::charpente::http::conflict_response(&__charpente_conflict)
                )),
                ::std::result::Result::Err(
                    ::charpente::http::Conflict::Api(__charpente_error)
                ) => ::std::result::Result::Err(
                    ::charpente::http::GlueError::Api(__charpente_error)
                ),
            },
            quote! { ::std::option::Option::Some(
                (|| <#c_ty as ::charpente::wire::Wire>::reference()) as fn() -> _
            ) },
            quote! { <#c_ty as ::charpente::wire::Wire>::register(reg); },
        ),
    };

    let param_schema_entries: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let ty = &non_ctx[i].ty;
            quote! { (#p, (|| <#ty as ::charpente::wire::Wire>::reference()) as fn() -> _) }
        })
        .collect();

    // A raw body is bytes, not a JSON value: it has no schema, and `RawBody`
    // is not `Wire`.
    let request_tok = if has_body && !raw_body {
        let ty = &non_ctx[bound].ty;
        quote! { ::std::option::Option::Some(
            (|| <#ty as ::charpente::wire::Wire>::reference()) as fn() -> _
        ) }
    } else {
        quote! { ::std::option::Option::None }
    };

    let body_register = if has_body && !raw_body {
        let ty = &non_ctx[bound].ty;
        quote! { <#ty as ::charpente::wire::Wire>::register(reg); }
    } else {
        quote! {}
    };
    let param_registers: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let ty = &non_ctx[i].ty;
            quote! { <#ty as ::charpente::wire::Wire>::register(reg); }
        })
        .collect();

    // The glue's own names carry a `__charpente_` prefix: each argument the
    // handler declares (a :param, a header binding, the body) is a `let` in
    // this same body, so a glue local named `request` or `body` would be
    // shadowed by the app's argument of that name and the next read of it
    // would be a type error naming no contract. `tx` and `ctx` keep their
    // names: they are passed by name, and neither can be a header binding.
    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #glue_name(
            tx: &mut ::charpente::Tx,
            ctx: &::charpente::http::Ctx<'_>,
            __charpente_captures: &[::std::string::String],
            __charpente_request: &::charpente::http::Request,
        ) -> ::std::result::Result<::charpente::http::Response, ::charpente::http::GlueError> {
            let __charpente_body = &__charpente_request.body[..];
            // routes without params/body/ctx use none of them
            let _ = (ctx, __charpente_captures, __charpente_body);
            #(#param_lets)*
            #(#header_lets)*
            #body_let
            #cap_let
            let __charpente_result: ::std::result::Result<#ok_ty, #res_err_ty> =
                #name(#(#call_args),*);
            match __charpente_result {
                ::std::result::Result::Ok(__charpente_value) => ::std::result::Result::Ok(
                    ::charpente::http::Response::json(#status, &__charpente_value)
                ),
                #err_arms
            }
        }

        /// Route marker for `routes![…]` — `#[route]` emitted it.
        #[allow(non_camel_case_types)]
        #vis struct #name {}

        impl ::charpente::http::RouteDef for #name {
            fn route() -> ::charpente::http::Route {
                const HEADERS: &[::charpente::http::HeaderDecl] = &[#(#header_decls),*];
                ::charpente::http::Route {
                    method: ::charpente::http::Method::#method_variant,
                    pattern: #pattern_lit,
                    auth: #auth,
                    public_scope: #public_scope,
                    cross_tenant: #cross_tenant,
                    name: #name_str,
                    glue: ::charpente::http::RouteGlue::Http(#glue_name),
                    params: &[#(#param_schema_entries),*],
                    request: #request_tok,
                    response: || <#ok_ty as ::charpente::wire::Wire>::reference(),
                    error: || <::charpente::http::ApiError as ::charpente::wire::Wire>::reference(),
                    status: #status,
                    conflict: #conflict_tok,
                    register_types: |reg| {
                        #(#param_registers)*
                        #body_register
                        <#ok_ty as ::charpente::wire::Wire>::register(reg);
                        <::charpente::http::ApiError as ::charpente::wire::Wire>::register(reg);
                        #conflict_register
                    },
                    emits: &[],
                    intent: #intent,
                    headers: HEADERS,
                    raw_body: #raw_body,
                }
            }
        }
    })
}

/// Extracts `T` from a handler's `-> Result<T, E>` return type — the client
/// needs both halves to generate a typed result, so a handler that returns
/// anything else (a bare value, a type alias hiding the error type) is a
/// compile error naming why (hard rule 5).
fn result_ok_type(out: &ReturnType) -> syn::Result<syn::Type> {
    result_arg(out, 0)
}

/// Extracts `E` from `-> Result<T, E>` — see `result_ok_type`.
fn result_err_type(out: &ReturnType) -> syn::Result<syn::Type> {
    result_arg(out, 1)
}

fn result_arg(out: &ReturnType, idx: usize) -> syn::Result<syn::Type> {
    let ReturnType::Type(_, ty) = out else {
        return Err(Error::new_spanned(
            out,
            "a #[route] handler must return Result<T, E> — a bare value has no error type \
             for the generated client to model; write `-> Result<YourResponseType, ApiError>`",
        ));
    };
    let syn::Type::Path(p) = &**ty else {
        return Err(Error::new_spanned(
            ty,
            "a #[route] handler must return Result<T, E> — this return type isn't one; write \
             `-> Result<YourResponseType, ApiError>`",
        ));
    };
    let seg = p.path.segments.last().ok_or_else(|| {
        Error::new_spanned(
            ty,
            "a #[route] handler must return Result<T, E> — write \
             `-> Result<YourResponseType, ApiError>`",
        )
    })?;
    if seg.ident != "Result" {
        return Err(Error::new_spanned(
            ty,
            format!(
                "a #[route] handler must return Result<T, E> — got `{}`; the client needs both \
                 the success and error types to generate a typed result, so write \
                 `-> Result<YourResponseType, ApiError>`",
                seg.ident
            ),
        ));
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return Err(Error::new_spanned(
            ty,
            "a #[route] handler must return Result<T, E> — write \
             `-> Result<YourResponseType, ApiError>` with both type arguments explicit",
        ));
    };
    match args
        .args
        .iter()
        .filter_map(|a| match a {
            GenericArgument::Type(t) => Some(t.clone()),
            _ => None,
        })
        .nth(idx)
    {
        Some(t) => Ok(t),
        None => Err(Error::new_spanned(
            ty,
            "a #[route] handler's Result must name both type arguments explicitly — a type \
             alias that hides the error type leaves the client with nothing to model; write \
             `-> Result<YourResponseType, ApiError>`",
        )),
    }
}

/// `#[route(SSE "/path")]`: registers `Method::Get` plus a subscribe-
/// flavored wrapper. The handler contract (spec docs/superpowers/specs/
/// 2026-07-14-realtime-design.md §2): `fn(tx: &mut Tx, [captures,]
/// ctx: &Ctx, cursor: Option<Cursor>) -> Result<Subscription, ApiError>` —
/// unlike a plain route, `ctx` and `cursor` are both mandatory (no optional
/// trailing `ctx`, no body argument).
fn expand_sse(args: RouteArgs, func: ItemFn) -> syn::Result<TokenStream> {
    let pattern = args.path.value();
    if !pattern.starts_with('/') {
        return Err(Error::new(
            args.path.span(),
            format!("route path must start with '/' — got \"{pattern}\""),
        ));
    }
    let params: Vec<String> = pattern[1..]
        .split('/')
        .filter_map(|s| s.strip_prefix(':').map(str::to_string))
        .collect();
    if params.iter().any(String::is_empty) {
        return Err(Error::new(
            args.path.span(),
            format!("empty :param name in \"{pattern}\""),
        ));
    }

    let name = &func.sig.ident;
    let name_str = name.to_string();
    let vis = marker_vis(&func.vis);

    let mut inputs = func.sig.inputs.iter();
    let tx_ok = matches!(
        inputs.next(),
        Some(FnArg::Typed(pat)) if arg_name(pat).as_deref() == Some("tx")
    );
    if !tx_ok {
        return Err(Error::new(
            func.sig.span(),
            format!(
                "a #[route] handler's first argument must be `tx: &mut Tx` — `{name_str}` is missing it"
            ),
        ));
    }
    let rest: Vec<&PatType> = inputs
        .map(|arg| match arg {
            FnArg::Typed(pat) => Ok(pat),
            FnArg::Receiver(r) => Err(Error::new(
                r.span(),
                "#[route] handlers are free functions — no `self`",
            )),
        })
        .collect::<syn::Result<_>>()?;

    // A stream route may take the capability token too, in the same slot
    // the plain flavor puts it: after the :params, before `ctx`.
    let has_cap =
        rest.len() == params.len() + 3 && arg_name(rest[params.len()]).as_deref() == Some("cap");
    if has_cap && !args.cross_tenant {
        return Err(undeclared_capability(&name_str, &args, rest[params.len()]));
    }
    if rest.len() != params.len() + 2 + usize::from(has_cap) {
        return Err(Error::new(
            func.sig.span(),
            format!(
                "an SSE route handler is `fn {name_str}(tx: &mut Tx, {}ctx: &Ctx, \
                 cursor: Option<Cursor>) -> Result<Subscription, ApiError>` — one argument \
                 per :param in \"{pattern}\" (path order), then `ctx`, then `cursor` \
                 (with `cap: &CrossTenant` between the :params and `ctx` on a `cross_tenant` \
                 route)",
                params
                    .iter()
                    .map(|p| format!("{p}: _, "))
                    .collect::<String>()
            ),
        ));
    }
    let tail = params.len() + usize::from(has_cap);
    for (i, param) in params.iter().enumerate() {
        let got = arg_name(rest[i]);
        if got.as_deref() != Some(param.as_str()) {
            return Err(Error::new(
                rest[i].span(),
                format!(
                    "this argument must be named `{param}` to match :{param} in \"{pattern}\" — \
                     got `{}`",
                    got.unwrap_or_else(|| "<pattern>".to_string())
                ),
            ));
        }
    }
    let ctx_arg = rest[tail];
    if arg_name(ctx_arg).as_deref() != Some("ctx") {
        return Err(Error::new(
            ctx_arg.span(),
            format!(
                "an SSE route handler's next-to-last argument must be named `ctx: &Ctx` — got `{}`",
                arg_name(ctx_arg).unwrap_or_else(|| "<pattern>".to_string())
            ),
        ));
    }
    let cursor_arg = rest[tail + 1];
    if arg_name(cursor_arg).as_deref() != Some("cursor") {
        return Err(Error::new(
            cursor_arg.span(),
            format!(
                "an SSE route handler's last argument must be named `cursor: Option<Cursor>` — \
                 got `{}`",
                arg_name(cursor_arg).unwrap_or_else(|| "<pattern>".to_string())
            ),
        ));
    }

    let ReturnType::Type(_, ret_ty) = &func.sig.output else {
        return Err(Error::new(
            func.sig.span(),
            "an SSE route returns Result<Subscription, ApiError> — write \
             `-> Result<Subscription, ApiError>`",
        ));
    };
    match result_args(ret_ty) {
        Some((ok, err))
            if last_segment_is(ok, "Subscription") && last_segment_is(err, "ApiError") => {}
        // `type Tail = Subscription;` then `Result<Tail, ApiError>` is the right
        // type, so "a different return type" would name the wrong cause
        // (statuspage FINDINGS #6).
        Some((ok, _)) if !last_segment_is(ok, "Subscription") => {
            return Err(Error::new(
                ok.span(),
                format!(
                    "an SSE route returns Result<Subscription, ApiError>, and `{name_str}`'s \
                     success type is not spelled `Subscription` — #[route] reads the return \
                     type as written, before type aliases resolve, so an alias of \
                     `Subscription` is refused like any other type; write \
                     `-> Result<Subscription, ApiError>` with `charpente::http::Subscription` \
                     itself, not an alias"
                ),
            ));
        }
        _ => {
            return Err(Error::new(
                ret_ty.span(),
                format!(
                    "an SSE route returns Result<Subscription, ApiError>, and `{name_str}`'s \
                     return type is not written that way — #[route] reads it as written, before \
                     type aliases resolve, so an alias of `ApiError` or of the whole `Result` \
                     is refused too; write `-> Result<Subscription, ApiError>`"
                ),
            ));
        }
    }

    let glue_name = format_ident!("__charpente_route_{name}");
    let param_lets: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let ident = format_ident!("{p}");
            let ty = &rest[i].ty;
            quote! {
                let #ident = <#ty as ::charpente::http::FromParam>::from_param(
                    #p, &__charpente_captures[#i]
                )?;
            }
        })
        .collect();
    let mut call_args: Vec<TokenStream> = vec![quote!(tx)];
    for p in &params {
        let ident = format_ident!("{p}");
        call_args.push(quote!(#ident));
    }
    if has_cap {
        call_args.push(quote!(cap));
    }
    call_args.push(quote!(ctx));
    call_args.push(quote!(__charpente_cursor));

    // See `expand_http`'s `cap_let`.
    let cap_let = if has_cap {
        quote! {
            let cap = ctx.cap().expect(
                "route declares cross_tenant but the kernel minted no CrossTenant — \
                 the flag on Route and the token in Ctx come from the same expansion"
            );
        }
    } else {
        quote!()
    };
    let auth = args.auth;
    let public_scope = public_scope_tokens(&args);
    let cross_tenant = args.cross_tenant;
    let pattern_lit = &args.path;

    let err_ty = result_err_type(&func.sig.output)?;
    let param_schema_entries: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let ty = &rest[i].ty;
            quote! { (#p, (|| <#ty as ::charpente::wire::Wire>::reference()) as fn() -> _) }
        })
        .collect();
    let param_registers: Vec<TokenStream> = params
        .iter()
        .enumerate()
        .map(|(i, _)| {
            let ty = &rest[i].ty;
            quote! { <#ty as ::charpente::wire::Wire>::register(reg); }
        })
        .collect();
    // `<Ev as Event>::NAME`, NOT a snake_case recomputed here (task 7,
    // amendment B1): `#[event]` already computed that name once, and a
    // second copy of the rule would be a drift source living inside the very
    // thing that detects drift — invisible to it whenever both copies were
    // wrong the same way. Naming the const also means `emits(NotAnEvent)`
    // fails with an unsatisfied `Event` bound naming the type, instead of
    // baking a wrong string into the contract.
    //
    // `<Ev as Wire>::WIRE_NAME` rides along for the same reason (ruling 46):
    // the SSE `event:` field carries the first name and a generated
    // TypeScript union names the second, and NEITHER is recoverable from the
    // other (`#[event]`'s acronym rule maps `HTTPServer` to `http_server`).
    // Both are one token apart here, where both are already in hand; a
    // downstream conversion would be the second copy of the rule this
    // comment refuses.
    let emit_names: Vec<TokenStream> = args
        .emits
        .iter()
        .map(|i| {
            quote! {
                ::charpente::http::EmittedEvent {
                    event: <#i as ::charpente::core::db::Event>::NAME,
                    payload: <#i as ::charpente::wire::Wire>::WIRE_NAME,
                }
            }
        })
        .collect();
    // The declared payloads join the route's own type closure. `describe()`
    // also registers every MOUNTED event's payload, so a declared-and-
    // mounted event is registered twice — that is the documented dedup path
    // (`TypeRegistry::insert_as` returns quietly for an identical schema
    // under a name already present), not a collision. Registering here is
    // what makes an emitted payload resolvable from the contract even for an
    // app that never calls `mount_events`.
    let emit_registers: Vec<TokenStream> = args
        .emits
        .iter()
        .map(|i| quote! { <#i as ::charpente::wire::Wire>::register(reg); })
        .collect();

    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        // Prefixed as `expand_http`'s glue is, so a :param named `captures`
        // or `cursor` shadows nothing of the glue's.
        fn #glue_name(
            tx: &mut ::charpente::Tx,
            ctx: &::charpente::http::Ctx<'_>,
            __charpente_captures: &[::std::string::String],
            __charpente_cursor: ::std::option::Option<::charpente::http::Cursor>,
        ) -> ::std::result::Result<::charpente::http::Subscription, ::charpente::http::ApiError> {
            let _ = __charpente_captures; // SSE routes without :params use none of them
            #(#param_lets)*
            #cap_let
            #name(#(#call_args),*)
        }

        /// Route marker for `routes![…]` — `#[route]` emitted it.
        #[allow(non_camel_case_types)]
        #vis struct #name {}

        impl ::charpente::http::RouteDef for #name {
            fn route() -> ::charpente::http::Route {
                ::charpente::http::Route {
                    method: ::charpente::http::Method::Get,
                    pattern: #pattern_lit,
                    auth: #auth,
                    public_scope: #public_scope,
                    cross_tenant: #cross_tenant,
                    name: #name_str,
                    glue: ::charpente::http::RouteGlue::Sse(#glue_name),
                    params: &[#(#param_schema_entries),*],
                    request: ::std::option::Option::None,
                    // Placeholder, NOT `Struct { fields: vec![] }` — that
                    // would claim the stream emits an empty JSON object,
                    // which is a lie the emitter would faithfully
                    // transcribe. It STAYS a placeholder now that task 7 has
                    // landed: the payload union lives in `emits` below (a
                    // list of event NAMES, each resolvable through
                    // `Contract.types`), and the emitter forms the
                    // discriminated union from that. Duplicating it into
                    // `response` as well would be a second place the same
                    // fact becomes true.
                    response: || ::charpente::wire::TypeSchema::Null,
                    error: || <#err_ty as ::charpente::wire::Wire>::reference(),
                    status: 200,
                    conflict: ::std::option::Option::None,
                    register_types: |reg| {
                        #(#param_registers)*
                        <#err_ty as ::charpente::wire::Wire>::register(reg);
                        #(#emit_registers)*
                    },
                    emits: &[#(#emit_names),*],
                    intent: ::std::option::Option::None,
                    headers: &[],
                    raw_body: false,
                }
            }
        }
    })
}

/// The two type arguments of a return type written `Result<A, B>`. Syntactic
/// only: a macro runs before type aliases resolve, so it sees an alias's name,
/// never the type it stands for. A mismatch that slips past the checks on these
/// still fails to compile against `SubGlue`'s signature, just with rustc's own
/// message instead of the macro's.
fn result_args(ty: &Type) -> Option<(&Type, &Type)> {
    let Type::Path(path) = ty else { return None };
    let seg = path.path.segments.last()?;
    if seg.ident != "Result" {
        return None;
    }
    let PathArguments::AngleBracketed(generics) = &seg.arguments else {
        return None;
    };
    let types: Vec<&Type> = generics
        .args
        .iter()
        .filter_map(|a| match a {
            GenericArgument::Type(t) => Some(t),
            _ => None,
        })
        .collect();
    match types[..] {
        [ok, err] => Some((ok, err)),
        _ => None,
    }
}

fn last_segment_is(ty: &Type, ident: &str) -> bool {
    matches!(ty, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == ident))
}

#[cfg(test)]
mod tests {
    use super::{RouteArgs, status_code};

    /// Each credential header is refused whatever its case, and only those
    /// three: a name that merely contains one is a header of its own.
    /// `compile_fail/route_intent_credential_header.rs` pins the refusal end
    /// to end.
    #[test]
    fn intent_refuses_each_credential_header_in_any_case() {
        let parse = |name: &str| {
            syn::parse_str::<RouteArgs>(&format!(
                r#"POST "/hooks/pay", public, intent = header("{name}")"#
            ))
        };
        for name in [
            "authorization",
            "Authorization",
            "PROXY-AUTHORIZATION",
            "Proxy-Authorization",
            "cookie",
            "COOKIE",
        ] {
            let Err(err) = parse(name) else {
                panic!("`intent = header(\"{name}\")` must be refused");
            };
            assert_eq!(
                err.to_string(),
                format!(
                    "`intent = header(\"{name}\")` names a credential header: charpente stores a \
                     write's intent id raw in its record of answered writes, and a credential \
                     must never reach disk (DESIGN §8) — a webhook names its sender's event-id \
                     header, such as `intent = header(\"X-Event-Id\")`, never a credential header"
                )
            );
        }
        for name in [
            "X-Event-Id",
            "X-Cookie-Id",
            "Authorization-Id",
            "Set-Cookie",
        ] {
            assert!(parse(name).is_ok(), "`{name}` is not a credential header");
        }
    }

    /// `headers(…)` refuses the same three credential headers `intent` does,
    /// in any case: a handler that read one raw would hold a credential the
    /// auth ladder never resolved. `compile_fail/route_headers_credential.rs`
    /// pins the refusal end to end.
    #[test]
    fn headers_refuses_each_credential_header_in_any_case() {
        for name in [
            "Authorization",
            "authorization",
            "PROXY-AUTHORIZATION",
            "Cookie",
            "cOOKIE",
        ] {
            let Err(err) = syn::parse_str::<RouteArgs>(&format!(
                r#"POST "/hooks/deliveries", public, headers(sig = "X-Signature", who = "{name}")"#
            )) else {
                panic!("`headers(who = \"{name}\")` must be refused");
            };
            assert_eq!(
                err.to_string(),
                format!(
                    "`headers(who = \"{name}\")` names a credential header: charpente reads \
                     credentials in one place, the auth ladder, and never keeps one raw (DESIGN \
                     §8) — declare the route `auth` and read the caller through \
                     `ctx.principal()`"
                )
            );
        }
    }

    /// Every way of mis-writing the clause gets the one house text, never
    /// syn's "expected …", which names no fix (hard rule 5). Only the first
    /// shape has a `compile_fail` pin (route_headers_not_a_list.rs).
    #[test]
    fn headers_written_any_other_way_is_refused_by_its_form() {
        for clause in [
            r#"headers = "X-Signature""#,
            "headers",
            r#"headers("X-Signature")"#,
            "headers(sig)",
            "headers(sig = X)",
            r#"headers(sig "X-Signature")"#,
            r#"headers(sig = "X-Signature" trace = "X-Trace")"#,
            r#"headers(sig = "X-Signature",, trace = "X-Trace")"#,
        ] {
            let Err(err) = syn::parse_str::<RouteArgs>(&format!(
                r#"POST "/hooks/deliveries", public, {clause}"#
            )) else {
                panic!("`{clause}` must be refused");
            };
            assert_eq!(
                err.to_string(),
                "`headers` binds each header a route reads to an argument: \
                 `headers(sig = \"X-Signature\")`",
                "{clause}"
            );
        }
        assert!(
            syn::parse_str::<RouteArgs>(
                r#"POST "/hooks/deliveries", public, headers(sig = "X-Signature",)"#
            )
            .is_ok(),
            "a trailing comma is the list's, as in `emits(…)`"
        );
    }

    /// Each name the argument convention already gives a meaning is refused
    /// as a binding, not only `ctx`: `headers(cap = …)` on a route that is
    /// not `cross_tenant` would otherwise compile, and the argument named
    /// `cap` would read as the capability. `compile_fail/` pins `ctx` end to
    /// end.
    #[test]
    fn headers_refuses_each_reserved_argument_name_as_a_binding() {
        for arg in ["tx", "cap", "ctx"] {
            let Err(err) = syn::parse_str::<RouteArgs>(&format!(
                r#"POST "/hooks/deliveries", public, headers(sig = "X-Signature", {arg} = "X-Other")"#
            )) else {
                panic!("`headers({arg} = …)` must be refused");
            };
            assert_eq!(
                err.to_string(),
                format!(
                    "`headers({arg} = …)` binds a name the argument convention already uses \
                     (`tx`, `cap`, `ctx`) — bind the header to another name"
                )
            );
        }
    }

    /// The route's own intent header may also be bound (spec §8: a sender
    /// whose only per-delivery header is both its id and what the handler
    /// verifies), and so may `Content-Type`; neither is a credential.
    #[test]
    fn headers_admits_the_intent_header_and_content_type() {
        let parsed = syn::parse_str::<RouteArgs>(
            r#"POST "/hooks/deliveries", public, intent = header("X-Event-Id"), headers(id = "X-Event-Id", kind = "Content-Type")"#,
        );
        let Ok(args) = parsed else {
            panic!("binding the intent header and Content-Type must parse");
        };
        let bound: Vec<(String, String)> = args
            .headers
            .iter()
            .map(|(arg, name)| (arg.to_string(), name.value()))
            .collect();
        assert_eq!(
            bound,
            [
                ("id".to_string(), "X-Event-Id".to_string()),
                ("kind".to_string(), "Content-Type".to_string()),
            ]
        );
    }

    /// `status` admits exactly the three success statuses a route answers,
    /// in any flag position, and a route that writes none answers 200.
    /// `status = 200` parses on a GET: only `expand` refuses 201 and 202
    /// there (ruling R3).
    #[test]
    fn status_parses_201_202_and_200() {
        for (flags, want) in [
            (r#"POST "/notes", auth, status = 201"#, 201),
            (r#"POST "/notes", status = 202, auth"#, 202),
            (r#"PUT "/notes/:id", auth, status = 200"#, 200),
            (r#"GET "/notes/:id", public, status = 200"#, 200),
            (r#"POST "/notes", auth"#, 200),
        ] {
            let Ok(args) = syn::parse_str::<RouteArgs>(flags) else {
                panic!("`{flags}` must parse");
            };
            assert_eq!(status_code(&args), want, "{flags}");
        }
    }

    /// Every other way of writing it is refused by its own text: twice, as
    /// anything but an integer, or as a status a route cannot answer.
    /// `compile_fail/route_status_twice.rs`, `route_status_not_a_number.rs`
    /// and `route_status_204.rs` pin one of each end to end.
    #[test]
    fn status_refuses_twice_and_non_numbers() {
        let refusal = |flags: &str| match syn::parse_str::<RouteArgs>(&format!(
            r#"POST "/notes", auth, {flags}"#
        )) {
            Ok(_) => panic!("`{flags}` must be refused"),
            Err(err) => err.to_string(),
        };
        assert_eq!(
            refusal("status = 201, status = 201"),
            "`status` given twice — write it once"
        );
        for flags in [
            "status = created",
            r#"status = "201""#,
            "status 201",
            "status = 201.0",
            "status",
        ] {
            assert_eq!(
                refusal(flags),
                "`status` takes the success status a route answers: `status = 201` (or 200, 202)",
                "{flags}"
            );
        }
        for value in ["204", "199", "203", "409", "70000", "-201"] {
            assert_eq!(
                refusal(&format!("status = {value}")),
                format!(
                    "`status = {value}`: a #[route] answers 200, 201 or 202 on success, with its \
                     value as JSON — write one of those, or drop `status` for 200"
                ),
                "{value}"
            );
        }
    }
}
