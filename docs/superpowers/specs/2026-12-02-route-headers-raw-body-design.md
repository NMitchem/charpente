# F2: a `#[route]` that reads a request header and the raw body (1.0 stage 1)

**Status:** draft, 2026-12-02. The maintainer approved the approach and the short design in
conversation and handed over the rest. Everything below that the conversation did not settle
is marked as my call. A builder check ran on this draft, and its findings are settled in place.

**Where it comes from:** PLAN.md's 1.0 section, stage 1, row F2 ("a `#[route]` that reads a
request header and the raw body", joined 2026-11-29). Also the after-launch row "A `#[route]`
that reads a request header", which F2 takes on, and the stage 2 baseline spec
(`docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`), §3's anti-goals and §4's F2
scope. Stage 2 waits for F2 instead of running on a hand-built edge server.

## 1. Intent

A sender that signs its requests (a payment provider's webhook is the common case) puts the
signature in a header and computes it over the exact bytes of the body. To verify one, a
handler needs both. Today a `#[route]` handler gets neither:

- A `Request` carries its headers (`BTreeMap<String, String>`, keys lowercased), but the glue
  `#[route]` emits receives only the path captures and the body bytes, and it hands the
  handler only path params, at most one decoded JSON body, and `ctx`.
- The body reaches a handler only as a value `decode_body` has already parsed, so the bytes
  that were signed are gone. Re-serializing the value does not give them back.

The launch rehearsal's charpente arm hit the header half of this (review F2). It ran a second
hyper server in front of the kernel to lift a header into the body. That server sat outside
every sim oracle, and its `SystemTime::now()` was the second clock behind review F3. The
rule this spec serves is the one CLAUDE.md states: the framework is the reviewer, so anything
a route reads must be declared where the route is declared, where `describe` can list it and
the type checker can hold the handler to it.

## 2. Goals, non-goals, anti-goals

**Goals**

- A route declares each request header it reads, binds each one to a handler argument, and
  gets the value, or a named 400 when a required one is missing.
- A route can take the body as the bytes received (`RawBody`) instead of a decoded value.
- `describe` lists both. The TypeScript client sends both. A sim workload can build a request
  with any header and any body bytes.
- A sim run and a production server answer the same request the same way. A header value the
  wire would drop is treated as missing in the kernel too.
- No header value is dropped without notice at the wire. Today a repeated header line keeps
  only the last value (§6).

**Non-goals**

- **A way for deploy-time configuration, such as a signing secret, to reach a handler.** That
  is PLAN's after-launch row "A worked first-credential example, and a sanctioned way for
  deploy-time configuration to reach a handler", whose trigger is met. It is its own piece of
  work. F2's docs example uses a constant secret and says why (§10).
- **A signature-verification helper, and a "signed" stance a route declares and the platform
  checks.** Either would close the forged-webhook class before stage 2's baseline measures
  it. The handler verifies with whatever crate it chooses. A platform-checked stance is a
  stage 3 candidate if the baseline shows forged events escaping.
- **Deduplicating by an id read from the body.** stage 2 §4 keeps this gap on purpose
  (`intent = header(…)` cannot read a body field), and §3 forbids any dedupe helper or recipe
  beyond GUIDE §5's current text.
- **A modelled inbound provider in the sim.** stage 2 §4 makes it a stage 3 candidate only.
- **Query-string arguments.** No current need. Only the SSE cursor reads `query`.
- **Header arguments on SSE routes.** No current need, and the SSE expansion is a separate
  code path. It is refused by name (§4) so it is not silently ignored.
- **Typed header arguments** (an integer, an `Id<T>`). See §4, "Types".

**Anti-goals** (any of these makes F2 a failure even if it works)

- **A header read that `describe` cannot list**, such as access to the whole `Request` or a
  `ctx.header(…)` accessor. The audit question "what does this route read?" must be answered
  by an inventory, never by a grep (DECISIONS §11, §13).
- **A credential reaching a handler raw.** `Authorization`, `Proxy-Authorization` and
  `Cookie` are read in one place, the auth ladder, which keeps nothing raw (DESIGN §8).
- **A redelivery answered 422 because it was re-signed.** A sender re-signs every delivery,
  with a fresh timestamp in the signed text, so declared headers stay out of the intent
  record's "same request" hash (§5).
- **A docs example written to stage 2's brief.** stage 2 §3 governs this, and §10 below says
  how.
- **A recorded sim batch that moves.** `crates/sim-fixture`'s and `examples/invoicing`'s
  recorded batches must not change. `describe` goldens do change, visibly (§7).

## 3. Approaches

The maintainer approved approach A.

- **A. Declared header arguments plus a `RawBody` argument type (chosen).** The route line
  names each header and the argument it binds. The handler takes `RawBody` in the body's
  place. `describe` lists both, the TS client sends both, and the macro refuses every
  malformed declaration at compile time. It adds one route word and one type, and it follows
  the path-param convention agents already use.
- **B. Give the handler the request** (a `&Request` argument, or header and body accessors on
  `Ctx`). This is the smallest change, but what a route reads becomes invisible to
  `describe`, to the TS client and to any audit. A credential header could not be refused at
  compile time. Rejected under DECISIONS §11 and §13 (declared on the entry point,
  enumerable).
- **C. A general extractor trait**, so an app could add its own argument kinds. This is
  speculative abstraction CLAUDE.md refuses, and an app-defined extractor is again a read
  `describe` cannot list. Rejected.

Within A, I chose to declare headers on the route line rather than as attributes on the
arguments (`#[header("X-Signature")] sig: String`). Every other thing a route says about
itself is on the `#[route(…)]` line (stance, `cross_tenant`, `intent`, `emits`), so one line
stays the whole inventory. The macro also strips nothing from the signature.

## 4. The declaration

### Syntax

```rust
#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"),
        headers(sig = "X-Signature", sent_at = "X-Timestamp"))]
fn delivery(tx: &mut Tx, sig: String, sent_at: String, body: RawBody) -> Result<(), ApiError>
```

`headers(arg = "Header-Name", …)` is one clause. Each entry binds a header name to an
argument name. The word is plural so it does not read as `intent = header("…")`. That clause
holds one header and stays unchanged. Like `emits(…)`, the clause is given at most once.

### The argument convention, extended

The order becomes: `tx`, one argument per `:param` (path order), **one argument per
declared header (declaration order, each named as its binding)**, at most one body argument
(a JSON value, or `RawBody`), the optional `cap`, and the optional trailing `ctx`.

Position plus name keeps the existing rule: an argument is checked against the name the
declaration gives it, exactly as a path param is. GUIDE §5's list and DESIGN §3's route line
both change to say this.

### Types (my call)

A header argument is `String`, or `Option<String>` when a request may omit the header. Any
other type is a compile error naming those two and saying to parse in the handler.

- Typing headers like path params (`FromParam + Wire`), as PLAN's row sketched, would reuse
  `FromParam`, whose 400 text says "path parameter :name". A header would then get a
  misleading error, against hard rule 5. Giving headers their own parse trait for types no
  current use needs is speculative abstraction.
- A signature header is text the handler parses anyway. A typed header can be added when an
  app needs one.
- Required vs optional is in the type, so there is no default to choose (DECISIONS §13 is
  about a word that gates a behaviour, and here the type is the declaration).

How the macro tells the two apart is the builder's call. A sealed trait implemented for
exactly `String` and `Option<String>`, with an `on_unimplemented` note, survives a type
alias, and a syntactic check does not. Either is acceptable if an alias of anything else
fails to compile rather than silently changing meaning.

### `RawBody` (my call on the API)

`charpente::http::RawBody` holds the body bytes as received, after the body cap (unchanged:
`AppConfig::body_cap`, checked at the wire and again in the kernel, GUIDE §5). Its whole API:

- `bytes(&self) -> &[u8]`
- `into_bytes(self) -> Vec<u8>`
- `json<T: DeserializeOwned>(&self) -> Result<T, ApiError>`, which goes through the same
  `decode_body` path and so answers the same named 400s ("this route requires a JSON body of
  type T", "invalid JSON body for T: …").

`json` exists so a handler that verifies and then decodes keeps the platform's error text
and needs no `serde_json` dependency of its own. `RawBody` takes the body position, so a route
has a JSON body or a raw one, never both. It is allowed wherever a JSON body is. It is not
`Wire`, and passing it to `decode_body` must not compile.

### What the macro refuses

Each is a compile error naming the contract and the fix (hard rule 5). Each has a
`compile_fail` pin in `crates/charpente-macros/tests/compile_fail/` and a line in GUIDE §5's
"What `#[route]` rejects" (the pinned block) and §9's error index. Wording below is a draft:
the builder may tighten it, and the pins hold whatever lands.

- `headers` written any way but `headers(arg = "Name", …)`: "`headers` binds each header a
  route reads to an argument: `headers(sig = \"X-Signature\")`".
- `headers()` with no entry: "`headers()` names no header — bind one, such as
  `headers(sig = \"X-Signature\")`, or drop it".
- A name that is not a header name: the same tchar rule and text shape as `intent`'s ("names
  no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~").
- A credential header (`Authorization`, `Proxy-Authorization`, `Cookie`, any case): "names a
  credential header: charpente reads credentials in one place, the auth ladder, and never
  keeps one raw (DESIGN §8) — declare the route `auth` and read the caller through
  `ctx.principal()`".
- One header named twice, compared case-insensitively: "`headers(…)` names `<Name>` twice —
  one header binds one argument".
- A binding named `tx`, `ctx` or `cap`. Those names already mean something in the convention.
- The clause given twice: "`headers` given twice — write it once".
- On an SSE route: "`headers(…)` is for a GET, POST, PUT, PATCH or DELETE route; an SSE route
  reads no declared header".
- A declared header with no argument in its position, or an argument named other than its
  binding: "`<handler>` declares the header `<Name>` as `<arg>`, so the argument after the
  :params must be named `<arg>` — got `<x>`". The existing count error ("takes N argument(s)
  after `tx` …") is reworded to count declared headers too.
- A header argument of any type but `String` or `Option<String>` (above).

The credential list is the one `intent` already uses, so it lives in one place in
`route.rs` rather than in two copies.

## 5. The request path

### Glue

The emitted glue receives the request's headers as well as the captures and the body. Today
`Glue` is `fn(&mut Tx, &Ctx, &[String], &[u8])`. Whether it takes the headers map or the
whole `&Request` is the builder's call. `Glue` is public, and a hand-built route changes with
it (DECISIONS §15: charpente's APIs change in place). The handler still gets only what it
declared.

### A missing required header

A required header that is absent gets a 400 before the handler runs, inside the request's
transaction, like a path param that does not parse. Draft text (pinned in GUIDE §5):

```text
`<method> <pattern>` needs a <Name> header for its handler's `<arg>` argument. A value holding a byte other than a tab or a visible ASCII character is dropped and arrives as missing; a route that takes requests without the header declares the argument `Option<String>`.
```

`<Name>` is spelled as declared. An optional header that is absent is `None`.

### Which values count (my call)

The wire admits a value only when hyper's `HeaderValue::to_str` accepts it. That means a tab
or bytes 0x20 through 0x7e; any other byte drops the value (serve.rs, today). The kernel
applies the same rule to a declared header, so a value a sim workload or a test sets holding
any other byte reads as missing too, and the sim answers as production would. An intent id
already follows this rule (GUIDE §5, the 400 bullet).

Values are passed to the handler exactly as received: no trimming beyond what the HTTP
parser already does, and no case change. (Amended in the final fix wave, R16: the parser
trims spaces and tabs at either end, so the kernel trims the same bytes, and a sim or test
request reads as production's. An intent id is not trimmed; that gap predates F2.)

### Retry-safe writes are unchanged, and that is a requirement

The intent record's "same request" hash covers method, path, query and body, never headers
(GUIDE §5). This stays so, and F2 adds a test that pins it: a write re-sent with the same body
and intent id but a different signature header is answered from the record (status, body,
`idempotent-replayed: true`), not 422. A sender re-signs every delivery, so a hash that
covered declared headers would refuse every redelivery.

When a copy is answered from the record, its handler does not run, so its signature is not
checked again. The copy applies nothing, and its reply is the first copy's. GUIDE says this
in one sentence, so nobody reads "answered from the record" as "verified again".

A handler that rejects a forged request returns `Err`, its transaction is dropped, and no
record is kept, so the forgery cannot claim the intent id ahead of the real delivery. This
already holds (GUIDE §5) and needs no change. F2's docs example relies on it and says so.

### Determinism

None of this changes it. A request is an input, the handler stays a pure function of its
transaction and its arguments, and an HMAC computed in a handler is pure. No new IO, clock
or entropy reaches the core. A timestamp check uses `tx.now()`, the step's time, which is how
F2 removes the rehearsal's second clock (review F3).

## 6. The wire edge: repeated header lines

`serve`'s request conversion inserts each header line into the map, so a repeated header
keeps its last value and the others vanish silently (`crates/charpente/src/serve.rs`, the
`to_str` loop). With header arguments, that would hand a handler one of two values without
saying so.

F2 joins repeated lines in arrival order: with ", " per RFC 9110 §5.3, except `Cookie`,
joined with "; " per RFC 9113 §8.2.3. Consequences, each stated in GUIDE and covered by a
test:

- A request with two `Idempotency-Key` lines (or two lines of a route's intent header) now
  carries "a, b", which holds a space, and gets the existing intent 400 instead of silently
  using the last. An ambiguous id is refused by name.
- **A request with more than one `Authorization` line is refused at the wire with a 400.**
  Joining alone would not be enough. `bearer_or_cookie` (`crates/charpente/src/http/app.rs`)
  reads a joined "Bearer a, Bearer b" as the bearer token "a, Bearer b" and gets the ladder's
  401. But a joined "Basic x, Bearer y" fails its `Bearer ` prefix and falls through to the
  session cookie or to no credential, which a `public` route serves silently. Today the last
  line wins, which is just as silent. RFC 9110 §11.6.2 defines `Authorization` as one
  credential, so more than one line is a malformed message, and it is refused by name before
  anything runs. Draft text, pinned: "a request carries at most one Authorization header —
  this one carried <n>; send one credential". charpente never reads `Proxy-Authorization`,
  so it is joined like any other header.
- A cookie split across lines, as HTTP/2 allows, is rejoined with "; ", so the session cookie
  is found. `bearer_or_cookie` splits on ';' and trims, so it reads the joined value as is.
- A dropped non-ASCII line is dropped before joining, as today. Whether a header with one
  dropped line and one kept line should be refused instead is the builder's call. I lean to
  dropping only the bad line, since the kernel rule above already treats a fully dropped
  header as missing.

This changes only `serve` (the wire). The kernel's `Request::header` builder keeps its
replace-on-insert behaviour, and a test or workload that wants a joined value sets the joined
text itself.

## 7. `describe`

`RouteInfo` gains two fields, on every route (my call on the shape):

```json
"headers": [{ "name": "X-Signature", "arg": "sig", "required": true }],
"raw_body": false
```

- `headers` lists declared headers in declaration order, each name spelled as declared, and
  is empty when none are declared. It carries no schema, because a header is always a string.
- `raw_body` is true exactly when the body argument is `RawBody`. Then `request` is `None`,
  and `describe` asserts that the two never both claim a body.

The fields appear on every route rather than being skipped when empty, so the contract says
"this route reads no header" explicitly. Each of these moves once, visibly, in F2's commits:
- GUIDE §13's `describe` JSON block;
- `crates/guide-examples/tests/describe_contract.rs`'s expectation;
- `examples/invoicing`'s `describe_golden`;
- `crates/charpente/tests/describe.rs`, whose `RouteInfo` JSON is pinned;
- `charpente-cli`'s `describe` tests;
- `charpente-cli`'s contract mirror in `src/genclient.rs`: its own `RouteInfo`, `into_route`,
  and the `EVERY_SHAPE` literal.

No recorded sim batch moves.

DESIGN §7 (`describe` route fields) lists the two fields.

## 8. The TypeScript client

For a route that declares headers or takes `RawBody` (my call on the shape):

- **Header arguments** are typed method parameters after the path params and before the
  body, in declaration order, each named by its Rust argument in camelCase. A required one is
  `name: string`. An optional one is `name: string | undefined`, not `name?:`, because a
  required body may follow it. The client sends each under its lowercased name and omits an
  `undefined` one. `param_args`' per-argument collision checks (`charpente-tsgen/src/routes.rs`)
  extend to header arguments: none may be `intent`, `newIntent` or `body`, or repeat a path
  param's or another header's name. (Amended in the final fix wave, R14 and R17: a name is
  refused only where the method has it, `body` when the route takes a body, `intent` when the
  method takes `intent?`, `newIntent` when it calls `newIntent()`, path params included; a
  reviving method's own local is `__r`, which no camelCased argument can be.)
- **One writer per header.** A route may bind its own intent header with `headers(…)`
  (`Idempotency-Key`, or the header its `intent = header("…")` names). That is allowed, and
  one sender needs it: a sender that puts its event id only in the body and signs in a
  header has only one header that changes per delivery, so that header is both the route's
  intent and the argument the handler verifies. In the client, the header argument then
  replaces the write method's `intent?` argument. An `Option` one left `undefined` gets
  `newIntent()`, as `intent?` does today, and a required one is the caller's to pass. A
  declared `Content-Type` is sent as given and overrides `ApiBase`'s default for a JSON body.
- **A raw body** is `body: string | Uint8Array`, sent unchanged. The client sets no
  `content-type` of its own for it, and a declared `Content-Type` header argument supplies
  one.
- A route that declares neither generates exactly what it does today.

Supporting a raw body needs a change in `ApiBase.request` (or a sibling member, which then
joins `APIBASE_MEMBERS`). That changes the runtime text every generated client carries, so
the committed client, `ts-fixture/src/generated/client.ts` (CI runs `check-client` against
it), moves once. `crates/ts-fixture-app` gains one route with a required header, an optional
header and a `RawBody`, and a second route that binds its own intent header. The runtime
proof follows the existing pattern, with no new rig. A `ts-fixture/src/*.test.ts` test runs
under `npm run test` against `src/testing/fetch-stub.ts` and checks that the generated
methods send the exact bytes, the lowercased header names, no `content-type` for a raw body,
and one intent header. A Rust kernel test (§9) checks that the handler receives the same.
`npm run check` covers the new signatures under `exactOptionalPropertyTypes`.

## 9. The sim, and what proves F2

**Sim.** Nothing is drawn by the platform. A workload builds the request it sends and draws
header values and body bytes with `sim.input()` like any other input. `Request` gains one
builder, `raw(bytes: impl Into<Vec<u8>>)`, which sets the body unchanged. `json` and `header`
are unchanged. `Drive` still stamps only `Idempotency-Key` (GUIDE §8). A route with
`intent = header(…)` already has its workload set that header.

**Oracles** (the evidence bar is CLAUDE.md's, and seeds and counts go in the commits):

- **Macro:** a `trybuild` pin per refusal in §4, plus pass cases (required, optional, two
  headers, headers with `RawBody`, headers with `cap` and `ctx`, `RawBody` with no headers).
  Unit tests in `route.rs` for the credential and tchar rules, beside `intent`'s.
- **Kernel** (`crates/charpente/tests/http.rs` or `intents.rs`): each value reaches its
  argument. A missing required header gets the pinned 400 and the handler does not run. A
  missing optional header gives `None`. A value with a non-admitted byte reads as missing.
  `RawBody` holds the exact bytes, including non-UTF-8 and an empty body. `RawBody::json`
  gives the two named 400s. The cap applies. A re-signed redelivery is answered from the
  record and not 422 (§5).
- **Sim:** one seeded `Drive` run, with faults, over a route that verifies an HMAC header
  over `RawBody` and writes. It checks that every delivery the sender saw answered took effect
  once and that forged deliveries, drawn by the workload, took effect never. It lives where it
  moves no recorded batch (a test in `charpente` or `charpente-sim`, or a new `examples/` sim
  example; the builder picks). Its seed is pinned with its reason asserted (a pinned seed names
  a universe, and a re-keyed stream renames it), and its batch is run over fresh seeds before the commit.
- **Wire** (`crates/edge-harness`): repeated header lines over real TCP are joined as in §6.
  Two `Authorization` lines get the pinned 400 and run nothing. A non-ASCII value arrives as
  missing. Exact body bytes arrive at a `RawBody` handler.
- **describe and TS:** the goldens in §7, `check-client` against the committed client,
  `ts-fixture-app`'s `samples`, and §8's fetch-stub test.
- **Docs:** `guide-examples` compiles every new block. `doc_truth` holds every new pinned
  text, and the pinned count rises by the number added.
- **Mutation:** a scoped `scripts/mutants.sh` run over the changed source files, with
  `--test-package` for each file's crate, and no MISSED mutant left unexplained.
  `.cargo/mutants.toml` gains no entry without its rationale.

## 10. Docs (hard rule 6, and stage 2's anti-goals)

**What changes:**

- **GUIDE §5** gains a subsection, "Reading a header and the raw body". It covers the
  declaration, the types, `RawBody`, the missing-header 400, the value rule, and how
  repeated lines are joined. It holds one worked example: a generic signed webhook that
  checks an HMAC-SHA256 signature in constant time, rejects a timestamp too far from
  `tx.now()`, then decodes with `RawBody::json` and applies the write. The example:
  - uses a constant secret and says why: no sanctioned way yet exists for deploy
    configuration to reach a handler (PLAN's row), and a real secret belongs outside the
    source;
  - names the crates it uses. `crates/guide-examples` adds them as dependencies, and nothing
    that ships does;
  - shows no dedupe beyond what §5 already teaches (`intent = header(…)` for a sender that
    sends an id header).
- **GUIDE §5, "Retry-safe writes":** the sentence saying a handler cannot yet read the
  signature header is replaced with a pointer to the new subsection. Add one sentence saying
  a copy answered from the record is not re-verified (§5 above). The paragraph on a sender
  whose id is only in the body is corrected to state the wire's behaviour. Over the network a
  write route needs an intent header, so such a sender is refused with the 400 on every
  delivery until its route names a header the sender does send. That header's value is then
  the intent id: each distinct value is its own intent, and a value reused with a different
  body is answered 422. That is a statement of what the code does, not a dedupe recipe: the
  text still says the route keeps its own table, as today.
- **GUIDE §5, "What `#[route]` rejects", and §9's error index:** the §4 refusals and the
  missing-header 400.
- **GUIDE §13:** the two `RouteInfo` fields, and the JSON block regenerated.
- **GUIDE §14:** header parameters and the raw body in the generated client.
- **GUIDE §8:** `Request::raw`, and that a workload sets declared headers itself.
- **DESIGN §3** (the route convention line) and **§7** (the `describe` route fields).
- **CHANGELOG:** an Unreleased entry.
- **PLAN.md:** the F2 row in stage 1 is marked done with its commits. The after-launch row
  "A `#[route]` that reads a request header" is closed. The rehearsal's review F3 (the second
  clock) is noted as closed by `tx.now()`.

**Who writes the docs and how they are checked (stage 2 §3):**

- The agents that wrote stage 2's briefs and checks write none of F2's docs. The agent that
  writes GUIDE text gets no path to, or text from, the judge repo, and its dispatch carries
  no name from a brief. The example's route, headers, event shape and signing scheme are its
  own generic choices.
- The brief's names are in this repo too: `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`
  §5 names the webhook route, the signature header, its signing format and the event names,
  and so does `docs/superpowers/plans/2026-11-29-stage-2-billing-task.md`, as do the gitignored
  `.superpowers/sdd/2026-11-29-stage-2-billing-task/` files. So the doc-writing agent works in
  a worktree with those paths removed, gets its brief as text extracted from this spec's
  §4–§10 (not this file, which links the stage 2 spec), and is told not to read git history.
  After it finishes, the controller greps F2's whole doc diff for the names stage 2 §5 lists,
  and they must be absent. This spec and F2's plan do not copy those names.
- Before the release, F2's doc changes are read against the frozen briefs, as stage 2 §3
  requires, and any brief name is cut. That read belongs to the release, not to F2's
  commits, but F2's last task lists the doc diffs it covers.

## 11. Constraints

- Hard rules 1 through 6 apply. Nothing here touches `charpente-core`. The fence is unchanged.
- Apps depend on `charpente` alone, so every macro path stays `::charpente::`, and
  `sim-fixture` pins that.
- The recorded batches of `sim-fixture` and `invoicing` must not move. Neither fixture gains
  a route for F2.
- F1 (status codes and a typed conflict) also changes `#[route]`'s glue and the TS client.
  F1 has no spec yet. Whichever of F1 and F2 lands second carries the other's changes, and
  neither waits on the other.
- The commits name no person, and no private project.

## 12. Left to the builder

- How the macro detects `RawBody` and the two header types (§4), within the rule that an
  alias of anything else fails to compile, never silently.
- Whether `Glue` takes the headers map or `&Request` (§5).
- The exact refusal and 400 texts, within §4 and §5's content: each names the contract, the
  site and the fix.
- How `ApiBase` sends a raw body (§8).
- Where the sim proof lives (§9), within "moves no recorded batch".
- A header with one dropped line and one kept line (§6).
- Task order and splitting.

## 13. Calls I made, for the maintainer to check

1. Header arguments are `String` or `Option<String>` only, not typed like path params (§4).
2. Headers are declared on the route line, `headers(arg = "Name", …)`, not as argument
   attributes (§3).
3. `RawBody` has three methods, including `json::<T>()` for the platform's 400 text (§4).
4. Credential headers are refused at compile time with the same list `intent` uses (§4).
5. The kernel treats a value the wire would drop as missing, so sim and production agree (§5).
6. Repeated header lines are joined at the wire instead of the last one winning, and more
   than one `Authorization` line is refused with a named 400 (§6). Two `Idempotency-Key`
   lines now get the intent 400.
7. `describe` lists `headers` and `raw_body` on every route, which moves its goldens once
   (§7).
8. The TS client takes optional headers as `string | undefined` positionally (§8).
9. GUIDE's "id only in the body" paragraph is corrected to say the wire refuses such a sender
   until its route names a header the sender does send (§10). This is the call nearest
   stage 2's anti-goal on dedupe recipes, so it is the one to read first.
10. A route may bind its own intent header with `headers(…)`. The TS client then takes that
    header argument in place of `intent?` (§8).
