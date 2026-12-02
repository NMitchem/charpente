# F1: a `#[route]` that answers 201 or 202, and a typed conflict — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A write route declares `status = 201 | 202`, and a route that can refuse returns `Result<T, Conflict<C>>`, answered 409 `{"conflict": <C>}` through the abort path, with `describe`, the TS client and the sim's notion of "acked" following.

**Architecture:** The platform gains `Conflict<C>` (handler-facing), a hidden `GlueError` (what every glue returns), two `Route` fields (`status`, `conflict`) and a kernel check that holds every glue's fresh answer to them. The macro declares and emits all of it; `describe` lists it; the TS client types it; `Phase::succeeded` keeps "acked" one definition.

**Tech Stack:** Rust 1.99.0 (workspace toolchain), `syn`/`quote` proc macros, `trybuild`, `serde_json`, TypeScript (tsc 5.9.3, Node 24) for the generated client.

**Spec:** `docs/superpowers/specs/2026-12-02-route-status-conflict-design.md` (commit `c5e9b0fd`). Read it whole before Task 1; this plan cites its sections as "spec §N".

## Global Constraints

- Work in a worktree on a branch from main at `c5e9b0fd` or later, with its own `CARGO_TARGET_DIR` (never shared with another worktree). In `ts-fixture/`, run `npm ci` before any `npm run …`.
- Statuses: a success is 200, 201 or 202. A typed conflict is 409. Every other non-2xx body stays `{"error": "<message>"}`.
- Wire body of a typed conflict: exactly `{"conflict": <C as JSON>}`.
- `describe`'s `RouteInfo` gains `status` (a number) then `conflict` (`null` or a `TypeSchema`), in that order, placed immediately after `error`. A reference serializes as `{"Ref": "<WireName>"}`.
- TS runtime `Result`: `{ ok: true; data: T } | { ok: false; status: number; error: E }`. TS conflict wrapper: `interface Conflict<C> { conflict: C }`.
- Every macro path the emitted code names is `::charpente::…`. Nothing touches `charpente-core`. The fence (`clippy.toml` deny-list) is unchanged.
- The recorded batches of `crates/sim-fixture` and `examples/invoicing` must not move. Neither gains a 201 route or a conflict.
- Every refusal and named 400/500 text names the contract, the site and the fix (hard rule 5), and gets a test against its text.
- Public-API changes update the docs in the same task where the docs gate it (hard rule 6); the rest land in Task 7.
- **Stage 2 isolation (spec §10):** no task reads `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, `docs/superpowers/plans/2026-11-29-stage-2-billing-task.md`, `.superpowers/sdd/2026-11-29-stage-2*`, or anything under `../judge*`. Examples use GUIDE's own generic domain (notes). This plan copies no stage 2 name.
- Checks before every commit, from the worktree: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and the task's named suites with `--no-fail-fast`. Confirm green by counting `test result: ok` lines (pipe through `tee`, never `tail`); never by the absence of `FAILED`. The shell is zsh: use `${pipestatus[1]}`, not `PIPESTATUS`.
- Commits: plain messages, no `Co-Authored-By` trailer, no person's name, no private project.

## Review Focus

1. **A return type written another way.** `-> Result<T, ::charpente::http::Conflict<C>>` and `-> Result<T, charpente::http::ApiError>` must compile; `use charpente::http::ApiError as Refusal` then `-> Result<T, Refusal>` must be refused with the text that names both forms (Task 4, compile_pass + compile_fail).
2. **A hand-built `Route` with an out-of-range status** (204, 0). `Router::mount` must refuse it by name, not let `describe` print it (Task 1).
3. **A conflict route that also gets one of the platform's own 409s** (an intent slot shared with another id; a replay whose reply carried a credential). The client must narrow that body to `ApiError`, never to `Conflict<C>` (Task 4, npm test).
4. **An enum conflict with a unit variant**, which serializes as a bare string: `{"conflict":"Locked"}`. The body must be exactly that; the client narrows on the `conflict` key whatever `C`'s shape (Task 4 kernel test).
5. **A refused request re-sent under the same key after the state changed.** It must run again and may succeed; no stale 409 is replayed (Task 1).

---

### Task 1: The platform's types, the two `Route` fields, and the kernel's check

**Files:**
- Modify: `crates/charpente/src/http/mod.rs` (beside `ApiError`, ~line 510): add `Conflict<C>`, its `From` impls, and `#[doc(hidden)] pub fn conflict_response`.
- Modify: `crates/charpente/src/http/router.rs:15` (`Glue`), `:39` (`Route`), `Router::mount`; add `#[doc(hidden)] pub enum GlueError`.
- Modify: `crates/charpente/src/http/app.rs:1282-1340` (the `RouteGlue::Http` arm), `:1455-1470` (`tx_error_response`).
- Modify (literals and glue signatures only): `crates/charpente/src/http/router.rs:301-320`, `crates/charpente/src/http/intent.rs:279`, `crates/charpente/src/kernel/tail.rs:377`, `crates/charpente/src/serve.rs:1628,1709,1727`.
- Modify: `crates/charpente-macros/src/route.rs:800-810` and the two `Route { … }` literals (`:820-845`, `:1195-1225`): glue returns `GlueError`, literals gain `status: 200, conflict: None`. Behaviour otherwise unchanged.
- Test: `crates/charpente/tests/intents.rs` (hand-built routes live there already), `crates/charpente/tests/group_commit.rs`, `crates/charpente/src/serve.rs` (in-file tests), `crates/charpente/src/http/router.rs` (in-file tests).

