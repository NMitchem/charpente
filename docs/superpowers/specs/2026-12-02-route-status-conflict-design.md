# F1: a `#[route]` that answers 201 or 202, and a typed conflict (1.0 stage 1)

**Status:** draft, 2026-12-02. The maintainer chose the approach in conversation (§3, B: the
conflict is typed and declared by the handler's return type) after asking for it to be judged
against MANIFESTO and the agent-as-user stance. Everything below that the conversation did not
settle is marked as my call. A builder check ran on this draft, and its findings are settled in
place.

**Where it comes from:** PLAN.md's 1.0 section, stage 1, row F1 ("a `#[route]` that answers a
status other than 200, and a typed conflict"), and the after-launch row "A `#[route]` that
answers a status other than 200", which F1 takes on (the launch rehearsal's review F1). The
stage 2 baseline spec (`docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`) §12
ships F1 in the stage 1 release that the charpente arm builds on, so F1 is on the path to
stage 2's tag. The controller checked F1 against stage 2's brief, copying no names: every status
the brief fixes for the app's own routes is one F1 or the platform already answers, and the brief
fixes no non-2xx body.

## 1. Intent

`#[route]`'s glue answers 200 on `Ok`, and `ApiError` maps to 400, 401, 404 and 500 only. An
API that answers 201 on a create, or 409 when the current state refuses a request, cannot be
written with `#[route]`. The launch rehearsal's charpente arm met exactly that brief and
hand-built all seven routes as `Route` structs GUIDE never documents. Each one parsed its own
body. `describe` reported a `Null` response for all of them, and a generated client would have
been useless. The typed surface, which is the oracle for the HTTP layer's shape, was gone.

F1 puts those answers back on the typed path. Its rule is CLAUDE.md's: the framework is the
reviewer. What a route can answer belongs where the route is declared, where `describe` lists
it, the type checker holds the handler to it, and the generated client makes its callers
handle it.

A refusal is part of a route's shape. If a route can answer 409 with a string, nothing in the
contract moves when the route starts refusing, or when what it refuses changes. When the
conflict is a type in the route's signature, a change to it moves `describe`'s pinned shape and
breaks the TypeScript build wherever a caller handles it. The agent calling the API gets a
refusal it can act on by type, with an exhaustive switch over the reasons, instead of parsing
prose. That is the "no" an agent can act on, and it is why the conflict is typed and not an
envelope with a message (§3).

### Checked against the north star

The maintainer approved this spec on the condition that it holds to MANIFESTO and the rules
CLAUDE.md draws from it. Checking it against them changed three things, each argued where it
lands:

- **The platform enforces the rule, so no agent has to remember it.** A hand-built `Route`
  could state one status and answer another, which no check caught, and its glue could answer
  409 through `Ok` and commit what it had staged. The kernel now holds every route's answer to
  its declaration (§5). The draft had left hand-built routes unchecked, and that contradicted
  this spec's own anti-goal that no path may let the contract lie.
- **A refusal is only for something actually wrong.** A "no" that flags correct code costs
  the agent a cycle and teaches it nothing (MANIFESTO §3). `status = 200` is correct, only
  redundant, and a typed conflict on a GET is declared and judged like any other. The draft
  refused both, and neither is refused now (§4).
- **What stays refused is a real mistake with a fix in the text.** `status = 201` on a read
  claims to have created something, and an SSE route's return type is fixed.

The rest held: the refusal path is typed and declared where the route is (§4); `describe`, the
statement a person reads, cannot drift from what the handler answers (§7); a refusal's
"commits nothing" comes from the abort path, not from the handler author's care (§5); and
"acked" has one platform-owned definition a check cannot quietly narrow (§9).

## 2. Goals, non-goals, anti-goals

**Goals**

- A write route declares a success status of 201 or 202 and answers it on `Ok`.
- A route refuses with a typed 409 whose body is a type the app declares. The handler's
  return type is the declaration, and nothing else needs to be kept in step with it.
- A refusal commits nothing, the same as every `ApiError` today.
- `describe` lists each route's success status and conflict type. The generated client
  returns the status of every failure, and on a conflict route its error type includes the
  conflict's body.
- A route's error type is `ApiError` or `Conflict<C>` and nothing else, so `describe` can no
  longer advertise an error schema the wire never sends (§7).

**Non-goals**

- Typed bodies for any status other than 409. GUIDE's fixed status set stays (still no 403),
  and every other non-2xx body stays `{"error": "<message>"}`.
- A success status chosen at runtime. A route answers the one status it declares.
- 204 No Content, and any 2xx other than 200, 201 and 202.
- Documenting hand-built `Route` structs as a sanctioned path. They stay undocumented.

**Anti-goals** (any of these makes F1 wrong even if every test passes):

- **A conflict that commits.** A handler can stage writes before it refuses. A conflict that
  committed them, or that wrote an intent record, would turn "refused" into "half applied",
  and the client would be told nothing happened.
- **A 409 the client cannot tell apart.** The platform already answers 409 on some write routes
  (the intent record's refusals, GUIDE §5 "Retry-safe writes"). A client must be able to tell
  the app's typed conflict from those without reading message text.
- **A contract that can lie.** No path, a hand-built `Route` included, may let a route's
  handler answer a status or a conflict its declaration does not list, or let `describe` list one the handler cannot
  answer. A copy answered from its intent record is the exception, by design. It keeps its
  first copy's answer, even when a deploy since then changed the route's declared status. GUIDE
  says so, and no assert may sit on the replay path, because it would turn a legitimate replay
  into a crash.
- **A vacuous check.** GUIDE and the scaffold teach `phase.status(i) == Some(200)` as "this
  request was acked". On a route that declares 201 that filter matches nothing, and the check
  judges nothing while reading green. F1 must not ship with that trap in the docs (§9).
- **Stage 2's names in charpente's docs.** Stage 2 §3's rule applies to F1 exactly as it did to
  F2 (§10).

## 3. Approaches

- **A. An envelope conflict.** `ApiError::Conflict(String)` answers 409 with
  `{"error": "<message>"}`, and the client learns the status. This is the smallest change and
  enough for the brief, but the refusal stays invisible to the contract. Any handler can start
  answering 409 and nothing in `describe`, the goldens or the client moves. A calling agent
  branches on the status and then parses prose. Rejected, because it leaves the refusal path
  outside the oracle that §1 is about.
- **B. A typed conflict declared by the return type (chosen).** A route that can refuse returns
  `Result<T, Conflict<C>>`. `C` is the app's own `Serialize + Wire` type. The glue answers
  `Conflict::Refused(c)` with 409 and `{"conflict": <c>}`. `describe` lists `C`, and the client's
  error type for that route becomes a union. `ApiError` does not change. It costs a new public
  type, macro work, `describe` and TS client changes, and doc moves.
- **B′. A generic `ApiError<C = NoConflict>`.** Rejected. Default type parameters do not take
  part in inference, so `.ok_or(ApiError::NotFound)?`, the most common line in GUIDE, would stop
  compiling without annotations, and `TxError<ApiError>` and every `Tenant` impl would carry the
  parameter.
- **B″. A route flag `conflict = C` plus a type-erased `ApiError` variant.** Rejected. Nothing
  links the flag to the value at compile time, so the check moves to runtime, and a route that
  declares one type and refuses with another becomes a 500 instead of a compile error.
- **C. A handler that returns a status or a whole `Response`.** Rejected. It is what the
  rehearsal's hand-built routes did, and `describe` cannot know the answer.

## 4. The declaration

### The success status

A route flag, `status = 201` or `status = 202`, on a POST, PUT, PATCH or DELETE route
(`status = 200` is accepted anywhere and is the default):

```rust
#[route(POST "/notes", auth, status = 201)]
fn create_note(tx: &mut Tx, body: NoteBody, ctx: &Ctx) -> Result<NoteView, ApiError> { … }
```

A route that writes no `status` answers 200, as today. (My call: a number rather than a word
such as `created`, because the number is what HTTP, every brief and every client already
use.)

### The conflict

The handler's return type declares it:

```rust
pub enum Conflict<C> {
    /// The route's own refusal: answered 409 with `{"conflict": <C>}`.
    Refused(C),
    /// Every other refusal the handler has, answered as `ApiError` answers it.
    Api(ApiError),
}

impl<C> From<ApiError> for Conflict<C> { … }
impl<C> From<std::io::Error> for Conflict<C> { … }
```

A handler on a conflict route uses `?` exactly as it does today. Reads convert through
`io::Error` and helpers through `ApiError`, and it refuses with
`Err(Conflict::Refused(Locked { by }))`. `C` has the success type's bound, `Serialize + Wire`.
A `String` is allowed, so a route that wants a 409 with a sentence can have one, and `describe`
still says the route can conflict. `Conflict` lives in `charpente::http` beside `ApiError`.
(My call on the name and the variant names. `Conflict<C>` names what is special about the route
in its signature, and `Refused` says what happened.)

### The argument convention, extended

The return rule in GUIDE §5 becomes: a handler returns `Result<T, ApiError>`, or
`Result<T, Conflict<C>>` when it can refuse with a typed 409, where `T` and `C` are both
`Serialize + Wire`. Both type arguments are written out, as today.

### What the macro refuses

Each refusal names the contract, the site and the fix (hard rule 5). Each gets a `trybuild`
pin:

- `status = 201` or `status = 202` on a GET or SSE route: a read creates and accepts nothing,
  so it answers 200.
- `status` with a value other than 200, 201 or 202, 204 included: a route answers one of those
  three with its value, and the text names them. `status = 200` is accepted and means what
  writing nothing means. It is redundant, not wrong, and a refusal is reserved for a mistake.
- `status` given twice, or not written as an integer literal.
- `Conflict<C>` on an SSE route, whose return type is fixed. A GET may declare a conflict: it
  is typed, listed and judged like any other, so refusing it would flag correct code.
- An error type that is neither `ApiError` nor `Conflict<C>`. That includes an alias of either
  and an app's own type, like `crates/ts-fixture-app`'s `LimitExceeded` today. The text names
  both forms. The glue also pins the type it found to the platform's own, so a type of the
  app's that happens to be named `ApiError` or `Conflict` fails to compile instead of passing
  silently.
- `FLAGS`, the shared "that isn't a route flag" text, gains `status = 201`.

## 5. The request path

### Glue

On `Ok(value)` the glue answers `Response::json(<declared status>, &value)`. On
`Conflict::Refused(c)` it answers 409 with `{"conflict": <c>}`. On `Conflict::Api(e)`, or a plain
`ApiError`, it answers `e.response()`, unchanged.

**A conflict takes the abort path.** The transaction a refused request staged is discarded
exactly as an `ApiError` discards it (`TxError::App` through `group.stage`). It never commits
an `Ok` that happens to carry status 409. Two constraints on the mechanism, which is otherwise
the builder's:
- `ApiError` gains no public variant an app could fill with a hand-built `Response`, so the
  only way to a typed 409 body is `Conflict<C>` through the glue.
- `Glue`'s error type may change (a platform type carrying either an `ApiError` or a built
  conflict response). `Glue` and `RouteGlue` are public but undocumented, and no
  compatibility is owed (MANIFESTO §8).

### Every route's answer is held to its declaration

The macro's glue answers only what its route declares, by construction. A hand-built `Route`'s
glue could answer anything, so the kernel checks every glue answer the moment it returns,
inside the staged closure and before anything commits:
- An `Ok` answer must carry the route's declared `status`. One that does not, a 409 included,
  is refused: the request is answered 500 with a text naming the route, the declared status,
  the answered one and the fix, and nothing it staged commits. This is the shape of
  `JobShapeRefusal`'s and `TableWriteRefusal`'s answer today.
- A conflict from a route whose `conflict` is `None` is refused the same way.
- Only an answer the glue just produced is checked. A copy answered from its intent record
  never is (§2's exception).

For a macro route the check cannot fire. A test with a hand-built glue proves it can (§9). No
hand-built glue in the repo answers anything but its 200 through `Ok` (`serve.rs`,
`kernel/tail.rs`, `http/router.rs`, `http/intent.rs`), so none moves.

### Retry-safe writes

- A refused request writes no intent record, because nothing committed. The rule is the
  retry-safe-writes spec's §4.2 ("On `Err`, nothing commits, and a re-send runs again"). A copy
  re-sent under the same key decides again on the state it finds, so it can be answered
  differently from a first copy whose reply was lost. That keeps a request exactly-once
  observable: the client never saw the lost refusal, and the only answer it sees matches the
  only effect there is. This is today's behaviour for every `ApiError`, and F1 keeps it.
- A 201 or 202 is recorded with its status, and a copy answered from the record replays it with
  `Idempotent-Replayed: true`, as any recorded status replays today. A record keeps the status
  its first copy was answered with, so a replay after a deploy that changed the route's status
  answers the old one (§2's exception). Nothing in `intent.rs` changes.
- The platform's own refusals keep their status and their `{"error"}` body: 409 for a slot
  shared with another request's id, 409 for a reply that carried a credential or was too large,
  and 422 for a key reused with another body. The `conflict` key is what tells the app's 409
  apart (§6).

### Group commit

A conflict in one request discards that request's staged effects only. The other requests in
its group commit as they would have. This is today's `ApiError` behaviour, and §9 pins it for
`Conflict`.

### Sim and `Drive`

Nothing here is drawn. `Drive` and `Losses` already count any 2xx with a committed record as
acked (`drive.rs`, the `(200..300)` test), and a 4xx is the app's answer and is not re-sent
(GUIDE §8), so a 201 is acked and a 409 is not re-sent with no change to either.

### Determinism

The answer is a function of the handler's result and the route's declaration. Nothing new
reads a clock, entropy or IO.

## 6. The wire

- 201 and 202 carry the handler's value as JSON, as 200 does.
- A typed conflict is `409` with `{"conflict": <C as JSON>}`. (My call on the envelope. It
  mirrors `{"error": …}`, and the key is what separates the app's 409 from the platform's
  without reading text.)
- Every other non-2xx body is unchanged.
- `serve` passes the status through unchanged. The wire needs no change, only a test (§9).

## 7. `describe`

`RouteInfo` gains two fields, on every route, placed after `error` (my call on the shape):

```json
"status": 201,
"conflict": { "Ref": "Locked" }
```

A reference is written the way every route's `error` is today (`TypeSchema` derives `Serialize`
with no rename), and a primitive is written bare: `Conflict<String>` gives `"conflict": "String"`.

- `status` is the declared success status: 200, 201 or 202. A stream route reads 200.
- `conflict` is `C`'s schema reference, or `null` when the route cannot conflict. `C` joins
  `Contract.types` through the route's own registration, as `T` does.
- `error` stays on every route and is always `ApiError`, the envelope. It stays rather than
  being dropped because the generated client and the goldens read it, and dropping it would
  move more than F1 needs (my call).
- **The hole this closes.** Today an HTTP route may return any `E: Wire` that converts into
  `ApiError`. `describe` then lists `E`'s schema while the wire sends the `{"error"}`
  envelope. `crates/ts-fixture-app`'s `withdraw_invoice` does exactly that, and its doc comment
  records it as "a latent framework gap … recorded here rather than fixed". Under F1 that
  route is refused (§4). It becomes `Result<InvoiceView, Conflict<LimitExceeded>>`, so its
  error-position `Int64` specimen describes a body a real server sends, and the doc comment is
  rewritten to say so.

`to_human` renders both fields on the route line. Each of these moves once, in F1's commits:
GUIDE §13's JSON block, `crates/guide-examples/tests/describe_contract.rs`, `examples/invoicing`'s
`describe_golden`, `crates/charpente/tests/describe.rs`, `charpente-cli`'s `describe` tests, and
`charpente-cli/src/genclient.rs`'s contract mirror (its `RouteInfo`, `into_route` and
`EVERY_SHAPE`). No recorded sim batch moves. `Route` gains `status: u16` and
`conflict: Option<fn() -> TypeSchema>`. A hand-built `Route` states them itself, and the kernel
holds its glue to them (§5). Its `response` schema stays unchecked, as today, because no value
check is possible at that layer.

## 8. The TypeScript client

- **Every failure carries its status.** The runtime's `Result` becomes
  `{ ok: true; data: T } | { ok: false; status: number; error: E }`. `ApiBase.request` fills
  `status` from the response.
- **A conflict route's error type is a union.** The runtime gains `interface Conflict<C> { conflict: C }`,
  and that route's method returns `Promise<Result<T, ApiError | Conflict<C>>>`. A caller narrows
  with `"conflict" in r.error`, and then switches on `C` exhaustively. The status alone does
  not narrow it, because the platform's own 409s carry `ApiError` (§5). (My call on the shape.)
- **Revival.** `C` is revived by the same schema walk as every other position, applied only
  when the body carries `conflict`. `LimitExceeded`'s `Int64` is the standing proof.
- A route that declares neither generates what it does today apart from the `status` field,
  which is in the shared runtime.

The runtime text changes, so the committed client (`ts-fixture/src/generated/client.ts`, which
CI checks with `check-client`) moves once. A `ts-fixture/src/*.test.ts` test under
`npm run test`, against `src/testing/fetch-stub.ts`, checks that `status` reaches the failure arm.
It also checks that one conflict route's 409 `{"conflict"}` body narrows to `Conflict<C>` with its
`Int64` revived, and that the same route's 409 `{"error"}` body narrows to `ApiError`.
`npm run check` covers the new types under `exactOptionalPropertyTypes`.

## 9. The sim, and what proves F1

**The vacuous-check trap (anti-goal).** `Phase` gains `succeeded(i) -> bool`, true when request
`i` was answered 2xx. The same goes for the type that holds the re-sent answers, wherever
`status(i)` exists today (`drive.rs`). `Drive`'s and the harness's own `(200..300)` tests call
it, so "acked" has one definition. GUIDE's three `phase.status(i) == Some(200)` sites (the
§8 paragraph that teaches it, and two examples) and the scaffold template's two (`sim.rs.tmpl`)
move to `succeeded(i)`. Those routes answer 200 only, so no result and no recorded batch moves.
A copied check then stays right when its route declares 201, or is changed to. (My call: a
named method rather than a range test written out at each site.)

