//! Task 9: route methods, the `Result` union, the per-stream event unions,
//! and the fetch-based SSE client. The fixture is the shared one in
//! `tests/common/mod.rs` (amendment D3) — the same value `tests/types.rs`
//! reads, so the two files cannot drift apart.

use charpente::describe::{Contract, ParamInfo, RouteInfo};
use charpente::http::{EmittedEvent, HeaderDecl};
use charpente::wire::{TypeDef, TypeSchema};
use charpente_tsgen::emit_client;

mod common;
use common::fixture_contract;

// ---------------------------------------------------------------------
// The plan's Step 1 tests.
// ---------------------------------------------------------------------

#[test]
fn a_route_becomes_a_typed_function_returning_a_result_union() {
    let ts = emit_client(&fixture_contract());
    assert!(ts.contains("async createCustomer("), "{ts}");
    assert!(
        ts.contains("Promise<Result<CustomerView, ApiError>>"),
        "{ts}"
    );
}

#[test]
fn a_stream_route_becomes_a_typed_subscribe() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("feed(opts: SubscribeOptions<FeedEvent>)"),
        "{ts}"
    );
    // Scoped to the union's own declaration. Unscoped, the payload names were
    // satisfied by the `export interface InvoicePaid {` emitted above, so the
    // assertion held whether or not the union mentioned them at all. That the
    // arms are EXACTLY these two is pinned by
    // `the_event_union_is_discriminated_by_the_wire_event_name`, which
    // compares the whole declaration, so this one does not repeat it.
    let union = ts
        .split_once("export type FeedEvent =")
        .expect("a declared stream route must get a union")
        .1;
    // `;\n` and not `;`: each arm carries its own `;` between the discriminant
    // and the payload, so a bare `;` would cut the union after its first arm.
    let union = &union[..union.find(";\n").expect("the union must terminate")];
    assert!(
        union.contains("InvoicePaid") && union.contains("InvoiceVoided"),
        "the union's arms must carry the declared payload types: {union}"
    );
}

#[test]
fn the_gap_and_divergence_frames_are_modelled_not_swallowed() {
    let ts = emit_client(&fixture_contract());
    // Scoped to ApiBase's body, the way the CursorRefused sibling below is:
    // `charpente.gap` also appears in `StreamEnd`'s doc comment, so an
    // unscoped `contains` was satisfied by prose that dispatches nothing.
    let base = ts
        .split_once("export class ApiBase {")
        .expect("the runtime must declare ApiBase")
        .1;
    let base = &base[..base.find("\n}").expect("the class must close")];
    assert!(
        base.contains(r#"name === "charpente.gap""#),
        "the gap frame must be dispatched on, not only documented: {base}"
    );
    assert!(
        ts.contains("export class CursorRefused extends Error"),
        "divergence must be a typed condition, not a mention: {ts}"
    );
    assert!(
        ts.contains("must not auto-resume"),
        "the no-auto-resume rule must be stated at the site: {ts}"
    );
}

/// The two new terminal frames (payload-shapes spec §3) are dispatched on
/// inside ApiBase, not merely documented in `StreamEnd`'s comment — scoped to
/// the class body for the same reason as the gap test above.
#[test]
fn the_reshaped_and_error_frames_end_the_stream_by_name() {
    let ts = emit_client(&fixture_contract());
    let base = ts
        .split_once("export class ApiBase {")
        .expect("the runtime must declare ApiBase")
        .1;
    let base = &base[..base.find("\n}").expect("the class must close")];
    for (frame, kind) in [
        ("charpente.reshaped", "reshaped"),
        ("charpente.error", "error"),
    ] {
        assert!(
            base.contains(&format!(r#"if (name === "{frame}") {{"#)),
            "{frame} must be dispatched on: {base}"
        );
        assert!(
            base.contains(&format!(
                r#"opts.onEnd({{ kind: "{kind}", detail: data }});"#
            )),
            "{frame} must end the stream as {kind}: {base}"
        );
    }
    assert!(
        ts.contains(r#"| { kind: "reshaped"; detail: string }"#)
            && ts.contains(r#"| { kind: "error"; detail: string }"#),
        "StreamEnd must carry both new ends: {ts}"
    );
}

/// The rule above is stated where a CALLER meets it, not only where a reader
/// of the generated source does: it is inside the message `CursorRefused`
/// carries, so the developer who hits a 409 at 3am reads it in their console.
/// A comment satisfying `contains("must not auto-resume")` would pass the
/// test above and tell that developer nothing.
#[test]
fn the_no_auto_resume_rule_is_in_the_thrown_errors_message_not_only_a_comment() {
    let ts = emit_client(&fixture_contract());
    let class = ts
        .split_once("export class CursorRefused")
        .expect("the runtime must declare CursorRefused")
        .1;
    let body = &class[..class.find("\n}").expect("the class must close")];
    assert!(
        body.contains("super(") && body.contains("must not auto-resume"),
        "the rule must be inside the message the constructor builds: {body}"
    );
    // Hard rule 5: the message must be true for EVERY path that raises it.
    // `validate_subscribe` (charpente/src/kernel/mod.rs) answers 409 for a
    // cursor below the retention floor — "events that old are gone" — for the
    // two divergence cases, for a cursor sitting on a reshaped row, and for a
    // cursor on a row outside the feed's tenancy (tenancy-completion A16).
    // Naming a single cause ("the history behind that cursor came from
    // another primary") for all four would be false on the retention path,
    // so the message spells out all four explicitly instead.
    assert!(
        body.contains("retention floor")
            && body.contains("divergence")
            && body.contains(
                "At a reshaped event, resuming would skip the one event the server refused to decode."
            )
            && body.contains(
                "At an event outside this feed's tenancy, the cursor is not one this feed delivered, "
            ),
        "the 409 message must name all four of its causes (floor, divergence, reshaped, \
         tenancy): {body}"
    );
    // The doc above the class counts the same causes and says where they are,
    // so a reader of the generated source is not told there are three.
    let doc = r#"/**
 * The server refused the cursor: HTTP 409 (DESIGN §6). FOUR different causes
 * raise this, and only the server's `detail` distinguishes them: below the
 * retention floor; diverged history; the event at the cursor was written
 * under a different shape of its type; or the event at the cursor is outside
 * this feed's tenancy (another tenant's, a global one on a tenant's feed, or
 * a tenant's on a global one). All four are in `validate_subscribe`.
 * The rule is in the message on purpose — it is what a developer reads at 3am.
 */
export class CursorRefused extends Error {"#;
    assert!(
        ts.contains(doc),
        "CursorRefused's doc must count and name all four causes: {ts}"
    );
    assert!(!ts.contains("THREE different causes"), "{ts}");
    assert!(
        !body.contains("the history behind that cursor came from another primary"),
        "the message must not assert divergence unconditionally — the retention 409 \
         is not divergence: {body}"
    );
}

// ---------------------------------------------------------------------
// D2: charpente patterns are `:param`, never `{param}`. Task 9 substitutes
// path params, so this is the half an emitter written against brace syntax
// would fail silently on every real contract.
// ---------------------------------------------------------------------

#[test]
fn path_params_are_substituted_into_the_colon_pattern() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("`/orgs/${encodeURIComponent(orgId)}/widgets/${encodeURIComponent(id)}`"),
        "{ts}"
    );
    assert!(
        !ts.contains("/orgs/:org_id/"),
        "an unsubstituted `:param` would be requested literally: {ts}"
    );
}

/// A `:param` is typed from `ParamInfo.schema`, not defaulted to `string` —
/// `Id<Widget>` is the branded `WidgetId`, so passing a `CustomerId` is a
/// compile error in the caller's TypeScript.
#[test]
fn a_path_param_carries_its_wire_type_not_a_bare_string() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("async getOrgWidget(orgId: string, id: WidgetId)"),
        "{ts}"
    );
}

#[test]
fn a_pattern_with_no_params_stays_a_plain_string_literal() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains(
            r#"this.request<CustomerView, ApiError>("POST", "/customers", body, ["idempotency-key", intent ?? newIntent()])"#
        ),
        "{ts}"
    );
}

