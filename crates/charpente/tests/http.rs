//! The HTTP kernel under the sim (PLAN.md M0 step 5): routing, decoding,
//! sessions, error mapping — unit tests here; the macro end-to-end tests and
//! the request-level crash property are appended by later plan tasks.

use base64ct::{Base64UrlUnpadded, Encoding};
use charpente::auth::{ApiKey, OidcConfig, OidcConfigError, hash_token};
use charpente::http::{
    ApiError, App, AppConfig, Conflict, Ctx, Cursor, Handled, Method, RawBody, Request, Response,
    Route, Session, Subscription,
};
use charpente::wire::{TypeSchema, WireU64};
use charpente::{Schema, Tx, Wire as WireDerive, event, route, routes, table};
use charpente_core::io::WallTime;
use charpente_core::table::{Id, Unscoped};
use charpente_sim::{FaultConfig, Sim};
use rsa::traits::PublicKeyParts;
use rsa::{BigUint, Pkcs1v15Sign, RsaPrivateKey, RsaPublicKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[table(global)]
struct Note {
    id: Id<Note>,
    #[index]
    owner: u64,
    text: String,
}

#[derive(WireDerive, Serialize, Deserialize)]
struct CreateNote {
    id: Id<Note>,
    text: String,
}

#[route(POST "/notes", public)]
fn create_note(tx: &mut Tx, body: CreateNote, ctx: &Ctx) -> Result<Id<Note>, ApiError> {
    let owner = ctx
        .session()
        .and_then(|s| s.subject.parse().ok())
        .unwrap_or(0);
    tx.put(&Note {
        id: body.id,
        owner,
        text: body.text,
    });
    Ok(body.id)
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, id: Id<Note>) -> Result<String, ApiError> {
    use charpente_core::table::View;
    Ok(tx.get(id)?.ok_or(ApiError::NotFound)?.text)
}

#[route(POST "/login", public)]
fn login(tx: &mut Tx, subject: String, ctx: &Ctx) -> Result<String, ApiError> {
    Ok(ctx.create_session(tx, subject))
}

#[route(GET "/me", auth)]
fn whoami(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let _ = tx;
    // ctx.principal() (not ctx.session()) so this route answers for any
    // ladder rung — session, API key, or (T5) OIDC.
    Ok(ctx.principal().expect("auth route").subject().to_string())
}

#[route(POST "/logout", auth)]
fn logout(tx: &mut Tx, ctx: &Ctx) -> Result<&'static str, ApiError> {
    ctx.revoke(tx);
    Ok("bye")
}

fn note_routes() -> Vec<Route> {
    routes![create_note, get_note, login, whoami, logout]
}

// ---------------------------------------------------- api keys (auth T3)

#[route(POST "/keys", auth)]
fn create_key(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let subject = ctx.session().expect("auth route").subject.clone();
    Ok(ctx.create_api_key(tx, subject))
}

#[route(DELETE "/keys/:id", auth)]
fn revoke_key(tx: &mut Tx, id: Id<ApiKey>, ctx: &Ctx) -> Result<&'static str, ApiError> {
    let _ = ctx;
    tx.delete::<ApiKey>(id);
    Ok("revoked")
}

/// Test-only route driving the one-mint-per-request assert: a handler that
/// calls both mints in the same request.
#[route(POST "/double-mint", public)]
fn double_mint(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let _ = ctx.create_session(tx, "x");
    Ok(ctx.create_api_key(tx, "x"))
}

fn key_routes() -> Vec<Route> {
    routes![login, whoami, create_key, revoke_key, double_mint]
}

fn key_app(seed: u64) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(key_routes());
    (sim, app)
}

fn quiet_app(seed: u64) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(note_routes());
    (sim, app)
}

fn body_text(response: &Response) -> String {
    String::from_utf8(response.body.clone()).unwrap()
}

/// The `{"error": "<message>"}` envelope's message, decoded — used to pin
/// the 401 family byte-exact (auth T4) without hand-escaping JSON quotes.
fn error_text(response: &Response) -> String {
    #[derive(Deserialize)]
    struct ErrBody {
        error: String,
    }
    let body: ErrBody = serde_json::from_slice(&response.body).unwrap();
    body.error
}

#[test]
fn create_then_get_roundtrip() {
    let (_sim, mut app) = quiet_app(0x477);
    let created = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(7),
        text: "hi".into(),
    }));
    assert_eq!(created.status, 200, "{}", body_text(&created));

    let got = app.handle(Request::new(Method::Get, "/notes/7"));
    assert_eq!(got.status, 200);
    assert_eq!(body_text(&got), "\"hi\"");
    assert_eq!(
        app.db().last_applied(),
        Some(0),
        "one write txn, one record"
    );
}

#[test]
fn read_only_requests_consume_no_seq() {
    let (_sim, mut app) = quiet_app(0x478);
    app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(1),
        text: "x".into(),
    }));
    let before = app.db().last_applied();
    let missing = app.handle(Request::new(Method::Get, "/notes/99"));
    assert_eq!(missing.status, 404);
    let found = app.handle(Request::new(Method::Get, "/notes/1"));
    assert_eq!(found.status, 200);
    assert_eq!(app.db().last_applied(), before, "GETs appended nothing");
}

#[test]
fn unknown_path_404_wrong_method_405() {
    let (_sim, mut app) = quiet_app(0x479);
    assert_eq!(app.handle(Request::new(Method::Get, "/nope")).status, 404);
    assert_eq!(
        app.handle(Request::new(Method::Delete, "/notes")).status,
        405
    );
}

#[test]
fn decode_errors_are_named_400s() {
    let (_sim, mut app) = quiet_app(0x47A);
    let bad_param = app.handle(Request::new(Method::Get, "/notes/abc"));
    assert_eq!(bad_param.status, 400);
    assert!(
        body_text(&bad_param).contains(":id"),
        "{}",
        body_text(&bad_param)
    );

    let mut no_body = Request::new(Method::Post, "/notes");
    no_body.body = Vec::new();
    let resp = app.handle(no_body);
    assert_eq!(resp.status, 400);
    assert!(
        body_text(&resp).contains("CreateNote"),
        "{}",
        body_text(&resp)
    );
    assert_eq!(
        app.db().last_applied(),
        None,
        "failed decodes write nothing"
    );
}

#[test]
fn body_cap_is_a_413_before_decoding() {
    let sim = Sim::with_faults(0x47B, FaultConfig::none());
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig {
            body_cap: 64,
            ..AppConfig::default()
        },
    )
    .unwrap()
    .mount(note_routes());
    let mut big = Request::new(Method::Post, "/notes");
    big.body = vec![b'x'; 65];
    let resp = app.handle(big);
    assert_eq!(resp.status, 413);
    assert!(
        body_text(&resp).contains("body_cap"),
        "{}",
        body_text(&resp)
    );
}

/// The other side of the cap: a body of exactly `body_cap` bytes is decoded
/// and handled, not refused. The test above sends `body_cap + 1`, so without
/// this one the cap check could refuse at `>=` and stay green (the T9 mutation
/// run found `>` to `>=` MISSED; ruling T9-R8).
#[test]
fn a_body_of_exactly_body_cap_bytes_is_handled_not_refused() {
    let sim = Sim::with_faults(0xB0DC_A964, FaultConfig::none());
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig {
            body_cap: 64,
            ..AppConfig::default()
        },
    )
    .unwrap()
    .mount(note_routes());
    let note = |text: String| {
        Request::new(Method::Post, "/notes").json(&CreateNote {
            id: Id::from_raw(1),
            text,
        })
    };
    let bare = note(String::new()).body.len();
    let at_cap = note("x".repeat(64 - bare));
    assert_eq!(at_cap.body.len(), 64, "the body sits exactly at the cap");
    let resp = app.handle(at_cap);
    // The unmutated build answers 200 with the created id (observed first,
    // then pinned): the handler ran, so the body was not refused.
    assert_eq!(resp.status, 200, "{}", body_text(&resp));
    assert_eq!(body_text(&resp), "\"1\"");
}

// ------------------------------------- declared headers and RawBody (F2)

/// Answers what reached its arguments, and puts a row so a run that got as
/// far as the handler is a committed write.
#[route(POST "/hooks/deliveries", public, headers(sig = "X-Signature", trace = "X-Trace"))]
fn delivery(
    tx: &mut Tx,
    sig: String,
    trace: Option<String>,
    body: RawBody,
) -> Result<String, ApiError> {
    tx.put(&Note {
        id: Id::from_raw(1),
        owner: 0,
        text: sig.clone(),
    });
    Ok(format!("{sig}|{trace:?}|{}", hex(body.bytes())))
}

#[route(POST "/hooks/shouted", public, headers(sig = "X-SIGNATURE"))]
fn shouted(tx: &mut Tx, sig: String) -> Result<String, ApiError> {
    let _ = tx;
    Ok(sig)
}

#[route(POST "/hooks/notes", public)]
fn raw_note(tx: &mut Tx, body: RawBody) -> Result<String, ApiError> {
    let _ = tx;
    let note: CreateNote = body.json()?;
    Ok(note.text)
}

/// Arguments named like the glue's own locals once were (`captures`,
/// `request`, `body`, `out`): each value must still reach its own argument.
#[route(POST "/shadow/:captures/:request", public, headers(body = "X-Body", out = "X-Out"))]
fn shadowed(
    tx: &mut Tx,
    captures: String,
    request: String,
    body: String,
    out: Option<String>,
    raw: RawBody,
) -> Result<String, ApiError> {
    let _ = tx;
    Ok(format!(
        "{captures}|{request}|{body}|{out:?}|{}",
        hex(raw.bytes())
    ))
}

#[route(POST "/shadow-json", public, headers(body = "X-Body"))]
fn shadowed_json(tx: &mut Tx, body: String, note: CreateNote) -> Result<String, ApiError> {
    let _ = tx;
    Ok(format!("{body}|{}", note.text))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hook_app(seed: u64, config: AppConfig) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        config,
    )
    .unwrap()
    .mount(routes![
        delivery,
        shouted,
        raw_note,
        shadowed,
        shadowed_json
    ]);
    (sim, app)
}