**Interfaces:**
- Produces:
  - `pub enum Conflict<C> { Refused(C), Api(ApiError) }` in `charpente::http`, with `impl<C> From<ApiError> for Conflict<C>` and `impl<C> From<std::io::Error> for Conflict<C>` (the latter via `ApiError::from`), and `Debug` when `C: Debug`.
  - `#[doc(hidden)] pub enum GlueError { Api(ApiError), Conflict(Response) }` in `charpente::http` (re-exported beside `Glue`), with `From<ApiError>` and `From<std::io::Error>`.
  - `#[doc(hidden)] pub fn conflict_response<C: serde::Serialize>(value: &C) -> Response` — status 409, body `{"conflict": <value>}`, the same headers `Response::json` sets.
  - `pub type Glue = fn(&mut Tx, &Ctx<'_>, &[String], &Request) -> Result<Response, GlueError>;`
  - `Route` gains `pub status: u16` and `pub conflict: Option<fn() -> crate::wire::TypeSchema>`, placed after `error`.

- [ ] **Step 1: Write the failing tests** in `crates/charpente/tests/intents.rs`, each with a hand-built `Route` (mirror `intent_routes()` at :180 and the `fail` route at :99) and the existing `hits`/`intents`/`replayed` helpers:
  - `a_conflict_commits_nothing_and_records_nothing`: glue `put`s a `Hit`, then returns `Err(GlueError::Conflict(conflict_response(&"locked")))`; route `conflict: Some(|| TypeSchema::String)`. Assert status 409, body exactly `{"conflict":"locked"}`, `hits(&app)` empty, `intents(&app)` empty.
  - `a_refused_copy_resent_under_its_key_runs_again`: a glue that refuses while a `Hit` tagged `lock` exists and otherwise puts a `Hit`. Send with key `k1` while locked (409), remove the lock, re-send `k1`: assert 200, no `Idempotent-Replayed` header, one new `Hit` (Review Focus 5).
  - `an_ok_answer_with_another_status_is_refused_and_commits_nothing`: two cases on a route with `status: 200`. A glue that `put`s then answers `Ok(Response::json(201, &1))`, and one that `put`s then answers `Ok(Response::error(409, "x"))`. Each: status 500, body's `error` contains `declares status 200 but its glue answered 201` (resp. `409`), `hits` empty, `intents` empty.
  - `a_conflict_from_a_route_that_declares_none_is_refused`: `conflict: None`, glue returns the conflict. Status 500, text contains `refused with a conflict but declares none`, `hits` empty.
  - `a_replay_keeps_its_recorded_status_after_the_route_changes`: open on a disk with a route `status: 201` whose glue answers `Ok(Response::json(201, …))` after a `put`; send key `k1`. Reopen the same disk with the same route now `status: 200` and glue answering 200; re-send `k1`. Assert 201, `Idempotent-Replayed: true`, no refusal.