/// A bodyless route must not pass `body` — `request()` keys
/// `content-type: application/json` off `body !== undefined`, so a route with
/// no request type that passed one would announce a body it does not send.
#[test]
fn a_bodyless_route_passes_no_body_argument() {
    let ts = emit_client(&fixture_contract());
    let m = method_body(&ts, "deleteWidget");
    assert!(
        m.contains(r#"this.request<null, ApiError>("DELETE", "#),
        "{m}"
    );
    assert!(
        !m.contains("body"),
        "a route with request: None must neither take nor forward a body: {m}"
    );
}

// ---------------------------------------------------------------------
// Ordering: `Contract.routes` is in mount order (describe.rs walks
// `self.router().routes()`), which is deterministic for a given app. The
// emitter must preserve it rather than adding a sort — an ordering
// guaranteed upstream is stronger than one a later edit can drop.
// ---------------------------------------------------------------------

#[test]
fn route_methods_follow_mount_order_not_a_sort() {
    let ts = emit_client(&fixture_contract());
    let at = |needle: &str| {
        ts.find(needle)
            .unwrap_or_else(|| panic!("missing {needle} in:\n{ts}"))
    };
    // The fixture mounts get_org_widget FIRST, which is not where a sort by
    // name or by path would put it.
    assert!(
        at("async getOrgWidget(") < at("async createCustomer("),
        "{ts}"
    );
    assert!(
        at("async createCustomer(") < at("async deleteWidget("),
        "{ts}"
    );
    assert!(at("  feed(opts:") < at("  rawFeed(opts:"), "{ts}");
}

// ---------------------------------------------------------------------
// The event union.
// ---------------------------------------------------------------------

/// The union is DISCRIMINATED by the event name, not a bare union of payload
/// types: the SSE frame carries `event: <name>` alongside `data: <json>`, and
/// a bare `InvoicePaid | InvoiceVoided` throws that half away — two payloads
/// with the same fields would then be indistinguishable to the caller, and
/// `switch` could not narrow. This is what ruling 46's second name buys.
#[test]
fn the_event_union_is_discriminated_by_the_wire_event_name() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains(
            "export type FeedEvent =\n  \
             | { event: \"invoice_paid\"; data: InvoicePaid }\n  \
             | { event: \"invoice_voided\"; data: InvoiceVoided };\n"
        ),
        "{ts}"
    );
}

/// A stream route without `emits(...)` is legal (the declaration is optional
/// — task 7), and the contract genuinely does not know what it carries. It
/// gets the honest shape rather than a fabricated union, and the fix is named
/// in the generated source.
#[test]
fn an_undeclared_stream_route_gets_the_honest_unknown_shape() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("rawFeed(opts: SubscribeOptions<UnknownEvent>)"),
        "{ts}"
    );
    assert!(
        !ts.contains("RawFeedEvent"),
        "no union may be invented for a route that declared none: {ts}"
    );
    assert!(
        ts.contains("export type UnknownEvent ="),
        "the shape must be declared: {ts}"
    );
}

