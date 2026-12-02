# F2: a `#[route]` that reads a request header and the raw body — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A `#[route]` declares the request headers it reads (`headers(arg = "Name", …)`), binds each to a `String` or `Option<String>` argument, and can take the body as the bytes received (`RawBody`); `describe` lists both, the TS client sends both, and the wire stops dropping repeated header lines silently.

**Architecture:** The runtime half lives in `charpente::http` (`RawBody`, the sealed `HeaderArg`, `HeaderDecl`, a hidden `header_arg` helper, `Request::raw`), and the glue receives the whole `&Request` instead of the body bytes. The macro half lives in `charpente-macros/src/route.rs`: one new flag clause, one new argument position, one new body kind. `describe`, the TS generator and `serve`'s request conversion then each read what the route declares.

**Tech stack:** Rust (toolchain pinned 1.99.0), the workspace's crates, `trybuild`; TypeScript 5.9.3 in `ts-fixture/`. One new dependency, `hmac = "0.12"`, in `crates/guide-examples` only (GUIDE's worked example; it ships nowhere).

**Spec:** `docs/superpowers/specs/2026-12-02-route-headers-raw-body-design.md` (committed 2eb8d298). Section numbers below (§4, §5, …) are that spec's.

## Global constraints

- **Hard rules 1–6 (CLAUDE.md).** Nothing here touches `charpente-core`. Error and refusal text is product surface: every new message is pinned by a test, and every pinned GUIDE block (`<!-- pinned -->`) is held by `guide-examples`' `doc_truth`.
- **Public API changes update the docs in the same commit** (hard rule 6): GUIDE, `CHANGELOG.md` (the `## 0.8.0 (unreleased)` section, under `### Breaking changes`, `### Changed` or `### Added`), and `crates/charpente/examples/api.rs`. `guide-examples`' `api_census` fails a `pub fn` of a held type the page does not call, and a word a macro parser compares (`"headers"`) that no attribute on the page uses.
- **Recorded batches must not move.** `crates/sim-fixture` and `examples/invoicing` gain no route. Their recorded sim batches are unchanged at the end. Only `describe` goldens move (Task 6).
- **Isolation from stage 2's briefs (spec §10).** Work happens in the worktree `../charpente-f2` (branch `f2`), sparse-checked-out without `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md` and `docs/superpowers/plans/2026-11-29-stage-2-billing-task.md`. Implementers do not read those paths, the judge repos (`~/Documents/GitHub/judge*`), `.superpowers/sdd/2026-11-29-stage-2-billing-task/`, or git history for any of them (`git show`, `git log -p`). Examples use generic names: `/hooks/deliveries`, `X-Signature`, `X-Timestamp`, `X-Event-Id`.
- **A concurrent session** builds plan 2 (`docs/superpowers/plans/2026-12-02-commit-keyed-excuse.md`) on its own branch. Rebase onto `main` before each task's commit. Commit named paths only, never `git add -A`. Expect conflicts in `CHANGELOG.md`, `crates/charpente/examples/api.rs` and GUIDE §8, and keep both sides. Plan 2 removes `charpente_sim::checks::durable_corruption_fired` from the public API, so nothing in this plan uses it.
- **Target dir.** The worktree builds in its own `target/`. `CARGO_TARGET_DIR` stays unset, so no target directory is shared across worktrees.
- **Verification (CLAUDE.md "Commands").** Each task runs its own packages' tests. Task 8 runs the full three-command check. Count green as `grep -c "^test result: ok"` over a `tee`d log, with `--no-fail-fast`. The shell is zsh, so use `${pipestatus[1]}`, never `PIPESTATUS`.
- **Commits:** no `Co-Authored-By` trailer, and no person's name.

## Review focus

The inputs the spec implies that no headline test exercises, most likely first. Each has its test in the named task.

1. **A header whose value is present but empty** (`X-Signature:` with nothing after it). The kernel passes `""` to a `String` argument and `Some("")` to an `Option<String>`. It is present, not missing. Task 1, `an_empty_header_value_is_present`.
2. **A declared header name in mixed case against a lowercased map.** `headers(sig = "X-SIGNATURE")` finds `x-signature`. Task 2, `a_declared_name_matches_whatever_its_case`.
3. **`RawBody` on a route that also has `:param`s, `cap` and `ctx`.** The positions still line up. Task 2, the `route_headers_full_convention.rs` pass case.
4. **A copy answered from the record whose signature was forged.** It applies nothing and gets the first reply. Task 3, `a_copy_answered_from_the_record_is_not_reverified`.
5. **A raw body that is not UTF-8**, through the TS client (`Uint8Array` with `0xff`) and through the kernel. Task 7's fetch-stub test and Task 2's `raw_body_holds_the_exact_bytes`.

---

### Task 1: The runtime types, and glue that sees the request

**Files:**
- Modify: `crates/charpente/src/http/mod.rs`: `RawBody`, `HeaderArg` (sealed), `header_arg`, `Request::raw`, re-exports
- Modify: `crates/charpente/src/http/router.rs`: `Glue`, `HeaderDecl`, and `Route`'s two new fields
- Modify: `crates/charpente/src/http/app.rs:~1296`: call `glue(tx, &ctx, &captures, &request)`
- Modify: every hand-built `Route { … }` and `Glue` fn. `git grep -n "Route {$\|RouteGlue::Http(" -- '*.rs'` lists them: `http/intent.rs`, `http/router.rs`, `kernel/tail.rs`, and `serve.rs` (the test routes and their `*_glue` fns).
- Modify: `crates/charpente-macros/src/route.rs`: the emitted glue takes `request: &::charpente::http::Request` and reads `&request.body` where it read `body`. Emit `headers: &[]` and `raw_body: false` in both `Route` literals (HTTP and SSE). No new syntax in this task.
- Modify: `crates/charpente/examples/api.rs` (the `kernel` section calls `Request::raw`), `CHANGELOG.md`
- Test: `crates/charpente/src/http/mod.rs` (`#[cfg(test)] mod tests`)