- [ ] **Step 2: Write the failing in-file tests.** In `router.rs`'s tests, `mount_refuses_a_status_outside_200_201_202`: mounting a `Route` with `status: 204` panics with a message containing `declares status 204: a route answers 200, 201 or 202 on success` (Review Focus 2). In `serve.rs`'s tests, beside the divergence-409 test (:2605), `a_201_and_a_typed_409_cross_the_wire_unchanged`: a hand-built route answering 201 and one answering a conflict, each over real HTTP; assert the status lines `HTTP/1.1 201` and `HTTP/1.1 409` and the conflict body bytes.
- [ ] **Step 3: Write the failing group test** in `crates/charpente/tests/group_commit.rs`, `a_conflict_in_a_group_leaves_its_neighbours_committed`: three requests staged in one group (mirror the file's existing group construction), the middle one's glue `put`s then refuses with a conflict. Assert the other two rows present and the middle one's absent.
- [ ] **Step 4: Run them to see them fail.** `cargo test -p charpente --test intents --test group_commit --no-fail-fast` and `cargo test -p charpente --lib -- serve:: http::router::`: they fail to compile (no `GlueError`, `conflict_response`, `Route.status`).
- [ ] **Step 5: Implement.**
  - The types and `conflict_response` above.
  - `Router::mount` asserts each route's `status` is 200, 201 or 202, with the message: ``route `{name}` (`{METHOD} {pattern}`) declares status {s}: a route answers 200, 201 or 202 on success``.
  - The `RouteGlue::Http` arm in `app.rs`: the staged closure's error type becomes `TxError<GlueError>`. `build_ctx`'s and the intent lookup's errors convert in through `From`. Right after **each** `glue(…)` call (the no-intent path and the intent path; never the `Decision::Answer` replay), check:
    - `Ok(r)` with `r.status != route.status` → `Err(TxError::App(GlueError::Api(ApiError::Internal(<text A>))))`;
    - `Err(GlueError::Conflict(r))` with `route.conflict.is_none() || r.status != 409` → the same, with `<text B>`.
  - Text A: ``route `{name}` (`{METHOD} {pattern}`) declares status {d} but its glue answered {a} through `Ok`: a `#[route]` glue cannot, so this is a hand-built `Route`; answer {d}, or refuse through `GlueError`, which commits nothing. Nothing this request staged was written.``
  - Text B: ``route `{name}` (`{METHOD} {pattern}`) refused with a conflict but declares none: a `#[route]` glue cannot, so this is a hand-built `Route`; set `Route.conflict`, or refuse through `GlueError::Api`. Nothing this request staged was written.``
  - `tx_error_response` takes `TxError<GlueError>`: `App(GlueError::Api(e))` → `e.response()`; `App(GlueError::Conflict(r))` → `r`; the `Io`/`NotPrimary` arms unchanged. The SSE arm's `TxError<ApiError>` maps into it through `GlueError::Api`; `SubGlue` is unchanged.
  - Every hand-built glue in the files listed returns `Result<Response, GlueError>`, and every `Route` literal gains `status: 200, conflict: None`.
  - The macro's glue: its return type becomes `Result<Response, ::charpente::http::GlueError>`, and its handler call becomes `#name(…).map_err(|e| ::charpente::http::GlueError::Api(::std::convert::Into::into(e)))?`. That keeps `ts-fixture-app`'s `LimitExceeded` route compiling until Task 4 refuses it. Both literals gain `status: 200, conflict: ::std::option::Option::None`.
- [ ] **Step 6: Run the tests and the full check.** Tests: `cargo test -p charpente --no-fail-fast` and `cargo test -p charpente-macros --no-fail-fast`. Full check: `cargo test --workspace --no-fail-fast 2>&1 | tee <a log outside the repo>`. Expected: exit 0, 0 `FAILED` lines, and at least 113 `test result: ok` lines (the local count at `5d75dc04`), every new test among the passes. The suite can run longer than a 600 s foreground call, so background it.
- [ ] **Step 7: Commit.** `git add` the files above; message `http: Conflict<C>, GlueError and Route's status and conflict; the kernel holds a glue's answer to its route (F1 task 1)`.

---

### Task 2: `describe` lists `status` and `conflict`

**Files:**
- Modify: `crates/charpente/src/describe.rs:84-124` (`RouteInfo`), `:345-380` (`route_info`), `:451-540` (`to_human`).
- Modify: `crates/charpente-cli/src/genclient.rs` (its `RouteInfo` mirror ~:283, `into_route` :489, `EVERY_SHAPE` :659).
- Modify: `docs/GUIDE.md` §13's `describe` JSON block only (≈:9700-9800), regenerated, because `crates/guide-examples/tests/describe_contract.rs` diffs it.
- Test/goldens: `crates/charpente/tests/describe.rs`, `crates/charpente-cli/tests/describe.rs`, `examples/invoicing/tests/describe_golden.rs` (and its golden file), `crates/guide-examples/tests/describe_contract.rs`.

**Interfaces:**
- Consumes: `Route.status: u16`, `Route.conflict: Option<fn() -> TypeSchema>` (Task 1).
- Produces: `RouteInfo { …, error: TypeSchema, status: u16, conflict: Option<TypeSchema>, emits: … }`. JSON keys `"status"` and `"conflict"`, in that order, immediately after `"error"`. `to_human`'s route line gains `status={} conflict={:?}` after `error=`.

- [ ] **Step 1: Write the failing test** in `crates/charpente/tests/describe.rs`, `a_route_lists_its_status_and_conflict`: an `App` with a hand-built route `status: 201, conflict: Some(|| TypeSchema::Ref("Locked".into()))`. Assert its JSON has `"status": 201` and `"conflict": {"Ref": "Locked"}` right after `"error"`. A second, plain route has `"status": 200, "conflict": null`. `to_human` contains `status=201 conflict=Some(Ref("Locked"))`.
- [ ] **Step 2: Run** `cargo test -p charpente --test describe --no-fail-fast`. Expected: FAIL (no such fields).
- [ ] **Step 3: Implement** the two fields in `RouteInfo`, `route_info` (`status: route.status`, `conflict: route.conflict.map(|f| f())`) and `to_human`; the same two fields in genclient's mirror and `into_route`; add them to `EVERY_SHAPE`.
- [ ] **Step 4: Regenerate the goldens and GUIDE §13's block.** Each golden test's own failure message names how to regenerate. Every route in them reads `"status": 200, "conflict": null`. No other line may move: diff each golden against its previous version and confirm the only change is the two new keys per route.
- [ ] **Step 5: Run** `cargo test -p charpente --test describe -p charpente-cli -p invoicing -p guide-examples --no-fail-fast`. Expected: all `test result: ok`.
- [ ] **Step 6: Commit** with message `describe: every route lists its success status and its conflict type (F1 task 2)`.

---

### Task 3: The TS client carries every failure's status and a conflict union

**Files:**
- Modify: `crates/charpente-tsgen/src/runtime.rs:56-62` (`Result`), `:240-306` (`ApiBase.request`), and the runtime's exported types (add `Conflict`).
- Modify: `crates/charpente-tsgen/src/routes.rs:268-372` (`emit_methods`).
- Modify: `crates/charpente-tsgen/src/revive.rs` (only if the conflict revival needs a helper; see Step 3).
- Regenerate: `ts-fixture/src/generated/client.ts` (the runtime text changed).
- Test: `crates/charpente-tsgen/tests/routes.rs`, `crates/charpente-tsgen/tests/revive.rs`, `ts-fixture/src/client-runtime.test.ts`.

**Interfaces:**
- Consumes: `RouteInfo.conflict: Option<TypeSchema>` (Task 2).
- Produces:
  - `export type Result<T, E> = | { ok: true; data: T } | { ok: false; status: number; error: E };`
  - `export interface Conflict<C> { conflict: C }`
  - For a route with `conflict: Some(c)`: `async name(…): Promise<Result<T, ApiError | Conflict<TS(c)>>>`.

- [ ] **Step 1: Write the failing Rust tests.**
  - In `charpente-tsgen/tests/routes.rs`, `a_conflict_route_returns_its_conflict_in_the_error_union`: a contract with one route, `conflict: Some(Ref("Locked"))`. Assert the emitted method line contains `Promise<Result<Note, ApiError | Conflict<Locked>>>`. A route without one keeps `Promise<Result<Note, ApiError>>`.
  - `every_failure_carries_its_status`: the emitted runtime contains `{ ok: false; status: number; error: E }` and `status: res.status`. Every reviving method's failure return contains `status: __r.status`.
  - In `revive.rs`, `a_conflict_with_an_int64_is_revived_only_when_present`: a route whose `Locked` holds an `Int64` field. The emitted error expression revives `__r.error.conflict` only under `"conflict" in __r.error` and passes an `ApiError` body through untouched.
- [ ] **Step 2: Run** `cargo test -p charpente-tsgen --no-fail-fast`. Expected: FAIL.
- [ ] **Step 3: Implement.** In `emit_methods`, the error type is `ApiError | Conflict<{ts_type(c)}>` when `r.conflict` is `Some(c)`. The error revival:
  - When the conflict schema needs reviving, the error expression is `("conflict" in __r.error ? { conflict: <revive_expr(c, "__r.error.conflict")> } : __r.error)`.
  - The `r.error` revival is unchanged, since `ApiError` never needs it.
  - The reviving return becomes `{ ok: false, status: __r.status, error: … }`.
  - `request()` returns `{ ok: false, status: res.status, error: parsed as E }`.
- [ ] **Step 4: Regenerate the committed client:** `cargo build -p charpente-cli && ./target/debug/charpente gen-client --dir crates/ts-fixture-app --out ts-fixture/src/generated/client.ts` (with this worktree's target dir).
- [ ] **Step 5: Write the failing npm test** in `ts-fixture/src/client-runtime.test.ts`, `a failure carries its status`: stub fetch answering `404 {"error":"not found"}`, and assert `r.ok === false && r.status === 404 && r.error.error === "not found"`.
- [ ] **Step 6: Run** `cd ts-fixture && npm ci && npm run check && npm run test`, then `./target/debug/charpente check-client --dir crates/ts-fixture-app --out ts-fixture/src/generated/client.ts` and `cargo test -p charpente-tsgen -p ts-fixture-app --no-fail-fast`. Expected: all green.
- [ ] **Step 7: Commit** with message `tsgen: a failure carries its status, and a conflict route's error is ApiError | Conflict<C> (F1 task 3)`.

---

### Task 4: `#[route]` declares `status` and `Conflict<C>`, and refuses every other error type

**Files:**
- Modify: `crates/charpente-macros/src/route.rs`:
  - `RouteArgs` (:23) gains `status: Option<LitInt>`; parse it in `Parse` (:58);
  - `FLAGS` (:~340) gains `` `status = 201` ``;
  - `expand_http` (:491): the method rule, error-type detection, glue and literal;
  - `expand_sse` (:926): refuse `status`.
- Create: `crates/charpente-macros/tests/compile_fail/route_status_*.rs` + `.stderr`, `route_error_type_*.rs` + `.stderr`, `route_conflict_*.rs` + `.stderr`; `crates/charpente-macros/tests/compile_pass/route_status_and_conflict.rs`.
- Modify: `crates/ts-fixture-app/src/lib.rs:86-120,390-400` (`LimitExceeded`, `withdraw_invoice`), `crates/ts-fixture-app/src/samples.rs:280-295`; regenerate `ts-fixture/src/generated/client.ts` and `generated/samples.ts`.
- Test: `crates/charpente/tests/http.rs` (`#[route]` handlers), `ts-fixture/src/int64-error.test.ts`.

**Interfaces:**
- Consumes: `Conflict<C>`, `GlueError`, `conflict_response`, `Route.status/conflict` (Task 1); `RouteInfo` fields (Task 2); the TS union (Task 3).
- Produces: the attribute `status = <200|201|202>`; the return forms `Result<T, ApiError>` and `Result<T, Conflict<C>>`.

- [ ] **Step 1: Write the failing trybuild pins.** One `compile_fail` file per refusal, each `.stderr` holding the text below:
  - `route_status_on_get.rs`, `route_status_on_sse.rs`: ``"`status = 201` on a GET route: a read creates and accepts nothing, so it answers 200 — drop `status`"`` (SSE: "on an SSE route").
  - `route_status_204.rs`: ``"`status = 204`: a #[route] answers 200, 201 or 202 on success, with its value as JSON — write one of those, or drop `status` for 200"``.
  - `route_status_twice.rs`: ``"`status` given twice — write it once"``.
  - `route_status_not_a_number.rs`: ``"`status` takes the success status a route answers: `status = 201` (or 200, 202)"``.
  - `route_error_type_custom.rs` (an app type `E: Wire + Into<ApiError>`) and `route_error_type_renamed.rs` (`use charpente::http::ApiError as Refusal;`, Review Focus 1). Both: ``"`{name}` returns Result<_, {E}>: a #[route] handler's error type is `ApiError`, or `Conflict<C>` when it can refuse with a typed 409 — write `-> Result<YourResponseType, ApiError>` or `-> Result<YourResponseType, Conflict<YourConflict>>`; an alias or a renamed import of either is refused too, so write the name out"``.
  - `route_error_type_lookalike.rs`: an app's own `struct ApiError` with `Wire`. This fails to compile on the glue's type assertion; pin rustc's mismatched-types line.
  - `route_conflict_arity.rs` (`Conflict<A, B>` or a bare `Conflict`): ``"`Conflict` takes the type of the route's conflict body: `Conflict<YourConflict>`"``.
  - `route_conflict_on_sse.rs`: the existing SSE return-type text (`an SSE route returns Result<Subscription, ApiError>`); no new text.
- [ ] **Step 2: Write the compile_pass file** `route_status_and_conflict.rs`, one route each for:
  - `status = 201` with a body;
  - `status = 202` with `ctx`;
  - `status = 200` written out;
  - `Conflict<String>`;
  - `Conflict<Locked>`, where `Locked` is an enum with a unit variant and a struct variant;
  - a GET with `Conflict<Locked>`;
  - `Conflict` with `headers(sig = "X-Signature")` and `RawBody`;
  - `Conflict` with `cap` on a `cross_tenant` route;
  - `-> Result<T, ::charpente::http::Conflict<Locked>>` and `-> Result<T, charpente::http::ApiError>` (Review Focus 1).
- [ ] **Step 3: Write the failing kernel tests** in `crates/charpente/tests/http.rs` with real `#[route]` handlers (GUIDE's note domain):
  - `a_201_route_answers_201_with_its_value`.
  - `a_refusal_answers_409_with_exactly_its_conflict`: an enum `Locked`. Its unit variant gives body `{"conflict":"Locked"}`, and its struct variant gives `{"conflict":{"Held":{"by":"ada"}}}` (Review Focus 4).
  - `a_refusal_discards_what_the_handler_staged`: the handler `put`s, then refuses; the row is absent.
  - `conflict_api_answers_as_api_error`: `Err(Conflict::Api(ApiError::NotFound))` gives 404 `{"error":"not found"}`. A `?` on an IO error gives 500.
  - `describe` for these routes lists `"status": 201` and `"conflict": {"Ref": "Locked"}`, and `Locked` is in `types`.
- [ ] **Step 4: Run** `cargo test -p charpente-macros --test trybuild` (the FULL suite, not a filter, because a filtered trybuild run uses `cargo check`) and `cargo test -p charpente --test http --no-fail-fast`. Expected: FAIL.
- [ ] **Step 5: Implement in `route.rs`.**
  - Parse `status = <LitInt>` (`base10_parse::<u16>`). `FLAGS` gains `` `status = 201` `` in its list and one example, so `compile_fail/route_unknown_flag.stderr` moves with it.
  - `expand_http` refuses `status` on GET, a value outside {200, 201, 202}, and a twice-given flag. SSE refuses any `status`.
  - Error-type detection on `result_err_type`'s last path segment:
    - `ApiError` → plain;
    - `Conflict` with exactly one type argument → `c_ty`;
    - anything else → the refusal above.
  - The glue pins the handler's result to the platform's types: `let __charpente_res: ::std::result::Result<#ok_ty, ::charpente::http::ApiError> = #name(…);`, or `…::charpente::http::Conflict<#c_ty>>`. That assertion is what refuses a look-alike.
  - The glue then maps:
    - `Ok(v)` → `Ok(Response::json(#status, &v))`;
    - `Err(e)` (plain) → `Err(GlueError::Api(e))`;
    - `Err(Conflict::Refused(c))` → `Err(GlueError::Conflict(::charpente::http::conflict_response(&c)))`;
    - `Err(Conflict::Api(e))` → `Err(GlueError::Api(e))`.
  - The literal gets `status: #status` (200 when absent), `error: <::charpente::http::ApiError as Wire>::reference()` in both forms, and `conflict: Some(|| <#c_ty as Wire>::reference())` or `None`. `register_types` adds `<#c_ty as Wire>::register(reg)`.
  - Add unit tests in `route.rs` beside `headers_*`: `status_parses_201_202_and_200`, `status_refuses_twice_and_non_numbers`.
- [ ] **Step 6: Move `ts-fixture-app`.**
  - `withdraw_invoice` returns `Result<InvoiceView, Conflict<LimitExceeded>>`. Delete `impl From<LimitExceeded> for ApiError`.
  - Rewrite `LimitExceeded`'s doc comment: the gap it recorded is closed. Its `Int64` now travels in a real 409 `{"conflict": …}` body, which `describe` lists as the route's `conflict`.
  - In `samples.rs`, the specimen stays `LimitExceeded`.
  - Regenerate `client.ts` (Task 3 Step 4's command) and `samples.ts` (as `crates/ts-fixture-app/tests/samples.rs` directs).
- [ ] **Step 7: Write the failing npm tests** in `ts-fixture/src/int64-error.test.ts`, replacing its error-position case:
  - `a conflict narrows to Conflict and its Int64 is revived`: stub `409 {"conflict": {"maxCents": "9007199254740993"}}`. Assert `!r.ok && r.status === 409 && "conflict" in r.error && r.error.conflict.maxCents === 9007199254740993n`.
  - `a platform 409 on the same route narrows to ApiError`: stub `409 {"error": "… shares a record slot …"}`. Assert `!("conflict" in r.error) && typeof r.error.error === "string"` (Review Focus 3).
- [ ] **Step 8: Run** the full trybuild suite, `cargo test -p charpente --test http -p ts-fixture-app --no-fail-fast`, `check-client`, and `cd ts-fixture && npm run check && npm run test`. Expected: all green, and every `.stderr` matches.
- [ ] **Step 9: Commit** with message `macros: #[route] declares status = 201 | 202 and Conflict<C>, and refuses any other error type; ts-fixture-app's error route becomes a real conflict (F1 task 4)`.

---

### Task 5: `Phase::succeeded`, one definition of "acked"

**Files:**
- Modify: `crates/charpente-sim/src/drive.rs:108-113` (`Phase`), `:142-148` (`Recovered`), `:705-708` (the ack test); `crates/charpente-sim/src/harness.rs:3761`.
- Modify: `crates/charpente-cli/templates/sim.rs.tmpl:101,358`.
- Test: `crates/charpente-sim/tests/drive.rs`; the scaffold suites in `crates/charpente-cli/tests/new.rs`.

**Interfaces:**
- Produces: `impl Phase { pub fn succeeded(&self, i: usize) -> bool }` and `impl Recovered { pub fn succeeded(&self, i: usize) -> bool }`. Each is true exactly when that slot's status is in `200..300`, and panics when `i` is out of range, as `status` does.

- [ ] **Step 1: Write the failing test** in `charpente-sim/tests/drive.rs`, `succeeded_is_any_2xx_and_nothing_else`. A `Phase` with answers `[Some(200), Some(201), Some(202), Some(299), Some(300), Some(409), None]`, built directly since its fields are public, gives `[true, true, true, true, false, false, false]`. A `Recovered` gets the same through a real `Drive` run, or through `status` comparisons if it can't be built directly.
- [ ] **Step 2: Run** `cargo test -p charpente-sim --test drive --no-fail-fast`. Expected: FAIL (no method).
- [ ] **Step 3: Implement** both methods. `drive.rs`'s ack test and `harness.rs:3761` call `succeeded`. The template's two filters become `phase.succeeded(*i)` and `recovered.succeeded(i)`; keep each site's other conditions.
- [ ] **Step 4: Run** `cargo test -p charpente-sim -p charpente-cli -p sim-fixture -p invoicing --no-fail-fast`. Expected: all green, with no recorded batch moved. Those routes answer 200 only, so every filter selects the same requests.
- [ ] **Step 5: Commit** with message `sim: Phase::succeeded and Recovered::succeeded, the one definition of acked; Drive, the harness and the scaffold use it (F1 task 5)`.

---

### Task 6: The seeded sim proof

**Files:**
- Modify: `crates/charpente/tests/intents.rs`: a new section after the signed-deliveries proof (:2671-2700), with its own routes, axes, universe fn and test.

**Interfaces:**
- Consumes: `status = 201`, `Conflict<C>` (Task 4); `Phase::succeeded` (Task 5); `Drive`, `Losses`, `run_universes_swarm_with!` as the signed-deliveries proof uses them.

- [ ] **Step 1: Write the test** `a_201_create_applies_once_and_a_conflict_leaves_nothing_under_faults`, with `run_universes_swarm_with!(LOCK_BASE, LOCK_UNIVERSES, lock_axes, lock_universe, require: [...])` (the `require` list is below). Routes (GUIDE's domain):
  - `#[route(POST "/notes", public, status = 201)] create_note(tx, body: NoteBody) -> Result<WireU64, ApiError>` puts a note.
  - `#[route(POST "/notes/:id/edit", public)] edit_note(tx, id: Id<Note>, body: EditBody) -> Result<WireU64, Conflict<Locked>>` first writes an edit-log row, then refuses with `Locked::Held { by }` if the note is locked, else applies the edit.
  - `#[route(POST "/notes/:id/lock", public, status = 201)]` locks a note.
  - Each universe draws 3 to 8 requests over those routes with `sim.input()`, sent through `Drive`'s faulted phase, then `recover`.
  - Checks over the phase's and the tail's answers:
    - every create answered 201 is present once, unless `recovered.excuse_absence(i, …)`;
    - every request answered 409 has a body that parses as `{"conflict": …}`, and its edit-log row is absent;
    - no edit-log row exists for an edit that was not answered 200 or re-sent and answered 200;
    - no note holds an edit that was refused.
  - `require` marks: `"restart"`, `"fault:crash"`, `CONFLICT_REFUSED` (a 409 seen), `CREATE_ACKED` (a 201 seen), `LOST_REPLY_ANSWERED` (a re-sent create answered from its record, with `Idempotent-Replayed`).
  - A universe `recover` gives up on is skipped, never passed.
- [ ] **Step 2: Choose and pin the base.** Run with a fresh `CHARPENTE_BASE_SEED` until the `require` marks are all covered. Pin `LOCK_BASE` to that base, with a comment naming what it covers, and set `LOCK_UNIVERSES` as the signed-deliveries proof's count. A pinned seed names a universe, so the test asserts the reason (the marks), not just the outcome.
- [ ] **Step 3: Prove it can fail.** In `app.rs`'s staged closure, answer `Err(GlueError::Conflict(r))` with `Ok(r)`, so a refusal commits what it staged. The test must go red on the edit-log check, by name. Restore with `git checkout` (never `mv`), and confirm `git status` is clean before going on.
- [ ] **Step 4: Run fresh seeds.** Two runs at two fresh `CHARPENTE_BASE_SEED` values, at the pinned universe count. Record both bases and their pass counts for the commit message.
- [ ] **Step 5: Commit** with message `intents tests: a 201 create applies once and a conflict leaves nothing, under faults (F1 task 6; base 0x…, fresh bases 0x…, 0x…)`.

---

### Task 7: The docs

**Doc-writer isolation (spec §10):**
- This task runs in a worktree with `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, `docs/superpowers/plans/2026-11-29-stage-2-billing-task.md` and `.superpowers/sdd/2026-11-29-stage-2*` removed.
- Its brief is the text of spec §4–§10 pasted into the dispatch, not a path to the spec.
- It is told not to read git history.

**Files:**
- Modify: `docs/GUIDE.md`:
  - §5's argument convention (the return rule, ≈:860-866);
  - a new §5 subsection "Answering 201 or 202, and refusing with a typed conflict";
  - §5 "`ApiError` and status mapping" (≈:1289-1320);
  - §5 "What `#[route]` rejects" (≈:1958);
  - §9's error index;
  - §8's acked filters (≈:4229-4231, :4315, :5508);
  - §14's TS client.
- Modify: `DESIGN.md` (the route line ≈:1021-1029, the `describe` route fields ≈:2200-2210, the TS client line ≈:2271-2276), `CHANGELOG.md` (Unreleased), `PLAN.md` (the F1 stage-1 row ≈:350, the after-launch row ≈:589).
- Modify: `crates/charpente/examples/api.rs` (one route with `status = 201`, one returning `Conflict<C>`), `crates/guide-examples/tests/api_census.rs:58-64` (add `Conflict` to the list of data whose surface is variants, beside `TxError`).

- [ ] **Step 1: Write the subsection.**
  - The flag, and what 200/201/202 mean.
  - `Conflict<C>`, `?` working unchanged, the wire body, and that a refusal commits nothing and records nothing (a re-send decides again).
  - How a client tells the app's 409 from the platform's (the `conflict` key).
  - That a replay keeps its first copy's status.
  - That a hand-built `Route`'s answer is held to its declaration.
  - One worked example: a note edit refused while the note is locked, the conflict naming who holds the lock, checked in a `rust` block that `guide-examples` compiles.
- [ ] **Step 2: Update the other GUIDE sites.**
  - "Every response body is a JSON envelope … except a 200" becomes "except a success (200, 201 or 202) and a typed conflict". 409 joins the mapping list, and "There is no 403" stays.
  - §8's paragraph teaching `phase.status(i) == Some(200)` teaches `phase.succeeded(i)`, and the two examples use it.
  - §14 shows `status` on the failure arm and narrowing with `"conflict" in r.error`.
- [ ] **Step 3: Pin the refusal texts.** Every Task 4 refusal text, and Task 1's texts A and B, go into "What `#[route]` rejects" and §9's index as `<!-- pinned -->` `text` blocks. The `doc_truth` floor rises by the number added.
- [ ] **Step 4: DESIGN, CHANGELOG, PLAN, api.rs, api_census** as listed.
  - PLAN: F1's stage-1 row reads "built 2026-12-… (commits … ; docs/LEDGER.md)", and the after-launch row is closed the way F2's was.
  - CHANGELOG: one Unreleased entry naming `status`, `Conflict<C>`, the refused error types, `GlueError`, the kernel check, `describe`'s two fields, the TS failure `status` and conflict union, and `Phase::succeeded`.
- [ ] **Step 5: Run** `cargo build -p guide-examples` and `cargo test -p guide-examples --no-fail-fast` (doc_truth, doc_inventory, api_census, describe_contract, guide_ships). Expected: all green.
- [ ] **Step 6: Run the controller's grep (not the doc writer's).** It runs over the whole doc diff of this task for the names stage 2 spec §5 lists, read by the controller alone. Expected: zero hits. Also check the diff for any person's name.
- [ ] **Step 7: Commit** with message `guide, design, changelog, plan: F1's status and typed conflict (F1 task 7)`.

---

### Task 8: Evidence and the ledger

**Files:**
- Modify: `docs/LEDGER.md` (a dated F1 entry at the end).

- [ ] **Step 1: Run the full check** at the branch tip:
  - `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings`: exit 0.
  - `cargo test --workspace --no-fail-fast 2>&1 | tee …/f1-gate.log`, backgrounded. Count the `test result: ok` lines, the `FAILED` lines and the passed sum.
  - `cd ts-fixture && npm run check && npm run test` and `check-client`: exit 0.
- [ ] **Step 2: Run the batches that must not move:** `cargo run -p charpente-cli -- test --sim --dir crates/sim-fixture --runs 2000` and the same for `examples/invoicing`, each at a fresh master seed. Expected: exit 0. Record the master seeds and the tested counts.
- [ ] **Step 3: Run the mutation tests.** Use `scripts/mutants.sh`, one scoped run per file. Before each, list its mutants with `cargo mutants --list` and the same `--re`, and compare that count with the run's "Found N".
  - `crates/charpente-macros/src/route.rs` (`--re 'status|conflict|Conflict|error_type'`, `--test-package charpente-macros --test-package charpente`);
  - `crates/charpente/src/http/app.rs` (`--re` over the new check's lines, `--test-package charpente`);
  - `crates/charpente/src/http/mod.rs` and `router.rs` (`--re 'Conflict|GlueError|conflict_response|mount'`, `--test-package charpente`);
  - `crates/charpente/src/describe.rs` (`--re 'route_info|to_human'`, `--test-package charpente`);
  - `crates/charpente-tsgen/src/routes.rs` and `runtime.rs` (`--test-package charpente-tsgen`);
  - `crates/charpente-sim/src/drive.rs` (`--re 'succeeded'`, `--test-package charpente-sim`).
  Expected: no MISSED mutant left unexplained. A MISSED mutant gets a test (red first) or a written argument in the ledger. `.cargo/mutants.toml` gains no entry without its rationale and its pinned count.
- [ ] **Step 4: Write the LEDGER entry:** what was built, every seed and count from Tasks 6 and 8, the mutation results, and what stays open.
- [ ] **Step 5: Commit** with message `ledger: F1 is built, with its evidence (F1 task 8)`.