// ---------------------------------------------------------------------
// `emits(...)` is a DECLARATION, not a filter — DESIGN §6 and GUIDE's "Three
// things it deliberately is not" both say so: delivery runs off the encoders
// each `Subscription::of::<Ev>()` captured, and nothing drops a frame the
// route never declared. A server one deploy ahead of this file will send one.
// So the union may not simply be asserted onto whatever arrives: the
// subscribe method hands the runtime the names it WAS generated for, and the
// runtime refuses anything outside them by name rather than casting it into
// the union, where an exhaustive `switch` would fall through and destructured
// fields would read `undefined`. (Task 9a review, finding A.)
// ---------------------------------------------------------------------

#[test]
fn a_declared_stream_hands_the_runtime_the_names_it_was_generated_for() {
    let ts = emit_client(&fixture_contract());
    // Chunk B1c: the names are now the KEYS of a name->walker map, because a
    // frame cannot be revived before its `event:` name says which arm of the
    // union — and so which payload type — it carries. The guarantee this test
    // has always pinned is unchanged; only the shape carrying it moved.
    //
    // The whole argument list is compared byte for byte, which is what makes
    // A1 mechanical here: `InvoiceVoided` carries no `Int64`, and its entry is
    // PRESENT with a `null` walker rather than absent. An emitter that dropped
    // entries for payloads with nothing to revive would turn a declared event
    // into an undeclared one at the runtime's `has(name)` guard and raise
    // `UndeclaredEvent` on a frame the route declared.
    assert!(
        ts.contains(
            r#"return this.stream<FeedEvent>("/feed", opts, new Map([["invoice_paid", (d: unknown) => reviveInvoicePaid(d as InvoicePaid)], ["invoice_voided", null]]));"#
        ),
        "{ts}"
    );
    // A route that declared nothing has no names to pass, and its
    // `UnknownEvent` shape is already honest without them.
    assert!(
        ts.contains(r#"return this.stream<UnknownEvent>("/raw-feed", opts);"#),
        "{ts}"
    );
    // Asserted negative space (hard rule 4): "declared nothing" is an ABSENT
    // third argument, never an empty map. `new Map()` is truthy where
    // `undefined` is not, so an empty one would flip a route that declared
    // nothing from accepting every frame to refusing every frame — the
    // runtime's guard would run and no name would ever be in it.
    assert!(
        !ts.contains("new Map([])"),
        "an undeclared stream route must pass no map at all, not an empty one — an empty \
         map is truthy and refuses every frame: {ts}"
    );
}

#[test]
fn an_undeclared_event_name_is_refused_by_name_rather_than_cast_into_the_union() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("export class UndeclaredEvent extends Error"),
        "the refusal must be a named condition: {ts}"
    );
    // ORDER, not presence: two `contains` calls joined by `&&` are green with
    // the guard sitting BELOW the cast, which is exactly the regression this
    // commit exists to prevent. Positions are compared, and each anchor is
    // `expect`ed so a missing one fails by name instead of making `None` sort
    // first and pass.
    //
    // The cast being protected is `ev as Ev`, the NARROWING into the route's
    // declared union — not the `as unknown` on the parse above it, which is a
    // widening that deliberately runs first and would pin nothing.
    let guard = ts
        .find("declared.has(name)")
        .expect("the runtime must check the declared list");
    let refusal = ts
        .find("throw new UndeclaredEvent(name)")
        .expect("an undeclared name must be refused by name");
    let tolerated = ts
        .find("opts.onUnknown(ev, id)")
        .expect("an undeclared name must reach onUnknown when the caller supplied one");
    let revive = ts
        .find("if (revive) ev.data = revive(ev.data)")
        .expect("a declared frame's payload must be revived before it is dispatched");
    let cast = ts
        .find("opts.onEvent(ev as Ev")
        .expect("declared frames must reach onEvent through the union cast");
    assert!(
        guard < cast && refusal < cast,
        "the discriminant must be checked BEFORE the cast, but the guard is at byte {guard}, \
         the refusal at {refusal}, and `as Ev` at {cast}: {ts}"
    );
    // Chunk B1c inserts a third position BETWEEN those two, and it belongs to
    // the same guarantee. The revive cannot precede the guard: which walker
    // applies is a function of which event a frame is, so choosing one before
    // the name is trusted would be reviving an undeclared frame against a
    // schema this client does not have for it. And it cannot follow the cast,
    // or `onEvent` receives an unrevived payload under a type saying `bigint`.
    //
    // `tolerated < revive` is the `onUnknown` half: an undeclared frame is
    // handed over untouched, above the walker, and never falls through to it.
    //
    // This byte-order check is the only oracle for ONE of the four conjuncts,
    // and the scope is measured rather than assumed (chunk B1c review, Q2).
    // `guard < cast` and `revive < cast` are each pinned by two executing tests
    // in `ts-fixture`: invert either and they redden. What no runtime test can
    // observe is `guard < revive` alone — moving the revive above the guard but
    // still below the cast leaves all 16 green. It has to be that way today,
    // because the guard and the walker read the SAME map, so `get(name)` on a
    // name `has(name)` just rejected is always `undefined` and no frame exists
    // that such a reordering would revive differently. What the byte order buys
    // is that the guarantee survives the two ceasing to be one map.
    assert!(
        guard < revive && refusal < revive && tolerated < revive && revive < cast,
        "the walker must run after the declared-list guard and before the union cast, but \
         the guard is at byte {guard}, the refusal at {refusal}, the onUnknown handoff at \
         {tolerated}, the revive at {revive}, and `as Ev` at {cast}: {ts}"
    );
}

