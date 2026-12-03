//! Retry-safe writes, the request path (spec
//! docs/superpowers/specs/2026-11-22-retry-safe-writes-design.md §4.1–§4.3):
//! a write that carries an intent id is looked up in `charpente.intents`
//! inside its own staged transaction, a repeat is answered from the record
//! without running, and a fresh write's reply is recorded in the same
//! transaction as its effects. The kernel's sweep (§4.4) bounds the record:
//! a row lives `INTENT_RETENTION` past the later of its commit and the
//! node's latest open, a process open or a promotion.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use charpente::auth::hash_token;
use charpente::core::intent::{INTENT_RETENTION, IntentReply, IntentRow};
use charpente::http::{
    ApiError, App, AppConfig, Conflict, Ctx, Glue, GlueError, Handled, Method, RawBody, Request,
    Response, Route, RouteGlue, conflict_response,
};
use charpente::kernel::{INTENT_SWEEP_INTERVAL, Kernel, RequestSource, SimSource, Step, Wake};
use charpente::repl::protocol::{Msg, decode, encode};
use charpente::repl::role::Role;
use charpente::repl::{MAX_MESSAGE_BYTES, Repl, ReplConfig};
use charpente::wire::{TypeSchema, Wire, WireU64};
use charpente::{Schema, Tx, View, Wire as WireDerive, route, routes, table};
use charpente_core::db::Refusal;
use charpente_core::io::{Clock, Disk, Entropy, Instant, Net, WallTime};
use charpente_core::table::Id;
use charpente_sim::checks::{
    boot_through_fallout, clock_fallout, clock_reopens_after, is_fault_fallout,
};
use charpente_sim::drive::Drive;
use charpente_sim::rng::{Rng, splitmix64};
use charpente_sim::{FaultConfig, Sim, run_universes_swarm_with};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SEC: u64 = 1_000_000_000;
const MIN: u64 = 60 * SEC;
const HOUR: u64 = 60 * MIN;
/// `INTENT_RETENTION`, in nanoseconds.
const DAY: u64 = INTENT_RETENTION.as_nanos() as u64;

// ------------------------------------------------------------------ app

#[table(global)]
struct Hit {
    id: Id<Hit>,
    tag: u64,
    note: String,
}

/// Puts one new `Hit` (its id is the count so far plus one, so every run
/// that applies adds a row) and answers the count of all hits.
fn put_hit(tx: &mut Tx, tag: u64, note: String) -> Result<u64, ApiError> {
    let n = tx.scan::<Hit>()?.len() as u64 + 1;
    tx.put(&Hit {
        id: Id::from_raw(n),
        tag,
        note,
    });
    Ok(n)
}

#[route(POST "/hits/:id", public)]
fn add_hit(tx: &mut Tx, id: Id<Hit>, note: String) -> Result<WireU64, ApiError> {
    Ok(WireU64(put_hit(tx, id.raw(), note)?))
}

/// A write route whose handler reads and writes nothing.
#[route(POST "/noop", public)]
fn noop(tx: &mut Tx) -> Result<WireU64, ApiError> {
    Ok(WireU64(tx.scan::<Hit>()?.len() as u64))
}

/// Mints a session; the raw token is the reply, the one place it exists.
#[route(POST "/login", public)]
fn login(tx: &mut Tx, subject: String, ctx: &Ctx) -> Result<String, ApiError> {
    Ok(ctx.create_session(tx, subject))
}

/// Mints an API key for the subject the body names: test setup only.
#[route(POST "/keys", public)]
fn mint_key(tx: &mut Tx, subject: String, ctx: &Ctx) -> Result<String, ApiError> {
    Ok(ctx.create_api_key(tx, subject))
}

/// The JSON string of this many `x`s is `BIG_BODY` bytes long.
const BIG_BODY: usize = 70_000;

/// Writes, and answers a reply too large for a record to keep.
#[route(POST "/big", public)]
fn big(tx: &mut Tx) -> Result<String, ApiError> {
    put_hit(tx, 0, "big".to_string())?;
    Ok("x".repeat(BIG_BODY - 2))
}

/// Writes, then refuses: the stage drops the write.
#[route(POST "/fail", public)]
fn fail(tx: &mut Tx) -> Result<WireU64, ApiError> {
    put_hit(tx, 0, "fail".to_string())?;
    Err(ApiError::BadRequest("refused after a write".to_string()))
}

/// Puts one new `Hit` stamped with its transaction's time, so a check can
/// read from the store alone when each write committed.
#[route(POST "/stamped", public)]
fn add_stamped(tx: &mut Tx, note: String) -> Result<WireU64, ApiError> {
    let at = tx.now().as_nanos();
    Ok(WireU64(put_hit(tx, at, note)?))
}

#[route(GET "/hits", public)]
fn count_hits(tx: &mut Tx) -> Result<WireU64, ApiError> {
    Ok(WireU64(tx.scan::<Hit>()?.len() as u64))
}

/// A GET handler that writes: outside the contract (spec §2), so a re-send
/// runs again whatever id it carries.
#[route(GET "/touch", public)]
fn touch(tx: &mut Tx) -> Result<WireU64, ApiError> {
    Ok(WireU64(put_hit(tx, 0, "touch".to_string())?))
}

#[route(POST "/mine/:id", auth)]
fn add_mine(tx: &mut Tx, id: Id<Hit>, ctx: &Ctx) -> Result<String, ApiError> {
    let subject = ctx.principal().expect("auth route").subject().to_string();
    let n = put_hit(tx, id.raw(), subject.clone())?;
    Ok(format!("{subject}:{n}"))
}

/// What `signed` checks a delivery against: the sender signs `SECRET ‖ body`.
const SECRET: &[u8] = b"intents-test-secret";

/// The hex SHA-256 of `SECRET ‖ body`: a delivery's valid `X-Signature`.
/// A test stand-in, not a MAC, and `signed` compares it with `!=`: do not
/// copy either. GUIDE §5's signed-webhook example shows the real check, an
/// HMAC compared with `verify_slice` in constant time.
fn sign(body: &[u8]) -> String {
    use std::fmt::Write;
    let digest = Sha256::new()
        .chain_update(SECRET)
        .chain_update(body)
        .finalize();
    let mut hex = String::new();
    for byte in digest {
        write!(hex, "{byte:02x}").unwrap();
    }
    hex
}

/// A signed delivery (F2): the sender's event id is the intent id, and the
/// declared `X-Signature` must be `sign(body)`. A forged one is refused with
/// `Err`, so its stage is dropped, record included.
#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"), headers(sig = "X-Signature"))]
fn signed(tx: &mut Tx, sig: String, body: RawBody) -> Result<WireU64, ApiError> {
    if sig != sign(body.bytes()) {
        return Err(ApiError::BadRequest("bad signature".into()));
    }
    Ok(WireU64(put_hit(tx, 0, "signed".to_string())?))
}

/// `signed` with GUIDE §5's credential refusal, first: a sender's delivery
/// carries no credential, so every copy that runs lands in the one slot the
/// record keeps for a caller with none.
#[route(POST "/hooks/sender-only", public, intent = header("X-Event-Id"), headers(sig = "X-Signature"))]
fn sender_only(tx: &mut Tx, sig: String, body: RawBody, ctx: &Ctx) -> Result<WireU64, ApiError> {
    if ctx.principal().is_some() {
        return Err(ApiError::BadRequest(SENDER_ONLY.into()));
    }
    if sig != sign(body.bytes()) {
        return Err(ApiError::BadRequest("bad signature".into()));
    }
    Ok(WireU64(put_hit(tx, 0, "sender-only".to_string())?))
}

/// `sender_only`'s refusal, GUIDE §5's text.
const SENDER_ONLY: &str =
    "a sender's delivery carries no charpente credential: send it without one";

fn intent_routes() -> Vec<Route> {
    routes![
        add_hit,
        add_stamped,
        noop,
        login,
        mint_key,
        big,
        fail,
        count_hits,
        touch,
        add_mine,
        signed,
        sender_only
    ]
}

fn intent_app(seed: u64) -> (Sim, App) {
    let sim = Sim::with_faults(seed, FaultConfig::none());
    let app = open_app(Box::new(sim.disk()), Box::new(sim.entropy()));
    (sim, app)
}

fn open_app(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>) -> App {
    try_open_app(disk, entropy).unwrap()
}

fn try_open_app(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>) -> std::io::Result<App> {
    Ok(App::open(
        disk,
        Schema::new().table::<Hit>(),
        entropy,
        AppConfig::default(),
    )?
    .mount(intent_routes()))
}

fn hits(app: &App) -> Vec<Hit> {
    app.db().snapshot().unwrap().scan::<Hit>().unwrap()
}

fn intents(app: &App) -> Vec<IntentRow> {
    app.db().snapshot().unwrap().scan::<IntentRow>().unwrap()
}

fn hit(id: u64, note: &str) -> Request {
    Request::new(Method::Post, format!("/hits/{id}")).json(&note)
}

fn body(response: &Response) -> String {
    String::from_utf8_lossy(&response.body).into_owned()
}

fn replayed(response: &Response) -> Option<&str> {
    response
        .headers
        .get("idempotent-replayed")
        .map(String::as_str)
}

fn response(handled: Handled) -> Response {
    match handled {
        Handled::Response(response) => response,
        Handled::Subscribe(_) => panic!("a write route answers a Response"),
    }
}

/// The 400 every malformed id on `POST /hits/:id` gets (Global Constraints'
/// exact copy, in its JSON envelope).
const MALFORMED_HITS: &str = "{\"error\":\"`POST /hits/:id` needs an Idempotency-Key header, \
     1 to 255 visible ASCII characters: charpente answers a re-sent write once (GUIDE §5). The \
     generated client sends one; a webhook route names its sender's id header with `intent = \
     header(...)`.\"}";

// ---------------------------------------------------------------- tests

/// The contract (spec §2): a re-sent write that carries the same intent id
/// never applies twice, and its client gets the first reply back, marked.
#[test]
fn a_resent_write_answers_its_first_reply_and_applies_once() {
    let (_sim, mut app) = intent_app(0x1D7E_3001);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(hit(1, "a").intent("k1"), t);
    let second = app.handle_at(hit(1, "a").intent("k1"), t);

    assert_eq!(
        hits(&app).len(),
        1,
        "a re-sent write under one intent id applied twice: the first answered {} {}, the \
         second {} {}",
        first.status,
        body(&first),
        second.status,
        body(&second)
    );
    assert_eq!((second.status, &second.body), (first.status, &first.body));
    assert_eq!(
        replayed(&second),
        Some("true"),
        "a replayed reply is marked"
    );
    assert_eq!(
        replayed(&first),
        None,
        "the first reply ran, so it is not marked"
    );
    assert_eq!(
        second.headers.get("content-type").map(String::as_str),
        Some("application/json"),
        "the replay keeps the first reply's headers"
    );
    let rows = intents(&app);
    assert_eq!(rows.len(), 1, "one intent, one record");
    assert_eq!(
        rows[0].committed_at, t,
        "the record carries the step's time"
    );
}

/// The same id on another request is not a repeat: the client reused an id,
/// and is told so rather than answered with another request's reply.
#[test]
fn the_same_id_with_another_body_is_refused_with_422() {
    let (_sim, mut app) = intent_app(0x1D7E_3002);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(hit(1, "a").intent("k1"), t);
    assert_eq!(first.status, 200, "{}", body(&first));
    let other = app.handle_at(hit(1, "b").intent("k1"), t);
    assert_eq!(other.status, 422, "{}", body(&other));
    assert_eq!(
        body(&other),
        "{\"error\":\"Idempotency-Key `k1` was already used for a different request to \
         `POST /hits/:id`: send this request under a new Idempotency-Key.\"}"
    );
    assert_eq!(replayed(&other), None, "a refusal is not a replay");
    assert_eq!(hits(&app).len(), 1, "the refused request did not run");
    assert_eq!(hits(&app)[0].note, "a");
}

/// A write that changed nothing has nothing to repeat (spec §4.2): it runs
/// each time, and records nothing.
#[test]
fn a_write_that_changed_nothing_records_nothing() {
    let (_sim, mut app) = intent_app(0x1D7E_3003);
    let t = WallTime::from_nanos(5 * SEC);
    for _ in 0..2 {
        let reply = app.handle_at(Request::new(Method::Post, "/noop").intent("k1"), t);
        assert_eq!((reply.status, body(&reply)), (200, "\"0\"".to_string()));
        assert_eq!(
            replayed(&reply),
            None,
            "nothing was recorded, so nothing replays"
        );
    }
    assert_eq!(
        intents(&app).len(),
        0,
        "a write that changed nothing records nothing"
    );
}

/// A handler's `Err` drops every effect of its stage, the record included,
/// so a re-send runs again.
#[test]
fn a_failed_write_records_nothing_and_its_resend_runs_again() {
    let (_sim, mut app) = intent_app(0x1D7E_3004);
    let t = WallTime::from_nanos(5 * SEC);
    for _ in 0..2 {
        let reply = app.handle_at(Request::new(Method::Post, "/fail").intent("k1"), t);
        assert_eq!(
            (reply.status, body(&reply)),
            (400, "{\"error\":\"refused after a write\"}".to_string()),
            "the app's own answer, each time"
        );
        assert_eq!(replayed(&reply), None);
    }
    assert_eq!(intents(&app).len(), 0);
    assert_eq!(hits(&app).len(), 0, "the failed write's put was dropped");
}

// ------------------------------------------- a typed conflict, by hand (F1)

/// `POST {pattern}`, built by hand: `#[route]` cannot emit a glue that
/// answers anything but its declaration, so the kernel's check of a glue's
/// answer (route-status spec §5) needs one that can.
fn hand_built(
    name: &'static str,
    pattern: &'static str,
    status: u16,
    conflict: Option<fn() -> TypeSchema>,
    glue: Glue,
) -> Route {
    Route {
        method: Method::Post,
        pattern,
        auth: false,
        public_scope: None,
        cross_tenant: false,
        name,
        glue: RouteGlue::Http(glue),
        params: &[],
        request: None,
        response: || TypeSchema::Null,
        error: || <ApiError as Wire>::reference(),
        status,
        conflict,
        register_types: |_| {},
        emits: &[],
        intent: None,
        headers: &[],
        raw_body: false,
    }
}

fn hand_app(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>, routes: Vec<Route>) -> App {
    App::open(
        disk,
        Schema::new().table::<Hit>(),
        entropy,
        AppConfig::default(),
    )
    .unwrap()
    .mount(routes)
}

/// The `error` of a `{"error": …}` body.
fn error_text(response: &Response) -> String {
    let envelope: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    envelope["error"]
        .as_str()
        .unwrap_or_else(|| panic!("not an error envelope: {}", body(response)))
        .to_string()
}

fn put_then_conflict(
    tx: &mut Tx,
    _: &Ctx,
    _: &[String],
    _: &Request,
) -> Result<Response, GlueError> {
    put_hit(tx, 0, "conflict".to_string())?;
    Err(GlueError::Conflict(conflict_response(&"locked")))
}

/// The tag of the `Hit` `locked_or_put` refuses under.
const LOCK: u64 = 0x10C4;

/// Puts a `Hit`, then refuses while the lock is held: the put is staged
/// either way, so a refusal that committed would leave a row and a record.
fn locked_or_put(tx: &mut Tx, _: &Ctx, _: &[String], _: &Request) -> Result<Response, GlueError> {
    let locked = tx.scan::<Hit>()?.iter().any(|h| h.tag == LOCK);
    let n = put_hit(tx, 0, "put".to_string())?;
    if locked {
        return Err(GlueError::Conflict(conflict_response(&"locked")));
    }
    Ok(Response::json(200, &n))
}

fn put_then_201(tx: &mut Tx, _: &Ctx, _: &[String], _: &Request) -> Result<Response, GlueError> {
    put_hit(tx, 0, "201".to_string())?;
    Ok(Response::json(201, &1))
}

fn put_then_ok_409(tx: &mut Tx, _: &Ctx, _: &[String], _: &Request) -> Result<Response, GlueError> {
    put_hit(tx, 0, "409".to_string())?;
    Ok(Response::error(409, "x"))
}