**Interfaces:**
- Produces (in `charpente::http`, all re-exported from `http/mod.rs`):
  - `pub struct RawBody(Vec<u8>)`, deriving `Debug, Clone, PartialEq, Eq`, with `impl From<Vec<u8>> for RawBody`.
    - `pub fn bytes(&self) -> &[u8]`
    - `pub fn into_bytes(self) -> Vec<u8>`
    - `pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, ApiError>`, implemented as `decode_body(&self.0)`
    - `RawBody` implements neither `Wire` nor `Deserialize`.
  - `pub trait HeaderArg: Sized + sealed::Sealed { const REQUIRED: bool; #[doc(hidden)] fn from_value(value: Option<String>) -> Option<Self>; }`. It is implemented for `String` (REQUIRED = true; `None` stays `None`) and `Option<String>` (REQUIRED = false; always `Some(value)`). Annotate it with `#[diagnostic::on_unimplemented(message = "a header argument is `String`, or `Option<String>` when a request may omit the header — `{Self}` is neither", label = "take a `String` and parse it in the handler")]`.
  - `#[doc(hidden)] pub fn header_arg<T: HeaderArg>(request: &Request, route: &str, name: &str, arg: &str) -> Result<T, ApiError>`. Here `route` is `"<METHOD> <pattern>"`, and `name` is the header as declared.
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)] pub struct HeaderDecl { pub name: &'static str, pub arg: &'static str, pub required: bool }`
  - `Route` gains `pub headers: &'static [HeaderDecl]` and `pub raw_body: bool`, placed after `intent`.
  - `pub type Glue = fn(&mut Tx, &Ctx<'_>, &[String], &Request) -> Result<Response, ApiError>;`
  - `Request::raw(mut self, bytes: impl Into<Vec<u8>>) -> Request` sets `body` unchanged.

- [ ] **Step 1: Write the failing tests** in `http/mod.rs`'s test module:

```rust
#[test]
fn a_missing_required_header_is_a_400_naming_route_header_and_arg() {
    let r = Request::new(Method::Post, "/hooks/deliveries");
    let err = header_arg::<String>(&r, "POST /hooks/deliveries", "X-Signature", "sig").unwrap_err();
    assert_eq!(err, ApiError::BadRequest(MISSING_SIG.to_string()));
}
#[test]
fn a_missing_optional_header_is_none() { /* header_arg::<Option<String>> → Ok(None) */ }
#[test]
fn a_header_is_found_whatever_case_it_was_declared_in() {
    // Request::header lowercases; header_arg looks up name.to_ascii_lowercase()
}
#[test]
fn an_empty_header_value_is_present() {
    // .header("X-Signature", "") → String "" and Option Some("")
}
#[test]
fn a_value_holding_a_byte_the_wire_drops_reads_as_missing() {
    // for v in ["caf\u{e9}", "a\u{7f}b", "a\u{1}b", "a\nb"]: String → the same 400; Option → None
    // and "a\tb" and "a b" are admitted unchanged
}
#[test]
fn raw_body_json_answers_the_platform_400s() {
    // RawBody::from(vec![]).json::<Note>() → "this route requires a JSON body of type Note"
    // RawBody::from(b"{".to_vec()).json::<Note>() → starts_with "invalid JSON body for Note: "
}
#[test]
fn request_raw_sets_the_body_unchanged() { /* Request::raw(vec![0xff, 0, b'{']).body == [0xff, 0, b'{'] */ }
```

`MISSING_SIG` is the exact text, product surface (spec §5), and it goes in the test as a `const`:

```text
`POST /hooks/deliveries` needs the X-Signature header, read into its handler's `sig` argument: a value holding a byte other than a tab or visible ASCII is dropped and arrives as missing, and a route that serves requests without it declares `sig` as `Option<String>`.
```

The admitted bytes are `b'\t'` and `0x20..=0x7e`, the bytes hyper's `HeaderValue::to_str` accepts (spec §5). `ApiError` must be `PartialEq`. If it is not, compare `err.to_string()` or match the variant.

- [ ] **Step 2: Run them and see them fail.** `cargo test -p charpente --lib http::tests`. Expected: a compile failure, because `header_arg`, `RawBody` and `Request::raw` do not exist yet.