/// Every early exit from the read loop — the terminal `charpente.gap`,
/// `charpente.reshaped` and `charpente.error` returns, and the
/// `UndeclaredEvent` throw — walk away from a body the server may still be
/// writing to. charpente notices a gone client only when hyper drops that
/// body (`serve.rs` `sse_pump`), so a reader left locked lets the kernel
/// `Tail` outlive the client that stopped reading.
///
/// The guarantee is structural, so the check is structural: this pins that
/// every exit falls between the `try` and the `finally` that cancels, which
/// is what the emitter can be held to. It does not execute the JavaScript.
///
/// Scoped to `ApiBase`'s body, the way `the_reshaped_and_error_frames_end_the_stream_by_name`
/// is: unscoped, a doc comment quoting any of these literals above the `try`
/// would satisfy `ts.find` and the test would read the comment, not the code.
#[test]
fn every_early_exit_sits_inside_the_try_whose_finally_cancels_the_reader() {
    let ts = emit_client(&fixture_contract());
    let base = ts
        .split_once("export class ApiBase {")
        .expect("the runtime must declare ApiBase")
        .1;
    let base = &base[..base.find("\n}").expect("the class must close")];
    let at = |needle: &str| {
        base.find(needle)
            .unwrap_or_else(|| panic!("the runtime must contain `{needle}`: {base}"))
    };
    let reader = at("res.body.getReader()");
    let try_ = at("\n    try {\n");
    let gap = at(r#"opts.onEnd({ kind: "gap", detail: data });"#);
    let reshaped = at(r#"opts.onEnd({ kind: "reshaped", detail: data });"#);
    let error = at(r#"opts.onEnd({ kind: "error", detail: data });"#);
    let throw = at("throw new UndeclaredEvent(name);");
    let open = at("opts.onOpen?.();");
    let first_read = at("await reader.read()");
    let finally = at("\n    } finally {\n");
    let cancel = at("await reader.cancel()");
    assert!(
        try_ < open && open < first_read,
        "onOpen must fire inside the try (a throwing callback still cancels the reader) and \
         before the first frame is read: try {try_}, onOpen {open}, first read {first_read}: \
         {base}"
    );
    assert!(
        reader < try_
            && try_ < gap
            && try_ < reshaped
            && try_ < error
            && try_ < throw
            && gap < finally
            && reshaped < finally
            && error < finally
            && throw < finally,
        "every early exit must be inside the try: reader {reader}, try {try_}, gap {gap}, \
         reshaped {reshaped}, error {error}, throw {throw}, finally {finally}: {base}"
    );
    assert!(
        finally < cancel,
        "the cancel must be in the finally, not on one path: finally {finally}, \
         cancel {cancel}: {base}"
    );
}

/// `CursorRefused` names the re-sync remedy in the order that loses no event:
/// subscribe, wait for the stream to open (`onOpen`), then read from the same
/// node, holding frames until the read is installed and applying them over it
/// (GUIDE §11, realtime.rs's `the_resync_remedy_*` tests). The read-first order
/// it used to give misses the changes that land between the two steps, and
/// installing the read on arrival overwrites the ones whose frames beat it.
#[test]
fn the_cursor_refusal_gives_the_resync_order_that_loses_nothing() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains(
            "      \"Reconnect without a cursor, wait for the stream to open (onOpen), then read current \" +\n      \"state from the same node, holding every frame that arrives until that read is \" +\n      \"installed and then applying the held frames and every later one over it in order, \" +\n      \"idempotently.\","
        ),
        "{ts}"
    );
    assert!(
        !ts.contains("Re-sync current state through reads, then reconnect"),
        "{ts}"
    );
    assert!(
        !ts.contains("re-sync \" +\n      \"current state through reads from the same node"),
        "the round-2 text gave the request order but not the apply order: {ts}"
    );
}

/// The `onOpen` and `StreamEnd` docs give the order a re-sync APPLIES things
/// in, not only the order it sends them (D4 round 3, review I2): `onOpen` is not
/// awaited, so a frame can beat the read started there, and installing the read
/// on arrival overwrites it (`client-runtime.test.ts`, realtime.rs's
/// `the_resync_remedy_ends_at_the_nodes_state_when_frames_wait_for_the_read`).
#[test]
fn the_on_open_and_stream_end_docs_give_the_order_a_resync_applies_in() {
    let ts = emit_client(&fixture_contract())
        .replace("\n   * ", " ")
        .replace("\n * ", " ");
    for sentence in [
        "It is not awaited, and frames dispatch as they arrive, so a frame (even `onEnd`) can \
         reach the caller before that read returns: hold every frame until the read is \
         installed, then apply the held frames and every later one over it in order, \
         idempotently.",
        "once `onOpen` fires, read current state from the same node, holding every frame until \
         that read is installed and then applying the held frames and every later one over it \
         in order, idempotently",
    ] {
        assert!(ts.contains(sentence), "missing {sentence:?} in {ts}");
    }
}

/// A stream route with a path param. Its params come first and `opts` last,
/// and its path is substituted exactly as a request method's is: the two
/// emitters share one `param_args`/`path_expr` pair precisely so they cannot
/// drift into two path formats.
///
/// The dispatch map is the third argument and stays behind `opts` (chunk
/// B1c): argument ORDER is what this test pins, so the map's arrival must not
/// have pushed `opts` out of last place among the caller-facing arguments.
/// `InvoicePaid` is declared by two routes here — the fixture's `feed` and
/// this one — so it also pins that a payload reached twice still gets exactly
/// one `reviveInvoicePaid`, which is what `needed` being a set buys.
#[test]
fn a_stream_route_with_a_path_param_takes_it_before_opts() {
    let mut c = fixture_contract();
    c.routes.push(RouteInfo {
        method: "GET",
        pattern: "/orgs/:org_id/feed",
        name: "org_feed",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: true,
        intent: None,
        params: vec![ParamInfo {
            name: "org_id",
            schema: TypeSchema::String,
        }],
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Ref("ApiError"),
        status: 200,
        conflict: None,
        emits: vec![EmittedEvent {
            event: "invoice_paid",
            payload: "InvoicePaid",
        }],
    });
    let ts = emit_client(&c);
    assert!(
        ts.contains("orgFeed(orgId: string, opts: SubscribeOptions<OrgFeedEvent>)"),
        "{ts}"
    );
    assert!(
        ts.contains(
            r#"return this.stream<OrgFeedEvent>(`/orgs/${encodeURIComponent(orgId)}/feed`, opts, new Map([["invoice_paid", (d: unknown) => reviveInvoicePaid(d as InvoicePaid)]]));"#
        ),
        "{ts}"
    );
    assert_eq!(
        ts.matches("function reviveInvoicePaid(").count(),
        1,
        "`InvoicePaid` is declared by two stream routes here, and a payload reached twice \
         must still get exactly one walker — two would be a `tsc` duplicate function \
         implementation: {ts}"
    );
}

// ---------------------------------------------------------------------
// Determinism at the whole-file level.
//
// Task 8's `emission_is_byte_identical_across_runs` was found calling the
// emitter twice on the SAME value in one process, unable to fail the way its
// name claimed. This one builds two INDEPENDENT equal `Contract`s, and its
// name says what it pins rather than claiming cross-run identity it cannot
// observe. Real cross-process identity is Task 11's dogfood `check-client`.
// ---------------------------------------------------------------------

#[test]
fn the_whole_file_is_identical_for_two_independently_built_equal_contracts() {
    let a = emit_client(&fixture_contract());
    let b = emit_client(&fixture_contract());
    // The floor, before the identity: `assert_eq!(a, b)` is green when
    // `emit_client` returns `String::new()`.
    assert!(a.len() > 2000, "suspiciously short output: {a}");
    for needle in [
        "export interface LineItem {",
        "export type CustomerId =",
        "export class ApiBase {",
        "export class Api extends ApiBase {",
        "async createCustomer(",
        "feed(opts: SubscribeOptions<FeedEvent>)",
    ] {
        assert!(a.contains(needle), "missing {needle}:\n{a}");
    }
    assert_eq!(
        a, b,
        "two independently built, equal Contracts must emit identical bytes (spec §4)"
    );
}

// ---------------------------------------------------------------------
// Asserted negative space (hard rule 4). Every one of these renders a
// TypeScript file that `tsc` rejects with a duplicate-identifier error, which
// is a worse failure than a named panic here: it lands in the app author's
// build, pointing at generated code they did not write.
// ---------------------------------------------------------------------

#[test]
#[should_panic(expected = "collides with a name the generated client runtime declares")]
fn a_wire_type_named_like_a_runtime_declaration_panics_by_name() {
    let c = Contract {
        types: vec![TypeDef {
            name: "Result",
            schema: TypeSchema::Struct { fields: vec![] },
        }],
        ..fixture_contract()
    };
    emit_client(&c);
}

#[test]
#[should_panic(expected = "two routes generate the same client method")]
fn two_routes_whose_names_camel_case_alike_panic_by_name() {
    let mut c = fixture_contract();
    let mut dup = plain_route("createCustomer", "/dup");
    dup.request = Some(TypeSchema::Ref("CustomerNew"));
    c.routes.push(dup);
    emit_client(&c);
}

#[test]
#[should_panic(expected = "collides with a registered wire type")]
fn a_stream_routes_union_name_colliding_with_a_wire_type_panics_by_name() {
    let mut c = fixture_contract();
    c.types.push(TypeDef {
        // Sorted position does not matter to this check, and `Contract.types`
        // being sorted is `TypeRegistry`'s job, not this test's.
        name: "OrderEvent",
        schema: TypeSchema::Struct { fields: vec![] },
    });
    c.routes.push(RouteInfo {
        method: "GET",
        pattern: "/order-feed",
        name: "order",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: true,
        intent: None,
        params: Vec::new(),
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Ref("ApiError"),
        status: 200,
        conflict: None,
        emits: vec![EmittedEvent {
            event: "invoice_paid",
            payload: "InvoicePaid",
        }],
    });
    emit_client(&c);
}

#[test]
#[should_panic(expected = "shadows a member of the generated `ApiBase`")]
fn a_route_named_like_an_apibase_member_panics_by_name() {
    let mut c = fixture_contract();
    c.routes.push(plain_route("request", "/req"));
    emit_client(&c);
}

#[test]
#[should_panic(expected = "declares a `:param` the contract has no ParamInfo for")]
fn a_pattern_param_with_no_matching_param_info_panics_by_name() {
    let mut c = fixture_contract();
    c.routes.push(plain_route("orphan", "/things/:missing"));
    emit_client(&c);
}

// ---------------------------------------------------------------------
// Helpers.
// ---------------------------------------------------------------------

/// A minimal non-stream `RouteInfo` for the negative-space tests above. Not
/// in `common/mod.rs`: `tests/types.rs` has no use for it, and an unused item
/// there is a `-D warnings` dead-code failure in that binary.
fn plain_route(name: &'static str, pattern: &'static str) -> RouteInfo {
    RouteInfo {
        method: "GET",
        pattern,
        name,
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: None,
        params: Vec::new(),
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Ref("ApiError"),
        status: 200,
        conflict: None,
        emits: Vec::new(),
    }
}

/// The source of one generated method, from its name to the line that closes
/// it — so a `!contains` assertion is scoped to that method instead of to the
/// whole file, where any other method could satisfy it by accident.
fn method_body(ts: &str, name: &str) -> String {
    let needle = format!("async {name}(");
    let start = ts
        .find(&needle)
        .unwrap_or_else(|| panic!("no method {name} in:\n{ts}"));
    let rest = &ts[start..];
    let end = rest.find("\n  }").expect("a method must close") + 4;
    rest[..end].to_string()
}

#[test]
fn a_write_route_takes_an_optional_intent_and_sends_it() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("async createCustomer(body: CustomerNew, intent?: string)"),
        "{ts}"
    );
    assert!(
        ts.contains(
            r#"this.request<CustomerView, ApiError>("POST", "/customers", body, ["idempotency-key", intent ?? newIntent()])"#
        ),
        "{ts}"
    );
}