fn put_then_200(tx: &mut Tx, _: &Ctx, _: &[String], _: &Request) -> Result<Response, GlueError> {
    let n = put_hit(tx, 0, "200".to_string())?;
    Ok(Response::json(200, &n))
}

/// A typed conflict takes the abort path (route-status spec §5): what the
/// refused request staged is dropped, its intent record with it.
#[test]
fn a_conflict_commits_nothing_and_records_nothing() {
    let sim = Sim::with_faults(0x1D7E_3401, FaultConfig::none());
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![hand_built(
            "refuse",
            "/refuse",
            200,
            Some(|| TypeSchema::String),
            put_then_conflict,
        )],
    );
    let reply = app.handle_at(
        Request::new(Method::Post, "/refuse").intent("k1"),
        WallTime::from_nanos(5 * SEC),
    );
    assert_eq!(
        (reply.status, body(&reply)),
        (409, "{\"conflict\":\"locked\"}".to_string())
    );
    assert_eq!(hits(&app).len(), 0, "the refused request's put committed");
    assert_eq!(
        intents(&app).len(),
        0,
        "a refused request recorded its reply"
    );
}

/// A refused copy recorded nothing, so a copy re-sent under its key decides
/// again on the state it finds (route-status spec §5, "Retry-safe writes").
#[test]
fn a_refused_copy_resent_under_its_key_runs_again() {
    let sim = Sim::with_faults(0x1D7E_3402, FaultConfig::none());
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![hand_built(
            "locked",
            "/locked",
            200,
            Some(|| TypeSchema::String),
            locked_or_put,
        )],
    );
    let lock = Id::<Hit>::from_raw(1000);
    app.transact_for_tests(|tx| {
        tx.put(&Hit {
            id: lock,
            tag: LOCK,
            note: "lock".to_string(),
        });
        Ok::<(), ApiError>(())
    })
    .unwrap();
    let t = WallTime::from_nanos(5 * SEC);
    let refused = app.handle_at(Request::new(Method::Post, "/locked").intent("k1"), t);
    assert_eq!(
        (refused.status, body(&refused)),
        (409, "{\"conflict\":\"locked\"}".to_string())
    );
    assert_eq!(intents(&app).len(), 0, "the refusal recorded its reply");
    assert_eq!(
        hits(&app).len(),
        1,
        "the refusal's put committed beside the lock"
    );

    app.transact_for_tests(|tx| {
        tx.delete(lock);
        Ok::<(), ApiError>(())
    })
    .unwrap();
    let again = app.handle_at(Request::new(Method::Post, "/locked").intent("k1"), t);
    assert_eq!(
        (again.status, body(&again)),
        (200, "1".to_string()),
        "the re-sent copy was not run again on the state it found"
    );
    assert_eq!(
        replayed(&again),
        None,
        "the re-sent copy ran, so it is not marked"
    );
    let notes: Vec<String> = hits(&app).into_iter().map(|h| h.note).collect();
    assert_eq!(notes, ["put"], "the lock is gone and one new hit is in");
}

/// An `Ok` answer is held to the route's declared status before anything
/// commits: one that carries another, a 409 included, is refused 500 and its
/// stage dropped (route-status spec §5). On both glue calls: a write under an
/// intent id, and a request with none, the path of every GET and of every
/// keyless in-process write (`App::handle`, a `SimSource`).
#[test]
fn an_ok_answer_with_another_status_is_refused_and_commits_nothing() {
    let sim = Sim::with_faults(0x1D7E_3403, FaultConfig::none());
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![
            hand_built("as_201", "/as-201", 200, None, put_then_201),
            hand_built("as_409", "/as-409", 200, None, put_then_ok_409),
            Route {
                method: Method::Get,
                ..hand_built("get_201", "/get-201", 200, None, put_then_201)
            },
        ],
    );
    let t = WallTime::from_nanos(5 * SEC);
    let post = |path| Request::new(Method::Post, path);
    for (request, site, answered) in [
        (
            post("/as-201").intent("k1"),
            "route `as_201` (`POST /as-201`)",
            201,
        ),
        (post("/as-201"), "route `as_201` (`POST /as-201`)", 201),
        (
            post("/as-409").intent("k1"),
            "route `as_409` (`POST /as-409`)",
            409,
        ),
        (post("/as-409"), "route `as_409` (`POST /as-409`)", 409),
        (
            Request::new(Method::Get, "/get-201"),
            "route `get_201` (`GET /get-201`)",
            201,
        ),
    ] {
        let sent = format!(
            "{} {}, intent id {:?}",
            request.method.name(),
            request.path,
            request.headers.get("idempotency-key")
        );
        let reply = app.handle_at(request, t);
        assert_eq!(reply.status, 500, "{sent}: {}", body(&reply));
        let text = error_text(&reply);
        assert!(
            text.contains(&format!(
                "declares status 200 but its glue answered {answered}"
            )),
            "{sent}: {text}"
        );
        assert!(text.starts_with(site), "{sent}: {text}");
        assert!(
            text.contains("Nothing this request staged was written."),
            "{sent}: {text}"
        );
        assert_eq!(
            hits(&app).len(),
            0,
            "{sent}: the refused answer's put committed"
        );
        assert_eq!(
            intents(&app).len(),
            0,
            "{sent}: the refused answer was recorded"
        );
    }
}

fn put_then_conflict_as_200(
    tx: &mut Tx,
    _: &Ctx,
    _: &[String],
    _: &Request,
) -> Result<Response, GlueError> {
    put_hit(tx, 0, "conflict as 200".to_string())?;
    Err(GlueError::Conflict(Response::json(200, &"locked")))
}

/// A conflict from a route that declares none is refused the same way: the
/// declaration is what `describe` and the client read. So is a conflict that
/// is not the 409 `conflict_response` builds, on a route that declares one,
/// with its own text.
#[test]
fn a_conflict_from_a_route_that_declares_none_is_refused() {
    let sim = Sim::with_faults(0x1D7E_3404, FaultConfig::none());
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![
            hand_built("undeclared", "/undeclared", 200, None, put_then_conflict),
            hand_built(
                "not_409",
                "/not-409",
                200,
                Some(|| TypeSchema::String),
                put_then_conflict_as_200,
            ),
        ],
    );
    let not_409 = app.handle_at(
        Request::new(Method::Post, "/not-409").intent("k1"),
        WallTime::from_nanos(5 * SEC),
    );
    assert_eq!(not_409.status, 500, "{}", body(&not_409));
    let text = error_text(&not_409);
    assert!(
        text.contains("refused with a conflict answered 200, not 409"),
        "{text}"
    );
    assert!(
        text.contains("build the answer with `conflict_response`, which answers 409"),
        "{text}"
    );
    assert!(
        text.starts_with("route `not_409` (`POST /not-409`)"),
        "{text}"
    );
    assert_eq!(hits(&app).len(), 0, "the non-409 conflict's put committed");
    assert_eq!(intents(&app).len(), 0, "the non-409 conflict was recorded");

    let reply = app.handle_at(
        Request::new(Method::Post, "/undeclared").intent("k1"),
        WallTime::from_nanos(5 * SEC),
    );
    assert_eq!(reply.status, 500, "{}", body(&reply));
    let text = error_text(&reply);
    assert!(
        text.contains("refused with a conflict but declares none"),
        "{text}"
    );
    assert!(
        text.starts_with("route `undeclared` (`POST /undeclared`)"),
        "{text}"
    );
    assert_eq!(hits(&app).len(), 0, "the refused request's put committed");
    assert_eq!(intents(&app).len(), 0, "the refused request was recorded");
}

/// Only a fresh answer is held to the route: a copy answered from its record
/// replays the status its first copy was answered with, even after the
/// route's declaration changed (route-status spec §5, §2's exception).
#[test]
fn a_replay_keeps_its_recorded_status_after_the_route_changes() {
    let sim = Sim::with_faults(0x1D7E_3405, FaultConfig::none());
    let t = WallTime::from_nanos(5 * SEC);
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![hand_built("make", "/make", 201, None, put_then_201)],
    );
    let first = app.handle_at(Request::new(Method::Post, "/make").intent("k1"), t);
    assert_eq!((first.status, body(&first)), (201, "1".to_string()));
    drop(app);

    sim.restart();
    let mut app = hand_app(
        Box::new(sim.disk()),
        Box::new(sim.entropy()),
        vec![hand_built("make", "/make", 200, None, put_then_200)],
    );
    let again = app.handle_at(Request::new(Method::Post, "/make").intent("k1"), t);
    assert_eq!(
        (again.status, body(&again)),
        (201, "1".to_string()),
        "the replay was refused or ran again"
    );
    assert_eq!(replayed(&again), Some("true"));
    assert_eq!(hits(&app).len(), 1, "the replay ran its handler");
}

/// A reply that carried a credential is withheld (spec §4.3): the raw token
/// lives only in the first reply, never in the record, and a re-send is
/// told to send a new request.
#[test]
fn a_resent_login_is_refused_and_its_token_never_reaches_disk() {
    let (sim, mut app) = intent_app(0x1D7E_3005);
    let t = WallTime::from_nanos(5 * SEC);
    let login = || {
        Request::new(Method::Post, "/login")
            .json(&"alice")
            .intent("login-1")
    };
    let first = app.handle_at(login(), t);
    assert_eq!(first.status, 200, "{}", body(&first));
    let token: String = serde_json::from_slice(&first.body).unwrap();
    let second = app.handle_at(login(), t);
    assert_eq!(second.status, 409, "{}", body(&second));
    assert_eq!(
        body(&second),
        "{\"error\":\"this request already committed under Idempotency-Key `login-1`, and its \
         reply carried a credential, which charpente shows once: send a new request under a \
         new Idempotency-Key to get a new one.\"}"
    );
    assert_eq!(replayed(&second), None);

    let rows = intents(&app);
    assert_eq!(rows.len(), 1, "the login was recorded");
    assert_eq!(rows[0].reply, IntentReply::Credential);
    assert_eq!(rows[0].status, 200);

    // Every row of every table, raw: the token is in none of them, and its
    // hash is in one (the scan read the session it minted).
    let db = app.db();
    let snapshot = db.snapshot().unwrap();
    let hashed = hash_token(&token);
    let mut found_hash = false;
    for table in db.table_names() {
        let scoped = db.table_scoped(table).unwrap();
        for (_, _, bytes) in snapshot.scan_raw(table, scoped).unwrap() {
            assert!(
                !bytes.windows(token.len()).any(|w| w == token.as_bytes()),
                "the raw token reached a row of {table}"
            );
            found_hash |= bytes.windows(hashed.len()).any(|w| w == hashed.as_bytes());
        }
    }
    assert!(
        found_hash,
        "the walk read no session row, so it proved nothing"
    );
    // And every durable file, the log included.
    let disk = sim.disk();
    for name in disk.list("").unwrap() {
        let file = disk.open(&name).unwrap();
        let mut bytes = vec![0u8; file.len().unwrap() as usize];
        if !bytes.is_empty() {
            file.read_at(0, &mut bytes).unwrap();
        }
        assert!(
            !bytes.windows(token.len()).any(|w| w == token.as_bytes()),
            "the raw token reached the durable file {name}"
        );
    }
}

/// A reply over 64 KiB is answered in full the first time and withheld from
/// the record (spec §4.3): a re-send is told its size and to read with a GET.
#[test]
fn a_reply_over_64_kib_is_answered_409_on_a_resend() {
    let (_sim, mut app) = intent_app(0x1D7E_3006);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(Request::new(Method::Post, "/big").intent("big-1"), t);
    assert_eq!(first.status, 200);
    assert_eq!(first.body.len(), BIG_BODY, "the first reply is whole");
    let second = app.handle_at(Request::new(Method::Post, "/big").intent("big-1"), t);
    // 70_000 body bytes plus `content-type: application/json`, 28.
    assert_eq!(second.status, 409, "{}", body(&second));
    assert_eq!(
        body(&second),
        "{\"error\":\"this request already committed under Idempotency-Key `big-1`, and its \
         reply was 70028 bytes, over the 65536 charpente keeps: read the result with a GET.\"}"
    );
    assert_eq!(hits(&app).len(), 1, "the re-send did not run");
    assert_eq!(
        intents(&app)[0].reply,
        IntentReply::TooLarge { bytes: 70_028 }
    );
}

fn bearer(request: Request, key: &str) -> Request {
    request.header("Authorization", format!("Bearer {key}"))
}

/// The record's key includes the principal (spec §4.2), so two callers who
/// happen to pick the same id are two intents.
#[test]
fn one_intent_id_under_two_principals_is_two_intents() {
    let (_sim, mut app) = intent_app(0x1D7E_3007);
    let t = WallTime::from_nanos(5 * SEC);
    let mut key = |subject: &str| {
        let reply = app.handle_at(Request::new(Method::Post, "/keys").json(&subject), t);
        assert_eq!(reply.status, 200, "{}", body(&reply));
        serde_json::from_slice::<String>(&reply.body).unwrap()
    };
    let (alice, bob) = (key("alice"), key("bob"));
    let mine = |key: &str| bearer(Request::new(Method::Post, "/mine/1").intent("same"), key);

    let a = app.handle_at(mine(&alice), t);
    let b = app.handle_at(mine(&bob), t);
    assert_eq!((a.status, body(&a)), (200, "\"alice:1\"".to_string()));
    assert_eq!((b.status, body(&b)), (200, "\"bob:2\"".to_string()));
    assert_eq!((replayed(&a), replayed(&b)), (None, None));
    assert_eq!(hits(&app).len(), 2, "both applied");
    let mut principals: Vec<_> = intents(&app)
        .into_iter()
        .map(|row| row.principal.unwrap())
        .collect();
    principals.sort();
    assert_eq!(principals, ["alice", "bob"]);

    let again = app.handle_at(mine(&alice), t);
    assert_eq!((again.status, &again.body), (200, &a.body));
    assert_eq!(
        replayed(&again),
        Some("true"),
        "each principal's own repeat replays"
    );
    assert_eq!(hits(&app).len(), 2);
}

/// Two copies of one intent staged in one group (spec §3): the second reads
/// the first's record through the group overlay and is answered from it.
#[test]
fn a_repeat_in_the_same_group_answers_from_its_siblings_record() {
    let (_sim, mut app) = intent_app(0x1D7E_3008);
    let t = WallTime::from_nanos(5 * SEC);
    let (mut g, staged) = app.begin_group(t).unwrap();
    let first = response(staged.stage_or_subscribe(&mut g, hit(1, "a").intent("k1"), t));
    assert_eq!(g.len(), 1, "the first copy staged its record");
    let second = response(staged.stage_or_subscribe(&mut g, hit(1, "a").intent("k1"), t));
    assert_eq!(g.len(), 1, "the repeat staged nothing");
    g.commit().unwrap();

    assert_eq!(first.status, 200, "{}", body(&first));
    assert_eq!((second.status, &second.body), (first.status, &first.body));
    assert_eq!(replayed(&second), Some("true"));
    assert_eq!(hits(&app).len(), 1);
    assert_eq!(intents(&app).len(), 1);
}

/// The same, but the commit fails: the repeat was answered from a record no
/// durable copy holds, so `CommitFailure::invalidates` must fail it with its
/// first copy, or its client would be acked a write that never happened.
#[test]
fn a_repeat_in_the_same_group_fails_with_its_first_copy() {
    let (sim, mut app) = intent_app(0x1D7E_3009);
    let t = WallTime::from_nanos(5 * SEC);
    let (mut g, staged) = app.begin_group(t).unwrap();
    let mut participants = Vec::new();
    for _ in 0..2 {
        let before = g.len();
        let reply = response(staged.stage_or_subscribe(&mut g, hit(1, "a").intent("k1"), t));
        participants.push((before, g.len() > before, reply));
    }
    assert_eq!(
        replayed(&participants[1].2),
        Some("true"),
        "the repeat was answered from its sibling's uncommitted record"
    );
    sim.crash_disk_now();
    let failure = g
        .commit()
        .expect_err("every disk op fails, so the commit cannot apply");
    assert_eq!(failure.applied, 0);
    for (i, (records_before, staged, _)) in participants.iter().enumerate() {
        assert!(
            failure.invalidates(*records_before, *staged),
            "participant {i} (records_before {records_before}, staged {staged}) kept its answer"
        );
    }
}