/// The glue's own names are `__charpente_`-prefixed, so a :param, a header
/// binding or a body named `captures`, `request`, `body` or `out` shadows
/// none of them and gets its own value. Before the prefix, both routes were
/// rustc's E0308 at the `#[route]` line.
#[test]
fn glue_names_never_shadow_an_argument() {
    let (_sim, mut app) = hook_app(0xF2_0008, AppConfig::default());
    let raw = app.handle(
        Request::new(Method::Post, "/shadow/c-1/r-1")
            .header("X-Body", "b-1")
            .header("X-Out", "o-1")
            .raw(vec![0xab]),
    );
    assert_eq!(answered(&raw), "c-1|r-1|b-1|Some(\"o-1\")|ab");
    let json = app.handle(
        Request::new(Method::Post, "/shadow-json")
            .header("X-Body", "b-2")
            .json(&CreateNote {
                id: Id::from_raw(3),
                text: "t-2".into(),
            }),
    );
    assert_eq!(answered(&json), "b-2|t-2");
}

/// The string a route returned, decoded from its 200's JSON.
fn answered(response: &Response) -> String {
    assert_eq!(response.status, 200, "{}", body_text(response));
    serde_json::from_slice(&response.body).unwrap()
}

#[test]
fn declared_headers_reach_their_arguments() {
    let (_sim, mut app) = hook_app(0xF2_0001, AppConfig::default());
    let resp = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .header("X-Trace", "t-1")
            .raw(b"hello".to_vec()),
    );
    assert_eq!(answered(&resp), "abc|Some(\"t-1\")|68656c6c6f");
    assert_eq!(app.db().last_applied(), Some(0), "the handler ran");
}

#[test]
fn a_missing_required_header_is_the_named_400_and_the_handler_does_not_run() {
    let (_sim, mut app) = hook_app(0xF2_0002, AppConfig::default());
    let resp = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Trace", "t-1")
            .raw(b"hello".to_vec()),
    );
    assert_eq!(resp.status, 400, "{}", body_text(&resp));
    assert_eq!(
        error_text(&resp),
        "`POST /hooks/deliveries` needs the X-Signature header, read into its handler's `sig` \
         argument: a value holding a non-ASCII byte is dropped and arrives as missing, and a \
         route that serves requests without it declares `sig` as `Option<String>`."
    );
    assert_eq!(app.db().last_applied(), None, "the handler did not run");
}

/// A control byte in a declared header is a request production never runs
/// (hyper's parser refuses it before charpente sees it), so the kernel
/// refuses it by name even for an `Option<String>` argument, where reading
/// it as missing would run the handler.
#[test]
fn a_control_byte_in_an_optional_header_is_the_named_400_and_the_handler_does_not_run() {
    let (_sim, mut app) = hook_app(0xF2_0009, AppConfig::default());
    let resp = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .header("X-Trace", "t\u{1}1")
            .raw(b"hello".to_vec()),
    );
    assert_eq!(resp.status, 400, "{}", body_text(&resp));
    assert_eq!(
        error_text(&resp),
        "the X-Trace header sent to `POST /hooks/deliveries` holds a control character other \
         than a tab, which no HTTP request can carry: the server's HTTP parser refuses such a \
         request before it reaches charpente, so the kernel refuses it too and nothing runs. \
         Send the value without the control character."
    );
    assert_eq!(app.db().last_applied(), None, "the handler did not run");
}

#[test]
fn a_missing_optional_header_is_none() {
    let (_sim, mut app) = hook_app(0xF2_0003, AppConfig::default());
    let resp = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .raw(b"hello".to_vec()),
    );
    assert_eq!(answered(&resp), "abc|None|68656c6c6f");
}

/// The declared spelling is not the one looked up: `X-SIGNATURE` and
/// `X-Signature` both read the header a client sent as `x-Signature`.
#[test]
fn a_declared_name_matches_whatever_its_case() {
    let (_sim, mut app) = hook_app(0xF2_0004, AppConfig::default());
    let shouted =
        app.handle(Request::new(Method::Post, "/hooks/shouted").header("x-Signature", "abc"));
    assert_eq!(answered(&shouted), "abc");
    let plain =
        app.handle(Request::new(Method::Post, "/hooks/deliveries").header("x-Signature", "abc"));
    assert_eq!(answered(&plain), "abc|None|");
}

#[test]
fn raw_body_holds_the_exact_bytes() {
    let (_sim, mut app) = hook_app(0xF2_0005, AppConfig::default());
    let resp = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .raw(vec![0xff, 0x00, b'{']),
    );
    assert_eq!(answered(&resp), "abc|None|ff007b");
    let empty = app.handle(
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .raw(Vec::new()),
    );
    assert_eq!(answered(&empty), "abc|None|", "an empty raw body is no 400");
}

#[test]
fn raw_body_json_decodes_and_answers_the_named_400() {
    let (_sim, mut app) = hook_app(0xF2_0006, AppConfig::default());
    let note = app.handle(
        Request::new(Method::Post, "/hooks/notes").json(&CreateNote {
            id: Id::from_raw(1),
            text: "hi".into(),
        }),
    );
    assert_eq!(answered(&note), "hi");

    let empty = app.handle(Request::new(Method::Post, "/hooks/notes"));
    assert_eq!(empty.status, 400);
    assert_eq!(
        error_text(&empty),
        "this route requires a JSON body of type CreateNote"
    );
    let broken = app.handle(Request::new(Method::Post, "/hooks/notes").raw(b"{".to_vec()));
    assert_eq!(broken.status, 400);
    assert!(
        error_text(&broken).starts_with("invalid JSON body for CreateNote: "),
        "{}",
        error_text(&broken)
    );
}

#[test]
fn the_body_cap_applies_to_a_raw_body() {
    let config = AppConfig {
        body_cap: 64,
        ..AppConfig::default()
    };
    let (_sim, mut app) = hook_app(0xF2_0007, config);
    let send = |len: usize| {
        Request::new(Method::Post, "/hooks/deliveries")
            .header("X-Signature", "abc")
            .raw(vec![b'x'; len])
    };
    let over = app.handle(send(65));
    assert_eq!(over.status, 413);
    assert_eq!(
        error_text(&over),
        "request body is 65 bytes but the cap is 64 — raise AppConfig.body_cap or send less"
    );
    assert_eq!(app.db().last_applied(), None, "the handler did not run");
    let at_cap = app.handle(send(64));
    assert_eq!(answered(&at_cap), format!("abc|None|{}", "78".repeat(64)));
}

/// repl T3: `TxError::NotPrimary` maps to 421, naming the primary; reads are
/// unaffected by the gate.
#[test]
fn writes_on_a_follower_get_421_naming_the_primary() {
    let (_sim, mut app) = quiet_app(0x9012_0005);
    let created = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(1),
        text: "hi".into(),
    }));
    assert_eq!(created.status, 200, "{}", body_text(&created));

    app.db_for_tests().forbid_writes("primary-1:9000".into());

    let resp = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(2),
        text: "bye".into(),
    }));
    assert_eq!(resp.status, 421, "{}", body_text(&resp));
    // Byte-exact (error-suite T8): reconstructed from app.rs's own format
    // args (the primary address the test just configured) via the same
    // `{"error": ...}` envelope decode the auth-401 tests use.
    assert_eq!(
        error_text(&resp),
        "this node is a read-only follower — writes go to the primary at primary-1:9000; retry \
         there (the request was not committed)"
    );

    // A read route still answers 200 — the write gate never touches reads.
    let get = app.handle(Request::new(Method::Get, "/notes/1"));
    assert_eq!(get.status, 200);
    assert_eq!(body_text(&get), "\"hi\"");
}

/// M2 sub-project 0b task 3: `TxError::Verifying` maps to 503, naming the
/// unreached witness rather than a primary. Unlike `NotPrimary`, this node
/// does not know whether a primary exists elsewhere — it may still be the
/// legitimate one — so there is nothing honest to name; reads are
/// unaffected by the gate, same as `NotPrimary`.
#[test]
fn a_verifying_node_refuses_writes_with_503_and_names_the_unreached_witnesses() {
    const SEED: u64 = 0x9012_0007;
    let (_sim, mut app) = quiet_app(SEED);
    let created = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(1),
        text: "hi".into(),
    }));
    assert_eq!(created.status, 200, "{}", body_text(&created));

    app.db_for_tests()
        .verify_writes(vec!["127.0.0.1:7001".into()]);

    let resp = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(2),
        text: "bye".into(),
    }));
    assert_eq!(resp.status, 503, "{}", body_text(&resp));
    assert_eq!(
        error_text(&resp),
        "this node is not accepting writes yet: it was a primary before restarting and has \
         not confirmed that its follower 127.0.0.1:7001 was never promoted — reads are being \
         served normally, and writes resume automatically once that node answers; if it is \
         gone for good, see GUIDE §10's witness-set remedy"
    );

    // A read route still answers 200 — the write gate never touches reads.
    let get = app.handle(Request::new(Method::Get, "/notes/1"));
    assert_eq!(get.status, 200);
    assert_eq!(body_text(&get), "\"hi\"");
}

/// The plural rendering (hard rule 5: both renderings are pinned byte-exact,
/// not just the singular one the brief quotes verbatim): "its follower X"
/// becomes "its followers X, Y" once more than one witness is unreached.
#[test]
fn a_verifying_node_pluralizes_the_503_body_for_multiple_unreached_witnesses() {
    const SEED: u64 = 0x9012_0008;
    let (_sim, mut app) = quiet_app(SEED);

    app.db_for_tests().verify_writes(vec![
        "127.0.0.1:7001".to_string(),
        "127.0.0.1:7002".to_string(),
    ]);

    let resp = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(1),
        text: "hi".into(),
    }));
    assert_eq!(resp.status, 503, "{}", body_text(&resp));
    assert_eq!(
        error_text(&resp),
        "this node is not accepting writes yet: it was a primary before restarting and has \
         not confirmed that its followers 127.0.0.1:7001, 127.0.0.1:7002 were never promoted \
         — reads are being served normally, and writes resume automatically once those nodes \
         answer; if they are gone for good, see GUIDE §10's witness-set remedy"
    );
}