#[test]
fn a_get_route_takes_no_intent() {
    let ts = emit_client(&fixture_contract());
    let m = method_body(&ts, "getOrgWidget");
    assert!(!m.contains("intent") && !m.contains("newIntent"), "{m}");
}

#[test]
fn a_bodyless_write_passes_undefined_for_the_body_then_the_intent() {
    let ts = emit_client(&fixture_contract());
    let m = method_body(&ts, "deleteWidget");
    assert!(m.contains("intent?: string"), "{m}");
    assert!(
        m.contains(r#", undefined, ["idempotency-key", intent ?? newIntent()])"#),
        "{m}"
    );
}

#[test]
fn a_webhook_route_sends_its_declared_header() {
    let mut c = fixture_contract();
    c.routes[1].intent = Some("X-Event-Id");
    let ts = emit_client(&c);
    assert!(
        ts.contains(r#"["x-event-id", intent ?? newIntent()]"#),
        "{ts}"
    );
}

#[test]
#[should_panic(expected = "collides with the `intent` argument")]
fn a_path_param_named_intent_is_refused() {
    let mut c = fixture_contract();
    c.routes.push(RouteInfo {
        method: "POST",
        pattern: "/things/:intent",
        name: "make_thing",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: Some("Idempotency-Key"),
        params: vec![ParamInfo {
            name: "intent",
            schema: TypeSchema::String,
        }],
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Null,
        status: 200,
        conflict: None,
        emits: vec![],
    });
    emit_client(&c);
}

/// `new_intent` is `newIntent` in the client, which would shadow the runtime
/// function the method calls when no intent is passed: `intent ??
/// newIntent()` would call the string argument.
#[test]
#[should_panic(expected = "which shadows the runtime's `newIntent()`")]
fn a_path_param_named_new_intent_is_refused() {
    let mut c = fixture_contract();
    c.routes.push(RouteInfo {
        method: "POST",
        pattern: "/things/:new_intent",
        name: "make_thing",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: Some("Idempotency-Key"),
        params: vec![ParamInfo {
            name: "new_intent",
            schema: TypeSchema::String,
        }],
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Null,
        status: 200,
        conflict: None,
        emits: vec![],
    });
    emit_client(&c);
}

// ---------------------------------------------------------------------
// F2: declared headers and a raw body (spec §8). A route that declares
// neither generates exactly what it did before, which the exact call strings
// in the tests above pin.
// ---------------------------------------------------------------------

fn header(name: &'static str, arg: &'static str, required: bool) -> HeaderDecl {
    HeaderDecl {
        name,
        arg,
        required,
    }
}

/// `ts-fixture-app`'s `receive_delivery`: a route whose declared header is
/// also its intent header, an optional `Content-Type`, and a raw body.
fn delivery_route() -> RouteInfo {
    RouteInfo {
        method: "POST",
        pattern: "/deliveries",
        name: "receive_delivery",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: Some("X-Signature"),
        params: Vec::new(),
        headers: vec![
            header("X-Signature", "sig", true),
            header("Content-Type", "content_type", false),
        ],
        request: None,
        raw_body: true,
        response: TypeSchema::Null,
        error: TypeSchema::Ref("ApiError"),
        status: 200,
        conflict: None,
        emits: Vec::new(),
    }
}

#[test]
fn a_raw_body_route_takes_bytes_and_its_headers() {
    let mut c = fixture_contract();
    c.routes.push(delivery_route());
    let ts = emit_client(&c);
    let m = method_body(&ts, "receiveDelivery");
    // `Uint8Array<ArrayBuffer>`, not `Uint8Array`: tsc 5.9.3 refuses the
    // bare one as `BodyInit`, and fetch sends a view over a
    // `SharedArrayBuffer` as its comma-joined decimal text (Node v24.13.1).
    assert!(
        m.contains(
            "receiveDelivery(sig: string, contentType: string | undefined, body: string | \
             Uint8Array<ArrayBuffer>): Promise<Result<null, ApiError>>"
        ),
        "{m}"
    );
    assert!(
        !m.contains("intent"),
        "a route whose own header is its intent takes no `intent?`: {m}"
    );
    // The signature is the intent tuple and is left out of the record; the
    // record carries the other header under its lowercased name; `true` is
    // `raw`.
    assert!(
        m.contains(
            r#"return this.request<null, ApiError>("POST", "/deliveries", body, ["x-signature", sig], { "content-type": contentType }, true);"#
        ),
        "{m}"
    );
}

#[test]
fn an_optional_intent_header_falls_back_to_a_new_intent() {
    let mut c = fixture_contract();
    c.routes.push(RouteInfo {
        method: "POST",
        pattern: "/keyed-notes",
        name: "keyed_note",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: Some("Idempotency-Key"),
        params: Vec::new(),
        // Spelled in another case than the intent: header names compare
        // case-insensitively, so this is still the route's own intent header.
        headers: vec![header("idempotency-key", "key", false)],
        request: Some(TypeSchema::Ref("CustomerNew")),
        raw_body: false,
        response: TypeSchema::Null,
        error: TypeSchema::Ref("ApiError"),
        status: 200,
        conflict: None,
        emits: Vec::new(),
    });
    let ts = emit_client(&c);
    let m = method_body(&ts, "keyedNote");
    assert!(
        m.contains("keyedNote(key: string | undefined, body: CustomerNew): Promise<"),
        "{m}"
    );
    assert!(
        m.contains(
            r#"return this.request<null, ApiError>("POST", "/keyed-notes", body, ["idempotency-key", key ?? newIntent()]);"#
        ),
        "an optional intent header falls back to `newIntent()` and sends nothing else: {m}"
    );
    assert!(!m.contains("intent?"), "{m}");
}

/// A GET reads a header and has no body and no intent, so both slots before
/// the record hold `undefined` and `raw` is left off.
#[test]
fn a_bodyless_read_sends_its_header_in_the_record() {
    let mut c = fixture_contract();
    let mut r = plain_route("trace", "/trace");
    r.headers = vec![header("X-Trace-Id", "trace_id", true)];
    c.routes.push(r);
    let ts = emit_client(&c);
    let m = method_body(&ts, "trace");
    assert!(m.contains("async trace(traceId: string): Promise<"), "{m}");
    assert!(
        m.contains(
            r#"return this.request<null, ApiError>("GET", "/trace", undefined, undefined, { "x-trace-id": traceId });"#
        ),
        "{m}"
    );
}

/// A write whose headers do not include its intent header keeps `intent?`,
/// after the body, and sends the header in the record.
#[test]
fn a_write_with_another_header_keeps_its_intent_argument() {
    let mut c = fixture_contract();
    let mut r = plain_route("stamp", "/stamps/:id");
    r.method = "POST";
    r.intent = Some("Idempotency-Key");
    r.params = vec![ParamInfo {
        name: "id",
        schema: TypeSchema::String,
    }];
    r.headers = vec![header("X-Timestamp", "sent_at", false)];
    r.request = Some(TypeSchema::Ref("CustomerNew"));
    c.routes.push(r);
    let ts = emit_client(&c);
    let m = method_body(&ts, "stamp");
    assert!(
        m.contains(
            "async stamp(id: string, sentAt: string | undefined, body: CustomerNew, intent?: \
             string): Promise<"
        ),
        "{m}"
    );
    assert!(
        m.contains(
            r#"body, ["idempotency-key", intent ?? newIntent()], { "x-timestamp": sentAt });"#
        ),
        "{m}"
    );
}

fn header_route(arg: &'static str) -> Contract {
    let mut c = fixture_contract();
    let mut r = plain_route("read_with_header", "/things/:the_id");
    r.params = vec![ParamInfo {
        name: "the_id",
        schema: TypeSchema::String,
    }];
    r.headers = vec![header("X-Thing", arg, false)];
    c.routes.push(r);
    c
}

/// A write with a JSON body that takes `intent?` and calls `newIntent()`:
/// every one of the three names is the method's own here.
fn header_write(arg: &'static str) -> Contract {
    let mut c = fixture_contract();
    let mut r = plain_route("write_with_header", "/things/:the_id");
    r.method = "POST";
    r.intent = Some("Idempotency-Key");
    r.params = vec![ParamInfo {
        name: "the_id",
        schema: TypeSchema::String,
    }];
    r.headers = vec![header("X-Thing", arg, false)];
    r.request = Some(TypeSchema::Ref("CustomerNew"));
    c.routes.push(r);
    c
}

#[test]
#[should_panic(
    expected = "emit_client: route `write_with_header` (`POST /things/:the_id`) has a header \
                argument `body` (`X-Thing`) whose client argument is `body`, the name a generated \
                method gives its request body; rename the argument in `headers(…)` and the handler"
)]
fn a_header_arg_named_body_is_refused_on_a_route_with_a_body() {
    emit_client(&header_write("body"));
}