/// `App::handle` carries no time (`tx.now()` panics there), so the record's
/// `committed_at` is the `now` the request path was handed: the epoch.
#[test]
fn handle_without_time_records_committed_at_as_the_epoch() {
    let (_sim, mut app) = intent_app(0x1D7E_300A);
    let reply = app.handle(hit(1, "a").intent("k1"));
    assert_eq!(reply.status, 200, "{}", body(&reply));
    let rows = intents(&app);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].committed_at, WallTime::UNIX_EPOCH);
    let again = app.handle(hit(1, "a").intent("k1"));
    assert_eq!(replayed(&again), Some("true"));
}

/// Reads are outside the contract (spec §2): a GET route never reads an id,
/// so a writing GET runs on every re-send and a malformed id is not refused.
#[test]
fn a_get_route_ignores_an_idempotency_key() {
    let (_sim, mut app) = intent_app(0x1D7E_300B);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(Request::new(Method::Get, "/touch").intent("k1"), t);
    let second = app.handle_at(Request::new(Method::Get, "/touch").intent("k1"), t);
    assert_eq!(
        (body(&first), body(&second)),
        ("\"1\"".to_string(), "\"2\"".to_string()),
        "both ran"
    );
    assert_eq!((replayed(&first), replayed(&second)), (None, None));
    assert_eq!(intents(&app).len(), 0, "a GET records nothing");
    let read = app.handle_at(
        Request::new(Method::Get, "/hits").header("Idempotency-Key", "not valid"),
        t,
    );
    assert_eq!((read.status, body(&read)), (200, "\"2\"".to_string()));
}

/// The ids the 400 refuses: empty, over 255 bytes, a space, DEL, non-ASCII.
fn malformed_ids() -> [String; 5] {
    [
        String::new(),
        "a".repeat(256),
        "a b".to_string(),
        "a\u{7f}".to_string(),
        "caf\u{e9}".to_string(),
    ]
}

/// A malformed id is refused by name wherever the request came from: a
/// test's `App::handle` or the kernel's request arm. Nothing runs.
#[test]
fn a_malformed_key_is_refused_with_400_from_any_source() {
    let (_sim, mut app) = intent_app(0x1D7E_300C);
    for id in malformed_ids() {
        let reply = app.handle(hit(1, "a").intent(id.clone()));
        assert_eq!(
            (reply.status, body(&reply)),
            (400, MALFORMED_HITS.to_string()),
            "{id:?}"
        );
    }

    let (sim, app) = intent_app(0x1D7E_300D);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), 10 * SEC);
    for id in malformed_ids() {
        source.push_at(SEC, hit(1, "a").intent(id));
    }
    let responses = source.responses();
    kernel.run(&mut source).unwrap();
    let responses = responses.lock().unwrap();
    assert_eq!(responses.len(), malformed_ids().len());
    for (status, reply) in responses.iter() {
        assert_eq!(
            (*status, String::from_utf8_lossy(reply).into_owned()),
            (400, MALFORMED_HITS.to_string())
        );
    }
}

/// The refusal comes before the request's `fresh_token` draw, so a refused
/// request moves no entropy stream: the next login mints the token it would
/// have minted had the refused request never arrived.
#[test]
fn a_malformed_key_draws_no_entropy() {
    let seed = 0x1D7E_300E;
    let login = |app: &mut App| {
        let reply = app.handle(Request::new(Method::Post, "/login").json(&"alice"));
        serde_json::from_slice::<String>(&reply.body).unwrap()
    };
    let (_sim, mut alone) = intent_app(seed);
    let expected = login(&mut alone);

    let (_sim, mut refused) = intent_app(seed);
    assert_eq!(refused.handle(hit(1, "a").intent("a b")).status, 400);
    assert_eq!(login(&mut refused), expected, "the refused request drew");

    // The control: a request that reaches the draw moves the stream, so the
    // comparison above can fail.
    let (_sim, mut ran) = intent_app(seed);
    assert_eq!(ran.handle(hit(1, "a").intent("ok")).status, 200);
    assert_ne!(login(&mut ran), expected, "a request that ran drew nothing");
}

// ------------------------------------- a signed delivery (F2): headers stay out

/// The one delivery every copy below carries, byte for byte.
const DELIVERY: &[u8] = b"{\"event\":\"delivered\",\"id\":\"evt-1\"}";

/// A copy of the delivery `evt-1` with its signature and timestamp headers.
/// `signed` reads only `X-Signature`; `X-Timestamp` is a header that differs
/// between copies, as a sender's re-signing makes it.
fn delivery(sig: &str, sent_at: &str) -> Request {
    delivery_to("/hooks/deliveries", sig, sent_at)
}

fn delivery_to(path: &str, sig: &str, sent_at: &str) -> Request {
    Request::new(Method::Post, path)
        .header("X-Event-Id", "evt-1")
        .header("X-Signature", sig)
        .header("X-Timestamp", sent_at)
        .raw(DELIVERY.to_vec())
}

/// A sender re-signs each delivery, so a copy's signature and timestamp
/// differ from the first's. Headers are not in the record's "same request"
/// hash (GUIDE §5), so every copy under the first's id and body is answered
/// from the record, never refused with 422, including one whose signature
/// would not verify. A hash over declared headers would refuse every
/// redelivery.
#[test]
fn a_re_signed_redelivery_is_answered_from_the_record() {
    let (_sim, mut app) = intent_app(0x1D7E_3201);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(delivery(&sign(DELIVERY), "1"), t);
    assert_eq!((first.status, body(&first)), (200, "\"1\"".to_string()));
    assert_eq!(replayed(&first), None, "the first copy ran");
    for (sig, sent_at) in [(sign(DELIVERY), "2"), ("re-signed".to_string(), "3")] {
        let copy = app.handle_at(delivery(&sig, sent_at), t);
        assert_eq!(
            (copy.status, body(&copy)),
            (first.status, body(&first)),
            "the copy with X-Timestamp {sent_at} was not answered from the record"
        );
        assert_eq!(replayed(&copy), Some("true"), "X-Timestamp {sent_at}");
    }
    assert_eq!(hits(&app).len(), 1, "the delivery applied more than once");
    assert_eq!(intents(&app).len(), 1, "one event id, one record");
}

/// A copy answered from the record runs no handler, so its signature is not
/// checked again: a forged copy of a delivery that already committed gets
/// the first reply and applies nothing.
#[test]
fn a_copy_answered_from_the_record_is_not_reverified() {
    let (_sim, mut app) = intent_app(0x1D7E_3202);
    let t = WallTime::from_nanos(5 * SEC);
    let first = app.handle_at(delivery(&sign(DELIVERY), "1"), t);
    assert_eq!(first.status, 200, "{}", body(&first));
    let forged = app.handle_at(delivery("forged", "1"), t);
    assert_eq!(
        (forged.status, body(&forged)),
        (first.status, body(&first)),
        "the forged copy was not answered with the first reply"
    );
    assert_eq!(replayed(&forged), Some("true"));
    assert_eq!(hits(&app).len(), 1, "the forged copy applied");
}

/// A forged delivery returns `Err`, which drops its stage, record included,
/// so it cannot claim the event id ahead of the real delivery: the valid
/// copy that follows runs, and applies once.
#[test]
fn a_forged_first_delivery_records_nothing() {
    let (_sim, mut app) = intent_app(0x1D7E_3203);
    let t = WallTime::from_nanos(5 * SEC);
    let forged = app.handle_at(delivery("forged", "1"), t);
    assert_eq!(
        (forged.status, body(&forged)),
        (400, "{\"error\":\"bad signature\"}".to_string())
    );
    assert_eq!(
        intents(&app),
        Vec::new(),
        "the forged delivery left a record under its event id"
    );
    assert_eq!(hits(&app).len(), 0);

    let valid = app.handle_at(delivery(&sign(DELIVERY), "2"), t);
    assert_eq!(
        (valid.status, body(&valid)),
        (200, "\"1\"".to_string()),
        "the valid delivery after a forged one"
    );
    assert_eq!(
        replayed(&valid),
        None,
        "a record answered the valid delivery"
    );
    assert_eq!(hits(&app).len(), 1);
    assert_eq!(intents(&app).len(), 1);
}

/// Mints a session for `subject` and returns its raw token.
fn session(app: &mut App, subject: &str, t: WallTime) -> String {
    let reply = app.handle_at(Request::new(Method::Post, "/login").json(&subject), t);
    assert_eq!(reply.status, 200, "{}", body(&reply));
    serde_json::from_slice(&reply.body).unwrap()
}

/// `request` carrying `token` as the session cookie.
fn with_session(request: Request, token: &str) -> Request {
    request.header("Cookie", format!("charpente_session={token}"))
}

/// The record's key covers the caller (spec §4.2), and a credential resolves
/// on a `public` route (GUIDE §5), so a captured delivery re-sent byte for
/// byte under the replayer's own session is another intent: it misses the
/// first copy's record and the handler runs again. GUIDE §5's signed webhook
/// refuses a delivery that carries a credential for this reason.
#[test]
fn a_copy_under_a_credential_misses_the_record() {
    let (_sim, mut app) = intent_app(0x1D7E_3204);
    let t = WallTime::from_nanos(5 * SEC);
    let token = session(&mut app, "replayer", t);
    let first = app.handle_at(delivery(&sign(DELIVERY), "1"), t);
    assert_eq!((first.status, body(&first)), (200, "\"1\"".to_string()));
    let copy = app.handle_at(with_session(delivery(&sign(DELIVERY), "1"), &token), t);
    assert_eq!(
        (copy.status, body(&copy)),
        (200, "\"2\"".to_string()),
        "the copy under a credential was not run again"
    );
    assert_eq!(replayed(&copy), None);
    assert_eq!(hits(&app).len(), 2, "two hits: the handler ran twice");
    let mut principals: Vec<_> = intents(&app).into_iter().map(|r| r.principal).collect();
    principals.sort();
    assert_eq!(principals, [None, Some("replayer".to_string())]);
}

/// GUIDE §5's refusal closes that: a route that refuses a delivery carrying
/// a credential answers the same replay 400 and writes nothing, and a copy
/// with no credential is still answered from the first copy's record.
#[test]
fn a_sender_only_route_refuses_a_copy_under_a_credential() {
    let (_sim, mut app) = intent_app(0x1D7E_3205);
    let t = WallTime::from_nanos(5 * SEC);
    let token = session(&mut app, "replayer", t);
    let send = || delivery_to("/hooks/sender-only", &sign(DELIVERY), "1");
    let first = app.handle_at(send(), t);
    assert_eq!((first.status, body(&first)), (200, "\"1\"".to_string()));
    let copy = app.handle_at(with_session(send(), &token), t);
    assert_eq!(
        (copy.status, body(&copy)),
        (400, format!("{{\"error\":\"{SENDER_ONLY}\"}}")),
        "the copy under a credential was not refused"
    );
    assert_eq!(hits(&app).len(), 1, "the copy under a credential applied");
    let bare = app.handle_at(send(), t);
    assert_eq!((bare.status, &bare.body), (200, &first.body));
    assert_eq!(replayed(&bare), Some("true"));
    assert_eq!(hits(&app).len(), 1);
    assert_eq!(intents(&app).len(), 1, "one record, the sender's");
}

// ------------------------------------------------- retention and the sweep

/// Runs `kernel` until virtual time `horizon`, with each request arriving at
/// its virtual time, and returns each request's `(status, body)` in push
/// order.
fn run_kernel(
    sim: &Sim,
    kernel: &mut Kernel,
    requests: Vec<(u64, Request)>,
    horizon: u64,
) -> Vec<(u16, String)> {
    let mut source = SimSource::new(Box::new(sim.clock()), horizon);
    for (at, request) in requests {
        source.push_at(at, request);
    }
    let answers = source.answers();
    kernel.run(&mut source).unwrap();
    let answers = answers.lock().unwrap();
    answers
        .iter()
        .map(|answer| {
            let (status, body) = answer.clone().expect("every request was answered");
            (status, String::from_utf8_lossy(&body).into_owned())
        })
        .collect()
}

fn answered(status: u16, body: &str) -> (u16, String) {
    (status, body.to_string())
}

/// The intent ids the record holds, sorted (rows sort by a hash of their
/// key, not by commit).
fn recorded(app: &App) -> Vec<String> {
    let mut ids: Vec<String> = intents(app).into_iter().map(|row| row.intent).collect();
    ids.sort();
    ids
}

/// The lookup ignores age (spec §4.4), and the sweep waits a full retention
/// after an open, so a re-send just after a power cycle that jumped the wall
/// clock 3 days, the most the sim's clock-downtime axis jumps it, is answered
/// from its record.
#[test]
fn a_resend_after_a_three_day_power_cycle_is_answered_from_its_record() {
    let (sim, app) = intent_app(0x1D7E_3101);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let first = run_kernel(
        &sim,
        &mut kernel,
        vec![(SEC, hit(1, "a").intent("k"))],
        2 * SEC,
    );
    assert_eq!(first, [answered(200, "\"1\"")]);
    let committed_at = intents(kernel.app())[0].committed_at;
    drop(kernel);

    sim.clock().sleep(Duration::from_secs(3 * 86_400));
    sim.restart();
    let app = open_app(Box::new(sim.disk()), Box::new(sim.entropy()));
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let opened_at = kernel.wall_for_sim();
    assert!(
        opened_at.saturating_duration_since(committed_at) >= Duration::from_secs(3 * 86_400),
        "the reopen is 3 days after the commit: committed {committed_at}, opened {opened_at}"
    );
    let open = sim.now().as_nanos();
    let again = run_kernel(
        &sim,
        &mut kernel,
        vec![(open + SEC, hit(1, "a").intent("k"))],
        open + 2 * SEC,
    );
    assert_eq!(
        again, first,
        "a re-send just after the reopen ran again instead of being answered from its record"
    );
    assert_eq!(
        hits(kernel.app()).len(),
        1,
        "the re-send applied a second time"
    );
    let wall = kernel.wall_for_sim();
    let replay = kernel
        .app_mut_for_tests()
        .handle_at(hit(1, "a").intent("k"), wall);
    assert_eq!(replayed(&replay), Some("true"), "{}", body(&replay));
}

/// The sweep deletes nothing until the node has been open a full
/// `INTENT_RETENTION`, then deletes rows committed more than that before the
/// sweep runs, and keeps younger ones. A re-send whose row was swept runs
/// again: the documented limit (GUIDE §5).
#[test]
fn the_sweep_waits_a_full_retention_after_open_then_drops_older_records() {
    let (sim, app) = intent_app(0x1D7E_3102);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let opened_at = kernel.wall_for_sim();
    // k1 commits at the open, k2 a minute short of a retention after it.
    let first = run_kernel(
        &sim,
        &mut kernel,
        vec![
            (0, hit(1, "a").intent("k1")),
            (DAY - MIN, hit(2, "b").intent("k2")),
        ],
        DAY - MIN,
    );
    assert_eq!(first, [answered(200, "\"1\""), answered(200, "\"2\"")]);
    assert_eq!(
        recorded(kernel.app()),
        ["k1", "k2"],
        "a minute short of a retention after the open, the record holds both"
    );
    let k1 = intents(kernel.app())
        .into_iter()
        .find(|row| row.intent == "k1")
        .unwrap();
    assert_eq!(k1.committed_at, opened_at, "k1 commits at the open");

    // A sweep a retention after the open, which k1 (exactly a retention old)
    // survives, and one an interval after that: k1 ages out the nanosecond
    // after the first, and a sweep that leaves records waits an interval.
    run_kernel(&sim, &mut kernel, Vec::new(), DAY + HOUR + MIN);
    assert_eq!(sim.now().as_nanos(), DAY + HOUR, "the kernel's last step");
    assert_eq!(
        recorded(kernel.app()),
        ["k2"],
        "a retention and an hour after the open, k1 (committed at the open) is swept, and k2 \
         (committed 61 minutes before this sweep) is kept"
    );

    let wall = kernel.wall_for_sim();
    let app = kernel.app_mut_for_tests();
    let rerun = app.handle_at(hit(1, "a").intent("k1"), wall);
    assert_eq!(
        (rerun.status, body(&rerun), replayed(&rerun)),
        (200, "\"3\"".to_string(), None),
        "a re-send whose record was swept runs again"
    );
    let replay = app.handle_at(hit(2, "b").intent("k2"), wall);
    assert_eq!(
        (replay.status, body(&replay), replayed(&replay)),
        (200, "\"2\"".to_string(), Some("true")),
        "a re-send whose record is younger than a retention is answered from it"
    );
    assert_eq!(hits(kernel.app()).len(), 3);
}