/// The bounded rendering (M2 sub-project 0b task 5, O-6). The witness SET is
/// unbounded by design — spec §5 rules out automatic eviction, because a
/// witness that could have been promoted must never be silently dropped — and
/// a peer that reconnects from changing ephemeral ports (exactly the edge
/// harness's shape) grows it without limit. Every address in it otherwise
/// lands in this body at up to 300 bytes each, on every refused write. The
/// list is bounded here rather than at record time: truncating the SET would
/// cost safety (an unlisted witness is an unprobed one), truncating the
/// SENTENCE costs nothing — the gate still waits for every witness, and the
/// boot gate's deadline notice still names the unresolved ones with reasons.
#[test]
fn a_verifying_node_bounds_the_witness_list_it_renders_in_the_503_body() {
    const SEED: u64 = 0x9012_0009;
    let (_sim, mut app) = quiet_app(SEED);

    let witnesses: Vec<String> = (1..=13).map(|i| format!("10.0.0.{i}:7001")).collect();
    app.db_for_tests().verify_writes(witnesses);

    let resp = app.handle(Request::new(Method::Post, "/notes").json(&CreateNote {
        id: Id::from_raw(1),
        text: "hi".into(),
    }));
    assert_eq!(resp.status, 503, "{}", body_text(&resp));
    assert_eq!(
        error_text(&resp),
        "this node is not accepting writes yet: it was a primary before restarting and has \
         not confirmed that its followers 10.0.0.1:7001, 10.0.0.2:7001, 10.0.0.3:7001, \
         10.0.0.4:7001, 10.0.0.5:7001, 10.0.0.6:7001, 10.0.0.7:7001, 10.0.0.8:7001, \
         10.0.0.9:7001, 10.0.0.10:7001, and 3 more were never promoted — reads are being \
         served normally, and writes resume automatically once those nodes answer; if they \
         are gone for good, see GUIDE §10's witness-set remedy"
    );
}

#[test]
fn sessions_login_auth_logout() {
    let (_sim, mut app) = quiet_app(0x47C);

    // No session: auth routes are 401 with instructions.
    let denied = app.handle(Request::new(Method::Get, "/me"));
    assert_eq!(denied.status, 401);
    assert_eq!(
        error_text(&denied),
        "authentication required — send \"Authorization: Bearer <token>\" or the \
         charpente_session cookie"
    );

    // Login mints a token.
    let login = app.handle(Request::new(Method::Post, "/login").json(&"user-42"));
    assert_eq!(login.status, 200);
    let token: String = serde_json::from_slice(&login.body).unwrap();
    assert_eq!(token.len(), 64, "32 entropy bytes hex-encoded");

    // Bearer works; so does the cookie.
    let me = app.handle(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(me.status, 200);
    assert_eq!(body_text(&me), "\"user-42\"");
    let me = app.handle(
        Request::new(Method::Get, "/me")
            .header("Cookie", format!("theme=dark; charpente_session={token}")),
    );
    assert_eq!(me.status, 200);

    // A bad token is 401; logout revokes; the old token stops working.
    let bad = app.handle(Request::new(Method::Get, "/me").header("Authorization", "Bearer nope"));
    assert_eq!(bad.status, 401);
    let out = app.handle(
        Request::new(Method::Post, "/logout").header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(out.status, 200);
    let after = app.handle(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(after.status, 401, "revoked session must not authenticate");
}

#[test]
fn sessions_survive_recovery() {
    let sim = Sim::with_faults(0x47D, FaultConfig::none());
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(note_routes());
    let login = app.handle(Request::new(Method::Post, "/login").json(&"user-9"));
    let token: String = serde_json::from_slice(&login.body).unwrap();

    sim.restart(); // crash with everything open; the WAL replays the login
    drop(app);
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(note_routes());
    let me = app.handle(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(me.status, 200, "the session row is inside the commit point");
}

#[test]
fn session_token_is_hashed_at_rest_and_expires() {
    let sim = Sim::with_faults(0x005E_5510, FaultConfig::none());
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig {
            session_ttl: 1_000,
            ..AppConfig::default()
        },
    )
    .unwrap()
    .mount(note_routes());

    // 1. Login at now=0 mints a raw token.
    let login = app.handle_at(
        Request::new(Method::Post, "/login").json(&"alice"),
        WallTime::UNIX_EPOCH,
    );
    assert_eq!(login.status, 200, "{}", body_text(&login));
    let token: String = serde_json::from_slice(&login.body).unwrap();

    // 2. The stored row carries the hash, never the raw token.
    let snap = app.db().snapshot().unwrap();
    let hash = hash_token(&token);
    let rows = Session::by_token_hash(&snap, &hash).unwrap();
    assert_eq!(rows.len(), 1, "exactly one session row");
    assert_eq!(rows[0].token_hash, hash);
    assert_ne!(
        rows[0].token_hash, token,
        "the raw token must never be stored"
    );

    // 3. Still valid well inside the 1µs TTL.
    let me = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token}")),
        WallTime::from_nanos(500),
    );
    assert_eq!(me.status, 200, "{}", body_text(&me));
    assert_eq!(body_text(&me), "\"alice\"");

    // 4. Past expiry: a distinct 401, not the generic unrecognized-credential one.
    let expired = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token}")),
        WallTime::from_nanos(2_000),
    );
    assert_eq!(expired.status, 401, "{}", body_text(&expired));
    assert_eq!(error_text(&expired), "session expired — log in again");
}

#[test]
fn api_key_mints_prefixed_hashes_at_rest_and_revokes() {
    let (_sim, mut app) = key_app(0x47E);

    // Login as alice.
    let login = app.handle(Request::new(Method::Post, "/login").json(&"alice"));
    assert_eq!(login.status, 200, "{}", body_text(&login));
    let token: String = serde_json::from_slice(&login.body).unwrap();

    // 1. Mint an API key; the raw key is "ck_" + 64 hex chars.
    let minted = app.handle(
        Request::new(Method::Post, "/keys").header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(minted.status, 200, "{}", body_text(&minted));
    let raw_key: String = serde_json::from_slice(&minted.body).unwrap();
    assert!(raw_key.starts_with("ck_"), "{raw_key}");
    assert_eq!(raw_key.len(), "ck_".len() + 64);

    // 2. The stored row carries hash_token(raw_key), never the raw key.
    let snap = app.db().snapshot().unwrap();
    let hash = hash_token(&raw_key);
    let rows = ApiKey::by_key_hash(&snap, &hash).unwrap();
    assert_eq!(rows.len(), 1, "exactly one api key row");
    assert_eq!(rows[0].key_hash, hash);
    assert_ne!(
        rows[0].key_hash, raw_key,
        "the raw key must never be stored"
    );
    assert_eq!(rows[0].subject, "alice");
    let key_id = rows[0].id;

    // 3. Bearer resolution against the ladder is covered end to end by
    //    resolution_ladder_matrix (auth T4) — this test only proves the
    //    row + mint shape.

    // 4. Revoke: DELETE removes it from the table (revoke-as-delete).
    let revoked = app.handle(
        Request::new(Method::Delete, format!("/keys/{}", key_id.raw()))
            .header("Authorization", format!("Bearer {token}")),
    );
    assert_eq!(revoked.status, 200, "{}", body_text(&revoked));
    let after = ApiKey::by_key_hash(&app.db().snapshot().unwrap(), &hash).unwrap();
    assert!(after.is_empty(), "revoked key must not remain in the table");
}

/// The resolution ladder (auth T4, spec §2), end to end over one app: every
/// row of the matrix, exact status + exact 401 text where rejected. `now`
/// advances monotonically across rows so the 1µs session TTL's expiry
/// boundary (row 3) never leaks into a later row's "valid" assertions.
#[test]
fn resolution_ladder_matrix() {
    let sim = Sim::with_faults(0x4444_0001, FaultConfig::none());
    let mut app = App::open(
        Box::new(sim.disk()),
        Schema::new(),
        Box::new(sim.entropy()),
        AppConfig {
            session_ttl: 1_000,
            ..AppConfig::default()
        },
    )
    .unwrap()
    .mount(key_routes());

    const NO_CREDENTIAL: &str = "authentication required — send \"Authorization: Bearer \
                                  <token>\" or the charpente_session cookie";
    const UNRECOGNIZED: &str = "unrecognized credential — it may have been revoked; obtain a \
                                 new one";
    const EXPIRED: &str = "session expired — log in again";

    // 1. No header at all.
    let denied = app.handle_at(Request::new(Method::Get, "/me"), WallTime::UNIX_EPOCH);
    assert_eq!(denied.status, 401, "{}", body_text(&denied));
    assert_eq!(error_text(&denied), NO_CREDENTIAL);

    // 2. Bearer, valid session.
    let login_alice = app.handle_at(
        Request::new(Method::Post, "/login").json(&"alice"),
        WallTime::UNIX_EPOCH,
    );
    let token_alice: String = serde_json::from_slice(&login_alice.body).unwrap();
    let ok = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token_alice}")),
        WallTime::from_nanos(500),
    );
    assert_eq!(ok.status, 200, "{}", body_text(&ok));
    assert_eq!(body_text(&ok), "\"alice\"");

    // 3. Bearer, expired session (now past the 1_000ns TTL).
    let expired = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {token_alice}")),
        WallTime::from_nanos(2_000),
    );
    assert_eq!(expired.status, 401, "{}", body_text(&expired));
    assert_eq!(error_text(&expired), EXPIRED);

    // 4. Bearer, valid API key.
    let login_bob = app.handle_at(
        Request::new(Method::Post, "/login").json(&"bob"),
        WallTime::from_nanos(2_000),
    );
    let token_bob: String = serde_json::from_slice(&login_bob.body).unwrap();
    let minted = app.handle_at(
        Request::new(Method::Post, "/keys").header("Authorization", format!("Bearer {token_bob}")),
        WallTime::from_nanos(2_000),
    );
    assert_eq!(minted.status, 200, "{}", body_text(&minted));
    let raw_key_bob: String = serde_json::from_slice(&minted.body).unwrap();
    let key_ok = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {raw_key_bob}")),
        WallTime::from_nanos(2_500),
    );
    assert_eq!(key_ok.status, 200, "{}", body_text(&key_ok));
    assert_eq!(body_text(&key_ok), "\"bob\"");

    // 5. Bearer, revoked API key.
    let key_hash = hash_token(&raw_key_bob);
    let key_id = ApiKey::by_key_hash(&app.db().snapshot().unwrap(), &key_hash)
        .unwrap()
        .into_iter()
        .next()
        .expect("api key row exists")
        .id;
    let revoked = app.handle_at(
        Request::new(Method::Delete, format!("/keys/{}", key_id.raw()))
            .header("Authorization", format!("Bearer {token_bob}")),
        WallTime::from_nanos(2_500),
    );
    assert_eq!(revoked.status, 200, "{}", body_text(&revoked));
    let after_revoke = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {raw_key_bob}")),
        WallTime::from_nanos(2_600),
    );
    assert_eq!(after_revoke.status, 401, "{}", body_text(&after_revoke));
    assert_eq!(error_text(&after_revoke), UNRECOGNIZED);

    // 6. Bearer, garbage.
    let garbage = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", "Bearer nope"),
        WallTime::from_nanos(2_600),
    );
    assert_eq!(garbage.status, 401, "{}", body_text(&garbage));
    assert_eq!(error_text(&garbage), UNRECOGNIZED);

    // 7. Cookie, valid session.
    let login_carol = app.handle_at(
        Request::new(Method::Post, "/login").json(&"carol"),
        WallTime::from_nanos(2_600),
    );
    let token_carol: String = serde_json::from_slice(&login_carol.body).unwrap();
    let cookie_ok = app.handle_at(
        Request::new(Method::Get, "/me")
            .header("Cookie", format!("charpente_session={token_carol}")),
        WallTime::from_nanos(2_700),
    );
    assert_eq!(cookie_ok.status, 200, "{}", body_text(&cookie_ok));
    assert_eq!(body_text(&cookie_ok), "\"carol\"");

    // 8. Bearer, two dots (JWT-shaped), no OIDC configured — judged as a
    //    JWT, never falls through to hash lookup.
    let jwt_shaped = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", "Bearer a.b.c"),
        WallTime::from_nanos(2_700),
    );
    assert_eq!(jwt_shaped.status, 401, "{}", body_text(&jwt_shaped));
    assert_eq!(error_text(&jwt_shaped), UNRECOGNIZED);

    // 9. A garbage bearer presented to a route that does NOT require auth
    //    (`/login` has no `auth` attribute) is still resolved — and
    //    rejected — because `build_ctx` runs the ladder unconditionally
    //    before checking `auth_required` (review-flagged coverage gap:
    //    pins the presented-but-invalid-on-open-route posture T4 landed).
    let garbage_open_route = app.handle_at(
        Request::new(Method::Post, "/login")
            .header("Authorization", "Bearer garbage-not-two-dots")
            .json(&"eve"),
        WallTime::from_nanos(2_700),
    );
    assert_eq!(
        garbage_open_route.status,
        401,
        "{}",
        body_text(&garbage_open_route)
    );
    assert_eq!(error_text(&garbage_open_route), UNRECOGNIZED);
}