#[test]
#[should_panic(
    expected = "has a header argument `intent` (`X-Thing`) whose client argument is `intent`, the \
                name a generated write method gives its intent id; rename the argument in \
                `headers(…)` and the handler"
)]
fn a_header_arg_named_intent_is_refused_where_the_method_takes_intent() {
    emit_client(&header_write("intent"));
}

/// An optional own intent header takes the place of `intent?` but falls back
/// to `newIntent()`, so the method calls it with no `intent?` argument: a
/// header argument `newIntent` would shadow it there too.
#[test]
#[should_panic(
    expected = "has a header argument `new_intent` (`X-Thing`) whose client argument is \
                `newIntent`, which would shadow the runtime's `newIntent()` that a generated write \
                method calls to mint an intent id; rename the argument in `headers(…)` and the \
                handler"
)]
fn a_header_arg_named_new_intent_is_refused_where_the_method_calls_new_intent() {
    let mut c = fixture_contract();
    let mut r = plain_route("keyed_thing", "/keyed-things");
    r.method = "POST";
    r.intent = Some("Idempotency-Key");
    r.headers = vec![
        header("Idempotency-Key", "key", false),
        header("X-Thing", "new_intent", false),
    ];
    c.routes.push(r);
    emit_client(&c);
}

/// The same fall-back reaches a path param: the method calls `newIntent()`
/// when the own intent header is optional, so `:new_intent` would shadow it.
#[test]
#[should_panic(expected = "which shadows the runtime's `newIntent()`")]
fn a_path_param_named_new_intent_is_refused_where_an_optional_own_header_falls_back() {
    let mut c = fixture_contract();
    let mut r = plain_route("keyed_thing", "/keyed-things/:new_intent");
    r.method = "POST";
    r.intent = Some("X-Event-Id");
    r.headers = vec![header("X-Event-Id", "event_id", false)];
    r.params = vec![ParamInfo {
        name: "new_intent",
        schema: TypeSchema::String,
    }];
    c.routes.push(r);
    emit_client(&c);
}