/// A sweep deletes at most `INTENT_SWEEP_BATCH` (4096) rows. After a full
/// batch it is due again at once, so a backlog drains at one wall time
/// rather than one batch a sweep interval.
#[test]
fn a_full_batch_is_swept_again_without_waiting_an_interval() {
    let (sim, mut app) = intent_app(0x1D7E_3103);
    let db = app.db_for_tests();
    let mut group = db.begin_group().unwrap();
    let access = group.intent_access();
    group
        .stage(|tx| -> Result<(), std::io::Error> {
            for i in 1..=4097u64 {
                tx.put_intent(
                    &IntentRow {
                        id: Id::from_raw(i),
                        intent: format!("old-{i}"),
                        principal: None,
                        route: "POST /hits/:id".to_string(),
                        fingerprint: [0; 32],
                        committed_at: WallTime::from_nanos(SEC),
                        status: 200,
                        reply: IntentReply::Credential,
                    },
                    &access,
                );
            }
            Ok(())
        })
        .unwrap();
    group.commit().unwrap();

    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), u64::MAX);
    sim.clock().sleep(Duration::from_nanos(DAY));
    let mut left = vec![intents(kernel.app()).len()];
    let parked = loop {
        match kernel.step(&mut source).unwrap() {
            Step::Worked => {
                let now = intents(kernel.app()).len();
                if left.last() != Some(&now) {
                    left.push(now);
                }
            }
            Step::Idle { deadline } => break deadline,
        }
    };
    assert_eq!(
        left,
        [4097, 1, 0],
        "the rows left after each sweep: one full batch, then the last row, with no idle \
         between them"
    );
    assert_eq!(
        parked.map(Instant::as_nanos),
        Some(2 * DAY),
        "the sweep that took the last row ran at the first one's wall, a retention after the \
         open, and left the record empty, so the next is due a retention after that"
    );
}

/// The sweep's progress check names the record, not only its id: a client
/// re-sends the last-deleted intent between a full batch and the next sweep
/// (the same id, a newer `committed_at`) and the clock then jumps past the
/// new record's retention with no open. That record is older than the next
/// bound, legitimately, so the kernel must sweep it rather than call it a
/// delete that did not land.
#[test]
fn a_recommitted_id_is_not_a_delete_that_did_not_land() {
    let (sim, mut app) = intent_app(0x1D7E_3108);
    stage_intents(
        &mut app,
        (1..=4097u64).map(|i| (i, WallTime::from_nanos(SEC))),
    );
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), u64::MAX);
    sim.clock().sleep(Duration::from_nanos(DAY));
    while intents(kernel.app()).len() != 1 {
        assert!(matches!(kernel.step(&mut source).unwrap(), Step::Worked));
    }
    // Ids 1..=4096 went, 4096 last. The client re-sends it: a new record.
    let now = sim.clock().wall();
    stage_intents(kernel.app_mut_for_tests(), [(4096, now)]);
    sim.clock().sleep(Duration::from_nanos(2 * DAY));
    while !matches!(kernel.step(&mut source).unwrap(), Step::Idle { .. }) {}
    assert!(
        intents(kernel.app()).is_empty(),
        "the re-committed record, a retention old by the next sweep, was swept with the last one"
    );
}

/// Stages each `(id, committed_at)` straight into the record, as its own row.
fn stage_intents(app: &mut App, rows: impl IntoIterator<Item = (u64, WallTime)>) {
    let db = app.db_for_tests();
    let mut group = db.begin_group().unwrap();
    let access = group.intent_access();
    group
        .stage(|tx| -> Result<(), std::io::Error> {
            for (id, at) in rows {
                tx.put_intent(&backlog_row(id, at), &access);
            }
            Ok(())
        })
        .unwrap();
    group.commit().unwrap();
}

/// A record of a write that minted a credential, so it keeps no body.
fn backlog_row(id: u64, at: WallTime) -> IntentRow {
    IntentRow {
        id: Id::from_raw(id),
        intent: format!("k{id}"),
        principal: None,
        route: "POST /hits/:id".to_string(),
        fingerprint: [0; 32],
        committed_at: at,
        status: 200,
        reply: IntentReply::Credential,
    }
}

/// A sweep step costs the records it deletes, not the table (final review
/// C1): it reads `charpente.intents`'s `committed_at` index from the oldest
/// entry and stops at the first young one, so draining 4097 aged records
/// from among 10_000 younger ones reads about 4097 entries. A walk in id
/// order, which is hash order, re-reads every young row below where it stops
/// on every step and the whole table to find the earliest: about 34_000 rows
/// here, and quadratic in the write rate on a loaded node.
#[test]
fn a_sweep_reads_the_records_it_deletes_not_the_table() {
    let (sim, mut app) = intent_app(0x1D7E_3107);
    let young = WallTime::from_nanos(sim.clock().wall().as_nanos() + HOUR);
    let mut state = 0x1D7E_3107;
    let rows: Vec<(u64, WallTime)> = (0..14_097)
        .map(|i| {
            let at = if i < 4_097 {
                WallTime::from_nanos(SEC)
            } else {
                young
            };
            (splitmix64(&mut state), at)
        })
        .collect();
    stage_intents(&mut app, rows);

    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), u64::MAX);
    sim.clock().sleep(Duration::from_nanos(DAY));
    let walked = kernel.app().db().index_entries_walked();
    let mut left = vec![intents(kernel.app()).len()];
    while let Step::Worked = kernel.step(&mut source).unwrap() {
        let now = intents(kernel.app()).len();
        if left.last() != Some(&now) {
            left.push(now);
        }
    }
    let walked = kernel.app().db().index_entries_walked() - walked;
    assert_eq!(
        left,
        [14_097, 10_001, 10_000],
        "a full batch of 4096 aged records, then the last one, and every young one kept"
    );
    assert!(
        (4_097..=2 * 4_097).contains(&walked),
        "the sweeps that deleted 4097 records read {walked} index entries: at least one per \
         record deleted, and at most twice that, never the 10_000 young ones each step"
    );
}

/// A record whose retention would end past what a `WallTime` can hold, which
/// no node commits (the request path stamps its step's wall), stops the
/// kernel at the sweep that reads it with a named refusal, rather than
/// panicking in every sweep.
#[test]
fn a_record_whose_retention_overflows_the_clock_is_refused_by_name() {
    let (sim, mut app) = intent_app(0x1D7E_3108);
    let at = WallTime::from_nanos(u64::MAX - HOUR);
    stage_intents(&mut app, [(7, at)]);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), u64::MAX);
    sim.clock().sleep(Duration::from_nanos(DAY));
    let stop = loop {
        match kernel.step(&mut source) {
            Ok(Step::Worked) => {}
            Ok(Step::Idle { .. }) => panic!("the sweep parked instead of refusing"),
            Err(e) => break e,
        }
    };
    assert!(Refusal::of(&stop).is_some(), "a named refusal: {stop}");
    assert_eq!(
        stop.to_string(),
        format!(
            "refusing to schedule the intent sweep: `charpente.intents` holds a record \
             committed at {at} ({} ns), which no node's clock reads, so its retention ends past \
             the last time this node can count to. The request path stamps a record with its \
             step's wall time, so this one was written some other way, or the store is corrupt: \
             restore this node from a replica or backup",
            u64::MAX - HOUR
        )
    );
}

/// A sweep that leaves the record empty is next due a full retention later,
/// since a record committed from then on cannot age out sooner, so an idle
/// node sweeps once a day. A record committed in between is still deleted
/// the nanosecond after it ages out, not on the daily cadence.
#[test]
fn an_empty_table_schedules_the_next_sweep_a_full_retention_out() {
    let (sim, app) = intent_app(0x1D7E_3105);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), u64::MAX);
    sim.clock().sleep(Duration::from_nanos(DAY));
    let parked = loop {
        if let Step::Idle { deadline } = kernel.step(&mut source).unwrap() {
            break deadline;
        }
    };
    assert_eq!(
        parked.map(Instant::as_nanos),
        Some(2 * DAY),
        "after the first sweep found the record empty, the kernel parks for a full retention: \
         nothing, the next sweep included, is due sooner (the platform's daily session sweep is \
         due then too)"
    );

    let committed = DAY + 6 * HOUR;
    run_kernel(
        &sim,
        &mut kernel,
        vec![(committed, hit(1, "a").intent("k"))],
        committed + DAY,
    );
    assert_eq!(
        recorded(kernel.app()),
        ["k"],
        "a retention after its commit, to the nanosecond, the record is not yet older"
    );
    assert_eq!(
        sim.now().as_nanos(),
        2 * DAY,
        "the kernel's last step was the sweep the empty record scheduled, which found k young"
    );
    run_kernel(&sim, &mut kernel, Vec::new(), committed + DAY + SEC);
    assert_eq!(
        recorded(kernel.app()),
        Vec::<String>::new(),
        "the sweep due the nanosecond after k aged out deleted it"
    );
    assert_eq!(sim.now().as_nanos(), committed + DAY + 1);
}

/// A sweep that leaves records is next due when the oldest left ages out:
/// the nanosecond after its `committed_at + INTENT_RETENTION`, since the
/// bound is strict, so the record exactly at that time is deleted by that
/// sweep and time moves on rather than re-running it at one instant. And no
/// sooner than `INTENT_SWEEP_INTERVAL` after the last sweep, so a record that
/// ages out a minute after another waits for the next interval.
#[test]
fn a_sweep_is_due_when_the_oldest_record_ages_out_but_an_interval_apart() {
    let (sim, app) = intent_app(0x1D7E_3106);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    // The first sweep, at DAY, finds the record empty and is next due at
    // 2·DAY, which finds a and b young.
    let a = DAY + 6 * HOUR;
    let b = a + MIN;
    run_kernel(
        &sim,
        &mut kernel,
        vec![(a, hit(1, "a").intent("a")), (b, hit(2, "b").intent("b"))],
        a + DAY,
    );
    assert_eq!(
        recorded(kernel.app()),
        ["a", "b"],
        "a retention after a's commit, to the nanosecond, a is not yet older"
    );

    run_kernel(&sim, &mut kernel, Vec::new(), a + DAY + SEC);
    assert_eq!(
        recorded(kernel.app()),
        ["b"],
        "the sweep due the nanosecond after a aged out deleted it"
    );
    assert_eq!(
        sim.now().as_nanos(),
        a + DAY + 1,
        "that sweep ran once and time moved on: it was not due again at its own instant"
    );

    run_kernel(&sim, &mut kernel, Vec::new(), b + DAY + SEC);
    assert_eq!(
        recorded(kernel.app()),
        ["b"],
        "b aged out a minute after a, but the sweep that left it waits an interval"
    );

    run_kernel(&sim, &mut kernel, Vec::new(), a + DAY + HOUR + SEC);
    assert_eq!(
        recorded(kernel.app()),
        Vec::<String>::new(),
        "an interval after the sweep that deleted a, b is gone"
    );
    assert_eq!(sim.now().as_nanos(), a + DAY + 1 + HOUR);
}

/// A promotion counts as an open (spec §4.4): clients have just regained a
/// primary. A node that was a follower for 12 hours, and then is promoted,
/// keeps a 3-day-old record for a full retention past the promotion, and
/// sweeps it after.
#[test]
fn a_promotion_restarts_the_retention_clock() {
    let sim = Sim::with_faults(0x1D7E_3104, FaultConfig::none());
    let host = sim.host("f");
    // An earlier life of this node, as a single node, records k.
    let app = open_app(Box::new(host.disk()), Box::new(host.entropy()));
    let mut kernel = Kernel::new(app, Box::new(host.clock())).unwrap();
    let first = run_kernel(
        &sim,
        &mut kernel,
        vec![(SEC, hit(1, "a").intent("k"))],
        2 * SEC,
    );
    assert_eq!(first, [answered(200, "\"1\"")]);
    drop(kernel);

    // Three days later it reopens as a follower, which sweeps nothing.
    sim.clock().sleep(Duration::from_secs(3 * 86_400));
    host.restart();
    let mut app = open_app(Box::new(host.disk()), Box::new(host.entropy()));
    let cfg = ReplConfig {
        listen: Some("f:1".to_string()),
        initial_role: Role::Follower {
            primary: "p:1".to_string(),
        },
        peer_secret: None,
        strict_witnesses: false,
    };
    let (repl, _) = Repl::open(
        Box::new(host.net()),
        Box::new(host.disk()),
        cfg,
        app.db_for_tests(),
    )
    .unwrap();
    let mut kernel = Kernel::with_replication(app, Box::new(host.clock()), repl).unwrap();
    assert!(!kernel.app().db().writes_allowed(), "it opens a follower");

    // Promoted 12 hours after it opened, at `asked` or within the second
    // after it.
    sim.clock().sleep(Duration::from_nanos(12 * HOUR));
    let asked = sim.now().as_nanos();
    let ctrl = sim.host("cli").net().connect("f:1").unwrap();
    ctrl.send(&encode(&Msg::CtrlPromote { secret: None }))
        .unwrap();
    run_kernel(&sim, &mut kernel, Vec::new(), asked + SEC);
    let mut buf = vec![0u8; MAX_MESSAGE_BYTES];
    let n = ctrl
        .recv(&mut buf)
        .unwrap()
        .expect("the promote was answered");
    let reply = decode(&buf[..n]).unwrap();
    assert!(matches!(reply, Msg::CtrlOk { .. }), "{reply:?}");
    assert!(kernel.app().db().writes_allowed(), "the promote opened it");

    let again = run_kernel(
        &sim,
        &mut kernel,
        vec![(asked + SEC, hit(1, "a").intent("k"))],
        asked + 2 * SEC,
    );
    assert_eq!(
        again, first,
        "a re-send just after the promotion ran again instead of being answered from its record"
    );

    sim.clock().sleep(Duration::from_nanos(
        asked + DAY - MIN - sim.now().as_nanos(),
    ));
    run_kernel(&sim, &mut kernel, Vec::new(), asked + DAY - MIN + SEC);
    assert_eq!(
        recorded(kernel.app()),
        ["k"],
        "a minute short of a retention after the promotion, and a retention and 12 hours \
         after the follower opened, the record is kept"
    );

    sim.clock().sleep(Duration::from_nanos(
        asked + DAY + MIN - sim.now().as_nanos(),
    ));
    run_kernel(&sim, &mut kernel, Vec::new(), asked + DAY + MIN + SEC);
    assert_eq!(
        recorded(kernel.app()),
        Vec::<String>::new(),
        "a retention after the promotion, the sweep deleted the 3-day-old record"
    );
}

// ---------------------------------------- the sweep under injected faults

/// The faulted property's base, pinned so the property examines the same
/// universes every run (`run_universes_swarm_with!`); `CHARPENTE_BASE_SEED`
/// re-bases it.
const SWEEP_BASE: u64 = 0x1D7E_5A00;
const SWEEP_UNIVERSES: u64 = 512;
/// `INTENT_SWEEP_INTERVAL`, in nanoseconds.
const INTERVAL: u64 = INTENT_SWEEP_INTERVAL.as_nanos() as u64;
/// Boots per open attempt (`boot_through_fallout`), open attempts per boot
/// of the node, and reopens per planned life after its kernel stops.
const SWEEP_BOOTS: u32 = 8;
const SWEEP_OPENS: u32 = 16;
const SWEEP_STOPS: u32 = 16;