// ---------------------------------------------------- OIDC (auth T5)

/// A fixed RSA-2048 test keypair, generated ONCE with `openssl genrsa` and
/// checked in as its two 1024-bit primes — never generated at test runtime
/// (the deny-list forbids ambient OS entropy; `RsaPrivateKey::from_p_q`
/// rebuilds `n`/`d` deterministically from these, and `.sign(...)` below
/// uses RustCrypto's no-RNG PKCS1v15 path, so every minted token is
/// byte-reproducible).
const TEST_RSA_P: &[u8] = &[
    0xee, 0x28, 0xc5, 0xb6, 0x51, 0xe4, 0x61, 0xc6, 0x53, 0xd5, 0x9a, 0xe4, 0x22, 0x85, 0xa9, 0x52,
    0x2a, 0x43, 0xf7, 0xac, 0x85, 0x04, 0xfd, 0xb5, 0x1c, 0xa7, 0x30, 0x98, 0xc8, 0xf2, 0x5d, 0x71,
    0x58, 0xa5, 0x3f, 0x3a, 0xf8, 0x1f, 0xb1, 0xec, 0x68, 0xc7, 0xd4, 0x72, 0x6e, 0xc6, 0xad, 0xe1,
    0xf1, 0xc1, 0xe3, 0x70, 0xd0, 0x94, 0xca, 0x01, 0x7a, 0x2d, 0x0e, 0xc0, 0x0f, 0xa8, 0x61, 0xe8,
    0xc4, 0x06, 0x87, 0x9a, 0xaa, 0xf9, 0x78, 0xc5, 0x88, 0xd2, 0xba, 0x4d, 0x96, 0x3f, 0x05, 0x56,
    0x18, 0x64, 0xf8, 0x95, 0x42, 0x8d, 0x9c, 0xed, 0x6c, 0xbb, 0x0a, 0xb3, 0x95, 0xc3, 0x6e, 0x33,
    0xe9, 0xd5, 0x4c, 0x3a, 0x6b, 0x05, 0x6d, 0x8d, 0x15, 0x8d, 0xe1, 0x0e, 0x11, 0x21, 0x2f, 0x0e,
    0x16, 0x5a, 0x5f, 0xdc, 0xed, 0x2c, 0xa8, 0x2c, 0x37, 0x88, 0x5f, 0xea, 0xdd, 0x71, 0x73, 0x35,
];
const TEST_RSA_Q: &[u8] = &[
    0xc0, 0xab, 0x74, 0x12, 0x0a, 0x2d, 0xb5, 0xb0, 0x20, 0x84, 0x33, 0x8f, 0xf2, 0x85, 0xef, 0xac,
    0x2e, 0xeb, 0x07, 0x7b, 0x01, 0xcb, 0x66, 0x97, 0x63, 0x87, 0x1c, 0x3e, 0x0d, 0x41, 0xd5, 0xde,
    0x66, 0x63, 0x95, 0xe6, 0x9a, 0xd5, 0x4f, 0xc0, 0xd3, 0x0c, 0x8e, 0x27, 0xfd, 0x19, 0x5f, 0xc4,
    0x5a, 0xb6, 0x41, 0xd5, 0xdc, 0xee, 0x9c, 0xcb, 0x7c, 0x73, 0x80, 0x2f, 0x0f, 0xf6, 0xfe, 0x50,
    0x67, 0xe9, 0x7d, 0x33, 0x2b, 0x26, 0x42, 0x63, 0x64, 0xb3, 0xdd, 0xa8, 0x71, 0xcc, 0xdf, 0xce,
    0xac, 0xac, 0x75, 0x56, 0xf4, 0xc2, 0xc5, 0x6e, 0x22, 0x09, 0x14, 0x9f, 0x24, 0x28, 0x9f, 0xb4,
    0x04, 0x85, 0x98, 0xab, 0xdb, 0x3d, 0x6f, 0xd4, 0x8e, 0x64, 0x32, 0x7c, 0x5f, 0x93, 0x5f, 0x8b,
    0xa0, 0x93, 0xb9, 0xd8, 0xe5, 0x6f, 0x77, 0xdb, 0x86, 0x07, 0xc0, 0xbf, 0x79, 0xbf, 0x97, 0xf3,
];
const TEST_KID: &str = "test-key-1";
const OIDC_ISSUER: &str = "https://idp.test";
const OIDC_AUDIENCE: &str = "charpente";
/// An arbitrary fixed instant (nanos) used as `now` throughout — far enough
/// from zero that `exp`/`nbf` offsets in both directions never underflow.
const OIDC_NOW: u64 = 1_700_000_000_000_000_000;

fn test_rsa_keypair() -> (RsaPrivateKey, RsaPublicKey) {
    let p = BigUint::from_bytes_be(TEST_RSA_P);
    let q = BigUint::from_bytes_be(TEST_RSA_Q);
    let e = BigUint::from(65537u32);
    let private = RsaPrivateKey::from_p_q(p, q, e).expect("fixed test primes are valid");
    let public = RsaPublicKey::from(&private);
    (private, public)
}

fn test_jwks_json(public: &RsaPublicKey) -> String {
    let n = Base64UrlUnpadded::encode_string(&public.n().to_bytes_be());
    let e = Base64UrlUnpadded::encode_string(&public.e().to_bytes_be());
    serde_json::json!({"keys": [{"kty": "RSA", "kid": TEST_KID, "n": n, "e": e}]}).to_string()
}

/// Signs `header_json`.`payload_json` with the fixed test private key —
/// RustCrypto's no-RNG PKCS1v15 `sign` path (never `sign_with_rng`), so
/// minting is deterministic and reproducible byte-for-byte.
fn mint_jwt(
    private: &RsaPrivateKey,
    header_json: &serde_json::Value,
    payload: &serde_json::Value,
) -> String {
    let header_b64 = Base64UrlUnpadded::encode_string(header_json.to_string().as_bytes());
    let payload_b64 = Base64UrlUnpadded::encode_string(payload.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let digest = Sha256::digest(signing_input.as_bytes());
    let sig = private
        .sign(Pkcs1v15Sign::new::<Sha256>(), &digest)
        .expect("no-rng PKCS1v15 sign");
    let sig_b64 = Base64UrlUnpadded::encode_string(&sig);
    format!("{header_b64}.{payload_b64}.{sig_b64}")
}

fn rs256_header() -> serde_json::Value {
    serde_json::json!({"alg": "RS256", "typ": "JWT", "kid": TEST_KID})
}

fn valid_claims() -> serde_json::Value {
    let now_secs = OIDC_NOW / 1_000_000_000;
    serde_json::json!({
        "iss": OIDC_ISSUER,
        "aud": OIDC_AUDIENCE,
        "sub": "bob",
        "exp": now_secs + 3600,
        "nbf": now_secs - 60,
    })
}

fn oidc_app(seed: u64, public: &RsaPublicKey) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(note_routes())
    .with_oidc(OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: test_jwks_json(public),
    });
    (sim, app)
}