/// The refusals are for real collisions only (R14): a GET has no body, no
/// `intent?` and no `newIntent()` call, so a header bound as any of the
/// three names generates.
#[test]
fn a_route_without_the_name_binds_a_header_under_it() {
    for (arg, ts_arg) in [
        ("body", "body"),
        ("intent", "intent"),
        ("new_intent", "newIntent"),
    ] {
        let m = method_body(&emit_client(&header_route(arg)), "readWithHeader");
        assert!(
            m.contains(&format!(
                "async readWithHeader(theId: string, {ts_arg}: string | undefined): Promise<"
            )),
            "{m}"
        );
        assert!(
            m.contains(&format!(
                r#"`/things/${{encodeURIComponent(theId)}}`, undefined, undefined, {{ "x-thing": {ts_arg} }});"#
            )),
            "{m}"
        );
    }
}

/// A write whose own intent header is required takes no `intent?` and never
/// calls `newIntent()`, so a path param `intent` and a header `new_intent`
/// collide with nothing and generate.
#[test]
fn a_write_whose_own_intent_is_required_frees_both_intent_names() {
    let mut c = fixture_contract();
    let mut r = plain_route("hook", "/hooks/:intent");
    r.method = "POST";
    r.intent = Some("X-Event-Id");
    r.params = vec![ParamInfo {
        name: "intent",
        schema: TypeSchema::String,
    }];
    r.headers = vec![
        header("X-Event-Id", "event_id", true),
        header("X-Thing", "new_intent", false),
    ];
    c.routes.push(r);
    let m = method_body(&emit_client(&c), "hook");
    assert!(
        m.contains(
            "async hook(intent: string, eventId: string, newIntent: string | undefined): Promise<"
        ),
        "{m}"
    );
    assert!(
        m.contains(
            r#"`/hooks/${encodeURIComponent(intent)}`, undefined, ["x-event-id", eventId], { "x-thing": newIntent });"#
        ),
        "{m}"
    );
    assert!(!m.contains("newIntent()"), "{m}");
}