// The coverage the checks mark, each at most once per universe.
/// The sweep deleted a record in a life that met an injected fault between
/// its open and its end: the sweep deleted under faults.
const SWEPT_UNDER_FAULTS: &str = "intent:swept-under-faults";
/// A power cycle came before a record committed in the life it ended aged
/// out.
const POWER_CYCLE_BEFORE_AGE_OUT: &str = "intent:power-cycle-before-age-out";
/// A re-send was answered from a record that had aged out by its commit
/// before the node's latest open, which alone still kept it.
const OPEN_TERM_HELD: &str = "intent:open-term-held";
/// A re-send was answered, after its life's first sweep was due, from a
/// record committed before then.
const HELD_PAST_A_SWEEP: &str = "intent:held-past-a-sweep";
/// A write ran again once its record could have aged out.
const RAN_AGAIN_AFTER_AGE_OUT: &str = "intent:ran-again-after-age-out";
/// The settle's sweeps took every record, the faulted span's and its own.
const AGED_OUT_IN_SETTLE: &str = "intent:aged-out-in-settle";

/// The swarm's sampled disk axes less its two durable-corruption axes, plus
/// the clock axes. A bit flip or a misdirected write cuts the log back at
/// recovery, but to a consistent prefix: a write and its record share one
/// frame, so a cut can drop both, never one, and the safety and atomicity
/// checks would hold. Only the end's ack check would have to excuse a cut
/// acked write (`checks::Losses`). The axes are off for the
/// house's reason instead: a property that judges something else leaves them
/// to their own suites, as clock.rs's `clock_axes` and charpente-core's
/// `the_store_never_outruns_the_log_across_process_restarts_and_power_cycles`
/// do. The downtime jump is the case the open term
/// exists for, so it is on in three universes of four; step-backs are on
/// in half, at clock.rs's rates, and their sizes and the skew's span
/// `CLOCK_TOLERANCE`. Drawn from a stream keyed by the universe's seed
/// alone.
fn sweep_axes(seed: u64, cfg: &mut FaultConfig) {
    let mut state = seed ^ 0x1D7E_C10C;
    let mut rng = Rng::new(splitmix64(&mut state));
    cfg.bit_flip = 0.0;
    cfg.misdirected_write = 0.0;
    cfg.clock_skew = rng.between(0, 120 * SEC) as i64;
    cfg.clock_step_back = if rng.chance(0.5) {
        (
            rng.between(5, 80) as f64 / 10_000.0,
            Duration::from_secs(120),
        )
    } else {
        (0.0, Duration::ZERO)
    };
    cfg.clock_downtime = if rng.chance(0.75) {
        (0.5, Duration::from_secs(3 * 86_400))
    } else {
        (0.0, Duration::ZERO)
    };
}

/// One planned life of the node: how long it runs in virtual time, what it
/// is asked and when (an offset and a write's index, a first copy or a
/// re-send), whether it ends in a power cycle, and how long the node stays
/// down after.
struct Planned {
    length: u64,
    asks: Vec<(u64, usize)>,
    power_cycle: bool,
    gap: u64,
}

/// Two to four lives, at least one of them open past a retention, so its
/// sweep runs under the faults, and asked again after that sweep is due.
/// Each ask is a new write under a fresh id or, two times in five, a re-send
/// of an earlier one under its first copy's id, so re-sends land at every
/// delay, inside and outside their retention. A fifth of the gaps outlast a
/// retention, as do half the clock's downtime jumps.
fn plan(rng: &mut Rng) -> (Vec<Planned>, usize) {
    let count = rng.between(2, 4) as usize;
    let long = rng.below(count as u64) as usize;
    let mut writes = 0;
    let mut lives = Vec::with_capacity(count);
    for i in 0..count {
        let length = if i == long || rng.chance(0.25) {
            DAY + rng.between(HOUR, 8 * HOUR)
        } else {
            rng.between(10 * MIN, 8 * HOUR)
        };
        let n = rng.between(3, 8);
        let mut times: Vec<u64> = (0..n).map(|_| rng.below(length)).collect();
        if length > DAY {
            let late = rng.between(2, 5);
            times.extend((0..late).map(|_| rng.between(DAY, length)));
        }
        times.sort_unstable();
        let mut asks = Vec::with_capacity(times.len());
        for at in times {
            let write = if writes > 0 && rng.chance(0.4) {
                rng.below(writes as u64) as usize
            } else {
                writes += 1;
                writes - 1
            };
            asks.push((at, write));
        }
        let gap = match rng.below(10) {
            0..5 => rng.between(SEC, 10 * MIN),
            5..8 => rng.between(HOUR, 20 * HOUR),
            _ => rng.between(DAY, 2 * DAY),
        };
        lives.push(Planned {
            length,
            asks,
            power_cycle: rng.chance(0.7),
            gap,
        });
    }
    (lives, writes)
}

fn note(write: usize) -> String {
    format!("w{write}")
}

/// Write `w`'s request: its note is its intent id, so a hit names its write.
fn stamped(write: usize) -> Request {
    Request::new(Method::Post, "/stamped")
        .json(&note(write))
        .intent(note(write))
}

fn wt(nanos: u64) -> WallTime {
    WallTime::from_nanos(nanos)
}

fn fallout(sim: &Sim, text: &str) -> bool {
    is_fault_fallout(text) || clock_fallout(sim, text)
}

/// How many disk, crash or clock faults have fired in this universe so far.
fn faults_fired(sim: &Sim) -> u64 {
    sim.coverage()
        .iter()
        .filter(|(key, _)| {
            key.starts_with("fault:")
                || key.starts_with("crash:")
                || **key == "clock:stepped-back"
                || **key == "clock:downtime"
        })
        .map(|(_, &n)| n)
        .sum()
}

/// A supervisor's restart after a failed open: a power cycle when the disk
/// crashed, since only that brings it back, and the process otherwise.
fn reboot(sim: &Sim) {
    if sim.disk_crashed() {
        sim.restart();
    } else {
        sim.restart_process();
    }
}

/// One life of the node, in the kernel's walls: the one it opened at, and
/// the latest any of its steps read. And the faults fired by its open and by
/// its end, whether the sweep deleted a record in it, and the clock's wall
/// at the first power cycle after it.
struct Life {
    open: u64,
    end: u64,
    faults_at_open: u64,
    faults_at_end: Option<u64>,
    swept: bool,
    power_cycle: Option<u64>,
}

impl Life {
    fn opened(sim: &Sim, open: u64) -> Life {
        Life {
            open,
            end: open,
            faults_at_open: faults_fired(sim),
            faults_at_end: None,
            swept: false,
            power_cycle: None,
        }
    }
}

/// An answer, at the wall of the step that gave it.
struct Answer {
    write: usize,
    life: usize,
    wall: u64,
    status: u16,
    body: String,
}

/// A run of a write, as the store holds it: its hit's id, the wall it
/// committed at, and the life and the answer of the step that committed it.
#[derive(Clone, Copy)]
struct Commit {
    hit: u64,
    at: u64,
    life: usize,
    seq: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    /// A boot in the faulted span, before its kernel is built.
    Boot,
    /// After a step of a life, in the faulted span or the settle.
    Step,
    /// The settle's boot.
    Settle,
    /// The end of the settle.
    End,
}

#[derive(Default)]
struct Rig {
    lives: Vec<Life>,
    answers: Vec<Answer>,
    marks: BTreeSet<&'static str>,
    /// The intent ids the store held at the latest check whose read
    /// succeeded.
    held: BTreeSet<String>,
}

impl Rig {
    /// A power cycle or a process restart, after a life.
    fn restart(&mut self, sim: &Sim, power: bool) {
        if power {
            let wall = sim.clock().wall().as_nanos();
            if let Some(life) = self.lives.last_mut() {
                life.power_cycle.get_or_insert(wall.max(life.end));
            }
            sim.restart();
        } else {
            sim.restart_process();
        }
    }

    /// Whether a record committed at wall `at` in life `from` stayed inside
    /// its retention up to wall `until` in life `to`, by the kernel's own
    /// rule: a sweep at wall `W` in a life opened at `O` deletes it only once
    /// `W >= O + INTENT_RETENTION` (it waits a retention after the open) and
    /// `W > at + INTENT_RETENTION` (its bound is strict). So it is live while
    /// no life since its commit read such a wall.
    fn live(&self, at: u64, from: usize, to: usize, until: u64) -> bool {
        (from..=to).all(|i| {
            let life = &self.lives[i];
            let latest = if i == to { until } else { life.end };
            latest < life.open + DAY || latest <= at + DAY
        })
    }

    /// The store's runs by intent id, in commit order. A hit's tag is the
    /// wall it committed at, and the step that commits a write answers it,
    /// even when the commit fails, so each run names its step's answer.
    fn commits(&self, hits: &[Hit]) -> Result<BTreeMap<String, Vec<Commit>>, String> {
        let mut commits: BTreeMap<String, Vec<Commit>> = BTreeMap::new();
        for hit in hits {
            let write = hit.note.strip_prefix('w').and_then(|w| w.parse().ok());
            let seq = self
                .answers
                .iter()
                .position(|a| a.wall == hit.tag && Some(a.write) == write)
                .ok_or_else(|| {
                    format!(
                        "rig: write `{}` committed at {} as hit {}, and no step at that wall \
                         answered it, though the step that commits a write answers it",
                        hit.note,
                        wt(hit.tag),
                        hit.id.raw()
                    )
                })?;
            commits.entry(hit.note.clone()).or_default().push(Commit {
                hit: hit.id.raw(),
                at: hit.tag,
                life: self.answers[seq].life,
                seq,
            });
        }
        Ok(commits)
    }

    /// Checks the store at a boot, before its kernel is built, or at the
    /// end, and returns how many records it holds. A boot's read that an
    /// injected fault stops skips its check; the settle's and the end's
    /// reads meet no fault.
    fn check(&mut self, sim: &Sim, app: &App, at: Check) -> Result<usize, String> {
        let read = app
            .db()
            .snapshot()
            .and_then(|snap| Ok((snap.scan::<Hit>()?, snap.scan::<IntentRow>()?)));
        let (hits, rows) = match read {
            Ok(store) => store,
            Err(e)
                if matches!(at, Check::Boot | Check::Step) && is_fault_fallout(&e.to_string()) =>
            {
                return Ok(0);
            }
            Err(e) => return Err(format!("reading the store: {e}")),
        };
        let commits = self.commits(&hits)?;

        // Safety, seen from outside: a re-send runs again, and so adds a hit,
        // only once the record its write's last run left may have aged out.
        for (intent, runs) in &commits {
            for pair in runs.windows(2) {
                let (first, again) = (pair[0], pair[1]);
                if self.live(first.at, first.life, again.life, again.at) {
                    let open = self.lives[again.life].open;
                    return Err(format!(
                        "write `{intent}` ran again while its record was live: committed_at \
                         {}, ran again at {} on a node opened at {}, so its record ages out at \
                         max(committed_at, latest open) + INTENT_RETENTION = {}, after the \
                         re-run, and no wall the node read since the commit reached its \
                         age-out — a sweep dropped a live record, or the write committed \
                         without it",
                        wt(first.at),
                        wt(again.at),
                        wt(open),
                        wt(first.at.max(open) + DAY)
                    ));
                }
                self.marks.insert(RAN_AGAIN_AFTER_AGE_OUT);
            }
        }

        // Atomicity: a record is its write's latest run's, committed with it
        // and holding its reply, and a run whose record is gone could have
        // aged out.
        let mut recorded = BTreeSet::new();
        for row in &rows {
            let Some(run) = commits.get(&row.intent).and_then(|runs| runs.last()) else {
                return Err(format!(
                    "the record of `{}`, committed_at {}, has no write: no hit carries its id",
                    row.intent, row.committed_at
                ));
            };
            let reply = format!("\"{}\"", run.hit).into_bytes();
            let kept = matches!(&row.reply, IntentReply::Kept { body, .. } if *body == reply);
            if row.committed_at.as_nanos() != run.at || !kept {
                return Err(format!(
                    "the record of `{}` is not its write's latest run's: it was committed at {} \
                     and keeps {:?}, and the write last committed at {} as hit {}",
                    row.intent,
                    row.committed_at,
                    row.reply,
                    wt(run.at),
                    run.hit
                ));
            }
            recorded.insert(row.intent.as_str());
        }
        for (intent, runs) in &commits {
            if recorded.contains(intent.as_str()) {
                continue;
            }
            let run = runs.last().expect("an intent is listed for its runs");
            let last = self.lives.len() - 1;
            let end = self.lives[last].end;
            if self.live(run.at, run.life, last, end) {
                return Err(format!(
                    "write `{intent}` committed at {} and its record is gone, yet no wall the \
                     node read since reached its age-out (the latest open {}, the latest wall \
                     {}) — a sweep dropped a live record, or the write committed without it",
                    wt(run.at),
                    wt(self.lives[last].open),
                    wt(end)
                ));
            }
            // Held at the last read and gone now, its hit kept: the sweep
            // took it, in the latest life, since nothing else deletes one.
            if self.held.contains(intent) {
                self.lives[last].swept = true;
            }
        }
        // A deletion is seen at the read after it, which may be the next
        // boot's, so a life is judged once it has ended and been read since.
        if self.lives.last().is_some_and(|life| {
            life.swept && life.faults_at_end.is_some_and(|f| f > life.faults_at_open)
        }) {
            self.marks.insert(SWEPT_UNDER_FAULTS);
        }
        self.held = recorded.iter().map(|intent| intent.to_string()).collect();
        if at == Check::End {
            self.check_end(sim, &commits, &rows)?;
        }
        Ok(rows.len())
    }

    /// Liveness over the records the settle left, every answer against the
    /// store, and the coverage only the whole run shows.
    fn check_end(
        &mut self,
        sim: &Sim,
        commits: &BTreeMap<String, Vec<Commit>>,
        rows: &[IntentRow],
    ) -> Result<(), String> {
        let settle = self.lives.last().expect("the settle opened");
        let (open, end) = (settle.open, settle.end);
        // A sweep that leaves records is due again by the next age-out, and
        // an interval after itself at the latest, so a record still held an
        // interval past its age-out was never taken.
        for row in rows {
            let ages_out = row.committed_at.as_nanos().max(open) + DAY;
            if ages_out + INTERVAL <= end {
                return Err(format!(
                    "the record of `{}`, committed_at {}, aged out at {} (max(committed_at, \
                     latest open {}) + INTENT_RETENTION) and is still held at {}, more than \
                     INTENT_SWEEP_INTERVAL later — the sweep never took it",
                    row.intent,
                    row.committed_at,
                    wt(ages_out),
                    wt(open),
                    wt(end)
                ));
            }
        }

        // Every answer is a 200 carrying its run's reply, its own step's or
        // the one its record kept, or a 5xx naming fault fallout.
        for (seq, answer) in self.answers.iter().enumerate() {
            let intent = note(answer.write);
            match answer.status {
                200 => {}
                500..=599 if fallout(sim, &answer.body) => continue,
                status => {
                    return Err(format!(
                        "write `{intent}` was answered {status} {} at {}: under the faults a \
                         write is answered 200, or a 5xx naming their fallout",
                        answer.body,
                        wt(answer.wall)
                    ));
                }
            }
            let runs = commits.get(&intent).map_or(&[][..], Vec::as_slice);
            let own = runs
                .iter()
                .find(|c| c.at == answer.wall && c.life == answer.life);
            let Some(run) = own.or_else(|| runs.iter().rev().find(|c| c.seq < seq)) else {
                return Err(format!(
                    "write `{intent}` was answered 200 at {}, and the store holds no run of it \
                     from then or before: an ack for a write that never became durable",
                    wt(answer.wall)
                ));
            };
            let reply = format!("\"{}\"", run.hit);
            if answer.body != reply {
                return Err(format!(
                    "write `{intent}` was answered 200 {} at {}, not {reply}, the reply of its run \
                     committed at {}",
                    answer.body,
                    wt(answer.wall),
                    wt(run.at)
                ));
            }
            if own.is_none() && self.live(run.at, run.life, answer.life, answer.wall) {
                let open = self.lives[answer.life].open;
                if run.life < answer.life && run.at + DAY < open {
                    self.marks.insert(OPEN_TERM_HELD);
                }
                if answer.wall >= open + DAY && run.at < open + DAY {
                    self.marks.insert(HELD_PAST_A_SWEEP);
                }
            }
        }

        let cycled = commits.values().flatten().any(|run| {
            let life = &self.lives[run.life];
            life.power_cycle
                .is_some_and(|cycle| run.at.max(life.open) + DAY > cycle)
        });
        if cycled {
            self.marks.insert(POWER_CYCLE_BEFORE_AGE_OUT);
        }
        Ok(())
    }
}