/// The OIDC claim matrix (spec §3), each check violated in isolation → its
/// named 401, byte-exact; the valid token accepted end to end.
#[test]
fn oidc_claim_matrix() {
    const BAD_SIGNATURE: &str = "OIDC token signature does not verify against any configured \
                                  JWKS key — the token was not issued by a trusted key; obtain \
                                  a new one";
    const EXPIRED: &str = "OIDC token expired — its \"exp\" claim is in the past; obtain a new \
                            one";
    const NOT_YET_VALID: &str = "OIDC token is not yet valid — its \"nbf\" claim is in the \
                                  future; wait or mint a fresh token";

    let (private, public) = test_rsa_keypair();

    // 1. Valid token: iss/aud/exp/nbf all ok, sub "bob".
    let valid_jwt = mint_jwt(&private, &rs256_header(), &valid_claims());
    let verifier = charpente::auth::OidcVerifier::from_config(OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: test_jwks_json(&public),
    })
    .unwrap();
    assert_eq!(
        verifier
            .verify(&valid_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap(),
        "bob"
    );

    // 2. Bad signature: flip the first byte of the decoded signature.
    let mut segments = valid_jwt.split('.');
    let (h, p, s) = (
        segments.next().unwrap(),
        segments.next().unwrap(),
        segments.next().unwrap(),
    );
    let mut sig_bytes = Base64UrlUnpadded::decode_vec(s).unwrap();
    sig_bytes[0] ^= 0xff;
    let tampered_jwt = format!("{h}.{p}.{}", Base64UrlUnpadded::encode_string(&sig_bytes));
    assert_eq!(
        verifier
            .verify(&tampered_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        BAD_SIGNATURE
    );

    // 3. exp in the past.
    let now_secs = OIDC_NOW / 1_000_000_000;
    let mut expired_claims = valid_claims();
    expired_claims["exp"] = serde_json::json!(now_secs - 3600);
    let expired_jwt = mint_jwt(&private, &rs256_header(), &expired_claims);
    assert_eq!(
        verifier
            .verify(&expired_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        EXPIRED
    );

    // 4. nbf in the future.
    let mut not_yet_claims = valid_claims();
    not_yet_claims["exp"] = serde_json::json!(now_secs + 7200);
    not_yet_claims["nbf"] = serde_json::json!(now_secs + 3600);
    let not_yet_jwt = mint_jwt(&private, &rs256_header(), &not_yet_claims);
    assert_eq!(
        verifier
            .verify(&not_yet_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        NOT_YET_VALID
    );

    // 5. Wrong issuer — names got vs configured.
    let mut wrong_iss_claims = valid_claims();
    wrong_iss_claims["iss"] = serde_json::json!("https://wrong.example");
    let wrong_iss_jwt = mint_jwt(&private, &rs256_header(), &wrong_iss_claims);
    assert_eq!(
        verifier
            .verify(&wrong_iss_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        format!(
            "OIDC token has issuer \"https://wrong.example\" but this server is configured \
             for issuer \"{OIDC_ISSUER}\" — mint the token against the configured issuer or \
             fix OidcConfig::issuer"
        )
    );

    // 6. Wrong audience — names got vs configured.
    let mut wrong_aud_claims = valid_claims();
    wrong_aud_claims["aud"] = serde_json::json!("someone-else");
    let wrong_aud_jwt = mint_jwt(&private, &rs256_header(), &wrong_aud_claims);
    assert_eq!(
        verifier
            .verify(&wrong_aud_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        format!(
            "OIDC token has audience \"someone-else\" but this server is configured for \
             audience \"{OIDC_AUDIENCE}\" — mint the token for the configured audience or fix \
             OidcConfig::audience"
        )
    );

    // 7. alg "HS256" in the header — unsupported-alg, never reaches the
    //    (bogus) signature check.
    let hs256_header = serde_json::json!({"alg": "HS256", "typ": "JWT", "kid": TEST_KID});
    let hs256_jwt = mint_jwt(&private, &hs256_header, &valid_claims());
    assert_eq!(
        verifier
            .verify(&hs256_jwt, WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        "unsupported OIDC token alg \"HS256\" — only \"RS256\" is verified; mint the token \
         with an RS256-signed key"
    );

    // 8. Not three segments.
    assert_eq!(
        verifier
            .verify("not.enough", WallTime::from_nanos(OIDC_NOW))
            .unwrap_err()
            .to_string(),
        "malformed OIDC token — expected \"header.payload.signature\" (three dot-separated \
         segments); got 2 segment(s)"
    );

    // 9. End to end: GET /me with the valid JWT bearer on an
    //    App::with_oidc app → 200 "bob".
    let (_sim, mut app) = oidc_app(0x0D1C_0001, &public);
    let ok = app.handle_at(
        Request::new(Method::Get, "/me").header("Authorization", format!("Bearer {valid_jwt}")),
        WallTime::from_nanos(OIDC_NOW),
    );
    assert_eq!(ok.status, 200, "{}", body_text(&ok));
    assert_eq!(body_text(&ok), "\"bob\"");

    // 10. The OIDC rung is scoped to the Authorization bearer header ONLY
    //     (spec §2 rung 1): a cookie value with two dots, even with a
    //     verifier mounted, always goes down the hash path — never
    //     OIDC-verified — so it lands on the unrecognized-credential 401.
    let cookie_two_dots = app.handle_at(
        Request::new(Method::Get, "/me").header("Cookie", "charpente_session=a.b.c"),
        WallTime::from_nanos(OIDC_NOW),
    );
    assert_eq!(
        cookie_two_dots.status,
        401,
        "{}",
        body_text(&cookie_two_dots)
    );
    assert_eq!(
        error_text(&cookie_two_dots),
        "unrecognized credential — it may have been revoked; obtain a new one"
    );
}

#[test]
fn oidc_config_errors_are_named_at_mount() {
    let bad_json = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: "not json".into(),
    };
    let err = charpente::auth::OidcVerifier::from_config(bad_json).unwrap_err();
    let OidcConfigError::MalformedJwks(_) = &err else {
        panic!("expected MalformedJwks, got {err:?}");
    };
    assert!(
        err.to_string()
            .starts_with("OidcConfig::jwks_json is not valid JSON: "),
        "{err}"
    );

    let no_keys = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: serde_json::json!({"keys": []}).to_string(),
    };
    let err = charpente::auth::OidcVerifier::from_config(no_keys).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OidcConfig::jwks_json has no keys — the \"keys\" array is empty; add at least one \
         RSA key"
    );

    let non_rsa = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: serde_json::json!({"keys": [{"kty": "EC", "kid": "k1", "n": "x", "e": "y"}]})
            .to_string(),
    };
    let err = charpente::auth::OidcVerifier::from_config(non_rsa).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OIDC JWKS key k1 has kty \"EC\" — only \"RSA\" is supported in v1; remove non-RSA \
         keys from the JWKS"
    );

    let bad_alg = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: serde_json::json!({
            "keys": [{"kty": "RSA", "kid": "k1", "alg": "RS384", "n": "x", "e": "y"}]
        })
        .to_string(),
    };
    let err = charpente::auth::OidcVerifier::from_config(bad_alg).unwrap_err();
    assert_eq!(
        err.to_string(),
        "OIDC JWKS key k1 has alg \"RS384\" — only \"RS256\" is supported; fix or remove the \
         key's \"alg\" field"
    );

    let bad_n = OidcConfig {
        issuer: OIDC_ISSUER.into(),
        audience: OIDC_AUDIENCE.into(),
        jwks_json: serde_json::json!({
            "keys": [{"kty": "RSA", "kid": "k1", "n": "not-base64url!!", "e": "AQAB"}]
        })
        .to_string(),
    };
    let err = charpente::auth::OidcVerifier::from_config(bad_n).unwrap_err();
    assert!(
        err.to_string()
            .starts_with("OIDC JWKS key k1 is invalid: modulus \"n\" is not valid base64url: "),
        "{err}"
    );
}

#[test]
fn one_credential_mint_per_request() {
    let (_sim, mut app) = key_app(0x47F);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        app.handle(Request::new(Method::Post, "/double-mint"))
    }));
    let payload = match result {
        Ok(_) => panic!("minting two credentials in one request must panic"),
        Err(payload) => payload,
    };
    let message = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
        .expect("panic payload should carry the message string");
    assert!(
        message.contains("one credential mint per request"),
        "{message}"
    );
}

#[test]
fn handler_api_errors_map_to_statuses() {
    let (_sim, mut app) = quiet_app(0x47E);
    let resp = app.handle(Request::new(Method::Get, "/notes/12345"));
    assert_eq!(resp.status, 404, "handler NotFound becomes 404");
}

#[test]
fn routes_macro_collects_descriptors() {
    let all = note_routes();
    assert_eq!(all.len(), 5);
    assert!(all.iter().any(|r| r.pattern == "/me" && r.auth));
    assert!(all.iter().any(|r| r.pattern == "/notes/:id" && !r.auth));
}

// ------------------------------------- success status and typed conflict (F1)

/// Why a note is refused: a unit variant and a struct variant, so the 409
/// body pins both of serde's external enum shapes.
#[derive(WireDerive, Serialize, Deserialize, Debug)]
enum Locked {
    Locked,
    Held { by: String },
}

#[route(PUT "/notes/:id", public, status = 201)]
fn put_note(tx: &mut Tx, id: Id<Note>, text: String) -> Result<Id<Note>, ApiError> {
    tx.put(&Note { id, owner: 0, text });
    Ok(id)
}