#[test]
#[should_panic(
    expected = "has a header argument `the_id` (`X-Thing`) whose client argument `theId` is \
                already a path param's or another header's; rename one so their camelCase names \
                differ (a header's argument in `headers(…)` and the handler, a path param in the \
                route pattern and the handler)"
)]
fn a_header_arg_named_like_a_path_param_is_refused_by_name() {
    emit_client(&header_route("the_id"));
}

#[test]
#[should_panic(
    expected = "has a header argument `sent_at` (`X-Second`) whose client argument `sentAt` is \
                already a path param's or another header's"
)]
fn two_header_args_that_camel_case_alike_are_refused_by_name() {
    let mut c = fixture_contract();
    let mut r = plain_route("two_headers", "/two");
    r.headers = vec![
        header("X-First", "sentAt", false),
        header("X-Second", "sent_at", false),
    ];
    c.routes.push(r);
    emit_client(&c);
}

/// `#[route]` refuses `headers(…)` on an SSE route, and the generated
/// subscribe sends none, so a hand-built stream route that declares one is
/// refused rather than given an argument nothing sends.
#[test]
#[should_panic(
    expected = "emit_client: stream route `feed` (`GET /feed`) declares the header `X-Thing`, and a \
                generated subscribe method sends no declared header; `#[route]` refuses \
                `headers(…)` on an SSE route, so drop it from the hand-built `Route`"
)]
fn a_stream_route_with_a_header_is_refused_by_name() {
    let mut c = fixture_contract();
    let feed = c
        .routes
        .iter_mut()
        .find(|r| r.name == "feed")
        .expect("the fixture mounts `feed`");
    feed.headers = vec![header("X-Thing", "thing", false)];
    emit_client(&c);
}

#[test]
fn a_conflict_route_returns_its_conflict_in_the_error_union() {
    let mut c = fixture_contract();
    c.types.push(TypeDef {
        name: "Locked",
        schema: TypeSchema::Struct { fields: Vec::new() },
    });
    c.routes.push(RouteInfo {
        method: "POST",
        pattern: "/notes/lock",
        name: "lock_note",
        auth: false,
        public_scope: None,
        cross_tenant: false,
        stream: false,
        intent: None,
        params: Vec::new(),
        headers: Vec::new(),
        request: None,
        raw_body: false,
        response: TypeSchema::Ref("CustomerView"),
        error: TypeSchema::Ref("ApiError"),
        status: 201,
        conflict: Some(TypeSchema::Ref("Locked")),
        emits: Vec::new(),
    });
    let ts = emit_client(&c);
    let m = method_body(&ts, "lockNote");
    assert!(
        m.contains("Promise<Result<CustomerView, ApiError | Conflict<Locked>>>"),
        "{m}"
    );
    let m = method_body(&ts, "createCustomer");
    assert!(
        m.contains("Promise<Result<CustomerView, ApiError>>") && !m.contains("Conflict<"),
        "a route with no conflict keeps its plain error: {m}"
    );
}

#[test]
fn every_failure_carries_its_status() {
    let ts = emit_client(&fixture_contract());
    assert!(
        ts.contains("{ ok: false; status: number; error: E }"),
        "{ts}"
    );
    assert!(ts.contains("status: res.status"), "{ts}");
}