/// Boots the node and builds its kernel, as a supervisor would: through
/// fault fallout, and waiting out a refusal for the clock until the instant
/// it names. Checks the store at each boot. `None` when every attempt met
/// fallout or a boot gave the universe up.
fn open_node(sim: &Sim, rig: &mut Rig, at: Check) -> Result<Option<Kernel>, String> {
    for _ in 0..SWEEP_OPENS {
        let booted = boot_through_fallout(
            sim,
            SWEEP_BOOTS,
            |text| fallout(sim, text),
            || try_open_app(Box::new(sim.disk()), Box::new(sim.entropy())),
        )
        .map_err(|e| format!("a boot failed, and no injected fault explains it: {e}"))?;
        let Some(app) = booted else {
            if sim.gave_up().is_some() {
                return Ok(None);
            }
            reboot(sim);
            continue;
        };
        rig.check(sim, &app, at)?;
        let text = match Kernel::new(app, Box::new(sim.clock())) {
            // `Kernel::run`'s preamble, since this rig drives `step`.
            Ok(mut kernel) => match kernel.app_mut_for_tests().db_for_tests().migrate_schema() {
                Ok(()) => {
                    let open = kernel.wall_for_sim().as_nanos();
                    rig.lives.push(Life::opened(sim, open));
                    return Ok(Some(kernel));
                }
                Err(e) => e.to_string(),
            },
            Err(e) => e.to_string(),
        };
        if let Some(after) = clock_reopens_after(&text).filter(|_| clock_fallout(sim, &text)) {
            let wait = after
                .as_nanos()
                .saturating_sub(sim.clock().wall().as_nanos())
                + SEC;
            sim.clock().sleep(Duration::from_nanos(wait));
            reboot(sim);
            continue;
        }
        if !fallout(sim, &text) {
            return Err(format!(
                "the node did not open, and no injected fault explains it: {text}"
            ));
        }
        reboot(sim);
    }
    Ok(None)
}

/// Steps `kernel` until nothing is left inside virtual time `horizon`, or
/// until it stops, sending each `(at, write)` at its virtual time, and
/// records each answer at the wall of the step that gave it and the life's
/// latest wall. Checks the store after every step (`Check::Step`), so a
/// record the sweep took early is caught at the step that took it. Returns
/// how many of `asks` the life took (all of them unless it stopped, else
/// those due by then) and the stop's text.
fn run_life(
    sim: &Sim,
    rig: &mut Rig,
    kernel: &mut Kernel,
    asks: &[(u64, usize)],
    horizon: u64,
) -> Result<(usize, Option<String>), String> {
    let life = rig.lives.len() - 1;
    let mut source = SimSource::new(Box::new(sim.clock()), horizon);
    for &(at, write) in asks {
        source.push_at(at, stamped(write));
    }
    let slots = source.answers();
    let mut taken = vec![false; asks.len()];
    let stop = loop {
        let step = kernel.step(&mut source);
        let wall = kernel.wall_for_sim().as_nanos();
        rig.lives[life].end = rig.lives[life].end.max(wall);
        let slots = slots.lock().expect("answers lock");
        for (i, slot) in slots.iter().enumerate() {
            if let (false, Some((status, body))) = (taken[i], slot) {
                taken[i] = true;
                rig.answers.push(Answer {
                    write: asks[i].1,
                    life,
                    wall,
                    status: *status,
                    body: String::from_utf8_lossy(body).into_owned(),
                });
            }
        }
        drop(slots);
        rig.check(sim, kernel.app(), Check::Step)?;
        match step {
            Ok(Step::Worked) => {}
            Ok(Step::Idle { deadline }) => {
                if let Wake::Shutdown = source.wait_until(deadline) {
                    break None;
                }
            }
            Err(e) => break Some(e.to_string()),
        }
    };
    rig.lives[life].faults_at_end = Some(faults_fired(sim));
    let now = sim.now().as_nanos();
    let taken = match stop {
        None => asks.len(),
        Some(_) => asks.iter().take_while(|&&(at, _)| at <= now).count(),
    };
    Ok((taken, stop))
}

/// The planned lives under the universe's faults, each reopened through
/// every stop, then a fault-free settle that re-sends every write once,
/// writes a few fresh ones, and runs past every record's age-out and an
/// interval. The store is checked at every boot and after every step, and
/// the store and every answer at the end (`Rig::check`).
fn sweep_universe(sim: &mut Sim) -> Result<(), String> {
    let mut rng = Rng::new(sim.seed() ^ 0x1D7E_5EED);
    let (plan, writes) = plan(&mut rng);
    let mut rig = Rig::default();
    for planned in &plan {
        let start = sim.now().as_nanos();
        let horizon = start + planned.length;
        let mut asks: Vec<(u64, usize)> = planned
            .asks
            .iter()
            .map(|&(at, write)| (start + at, write))
            .collect();
        for _ in 0..SWEEP_STOPS {
            let Some(mut kernel) = open_node(sim, &mut rig, Check::Boot)? else {
                break;
            };
            if rng.chance(0.3) {
                sim.crash_disk_after(rng.between(20, 800));
            }
            let (taken, stop) = run_life(sim, &mut rig, &mut kernel, &asks, horizon)?;
            asks.drain(..taken);
            drop(kernel);
            let Some(stop) = stop else {
                break;
            };
            if !fallout(sim, &stop) {
                return Err(format!(
                    "the kernel stopped, and no injected fault explains it: {stop}"
                ));
            }
            let power = sim.disk_crashed() || rng.chance(0.5);
            rig.restart(sim, power);
        }
        rig.restart(sim, planned.power_cycle || sim.disk_crashed());
        sim.clock().sleep(Duration::from_nanos(planned.gap));
    }

    // The settle: a power cycle, maybe a long time down, then no injected
    // fault.
    rig.restart(sim, true);
    if rng.chance(0.5) {
        sim.clock()
            .sleep(Duration::from_nanos(rng.between(DAY, 2 * DAY)));
    }
    sim.quiesce_disk_faults();
    sim.quiesce_clock_faults();
    let Some(mut kernel) = open_node(sim, &mut rig, Check::Settle)? else {
        sim.give_up("the fault-free settle never booted", "");
        return Ok(());
    };
    let open = rig.lives.last().expect("the settle opened").open;
    let rows = kernel
        .app()
        .db()
        .snapshot()
        .and_then(|snap| snap.scan::<IntentRow>())
        .map_err(|e| format!("the settle's read: {e}"))?;
    let latest = rows
        .iter()
        .map(|row| row.committed_at.as_nanos())
        .fold(open, u64::max);
    // Every write once more at the settle's start, and one to three fresh
    // ones over its first six hours, so every settle holds records that age
    // out at different times and its sweeps have to chain to take them all.
    let start = sim.now().as_nanos();
    let mut asks: Vec<(u64, usize)> = (0..writes).map(|write| (start, write)).collect();
    let mut fresh: Vec<u64> = (0..rng.between(1, 3))
        .map(|_| rng.between(MIN, 6 * HOUR))
        .collect();
    fresh.sort_unstable();
    asks.extend(
        fresh
            .iter()
            .enumerate()
            .map(|(i, &at)| (start + at, writes + i)),
    );
    let reach = (latest - open).max(6 * HOUR);
    let horizon = start + reach + DAY + INTERVAL + 10 * MIN;
    let (_, mut stop) = run_life(sim, &mut rig, &mut kernel, &asks, horizon)?;
    if stop.is_none() {
        // Once more at the horizon itself, so the latest wall the node read,
        // which liveness is judged at, is the horizon's, not that of the last
        // step before the kernel parked.
        let wait = horizon.saturating_sub(sim.now().as_nanos());
        sim.clock().sleep(Duration::from_nanos(wait));
        stop = run_life(sim, &mut rig, &mut kernel, &[], horizon)?.1;
    }
    if let Some(stop) = stop {
        return Err(format!("the fault-free settle's kernel stopped: {stop}"));
    }
    if rig.check(sim, kernel.app(), Check::End)? == 0 {
        rig.marks.insert(AGED_OUT_IN_SETTLE);
    }
    for mark in &rig.marks {
        sim.cover(mark);
    }
    Ok(())
}

/// The sweep under injected faults (hard rule 3; spec §4.4). Each universe
/// runs two to four lives of a node under the swarm's disk faults and the
/// clock's, with power cycles, crashes and the clock's downtime jumps between
/// them, sends writes under fresh intent ids and re-sends earlier ones under
/// theirs at every delay, then settles free of faults past every record's
/// age-out. Its checks:
///
/// - **Safety**, from outside: a write's re-send runs again, adding a hit,
///   only once the record its last run left may have aged out by the
///   kernel's own rule (`Rig::live`): once a life since its commit read a
///   wall at or past its open + `INTENT_RETENTION` and past `committed_at +
///   INTENT_RETENTION`. And a write's record is never gone before then,
///   checked at every boot and after every step.
/// - **Liveness**: after the settle, no record is held an interval past its
///   age-out.
/// - **Atomicity**: every record is its write's latest run's, at the same
///   commit and with its reply, and every 200 is its run's reply.
#[test]
fn the_intent_sweep_never_drops_a_live_record_under_faults() {
    run_universes_swarm_with!(
        SWEEP_BASE,
        SWEEP_UNIVERSES,
        sweep_axes,
        sweep_universe,
        require: [
            SWEPT_UNDER_FAULTS,
            POWER_CYCLE_BEFORE_AGE_OUT,
            OPEN_TERM_HELD,
            HELD_PAST_A_SWEEP,
            RAN_AGAIN_AFTER_AGE_OUT,
            AGED_OUT_IN_SETTLE,
            "clock:downtime",
            "fault:crash",
        ]
    );
}

// ------------------------------- a backlog drained in batches, under faults

/// The backlog property's base, pinned like `SWEEP_BASE`;
/// `CHARPENTE_BASE_SEED` re-bases it.
const BACKLOG_BASE: u64 = 0x1D7E_BA00;
const BACKLOG_UNIVERSES: u64 = 32;
/// Lives the faulted phase runs, at most, before the settle.
const BACKLOG_LIVES: u32 = 6;
/// `INTENT_SWEEP_BATCH`.
const BATCH: usize = charpente::kernel::INTENT_SWEEP_BATCH;

/// A life stopped, under a crash or a disk fault, after one of its sweeps
/// had committed a full batch and before the aged records were all gone.
const STOPPED_BETWEEN_BATCHES: &str = "intent:stopped-between-batches";
/// A life after such a stop committed a full batch of what was left.
const RESUMED_THE_BATCHES: &str = "intent:resumed-the-batches";

/// The swarm's disk axes less its two durable-corruption axes, for
/// `sweep_axes`' reason, with write and read errors at most one operation in
/// a thousand, and no clock axis: the open term under the clock's jumps is
/// the property above's. A boot replays the whole backlog into the store, a
/// few hundred page writes, and at the swarm's rates of up to 15% almost no
/// boot gets through.
fn backlog_axes(_seed: u64, cfg: &mut FaultConfig) {
    cfg.bit_flip = 0.0;
    cfg.misdirected_write = 0.0;
    cfg.write_error = cfg.write_error.min(0.001);
    cfg.read_error = cfg.read_error.min(0.001);
    cfg.clock_skew = 0;
    cfg.clock_step_back = (0.0, Duration::ZERO);
    cfg.clock_downtime = (0.0, Duration::ZERO);
}

/// The records a backlog universe stages, as `(id, committed_at)`, and the
/// node's lives since.
struct Backlog {
    rows: Vec<(u64, u64)>,
    lives: Vec<Life>,
}

impl Backlog {
    /// The kernel's rule, exactly: a sweep at wall `W` in a life opened at
    /// `O` deletes a record committed at `c` only once `W >= O +
    /// INTENT_RETENTION` (it waits a retention after an open) and `W > c +
    /// INTENT_RETENTION` (its bound is strict). So a record is live while no
    /// life since it was staged read such a wall.
    fn live(&self, at: u64) -> bool {
        self.lives
            .iter()
            .all(|life| life.end < life.open + DAY || life.end <= at + DAY)
    }

    /// Checks the store: every live record is held. Returns how many records
    /// committed before `aged_before` it holds, or `None` when an injected
    /// fault stopped the read.
    fn check(&self, app: &App, aged_before: u64) -> Result<Option<usize>, String> {
        let rows = match app.db().snapshot().and_then(|s| s.scan::<IntentRow>()) {
            Ok(rows) => rows,
            Err(e) if is_fault_fallout(&e.to_string()) => return Ok(None),
            Err(e) => return Err(format!("reading the store: {e}")),
        };
        let held: BTreeSet<u64> = rows.iter().map(|row| row.id.raw()).collect();
        for &(id, at) in &self.rows {
            if !held.contains(&id) && self.live(at) {
                let life = self.lives.last().expect("a check follows a staging");
                return Err(format!(
                    "record {id}, committed_at {}, is gone though it is live: the latest life \
                     opened at {} and read {}, and no life since the record was staged read a \
                     wall at or past its open + INTENT_RETENTION and past committed_at + \
                     INTENT_RETENTION — a sweep deleted a live record",
                    wt(at),
                    wt(life.open),
                    wt(life.end)
                ));
            }
        }
        Ok(Some(
            rows.iter()
                .filter(|row| row.committed_at.as_nanos() < aged_before)
                .count(),
        ))
    }
}

/// Boots the node's app through fault fallout. `None` when every boot met
/// fallout.
fn boot_app(sim: &Sim) -> Result<Option<App>, String> {
    for _ in 0..SWEEP_OPENS {
        let booted = boot_through_fallout(
            sim,
            SWEEP_BOOTS,
            |text| fallout(sim, text),
            || try_open_app(Box::new(sim.disk()), Box::new(sim.entropy())),
        )
        .map_err(|e| format!("a boot failed, and no injected fault explains it: {e}"))?;
        if booted.is_some() || sim.gave_up().is_some() {
            return Ok(booted);
        }
        reboot(sim);
    }
    Ok(None)
}

/// Stages the backlog through fault fallout, a few hundred records a group:
/// a put is idempotent, so a group an injected fault stopped is staged again
/// after a reboot, and a committed one is durable. `false` when the faults
/// stopped it too often.
fn stage_backlog(sim: &Sim, rows: &[(u64, u64)]) -> Result<bool, String> {
    let mut app = None;
    let mut chunks = rows.chunks(512).peekable();
    for _ in 0..4 * SWEEP_OPENS * (rows.len() / 512 + 1) as u32 {
        let Some(chunk) = chunks.peek() else {
            return Ok(true);
        };
        if app.is_none() {
            app = boot_app(sim)?;
            if app.is_none() {
                return Ok(false);
            }
        }
        let db = app.as_mut().expect("booted").db_for_tests();
        let committed = db.begin_group().and_then(|mut group| {
            let access = group.intent_access();
            group
                .stage(|tx| -> std::io::Result<()> {
                    for &(id, at) in chunk.iter() {
                        tx.put_intent(&backlog_row(id, wt(at)), &access);
                    }
                    Ok(())
                })
                .expect("staging puts reads nothing, so it cannot fail");
            group.commit().map_err(|failure| failure.error)
        });
        match committed {
            Ok(()) => {
                chunks.next();
            }
            Err(e) if fallout(sim, &e.to_string()) => {
                app = None;
                reboot(sim);
            }
            Err(e) => return Err(format!("staging the backlog: {e}")),
        }
    }
    Ok(chunks.peek().is_none())
}