/// Copies note `id` to `to`. It puts the copy BEFORE it reads the source's
/// lock, so a refusal that committed anything would leave the copy behind.
/// A source reading "locked" refuses with the unit variant, and one reading
/// "held by <who>" with the struct variant.
#[route(POST "/notes/:id/copies/:to", public, status = 202)]
fn copy_note(tx: &mut Tx, id: Id<Note>, to: Id<Note>) -> Result<Id<Note>, Conflict<Locked>> {
    let note = tx.get(id)?.ok_or(Conflict::Api(ApiError::NotFound))?;
    tx.put(&Note {
        id: to,
        owner: note.owner,
        text: note.text.clone(),
    });
    if note.text == "locked" {
        return Err(Conflict::Refused(Locked::Locked));
    }
    if let Some(by) = note.text.strip_prefix("held by ") {
        return Err(Conflict::Refused(Locked::Held { by: by.to_string() }));
    }
    Ok(to)
}

/// A read that fails: `?` on an `io::Error` in a conflict route's handler.
#[route(GET "/notes/:id/unreadable", public)]
fn unreadable_note(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, Conflict<Locked>> {
    let _ = tx;
    let read: io::Result<Note> = Err(io::Error::other("note unreadable: its page failed"));
    read?;
    Ok(id)
}

/// A read that can conflict (spec §4: a GET's conflict is judged like any
/// other): a held note's text is refused with who holds it.
#[route(GET "/notes/:id/text", public)]
fn note_text(tx: &mut Tx, id: Id<Note>) -> Result<String, Conflict<Locked>> {
    let note = tx.get(id)?.ok_or(Conflict::Api(ApiError::NotFound))?;
    match note.text.strip_prefix("held by ") {
        Some(by) => Err(Conflict::Refused(Locked::Held { by: by.to_string() })),
        None => Ok(note.text),
    }
}

fn conflict_routes() -> Vec<Route> {
    routes![put_note, copy_note, unreadable_note, note_text]
}

fn conflict_app(seed: u64) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Note>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(conflict_routes());
    (sim, app)
}

fn stored_note(app: &App, id: u64) -> Option<Note> {
    app.db().snapshot().unwrap().get(Id::from_raw(id)).unwrap()
}

#[test]
fn a_201_route_answers_201_with_its_value() {
    let (_sim, mut app) = conflict_app(0xF1_201);
    let put = app.handle(Request::new(Method::Put, "/notes/7").json(&"hi"));
    assert_eq!(put.status, 201, "{}", body_text(&put));
    assert_eq!(
        body_text(&put),
        r#""7""#,
        "an Id answers as its JSON string"
    );
    assert_eq!(stored_note(&app, 7).map(|n| n.text).as_deref(), Some("hi"));
}