**Oracles** (CLAUDE.md's evidence bar; seeds and counts go in the commits):

- **Macro:** a `trybuild` pin per §4 refusal, plus pass cases. These cover 201 with a body,
  202 with `ctx`, `Conflict` with headers and `RawBody` (F2), `Conflict<String>`, and
  `Conflict` with `cap` on a `cross_tenant` route. Unit tests in `route.rs` cover the `status`
  parse.
- **Kernel** (`crates/charpente/tests/http.rs` or `intents.rs`):
  - a 201 route answers 201 with its value;
  - a refusal's body is exactly `{"conflict": …}`;
  - a handler that puts a row and then refuses leaves no row and no intent record;
  - a refused copy re-sent under the same key runs the handler again;
  - a 201 answered from its record keeps 201 and carries `Idempotent-Replayed`;
  - `Conflict::Api(e)` answers `e`'s own status and text, and `?` on an IO error answers 500;
  - a hand-built glue that puts a row and answers `Ok` with a status other than its declared
    one (a 201 against 200, and a 409) gets the named 500, and its row is absent; so does one
    that returns a conflict while declaring none;
  - a 201 recorded before a route's declared status changed is replayed as 201, with no
    refusal.
- **Group commit** (`tests/group_commit.rs`): a refusal staged in a group beside two writes
  leaves both writes committed and its own write absent.
- **Sim:** one seeded `Drive` run, with faults, over a create route that declares 201 and a
  route that stages a write and then refuses when the state forbids it. It checks that every
  create answered 201 took effect once, and that every 409 left nothing behind. Absences are
  excused through `Losses` as plan 2 made them. It lives where it moves no recorded batch (a
  test in `charpente` or `charpente-sim`, or a new `examples/` sim example; the builder
  picks). Its seed is pinned with its reason asserted, and its batch is run over fresh seeds
  before the commit.
- **Wire:** `serve`'s in-file tests already drive real HTTP (the divergence 409). One more
  checks that a 201 status line and a typed 409 body cross unchanged.
- **describe and TS:** §7's goldens, `check-client` against the committed client,
  `ts-fixture-app`'s `samples`, and §8's fetch-stub test.
- **Docs:** `guide-examples` compiles every new block. `doc_truth` holds every new pinned text,
  and the pinned count rises by the number added. The API page (`crates/charpente/examples/api.rs`)
  uses `Conflict` in one route and `status` on another, so the page compiles both. `api_census`
  holds only public functions and cannot see an enum's variants, so `Conflict` joins its list
  of data whose surface is variants, beside `TxError`. `Phase::succeeded` is a public function,
  and the census holds it.
- **Mutation:** a scoped `scripts/mutants.sh` run over each changed source file (`route.rs`,
  the `http` module's `Conflict` and glue mapping, `describe.rs`, `charpente-tsgen`'s
  `routes.rs` and `revive.rs`, `drive.rs`'s `succeeded`). Each run names, with
  `--test-package`, the file's crate and every crate whose tests run the code it emits.
  `route.rs` needs both `charpente-macros` and `charpente`, as F2's run did, because
  `charpente-macros`' trybuild suite compiles the emitted glue and never runs it, so a glue
  mutant judged by it alone reads MISSED having measured nothing. Each run's `--re` is checked
  against `cargo mutants --list` first, and its "Found N" is compared with that count. No MISSED mutant is left unexplained, and `.cargo/mutants.toml`
  gains no entry without its rationale.

## 10. Docs (hard rule 6, and stage 2's anti-goals)

**What changes:**

- **GUIDE §5, the argument convention:** the return rule in §4.
- **GUIDE §5, a new subsection** ("Answering 201 or 202, and refusing with a typed conflict"):
  the flag, `Conflict<C>`, the wire body, that a refusal commits nothing and records nothing,
  and how a client tells the app's 409 from the platform's. One worked example in GUIDE's
  own generic domain, for instance a note that a locked note refuses to edit, with the lock's
  holder in the conflict.
- **GUIDE §5, "`ApiError` and status mapping":** "every response body is a JSON envelope …
  except a 200" becomes "except a success (200, 201 or 202) and a typed conflict". 409 joins
  the list with a pointer to the new subsection. "There is no 403" stays.
- **GUIDE §5, "What `#[route]` rejects", and §9's error index:** the §4 refusals.
- **GUIDE §8:** `succeeded(i)`, and the paragraph that teaches the acked filter.
- **GUIDE §13:** the two fields, and the JSON block regenerated.
- **GUIDE §14:** `status` on the failure arm, the conflict union, and how to narrow it.
- **DESIGN:** the route convention line ("returns `Result<T: Serialize, ApiError>` … 200 is
  emitted only after the commit is durable") names `Conflict<C>` and the declared status. The
  `describe` route fields and the TS client line follow.
- **CHANGELOG:** an Unreleased entry.
- **PLAN.md:** the F1 row in stage 1 is marked built with its commits, and the after-launch row
  "A `#[route]` that answers a status other than 200" is closed.
- **`crates/ts-fixture-app`:** `LimitExceeded`'s doc comment (§7).

**Who writes the docs and how they are checked (stage 2 §3).** This is the same procedure F2's
spec §10 set:
- The agents that wrote stage 2's briefs and checks write none of F1's docs.
- The doc-writing agent works in a worktree with the stage 2 spec, its plan and the gitignored
  stage 2 working files removed. Its brief is text extracted from this spec's §4–§10, not this
  file, and it is told not to read git history.
- Its examples use their own generic domain. The controller greps F1's whole doc diff for the
  names stage 2 §5 lists, and they must be absent.
- This spec and F1's plan do not copy those names.

## 11. Constraints

- Hard rules 1 through 6 apply. Nothing here touches `charpente-core`. The fence is unchanged.
- Apps depend on `charpente` alone, so every macro path stays `::charpente::`, and `sim-fixture`
  pins that.
- The recorded batches of `sim-fixture` and `invoicing` must not move. Neither fixture gains a
  201 route or a conflict. Their `describe` goldens move only by §7's two fields.
- F2 and plan 2 (the commit-keyed corruption excuse) have landed. F1 branches from main at
  `e30bfc97` or later, in its own worktree, and builds on both: headers, `RawBody` and the
  `&Request` glue from F2, and `Losses` from plan 2 for §9's sim proof.
- The commits name no person and no private project.

## 12. Left to the builder

- The abort mechanism for a conflict (§5), within its two constraints.
- How the macro detects `Conflict<C>` and `ApiError` and pins them to the platform's types
  (§4), within the rule that an alias or a look-alike fails to compile, never silently.
- The exact refusal texts, within §4: each names the contract, the site and the fix.
- Where the TS `Conflict` interface is emitted, and how the revival is applied (§8).
- Where the sim proof lives (§9), within "moves no recorded batch".
- Task order and splitting.

## 13. Calls I made, for the maintainer to check

1. The success status is a flag written as a number, `status = 200 | 201 | 202`, 200 being the
   default. 204 is refused, and so are 201 and 202 on a GET or SSE route (§4).
2. The type is `Conflict<C>`, with the variants `Refused(C)` and `Api(ApiError)`, and `From`
   impls so `?` works unchanged (§4).
3. Only 409 gets a typed body (§2).
4. The typed body is wrapped, `{"conflict": …}`, so it cannot be confused with the platform's own
   409s (§6).
5. `Conflict<C>` is refused on SSE routes only (§4).
6. A refused request records nothing for idempotency, and a re-send decides again (§5). This
   follows the retry-safe-writes spec rather than adding a rule.
7. `describe` lists `status` and `conflict` on every route and keeps `error` (§7).
8. Any error type other than `ApiError` or `Conflict<C>` is refused, which closes the gap
   `ts-fixture-app` records, and that fixture's custom-error route moves to `Conflict` (§4, §7).
9. Every TS failure carries `status`, and a conflict is told apart by its `conflict` key (§8).
10. `succeeded(i)` replaces the `== Some(200)` filters in GUIDE and the scaffold (§9). Of these,
    this is the one that adds API F1 was not asked for. It is here because F1 would otherwise
    make GUIDE's own lesson produce vacuous checks.
11. The kernel holds every glue's fresh answer to its route's `status` and `conflict`, so a
    hand-built `Route` cannot make `describe` lie or commit a refused request (§5).