- [ ] **Step 3: Implement** the Interfaces block. Put `mod sealed { pub trait Sealed {} }` next to the trait, private. `header_arg` looks up `name.to_ascii_lowercase()`. It treats a value with any byte outside the admitted set as absent, then calls `T::from_value`, and turns a `None` into the `BadRequest` above. Change `Glue`, the app.rs call site, every hand-built glue fn (`body` becomes `&request.body`), and every hand-built `Route` literal (`headers: &[], raw_body: false`). Change the macro's two emitted `Route` literals and the HTTP glue's last parameter (`request: &::charpente::http::Request`, with `let body = &request.body[..];` as the glue's first line, so the existing `decode_body(body)` stays).

- [ ] **Step 4: Run.** `cargo test -p charpente --lib http::tests` passes. `cargo build --workspace --all-targets` passes. `cargo test -p charpente-macros` passes: no `.stderr` should move, and if one does, read the diff before accepting it.

- [ ] **Step 5: Docs.** In `api.rs`'s `kernel` section, call `Request::raw` once. In `CHANGELOG.md`, add under Breaking changes: "**A hand-built `Route`'s glue takes the `&Request`, and a `Route` names its headers and body kind.** `Glue` is `fn(&mut Tx, &Ctx, &[String], &Request)` (it took the body bytes), and `Route` gains `headers: &'static [HeaderDecl]` and `raw_body: bool`. `#[route]` fills all three; a `Route { … }` literal written by hand adds `headers: &[], raw_body: false` and reads `request.body`." Add under Added: "`Request::raw(bytes)` sets a request's body to the bytes given (GUIDE §8)."

- [ ] **Step 6: Commit.** `cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings`, then `git add` the named files and `git commit -m "http: glue takes the request; RawBody, HeaderArg and HeaderDecl (F2 task 1)"`.

---

### Task 2: `#[route]` declares headers and takes `RawBody`

**Files:**
- Modify: `crates/charpente-macros/src/route.rs`. Parse `headers(…)`. Extend the convention. Emit the header lets, `RawBody`, `HEADERS` and `raw_body`. Share one `CREDENTIAL_HEADERS` const and one `fn is_header_name(&str) -> bool` between `intent` and `headers`. Update `FLAGS`.
- Create: `crates/charpente-macros/tests/compile_fail/route_headers_*.rs` and `.stderr` (one per refusal below), plus `crates/charpente-macros/tests/compile_fail/route_header_arg_type.rs`/`.stderr`
- Create: `crates/charpente-macros/tests/compile_pass/route_headers_full_convention.rs`
- Test: `crates/charpente/tests/http.rs`, and `route.rs`'s unit tests
- Modify: `docs/GUIDE.md` §5 (the argument-convention list, "What `#[route]` rejects" with its pinned block, the `FLAGS` pin), §9's error index, and `DESIGN.md` §3's route line
- Modify: `crates/charpente/examples/api.rs` (a route using `headers(…)` and `RawBody`, calling `bytes`, `into_bytes` and `json`), and `crates/guide-examples/tests/api_census.rs` (add `("attributes", "crates/charpente/src/http/mod.rs", Block::Impl("RawBody"))`). Also `CHANGELOG.md`.

**Interfaces:**
- Consumes: Task 1's `RawBody`, `HeaderArg`, `header_arg`, `HeaderDecl`, and the `&Request` glue.
- Produces: `RouteArgs.headers: Vec<(Ident, LitStr)>` (binding, name). Emitted per route: `headers: HEADERS` (a `const HEADERS: &[::charpente::http::HeaderDecl] = &[HeaderDecl { name: "X-Signature", arg: "sig", required: <String as ::charpente::http::HeaderArg>::REQUIRED }, …];` inside `fn route()`), and `raw_body: true` exactly when the body argument's type path ends in the segment `RawBody`.

The convention (spec §4): `tx`, one arg per `:param` (path order), one arg per declared header (declaration order, named as bound), at most one body (a JSON value or `RawBody`), optional `cap`, optional `ctx`. Each header lets as `let <arg>: <ty> = ::charpente::http::header_arg::<<ty>>(request, "<METHOD> <pattern>", "<Name>", "<arg>")?;`. A `RawBody` body lets as `let <arg>: <ty> = ::charpente::http::RawBody::from(request.body.clone());`. Any other body keeps `decode_body`.

**Refusal texts** (exact; each gets a `compile_fail` pin and a line in GUIDE's pinned block). `{arg}`, `{name}`, `{handler}` and `{got}` are substituted.

```text
`headers` binds each header a route reads to an argument: `headers(sig = "X-Signature")`
`headers()` names no header — bind one, such as `headers(sig = "X-Signature")`, or drop it
`headers({arg} = "{name}")` names no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~
`headers({arg} = "{name}")` names a credential header: charpente reads credentials in one place, the auth ladder, and never keeps one raw (DESIGN §8) — declare the route `auth` and read the caller through `ctx.principal()`
`headers(…)` names `{name}` twice — one header binds one argument
`headers({arg} = …)` binds a name the argument convention already uses (`tx`, `cap`, `ctx`) — bind the header to another name
`headers` given twice — write it once
`headers(…)` is for a GET, POST, PUT, PATCH or DELETE route; an SSE route reads no declared header
`{handler}` declares the header `{name}` as `{arg}`, so this argument must be named `{arg}` — got `{got}`
```

The count error keeps its current text when a route declares no headers, so `route_arguments_one_per_param.stderr` does not move. With headers declared, it reads: "`{handler}` takes {n} argument(s) after `tx` (excluding `ctx`) but the path \"{pattern}\" has {p} :param(s) and `headers(…)` binds {h} — write one argument per :param (same name, path order), then one per bound header (its name, declaration order), plus at most one body argument (JSON or `RawBody`)".

The new `FLAGS` (it replaces the const; GUIDE's pinned copy moves with it):

```text
a route flag is `auth`, `public`, `public(<Scope>)`, `cross_tenant`, `emits(Ev, …)`, `intent = header("…")` or `headers(arg = "…")` — write `#[route(GET "/path", auth)]`, `#[route(GET "/path", public)]`, `#[route(GET "/orgs/:org/status", public(Org))]`, `#[route(SSE "/path", emits(NoteAdded, NoteRemoved))]`, `#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"))]`, or `#[route(POST "/hooks/deliveries", public, headers(sig = "X-Signature"))]`
```

The duplicate check compares names case-insensitively. A header bound to the route's own intent header is allowed (spec §8), and so is `Content-Type`. The header-type check is `HeaderArg`'s `on_unimplemented`, so `route_header_arg_type.stderr` pins rustc's rendering of it for a `u64` header argument.

- [ ] **Step 1: Write the failing tests.**
  - **`route.rs` unit tests**, beside `intent_refuses_each_credential_header_in_any_case`:
    - `headers_refuses_each_credential_header_in_any_case`, over `["Authorization", "authorization", "PROXY-AUTHORIZATION", "Cookie", "cOOKIE"]`;
    - `headers_admits_the_intent_header_and_content_type`.
  - **compile_fail cases:** `route_headers_not_a_list.rs`, `route_headers_empty.rs`, `route_headers_bad_name.rs`, `route_headers_credential.rs`, `route_headers_name_twice.rs` (`X-Sig` and `x-sig`), `route_headers_reserved_arg.rs`, `route_headers_twice.rs`, `route_headers_on_sse.rs`, `route_headers_arg_misnamed.rs`, `route_headers_arg_missing.rs` (the count error with headers) and `route_header_arg_type.rs`.
  - **compile_pass:** `route_headers_full_convention.rs`, with `#[route(POST "/orgs/:org/hooks/:id", public, cross_tenant, intent = header("X-Event-Id"), headers(sig = "X-Signature", trace = "X-Trace"))] fn h(tx: &mut Tx, org: String, id: String, sig: String, trace: Option<String>, body: RawBody, cap: &CrossTenant, ctx: &Ctx) -> Result<(), ApiError>`, plus one route with `RawBody` and no headers, and one GET with a header and no body. Use whatever minimal setup `cross_tenant` needs: copy an existing compile_pass case that uses it.
  - **Kernel tests in `crates/charpente/tests/http.rs`.** These use `App::handle` on a route `#[route(POST "/hooks/deliveries", public, headers(sig = "X-Signature", trace = "X-Trace"))] fn delivery(tx, sig: String, trace: Option<String>, body: RawBody) -> Result<String, ApiError>`, which returns `format!("{sig}|{trace:?}|{}", hex(body.bytes()))`.
    - `declared_headers_reach_their_arguments`
    - `a_missing_required_header_is_the_named_400_and_the_handler_does_not_run` (it asserts the Task 1 text with this route's names)
    - `a_missing_optional_header_is_none`
    - `a_declared_name_matches_whatever_its_case` (a second route declaring `"X-SIGNATURE"`)
    - `raw_body_holds_the_exact_bytes` (`[0xff, 0x00, b'{']`, and an empty body gives `""`)
    - `raw_body_json_decodes_and_answers_the_named_400`
    - `the_body_cap_applies_to_a_raw_body` (a 65-byte body under a 64-byte `body_cap` gets the kernel's 413 text from GUIDE §5)

- [ ] **Step 2: Run and see them fail.** Run `cargo test -p charpente-macros` (expect the new cases to fail with "a route flag is …") and `cargo test -p charpente --test http` (expect it not to compile).

- [ ] **Step 3: Implement** in `route.rs`. Generate the `.stderr` files with `TRYBUILD=overwrite`, then read each one against the texts above before keeping it (the file header's rule).

- [ ] **Step 4: Run.**
  - `cargo test -p charpente-macros` and `cargo test -p charpente --test http` pass.
  - The **full** trybuild suite passes. A filtered run uses `cargo check` and misses post-monomorphization errors.
  - `cargo test -p sim-fixture` and `cargo test -p invoicing` pass with no recorded batch moved: `git diff --stat` shows nothing under those two crates.

- [ ] **Step 5: Docs.**
  - **GUIDE §5's argument-convention list:** a bullet for the header arguments between the path params and the body. The body bullet says "or `RawBody`, the bytes as received".
  - **GUIDE "What `#[route]` rejects":** a paragraph and the pinned block of the nine texts above. The `FLAGS` pin is updated.
  - **GUIDE §9:** the same entries.
  - **DESIGN §3's route line:** add `headers(arg = "Name", …)`, the header arguments, and `RawBody`.
  - **`api.rs`:** the route and the three `RawBody` calls.
  - **`api_census.rs`:** the `RawBody` entry.
  - **CHANGELOG, under Added:** "**`#[route]` reads declared request headers and the raw body.** `headers(sig = \"X-Signature\", …)` binds each header to an argument after the path params, `String` (a missing one is a 400 naming the route, the header and the argument) or `Option<String>`; credential headers are refused at compile time. A body argument of type `RawBody` takes the bytes as received, under the same cap, with `bytes()`, `into_bytes()` and `json::<T>()`. GUIDE §5 and §9."
  - **Check:** `cargo build -p guide-examples` and `cargo test -p guide-examples` pass, including `api_census` and `doc_truth`.

- [ ] **Step 6: Commit.** Run fmt and clippy, rebase onto main, add the named files, and commit `"route: headers(…) and RawBody (F2 task 2)"`.

---

### Task 3: Retry-safe writes keep headers out, and GUIDE's signed webhook

**Files:**
- Test: `crates/charpente/tests/intents.rs`
- Modify: `docs/GUIDE.md` §5. Add a new subsection, "Reading a header and the raw body", after "Retry-safe writes" and before "Starting the server", and edit "Retry-safe writes". Also §8's lines on building a request.
- Modify: `crates/guide-examples/Cargo.toml` (`hmac = "0.12"`), `Cargo.lock`, `CHANGELOG.md`

**Interfaces:**
- Consumes: Task 2's `headers(…)` and `RawBody`.

- [ ] **Step 1: Write the failing tests** in `intents.rs`. Use the file's own app setup, and add this route: `#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"), headers(sig = "X-Signature"))] fn signed(tx, sig: String, body: RawBody) -> Result<WireU64, ApiError>`. It returns `Err(ApiError::BadRequest("bad signature".into()))` unless `sig == hex(sha256(SECRET ‖ body))`, using `sha2`, which charpente already depends on. Otherwise it adds a hit and returns the count.
  - `a_re_signed_redelivery_is_answered_from_the_record`. Send three copies under one `X-Event-Id` and one body:
    1. a valid signature and `X-Timestamp: 1`;
    2. the same signature and `X-Timestamp: 2`;
    3. `X-Signature: re-signed` and `X-Timestamp: 3`.

    Copies 2 and 3 each get copy 1's status and body with `idempotent-replayed: true`, never 422, because headers are not in the hash. There is exactly one hit.
  - `a_copy_answered_from_the_record_is_not_reverified`: after the first valid delivery commits, a copy under the same id and body with `X-Signature: forged` gets the first reply, and the hit count stays 1.
  - `a_forged_first_delivery_records_nothing`: a forged delivery gets a 400 "bad signature" and `intents(&app)` is empty. Then the valid delivery under the same id runs and applies once.

- [ ] **Step 2: Run and see.** Run `cargo test -p charpente --test intents a_re_signed a_copy_answered a_forged_first`. These pin existing behaviour, so they may pass at once. If one does, prove it can fail, and record the proof in the task report:
  - **The re-signed test:** temporarily add `request.headers` to `intent::fingerprint` and see the test go red (422).
  - **The forged-first test:** temporarily record on `Err` and see it go red.
  - Restore each with `git checkout -- <file>`, never `mv`.

- [ ] **Step 3: Write GUIDE.**
  - **The new subsection** covers spec §4 and §5 for an app author:
    - the declaration;
    - the two header types;
    - `RawBody` and its three methods;
    - the missing-header 400, as a pinned block holding Task 1's text with `<method> <pattern>`, `<Name>` and `<arg>` placeholders;
    - the admitted-bytes rule;
    - that a test or a sim workload sets headers with `Request::header` and a raw body with `Request::raw`.
  - **One worked example, a generic signed webhook.** Use `hmac` 0.12 and `sha2` 0.10. The sender signs `"{timestamp}.{body}"` with HMAC-SHA256, puts the timestamp in `X-Timestamp`, the hex MAC in `X-Signature` and its event id in `X-Event-Id`. The route is `#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"), headers(sig = "X-Signature", sent_at = "X-Timestamp"))]`. The handler:
    - rejects a timestamp more than 300 s from `tx.now()`;
    - decodes the hex with a short loop and verifies with `Mac::verify_slice`, which is constant time;
    - decodes with `body.json::<Delivery>()`;
    - writes.
    - A forged delivery returns `Err`, so nothing is recorded or written. Say that.
    - The secret is a `const`. Say in one sentence why: there is no sanctioned way yet for deploy configuration to reach a handler (PLAN.md's after-launch row "A worked first-credential example, and a sanctioned way for deploy-time configuration to reach a handler"), and a real secret belongs outside the source.
    - Name the crates an app adds.
    - Show no dedupe beyond `intent = header(…)`.
  - **Edits to "Retry-safe writes":**
    - Replace the sentence "a handler cannot yet read the sender's signature header (PLAN.md's after-launch row …), so it is not a verified payment webhook: do not copy it as one" with a pointer to the new subsection. The example stays as it is.
    - Add one sentence: a copy answered from the record runs no handler, so it is not verified again. It applies nothing, and its reply is the first copy's.
    - Correct the "`intent` does not help a sender whose event id is in the body" paragraph to say the wire's behaviour (spec §10). Over the network a write route needs an intent header, so such a sender is refused with the 400 on every delivery until its route names a header the sender does send. That header's value is then the intent id: each distinct value is its own intent, and a value reused with a different body is answered 422. The paragraph keeps "keeps its own table of the deliveries it has handled" as it is. Add no recipe.
  - **§8:** `Request::raw` beside `Request::json`. A workload sets a route's declared headers itself, as it sets an `intent = header(…)` one.

- [ ] **Step 4: Run.**
  - `cargo build -p guide-examples` passes: the example compiles.
  - `cargo test -p guide-examples` passes: `doc_truth`'s pinned count rises by the new blocks.
  - `cargo test -p charpente --test intents` passes.

- [ ] **Step 5: CHANGELOG.** In the Added entry from Task 2, add "§5's new subsection works a signed webhook". The commit message justifies the dependency: `hmac` is only in `guide-examples`, for the worked example's constant-time check.

- [ ] **Step 6: Commit.** Rebase, add named files, and commit `"guide: reading a header and the raw body, a signed webhook; intents keep headers out (F2 task 3)"`.

---

### Task 4: The sim proof under faults

**Files:**
- Test: `crates/charpente/tests/intents.rs`. Put a new swarm test beside the file's other `run_universes_swarm_with!` tests and follow their shape.

**Interfaces:**
- Consumes: Task 3's `signed` route and `SECRET`, and `charpente_sim::drive::Drive`. See GUIDE §8, "A fault-free tail for an end-of-run check", and `crates/charpente/examples/drawn_inputs.rs` for its shape.

- [ ] **Step 1: Write the test.** `signed_deliveries_apply_once_and_forgeries_never_under_faults`. Each universe:
  - **Deliveries:** draws 2 to 6 of them with `sim.input()`. Each has a distinct event id (`X-Event-Id`), a small JSON body, and is valid or forged by a drawn bool, where a forgery's `X-Signature` is `"forged"`.
  - **The route:** a version of `signed` that increments a per-event counter row (`Id` from the event number). A double apply then shows as 2, not as an overwrite.
  - **The drive:** posts the deliveries through `Drive`'s faulted phase and runs `recover`.
  - **The judgement**, over the phase's answers and the tail's together:
    - every valid delivery answered 200 has its counter at exactly 1;
    - every forged delivery has no counter row;
    - no counter is above 1.
  - A run `recover` gives up is skipped, as the swarm tests here do.
  - `require` coverage keys: `"restart"`, plus one key marked when a forged delivery was refused, so the batch proves both kinds ran.

- [ ] **Step 2: Mutation-check the oracle.** Temporarily make the route skip signature verification and see the test go red. Then temporarily make the counter `+= 2` and see it go red. Restore each with `git checkout`, and record both reds and their seeds in the task report.

- [ ] **Step 3: Run the batch.** Run `cargo test -p charpente --test intents signed_deliveries`. Then run it under two fresh `CHARPENTE_BASE_SEED` values (see the file's doc comment at its swarm tests for the variable). State the universe count and the seeds in the commit.

- [ ] **Step 4: Commit.** Rebase, add `crates/charpente/tests/intents.rs`, and commit `"intents: signed deliveries apply once and forgeries never, under faults (F2 task 4; N universes, seeds …)"`.

---

### Task 5: The wire joins repeated header lines and refuses two credentials

**Files:**
- Modify: `crates/charpente/src/serve.rs`, in the request conversion loop (`for (name, value) in req.headers()`)
- Test: `crates/charpente/src/serve.rs`'s test module. These are real-TCP tests with hand-written request bytes, like the existing `hook_route` intent wire tests. This replaces spec §9's `edge-harness` for these cases, because `serve.rs`'s tests already drive real TCP with exact bytes, repeated lines included.
- Modify: `docs/GUIDE.md` §5 (the new subsection's wire paragraph, and a pinned block for the 400) and §9, plus `CHANGELOG.md`

**Interfaces:**
- Consumes: Task 1's `&Request` glue (a hand-built test glue reads `request.headers` and echoes it).

**Behaviour (spec §6):**
- Repeated lines of one header join in arrival order with `", "`. The exception is `cookie`, which joins with `"; "`.
- A line whose value fails `to_str` is dropped before joining, as today. This is my call on spec §12's open point: drop only the bad line.
- More than one `authorization` line is answered 400 before the request reaches the kernel, with exactly:

```text
a request carries at most one Authorization header — this one carried {n}; send one credential
```

- [ ] **Step 1: Write the failing tests:**
  - `repeated_header_lines_reach_the_handler_joined`: two `X-Trace` lines reach the echo glue as `"a, b"`.
  - `two_authorization_lines_are_refused_by_name`: assert the 400 and the text with `n = 2`. Send it to a write route with a valid `Idempotency-Key`, then send one valid request under the same key and assert it is not a replay. The refused one recorded nothing.
  - `a_cookie_split_across_lines_is_rejoined_and_finds_the_session`: two `Cookie` lines, the second holding `charpente_session=<token>` from a session the test minted, reach an `auth` route as a 200.
  - `two_idempotency_key_lines_get_the_intent_400`: a write with `Idempotency-Key: a` and `Idempotency-Key: b` gets the existing intent 400 text.
  - `a_non_ascii_line_is_dropped_and_its_sibling_kept`: `X-Trace: caf<0xe9>` and `X-Trace: ok` give `"ok"`.

- [ ] **Step 2: Run and see them fail.** `cargo test -p charpente --lib serve::tests`.

- [ ] **Step 3: Implement.** Build a `BTreeMap<String, String>` by appending with the join rule, and count `authorization` lines, before building the `Request`.

- [ ] **Step 4: Run.** `cargo test -p charpente --lib serve::tests` passes, and so does `cargo test -p edge-harness --test smoke`, as a wire sanity check.

- [ ] **Step 5: Docs.** GUIDE §5's new subsection gets a paragraph on repeated lines (the join rule, the cookie case, the Authorization refusal as a pinned block) and on the two `Idempotency-Key` consequence. §9 gets the 400. CHANGELOG, under Breaking changes: "**`serve` joins a repeated header's lines instead of keeping the last, and refuses a request with more than one `Authorization` line.** Lines join with `, ` (`Cookie` with `; `). Two `Idempotency-Key` lines now get the intent 400 rather than the last id; two `Authorization` lines get a 400 naming it, where the last credential was used. GUIDE §5."

- [ ] **Step 6: Commit.** Rebase, add named files, and commit `"serve: join repeated header lines, refuse two Authorization lines (F2 task 5)"`.

---

### Task 6: `describe` lists headers and the raw body

**Files:**
- Modify: `crates/charpente/src/describe.rs` (`RouteInfo`, `route_info`)
- Modify: `crates/charpente-cli/src/genclient.rs` (the mirror `RouteInfo` at ~283, `into_route` at ~480, the `EVERY_SHAPE` literal at ~640)
- Modify (goldens; each moves once, by the two fields only):
  - `crates/charpente/tests/describe.rs`
  - `examples/invoicing/tests/describe_golden.rs`
  - GUIDE §13's JSON block, which `crates/guide-examples/tests/describe_contract.rs` holds against invoicing
  - `crates/charpente-cli/tests/describe.rs`
- Modify: `docs/GUIDE.md` §13 (field descriptions), `DESIGN.md` §7 (the route fields), `CHANGELOG.md`

**Interfaces:**
- Consumes: `Route.headers`, `Route.raw_body` (Task 1), filled by `#[route]` (Task 2).
- Produces: `RouteInfo` gains `pub headers: Vec<HeaderDecl>`, placed right after `params`, and `pub raw_body: bool`, placed right after `request`. The JSON on every route is `"headers": []` or `[{"name": "X-Signature", "arg": "sig", "required": true}]`, and `"raw_body": false|true`. `route_info` asserts `!(raw_body && request.is_some())`. Task 7 reads both fields.

- [ ] **Step 1: Write the failing test** in `crates/charpente/tests/describe.rs`: `describe_lists_declared_headers_and_a_raw_body`. Use a route with `headers(sig = "X-Signature", trace = "X-Trace")`, `trace: Option<String>`, and `RawBody`. Its JSON has the two header entries in declaration order with `required` true then false, `"raw_body": true`, and `"request": null`. Add a plain JSON-body route alongside, with `"headers": []` and `"raw_body": false`.
- [ ] **Step 2: Run and see it fail.** `cargo test -p charpente --test describe`.
- [ ] **Step 3: Implement**, then update each golden. Its diff must be only the two added fields per route. Check this with `git diff -U0 | grep '^[-+]' | grep -v '"headers": \[\]\|"raw_body": false'`, which should leave only the file headers and any route that declares something.
- [ ] **Step 4: Run.**
  - `cargo test -p charpente --test describe` passes.
  - `cargo test -p invoicing --test describe_golden` passes.
  - `cargo test -p guide-examples --test describe_contract` passes.
  - `cargo test -p charpente-cli --test describe` passes.
  - `cargo test -p charpente-cli --lib genclient` passes.
- [ ] **Step 5: Docs.**
  - **GUIDE §13:** the two fields, each in one sentence: `headers` lists what the route reads, and an empty list says it reads none; `raw_body` says the body is bytes, so `request` is null.
  - **DESIGN §7:** the same two fields.
  - **CHANGELOG, under Changed:** "**`describe` lists each route's declared headers and whether it takes a raw body**: `headers` (name, argument, required) and `raw_body`, on every route. GUIDE §13."
- [ ] **Step 6: Commit.** Rebase, add named files, and commit `"describe: a route's headers and raw_body (F2 task 6)"`.

---

### Task 7: The TypeScript client sends declared headers and a raw body

**Files:**
- Modify: `crates/charpente-tsgen/src/routes.rs` (`param_args`, `emit_methods`) and `crates/charpente-tsgen/src/runtime.rs` (`ApiBase.request`)
- Modify: `crates/ts-fixture-app/src/lib.rs`. Add two routes and mount them.
- Regenerate: `ts-fixture/src/generated/client.ts` with `cargo run -p charpente-cli -- gen-client --dir crates/ts-fixture-app --out ts-fixture/src/generated/client.ts`, and `samples.ts` if `cargo test -p ts-fixture-app --test samples` says it moved.
- Create: `ts-fixture/src/headers-raw-body.test.ts`
- Test: `crates/charpente-tsgen/tests/routes.rs`
- Modify: `docs/GUIDE.md` §14, `CHANGELOG.md`

**Interfaces:**
- Consumes: `RouteInfo.headers` (`Vec<HeaderDecl>`) and `RouteInfo.raw_body` (Task 6).
- Produces: a runtime with this signature:

```ts
protected async request<T, E>(
  method: string,
  path: string,
  body?: unknown,
  intent?: [string, string],
  headers?: Record<string, string | undefined>,
  raw?: boolean,
): Promise<Result<T, E>>
```

  - **Header order:** `this.headers(body !== undefined && !raw)` first, then `intent`, then each defined entry of `headers`. Declared headers go last, so a declared `content-type` wins.
  - **Body:** a raw body is passed to `fetch` as is. Otherwise it goes through today's `JSON.stringify` with the bigint replacer.

- **Generated method shape** (spec §8):
  - Args come in this order: path params, header args (Rust argument names in camelCase; `name: string`, or `name: string | undefined` when optional), the body (`body: string | Uint8Array` for a raw body; use `Uint8Array<ArrayBuffer>` if `tsc` refuses `Uint8Array` as `BodyInit`), then `intent?: string`.
  - When a declared header equals the route's `intent` (case-insensitive), the method takes no `intent?`. The intent tuple is `[h, arg]` for a required header and `[h, arg ?? newIntent()]` for an optional one, and that header is left out of the `headers` record.
  - The other headers are passed as `{ "<lowercased name>": arg, … }`.
  - `param_args`' collision asserts extend to header args: none may be `intent`, `newIntent` or `body`, or repeat a path param's or another header's camelCase name. Each assert's text names the route and the fix, like the existing ones.

- **ts-fixture-app routes:**
  - `#[route(POST "/deliveries", public, intent = header("X-Signature"), headers(sig = "X-Signature", content_type = "Content-Type"))] fn receive_delivery(tx: &mut Tx, sig: String, content_type: Option<String>, body: RawBody) -> Result<WireU64, ApiError>`. It returns the body's length.
  - `#[route(POST "/keyed-notes", public, headers(key = "Idempotency-Key"))] fn keyed_note(tx: &mut Tx, key: Option<String>, body: <an existing small Wire body type>) -> Result<WireU64, ApiError>`.

- [ ] **Step 1: Write the failing tests.**
  - **In `crates/charpente-tsgen/tests/routes.rs`:**
    - `a_raw_body_route_takes_bytes_and_its_headers`: the emitted method text for a contract with the first route's shape contains `receiveDelivery(sig: string, contentType: string | undefined, body: string | Uint8Array`, has no `intent?`, and passes `true` as `raw`.
    - `an_optional_intent_header_falls_back_to_a_new_intent`: `?? newIntent()`.
    - `a_header_arg_named_body_is_refused_by_name`: `#[should_panic(expected = …)]`.
  - **`ts-fixture/src/headers-raw-body.test.ts`**, with `stubJsonResponse`:
    - a `Uint8Array.of(0xff, 0x00, 0x7b)` body reaches `fetch` as that same object, unchanged;
    - `x-signature` is the `sig` passed;
    - no `content-type` is sent when `contentType` is `undefined`, and `content-type` is what was passed when it is given;
    - no `idempotency-key` is sent;
    - for `keyedNote`, `key` left `undefined` gives a 32-hex `idempotency-key`, `"k1"` gives exactly `"k1"`, and `content-type` is `application/json`.
- [ ] **Step 2: Run and see them fail.** Run `cargo test -p charpente-tsgen --test routes`, then in `ts-fixture/` run `npm ci && npm run test`. Use the pinned `tsc`, never a bare `npx` in a fresh worktree.
- [ ] **Step 3: Implement**, regenerate the client, and commit it.
- [ ] **Step 4: Run.** These must pass:
  - `cargo test -p charpente-tsgen`
  - `cargo test -p ts-fixture-app`
  - `cargo run -p charpente-cli -- check-client --dir crates/ts-fixture-app --out ts-fixture/src/generated/client.ts`
  - in `ts-fixture/`: `npm run check && npm run test`
- [ ] **Step 5: Docs.**
  - **GUIDE §14:** the header parameters, the raw body, and one writer per header.
  - **CHANGELOG, under Changed:** "**The generated client sends a route's declared headers and a raw body.** Header arguments follow the path params; a raw-body route takes `string | Uint8Array` and sends it unchanged, with no `content-type` of its own; a header the route also reads its intent from replaces `intent?`. `ApiBase.request` gains two trailing parameters, so every generated client's runtime text changes. GUIDE §14."
- [ ] **Step 6: Commit.** Rebase, add named files including the regenerated client, and commit `"tsgen: declared headers and a raw body in the generated client (F2 task 7)"`.

---

### Task 8: Close out

**Files:**
- Modify: `PLAN.md`:
  - Stage 1's F2 row: done, with its commits.
  - The after-launch row "A `#[route]` that reads a request header": closed, pointing at F2.
  - The rehearsal's review F3 (the second clock) noted as closed, since `tx.now()` serves a webhook's timestamp check.
- Modify: `docs/LEDGER.md`: one entry with the commits, the sim seeds and counts, the mutation result and the CI run.
- Modify: `CLAUDE.md` only if a test file was added. None is planned, and `doc_inventory` enforces this.

- [ ] **Step 1: Mutation.** `scripts/mutants.sh --file crates/charpente-macros/src/route.rs --test-package charpente-macros --test-package charpente`. Then the same for `crates/charpente/src/http/mod.rs` and `crates/charpente/src/serve.rs` with `--test-package charpente`, and for `crates/charpente-tsgen/src/routes.rs` with `--test-package charpente-tsgen`. Run `df -h .` first. Compare "Found N mutants" with the total. Every MISSED mutant in code F2 added gets a property, or an argued `.cargo/mutants.toml` entry with its rationale, and `tests/mutants_exclusions.rs`'s pinned count moves with it.
- [ ] **Step 2: Grep the doc diff for stage 2's names.**
  - The controller runs this, not an implementer.
  - Take the route path, the header name, the event names and the secret constant from stage 2's spec §5, reading `main`'s copy.
  - Grep `git diff main...f2 -- docs README.md CHANGELOG.md crates` for each. Zero hits is required.
  - Also grep for a constant secret literal with the prefix stage 2's brief uses.
  - The names go in the controller's ledger notes, not in any tracked file.
- [ ] **Step 3: The full check.** Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo test --workspace --no-fail-fast 2>&1 | tee …`, backgrounded because it runs longer than one tool call. Count `^test result: ok` and compare with the number of test binaries. Then run `npm run check && npm run test` in `ts-fixture/`.
- [ ] **Step 4: Merge.** Rebase `f2` onto `main`, re-run the check if `main` moved, then fast-forward `main` and push after green. CI is the final confirmation: check the run.
- [ ] **Step 5: Commit** PLAN.md and LEDGER.md: `"plan, ledger: F2 done (…)"`.