/// Boots the node and builds its kernel through fault fallout, checking the
/// store at each boot. `None` when every attempt met fallout.
fn boot_backlog(sim: &Sim, backlog: &Backlog, aged_before: u64) -> Result<Option<Kernel>, String> {
    for _ in 0..SWEEP_OPENS {
        let Some(app) = boot_app(sim)? else {
            return Ok(None);
        };
        backlog.check(&app, aged_before)?;
        let text = match Kernel::new(app, Box::new(sim.clock())) {
            Ok(mut kernel) => match kernel.app_mut_for_tests().db_for_tests().migrate_schema() {
                Ok(()) => return Ok(Some(kernel)),
                Err(e) => e.to_string(),
            },
            Err(e) => e.to_string(),
        };
        if !fallout(sim, &text) {
            return Err(format!(
                "the node did not open, and no injected fault explains it: {text}"
            ));
        }
        reboot(sim);
    }
    Ok(None)
}

/// One life: steps the kernel to virtual time `horizon` or until it stops,
/// checking the store after every step, and when `crash` arms a crash after
/// a full batch half the time. Returns the stop's text, whether a full batch
/// committed, and the aged records the last good read held.
fn run_backlog_life(
    sim: &Sim,
    rng: &mut Rng,
    backlog: &mut Backlog,
    kernel: &mut Kernel,
    (horizon, aged_before, crash): (u64, u64, bool),
) -> Result<(Option<String>, bool, Option<usize>), String> {
    let life = backlog.lives.len() - 1;
    let mut source = SimSource::new(Box::new(sim.clock()), horizon);
    let mut aged = None;
    let mut full = false;
    let stop = loop {
        let step = kernel.step(&mut source);
        let wall = kernel.wall_for_sim().as_nanos();
        backlog.lives[life].end = backlog.lives[life].end.max(wall);
        if let Some(left) = backlog.check(kernel.app(), aged_before)? {
            if aged.is_some_and(|before: usize| before >= left + BATCH) {
                // A full batch landed: maybe a crash before the next.
                if crash && !full && rng.chance(0.7) {
                    sim.crash_disk_after(rng.below(6));
                }
                full = true;
            }
            aged = Some(left);
        }
        match step {
            Ok(Step::Worked) => {}
            Ok(Step::Idle { deadline }) => {
                if let Wake::Shutdown = source.wait_until(deadline) {
                    break None;
                }
            }
            Err(e) => break Some(e.to_string()),
        }
    };
    Ok((stop, full, aged))
}

/// Two to three full batches of records aged out at the first sweep, among
/// younger ones that age out over the following two days, staged straight
/// into the record. Then lives under the universe's disk faults, a crash
/// armed after a full batch in half of them, each reopened through its stop,
/// then a fault-free settle past every record's age-out.
fn backlog_universe(sim: &mut Sim) -> Result<(), String> {
    let mut rng = Rng::new(sim.seed() ^ 0x1D7E_BAC1);
    let base = sim.clock().wall().as_nanos();
    let aged = 3 * BATCH + rng.between(1, 512) as usize;
    let young = rng.between(50, 200) as usize;
    let mut state = sim.seed() ^ 0x01D7_E1D5;
    let rows: Vec<(u64, u64)> = (0..aged + young)
        .map(|i| {
            let at = if i < aged {
                base - rng.between(DAY, 3 * DAY)
            } else {
                base + rng.below(6 * HOUR)
            };
            (splitmix64(&mut state), at)
        })
        .collect();
    let latest = rows.iter().map(|&(_, at)| at).max().expect("rows");
    let mut backlog = Backlog {
        rows,
        lives: Vec::new(),
    };
    if !stage_backlog(sim, &backlog.rows)? {
        sim.give_up("the backlog never committed", "");
        return Ok(());
    }

    let mut marks = BTreeSet::new();
    let mut stopped = false;
    for _ in 0..BACKLOG_LIVES {
        let Some(mut kernel) = boot_backlog(sim, &backlog, base)? else {
            break;
        };
        let open = kernel.wall_for_sim().as_nanos();
        backlog.lives.push(Life::opened(sim, open));
        let horizon = sim.now().as_nanos() + DAY + 2 * HOUR;
        let (stop, full, left) = run_backlog_life(
            sim,
            &mut rng,
            &mut backlog,
            &mut kernel,
            (horizon, base, true),
        )?;
        drop(kernel);
        if full && stopped {
            marks.insert(RESUMED_THE_BATCHES);
        }
        let Some(stop) = stop else {
            break;
        };
        if !fallout(sim, &stop) {
            return Err(format!(
                "the kernel stopped, and no injected fault explains it: {stop}"
            ));
        }
        if full && left.is_some_and(|n| n > 0) {
            marks.insert(STOPPED_BETWEEN_BATCHES);
            stopped = true;
        }
        if sim.disk_crashed() || rng.chance(0.5) {
            sim.restart();
        } else {
            sim.restart_process();
        }
    }

    // The settle: a power cycle, then no injected fault, past every record's
    // age-out and an interval.
    sim.restart();
    sim.quiesce_disk_faults();
    let Some(mut kernel) = boot_backlog(sim, &backlog, base)? else {
        sim.give_up("the fault-free settle never booted", "");
        return Ok(());
    };
    let open = kernel.wall_for_sim().as_nanos();
    backlog.lives.push(Life::opened(sim, open));
    let horizon = sim.now().as_nanos() + (latest.max(open) - open) + DAY + INTERVAL + MIN;
    let (stop, _, _) = run_backlog_life(
        sim,
        &mut rng,
        &mut backlog,
        &mut kernel,
        (horizon, base, false),
    )?;
    if let Some(stop) = stop {
        return Err(format!("the fault-free settle's kernel stopped: {stop}"));
    }
    let held = intents(kernel.app()).len();
    if held != 0 {
        return Err(format!(
            "the settle ran an interval past every record's age-out (its open {}, the latest \
             committed_at {}), and the sweep left {held} of {} records: it never finished",
            wt(open),
            wt(latest),
            backlog.rows.len()
        ));
    }
    for mark in marks {
        sim.cover(mark);
    }
    Ok(())
}

/// The sweep's multi-batch path under injected faults (hard rule 3; final
/// review, ledger line 129). Each universe stages two to three full batches
/// of aged records among younger ones, then runs the node under the swarm's
/// disk faults, with a crash armed after a full batch in half of its lives,
/// and settles free of faults. Its checks:
///
/// - **Safety**, after every step and at every boot: no record is gone while
///   it is live by the kernel's own rule (`Backlog::live`), so a crash or a
///   failed commit between batches deletes nothing live, and a reopen's open
///   term holds the rest a further retention.
/// - **Liveness**: the settle's sweeps finish the backlog, aged and young.
#[test]
fn a_backlog_drains_in_batches_through_crashes_without_dropping_a_live_record() {
    run_universes_swarm_with!(
        BACKLOG_BASE,
        BACKLOG_UNIVERSES,
        backlog_axes,
        backlog_universe,
        require: [STOPPED_BETWEEN_BATCHES, RESUMED_THE_BATCHES, "fault:crash"]
    );
}

// ----------------------------- signed deliveries under injected faults (F2)

/// The signed-delivery property's base, pinned like `SWEEP_BASE`;
/// `CHARPENTE_BASE_SEED` re-bases it.
const DELIVERY_BASE: u64 = 0x1D7E_F200;
const DELIVERY_UNIVERSES: u64 = 512;

// The coverage the checks mark, each at most once per universe.
/// A forged delivery was refused 400, `bad signature`, and applied nothing.
const FORGERY_REFUSED: &str = "intent:forgery-refused";
/// A write (a valid delivery, or a note's create) committed in the faulted
/// phase with no success reaching its sender, and the tail's re-send of it was
/// answered from its record: a lost reply.
const LOST_REPLY_ANSWERED: &str = "intent:lost-reply-answered-from-record";
/// Both copies of a valid delivery the sender sent twice were acked in the
/// faulted phase, and it applied once.
const REDELIVERY_ANSWERED: &str = "intent:redelivery-answered-from-record";

/// A delivery's body: the event it reports.
#[derive(Serialize, Deserialize)]
struct Event {
    event: u64,
    amount: u64,
}

/// How many times each event's delivery applied, keyed by its event number.
#[table(global)]
struct Applied {
    id: Id<Applied>,
    count: u64,
}

/// `signed`'s shape, counting: a delivery that applies adds one to its
/// event's `Applied` row, so one applied twice reads 2 where a put would
/// overwrite. Answers the event's count after its own.
#[route(POST "/hooks/counted", public, intent = header("X-Event-Id"), headers(sig = "X-Signature"))]
fn counted(tx: &mut Tx, sig: String, body: RawBody) -> Result<WireU64, ApiError> {
    if sig != sign(body.bytes()) {
        return Err(ApiError::BadRequest("bad signature".into()));
    }
    let id = Id::from_raw(body.json::<Event>()?.event);
    let count = tx.get(id)?.map_or(0, |row: Applied| row.count) + 1;
    tx.put(&Applied { id, count });
    Ok(WireU64(count))
}

/// The delivery universe's app: `counted` alone, on the run's disk.
fn hooks_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Applied>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![counted]))
}

/// Each event's applied count, by event number.
fn applied(app: &App) -> std::io::Result<BTreeMap<u64, u64>> {
    Ok(app
        .db()
        .snapshot()?
        .scan::<Applied>()?
        .into_iter()
        .map(|row| (row.id.raw(), row.count))
        .collect())
}

/// The swarm's sampled axes less its two durable-corruption axes, dropped as
/// `sweep_axes` drops them. A bit flip or a misdirected write cuts the log
/// back at recovery, which can drop an acked delivery and its record
/// together, so the ack check here would have to excuse it; the axes are off
/// for `sweep_axes`' house reason instead: a property that judges something
/// else leaves them to their own suites. The swarm leaves the clock axes
/// off, and so does this: the property is the intent record's, not time's.
fn delivery_axes(_seed: u64, cfg: &mut FaultConfig) {
    cfg.bit_flip = 0.0;
    cfg.misdirected_write = 0.0;
}

/// Two to six deliveries, each valid or forged and sent once or twice, a
/// millisecond apart in a drawn order, through `Drive`'s faulted phase and
/// fault-free tail, then judged over the answers and the store.
fn delivery_universe(sim: &mut Sim) -> Result<(), String> {
    let input = sim.input();
    let count = input.between("deliveries", 2, 6);
    let mut forged = BTreeMap::new();
    let mut bodies = BTreeMap::new();
    let mut sends: Vec<(u64, u64)> = Vec::new();
    for event in 1..=count {
        forged.insert(event, *input.pick("forged", &[false, true]));
        let amount = input.between("amount", 1, 1000);
        let body = serde_json::to_vec(&Event { event, amount }).expect("an Event serializes");
        bodies.insert(event, body);
        // A sender redelivers, re-signed: each copy has its own X-Timestamp.
        for copy in 0..input.between("copies", 1, 2) {
            sends.push((event, copy));
        }
    }
    input.shuffle("order", &mut sends);
    let requests: Vec<(Duration, Request)> = sends
        .iter()
        .enumerate()
        .map(|(at, &(event, copy))| {
            let sig = if forged[&event] {
                "forged".to_string()
            } else {
                sign(&bodies[&event])
            };
            let request = Request::new(Method::Post, "/hooks/counted")
                .header("X-Event-Id", format!("evt-{event}"))
                .header("X-Signature", sig)
                .header("X-Timestamp", copy.to_string())
                .raw(bodies[&event].clone());
            (Duration::from_millis(at as u64), request)
        })
        .collect();

    // The store the faulted phase left, read as the tail boots and before it
    // re-sends anything. Not read at the phase's boots, so the read draws no
    // fault the run would otherwise not.
    let in_tail = Cell::new(false);
    let landed = RefCell::new(BTreeMap::new());
    let drive = Drive::new(sim, |sim: &Sim| {
        let app = hooks_app(sim)?;
        if in_tail.get() {
            *landed.borrow_mut() = applied(&app)?;
        }
        Ok(app)
    });
    // Half the universes also crash the disk a drawn number of operations in,
    // from a stream keyed by the seed alone. The span covers the phase's
    // boot, 26 operations for this app's open when nothing fails, and two
    // per delivery's commit, so the crash lands in a boot, the kernel's
    // open, or among the deliveries.
    let mut rng = Rng::new(sim.seed() ^ 0x1D7E_F2C4);
    if rng.chance(0.5) {
        sim.crash_disk_after(rng.between(20, 30 + 2 * sends.len() as u64));
    }
    let phase = drive.faulted_phase(&requests, Duration::from_secs(1))?;
    in_tail.set(true);
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(1))? else {
        return Ok(()); // given up by name: skipped, never a pass
    };
    let landed = landed.take();
    let end =
        applied(recovered.kernel.app()).map_err(|e| format!("reading the tail's store: {e}"))?;

    // The store: no forged delivery applied, and none applied twice.
    for (&event, &n) in &end {
        match forged.get(&event) {
            Some(false) => {}
            Some(true) => {
                return Err(format!(
                    "the forged delivery evt-{event} applied: the store holds its Applied row at \
                     {n}, and a delivery whose X-Signature does not verify must apply nothing"
                ));
            }
            None => {
                return Err(format!(
                    "the store holds an Applied row for event {event}, which no delivery named"
                ));
            }
        }
        if n != 1 {
            return Err(format!(
                "evt-{event} applied {n} times: a signed delivery applies once, however often \
                 its sender sends it and the tail re-sends it"
            ));
        }
    }

    // Each send's answer: the tail's to a send it re-sent, else the phase's.
    let mut marks = BTreeSet::new();
    for (i, &(event, copy)) in sends.iter().enumerate() {
        let got = recovered.resent[i]
            .as_ref()
            .or(phase.answers[i].as_ref())
            .map(|(status, body)| answered(*status, &String::from_utf8_lossy(body)));
        let sent = format!("evt-{event} (X-Timestamp {copy})");
        if forged[&event] {
            if got != Some(answered(400, "{\"error\":\"bad signature\"}")) {
                return Err(format!(
                    "the forged delivery {sent} was answered {got:?}: a delivery whose \
                     X-Signature does not verify is refused 400, bad signature"
                ));
            }
            marks.insert(FORGERY_REFUSED);
            continue;
        }
        if got != Some(answered(200, "\"1\"")) {
            return Err(format!(
                "the valid delivery {sent} was answered {got:?}: every copy of a valid delivery \
                 is answered 200 with its count, 1, in the faulted phase or, re-sent, in the \
                 fault-free tail"
            ));
        }
        if !end.contains_key(&event) {
            return Err(format!(
                "the valid delivery {sent} was answered 200, and the store holds no Applied row \
                 for it"
            ));
        }
        if phase.status(i) == Some(200) && !landed.contains_key(&event) {
            return Err(format!(
                "the valid delivery {sent} was acked 200 in the faulted phase, and the store the \
                 tail booted from holds no Applied row for it: an ack reached the sender before \
                 its delivery was durable"
            ));
        }
    }
    for (&event, _) in forged.iter().filter(|(_, forged)| !**forged) {
        let acks = sends
            .iter()
            .enumerate()
            .filter(|&(i, &(e, _))| e == event && phase.status(i) == Some(200))
            .count();
        if landed.contains_key(&event) && acks == 0 {
            marks.insert(LOST_REPLY_ANSWERED);
        }
        if acks == 2 {
            marks.insert(REDELIVERY_ANSWERED);
        }
    }
    for mark in marks {
        sim.cover(mark);
    }
    Ok(())
}

/// Signed deliveries under injected faults (F2; CLAUDE.md hard rule 3). Each
/// universe draws two to six deliveries (`sim.input()`), each valid or forged
/// (`X-Signature: forged`) and sent once or twice under one event id, and
/// posts them through `Drive`'s faulted phase, under the swarm's disk faults
/// and, in half the universes, a crash, then a power cycle and the fault-free
/// tail, which re-sends what went unanswered. Its checks, over the phase's
/// answers and the tail's together:
///
/// - **Forgeries never apply**: every copy of a forged delivery is refused
///   400, `bad signature`, and the store holds no row for it.
/// - **Valid deliveries apply once**: every copy of a valid delivery is
///   answered 200 with its count, 1, and its row holds exactly 1, whether a
///   copy was redelivered, lost its reply, or was re-sent. No row is above 1.
/// - **An ack is durable**: a delivery acked in the faulted phase is in the
///   store the tail booted from.
///
/// A universe `recover` gives up is skipped, never a pass.
#[test]
fn signed_deliveries_apply_once_and_forgeries_never_under_faults() {
    run_universes_swarm_with!(
        DELIVERY_BASE,
        DELIVERY_UNIVERSES,
        delivery_axes,
        delivery_universe,
        require: [
            "restart",
            "fault:crash",
            FORGERY_REFUSED,
            LOST_REPLY_ANSWERED,
            REDELIVERY_ANSWERED,
        ]
    );
}