#[test]
fn a_refusal_answers_409_with_exactly_its_conflict() {
    let (_sim, mut app) = conflict_app(0xF1_409);
    for (id, text) in [(1, "locked"), (2, "held by ada")] {
        let put = app.handle(Request::new(Method::Put, format!("/notes/{id}")).json(&text));
        assert_eq!(put.status, 201, "{}", body_text(&put));
    }
    let unit = app.handle(Request::new(Method::Post, "/notes/1/copies/10"));
    assert_eq!(unit.status, 409, "{}", body_text(&unit));
    assert_eq!(body_text(&unit), r#"{"conflict":"Locked"}"#);
    let held = app.handle(Request::new(Method::Post, "/notes/2/copies/20"));
    assert_eq!(held.status, 409, "{}", body_text(&held));
    assert_eq!(body_text(&held), r#"{"conflict":{"Held":{"by":"ada"}}}"#);
    let read = app.handle(Request::new(Method::Get, "/notes/2/text"));
    assert_eq!(read.status, 409, "{}", body_text(&read));
    assert_eq!(body_text(&read), r#"{"conflict":{"Held":{"by":"ada"}}}"#);
    let free = app.handle(Request::new(Method::Get, "/notes/1/text"));
    assert_eq!(free.status, 200, "{}", body_text(&free));
    assert_eq!(body_text(&free), r#""locked""#);
}

#[test]
fn a_refusal_discards_what_the_handler_staged() {
    let (_sim, mut app) = conflict_app(0xF1_D15);
    for (id, text) in [(1, "locked"), (3, "free")] {
        let put = app.handle(Request::new(Method::Put, format!("/notes/{id}")).json(&text));
        assert_eq!(put.status, 201, "{}", body_text(&put));
    }
    let before = app.db().last_applied();

    let refused = app.handle(Request::new(Method::Post, "/notes/1/copies/10"));
    assert_eq!(refused.status, 409, "{}", body_text(&refused));
    assert!(
        stored_note(&app, 10).is_none(),
        "the copy the handler put before refusing must not commit"
    );
    assert_eq!(app.db().last_applied(), before, "a refusal appends nothing");

    // The positive control: the same handler, on a source it may copy,
    // commits its copy and answers its declared 202.
    let copied = app.handle(Request::new(Method::Post, "/notes/3/copies/30"));
    assert_eq!(copied.status, 202, "{}", body_text(&copied));
    assert_eq!(body_text(&copied), r#""30""#);
    assert_eq!(
        stored_note(&app, 30).map(|n| n.text).as_deref(),
        Some("free")
    );
}

#[test]
fn conflict_api_answers_as_api_error() {
    let (_sim, mut app) = conflict_app(0xF1_A91);
    let missing = app.handle(Request::new(Method::Post, "/notes/99/copies/100"));
    assert_eq!(missing.status, 404, "{}", body_text(&missing));
    assert_eq!(body_text(&missing), r#"{"error":"not found"}"#);
    assert!(stored_note(&app, 100).is_none());

    let failed = app.handle(Request::new(Method::Get, "/notes/1/unreadable"));
    assert_eq!(failed.status, 500, "{}", body_text(&failed));
    assert_eq!(error_text(&failed), "note unreadable: its page failed");
}

#[test]
fn describe_lists_a_routes_status_and_its_conflict_type() {
    let (_sim, app) = conflict_app(0xF1_DE5);
    let c = app.describe();
    let route = |name: &str| {
        c.routes
            .iter()
            .find(|r| r.name == name)
            .unwrap_or_else(|| panic!("no route {name}"))
    };
    assert_eq!(route("put_note").status, 201);
    assert_eq!(route("put_note").conflict, None);
    assert_eq!(route("put_note").error, TypeSchema::Ref("ApiError"));
    assert_eq!(route("copy_note").status, 202);
    assert_eq!(route("copy_note").conflict, Some(TypeSchema::Ref("Locked")));
    assert_eq!(route("copy_note").error, TypeSchema::Ref("ApiError"));
    assert_eq!(route("unreadable_note").status, 200);
    assert!(
        c.types.iter().any(|t| t.name == "Locked"),
        "a route's conflict type reaches Contract.types"
    );
    let json = charpente::describe::to_json(&c);
    assert!(json.contains("\"status\": 201,"), "{json}");
    assert!(
        json.contains(
            "\"status\": 202,\n      \"conflict\": {\n        \"Ref\": \"Locked\"\n      },"
        ),
        "{json}"
    );
}

// ---------------------------------------------------- realtime (T4)

#[event(global)]
struct NoteAdded {
    note: WireU64,
}

#[route(SSE "/feed", public)]
fn feed(tx: &mut Tx, ctx: &Ctx, cursor: Option<Cursor>) -> Result<Subscription, ApiError> {
    let _ = (tx, ctx);
    Ok(Subscription::of::<NoteAdded>().cursor(cursor))
}

fn sse_app(seed: u64) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = App::open(
        Box::new(sim.disk()),
        Schema::new(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )
    .unwrap()
    .mount(routes![feed]);
    (sim, app)
}

#[test]
fn cursor_parses_wire_form_and_rejects_garbage() {
    assert_eq!(Cursor::parse("12.34"), Some(Cursor { id: 12, seq: 34 }));
    assert_eq!(Cursor::parse(""), None);
    assert_eq!(Cursor::parse("12"), None);
    assert_eq!(Cursor::parse("12.x"), None);
}

#[test]
fn sse_route_reaches_handler_with_extracted_cursor() {
    let (_sim, mut app) = sse_app(0x9012_0006);

    // The `Last-Event-ID` header wins.
    let handled = app.handle_or_subscribe(
        Request::new(Method::Get, "/feed").header("last-event-id", "5.9"),
        WallTime::UNIX_EPOCH,
    );
    let Handled::Subscribe(sub) = handled else {
        panic!("expected Subscribe from an SSE route")
    };
    assert_eq!(sub.cursor, Some(Cursor { id: 5, seq: 9 }));

    // Same result from the `cursor` query parameter with no header.
    let handled = app.handle_or_subscribe(
        Request::new(Method::Get, "/feed?cursor=5.9"),
        WallTime::UNIX_EPOCH,
    );
    let Handled::Subscribe(sub) = handled else {
        panic!("expected Subscribe from an SSE route")
    };
    assert_eq!(sub.cursor, Some(Cursor { id: 5, seq: 9 }));

    // An unparseable cursor is a 400 naming the contract — the handler never runs.
    let handled = app.handle_or_subscribe(
        Request::new(Method::Get, "/feed").header("last-event-id", "garbage"),
        WallTime::UNIX_EPOCH,
    );
    let Handled::Response(resp) = handled else {
        panic!("expected Response for an unparseable cursor")
    };
    assert_eq!(resp.status, 400);
    assert!(
        body_text(&resp).contains("cursor must be"),
        "{}",
        body_text(&resp)
    );
}

// ---------------------------------------------------- crash property

use std::collections::BTreeMap;
use std::io;

use charpente::{Db, Job};
use charpente_core::io::Entropy;
use charpente_core::job::JobRow;
use charpente_core::log::WalConfig;
use charpente_core::table::{Codec, View};
use charpente_sim::checks::Losses;
use charpente_sim::run_universes_swarm;

#[table(global)]
struct Item {
    id: Id<Item>,
    content: u64,
}

#[derive(WireDerive, Serialize, Deserialize)]
struct PutItem {
    i: WireU64,
}

struct Ping {
    i: u64,
}

impl Codec for Ping {
    fn encode(&self, out: &mut Vec<u8>) {
        self.i.encode(out);
    }
    fn decode(input: &mut &[u8]) -> io::Result<Ping> {
        Ok(Ping {
            i: u64::decode(input)?,
        })
    }
}

impl Job for Ping {
    const NAME: &'static str = "ping";
    const FINGERPRINT: u64 = 0x7E57_0005;
    type Scope = Unscoped;
}

#[route(POST "/items", public)]
fn put_item(tx: &mut Tx, body: PutItem) -> Result<WireU64, ApiError> {
    tx.put(&Item {
        id: Id::from_raw(body.i.0),
        content: body.i.0 * 7,
    });
    tx.enqueue(Ping { i: body.i.0 });
    Ok(body.i)
}

fn crash_app_config() -> AppConfig {
    AppConfig {
        body_cap: 1 << 20,
        db: charpente::DbConfig {
            wal: WalConfig {
                dir: "wal".to_string(),
                segment_bytes: 4096,
            },
            store_path: "tables.redb".to_string(),
            ..charpente::DbConfig::default()
        },
        ..AppConfig::default()
    }
}

fn open_crash_app(sim: &Sim) -> io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Item>(),
        Box::new(sim.entropy()),
        crash_app_config(),
    )?
    .mount(routes![put_item]))
}

/// Requests 0..n each wrote Item{i, 7i} and one ping job — verify exactly.
fn http_state_matches(db: &Db, n: u64) -> Result<(), String> {
    let snap = db.snapshot().map_err(|e| format!("snapshot: {e}"))?;
    let items = snap.scan::<Item>().map_err(|e| format!("scan: {e}"))?;
    if items.len() as u64 != n {
        return Err(format!("{n} requests acked but {} items", items.len()));
    }
    for (i, item) in items.iter().enumerate() {
        if (item.id.raw(), item.content) != (i as u64, i as u64 * 7) {
            return Err(format!(
                "item {i} diverges: {:?}",
                (item.id.raw(), item.content)
            ));
        }
    }
    let jobs = snap.scan::<JobRow>().map_err(|e| format!("jobs: {e}"))?;
    if jobs.len() as u64 != n {
        return Err(format!(
            "dual-write torn over HTTP: {n} acked but {} jobs",
            jobs.len()
        ));
    }
    for (i, job) in jobs.iter().enumerate() {
        let ping =
            Ping::decode(&mut job.payload.as_slice()).map_err(|e| format!("job decode: {e}"))?;
        if (job.id.raw(), job.name.as_str(), ping.i) != (i as u64, "ping", i as u64) {
            return Err(format!(
                "job {i} diverges: id {} {} i={}",
                job.id.raw(),
                job.name,
                ping.i
            ));
        }
    }
    Ok(())
}

// Narrower than the shared 4-family `checks::classify` (vs kernel.rs, which
// uses it directly): this workload breaks and restarts on the FIRST Io
// error, so no second op ever reaches a poisoned WAL or redb's latched
// handle — Poisoned/RedbLatch cannot surface, and recognizing them here
// would only ever LOOSEN this oracle. The reopen-time state checks remain
// the oracle either way. Injected only: the durable-horizon refusal is
// excused where durable corruption fired and nowhere else, which its text
// cannot say, so every open site asks `checks::durable_refusal` first (S3b
// item 0; `boot_through_fallout` does it for the round boots).
fn is_injected(text: &str) -> bool {
    matches!(
        charpente_sim::checks::classify(text),
        charpente_sim::checks::FaultReason::Injected
    )
}

/// How many reopens the final verification gets before the universe gives
/// up. Every attempt either verifies or dies to injected fault fallout, so a
/// larger budget costs time only in universes that would otherwise have
/// concluded nothing. With the rounds aimed, 16 -> 64 took give-ups over ten
/// fresh bases from 258 to 94 for +2.2% CPU (2026-10-01, S5 review I1). Before
/// S5 a failed reopen rebuilt the table store, and 32 cost +24.5%.
const FINAL_ATTEMPTS: u32 = 64;
const _: () = assert!(FINAL_ATTEMPTS == 64);

/// How many boots each round gets before it restarts and moves on
/// (`checks::boot_through_fallout`). A round whose boot fails skips its check
/// and its requests, so this budget is reach: over ten fresh bases at 256
/// universes, booting once left 3,375 rounds unbooted, and 16, 32 and 64 left
/// 407, 159 and 30, for +7.9%, +10.5% and +11.8% CPU (2026-10-01, S5 review
/// I1). More rounds mean more to recover at the end: give-ups went 60 -> 82,
/// 86 and 94, against 170 for the same bases before S5.
const ROUND_BOOT_TRIES: u32 = 64;

/// Judges one open against every write the workload holds durable, keyed by
/// sequence number (request `k`'s record is sequence number `k`): each request
/// a 200 acked, and each record an earlier open recovered, which is history
/// from then on whatever its answer was. `losses.opened` fails the run where a
/// held write was cut and no durable corruption fired. A held write past what
/// the open recovered (`Db::recovered_through`, the reading `Losses` cuts by)
/// is gone, and its absence is excused only where recovery cut its own commit
/// (`Losses::excuse_absence`); the cut numbers leave `held`, for the next
/// timeline to reuse. Returns how many absences it excused.
fn judge_open(
    losses: &mut Losses,
    held: &mut BTreeMap<u64, usize>,
    db: &Db,
    acked: u64,
) -> Result<usize, String> {
    losses.opened(db)?;
    let recovered = db.recovered_through().map_or(0, |s| s + 1);
    let cut = held.split_off(&recovered);
    for (&k, &ack) in &cut {
        if !losses.excuse_absence(ack, format!("Item {k} and its ping job")) {
            return Err(format!(
                "durability violated: {acked} acked over HTTP, {recovered} recovered, and \
                 nothing excuses request {k}'s absence"
            ));
        }
    }
    for k in 0..recovered {
        held.entry(k).or_insert_with(|| {
            losses.acked(db, k, format!("POST /items {k} (recovered at an open)"))
        });
    }
    Ok(cut.len())
}

/// One universe: recover → verify → requests through App::handle (an acked
/// 200 must survive anything) → crash. A 500 whose body is not an injected
/// fault is a real bug and fails the universe. Returns every (status, body)
/// observed, in order, so the determinism test can compare the full response
/// trace across replays of the same seed, not just the durable fingerprint.
fn http_workload_traced(sim: &mut Sim) -> Result<Vec<(u16, Vec<u8>)>, String> {
    let entropy = sim.entropy();
    let mut acked = 0u64;
    let mut responses = Vec::new();
    let mut losses = Losses::new(sim);
    let mut held: BTreeMap<u64, usize> = BTreeMap::new();

    for _round in 0..3 {
        // Sized to redb 4.3.0's disk-op volume per round: DESIGN §1, "countdowns".
        sim.crash_disk_after(44 + entropy.next_u64() % 353);
        let Some(mut app) =
            charpente_sim::checks::boot_through_fallout(sim, ROUND_BOOT_TRIES, is_injected, || {
                open_crash_app(sim)
            })
            .map_err(|e| format!("recovery failed with a non-injected error: {e}"))?
        else {
            // A durable refusal already gave the universe up, by name.
            if sim.gave_up().is_some() {
                return Ok(responses);
            }
            sim.restart();
            continue;
        };
        // A bit_flip/misdirected_write on a WAL frame above the checkpoint
        // horizon is silently cut at recovery, by the WAL convention, so an
        // acked request can be gone: excused per request, and the rounds go
        // on to judge the rest on the new timeline.
        if judge_open(&mut losses, &mut held, app.db(), acked)? > 0 {
            sim.cover("http:cut-excused-at-a-round");
        }
        acked = app.db().last_applied().map_or(0, |s| s + 1);
        // `http_state_matches`'s scan/index calls are disk reads too — an
        // injected `read_error` can trip one even though the snapshot
        // itself opened fine, so its result needs the same
        // classify-and-reopen treatment as everywhere else (not the bare
        // `?` this used to be).
        if let Err(msg) = http_state_matches(app.db(), acked) {
            if !is_injected(&msg) {
                return Err(msg);
            }
            sim.restart();
            continue;
        }
        // A round's recovered state was checked against everything acked.
        sim.cover("http:round-verified");

        for _ in 0..1 + entropy.next_u64() % 8 {
            // Sprinkle guaranteed-no-write requests: they must not consume a seq.
            if entropy.next_u64().is_multiple_of(5) {
                let before = app.db().last_applied();
                let resp = app.handle(Request::new(Method::Get, "/items"));
                responses.push((resp.status, resp.body.clone()));
                if resp.status != 404 && resp.status != 405 {
                    return Err(format!(
                        "GET /items must be unroutable, got {}",
                        resp.status
                    ));
                }
                if app.db().last_applied() != before {
                    return Err("an unrouted request consumed a seq".to_string());
                }
            }
            let resp = app
                .handle(Request::new(Method::Post, "/items").json(&PutItem { i: WireU64(acked) }));
            responses.push((resp.status, resp.body.clone()));
            match resp.status {
                200 => {
                    let ack = losses.acked(app.db(), acked, format!("POST /items {acked}"));
                    held.insert(acked, ack);
                    acked += 1;
                }
                500 => {
                    let text = String::from_utf8_lossy(&resp.body).to_string();
                    if !is_injected(&text) {
                        return Err(format!("non-injected 500: {text}"));
                    }
                    break; // died mid-commit; durable or not, next round decides
                }
                other => return Err(format!("unexpected status {other}")),
            }
            if entropy.next_u64().is_multiple_of(4)
                && let Err(e) = app.db_for_tests().checkpoint()
            {
                if !is_injected(&e.to_string()) {
                    return Err(format!("non-injected checkpoint failure: {e}"));
                }
                break;
            }
        }
        sim.restart();
    }

    // Final verification (step-4 convention): injected-fault failures skip,
    // anything else is real, and a universe in which every attempt was
    // skipped gives up.
    for _attempt in 0..FINAL_ATTEMPTS {
        let app = match open_crash_app(sim) {
            Ok(app) => app,
            Err(e) => {
                let text = e.to_string();
                // No restart clears a durable refusal (S5 re-review R-M2), and
                // only a fired durable-corruption fault excuses one (S3b item 0).
                if charpente_sim::checks::durable_refusal(sim, &text)? {
                    return Ok(responses);
                }
                if !is_injected(&text) {
                    return Err(format!(
                        "final recovery failed with a non-injected error: {e}"
                    ));
                }
                sim.restart();
                continue;
            }
        };
        // Judged as the round loop judges its opens.
        if judge_open(&mut losses, &mut held, app.db(), acked)? > 0 {
            sim.cover("http:cut-excused-at-the-final-recovery");
        }
        let recovered = app.db().last_applied().map_or(0, |s| s + 1);
        acked = recovered;
        match http_state_matches(app.db(), recovered) {
            Ok(()) => return Ok(responses),
            Err(msg) if is_injected(&msg) => {
                sim.restart();
                continue;
            }
            Err(msg) => return Err(msg),
        }
    }
    sim.give_up(
        "the final verification never ran: every one of 64 attempts hit injected faults, so the last \
         round's acked requests were never checked",
        "",
    );
    Ok(responses)
}

fn http_workload(sim: &mut Sim) -> Result<(), String> {
    http_workload_traced(sim).map(|_| ())
}

/// The give-up cap. This base is ambient, so the count moves batch to batch,
/// and the cap is a margin, not a measurement: over 10 fresh batches (16 final
/// attempts) it gave up 10-28 times, mean 17.6, and the cap is twice that
/// maximum, about 7 standard deviations above the mean. It guards drift toward
/// adjudicating nothing, not the budget: with 8 attempts four fixed bases gave
/// up 30-35 times, under it. Re-measured 2026-10-01 for S5 with D1 (`Db::open`
/// no longer discards a store over an IO error; WAL recovery syncs before
/// replay): 10 fresh batches gave up 10-19 times, mean 14.9, sd 3.0, so the cap
/// is 38, 7.7 standard deviations above the mean. Re-measured 2026-10-01 with
/// the round boots aimed and 64 final attempts (S5 review I1): 10 fresh
/// batches gave up 6-14 times, mean 10.0, sd 2.8, so the cap is 28, 6.5
/// standard deviations above the mean (16.0 at S5's parent, same bases).
/// GUIDE §8's Poisson cap on those batches (x = 100 over N = 2,560, n = 256,
/// lambda = 11.8) is 27, under 28 (2026-10-02).
const HTTP_GAVE_UP_CEILING: u64 = 28;

/// The reach floor: rounds whose recovered state was checked against every
/// acked request. A margin, as the cap is: 10 fresh batches (2026-10-01, S5
/// review I1) checked 750-763 rounds, mean 756.3, sd 3.8, and the floor is
/// the mean less 4 standard deviations (GUIDE §8).
const HTTP_ROUND_VERIFIED_FLOOR: u64 = 741;

#[test]
fn http_requests_survive_the_fault_matrix() {
    run_universes_swarm!(
        256,
        http_workload,
        require: [
            "fault:write_error",
            "fault:sync_error",
            "fault:crash",
            "crash:applied",
            "crash:torn",
            "crash:dropped",
            "restart",
            "http:round-verified",
            "boot:booted-after-retry",
        ],
        floor: [("http:round-verified", HTTP_ROUND_VERIFIED_FLOOR)],
        ceiling: [("run:skipped", HTTP_GAVE_UP_CEILING)]
    );
}

/// A universe whose final verification never ran adjudicated nothing about
/// its last round, so it gives up rather than passing (LEDGER 2026-09-30,
/// follow-up 9). Every disk op faults here, so every attempt dies to injected
/// faults.
#[test]
fn a_final_verification_that_never_runs_gives_up_rather_than_passing() {
    // Control: the same seed with no faults reaches a verdict.
    let mut control = Sim::with_faults(0x4770_0901, FaultConfig::none());
    assert_eq!(http_workload(&mut control), Ok(()));
    assert_eq!(
        control.gave_up(),
        None,
        "a fault-free universe reaches a verdict"
    );

    let mut sim = Sim::with_faults(
        0x4770_0901,
        FaultConfig {
            read_error: 1.0,
            write_error: 1.0,
            sync_error: 1.0,
            ..FaultConfig::none()
        },
    );
    assert!(http_workload_traced(&mut sim).is_ok());
    let reason = sim
        .gave_up()
        .expect("a universe whose final verification never ran must give up, not pass");
    assert!(
        reason.contains("the final verification never ran"),
        "and it must be THIS give-up: {reason}"
    );
}

/// Acknowledged requests cut by durable corruption are the sanctioned
/// single-node loss: each one's absence is excused, on the run's record, by the
/// commit recovery cut (`Losses`), and the universe goes on to judge the rest.
/// Until the excuse was keyed by commit, both universes gave up here, having
/// adjudicated nothing past the loss (LEDGER 2026-09-30, follow-up 9). Seed
/// `0x04e7c90b39225fee` meets the cut at a round's recovery (base
/// `0x5300_0009`, universe 136), seed `0x8e1c391d400cb5d4` at the final one
/// (same base, universe 137); the universes are unchanged, since a ledger
/// draws nothing.
#[test]
fn acked_requests_cut_by_durable_corruption_are_excused_and_judged_past() {
    for (seed, arm, cut) in [
        (
            0x04e7_c90b_3922_5fee_u64,
            "http:cut-excused-at-a-round",
            6..=8u64,
        ),
        (
            0x8e1c_391d_400c_b5d4,
            "http:cut-excused-at-the-final-recovery",
            9..=11,
        ),
    ] {
        let mut state = seed;
        let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
        let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
        charpente_sim::sample_extended_fields(seed, &mut cfg);
        let mut sim = Sim::with_faults(seed, cfg);

        let result = http_workload_traced(&mut sim).map(|_| ());

        // The reason: a misdirected write, and the open it names cut the
        // last three acked requests.
        let coverage = sim.coverage();
        assert_eq!(
            coverage.get("fault:misdirected_write"),
            Some(&1),
            "seed {seed:#x}: {coverage:?}"
        );
        assert_eq!(coverage.get(arm), Some(&1), "seed {seed:#x}: {coverage:?}");
        let excused: Vec<(usize, String, u64, String)> = sim
            .excused()
            .into_iter()
            .map(|e| (e.ack, e.label, e.seq, e.missing))
            .collect();
        let want: Vec<(usize, String, u64, String)> = cut
            .map(|k| {
                (
                    k as usize,
                    format!("POST /items {k}"),
                    k,
                    format!("Item {k} and its ping job"),
                )
            })
            .collect();
        assert_eq!(excused, want, "seed {seed:#x}");
        // The outcome: the rest was judged, and held.
        assert_eq!(result, Ok(()), "seed {seed:#x}");
        assert_eq!(
            sim.gave_up(),
            None,
            "seed {seed:#x}: a verdict, not a give-up"
        );
    }
}

/// Corruption at or below the store's durable horizon is a refusal no restart
/// clears, so a round boot that meets it gives the universe up at once under
/// that reason instead of booting again and passing the failure on to the
/// final check (`checks::boot_through_fallout`, S5 review M6). Seed
/// `0x3f2a17e8c2fe469e` (base `0x5E1F_0001`, universe 73), which met the
/// above-horizon cut at the final recovery before the round boots were aimed.
#[test]
fn a_durable_refusal_at_a_round_boot_gives_up_at_once_by_name() {
    const SEED: u64 = 0x3f2a_17e8_c2fe_469e;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    assert!(http_workload_traced(&mut sim).is_ok(), "seed {SEED:#x}");
    assert_eq!(
        sim.coverage().get("boot:durable-refusal"),
        Some(&1),
        "seed {SEED:#x}: {:?}",
        sim.coverage()
    );
    let reason = sim
        .gave_up()
        .unwrap_or_else(|| panic!("seed {SEED:#x}: a durable refusal must give up, not pass"));
    let detail = sim.gave_up_detail().unwrap_or_default();
    assert!(
        reason.contains(
            "the boot was refused: injected corruption reached durable data at or below the \
             store's horizon"
        ) && detail.contains("at-or-below the store's durable horizon"),
        "seed {SEED:#x} must give up for the refusal, carrying its text: {reason}: {detail}"
    );
}

/// A durable refusal at the final recovery ends it at once, by name (S5 re-review
/// R-M2). Seed `0xb8e8b2103fbe283e`, at the batch's base, meets one there. No restart
/// clears it, and the loop used to spend its whole budget on it, then give
/// up as though every attempt had hit an injected fault ("the final verification never ran").
#[test]
fn a_durable_refusal_at_the_final_recovery_ends_it_at_once_by_name() {
    const SEED: u64 = 0xb8e8_b210_3fbe_283e;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    if let Err(e) = http_workload_traced(&mut sim) {
        panic!("seed {SEED:#x}: {e}");
    }
    assert_eq!(
        sim.coverage().get("boot:durable-refusal"),
        Some(&1),
        "seed {SEED:#x}: {:?}",
        sim.coverage()
    );
    let reason = sim
        .gave_up()
        .unwrap_or_else(|| panic!("seed {SEED:#x}: a durable refusal must give up, not pass"));
    assert!(
        reason.starts_with(
            "the boot was refused: injected corruption reached durable data at or below the \
             store's horizon"
        ),
        "seed {SEED:#x} must give up for the refusal, at once: {reason}"
    );
}

#[test]
fn http_replays_identically_for_the_same_seed() {
    let trace = |seed: u64| {
        let mut sim = Sim::new(seed);
        let result = http_workload_traced(&mut sim);
        let responses = result.unwrap_or_else(|e| panic!("seed {seed:#x}: {e}"));
        (responses, sim.durable_fingerprint(), sim.now())
    };
    for seed in [0x51, 0xFACE_0FF5, 0x1DEA_C0DE_1DEA_C0DE] {
        assert_eq!(trace(seed), trace(seed));
    }
}