// ------------- a 201 create and a typed conflict under injected faults (F1)

/// The lock property's base, pinned like `DELIVERY_BASE`;
/// `CHARPENTE_BASE_SEED` re-bases it. Its 512 universes cover every
/// `require` mark: a crash, a restart, a typed conflict, a create acked 201
/// in the phase, and the rarest, a create's lost reply answered from its
/// record (10 of 512 when pinned).
const LOCK_BASE: u64 = 0x1D7E_F100;
const LOCK_UNIVERSES: u64 = 512;

// The coverage the checks mark beside `LOST_REPLY_ANSWERED`, each at most
// once per universe.
/// An edit of a locked note was refused 409 `{"conflict": …}` and left no
/// edit-log row.
const CONFLICT_REFUSED: &str = "intent:conflict-refused";
/// A create was acked 201 in the faulted phase, and its note was in the store
/// after the power cycle, once.
const CREATE_ACKED: &str = "intent:create-acked";

/// A note, under the id its create named. `created` counts the creates that
/// applied, so one applied twice reads 2 where a put would overwrite; each
/// edit that applied added a line to `text`.
#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
    created: u64,
}

/// A note's lock, under the note's own id.
#[table(global)]
struct Lock {
    id: Id<Lock>,
    by: String,
}

/// One row per edit that committed, under the edit's own id.
#[table(global)]
struct EditLog {
    id: Id<EditLog>,
    note: Id<Note>,
}

/// A create's body: the id its sender chose for the note, and its first line.
#[derive(WireDerive, Serialize, Deserialize)]
struct NoteBody {
    id: Id<Note>,
    text: String,
}

/// An edit's body: its own id, which keys its edit-log row, and its line.
#[derive(WireDerive, Serialize, Deserialize)]
struct EditBody {
    id: Id<EditLog>,
    line: String,
}

#[derive(WireDerive, Serialize, Deserialize)]
struct LockBody {
    by: String,
}

/// Why an edit is refused: its note is locked, and by whom.
#[derive(WireDerive, Serialize, Deserialize, Debug)]
enum Locked {
    Held { by: String },
}

/// A 409's body, exactly: `{"conflict": …}` and no other key.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConflictBody {
    conflict: Locked,
}

/// `counted`'s shape for a create: answers how many creates of its note have
/// applied, its own included, so one applied twice answers and stores 2.
#[route(POST "/notes", public, status = 201)]
fn create_note(tx: &mut Tx, body: NoteBody) -> Result<WireU64, ApiError> {
    let created = tx.get(body.id)?.map_or(0, |note| note.created) + 1;
    tx.put(&Note {
        id: body.id,
        text: body.text,
        created,
    });
    Ok(WireU64(created))
}

/// Puts the edit's log row BEFORE it reads the lock, so a refusal that
/// committed anything would leave the row behind; unlocked, adds the edit's
/// line to the note.
#[route(POST "/notes/:id/edit", public)]
fn edit_note(tx: &mut Tx, id: Id<Note>, body: EditBody) -> Result<WireU64, Conflict<Locked>> {
    tx.put(&EditLog {
        id: body.id,
        note: id,
    });
    if let Some(lock) = tx.get(Id::<Lock>::from_raw(id.raw()))? {
        return Err(Conflict::Refused(Locked::Held { by: lock.by }));
    }
    let mut note = tx.get(id)?.ok_or(Conflict::Api(ApiError::NotFound))?;
    note.text = format!("{}\n{}", note.text, body.line);
    tx.put(&note);
    Ok(WireU64(body.id.raw()))
}

#[route(POST "/notes/:id/lock", public, status = 201)]
fn lock_note(tx: &mut Tx, id: Id<Note>, body: LockBody) -> Result<WireU64, ApiError> {
    if tx.get(id)?.is_none() {
        return Err(ApiError::NotFound);
    }
    tx.put(&Lock {
        id: Id::from_raw(id.raw()),
        by: body.by,
    });
    Ok(WireU64(id.raw()))
}

/// The lock universe's app, on the run's disk.
fn notes_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new()
            .table::<Note>()
            .table::<Lock>()
            .table::<EditLog>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![create_note, edit_note, lock_note]))
}

/// What the lock checks read of a store: each note by id, each edit-log row's
/// note by the edit's id, and each intent record's status by its intent id.
struct NoteStore {
    notes: BTreeMap<u64, Note>,
    edits: BTreeMap<u64, u64>,
    records: BTreeMap<String, u16>,
}

fn note_store(app: &App) -> std::io::Result<NoteStore> {
    let snap = app.db().snapshot()?;
    Ok(NoteStore {
        notes: snap
            .scan::<Note>()?
            .into_iter()
            .map(|note| (note.id.raw(), note))
            .collect(),
        edits: snap
            .scan::<EditLog>()?
            .into_iter()
            .map(|row| (row.id.raw(), row.note.raw()))
            .collect(),
        records: snap
            .scan::<IntentRow>()?
            .into_iter()
            .map(|row| (row.intent, row.status))
            .collect(),
    })
}

/// A lock universe's request, by the note it names.
#[derive(Clone, Copy, Debug, PartialEq)]
enum NoteWrite {
    Create(u64),
    Edit(u64),
    Lock(u64),
}

/// The swarm's sampled axes less its two durable-corruption axes, for
/// `sweep_axes`' house reason, as `delivery_axes` drops them. With them off
/// no durable corruption fires, so `Recovered::excuse_absence` excuses
/// nothing here: a create acked 201 and missing after the power cycle fails
/// the run.
fn lock_axes(_seed: u64, cfg: &mut FaultConfig) {
    cfg.bit_flip = 0.0;
    cfg.misdirected_write = 0.0;
}

/// Three to eight requests over one or two notes, a create of each and the
/// rest edits and locks of a drawn note, a millisecond apart in a drawn
/// order, through `Drive`'s faulted phase and fault-free tail, then judged
/// over the answers and the store. Request `i`'s edit has id `i + 1` and line
/// `edit <i>`, and its lock is held by `writer <i>`.
fn lock_universe(sim: &mut Sim) -> Result<(), String> {
    let input = sim.input();
    let count = input.between("requests", 3, 8);
    let notes = input.between("notes", 1, 2);
    let mut writes: Vec<NoteWrite> = (1..=notes).map(NoteWrite::Create).collect();
    for _ in notes..count {
        let note = input.between("note", 1, notes);
        writes.push(*input.pick("write", &[NoteWrite::Edit(note), NoteWrite::Lock(note)]));
    }
    input.shuffle("order", &mut writes);
    let requests: Vec<(Duration, Request)> = writes
        .iter()
        .enumerate()
        .map(|(i, &write)| {
            let request =
                match write {
                    NoteWrite::Create(n) => Request::new(Method::Post, "/notes").json(&NoteBody {
                        id: Id::from_raw(n),
                        text: format!("note {n}"),
                    }),
                    NoteWrite::Edit(n) => Request::new(Method::Post, format!("/notes/{n}/edit"))
                        .json(&EditBody {
                            id: Id::from_raw(i as u64 + 1),
                            line: format!("edit {i}"),
                        }),
                    NoteWrite::Lock(n) => Request::new(Method::Post, format!("/notes/{n}/lock"))
                        .json(&LockBody {
                            by: format!("writer {i}"),
                        }),
                };
            (Duration::from_millis(i as u64), request)
        })
        .collect();

    // The intent records the faulted phase left, read as the tail boots and
    // before it re-sends anything, as `delivery_universe` reads its store.
    let in_tail = Cell::new(false);
    let landed = RefCell::new(BTreeMap::new());
    let drive = Drive::new(sim, |sim: &Sim| {
        let app = notes_app(sim)?;
        if in_tail.get() {
            *landed.borrow_mut() = note_store(&app)?.records;
        }
        Ok(app)
    });
    // Half the universes also crash the disk a drawn number of operations
    // in, from a stream keyed by the seed alone. The span covers the phase's
    // boot, 26 operations for this app's open when nothing fails, as for
    // `hooks_app`, two for the kernel's, and two per committed write, so the
    // crash lands in a boot, the kernel's open, or among the requests.
    let mut rng = Rng::new(sim.seed() ^ 0x1D7E_F1C4);
    if rng.chance(0.5) {
        sim.crash_disk_after(rng.between(20, 30 + 2 * writes.len() as u64));
    }
    let phase = drive.faulted_phase(&requests, Duration::from_secs(1))?;
    in_tail.set(true);
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(1))? else {
        return Ok(()); // given up by name: skipped, never a pass
    };
    let landed = landed.take();
    let end =
        note_store(recovered.kernel.app()).map_err(|e| format!("reading the tail's store: {e}"))?;

    // Each request's answer: the tail's to one it re-sent, else the phase's.
    let mut got = Vec::new();
    for (i, &write) in writes.iter().enumerate() {
        let answer = recovered.resent[i]
            .as_ref()
            .or(phase.answers[i].as_ref())
            .map(|(status, body)| answered(*status, &String::from_utf8_lossy(body)));
        let can: &[u16] = match write {
            NoteWrite::Create(_) => &[201],
            NoteWrite::Lock(_) => &[201, 404],
            NoteWrite::Edit(_) => &[200, 404, 409],
        };
        match answer {
            Some((status, body)) if can.contains(&status) => got.push((status, body)),
            other => {
                return Err(format!(
                    "request {i}, {write:?}, was answered {other:?}: its route answers one of \
                     {can:?}, in the faulted phase or, re-sent, in the fault-free tail"
                ));
            }
        }
    }

    // The creates: each answered 201 applied once.
    let mut marks = BTreeSet::new();
    for (i, &write) in writes.iter().enumerate() {
        let NoteWrite::Create(n) = write else {
            continue;
        };
        if got[i].1 != "\"1\"" {
            return Err(format!(
                "the create of note {n} was answered 201 with {}: a create answered 201 applied \
                 once, so it answers its count, 1, however often the tail re-sends it",
                got[i].1
            ));
        }
        match end.notes.get(&n) {
            Some(note) if note.created == 1 => {}
            Some(note) => {
                return Err(format!(
                    "note {n} was created {} times: a create answered 201 applies once, however \
                     often the tail re-sends it",
                    note.created
                ));
            }
            None if recovered.excuse_absence(i, format!("note {n}")) => {}
            None => {
                return Err(format!(
                    "the create of note {n} was answered 201, and the store holds no note {n}: \
                     an acked create is durable"
                ));
            }
        }
        if phase.status(i) == Some(201) {
            marks.insert(CREATE_ACKED);
        }
        // Re-sent with its record already in the store: answered from it.
        let key = phase.requests[i].headers.get("idempotency-key");
        if recovered.status(i).is_some() && key.and_then(|key| landed.get(key)) == Some(&201) {
            marks.insert(LOST_REPLY_ANSWERED);
        }
    }

    // The edits: a 409 is a typed conflict, and a refused edit left no
    // edit-log row and no line in any note.
    for (i, &write) in writes.iter().enumerate() {
        let NoteWrite::Edit(n) = write else {
            continue;
        };
        let (status, body) = &got[i];
        if *status == 409 {
            let holders: Vec<String> = (0..writes.len())
                .filter(|&j| writes[j] == NoteWrite::Lock(n) && got[j].0 == 201)
                .map(|j| format!("writer {j}"))
                .collect();
            match serde_json::from_str::<ConflictBody>(body) {
                Ok(ConflictBody {
                    conflict: Locked::Held { by },
                }) if holders.contains(&by) => {}
                _ => {
                    return Err(format!(
                        "edit {i} of note {n} was answered 409 with {body}: a typed conflict's \
                         body is exactly {{\"conflict\": …}}, here Locked::Held by one of the \
                         note's locks answered 201, {holders:?}"
                    ));
                }
            }
            // A 409 is not re-sent, and a re-sent copy whose first copy left
            // a record is answered from it, never 409: so the key of an edit
            // answered 409 names no record, exactly.
            let Some(key) = phase.requests[i].headers.get("idempotency-key") else {
                return Err(format!(
                    "edit {i} of note {n} was sent with no Idempotency-Key: Drive stamps one on \
                     every write"
                ));
            };
            if let Some(recorded) = end.records.get(key) {
                return Err(format!(
                    "edit {i} of note {n} was answered 409, and the store holds an intent record \
                     for its key {key}, answered {recorded}: a refused request records nothing, \
                     so a copy re-sent under its key runs again"
                ));
            }
        }
        if *status != 200 && end.edits.contains_key(&(i as u64 + 1)) {
            return Err(format!(
                "the edit log holds a row for edit {i} of note {n}, which was answered {status} \
                 {body}: a refused request commits nothing it staged, so the only edit-log rows \
                 are those of edits answered 200, in the faulted phase or, re-sent, in the \
                 fault-free tail"
            ));
        }
        let line = format!("edit {i}");
        let held: Vec<u64> = end
            .notes
            .values()
            .flat_map(|note| {
                note.text
                    .lines()
                    .filter(|l| *l == line)
                    .map(|_| note.id.raw())
            })
            .collect();
        if *status != 200 && !held.is_empty() {
            return Err(format!(
                "note {} holds `{line}`, the line of edit {i}, which was answered {status} \
                 {body}: no note holds an edit that was refused",
                held[0]
            ));
        }
        let excused = || held.is_empty() && recovered.excuse_absence(i, format!("edit {i}'s line"));
        if *status == 200 && held != [n] && !excused() {
            return Err(format!(
                "edit {i} of note {n} was answered 200, and its line `{line}` is held by notes \
                 {held:?}: an edit answered 200 applies once, to its own note"
            ));
        }
        if *status == 409 {
            marks.insert(CONFLICT_REFUSED);
        }
    }
    for (&edit, &note) in &end.edits {
        let sent = (edit as usize).checked_sub(1).and_then(|i| writes.get(i));
        if sent != Some(&NoteWrite::Edit(note)) {
            return Err(format!(
                "the edit log holds a row for edit id {edit} of note {note}, which no edit sent"
            ));
        }
    }
    for mark in marks {
        sim.cover(mark);
    }
    Ok(())
}

/// A route that answers 201 and one that refuses with a typed conflict, under
/// injected faults (F1; CLAUDE.md hard rule 3). Each universe draws three to
/// eight requests (`sim.input()`) over one or two notes: a create of each
/// (`status = 201`), and edits (`Conflict<Locked>`) and locks (`status =
/// 201`) of a drawn note, and posts them through `Drive`'s faulted phase,
/// under the swarm's disk faults and, in half the universes, a crash, then a
/// power cycle and the fault-free tail, which re-sends what went unanswered.
/// Its checks, over the phase's answers and the tail's together:
///
/// - **Every request is answered** with a status its route answers: a create
///   201, a lock 201 or 404, an edit 200, 404 or 409.
/// - **A 201 create applies once**: every create is answered 201 with its
///   count, 1, and its note holds 1. `Recovered::excuse_absence` is asked
///   about a missing one, and excuses nothing here: `lock_axes` turns off
///   the durable corruption it excuses for, so the absence fails the run.
/// - **A conflict leaves nothing**: every 409 body is exactly `{"conflict":
///   …}`, naming a lock of the edit's note answered 201, no intent record
///   exists for an edit answered 409, and no edit-log row exists for an edit
///   not answered 200, in the phase or, re-sent, in the tail.
/// - **A note holds its edits**: an edit answered 200 holds its line in its
///   note once, and no note holds the line of an edit that was refused.
///
/// A universe `recover` gives up is skipped, never a pass.
#[test]
fn a_201_create_applies_once_and_a_conflict_leaves_nothing_under_faults() {
    run_universes_swarm_with!(
        LOCK_BASE,
        LOCK_UNIVERSES,
        lock_axes,
        lock_universe,
        require: [
            "restart",
            "fault:crash",
            CONFLICT_REFUSED,
            CREATE_ACKED,
            LOST_REPLY_ANSWERED,
        ]
    );
}
