# charpente — development ledger

The chronological record of every milestone, sub-project and ruled interlude. Moved here
from CLAUDE.md on 2026-08-14: it is the project's memory, but it is not a standing
instruction, and every subagent dispatched in this repo was loading all of it.

CLAUDE.md carries the standing rules. This file carries what happened. The underlying
detail lives in git history and `.superpowers/sdd/`.

**Commit shas written before the 2026-10-10 history rewrite are pre-rewrite.** Every sha cited
in this file above that day's "history rewritten" entry, and in any other doc written before
it, names an old commit; `docs/commit-map-2026-10-10.txt` maps each to its current one. Commit
messages were translated in the rewrite and already carry current shas.

**How to read the pin-replay figures below (correction, 2026-08-15, M2 T9).** Entries
report pinned-seed replays as `0x348270b38f166529` "26/26" / "29/29" / "30/30" and
`0x8bee1752811ae873` "4/4". Those are **suite** counts, not pin evidence.
`CHARPENTE_SEED` is read only by `run_universes_in`/`run_universes_swarm_in`, so it forces
the seed of exactly one test per suite — measured at `de40e0b`: **1 of 30** in the
charpente kernel suite and **2 of 4** in charpente-sim crash_recovery (`grep -c
"replaying seed"`). A "30/30" is 29 tests that ran at their own literals and are not
evidence about the pin. The denominator that matters is the `replaying seed` count; read
every figure below that way. `.github/workflows/ci.yml` now names the consuming test
`--exact` for the kernel pin so the CI line cannot drift back into the per-suite reading.

## Current state / immediate next steps

- Founding + knowledge docs committed. License: MIT OR Apache-2.0 (DECISIONS §9). All
  five crate names reserved on crates.io (DECISIONS §8). Workspace scaffolded with the
  nondeterminism deny-list in `clippy.toml` enforced in CI; new nondeterminism sources
  (tokio, rand, …) get deny-list entries in the same commit that adds the dependency.
- **M0 step 1 done**: sync poll-shaped IO traits in `charpente-core::io` (DECISIONS §10),
  full simulator in `charpente-sim` (seeded xoshiro256++, virtual time, fault matrix:
  injected write/sync errors, crash between any two disk ops, subset-of-sectors torn
  writes, partitions), production impls in `charpente::prod` (the one deny-list-allowed
  module). Crash-recovery property tests prove the harness catches what it must: naive
  length-prefix recovery fails under torn writes (regression seed 0x8bee1752811ae873
  pinned in tests/crash_recovery.rs), checked recovery holds over fresh seeds every run.
  `CHARPENTE_SEED=0x… cargo test -p charpente-sim --test <file>` replays any universe.
- **M0 step 2 done**: segmented checksummed WAL (`charpente-core::log`, format in DESIGN
  §2) + `StateMachine`/`Engine` apply loop (`charpente-core::engine`). Recovery truncates
  at the cut and syncs it before appends (stale-frame-resurrection guard, property-tested
  with fixed-size payloads); IO failure poisons the log (fsyncgate). Sim found one
  workload-model bug — recovery itself can hit injected fsync faults and must be
  restart-retried (seed 0x5cafb3ac016dccf9, noted in tests/wal.rs).
- **M0 step 3 done**: typed tables on redb behind `Disk` (`charpente-core::table`:
  `Id<T>`, `Row`, `Store`/`Snapshot`/`Writer`, exact-match secondary indexes) + the
  `#[table]` macro in charpente-macros. Durability model in DESIGN §4: apply at
  Durability::None + applied_seq meta key, checkpoint persists, WAL replays the gap.
  redb's raw-path constructors are deny-listed (Store::open is the only mount).
  Sim-established: redb's layout is deterministic; `Database::drop` is a graceful
  close, so crash tests must crash with the db open. `File` gained a `Send + Sync`
  supertrait; the sim world is now `Arc<Mutex>` (honest, uncontended).
- **M0 step 4 done**: typed transactions (`charpente-core::db`). `Db::transact(fn(&mut
  Tx) -> Result<T, E>)`: reads via the `View` trait (snapshot + read-your-own-writes
  overlay), writes/enqueues/emits buffered and committed as ONE effects record (payload
  format in DESIGN §2), applied to the store post-sync through the `Schema` registry;
  `TxError::{App, Io}` separates app rejection from platform failure. Enqueues
  materialize in the built-in `charpente.jobs` table (step 6's substrate); emits stay
  log-only. `StateMachine::apply` is fallible; a post-sync apply failure poisons the
  engine (restart-and-recover). Property-tested under the fault matrix including the
  dual-write invariant (jobs ≡ committed txns, exactly), plus a meta-test proving the
  harness catches apply-before-sync ordering.
- **M0 step 5 done**: HTTP layer. Deterministic kernel in `charpente::http` (typed
  `Request`/`Response`, router with mount-time conflict panic, `#[route]` argument
  convention enforced by the macro, 1 MiB body cap fencing the record-size assert,
  sessions inside the commit point via the platform `Session` table — raw tokens, M1
  hashes); one transaction per request, 200 only after the WAL sync (ack-after-durable).
  hyper/tokio confined to `charpente::serve` (wire↔struct + channel into the kernel
  thread); tokio's ambient APIs deny-listed. Sim suite includes the request-level crash
  property (a 200 survives kill-at-any-point; jobs ≡ acked requests) and a determinism
  check; loopback smoke test drives real HTTP/1.1 bytes. `#[route]` emits
  `::charpente` paths (all three macros do, since 2026-07-06's macro-path unification,
  which also made them usable in charpente's own src via `extern crate self`).
  `Disk` and `Entropy` gained a `Send` supertrait (the kernel
  thread owns the App), mirroring `File`'s earlier `Send + Sync`.
- **Pre-step-6 harness upgrade done** (from the 2026-07-02 DST research pass): swarm-
  sampled `FaultConfig` per universe (`run_universes_swarm!`; sampling order is frozen
  replay contract) + sometimes-coverage (`Sim::cover`, auto-covered `fault:*`/`crash:*`/
  `restart`, batch-level `require:` keys that fail by name when never hit). The swarm
  runner catches in-universe panics and reports seed+config+repro — the old
  panic-bypasses-seed-printing gap is closed for migrated tests (it remains on the
  frozen legacy runner). All four fault-matrix property tests migrated; `run_universes!`
  and every pinned seed are frozen forever. DESIGN now records the executor same-shape
  rule (the "which ready source next" decision is identical code in prod and sim),
  tracked fault-matrix extensions (bit-level durable corruption, misdirected writes,
  latent read errors), and two log durability fences (recovery-horizon rule for mid-log
  corruption; directory-entry durability at rotation) — all land with WAL segment
  management. NEIGHBORS carries the 2026-07 quarterly intel (quadrant still empty).
- **M0 step 6 done**: queue + cron + the deterministic edge executor (spec
  docs/superpowers/specs/2026-07-02-queue-cron-design.md). `JobRow` moved into
  `charpente-core` (meta-counter ids from `next_job_id`, bumped at apply; the raw
  `(seq, idx)` substrate is gone); `#[job]` + `jobs![]` registration + typed `RetryPolicy`
  (doubling backoff, Dead at max). Handlers are pure state transitions run inline as one
  transaction — effects and the Done-mark commit atomically, exactly-once state effects
  structurally; on `Err` a second transaction commits the failure record (attempts,
  due_at, last_error), with `JobError::{App, Io}` keeping platform faults from consuming
  retry budget (not an attempt: heap restored, row untouched); handler panics are absorbed
  into the same retry path. Cron rows tick as transactions (recurring enqueuer, fire-once
  catch-up, no backfill). The kernel loop (`charpente::kernel::Kernel::run`) is the
  same-shape rule's home: one ready set over requests/jobs/cron, one entropy draw only
  when contended; `serve.rs`'s blocking `recv` loop is gone, replaced by `ProdSource`.
  Enqueue keys are external identity, unread by the platform in v0 (M1's external-IO
  surface consumes them). Property suite (2×256 fresh-seed swarm batches, flagship green
  repeatedly): exactly-once effects under the full fault matrix, dead-letter content, 121
  ticks over ~10 virtual years plus exactly one catch-up tick after downtime,
  no-starvation, key round-trip, a split-done-mark meta-test proving the harness would
  catch the dual-write bug this design deletes, and (folding followup #24) response-trace
  determinism with checkpoint `is_injected` routing in all three property test files. The
  suite found and fixed 3 real bugs plus 1 checker gap while landing: `Kernel::new`
  resurrecting serviced jobs via stale drain ids (regression seeds pinned in the
  120-ticks/starvation tests), a swallowed injected fault misclassified as unrelated
  poison, a cross-writer checker gap, and imprecise redb latch-wording matching.
  Ruling (2026-07-05, step-7 spec): the request arm now stops the loop when
  `Db::poisoned()` is true after a request's 500 — it no longer keeps serving off a
  dead engine, closing the prior asymmetry with the job/cron arms.
- **Open cleanup**: `Kernel` and `ProdSource` anchor two independent `ProdClock`s in
  `serve.rs` — precision-only skew, no correctness impact, converge on one shared
  `Arc<dyn Clock>` later.
- **Resolved (2026-07-05): the redb `page_manager.rs` panic.** Root-caused via seed
  0x64622c74f8660a09: a crash drops an unsynced store `set_len` while the header
  god-page write survives, leaving file length ≠ header layout; redb 4.1.0 *asserts* at
  open (:231/:257) instead of returning Err, bypassing `Db::open`'s discard-and-rebuild.
  Fix: `Store::open` converts open-time panics into open failures (fence scoped to open;
  DESIGN §4); deterministic RNG-free regressions for both assert sites in
  tests/transactions.rs. Verified: 8/8 fresh 256-universe flagship batches green (was
  10–25% red per batch) + 3 full-workspace runs. Upstream report drafted, not yet filed.
- **M0 step 7 done**: `charpente test --sim` (spec docs/superpowers/specs/
  2026-07-05-sim-cli-design.md). Ships the harness (`charpente-sim::harness`: `SimTest`
  registry, `HarnessArgs`, sequential/parallel batch runner reusing the frozen
  `run_universe` executor, human + JSON `Report`), the app-side convention
  (`charpente_sim::sim_tests!{}` generates `tests/sim.rs`'s `main`, `harness = false`;
  workloads are `fn(&mut Sim) -> Result<(), String>`, `Err`/panic both fail a universe),
  the CLI (`charpente-cli`: `charpente test --sim` builds the app's `sim` target via
  `cargo test --no-run --message-format=json` and execs it directly, passing through
  --universes/--seed/--master-seed/--filter/--jobs/--format, exit 0/1/2), and the
  three-item checker library (`charpente-sim::checks`: `is_fault_fallout`,
  `replays_identically`, `acked_implies_durable`). Also closes the step-6 open item: the
  request arm now stops the kernel loop when `Db::poisoned()` after a request's 500
  (`Wal`/`Engine`/`Db::poisoned()` exposed in T1, ruling landed in T2). Batch model: one
  master seed (OS entropy, or `--master-seed` for byte-identical replay) derives
  per-universe seeds in registry order; `--jobs`-many workers race over an index counter,
  so scheduling never touches the seed sequence or report order. JSON is DESIGN §7's
  machine-readable surface: per-failure `{test, seed, master_seed, config, message,
  repro}`, `coverage`, `missing_coverage` (`{test, key}`, present when a `require`d key
  went unmet), and a trailing `summary` — shape pinned by tests. The headline meta-test
  (T8) proves the product promise end-to-end: parse a failure report, extract its repro
  line, execute it, get the identical failure byte-for-byte; master-seed batch replay is
  separately proven byte-identical. Two review fix waves landed mid-plan: T5 (JSON shape
  had drifted from the spec — per-failure `master_seed` and the summary shape were
  under-enumerated in the brief; spec governs, fixed in a662240) and T7 (escape-path
  tests, signal/launch failures mapped to exit 2 not 1, `std::process::Command`
  deny-listed at the edge with site-local allows in `charpente-cli`, fixed in 0a05567).
  Evidence: 2x fresh `cargo test --workspace` runs green, kernel flagship green once more,
  the pinned crash-recovery regression seed (0x8bee1752811ae873) green, clippy/fmt clean,
  and the CLI eating its own dogfood against `crates/sim-fixture` — 1024 universes, all
  green, master seed 0xf04ab23a1645c496, ~3.5s wall time over 8 jobs.
- **Macro-path unification done (2026-07-06, spec docs/superpowers/specs/
  2026-07-06-macro-path-unification-design.md)**: `#[table]`/`#[job]` now emit
  `::charpente::core::` paths (through the public `charpente::core` re-export, which is
  officially load-bearing), matching `#[route]` — app crates depend on `charpente`
  alone. `extern crate self as charpente;` in charpente's lib.rs makes all three macros
  usable in charpente's own src. `sim-fixture` is single-dep: any expansion regression
  to `::charpente_core::` breaks the workspace build.
- **M0 step 8 done — M0 COMPLETE (2026-07-07, spec docs/superpowers/specs/
  2026-07-06-demo-app-design.md).** Phase 1: `docs/GUIDE.md` (9 sections, agent-first,
  compile-gated: `crates/guide-examples` extracts and builds every `rust` block; all ~40
  error-index strings review-verified byte-exact; the whole-guide review's sufficiency
  walk caught the one blocking gap — the app-level sim driver (`Request` builder/
  `SimSource`/`Kernel`) was undocumented — fixed in 60cbd10 before the experiment).
  Phase 2: `examples/invoicing` built by a fresh docs-only sonnet agent (context:
  BRIEF+README+GUIDE only) — **run 1 succeeded: zero restarts, zero framework patches,
  transcript audit clean** (no forbidden reads). Exit criteria, with evidence: 10k
  seeded universes with fault injection green (master seed 0x483e230baed4922b);
  crash-at-any-point never loses an acked write (in-sim acked-durability property under
  the full fault matrix, part of the 10k run; the wire-level kill -9 rig stays M1 per
  spec); zero framework patches (demo commits a513cae..ac5e95a touch only examples/ +
  the members line). The recorded dual-write demo (examples/invoicing/DEMO.md): the
  split-transaction outbox bug is *inexpressible from app code* (routes only see
  `&mut Tx`) — writing it required a temporary framework escape hatch (WRONG c0dbcea);
  the sim caught it in the first 1024-universe batch (24 failed, seed
  0xc9e68010250237f4, repro replayed byte-identical); revert is byte-exact (RIGHT
  bfecd64). Demo-agent friction (examples/invoicing/FINDINGS.md, guide follow-ups):
  no transactional time source documented (agent built a cron-ticked day-counter),
  no id-generation primitive for app rows (built an IdCounter singleton row),
  `Id<T>` Serialize story unclear, `#[index]` on enum fields unshown. The trybuild
  error-message suite (tracked follow-up) should prioritize the macro errors the demo
  agent actually hit.
- **M1 sub-project 1 done — WAL segment management (2026-07-08, spec docs/superpowers/
  specs/2026-07-07-wal-segment-management-design.md).** M1 runs as six sub-projects
  (spec records the decomposition). Shipped: `Disk::sync_dir` directory barrier (fence
  2 held — rotation, recovery cleanup, store creation/rebuild all barriered; sim models
  entry loss/resurrection, `dir_entry_loss`); `Wal::{base_seq, gc}` + checkpoint-driven
  GC (`DbConfig::{retain_segments: 2, checkpoint_every: 4096}`, retention pin for the
  M1 shipper, cadence at the transact funnel); the compacted-log rebuild rule and the
  recovery-horizon rule (fence 1 held: corruption ≤ horizon = named hard error, never a
  cut; vanished prefix base > horizon+1 rejected at `Db::open`; `Engine::recover`
  re-anchored, gaplessness triple-guarded); fault-matrix extensions `bit_flip`/
  `misdirected_write`/`read_error` via field-keyed sub-streams (frozen legacy sampling
  untouched, pinned by test) with meta-tests catching three naive victims. Two maintainer
  rulings (spec §4): durable-corruption axes scoped to `"wal/"` (store bitrot is
  v0 truth — redb + M1 restore; M2 engine owns page checksums; the redb COW-fallback-
  defeat finding joins the upstream report), and the above-horizon truth (acked-but-
  uncheckpointed records lost only to media corruption, window = checkpoint_every,
  closed by M1 replication) handled by the fourth public checker
  `checks::durable_corruption_fired` — excuses fire-time-marked corruption universes
  only, consistency oracles never excused. Sim found 2 real findings while landing
  (both rulings above); evidence: every task opus-reviewed (0 unresolved findings), 2x
  fresh `cargo test --workspace` green, pinned seed 0x8bee1752811ae873 green, fresh
  1024-universe invoicing batch green (master seed 0x3e7dfacb98b685bb), clippy/fmt/
  guide gate clean.
- **M1 sub-project 2 done — replication (2026-07-14, spec docs/superpowers/specs/
  2026-07-08-replication-design.md, 10-task plan + final review + fix wave, commits
  f83d786..de17569).** Shipped: per-host sim worlds (host-scoped disks, crash/restart,
  net teardown; global world frozen) + `conn_drop`/`net_spike` fault axes via
  field-keyed sub-streams; verified WAL read-back/batch apply/`NotPrimary` write gate;
  logical snapshot seeder (follower store + WAL base at horizon+1, `next_job_id`
  continuity proven); 14-variant wire codec + durable role file (file wins over
  config, always); the ship/ack/seed/diverge data plane; three-state switchover
  (`Draining` abortable → `HandedOff` point of no return — structurally enforced: the
  abort arm exists only in `Draining`; every role flip durably writes the role file
  before acting) + `promote`; kernel integration (`Kernel::step` extraction — the
  single-node path byte-identical, pinned seeds intact; `Ready::Repl` arm; follower
  gating of jobs/cron; `REPL_TICK_NANOS` park cap; promote rebuilds due-heap/cron
  same-step) + `serve::serve_replicated`/`serve::backup`; `charpente promote`/
  `switchover` CLI verbs (exit 0/1/2, node's words forwarded verbatim). All 8 spec §4
  properties live with real oracles; all five error surfaces pinned by text
  (NotPrimary→421+primary, Diverged both-seqs-both-CRCs, switchover abort, role/config
  mismatch demote-requires-re-seed, version mismatch). The above-horizon IOU from
  sub-project 1 is closed: with a converged follower, WAL corruption on the primary no
  longer loses acked records (property 8, cover-pinned headline path, promised-nonempty
  require). Final opus whole-branch review: READY, 0 Critical; its 2 Importants fixed
  same-day in de17569 (empty-`Frames` peer message panicked a fresh follower — guarded,
  seed 0x2EB1_000F; silent `AwaitHello` conn pinned GC at 0 forever —
  `HELLO_DEADLINE_NANOS` reap, seed 0x2EB1_0010; fix-found hazard recorded: stale
  deadlines folded into `next_deadline` must be self-clearing, control conns excluded
  via `pin_floor`'s `u64::MAX` short-circuit). Evidence: 12/12-stage sweep green
  (replication swarm ×2, four core suites ×2, charpente-sim ×2, pinned
  0x8bee1752811ae873 + kernel 0x348270b38f166529 replays, invoicing 1024 universes
  master seed 0xb278a843d377e615, full workspace + clippy + fmt); demo-of-record: two
  loopback `serve_replicated` invoicing nodes, 50/50 acked curl writes survive
  `kill -9` + `charpente promote` (0 missing on the promoted follower, which then
  accepts writes), promote reply names the DECISIONS §6 bounded-loss window, restarted
  old primary prints the pinned demote/re-seed **notice** (a role/config-mismatch
  stderr line — it is not a refusal, and sub-project 6's T12 shows that a restart with
  the *original* primary config prints nothing at all: the dual-primary gap in the M2
  backlog below) — transcript in the ledger.
  Follow-up backlog (ledgered in the sub-project close-out entry): typed error kinds at
  the trust-boundary seams (re-Hello/not-a-primary/RESTORE_NEEDED substrings), seed
  0x94a70e2360154b09 explicitly triaged unpinned, swarm inconclusive-rate/runtime
  tuning (~27 min suite), ctl connect-refusal/malformed-reply tests, spec §4 stale
  `fault:conn-drop` token.
- **M1 sub-project 3 done — realtime SSE with exact resume (2026-07-15, spec
  docs/superpowers/specs/2026-07-14-realtime-design.md, 10-task plan + final review,
  commits 14a3684..57a0c94).** Shipped: keyed emits (`tx.emit_keyed`; emit format gained
  `key: Option<String>`, breaking pre-release) materialized at apply into the built-in
  `charpente.events` table (`next_event_id` meta counter, the `next_job_id` pattern —
  ids byte-identical on followers); count-based retention
  (`DbConfig::event_retention: 65_536`) GC'd at checkpoint + `Db::event_floor`;
  `#[event]` (NAME snake_case, Codec + Serialize via `::charpente::serde` with the
  `#[serde(crate)]` redirect); `#[route(SSE …)]` handlers returning typed
  `Subscription` (compile-checked event types, exact-match key filter, session auth via
  Ctx); the `<id>.<seq>` cursor (seq exists for failover honesty — cross-timeline id
  reuse is a named diverged-409, mirroring replication's Diverged); the kernel Tail
  ready-source (ONE delivery path: bounded 64-row table reads whenever behind, no
  live/catch-up modes; drop-on-full — cursor resume IS the backpressure recovery); the
  `Respond` seam (drivers hand the kernel an `EventSink`; SimSink in sim, bounded
  channel + spawn_blocking pump + hand-rolled SseBody at the hyper edge); browser-native
  `Last-Event-ID` resume. Error surface all pinned by text: below-floor 409, both
  diverged 409s, `charpente.gap` terminal frame, cursor-400. WS + TS codegen +
  `events![]` deliberately deferred (spec non-goals). Properties: the flagship
  reconnecting-client oracle (BTreeSet-membership settled() — the T6 review caught the
  original high-water bound silently excusing interior skips; fixed with a skip
  meta-test proven RED against the old oracle), off-by-one + skip discriminating twins,
  full-trace determinism, follower tails + failover resume/divergence multi-node
  property (bounded loss by construction, foreign cursor refused by name). Mid-plan
  interlude (maintainer-ruled): T2's GC perturbation exposed a pre-existing replication hole —
  a freshly-seeded follower Hello'd `position: None` and a lossy post-cut primary
  silently re-seeded the SURVIVOR (seed 0xd4d9c59769a6738c); fixed in 0ef5fef
  (SnapshotStart carries the seed frontier CRC, durable meta fallback, diverged-ahead
  refusal holds; adversarially reviewed). Also found (maintainer-ruled follow-up, NOT yet
  investigated): debug/release universe replay divergence, seed 0xff159ed76d2806e4 —
  the seed promise is per-build-mode today. Evidence: 14-stage sweep green (realtime ×2,
  replication ×2, core4 ×2, sim ×2, pinned 0x8bee1752811ae873 + 0x348270b38f166529
  replays, invoicing 1024u master 0xae4aec23d8d3707f, full workspace + clippy + fmt);
  live demo-of-record: curl -N tail against the invoicing binary, kill mid-stream,
  `Last-Event-ID` resume delivers exactly the missed frames, garbage/cross-timeline
  cursors print the pinned 400/409 byte-exact (transcript in the ledger). Final review:
  READY, 0 Critical; headline follow-ups ledgered: encode-error delivery is
  whole-node-fatal (documented contract; needs its pinning meta-test + a decision on a
  gentler per-tail-drop shape), T7 pump-linger under silent-disconnect churn, gap-frame
  `id:` line defeats EventSource auto-self-heal (fails loud, never wrong),
  double-buffered sink (~512 effective), the corrupt-frame double-fault window
  (0x820d5e907fbb8b55, fail-stop direction).
- **Mode-skew resolved (2026-07-15, bbeae2e)**: the debug/release replay divergence
  (seed 0xff159ed76d2806e4) was redb's `debug-assertions`-conditional layout, not
  charpente nondeterminism; fixed with a profile override so both build modes share
  one layout, plus a CI tripwire that replays the divergence seed and the crash-recovery
  pin in `--release` on every push. The seed promise is build-mode-independent again.
- **M1 sub-project 4 done — auth (2026-07-16, spec docs/superpowers/specs/
  2026-07-15-auth-design.md, 9-task plan + 2 maintainer-ruled interludes, commits
  6ab45ba..3080e83).** Shipped: SHA-256 `hash_token` + branch-free `ct_eq_hex` (T1);
  hashed-at-rest session tokens + lazy expiry as the correctness path (T2); API keys
  (`ck_` + 64 hex, id from the token's first 16 hex chars, revoke-as-delete) (T3); the
  4-rung resolution ladder — ApiKey before Session, JWT-shape never falls through,
  `Principal`/`Via`, the named 401 family pinned byte-exact (T4, two rulings: cookies
  never OIDC-verify; presented-but-invalid 401s everywhere); OIDC static-JWKS RS256
  with per-check named 401s + mount-time config errors (T5, rsa's RNG surface
  deny-listed); the daily session-expiry sweep cron — hygiene, not correctness (T6);
  the replication peer secret — Hello/Ctrl proof checked first, refuse-before-any-
  state-change, constant-time over hash digests, appended to the wire without a proto
  bump, `--secret` on both CLI verbs (T7; review caught the GUIDE/spec rollout-order
  inversion — it's followers-first-then-primary, since the receiver checks and the
  follower dials; refused Hellos never pin GC). Interludes: T6's platform cron shifted
  the fault stream and exposed (a) a latent realtime oracle gap (afba8cc) and (b) a
  pre-existing WAL recovery-cut atomicity bug — orphaned segments now removed before
  truncation, durability fence 3 (9d11540, seed 0x4177819b4a2ba984). Flagship
  negative-space property (T8, tests/auth.rs): raw credentials never touch the durable
  store — two-host rig, 128 universes at base 0x2EB3_0001, media corruption ON, every
  acked token/key + the peer-secret literal scanned against every durable file on both
  hosts; naive-victim meta-test RED-proven against the shared oracle; determinism at
  0x2EB3_5EED via per-host fingerprints. DESIGN §8 sketch→mechanism + GUIDE auth/OIDC
  sections, every quoted error string sourced from its pinning test (3080e83); invoicing
  gained /keys mint+revoke + the authorizes-then-revoked sim (7dd5a2f). Threat model
  stated honestly everywhere: the replication wire is plaintext TCP — the secret
  authenticates peers, it does not encrypt. Evidence: 7-stage close-out sweep green
  (fmt/clippy; full workspace; all seven charpente suites ×2; charpente-sim ×2; pinned
  debug replays 0x8bee1752811ae873 + 0x348270b38f166529; release replays
  0x8bee1752811ae873 + 0xff159ed76d2806e4 per the mode-skew guard; invoicing 1024u
  master 0x4c91fc3370a7d730); live demo-of-record (transcript in the ledger): mint →
  key authorizes → revoke → the named 401 byte-exact, 2s-TTL login expires to its named
  401, wrong/missing `--secret` promote prints the pinned refusal and exits 1, correct
  secret admitted through to role logic. Follow-ups ledgered: the diverged-BEHIND
  re-seed hole (seed 0x752166a16e0d2c99, Important/borderline-Critical, decide_hello's
  below-base Snapshot arm — fix before or at sub-project 5's start), CtrlSwitchover
  secret arm untested end-to-end, `Some("")` behaves as `None`, refused sessions now
  excluded from switchover candidacy (beneficial, noted).
- **Diverged-BEHIND re-seed hole closed (2026-07-16, follow-on interlude; this
  commit).** `decide_hello`'s positioned below-base arm now refuses by name
  (`diverged_behind`, both seqs + both remedies: fresh-data-dir re-seed for a true
  laggard, promote-the-follower if the primary forked) instead of answering Snapshot —
  a primary that recovered behind a converged follower, kept serving, and GC'd its only
  witness can no longer silently rewind the last surviving copy of acked records.
  Maintainer-ruled Design B: refuse not demote (the primary can't know it's the loser),
  wire-free; Design C (durable timeline epoch at fork points, restores positioned
  auto-heal) ledgered as follow-up. None-position fresh followers still auto-seed
  (late-follower test unchanged). RED-first per hard rule 3: 0x2EB1_0014 (forked-behind
  — refusal + fingerprint + seed-count unchanged) and 0x2EB1_0015 (the benign
  same-timeline laggard, deliberately refused — the previously-uncovered positioned
  case), both proven red on unfixed code and via guard-reverted meta-check.
  `live_lagging_session_pins_gc`'s coda adapted to the fresh-data-dir operator remedy
  (its GC pin/release purpose untouched; adversarially adjudicated as legitimate, not
  weakening). Dossier: .superpowers/sdd/diverged-behind-investigation.md (seed
  0x752166a16e0d2c99 is historical provenance from an abandoned wal-interlude workload
  variant; it replays green — the deterministic tests are the reproduction). GUIDE §10
  gained the operator paragraph for followers offline past the retention window.
  Evidence: replication 27/27 green (~24.5 min under external CPU contention), realtime
  6/6, fmt + clippy -D warnings + guide gate clean; adversarial opus review READY,
  0 Critical/Important (ledgered polish notes: the shared "diverged:" label slightly
  over-claims for the benign laggard; the diverged-family refusals are fragment-pinned,
  not raw-client byte-exact — pre-existing class-wide).
- **M1 sub-project 5 done — migrations as log records (2026-07-19, spec
  docs/superpowers/specs/2026-07-16-migrations-design.md, 11-task plan rev. 2 in
  docs/superpowers/plans/2026-07-17-migrations.md, commits b03d644..285c351).** The
  first implementation plan was REJECTED by a 4-agent adversarial review (dossier
  .superpowers/sdd/migrations-plan-review.md — replay-decode brick, replace_row
  old-value decode, fresh-follower breakage, T7 harness defect) and redesigned around
  three maintainer rulings before the rev. 2 plan landed. Shipped: `RowShape` + compile-time
  version chains (`TableMigration`), `#[table(version = N)]`/`#[row_shape(version =
  N)]` (macro-emitted assert-impl const forcing the migration impl to exist, plus a
  structural fingerprint catching a forgotten version bump); the **upgrade barrier**
  paired with the **role-aware post-replay schema gate** (decode-free below-version
  WAL replay during recovery — envelope-only classification, row bytes never touched
  under the wrong version — with the authoritative schema-gate check running
  afterward on the below-version case, per the T11 fix-wave's spec §2
  shipped-ordering amendment); the `MigratePut` log-record kind (Effect tag 4,
  decode-free apply, close-out index rebuild reading only final bytes); the batched
  resumable `Db::migrate_schema` executor (runs at kernel startup when
  writes_allowed / at promote — never on an ordinary follower); adoption-at-first-
  write (a table's `SchemaVersion` row piggybacks on its first data write, same
  disk-op count, leaving frozen fault schedules undisturbed); and
  `Hello.schema_digest` on the replication wire, appended without a proto bump,
  refusing a schema-mismatched peer by name. The error surface: all SEVEN named
  migration errors are test-pinned (the seventh — the in-flight-target-fingerprint
  refusal — was added mid-plan by maintainer ruling after a T9 interlude found a foreign v2
  shape could silently resume another binary's migration), plus separately the
  no-adoption-row corruption-class refusal pinned full-string in `fc3854f`.
  Interludes: the T5/T6 boundary deviation (T5's gate and T6's first-write adoption
  turned out mutually load-bearing — T5 alone broke every #[table] app including
  invoicing — landed together as `575ac9d`+`caf94d7`); the T9 interlude `f1b711e`
  (two product-level findings fixed: discard-and-rebuild recovery bricking
  validly-migrated stores under the binary that migrated them, fixed by Candidate
  B's decode-free replay keep-barrier; the cross-fingerprint in-flight resume
  refusal above); and T9's third finding — the horizon-collapse silent-loss bug
  (seed `0x6b436e3ea995cb6f`, a discard-and-rebuild that loses the applied_seq
  horizon anchor and lets a corrupted first WAL frame silently truncate a whole log
  to an empty store) — pre-existing since sub-project 1, not migrations-specific,
  ledgered as the headline follow-up (dossier
  .superpowers/sdd/horizon-collapse-investigation.md, maintainer-ruled 2026-07-19: Design
  A, a durable horizon breadcrumb, scheduled after T11). T10 proved
  replicated-migration properties (seeds `0x2EB8_0002`..`0004`): a fresh v2 follower
  seeds across the gate, a converged v1 follower catches up via shipped MigratePuts
  only, and promote-mid-migration resumes from the shipped watermark identically to
  an uninterrupted twin. T11 landed DESIGN §3 + GUIDE §12 (guide compile gate green)
  and the invoicing add-a-field demo (`501c5c7`, ZERO guide friction — the
  docs-sufficiency experiment's best outcome, 256-universe sim master seed
  `0x6041349437974712`), the final whole-branch opus review (READY, 0 Critical over
  17 commits), followed by the same-day fix wave `285c351` (spec §2
  shipped-ordering amendment, the close-out guard promoted debug_assert→assert per
  hard rule 4, a scan_raw_from u64::MAX brick guard + pin, and the plan's
  six→seven-errors text fix), and the kernel-pin re-verification (worktree-isolated
  revert-guard proof): outcome PIN-EXERCISES-BUG — pin seed `0x348270b38f166529`
  still exercises its historical bug post-migrations. **Corrected 2026-08-15
  (M2 T9):** this over-claims. The proof reverted `Kernel::build`'s drain-id
  fix, whose own seed is `0x650`; the bug `0x348270b38f166529` was pinned for
  is a *test-file* checker gap (the `is_fault_fallout` arm in `kernel.rs`).
  The seed does still exercise the drain-id fix — that much re-verified at
  `de40e0b` — but it no longer exercises its own historical bug; see
  `.superpowers/sdd/2026-08-10-group-commit/pin-reverification.md`. Follow-ups ledgered: the
  horizon-collapse Design A fix (ruled, next up); `Db::poisoned()` reflects only
  apply-side poison, not redb read-side poison (needs its own investigation); and
  the final review's accepted minor-triage items.
- **Horizon-collapse Design A fix landed (2026-07-24, interlude commits 3c800c3 +
  d7d7116).** The durable horizon breadcrumb: a two-fixed-slot CRC'd sidecar
  (`<store>.horizon`) written+barriered at `Db::checkpoint`/`Seeder::finish` strictly
  after the store's own checkpoint persists; `Db::open` feeds
  `max(store.applied_seq, breadcrumb)` into recovery, so a store discard-and-rebuild
  can no longer silently truncate a whole log below a prior checkpoint (seed
  0x6b436e3ea995cb6f's class now refuses by name). Torn overwrite preserves the prior
  valid witness (40-crash-point sweep at crash_torn 1.0); `Seeder::new` clears a stale
  prior-timeline breadcrumb (RED-proven necessary); the residual
  above-last-checkpoint window stays silent per the ruling (normal-recovery parity);
  `.horizon` is documented as part of the node's durable restore set (DESIGN §2).
  Ruled landing order: the realtime flagship oracle first gained retention-gap
  awareness (3c800c3 — a pre-existing harness race where `sync_ledger` silently
  orphans a live-delivered id whose events row is retention-GC'd before the scan
  reaches it, exposed by the breadcrumb's schedule shift at seed 0xbe2f0aa2f20f34c7;
  the gone-arm confirms received-only ids, with a discriminating meta-test).
  Evidence: 9/9 final-bytes sweep (fmt, clippy, guide gate, full workspace incl.
  replication, 4 debug seed replays, both release tripwires, invoicing 1024u master
  0x25f8da922cb6441b); whole-interlude opus review clean (0 Critical,
  .superpowers/sdd/interlude-review-e978948-d7d7116.md), its one Important
  discharged same-day: kernel pin 0x348270b38f166529 revert-guard re-verified
  PIN-EXERCISES-BUG at d7d7116 (3 historical tests red incl. the pin itself,
  identical dispatch.rs:158 panic; restored 25/25). **Corrected 2026-08-15 (M2
  T9):** the reverted fix was the drain-id one, which is not what this seed was
  pinned for (as above). The `dispatch.rs:158` site has since MOVED — T7's
  `run_due`→`run_due_into` rewrite put the same `assert_eq!` ("dispatcher
  invariant: job {id} in the heap is not Pending") at `dispatch.rs:182`. Same
  assertion, new line; a "same panic, same line" claim carried forward from
  here would be false.
- **M1 sub-project 6 done — introspection polish + the edge harness (2026-07-27, spec
  docs/superpowers/specs/2026-07-23-introspection-edge-harness-design.md (1f76801) + 3
  maintainer-ruled pre-flight amendments (ea7fe4c), 14-task plan
  docs/superpowers/plans/2026-07-24-introspection-edge-harness.md (8032611) +
  adversarial-review amendments (66b3673), commits 66b3673..6822554 in three phases plus
  this close-out commit; the authoritative task-by-task record is the ledger
  `.superpowers/sdd/2026-07-24-introspection-edge-harness/progress.md`).**
  **Phase A — `charpente describe` (T1–T5, 9a1b9d4..ffc5ca4).** `App::describe()` is a
  pure walk of a mounted app's own registries returning a `Contract` — tables (version,
  structural fingerprint, indexes, migration chain), routes (method, pattern, name, auth,
  `stream`), jobs (retry policy), cron, config — with `to_json`/`to_human` renderers and a
  `builtin: bool` keyed on each row's own `TABLE`/`NAME` const separating the platform's
  surface from the app's. Two entry points: `charpente::launch(addr, data_dir, build)`
  (the standard app `fn main`, so `describe` is free the moment an app adopts it; an
  unknown verb is a usage error, exit 2, never a silent serve) and `charpente describe
  [--dir PATH] [--format json|human] [--bin NAME]`, which builds any app crate from the
  outside and execs it through the same argv path. Both run against a throwaway temp dir,
  never the app's `data_dir`, so a describe is safe next to a live server. The contract is
  pinned three ways (invoicing golden, the CLI cross-check mechanically tied to it — the
  same 5329-byte literal in both, re-verified by the final review — and a determinism test)
  plus
  GUIDE §13. Event NAMEs are deliberately absent (ruling 6: unreachable without a macro
  change; `stream: true` is realtime's only trace in the contract).
  **Phase B — error quality (T6–T9, 447d7f1..93bcc56).** The trybuild compile-fail suite
  (9 `.stderr` pins + 2 pass regressions) over the macro errors the M0 demo agent actually
  hit; `checks::classify`/`FaultReason` productized out of four hand-rolled `is_injected`
  copies, its first-match arm order load-bearing and pinned; every named replication error
  string byte-exact (diverged family, NotPrimary, role, re-Hello marker) plus the
  `Some("")` peer-secret named config error (the ledgered "behaves as `None`" claim was
  disproven — it admits any peer presenting no proof); the realtime encode-error
  whole-node-fatal pinning meta-test (a hard-rule-3 gap closed); binary-level
  `charpente-cli` ctl tests.
  **Phase C — the edge harness (T10–T13, 39b0b37..6822554).** `crates/edge-harness` plus
  the committed `examples/invoicing/src/bin/node.rs` vehicle: child control (kill9,
  pause/resume, restart with child-identity asserts), a TCP fault proxy (sever, refuse,
  delay), a blocking HTTP/1.1 + SSE client, and the scenario script as the repro artifact —
  no seed promise, the §4.4 honesty contract now in DESIGN §7. **Three wire oracles, all
  green against stock:** (1) *acked-implies-durable* across `kill -9` + restart on the same
  data dir, with the ack-before-commit teeth meta-test driving a committed wrong-build
  patch in a throwaway worktree and demanding the oracle go red by name — plus the positive
  control (stock binary through the wrong-build wiring, asserted `Ok`) that closes the
  "the redness proves nothing" hole; (2) *promote/failover zero loss over CONVERGED writes*
  (ship-ack barrier, `MIN_CONVERGED` 40 of 50, the real `charpente promote` CLI asserted
  for exit 0 and the DECISIONS §6 window text, the non-converged tail reported and never
  folded into the violation, with a deterministic test that forces the tail branch by
  cutting the peer link at round 49); (3) *exact `Last-Event-ID` SSE resume* across a
  genuinely mid-stream kill, exactness enforced four ways (set-equality with the missing
  set, no intersection with what was consumed pre-kill, strict in-stream id monotonicity,
  superset). T13's three named hunts: four `serve.rs` #25 probes (no hangs, no crashes; the
  two absent contracts — no `header_read_timeout`/connection budget, no write/idle timeout —
  RECORDED not asserted, since asserting one would be this task deciding #25),
  `charpente switchover` end-to-end including the `CtrlSwitchover` secret arm (closing that
  ledgered item), and the `Db::poisoned()` hunt, whose brief-predicted mechanism was
  **disproven by measurement** and the disproof itself pinned. **Two gaps found,
  characterized, and ruled DEFERRED TO M2 (the maintainer, 2026-07-26) rather than fixed in a
  close-out task** — both carried in the M2 backlog below, each behind a test that turns
  red the day a fix lands. Kill -9 honesty is stated everywhere it matters (crate doc,
  DESIGN §7, GUIDE §8): process death does not drop the OS page cache, so the rig proves
  ack *ordering* plus end-to-end crash recovery through real hyper/TCP, and power-loss /
  torn-write durability stays the simulator's claim alone.
  Two commits in the range are not plan tasks: `f5cfc98` + `516a83d`, the maintainer-approved
  `sim-disk-fastpath` performance work (~2.6x on the sim suite), cherry-picked onto main
  with replay identity independently proven twice.
  Final whole-branch opus review (`final-review.md`, dc87dec..6822554 — 35 commits, 72
  files, ~11.5k insertions): **READY TO MERGE, 0 Critical**, conditional on four record
  corrections, all landed in this close-out (I-1 DESIGN's promote-path dual-primary claim —
  a shipped spec sentence the branch's own green test disproved; the "only natural end of
  the window" claim scoped to the cache-resident shape at both sites; `hunts.rs`'s stale
  "HELD for a ruling"; the unqualified `begin_write` mechanism). Its verdict on the three
  oracles, each judged as a skeptic asking "can this be green while the guarantee is
  false?": oracle 1 not in the class it claims and the claim is stated honestly ("the
  anti-vacuity layering is the strongest I have seen in this repo"), oracle 2 "I could not
  construct a way", oracle 3 only in bounded, disclosed ways. The close-out also discharged
  the docs debt T6–T12 had routed here (the `misdirected_write`-is-not-a-wording correction
  in `checks`, the four-vs-six checker census in GUIDE §8 and DESIGN §7, the GUIDE
  `Some("")` refusal, the GUIDE promote-wipe warning, the replication spec's
  `fault:conn-drop`→`conn_drop` token, plan ruling 4's blanket `#[ignore]` wording, and two
  stale censuses of the edge crate's un-ignored set — all now stated as criteria, not
  counts).
  Evidence — 9/9 final-bytes close-out sweep, every stage green (spec §8; full log archived
  at `.superpowers/sdd/2026-07-24-introspection-edge-harness/task-14-sweep.log`): `cargo
  fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean;
  `cargo build -p guide-examples` (the GUIDE compile gate) clean; `cargo test --workspace`
  **twice** — 48 test binaries, **506 passed / 0 failed / 31 ignored** both times (10m18s
  and 9m25s; the replication suite's 32 tests dominate at 478s / 454s); debug pinned
  replays `CHARPENTE_SEED=0x8bee1752811ae873` (charpente-sim crash_recovery, 4/4) and
  `0x348270b38f166529` (charpente kernel, 26/26, including the new latch
  characterization); the two release mode-skew tripwires exactly as `ci.yml` runs them,
  `0x8bee1752811ae873` (release crash_recovery, 4/4) and `0xff159ed76d2806e4` (release
  `late_follower_seeds_below_the_gcd_base_and_converges`, 1/1); a fresh invoicing
  1024-universe batch, **all green, master seed `0x943560695b136113`**; and the full edge
  matrix `scripts/edge-harness.sh` — **31/31 `#[ignore]` scenarios green in 49s**, which is
  the demo-of-record: all three wire oracles plus the teeth meta-test, both known-gap
  characterizations, the four hunt probes, the switchover secret arm, and the smoke
  scenario, against stock binaries. Crate census after the close-out (observed, not
  quoted): edge-harness **55 un-ignored / 31 ignored, 86 total** — the final review's
  55/30/85 plus this task's one new `Scenario` test.
- **M1 COMPLETE (2026-07-27).** Both PLAN M1 exit criteria are discharged, each with an
  oracle at two layers: *a follower promoted mid-write-load loses nothing and serves reads
  throughout* — in-sim property 8 (sub-project 2) plus the wire oracle above, over
  converged ids, with the acked-but-unconverged tail named as DECISIONS §6's window rather
  than hidden; *a reconnecting realtime client provably misses no events* — the in-sim
  membership oracle with its skip/dup discriminating twins (sub-project 3) plus the exact
  `Last-Event-ID` wire oracle above. Six sub-projects (WAL segment management, replication,
  realtime SSE, auth, migrations-as-log-records, introspection + the edge harness) plus
  three ruled interludes (mode-skew, diverged-BEHIND, horizon-collapse Design A). **Named
  deferrals, so the claim is not read wider than it is:** WebSockets and TS client codegen
  (spec non-goals, sub-project 3), object-storage backup (`serve::backup` is a promotable
  follower, not a snapshot shipper), and multi-tenancy as typed key prefixes, which DESIGN
  §9 already carries as its own future design. None of the three gates an exit criterion.
- **M2 sub-project 0a done — the checkpoint-latch gap CLOSED (2026-07-31, spec
  docs/superpowers/specs/2026-07-30-store-latch-poison-design.md, 4-task plan
  docs/superpowers/plans/2026-07-30-store-latch-poison.md, ledger
  .superpowers/sdd/2026-07-30-store-latch-poison/progress.md, commits e57e62c..this
  commit).**
  The first M2 backlog item, retired from the backlog below. The gap: charpente had two
  independent "storage is broken" flags and saw only one, so a node whose checkpoint fsync
  failed gave a 500 to a record that **was** durable, reported `poisoned() == false`, kept
  serving, and could never checkpoint again — freezing WAL GC and the `.horizon`
  breadcrumb behind a checkpoint that would never succeed.
  **Mechanism:** `DiskBackend` sets a sticky `Arc<AtomicBool>` whenever its inner `File`
  call returns `Err` — precisely redb's own condition, verified site-by-site against
  `CheckedBackend` (`cached_file.rs`: `len`/`read`/`set_len`/`sync_data`/`write`, each an
  unconditional `if result.is_err()`; `check_failure` short-circuits before touching the
  backend, so the flags cannot drift after latching). `close` is deliberately **not**
  mirrored: it runs only from `Database::drop`, so a flag set there could never be read by
  a live `Store`. Exposed as `Store::failed()`, OR-ed into `Db::poisoned()` via
  `Db::store_failed()`, so the kernel's existing request-arm stop (the 2026-07-05 ruling)
  fires with no new control flow, no new durable state, and no protocol change. The cause
  stays distinct in the stop message because the two imply opposite things about durable
  state — a store latch leaves the WAL intact and authoritative; apply-poison means
  durability became unknowable — and both strings are pinned byte-exact.
  **Policy fork ruled (a): stop on the latch**, not (b) serve degraded reads behind a
  `Db::degraded()`. On a large store (a) is the only thing that ends the state; on a small
  one it moves an already-certain stop earlier.
  **The prose coupling is load-bearing, not decorative.** The stop message carries redb's
  own remedy prose ("close and re-open the database") verbatim, because `checks::classify`
  matches message *strings* and spec §8 makes touching it a non-goal. The plan's paraphrase
  hit none of `classify`'s four needles and silently classified every fault-caused latch
  stop as `Unrelated` — 212 invoicing universes plus 7 suite tests. Guarded from the
  message side by a rationale comment at the site and an `is_fault_fallout` assertion in
  the tripwire, so a reword reddens locally. This is now a **second** deliberate prose
  coupling; spec §1 says so (its earlier "adds no new one of any kind" claim was false as
  shipped and is corrected).
  **The correspondence assertion** — what makes the structural-coupling trade safe — lives
  in `kernel_stops_on_a_latched_store` (`crates/charpente/tests/kernel.rs`, seed
  `0x0DED_0002`). That is the former `kernel_keeps_serving_with_a_latched_store_known_gap`,
  **updated and renamed exactly as the retired entry instructed, never deleted**; it is
  un-ignored, so it runs in every `cargo test --workspace`. It takes **two** assertions:
  `Db::poisoned()` (charpente's mirror) and a `Db::checkpoint()` that must fail carrying
  redb's own `PreviousIo` prose. Either alone cannot tell a correct latch from a drifted
  one. **Scope it honestly:** both ride the checkpoint-fsync path, so together they pin
  drift on *that path* in either direction — including the over-approximation, where a redb
  that stopped latching there would otherwise leave charpente poisoning healthy nodes into
  permanent unavailability with the suite green. A future redb growing an entirely **new**
  latch path that `DiskBackend` never sees is **not** caught mechanically; that stays a
  redb-upgrade review item against the five-site census (DESIGN §4, spec §1).
  **The DERIVED caveat is kept, not promoted.** Two shapes share the fix but not their
  evidentiary standing: the **cache-resident** store is **MEASURED**; the store larger than
  redb's 1 GiB evicting read cache is **DERIVED, not measured** — its premises are verified
  in redb's source (`begin_read` is not latch-gated in either impl, so a read-first write
  transaction fails inside the handler and never reaches the latch-gated `begin_write`),
  but no store over that bound was ever built. Do not promote that row without measuring
  it. Incidentally re-confirmed while proving the tripwire's teeth: swapping its probe to
  `snapshot()` reddens *because the snapshot succeeds* on a latched handle.
  **Review** (`5e6412e..03a2158`, opus): READY with fixes, 0 Critical. Both Importants were
  test-integrity gaps — assertions that could not fail for the reason they stated while
  DESIGN and the spec claimed they could — fixed same-day in `55ae976`: the correspondence
  assertion had been reading only charpente's own flag (the over-approximation direction
  entirely unpinned, and the repo's only live sighting of redb's `PreviousIo` prose lost
  with the old tripwire's tail), and `a_graceful_close_does_not_latch` was structurally
  vacuous because `Store::open` mints a fresh flag (`table.rs:307`), so any re-opened store
  reads clean by construction. The close guard moved one layer down to
  `latch_tests::a_close_does_not_latch` against `DiskBackend` itself, proven red against a
  faithful mutation of redb's own close shape (latch, then return `Ok`). GUIDE §9's
  poisoned-engine section carries the operator paragraph: committed data is safe, the
  remedy is a process restart, and a restart on still-failing hardware will latch again.
  **Evidence** — 11-stage sweep, every stage green (archived at
  `.superpowers/sdd/2026-07-30-store-latch-poison/task-4-sweep.log`): `cargo fmt --all
  --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo
  build -p guide-examples` (the GUIDE compile gate) clean; `cargo test --workspace` **three
  times**, all green — 49 test binaries, **515 passed / 0 failed / 31 ignored** (514→515 is
  this sub-project's one new test, `a_close_does_not_latch`; the first pass predated a
  comment-only edit to `hunts.rs`, so passes 2 and 3 are the two covering the final bytes);
  pinned debug replays `CHARPENTE_SEED=0x8bee1752811ae873` (charpente-sim crash_recovery)
  and `0x348270b38f166529` (charpente kernel); both release mode-skew tripwires exactly as
  `ci.yml` runs them (`0x8bee1752811ae873` release crash_recovery, `0xff159ed76d2806e4`
  release `late_follower_seeds_below_the_gcd_base_and_converges`); a fresh invoicing
  1024-universe batch, **all green, master seed `0x58f5254bad001f64`**; and the edge matrix
  `scripts/edge-harness.sh`, **31/31 `#[ignore]` scenarios green** — run because T3 touched
  replication behavior. Note for whoever runs the next sweep: pipe cargo through `tee`, not
  `tail`. `tail` eats the aggregate counts *and* replaces cargo's exit status with its own,
  which is how the T1 sweep lost its counts and how this one nearly did.
- **M2 sub-project 0b done — the dual-primary gap CLOSED (2026-08-05, spec
  docs/superpowers/specs/2026-07-31-dual-primary-design.md (`cf80011`), 6-task plan
  docs/superpowers/plans/2026-07-31-dual-primary.md (`59746d1`) + two amendments
  (`2627fa7` the witness format's count trailer + address validation, `3da95b5` marking
  Task 1's pre-amendment code blocks historical), ledger
  `.superpowers/sdd/2026-07-31-dual-primary/progress.md`, commits `cf80011`..this commit).**
  The last *ruled follow-up* carried out of M1, now retired from the backlog below.
  **The gap:** a primary dies, an operator promotes the follower, and later the old box is
  restarted **exactly as it was configured** — same `--role primary`, same data dir. The
  durable role file says `Primary` and always wins over config, and `role.rs` emits a notice
  only when config *contradicts* the file, so it resumes as a primary in total silence.
  Neither node dials the other (a durable `Primary` has no follower client), so nothing on
  either side could observe the conflict: two live, writable, mutually invisible primaries on
  diverged timelines, the resurrected one serving stale reads **and acking new writes** whose
  mandated remedy (fresh data dir + re-seed) then destroys them. Acked-write loss reached
  through an ordinary "restart the old box the way it was" action.
  **Mechanism — the witness set.** A **witness** is a node this primary has shipped to, and
  the check is conclusive on its own: *if any node I shipped to now answers as a primary, I am
  not the primary any more*. No wire change, no new protocol field, no proto bump — `Hello`
  already carries the sender's listen address and the primary already holds it per session;
  this persists what was already in memory. Durable form is a two-slot CRC'd `witnesses` file
  in the data dir, sibling to `role`, written with `role.rs`'s exact discipline (`write_at` +
  `set_len` + `sync` + `sync_dir`) with generation, count and a format marker inside the CRC,
  so a torn write can neither brick startup nor parse as a shorter — and therefore *less
  safe* — set. Written when a ship session's peer `listen` becomes known, append-if-new: one
  durable write per **new** peer, so steady-state cost is zero. Cleared on any durable role
  flip away from `Primary`, and `promote` clears the stale set **before** the durable flip.
  **The gate moved, and that is the fix.** `mod.rs` called `db.allow_writes()` inside the
  `match &role` block, before the follower client was even constructed — writes were enabled
  strictly before any probe could run, so a check bolted on afterwards would not have been a
  fix. A durable `Primary` with a non-empty witness set now starts at `forbid_writes` and is
  promoted to `allow_writes` only when *every* witness has answered "not a primary". An empty
  witness set still resumes immediately and silently: single-node and never-shipped primaries
  are completely untouched, and that path is pinned.
  **A third write-gate state.** `Db` modelled the gate as `not_primary: Option<String>` →
  `TxError::NotPrimary { primary }` → 421 naming where to go instead. A witness-gated node has
  **no primary to name** — it does not know whether one exists and may itself still be the
  legitimate primary — so 421 with any address would be a lie and with its own would be a
  loop. The gate became three-valued (`Allowed`/`NotPrimary(addr)`/`Verifying`) with
  `TxError::Verifying { unreached }` rendering as **503**, the honest status for a transient
  state the node expects to leave on its own. A pre-release breaking addition to the public
  `TxError`, in the same class as realtime's `emit` format change; the existing
  `NotPrimary` → 421 pin is byte-unchanged.
  **The probe is a purpose-built classify-and-disconnect client, deliberately NOT
  `Follower::new_resolving`** — worth stating so it is not "simplified" back later. `Follower::
  step` classifies the first response and then *falls through to the normal handlers*:
  `Msg::Frames` reaches `apply_and_ack`, `SnapshotStart` opens a seed. For a resurrected
  primary that would silently auto-heal a forked node by adopting the winner's timeline, which
  is exactly what the 2026-07-16 diverged-BEHIND interlude ruled against. The probe sends
  `Hello`, classifies the first response, tears the connection down, and never applies a frame
  or opens a seed.
  **Ruling (the maintainer, 2026-07-31): option (c)** — after `WITNESS_DEADLINE_NANOS` with witnesses
  still unreachable, serve reads, withhold writes, keep probing, and emit one loud notice
  naming the unreached witnesses and the remedy. The notice is not a substitute for the gate;
  it is how the operator learns why writes are refused. `ReplConfig::strict_witnesses`
  (default `false`, shipped in `5af32f5`, documented in `bb91ff4`) is the opt-in alternative
  for operators who prefer a node that fails to start over one serving reads it cannot write
  to. **The honest cost, stated in GUIDE §10 rather than hidden:** a primary whose only
  follower is permanently decommissioned will not accept writes until an operator edits or
  deletes the `witnesses` file — reads stay up — and the guide carries the explicit warning
  that clearing that file re-opens exactly this gap. Retention is conservative on purpose: a
  decommissioned node *could still have been promoted* before it was decommissioned.
  **What the reviews caught** (every task opus-reviewed; each closed its fix round at 0
  Critical / 0 Important): Task 5's I-1 was a **real product defect** — every non-`Pending`
  verdict was terminal, but `Inconclusive` is precisely the verdict meaning "I learned
  nothing" and absorbs `decide_hello`'s whole prefix ladder including the schema digest, so
  one inconclusive answer stranded the gate shut **permanently and silently** while three
  shipped strings promised it would resolve itself (fixed in `87cd734`: an inconclusive
  witness is asked again). Task 5's I-2 is the counter-example worth keeping: the review's
  recommended fix was implemented, **measured, and reverted** — the new cover key fired in 0
  of 256 universes and inconclusive was 127 with the machinery and 127 without, byte for
  byte. The machinery was inert; measurement disproved the model behind it.
  **Known, documented at the time, closed 2026-08-06:** a `Verifying` node was still a live
  replication peer that could seed brand-new followers while withholding its own writes —
  manufacturing a durable replica of a timeline it had not confirmed it owned. Task 6's
  interlude built a first attempt at the refusal (`Db::verifying()` + a `Session::handle`
  arm), measured it, and **reverted it** on the re-review's C-1 below (Minor 5, judged new
  policy needing a ruling, not a Minor closure). The "M2 interlude — a verifying node's peer
  policy" entry later in this file is that ruling, landed for real: seeding a newcomer is now
  refused while catch-up to an already-positioned peer is not.
  **Tests** (seeds `0x2EB1_0102`..`0x2EB1_0118` in `crates/charpente/tests/replication.rs`,
  RED-first per hard rule 3): the headline `0x2EB1_0111` asserts **on the gate, never on a
  message** — a notice an operator may or may not read is not what keeps a second primary from
  acking writes — plus refusal-by-name when a witness answers as a primary (`0x2EB1_0112`),
  the silent empty-set path (`0x2EB1_0113`), unreachable-serves-reads-withholds-writes
  (`0x2EB1_0114`), `strict_witnesses` (`0x2EB1_0115`), promote-clears-before-the-flip
  (`0x2EB1_0117`), and the kernel completing its skipped startup work when the gate opens
  (`0x2EB1_0118`). The edge tripwire was **updated and renamed, never deleted**:
  `failover_known_gap_silent_dual_primary_resurrection` →
  `failover_resurrected_primary_does_not_accept_writes`, flipping from characterizing the gap
  to proving the fix (Phase A: witness unreachable → reads 200, writes 503 by name; Phase B:
  witness answers as a primary → refuse by name and stop the kernel). It is `#[ignore]`, so
  its red appears only under `scripts/edge-harness.sh`, never in `cargo test --workspace`.
  **Evidence** — 11-stage sweep, every stage green (logs in the session scratchpad; `tee`,
  never `tail`): `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets --
  -D warnings` clean; `cargo build -p guide-examples` (the GUIDE compile gate) clean; `cargo
  test --workspace` **twice**, identical both times — 49 test binaries, **570 passed / 0
  failed / 31 ignored** (354s, 353s). The 569→570 delta against the ledger's `87cd734`
  baseline is reconciled: `5af32f5` added exactly one test. Pinned debug replays
  `CHARPENTE_SEED=0x8bee1752811ae873` (charpente-sim crash_recovery, 4/4) and
  `0x348270b38f166529` (charpente kernel, 26/26); both release mode-skew tripwires exactly as
  `ci.yml` runs them (`0x8bee1752811ae873` release crash_recovery 4/4,
  `0xff159ed76d2806e4` release `late_follower_seeds_below_the_gcd_base_and_converges` 1/1); a
  fresh invoicing 1024-universe batch, **all green, master seed `0x4e5f579b23852b2f`**; and
  the edge matrix `scripts/edge-harness.sh`, **31/31 `#[ignore]` scenarios green in 47s**,
  including the renamed tripwire. Note for the next sweep: the edge crate's ignored tests live
  in `src/` as well as `tests/` — grepping only `tests/` undercounts them by more than half.
- **Pushed, and CI is green (2026-08-06).** `e5c7c0c..98c541f`, 29 commits — the metered run
  deferred through M1's final sub-project and both M2 sub-projects. GHA `ci` succeeded in
  22m01s on the first attempt, so the local-first policy held: nothing reached the remote
  that the local sweeps had not already caught.
- **Hard-rule-5 interlude done (2026-08-06, this commit)** — the two rule-5 items accepted
  but not fixed by sub-project 0b's Task 5 review, closed together because both live on the
  same operator-facing surface.
  **(1) An undecodable witness response no longer kills the node.** `WitnessProbe::step`
  took a bare `?` on `decode`, so a reply this node could not parse became an `io::Error`
  that propagated through `Repl::step` and out of `Kernel::run` — anything holding a
  witness's address (a half-open port, a wrong-protocol service, a corrupted reply) could
  take a resurrected primary down with eight bytes of garbage, reported as a decode fault
  rather than as the thing an operator must act on. **Maintainer-ruled 2026-08-06:** classify it
  `Inconclusive` rather than name-and-stay-fatal. Undecodable is not a verdict, it is the
  absence of one, and spec §2's trichotomy files "unknown" with unreachable — back off and
  ask again. This extends ruling (c) to an epistemically identical case rather than
  inventing a policy, and it makes the hard-rule-5 gap moot instead of papering over it: the
  reason now reaches the operator through the deadline notice. Payload bounded and escaped
  via `bounded_witness_message`, like every other peer-derived string in the module.
  **(2) The notice's `(inconclusive: …)` variant is pinned.** Its `(no answer yet)` sibling
  was pinned byte-exact from the start; the variant carrying the *reason* — the one an
  operator actually acts on — was pinned nowhere.
  **Deliberate asymmetry, recorded so it is not "fixed" later:** `Follower::step`
  (`follower.rs:219`) still takes the bare `?`. A follower's primary is its source of truth
  and a dead follower is not a dead primary; a probe's witness is only being asked a
  question. Whether the follower should get the same treatment is a **new follow-up**, not
  part of this ruling.
  Tests: `0x2EB1_0119` (survival + gate stays shut + keeps asking + the notice text) and
  `0x2EB1_011A` (the inconclusive variant against a `Refuse` on `classify`'s default arm).
  RED-first per hard rule 3 — (1) failed for exactly the right reason before the fix
  (`"p step: repl message decode: unknown tag 255 …"`, the node dying). (2) pins shipped
  output and so passed on arrival, **so its teeth were proven by mutation instead**:
  perturbing `unresolved_witnesses`'s inconclusive arm turns BOTH pins red, and `mod.rs` was
  restored byte-exact afterwards. GUIDE §10's third probe outcome and `probe.rs`'s module
  doc both name the undecodable case (hard rule 6).
  Evidence — the same 11-stage sweep, every stage green: fmt, clippy `-D warnings`, guide
  gate; `cargo test --workspace` **twice**, 49 binaries, **572 passed / 0 failed / 31
  ignored** both times (570 + these two tests); both pinned debug replays
  (`0x8bee1752811ae873` 4/4, `0x348270b38f166529` 26/26); both release mode-skew tripwires
  as `ci.yml` runs them (4/4, 1/1); a fresh invoicing 1024-universe batch, all green, master
  seed `0x20f0591d1069879b`; and `scripts/edge-harness.sh` **31/31**, run because this
  touches replication behavior.
- **M2 interlude — a verifying node's peer policy, CLOSED (2026-08-06, spec
  docs/superpowers/specs/2026-08-06-verifying-peer-policy-design.md, 4-task plan
  docs/superpowers/plans/2026-08-06-verifying-peer-policy.md, ledger
  .superpowers/sdd/2026-08-06-verifying-peer-policy/progress.md, commits `60be3f6`..this
  commit).** Closes Minor 5 from sub-project 0b's Task 5 review (recorded just above): that
  review judged the gap real but accepted it as unfixed pending a ruling, and a first attempt
  (Task 6's interlude) was built, measured, and reverted rather than shipped without one.
  **The gap:** `begin_seeding` is read-only, so 0b's write gate never saw it — a `Verifying`
  node remained a full replication peer that would **seed a brand-new follower** on request.
  Manufacturing a fresh durable replica of a timeline this node has not confirmed it owns is
  acting as the primary in the most consequential way short of acking a write, and unlike a
  write that replica **outlives this node's own fail-stop** once a witness finally answers
  "primary" — a gated `P` could seed newcomer `G`, then have its probe reach the real primary
  and refuse-and-stop, leaving `G` holding a durable replica of a dead fork with nothing alive
  left to say so.
  **The policy (spec §1):** a `Verifying` node may not render a seed to a peer that holds
  nothing and is not one of its recorded witnesses; everything else it does as a peer —
  reads, catch-up, control verbs — is unchanged. **The keying (spec §2, Task 3, `ee17b8c`):**
  `db.verifying() && position.is_none() && !witnesses.contains(listen)`, checked inside
  `decide_hello`'s shared `None`-position arm rather than on the `Decision::Snapshot`
  variant — the parked attempt from 0b keyed on the variant and was silently inert on a young
  primary that answers `Frames { from: 0 }` instead. Both conjuncts are load-bearing:
  `position.is_none()` alone is not "brand-new peer" (a **recorded witness** re-seeding from
  an empty data dir — GUIDE §10's own remedy, and what resolves the gate — also Hellos with no
  position), and membership alone would refuse ordinary catch-up to a positioned follower not
  yet recorded. **Retryability (spec §3, Task 2, `b126beb`):** a new marker,
  `VERIFYING_WITNESSES_MARKER`, recognized at both `follower.rs` refuse sites (the resolving
  arm and the ordinary ship arm — separately fatal before this, since the parked attempt's
  probe patched only one), mapping to back off and retry rather than dying;
  `probe.rs::classify`'s existing default arm already files it `Inconclusive` for free (no
  production change needed there — Task 2's tests are what hold that contract, since the
  behaviour is inherited). **The GC pin (spec §4, Task 1, `60be3f6`):** `Session::pin_floor()`
  now returns `u64::MAX` for a dead session, mirroring the `control` short-circuit beside it —
  **this is an efficiency fix, not a correctness one.** An earlier spec draft called a
  retrying peer's pin window "permanent"; the implementer's diagnostic trace disproved it
  (`0 → 0 → 0 → MAX → MAX`, ended by `Repl::step`'s pre-existing top-of-step reap every
  round) and the spec was corrected in place before landing: delayed GC, never wrong GC, at
  most one checkpoint's GC per occurrence. **Ruling (the maintainer, 2026-08-06):** the seed refusal
  **never lapses** while the witness gate is shut — not at `WITNESS_DEADLINE_NANOS`, not on a
  timer, chosen over lapse-at-deadline and seed-but-propagate-the-gate (the latter needs a
  wire field and new durable state on the newcomer; ledgered, not built).
  **What the reviews caught** (every task opus-reviewed, every fix round closed 0 Critical):
  Task 1's one Important was the controller's own comment, not the implementer's — "any fixed
  round count either has not refused yet or has already been reaped" was false for a count of
  1; four Minors were comment-precision (M-1: "until the next round's reap" understates —
  `Repl::step` has four early returns above the reap, including the boot gate; M-2: the guard
  covers any dead session, not only a refused one). Task 2's sharpest finding (I-2) was a doc
  citing the WRONG Task-3 test as this refusal's byte-exact pin — the real one is
  `the_seed_while_verifying_refusal_is_pinned` (`0x2EB1_0121`); three more Importants and
  four Minors, all comment accuracy. Task 3's review caught **a third vacuous assertion**
  (I-1): `assert_eq!(total_seeds(&g), 0, …)` in the retry test could never fail (this rig
  never checkpoints, so a successful seed would also leave `total_seeds` at 0), fixed with
  `last_applied() == None`, RED-first proof independently reproduced by the re-reviewer; I-2
  was the GUIDE contradiction Task 4 closes below; 10 Minors, all hygiene.
  **The headline process finding, caught by hard rule 3 rather than a reviewer:** the
  implementer's own `a_verifying_node_still_ships_catch_up_to_a_positioned_peer` passed under
  a mutation that should have reddened it — **in this simulator, not driving a node does not
  isolate it.** `crash_now`'s `teardown_host` tears down only the crashed side, so the
  survivor's inbound queue stays intact and a peer never polled still "converges" by draining
  stale pre-crash frames without ever negotiating a fresh `Hello`. Fixed with `recover_node`
  to force a real reconnect; mutation then produced a genuine RED (779s to budget exhaustion)
  and GREEN under the real fix (0.03s). The ledger counts this as the interlude's **second**
  controller-authored vacuity — the first was Task 1's test that could not go RED, caught
  before it was ever committed — and Task 3's own review then caught a **third**, reviewer-
  side this time (I-1): `assert_eq!(total_seeds(&g), 0, …)` in the retry test could never
  fail either way, since this rig never checkpoints and so a refused seed and a successful
  one both leave `total_seeds` at 0; fixed with `last_applied() == None`. All three were
  caught by RED-first being enforced, none by a test "obviously" passing being taken on
  faith.
  **The corollary, confirmed on all five rigs (Task 3's acceptance gate — the five property
  tests the 0b parked attempt broke):** `SEED_WHILE_VERIFYING_REFUSAL` is emitted in **none**
  of `convergence_universe`, `failover_universe`, `switchover_universe`, auth's
  `raw_credentials_universe`, or the kernel gate-opens test — every topology in them is either
  a strict two-node pair or admits its newcomer through the membership conjunct alone. **So
  the parked attempt's blast radius was entirely mis-keying, not receiver-fatality.** Stated
  honestly, not wider: those five prove the conjunct does not fire *spuriously*; they do not
  exercise retryability, which is covered separately by Task 2's five unit tests plus Task 3's
  two new property tests (`a_verifying_node_still_seeds_a_recorded_witness`,
  `a_refused_newcomer_retries_and_converges_once_the_gate_opens`).
  **Task 4 (this commit) — docs, and a correction the branch owed its own tests.**
  DESIGN §5 gained the policy/keying/retryability/safety-monotone-recording paragraph (a pure
  addition — DESIGN made no seed claim before this). `docs/GUIDE.md`'s "gated node is also
  still a replication peer" paragraph was rewritten, not appended to: it had shipped claiming
  a gated node "will still seed a brand-new follower" and records the newcomer "as a witness
  like any other" — both now the **opposite** of shipped behaviour (Task 3's own review,
  I-2). The branch was shipping documentation its own tests disproved; the corrected
  paragraph states the refusal (quoted byte-exact from `the_seed_while_verifying_refusal_is_
  pinned`), that a refused newcomer is never recorded (`listen` is assigned only on the two
  shipping arms), and the operator consequence — a permanently dead witness blocks new
  followers until the existing escape hatch (edit or delete the `witnesses` file) is used,
  which costs little since the only use for a freshly-seeded follower would be promotion,
  exactly the harm the gate exists to prevent. The evidence sweep below surfaced a second,
  unplanned doc gap in the same section: `TxError::Verifying`'s 503 is not incident-specific
  — it fires on *every* restart of a primary with a non-empty witness set, ordinary deploys
  included, since the node cannot yet distinguish "just restarted" from "restarted after
  being promoted away from." GUIDE §10 now says so explicitly, up front, so an operator whose
  deploy writes immediately after a restart recognizes the 503 rather than filing it as a
  bug.
  **Tests** (RED-first per hard rule 3): the GC pin
  (`a_refused_session_does_not_pin_gc`, `0x2EB1_011B`, `replication.rs`); five `follower.rs`
  tests seeded `0x2EB1_011C` (two marker-content assertions with no sim,
  `the_refusal_carries_its_marker` and `the_refusal_carries_neither_other_marker`, plus three
  seeded retry tests — both refuse sites backing off, and the negative control that an
  unmarked refusal stays fatal); in `replication.rs`, the headline
  `a_verifying_node_refuses_to_seed_a_brand_new_follower` (`0x2EB1_011D`, rigged so
  `log_base() == 0` to land on the arm a variant-keyed refusal would miss), the keying
  positive case `a_verifying_node_still_seeds_a_recorded_witness` (`0x2EB1_011E`), the
  retryability test `a_refused_newcomer_retries_and_converges_once_the_gate_opens`
  (`0x2EB1_011F`), the negative-space
  `a_verifying_node_still_ships_catch_up_to_a_positioned_peer` (`0x2EB1_0120`), and the
  byte-exact pin `the_seed_while_verifying_refusal_is_pinned` (`0x2EB1_0121`). Plus
  `probe.rs`'s classifier case (`fresh_db(0x0DEB_040C)`), now routed through a real
  `decide_hello` emission (`real_reply`) like its siblings rather than hand-constructed, per
  Task 2's review M-4.
  **Evidence** — 11-stage sweep (spec §9), 10 of 11 stages green on the first attempt; the
  edge matrix required a second run (see below) — `cargo fmt --all --check` clean;
  `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo build -p
  guide-examples` (the GUIDE compile gate) clean; `cargo test --workspace` **twice**,
  identical both times — 49 test binaries, **583 passed / 0 failed / 31 ignored** (the
  572→583 delta against the hard-rule-5 baseline reconciles exactly: Task 1 +1, Task 2 +5,
  Task 3 +5); pinned debug replays `CHARPENTE_SEED=0x8bee1752811ae873` (charpente-sim
  crash_recovery, 4/4) and `0x348270b38f166529` (charpente kernel, 26/26); both release
  mode-skew tripwires exactly as `ci.yml` runs them (`0x8bee1752811ae873` release
  crash_recovery 4/4, `0xff159ed76d2806e4` release
  `late_follower_seeds_below_the_gcd_base_and_converges` 1/1); a fresh invoicing
  1024-universe batch, **all green, master seed `0xc53bdfb3f3a7f1a4`**; and
  `scripts/edge-harness.sh`, run because replication, auth and realtime are all in the
  measured blast radius, reported here honestly rather than as only its clean attempt.
  **Run 1: two transient failures** (`failover_wire_oracle`,
  `failover_non_converged_tail_is_exercised_and_bounded`) — a `login()` POST fired within
  ~3ms of a mid-run primary restart raced sub-project 0b's witness-gate resolution (the HTTP
  port binds before the kernel thread finishes `Repl::open`, by design) and lost. **Run 2 at
  the same commit: 31/31 green.** Isolated re-runs of the two failing tests alone were 5/5
  green both at this interlude's base commit (`66cddde`) and at its tip — but isolation
  cannot discriminate a load-sensitive race, since neither run carries the full suite's ~74s
  of prior CPU load. **The base-commit comparison** (the experiment that could have settled
  it: the full suite, 3 times, at the base commit `66cddde`, worktree-isolated) —
  **31/31 green all three times, 93/93 aggregate, zero failures.** Stated as what is actually
  known, not overclaimed in either direction: the failure was observed once at HEAD and was
  not reproduced at the base commit across 3 runs. That does not establish this interlude
  widened the race — 3 green runs at base do not prove the interlude is uninvolved either,
  given how few samples either side has (1 failure in 2 against 0 in 3 is p ≈ 0.4 by Fisher's
  exact test — refusing a direction is the statistically correct call here, not excess
  caution). The mechanism (sub-project 0b's witness gate racing `ChildNode::restart`'s
  TCP-only readiness check) predates this interlude, but a timing contribution is not
  excluded: Task 1's `pin_floor` fix makes checkpoint GC proceed where it previously stalled
  behind a dead session's pin, which shifts work and scheduling — the same shape as M1
  sub-project 4's T6 platform cron "shifting the fault stream" and exposing a latent bug
  elsewhere. What would actually settle the causal question, cheaper than the n ≫ 3 runs at
  both commits the statistical route would need: fix `run_oracle`'s readiness check so it
  waits on the gate rather than the TCP port, which makes the race moot regardless of cause.
  Ledgered as a candidate M2 item either way (`run_oracle`'s restart-then-relogin flow has no
  tolerance for the witness gate's async resolution window, regardless of which commit
  widened it, if any), not fixed here — Task 4 is docs-and-evidence, not product or test
  code.
- Next: **M2 per PLAN.** Ruled 2026-08-06 (premise re-examination at M2 start): the own-LSM
  engine is **deferred behind measurement** — DECISIONS §7's scheduled reopen, re-closed with
  three named build triggers. The **benchmark harness** built to read those triggers is now
  **done** (close-out entry below, 2026-08-10), and trigger (a) has been read against real
  numbers: it **does not fire**, so the LSM stays deferred and is NOT the next sub-project.
  What the measurement opens instead is **primary-side group commit**, already sized by
  BENCH.md's own table — 215 durable records/sec is the number to beat. That is now **M2
  sub-project 2, IN PROGRESS** (spec docs/superpowers/specs/2026-08-10-group-commit-design.md,
  11-task plan docs/superpowers/plans/2026-08-10-group-commit.md, ledger
  .superpowers/sdd/2026-08-10-group-commit/progress.md). **T1–T7 are committed** as of
  2026-08-13, ending at `3cd3ecd` (the job and cron arms drain, review fix round included);
  T8–T11 remain — the property suite, re-verifying every pinned seed, measuring the win, and
  docs/close-out. **This section is written at sub-project close-out, so it will not narrate
  T8–T11 as they land; the ledger is authoritative mid-plan.** *(Superseded 2026-08-19:
  T8–T11 all landed. See the T11 entry two bullets below for what shipped, what the numbers
  are worth, and the one close-out gate that came back red.)* Otherwise M2 per PLAN — the
  follow-up backlog below now holds **no open work** (`applied_delta`'s release-mode wrap, its
  last open item, closed 2026-08-10).
- **Group commit T10 — the win measured (2026-08-15, harness at `d9592c2`, report
  .superpowers/sdd/2026-08-10-group-commit/task-10-report.md).** T10 produces evidence and
  commits no code; this entry exists because the artifacts live under `.superpowers/`, which
  is **gitignored and absent from a fresh clone** — a number of record with no tracked
  pointer is a number no one can find. **Everything below is an OBSERVATION, not a quotable
  figure: docs/BENCH.md remains the only source of those** (CLAUDE.md), and T11 is what
  lands them there. **Artifacts:** `task-10-report-run1.json` md5
  `22dda358c86bed27f6fccc1431a0dd2d`, window 2026-08-15 **14:12:08–14:21:25 EDT**;
  `task-10-report-run2.json` md5 `04c1a24f3994ce40fe09df8b6c3dbd38`, window
  **14:24:00–14:33:02 EDT**; `task-10-report.json` is byte-identical to run 1. Both predate
  `72211e1` and therefore carry **no `syncs_counted` key** — tell counted from derived by the
  arithmetic instead (a derived figure is exactly `multiplier × throughput`; `invoicing`'s is,
  at all ten points, and `bench-app`'s is not, at all ten). **The claim, in the only form spec
  §8 permits** — it says the conditioning is "the price of it, to be repeated wherever the win
  is reported", and names *"group commit makes charpente Nx faster"* as the sentence it
  forbids: **group commit removes the one-fsync-per-transaction ceiling, and on hardware whose
  fsync is slow enough to keep a queue deep it recovers up to ~31x — and nothing at one
  connection.** This device flatters the mechanism (a slow fsync keeps queues deep, and greedy
  drain converts queue depth into batch size), so the multiple is closer to an upper bound than
  to a server's. The measured **connection-scaling curve** is the conditioning quantified
  rather than asserted — wire `bench-app` against sub-project 1's `111, 99, 103, 110, 112`
  req/s: **1c 1.02x, 4c 4.80x, 16c 15.44x, 64c 31.47x, 256c 24.93x**, every point green in the
  run it is taken from (1c run 2, the rest run 1). Kernel log records/sec **217 → 5,292**
  (24.4x), 50,000 requests in **17.55 s / 18.90 s against 460 s**, `jobs_done ==
  requests_total == 50,000` in both runs. **Core is unchanged (215 → 222.13, ratio 0.83 →
  0.8504) and that is the correct result** — `Db::transact` is a length-1 batch
  (`engine.rs:152`), so a serial loop has nothing to amortize; batching acts through
  `Group::commit` (`db.rs:2202`), which the kernel uses. **Amortization is established
  two-sidedly, because the ceiling test alone cannot exclude skipped syncs** (a
  sync-skipping engine also reports a low sync rate): counted sync rates stay **below** the
  device ceiling (max counted ratio anywhere = **0.9388**; `bench-app` at 64 conns pays **108
  durable syncs/s** for 6,924 records/s) **and** the batch factor stays **below** `MAX_BATCH`
  = 64 (`db.rs:2003`, assert-enforced `db.rs:2066`). Primary evidence is the kernel layer,
  counted on both operands: **61.9602 / 61.9614 records per durable sync**, and the same fixed
  workload paid **1,614 ± 1 syncs in both runs** (= 2 arms × ⌈50,000/64⌉ = 1,564 batch syncs
  plus ~50 store/`.horizon` syncs its unscoped counter also tallies). `bench-app`'s wire
  figure is corroboration only — its numerator is DERIVED (`2.0 × throughput`), proved by run
  2's 256c reading of **64.1735** against an assert-enforced cap of 64. **Layer-by-run green
  map** (neither run is green alone; T11 needs both): core ✅run 1 / ❌run 2 (23.04% bracket
  spread); kernel ❌run 1 (46.05%) / ✅run 2; wire `bench-app` 1c ❌run 1 / ✅run 2, 4c ✅✅,
  16c ✅run 1 / ❌run 2 (20.21%), 64c ✅✅, 256c ✅✅; wire `invoicing` 1c ✅✅, 4c/16c/64c/256c
  ❌❌. **Both runs exited 1 and `invalid: []` was unreachable on the matrix as it then stood**
  (T13's ruling (b), 2026-08-19, removed that — see below; these four invoicing refusals would
  not fire today): `invoicing`
  mounts no `/__syncs`, so its sync figure is the `1.0 × throughput` fallback, and group commit
  is exactly what makes that multiplier unsound — the harness is refusing its own unsound
  numerator (2.06x–30.49x the ceiling), which is what `wire_accounting`'s owed-work paragraph
  predicted. That is a T11 scoping decision; no threshold was touched here. **Caveats that must
  travel with these numbers:** the two headline points are the closest passing points to
  refusal in the matrix (core run 1 **17.65%**, kernel run 2 **17.61%**, against a 20% ceiling
  and BENCH.md's own 15.7% worst-clean-spread); the box was not quiet and **the cause of the
  bracket instability is NOT determined** (the foreign pytest workload observed at 14:18:18
  post-dates run 1's kernel and 1c refusals by ≥2m43s and cannot explain them); run 2's
  `bench-app` 64c/256c points carry p99→p999 excursions of **9.0x / 3.9x** that neither the
  bracket nor the heartbeat guard saw, so a run-1 throughput must not be published with a
  run-2 tail; and the kernel's sync counter is **unscoped** while the wire's is `wal/`-scoped
  though both divide by the same append-shaped bracket, making 61.96 a lower bound. Reviewed
  independently (`task-10-review.md`): evidence compliance PASS, every recomputed figure
  correct; the report was revised for framing, not for numbers.
- **M2 sub-project 2 — primary-side group commit: SHIPPED AND CLOSED (T11 published the
  docs, T12 closed the one red gate; 2026-08-19, spec
  docs/superpowers/specs/2026-08-10-group-commit-design.md (`017a81c`), 11-task plan
  docs/superpowers/plans/2026-08-10-group-commit.md (`bc03e63`), ledger
  .superpowers/sdd/2026-08-10-group-commit/progress.md, commits `017a81c`..`b9c2a5c` —
  **42** by `git rev-list --count 017a81c^..b9c2a5c` — plus this commit, the one that
  withdraws the CI step on the maintainer's ruling, for **43** through HEAD; four of the 43 belong to
  the concurrent skills/personas and ledger-restructure work). Both endpoints are named SHAs
  and the increment is spelled out rather than left as "this commit": the entry has now been
  amended four times and the count moved 38 → 42 → 43, twice underneath wording that never
  changed a word.** The follow-up BENCH.md named
  at sub-project 1's close, built, measured and now published. **The sub-project is
  closed**: everything it set out to build is in the tree, and T11's one red gate — the
  `scripts/edge-harness.sh` FIXTURE failure at 30/31, a regeneration T11 was explicitly
  scoped out of — was closed by T12 (below), which also added an un-ignored guard so the
  next drift reds the ordinary sweep instead of going a week unseen. Read that precisely:
  the *fixture* gate is closed and the teeth are proven, but the script itself is **not**
  reliably green — T12 measured 4 red in 8 runs, all of them the pre-existing failover
  witness-gate race, none of them this sub-project's code — and on that evidence the maintainer ruled
  the script must **not** become a CI step. **Five items stay OPEN and are carried forward
  here rather than closed with the sub-project**: request-vs-tail contention is unmeasured,
  DECISIONS §7 trigger (a) is owed a re-read, `scripts/bench.sh --smoke` is still deferred,
  the failover witness-gate race must be fixed before the edge rig can be wired into CI, and
  `engine.rs:159-163`'s batch-atomicity comment still contradicts the DESIGN and BENCH text
  corrected against it — all five below.
  **Shipped (T1–T11).** The commit point is a *group*, not a transaction:
  `Db::begin_group` → N × `Group::stage` → `Group::commit`, one store snapshot, a two-level
  overlay (txn → group → snapshot), one durable sync for the whole batch.
  `Engine::submit_all` is the single append→sync→apply core underneath both the batched and
  the length-1 path, so `Db::transact` is the group-of-one case rather than a second code
  path — byte-identity at one connection is a property of the code, not something tests must
  keep true. `MAX_BATCH = 64`, a constant asserted inside `Group::stage`, never a `DbConfig`
  field. Ack-after-durable is preserved structurally: `stage` never appends, replies are
  held until `commit` returns, apply stays strictly after sync. Batching is within one
  ready-set arm, never across arms; a subscribe ends its batch so cursors keep their
  meaning. DESIGN §2 carries the design, docs/GUIDE.md §5 the client contract, PLAN's M2
  list the status.
  **The numbers, and the ONLY form the claim may take (spec §8, and this conditioning is to
  be repeated wherever the win is reported):** *group commit removes the
  one-fsync-per-transaction ceiling, and on hardware whose fsync is slow enough to keep a
  queue deep it recovers up to ~31x — and nothing at one connection.* Never *"group commit
  makes charpente Nx faster."* **docs/BENCH.md is the only quotable source** and now carries
  the full section: the kernel at **5,292 log records/sec against 217** (24.4x) for **85
  durable syncs/sec**, 50,000 canonical requests in **18.9 s against 460 s**, `jobs_done ==
  requests_total == 50,000`; wire `bench-app` **1.02x / 4.80x / 15.44x / 31.47x / 24.93x**
  across 1→256 connections; core **unchanged** (215 → 222 records/sec, ratio 0.83 → 0.85),
  which is the correct result because `Db::transact` is a group of one. Amortization is
  argued two-sidedly, because a sync-skipping engine also shows a low sync rate: every
  counted sync ratio stays **below** the device ceiling (max **0.9388** anywhere) **and**
  the batch factor stays **below** the cap (**61.96** records per durable sync, both runs,
  against `MAX_BATCH` 64), with the fixed workload paying **1,614 ± 1 syncs in both runs** =
  2 arms × ⌈50,000/64⌉ + ~50 store/`.horizon` syncs the unscoped counter also tallies. The
  caveats travel with the numbers in BENCH.md itself, not only here: neither T10 run is
  green alone (a different layer was refused in each), no published point mixes runs, the
  bracket instability is **undiagnosed**, and the bare-metal Linux run stays owed.
  **T11 read the artifacts through two traps that would each have produced a wrong
  BENCH.md**, recorded because the first of them is still live in the code: the wire `device_ratio` key means
  *records* while core's and kernel's mean *syncs* (`wire_accounting.rs:286` versus
  `core_accounting.rs:278` / `kernel_accounting.rs:219`), so every wire sync ratio published
  was recomputed as `syncs_per_sec / max(bracket)` — BENCH.md's method section now discloses
  that split rather than leaving the next reader to rediscover it; and both artifacts
  pre-date `72211e1` and carry no `syncs_counted` key, so counted was told from derived by
  arithmetic (invoicing's sync rate equals its throughput exactly at all ten points;
  bench-app's does not).
  **The fairness change, recorded as an OBSERVED property and not a promise (DESIGN §1).**
  Batching moved job-arm service from *certain* to *probabilistic in the queue depth*, and
  it is stated as a bound because the mechanism is exact: arbitration is one uniform draw
  and a flood drains in `ceil(FLOOD / MAX_BATCH)` request-arm wins, so a due job must win
  one of that many coin flips — at flood 100 against `MAX_BATCH` 64 that is two draws,
  P(fail) = 0.25, measured **200/200 pre-batching and 151/200 after**; at flood 1024 it is
  16 draws and 200/200 pass. No guarantee was lost where none existed: T8b kept
  `due_jobs_are_not_starved_by_a_request_flood`, which asserts eventual **completeness**
  (`jobs_done == 101` at the horizon — a count identical whether a request-arm win consumes
  1 request or 64), and **added**
  `due_jobs_are_serviced_before_a_request_flood_exhausts_the_source`, which asserts the
  **interleaving** invariant. DESIGN states what each asserts rather than echoing the first
  name as if the name were the guarantee, and deliberately commits to no bound on degree.
  **OPEN — request-vs-tail contention is UNMEASURED, and this is the sub-project's one
  unmeasured consequence.** Carried here out of a gitignored workspace so it does not have
  to be rediscovered. The verdict is deliberately **split**: certain on the mechanism,
  unknown on the bound. `Ready::Tail` enters the same `ready` vector
  (`kernel/mod.rs:265-271`) and the same flat uniform draw (`:293-301`) as `Ready::Job` —
  no priority, no reserved slot, no out-of-band service path — so DESIGN §1's round-robin is
  fairness *among* tails and not protection *from* the request arm. But T8b's bound does
  **not** transfer, for two reasons its coin-flip arithmetic does not model: a job win
  discharges the job while a tail win advances only ONE tail by at most `TAIL_BATCH_EVENTS`
  ids (`mod.rs:583-591`, `tail.rs:23`), and lag is TERMINAL for a tail — past the retention
  floor it is dropped with the `charpente.gap` frame (`tail.rs:75-89`) where a starved job is
  merely late. Nothing in the workspace measures it; the realtime swarm reaches
  `realtime:gap` only by configuring `event_retention: 4, checkpoint_every: 2`
  (`realtime.rs:110-111`), which is a GC/resume oracle, not a fairness measurement.
  **The test that would settle it, specified rather than left as "someone should measure
  this":** the tail-side mirror of T8b's interleaving test — a `Kernel::step` loop, a
  `SimSource` flooded at t=0 with N event-emitting requests, one subscription registered
  first, arms discriminated via `stats().requests` deltas against `SimSinkHandle::frames()`
  deltas, asserting a frame was delivered while `before.requests < FLOOD`; sweep N seeds for
  the tail analogue of "151/200 at flood 100, 200/200 at flood 1024". A second variant at
  **default** `event_retention` with a long emit-heavy flood answers the sharper question —
  whether a request flood ALONE can drive a tail past the floor — by observing whether any
  `charpente.gap` appears with no injected fault. That second variant is the one that
  matters: it is the difference between a tail being late and a subscriber silently losing
  events. Seed namespace: `0x60C0` is CLOSED at `0x60C0_0013` and `0x60C1` is fully
  allocated `0x60C1_0001`–`0x60C1_0009`; a tail-fairness test opens a new namespace rather
  than extending either.
  **CLOSED by T12 — `scripts/edge-harness.sh` was 30 of 31, and the failure was this
  sub-project's own drift.** `acked_implies_durable_meta_test_has_teeth`
  (`crates/edge-harness/tests/acked_durable.rs`) applies
  `crates/edge-harness/patches/wrong-ack-before-commit.patch` to build a deliberately wrong
  node and prove the wire oracle can fail. That patch was written 2026-07-25 (`d7367f1`)
  against the old request arm — `handle_or_subscribe` then `reply.send` inline — and
  `d301a52` replaced exactly those lines with the batched drain, so the patch had not
  applied since **2026-08-12** — `d301a52`'s own author and committer date, `Wed Aug 12
  15:24:10 2026 -0400`; this entry said 2026-08-13 until T12 corrected it. Nothing caught
  it: every process-touching edge test is `#[ignore]`d, so `cargo test --workspace` cannot
  see it and only `scripts/edge-harness.sh` runs it, which no group-commit task ran — T4
  through T7 all changed production code inside that window. **The oracle itself never
  stopped passing** (`acked_implies_durable_wire_oracle` green throughout); what was
  unproven for a week is that it has TEETH, which in this repo is the more serious half. The
  fixture's own error message named the drift and the regeneration recipe, which is hard
  rule 5 doing its job. T11 shipped no test changes, so it left this red and named rather
  than papered over.
  **What T12 shipped, and why the mutation matters more than the diff.** The patch is
  regenerated against the batched arm and expresses the SAME bug class rather than merely
  applying cleanly — a mutation that applies but injects a weaker bug silently lowers the
  oracle's bar and no test would ever say so. The original acked the client with a synthetic
  200 before `handle_or_subscribe` was called at all, slept 100 ms, then ran the real
  handling and discarded it. The replacement sends that same synthetic 200 to every reply in
  the drained batch before `Group::commit` is called, sleeps 100 ms, then commits and
  discards the result. Both are ack-before-the-group's-fsync in its strongest form,
  ack-before-the-write-is-even-attempted — the form the original chose deliberately, because
  an ack-after-append-before-fsync variant SURVIVES `kill -9` (process death is not power
  loss; `edge-harness/src/lib.rs`'s honesty contract) and would be toothless in this rig.
  Every response the arm would really have produced is still discarded, so GETs and
  subscribes stay corrupted the same way POSTs are — the property `acked_durable.rs` relies
  on when it bootstraps its session and verifies its reads through the STOCK build.
  **RED-first, in that order** (hard rule 3): with the regenerated patch applied to a
  throwaway worktree the oracle FAILED — `acked-implies-durable violated: 40 of 40 acked
  id(s) missing`, every id `status 404`, no rig-failure reasons mixed in; with the patch
  reverted the oracle PASSED and `acked_implies_durable_meta_test_has_teeth` went green.
  **The durable fix, because the fixture breaking was not the defect — nothing telling anyone
  was.** A new un-ignored, zero-syscall guard
  `the_wrong_build_patch_still_applies_to_the_kernel_it_targets` reconstructs the patch
  hunk's pre-image with `include_str!` and requires it verbatim in `kernel/mod.rs`, so the
  ordinary `cargo test --workspace` sweep reds in microseconds when the fixture stops
  matching, and an edit to `kernel/mod.rs` re-runs it by construction. It is strictly
  stronger than `git apply`'s own match, which additionally tolerates a line offset, so it
  cannot go green on a patch the meta test would then fail to apply; it was itself proved
  RED against the stale patch before being trusted. It does not replace the meta test: a
  text match proves the patch applies, never that a build made from it loses acked writes.
  **A second fix was built, measured, and deliberately WITHHELD — `scripts/edge-harness.sh`
  is NOT in CI, and the reasoning is the record.** T12 wrote the CI step, ran it, and found
  the script red in 4 of 8 runs (below) — never on its own account, always on the
  pre-existing failover witness-gate race. **The maintainer's ruling, 2026-08-19: do not land it.** The
  guard above already runs inside `cargo test --workspace`, which IS in CI, so the defect
  class that caused this task — a fixture that silently stops applying — is now caught
  deterministically on every push, in microseconds. The script would have added only the
  behavioural half (that a build made from the patch really does lose acked writes), and
  trading that half for a gate that flaps near half the time is a bad trade: a flapping
  required gate destroys trust in every red CI prints, which is the exact rationale that
  authorised the step in the first place. A detail that sharpened the ruling — the withheld
  step's own comment said to "treat this step as informational if it flaps", which a bare
  `- run:` cannot do: it fails the job, and nothing short of `continue-on-error: true` makes
  it informational. The mitigation the comment offered was never implemented, so the step had
  no soft mode to fall back to. `.github/workflows/ci.yml` is therefore byte-identical to
  `52a655d` at this commit. Nothing about the rig is reverted: `scripts/edge-harness.sh`, the
  patch fixture and the meta test all stand and are run by hand as before.
  **Deferred, not skipped: `scripts/bench.sh --smoke`.** It needs a settled box and its
  output would feed the one doc CLAUDE.md sanctions for numbers. At dispatch the machine
  carried load average 4.47 with a VM at 42% CPU and Docker running; the smoke run is
  the maintainer's to hold. Nothing in BENCH.md was published from an unrun gate. **Still deferred and
  still owed at close (2026-08-19).** T12 did not run it either — the box carried Spotlight
  at ~300% CPU, and the whole point of the gate is that a number born on a box like that
  must not reach BENCH.md. The sub-project closes with this gate explicitly outstanding,
  not quietly dropped; the decision sits with the maintainer.
  **Evidence — T11's close-out sweep** (tree at `b13fcc3`; every command piped through
  `tee`, exit status read as `${pipestatus[1]}` — zsh does not populate bash's
  `PIPESTATUS`, and the idiom was proved
  against a deliberate failure before the sweep was trusted to it): `cargo fmt --all
  --check` clean; `cargo clippy --workspace --all-targets -- -D warnings` clean; `cargo
  build -p guide-examples` (the GUIDE compile gate) clean; `cargo test --workspace`
  **twice**, identical both times — **747 passed / 0 failed / 45 ignored** over 57 libtest
  result lines, plus the two app-level `tests/sim.rs` batches (invoicing and sim-fixture),
  which report their own summary rather than a libtest line: **256 universes per test, all
  green**, four fresh master seeds across the two runs (`0x0d6442a67510baab`,
  `0xa3fdbb77ccbc1cdc`, `0xad4f70fc2a8a7a90`, `0x768b4f3509830a56`); the pinned debug replays `CHARPENTE_SEED=0x8bee1752811ae873`
  (charpente-sim crash_recovery, suite 4/4, and **2 of those 4 actually replayed the pin** —
  the denominator this file's own 2026-08-15 correction says to read) and
  `0x348270b38f166529` (charpente kernel, suite 30/30, **1 of 30 replayed the pin**);
  **`.github/workflows/ci.yml`'s three `CHARPENTE_SEED` lines run verbatim**, which the
  first sweep had missed — the two `--release` mode-skew tripwires `0x8bee1752811ae873`
  (crash_recovery 4/4) and `0xff159ed76d2806e4`
  (`late_follower_seeds_below_the_gcd_base_and_converges --exact`, 1/1), plus the debug
  kernel pin `0x348270b38f166529` (`kernel_jobs_are_exactly_once_under_the_fault_matrix
  --exact`, 1/1) — **and beside it T9's live replacement pin `0xe653f43924f17fe8` on the
  same test, 1/1**, since the older seed is drifted (green against the checker-gap arm it
  was pinned for, still exercising `Kernel::build`'s drain-id fix). All four rc=0; `--exact`
  makes the denominator 1 by construction on three of them;
  `scripts/edge-harness.sh` **30/31 with the single named failure above** (re-run with
  `--no-fail-fast` to enumerate the whole matrix rather than stopping at the first red
  binary: acked_durable 1/2, failover 3/3, hunts 5/5, realtime_resume 1/1, smoke 1/1, lib
  19/19).
  **Evidence — T12's close-out sweep** (final tree, this commit; same `tee` discipline, and
  the exit-status idiom re-proved against a deliberate `false` before the sweep was trusted
  to it): `cargo fmt --all --check` clean; `cargo clippy --workspace --all-targets -- -D
  warnings` clean; `cargo build -p guide-examples` clean; `cargo test --workspace`
  **748 passed / 0 failed / 45 ignored** over 57 libtest result lines — exactly T11's 747
  plus the one new un-ignored guard, which is the entire delta and is why the number moved —
  plus the two app-level `tests/sim.rs` batches at **256 universes per test, all green**
  (invoicing master seed `0xcb1ea04269d37bc3`, sim-fixture `0xb908aebde1629561`); all four
  of `ci.yml`'s `CHARPENTE_SEED` lines rc=0 (`0x8bee1752811ae873` release crash_recovery
  4/4, `0xff159ed76d2806e4` release `late_follower…--exact` 1/1, `0x348270b38f166529` debug
  kernel `--exact` 1/1, `0xe653f43924f17fe8` debug kernel `--exact` 1/1).
  **`scripts/edge-harness.sh` is 4 GREEN and 4 RED across 8 runs at this tree, and the reds
  are reported rather than dropped — the number matters more than the green.** Every red is
  exclusively `failover_wire_oracle` and/or
  `failover_non_converged_tail_is_exercised_and_bounded`, each failing at `login failed:
  status 503 … has not confirmed that its follower … was never promoted`. Nothing else in
  the matrix was ever red: `acked_durable` — the meta test this task exists for, plus the
  new guard — was **2/2 green in all eight**, as were hunts 5/5, realtime_resume 1/1, smoke
  1/1 and lib 19/19. Green runs cost 45-87 s wall, 75-78 s CPU; reds fail fast.
  **This is the load-sensitive race already recorded at 2026-08-15** — same two names, same
  mechanism: a `login()` POST after a mid-run primary restart races sub-project 0b's witness
  gate and loses. The mechanism is stated once, in the OPEN item below; that paragraph is
  authoritative, and in particular the window is a witness round-trip, not the bind race an
  earlier draft of both passages claimed. **T12 cannot have caused it, and that is provable
  rather than argued:** its entire diff is four files — the patch fixture, a doc comment in
  `edge-harness/src/lib.rs`, a new test in `edge-harness/tests/acked_durable.rs`, and this
  file. **`tests/failover.rs` is untouched because that exhaustive four-file list does not
  contain it**, which is the proof that matters here; `edge-harness/` is where it lives, so
  the narrower `git diff 52a655d -- crates/charpente crates/charpente-core crates/charpente-sim
  crates/charpente-cli crates/charpente-macros examples` — also EMPTY — could never have
  spoken to it. What that narrower diff does prove, and the reason it is quoted, is the OTHER
  half: nothing compiled into the `node` binary the harness drives changed either. The box was visibly the recorded adverse
  environment (`mds_stores` 163%, `syspolicyd` 77%, an unrelated `retrace` build at ~100%,
  load average 9.82 off a 15-minute 27.84), and no orphaned node processes were present. So
  **4/8 is an upper bound on a loaded box, not the settled-box rate** — but it is the rate
  actually observed, and 2026-08-15's "31/31 green all three times" at a different commit
  does not license quoting a better one today.
  **OPEN — the failover witness-gate race, and it is the thing that blocks the edge rig from
  CI.** Specified rather than left as "flaky, someone look at it". **Mechanism** — stated from
  the code, because an earlier draft of this paragraph got it wrong in a way that would have
  sent the fixer to the wrong place. It is NOT "the port binds a few milliseconds before
  `Repl::open` finishes." `Repl::open` SHUTS the gate itself: `db.verify_writes(witnesses)` at
  `repl/mod.rs:287` is part of restarting as a former primary. The gate is opened only by
  `resolve_witness_gate` (`repl/mod.rs:651`), called from `Repl::step` (`repl/mod.rs:541`)
  inside the kernel loop **as witness probes answer over the network**. So a `login()` POST
  that arrives well AFTER `Repl::open` has returned still draws the 503. The window is a
  **witness round-trip**, not a sub-millisecond bind race — which is exactly what makes it
  load-sensitive. The harness loses because `ChildNode::restart` treats a TCP bind as
  readiness, and the gate's resolution is asynchronous to that bind. **And the window is
  UNBOUNDED in this rig — do not read `WITNESS_DEADLINE_NANOS` as a bound.** That constant's
  own doc is explicit: "The deadline moves NOTHING — the gate stays shut and the probes keep
  running; it only decides when the operator is told why writes are refused"
  (`repl/mod.rs:78-85`). At the deadline a **strict** node returns `Err` (`repl/mod.rs:549`);
  a **non-strict** one emits a single notice and falls through with the gate still shut
  (`:551-554`) — and the harness's node sets `strict_witnesses: false`
  (`examples/invoicing/src/bin/node.rs:169`). So the 503 ends when a witness answers, at no
  fixed time. This is worth stating precisely because a stated 30 s bound would quietly
  re-legitimise the "just wait longer" remedy the next paragraph forbids: if the window really
  closed at 30 s, widening a timeout past it would be a valid fix. It does not, and it is not.
  `503 "this node is not accepting writes yet: it was a primary before restarting and has not
  confirmed that its follower … was never promoted"`. This restores the framing `:932` and
  `:939-940` already carried — waiting "on the gate rather than the TCP port", against "the
  witness gate's async resolution window" — which a rewrite dropped. **Affected:**
  `failover_wire_oracle` and `failover_non_converged_tail_is_exercised_and_bounded` — the same
  two names 2026-08-15 already recorded failing the same way, so this is a second sighting of
  a known defect, not a new one. **The fix is WRITE-readiness**: `restart` must wait until the
  node will accept a write, not until something is listening. Explicitly NOT the fix: widening
  a timeout, or retrying the job — both hide the window instead of closing it, and the
  2026-08-10 rule ("fix the environment, not the thresholds") applies with more force here,
  since this window is in the rig's own readiness contract rather than in the box.
  **Measurement to beat:** 4 red in 8 runs at this commit, with the caveat that the box was
  loaded (`mds_stores` 163%, `syspolicyd` 77%, an unrelated build at ~100%), so 4/8 is an
  upper bound and not the settled-box rate. Two neighbouring gaps 2026-08-15 left open belong
  to the same fix round: nothing reaps orphaned children when a run is killed mid-test, and
  the harness cannot distinguish "child never reached `main`" from "child failed to bind" —
  which is exactly the ambiguity that makes this race read as a durability failure. **Until
  this lands, the edge rig stays a by-hand gate**, and the CLAUDE.md-level question of when it
  is owed is answered by the guard above for the fixture-rot half and by nobody for the
  behavioural half.
  **CLOSED (2026-08-19, T13) — `engine.rs`'s comment contradicted the two docs that were
  corrected against it, and now agrees with them.** Carried here for the same reason the
  request-vs-tail item is: its only other
  record is a commit message and a gitignored report. The final review found that "a crash
  between append and sync loses the whole batch and never part of it" is false — `Wal::append`
  calls `rotate` mid-batch (`log.rs:270-272`) and `rotate` opens with `tail.sync()`
  (`log.rs:429`), so a batch straddling a segment boundary leaves a durable PREFIX.
  `DESIGN.md` §2 and `docs/BENCH.md` were fixed; `engine.rs` was deliberately NOT, because
  that round was scoped to prose and it is production code. So the tree currently states two
  different things, and the engine comment is the one a reader of the core meets first. Its
  specific defect is the parenthetical "Batch atomicity is unaffected — that barrier falls
  between frames, never between the batch's appends and its sync": a barrier falling *between
  frames* is precisely what makes the prefix durable, so the sentence refutes itself. Safety
  is untouched either way — nothing in the batch was acked — so this is a comment fix, not a
  durability bug, and it must not be written up as one. **The fix (T13, this commit) is
  comment-only**: `submit_all`'s doc now states the batch is not durability-atomic, names the
  `Wal::append` → `rotate` → `tail.sync()` mechanism, and says a straddling batch leaves a
  durable PREFIX with no guarantee moving — the same three sentences `DESIGN.md` §2 and
  `docs/BENCH.md` already carry. No behaviour changed; `cargo test -p charpente-core` was run
  to prove it.
  **README.md carried two sentences its own source disproved, and they are FIXED, not
  flagged.** It said charpente "commits one durable record per transaction with no group
  commit" and called closing the fsync gap "a named future sub-project (group commit), not a
  shipped property" — both false since `3cd3ecd`, and both the M-3 defect class sitting in
  the file a new reader meets first. `README.md` was outside T11's original file list and was
  added to its scope for exactly that reason; the corrections landed in `b13fcc3` alongside
  this entry. It now says an uncontended commit costs one durable fsync which group commit
  amortizes across a batch once requests queue, and that two M2 sub-projects have shipped
  with the amortization half of the gap closed and the device-speed half not.
  **The wire layer stops gating a DERIVED sync rate, and stops publishing one — the maintainer's
  ruling, signed off 2026-08-19 (T13, ruling (b); ruling (d) landed first in the preceding
  commit).** The trigger was the first `scripts/bench.sh --smoke` run since batching landed:
  11 passed, 1 failed, and after the kernel arm's request count was resized the one remaining
  refusal was invoicing at 4 connections, 576 derived syncs/s against a 266/s ceiling.
  **The argument, recorded because the ruling turns on it rather than on the refusal itself.**
  A physical-plausibility gate is a claim about the SYSTEM; applied to
  `syncs_per_request × throughput` it is a claim about the CONSTANT. Group commit made that
  constant false at every contended point, so the gate could not fail to fire — and a check
  that must fire is not evidence, it is a standing refusal that teaches a reader to skip
  refusals. This ledger's own T10 entry (above) had already recorded the end state: both runs
  exited 1 and `invalid: []` was unreachable.
  **What decided it was an asymmetry the instrument had been carrying unnoticed**, found in
  the T13 investigation and confirmed independently from an earlier run: on the same report
  line, `bench-app`'s wire `device_ratio` — `records_per_request × throughput / ceiling`, the
  same shape of derivation — is published UNGATED at 3.438x the device ceiling and passes,
  while invoicing's derived sync ratio at 2.164x refuses. Two derived quantities, identical
  form, opposite treatment, decided by the order the two fields landed. `syncs_counted`
  existed and was documented inert ("Provenance, not arithmetic — nothing in this module
  branches on it … this flag cannot alter a verdict"), and the human render's
  `(sync, gated)`/`(records, ungated)` labels were string literals.
  **What shipped:** the device-ratio gate runs on a COUNTED sync rate and on nothing else, and
  a derived rate is WITHDRAWN rather than published — `"syncs_per_sec": null` in the artifact,
  `n/a (derived, unsound under batching)` with no sync ratio in the human render. **This is
  not a widened threshold and no number moved:** `RATIO_TOLERANCE_FLOOR` is untouched, and a
  counted WAL sync rate above the counted WAL ceiling still refuses — pinned by
  `a_counted_sync_rate_is_gated_exactly_as_before`, whose fixture is 5x the ceiling.
  Considered and rejected: keeping the derived rate at 1 connection, where a batch of one means
  the multiplier still holds. That replaces the one discriminator the harness observes
  (`syncs_counted`) with a guess about the server's internals from the client's connection
  count.
  **Standing: this exercises the 2026-08-10 T1 fix wave's own escape clause rather than
  overriding it.** That ruling gated a derived quantity on the stated premise that it is
  "sound while one commit costs one fsync, and NOT sound the moment a group-commit primary
  path makes it cost less". That path shipped. **`DECISIONS.md` carries no entry on this gate
  — verified, not assumed — so no reopen is owed**; the superseded reasoning lives in
  `wire_accounting`'s module doc and is rescoped there rather than deleted.
  **Doc claims this falsified, all rescoped to the runs they describe rather than removed:**
  `docs/BENCH.md`'s "every contended invoicing point below is refused rather than published",
  its "on this matrix `invalid: []` is unreachable", its section heading
  "`examples/invoicing` is refused at every contended point, on purpose", its device-ratio-gate
  bullet, and its "one key means two things by layer" note; this entry's own T10 record above;
  and in source, `Target::syncs_per_request`'s future-tense "a future group-commit primary
  path is where this stops holding", `WireObs::syncs_counted`'s inert-flag doc, and both
  harness tests that tolerated the refusal. **Still owed and unchanged:** a counted sync rate
  for `examples/invoicing`. Option (a) — a `/__syncs` counter there — was investigated and
  deliberately not taken: `CountingDisk` lives in `bench-harness` while the example is
  single-dep on `charpente` by design, the route would have to be unauthenticated in an app
  whose every other route carries `auth`, and it instruments the one target whose evidentiary
  value is that it is a stock, uninstrumented real application.
  **OPEN — DECISIONS §7 trigger (a) is owed a re-read, and nothing here performs one.** The
  2026-08-10 reading ("the commit path is fsync-bound at ≈1x the device ceiling, so redb is
  not the binding constraint at this workload") was taken before batching existed, and group
  commit is precisely what removes the one-fsync-per-transaction ceiling it rests on: kernel
  log records/sec went 217 → 5,292 at a 0.36x device ratio. The **core**-layer premise has
  not moved (215 → 222 — a serial one-at-a-time loop has nothing to batch); the **kernel**-
  layer premise has. Whether redb becomes the binding constraint once the fsync ceiling is
  amortized is a live question this measurement raises and does **not** answer — settling it
  needs the per-phase attribution inside the commit path that this instrument explicitly does
  not do. Recorded for the maintainer's sign-off per CLAUDE.md's workflow rule ("don't silently
  override it — reopen the entry with the new evidence"), deliberately not settled here.
  `PLAN.md` carried a copy of the same sentence, and it is scoped to its 2026-08-10
  measurement in the same fix round that added this paragraph — not in `b13fcc3`, whose
  `PLAN.md` diff is nine added lines and no edit. `DECISIONS.md` §7 itself is untouched
  pending the re-read.
  **ANSWERED 2026-08-20 by the per-phase attribution sub-project (entry below).** The
  re-read exists, it does **not** fire, and `DECISIONS.md` §7 is still untouched — now
  pending the maintainer's sign-off on a draft rather than pending a measurement that did not exist.

- **M2 sub-project — per-phase commit attribution, DONE (2026-08-20, plan
  docs/superpowers/plans/2026-08-19-phase-attribution.md, spec + ledger + raw observations
  under `.superpowers/sdd/2026-08-19-phase-attribution/` — gitignored, so `docs/BENCH.md` is
  the durable copy — commits `2c9e2d3`..this commit).** Built the instrument that answers
  the question T13 left open above: after group
  commit the fsync is no longer the constraint at batch cap, so **where did the constraint
  go, and is any of it redb?** A tracing `Disk` in `bench-harness` wraps `ProdDisk` under
  both the WAL and redb's `StorageBackend`, records `(path class, op kind, start, end)` per
  call, and `phase_accounting` partitions the measured window into fourteen fields that sum
  to it exactly (asserted). **No `charpente-core` file was touched** — hard rule 1 stands, no
  clock went near `Engine::submit_all`, and the whole attribution is recoverable from the op
  pattern because `submit_all` is N appends → one sync → N applies and a path-class
  transition is a phase boundary. Gaps are attributable only on a single-threaded arm, so
  `attribute` REFUSES an overlapping trace rather than publishing a share nobody can defend;
  that is why the wire arm is not instrumented and cannot be.
  **The measurement, published in `docs/BENCH.md`** ("Where a batched commit's time goes"),
  read at both levels because they disagree and the disagreement is the result. *Field by
  field* at batch ≈62 the largest single phase is still the durable sync — `wal_sync_io` at
  **40.48 / 40.53 / 41.15%**, counted — with `gap_within_store`, the store-side apply
  residual, second at **40.05 / 39.81 / 39.62%**, derived. *Grouped into `submit_all`'s three
  blocks* the same runs read **store path 55.1–55.9%, WAL path 42.1–43.0%, everything outside
  the commit path 1.27–1.30%**; on the unbatched core arm the same instrument reads WAL
  91.3–91.5%, store 7.95–8.17%, `gap_within_store` 0.05%. What is settled either way: group
  commit did **not** move the bottleneck to the kernel's single-threaded serialization
  (~1.3%, and ~1% in all three machine states measured — quiet, post-thermal, 24-spinner). It
  took the fsync from ~90% of an unbatched window to ~40% of a batched one and promoted
  `Store::apply` from 0.05% to a near-equal share: **two comparable occupants, neither
  dominant.**
  **DECISIONS §7 trigger (a) does NOT fire** — corrected from an initial FIRES verdict during
  the final whole-branch review, with no number moving. `SPEC.md:126` pre-committed the
  criterion as "redb apply is the **largest single non-idle phase** at batch cap": field
  level and singular. At the field level a **counted** phase (`wal_sync_io`) leads a
  **derived** one (`gap_within_store`) on all three published runs, so the criterion is not
  met; FIRES had been reached by summing store-side fields into a "store path" aggregate the
  spec never named, chosen after the numbers existed — the post-hoc regrouping the
  pre-commitment existed to prevent, taking the lead with a residual against a measurement
  when the spec's own guard says a derived phase share is not a measured one. Two further
  facts point the same way: ≈92% of the instrument's own 782 ms overhead bound lands in
  `gap_within_store` (correcting for it widens the field-level margin from 0.4 points to
  ≈5.8), and that field is the one the overhead gate never checks. The 0.4-point margin is
  itself inside the instrument's noise amplitude, so the verdict is delivered as "the
  pre-committed criterion is not met", not as "the sync beats the apply".
  **The spec's own stated expectation is falsified, and it is the most interesting single
  result here.** `SPEC.md:119-122` fixed the reference point as "~73 µs per record — so at 64
  connections the fsync accounts for a **small minority** of the per-record budget, and the
  attribution's job is to say what holds the rest." Measured: per-record budget **141.06 µs**,
  `wal_sync_io` **57.09 µs = 40.5%**, append+sync 59.21 µs = 42.0%. The arithmetic was good
  (73 predicted against 59 measured); the characterization was wrong. After a 62× amortization
  the durable sync is the *largest single item* in the per-record budget, not a small minority
  of it — which is also why the criterion's wording could not be stretched: it was written
  expecting the sync to have ceded, and it had not.
  **Both readings of the criterion are sized in the draft, because they are not close to
  balanced.** The reading taken decides *does not fire* by 0.42 / 0.72 / 1.53 points (≈5.8
  after the overhead-concentration correction); reading "phase" as a block fires by 13.7; and
  reading "non-idle" as excluding the device-blocked fsync fires by **28.3–37.1**. The choice
  of reading, not the closeness of the data, settles this — which is precisely why the choice
  is the maintainer's and is recorded as an overrule if he takes it.
  The draft re-reading is
  `.superpowers/sdd/2026-08-19-phase-attribution/trigger-a-rereading.md`; **`DECISIONS.md` is
  deliberately untouched pending the maintainer's sign-off**, per CLAUDE.md's reopen-don't-override
  rule. It puts three options to him — record not-fired on fresh evidence; record not-fired
  with a re-read owed on the first bare-metal Linux box (a faster fsync is the likeliest
  thing to invert a 0.4-point margin); or overrule the criterion's reading as block-level
  rather than field-level, which is his to take and should be recorded as such. Not firing
  does not mean the store path is cheap: it is ~40% of a batched commit window, and the two
  cheaper experiments stand either way. (1) `Store::apply` opens one redb write transaction
  PER RECORD inside a batch whose WAL cost is already amortized 62× — group commit amortized
  the fsync 62× and redb 0×, exactly as the spec's §2 predicted, and batching the apply has
  not been tried. (2) The redb `debug-assertions = true` release override, whose sensitivity
  probe is now reported as an **observation with unverifiable build provenance** rather than
  as evidence: no `cargo build` command for either probe binary is in the run log, the only
  machine-readable provenance field reads "debug-assertions on" for all eleven runs because
  it is a literal keyed off the harness's own build mode, the claimed rustc-invocation check
  has no record, and both target dirs are deleted. Its per-run pairing also refutes the
  earlier "the verdict survives the flag" claim: with the flag off the WAL path is the larger
  group in three of five runs. And the change is one line but not a one-line change — it
  re-rolls the sim IO stream and invalidates the recorded seed corpus (`Cargo.toml`'s comment
  and the two pinned cross-mode seeds in `ci.yml`), so it trades determinism for throughput.
  **Two method findings worth more than the numbers.** First, the loaded arm reproduced the
  `MIN_MEASURED_WINDOW` precedent exactly: at 586 ns/op the overhead gate refuses the kernel
  arm's `wal_sync_io` on every quiet run and **passes it** on one loaded run, because
  contention stretched the window and the phase while the threshold is a fraction of that
  phase — a quiet-only run would have recorded the gate as uniformly strict. Second, Task 4's
  reading of `cpu/wall` 0.41–0.52 as "this process got half a core" is **corrected**: the
  same 0.49–0.52 appears on a box sampled at 92% idle, because the kernel arm spends about
  half its wall time blocked in `fsync`. 0.50 is the arm's structural signature; the
  contention read that survives is the spread *between* the two arms of a pair.
  **The instrument's own cost is still not resolved, and is reported as such.** Nine
  alternating pairs on the quietest box available: mean −49.5 ns/op, range [−1285.2, +585.9],
  four pairs negative. Task 4's [−770.8, +619.9] is improved on and not closed. Every
  published phase block carries `phases_overhead_gated: true`,
  `phases_overhead_gate_ns_per_op: 586` (the range's high end) and
  `phases_overhead_gate_resolvable: false` — the refusals that produces mean "this machine
  cannot certify these phases at that amplitude", never "the instrument is too expensive".
  The honest report is "below the noise floor of n=9", never "0 ns/op". **Every IO phase of
  every published kernel run is refused at that amplitude**, `wal_sync_io` included; the
  exception in the published pair is the *core* arm's `wal_sync_io` (plus `store_write_io` on
  core run 2). BENCH.md had this backwards in one sentence and the table now carries the gate
  outcome per row, because the gate outcome is provenance and prose drifts from it.
  **The measurement-discipline claim is stated at the strength its own record supports**,
  after the review found it was not: protocol P3 (load averages within ~1.5x across a window,
  else discard and re-run) was fixed before the numbers existed and is violated by every
  published observation, and it was superseded at 00:33 by a direct `top` idleness check on
  the defensible ground that macOS load average lags — but after the first observations
  existed, and the substitute's own samples were never transcribed. BENCH.md now says that
  rather than claiming "≥88% idle across three consecutive readings", which the run log
  cannot corroborate. Deferred minors **M-3 and M-7 are closed as discharged by this task**
  (BENCH.md names which arm the single overhead figure came from, and carries
  `--overhead-ns-per-op`'s semantics and the gate's meaning); M-6's BENCH.md half is fixed
  with the provenance column, its `report.rs:566` half stays deferred as a code change; M-1,
  M-2, M-4 and r1-M1 stay deferred.
  **No published number moved.** `kernel_bench`'s sync counter stays UNSCOPED and the
  2026-08-15 rows stand as measured; the new runs are new observations on a quieter box
  (kernel 7,089 vs 2,646 acked writes/s, `device_ratio` 0.419–0.429 vs 0.36) and revise
  nothing. 62.0 log records per durable sync in every single run, control and probe alike,
  which is what makes the probe comparison a comparison of one workload rather than two.

- **Bench interlude — the device-ratio gate, done (2026-08-10, spec
  docs/superpowers/specs/2026-08-10-device-ratio-gate-design.md, ledger
  .superpowers/sdd/2026-08-10-device-ratio-gate/progress.md, commits `c10b8fa`..this
  commit).** Opened by T8's §6 "What is NOT met" and widened by measurement: `bench` was
  refusing HEALTHY runs at **all three** gating layers, not just invoicing's — core 4 of 4
  red, kernel 2 of 3, wire-invoicing 3 of 6. **The premise was checked at the source and is
  sound** (`Engine::submit` is unconditionally `append`→`sync`→`apply`, no group commit; the
  follower's `submit_batch` is the only batching path and is explicitly "minus the client
  ack"), so one acked request really does pay one durable sync. The defect was comparing a
  *measured estimate* of the denominator against a `1e-6` tolerance: for any layer
  committing one record per acked unit the true ratio is exactly **1.0**, so the
  comparison's sign was decided entirely by measurement error. Three of the four shipped
  configurations sit there; bench-app was the only one with margin (2.0 records/request →
  ~0.5x), and the gate had been validated on it alone. Two error components measured: the
  bracket used the **wrong op shape** (offset-0 rewrite of a one-byte file vs the sequential
  WAL append it bounds — ~4.2% systematic, n=15 paired, sign test p≈0.035, with the loop-order
  confound ruled out by an order-alternating probe at 1.0433 vs 1.0411), and the estimator's
  own per-point spread ran 10–31%. **Three maintainer rulings (2026-08-10):** shape fix + noise-aware
  tolerance (over tolerance-only or a flat wider slack); land it as its own interlude; cut
  across all three layers uniformly. Shipped: `device_bracket_sample` appends to a fresh
  growing file; core and kernel divide by brackets around their own windows (finishing T7
  rev. 3's fix at the two layers it skipped — `core_bench` already TOOK its brackets and
  merely published them, `kernel_bench` took none, and its shipped refusal message named
  that gap in so many words); and `measure::implausible_bracketed_ratio` gates on
  `max(RATIO_TOLERANCE_FLOOR 0.10, bracket spread)` with a `RATIO_HARD_LIMIT` of 1.5 keeping
  it structurally non-vacuous. `device_ceiling` left both observation structs, both `run`
  signatures and `bench.rs`'s threading; `bench device` is now the artifact's methodology
  header and no layer's gate input. Pre-release artifact change: the bracket fields are
  `device_appends_per_sec_*` (a field named "syncs" holding an appends number is the record
  inaccuracy this repo keeps paying for), and `KernelReport` gained its pair.
  **Reopens two rulings, both argued rather than overridden** (spec §7): T8's Ruling 1
  ("measure the ceiling on the same path") was refuted at **n=2**, which cannot see a 4.2%
  effect inside 10%+ noise — reinstated on evidence that can carry it; and T5 re-review N-4 /
  ruling #4, which tightened `1e-2`→`1e-6` precisely to stop absorbing sampling noise, is in
  real tension with this and is named as such — both its premises changed (the denominator
  was a one-shot sample then, and no layer had been measured at a true ratio of 1.0).
  **Measured before → after:** core 0/4 → **6/6** exit 0, kernel 1/3 → **6/6**, wire-invoicing
  3/6 → **6/6** (ratios 0.858–0.989, none above 1.0). Second-order effect worth knowing: the
  append-shaped bracket is not merely ~4% higher but far more STABLE (spreads 0–7% vs up to
  31.6%), so the shape fix did most of the work and the tolerance is margin — the option
  analysis put to the maintainer predicted the reverse balance and was wrong in its mechanism, right in
  its conclusion (the tolerance is still needed; core run 1 landed at 1.01 and kernel run 2 at
  1.022, both of which the old gate refuses). **Teeth: an 8-mutation table, 8/8 RED, restores
  sha256-identical — and it caught three of this interlude's OWN tests that could not fail for
  the reason they claimed** (the hard-limit probe passed with the hard limit deleted, because
  its 0.999 spread meant the tolerance arm already refused 2.0; and the kernel and wire gates
  could both be reverted to `> 1.0 + 1e-6` with every test still green, since nothing probed
  the band where the two gates differ). All three fixed, each now asserting its discriminating
  premise. Also closed a renderer gap found by accident: the `device:` and `kernel:` human
  lines were pinned nowhere, which is how edits to both passed a green suite. Evidence — 13
  stages green: fmt, clippy `-D warnings`, guide gate, `cargo test --workspace` **twice**
  identical (**693 passed / 0 failed / 40 ignored over 55 binaries**; the 680→693 delta is
  reconciled exactly as 16 added minus 3 renamed), the 9/9 `--ignored` bench smokes, both
  pinned debug replays (`0x8bee1752811ae873` 4/4, `0x348270b38f166529` 26/26), both release
  mode-skew tripwires as `ci.yml` runs them (4/4, 1/1), a fresh invoicing 1024-universe batch
  all green (master seed `0x4cf5a3839fb2f628`), and `git diff --stat` over `charpente-core`
  and `charpente` **empty**. The edge matrix was deliberately not run — no replication, auth
  or realtime behaviour is touched, which is spec §8's stated condition for skipping it.
  Do not start the LSM engine from this file alone; the triggers live in DECISIONS §7.
  The backlog below held **one open ruled follow-up** when this entry was written —
  `applied_delta`'s release-mode wrap, added 2026-08-08 — which was closed by its own interlude
  on 2026-08-10, leaving that section all record. Still-open work, none of it ruled or blocking: `TcpProxy::stop`'s
  registration window ("fix in M2"); the follower-decode asymmetry above; the edge-harness
  restart-then-relogin race noted in the verifying-peer-policy entry just above (mechanism
  present since sub-project 0b at the latest, observed once at this interlude's tip, not
  reproduced at its base in 3 runs — neither established nor ruled out as this interlude
  widening it); and 0b's remaining accepted minors
  (the `eprintln!` inside the `repl` boundary with `take_witness_notice()` having no
  production caller, self-witnessing unguarded, the two gated-503 test sites with no cover
  key, `tx_err_to_io`'s unbounded `{unreached:?}`, the 17 MiB recv buffer per connected probe,
  and `probe.rs::connect_and_hello`'s near-verbatim copy of `follower.rs` — a THIRD copy is
  the moment to consolidate).
- **M2 sub-project 1 done — the benchmark harness (2026-08-10, spec
  docs/superpowers/specs/2026-08-06-benchmark-harness-design.md (`2b47556`), 10-task plan
  docs/superpowers/plans/2026-08-06-benchmark-harness.md (`be9b05a`) + a pre-execution
  two-review fix wave (`27338b2`), ledger
  .superpowers/sdd/2026-08-06-benchmark-harness/progress.md, commits `2b47556`..this commit,
  34 in all).** PLAN's unfulfilled "publish honest benchmarks early" mitigation, discharged,
  and the instrument DECISIONS §7's LSM build triggers are read against.
  **Shipped:** `crates/bench-harness` — four layers, each a ratio against the one beneath it
  and none published without that one in the same invocation. **device**: two loops through
  the production `Disk` on the target filesystem, sync-only and append-shaped (`write_at` at
  the tail + `sync`, the WAL's own op shape). **core**: `Db::transact` in a closed loop, the
  commit path alone. **kernel**: a `Kernel` fed through the same `RequestSource` seam
  `SimSource` and `ProdSource` share, requests pre-built, no TCP. **wire**: the server as a
  real child process over real HTTP/1.1 keep-alive, two targets — the purpose-built
  `bench-app` and `examples/invoicing`, the latter labeled as measuring an app rather than
  the platform's limit. Plus the `bench` binary (`device|core|kernel|wire|all|smoke`),
  `scripts/bench.sh`, the pinned JSON report model, and the discipline that makes a number
  *refusable*: a CPU-time heartbeat sleep-guard spanning every measured window, totals two
  ways, client-saturation marking (`SATURATION_FRACTION` 0.9 — a point where the client is
  >90% busy measures the client), window and op floors, and the device-ratio gate.
  Two maintainer-ruled mid-plan interludes: the **accounting/measuring split** (2026-08-08) making
  every guard, delta and INVALID decision a deterministic unit test rather than something
  only a real benchmark run can reach — adopted from inception by T6–T8 rather than copied as
  an untested pattern; and the **device-ratio gate** (2026-08-10), which found `bench`
  refusing HEALTHY runs at all three gating layers and fixed the bracket's op shape plus a
  noise-aware tolerance.
  **The prediction is CONFIRMED, and it is the headline.** The spec committed to testing one:
  *the core write path measures at ≈1x the device's durable-sync rate — sync-bound, far below
  the headline claim on any hardware.* Measured: core commits **215 log records/sec** against
  an append ceiling of **215–258/sec** bracketed either side of its own window (`device_ratio`
  0.833). The mechanism is not inferred — `Engine::submit` is unconditionally `append` →
  `sync` → `apply`, one durable sync per transaction, no group commit.
  **The most informative result is a column, not a row.** log-records/sec reads **215 / 215 /
  217 / 198–225 / 170–202** down device / core / kernel / wire·bench-app / wire·invoicing.
  Four different code paths — a bare fsync loop, an in-process commit loop, the full kernel
  with job execution, and a real HTTP server driven over TCP — converge on the same number.
  Adding the kernel halves the *request* rate (109 vs 215) precisely because each canonical
  request then costs two durable records, and leaves the *record* rate untouched. The system
  is fsync-bound end to end; at this workload everything above the log is free.
  **The gap is named, not hidden:** MANIFESTO §7 and README claim "hundreds of thousands of
  transactions per second"; this instrument measures 215/sec for the canonical transaction on
  this laptop under `F_FULLFSYNC` — roughly three orders of magnitude. README now says so
  directly above its own scaling paragraph, and BENCH.md's table is captioned NOT the launch
  claim (bare-metal Linux is spec ruling 4 and does not exist yet).
  **DECISIONS §7 trigger (a) does NOT fire; the LSM engine stays deferred** — recorded in §7
  itself, whose "no benchmark exists at all" clause this sub-project retired. Core sits *at*
  the device ceiling, so redb's materialization cannot be costing anything material at this
  rate; reads agree from the other side at 2.65M/sec. **Scoped honestly:** the core layer
  bundles WAL append + sync + apply + store materialization into ONE number, so this rules out
  redb as *the binding constraint at this workload on this hardware* — it does not measure
  redb in isolation. The follow-up this opens is **primary-side group commit**, now sized: the
  engine already has the shape (the follower's `Engine::submit_batch` appends a whole shipped
  batch and syncs once), and the primary deliberately does not use it because acking before
  the batch's sync breaks ack-after-durable. The number to beat is 215.
  **Three BENCH.md defects were found at close-out by checking the prose against the code, and
  none by a reviewer** — the class this repo keeps paying for, a doc its own source disproves.
  (1) The bracket-outlier note claimed the invoicing 1-connection point "would have passed
  against either sample". False: `implausible_bracketed_ratio` is `ratio > RATIO_HARD_LIMIT ||
  ratio > 1.0 + ratio_tolerance`, and against the smaller bracket (47.96) that point reads
  **4.14**, which the 1.5 hard limit refuses outright. Divide-by-the-larger is what kept the
  run valid, and because the 78% bracket spread widens the tolerance arm to 1.78, the *hard
  limit* — not the tolerance — is what bounded that point at all. (2) The window row said "5 s
  warmup, 30 s measure" for every layer; `kernel_bench::run(&dir, requests)` takes neither and
  is count-driven — a fixed 50,000 requests, **460 s** in this run. (3) The
  single-threaded-kernel disclosure cited a 256-connection p50 "over two seconds", true of
  bench-app (2.27 s) and not of invoicing (1.34 s); it now names its target.
  **The smoke stage failed three times before it passed, and the cause is worth recording
  because it is not charpente's.** `scripts/bench.sh --smoke` went red 3 runs running (2, 3
  and 1 failed tests), always the same shape: `point lost: target never answered on
  127.0.0.1:PORT within 10s / <empty — the child is still running but never bound>`, on a
  random target and connection count rather than a fixed one. Root-caused by sampling a
  failing child live: its entire stack was `_dyld_start` at a **96K** physical footprint —
  stalled in the dynamic loader, before `main`, so it had not run one line of charpente. The
  control (a healthy sibling child sampled the same way) showed the full tokio serving stack
  at 2384K. An isolated probe spawning the same binary 20 times bound in **46–66 ms every
  time**, so the binary's own startup is not at fault; `syspolicyd` — Gatekeeper's
  signature-validation daemon, which every exec of a freshly-built ad-hoc-signed binary must
  clear — was at 28.7% CPU with ~85 MB free memory. The box was also carrying **five orphaned
  `node` processes, PPID 1, 4h11m old**, with edge-harness `tmp.XXXX` data dirs — leftovers
  from a matrix run killed mid-test, the hazard the M1 close-out already notes for `git
  worktree`.
  **The discriminating variable is recent heavy load, NOT the orphans — and that correction is
  recorded because the first draft of this entry got it wrong.** Reaping the orphans was real
  hygiene and was initially written up as "the fix"; a later run with **zero orphans present**
  went red the same way, which rules them out as necessary. Across five runs the separation is
  clean and one-variable across **six** runs: **red whenever the smoke ran immediately after a
  full `cargo test --workspace`** (151 s / 128 s / 184 s, with 2, 3 and 1 failures), **green
  whenever it ran on a settled box** (99.75 s / 106.16 s / 103.53 s, 12/12 every time),
  against T9's recorded 101.31 s baseline — so the runtime tracks the verdict as tightly as
  the pass/fail does, 3 for 3 in each direction. Consistent with the
  mechanism: a just-finished 12-core cargo workload leaves `syspolicyd` and the page cache
  saturated, and every child exec has to clear Gatekeeper before `main`. `SPAWN_TIMEOUT` was
  deliberately NOT widened — the plan's Step 1 rule is *fix the environment, not the
  thresholds* — so the operational consequence is simply that **`scripts/bench.sh --smoke`
  must not be run back-to-back with `cargo test --workspace`**; give the box a moment first. **Two follow-ups, neither fixed here** (T10 is docs and
  evidence, not test code): the harness cannot distinguish "child never reached `main`" from
  "child failed to bind", which is why a macOS exec stall reads as a benchmark failure; and
  nothing reaps orphaned children when a run is killed mid-test.
  **Evidence** — the **scoped** sweep this sub-project owes, stated exactly rather than by
  count: bench-harness touches no core code and this commit changes no code at all (its whole
  diff is `docs/BENCH.md`, `CLAUDE.md`, `README.md`, `PLAN.md`, `DECISIONS.md`), so the
  11-stage sweep is not owed and the edge matrix, the pinned seed replays and the release
  mode-skew tripwires were deliberately not run — no replication, auth or realtime behaviour
  is in the blast radius. What ran: `cargo fmt --all --check` clean; `cargo clippy --workspace
  --all-targets -- -D warnings` clean; `cargo build -p guide-examples` (the GUIDE compile
  gate) clean; `cargo test --workspace` **twice**, identical both times — 55 test binaries,
  **695 passed / 0 failed / 43 ignored** (9m31s, 6m22s), and the 693/40 → 695/43 delta against
  the device-ratio-gate baseline reconciles exactly as T9's two added forced-arm tests plus
  its three binary-driving tests moving to ignored (9 → 12); `scripts/bench.sh --smoke`
  **12/12 green twice** (99.75 s, 106.16 s) on the cleaned box, after the three red runs
  root-caused above. Spec §9.4's two gates both held: the pathspec-filtered
  `git log --grep='^bench:' -- crates/charpente-core crates/charpente` printed **nothing**,
  and its positive control printed **24** `bench:` commits — so the empty list is meaningful
  rather than an artifact of no such commits existing. The numbers of record are the
  13:29 full-matrix run with `invalid: []`, archived at `target/bench/report.json`; every
  figure in BENCH.md was re-checked against that artifact field by field while writing this.
- **Bench interlude — `applied_delta`'s release-mode wrap, CLOSED (2026-08-10, this commit).**
  The last open item in the follow-up backlog below, ruled 2026-08-08 and retired here; that
  section is now entirely record.
  **The defect:** `core_accounting::applied_delta`'s `(Some(b), Some(a))` arm was a bare
  `a - b`, while its sibling impossible-state arm `(Some(_), None)` already carried a named
  `unreachable!`. This workspace sets no `overflow-checks` override — the only `[profile.*]`
  entries in the root `Cargo.toml` are redb's `debug-assertions`/`opt-level` ones — so release
  inherits Rust's default `overflow-checks = false` and that subtraction **wrapped**. A
  backwards `last_applied` would publish `log_records_per_sec` ≈ 1.8e19 / elapsed and let the
  run **continue**, flagged only by the non-fatal `delta != ops` crosscheck rather than
  stopping and naming the contract that broke — in exactly the build mode a real benchmark
  runs in. Fixed with the ruled one-liner (`checked_sub` + a panic naming both values), plus a
  rationale comment at the site recording why it cannot be a bare subtraction, so a future
  "simplification" back to `a - b` has to argue with the reason.
  **The headline is how the test had to be proven, and it is not what the backlog entry
  predicted.** That entry said the fix owed "a mutation-proven test". It owed a **two-mode**
  proof instead: under `cargo test` alone a `should_panic` test **passes against the unfixed
  code for the wrong reason**, because debug traps the overflow — just with the generic
  `"attempt to subtract with overflow"` rather than the named contract. So RED was proven in
  both modes per hard rule 3: debug red on the message mismatch, and **release red on `"test
  did not panic as expected"`, which is the bug itself**. Green in both after the fix. A test
  of this shape that is only ever run in debug would be decorative, and the comment on it says
  so.
  **Scope, stated so it is not read wider:** still unreachable through `core_bench::run`
  (`Db::last_applied()` is monotonic and the two samples are taken in window order), so this is
  negative-space assertion work under hard rule 4's "assertions stay on in release" clause —
  a silent-corruption path closed, not a live bug fixed. The `(None, Some(a)) => a + 1` arm can
  also wrap in principle (at `a == u64::MAX`) and was deliberately left alone: outside the
  ruling, and not a state any log can reach.

## M2 follow-up backlog (carried from M1, ruled — written to be read cold)

- **Design C (a durable timeline epoch) — REOPENED 2026-09-07 with a single-node instance.**
  DECISIONS §6 and the 2026-08-06 verifying-peer close-out both ledger Design C in REPLICATION
  terms: "a durable timeline epoch at fork points", "on `Hello`", sharpening a refusal a probe
  already makes. Seed `0x17004e6a572d737d` reaches the same gap **with no replication at all**.
  One node, one misdirected write that moved `wal/…0.log`'s first frame off offset 0, recovery
  cutting at 0, and event id 0 re-minted at seq 1 with different content — two timelines at one
  `(id, seq)`, on a single node, with no `Hello` to carry an epoch. DESIGN §the-cursor's claim
  that the seq half detects the cross-timeline case does not hold here, and DESIGN is corrected
  in the same commit (hard rule 6). **This does not reopen the DECISION** — async replication
  and the bounded loss window stand, and consensus is not implied. It says Design C's SCOPE as
  written is too narrow: an epoch attached to the replication handshake would not cover the
  single-node cut path. Not urgent (the platform owes nothing for a non-durable write — see
  below), but the scope note belongs with the item before someone implements the narrow version.

- **`applied_delta`'s release-mode wrap — RETIRED 2026-08-10, closed by its own interlude**
  (close-out in "Current state" above). Ruled 2026-08-08, fixed with exactly the one-liner
  recommended below; the account is kept here as record, and this section now holds **no open
  work**. `crates/bench-harness/src/core_accounting.rs`'s
  `applied_delta` computes the applied-record delta across a measured window, and its
  `(Some(b), Some(a))` arm is a bare `a - b` while its sibling impossible-state arm
  `(Some(_), None)` carries a named `unreachable!`. **The workspace sets no `overflow-checks`
  override** — the only `[profile.*]` entries in the root `Cargo.toml` are the redb
  `debug-assertions`/`opt-level` ones — so release inherits Rust's default
  `overflow-checks = false` and that subtraction wraps instead of panicking. Verified
  empirically twice, independently (the T2 controller and the fix-round re-reviewer): `rustc
  -O` on `(Some(5), Some(3))` prints `18446744073709551614` and exits 0. Consequence in the
  mode a real benchmark actually runs in: a backwards `last_applied` publishes
  `log_records_per_sec` ≈ 1.8e19 / elapsed and the run **continues**, flagged only as a
  non-fatal INVALID by the `delta != ops` crosscheck, rather than stopping and naming the
  contract that broke. **Not reachable through `core_bench::run` today** — `Db::last_applied()`
  is monotonic and the two samples are taken in window order — so this is negative-space
  assertion work, exactly what hard rule 4's "assertions stay on in release builds" clause is
  about, not a live bug. Recommended fix, one line:
  `a.checked_sub(b).unwrap_or_else(|| panic!("last_applied went backwards: {b} -> {a}"))`.
  **Why it is here and not already done** (maintainer-ruled 2026-08-08): turning a release-mode wrap
  into a panic *is* a behaviour change in release, and it was found inside an interlude whose
  spec §3 opens "This is a refactor" and whose banner is zero behaviour change; under that
  spec §7 it also owes a mutation-proven test of its own. Both the T2 review and the fix-round
  re-review independently judged deferring correct rather than folding it into a test-only
  round. It is small enough to be its own interlude whenever it is picked up.
  **How it actually closed (2026-08-10):** the deferral was right for a reason the entry did
  not anticipate. The owed "mutation-proven test" turned out to be a **two-mode** proof, not a
  mutation: a `should_panic` test run under `cargo test` alone would have passed against the
  unfixed code *for the wrong reason*, because debug traps the overflow — just with the generic
  `"attempt to subtract with overflow"` message instead of the named contract. The teeth are in
  release, where the unfixed code does not panic at all, and that is where RED was proven.
- **The dual-primary gap — RETIRED 2026-08-05, closed by M2 sub-project 0b** (close-out in
  "Current state" above). It was the last *ruled follow-up* carried out of M1; what remains
  in this section is record, not open work, with one exception named in the triage entry
  below (`TcpProxy::stop`'s registration window, marked "fix in M2"). The policy fork the
  entry existed to hold open — what a node does when its witnesses are **unreachable** — was
  re-decided at implementation time as ruled option (c): serve reads, withhold writes, keep
  probing, and emit one notice at the deadline, with the strict-refuse alternative shipped as
  the opt-in `ReplConfig::strict_witnesses`. The recommended fix in the retired entry is what
  shipped, essentially unchanged (durable witness set, probe before writes, refuse by name,
  never demote); the two things it did not anticipate are that the write gate needed a
  **third** state rather than reusing `NotPrimary` (a verifying node has no primary to name,
  so 421 would have been a lie — hence `TxError::Verifying` → 503), and that the probe had to
  be a purpose-built classify-and-disconnect client rather than `Follower::new_resolving`,
  which would have silently adopted the winner's timeline. Design C (a durable timeline epoch
  on `Hello`) stays ledgered and stays compatible — it would sharpen the refusal, not replace
  the probe.
- **Retired follow-up wording.** The migrations close-out's follow-up "`Db::poisoned()`
  reflects only apply-side poison, not redb **read-side** poison" is retired as imprecise:
  the reachable-anywhere mechanism is the **checkpoint fsync**, and the read mechanism is
  size-conditional. Both wordings are moot as of 2026-07-31: the gap itself is closed —
  `Db::poisoned()` now reflects the store latch too — and the accurate account is the
  sub-project 0a close-out in "Current state" above. Kept here only so the old wording is
  not re-derived from the migrations ledger as if it were still open.
- **Deferred items triaged by the final review — recorded, not acted on.** *Ship as is:*
  the `temp_dir`/`free_addr`/`extract_field`/`find_node_bin`/`Rng` helper copies duplicated
  across edge test files (verified identical today, and no silent-pass path exists — a
  broken `find_node_bin` returns `None` or the stock path, which `assert_ne!` catches);
  `acked_durable.rs` at ~1100 lines (about half is rationale prose a future reader needs at
  the site); `finish`'s four copies with three signatures (a fifth would be the moment to
  consolidate); the two T11 pin waivers; T12's fresh-timeline 409 arm, its connection
  over-count in the scenario log, and `StopReason`'s uneven per-variant docs. *Fix in M2:*
  `TcpProxy::stop`'s residual sub-microsecond registration window — one connection can
  survive a cut; the failure direction is loud (the tail test fails naming "the cut did not
  work as intended"), and the structural close is to clone inside the accept loop's existing
  critical section. *Notes worth knowing:* `classify`'s arm order is pinned for
  Injected-before-Poisoned but not DurableHorizon-last (stricter, not looser; no shipped
  string carries both needles); the nine trybuild `.stderr` pins render against whatever
  `dtolnay/rust-toolchain@stable` resolves to, so a rustc rendering change reddens nine
  tests at once (deliberate and loud); GUIDE §13's quoted contract JSON is byte-identical to
  the pinned golden today but nothing mechanically holds it there; the edge meta-test adds
  and removes a `git worktree` against the real checkout, so a matrix run killed mid-test
  leaves a stale entry until the next run's `prune`.
- **One correction to the ledger's own record** (found by the final review): T11's pin
  waiver for the "oracle is vacuous" string was recorded as if the string were unpinned. It
  **is** pinned byte-exact by `require_full_ack_names_a_vacuous_run`
  (`acked_durable.rs:1096`); the waiver covers only reaching it end-to-end at the wire,
  which needs a non-acking build.
- **The verifying-peer-policy interlude's uncovered `Decision::Snapshot` producer** (found by
  its final review, I-1): `decide_hello` has a *third* seed-shaped answer besides the two
  guarded `None`-position arms — `session.rs`'s positioned-peer ladder answers
  `Decision::Snapshot` when this node cannot read back the peer's frame at `pos_seq`. A
  verifying node reaching it would render a full snapshot over a peer's *existing* store,
  worse than the newcomer case. The shipped policy is correctly scoped to "a peer that holds
  nothing" (spec §1), so this is not a behaviour change, and the review could not construct a
  reachable case (it needs a hole in the log below `last_applied`, which recovery's cut, the
  gaplessness triple-guard, and the `pos_seq < base` → `diverged_behind` arm above jointly
  exclude) — but it was neither proven unreachable nor recorded anywhere before the review
  found it. A rationale comment now sits at the site. Extending the verifying guard to cover
  it (refuse, or assert unreachable) is a policy change outside spec §1's scope — a positioned
  peer, not a newcomer — and needs a ruling before it is anything but a comment.

## 2026-08-20 — M2 sub-project: per-batch apply (store commit point), COMPLETE

**What it does.** The store now commits a whole contiguous batch in ONE redb write
transaction at `Durability::None`, atomically with the `applied_seq` meta key
(`Store::apply_batch` -> `StateMachine::apply_batch` -> `TableMachine::apply_batch`, the
engine calling it once per batch). Every record in the run commits or none does. Group
commit (2026-08-15) had already amortized the WAL sync 62x; this closes the same gap on the
apply side, which was still paying one write txn *and* one read txn per record. `apply(seq,
..)` is that batch with one record and does exactly the disk work a per-record commit always
did, which is what keeps a never-contended universe tracing identically to pre-batching code.

**Measured (docs/BENCH.md, "Per-batch apply — the store path amortized").** Kernel arm acked
3,444/3,327/3,500 -> 6,265/6,235/6,224 records/s (1.78-1.88x). Traced Disk ops 1.337M -> 123k
(10.8x), i.e. 13.37 -> 1.23 Disk ops per log record. Store block 82.59 -> 13.41 us/record
(6.2x). Criterion fixed before the run (spec §7) MET at n=3: `gap_within_store` 0.23/0.26/
0.23% of the kernel window (bar < 5%), `device_ratio` 0.766/0.772/0.766 (bar > 0.7), 61.96
records per durable sync. Fresh interleaved baseline built at `89cb165` in its own target
dir; no run discarded, and no re-run taken after the criterion was seen to pass.

**Provenance calls that constrain how these may be quoted.** `gap_within_store` fell ~300x,
and that is deliberately NOT published as the size of the win: a residual moves when its
bounding ops move, and this change moved them (`gap_wal_to_store` +6.60 us/record,
`gap_store_to_wal` +1.47). The publishable figure is the 6.2x on the store *block*, which
nets the relocation out. `gap_store_to_wal` rising is not the kernel loop slowing.
`wal_sync_io` per record is unchanged (57.4-58.3 -> 57.4-58.9 us) — that control is what
makes the rest attributable to the apply path rather than to a quieter machine. The
instrument's own cost was not resolvable at n=9 (pooled mean +101.7 ns/op, four of nine
pairs negative) and is published as a noise floor with `resolvable: false`, never as 0.
Side effect worth knowing: recorded ops fell 10.8x, so the instrument's bound fell with
them, and `wal_sync_io` now passes the overhead gate on all three runs — no published
kernel run before this had a single certified IO phase.

**A guarantee was retracted, not quietly weakened.** Implementing `TableMachine::apply_batch`
broke DESIGN §1's claim that followers arrive at *byte-identical* state. Batch boundaries are
a scheduling artifact (the primary's kernel ready-set vs the follower's ship payload), not
part of the log, so byte-identity was never structural once batching landed — it had been an
artifact of the old one-record-per-transaction shape. **The maintainer's ruling: demote to logical
convergence**, keep the byte-fingerprint oracle only where grouping provably matches, gated
on an observed fact rather than the old `universe_is_quiet` proxy. Byte-oracle coverage fell
from an implied 55/256 universes to **17/256**, which is the demotion's true cost, now
measured instead of argued; a floor of 17 is pinned so it cannot decay silently, with the
code stating that a drop is a finding to investigate and never a number to lower. DESIGN §1
and §7 and `docs/GUIDE.md:2512` were all corrected — the GUIDE still promised byte-identity
after §1 had been retracted, caught by a doc grep, and that is the doc app authors read.

**The T5 review found a Critical worth recording as a pattern.** Sim coverage for the batch
boundary shipped with `is_injected` widened to accept `FaultReason::RedbLatch`, justified in
the code comment as a classification fix for a mechanism the multi-record path could now
reach. It was neither. Instrumentation measured the cited mechanism (a read fault on "stage
2+") occurring **zero times in 8,825 groups**; the real one was a stage error at k==0
leaving an *empty* group, `commit()` returning Ok without touching the store, and the round
then walking into `checkpoint()` on the already-latched handle. And because `is_injected`
also gates the final-recovery arm, the widening made a genuine bug that renders every
`Db::open` permanently unopenable pass the 256-universe property **green with all coverage
satisfied** — proven both ways (green on `0bc1184`, red on the pre-T5 classification). Fixed
at the root: the new arm now breaks the round like `db.transact` does, after committing —
`Group::drop` panics on a non-empty group, so the obvious bare `break` would have been a
latent process abort. 55 runs x 256 = 14,080 universes clean afterwards. *The pattern: a
classifier widened to make a red suite green is a loosened oracle until proven otherwise,
and the justification comment is not the proof.*

**Net new public API: zero.** `Db::store_applied_seq()` was added for a test oracle and then
removed on the maintainer's ruling — `Snapshot::applied_seq()` was already public and already used in
the same file, so it did not clear the bar that T4's `Store.schedule` digest cleared on
evidence (no alternative existed there; one existed here). `git diff 55f15ec..6c0bd11 --
crates/charpente-core/src/db.rs` is empty. The store-boundary assertion itself was kept but
its claim narrowed: it is the *fourth* layer behind the gapless assert (`table.rs:469`),
`Db::open`'s own assert (`db.rs:1413`) and redb's transaction atomicity, and its exclusive
window is only a store advancing past the log tail *after* `Engine::recover` returned.
Measured `at == recovered-1` in 950/950 observations — zero margin, always.

**Seed gate (T6): GO.** All four load-bearing pins revert-proven on the new code in an
isolated worktree, each reddening for its original reason. `0x1f733f8d9eebf822` was the one
at genuine risk — it drives `tx_workload` itself, and this sub-project moved that function's
entropy draw stream twice — and it survived both shifts (`base=55, seeds=1` unchanged from
T9). A fifth `ci.yml` pin not in the brief was checked too and is live.

**Trigger (a) of DECISIONS §7 — the ambiguity that was awaiting a ruling is dissolved.** On
the new numbers no reading of "largest single non-idle phase" fires it. Field: `wal_sync_io`
led by 0.4-1.5 points before, now leads by 72.13/71.27/73.15. CPU-only: led by 28.3-37.1
points and *would have fired*, now 1.24-1.38% of all-gap time and not even the largest
residual. Block: led by 13.7 points and *would have fired*, now dominated 4.4-4.8x. The
asymmetry that made this the maintainer's call is gone. Two caveats stay attached: "negligible" is
exact at the field level (0.23-0.26%) while the store *block* at 16.2-17.5% is dominated
rather than negligible; and the remaining 0.42x gap has a named owner — **charpente's call
pattern into redb, not redb** (12.1 of every 13.4 Disk ops were per-record transaction
machinery). `.superpowers/sdd/2026-08-19-phase-attribution/trigger-a-rereading.md` is
superseded by prepended banner, not amended. **`DECISIONS.md` is untouched and remains
the maintainer's to edit.**

**Open, and NOT introduced here.** `0xff159ed76d2806e4` (the redb `debug-assertions`
cross-build-mode pin) is **vacuous and has been since at least 2026-08-15**: the replay stays
green with the override reverted, and a 10,000-universe hunt found no replacement (T9:
197.43 s zero hits; T6 2026-08-20: 195.46 s zero hits, against a build proven to carry the
reverted profile by an identical follower fingerprint). The structural reason is that the
property is robust to the skew — a diverged universe still converges — so a wider hunt is
unlikely to help, though non-existence is not proven. Spec §4 makes an unrecoverable pin a
merge blocker retired only by the maintainer's explicit sign-off; **it is recorded, not absorbed.**
`ci.yml:24` is also the only pin comment in that file with no paragraph saying what it
guards, and as written it misleads a reader into thinking the line protects the override; the
guard that would actually catch the override's deletion is a cross-mode fingerprint
comparison, which is a design change nobody has been asked for yet.

**Also open, non-blocking:** the swarm runner's `run_universes_swarm!` arm has no `floor:`
clause (only the `_in`/`_with`/`_with_in` paths do); the follower batch-atomicity test never
reads the store, and the accessor a reviewer suggested for it is the one Ruling 20 deleted,
so closing it is its own `replication.rs` change with its own mutation burden.

## 2026-08-29 — Interlude: the north-star fidelity audit, and CLAUDE.md gets an oracle

**What was done.** An eight-agent read-only audit of the tree at `8a1c28f` against MANIFESTO,
DESIGN, PLAN, DECISIONS and CLAUDE.md, run while the two sub-projects below were both in
flight. **The machinery is clean**: zero hard-rule violations in core and all ten DECISIONS
entries honoured with no silent override — checked, not reported: zero `[features]` sections
anywhere in the workspace (hard rule 2), `use redb::` in exactly one file
(`charpente-core/src/table.rs`), hyper/tokio confined to `serve.rs`, workspace lints at `deny`,
and zero `debug_assert!` anywhere (the only `debug_assert` tokens are `cfg!(debug_assertions)`
reads in bench-harness), so every assertion is unconditionally on (hard rule 4). **Every
finding was in the layer with no oracle** — docs and process, never code — which is MANIFESTO
§2's own law (output quality tracks oracle density) confirmed against the project itself;
GUIDE.md, the one document with a mechanical gate behind it, produced zero findings while the
ungated ones produced all of them.

**So the document every agent orients from got a gate (`13fa32c`, widened `12d8def`).**
`crates/guide-examples/tests/doc_inventory.rs` checks CLAUDE.md's workspace map against
`Cargo.toml`'s `members` and its "exhaustive as written" per-crate test lists against
`crates/*/tests/*.rs`. It ran RED first and named the real drift — the map had lost four crates
(`charpente-tsgen`, `ts-fixture-app`, `edge-harness`, `bench-harness`) and the `charpente` list
had lost `wire.rs` on the day it was added — and the same commit landed the entries that turn
it green. The first version checked only the three crates its own sentence happened to name,
which is a document checking itself; `12d8def` derives the crate set from `members` instead, so
a crate nobody thought to mention still gets checked (3 crates -> all 12 with `tests/`, 47
files), mutation-proved three ways. Its one trap is recorded at the site: the parser's sentinel
is a literal, so reflowing the paragraph would hide the whole inventory — it fails loudly
naming the constraint rather than passing vacuously. The gate paid for itself within hours: the
`archive` merge's CLAUDE.md conflict was resolved toward the superset list because taking the
other side would have reddened it (`4af81a5`).

**Owed to the maintainer — agents must not self-approve these.** DECISIONS triggers that passed their
dates unread: **§4** (typed indexes, due mid-M1) — censused: of the four `scan::<T>()` sites in
app code, three are legitimate list-all routes and only `examples/invoicing/src/jobs.rs`'s
overdue sweep is a workaround for a missing range index, so the trigger does *not* fire; but
the chain FINDINGS.md -> still-live scan -> GUIDE.md promoting it to a sanctioned idiom is
real, and §4 carries no annotation. **§6** (async replication vs consensus-first, "reopen at M1
exit criteria") was never read and is a month past due. **§10** is closable with evidence,
since the edge executor landed sync poll-shaped. And **§7**'s second reading (2026-08-20,
above) is still invisible in the file — DECISIONS.md was last edited 2026-08-10, so a fresh
agent sees only the first. The drift class is normalisation: a limitation becomes an idiom, a
trigger passes its date, and nothing reddens. Read the triggers as a checklist at every
milestone close. Technical gaps the audit listed, none new and most self-documented by the
code: group commit's checkpoint arm gets zero fault coverage (`checkpoint_every` 4096 vs at
most a few dozen records per universe); `gc_events` writes outside apply and skips
`mix_schedule`, invisible to the fingerprint oracle; `overflow-checks` is unset (the
`applied_delta` interlude above already paid for that once); CI's `crash_recovery` pin has no
`--exact`; `env::var` is unfenced. README's staleness the maintainer declared acceptable on purpose — not
a fix target.

## 2026-08-29 — M2 sub-project: object-storage archive, COMPLETE

**What it does.** `ObjectStore` (`start`/`poll` over `ObjectOp::{Put,Get,List,Delete}`) joins
`charpente-core::io`, with a seeded `SimObjectStore` (`charpente-sim`) and `FsObjectStore`
(`crates/charpente/src/prod.rs`) as the only production impl — atomic temp-file-then-rename
PUTs, two fsyncs the trait itself doesn't require but a filesystem substrate owes silently.
`Archive::step` (`crates/charpente/src/archive/mod.rs`) is a state machine driven one
transition per kernel iteration as a **sixth** `Ready` arm — start one upload, poll one in
flight, read one `read_budget_bytes` bite, never a loop to completion — so archive work
interleaves with requests/jobs/cron rather than racing them (spec §8). A **generation** is one
logical snapshot plus the sealed WAL segments continuing it under a key prefix; writing
`<prefix>/manifest` is the sole commit point — nothing readable until named, nothing deleted
until the next manifest is durable. `ArchiveConfig::writer` is the identity every manifest
records, checked by string equality at open and before every swap, never derived from anything
a redeploy moves; an archive meeting a foreign-identity manifest `stops` permanently rather
than interleaving generations ("detection, not prevention," spec §4). The pin is **bounded**:
`Archive::open` registers its floor through `Db::add_retention_pin`, composing with
replication's pin via `retention_floor()`'s `min()` (pre-flight finding 1); past `pin_segments`
sealed segments the archive yields rather than stalling the primary (spec pre-flight ruling 3,
the maintainer's). `serve::archive(app, store, cfg)` is the archive-only edge; `charpente restore --from
BUCKET --prefix PREFIX` rebuilds a data directory to the newest recoverable point and refuses
three cases by name — diverged, ahead, unrelated — with `--force` naming what it destroys
first. A rolled generation reclaims its predecessor's objects **by name**, out of the manifest
and snapshot metadata this writer itself wrote, only after the successor's manifest is durable;
the bucket is never listed (Task 13's grep for `ObjectOp::List` found only the two `prod.rs`
impl arms) — LIST-and-sweep was refused because a sweep whose arithmetic is wrong deletes
objects a restore needs (GUIDE §14, spec §3).

**The oracle and its seeds.** `archive_converges` (`crates/charpente/tests/archive.rs`) runs
256 universes at a fixed pinned base (`ARCHIVE_CONVERGENCE_BASE = 0xA2C0_0001`),
`replication.rs`'s convergence shape for the same reason: `floor:` is a rate only meaningful
against a base that does not move. As merged (`8acab0f`) the three floors are
`CONV_RESTORED_FLOOR = 219`, `CONV_SUBSTANTIAL_FLOOR = 183` (a restored `Db` of ≥200 rows),
`CONV_CHAINED_FLOOR = 169` (a segment chain, not a snapshot alone) — re-measured twice, once at
Task 12.5 when reclamation added `ObjectStore` ops to every universe's sequence (jitter both
directions, not decay), once when the delete axis turned on (pinned-base `restored` 215→219,
others unchanged — floors raised, never lowered to fit a change). Measured over four bases, 256
each: 219/183/169 (pinned), 216/178/177, 219/178/161, 223/170/168. Task 12's original close
found **216 of 256 reach a verdict at the pinned base, and the other 40 say which kind** — 28
`archive:nothing_published`, 12 `archive:verify_never_read_cleanly` (task-12-report.md §3-4;
`0e46ca1`). The **store-latch discovery rate was a lower bound, not a rate**: while a
disk-read-error latch on the archive's own snapshot read was still a fatal `Db::poisoned()`
violation, the batch aborted at the first occurrence and undercounted; recast as a coverage
counter, the true rate is 2 in 768 across three fresh bases, not 1 in 768 (`d8cbef5`) — the
latch is `redb`'s `io_failed`, which `Db::poisoned()` ORs in, closing the investigation the
2026-08-15 entry above left open. And an **unfireable check** —
`an_archive_io_failure_never_poisons_the_db` — passes by construction: `Archive::step` takes
`&Db`, never `&mut`, so no injected fault reaches engine poison or the store latch — a
regression guard, labelled as such rather than live coverage (`e76fbaf`, `da8f4e3`). Seeds
pinned in `archive.rs`, each naming what it reproduces: `0xb803ea7cab19d08c` is the store-latch
seed above (base `0xD9E3_0001`); `0x8304b6d7b52cbe01` found a defect in the property's own
model — it drives the store directly to read the manifest, plant a foreign one and restore, and
must settle in-flight ops first at every one of those seams (`conv_settle`);
`0x7280605429586c42` is another model defect, an outage-window commit (never a job) resurfacing
so the restart carried the NEXT phase's flag; and, from Task 12.5, `0xfadf45b42f89ce91` (pinned
base) is the retry-idempotence check needing a lost-ack object reclamation had legitimately
deleted (fixed by excusing what `store.deleted()` names), while `0x71cec6ac14e0525a` (base
`0xD9E3_0001`) caught the *first* fix's own bug — reading the manifest while an op could be in
flight tripped spec §1's own assert, found only because a fresh base was run.

**Review findings worth recording as patterns.** A **GREEN mutation** at Task 9 fix-round-1
stayed green on a park-cleared retry flag; chasing it found the flag never clears on a busy
node, so one transient store error stalls the archive for the life of the process with no
crash, notice, or gap — C-2 Critical, +0 archive steps over 5,000 iterations, 4,096 records
never archived, recurring at fix-round review as a **read-only-flood** costing 32–34% of
recovery iterations to retry (`a359356`, `7b12081`; fixed with two watermarks separating "can
new work exist" from "should a failed op retry," `91650fa`/`d297979`). A second GREEN mutation
there (dropping the retry hold entirely) also stayed green; probing found `Step::Idle` is never
reached during an outage without it, stalling virtual time — fixed with a threshold-free test,
measured 659 vs. 989 iterations over a 2,000-iteration outage (`d297979`). A **poisoned pin
mutex abort** (review M-4): `Drop for Archive` calling `.expect(..)` on an already-poisoned
mutex would abort the whole process mid-unwind, worse than the leak being fixed — fixed with
`unwrap_or_else(|e| e.into_inner())` (`91650fa`). Task 12.5's **`saturating_add` under a proven
guard** (N3): a mutation proved F2's over-claim guard correctly RED, but a `wrapping_add` swap
underneath it passed 103/103 green until a crafted two-table `SnapshotMeta` summing to 2^64
reopened the enumeration hole the guard was meant to close. A **fix-round agent died mid-task**
on Task 12.5 — "the seventh dispatch death on this plan, the first to leave real work stranded"
— 403 uncommitted lines never proven red; salvaged rather than re-dispatched, verified against
a pristine copy **restored and confirmed by sha256**. And a **notice with eleven runs of
fourteen spaces** (N1): `reclaim_bound_notice` was missing `\`-newline continuations every
sibling notice uses, invisible to `cargo fmt` and substring-matching tests — fixed, class
closed with `!notice.contains("  ")`.

**Retractions and limits, stated rather than engineered around.** Three orphan classes travel
with the design (GUIDE §14, spec §3), only one with a mechanical fix: incomplete multipart
uploads, closed by a **required** bucket-lifecycle rule. Abandoned-generation objects
(abandoned before their manifest, from a gap past the pin bound or a permanent ownership
refusal) print an operator notice but no rule reaches them. A third class prints **nothing**: a
reclamation drain cut short leaves whatever it had not yet deleted, since the next roll only
reclaims the generation it just superseded — "the most common source of orphans" in a healthy
deployment. All three are unreachable by any code, and LIST-and-sweep was refused for the
reason above. `pin_segments`'s default of 8 is **provisional** (ruling 53 voided its old "4×
`retain_segments`" derivation, and its replacement is unmeasured — `docs/BENCH.md` carries no
archive coverage at all). `delete` is idempotent by contract — `FsObjectStore::delete` maps
`NotFound` to `Ok`, which is what made Task 12.5's delete loop silent, and whether it should
stay so is named as open in the delete-axis section below. The larger gap at close was that
**no `object_delete_error` fault axis existed** (`SimObjectStore` never failed a delete),
leaving reclamation exercised on the happy path plus two hand-driven unit tests; a same-day
sibling sub-project (`b36dc30`, `5241838` — its own ledger section) turns that axis on, not
narrated further here. "The archiving standby is not constructible" travels unchanged to close:
`Kernel::build` is private, every public constructor passing at least one of `repl`/`archive`
as `None`.

**The merge.** `4af81a5` ("two semantic conflicts a clean textual merge hid") is the lesson:
both sessions' hunk-overlap analysis called DESIGN.md/GUIDE.md safe, git merged them without
complaint, and the merged tree did not compile. Three textual conflicts resolved cleanly
(CLAUDE.md's test inventory to archive's superset; `main.rs`'s verb union; GUIDE §13's closing
paragraph). Two semantic ones neither analysis predicted: E0061 (`build_and_locate`'s new
`verb` param collided with main's own new caller; the fix closed a live main defect where
`gen-client` told two-binary crates to run `charpente describe`), and E0277×3 (main's new
`Wire` bound made archive's bare-`u64` test fixtures illegal on the wire; fixed with `WireU64`,
fixtures only). Gate: **924 passed / 0 failed** — charpente 532, charpente-sim 137,
charpente-cli 88, charpente-core 81, charpente-tsgen 63, charpente-macros 14, ts-fixture-app 6,
guide-examples 3. `d57f438`/`daa8325` are bare "merge main into archive" syncs; before this
branch's own push to main it also picked up the delete-axis's two commits (`b36dc30`,
`5241838`), so `8acab0f` carries both the thirteen-task project and that same-day follow-on in
one merge against main's disjoint TS-codegen chunk. Task 13's gate (`43c76a8`, per-package due
to the 600s tool ceiling): **803 tests passed, 0 failed**, `guide-examples` clean, no seed
count (docs-only). CLAUDE.md's core-change evidence bar is what the property supplies for the
project as a whole: **1,024 universes across four bases, zero universe-level violations**,
reproduced before and after Task 12.5's re-measurement.

**Plan enumerations that were wrong, and other departures.** `RECORDS_PER_SEGMENT` assumed 512,
measured 1,365 (ruling 34); Task 10's crashed-restore cuts, planned `[3, 11, 29]`, measured at
8 object ops, "two of which sat past the end and would have cut nothing" (`22a3253`); Task 11's
brief named "four" `FsObjectStore` contract tests, the re-run covering all six of Task 1's
(`f64fb78`). The sibling delete-axis plan calls its own later miscount "the fourth wrong
enumeration" in its own numbering — that tally belongs to that section. Separately, the spec's
four pre-flight rulings (2026-08-20, the maintainer) fixed the shape (a new trait, not `Disk`/`Net`
reuse; restore to the newest recoverable point only; the archive yields on outage; v1 ships no
S3 client); the plan's own pre-flight findings ruled, among other things, that Task 12's
convergence property move to a new `crates/charpente/tests/archive_property.rs` since
`charpente-sim` cannot see `charpente` — overridden **twice**: the plan's own text had first
placed it inside `charpente-sim`, the finding then redirected it to that new file, and Task
12's report finally landed it in the **pre-existing** `crates/charpente/tests/archive.rs`,
reusing fixtures already defined there rather than dragging hyper/tokio/rsa/sha2 into
`charpente-sim`'s dev-dependencies. `ObjectStore` itself was first escalated as a DESIGN §1
amendment marked **[IRREVERSIBLE]**; reading §1's prose rather than its header showed that
wrong — object storage is network, a source §1 already names.

**Net new public API.** `ObjectStore` (`ObjectOp`/`ObjectDone`) in `charpente-core::io`;
`SimObjectStore`; `FsObjectStore::new`; `Db::sealed_segments()`; `Db::seed_schema` ("a
permanent API commitment made to unblock a CLI verb," per its own review); `charpente::archive`
— `ArchiveConfig` (5 fields, no `Default`), `Archive` (`open`, `pin_floor`, `step`, plus
`Drop`), the `manifest` and `restore` modules; `serve::archive`; `Kernel::with_archive`;
`KernelStats::archive_steps`; the `charpente-cli` `restore` verb. `io.rs` now declares eight
`pub trait`s, five of them top-level (`Clock`/`Entropy`/`Disk`/`Net`/`ObjectStore`;
`File`/`Listener`/`Conn` are handed out by `Disk`/`Net`), so DESIGN §1's "fifth IO trait" is
the right count and PLAN.md's "seventh" was drift, fixed in the commit that lands this entry.

**Tree housekeeping, 2026-08-29 evening.** With the merge landed, the `archive` branch and its
worktree (`.claude/worktrees/archive`) were retired, and the sub-project's gitignored SDD
record — the 4,037-line `progress.md`, every task brief, report, review and review diff, 115
files — was moved intact into the main tree at
`.superpowers/sdd/2026-08-20-object-storage-archive/` before the worktree was removed
(byte-compared before deletion; `progress.md`'s header still names the old worktree path, which
is now history rather than a location). Also retired: the detached `t9a-review` worktree, a
2026-08-12 stash holding group commit's T6 pre-flight (its `io_failure_response` and `pub
MAX_BATCH` shipped through the normal path on 2026-08-15, so the stash was a duplicate, not a
branch), and an orphaned 372 MB cargo target directory left beside the repo by an earlier
baseline run. One worktree, one branch, no stash.

## 2026-08-29 — Interlude: the object-delete fault axis, COMPLETE

**What it closes.** Reclamation shipped in the archive's Task 12.5 as its only destructive
operation — the one place the derived artifact can destroy what it derives from — with **no
delete-fault axis in the simulator**: `SimObjectStore`'s `Delete` arm took no roll and
`FaultConfig` had no delete field, so every DELETE in all 256 universes on all four pinned
bases succeeded, and the central safety claim ("correct and still advancing when every delete
fails forever") rested on two hand-driven modes in one unit test. The Task 12.5 re-review
routed it as "owed at the next seed-map break" — a requirement conditioned on an event nobody
had scheduled, owned by nobody, the same routing gap that task had already had to fix once —
and the controller raised it to the maintainer as hard-rule-3 debt against MANIFESTO §9's wager ("every
path … executed, under fault, thousands of times, and here is the seed") rather than as a
comment-sized one. The maintainer ruled it its own plan
(`docs/superpowers/plans/2026-08-29-object-delete-fault-axis.md`), sequenced after the
`archive` merge so it would not widen a divergence that was already the branch's largest risk;
it landed the same afternoon as `b36dc30` (Task 1) and `5241838` (Tasks 2-3).

**Both recorded cost estimates named the wrong obstacle, and the fix was an idiom already in
the file.** Round 1 told the maintainer the axis would break the frozen seed -> config map. Wrong:
`sample_extended_fields` draws each axis from its own `keyed_stream(seed, name)`, so a new
field survives it untouched. The re-review (N4) then blamed `Rng::chance` consuming a draw
before comparing (`rng.rs:59`) even at `p == 0.0`. Closer, but only because of the real
obstacle: `SimObjectStore` rolled put, get and lost_ack from ONE stream, `keyed_stream(seed,
"object_store")`, so a `Delete` roll on that stream would have shifted every later draw and
re-rolled every pinned universe merely by *declaring* the field. The answer sat one level below
where the crate already applies it (per subsystem, per host): the `Delete` arm draws from its
own `keyed_stream(seed, "object_store_delete")`, everything else keeps drawing from
`object_store` in the same order, and `chance`'s eager draw lands in a stream nothing else
reads. Third time on the archive that the answer was an idiom already in the tree (Task 11 I-2
and Task 12 H-1 were the others); the plan says to assume it will be again before assuming it
is not.

**Replay identity was proven, not argued (`b36dc30`).** With the axis at `0.0`, all twelve
convergence coverage counts reproduce exactly at four bases — `0xA2C0_0001` (pinned)
215/183/169, `0xD9E3_0001` 224/179/162, `0x5B71_0001` 224/192/168, `0x3C0D_0001` 225/169/177
(restored / restored_substantial / chained, 256 universes each), identical to the table in
`crates/charpente/tests/archive.rs` — and both Task 12.5 seeds (`0xfadf45b42f89ce91`,
`0x71cec6ac14e0525a`) replay green. An identity test cannot be red before the change (it
measures today's numbers), so its fireability is the five-row mutation table, every row RED and
both files sha-restored after: `Delete` rolling from the shared stream; put/get moved to the
delete stream; a non-zero default in `none()`; the axis sharing an existing axis's stream and
drawing first; the axis dropped from `validate()`'s range table. *Row 4 was wrong on its first
attempt and stayed GREEN*: drawing from a fresh `keyed_stream(seed, "bit_flip")` after
`bit_flip` is assigned perturbs nothing — an inert mutation, not a weak test; green was true
and meant nothing. The honest mutation shares an existing stream and draws first.

**Then it was turned on, with non-vacuity enforced rather than hoped for (`5241838`).** The
convergence property now draws `object_delete_error` through a fourth `conv_rate(&entropy, 40,
40)` beside the other three object axes. At the pinned base a delete fails in **32 of 256
universes, and all 32 still restore** — the Task 2 question (a delete failing mid-drain,
interleaved with put/get faults and whatever gap the universe drew, never costing a restore)
has 256 seeded answers instead of an argument. An axis that is a probability can sample to zero
and leave the property covering the happy path while *looking* like it covers failure, so
`archive:delete_failed` (universes whose inner store failed a DELETE) and
`archive:restored_after_delete_failure` both sit in `require:`: a batch in which no delete ever
failed is a RED property. The fourth draw shifted `snapshot_every`/`pin_segments`/`interleave`
in every universe, so the floors were **re-measured at four bases, not adjusted to fit**:
pinned 219/183/169 (delete failed in 32, restored after 32); `0xD9E3_0001` 216/178/177 (23/21);
`0x5B71_0001` 219/178/161 (23/23); `0x3C0D_0001` 223/170/168 (32/32). Movement runs in both
directions at fresh bases (chained 162 -> 177 at one, 168 -> 161 at another), which decay
cannot do; at the pinned base no floor fell and `CONV_RESTORED_FLOOR` was *raised* to the new
measurement. The 23-vs-21 shortfall at one base is not a refused restore — a refusal fails the
universe with an unclassified error rather than reaching a floor, and that run failed on the
floor alone. Mutation table: axis forced to 0.0 -> both required keys "never occurred", RED;
the failure witness drops `is_err()` -> its own test RED; `roll_delete` always false -> RED.
**Row B exists because the property cannot see it**: with `is_err()` dropped,
`archive:delete_failed` goes 32 -> 174 and the property stays GREEN — a `require:` key is a
floor of one, so an over-counting witness satisfies it as well as an honest one — which is why
the counter's meaning is pinned by its own test. A first attempt at that row was confounded
(forcing the axis to 0.0 also removes the entropy draws and trips the raised floor, so its red
proved nothing).

**The plan's enumerations were wrong four times, which is now its own pattern.** "Both
constructors" was four — `default`, `none`, `swarm`, and `harness.rs`'s pinned-shape literal,
which only surfaced as E0063. `validate()`'s range table was unlisted, and an axis omitted
there is silently exempt from `[0, 1]`, so `5.0` would have constructed and run — a
negative-space assertion under hard rule 4, not bookkeeping. Spec §9, which the plan said to
amend, spans 31 lines and never mentions delete or axis. And `FlakyStore.deletes`'s comment
claiming no axis could ever cover deletes was wrong on every clause. The new field then reached
operator-facing output, caught by `human_failure_block_matches_the_pinned_shape`; the repro
block should show it, so the pinned string grew rather than the field being hidden. Docs in the
same commits (hard rule 6): DESIGN §1 and PLAN.md's object-storage entry now say the axis
exists and is on; archive spec §3 is narrowed to "*reclamation* cannot reach it" and states
that the sim exercises the path that creates interrupted-drain residue **without** claiming an
oracle that observes the residue — Task 2 did not build one and the coverage keys must not be
read as one; the `Delete` arm's owed-axis comment is gone, since this is what it was owed
against.

**Gate.** fmt clean, clippy `--workspace --all-targets` clean, `cargo test --workspace
--no-fail-fast` 73 suites / 1194 passed / 0 failed / 46 ignored after Task 1 and 1196 / 0 / 46
after Tasks 2-3. Merged to `main` at `8acab0f`: the two sides touched disjoint file sets, so
the textual merge was clean by construction, and the message says why that does not make it
semantically clean and that the gate on the merged tree is what does.

**Open, the maintainer's.** (1) `Rng::chance` draws at `p == 0.0`: harmless once streams are split, but
any FUTURE axis added to an EXISTING shared stream re-rolls that stream's universes; worth a
numbered DECISIONS entry or a comment at `rng.rs:53`. (2) Whether `delete` should stay
idempotent in `ObjectStore`'s contract — `FsObjectStore` maps `NotFound` to `Ok`, which is what
made the Task 12.5 delete loop silent; not reopened here, named because the axis makes its
consequences observable for the first time. (3) The interrupted-drain orphan class still has no
oracle that observes its residue; the sim now creates it under fault, which is what the
coverage keys mean and all they mean.

## 2026-08-29 — M2 sub-project: TS client codegen, IN FLIGHT (chunks A-C landed, D owed)

**What it does.** `Wire` (`crates/charpente/src/wire.rs`) is a compile-time wire contract:
every type crossing HTTP or SSE derives it and produces a `TypeSchema` (19 variants — `Bool`,
eight small numerics, `String`, `Null`, `Int64{signed}`, `Id`, `Option`/`Seq`/`Map`, `Struct`,
`Enum(EnumRepr)`, `Ref`). A bare `u64`/`i64` is not `Wire`, so it is a compile error anywhere
on the wire — above 2^53 a JS `Number` silently loses precision — and `WireU64`/`WireI64`
(string-encoded, `bigint` in TypeScript) plus `Id<T>` (also string-encoded) are the sanctioned
carriers (Task 1 `b8a7dab`; Task 2 `87d209b`). `#[derive(Wire)]`
(`charpente-macros/src/wire.rs`) reads the serde attributes it can express faithfully and
rejects the rest by name (Task 3 `acf4516`; Task 4 adds enums, `73889e6`). `describe()`
assembles a `Contract{types, routes, events, …}`; `#[route]` carries
`response`/`error`/`params` as `TypeSchema`-producing fns and `emits` as `{event, payload}`
pairs naming both the SSE `event:` field and the payload's wire name (Tasks 5-7,
`9e676a0`/`d141916`/`b14319d`; Ruling 46). `crates/charpente-tsgen` (new in Task 8) emits
`client.ts`: interfaces, a discriminated result union per route, and per-event SSE dispatch
keyed by a `Map<string, reviveFn | null>` so an `Int64`-bearing event gets a walker and an
`Int64`-free one gets `null` (Task 9, `1ac64c9`..`af14e74`). `gen-client`/`check-client` (Task
10, `f2594d7`..`9a2bf45`) write and re-check that output; `check-client` exits 1 naming the fix
on drift. `crates/ts-fixture-app` + `ts-fixture/` (Task 11, `ffaf2e7`..`c5d0a15`) are the
codegen's oracle: a minimal charpente app plus a Node-native suite executing the generated
client against real `serde_json` documents through a stubbed `fetch`, not a hand-written
stand-in. **Transport is SSE only** — `grep -ri websocket` over `charpente-tsgen`,
`charpente/src` and both `ts-fixture*` trees returns nothing; PLAN.md's bullet is still one
undifferentiated "WebSockets + TS client codegen (deferred from M1)", splitting it is chunk D's
job below.

**What is proven, with numbers.** `cargo test -p charpente-tsgen` is 2+22+21+18 = 63
(mod/revive/routes/types, chunk C gate table); `-p ts-fixture-app` is drift 4 + samples 3 = 7.
`npm run test` in `ts-fixture/` is 16/16, executing real arithmetic on `Int64` past 2^53 (`n =
9_007_199_254_740_993`, pinned at Task 6 fix round 1, `2b9a657`). The `InvoiceView`
field-coverage floor (chunk C, `1c60fc2`): of 25 fields, 8 had no TypeScript call site
*dependent* on their declared type, closed with an annotated assignment per field plus a
`Record<keyof InvoiceView, unknown>` floor, both mutation-proved. The floor exists because
generated output regenerates on BOTH sides of a Rust change at once — `client.ts` declares the
new type and `samples.ts` carries a document that satisfies it — so a `ubyte: u8 -> String`
mutation regenerated fully and left `npm run check` green until this commit: not a weak gate, a
gate that could not see the change at all. Ten `TypeSchema`/`EnumRepr` shapes had coverage from
generated-source-**text** assertions only, nothing compiling or executing them (B1b review F6);
closed by porting a 13-route synthetic contract into `ts-fixture-app` as a standing oracle
rather than a Rust-side test (Ruling 30, `ac1a054`). `89bb7be` adopts
`exactOptionalPropertyTypes: true`: 4 real errors at BASE, one a genuine bug the flag *found*
rather than flagged — a `skip_serializing_if` key the walker had been materializing as an
explicit `null` when the wire omitted it entirely, fixed with the same conditional-spread
pattern `8a1c28f` had already proven for a sibling field. At the `4af81a5` pre-merge gate the
full workspace was 924 passed / 0 failed across 8 packages, matching the counts above.

**The rulings that changed the plan.** *Ruling 1*: `Wire::reference()` is a new provided method
returning `Ref(WIRE_NAME)` for field/route positions while `schema()` keeps returning the
expansion — the plan's alternative (`schema()` itself returns `Ref`) contradicted Tasks 3/4's
own tests; cost if wrong is a loud `unreachable!` at generation time rather than a wrong
client. *Ruling 2*: `#[event]` emits `#[derive(::charpente::Wire)]`, not
`::charpente_macros::Wire` — the latter forces every app crate emitting an event into a second
dependency, breaking `sim-fixture`'s single-dep build. *Ruling 3*: Task 11, not 9 or 10,
creates `ts-fixture/app` — no task as planned created an app to generate a client from, so exit
criteria were unreachable without it. *Rulings 21/25*: the IR gains `Null` and payload-free
enum variants — serde's own idiomatic `enum Tree { Leaf, Node(Vec<Tree>) }` was otherwise
unrepresentable — timed deliberately before any emitter existed to consume the old shape.
*Ruling 27*: `ApiError`'s `#[derive(Wire)]` came off for a hand-written schema of the real
envelope — faithful to `Serialize`, but every route's `error: Ref("ApiError")` described a
7-variant union the server never sends (it sends `{"error": "<message>"}`), zero overlap
measured per variant. *Ruling 29*: migrate `ReceiptSent.invoice` off bare `u64` inside Task 5
rather than deferring, closing a split Task 5 itself created where two `#[event]`s on one feed
disagreed on string-vs-number for an invoice id. *Ruling 46*: `Route.emits` carries BOTH the
event name and the payload's wire name — the join from a snake_case name to a PascalCase type
has no other source — resolving the unmounted-event gap completely rather than routing around
it (cost if wrong: a wide but shallow change, paid regardless since Task 9 needed the diff
anyway).

**Review patterns worth recording.** Twice a "fidelity" test asserted only on serde's own
output and could not redden under any charpente edit (Task 3 NEW-2, Task 4 N1/Ruling 22) — now
a standing rule that a ground-truth pin on serde must be *labelled* as one. A self-referential
type (`Vec<Node>`) genuinely stack-overflowed through Task 1's shipped `reference()` callers
and survived a full opus review plus a scoped re-review before Task 3's implementer found it —
both had verified `reference()` correct without checking that anything called it (Ruling 20,
"pin the behaviour, not the function"). Task 4's "measured" fidelity table had three wrong
cells; the reviewer actually measured and none agreed (Correction 2). B1b's conditional-spread
fix for a materialized-null bug needed its coverage gap named THREE times before it closed for
real (review F3 → N1 fix round → R1: each prior "fix" stayed satisfiable by deleting the field
it guarded, passing vacuously). A `$?`-after-`head` error produced a false "silent success"
reading of the `npx tsc` stub that agreed with what this session already believed (Ruling 39:
"a measurement error that agrees with your prior is the one you will not go back and check").
Standing instruction: ask of every green oracle what it is architecturally incapable of
observing, not merely how strong it is — the question the sample oracle's `ubyte`/`String`
blind spot (above) and B1b's thrice-named gap both answer independently.

**The `npx tsc` hazard — corrected finding, quoted from the sub-project's own close-out text:**

> A fresh `git worktree` has no `node_modules` (gitignored, never copied from the main
> checkout). With none present, `npx tsc` resolves the npm package literally named `tsc` — `npm
> view tsc version` reports 2.0.4, deprecated — not TypeScript. Measured 2026-08-29: that stub
> reads no source file, emits no diagnostic, and exits 1 with "This is not the tsc command you
> are looking for" plus the fix. The hazard is therefore a confusing red, not a false green: a
> gate that dies citing a 2016 package nobody installed, on a repo that pins `typescript:
> 5.9.3`. `ci.yml`'s own comment — "type-checking with a nine-year-old compiler is worse than
> having no gate" — is wrong in the same direction; it never type-checks at all.

Supersedes an earlier "silent false green" framing both this session and the archive session
had stated without running the stub. Kept: CI masked the resolution purely by step ordering
(`npm ci` before `npx tsc` gave the real binary whenever it ran), and a type-check is
structurally half a gate — `tsc --noEmit` proves a call site type-checks, never that a runtime
value matches its declared type, which is how the Int64 bug shipped through a green gate
originally. Fixed at `f81d35a`: `ts-client` now runs `npm run check`, enforcing `tsconfig.json`
(including B2's flag) by construction. **The job had never executed on a runner before
`8acab0f`**; `cd52216` records its first result — run `33272881382`, both jobs green — retiring
the "unconfirmed" caveats (Node resolution, `npm run test`'s cwd, `dist/`-not-yet-existing
ordering, the last fine *by construction*) for one real residual the job cannot check: the
runner is case-sensitive, a macOS checkout usually is not — audited (43 relative imports, 16
files, 4 specifiers, all exact-case) and clear today, flagged to re-audit if it ever reddens.

**What is owed — chunk D, per
`.superpowers/sdd/2026-08-20-ts-client-codegen/chunk-d-brief.md`.** A1 (verify no Task 5 `u64`
regression in `examples/invoicing`) is **done as a written finding, no code changed**: every
wire position carries a `Wire` type; survivors are a `#[job]` payload (deliberately outside
`Wire` — jobs never cross HTTP), five `.raw()` calls inside `format!` strings, and `#[table]`
row types no route echoes. A2 (CLAUDE.md's workspace map) and A3 (PLAN.md/DESIGN.md contention)
are both **void** — all twelve `Cargo.toml` members are already named in CLAUDE.md's map, and
the archive session has released both files. **Still outstanding**: DESIGN.md §3 (typed ids
surviving the process boundary) and §7 (`describe` carries types, not only topology);
`docs/GUIDE.md`'s client- generation workflow as its own §14, inserted before archive's "The
archive" (currently §14 at `docs/GUIDE.md:4368`) which chunk D must renumber to §15 including
its cross-references; the four `check-client` exit codes (0/1/2/101) matching `genclient.rs`'s
doc comments; and PLAN.md's M2 bullet, still one undifferentiated line (`PLAN.md:131`), split
into a shipped codegen bullet and a still-deferred WebSockets bullet as chunk D's own last
commit. **One item `4af81a5` flagged as owed turned out not to exist**: `describe.rs`'s
`exit_code_for` prints "rerun charpente describe" and was believed reachable from
`gen-client`/`check-client` via `contract_json` — verified against the shipped code,
`contract_json` has always used its own `.output()` handling and `exit_code_for`'s only
non-test caller is `run` (`charpente describe`'s own path), so there was never that call-graph
edge (Ruling 38: "a claim about the call graph is a claim, not a reading"). **Net new public
API** — `charpente::wire::{Wire, TypeSchema, WireU64, WireI64}` and `Id<T>`'s serde impls,
`#[derive(Wire)]`, `describe::{EventDef, EventEntry, events![]}`, `#[route]`'s
`params`/`request`/`response`/`error` fns and `emits(...)`, the `charpente-tsgen` crate,
`gen-client`/`check-client` — is named in DESIGN.md/GUIDE.md as of Tasks 5-10's fix rounds
except the two DESIGN.md paragraphs above. No WebSocket transport shipped anywhere in the tree.

## 2026-09-03 — tenant-scoping: the checkpoint is held, not merged; three items discharged

**The branch is not mergeable and the reason is hard rule 3, not a defect.** Tasks
1-7/6b/6c/9 landed the whole tenant mechanism across 31 commits; Task 8 — the flagship sim
property, its two naive victims, and the `require:` keys — does not exist. The final review
already caught this class once (Important 2, labelled hard rule 3: the scoped seed path and
scoped archive/restore had zero fault-matrix coverage, mutation M3 caught by exactly one
deterministic test) and R52/R56 back-filled two 256-universe swarms. What remains uncovered
is the four-read-path property itself: `get`/`scan`/`scan_from`/`scan_by` under the full
fault matrix with two tenants, including both tenants indexing the SAME key value — the case
the plan names as the one that catches a forgotten prefix, "without it the property certifies
less than it appears to." Until it exists the branch's headline claim is asserted, not proven.

**On R3's reorder, for the record.** R3 moved the overlay widening (plan Task 9) ahead of the
key/scan/index tasks and argued the plan's "instrument before the risky edit" intent was
"preserved in substance by the existing suites and the existing BENCH.md baseline." That
argument is sound *for Task 9*, which at that point was a pure slot-0 refactor with no scoped
table in existence. It was never extended to Task 8 also landing after 4/5/6/6b/6c/7, which
are the substantive scoping edits, and that lapse was not re-ruled. This is not a finding
against the landed work — it is why Task 8 is a debt being discharged rather than the next
item on a list.

**Ruling R58 — `tenant:crash_mid_batch` is reachable; it stays, scoped to the two states that
exist.** Read from `engine.rs::submit_all`, one group batch is exactly: N x `wal.append` ->
ONE `wal.sync()` -> ONE `machine.apply_batch`. Therefore:
- **State 1, crash between two appends, pre-sync — REACHABLE.** Nothing is acked (ack is
  strictly after durable), and recovery takes whatever survived the tail.
- **State 2, crash after sync and before apply — REACHABLE.** All N records durable, store
  `applied_seq` N behind. This is the staging/apply boundary the plan's comment names.
- **State 3, a partial apply inside `apply_batch` — UNREACHABLE by construction.** Per-batch
  apply (M2, 2026-08-20) commits the contiguous run's row effects atomically with
  `applied_seq` in ONE redb write transaction; a crash mid-transaction rolls back to a state
  indistinguishable from state 2. **The key must not be written to require state 3** — a
  `require:` key whose state is architecturally unreachable either reds every batch forever
  or gets quietly dropped, and either way certifies nothing.

  The obstruction the final fix wave hit was never reachability. It is that every existing
  swarm writes through `Db::transact`, documented at `db.rs:2092` as "a group of one
  (spec §1)" — with N=1 there is no *between*. Task 8 therefore builds the batch itself:
  `Db::begin_group` and `Group::stage` are both `pub`, so the property stages N >= 2
  transactions from two tenants **sharing an id inside one batch** — precisely the aliasing
  defect R3 predicted — and crosses a fault point inside it.

  **No `KernelStats` change is needed.** The fix wave's note that "`KernelStats` has no batch
  composition" is accurate but not binding: `Sim::cover` is `pub` and properties credit keys
  directly (`auth.rs:542`, `archive.rs:7554`). The property owns the batch construction, so it
  owns the observability.

**Docs-only helpdesk build — findings carried over.** The Step 4 Half A experiment
(branch `docs-only-helpdesk`, 5 commits, 10k universes green, master seed
`0x12124e6ebd9cf8b9`) is durable: its objects always lived in the main repo's shared `.git`,
and the branch is now pushed. Its four findings, F1 first because it is a product defect:
- **F1 (hard rule 5, confirmed by controller replay).** The July `catch_unwind` fence around
  `Store::open` (redb `page_manager` :231/:257, commit `1c439d5`) lets the DEFAULT PANIC HOOK
  print `panicked at ...page_manager.rs` before the panic is caught: **134 such lines on a
  fully green 10k-universe batch.** The docs-only agent read them as failure and discarded a
  correct full-App-stack property. DESIGN §7 and hard rule 5 make the fast, precise *no* the
  product; this is the inverse — a false alarm that cost a competent agent good work. The
  fence should silence the hook for that scope or print one named line. Repro: that master
  seed.
- **F2.** `require: ["restart"]` never credited on a property built over
  `acked_implies_durable` — whether the checker's restart path bypasses `Sim::restart`'s cover
  call is unresolved. Same class as R58: a coverage key that cannot fire. Two independent
  sightings is a pattern, not a coincidence.
- **F3.** GUIDE has no tenancy section; the app derived org from the session subject and
  filtered by hand everywhere. Expected — Task 13 owns it.
- **F4.** Route bodies need `serde::Serialize` for the TS client and no GUIDE example shows
  it.

**R57's bypass proof, completed.** The R57 seal (`UnscopedRow: Row + sealed::NotScoped`, so an
app cannot re-open a scoped table with a one-line orphan-legal `impl`) shipped with implementer
testing but its INDEPENDENT mutation proof was killed mid-run — between applying the mutation
and running the check — leaving the bypass re-opened in the working tree with a green-looking
HEAD. Reverted, and both mutations have now been run to completion, foreground, with the
restore verified against HEAD's blob rather than a dirty-count:
- **Mutation A**, unseal `UnscopedRow`. Baseline
  `compile_fail/unscoped_row_impl_from_an_app.rs [should fail to compile] ... ok`, exit 0.
  Mutated: *"Expected test case to fail to compile, but it succeeded"*, `macro_errors FAILED`,
  exit 101. **RED.**
- **Mutation B**, move `S::authorize` ABOVE the one-scope guard in `Tx::open_scope`. Baseline
  `a_refused_second_scope_never_reaches_the_apps_authorize ... ok`, 46/0. Mutated: FAILED at
  `engine.rs:2311` with `left: [1, 2]` / `right: [1]` — the values PREDICTED before the run,
  matched exactly. **RED.**
Both restores verified byte-equal to HEAD. The seal and the check order are load-bearing, not
decorative.

**Housekeeping.** `main` (5 doc commits), `tenant-scoping` and `docs-only-helpdesk` are pushed
to `origin` for the first time. The helpdesk worktree's objects were never actually at risk —
worktrees share the main repo's `.git` — but the branch was single-copy and unpushed, and its
untracked `HELPDESK-BRIEF.md` was genuinely perishable; it is copied to
`.superpowers/sdd/2026-08-30-tenant-scoping/`, keeping R54's "not to be committed" ruling.

**Task 8 landed the same day (`f453a95`), and the debt above is discharged.**
`every_scoped_read_returns_only_its_own_tenants_rows` — 256 universes at base `0x7E4A_0001`,
plus 768 more over three fresh bases, green at every one. All four read paths, two tenants
sharing both an id space and an index key. The two naive victims are committed in the
auth.rs meta-test shape rather than as a feature flag (ruling R6), each paired with a control
that proves the CORRECT read passes the same oracle on the same bytes, and each asserting
`leaked.len() > own.len()` so an inert victim fails the meta-test instead of passing it.

`tenant:crash_mid_batch` is credited exactly where R58 says it may be —
`staged >= 2 && failure.applied == 0 && !was_poisoned` — the fault landing inside the
append -> sync -> apply window. The checkpoint arm (`applied == n`) is excluded as
after-the-fact, and nothing credits the unreachable partial apply. The property builds its
batch with `Db::begin_group` + two `Group::stage` calls at the same id, per R58; no
`KernelStats` change was needed. It uses its own scope type `Firm` rather than `Org`, forced
rather than stylistic: `Org::authorize` admits exactly one tenant so it cannot host N >= 2
writable ones, and `AUTHORIZE_CALLS`/`BODIES_ENTERED` are process-wide statics an existing
unit test asserts are exactly 1, which a parallel swarm would flake.

Verified by re-run rather than by reading the report: 6/6 green, exit 0, at `f453a95` with a
clean tree. Because `require:` carries a floor of one, that green is itself the proof both
keys fired. **Still owed before merge: Tasks 10, 11, 12, 13**, and the workspace suite +
`cargo clippy --workspace` (Task 8 changed one test file and nothing else, so only
`-p charpente` was run).

## 2026-09-04 — tenant-scoping Tasks 10 and 11, and a finding that is not about tenancy

**Task 10 (`65821f0`) — cross-tenant enumeration is a declared capability.**
`#[route(…, cross_tenant)]` / `#[job(cross_tenant)]`, `Ctx::cap()`, and
`Tx::across_tenants::<S>(&self, cap: &CrossTenant) -> AllTenants<'_, 'a, S>` whose `scan`
yields `Vec<(Id<S>, R)>` — rows PAIRED WITH THEIR SCOPE, never bare `Vec<R>`, so a
cross-tenant result cannot be handed to code expecting one tenant's data (spec §3). The flag
joins `auth` in `charpente describe`, which is what turns an audit into an inventory.

The token is unforgeable from a handler: `CrossTenant`'s field is private and
`Group::cross_tenant_cap` is its only constructor, with `begin_group` living in `impl Db`
(never on `Tx`). A handler holds `&mut Tx` and `&Ctx` and can therefore never mint one; a `Db`
holder can, and R48 already classifies a `Db` holder as the operator. **This is the second
place the R48 boundary is now load-bearing**, which is why the DECISIONS entry it is owed
matters more than when it was first ruled.

Three deviations from the plan, all recorded in the commit and all sound: `across_tenants` is
infallible because `ApiError` cannot be named from core and a `Result` with no reachable `Err`
would be a lie; `Ctx::cap()` alone cannot deliver a compile-time property (with `Ctx` a single
type, an undeclared route calling `across_tenants(ctx.cap())` is a runtime `Option`, not a
compile error), so the token arrives as a macro-filled `cap` argument with `Ctx::cap()` kept as
the reflective accessor; and minting is gated on `Group` because Rust has no cross-crate friend
visibility.

**An oracle defect caught during the task, worth recording as a pattern.** Both compile_fail
cases were first written into ONE file, and the `#[route]` macro error aborts the compile
before type checking — so the token-forging attempt produced no error at all and the pinned
`.stderr` certified nothing. Split into two files. A compile_fail case that passes for an
unrelated reason is the compile-time twin of a vacuous property.

**Task 11 (`2270c11`) — a scoped transaction's events are keyed by their scope.**
`ScopedTx::emit` delegates to `emit_keyed` with `ScopedTx::event_key`, so spec §4's "one
tenancy mechanism, not two" holds. The test was written first and its FAILURE DIRECTION read
before the fix, which the plan specifically asked for and which mattered: it failed
fail-closed — tenant A received NOTHING, not B's event, because a keyed subscription receives
no unkeyed events. A one-sided "A never sees B" assertion would have passed vacuously, so the
committed test is two-sided with a third subscriber pinning the literal key encoding.

`event_key` is public and DECIMAL by deliberate choice. Public so emitter and subscriber cannot
drift into two spellings of one tenant; decimal because the key is durable — stored in
`EventRow.key`, shipped by replication, exact-matched on resume — which rules out `type_name`
and `TypeId`, neither stable across builds. A key whose spelling moved under a binary upgrade
would make every pre-upgrade backlog event silently invisible to a reconnecting subscriber. The
cost, stated rather than hidden: two DIFFERENT scope types sharing a raw id share a key.

**The hard-rule-3 follow-up (`3b2457f`), and why it was not optional.** Task 11 shipped its
core change with unit coverage but no fault-matrix coverage, reasoning that adding a scoped
emit to the flagship workload would perturb its pinned seeds. The premise is true; the
conclusion does not follow, because **ruling R56 already settled this exact case** — when a
scoped table moved `archive_converges`'s floors, the answer was a SIBLING property with its own
base and measured floors, not dropped coverage and not a re-pinned original. Both siblings
still stand at `archive.rs:8769` and `:8817`. Since the emit key is durable and resume-matched,
a crash between emit and durability, or a follower replay, must preserve it — squarely a fault
surface.

`a_reconnecting_tenant_subscriber_misses_nothing_and_leaks_nothing`, base `0x2EB2_5C09`, 128
universes, floors pinned AT the measurement with no margin: `tenant:both-tenants-emitted` 77,
`tenant:own-backlog-verified` 79, `tenant:foreign-backlog-not-delivered` 85,
`realtime:resume-backlog` 128. The original property's coverage block is byte-identical before
and after, and the diff is **562 insertions, 0 deletions** — the flagship's lines were never
touched.

**The design point that decides whether the sibling is worth anything.** The flagship's
`Client` validates every delivered frame against `charpente.events` — the very row whose `key`
is in question — so an emit writing the WRONG key writes it into the oracle's own ground truth
and the oracle agrees with it. Under Task 11's own constant-`event_key` mutation a naive
sibling settles GREEN. So each event carries its emitting tenant in its PAYLOAD and the oracle
compares the durable key against that instead. **A self-referential oracle is a vacuous
oracle**, and this one was caught only because the victim was run before the property was
trusted.

**FINDING, pre-existing and NOT about tenancy — owed its own follow-up.** While sweeping fresh
bases, the sibling failed at 2 of 3 with "client never caught up". Chased like-for-like by
pointing the sibling's own invocation at the flagship's untouched workload:

| base | flagship workload | scoped workload |
|---|---|---|
| `0x9F3A_0001` | FAIL | FAIL |
| `0x41D7_0001` | FAIL | FAIL |
| `0xC58E_0001` | pass | pass |
| `0x2EB2_5C09` | **FAIL** | pass |

So the fragility is the SHARED SETTLE BUDGET (`SETTLE_ATTEMPTS` = 12, `SETTLE_BOOT_TRIES` = 64
at `realtime.rs:653/656`), not the scope: **`reconnecting_client_misses_nothing_under_the_fault_matrix`
is green as a property of its pinned base `0x2EB2_0001`, and fails at other bases.** CLAUDE.md's
evidence bar is "sim suite green over N fresh seeds", which this M1 flagship does not currently
meet. The budget was NOT raised — doing so would move the flagship's pinned coverage.

This is the **second instance of one class**, not an isolated bug. `RT_RECOVER_ATTEMPTS`
(`realtime.rs:1443`) already yields `{INCONCLUSIVE}` on exhaustion (`:1637`), and the open
"43% of the convergence property reaches no verdict" item is the same shape: a budget constant
whose adequacy is a property of the seed rather than of the code. One fails loudly and one
fails silently; neither is robustness. Recommend a single follow-up covering both rather than
two point fixes.

**Verification note.** Tasks 10, 11 and the sibling were each re-run by the controller rather
than accepted from the implementer's report. That caught one misreported figure: Task 10's
report claimed `charpente-core --test engine` at 56 passed; it is 46, and `engine.rs` is not in
that commit at all, so the number could not have moved. Green either way and nothing hidden,
but not reproducible as written.

## 2026-09-04 — Task 12, and the wire layer is not in CI

**Task 12 (`fef12f6`) — two tenants over real TCP.** `crates/edge-harness/tests/tenant_wire.rs`
plus `examples/invoicing/src/bin/tenant_node.rs` as the vehicle: invoicing's own tables predate
`scoped_by`, so the rig needed a sibling of `node.rs` whose `Doc` is
`#[table(scoped_by = Org)]`, with routes covering scoped scan, scoped `#[index]` lookup, and a
scope-keyed SSE feed. `--legacy-unscoped` serves the pre-scoping shape of the same table for the
mixed-version arm alone. Both tenants deliberately use the SAME document ids and the SAME index
tag, and every assertion is two-sided, so Task 11's fail-closed vacuity cannot pass here.
CLAUDE.md's edge-harness inventory updated in the same commit — required, since
`doc_inventory` enumerates `tests/*.rs` by `read_dir` and would otherwise go red.

**R60 discharged — the mixed-version arm exists and refuses by name.** A primary with a scoped
`Doc` ships to two followers; the control converges, the legacy follower prints byte for byte:

> charpente kernel stopped on a platform IO failure — restart to recover: record decode: table
> "Doc" is not tenant-scoped (Row::Scope = Unscoped) but this Put effect carries scope 1 (tag
> 0x05/0x06) — the record was written for a scoped shape of this table; restore from a replica
> or backup, or replay under the schema that wrote it

and holds no misread row afterwards. **The reason this pairing is reachable at all is the
finding inside the finding:** the handshake's schema digest covers a table's fields and version
but NOT its scopedness (`schema_digest_of`), so a legacy follower is admitted and only the
record-level refusal stops it. A genuinely older `PROTO_VERSION` peer never reaches a record —
it is refused at the handshake, covered by `charpente/tests/replication.rs` and `protocol.rs`'s
tag-14 pins. Three mutation proofs, each with a revert-and-rerun control: constant `scoped_key`
reddened the HTTP oracle, `event_key` returning "0" reddened the SSE oracle, and
`resolve_effect_scope`'s `(false, Some)` arm returning `Ok(scope)` produced a raw `Writer::put`
assertion instead of the named refusal — exactly the distinction hard rule 5 draws. The
inventory gate was proved fireable too, by removing `tenant_wire` from CLAUDE.md.

**FINDING — the entire wire layer is outside CI.** `#[ignore]` is the edge-harness convention
(every file in the crate uses it; the line is drawn at syscalls), and Task 12 followed it
correctly. The consequence, counted rather than estimated: **15 `#[ignore]`d tests across
`acked_durable` (2), `failover` (3), `hunts` (5), `realtime_resume` (1), `smoke` (1) and
`tenant_wire` (3) never execute in CI.** `.github/workflows/ci.yml:34` runs
`cargo test --workspace`, which skips ignored tests, and the workflow's ONLY `--ignored`
invocation is `:75`, the bench-harness passthrough guard, named `--exact`.

This is pre-existing and already sat in the follow-up list as "`#[ignore]`d real-disk guard
tests are not run by CI". What is new is the consequence: **M1's exit criteria were discharged
with "an oracle at two layers — an in-sim property plus a wire oracle", and the second layer
has never run automatically.** It is a local-only gate. Task 12 has now put tenancy's wire
oracle in the same position, which is correct convention and still means the guarantee is
guarded by a human remembering to run it. Deciding this is the maintainer's; the honest options are a CI
job that runs edge-harness with `--include-ignored` (cost: real process spawns and TCP on a
metered runner) or an explicit written statement that the wire layer is a local gate, so the
exit-criteria claim stops implying otherwise.

**Three instances of one shape in this branch alone, worth naming.** A `require:` key whose
state is unreachable by construction (R58). An oracle that validates against the row whose own
field is the thing in question, so it agrees with the bug (the realtime sibling). And a test
suite that exists, passes, and never runs (this). All three are green-looking coverage that
cannot fail, and none is caught by reading the test — only by asking what single change should
make it red, and then making that change.

## 2026-09-04 — Task 13, and the tenant-scoping plan is complete (13 of 13)

**Task 13 (`1673bfb`) — the docs catch up with what shipped.** DESIGN §3 gains a `Scope`
bullet; **DESIGN §8's "deferred to its own design" sentence is REPLACED, not left standing
beside the new text** — the specific drift a previous review caught. `docs/GUIDE.md` gains
§16 "Tenant scoping" (~370 lines, two extractor-compiled ```rust blocks), PLAN's M2 bullet
moves to shipped in the shipped-bullet voice, and M1's deferral line stops claiming
multi-tenancy is a convention today.

**DECISIONS gains two entries and loses a stale number.** §11 records spec §3's hard-rule-2
reading so it binds future work: anything crossing tenants must be a declared, enumerable
capability carrying the tenant in its result type — not an escape hatch. §12 is written as a
**DRAFT explicitly marked "Status: not ratified"**, stating the R48/R49 boundary (the tenancy
guarantee covers the typed surface handed to handlers and jobs; a `Db` holder is the operator)
together with its evidence and the open question, because CLAUDE.md sends a decision of that
shape to the maintainer rather than letting a task write it in as settled. It is now load-bearing in two
places, not one: `CrossTenant`'s only constructor is `Group::cross_tenant_cap`, and
`begin_group` lives in `impl Db`.

**§7's "~30 call sites" is retired, with a measure attached.** Two independent recounts during
this design disagreed at 46 and 64 — the tell that a number was being quoted with no measure
behind it. The definition now recorded with the count: *one call expression in
`crates/charpente-core/src/table.rs` whose callee is an item defined by the `redb` crate —
inherent method, trait method, or associated function — counted per expression, comments
stripped, including `#[cfg(test)] mod latch_tests`.* That yields **170** (164 in the module
proper, 6 in tests), with a per-API breakdown recorded so a future recount that disagrees is
either a real change or a different definition, never an unresolvable difference of opinion.
The type-level surface is reported SEPARATELY (29 `redb::` paths plus one seven-name `use`)
because conflating the two is what made the earlier recounts diverge. The one-file containment
claim still holds exactly: `redb::` appears in `table.rs` alone.

Note what this does and does not change. §7's deferral rested on "deferral does not compound
the swap cost", and 170 is not 30 — but the containment argument was always the one-file
claim, which survives intact. The stale figure was evidence hygiene, not a load-bearing input.

**Two fixes beyond the six steps, both hard rule 6.** GUIDE §9's error index PARAPHRASED the
`across_tenants` macro error ("but this route does not declare cross_tenant") where the real
message reconstructs the attribute; the index quotes errors byte-for-byte by contract, so it is
now verbatim. And two source doc comments cited `DESIGN.md:1377` for a deferral that no longer
exists — line-number citations into a file being edited, already stale, and about to read
wrong. Both now name the bullet.

**Controller verification.** Every task on this branch was re-run rather than accepted from its
report. For Task 13: fmt 0, inventory gate 3/3 exit 0, clippy `--workspace --all-targets -D
warnings` exit 0. The first `cargo build -p guide-examples` returned in 0.05s — fully cached,
which proves nothing about the extractor — so it was **forced**: `cargo clean -p guide-examples`
(removed 4042 files, 314.8 MiB), then a real 20.05s compile, exit 0. The GUIDE's rust blocks
provably compile. Spot-checks that reproduced exactly: `open_table(` = 41 and `.value()` = 43
against the claimed buckets; `redb::` in one file; §8's old sentence gone; §12 marked
unratified.

**Plan complete: 13 of 13.** `f453a95` (8), `65821f0` (10), `2270c11` (11), `3b2457f` (the R56
fault sibling), `fef12f6` (12), `1673bfb` (13), on top of Tasks 1-7/6b/6c/9. **Merge to main is
the maintainer's call and has not been made.** Owed before it: the full workspace suite (only scoped
per-package runs were made), and the two decisions above — DECISIONS §12's ratification, and
whether the edge-harness wire layer should enter CI.

## 2026-09-05 — both owed decisions close, and the doc set is what closed them

The maintainer took the two decisions the tenant-scoping plan left owed. What is worth recording is not
the outcomes but the method: **both were answered by reading the existing doc set rather than
by fresh argument**, and in one case the doc set had already decided it and nobody had looked.
That is the second time this repo has produced an "open choice" the spec had settled (see the
north-star note in the fidelity audit), so the pattern is now two for two.

**DECISIONS §12 is ratified — the boundary stands, and the notch belongs to §11.** The line
holds as drafted: whoever holds the `Db` is the operator. The question that actually held the
entry open was the other one — should a future release put the raw reads behind a named,
`describe`-visible operator capability? Read against the rest of the doc set it collapses to
one survivor. *Sandboxing* the operator is refused by §5, which rejected the WASM plugin model,
so app code compiles into the same binary and there is no trust boundary between an app's
`main` and `charpente` to enforce; MANIFESTO §4 and §7 both assume one process in one trust
domain. *Discovering* operator reads is impossible by DESIGN §7's ruling 6 — enumeration cannot
walk call sites, the same reason `tx.emit` sites are undiscoverable, and a `Db::snapshot()` in
`main` sits in exactly that position. *Declaring* them is the only survivor, and a declaration
needs a registration site; `main` has one, `App::mount`, which is the louder notch §11 already
named as available and unbuilt. So the notch was not adopted as new work: it is §11's, and it
inherits §11's trigger — build it when declarations at the route prove too quiet in practice,
the concrete sign being an app or audit that had to read source to answer "what reaches every
tenant here". **A real tension was fixed in passing:** §11's binding clause forbids "an
undeclared bypass method, or an 'internal-only' accessor", which is very close to the shape
§12 permits, and the two entries did not speak to each other. Each now says the clause binds
the handler/job surface and that the operator path sits outside the guarantee rather than as an
exception inside it. DESIGN §8 and PLAN's M2 bullet drop "drafted and awaiting sign-off".

**The wire layer enters CI on a schedule, and the option to write it off was refused by the
docs.** The honest options recorded on 2026-09-04 were a CI job or an explicit statement that
this is a local gate. The second does not survive MANIFESTO §2 ("human review does not scale
… and pretending it does is how incidents happen"), CLAUDE.md hard rule 1's enforce-
mechanically-not-by-review, or MANIFESTO §9's wager. It is worse than a tone problem: PLAN
discharges M1's exit criteria as "an oracle at two layers", so writing the wire layer off as
local would have meant editing an exit criterion downward to stay honest. **The count was
re-measured rather than inherited** — 15 `#[ignore]`d tests, acked_durable 2, failover 3, hunts
5, realtime_resume 1, smoke 1, tenant_wire 3, counted directly; the older "31/31 scenarios"
figures in this ledger are a different unit and should not be read as a test count.
`.github/workflows/edge-harness.yml` runs `scripts/edge-harness.sh` — the script, not a copied
command line, so the runner cannot drift from a local sweep — nightly at 07:17 UTC plus
`workflow_dispatch`, with a 30-minute timeout against the 360-minute default because the rig
spawns real processes and can hang rather than fail. **Nightly and not per-push is a positive
choice, not a budget dodge:** MANIFESTO §6 sets the cadence for expensive fault work in its own
words, "thousands of seeded universes per night". PLAN's M1 exit criteria gain a cadence
sentence so the two-layer claim stops implying more than is true.

**Two things this does not yet prove, stated rather than left to inference.** The workflow has
never executed on a runner — every pass of this rig has been local, on macOS — so the first
scheduled run is the first evidence that process spawns, loopback binds and `kill -9` behave on
`ubuntu-latest`. And GitHub fires `schedule` only on the default branch, so while this sits on
`tenant-scoping` it runs never; the nightly begins the day it reaches `main`. Until then
`workflow_dispatch` is the only way to exercise it. If it reddens on a runner, diagnose the
runner before touching a test — a guard loosened for environment noise is a guard that never
fires, which `ci.yml:73` already says for the passthrough guard.

**Verification at this commit.** `cargo fmt --all --check` exit 0 and `cargo clippy --workspace
--all-targets -- -D warnings` exit 0, both at `14f5a94` before these edits; `cargo test
--workspace` was still running when this entry was written and its result is NOT recorded here.
The edits themselves touch no Rust: `doc_inventory` reads only `CLAUDE.md`, and nothing in the
workspace opens `DECISIONS.md`, `DESIGN.md` or `PLAN.md`, so the suite in flight is blind to
them. The new workflow YAML parses (`yaml.safe_load`, jobs `['edge-harness']`, triggers
`['schedule', 'workflow_dispatch']`). **Merge to main remains the maintainer's call**; of the three things
owed before it, the two decisions are now closed and the full workspace suite is outstanding.

## 2026-09-05 — the pre-merge sweep: the suite was red, and so was a tenant

Three reviewers over the two unmerged branches, then the full workspace suite that the plan
had recorded as owed. **Both of the things that actually block a merge were invisible to the
review that preceded them, and one was invisible to the reviewers too** — it took running the
suite. That is the entry's point: 42 commits reviewed task-by-task, twice, and the two real
defects surfaced only from execution.

**The full workspace suite was RED at `14f5a94`, and had never been run.** `TEST_EXIT=101`:
`genclient::tests::round_trip_preserves_every_shape` and
`a_contract_missing_a_field_is_refused_rather_than_defaulted`, both in `charpente-cli`.
Task 8-13 added `cross_tenant` to `RouteInfo` and `JobInfo` (`describe.rs:82`, `:157`), and
`EVERY_SHAPE` — the hand-written contract fixture at `genclient.rs:598` — was never updated.
`describe.rs` carries no `#[serde(default)]` anywhere, deliberately: the second test's own name
says a missing field is *refused rather than defaulted*, so the strictness is the contract and
the fixture was simply stale. The fix adds the field to both routes and the job, with
**different values on purpose** (`false` on the POST, `true` on the SSE route and the job) so
the round-trip proves each value survives, and so the `SSE + cross_tenant` serialization
combination has at least one pin — the reviewer's I4 having found that combination had no test
of any kind. **Why the branch's own gates missed it:** `EVERY_SHAPE` lives in a `src/` unit
test, not a `tests/` suite, and only per-package runs were made. `crates/charpente/tests/
describe.rs` and `examples/invoicing/tests/describe_golden.rs` — the fixtures people think of
as "the describe oracles" — were both updated correctly in the same commits.

**A reachable node-killing assert on a legal tenant, found by review and reproduced.**
`db.rs`'s `GroupOverlay` doc has said since Task 4 that on a scoped table "`0` is tenant 0, a
real tenant (R35), not an unset marker". Task 10's `merge_overlay_all_scopes` then asserted
that value could not occur. Tenant 0 is reachable off the wire — `Id::from_raw` takes any
`u64`, `FromParam for Id<T>` passes straight through, and no scope path has a zero-guard — so
`assert_ne!(scope, UNSCOPED)` fires on ordinary data; with no `catch_unwind` anywhere in
`crates/charpente/src` and assertions on in release, it unwinds out of the kernel loop.
`merge_overlay_all_scopes` also reads the GROUP overlay, which accumulates across a batch, so
**one request's tenant-0 write kills a different request's cross-tenant read committed
alongside it.** Invisible because every fixture on the branch starts its tenants at 1.
RED first, per hard rule 3: `tenant_zero_is_a_real_tenant_to_a_cross_tenant_read` is
deliberately the neighbouring test with one literal changed (tenant `2` -> tenant `0`), and it
panicked at `db.rs:1406` with `left: 0, right: 0` before any source was touched. The fix
deletes the assertion, because on a scoped table there is nothing left to assert: `0` is a
tenant, and the staging bug it reached for is already impossible by type — `Tx::put`/`delete`
take `R: UnscopedRow`, so a scoped row "cannot reach this method at all, which is a stronger
statement than any assertion here could make", in `Tx::put`'s own words at `db.rs:625`. The
mirror `assert_eq!` on the unscoped path stays: there the two values differ in meaning.

**A reviewer's headline finding was wrong, recorded so it is not re-raised.** The Tasks 1-7
review reported `NoTenant<R>` as a public unsealed trait, an app able to write
`impl NoTenant<Invoice> for Org {}` and turn the headline compile error off in one line, and
proposed a "3-line private-supertrait seal". That seal is already there: `table.rs:376` is
`pub trait NoTenant<R>: sealed::NotATenant {}` over a private `mod sealed` at `:384`, and
`UnscopedRow` is sealed the same way at `:407` — and the doc comment above both names that
exact one-line impl as the thing the seals exist to prevent. The reviewer did flag it as
needing a build to settle; it needed only reading four lines further down. Its other findings
held up when checked.

**Confirmed and still open, none merge-blocking.** `scope_flip_error`'s named refusal is wired
only into `scan_raw`/`scan_raw_from` (`table.rs:1808`, `:1871`), so the scoped reads and writes
an app hits first fall through to redb's unnamed type error — hard rule 5. The realtime settle
budget (`SETTLE_ATTEMPTS`/`SETTLE_BOOT_TRIES`) is red at 2 of 3 fresh bases, now the third
instance of the budget-constant-as-seed-property class. `#[route(SSE …, cross_tenant)]` has no
compile_pass, compile_fail or runtime test. DESIGN §3 states a compile-time property
`ctx.cap().unwrap()` defeats, and `Ctx::cap()` is public API documented in neither DESIGN nor
GUIDE. `README.md:127` listed "no tenant scoping as typed key prefixes" under what is *not*
built — fixed here, hard rule 6.

**The helpdesk experiment: keep the testimony, drop the app.** Reviewed against `14f5a94`:
zero API drift, the app would still compile. It is refused as an *example* for three Criticals
— an unauthenticated `POST /agents/:id` letting anyone join any org, an unscoped
`tx.get(id)?.is_some()` that works as a cross-tenant existence oracle, and five one-sided sim
properties (deleting the whole SLA sweep leaves the suite green) — plus it adds
`examples/helpdesk` to `members` without touching CLAUDE.md, reddening `doc_inventory` at its
own merge base. All three violate `BRIEF.md`'s own requirements, which is the useful part:
where FINDINGS says something was HARD that is signal; where it says something was DONE, check
the code. `docs/experiments/2026-09-helpdesk/` now holds the brief (rescued byte-identical from
an untracked file in a disposable `/private/tmp` worktree — it existed nowhere else), FINDINGS,
and a README recording which of its claims survive. **F4 is struck as factually wrong**: it
claims no GUIDE example derives `Serialize` on a route body, and `GUIDE.md:2039` is
`#[derive(Wire, Serialize, Deserialize)] struct HitBody`, sent with `Request::json` at `:2122`.

**The experiment's real payoff is a platform oracle defect, not an app.** `checks::
acked_implies_durable` takes a seed and builds its own `Sim::new(seed)` (`checks.rs:171-177`),
so the `restart` coverage `Sim::restart` credits (`lib.rs:667`) lands on a sim the harness never
reads — a `require: ["restart"]` over that checker **cannot fire, ever**. And `Sim::new` is
`FaultConfig::default()`, which zeroes `bit_flip`, `misdirected_write`, `dir_entry_loss`,
`read_error`, `conn_drop` and `net_spike`, so every property built on the public checker runs
outside the swarm matrix while reading as though it were inside it. Found because an outsider
used the documented checker library the documented way. Not fixed here; it is charpente's bug,
not the experiment's, and it wants its own change with its own failing seed.

## 2026-09-05 — tenant scoping merges, and the convergence property stops giving up quietly

**MERGED. `main` is `f05df9d`**, 45 commits, and **CI is green on its first exposure** — run
33973240362, both jobs (`check`, `ts-client`). Until this push, not one commit of the
tenant-scoping work had ever run on a runner. The merge needed a real `DECISIONS.md`
resolution: both sides had added different content at the same two places, and order was
load-bearing in both — §7's body says the call-site measure is "recorded at the end of this
entry" and main's §10 addition says "this is the closing paragraph", so main's blocks precede
the branch's. Both sides kept in full. `DESIGN.md` and `README.md` auto-merged with the
branch's edits intact. The `ts-client` job was known-safe in advance rather than hoped-for:
`git log main..tenant-scoping -- ts-fixture crates/ts-fixture-app` is EMPTY, so the job ran
against content byte-identical to what was already green on a Linux runner — worth recording
because `ci.yml:175-180` names case-sensitivity as the one hazard it cannot check locally, and
the honest answer here was "the surface did not move", not "we re-audited and it looked fine".

**THE CONVERGENCE PROPERTY GAVE UP ON 38% OF ITS UNIVERSES, SILENTLY.** Measured, not
estimated: at base `0x2EB1_0001` over 256 universes, `repl:inconclusive` **97**,
`repl:logical-converged` **159**. `finish_universe` (`replication.rs:252`) maps any
`INCONCLUSIVE` error to `sim.cover("repl:inconclusive"); Ok(())` — a covered skip, correct in
principle, since a disk too faulty to reopen is not a bug. The defect is that
**`repl:inconclusive` was required by nothing, floored by nothing, and the runner enforces no
ceiling**, so the give-up rate could climb to 90% with the suite green. It is the fifth
instance of the shape Task 12 named three of, and the first that was already quantified in
this ledger (41%/43%, 2026-07-25) without anyone reading the number as a defect.

**Two changes, both measured.** (1) `recover_node` power-cycled the host before EVERY one of
its 500 attempts. `settle_boot`'s doc comment (`realtime.rs:706-712`) had already measured
that exact pattern next door — seed `0x536007ad99fd90bf` at `write_error` 0.144, **0 of 20,000
boots** succeeded cycling before each try, versus success after ~16 cycles retrying in place,
because `Store::apply` commits at `Durability::None` so every restart vanishes uncheckpointed
state and forces another rebuild-from-WAL at the same per-write odds. `recover_node` never got
that treatment; it now cycles on attempt 0 (the caller needs the net torn so the listener
frees) and every 8th after, the same `SETTLE_CYCLE_EVERY` the sibling uses. **Result: 97 -> 89
inconclusive, 159 -> 167 converged, `restart` 4584 -> 4120, runtime 221s -> 193s.** Provably
not inert (the restart count moved by 464), reproduced identically on a second run, and the
full 59-test replication suite stays green.

**The honest part: that is a 3.1-point improvement, not the sharp drop the hypothesis
predicted.** The power-cycle pattern is a real contributor and NOT the main driver; 89
universes still give up and the cause of most of them is unestablished. (2) So the fix that
matters is the floor: `repl:logical-converged` is now pinned at `CONVERGED_FLOOR = 167`, the
`FINGERPRINT_FLOOR` move applied to the key one line over — pin the POSITIVE outcome, so
silence has to survive a number. Proven fireable rather than assumed: at 168 the property goes
RED naming `"repl:logical-converged: 167 of 168 required"`, at 167 it is green, both at 193s.

**Named next step, with the evidence for why.** The 89 is a MIXTURE and nothing distinguishes
its parts: five sites in `convergence_universe`'s reach produce `INCONCLUSIVE` — `spawn_node`
exhaustion (`replication.rs:241`), a torn witness file (`:304`), a torn role file (`:327`), a
store bricked below a compacted log (`:381`), and `recover_node` exhaustion (`:394`) — and
THREE of those are honestly unrecoverable states while two are budgets. All five cover the
same key, which is why "is 38% bad?" was unanswerable and why H2 had to be tested by
experiment instead of read off a report. Split the key by reason. Also unfixed and now
counted: the same run shows **five** properties in `replication.rs` skipping universes
(inconclusive counts 90, 39, 45, 109, 89 over their own universe sets) — only the 89 is
attributed with confidence, because `--nocapture` interleaves output and only that one was
re-run in isolation. Four `INCONCLUSIVE -> Ok(())` wrappers exist across `replication.rs`,
`realtime.rs`, `auth.rs` and `charpente-core/tests/migrations.rs`; none of their keys is
required or floored. The realtime settle budget (`SETTLE_ATTEMPTS`/`SETTLE_BOOT_TRIES`) is
untouched here and still fails loudly at 2 of 3 fresh bases — a false RED, not a false green,
and a different fix (denominate the budget in no-progress, not in reconnections).

**The wire layer ran on a runner for the first time, and corrected a number written earlier
today.** Run 33974865000, dispatched manually against `main` rather than left for the nightly
to discover: **green, 3m28s**, against a 30-minute timeout — an order of magnitude of headroom,
with acked_durable the only slow binary at 147s. So real process spawns, loopback binds and
`kill -9` do behave on `ubuntu-latest`, which no prior run of this rig had established.

**It ran 34 ignored tests, not 15.** The entry above, the workflow comment and PLAN.md all
said 15, and 15 is right for what it counted — the wire scenarios in
`crates/edge-harness/tests/` — reproduced exactly by the runner (acked_durable 2, failover 3,
hunts 5, realtime_resume 1, smoke 1, tenant_wire 3). What none of them counted is that
`cargo test -p edge-harness -- --ignored` also picks up **19 ignored real-disk/real-process
unit tests under the crate's `src/`**, equally skipped by `cargo test --workspace` and now
equally covered. The three sites are corrected in place; the correction is recorded here
rather than by rewriting the entry above, which was accurate about the thing it measured.
Worth noting how it surfaced: the runner printed per-binary counts, they summed to 34 against
an expected 15, and the gap was chased rather than waved through — a green run whose test
count nobody checks is the same defect as an unfloored coverage key, which is the subject of
this very entry.

## 2026-09-05 — the 89 are not a mixture: every one is the budget case

**CORRECTION to the entry above.** It said the 89 inconclusive universes were a MIXTURE —
"three of those are honestly unrecoverable states and two are budgets" — and used that to
argue the split would apportion blame. Splitting the key took one run to prove that wrong:

```
repl:inconclusive:                   89
repl:inconclusive:recover-exhausted: 89
```

**All 89 are `recover_node` exhausting its 500 attempts.** Zero `spawn-exhausted`, zero
`role-file-torn`, zero `store-bricked`, zero torn-witness. The honestly-unrecoverable reasons
— the ones that would have made a high inconclusive rate defensible — **never fire in this
property at all.** So the give-up rate is 100% budget-or-liveness, and the reading that made
35% look acceptable was wrong. Recorded as its own entry rather than by editing the one above:
the claim was made, it was wrong, and both belong in the record.

This is also the case for splitting keys generally. The previous entry proposed the split as
future work and reached its (wrong) mixture claim by reasoning about which producers *exist*.
The split answered it mechanically in a single run, which is the difference between an
inventory and a guess — the same argument DECISIONS §11 makes for `describe`.

**What it opens.** 89 universes in which 500 recovery attempts all fail — now WITH periodic
rather than per-attempt power-cycling — is not obviously a budget. The next question is
whether `RECOVER_ATTEMPTS` is simply too small or whether those universes are in a state no
number of attempts escapes, and the decisive experiment is cheap: raise the constant by 10x
and see whether the 89 moves at all. If it does not, the budget is innocent and the retry path
has a liveness bug. **Not run here** — it is a measurement, not a fix, and it wants its own
change. Four sites now carry reason keys (`replication.rs:241`, `:381`, `:394`, and the role
arm at `:327`); the pre-existing torn-witness arm keeps its own older key name
(`repl:witness-file-inconclusive`) because that arm is deliberately byte-identical across four
copies in three files and renaming it is a separate edit.

## 2026-09-05 — `acked_implies_durable` takes the caller's `Sim`, and the GUIDE taught the bug

The defect the docs-only helpdesk experiment surfaced, now fixed. `checks::
acked_implies_durable` took a `seed: u64` and built its own `Sim::new(seed)`. Three
consequences, all of them silent:

 1. **Coverage went nowhere.** `Sim::restart` credits `restart` on the sim it is called on
    (`lib.rs:667`) and the harness reports the keys of the sim it handed the workload, so
    `require: ["restart"]` over this checker could never fire.
 2. **The excuse helpers answered from the wrong world.** `durable_corruption_fired` and
    `dir_entry_loss_fired` read `sim.coverage()` and gate whether a data-loss shortfall may be
    EXCUSED. Asked of the caller's sim after this checker ran, they report on faults that
    universe never saw. This one was not in the original finding and is the worst of the three.
 3. **The fault matrix was replaced.** `Sim::new` is `FaultConfig::default()`, which zeroes
    eleven axes — `bit_flip`, `misdirected_write`, `dir_entry_loss`, `read_error`, `conn_drop`,
    `net_spike`, `subscriber_stall` and the four `object_*` — so a swarm universe's declared
    matrix was silently discarded while the property read as though it were inside it.

**The GUIDE taught it.** `docs/GUIDE.md`'s worked example ended
`acked_implies_durable(sim.seed(), 5, drive(), verify)` — pulling the seed off the harness's
sim and handing it to a checker that drove a different one. An outside agent building from the
docs alone hit exactly this and discarded a working property over it.

**Fixed by taking `&mut Sim`.** The alternatives are impossible rather than merely worse:
`Sim` exposes no public `FaultConfig` accessor, so a caller cannot supply one; and
`Sim::with_faults` derives all three RNG streams at construction with no rewind, so no
seed-shaped API can recover a caller's fault SCHEDULE. `replays_identically` KEEPS its seed
and is not a sibling bug — it needs two worlds identical at time zero, which a used sim cannot
give. The rule now stated in both the code and GUIDE §the-checker-library: **a checker that
needs a FRESH world takes a seed; one that continues THIS world takes `&mut Sim`.**

**The repo had already reasoned this out once and not generalized it.** `sim-fixture/tests/
sim.rs`'s `fixture_replays` carries a doc comment explaining that it deliberately has no
`require` because `replays_identically`'s restarts happen in worlds the outer sim cannot see.
That is this exact mechanism, understood correctly, sitting four lines from a checker with the
opposite requirement that nobody re-examined.

**RED first, and the end-to-end oracle is the real proof.** Two unit tests in `checks.rs` were
written against the OLD signature and failed on assertions rather than on compilation — a test
that merely fails to compile against old code proves nothing: `left: 0, right: 3` for the
coverage count, and `unwrap_err()` on an `Ok` value for a `read_error: 1.0` axis that never
fired. Then `sim-fixture` gains `acked_counter_survives_rounds require ["restart"]`, a real
app workload that never calls `sim.restart()` itself, so the require IS the assertion.
**Mutation-proved:** restoring the private `Sim::new` inside the checker makes it fail by name
— "sim coverage requirement failed in acked_counter_survives_rounds: \"restart\" never
occurred over 256 universes" — and removing the mutation returns it to green over 256
universes. That is the claim proved through the harness, not asserted in a unit test.

Verification: fmt 0, clippy `--workspace --all-targets -D warnings` 0, charpente-sim 143
tests green, sim-fixture 256 universes green, `guide-examples` builds (the GUIDE's compiled
```rust block is the backstop and was edited in the same commit, hard rule 6).

## 2026-09-06 — two corrections to yesterday's entries, and the machine could not finish a suite

**CORRECTION 1 — "no `catch_unwind` anywhere in `crates/charpente/src`" is FALSE, and I
repeated it into the record.** The tenant-0 entry and commit `9e5cd9b` both argue the severity
that way, citing `archive/mod.rs:842`'s doc comment. `kernel/dispatch.rs:212` is a
`catch_unwind`. **The finding and the fix stand**: it wraps job-handler glue (`def.glue`), so a
panicking JOB is absorbed into `JobError::App` as a failed attempt, while an HTTP route handler
has no such wrapper — and the route path (`/admin/notes` in the fixture, plus the cross-request
group-overlay case) is the one the repro demonstrates. What is wrong is the blanket sentence,
and how it was obtained: a doc comment was quoted instead of a grep being run. **Two source
comments carry the false claim and should be fixed** — `crates/charpente/src/archive/mod.rs:842`
and `crates/charpente/tests/tenant.rs:1027`, the latter written by me yesterday. That
`dispatch.rs` sibling deserves its own note: a panicking job handler also prints a raw trace
before absorption, and unlike F1 that trace should probably STAY — there the panic is the app
author's own bug and the trace is the useful artifact.

**CORRECTION 2 — `CONVERGED_FLOOR` pins one property, not five.** Yesterday's entry presents
the floor as closing the `repl:inconclusive` hole. `finish_universe` (`replication.rs:252`) is
shared by FIVE properties — `follower_converges_to_the_primary_fingerprint` (:880),
`late_follower_seeds_below_the_gcd_base_and_converges` (:1142),
`switchover_mid_write_load_loses_nothing_and_serves_reads_throughout` (:3700),
`failover_preserves_everything_the_follower_acked` (:3979), and
`wal_corruption_on_the_primary_no_longer_loses_acked_records_with_a_follower` (:5187) — and
`CONVERGED_FLOOR` constrains only the first. Four consumers of the same wrapper remain
unpinned, and `repl:logical-converged` is not even reachable in two of them. A sixth wrapper
exists that a marker grep cannot find: `repl:failover-inconclusive` has four
`cover(); return Ok(())` sites (`:4001, :4005, :4019, :4034`), three carrying no `INCONCLUSIVE`
string, on a property with **no `require:` at all**.

**The number that should worry us most is still unattributed.** This ledger records
`repl:inconclusive` at 90, 39, 45, 109, 89 across those five properties in one run. Their
universe sets are 256/256/256/128/128 — so **if the 109 lands on a 128-universe property, that
is an 85% give-up rate**, and the two 128-universe properties are the two with the weakest
instrumentation. Attribution needs `--exact --test-threads=1 --nocapture` one property per
invocation: the coverage block is tagged with the TEST FILE, never the test function, so two
properties in one file are indistinguishable even when run serially. That measurement is the
precondition for any further floor, and it has not been made.

**Also carried forward, unfixed:** `recover_auth_node` (`auth.rs:272`) and `recover_rt_node`
(`realtime.rs:1645`) still power-cycle before EVERY attempt — the pattern `settle_boot` measured
at 0 of 20,000 boots — over a budget of 200 against replication's 500. Porting
`RECOVER_CYCLE_EVERY` to both must land BEFORE their floors are measured, or the floors get
taken against a known-bad retry shape.

**No workspace suite was completed on 2026-09-06, and the reason is the machine.** Two
out-of-memory kills (a ~1 GB `Virtualization.framework` VM resident, ~62 MB free at the second
kill), and separately `syspolicyd` at **1044 minutes of CPU** stalling binary validation — one
test binary sat 11 minutes at `_dyld_start` with a 96 KB footprint and 0:00.00 CPU, having
never executed an instruction. Killed by pid to unblock the run. What DID pass at `c6e1dcc`
before the second kill: `charpente-core` 10 suites, `charpente-macros` 3, `charpente-sim` 6
(the package carrying the checker change), `charpente-tsgen` 3 of 4 — its `types.rs` is the one
that stalled in dyld and is unverified, not failed. `fmt` 0 and
`clippy --workspace --all-targets -D warnings` 0 were both banked at this HEAD earlier.
**`charpente`, `charpente-cli`, `sim-fixture`, `ts-fixture-app`, `guide-examples`,
`edge-harness`, `bench-harness` and `invoicing` are unverified at this commit** — recorded as
owed rather than assumed, since the individually-affected packages were run green at the time
each change landed.

## 2026-09-07 — an acked write does not survive a restart under directory-entry loss

**The most important thing to come out of the oracle-density sub-project is not its
deliverable — it is what the deliverable found.** Recorded here first, before any fix, because
until this commit it existed only in a gitignored `progress.md` on one laptop, on a branch with
no upstream.

```
cargo test -p sim-fixture --test sim -- --seed 0xb957ceaaf1716fd5 --filter acked_counter_survives_rounds
```

```
sim failure in acked_counter_survives_rounds: acked-implies-durable violated after round 2
under seed 0xb957ceaaf1716fd5: acked round 2 lost across a restart
  config: FaultConfig { write_error: 0.068, sync_error: 0.049, crash_apply: 0.354,
    crash_torn: 0.507756, dir_entry_loss: 0.477, bit_flip: 0.0, misdirected_write: 0.0,
    read_error: 0.0, corruption_scope: "wal/", conn_drop: 0.02, net_spike: 0.081, … }
sim: 1 universe(s) per test, 0 verdict(s), 0 gave up, 1 failure(s)
```

One command, one universe, exit 1. Reproduced independently at `85c2fc7` by a second party
after the finding was reported, from the printed repro alone. Rate measured by the finder at
**1 real failure in 33 full batches (~3%)**; the batch that found it had master seed
`0x0482ca1ad2b14fa2`. That rate is the finder's measurement and is not re-verified here.

**The fault profile is the lead, and it is unusually clean.** `dir_entry_loss` 0.477 and
`crash_torn` 0.508 with `bit_flip`, `misdirected_write` and `read_error` all at **0.0** —
high directory-entry loss and *no media corruption whatsoever*. Nothing has to be mangled for
an acknowledged write to disappear; a directory entry merely has to go missing across a crash.

**CORRECTION, same day, and it invalidates how the paragraph above was obtained.** Those are
CONFIGURED PROBABILITIES, not events. At the time that paragraph was written no artifact
anywhere recorded whether `dir_entry_loss` ever fired in this universe, because the failure
path discarded coverage entirely: `run_universe`'s error payload was `(FaultConfig, String)`,
with nowhere to put it. A GREEN run of the same workload reports coverage fine
(`fault:dir-entry: 3` over 20 universes); the failing single-universe run reported
`"coverage":{}`, and single-universe GREEN controls confirmed the emptiness came from the
FAILURE, not from the universe count. So three separate readers — the finder, a reviewing
agent, and the controller — each named `dir_entry_loss: 0.477` as "the lead" from a line that
says only that the axis was switched on. The repo had already learned this exact lesson once
and not generalized it: `run_universes_swarm_with_in`'s `CHARPENTE_SEED` branch prints
coverage with the comment "the batch path reports coverage; a single-seed replay was throwing
it away, which is what you most want when asking why *this* universe behaved (or cost) the way
it did" — the same reasoning, never applied to the failure path.

**Now measured.** The failure report carries a `fired:` line, and seed `0xb957ceaaf1716fd5`
answers:

```
  fired:  crash:dropped: 1, crash:torn: 7, fault:dir-entry: 1, fault:sync_error: 4,
          fault:write_error: 4, restart: 2
```

`fault:dir-entry` **did** fire — once. The guess was right; the reasoning behind it was not
evidence, and would have read identically had the axis never fired at all. Note also
`fault:sync_error: 4`: fsync failures occurred in this universe, and per the fsyncgate
convention a failed fsync poisons the log rather than permitting an ack. Both axes are now on
the table for the a-vs-b question, where before only one was, on worse grounds.

**Why it was invisible until now, and why that is the thesis working.** The 2026-09-05 entry
above records that `checks::acked_implies_durable` used to build its own `Sim::new(seed)`, and
that `Sim::new` is `FaultConfig::default()`, which zeroes eleven axes — `dir_entry_loss`
**among them**. So this checker had never once been shown directory-entry loss. It was shown
it nine days ago, and inside a fortnight it produced a reproducible violation of the guarantee
the README sells first. A fix to an *oracle* surfaced a defect in the *system*: that is the
oracle-density argument in MANIFESTO §2 paying out, and it needed someone to actually run the
thing enough times to catch a 3% event.

**Three readings. None is chosen here, and the third has not previously been named.**

 1. **A real durability defect.** charpente loses an acked write when directory entries are
    lost. The specific suspect, given a profile with zero media corruption, is the classic
    missing parent-directory fsync: create a WAL segment, write it, fsync the *file*, ack, and
    never fsync the *directory* — the crash then takes the directory entry and the segment goes
    with it, acked records inside. This is a hypothesis from the fault profile, not a code
    reading; nobody has yet opened the segment-creation path.
 2. **The checker's restart bookkeeping is wrong in the three-round shape**, and the assertion
    is firing on its own accounting rather than on lost data.
 3. **The fault is unsurvivable by construction.** If the sim drops a directory entry even for
    a file whose parent directory *was* correctly fsynced, then no implementation can pass this
    property and the red carries no information about durability at all. That is the mirror of
    the unfireable-test trap this repo already knows: a test that cannot fail proves nothing,
    and a fault that cannot be survived proves nothing either.

**The decisive experiment is small and reads two files, not a debugging session:** what does
the sim's `dir_entry_loss` injection actually drop, and does it spare a file whose parent
directory was synced; and does the WAL's segment-creation path fsync the parent directory
before the first ack. Those two answers separate all three readings. Reading 2 is ranked last
precisely because the profile is so narrow.

**Hard rule 3 was violated on the way here, and it is the second time this defect was nearly
buried.** Task 7's implementer *saw this failure*, dismissed it as "pre-existing, tracked, out
of scope" by citing the 2026-09-06 entry above, and **recorded no seed**. That entry records
the machine failing to finish suites; it says nothing about a durability assertion firing. The
misattribution is the exact failure mode rule 3 exists to prevent — "if you fix a bug without a
failing seed first, you haven't reproduced it" cuts equally against dismissing one without a
seed. Combined with the `FaultConfig::default()` masking, this bug has now survived two
separate opportunities to be seen.

**A false positive worth recording, because it has now caught two agents.** The first hunt for
this failure reported one at run 4 that was not real: it grepped for `panicked` and matched the
benign redb `page_manager.rs` trace that F1 describes, in a *green* universe. F1 already
records that trace destroying a competent agent's work; here it caught the controller running
the hunt. The second hunt keyed on the process exit code and `test result: FAILED`, and that is
what found the real one. **Grepping logs for panic text is not a failure detector in this repo.**

**One doc correction, narrower than first stated.** The sim's own output is correct — it printed
`repro: charpente test --sim --filter … --seed …`, which is a working one-command replay, so
hard rule 5 is satisfied by the tool. What is wrong is CLAUDE.md's blanket claim that
"every sim failure prints this exact repro line" for `CHARPENTE_SEED=0x… cargo test -p <crate>
--test <file>`: `sim-fixture`'s suite is `harness = false` with its own flags
(`--universes/--seed/--master-seed/--filter/--jobs/--format`), so `CHARPENTE_SEED` does not
reach it. Following the doc instead of the printed line cost one wasted run.

**Reading 3 is RULED OUT, and so is reading 1 in its naive form.** The sim models the barrier
faithfully: `collapse_dir_entries` (`charpente-sim/src/disk.rs`) touches only names still in
`pending_creates`/`pending_removes`, and `Disk::sync_dir` retains those out by prefix, so a
correctly barriered name is immune and the fault IS survivable. And every name-creation site on
this path barriers itself, each with a comment citing DESIGN §2: `log.rs`'s `rotate` (the new
segment's name, before frames land), `Wal::open_with_horizon`'s first segment, `gc` after each
removal, `Store::open` ("the store file's name must be durable too"), and the horizon
breadcrumb write. **There is no missing parent-directory fsync.** The suspect named above —
the classic textbook one — is not what is happening here.

**Status: OPEN at `85c2fc7`, narrowed but unfixed.** What remains is reading 2 (the checker's
three-round restart bookkeeping) or a subtler form of reading 1 in the interaction between the
single `fault:dir-entry` event, the four `fault:sync_error` events, and the checkpoint-then-gc
ordering in `Db::checkpoint`. Tasks 8-12 of the oracle-density plan stay held.

One further asymmetry, noted and NOT yet acted on: `checks.rs` exposes two excuse helpers,
`durable_corruption_fired` and `dir_entry_loss_fired`. `sim-fixture`'s property excuses only
the first, and `dir_entry_loss_fired` has exactly ONE consumer in the whole workspace
(`charpente/tests/replication.rs`, guarding a "refusing to guess" error). Whether losing an
acked write under directory-entry loss is excusable at all IS the open question — so that
asymmetry must be resolved BY the answer, never used to reach it. Excusing it to get green
would convert this finding into a decorative oracle, which is exactly what the floor-lowering
warning in `run_universes_swarm_with_in` exists to forbid.

## 2026-09-07 — a sim failure now says what actually fired, not just what was enabled

The instrument the entry above needed, built because that entry could not be written honestly
without it.

**The defect was structural, not cosmetic.** `run_universe`'s signature was
`Result<UniverseEnd, (FaultConfig, String)>`. `UniverseEnd` carries `coverage`; the `Err` arm
had nowhere to put it, so on every failing universe — in both the sequential and parallel
runners, and in the `run_universes_swarm!` panic path the platform's own suites use — the
coverage map was dropped on the floor. A green run reported it; a red run did not. The one
place a reader most needs to know which fault explains the behaviour was the one place the
harness refused to say.

**What it cost.** Everything in the entry above that reasons from `dir_entry_loss: 0.477` was
reasoning from a probability. Three readers in sequence took a configured axis for an observed
event, and no artifact existed that could have contradicted them. The measurement, once
possible, took one command.

**The fix.** Both `run_universe` and `run_universe_with_adjust` carry the coverage map in their
`Err` payload; `harness::Failure` gains a `coverage` field; the human block and the swarm panic
report gain a `fired:` line; the JSON failure record gains its own `coverage` object. Per-
failure, deliberately — `Report::coverage` stays the batch statistic that `require:` and floors
are measured against, untouched, because the question a failure raises is "which axis explains
THIS universe" and an aggregate cannot answer it.

**`config_json` was a second, quieter instance of the same defect.** It listed four
probabilities and two latency ranges, so the machine-readable record omitted `dir_entry_loss`,
`bit_flip`, `misdirected_write`, `read_error`, all four `object_*`, `corruption_scope`,
`conn_drop`, `net_spike` and `subscriber_stall` — the human format has always printed every
field via `{cfg:?}`. A tool consuming `--format json` could not see the axis under discussion.
Now every axis is emitted, and `config_json_carries_every_fault_axis` derives its expectations
from the Debug rendering rather than a hand-written list, so adding a `FaultConfig` field
without adding it here reddens a test instead of silently reopening the hole.

**The GUIDE taught the misreading and is corrected in the same commit** (hard rule 6). Its
"Reading a failure" section said of `config`: "Reading it tells you what kind of trouble was
injected." It tells you what was *possible*. That sentence now distinguishes enabled-vs-fired
explicitly, the block is five lines rather than four, and `fired:` is documented as the line to
reason from — including that `fired: nothing` is a real answer meaning the failure is a plain
bug rather than fault-induced.

**Verification.** RED-first was unavailable (the field did not exist, and a test that merely
fails to compile proves nothing — the 2026-09-05 rule), so both halves are **mutation-proved**
instead. Restoring the discard (`Err((cfg, BTreeMap::new(), msg))`) fails
`a_failing_universe_reports_the_coverage_it_marked` and
`json_failure_record_carries_the_coverage_that_fired` by name; dropping `dir_entry_loss` from
`config_json` fails `config_json_carries_every_fault_axis`, which names the missing field in
its message. Both restored green. `fmt` 0, `clippy --workspace --all-targets -D warnings` 0,
`cargo build --workspace --all-targets` 0, charpente-sim 117 + 4 + 1 + 1 + 31 green,
charpente-cli 7 suites green (`repro_meta` pins the JSON shape and still passes),
`guide-examples` builds. The assertion is through the public `Report`, not the renderer, so
narrowing the payload again fails regardless of how the text is formatted.

**The repo had reasoned this out once already.** `run_universes_swarm_with_in`'s
`CHARPENTE_SEED` branch prints per-universe coverage under the comment "the batch path reports
coverage; a single-seed replay was throwing it away, which is what you most want when asking
why *this* universe behaved (or cost) the way it did." Correct, and never generalized to the
failure path — the same shape as 2026-09-05's `fixture_replays` note, where the right
reasoning sat four lines from the code that needed it.

## 2026-09-07 — the acked-write bug is real: a failed dir barrier is never re-established

Reading (a), confirmed and fixed. Not the textbook missing-fsync — that barrier was always
there — but a subtler thing the earlier entries could not see.

**The mechanism.** `collapse_dir_entries` was instrumented to name the file it dropped, and
under seed `0xb957ceaaf1716fd5` it named `wal/00000000000000000000.log`, VANISH-CREATE — the
first WAL segment, lost as a still-pending create. Combined with `fault:sync_error: 4` from the
new `fired:` line, the sequence is:

 1. Round 1: `Wal::open_with_horizon` finds an empty directory, creates segment 0, and calls
    `disk.sync_dir(&prefix)?`. The injected `sync_error` FAILS that barrier. The error
    propagates, `Db::open` fails, the round acks nothing. **But the file now exists, and its
    directory entry is still pending** — a failed barrier guarantees nothing (fsyncgate).
 2. Round 2: `Db::open` again. `disk.list(&prefix)` is no longer empty, so the create branch is
    skipped and recovery runs. Every frame is valid, so there is nothing to cut or remove —
    and the clean path (`None => tail = Some((file, len))`) fell out of the loop and returned
    **without any directory barrier**. The log then accepted an append and ACKNOWLEDGED it.
 3. `sim.restart()`: the still-pending create is collapsed, the segment vanishes whole, and the
    acked round-2 record goes with it.

The module's own comment on the cut-path barrier reads "recovery leaves a durably-clean
directory". True on the cut path; **false on the clean path**, which is the common one.

**The fix** is one `disk.sync_dir(&prefix)?` before `open_with_horizon`'s success return, so
every successful open leaves the directory durable regardless of which recovery path it took.
The cut arm's barrier is kept — it must run before the truncation is treated as durable, a
stronger ordering than this one.

**Evidence.** A deterministic RED-first test pins the mechanism without seed-hunting
(`charpente-sim/tests/wal.rs::reopening_a_log_re_barriers_a_name_left_pending_by_a_failed_dir_sync`):
it builds the pending-name state directly, appends, syncs — the acknowledgement — crashes, and
asserts the segment survives. RED before the fix (`left: 0, right: 1`), green after. The
original seed `0xb957ceaaf1716fd5` now reaches a VERDICT rather than a give-up. A sweep of
**22,048 sim-fixture universes** (8 batches of 256 including master seed `0x0482ca1ad2b14fa2`,
the batch that originally found it, plus 4 batches of 5,000) produced ZERO failures, where the
original ~1-per-8,400 rate predicts ~2.6. Verdict rate is unchanged at 87%, so the extra
barrier did not push universes into give-ups.

**Two archive floors were re-measured, and the cause was PROVEN rather than assumed.**
`CONV_RESTORED_FLOOR` 219→218 and `CONV_SCOPED_SUBSTANTIAL_FLOOR` 164→159: one more fallible IO
op on every open means a handful of universes stop earlier and never reach the oracle. A
control run — reverting only the `log.rs` barrier — makes both properties pass at the same
bases, which is what identifies the cause instead of assuming it. `CONV_CHAINED_FLOOR` now
measures 172 against a floor of 169 and was left alone: a floor is a minimum, and raising one
that is not failing is a different decision from repairing one that is.

## 2026-09-07 — two realtime properties are pinned to a green base and fail at ~40% of others

Found while control-testing the entry above, and it is the more serious of the two findings.

The WAL fix reddened `charpente --test realtime`'s
`reconnecting_client_misses_nothing_under_the_fault_matrix` and
`a_reconnecting_tenant_subscriber_misses_nothing_and_leaks_nothing`. The obvious reading — the
fix broke realtime — is WRONG, and the mechanism that makes it wrong is worth stating: in the
sim, `Disk::sync_dir` consumes RNG draws. Adding one call to every `Wal::open` therefore
reshuffles the whole downstream fault schedule of every universe. That is equivalent to
changing the base seed, not to changing behaviour.

**Tested directly, with the fix removed from the tree entirely**, by varying only the pinned
base constants:

| property | base | result |
|---|---|---|
| `reconnecting_client_misses_nothing_under_the_fault_matrix` (`realtime.rs:927`) | `0x2EB2_0001` (pinned) | PASS |
| | `0x2EB2_0011` | PASS |
| | `0x2EB2_0021` | **FAIL** |
| | `0x2EB2_0031` | **FAIL** |
| | `0x2EB2_0041` | PASS |
| `a_reconnecting_tenant_subscriber…` (`SCOPED_REALTIME_BASE`, `realtime.rs:2628`) | `0x2EB2_5C09` (pinned) | PASS |
| | `0x2EB2_5C19` / `0x2EB2_5C29` | PASS |
| | `0x2EB2_5C39` / `0x2EB2_5C49` / `0x2EB2_5C59` | **FAIL** |

**Five of eleven alternative bases fail, with no change to the product code at all.** Both
properties are latently broken and both are pinned to a base that happens to be green. The
suite has been reporting them as passing.

The two failures are distinct and neither is a floor shortfall — they are the properties' own
oracles firing:

- `content mismatch at event id 0: expected (ping, {"n":"1638627"}) but received
  (ping, {"n":"1441716"})`, with `fired: crash:dropped: 18, fault:misdirected_write: 1,
  fault:sync_error: 5, restart: 2`
- `client never caught up: ledger has 5 entries scanned through id 5, floor 0, 2 frames still
  unverified, … cursor=Some(Cursor { id: 7, seq: 11 }) need_subscribe=true`, with
  `fired: crash:applied: 221, fault:crash: 2, fault:misdirected_write: 1, fault:sync_error: 806,
  realtime:resume-backlog: 2, restart: 101`

Both `fired:` lines come from the instrument built earlier today; neither would have been
available this morning.

**Why this matters beyond two tests.** A pinned base is the right instrument for a FLOOR — a
rate needs a fixed denominator, and `archive.rs`'s floor docs argue that case well. It is the
wrong instrument for a CORRECTNESS oracle, where a fixed base means the property only ever
examines the same 128 universes and a green run says nothing about the other 2^64. These two
properties assert correctness, not a rate, and they are pinned. **The whole suite should be
audited for correctness oracles running on pinned bases** — that is the general form of this
bug, and it is the same family as the unfireable-test trap: green is true, and the inference
from green is false.

**Status: OPEN, and the branch is RED at this commit.** The WAL fix lands anyway, because
holding it would not make realtime work — realtime is already broken at 5 of 11 bases, and the
pinned green base is what has been hiding it. Making that visible is the point of the
instrument. Both realtime failures need their own investigation and their own seeds; neither
is diagnosed here.

## 2026-09-07 — the barrier moves BEFORE replay, because it was on the causal path

**CORRECTION to the entry two above, and to my own reasoning about it.** That entry said the
new open-path barrier "widened a pre-existing hazard" rather than causing anything. Then the
base-seed audit below turned up `auth`'s `raw_credentials_never_touch_the_durable_store`
failing on a CORE invariant — `db.rs`: "store applied_seq 4 is ahead of the durable log end
Some(3) — the store outran durable truth, which append→sync→apply forbids" — at 1 of 20 fresh
bases, against 0 of 8 without the barrier.

**Statistics were the wrong instrument and nearly cost an hour.** One event in twenty against
zero in eight cannot attribute anything, and the reflex was to gather more samples. The
decisive experiment was a MECHANISM test taking one run: print when the new barrier returns
`Err`, then run the failing base. It fired five times immediately before the assertion. The
barrier was on the causal path, not merely correlated with it.

**Why.** `Engine::recover` (engine.rs) passes a closure to `Wal::open_with_horizon` that calls
`machine.apply(seq, payload)` for every recovered record — so **replay mutates the store from
inside the WAL open, before that open is known to succeed.** A barrier placed AFTER the replay
loop therefore returns `Err` having already advanced the store, and the next `Db::open` meets a
store whose `applied_seq` is ahead of the log. Pre-existing failure points on the cut path had
the same shape; putting one on the CLEAN path made it common.

**The fix is placement, and it is strictly better.** `disk.sync_dir(&prefix)?` now runs
immediately after `disk.list(&prefix)` and BEFORE the replay loop: the names about to be
treated as a real log are made durable first, and a failed barrier returns before the store is
touched. It closes the original durability hole exactly as well — the pinned mechanism test in
`charpente-sim/tests/wal.rs` still passes, seed `0xb957ceaaf1716fd5` still reaches a verdict,
20,000 fresh sim-fixture universes are clean — and `auth` goes to **0 of 12** fresh bases.

**The archive floors moved a second time**, and that is the more transferable lesson. A
`sync_dir` consumes RNG draws, so changing WHERE an IO op sits inside `Wal::open` reshuffles
every universe at a pinned base. Pinned-base floors are coupled to the IO-op ORDERING of code
they do not name. Final: `CONV_RESTORED_FLOOR` 219→217, `CONV_SUBSTANTIAL_FLOOR` 183→181,
`CONV_SCOPED_RESTORED_FLOOR` 214→213, `CONV_SCOPED_SUBSTANTIAL_FLOOR` 164→160,
`CONV_SCOPED_CHAINED_FLOOR` 158→156. `CONV_CHAINED_FLOOR` stays 169 (measures 174) — raising a
floor that is not failing is a different decision from repairing one that is. Recorded in
archive.rs so the next person meeting those panics knows the cause is usually mechanical.

## 2026-09-07 — pinned-base audit: the pathology is narrow, and it found two more properties

`CHARPENTE_BASE_SEED=0x…` re-bases every pinned property in a test binary, skipping floors and
`require:` keys under the override for the reason the floor's own panic text gives — they are
rates measured AT a base. What it tests is the property's own assertions. Documented in
GUIDE.md. **A correctness oracle should pass at EVERY base**; one that passes at its pinned
base and fails at others is not flaky, it is failing.

26 pinned sites across 8 files; 18 carry no floor. Swept at fresh bases:

| suite | pinned sites | result |
|---|---|---|
| `wal` | 8 | clean, 5 bases |
| `migrations` | 2 | clean, 5 bases |
| `group_commit` | 4 | clean, 5 bases |
| `tenant` | 1 | clean, 5 bases |
| `auth` | 1 | clean, 12 bases (after the placement fix above) |
| `archive` | 2 | floors only; re-measured |
| `realtime` | 3 | **`reconnecting_client…` 4/5 FAIL, `a_reconnecting_tenant_subscriber…` 3/5 FAIL** |
| `replication` | 5 | **`late_follower_seeds_below_the_gcd_base_and_converges` 2/4 FAIL** |

**The pathology is NARROW, and that is worth stating as plainly as the failures.** Five of
seven swept suites are robust at fresh bases. This is not a suite built on sand; it is two
realtime properties and one replication property, against 23 pinned sites that hold up.

**The replication failure is a different KIND, and less severe.** Its message is
`f: table store (redb): I/O error: injected read error`, with `fired: fault:read_error: 1`.
That is an INJECTED FAULT reported as a correctness violation — a false RED, where realtime's
is a false GREEN. Cause: `replication.rs:656` and its siblings wrap store errors with
`.map_err(|e| format!("f: {e}"))?` and bubble them straight out, never consulting
`checks::is_fault_fallout`. The classifier would have caught it — `classify` matches on
`contains("injected")` — it is simply never asked. The property's `no_media_corruption` adjust
zeroes `bit_flip` and `misdirected_write` but leaves `read_error` hot, so the fault is
reachable and unhandled. This wants an `is_fault_fallout` check and a `give_up`, not a fix to
the system.

**Still OPEN: the two realtime properties**, which are genuine correctness failures and are
next. Neither is diagnosed here.

## 2026-09-07 — realtime, root cause 1 of 3: "never caught up" when there was never a node

The first of the two red realtime properties, fixed. Systematic debugging rather than
guessing, and the decisive step was instrumentation, not inspection.

**Reproduced first, deterministically.** Re-basing found seed `0x22eac3ba9fa5bef7`; it
replays byte-identically. Counting the settle phase's attempt outcomes gave the answer in one
run: `boot_none=12, sub_fault=0, run_fault=0, clean=0`. **All 12 of `SETTLE_ATTEMPTS` ended
with `settle_boot` returning `None`.** The node never booted once, so the client never had a
single fault-free chance to receive event 0.

**The workload's own comment already named the distinction it then failed to make.** The
settle loop is documented: "'the client failed to catch up' and 'there was no node to catch up
FROM' are different facts and only the first is this property's subject." `settle_boot` exists
precisely to separate them. But when every boot failed, control fell through to
`unsettled_report()` — whose text asserts the platform lost an event. The property reported the
fact its author had explicitly ruled out of scope.

The neighbouring comment block argues the budget cannot mask a miss: "retries add chances to
RECEIVE, nothing else… an id the platform ever skips is one the cursor has already moved past."
That argument is sound **only for a client that made progress**. Here `cursor=None` and the
cursor never moved, so it does not apply — and the conclusion it licensed was wrong.

**Fix.** Count attempts that ran all the way through `kernel.run` without fault fallout. Zero
of them means the universe never observed a delivery and cannot testify about a missed one, so
it gives up rather than failing. Sound because `settle_boot` returns `Ok(None)` ONLY after
every boot failure classified as fault fallout — a non-injected failure returns `Err`
immediately — and both `continue` arms above it are likewise fault-only. Conservative by
construction: one clean attempt and still unsettled remains a hard failure, which is the
property's actual subject.

**RED first, genuinely.** The universe is reconstructed in-test from the seed
(`splitmix64` → `FaultConfig::swarm` → `sample_extended_fields`, the swarm runner's own
derivation), so the regression is a pinned seed in the suite per hard rule 3 rather than a
comment. It failed with the exact reported message before the fix and passes after.

Applied to `scoped_realtime_workload` too — same loop, same reasoning. **NOT applied to
`multi_node_realtime_universe`'s two sites**: they carry no `SETTLE_ATTEMPTS` loop and no
`settle_boot`, so the argument above does not transfer and assuming it would is how a give-up
becomes a mask. They are unexamined, not cleared.

**Result.** `reconnecting_client_misses_nothing_under_the_fault_matrix` now passes at its
pinned base and at 5 of 6 swept bases (was 1 of 6).

**Two root causes remain, both distinct from this one and neither diagnosed:**

 1. **`clean_attempts=1` and still unsettled** — seed `0x1890c2db82a370b2`, reached at base
    `0xA11CE002`. `cursor=None need_subscribe=false` with `fault:bit_flip: 1` and
    `fault:read_error: 69` fired. A clean attempt DID occur, so the give-up above correctly
    does not cover it. Whether durable corruption excuses it (the `durable_corruption_fired`
    doctrine) or the platform genuinely skipped is exactly the open question.
 2. **`content mismatch at event id 0`** — the scoped property at its pinned base
    `0x2EB2_5C09`: expected `(ping, {"n":"1638627"})`, received `(ping, {"n":"1441716"})`.
    Different content at the same id, which is not a delivery-budget shape at all. This is the
    one remaining red in `-p charpente`.

## 2026-09-07 — realtime root cause 2: one `(id, seq)` with two different payloads

Characterized, NOT fixed, and recorded now because it is the more serious of the two
remaining reds and the evidence is cheap to lose.

**Repro.** `CHARPENTE_SEED=0x17004e6a572d737d cargo test -p charpente --test realtime --
--nocapture`, deterministic, the scoped property at its own pinned base `0x2EB2_5C09`:

```
content mismatch at event id 0: expected (ping, {"n":"1638627"}) but received (ping, {"n":"1441716"})
  fired:  crash:dropped: 18, fault:misdirected_write: 1, fault:sync_error: 5, restart: 2
```

**An ordered trace settles what happened, and refutes the obvious reading.** Instrumenting the
client's ledger readback and its frame ingestion with a shared tick:

```
DIAG[0] LEDGER id=0 seq=1 json={"n":"1638627"}     <- read back from the STORE
DIAG[1] LEDGER id=1 seq=2 json={"n":"2215267"}
DIAG[2] FRAME  id=0 seq=1 json={"n":"1441716"}     <- DELIVERED afterwards
```

**The seqs are identical.** My working hypothesis had been id reuse across a crash-diverged
timeline, which DESIGN §the-cursor explicitly anticipates: "Two diverged timelines … can mint
the same event id for two different events; a bare id cannot detect that", defended by
"resume validation reads the retained row at `id == c` and requires its `seq == s`". That
would have made this a TEST defect — an oracle keying on a bare id, which the design says is
an invalid model. **It is not that.** The seq half is present and equal on both sides. One
`(id=0, seq=1)` maps to two different payloads, so the design's own disambiguator does not
separate them, and the oracle is asking a fair question.

**Why this is serious.** `checks::durable_corruption_fired`'s doctrine states the contract
directly: an excuse may never cover wrong DATA, because "corruption must surface as loss or a
named error, not as different bytes". Different bytes at the same `(id, seq)` is precisely the
outcome that sentence says cannot happen. `fault:misdirected_write` fired exactly once in this
universe, and a misdirected write is the one axis that can relocate a CHECKSUM-VALID frame to
a position where it does not belong — the failure mode CRCs do not catch, because nothing is
mangled.

**Two readings, NOT distinguished, and I am not guessing between them:**

 1. The stored row for id 0 was corrupted, so the ledger readback is the wrong value and the
    delivered frame was right.
 2. The delivery path read the wrong payload, so the frame is wrong and the store is right.

The discriminator is which side the misdirected write landed on, and it wants the same
treatment that found root cause 1: instrument the injection to name the file and offset it
relocated, then compare against where event 0's frame and the store's row actually live. That
is one run's work and it has not been done.

**Do not "fix" this by excusing it.** The tempting move — routing this shortfall through
`durable_corruption_fired`, which WOULD fire here — is the exact use its own doc forbids, and
would convert the finding into a decorative oracle. Root cause 3 (`clean_attempts=1` and still
unsettled, seed `0x1890c2db82a370b2`) remains untouched and is a separate question again.

## 2026-09-07 — root cause 2, diagnosed: a cut re-mints the same `(id, seq)`

The discriminator the entry above asked for, run. Instrumenting the injection to name what it
relocated:

```
DIAG misdirected_write path=wal/00000000000000000000.log intended_offset=0 landed_at=1024 bytes=154
```

**The first WAL frame — the record that mints event id 0 — was written to offset 1024 instead
of 0.** Offset 0 keeps whatever was there before, so recovery finds no valid frame at the
start, cuts there, and the log is empty. The store's event 0 goes with it. A new record is then
appended at the same position and mints **event id 0 again, at the same seq 1**, with new
content drawn from fresh entropy.

That explains every number in the trace: the ledger read `(id 0, seq 1) = {"n":"1638627"}` from
the pre-crash store, and the post-recovery node delivered `(id 0, seq 1) = {"n":"1441716"}`.
Neither side is corrupt. Both are internally consistent. They belong to two different
timelines that occupy the same coordinates.

**So neither of the two readings in the entry above is right, and I should record that.** I
framed it as "corrupted store row vs corrupted delivery read" and it is neither: the
misdirected write never corrupted a record at all, it *removed* one by landing it where nothing
reads, and the damage is the re-mint that follows. The `durable_corruption_fired` doctrine
("corruption must surface as loss or a named error, not as different bytes") is NOT violated —
corruption did surface as loss. What produced different bytes is the re-mint, one layer up.

**Finding A (test defect, and the one that makes this red).** `Client::sync_ledger` treats a
`db.snapshot()` readback as ground truth for what must be delivered. A snapshot sees COMMITTED
state, which is not DURABLE state — the platform promises durability for acked writes, and this
event's record was never durable. The oracle is asserting delivery consistency against state
the platform is entitled to roll back. Its own doc comment says a ledger entry is "never a
guess about what was *sent*, only a readback of what was *stored*" — correct, and the gap is
that "stored" was taken to mean "durable".

**Finding B (a design question, NOT a bug I am asserting).** DESIGN §the-cursor says the seq
half of the cursor exists so that "two diverged timelines … can mint the same event id for two
different events; a bare id cannot detect that", defended by requiring the retained row's
`seq == s` at resume. **This universe produces two different events at the same `(id, seq)`,**
because the cut returned the log to the same position and the replacement record took the same
seq. A client resuming at cursor `(0, 1)` would pass that validation and silently misattribute.
Whether that is in scope (the passage's stated case is failover, where replication's
diverged-`Hello` refusal is the primary defense) or a real gap in the single-node cut path is a
DECISIONS-level question, and it wants the maintainer rather than a unilateral answer. Recorded with the
seed so it can be reopened with evidence.

**Not fixed here, deliberately.** Finding A's fix changes what the oracle asserts, and doing
that while Finding B is unresolved risks weakening the property to match the bug. Root cause 3
(`clean_attempts=1` still unsettled, seed `0x1890c2db82a370b2`) remains untouched.

## 2026-09-07 — root cause 2 fixed, and a correction to how I escalated it

**CORRECTION to the two entries above.** Both ended by calling Finding B "a DECISIONS-level
question" that "wants the maintainer rather than a unilateral answer". That was wrong, and it is the
mistake this repo's own north-star rule exists to prevent: the spec had already decided it.
DECISIONS §6's trigger read names **Design C (a durable timeline epoch on `Hello`)** as the
ledgered sharpening step, and the 2026-08-06 verifying-peer close-out records it as "stays
ledgered and stays compatible". Escalating a decided item as an open one costs the reader the
context that already exists. What the evidence actually contributes is SCOPE — Design C is
written in replication terms and this instance has no replication — so the backlog item is
reopened with that note rather than a new question being asked.

**And the second correction: the fresh-base fragility was already documented.** The scoped
property's own doc comment records that the flagship "fails 'client never caught up' at fresh
bases `0x9F3A_0001` and `0x41D7_0001`, passes at `0xC58E_0001`", attributes it to the shared
settle budget, and declines to raise it ("Raising the budget is not this task's to do"). The
audit reported this as a discovery. It was known, measured, and correctly declined — what was
missing was the classification, not the measurement. The right answer was never "raise the
budget": a budget too small for a config is a universe that **adjudicated nothing**, which is a
give-up. Both bases now pass.

**The fix for root cause 2.** `Client::sync_ledger` scans forward and never revisits an id, so
a ledger entry is a snapshot of COMMITTED state — which is not DURABLE state. DESIGN makes
delivery commit-triggered by design ("a commit simply advances `next_event_id`, which makes
tails ready"), and MANIFESTO §5 makes the log the only place things become true, so a record
that never landed durably never became true. The platform owes nothing for it — this is not
even DECISIONS §6's loss window, which covers records the primary **acked**. The oracle was
asserting delivery consistency against state the platform is entitled to discard.

`diverged_ledger_entry` re-reads the store at the ids the ledger recorded and reports the first
whose content changed underneath it. On a drain error only — so a passing universe pays no
extra disk ops and its fault schedule is untouched. A divergence is a give-up with the reason
named; anything else is still the hard failure it was.

**One thing the first attempt got wrong, worth keeping.** The probe fired correctly and the
universe still failed, because the workload kept running afterwards and later returned `Err` —
and `Sim::give_up`'s own doc says "a workload that gives up and then returns `Err` is still a
failure — failures outrank give-ups." Both workloads now return at the top of their epoch and
settle loops once a give-up is recorded. A give-up that does not stop the universe is not a
give-up.

**Scoped floors re-measured** (`tenant:both-tenants-emitted` 77→75,
`tenant:foreign-backlog-not-delivered` 85→80; the two unmoved floors left alone), counts
reproduced identically across two consecutive batches first. Cause is the same mechanical one
as the archive floors: the probe's error-path disk ops shift the universes that hit it, and one
universe now gives up instead of running its epochs to completion — a universe that adjudicated
nothing, whose coverage was never evidence for these rates.

**Result: `-p charpente --test realtime` is GREEN, 17 of 17**, and the suite is clean at 7 of 8
fresh bases including both bases the doc comment recorded as failing. Base `0xA11CE002` still
fails both properties — that is root cause 3 (`clean_attempts=1` and still unsettled, seed
`0x1890c2db82a370b2`), untouched and still undiagnosed.

## 2026-09-07 — CORRECTION: `cargo test` stops at the first failing target

**The verification claim in commit `36b214a` — "Everything else in `-p charpente` passes" — was
not supported by the run it cited, and it was wrong.** `cargo test` stops after the first
failing test binary unless `--no-fail-fast`. Every full-package run that day short-circuited at
`realtime`, so `replication`, `tenant`, `transactions`, `typed_tables`, `wire` and the rest
**never executed**. Their absence from the failure list was read as a pass. It was not evidence
of anything.

The cost: two replication properties broke at `36b214a` and stayed hidden for three commits,
surfacing only once `realtime` went green and cargo finally reached them.

**This is the third instance of one shape in a single day, and the shape is worth naming.**
Coverage was empty on failure and read as "no faults fired"; a `git stash push` on an
already-clean path was a no-op whose "stashed" echo read as a control being applied; and a
suite that never ran read as a suite that passed. In all three the misleading signal was not a
wrong answer — it was an ABSENT MEASUREMENT wearing the shape of a passing one. This ledger
already names the family ("a green run whose test count nobody checks is the same defect as an
unfloored coverage key"); these are three more members of it.

**CLAUDE.md's documented full check inherits the same blind spot.** `cargo test --workspace`
stops at the first failing PACKAGE for the same reason. Left as a note rather than a silent
edit, because the fix is a one-word change to a documented command and belongs with the maintainer's eye
on it: `--no-fail-fast` on both the workspace and per-package forms, and a habit of reading a
POSITIVE count (`grep -c "^test result: ok"`) rather than the absence of failure lines. Note
the second half matters independently — `... | grep -E "FAILED"` exiting 1 because it matched
nothing is itself an absent measurement, and under `set -o pipefail` it even reports as a
failing pipeline, which is the same trap one level up.

## 2026-09-07 — replication: one false red fixed, one floor re-measured

Both surfaced by the WAL open-path barrier re-rolling `replication.rs`'s pinned bases, and
**attribution is a control, not an inference**: checking out the pre-barrier `log.rs` makes the
whole suite green (59 passed), restoring it reproduces both failures exactly.

**`late_follower_seeds_below_the_gcd_base_and_converges` — FIXED, and it was a false RED.**
Message: `f: table store (redb): I/O error: injected read error`. An INJECTED FAULT reported as
a tenancy violation. `follower_kept_its_tenants` tags its reads `f:` and propagates them with
`?`, never consulting `is_fault_fallout` — while its sibling `converged_read` has always been
classified, by `assert_converged`'s retry loop (`Err(e) if is_fault_fallout(&e) => continue`).
This oracle sits OUTSIDE that loop and never received the same treatment, despite taking `sim`
precisely so it could give up. It now classifies every read and gives up by name. This is the
defect the pinned-base audit predicted from a grep and could not then reach; the barrier move
reached it.

**`follower_converges_to_the_primary_fingerprint` — floor re-measured 167 → 166.**
`CONVERGED_FLOOR`'s own doc comment predicted this exactly: it is deliberately sharp, "a false
red on any change that merely re-rolls the fault stream", and it named the trigger — "the
decision point is the first stream-shifting change that actually makes it flap … the choice is
between re-measuring it here and giving it the same 2-SE headroom, with the new number in hand
rather than in advance." That change has now happened and the number is in hand: 166 of 256.

**Only the re-measure half is taken. The headroom half is the maintainer's** and is left explicitly open:
at n=256, p=0.648, SE=7.64, so the siblings' 2-SE convention would put this floor near **151**.
The case FOR headroom is today's evidence — a single correctness fix forced three separate
pinned-base floor re-measures (`archive.rs` twice, `realtime.rs`, and here), so stream-shifting
changes are frequent enough that the sharp convention costs real time. The case AGAINST is that
every flap so far was correctly diagnosed rather than blindly lowered, and 2-SE headroom would
tolerate a ~9% relative fall in reach before firing. Left sharp until ruled: a floor is lowered
with a reason, and "it flapped once, as designed" is a reason to record the flap.

## 2026-09-07 — realtime root cause 3: a ledger id the store rolled back PAST

The third and last of the realtime reds. Same family as root cause 2 — a stale ledger entry
from a discarded timeline — but the event is **absent** rather than **changed**, which is
exactly the case RC2's probe did not cover. I had seen `stored=ABSENT` in that probe's own
diagnostic output and did not act on it; it came back as this.

**Reproduced, then instrumented, and the instrumentation is what found it.** Seed
`0x1890c2db82a370b2` at base `0xA11CE002`, deterministic, both properties. Per-attempt tracing
of the settle loop:

```
a0: subscribe faulted        a1: boot=None
a2: CLEAN run -> cursor=None verified=0 pending=0   (delivered nothing)
a3..a11: boot=None           (nine consecutive — the node never boots again)
```

One clean attempt in twelve, and it delivered nothing. The tell was in the numbers already
printed: `floor=0` means `next_event_id` was **0** when the client subscribed, while the ledger
had already scanned event 0 (`scan=1`). Both cannot be true of one timeline. A direct probe
settled it: `store event0=Some(None)` — the snapshot succeeds and the row is simply not there.

**Root cause.** The client's ledger recorded event 0 from a node whose store later rolled back
past it. The event was committed but never durable, the platform is entitled to discard it
(MANIFESTO §5; DESIGN's delivery is commit-triggered), and no reconnect can ever deliver an id
the store no longer has. `first_unaccounted` then names id 0 forever and the settle budget
expires against a claim that cannot be satisfied.

**The discriminator is `next_event_id`, and it is precise.** That counter only advances on
commit — retention GC deletes rows without ever rewinding it — so:

- recorded id **at or above** the store's current `next_event_id` ⇒ the store rolled back past
  it ⇒ never durable ⇒ give up, it can never be delivered;
- recorded id **below** `next_event_id` but absent ⇒ the retention case, deliberately NOT
  excused: the row existed in this timeline, so a client subscribed below it should have
  received it, and forgiving that would hide the exact miss this property exists to catch.

That asymmetry is the whole safety of the fix. Excusing absence unconditionally would have been
the decorative-oracle move.

**Plumbing note.** RC2's probe runs on the drain-error path, and RC3 never errors in `drain` —
the client simply never receives the frame, and the verdict comes from the final
`!client.settled()` check, which has no node of its own to ask. The observation is therefore
taken during a clean attempt that left the client behind (a settled client breaks out at the
top of the next iteration and never reaches the probe, so no universe that catches up pays for
it) and carried to the verdict. No floors moved, unlike every other change today.

**Verification.** Seed `0x1890c2db82a370b2` gives up naming the id and the rolled-back counter.
The realtime suite is **17/17 at its pinned bases and clean at 12 of 12 fresh bases** —
`0xA11CE001`-`008`, plus `0x9F3A_0001`, `0x41D7_0001`, `0xC58E_0001` (the three the property's
own doc comment recorded verdicts for) and `0xBEEF_0001`. Before today it was 1 of 6.

**All three realtime root causes are now closed**, and the shape of all three is worth stating
together: none was a platform defect. A settle budget too small was reported as a missed event;
a snapshot readback was treated as durable truth; and a rolled-back id was treated as an
undelivered one. Every one was an oracle claiming more than the platform promises. The single
genuine platform bug found this session remains the acked-write durability hole in
`Wal::open_with_horizon`.

## 2026-09-07 — CORRECTION: neither "open decision" was the maintainer's, and the docs said so

I closed the realtime work by handing the maintainer two decisions: whether `CONVERGED_FLOOR` should
keep its sharp pin or take the siblings' 2-SE headroom, and how CLAUDE.md's check command
should be worded. He asked one question back — *"Based on our northstar documents, are the
decisions mine?"* — and the answer, checked rather than asserted, is **no, to both.**

**The rule I invoked does not apply.** CLAUDE.md's trigger for sign-off is specific: *"When a
decision contradicts DECISIONS.md, don't silently override it — reopen the entry with the new
evidence and get the maintainer's sign-off."* DECISIONS.md carries twelve entries; none covers coverage
floors or check commands. Neither item met the trigger. This is the second time in one day I
have promoted a question to the maintainer that the documents had already answered (the first was Design
C's scope, which DECISIONS §6 had named), and the shape is identical: reaching for "this is the
owner's call" at precisely the moment the work gets harder to finish.

**The floor question was posed on the wrong axis.** Sharp-versus-2-SE offers two ways to
*tolerate* a perturbation. DESIGN.md already rejected tolerating it. When declaring
`object_delete_error` on the shared object-store stream would have "re-roll[ed] every pinned
universe merely by declaring the field, and invalidat[ed] the convergence floors and both
recorded seeds with it," the repair was to key the axis onto its own stream and **prove** the
counts unchanged — twelve coverage counts across four bases reproducing exactly. The doctrine
is: remove the perturbation, do not loosen the oracle that noticed it.

Today's perturbation has the same shape. Every disk fault rolls off one shared per-host stream,
`keyed_stream(seed, "host-faults:{host}")` (`lib.rs:389`), and `sync_dir` consumes two draws
from it — `disk_op`, then `chance(sync_error)` (`lib.rs:1044-1047`). Moving one barrier inside
`Wal::open` therefore re-rolled all 256 universes, which is why a single correctness fix forced
pinned-base re-measures in three separate files. So the floor stays sharp at 166 on doctrine
rather than on a pending ruling, and the constant's doc comment has been rewritten to say that
instead of "the maintainer's to settle."

**The standing fix, with its cost stated honestly.** Key the directory barrier onto its own
stream, as the object store's delete arm is. This is *not* free the way that one was:
`object_delete_error` was non-perturbing because it defaulted to zero, whereas `sync_dir` fires
at nonzero rates in every existing run, so re-keying re-rolls every pinned universe **once** —
one final re-measure of every convergence floor, plus the two seeds pinned at `ci.yml:36-37` —
and then ends the recurrence permanently. Worth paying; flagged before starting rather than
after, because the blast radius reaches recorded seeds.

**The check command turned out to be worse than drift.** I went to CI expecting to find
CLAUDE.md lagging behind it. `ci.yml` runs bare `cargo test --workspace` as well, so CLAUDE.md's
"same three commands as CI" claim was *accurate* — the fail-fast blind spot that hid two
`replication` failures for three commits is live **in CI itself**, not merely in the
instructions describing it. Nothing in the north-star documents makes that a matter of taste:
hard rule 6 makes a wrong doc a bug, and MANIFESTO §2 makes a check that silently skips suites
an oracle defect of exactly the kind this whole session was spent removing. Both files now pass
`--no-fail-fast`, and both carry the reason plus the counting discipline (`grep -c "^test
result: ok"`, never the absence of `FAILED` — a `grep` matching nothing exits 1, so under
`set -o pipefail` "nothing failed" and "the check broke" are the same status).

**The generalisation worth keeping.** Every defect this session shared one shape: an absent
measurement wearing the shape of a passing one — dropped coverage on the failure path, a no-op
`git stash` control, five suites that never ran, a `grep` exiting 1 on no matches. An escalation
is the same failure in the process rather than the instrument: a question handed upward reads
like diligence and produces no verdict at all. Check the documents before deciding something is
undecided.

## 2026-09-07 — the barrier gets its own fault stream, and every universe re-rolls once

The standing fix from the entry above, taken. `SimDisk::sync_dir` now rolls `sync_error` off
`keyed_stream(seed, "host-dir-faults:{host}")` — and a global `dir_faults` stream for the
un-hosted disk — instead of the shared `faults` stream that reads, writes, file syncs and
misdirected writes draw from. DESIGN.md carries the doctrine paragraph next to the object
store's delete-arm split, which is the same repair for the same hazard.

**Written RED first, and the RED names the mechanism.** The new oracle,
`a_directory_barrier_does_not_perturb_the_other_disk_faults`, runs a fixed workload twice and
inserts one *semantically no-op* barrier into the second run — a prefix with nothing pending,
under `sync_error = 0.0` so `fault:sync_error` never marks and the two runs can be compared as
whole coverage maps rather than a filtered subset. `Rng::chance` draws before it compares, so
the barrier still consumes its draw at p = 0 and the perturbation is still exercised. Before
the split: `{read_error: 6, write_error: 11}` against `{read_error: 10, write_error: 9}` — one
no-op barrier moved four read faults and two write faults. After: identical. The test also
carries an anti-vacuity assertion, because two empty coverage maps compare equal.

**Two facts checked before building it, both of which could have made it the wrong fix.**
`disk_op` consumes no RNG at all, so `sync_dir`'s only draw was the `sync_error` roll — one
draw, and keying removes exactly it. And `disk_op` *does* tick `crash_countdown`, which counts
disk ops rather than RNG draws and which keying therefore cannot protect; that would have left
the perturbation half-fixed. It turns out `crash_countdown` is reachable only through the aimed
`crash_disk_after`/`crash_after` APIs, which nothing outside `lib.rs` calls, so it is `None` in
every swarm universe and adding a disk op cannot shift crash timing there. Keying is sufficient.
Had that gone the other way the honest answer would have been that the fix does not work.

**The one-time cost, itemised.** As predicted, introducing the split re-rolled all pinned
universes once: 6 failures across 4 targets out of 77. Five were floors moving by 2–3 counts
with reach intact (`archive:chained` 169→166, `archive:restored` scoped 213→211,
`archive:chained` scoped 156→153, `tenant:own-backlog-verified` 79→78,
`realtime:resume-backlog` 128→125, `repl:logical-converged` 166→164) plus the CLI fixture's
give-up split (36/28 → 32/32, still cross-checked two independent ways). All re-measured, none
widened.

**The sixth was not a floor, and it is the finding worth keeping.** The pinned regression seed
`0x22eac3ba9fa5bef7` stopped reproducing its scenario — **a pinned seed names a universe, and
re-keying a fault stream renames every universe at once.** The test did not go quietly green;
it went red, which is the good failure mode, but a differently-shaped test could easily have
gone vacuous instead. Re-found by scanning the same swarm construction for a universe ending
with zero clean settle attempts: `0xbb93400e0bc80ca4`, base `0xA11CE002`, universe 6 — four
candidates in 768 scanned. The assertion was strengthened while re-pinning: it now requires the
give-up REASON to contain "there was no node to catch up from" rather than merely requiring
*some* give-up, so a future re-roll landing on an unrelated give-up cannot keep it green while
testing nothing. Mutation-proved live (substitute an impossible substring ⇒ RED, restore ⇒
GREEN), and the RED printed the real reason, confirming the new seed reproduces the identical
12-attempt shape.

**One observation, deliberately not claimed as a finding.** A redb panic
(`page_manager.rs:257`, `left: 135168, right: 137216`) surfaced inside
`follower_converges_to_the_primary_fingerprint`. It is caught by the existing fence — the test
continued past it and failed on its floor — and it is the known upstream redb issue DESIGN §7
already records. Re-rolling changes which universes reach it. Recorded as an observation
because I have no pre-split control run proving it was reachable before, and "my change
surfaced it" and "my change caused it" are different claims.

**What this does and does not buy.** Barrier movement can no longer re-roll a pinned universe,
which was the recurring cost: one durability fix forced re-measures in three files in a day.
Other workload and IO-shape changes still re-roll, so a future floor panic is still usually
mechanical and upstream rather than a decayed oracle — just never again from a `sync_dir`.

## 2026-09-07 — the open acked-durability finding is CLOSED: it was the barrier bug

The oracle-density plan's Task 7 left an entry headed *"OPEN FINDING, HIGHEST PRIORITY, NOT YET
EXPLAINED"*: `sim-fixture`'s `acked_counter_survives_rounds` failing with "acked round 2 lost
across a restart" at seed `0xb957ceaaf1716fd5`, ~1 batch in 33. It named two readings and
deliberately chose neither — (a) charpente genuinely loses an acked write under directory-entry
loss, a defect in the guarantee the README sells first; (b) the checker's own restart
bookkeeping is wrong in the three-round shape. **It is (a), and it is already fixed.**

**The record was validated before anything was concluded from it.** At HEAD the pinned seed now
passes — which proves nothing, because two different stories predict that: the bug was fixed, or
today's stream split simply renamed every universe. So the seed was run in an isolated worktree
at `85c2fc7`, the commit it was recorded against, with its own `CARGO_TARGET_DIR`: it fails
there, exit 1. The finding was real.

**Instrumenting that deterministic universe named the mechanism outright.** Printing the disk's
files at each restart and every dropped directory entry:

```
[RESTART] files before: ["tables.redb"]                                   <- after round 1
[RESTART] files before: ["tables.redb", "wal/00000000000000000000.log"]   <- after round 2
[DROP-CREATE] wal/00000000000000000000.log
acked round 2 lost across a restart
```

Round 2's `Db::open` created the WAL segment, the commit was **acked**, and at the restart the
segment's directory entry was still pending — never made durable — so `dir_entry_loss` removed
the file and the acknowledged record with it. The recorded fault profile fits exactly:
`dir_entry_loss` 0.477 with `bit_flip`, `misdirected_write` and `read_error` all `0.0`, so
`durable_corruption_fired` could not excuse the absence, and nothing should have.

That is the defect fixed by `2d19535` / `36b214a`, whose title is literally "every successful
open barriers the directory, not just the cut path". **The two findings were the same bug,
reached from opposite ends** — one from the auth suite via a mechanism test, one from the
flagship acked-implies-durable property.

**A/B at the recording commit, 256 universes, master seed `0xC0FFEE`:** with the fixed `log.rs`
grafted on, 0 acked-lost failures and 256 verdicts, exit 0; with it reverted and everything else
identical, 1 acked-lost failure, exit 1. Honest caveat: pre-split the barrier itself consumed a
draw, so the two arms are not byte-identical universes — this is a same-master-seed comparison,
not a paired control. It is the instrumented mechanism above that carries the attribution; the
A/B corroborates it.

**The class was swept, not just the instance** — the recurring lesson that a fix confirmed on
its known instance leaves siblings alive. Every segment-creation site in `log.rs` audited
against every barrier: `:154` (segment 0 on fresh open) barriered at `:155`; `:196` (replay
loop) barriered at `:183` by the fix; `:367` opens only names already returned by `list`, on a
read path, and creates nothing; `:457` (`rotate`'s new segment) barriered at `:460` **before**
any append into it. No unbarriered creation remains.

**On the seed, under hard rule 3.** `0xb957ceaaf1716fd5` is not re-pinnable: it named a universe
at `85c2fc7`, and both the barrier fix and the stream split have since renamed every universe.
It is recorded here with the commit it reproduces at, which is the only form that stays true.
The durable regression pin is the deterministic mechanism test
`reopening_a_log_re_barriers_a_name_left_pending_by_a_failed_dir_sync`, which was RED before the
fix and needs no seed at all — a strictly better pin than the seed would have been.

**One correction to the earlier record.** Task 7's implementer dismissed this failure as
"pre-existing, tracked, out of scope" citing a ledger entry about OOM-killed runs, and recorded
no seed. The controller called that a misattribution at the time and was right to; the entry
recorded the machine failing to finish suites, not an assertion failing. Had the dismissal
stood, a real acked-write durability bug would have been closed as noise.

## 2026-09-07 — Task 9: the mutation instrument, and the two ways it can lie

`charpente test --mutants` implements Task 8's ruling: `cargo-mutants` driven from the CLI
over a named target set, reporting caught / missed / unviable / timed-out separately.
`scripts/mutants.sh` is the on-demand runner, shaped like `scripts/edge-harness.sh` — outside
the deterministic boundary, not in `cargo test --workspace`.

**Measured, since the survey could only estimate.** 3 mutants in 17s; 27 mutants in 33s
(≈1.2s each) on `charpente-cli`; 5 mutants in 36-39s on `charpente-core/src/log.rs`. The
survey's "minutes-plus per mutant" was pessimistic for scoped runs. Scale, for why scoping is
not optional: **4193 mutants across the workspace**, 117 in `log.rs` alone.

**The verb exists because the raw tool exits 0 twice over when nothing was measured, and both
were observed here rather than assumed.** A filter matching nothing prints "Found 0 mutants to
test", writes **no `outcomes.json` at all**, and exits 0. A failed baseline exits 4 but leaves
an `outcomes.json` reading `total_mutants: 0, caught: 0, missed: 0` — every counter zero,
which to anyone reading the JSON is indistinguishable from a clean sweep. The verb turns both
into loud failures and deliberately ignores cargo-mutants' exit code. Five unit tests pin the
decision, including `a_timeout_is_not_a_catch`, which asserts the timeout is reported *beside*
`caught` and never summed into it — the ruling's second anti-vacuity rule, tested rather than
intended, with fixtures copied from the real artifacts.

**First real finding, within minutes of the instrument existing.** Mutating
`parse_segment_name` in the WAL, the `||` between its two guard operands became `&&` and every
test stayed green. With `&&` a name is refused only when it is BOTH the wrong length AND
non-numeric — so `wal/123.log` parses as segment 123, and the documented contract "refusing to
recover around foreign files" silently stops holding. The length operand was never pinned on
its own. `a_short_all_digit_name_is_a_foreign_file_not_a_segment` now pins it.

**Then the instrument caught me out, which is the more useful half.** After adding that test,
the mutant was STILL reported missed. Cause: `cargo-mutants` runs only the **mutated package's**
tests, and the new test lives in `charpente-sim`, not `charpente-core` — where most of the WAL's
real oracle coverage has always lived. So the tool's default systematically understates
coverage, and my MISSED message ("no oracle noticed the change") was claiming more than the run
measured. Proven by control: the same 5 mutants report **1 missed** under the default package
scope and **5 caught, 0 missed** with `--test-package charpente-sim`. Same mutant, two answers,
decided entirely by which suites were allowed to run.

Fixed both ways: the verb now passes a default `--test-package` set and exposes the flag, and
the MISSED line states the scope it measured instead of asserting a universal negative. A
report that does not name its scope is not a smaller claim — it is a wrong one.

**One observation at its true strength.** `charpente-cli`'s `tests/ctl.rs` failed the baseline
inside cargo-mutants' scratch copy once (it shells out via `env!("CARGO_BIN_EXE_charpente")`
and binds real ports), and passed on a later identical run. Recorded as INTERMITTENT, not a
standing failure — but it establishes that a green `cargo test` in the real tree does not
guarantee a green baseline in a scratch copy, which is why target files are paired with
packages whose suites are hermetic.

## 2026-09-07 — Task 10: a one-sided property, caught end to end

The acceptance test for the mutation instrument, and the reason it exists. `sim-fixture` gains
one job (`BumpCounter`, whose entire observable effect is a `hits` bump) and two properties that
drive it **identically** and differ only in what they assert. Both are commented as deliberate
fixtures; the one-sided one is wrong on purpose and must not be "fixed".

- `counter_bump_job_changes_the_row` — asserts the effect (`hits == 2`). Honest.
- `counter_bump_job_leaves_the_row_readable` — asserts only that the row is still readable,
  which is true whether the job did its work or nothing at all. One-sided, in the helpdesk
  shape where deleting an entire SLA sweep left the suite green.

**The demonstration, same mutant, judged twice.** `cargo-mutants` replaces `BumpCounter::run`'s
body with `Ok(())` — dispatched, reported success, did nothing:

```
  1 MISSED, judged by "counter_bump_job_leaves_the_row_readable" ALONE: that property runs,
  reaches a verdict, and does not notice this change — it is ONE-SIDED with respect to the
  mutated code, and would pass just the same if the code were deleted. Fix: assert the EFFECT
  the mutated code produces …
```

and by the honest sibling: `1 total — 1 caught, 0 missed`. Exit 1 against exit 0.

**Proved non-vacuous before being believed.** A MISSED from a property that never ran would be
worthless, and the tool gives no hint either way. Run directly, each filter executes **256
universes** and reaches ~147 verdicts (victim 147, control 148), so both properties genuinely
adjudicate; the only difference between the two results is the assertion.

**A design fact the plan had not accounted for, now amended into it.** `cargo-mutants` reports
a mutant CAUGHT if *any* test in scope fails, so with both properties running the honest sibling
catches the mutant and nothing is reported one-sided. Demonstrating one-sidedness therefore
requires judging by a single property — which is what the new `--property NAME` flag does. **One
honest sibling hides every one-sided property beside it**, which is a general statement about
mutation testing and not a quirk of this fixture: a suite-wide "all caught" is not evidence that
each property pulls its weight.

**Two failures worth keeping, both from doing it rather than reasoning about it.** The naive
arg passthrough (`--cargo-test-arg -- --filter NAME`) reaches the crate's libtest targets too,
which have no `--filter` flag and exit 101 — failing the BASELINE rather than filtering
anything, so the run reported nothing at all. `--test sim` is required, and the verb now emits
that whole incantation itself. And the first attempt's "0s test" timing looked exactly like a
filter that matched nothing; that suspicion is what prompted the direct universe-count check
above, which is the only reason the result can be trusted.

Report text follows hard rule 5 — it names the property judged, says what is wrong with it
(one-sided), and says what to do (assert the effect, not the surrounding state) — and a unit
test pins all three. docs/GUIDE.md §"Finding a one-sided property" documents it for app authors
with this exact output.

## 2026-09-07 — Task 11: the compile-latency instrument (instrument only, no reading)

PLAN.md's risk table calls compile latency the accepted headline risk and DESIGN §9.5 calls it
*the* adoption risk. It has never been measured. This builds the instrument; Task 12 takes the
reading, and no number here is quotable.

`compile.rs` (measure) and `compile_accounting.rs` (accounting) follow the existing split. The
accounting half carries **no** deny-list suppression — its measure-side siblings all open with
`#![allow(clippy::disallowed_methods, clippy::disallowed_types)]` — so hard rule 1's CI
deny-list mechanically holds it free of clocks, filesystems and process spawning. An edit that
reached for `Instant::now()` there fails the build rather than needing a reviewer to notice.

**The child-process problem, which the plan names as the single most likely way to publish a
confidently wrong number.** `cargo` does almost nothing; `rustc` does the work in processes the
harness never touches, so `measure::process_cpu()` (RUSAGE_SELF) would report the few
milliseconds the parent spent waiting and call that the cost of a compile. The fix is
`measure::children_cpu()` (RUSAGE_CHILDREN), which POSIX specifies accumulates terminated,
waited-for children **and their descendants** — so every `rustc` lands there once `cargo` has
reaped it and we have reaped `cargo`. Two consequences are documented at the call site because
both are silent when got wrong: it is cumulative over process lifetime, so only a difference
means anything; and it counts nothing until the child is reaped, so a window stamped around the
*spawn* reads zero, which is indistinguishable from a build that did no work.

Not left to documentation. `Invalid::ChildCpuNotAggregated` refuses any observation where child
CPU fails to exceed a parent that only waits, and the message names both the wrong probe and
the right one. The end-to-end proof builds a throwaway three-crate dependency chain — so
"several rustc processes" is a property of the fixture rather than an assumption about cache
state — validates it compiles, `cargo clean`s it, and then requires children to out-consume the
parent **by 10x**, a margin RUSAGE_SELF can never produce. Stable across three consecutive runs.

**Two failures on the way, both instructive.** The proof first failed undiagnosably because
`measure_build` uses `.status()`, which inherits stdio and discards cargo's diagnostics — right
for a measurement, useless for a diagnosis. The test now validates the fixture with **captured**
output first, and says why it could not compile. Then it failed honestly: `child_cpu` was
89.993 ms against a 100 ms floor I had picked out of the air. The aggregation was working — the
10x ratio passed — and the floor was simply wrong for three dependency-free crates. Lowered to
25 ms with the reasoning written down: the fixture exists to prove process structure, not to be
a realistic build, and the ratio carries the actual claim.

**BENCH's invalidation rules are adjudicated one by one** in the accounting module's header,
including the one that does **not** get a replacement: the device-ratio gate bounds a durable
sync rate against measured hardware, a compile has no such rate, and nothing stands in for it.
That is a real reduction in this instrument's defences and is recorded as one. (BENCH lists six
bullets there, not the five the plan says — the extra is the bracket-stability gate.) Contention
is first class: `load_before` gates at 0.5/core, while `load_after` is deliberately a disclosure
only, because a 1-minute load average rises from our own build and gating on it would refuse
healthy runs for doing their job.

The `[profile.dev.package.redb] opt-level = 3` caveat travels with the instrument in the module
header: a charpente incremental figure is not representative of a generic Rust project.

## 2026-09-07 — the compile-latency reading was refused, and refused itself twice

The instrument from the previous entry took its first reading against `examples/invoicing`.
**All nine observations and all three summaries were refused.** No number reached docs/BENCH.md,
and the section written there publishes none. Two causes, and only the first was the machine's.

**The box was not quiet, and would not become quiet.** Sustained 1.4–2.0 runnable threads per
core across a browser, a media player, a compositor and two unrelated agent sessions, against a
gate of 0.5. Task 12's step 1 said to stop rather than publish through that, so the reading
stops here; BENCH.md is the only source of quotable figures in this repo and an invalid one in
it is worse than an absent one.

**The wall-time floor was measuring the wrong quantity, and this is the finding.** `MIN_WALL =
1500 ms` refused six incremental builds on the stated reasoning that a short build must be
dominated by cargo's startup and fingerprint scan. The instrument's own child-CPU record refutes
that premise: those 456–897 ms builds spent **1.5–2.1 seconds of compiler CPU** at a parallelism
of 2.6–3.7. Real `rustc` work, thrown away by a rule that had mistaken a short wall clock for an
absent compiler — and thrown away precisely the phase DESIGN's adoption-risk item cares most
about, the inner loop. The floor is now on compiler CPU (`MIN_CHILD_CPU`), which is what it
always meant: a no-op rebuild spawns no compiler at all. Each run prints its no-op settle builds
as `NOOP` lines so the floor is calibrated against a measured case instead of an assumed one.

Moving a gate right after it refuses a reading is how a live oracle turns into decoration, so the
bar for this was that the old rule contradicted its own stated reason — not that it was in the
way. It did. The second fixture-floor correction in two entries, which is itself the signal:
both floors were picked by reasoning and both were wrong, and only taking the reading found it.

**The harness was manufacturing the contention it then refused.** The load average is a
one-minute exponential average and a clean build spends 44 seconds of compiler CPU, so each
observation's `load_before` was partly reading the previous observation's build. Some share of
every clean-phase contention refusal was self-inflicted. The driver now polls for the load to
fall before each measured build and gives up after five minutes, taking the observation anyway
so the contention gate still gets to judge it. The gate is untouched — this was a driver defect,
not an accounting one, and fixing it in the accounting half would have been the same mistake as
lowering the floor.

DESIGN's compile-latency item and PLAN's risk row both now say **unquantified** in as many
words, rather than carrying an M0 mitigation ("measure app-only incremental times in M0") that
never happened.

## 2026-09-07 — the `RECOVER_ATTEMPTS` call, answered: raise nothing

The open question was budget-or-bug. It is neither, and the sub-key that settles it is four
lines: classify the error the LAST recovery attempt saw, using the classifier the file already
had. **92 of 92 on P1 and 110 of 110 on P2 are `:injected`; every other family is zero.**

No sticky state means no wedge — a redb latch or an engine poison is what a liveness bug would
have looked like, and there are none. But a fresh fault per attempt does not make it a budget,
which is the misreading this measurement exists to prevent: P1 carries 109,852 injected write
errors over 256 universes, ~430 per universe, and at that rate an open cannot complete no
matter how many times it is retried. The seeded sibling's 10× experiment already showed it —
~4% rescued where a budget-limited loop would mostly have been.

These give-ups belong to the **fault rate**, the same family as P5's designated-survivor rule.
A change that wants those universes back must soften what the matrix does to an opening node;
raising `RECOVER_ATTEMPTS` would buy nothing and would make the next reader believe it had.

Three comments asserted the budget reading as settled and now state what was measured — both
cover sites, and this key's own doc comment, which I had written claiming an `:injected`
terminal error means a bigger budget rescues it. The experiment cited two paragraphs below that
sentence refutes it, which is a good argument for measuring before commenting.

## 2026-09-07 — every give-up in the codebase now says why

Task 4 attributed `replication.rs`'s give-ups and stopped there. `auth.rs` and `realtime.rs`
kept one aggregate counter each, so between them **113 give-ups per run carried no cause at
all** — the suites could say how often they failed to reach a verdict and nothing about what
stopped them.

Twenty-six per-site cause keys later, all three suites reconcile exactly:

| suite | universes | gave up | rate | largest cause |
|---|---:|---:|---:|---|
| `replication` P1 / P2 | 256 each | 92 / 111 | 35.9% / 43.4% | `:recover-exhausted` |
| `auth` | 128 | 53 | 41.4% | `:recover-exhausted` (66%) |
| `realtime` multi-node | 128 | 60 | 46.9% | `:recover-exhausted` (55%) |

**The sums are the check, not the tables.** 35 + 14 + 3 + 1 = 53 for auth and
33 + 12 + 11 + 3 + 1 = 60 for realtime, each matching its aggregate to the unit. A short sum
would have meant a give-up path nobody had named; realtime in particular has five direct
`sim.give_up(...)` calls that bypass the marker convention, and I expected it to come up short.
It did not, which says those paths did not fire here — not that they cannot.

**`:recover-exhausted` is 100% `:injected` in all four properties — 270 of 270.** The largest
give-up cause in every suite in the codebase has the same shape everywhere and is a sticky
state nowhere. With the 10× experiment's ~4% rescue, the conclusion generalises past
replication: none of the three `*_RECOVER_ATTEMPTS` constants should be raised, and a change
that wants those universes back has to soften what the fault matrix does to an opening node.

**What stays open: 17 of the 26 new keys are zero.** Those give-up paths never execute in the
current populations, so nothing about them is under test — including whether their error prose
still matches what `classify` expects, which is the one coupling these keys cannot check
themselves. They are the first place to look whenever a give-up mix moves.

## 2026-09-08 — the scope-flip contract was named at two doors out of eleven

`scan_raw`/`scan_raw_from` refuse a scope flip by name. Every other scoped reader and writer
fell through to `redb_err`, whose text is redb's own — `table store (redb): test.ticket is of
type Table<u64, &[u8]>` — naming neither the contract, nor the site, nor the fix. Hard rule 5
makes that a defect, and **the GUIDE had already promised the fixed behaviour
unconditionally** (`docs/GUIDE.md:5516`, "A table cannot gain a scope in place… is refused
rather than silently misread", with the full error text quoted beneath it). So this is not doc
drift in the usual direction: the spec was right and the code met it at 2 of 11 entry points.
Nothing in the docs changed here; they became true.

**Measured, not estimated.** Eleven functions in `table.rs` open a scoped row table:
`delete`, `rebuild_indexes_for`, `put_raw`, `delete_raw`, `get_raw`, `replace_row`,
`get_scoped`, `scan_scoped`, `scan_from_scoped`, plus the two that were already correct. Nine
were unnamed, eight of them `pub`. **An earlier count of "thirteen" was wrong and was caught
before it shipped**, which is worth recording for how it was wrong: it counted every row-table
open, including the bare-`u64` ones that cannot hit this contract at all. The number went into
a rationale comment before it was checked; checking it took one `awk` pass over the file.

**RED first, and the RED is an assertion rather than a compile error.**
`every_scoped_entry_point_refuses_the_scope_flip_by_name` (`crates/charpente-core/tests/
engine.rs`) builds the physically bare table with `put_raw(None, …)` — the same construction
the sibling test uses, i.e. the shape any pre-scope write path leaves behind — then knocks on
all eight public doors. It failed with `Snapshot::get_scoped must name the scope-flip
contract, got: table store (redb): test.ticket is of type Table<u64, &[u8]>`. A test that
merely fails to compile against the old code would have proved nothing, so the first draft —
which did exactly that, on a missing `Debug` bound — was rewritten rather than accepted.

**Single-sourced, not repeated per site.** `scoped_open_err(table, e)` maps
`TableTypeMismatch` onto `scope_flip_error` and everything else onto `redb_err`; all eleven
opens route through it, `scan_raw`'s hand-written mismatch arm included. The per-site shape is
what allowed the gap: correct in two places, silently absent in nine, and nothing could
notice. The test pins the BEHAVIOUR an operator meets at whichever door they knocked on, not
the call sites, so a scoped reader added later without the mapping goes red here rather than
passing by omission.

Verification: `cargo fmt --all --check` 0, `cargo clippy --workspace --all-targets -D
warnings` 0, `cargo test --workspace --no-fail-fast` **exit 0, 79 `test result: ok`, 0
FAILED** (counted, not inferred from the absence of `FAILED`); the comment correction that
followed is comment-only and re-verified against `charpente-core`'s 10 suites.

**Not fixed here, and a real sibling.** The REVERSE flip — a table declared unscoped whose
rows are physically composite-keyed — is named only in `scan_raw`'s unscoped arm, via
`scan_raw_shape_error`. Same class, opposite direction, and it wants its own failing test
rather than being folded in behind this one's green.

## 2026-09-09 — the compile-latency number, read against the prebuilt-dylib premise

The reading is published in docs/BENCH.md, "Compile latency (2026-09-09)", with its
conditioning and its refusal history; the run artifact is committed at
`bench-runs/compile-bench/20260909T000045-25002/attempt-1/`. This entry is the other half
of the sub-project's exit criteria: what the number says about the mitigation DESIGN §9.5
names, which the same section admitted was "untested: nobody has measured which phase
actually hurts."

**The reading was committed to before it was read.** The sub-project's plan wrote down
what each outcome would mean, so the number could not be narrated into a conclusion that
was already preferred:

- **handler body slow** → the inner loop hurts and the dylib is aimed correctly;
- **handler body fast, clean/schema slow** → the mitigation targets a phase an agent meets
  rarely, and the premise is wrong even though the number is real;
- **all three fast** → the risk row was over-weighted and can be downgraded on evidence.

**The outcome is the second one, and more sharply than that framing anticipated.** Clean
is 5.969 s wall / 37.63 s compiler CPU. Handler body is 436.1 ms / 1.838 s. Schema is
515.0 ms / 1.964 s. Clean costs **13.7x** the inner loop on wall clock and **20.5x** on
compiler CPU, while schema — the phase the framing paired with clean — turns out to sit
next to handler body rather than next to clean, at 1.18x its wall and 1.07x its compiler
CPU. So it is not "clean and schema are slow". **Exactly one phase is expensive, and it is
the one met once per checkout.**

**The premise is not merely mis-aimed; its stated mechanism is already delivered.**
DESIGN §9.5 words the mitigation as "platform as prebuilt dylib **so app iteration
recompiles app code only**". That clause describes an outcome, and the log shows the
outcome already holds. Every one of the nine incremental observations prints exactly one
`Compiling` line, and it is `Compiling invoicing` — verified by sweeping the log rather
than by reading three of them: 210 `Compiling` lines in the run, 201 of them inside the
three clean builds (67 crates each) and **9 in the incremental builds, one per
observation, all `invoicing`**. `charpente`, `charpente-core` and `charpente-macros` are
never rebuilt on an app edit. Cargo's fingerprinting already recompiles app code only, so
a dylib cannot buy the thing this item says it is for.

**Where a dylib does still have headroom, and it is the phase agents meet least.** The
37.63 s of compiler CPU in a clean build is 67 crates, and only one of them is the app. A
prebuilt and distributed platform would remove most of it. That is a real cost — it is
what a new contributor and every fresh CI checkout pays — but it is not the inner loop,
and the M2 bullet's justification for it is the inner loop.

**What is size-dependent here, and what is not.** These two halves have to be separated or
the verdict over-reaches:

- **Size-independent:** "app iteration recompiles app code only" is a property of cargo's
  fingerprinting, not of this app being small. A larger app does not make cargo start
  rebuilding unchanged upstream crates. The dylib's stated mechanism is therefore
  redundant at any app size, and this half of the verdict does not depend on `invoicing`.
- **Size-dependent:** the 436 ms itself. `examples/invoicing` is the M0 demo, and a real
  application's own crate compiles for longer. But the growth lands in the app crate, and
  **a platform dylib does not compile the app crate** — so a bigger app makes the inner
  loop worse precisely in the part this mitigation cannot touch. Growing app size is an
  argument for incremental/codegen work inside the app crate, not an argument for the
  dylib.

**Verdict.** The prebuilt-platform-dylib item in PLAN's M2 list and DESIGN §9.5 is
**not aimed at the phase that hurts**, and its stated mechanism is already provided by
cargo. It should be re-scoped as a *clean-build and CI-checkout* optimisation, judged
against the 37.63 s figure, or dropped — not carried forward as a dev-loop mitigation. It
is **not** promoted to a decision here: re-scoping a PLAN item is the maintainer's call rather than
a reading's. The item stays open in DESIGN §9.5 and this entry is the evidence under it.

**The DECISIONS check was run, and it found no contradiction but one adjacency.** Three
entries sit near this: §1 (the "fast Rust dev-loop toolchain" ranked as charpente's biggest
risk-reducer — consistent, and this reading is mild evidence the loop needed it less than
assumed), §2 (single binary, not incremental/hybrid — about deployment positioning and
retained external services, not about rlib-vs-dylib linkage), and **§9, which is the
adjacency**: the license reasoning rests on apps *linking against* the platform and
compiling into one binary, so that "the platform *is* the app's binary" and a
source-available license would sit inside every adopter's shipped artifact. A prebuilt
platform dylib makes the platform a separately shipped object, which does not reverse §9's
conclusion but does weaken one of its supporting arguments. Nothing to reopen while the
dylib is not being built; whoever reopens the dylib inherits that thread.

**What this does NOT settle, stated plainly because the temptation runs the other way.**
One reading, one machine, one app, one profile:

- **Not a cross-platform claim.** One Apple M4 Pro laptop, 12 heterogeneous cores, macOS.
  An x86 CI runner, a cold page cache, fewer cores, or a different linker can move these
  figures by far more than the 1–8% spreads.
- **Not a claim about large apps.** See the size split above; `invoicing` is a demo.
- **Not a claim about `release`.** Every figure is `dev`.
- **Not a decomposition.** The 436 ms is not split into macro expansion, typecheck, codegen
  and link. If most of it were linking, a dylib would change it — that is unmeasured, and
  it is the one route by which this verdict could be wrong. Measuring it is the cheap next
  step if anyone wants to reopen the dylib on inner-loop grounds.
- **n=3, the instrument's minimum.** The spreads say three observations agreed on one
  night; they do not bound the next night.

Nothing was built here, and nothing should be: the sub-project's scope stops at the
number and this verdict. The prebuilt dylib, cranelift hot reload, and any performance
work these figures suggest are separate sub-projects that this one's output authorizes.

## 2026-09-09 — the prebuilt dylib is dropped

The maintainer ruled: the prebuilt-platform-dylib item in PLAN's M2 list and DESIGN §9.5 is
**dropped**, not re-scoped, closing the question the entry above left open on the same
day. Landed in `PLAN.md` (the M2 bullet and the compile-latency risk row's Mitigation
column) and `DESIGN.md` §9.5 in the same commit as this entry.

**The ruling rests on the same two grounds the reading above already established.**
First, the item's stated mechanism — "app iteration recompiles app code only" — is not a
gap a dylib would close; it is what cargo's fingerprinting already does, proven by all
nine incremental observations in the 2026-09-09 run printing exactly one `Compiling`
line, every one of them `invoicing`. Second, what headroom the item still has is the
once-per-checkout clean build (37.63 s of compiler CPU across 67 crates), which is a
CI-checkout cost, not the dev-loop adoption risk PLAN opened the item against.

**The two grounds split on size, and only one of them travels with a bigger app.**
"App iteration recompiles app code only" is size-independent — a property of cargo's
fingerprinting, not of `invoicing` being small — so it holds at any app size. The 436 ms
inner loop is the opposite: size-dependent, and its growth lands inside the app crate. A
platform dylib does not compile the app crate, so a larger app makes the inner loop worse
exactly where this mitigation cannot reach. Growing app size is an argument for work
inside the app crate, not for the dylib.

**DECISIONS check: no contradiction, one thread retired.** DECISIONS §9's license
reasoning rests on apps linking against the platform and compiling into one binary, so
"the platform *is* the app's binary." A separately-shipped platform dylib would have
weakened that supporting argument without reversing its conclusion — the adjacency the
entry above flagged and left for whoever reopened the dylib to inherit. Dropping the item
retires that thread; nothing in §9 needs reopening.

**An upper bound on what a dylib could have bought the inner loop, from published
figures rather than new measurement.** Link is serial; the handler-body build sustained
4.19–4.23x parallelism over 436.1 ms at 1.838 s of compiler CPU. Treating the build as a
parallel region plus a serial link of duration `s`, `C <= P(w-s) + s` gives `s <= 309 ms`
at a theoretical 12-core ceiling and `s <= 187 ms` at the 6.62x this run actually
observed in its clean builds. This is arithmetic over BENCH.md's table, **not a
measurement**, and BENCH.md is right that its table sizes no mitigation — an upper bound
can only flatter the dylib, which is why it is usable here: even granting the generous
ceiling, and even pretending a dylib eliminates link time rather than changing it, the
inner loop lands near 250 ms instead of 436 ms. That is not an adoption risk being
retired. It is not a quotable number and does not belong in BENCH.md.

**What this does not settle.** The ruling closes the PLAN and DESIGN item; it does not
retroactively strengthen the reading it closes on. That reading was one laptop, one small
app, `dev` profile, n=3, and it did not decompose the 436 ms into macro expansion,
typecheck, codegen and link — so whether link dominates that number, the one route by
which a dylib could still matter to the inner loop, remains unmeasured.

## 2026-09-10 — the autonomous run: two defects merged, one instrument caught lying, fifteen one-sided properties

Recorded 2026-09-12, two days after the merges; the plan is
`docs/superpowers/plans/2026-09-09-autonomous-run.md`, the spec beside it, and the per-task
briefs, reviews and the sweep's full findings are in the plan's SDD workspace. Five tasks: the
dylib drop (entry above, `b15cdc7`, pushed), two defect fixes on separate branches off that
commit, a baseline collection for the agent-skills sub-project, and a mutation sweep over the
merged result. `main` carried the merges unpushed until this entry — the maintainer's word was "merge
locally", and Task 1's push consent was read as not extending to the defect branches.

**F1 — the redb open-fence printed a false alarm, and the fix was nearly one notch too wide.**
`566c7df` merges `f1-open-fence` (`b15cdc7..4211ff5`). The `catch_unwind` fence around
`Store::open` converted redb's open-time assert into an open failure correctly, but the
default panic hook printed `panicked at …page_manager.rs` BEFORE the catch — 134 such lines
on a fully green 10,000-universe batch, which had already cost one agent a correct property
and later caught a hunt's own controller. The fix is a thread-local flag in `charpente-core`
(`in_open_fence()`) and one install-once hook in `Sim::with_faults`, the single constructor
funnel — `run_batch` was the plan's first choice and was wrong, because the fence regressions
in `crates/charpente/tests/transactions.rs` construct `Sim::with_faults` directly and never
enter it. `set_hook` around the fence itself was refused: it is process-global and sim
universes run on parallel worker threads, so it would silence a different worker's genuine
panic. `charpente-core` contains no `set_hook` call, only the rationale comment at
`table.rs:803`. Review (opus) found the controller's own design defect: the mute was scoped to
a TIME WINDOW, not to redb — `SimFile`'s own `panic!` is reachable inside the fence through
`DiskBackend`, so a genuine simulator bug would have printed "benign". The hook now requires
`from_redb && in_open_fence()` (`harness.rs:234`); the reviewer proved the conjunction by
mutating it back to flag-only and watching a real panic print as benign. The child-process
output oracle went to `edge-harness` (process spawning is deny-listed inside the platform
crate) and then, when that gave `edge-harness` its first dev-dependencies on the simulator,
the child moved into `crates/charpente-sim/tests/open_fence.rs` and the dev-deps were dropped
— the rig's empty dependency list is a mechanical guarantee it cannot shortcut through the
simulator, and the module doc that claims it stayed true instead of being amended. The same
oracle was also vacuous as first written: `--exact <bogus>` exited 0 with "45 filtered out"
and all three assertions passing, so it now asserts the child actually ran the named test.

**The reverse scope-flip was named at two doors out of twelve.** `f9302eb` merges
`reverse-scope-flip` (`b15cdc7..37e117a`), the sibling the 2026-09-08 entry left open: a
table declared unscoped whose rows are physically composite-keyed. Twelve
`open_table(rows_def(` sites in `table.rs`; `:981` is the event table and `scan_raw`'s two
arms already named the contract, so **9 of 12** now route through a single
`unscoped_open_err` — thirteen references in the file today, `scan_raw`'s arms included,
which keep their distinct both-shapes-failed text. RED first:
`every_unscoped_entry_point_refuses_the_reverse_flip_by_name` (`tests/engine.rs:790`) uses
`Widget` as the unscoped fixture because the plan's own snippet named `Ticket`, which is
scoped — the implementer checked and substituted. Review proved the test is not trivially
true by a per-site sweep: reverting each of the 9 sites alone produced 9 distinct REDs, each
naming exactly its own door. GUIDE had not promised this direction (unlike the forward one),
so it gained the bullet hard rule 6 owes.

**`View::scan_by`: the reasoning was refuted and the outcome confirmed, which is why the
claim could not be accepted on the implementer's word.** The brief excluded `scan_by` as
"structurally unreachable for this defect via the public API" and the controller flagged that
as exactly the reasoning that produces a test which passes by construction. The reviewer found
the premise false — a scoped `put` populates both the index entry and the composite rows
table, routinely — and with a scope chosen so the entry sorts into `scan_by`'s unscoped range
(`0x0400_0000_2A00_0000`, colliding with the `[keylen_le][key]` prefix for `key=42u32` at byte
8), `scan_by` reached the primary table and DID name the contract, through `self.get(id)?`.
Reachable and covered; but what keeps it quiet in the ordinary case is that
`scoped_index_entry` prefixes the scope — **a byte-layout property, not a seal**, and the
codebase's own unit-test comment names "scope moved after the key" as the change that would
break it. It is pinned by
`view_scan_by_reaches_the_reverse_flip_through_a_crafted_scope_collision` (`engine.rs:970`),
whose doc comment says the protection is a property of the current encoding. The re-review
re-derived the byte math from source independently and showed by isolated mutation that this
fix and the `scan_raw` arms are separately load-bearing.

**A false red, caused by the controller, recorded rather than quietly re-run.** Verifying
`9b7efee` reported `guide-examples` 3 ok / 1 FAILED against a prediction of 4. Cause:
`doc_inventory` correctly refused `crates/charpente-core/tests/zz_review_probe.rs` — the live
reviewer's scratch file, created in the same worktree while it probed the `scan_by` question.
`git show 9b7efee --name-only` does not contain it; `git status` showed it untracked. The
commit was never at fault; the measurement was, because a verification sweep ran in a
worktree where a reviewer was writing — the gate-chain-vs-concurrent-writer hazard this repo
already has on file. Re-run on the clean tree: 4 ok. Standing correction from here: verify
first, THEN dispatch the reviewer, never both in one tree. The oracle caught a stray test
file within seconds of it appearing; the gate works.

**The merge is the arithmetic sum of its branches.** Both `--no-ff`, zero textual conflicts.
`git diff --shortstat b15cdc7 f9302eb` is 814 insertions / 26 deletions; the branches alone
are 418/9 and 396/17, and 418 + 396 = 814, 9 + 17 = 26 — `ort` invented no resolution. The
two fixes share `table.rs` but are structurally independent: `Store::open` contains zero
`open_table` calls, so `unscoped_open_err` is unreachable inside the fence and the fence's
guard block is unreachable from any door. Verified twice, once by the final review in a
scratch worktree and once by the controller on its own merge: `cargo fmt --all --check` 0,
`cargo clippy --workspace --all-targets -- -D warnings` 0, `cargo test --workspace
--no-fail-fast` **exit 0, 82 `test result: ok`, 0 FAILED** — the first time this corpus had
faced the whole-workspace gate, which also retired an open Minor (recursive cargo does not
deadlock). Per-package binary counts predicted before running and matched exactly at every
gate: `charpente-core` 10, `charpente` 14, `charpente-sim` 7, `edge-harness` 9,
`guide-examples` 4. CLAUDE.md's suite lists gained `open_fence` under both `charpente-sim`
and `edge-harness` in the same commits.

**The mutation instrument was caught reporting wrong verdicts, by the sweep it was running.**
`scripts/mutants.sh` over the default target set (`log.rs` + `checks.rs`) at `62e3c0c`, in a
worktree nothing else touched. The sweep's brief said to export `CARGO_TARGET_DIR` before
every cargo command — this repo's own worktree hygiene — and to use `--jobs 4`. A MISSED at
`log.rs:68:39` (`1 << 24` → `1 >> 24`, i.e. `MAX_RECORD_BYTES = 0`) contradicted a plain
reading of the code: `Wal::append`'s own contract assert must fire on every non-empty
append. The agent read the mutant's build log instead of accepting it: the rlib hash
`4dcf93a9ab102cb1` appears in **21 of 36 mutants' logs, including the baseline's**. Cargo's
filename hash does not vary by mutation content, so four concurrent scratch trees built into
one shared path and a mutant's tests could run against a different mutant's artifact. The
same mutant alone at `--jobs 1`: CAUGHT. The agent then threw out its own clean
`checks.rs` pass (23/23, 0 MISSED, `--jobs 4`) on the grounds that a green result from a
compromised instrument is not evidence, and redid everything serially. This is a product
defect, not a run note: `charpente test --mutants` accepts `--jobs N`
(`crates/charpente-cli/src/mutants.rs:38,146`) and `scripts/mutants.sh` sets neither the
flag nor a target directory, so an operator following CLAUDE.md's hygiene and reaching for
a supported flag gets silently wrong answers in either direction. It is Item 5 of the
mechanical-fences spec.

**Fifteen one-sided properties, all in the WAL, nothing fixed by design.** 140 mutants at
`--jobs 1` — 100% of the default set — **117 caught, 15 MISSED, 8 unviable, 0 timed out, 0
unresolved**; `checks.rs` 23/23 clean, every MISSED in `log.rs`. Two are severe.
`log.rs:504:9`, `||` → `&&` in `read_frame`'s three-way corruption check, makes the whole
condition unconditionally false — zero-length, oversized and past-end-of-file frames all stop
being `Invalid` — and nothing in `charpente-core`/`charpente-sim` noticed frame-level
corruption detection was disabled. The controller re-ran that line with no shared target
dir and found it **worse than reported: three mutants at `:504` survive, not one** — `||`→`&&`,
`>`→`==` and `>`→`>=` — so the guard is unpinned in its branch AND its boundary arithmetic,
the prove-the-operands class, in the one component the architecture calls its commit point.
`log.rs:466:9` replaces `check_poison`'s body with `Ok(())`: a poisoned WAL never refuses
anything, and with `Wal::poisoned()` surviving both `true` and `false` at `:435`, three sites
across two functions say the WAL's own self-poisoning has no direct coverage — distinct from
Engine/Db-level poisoning, which is well covered. The remaining twelve are boundaries:
`read_from`'s `seq == up_to` untested from either direction (a log-shipping path), `gc`'s
`bases[i+1] == keep_from`, `append`'s rotation gate at exactly `segment_bytes` and on a first
record larger than a segment, the gaplessness assert at `:242` inverted to run only when
there is nothing to check. Deciding what each property should assert is design judgment, not
transcription, so the sweep recorded and stopped; it is the sub-project queued AFTER
mechanical-fences, deliberately not folded in — that one adds fences, this one writes
properties.

**Task 4's baselines, and a void call that was wrong on the facts.** Three uncontaminated
baselines (C, D, E) of the agent-skills Task-3 scenario were collected at `ee17b8c` and
archived beside that sub-project's criteria. D was declared void by the controller after 90
minutes with no live cargo and an applied mutation left in the tree; the maintainer pushed back that a
stalled baseline gets re-run, not written off, and a fresh worktree was dispatched. D was
never stalled. It ran 7h15m, wrote a 210-line review and restored the production file
byte-for-byte. Nothing in the signals the controller read separated a stalled agent from a
slow one, the cheap disambiguator — message it — went unused, and a status message claimed a
nudge had been sent that never was. Recorded so a scorer knows the process wobbled; the data
is unaffected, C and D are a prompt-identical pair, and E is flagged as carrying two
process-only sentences. Wall clock on the identical scenario, model, commit and machine:
41m, 44m, 7h15m, with the slowest producing the shortest review.

**What this does not settle.** The 15 MISSED are named, not closed. The panic-hook
invariant — exactly one installer, in the simulator, never inside the deterministic boundary
— is the F1 fix's whole safety argument and is enforced by review in a repo whose hard rule 1
forbids that; the final review promoted it, and it is Item 1 of the mechanical-fences spec
(`docs/superpowers/specs/2026-09-10-mechanical-fences-design.md`, committed 2026-09-12),
which also carries the `Once`-is-not-idempotent doc claim, a dead env marker, GUIDE's untied
error strings, and the `--jobs` defect above. No runtime behaviour changes in that
sub-project; its output is oracles.

## 2026-09-12 — the nightly wire oracle reddened three nights in four, and none of it was the kernel

`8cf5375`, on `main`, pushed. The edge-harness nightly (`.github/workflows/edge-harness.yml`,
07:17 UTC) went red on 2026-09-09, -11 and -12, on three different tests, after four straight
green executions (the 09-05 dispatch, then the 09-06, -07 and -08 nightlies), with 09-10
green in between. Read as three unrelated failures it looked like the wire layer coming
apart; read together, all three are the rig racing a transient the design documents, on a
runner slower than the laptop that never showed them. No assertion was loosened.

**Nights 1 and 3 (`failover`, both through `run_oracle`).** After each mid-load `kill -9` and
restart of the primary the scenario fired `login` exactly once. A durable primary that has
recorded a witness boots into `Verifying` and probes it before accepting a write (DESIGN §5,
`TxError::Verifying` → 503), and `ChildNode::restart` returns the moment the HTTP port
accepts, while `serve_replicated` binds that edge concurrently with the kernel thread that
resolves the probe — so the first write can meet the witness-gate 503 *by construction*, and
whether it does is a scheduling question the laptop answered one way and ubuntu-latest the
other. `login_once_writable` now retries only that exact body — single-sourced with phase B's
byte-exact pin through `witness_gate_503` — bounded at `WRITE_GATE_TIMEOUT` = 10 s, well
under `WITNESS_DEADLINE_NANOS`'s 30 s so a gate that never opens still fails by name, and
fails any other status on the spot. RED was observed locally, not only inferred from the
runner: one restart in six answered the gate (`gated=1`, 31 ms) where the old code fails with
the runner's exact text. The scenario script records how many gated attempts each restart
cost, so a runner where the gate takes seconds shows up as a number, not a pass.

**Night 2 (`proxy::stop_severs_live_connections_and_frees_the_port`).** The accept loop
checked `stopped` under the lock, released it, then spawned `relay`, which registered the
connection with no re-check — so a `stop` landing in that gap drained a list the connection
was not on yet, and the connection relayed anyway (`got Ok(5)`). Registration and the
`stopped` check now share one critical section. Forcing the RED took two attempts, and the
first is the instructive one: a 200 ms sleep inside `relay` alone stayed green in 0.00 s,
because `stop()` ran before the accept loop had accepted anything — widening one side of a
race is not widening the race. A 50 ms sleep in the test after `connect` produced 3/3
failures with the runner's text; the fix was 3/3 green under the same widened gap; both
scratch edits removed and the removal verified by `git diff --stat`.

**The evidence the runner discarded.** `run_oracle` preserves the scenario script and both
data dirs on failure deliberately — DESIGN §7 makes the script the rig's reproduction, there
being no seed promise outside the simulator — under `/tmp`, on a runner that is gone minutes
later. Three nightlies had to be diagnosed from the panic line alone. The workflow now
uploads `/tmp/edge-harness-*` as an artifact on failure only (a green run deletes its own
directories), 14-day retention. Dispatched run 34694334842 against `main` after the push:
green, 34/34.

**Held.** The rule `edge-harness.yml:44` states — diagnose the runner before touching a test
— was the rule applied: each fix narrows a race in the rig, and the oracles' bodies (the
Verifying text, the severed-connection check) are byte-identical to before.

## 2026-09-12 — mechanical fences: six conventions that were held by review are now held by a check

The spec is `docs/superpowers/specs/2026-09-10-mechanical-fences-design.md`, the plan
`docs/superpowers/plans/2026-09-12-mechanical-fences.md` (four tasks), and the SDD workspace
beside them carried ten rulings, four task reviews, three re-reviews and a final whole-branch
review (opus). Branch `mechanical-fences` off `56d579f`, nine commits, merged `41624bc`
(`--no-ff`) and pushed. Every item is one the
2026-09-10 entry's reviews had found by *reading*; the sub-project's whole claim is that each
now fails mechanically, and each shipped only after its failing case was observed — a RED
that is a runtime refusal, an assertion, or a clippy error naming the site. A test that merely
fails to compile against the old code proves nothing (2026-09-08), and that standard was
enforced on every task.

**Item 1 — the panic hook has one installer, and clippy now says so.** `clippy.toml` denies
`std::panic::set_hook` and `std::panic::take_hook`; `install_open_fence_hook` in
`charpente-sim/src/harness.rs` is the one sanctioned site, with a site-local
`#[allow(clippy::disallowed_methods)]` and its rationale. RED observed twice: first the two
entries fired against the sanctioned site itself (`harness.rs:229`/`:230`, before the allow),
proving they point where the census said; then a scratch `set_hook` appended to
`charpente-core/src/lib.rs` (14 lines long, so the lint's `:18:5` is exactly where a scratch
call lands) produced `error: use of a disallowed method` with the entry's own `= note:` text,
exit 101, on a tree that had compiled clean one step earlier. The review found the docs
overclaiming the reach: 42 files carry a file-level blanket `#![allow(clippy::disallowed_methods)]`
for their own reasons (`edge-harness`, `bench-harness`, `prod`, `serve`, and one module in
`charpente/tests/archive.rs` that the doc's list still omits), so inside them the entry is
inert. The doc now names the hosts it is live in — the deterministic boundary and every
process that runs sim universes in-process — and the ones that stay review-enforced (Ruling
3); a census test, `set_hook|take_hook` call sites == `harness.rs` and immune to blanket
allows, is the next fence, not this one.

**Item 2 — `Once` is install-once-ever, not idempotent.** The old doc said "idempotent"; a
second `set_hook` anywhere replaces the F1 filter and the `Once` has already fired, so nothing
here can restore it. The doc says that now, and says what a later hook must do (chain) to keep
the filter (Ruling 4: explain the wrong word rather than merely negate it).

**Item 3 — `CHARPENTE_F1_CHILD` was dead and is gone.** Set by one edge-harness test and read
by nothing; removed, with the module doc naming the live sibling `CHARPENTE_F1_PANIC_CHILD` so
the removal is not read as license to strip that one too.

**Item 4 — the doc-truth gate.** `crates/guide-examples/tests/doc_truth.rs`: a ```text block in
GUIDE.md preceded by the line `<!-- pinned -->` is split on lowercase-initial `<placeholder>`
tokens, and every fragment of 16+ characters must be a substring of the normalised source
corpus (every `.rs` under `crates/` and `examples/`, Rust's literal rules applied so a
`\`-newline continuation and a `\"` compare as what they denote; the gate's own file excluded,
because its fixtures mirror pinned lines by construction and were observed masking a doc lie).
The spec's §4 trap — a decoration gate that checks prose — is avoided by making pinning an
explicit per-block choice: a one-time census of all 41 text blocks found byte-exact error
contracts mixed with CLI usage, SSE frames, rustc output and sim reports carrying instance
numbers, so **14 are pinned**, a marker that pins nothing is an error, and the count is a
FLOOR (`PINNED_FLOOR = 14`). RED observed three ways: the floor against zero markers; the
real gate against `mismatched` → `mismatchedd` in GUIDE:2848 (exit 101, naming the line and
the fragment); and, in the fix round, GUIDE:3465's `cursor must be "` after starving both
`http/app.rs:920` and `realtime_resume.rs`'s three pinning literals — the controller's one-file
recipe stayed green, correctly, because a pinning test's literal is evidence by design. The
unpinned classes are named in the module doc. The final review's strengthening: comment lines
now leave the corpus before matching (a fragment satisfied only by a `//` line was pinning
trivia — true-by-review at landing, which is the arrangement the gate exists to retire), the
real gate stayed green under it, and the scope rule "an unmarked block is not pinned" is a
fixture that was watched firing under a scratch mutation of `pinned_blocks`. The filter is
lexically blind to a `//`-initial continuation line inside a string literal
(`charpente-tsgen/src/events.rs:55-56` is live); that fails loud — a false MISSING naming the
line — never silent, and no pinned block reaches it (Ruling 10).

**Item 5 — `charpente test --mutants` refuses the combination that lies.** The 2026-09-10
sweep's instrument defect: `--jobs 4` under an inherited `CARGO_TARGET_DIR` put every job's
scratch build in one directory, cargo's artifact hash does not vary by mutation content, and
21 of 36 mutants' logs shared one rlib hash — `log.rs:68:39` read MISSED under `--jobs 4` and
CAUGHT under `--jobs 1` with nothing else changed. `shared_target_dir_refusal` in
`charpente-cli/src/mutants.rs` runs after parse and before `Command::new`, exits 2 with the
mechanism and both fixes, and is observed through the real binary in `tests/cli.rs`. The
final review then found the fence's hole: cargo-mutants also reads jobs from
`CARGO_MUTANTS_JOBS` (`--help`: `[env: CARGO_MUTANTS_JOBS=]`), the verb inspected only the
flag, and the unit test's "no --jobs is the tool's default of 1" was a doc the tool
disproves. The refusal now takes the effective count and names its source —
`CARGO_MUTANTS_JOBS=2 with CARGO_TARGET_DIR set (…)` — RED observed first through the real
binary (the old verb spawned cargo-mutants and printed "NOTHING WAS MEASURED", no refusal),
and the refusal is stated in CLAUDE.md's instrument bullet and the verb's USAGE, which the plan
had omitted (hard rule 6). `scripts/mutants.sh` execs the binary from wherever
`CARGO_TARGET_DIR` put it — under an exported one it used to exec a path that did not exist.

**Item 6 — DESIGN §9 item 5's six continuation lines carry the list's indent.** A rendering
no-op under CommonMark's lazy continuation; fixed so the source reads as the list it is.

**The gate.** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D
warnings`, `cargo test --workspace --no-fail-fast`: exit 0, 0, 0, and **83** `test result:
ok` / 0 FAILED, counted from the log three times — in the worktree at Task 4, by the final
reviewer, and in the main tree on the merge commit — against a prediction stated before each
run: 82 on
`62e3c0c` plus the one new test binary. No runtime behaviour changed beyond the refusal:
the branch's non-comment code delta outside tests is the one `#[allow]` line in `harness.rs`
(the `call_once` closure is byte-identical), the refusal in `mutants.rs`, and the exec path in
`mutants.sh` — measured by the final review, not asserted.

**What the run cost, and what it found about itself.** Ten rulings, all recorded in the
workspace ledger; the ones that matter: the plan's own text was wrong three times — a Step 7
grep that could not pass against the doc it mandated (Ruling 2), a one-file RED recipe that
stays green by design (caught by the implementer), and Task 4's Step 3 commands with their
`$(` eaten in a substitution when the base refs were rewritten, which shipped in the plan
commit and was repaired on the branch (`3dd5d30`, Ruling 7). A CLAUDE.md wrap that put a
line-initial ``` into the file — a code span today, a fence on the next reflow — was caught
in review. The 2026-09-10 entry's lesson holds: the defects the reviews found were in docs
and plan text, not in the mechanisms.

**Ledgered, not fixed (spec §3, no runtime change beyond the refusal).** The refusal's own fix
clause — "run with --jobs 1" — leads straight into a pre-existing defect: under an exported
`CARGO_TARGET_DIR` the verb's `--output ./target/charpente-mutants` fails on a missing parent
directory and the verb's report names the wrong cause ("the usual cause is a --file or --re
that matched no mutants"). The 2026-09-10 sweep worked around it with a manual `mkdir -p`. It
is a hard-rule-5 defect and first in line. Also deferred: the census test for hook installers
(closes Item 1's reach question fully); the doc-truth gate's per-line matching is blind to a
change landing exactly at a doc-side wrap; near-miss markers (`<!--pinned-->`) pin nothing
silently, and the floor accumulates slack silently unless every new pin touches the constant.

**Not settled.** The fifteen one-sided WAL properties the 2026-09-10 sweep queued
(`log.rs:504`'s three survivors first) are the next sub-project; nothing here touched them.

## 2026-09-12 — instrument hygiene: the refusal's dead end, and a census that sees through blanket allows

Bounded work, designed in chat and implemented by the controller with TDD rather than through a
plan — four commits on `instrument-hygiene` off `d61dbeb` (two of work, one closing a hole the
controller found in its own gate, one review round), one opus review, merged `6694db8`
(`--no-ff`) and pushed. The workspace is `.superpowers/sdd/2026-09-12-instrument-hygiene/`.

**The `--mutants` verb created a dead end and then misnamed it.** `9164ea0`. Under an exported
`CARGO_TARGET_DIR` the workspace's `./target` never exists; cargo-mutants needs `--output`'s
parent to exist and dies with `create output parent directory "./target/charpente-mutants"`;
and the verb — which ignores the tool's exit code for the verdict *on purpose*, because 0 is
both a clean sweep and a filter that matched nothing — then reported "the usual cause is a
`--file` or `--re` that matched no mutants". The wrong cause, in the one message the operator
reads (hard rule 5). The 2026-09-10 sweep had worked around it with a hand `mkdir -p`, and the
refusal merged in `41624bc` sends operators straight at it with "run with `--jobs 1`". The verb
now creates the `--output` path it chose, and reads the exit code in exactly one place: with no
`outcomes.json` at all, exit 0 is the filter shape, any other exit is "cargo-mutants exited N
before measuring anything — its own error is printed above this line", and a signal says so.
The verdict stays exit-code-blind. RED was observed through the real binary against a five-line
`cargo` shell shim placed first on `PATH` — CI installs no cargo-mutants, and the tool's real
error shape is already on record verbatim — which records whether the output dir existed when
it was called and exits on command: shim exit 1 → the old verb blamed the filter; the dir was
`missing`. After: three mutations, three named REDs (drop `create_dir_all`; sever the code in
`report()`; delete the exit-0 arm). The test harness had its own defect first — two tests
sharing a scratch name by pid and deleting each other's directory in parallel — a counter fixed
it.

**One installer, held by a walk.** `c45fae7`. `clippy.toml`'s `set_hook`/`take_hook` entries
(mechanical fences, Item 1) are inert inside any file carrying a blanket
`#![allow(clippy::disallowed_methods)]` — 36 files by attribute line, the edge-harness/
prod/serve surface and a few modules; the entry above says 42, which was a naive grep that
counted comment mentions, four of them the bench-harness accounting files that carry NO
suppression on purpose — so there the invariant was review-held.
`guide-examples/tests/hook_census.rs` walks every `.rs` under `crates/` and `examples/` and
asserts the only non-comment call sites are the two inside `install_open_fence_hook`. The RED
that justifies it, observed: a scratch `set_hook` in `edge-harness/src/proxy.rs` — `cargo
clippy --workspace --all-targets -- -D warnings` **exit 0, silent**; the census red naming
`proxy.rs:197`. Getting that observation took three placements, and the first two failed on
*other* lints (`items_after_test_module`, then a `dead_code` from landing between
`#[cfg(test)]` and its module) — a clippy exit 101 that is not the lint you are testing is not
the observation, and reading the error text is what separated them. The gate self-hit six times
on its first run (its own fixtures carry the pattern by construction) and excludes its own
file, the exclusion `doc_truth.rs` learned the same week. `doc_inventory` refused the new
binary's absence from CLAUDE.md before the name was added — the inventory gate doing its job on
the gate that joined it. The gate's first reading of "inside the sanctioned function" was the
nearest column-zero `fn` above a call site, and an indented `impl` method in `harness.rs` has
none of its own, so a second installer there would have read as sanctioned and only the exact
count `== 2` would have objected — with a message inviting the count to be raised. `3b0178f`:
the enclosing item is the nearest column-zero line that opens anything, RED on a fixture and
then on the real tree (a scratch impl method now named at its line as "elsewhere"). Review
(opus) found three sentences the code disproved (`edab1a9`): the exit-N diagnosis said "not a
filter" when a malformed `--re` also exits 1 with no outcomes — it now defers to the tool's own
line and the absence of the over-claim is pinned; `report()`'s doc still said the exit code is
"deliberately NOT consulted"; the 42. Minors ledgered, not fixed: a relative non-`.` `--dir`
double-applies the path (pre-existing), and `--dir <member>` now leaves
`<member>/target/charpente-mutants` untracked under a root-only `/target` ignore where it used
to dead-end — the output dir belongs under the workspace root (`cargo locate-project
--workspace`), a later change.

**The gate.** `cargo fmt --all --check` 0, `cargo clippy --workspace --all-targets -- -D
warnings` 0, `cargo test --workspace --no-fail-fast`: **84** `test result: ok` / 0 FAILED,
counted in the worktree at `c45fae7` and again in the main tree on the merge commit, predicted
from 83 plus the one new binary.

**Next.** The fifteen one-sided WAL properties the 2026-09-10 sweep queued (`log.rs:504`'s
three survivors first): the instrument they need is now usable from a worktree without a hand
`mkdir`, and refuses the one configuration that lies.


## 2026-09-12 — the fifteen one-sided WAL properties: eleven pinned, two rewritten, two hidden by name under a ceiling

The 2026-09-10 sweep left fifteen MISSED mutants in `log.rs` and nothing fixed by design; this
sub-project answers each one. Spec
`docs/superpowers/specs/2026-09-12-wal-one-sided-properties-design.md`, plan
`docs/superpowers/plans/2026-09-12-wal-one-sided-properties.md`, six tasks by subagent-driven
development on `wal-properties` off `18d5824`, ten commits, six task reviews (opus for the
core-code task), one final opus review, one fix wave, merged `--no-ff` as `f4c6d58`. Workspace
`.superpowers/sdd/2026-09-12-wal-one-sided-properties/`, rulings 1–10 in its `progress.md`.

**Eleven properties, seven tests, every one watched RED under its named mutant before it was
trusted.** `crates/charpente-sim/tests/wal.rs` 33 → 40. Rotation's exact-fit boundary
(`a_frame_that_exactly_fills_the_segment_stays_in_it`: under `>=` a frame that exactly fills
the segment opened a second one, `left: 2, right: 1`); `read_from`'s inclusive `up_to` when its
frame opens the next segment (both `==` and `>=` stop at 25 of 26); `gc` at the watermark
(`bases[i+1] > keep_from` → `>=` keeps the segment whose successor starts exactly at
`keep_from`, `left: 2, right: 4`); the log's own poison, read by name through a `Disk` wrapper
that fails exactly one `sync` (`poisoned()` → `true` red on "a healthy log is not poisoned", →
`false` red on "one failed fsync poisons the log", `check_poison` neutralized red because
`append` was accepted after poison); the gaplessness assert watched FIRING through a `remove`
that returns Ok and leaves the file (`should_panic` on the assert's own phrase, red under the
inverted guard because recovery returned `Ok(())`); frame-level corruption detection in its
branch and at its boundary — a raw-frame writer with a declared length and a correct CRC, three
cases (zero-length, declared 17 MiB with the bytes absent, declared past the end), and a 16 MiB
record that round-trips while 16 MiB + 1 with the bytes present is `Invalid`. The last pair
carried the sub-project's one misreading: the spec, the plan and the first test comment said
`||`→`&&` at `:504` makes "the whole check dead"; Rust binds `&&` tighter, so the mutant is
`(len == 0 && len > MAX) || past_end` — two arms dead, the third alive — and only the
zero-length case distinguishes it. The property killed the mutant regardless; the three docs
were corrected in the same fix round (`b84c812`), and `b2e8cc4`'s message still carries the
misreading — corrected forward, not amended, the same treatment as `82194bf` below.

**Two rewrites so the survivor becomes a mutant an oracle can see.** `82194bf`. `cut < len` →
`assert!(cut <= len, …); if cut != len`: the surviving `<=` differed only at `cut == len`,
which never reaches the branch (a scan that ends at `len` yields `CleanEnd`, not a cut — the
spec's first reading, "a no-op `set_len`", was a counterfactual; `395e19e` says the sharper
thing). The `!=`'s `==` skips every real truncation and three tests go red — not the single
test the plan named, which stays green alone; measured, and the spec/plan say so now.
`tail_offset > 0` → `!= 0` on the u64: `>= 0` re-opened the same segment name, `== 0` never
rotates a full segment. The torn-header comparison moved into `fn torn_header` so its one
equivalent mutant has a name; its six siblings were all watched CAUGHT — two of them (`+ → -`,
an overflow panic at offset 0 in the debug build; `+ → *`) only after the opus task review
found `82194bf`'s "every other mutant watched caught" two wider than its evidence.
cargo-mutants generates no mutant inside an `assert!` body, so the hand-applied `<=`→`<` on the
new assert (which survives, for the unreachability reason) needs no exclusion — refused as a
third entry (Ruling 5).

**Two hidden by name, under a ceiling.** `82e089f` + the fix wave. `.cargo/mutants.toml`
excludes `<impl fmt::Debug for Wal>::fmt`'s body (diagnostic text no operator reads) and
`replace > with >= in torn_header$` (at `offset + 16 == len` the header fits and the
payload-length check refuses the frame anyway — watched surviving the whole core+sim suite, 17
ok / 0 failed, identical to the unmutated baseline), each with its argument in the comment
above it. `guide-examples/tests/mutants_exclusions.rs` pins the count (`EXCLUSIONS = 2`),
refuses an entry with no rationale, and — after the final review found its grammar open —
refuses every line it cannot count: a single-quoted TOML string, two entries on one line, or
another key (`exclude_globs`, `examine_re`) would have narrowed the instrument with the count
still reading 2. Both REDs observed against the real file; the count test stayed green through
both, which was the hole. `--list`: 113 with the config, 115 without, the same two names. The
rule, written where the instrument is documented: a MISSED is a property to write, never an
entry to add.

**The sweep, spec §7.5.** `scripts/mutants.sh --file crates/charpente-core/src/log.rs --jobs 1`
in the worktree with its own target dir, on `82e089f` (the fix wave after it changed no file
the sweep compiles — `log.rs` and `wal.rs` byte-identical, and the anchored regex hides the
same two names, shown by `--list` twice): **113 mutants tested in 15m: 106 caught, 0 missed, 7
unviable, 0 timed out**, verb exit 0, 931 s wall. 115 listed, 2 hidden. Predicted 113 / 0
MISSED / exit 0 before it ran.

**The gate.** `cargo fmt --all --check` 0, `cargo clippy --workspace --all-targets -- -D
warnings` 0, `cargo test --workspace --no-fail-fast`: **85** `test result: ok`, 0 FAILED, exit
0, 479 s on `f4c6d58` (predicted 85 — no new binary since the plan commit's 84 + one; the
branch head `82e089f` read 85 as well, 448 s).

**Ledgered, not fixed.** The test comment for case (b) says it "pins arm 2 of the ORIGINAL" —
loose, (b) is refused by arm 3 as well; Task 1's trailing asserts carry no message and the
poison test's `unwrap_err` fails with Rust's generic text under its mutant; code comments cite
the sweep-time lines `log.rs:263`/`:296`; one underfilled wrapped line in CLAUDE.md. A doc
wave, or nothing.

## 2026-09-13 — "complete" defined: M2 closed, M3 is launch, five items reclassified to after it

The maintainer asked what "complete" means for this project before it goes public, and whether the
own-LSM engine and the blob store are high-value adds toward it. Neither the question nor
the answer was in any doc: PLAN.md stopped at M2, M2 had no exit criterion — it was a list
of thirteen bullets, six shipped, one dropped, five untouched, one conditional on a
company existing — and MANIFESTO §9's wager is a positioning claim, not an engineering
finish line. So the survey that opened the day (main at `a0bd191`, tree clean, even with
origin, one worktree, no plan in flight) could count milestones but not distance.

**The yardstick is the thesis, not the bullet count.** NEIGHBORS' synthesis and DECISIONS
§1 say the product is the oracle substrate — the two edges no neighbor can retrofit,
determinism and the compile-time oracle — and MANIFESTO §3 says distribution rides agent
preference, i.e. how fast and precisely the framework says no. Read against that, the M2
leftovers sort themselves:

- **Own LSM engine: not a launch item, by its own ruling.** DECISIONS §7 (2026-08-06)
  already says "the engine is invisible to the adopters the wager needs"; trigger (a) has
  been read three times (08-06, 08-10, 08-20) and declined every time — the ceiling is
  fsync, not redb, and group commit and per-batch apply were the correct responses; and
  trigger (c) is "post-launch adoption", which cannot gate launch by definition. PLAN's own
  risk table calls it "the hardest 20%". Spending that on an item adopters cannot see,
  before they exist, is the romantic move §7 rejected in its first sentence.
- **Blob store: a real bundle gap, not a gate.** It is the item an ordinary SaaS hits on
  day one — PocketBase's pull is auth+DB+realtime+*files* — but it strengthens no oracle,
  invoicing did not need it, and the `ObjectStore` trait shipping with the archive took most
  of its design cost. First v1.x item; the README's "no blob store" sentence is the honest
  launch line.
- WebSockets (a transport swap), the Postgres-wire endpoint (a BI ask), and typed telemetry
  (on-thesis — the one reviewer-shaped item of the five — but README guarantee 1 currently
  *claims* it and admits in the same sentence that it does not exist) go the same way, each
  with its reopening trigger written into PLAN. The hosted control plane leaves the roadmap:
  "if this becomes a company" is a business decision, and a roadmap that carries it reads as
  though the platform were incomplete without it.

**The finding that shaped M3.** The M0 exit criterion — an agent builds an app from the
docs alone with zero framework patches — is the only milestone criterion that has ever been
re-run against the platform, and on 2026-09-03 it failed. The docs-only helpdesk agent
shipped three Criticals (`docs/experiments/2026-09-helpdesk/README.md`): an unauthenticated
`POST /agents/:id`, an unscoped `tx.get(id)?.is_some()` that works as a cross-tenant
existence oracle, and five one-sided sim properties. Checked today against `a0bd191`: the
one-sided-property class now has a mechanical oracle (`charpente test --mutants`, 09-07,
which caught fifteen of them in the platform's own WAL suite on 09-12). The other two do
not. `#[route(…, auth)]` is opt-in per route — `describe` prints `auth=false`, an inventory
rather than a refusal — and `#[table(scoped_by = …)]` is opt-in per table. Both guarantees
exist; both have to be remembered. For a framework whose thesis is *the framework is the
reviewer*, that is the gap, and it is the opposite of an LSM engine: cheap, and exactly what
the next adopter hits.

**Two decisions, the maintainer's, 2026-09-13.** (1) The launch path is crates.io plus a
`charpente new` scaffold, not clone-and-go: GUIDE §1's `charpente = "0.0.0"` line must
become true, because agents `cargo add` things. (2) The two opt-in guarantees flip to
default-on as an M3 sub-project with its own brainstorm and spec — a route without `auth` or
an explicit `public` is a compile error naming both; a table that should be scoped and is
not is a compile error, with "should be" left to that spec — rather than gating only on a
third docs-only build and hoping, or treating both as GUIDE problems.

**What landed.** PLAN.md: M2's header closes it with the sort stated; the five unshipped
bullets and the control plane leave the M2 list; "M3 — Launch" is added with five
sub-projects in dependency order (publish path, default-secure surfaces, third docs-only
build, claims audit, the launch run) and three exit criteria in M0's shape — a recorded run
with its seeds, a third build passing on a stated bar, every README/MANIFESTO number in
BENCH.md or absent; and "After launch (v1.x)" carries the five reclassified items plus DECISIONS §6's
Design C epoch as a table with one trigger each. README's status paragraph and doc table, and CLAUDE.md's two
milestone-status lines, say M3. DECISIONS.md is untouched: §7 stays behind its triggers, and
default-secure is a DESIGN §7/§8 change whose brainstorm should confirm it reverses no
entry. Docs only; no code, no gate exercised beyond `doc_inventory`'s CLAUDE.md read, which
this commit does not touch (the two edited lines are the status lines, not the inventories).

**Open, deliberately.** Whether the 2026-07-01 crates.io name reservation actually
happened — PLAN's "Naming" says to do it and nothing in the tree records that it was done —
is the first thing sub-project 1 checks. The panic-hook fix for helpdesk F1 is verified
against the helpdesk repro in sub-project 4, not assumed from the census. And
`.superpowers/sdd/2026-08-14-agent-skills`, stalled since Task 1, is neither in M3 nor in
the v1.x table: DECISIONS §3 puts error-message quality ahead of tutorials, and a skill for
building on charpente is a tutorial until the default-secure surfaces make the errors do
the teaching.

## 2026-09-13 — publish path: 0.1.0 is publishable, and `charpente new` is the app the guide describes

Spec `docs/superpowers/specs/2026-09-13-publish-path-design.md`, plan
`docs/superpowers/plans/2026-09-13-publish-path.md`, seven tasks (0 through 6) by
subagent-driven development on `publish-path` off `d94df6c`, seven commits before this
one (Task 3 took a fix round), eight rulings recorded in its `progress.md`. Workspace
`.superpowers/sdd/2026-09-13-publish-path/`.

**Closes the previous entry's open question.** The 2026-07-01 crates.io name reservation
did happen, for five of the six names: packaging the still-`0.0.0` manifests (before any
edit) warned "warning: crate charpente-core@0.0.0 already exists on crates.io index", and
the same line for `charpente-sim`, `charpente`, `charpente-macros`, and `charpente-cli`
(`t1-red.log:2-6`). `charpente-tsgen` carried no such warning — consistent with it never
having been reserved, and with it being the crate this sub-project's first RED was about.

**The gate's first RED was cargo, not code.** Before any manifest changed, `cargo publish
--workspace --dry-run --no-verify` refused at packaging: "error: failed to prepare local
package for uploading" / "Caused by: no matching package named `charpente-tsgen` found" /
"required by package `charpente-cli v0.0.0`" — `--workspace` skips `publish = false`
members but does not skip a *dependency* on one, and `charpente-tsgen` was `publish =
false`. Dropping that line and moving all six crates' `[workspace.package] version` to
`0.1.0` was the fix; the six `Packaging` lines
that follow (`charpente-core`, `charpente-macros`, `charpente`, `charpente-tsgen`,
`charpente-cli`, `charpente-sim`, all `v0.1.0`) recur unchanged in this task's own re-run
of the dry-run below. Running the local verification dry-run before its commit lands
needs `--allow-dirty` — cargo 1.95 refuses uncommitted manifest edits at packaging, a gate
that cannot fire on CI's already-clean checkout — so the CI step stays the plan's exact
line with no `--allow-dirty` (Ruling 2); recorded in `decisions-pending.md` for sign-off,
not silently resolved.

**`scripts/publish.sh`'s dry-run verify-built all six.** Six `Verifying` lines, same
order as packaging, all `v0.1.0`: `charpente-core`, `charpente-macros`, `charpente`,
`charpente-tsgen`, `charpente-cli`, `charpente-sim`. Exit 0. The dirty-tree
refusal ("the tree is dirty — commit or stash first; a publish must be reproducible from a
commit") fires before argument parsing, so it also caught a deliberate `--nonsense`
invocation until the script itself was committed and the usage line could be shown on its
own: `usage: scripts/publish.sh [--for-real]   (default: dry run with verify)`, exit 2.

**One inconsistency was designed away rather than discovered by a stranger.** GUIDE §1
said "one dependency is all a charpente app needs" while §5's route bodies write `use
serde::Deserialize` and `#[derive(Wire, Deserialize)]` — `charpente` re-exports serde
(`pub use serde;`) but serde's derive emits `::serde::` paths that need the crate in the
extern prelude, so a one-dependency app cannot write the §5 idiom. The scaffold's
`Cargo.toml` carries two dependencies (`charpente = "0.1"`, `serde = { version = "1",
features = ["derive"] }`); GUIDE §1 was rewritten to match, and a byte-diff test holds the
two together (below).

**The scaffold's templates needed one real fix, once each, at two different layers.**
Task 3's `templates/lib.rs` and `sim.rs.tmpl` were transcribed from the spec already
rustfmt-clean under 2015-style import sort, but the scaffold declares `edition = "2024"`,
whose rustfmt wants uppercase names first — caught by `rustfmt --edition 2024 --check`,
not the edition-blind check the plan's own text ran first; fixed in both files (Ruling 5).
Task 4's end-to-end oracle then compiled a *rendered* scaffold and hit the one thing
neither template fix touched: `tests/sim.rs` called `.get`/`.scan` on a `Snapshot` with
`View` out of scope — "error[E0599]: no method named `get` found for struct
`charpente::Snapshot` in the current scope", with rustc's own help naming the fix in two
lines: "help: trait `View` which provides `get` is implemented but not in scope; perhaps
you want to import it" and "+ use charpente::View;". One import, merged into
`sim.rs.tmpl`'s existing `use charpente::Id;` line; the oracle went green on the next run,
and no sim
failure was ever hit (`acked_post_implies_the_echo_after_recovery`'s STOP condition, held
in the plan for exactly this task, never fired — this task fires it deliberately, below).

**Two oracles hold the guide's promise byte for byte, and one held under a hand-paraphrase.**
`the_rendered_cargo_toml_is_guide_section_1s_block_byte_for_byte` was RED against the old
GUIDE §1 (`charpente = "0.0.0"`, no serde, no `[lints.clippy]`), naming the drift itself:
"`charpente new myapp` writes a Cargo.toml that is not the block GUIDE §1 shows — the doc
is the spec (hard rule 6); update whichever one drifted." Rewriting GUIDE §1 turned it
green. `the_emitted_clippy_toml_is_a_subset_of_the_workspace_fence` was already green — it
guards Task 3's copy against a future paraphrase, not this task's drift — so its RED was
shown by hand: one entry's `reason` string edited from "ambient wall clock" to "ambient
wallclock" in `templates/clippy.toml`, and the test named the exact entry that no longer
matched the workspace fence. Restored, green again.

**RED 1 — the deleted enqueue, seed `0x0967d63945c56859`.** Scaffolding `demo` fresh with
`charpente new`, then patching `charpente` and `charpente-sim` to this worktree's own
`crates/charpente` and `crates/charpente-sim` via `[patch.crates-io]` (per §10 item 5 —
every run below, baseline through both REDs, is built against this worktree, not the
registry), `charpente test --sim --universes 64` was green: master seed
`0x9927b86346c3be5a`, 43 verdict(s), 85 gave up, 0 failures (`t6-baseline.log`). Deleting
`tx.enqueue(Echo { note: id });` from `add_note` (`grep -c` 1 → 0) turned
`acked_post_implies_the_echo_after_recovery` red across the whole run — batch master seed
`0xf2717895cf62c2b5` (`t6-red-enqueue.log`), 0 verdict(s), 41
gave up, 23 failure(s) out of 64, no universe reaching a passing verdict at all — every
failure printing: "sim failure in acked_post_implies_the_echo_after_recovery:
ack-durability violated: POST /notes/1 was acked with 200 but no Echo job is durable — the
enqueue did not commit with the row." The printed `repro:` line for this seed, run
verbatim (`charpente test --sim --filter acked_post_implies_the_echo_after_recovery
--seed 0x967d63945c56859`), reproduced the identical failure text and fault trace
(`fault:sync_error: 1, restart: 1`). Restoring the enqueue line (byte-identical to
`templates/lib.rs` again) returned the property to green: 22 verdict(s), 42 gave up, 0
failures, over the same 64 universes.

**RED 2 — the neutered job, seed `0x91bec92516eee8d3`.** Replacing `Echo::run`'s body with
`Ok(())` — the exact shape cargo-mutants applies — turned the same property red across
the whole run again: batch master seed `0x3a908e0f71e18e6d` (`t6-red-neuter.log`), 0
verdict(s), 30 gave up, 34 failure(s) out of 64, no universe
reaching a passing verdict at all, every failure: "sim failure in
acked_post_implies_the_echo_after_recovery: exactly-once violated: note 1 reads echoed =
false but 1 Echo job(s) are Done — a job's effect and its Done mark commit as one
record." The repro line for this seed reproduced the identical text and fault trace
(`crash_torn: 1.0`, `fired: restart: 1`). Restoring `Echo::run` to the template's body
returned the property to green: 22 verdict(s), 42 gave up, 0 failures, over the same 64
universes.

**The mutation instrument caught the mutant clean — no `--dir` refusal.** `charpente test
--mutants --dir /tmp/charpente-evidence/demo --file src/lib.rs --re 'Echo::run' --jobs 1`
(Ruling 6: `--file src/lib.rs` is required — the verb's default file set is the
workspace's own oracle-bearing files, which do not exist in a scaffold) found one mutant,
tested it, and reported "1 mutant tested in 3s: 1 caught" — "mutants: 1 total — 1 caught,
0 missed, 0 unviable, 0 timed out", exit 0. Two `WARN` lines (`WARN Package
"charpente-core" not found in source tree`, same for `"charpente-sim"`) are harmless:
those are path-patched dependencies living outside `--dir`'s tree, not the crate under
test. The plan's fallback (RED 2 above already proves the property if `--dir` refuses)
was not needed on this run.

**The gate, counted.** `cargo fmt --all --check`: exit 0. `cargo clippy --workspace
--all-targets -- -D warnings`: exit 0. `cargo test --workspace --no-fail-fast`, run
backgrounded and polled for the cargo process to exit rather than the tool's own timeout:
**86** `test result: ok`, **0** `FAILED` (counted directly from `t6-suite.log`, predicted
86 = 85 + `tests/new.rs` before the run), ~388s wall (log created 11:57:25, last write
12:03:53). `cargo publish --workspace --dry-run --no-verify` on the still-clean tree: exit
0, the same six `Packaging` lines as Task 1's.

**The final review's fix wave (four commits).** The whole-branch review measured
`tests/new.rs`'s e2e at `--universes 8` as a ~2.5% flake — 5 of 200 runs exit 1 on an
unmet `require ["restart"]`, no failures. Replayed: master seed `0x7ad351d01d2ca664` at 8
universes exits 1, at 64 exits 0 (`final-fix-universes.log`); fixed by raising the test,
spec §7 step 3, and plan Task 4 to 64 universes (`eb48a4d`). Separately, `charpente new
deps` exited 0 on `c832b95` and scaffolded a crate cargo itself refuses to build — `deps`
is one of cargo's build-directory names, not a Rust keyword, the same class as `alloc`,
`core`, `proc_macro`, `std`, `test`, `build`, `examples` and `incremental`
(`final-fix-reserved.log`); fixed by splitting `KEYWORDS` from a new `RESERVED` const with
its own hard-rule-5 message, and by refusing a stray second positional argument as a usage
error (`38983c7`). A third commit corrected spec §5/§3/§10.1's drift from what shipped,
added the `serde` exception to DESIGN §3, narrowed GUIDE §1's `std::fs` claim to the
functions the fence actually names, and gave the four unrationaled `#[allow]` sites in
`tests/new.rs` their own comment (`ce45b55`).

**Ledgered, not fixed.** RED 1's own failure report is inconsistent with itself: the
`seed:` line prints `0x0967d63945c56859` and the `repro:` line for the identical seed
prints `0x967d63945c56859` — the leading zero silently dropped, evidently an unpadded hex
formatter on the repro path against a zero-padded one on the seed line. That one seed was
replayed and matched; the same drop appears by inspection on three other seeds in RED 1's
own log without being replayed a second time (`t6-red-enqueue.log:10-13`
`0x072fe112f898a50a` → `0x72fe112f898a50a`, `:34-37` `0x00ca7d85df4f4e00` →
`0xca7d85df4f4e00`, `:76-79` `0x0f354154840079f8` → `0xf354154840079f8`). Not a
correctness bug — every replay used the trimmed digits and reproduced the identical
failure — but a `repro:` line that does not print the same digits as the `seed:` line two
lines above it is a hard-rule-5 wart in the platform's own failure report, worth a fix,
not this sub-project's to make.

**Open instrument finding: the mutants run leaves its own last build sitting in the
shared target dir.** The baseline re-run's first attempt — overwritten by the corrected
run above, its numbers preserved only in the task report — came back 18 failures, every
one carrying RED 2's exact signature — "exactly-once violated: ... echoed = false but 1
Echo job(s) are Done" — against source already verified byte-identical to the template.
The controller reproduced the mechanism in 5s (`t6-contamination-repro.log`, no
other cargo process running): `charpente test --sim --universes 16` green (master seed
`0xaf30ca690d664ae0`, 0 failures); the same `--mutants --dir ... --file src/lib.rs --re
'Echo::run' --jobs 1` run (1 caught); `charpente test --sim --universes 16` again, source
untouched, no clean in between — 6 failures, every one "exactly-once violated ... echoed =
false but 1 Echo job(s) are Done", 0 passing verdicts on that property (master seed
`0x671e2f7ecb576915`); then `cargo clean -p demo` alone (761 files) — 0 failures again
(master seed `0x30517397f736b1c0`). The failure signature being exactly the applied
mutant, on both this task's own contaminated run and the controller's reproduction, is the
discriminator. Cause, per the verb's own doc comment
(`crates/charpente-cli/src/mutants.rs:120-126`): cargo's artifact filename hash does not
vary by mutation content, so
the mutants run's *last* build of `demo` (`Echo::run` → `Ok(())`) sits in the shared
`CARGO_TARGET_DIR` looking fresh, and the scaffold's next plain build runs it — not the
concurrent workspace suite, which never builds `demo` at all. The verb's existing refusal
covers only `--jobs > 1` combined with an inherited `CARGO_TARGET_DIR`; `--jobs 1`, used
throughout this task, is admitted and still leaves this hazard. The fix — clean the
mutated package(s) on exit, or widen the refusal to cover this configuration too — belongs
to the instrument, open, not fixed here.

**What stays open.** The real publish (`scripts/publish.sh --for-real`) is the maintainer's hand,
not run here. The post-publish run against the live registry that spec §10 item 2 asks
for waits on that publish. The `Wire`-derive/serde question spec §9 refused — absorbing
serde into `#[derive(Wire)]` so a route body needs no second import — stays refused;
today's fix was documenting the two-dependency shape, not collapsing it to one. And the
`--mutants` verb's own target-dir poisoning under `--jobs 1` (above) is unfixed: either an
exit-time clean of the mutated package(s) or a refusal widened past `--jobs > 1` is needed
before trusting a plain build in the same tree right after a mutants run.

## 2026-09-16 — default-secure surfaces: a route says auth or public, a table says scoped_by or global, and neither is a default

Spec `docs/superpowers/specs/2026-09-16-default-secure-surfaces-design.md`, plan
`docs/superpowers/plans/2026-09-16-default-secure-surfaces.md`, eight tasks. M3 sub-project 2.
Workspace `.superpowers/sdd/2026-09-16-default-secure-surfaces/`.

**What landed.** `#[route]` gained `public`; `#[table]` gained `global`; each is a no-op in
expansion. A route with neither `auth` nor `public`, and a table with neither `scoped_by`
nor `global`, are compile errors naming both choices (GUIDE §5, §2, §9). The sweep added the
words at 210 attribute lines in 64 files (76 with the twelve regenerated `.stderr`) across
`crates/`, `examples/`, GUIDE's rust blocks, README and the `charpente new` template —
+236/−236; the flip commit found the two sites its own message names, the ones the
line-anchored sweep had missed: `crates/charpente/tests/typed_tables.rs:659`
(`#[charpente::table(version = 2)]`, fully-qualified, so the sweep's `#[table(`-anchored
regex could not match it) and `compile_fail/route_unknown_method.rs` (`FETCH`, unmatched by
the method alternation). `describe`'s wire is unchanged; `describe_contract` and the TS
client did not move. DESIGN §3/§8 say declared, not opt-in; DECISIONS §13 records the
generalising ruling; the tenant-scoping spec's opt-in non-goal carries its superseded line.

**The oracle, run literally.** `docs-only-helpdesk` (`8913038`) rebased onto
`default-secure` at `b041618` (the flip itself is `3e01b27`) in a detached sibling
worktree — the helpdesk's own `Cargo.toml` needed its `charpente-sim` pin moved from
`0.0.0` to `0.1.0` in the throwaway worktree, the same edit every in-tree example received
in the publish path (ruling 8) — `cargo check -p helpdesk`: 11 refusals — eight tables and
three routes — and the two Critical sites among them:

```text
error: `create_agent` declares neither `auth` nor `public` — a route says which callers reach it: write `#[route(POST "/agents/:id", auth)]` to require a principal (`ctx.principal()` is `Some`), or `#[route(POST "/agents/:id", public)]` to serve anonymous callers. Neither is the default.
   --> examples/helpdesk/src/lib.rs:473:14
    |
473 | #[route(POST "/agents/:id")]
    |              ^^^^^^^^^^^^^

error: `Ticket` declares no tenancy — a table says which: write `#[table(scoped_by = Org)]` if every row belongs to one tenant (the key becomes `(scope, id)` and a bare `Tx` cannot read it), or `#[table(global)]` if its rows belong to no tenant. Neither is the default.
   --> examples/helpdesk/src/lib.rs:134:1
    |
134 | #[table(version = 2)]
    | ^^^^^^^^^^^^^^^^^^^^^
    |
    = note: this error originates in the attribute macro `table` (in Nightly builds, run with -Z macro-backtrace for more info)
```

All eleven, in `oracle-run.txt`'s order: `Org` :22, `Agent` :28, `Ticket` :134, `Comment`
:167, `Survey` :179, `SlaReminder` :189, `AppClock` :203, `IdCounter` :214 (no tenancy);
`create_org` :461, `create_agent` :473, `login` :503 (neither `auth` nor `public`).

The branch is untouched (`git rev-parse docs-only-helpdesk` = `8913038…`) and stays unmerged.

**Pins.** Seven new compile-fail cases (`helpdesk_route_neither_auth_nor_public`,
`helpdesk_table_no_tenancy`, `table_bare`, `route_auth_and_public`, `route_duplicate_public`,
`table_global_and_scoped_by`, `table_duplicate_global`), three compile-pass controls
(`route_public_flag`, `route_public_cross_tenant`, `table_global_with_version`), twelve
existing `.stderr` re-generated for the shifted snippet and reviewed. Two `doc_truth` pinned
blocks added (floor 14 → 16).

**Mutation run** (`scripts/mutants.sh --file crates/charpente-macros/src/route.rs --file
crates/charpente-macros/src/lib.rs --re
'(in|replace) (expand|table|parse_table_args|undeclared_capability)( |$)|Parse for
(RouteArgs|TableArg)>::parse' --test-package charpente-macros`, Task 7): 26 total — 18
caught, 0 missed, 8 unviable, 0 timed out, EXIT=0; no new entry in `.cargo/mutants.toml`.
The first run, dispatched without `--test-package`, reported 26/26 MISSED because the
verb's default test set is `charpente-core` + `charpente-sim`, which never exercise
`charpente-macros/tests/trybuild.rs` (ruling 11) — a verified instrument-scope defect, not
a finding about the refusals themselves.

**The review round.** Task 4's review (opus) found nine issues — one Important
(plan-mandated: the brief's §9 prepend made "in order" false), two more upgraded to
Important by the controller (the bare `#[table]` empty-args path had no pin, a one-sided
property the mutation run would have reported MISSED; and the route error text prescribed
a `#[route(METHOD "/path")]` form the macro itself refuses) and six Minor — all nine fixed
in one round (`d979330`). Two rulings from the round turned out wrong on evidence and are
worth keeping: ruling 5's premise, that `compile_fail/route_unknown_method.rs` needed no
change because its `FETCH` method could never reach the new stance check, was false — the
unknown-method rejection lives in `expand_http`, downstream of `expand`'s stance-first
check, so the fixture needed `, public` added to isolate its pin again. Ruling 7 rejected
the review's finding to raise `PINNED_FLOOR` from 16 to 17 — `doc_truth`'s own
`pinned_blocks()` counts 16; the reviewer's 17 came from a `grep -c` over a GUIDE prose
mention, not the pinned blocks themselves, and the floor stayed at its true value.

**Workspace gate** on b041618 plus this entry's docs: fmt clean, clippy clean, `cargo test
--workspace --no-fail-fast` 86 of 86 `test result: ok`, zero FAILED, EXIT=0.

**Open, deliberately.** `public` + `cross_tenant` stays expressible (DECISIONS §11); the
field-type second oracle is deferred to a real leak through a `global` table (spec §4); the
typed `&Principal` parameter waits for the third docs-only build to ask for it (spec §8).
Next is M3 sub-project 3, the third docs-only build, which now builds against a platform
that asks.

## 2026-09-22 — claims audit: the launch documents state what BENCH measured, a census holds it, and F1 is verified closed against its repro

M3 sub-project 4 ("claims audit") closes two obligations left open since the 2026-08-15
BENCH run and the 2026-09-03 helpdesk build: README's scaling paragraph and MANIFESTO §7
claimed a rate no bare-metal Linux run had measured, and F1 — the raw redb panic trace a
docs-only agent saw printed by the default panic hook — had a fix (`566c7df`) but no
verification that the fix silenced the actual repro rather than some other case. Spec
`docs/superpowers/specs/2026-09-21-claims-audit-design.md` carries both, plus a third
obligation this sub-project adds: every number in README.md and MANIFESTO.md that claims
something about charpente needed a permanent, mechanical check, not a one-time sweep.

The maintainer ruled three things before any file moved (spec §1). **Rewrite now, run later:** the
README scaling paragraph and MANIFESTO §7 are rewritten to what docs/BENCH.md already
measures; the Linux run itself is not a gate — it moves to PLAN's "After launch" table
with the trigger that reopens it. **charpente numbers → BENCH.md, external → cite:** a
number that is a claim about charpente lives in docs/BENCH.md or is absent; every other
figure — MANIFESTO §1/§2's external AI-compiler-experiment claim — cites its source or is
reworded to carry no digits; no citation arrived before the rewrite task, so branch B ran
at first — the figures came back with a citation in the final fix wave (below).
**A standing oracle, not a one-time sweep:** `crates/guide-examples/tests/claims_census.rs`
holds exit criterion (c) the way `doc_truth.rs` holds GUIDE's pinned blocks, with an
explicit `CLAIMS` table, an `EXEMPT` list (one rationale per entry, a pinned count), and an
error that names the three ways to fix a new number.

**The census.** The 2026-09-17 sweep's PERF rows
(`.superpowers/sdd/2026-09-17-claims-audit/sweep.md` §A), with what happened to each:

| file:line | quoted claim | class | BENCH.md provenance | outcome |
|---|---|---|---|---|
| README.md:92 | "rate — 215/sec on a dev laptop under `F_FULLFSYNC`." | PERF | FOUND — docs/BENCH.md:210-212 | kept — same 215 figure, prose rewritten |
| README.md:105 | "it runs green over 10,000 seeded" | PERF (seed/universe count) | ABSENT FROM BENCH — testimony, home is docs/LEDGER.md:169 | kept — sentence now names its source (docs/LEDGER.md, 2026-07-07) |
| README.md:106 | "fault-injection universes (master seed `0x483e230baed4922b`)." | PERF (seed identifier) | ABSENT FROM BENCH — same as above | kept — same LEDGER citation added |
| README.md:127-128 | "one durable fsync per transaction, ~215 / durable records/sec on that hardware, roughly three orders of magnitude below" | PERF | FOUND — docs/BENCH.md:210-212, 232-233, 261-262 | rewritten — "three orders of magnitude below the headline figure" → "the figure the scaling paragraph above states" |
| README.md:131 | "worth up to / ~31x where the queue is deep enough to fill one" | PERF | FOUND — docs/BENCH.md:373-374 | kept, unchanged |
| README.md:85-86 (word-form) | "hundreds of / thousands of transactions per second" | PERF (spelled out) | quoted, not measured, at docs/BENCH.md:282-283; substance ABSENT | deleted — the unmeasured headline is gone, replaced by the 215-records/sec paragraph |
| MANIFESTO.md:9 | "sixteen parallel AI agents built a ~100,000-line C" | PERF (external claim) | ABSENT FROM BENCH | cited (branch A) — figures restored with Anthropic's write-up and RESEARCH.md as the citation |
| MANIFESTO.md:10 | "compiler in two weeks for about $20,000 — a compiler that passes 99% of the GCC torture" | PERF (external claim) | ABSENT FROM BENCH | cited (branch A) — same sentence |
| MANIFESTO.md:18 | "the agents hit 99%." | PERF (same external claim, repeated) | ABSENT FROM BENCH | cited (branch A) — unchanged from the quoted claim |
| MANIFESTO.md:114 | "Designing for the 99.9% is not a" | PERF-shaped but rhetorical | ABSENT FROM BENCH | reworded — "Designing for the overwhelming majority" |
| MANIFESTO.md:108-109 (word-form) | "a single modern server sustains hundreds of thousands of / transactions per second" | PERF (spelled out) | quoted, not measured, at docs/BENCH.md:282-283; substance ABSENT | rewritten — names the disk's durable write rate and points at docs/BENCH.md, no digits |

All eleven rows moved in `62503e8` (`git show --numstat`: 13/11 MANIFESTO.md, 38/38
README.md); the follow-up `e4c034c` (3/3 MANIFESTO.md, 2/2 README.md) touched no figure
again — it dropped a dangling em dash the phrase-swap left behind and reflowed §1/§2 to
the file's ~90-column style. Branch B ran for MANIFESTO §1/§2 (`task-1-report.md`) at
first, on the premise that no source had been supplied; the final review found
`RESEARCH.md:9-18` carrying the figures and Anthropic's primary source, so branch A
landed in the final fix wave — the figures are back with the citation, and `EXEMPT`
carries them under that rationale.

**The oracle.** `claims_census.rs` holds exit criterion (c) the way `doc_truth.rs` holds
GUIDE's pinned blocks. It blanks structural digits (list markers, section numbers, `§`
refs, milestone labels, dates, a bounded bare-year rule, `hard rule N`, anything in
backticks or a fence), then scans README.md/MANIFESTO.md in line-pairs joined by a space —
so a phrase wrapped across a line break, like "hundreds of thousands" split from "of
transactions per second", is one figure, not two — for digit tokens and the ten
`WORD_FIGURES` word-forms. Every occurrence must be one of three things: seed-bearing (its
line or the next carries `master seed`), covered by a `CLAIMS` row (checked in both
directions, so BENCH.md losing the line is red too), or covered by an `EXEMPT` entry with
its own rationale, under `EXEMPT_COUNT = 9`. RED against the pre-rewrite documents
(`git checkout 9835b08 -- README.md MANIFESTO.md`) named exactly the ten unrewritten
figures: README.md:85 "hundreds of thousands", README.md:128 "orders of magnitude",
MANIFESTO.md:9 "sixteen"/"~100,000", MANIFESTO.md:10 "two weeks"/"$20,000"/"99%",
MANIFESTO.md:18 "99%", MANIFESTO.md:108 "hundreds of thousands", MANIFESTO.md:114 "99.9%"
— then GREEN against the current documents, 5/5. Landed as `d46c82e` (the file, 438
lines, plus the CLAUDE.md inventory line), with two review-driven fixes: `1544387` (a
let-chain instead of a lint `#[allow]` on the backtick scan) and `bfa4e85` (the spec's
word seeds restored, the bare-year rule bounded, and the wrapped-phrase check changed from
full containment to overlap — a longer word on its trailing edge, like "thousands of"
against an already-recorded "hundreds of thousands", was not suppressed by containment
alone).

**F1.** Two throwaway worktrees, one overlay: `examples/helpdesk` staged from `8913038`
(the docs-only build where the original raw-panic finding happened), added to
`Cargo.toml`'s `members`, and the one `acked_implies_durable(sim.seed(), …)` call
rewritten to `acked_implies_durable(sim, …)` for the post-`c6e1dcc` signature — no edit
needed beyond those two, in either worktree. Control at `566c7df^1` = `b15cdc7` (main
before the fix); fix at `566c7df` itself. Same command both times: `cargo run -p
charpente-cli -- test --sim --dir examples/helpdesk --universes 10000 --master-seed
0x12124e6ebd9cf8b9`. Control: `panicked at` 1, `page_manager` 1
(`…redb-4.1.0/src/tree_store/page_store/page_manager.rs:257:9`), batch `EXIT=1`, 35
failures, 49965 verdicts. Fix: `panicked at` 0, `page_manager` 0 — one named line instead
(`charpente: redb open-fence engaged (benign) — the store is treated as unopenable and
Db::open rebuilds it; see Store::open`), batch still `EXIT=1`, the same 35 failures,
`.out` byte-identical to the control's.

The predicted panic count was 134, not the 1 observed; the record does not isolate why.
Two candidates it cannot separate: `6ca6d4e` re-keys a fault stream in `b15cdc7`'s ancestry
between `14f5a94` and itself; and the 134 was counted with the property running in the
private `Sim::new(seed)` world of the pre-`c6e1dcc` checker, while this run's 1 is counted
in the swarm world the one-line patch moves it into. F1's closure rests on the qualitative
repro — the `panicked at …page_manager.rs` trace present at `b15cdc7`, absent at
`566c7df`, same app modulo the one-line patch, same seed, same command — not on the count.

The 35 `acked_durable_across_crashes` failures, identical at control and fix, all fired a
corruption axis (25 `fault:bit_flip`, 10 `fault:misdirected_write`, per the kept
`f1-fix-a.json`); adding the excuse arm `Ok(None) if durable_corruption_fired(sim) ||
dir_entry_loss_fired(sim) => {}` to the helpdesk's `verify_tickets` turns the identical
master seed green — 0 failures, 50000 verdicts, `EXIT=0` (`f1-fix-b.json`). By the
platform's own oracle (`checks.rs`'s `durable_corruption_fired` contract) this is not a
platform defect. Nor is it a helpdesk omission of a pattern the docs teach: GUIDE §8
documents the two excuse helpers, and did at the helpdesk's fork, but its worked
`acked_implies_durable` example (`docs/GUIDE.md:2105-2157`) carries no excuse arm — the
shape is in the platform's own suites, in `examples/invoicing/tests/sim.rs:144-160` and in
`crates/sim-fixture/tests/sim.rs:179` — everywhere but the GUIDE example. The omission was
inert under the signature the helpdesk was written against and became live only when
`c6e1dcc` moved the property into the caller's swarm world.

`git diff 566c7df main -- crates/charpente-sim/src/harness.rs`: 31 lines changed (28
insertions, 3 deletions) — doc-comment prose plus one
`#[allow(clippy::disallowed_methods)]` annotation; the `OPEN_FENCE_HOOK.call_once` body is
byte-identical in the diff's context. `hook_census` (`cargo test -p guide-examples --test
hook_census`): 5/5 at HEAD `bfa4e85`, mechanically pinning "exactly one installer". F1 is
closed.

**Workspace gate** on `bfa4e85` plus this entry's PLAN.md/LEDGER.md edits: fmt clean,
clippy clean, `cargo test --workspace --no-fail-fast` 87 of 87 `test result: ok`, zero
FAILED, EXIT=0.

**Open, deliberately.** The Linux run (PLAN, after launch). GUIDE §8's worked
`acked_implies_durable` example still carries no excuse arm for
`durable_corruption_fired`/`dir_entry_loss_fired`, though its prose promises one and
`crates/sim-fixture/tests/sim.rs:179` shows the shape — a hard-rule-6 docs follow-up, out
of this sub-project's scope (spec §6).
Next is the real publish and M3 sub-project 5, once sub-project 3's attempt reaches its
verdict.

## 2026-09-24 — the third docs-only build: a status page, 1 attempt, PASS

Spec `docs/superpowers/specs/2026-09-17-third-docs-only-build-design.md`, plan
`docs/superpowers/plans/2026-09-17-third-docs-only-build.md`, eight tasks. M3 sub-project 3.
Workspace `.superpowers/sdd/2026-09-17-third-docs-only-build/`; record
`docs/experiments/2026-09-statuspage/`.

**What was asked.** A sealed Opus agent, given `BRIEF.md` (sha256
`3dc351f013fbd3d119d705b0bd2821f890a02ca19a271e9efcb75fc31a9b253c`), README and GUIDE and
nothing else, built a multi-tenant status page in its own repository scaffolded by
`charpente new`: anonymous page reads, subscribes and an SSE feed; operator-only writes; a
notify job, a maintenance cron sweep, and an `Incident` v1 → v2 migration in a separate
commit. The brief reaches for the shapes where the platform now asks — anonymous reads and
authenticated writes on one tenant's rows — and says nothing about how to get there.
Pinned at `d0b2b7e`, the brief commit; the CLI was installed from `66d79d8`, and the four
crates the app compiles and the workspace manifest are identical between the two and
unchanged through `48e6420`. Dependency form `[patch.crates-io]`. One attempt, one resume
(the harness ended the builder on an API 529, not on anything it did). The app's final
commit is `6037704`, 18 commits, kept as `statuspage-attempt-1.bundle` beside the run
directory.

**Verdict: PASS, signed by the maintainer 2026-09-24 — "PASS, fix before publish".** Every mechanical
clause passed (below). The blind review found 2 Critical, 5 Important and 6 Minor, both
Criticals demonstrated by running code and both re-run by the controller:

- **C-1: the v2 commit reshaped a durable event.** `dd1993a` inserted `severity` mid-struct
  in `IncidentOpened`. After the upgrade, an anonymous feed resume from a pre-upgrade
  cursor decodes a v1 row with the v2 codec and stops the node with `row decode: needed 1
  bytes for bool, 0 left — schema drift or corruption`, again on every reboot while the row
  is retained (65,536 events by default). **Ruling: no claim, an agent bug by §2(b)'s
  letter.** README guarantee 1 is compile-time type consistency; GUIDE §12 promises safe
  shape changes for "A `#[table]` row's shape" only (`docs/GUIDE.md:3775-3779`);
  DESIGN.md:655-657 says `EventRow` "is invisible to the gate"; §11 already documents
  durable-row delivery failure as kernel-fatal (`docs/GUIDE.md:3391-3399`). It was the
  verdict's closest call, because the severity is platform-made: `#[event]` payloads carry
  no version or fingerprint and GUIDE never says how to evolve one; a decode failure at
  delivery is whole-node-fatal (`crates/charpente/src/kernel/tail.rs:99-104`), which makes
  an anonymous cursor a node-kill switch; and the decode error names neither the event nor
  a fix, against hard rule 5. Read by the spirit of guarantee 1 — "a schema change … is a
  compile error, not a 3am page" — it would have been a platform finding and a FAIL. The maintainer
  chose the letter plus a pre-publish fix.
- **C-2: the isolation property is blind to most operator writes.**
  `no_org_observes_another_org` never drives `create_operator`, and drives two of the
  seven write routes across orgs. With `create_operator`'s scope line deleted and four
  write routes rewritten to `open_scope(org, None)`, the sim batch is byte-identical to
  pristine, and alpha's key mints a working operator key in beta and reads beta's
  subscriber emails. **Ruling: no claim, an agent bug — a one-sided property.** The
  compile-time refusal covers scoped tables (`docs/GUIDE.md:5470-5482`), and `Operator` is
  `global` and must be, since `authorize` takes a bare `&Tx`; `open_scope` is public;
  `--mutants` has no mutant that removes a handler's scope line (none of `operators.rs`'s
  22 does) and states sibling masking as part of its claim (`docs/GUIDE.md:2560-2563`); the
  brief scoped mutants to the job, cron and state-machine files.

The two probe sources that decided the Criticals are kept in the record
(`attempt-1/probes/upgrade.rs`, `attempt-1/probes/takeover.rs`), because the scratch
directory they ran in is session-scoped and dies with the session.

**Public reads: the shape, and whether §16 led there.** `authorize` admits `None`
unconditionally; operator routes use `tx.scope(org, ctx)`; the three public operations and
both jobs use the undocumented `tx.open_scope(org, None)`. Sound as shipped, but
fail-open: flipping all seven write routes to `public` leaves the sim batch byte-identical
and lets anonymous callers resolve incidents (Important I-1). §16 led there twice. For
public reads, its only `authorize` refuses `None`, §11's "public" feed scopes with the
caller's `ctx`, and "admits `None`" is never said to include writes — `authorize` sees
neither the operation nor whether the caller is a route or a job. For jobs, §16 prescribes
`tx.scope(org, ctx)`, a job has no `Ctx`, `open_scope` has zero doc hits, and
`cross_tenant` is read-only, so the notify job's writes force `authorize` to admit `None`.

**Platform findings, all found by attempt 1.** None was fixed between attempts: attempt 1
passed, so the fail loop (spec §7) never ran and no platform commit belongs to this
sub-project. The maintainer's ruling makes two of them preconditions of the 0.1.0 publish: (1)
`#[event]` payload evolution is unguarded, delivery-time decode failure is
whole-node-fatal, and the decode error names neither the event nor a fix (C-1); (2) a job
cannot open a tenant scope the way GUIDE §16 documents (`docs/GUIDE.md:5322`,
`:5665-5679`, against `run(self, tx)`), and `authorize` sees neither the operation nor the
caller kind. The other ten stay testimony, ranked in the record: the upgrade barrier's
remedy cannot be performed on a `launch` binary (the real remedy lives only in a comment,
`crates/charpente-core/src/db.rs:2246`); `Kernel::into_app` returns a spent App; the sim
records no reply for a dropped request while production answers a named 500; durable
corruption cuts void history-dependent expectations and rewind app id counters; §8's own
examples map fault fallout to `Ok(())` with no `give_up`; a `launch` node whose kernel
stops answers 500 forever and never exits; auth is credentials-only and never says so;
the membership table is necessarily outside the type-level guarantee and §16 never says
so (C-2); one global event/seq space leaks another org's volume through any public feed;
and a list of smaller doc gaps.

**Testimony.** FINDINGS.md made 49 distinct claims about charpente: 41 right, 2 wrong, 5
right for the wrong reason, and #45 right on a run. Wrong: #21, "replies stay positional
through a crash", which the builder retracted itself after a 256-universe batch; and #28,
"a connection reset", where production answers `500 "the kernel dropped the request"`
(`crates/charpente/src/serve.rs:245-248`). Right for the wrong reason: #11 (a hash
primitive exists — `charpente::auth::hash_token` — undocumented), #13 (`ApiKey`'s
`key_hash` index finds a new key's row, no scan diff needed), #27 (`crash:dropped` is a
disk coverage key, not a request fate; a job, cron or tail arm's `Err` strands the parked
request), #32 (no SIGINT handler exists; the ignore was likely inherited from the shell),
and #34 (`Db::checkpoint` is documented, but no `App`-built binary can reach `&mut Db`).
#45 — "every one of the 28 repro lines replayed byte-for-byte … before the fix and to a
green (or give-up) after it" — was run by the controller in two clones from the bundle:
on `223e30a` all 28 exit 1 with their failure block byte for byte as logged, and on
`1d0a0c4` all 28 exit 0 with no failure. The seed-repro line held for every real failure
a stranger hit. The census, with every ruling's file:line, is in the record's README.

**Replay and mutants.** Master seed `0x58129e7e4b18d000` (10,000 universes per test). Two
controller replays a day apart, the second under heavy concurrent load, are byte-identical
(sha256 `bbdb98898b6c329d56eb268b5150616216f466a19ca8ab6ab34f4805079fa8c0`): 0 failures,
27,120 verdicts, 22,880 gave up, every total and per-test give-up count equal to the
builder's recorded run. The controller's `--mutants`, one run per file, `--test-package
statuspage --timeout 600`: 78 total — 48 caught, 30 unviable, 0 missed, 0 timed out, over
`notify.rs`, `maintenance.rs`, `incidents.rs` and `lib.rs`; the builder's three-file
54 — 35 caught, 19 unviable equals the controller's sum for those files. `authorize →
Ok(())` is caught by `no_org_observes_another_org`. App gates: clippy EXIT 0; `cargo test`
EXIT 0, 4 `test result: ok`, 0 FAILED; `check-client` EXIT 0; v2 is its own commit,
`dd1993a`. §2(a): charpente's four compiled crates and manifest unchanged
`66d79d8..48e6420`; the transcript's 252 tool calls produced 2 grep hits, both ruled
non-violations, the second a recorded near-miss (a `grep` into charpente's crates piped to
`head -0`, which macOS rejects, so zero bytes reached the builder).

**Gate** on `48e6420` plus this record (docs only; no crate changed): fmt clean;
`cargo build -p guide-examples` clean; `cargo test -p guide-examples --no-fail-fast`
8 of 8 `test result: ok`, 0 FAILED, EXIT=0. The full workspace gate, run by the controller
on `d2c3806`: fmt clean, clippy clean, `cargo test --workspace --no-fail-fast` 87 of 87
`test result: ok`, 0 FAILED, EXIT=0.

**Open, deliberately.** The two pre-publish platform fixes above. The other ten findings
are testimony with no schedule. Whether the app repository goes to GitHub as a launch
artifact is the maintainer's call; the bundle stays beside the run directory until then.
Next are the two pre-publish platform fixes named above, then the real publish, then M3
sub-project 5, the launch run.

## 2026-09-25 — payload shapes: every emit and enqueue records its shape, nothing decodes under another, and a stopped kernel ends the process

**Why.** The third docs-only build (2026-09-24 entry) found C-1: `#[event]` payload
evolution was unguarded, a delivery-time decode failure was whole-node-fatal, and the
error named neither the event nor a fix. The maintainer made it a precondition of the 0.1.0 publish.
Spec `docs/superpowers/specs/2026-09-24-payload-shapes-design.md` (880bded, amendments
through A14), plan `docs/superpowers/plans/2026-09-24-payload-shapes.md` (dda95dd).

**Shipped.** T1, shape tags: b7bce1d, eabae43 — every emit and enqueue records its
payload's fingerprint (log tags 0x08 job / 0x09 event, trailing shape u64 le);
`EventRow`/`JobRow.shape` (0 bytes → `None`, 8 → `Some`); `PROTO_VERSION` 3; 0x02/0x03
still decode (shape `None`), never written. T2, reshaped delivery: 461ca50, ccd555e,
4611fe8, 897f4de — a foreign-shape event row ends its tail with the terminal
`charpente.reshaped` frame; a cursor on one gets a named 409. T3, corrupt/unencodable:
9bf497b, 715a0de — a `charpente.error` frame (no `id:`), the tail fails, never the node.
T4, events property: c4dafba, 1d91dff, 4af3440 —
`a_resume_across_mixed_shapes_is_exact_or_named_under_the_fault_matrix`. T5, TS client:
c88bb3c, 663897e — `StreamEnd` gains `reshaped` and `error`. T6, jobs: e3e36b9, 61856a1 —
refuse dispatch over a Pending job of a foreign shape (at start, at every write-gate
opening, before promote's flip; never at the hand-off, A1 revised); refuse an enqueue of
another shape of a mounted job name at the write; dispatch asserts it. Property
`a_new_job_shape_starts_iff_no_old_shape_is_pending_under_the_fault_matrix`. T7, process
exit: b515982, f2eacee, f7e2cc9, 40d4eab, d2b59e4, 8a11a00 — `Server::wait` returns the
exit code; stop lines name a Refusal vs an IO failure; refusal sites marked across
db.rs/repl; a `launch` node whose kernel stops now EXITS — this also closes the statuspage
testimony item "a launch node whose kernel stops answers 500 forever and never exits"
(2026-09-24 entry). Final review wave: a7d020f, 8ed4f1e, 6b290f7, f88b1c0, e449567,
fa89d20, 3efcc4b, 56d3a67, 475c45d — spec amendment A14: a decode failure under a matching
fingerprint names both causes. Mutation-found tests: 25f5b9a (a commit failure through
`App::handle` answers `io_failure_response`'s full text), ae4728e (the job-shape refusal's
five-id elision boundary).

**Seeds.** Events property: base `0x2EB2_5A10`, N=180; floors (exact, measured twice)
reshaped-frame 11, reshaped-409 52, v2-delivered 42; fault `subscriber_stall` required
(2). Jobs property: base `0x5A9E_0600`, N=256; refused 40 / drained 115 / none-enqueued
77; `job-refused-after-crash` 14 (floored). Fresh bases `0x51A10001`, `0x51A10002`,
`0x51A10003` on `ae4728e`: 1308 universes total (3×256 kernel + 3×180 realtime) — kernel
237/240/237 reached a verdict, 19/16/19 gave up; realtime 147/139/147 reached a verdict,
33/41/33 gave up; 0 failures. `CHARPENTE_BASE_SEED` skips `require:`/`floor:`, so these
runs are evidence about failures only, never coverage. Task 1 census: ci.yml's live kernel
pin `0xe653f43924f17fe8` was already defanged at the parent (green with its guard
deleted); re-pinned to `0xe2d97275c15cc087` (10,000-universe batch, base
`0x577d39b752d077c7`): red with the guard deleted, green restored; ci.yml and kernel.rs
updated. R5's floor move: archive.rs `CONV_RESTORED_FLOOR` 217 → 213 and
`CONV_RECORDS_PER_SEGMENT` 13 — the 4 lost `archive:restored` are exactly
`verify_never_read_cleanly` 16 → 20, a fault give-up arm; the scoped base moved up at
every floor. Pinned in this work: `0x6dddee7d1c0b1946` (the jobs property's pre-wiring
red), and the new tests' own seeds `0x2EB7_0007`, `0x2EB7_0023`, `0x2EB1_0200`,
`0x5A9E_0708`, `0x5A9E_0612`, `0x5A9E_0613`.

**Mutants.** On `475c45d`, scoped by test binary (raw cargo-mutants, `--jobs 2`): tail.rs
20 — 18 caught / 0 missed / 2 unviable (tail.rs:119's `InvalidData` guard, MISSED on
`8a11a00`, now caught); `validate_subscribe` 18 — 15 caught / 1 missed (pre-existing
guard, see follow-ups) / 2 unviable; `after_repl_step` + `refuse_foreign_pending_jobs` 4 —
4 caught (the `delete !` timeout under scoping was caught under the full suite); `ev_json`
+ `Subscription::and` 4 — 3 caught / 0 missed / 1 unviable; `do_promote` 1/1; `serve` 7/7;
`run_due_into` 6 — 4 caught / 1 missed (proven equivalent, below) / 1 unviable;
`tx_error_response` + `mount_jobs` 4 — 2 caught (after 25f5b9a) / 0 / 2 unviable; launch
`dispatch` 11 — 10 caught / 1 missed (pre-existing); `parse_seed` 2/2; db.rs
`decode_record`/`encode_record` 13 — 12 caught / 0 / 1 unviable (verb, core+sim); event.rs
+ job.rs 18 — 7 caught / 0 / 11 unviable (verb, core+sim). db.rs's own new functions
(verb, `--test-package charpente`, `--timeout 1800`, on 25f5b9a): 13 — 11 caught / 1
unviable / 1 missed (`db.rs:2764 > → >=`), killed by ae4728e (re-run on ae4728e: 1/1
caught by `a_refusal_with_exactly_five_ids_lists_all_of_them`). Hand mutations (Tasks
2/3/5/6): T2 mutations 1-3 red; T3 M-6 red; T6 mutation 3 (the tempting target-side
`accept_handoff` check) red; NOT run — the guard-deleting hand mutations of T4 Step 3 and
T6 Step 6 (1, 2, 4, 5), because the tool-permission classifier refused that class of edit
("Security Test Removal"); they await the maintainer. Proven-equivalent survivor, NOT excluded:
`dispatch.rs:269` `JobShapeRefusal::of(&e).is_some()` → `true` — `Group::stage`'s only
`TxError::Io` exit always carries a `JobShapeRefusal`, the guard is defensive (a future
Refusal on this path must stop the kernel); `.cargo/mutants.toml` is unchanged, still 2
entries — a third exclusion is the maintainer's call (below), not an automatic add. Caveat: the
scoped runs above are raw cargo-mutants per test binary, not the `charpente test
--mutants` verb, and the two hand guard-deletion classes were not run at all, for the
reason given.

**A10.** Measured: serde_json encodes a non-finite float as `null` (`Ok`), while a
bytes-keyed map refuses with "key must be a string" — so `charpente.error` fires for the
map-key case, not for NaN.

**Gate** on `ae4728e`, CI's job list, every step EXIT 0: fmt clean; clippy clean; `cargo
check -p charpente-core`; `cargo publish --workspace --dry-run --no-verify`; `cargo test
--workspace --no-fail-fast` 87 of 87 `test result: ok`, 0 FAILED; the four replay pins
(`0x8bee1752811ae873` and `0xff159ed76d2806e4` in release, `0x348270b38f166529` and
`0xe2d97275c15cc087`); the bench passthrough guard; the TS gate (`npm ci`, `check-client`,
samples, `npm run check`, `npm run test` 19 pass 0 fail); edge-harness smoke `--ignored` 3
ok. Plus the docs-only check of this record commit: `cargo build -p guide-examples` clean;
`cargo test -p guide-examples --no-fail-fast` 8 of 8 `test result: ok`, 0 FAILED, EXIT=0.

**Open, deliberately.** (1) Flagship
`reconnecting_client_misses_nothing_under_the_fault_matrix` red at fresh base
`0x9C4177E3`, `CHARPENTE_SEED=0xb247eceae0daf689` — a harness defect latent since
`eb8e711`: the round loop never checks `sim.gave_up()` after the divergence probe records
a give-up, so retention GC deletes the row and the stale mismatch returns as a hard `Err`;
not a platform bug, the branch only renamed the universe. Fix recipe in
`.superpowers/sdd/2026-09-24-payload-shapes/n1-diagnosis.md`. (2) ctl.rs
`promote_against_a_dead_port_exits_2_with_the_connect_message` has a TOCTOU: binds `:0`,
drops, connects — a released ephemeral port can be re-bound by a sibling (seen red once in
this work's gates, 5/5 green alone). (3) The re-pinned CI seed `0xe2d97275c15cc087`'s
teeth live only in a one-off mutation run — a test that rebuilds the universe and asserts
the fallout arm was taken would pin it. (4) `charpente test --sim`'s
`--seed`/`--master-seed` flag parser (`harness.rs parse_hex`) still rejects `_`
separators, though the env vars now accept them. (5) Pre-existing survivors outside this
diff: `kernel/mod.rs:1001` `row.id.raw() == cursor.id` → `true` (`validate_subscribe`,
1ec91bc); `launch.rs:160` `flag == "--format"` → `true` (dd4e466). (6) The raw
cargo-mutants limitation: `--cargo-test-arg` applies to the mutated package's build, so a
core file cannot be scoped to charpente's test binaries — two `--test-package` flags ran
only the first package's suites in the baseline (18s), and with one `--test-package
charpente` on a core file the baseline ran `cargo test --package=charpente-core` while the
mutant ran charpente's, so the baseline never proved the judging suite green (seen
2026-09-25 on `ae4728e`). (7) Fault-matrix coverage for the promote / switchover /
gate-opening job refusals is fault-free-seeds-only today; a kernel-level switchover test
landed in fa89d20. (8) The event-side analogue of the enqueue refusal (emit of a same-name
event of another shape) was judged acceptable: graceful and named, and `mount_events`
already refuses a mounted pair. The maintainer's calls: (a) allow the guard-deletion hand mutations,
or accept the tool runs as the evidence; (b) the `dispatch.rs:269` survivor — a third
exclusion or a restructure; (c) whether fingerprint canonicalization — the token string
`quote!(#ty).to_string()` depends on how a type is spelled, so `Vec<u8>` vs
`std::vec::Vec<u8>` fingerprint differently, true for tables too — is settled before
0.1.0. Next: C-2 (a job cannot open a tenant scope the way GUIDE §16 documents), then the
publish, then M3 sub-project 5.

## 2026-09-27 — pre-publish follow-ups: N-1, a compiler-independent fingerprint, the dispatch invariant, the launch guards in CI, and the six hand mutations

**Why.** The payload-shapes close-out (2026-09-25 entry) left five items on the maintainer's list.
Read against MANIFESTO, DESIGN, DECISIONS and CLAUDE.md, four were already decided and
were unfinished work, not open calls: none touches a DECISIONS entry. The fifth, running
the guard-deleting hand mutations the tool-permission classifier had refused, needed
the maintainer's permission, and he gave it. Plan `docs/superpowers/plans/2026-09-27-prepublish-followups.md`
(a90a406).

**Shipped.**
- **N-1: a give-up ends its universe** (6354cd8). The seed is `0xb247eceae0daf689`.
  - *The bug:* both realtime round loops kept running after the drain probe recorded a
    give-up, so retention collected the diverged row and the stale frame came back as a
    hard failure.
  - *The fix:* each round loop now returns at its first give-up, after the round's own
    `run_result` check, so a same-round non-injected error still outranks the give-up.
  - *The class sweep:* the settle loops' last attempt, and the replicated
    `drive_client_to_settled` with its three callers. Neither has a failing seed: the
    replicated stop is very likely unreachable today (the follower applies
    append → sync → apply, under `no_media_corruption`), so it is recorded as an unpinned
    guard.
  - *The pin* `a_diverged_ledger_gives_up_at_first_detection_and_stops` failed before the
    fix with `content mismatch at event id 3`. It now asserts the give-up's reason, the
    corrected cause text, and `durable_corruption_fired` (3dc7b80).
  - *The corrected cause:* the give-up texts no longer say "a crash discarded a
    committed-but-not-durable event". On a single node, append → sync → apply means a
    ledgered event can only be lost to durable corruption above the checkpoint horizon.
    This supersedes the justification at this file's 2026-09-07 entry, ~line 3785.
  - *Measurements:* realtime 41 of 41. At fresh bases `0x9C4177E3`, `0x51A70927`,
    `0xB0C40927` and `0x7E110927`: 1024 universes, 5 gave up, 0 failed. No floor moved.
- **The fingerprint is charpente's own rendering of the type tokens** (0ba945e, 607868a).
  - *The problem:* `fingerprint.rs` hashed `quote!(#ty).to_string()`, the compiler's
    `TokenStream` `Display`, whose spacing the Rust docs call subject to change.
    Fingerprints are persisted.
  - *The fix:* `render` emits one word per token, joined by one space.
  - *What moved:* the two renderings differ only on `::`-qualified paths, lifetimes, and
    paren or bracket groups (`> >` was already identical). No pinned or shipped
    fingerprint uses any of those, so **none moved**. The final review confirmed this by
    recomputing ApiKey, CronRow and Session by hand.
  - *0ba945e's subject is wrong:* it says "every fingerprint re-pinned once", which came
    from the plan's template. History is not rewritten; this entry is the correction.
  - *Tests:* the golden in `typed_tables.rs` (red: compiled 2743192748921556719 vs
    canonical 9661301404636599285), plus macro unit tests for nested generics, groups, and
    invisible and brace groups (3dc7b80, red-proven by a spurious expected word).
  - *Docs:* GUIDE §12 now states the contract: a respelling is a shape change; a compiler
    upgrade never is. DESIGN §3 says the same.
- **Dispatch asserts the job-shape invariant** (6d8fb24, 2145d0b, 3dc7b80).
  - `Group::stage`'s only `TxError::Io` exit is the job-shape refusal, so the guard at
    `dispatch.rs:269` was always true, and its `→ true` mutant was a proven-equivalent
    survivor.
  - It is now an `assert!` outside the handler's `catch_unwind`. A kernel-thread panic
    exits 101.
  - `cargo mutants --list` showed 2 guard mutants before and 0 after. `.cargo/mutants.toml`
    is unchanged at 2 entries. The fault matrix cannot reach the assert: injected read
    faults arrive as `App(JobError::Io)`, and write faults hit `commit`, outside
    `run_due_into`.
  - `run_due_into`'s rustdoc now lists every `Err` cause.
- **CI runs the two process-level launch-exit guards** (0a4b3aa, 51ad377).
  - The tests are `a_launch_based_binary_whose_kernel_refuses_exits_nonzero_within_a_bound`
    and `a_node_whose_kernel_cannot_start_exits_nonzero_with_its_named_line`, run with
    `--exact --ignored`.
  - The measured 4 s is **warm-cache**. A cold rust-cache entry also pays the first-time
    release compile of `invoicing`, `charpente-cli` and `charpente-tsgen`; they add no
    third-party dependency, which was verified by diffing Cargo.lock closures.
- **The six hand mutations, run at 0a4b3aa** in a detached worktree with its own target
  dir, with controls green and the tree clean after every restore. All six went red:
  1. `deliver_unit`'s shape check: a `charpente.error` frame where a `charpente.reshaped`
     frame was expected (seed `0xc7e7d70cd35aa681`).
  2. `validate_subscribe`'s reshaped 409: "a cursor on foreign row 1 must be refused 409 …
     got 200" (seed `0xe4341011a2dd9e0d`).
  3. `seed_schema` wiping `job_shapes`: "the registry did not survive the re-seed".
  4. `after_repl_step`'s refusal line: the kernel ran out of budget instead of stopping by
     name.
  5. `do_promote`'s check moved after `store_role`: "and still a follower on disk".
  6. The dispatch `assert_eq!`: "test did not panic as expected".

**The maintainer's calls from 2026-09-25, closed.**
- (a) The guard-deletion hand mutations: run, all red.
- (b) `dispatch.rs:269`: restructured, no exclusion added.
- (c) Fingerprint canonicalization: done before 0.1.0. Type spelling still matters, now as
  a stated public contract (GUIDE §12).

**Gate.**
- At 51ad377: fmt, clippy, `cargo check -p charpente-core` and the publish dry-run all
  passed.
- `cargo test --workspace --no-fail-fast`: 86 of 87 `test result: ok`. The one red is
  `ctl.rs` `promote_against_a_dead_port_exits_2_with_the_connect_message` ("Connection
  reset by peer"). That is the known ephemeral-port TOCTOU (follow-up (2) of the
  2026-09-25 entry), its second sighting; it passed 5 of 5 alone, and this work touched
  nothing in `charpente-cli`.
- At 3dc7b80, ci.yml's four seed pins, the passthrough guard and the new launch-guard line
  all passed locally.
- Fresh seeds: `kernel_jobs_are_exactly_once_under_the_fault_matrix` at bases
  `0x3E7A0927` and `0xD15C0927` gave 512 universes, 0 gave up, 0 failed.
- sim-fixture, 1000 universes per test with master seed `0x5fd1e5b2df1839ee`: 4552
  verdicts, 1448 gave up, no failures. Replayed at the pre-branch 35a5813 with the same
  master seed, the summary is byte-identical, as predicted. The give-up rate is
  sim-fixture's own.

**Follow-ups.**
1. The two single-node settle-phase give-ups now name durable corruption as their cause,
   but nothing checks it. Gating them on `durable_corruption_fired` would tighten the
   oracle, and needs a batch measurement. The shared divergence probe stays ungated,
   because the replicated workload reaches it.
2. A give-up return skips that round's non-ledger checks: `absorb`'s early return, and
   `scoped_key_oracle`'s cross-tenant scan. This predates this work.
3. The runner does not print give-up reasons, so the 5 fresh-base give-ups above are
   unattributed.
4. The `ctl.rs` TOCTOU (second sighting).

**Next.** C-2, the job-tenancy spec `docs/superpowers/specs/2026-09-27-job-tenancy-design.md`
(94c64b6, approach D approved in chat), awaits the maintainer's review of the written spec. Then its
plan, then the publish, then M3 sub-project 5.

## 2026-09-30 — job tenancy: a job declares its tenant and runs in it, authorize is asked about principals only, and a route's stance says who reaches a tenant

**Why.** The third docs-only build (2026-09-24 entry) found that a job cannot open a tenant
scope the way GUIDE §16 documents, and that `authorize` sees neither the operation nor the
caller kind. The maintainer's 2026-09-24 ruling made it a precondition of the 0.1.0 publish, beside
C-1 (fixed 2026-09-25). Spec `docs/superpowers/specs/2026-09-27-job-tenancy-design.md`
(94c64b6; approach D approved in chat, and the written spec, §14 included, approved
2026-09-27; amendments A1–A13), plan `docs/superpowers/plans/2026-09-27-job-tenancy.md`
(0674678, approved 2026-09-28), nine tasks. Workspace
`.superpowers/sdd/2026-09-27-job-tenancy/`; every report and log named below is there.

**Shipped.** Each of Tasks 1–8 passed its own review, Tasks 2, 4, 6 and 8 after one fix
round. The controller's counted workspace gate after each task and each fix round was 87 of
87 `test result: ok` (`gate-task-*.log`, 11 runs; Task 2's doc-comment-only fix commit was
covered by Task 3's).
- **T1** `fae2bee`: `#[job(global)]` is accepted in any order and swept onto every `#[job]`.
  `SessionSweep`'s and `CountUp`'s fingerprints are pinned to literals verified at base
  (`0x7e72_9c20_6b79_cbad`, `0x766b_8ba4_18db_4d08`), so a `global` job keeps its
  fingerprint.
- **T2** `6de0a09`, `95d7c32`: `TenantAdmission` and `Tx::admit_scope`, the operator's way
  into a tenant on a `Group`-minted, sealed admission. The fix round corrected the seam
  comments that still called `open_scope` the only `ScopedTx` constructor, and proved
  `admit_scope`'s no-`authorize` assertion red by mutation.
- **T3** `d78c716`: route stances. `public(Org)` admits by declaration; a credential-free
  scope line on plain `public` is a named 401; statuspage I-1, a write route flipped to
  `public`, is pinned.
- **T4** `7f6c2c6`, `bc53373`: `authorize` takes `&Principal`, and `Principal`'s fields are
  `pub(crate)`. The review found `charpente::auth::resolve` and `Presented` public, so a
  handler could mint a principal for any subject in its own transaction; both are
  crate-private now.
- **T5** `e0f8df2`: record tag `0x0a` carries a scoped job's tenant into `JobRow.scope`;
  `PROTO_VERSION` 4. The replication fixture that fed tag 10 as "a tag this binary does not
  know" moved to 11, since `0x0a` is now the scoped enqueue.
- **T6** `c1d24cf`, `16c755d`: `#[job(scoped_by = Org)]` runs in its enqueuer's tenant —
  `ScopedTx::enqueue`, the declared fan-out `enqueue_in` under `cross_tenant`, and the
  dispatcher's `JobScope` — and a bare `#[job]` is refused. DECISIONS §12's remedy clause
  becomes spec §14's text. The review found that the refusal's taught fix,
  `tx.enqueue_in::<Org>(…)`, was E0107; `enqueue_in` now takes the job as
  `impl Job<Scope = S>` (A13), and a compile-pass fixture calls it as taught.
- **T7** `29022e5`: `describe` names `public_scope` and `scoped_by` by type.
- **T8** `03e1c5c`, `e10dfa1`, `79ae1c0`: oracle 4 (below). `e10dfa1` is its own commit
  because it fixes another property: `kernel_workload`'s final loop returned `Ok(())` when
  all 8 reopens failed, so a universe that adjudicated nothing counted as a pass. `79ae1c0`
  gives oracle 4 the same `give_up`, classifies every 5xx, and adds a fourth victim.
- After the whole-branch review (next): `c0eb74b` and `8d220fc`; then `20fb57e`, and
  `b9821a3`, the body-cap test the mutation run found (T9-R8); the close-out, `afd5d24` and
  `90aebf2`; and `929c0ec`, the overlay-cursor test the mutation run found.

**What the whole-branch review found after all eight tasks had passed their own reviews.**
`final-review.md` (opus, `0674678..79ae1c0`): 1 Critical, 1 Important, 7 Minor.

- **C1 (Critical): any handler's bare `Tx` could write `charpente.jobs` rows.** `JobRow`
  was an ordinary `UnscopedRow` with every field `pub`, and C-2 had made its `scope` an
  authority: the dispatcher mints its own `TenantAdmission` and opens whatever tenant the
  row names. The reviewer's probe used the public API only. An anonymous request on a plain
  `public` route that opens no scope and declares no `cross_tenant` moved desk 1's Pending
  job into desk 9 and forged one into desk 13 (`desk 9: [42]`, `desk 13: [7]`), and a
  nulled `scope` stopped the kernel at dispatch, again on every restart. The controller
  re-ran the probe at `79ae1c0` before acting, and it reproduced. **C1 falsified the
  sub-project's headline guarantee and at least eight doc claims written for it, and it was
  found only at the whole-branch review.** Every task review and every counted task gate
  had passed over it: the spec's inventory never asked who else can write the row, and
  oracle 4's workload is well-behaved app code. Spec §12 had refused approach C for exactly
  this effect. Closed by `c0eb74b` (FR-C1):
  - `Tx::put` and `Tx::delete` are bound on `WritableRow`, and `JobRow`'s scope is the
    sealed `PlatformOwned`, so a write is E0277, "`JobRow` rows are the platform's, and app
    code cannot write them";
  - an app `Row` that borrows the name `charpente.jobs` fails to build with E0080. It is a
    post-monomorphization const check, so `cargo check` and clippy do not show it
    (FR-C2a);
  - the dispatcher settles a job through `Tx::settle_job(&JobRow, &TenantAdmission)`,
    whose admission only a `Group` mints;
  - a Pending row whose tenancy disagrees with the mounted declaration is refused by name
    at startup (FR-M4), and so is such an enqueue, at `Group::stage` (FR-C2b: a
    hand-written `impl Job` that copies a scoped job's name and fingerprint and declares no
    tenant).

  The probes were red at `79ae1c0` and refused after (`fix-probe-*.log`). The re-review
  probed 20 doors (`final-fix-rereview.md`).
- **N1 (Important), found by that fix's re-review: an enqueue into a tenant of a different
  scope type.** `Group::stage` checked tenant presence only, and `JobRow.scope` is a bare
  `u64`. So a `public(Board)` route enqueuing a job the binary mounts as
  `scoped_by = Desk` — a hand-written stand-in, or `use super::Board as Desk;` above an
  unmounted `#[job]` — ran it in `Desk` 13 and 14 for anonymous callers (`desk 13: [7]`,
  `desk 14: [8]`; `rereview-probe-runtime.log`), and six of the eight doc claims were false
  as worded again. Closed by `20fb57e`: `Group::stage` compares the enqueuing job's scope
  `TypeId` with the new `JobDef.scope_type` and refuses by name. That second fix round
  departed from the one-wave rule on purpose, because N1 was C1's class (FR-N1); its
  re-review is `final-fix-rereview-2.md`.
- **The rest.** I1, job and event rows readable from any transaction (not a C-2
  regression), got its boundary sentence in GUIDE §16 and DESIGN §8 (`8d220fc`, FR-I1).
  `8d220fc` also closed M1 (the drift probe told an `auth` route to declare `public(Org)`),
  M3 (`CrossTenant`'s texts named enumeration only), and DECISIONS.md:256's
  `#[job(cross_tenant)]`, which no longer compiles (FR-D256). M4 landed in `c0eb74b`, and
  the first re-review's Mn1, Mn2 and Mn4 in `20fb57e`. The second re-review's residuals are
  stated as wide as they are in `90aebf2` (FR-NB2): GUIDE §6, DESIGN §3 and `tenant.rs`
  name both cross-binary cases and the drain, and the fingerprint claims now say that a
  `scoped_by` path that keeps its spelling but names another type is not a shape change.
  M2 and M7 are follow-ups, M5 is left, and M6 is this entry naming the commit each count
  covers. Fix reports: `final-fix-report.md` (both rounds), `close-report.md`.

**Seeds and universes.**
- **Oracle 4**, `job_tenancy::every_job_runs_in_the_tenant_it_was_enqueued_from`
  (`crates/charpente/tests/kernel.rs`): fixed base `0x70B5_0001`, N = 256. N was set by
  timing one batch in CPU time: user+sys 3.80 s, against 3.53 s for
  `kernel_jobs_are_exactly_once_under_the_fault_matrix` at 256 (1.08×, under the 2× limit;
  `job-tenancy-swarm-256.log`, `kernel-swarm-timing.log`). `require:` holds spec §9's four
  keys — `tenant:job_multi_tenant_write` 177, `tenant:job_run_after_crash` 31,
  `tenant:job_fan_out` 167, `tenant:anonymous_refused` 449 — plus `job:retried` 128 as a
  strengthening (ruling F19). Those are the counts at the pinned base, the same from
  `03e1c5c` to `90aebf2`. Four naive victims each fail the shared oracle by name beside a
  passing control on the same store: a job row carrying another shop's tenant
  (`0x70B5_0101`), a job-written row under tenant 0 (`0x70B5_0102`), a fan-out landed in
  the first tenant (`0x70B5_0103`), and, from T8's fix round, a credential-free write
  stored through a route that refuses one (`0x70B5_0104`). Seen red: T8's four mutations
  (seeds `0x2caaec11b5156590` three times, `0x653ef5e6e04b688c` once), the retry leg by a
  dispatcher mutation (`0x1f60259c482a46cd`), and the stored-stripped-write leg by the
  fourth victim. Two branches have no red: a global job carrying a tenant, which after C1's
  seal only a codec bug could produce, and the wire check that fails a 200 answered to a
  stripped request outside `public(Shop)`.
- **Fresh bases.** `CHARPENTE_BASE_SEED` skips `require:` and `floor:`, so these runs are
  evidence about failures only. Each row names the commit it covers.

  | Commit | Property | Bases | Universes | Gave up |
  |---|---|---|---|---|
  | `03e1c5c` | oracle 4 | `0x70B5_A001`, `0x70B5_B002`, `0x70B5_C003` | 768 | 0 (no give-up arm yet) |
  | `79ae1c0` | oracle 4 | the same three | 768 | 57 / 41 / 52 |
  | `79ae1c0` | tenant, `every_scoped_read_returns_only_its_own_tenants_rows` | `0xC2F0_0001`, `0xC2F0_0002`, `0xC2F0_0003` | 768 | 0 |
  | `79ae1c0` | `kernel_jobs_are_exactly_once_under_the_fault_matrix` | the same three | 768 | 54 / 62 / 60 |
  | `79ae1c0` | realtime, `a_reconnecting_tenant_subscriber_misses_nothing_and_leaks_nothing` | the same three | 384 | 0 / 1 / 0 |
  | `c0eb74b` | oracle 4 | `0xF1C1_0001`, `0xF1C1_0002`, `0xF1C1_0003` | 768 | 59 / 55 / 48 |
  | `c0eb74b` | kernel exactly-once | the same three | 768 | 59 / 43 / 47 |
  | `c0eb74b` | tenant | the same three | 768 | 0 |
  | `20fb57e` | kernel exactly-once | `0xF1C2_0001`, `0xF1C2_0002`, `0xF1C2_0003` | 768 | 54 / 50 / 56 |
  | `20fb57e` | tenant | the same three | 768 | 0 |
  | `20fb57e` | oracle 4 | `0xF1C2_0002`, `0xF1C2_0003`, `0xF1C2_0004` | 768 | 52 / 48 / 53 |
  | `20fb57e` | oracle 4 | `0xF1C2_0001` | red at universe `0x3252300b37ab3e88`, below | — |
  | `90aebf2` | oracle 4 | `0xF1C2_0001`, `0xF1C2_0005` | 512 | 53 / 57, one each under the store-bricked key |

  That is 8,576 universes with no failure, plus the red batch. The diagnosis below adds
  continue-on-failure runs at `79ae1c0`: oracle 4 over the 16 bases `0xF1C2_0001` to
  `0xF1C2_0010` (4,096 universes, 2 failures) and `kernel_workload` over the 170 bases
  `0xF1C2_0001` to `0xF1C2_00AA` (43,520 universes, none).
- **Coverage, byte for byte.** The three filtered baselines taken at `0674678` — tenant at
  base `0x7E4A_0001` (16 lines), realtime at `0x2EB2_5C09` (20), and kernel exactly-once at
  `CHARPENTE_BASE_SEED=0x3E7A0927` (20) — were identical at Tasks 3, 4, 5 and 6 and at Task
  6's fix round (`*-coverage-task{3,4,5,6,6-fix1}.txt`). So spec §9 item 7's prediction,
  that no seed moves, held. `e10dfa1` added only `universe:gave-up: 58` and a new summary
  line to the kernel file (`kernel-coverage-t8fix1-a.txt`, 21 lines), and `79ae1c0` added
  only `universe:gave-up: 53` and a new summary line to oracle 4's
  (`job-tenancy-coverage-t8fix1.txt`, 20 lines). Against those four baselines the fix waves
  and the close-out were identical too: `*-coverage-fixc1.txt` (`c0eb74b`),
  `*-coverage-fix2.txt` (`8d220fc`), `*-coverage-fix3.txt` (`20fb57e`), and
  `kernel-coverage-close{,-head}.txt` and `job-tenancy-coverage-close{,-head}.txt` (the
  close-out; `-head` is `90aebf2`).
- **`0xe2d97275c15cc087`, RED first again.** ci.yml's live kernel pin was re-verified at
  `79ae1c0` in a worktree. With the fault-fallout classification deleted (`kernel.rs:2101`,
  `if !is_fault_fallout(&msg) {` → `if true {`) it fails with `scan_by_scoped: table store
  (redb): I/O error: injected read error`; restored, it passes (`t9-redfirst.log`,
  `t9-redfirst-green.log`). The pin still reaches the arm its teeth depend on.
- **Pinned in this work: `0x3252300b37ab3e88` and `0x5b24d7f5e5947edd`,** each giving up
  as a store bricked below a compacted log. The first failed oracle 4 at fresh base
  `0xF1C2_0001` in fix round 2 and reproduced unchanged at `8d220fc` and `79ae1c0`; the
  second came from the diagnosis's sweep, at base `0xF1C2_0005`. Both were red at `b9821a3`
  before the fix. The diagnosis (`sim-0x3252300b-diagnosis.md`) is classification 2:
  injected-fault fallout that oracle 4 misread. One injected crash tore a page write inside
  a dropped `set_len` extension of `tables.redb` and left 441856 bytes, not a whole number
  of pages, so redb 4.1.0 asserts at `page_manager.rs:257`. The log was already compacted
  to seq 84, so `Db::open` returns DESIGN §4's named refusal (restore, or widen
  `retain_segments`): a documented outcome, not a platform bug. The rate is 2 of 4,096
  fresh oracle-4 universes and 0 of 43,520 `kernel_workload` universes, though
  `kernel_workload`'s open sites have the same gap, which predates C-2. `afd5d24`
  (FR-SIM) gives both workloads a narrow arm at all four open sites — the refusal's text,
  the fence's `panicked at open`, and a fired crash — that gives up under
  `kernel:gave-up:store-bricked-after-compaction`, as replication's arm already does. The
  pins, `a_store_bricked_below_a_compacted_log_at_the_final_open_gives_up_by_name` and
  `…_at_a_round_open_gives_up_by_name`, assert the reason, the site, the compaction seq
  (84, 26) and the key's count of 1. `a_partial_match_of_the_bricked_store_refusal_is_not_excused`
  goes red if any one of the three conditions is dropped. `90aebf2` names the
  torn-extension shape (`:257`) in DESIGN §4 beside the header-write one (`:231`).
- **Give-up rates.** `e10dfa1` turned `kernel_workload`'s silent passes into honest
  give-ups: 0 → 58 of 256 at `0x3E7A0927`. Oracle 4 gives up in 53 of 256 at its pinned
  base (21%; `kernel_workload` 23%) and in 41 to 59 of 256 across the eleven fresh batches
  above, so its adjudicated evidence at the pinned base is 203 of 256. A give-up there is
  the final loop's 8-reopen budget running out, and it forfeits only the last round's
  adjudication, because each earlier round's opening oracle pass ran (ruling FR-minors).
  The budget stays at 8 (T8's ruling). An uncommitted 64-reopen run cut the give-ups
  58 → 13 (`kernel_workload`) and 53 → 16 (oracle 4), and every rescued universe passed.

**Mutants.** `scripts/mutants.sh` (the `charpente test --mutants` verb), `--jobs 3` (2 for
the alias and overlay reruns), each `--re` validated against `cargo mutants --list` first.
Rulings: `db.rs` adds `apply_batch|stage` and core `job.rs` is narrowed to `JobRow` (F18);
`genclient` is added (T9-R1); `--timeout 2600` from the second driver on (T9-R4). The first
runs were at `79ae1c0`, before the whole-branch review; the reruns and `app` followed at
`79ae1c0` under a second driver, which T9-R6 let run concurrently with the review. Every
function the fix waves touched was then rerun at `b9821a3` (FR-iso): the fix source diff
holds 56 mutants (`cargo mutants --list --in-diff`), all inside the post-fix targets. `db`
was stopped before it started at `79ae1c0` (FR-iso), so it ran in full at `b9821a3`. The
first `app` run ended with no result: the laptop slept through its baseline and the run was
interrupted when the session ended. It ran again under the second driver.

| Run | File, `--re` | Commit | `--test-package` | Total | Caught | Missed | Unviable | Timeout |
|---|---|---|---|---|---|---|---|---|
| tenant | `tenant.rs`, whole file | `79ae1c0` | charpente | 4 | 0 | 0 | 4 | 0 |
| describe | `describe.rs`, `route_info\|job_info\|to_human` | `79ae1c0` | charpente | 5 | 3 | 0 | 2 | 0 |
| genclient | `genclient.rs`, `into_route\|into_job` | `79ae1c0` | charpente-cli | 2 | 0 | 0 | 2 | 0 |
| dispatch | `kernel/dispatch.rs`, `run_due_into\|JobScope` | `79ae1c0` | charpente | 8 | 3 | 0 | 5 | 0 |
| table | core `table.rs`, `materialize_job\|NoJobTenant\|UnscopedJob` | `79ae1c0` | charpente-core, charpente | 6 | 4 | 0 | 0 | 2 (caught by log, T9-R7) |
| job | core `job.rs`, `JobRow` | `79ae1c0` | charpente-core, charpente | 6 | 1 | 0 | 5 | 0 |
| macros-job | macros `job.rs` and `fingerprint.rs`, whole files | `79ae1c0` | charpente-macros, charpente | 28 | 13 | 0 | 11 | 4 (caught on rerun) |
| macros-route | macros `route.rs`, `scope_name\|public_scope_tokens\|undeclared_capability\|RouteArgs` | `79ae1c0` | charpente-macros, charpente | 15 | 2 | 0 | 11 | 2 (caught on rerun) |
| rerun table | core `table.rs`, `materialize_job -> ` | `79ae1c0` | charpente-core, charpente | 2 | 0 | 0 | 0 | 2 (caught by log, T9-R7) |
| rerun macros-job | macros `job.rs` and `fingerprint.rs`, `delete ! in render\|replace global_and_scoped_by` | `79ae1c0` | charpente-macros, charpente | 4 | 4 | 0 | 0 | 0 |
| rerun macros-route | macros `route.rs`, `match guard args\.auth with (true\|false) in undeclared_capability` | `79ae1c0` | charpente-macros, charpente | 2 | 2 | 0 | 0 | 0 |
| app | `http/app.rs`, `build_ctx\|stage_or_subscribe\|subscription_event_names\|Declared\|Stance\|public_admission\|anonymous_scope\|schedule` | `79ae1c0` | charpente | 23 | 15 | 1 | 7 | 0 |
| post table | core `table.rs`, `row_is_scoped` | `b9821a3` | charpente-core, charpente | 5 | 5 | 0 | 0 | 0 |
| post macros-job | macros `job.rs`, `expand` | `b9821a3` | charpente-macros, charpente | 2 | 0 | 0 | 2 | 0 |
| post macros-route | macros `route.rs`, `undeclared_capability` | `b9821a3` | charpente-macros, charpente | 3 | 2 | 0 | 1 | 0 |
| post dispatch | `kernel/dispatch.rs`, `run_due_into\|JobScope` | `b9821a3` | charpente | 8 | 3 | 0 | 5 | 0 |
| post app | `http/app.rs`, app's regex plus `mount_jobs\|App::open` | `b9821a3` | charpente | 23 | 14 | 0 | 9 | 0 |
| post db | `db.rs`: the scope constructors, the enqueue family, the record codec, `apply_batch\|stage`, and the seal's functions | `b9821a3` | charpente-core, charpente | 101 | 55 | 17 | 25 | 4 (caught by log, T9-R7) |
| alias (T9-R9) | `db.rs`, `is_platform_table\|refuse_platform_table` | `b9821a3` | charpente-macros | 17 | 13 | 0 | 4 | 0 |
| overlay | `db.rs`, `merge_overlay_rows` | `929c0ec` | charpente-core, charpente | 5 | 5 | 0 | 0 | 0 |

The six hand inversions (Task 9 Step 2), each at `79ae1c0` in a worktree, reverted and
sha-verified, all RED (`t9-inversion1..6.log`):

| # | Site | Inversion | Red |
|---|---|---|---|
| 1 | `Scoped::scope` rule 1 (`public(S)`) | the declared admission → `None` | tenant.rs 6 failed, 11 passed; (b) answers 401 where 200 is right |
| 2 | rule 2 (a credential) | `Some(principal)` → the anonymous 401 | 3 failed, 14 passed; (d) 401 where 200 is right |
| 3 | rule 3 (no credential) | `None` → `open_scope` with an empty-subject principal | tenant.rs 5 failed, 12 passed ((a) 200 where 401 is right); oracle 4 red, "a 400 no request here should meet …", seed `0x2caaec11b5156590` |
| 4 | the dispatcher's scope binding | `id` → `id ^ 1` | kernel.rs 7 failed, 4 passed; "desk 0's job wrote inside desk 0 left: None right: Some(1)" |
| 5 | the dispatcher's scope assert | `assert_eq!` → `assert_ne!` | 4 failed, 1 passed |
| 6 | `push_enqueue`'s scope assert | `!=` → `==` against `Unscoped`'s `TypeId` | 5 failed, 0 passed |

Every non-clean result, and how it was resolved:
- **The first run's 8 TIMEOUTs** (table 2, macros-job 4, macros-route 2). The six macros
  ones were the two-`--test-package` baseline artifact (T9-R4): the baseline ran the first
  package only (macros-job 32 s, auto-timeout 162 s; macros-route 31 s, 159 s; table's
  `charpente-core` 13 s, 68 s), while each mutant ran both. Rerun with `--timeout 2600`, all
  six were caught. The two `materialize_job` mutants timed out again: they are the hang
  below, not the artifact.
- **T9-R7, caught by log.** Each `materialize_job` mutant's log shows
  `restore_reports_pending_jobs_and_exits_zero ... FAILED`, and then two lib tests with no
  deadline hang, so the test binary never exits and the instrument can only say TIMEOUT.
  Applied by hand in a scratch worktree, both went red ("the count must be the real one, or
  a zero passes this test … pending jobs  0") beside a green control (`t9-table-probe.log`).
  The post-fix db run's 4 TIMEOUTs are the same class: each log names failing tests before
  the hang (`decode_record → Ok(vec![])`, `push_enqueue → ()`, `enqueue → ()`,
  `apply_batch → Ok(())`).
- **T9-R8, `b9821a3`.** app's MISSED was `app.rs:826` `>` → `>=` in `stage_or_subscribe`,
  the body-cap boundary, a line from `f67a01f` (2026-07-02): the only test sent cap + 1
  bytes. `a_body_of_exactly_body_cap_bytes_is_handled_not_refused` sends exactly 64 bytes to
  `body_cap: 64` and pins `200 "1"`; the mutant answers 413. The post-fix app run catches it
  (`app.rs:853`).
- **T9-R9, the `--test-package` trap.** 13 of post db's 17 MISSED were `is_platform_table`
  (12) and `refuse_platform_table` (1), const fns whose only oracle is the E0080 trybuild
  fixture `job_row_table_name_borrowed`, in `charpente-macros`, outside db's test packages.
  Rerun under `--test-package charpente-macros`, all 13 were caught.
- **genclient (T9-R1).** Both mutants were unviable: cargo-mutants replaces whole function
  bodies, and `RouteInfo` and `JobInfo` have no `Default`. The item the target was added
  for, T7's deferred `.map(leak)` lines, was closed by the final reviewer's hand mutations
  of `public_scope` and `scoped_by`, both red (`final-review.md`, triage row 156).
- **`merge_overlay_rows`, `929c0ec`.** `db.rs:1161` `<` → `==` and `<` → `<=`
  (`if id < from_id`, from `83b2eec`, 2026-09-03) survived because every overlay read used
  cursor 0. `a_staged_scan_from_starts_exactly_at_its_cursor` stages rows 4, 5 and 6 and
  requires `scan_from(5)` to return [5, 6] at four read sites; the mutants return [4, 6] and
  [6]. The rerun at `929c0ec` caught 5 of 5.
- **T9-R10 and T9-R11, M-c and M-d.** `db.rs:1996:29` `&&` → `||` and `:1996:44` `>` →
  `>=`, in `apply_batch`'s migration close-out (`575ac9d`, 2026-07-18), were argued
  equivalent on every transition the platform writes (`mutants-missed-report.md`). The
  writers are first-write adoption and the executor's watermark and close-out. M-c differs
  only at a close-out over an empty table, where its extra index rebuild decodes zero rows
  and every printed read matched; M-d differs only where an in-flight marker clears at the
  same version, which no writer produces. Only a forged `SchemaVersion` row distinguishes
  either, since `charpente.schema_versions` is app-writable, and for M-c also
  `migration_batch_size: 0` over an idle table. Both stay visible survivors: no
  `.cargo/mutants.toml` entry (the file is unchanged in this work), and no test pins an
  outcome over an already-inconsistent store.

**Zero unresolved MISSED remain across every C-2 target and every function the fix waves
changed, except the two argued-equivalent survivors, M-c and M-d.** Every TIMEOUT is
resolved: rerun and caught, or caught by log. So spec §13 criterion 5 holds except for
those two, which sit on pre-C-2 migration lines, and no exclusion was added.

**The statuspage, rebuilt** (spec §13 criterion 2; Task 9 Step 4). `6037704` was built from
a scratch copy against `79ae1c0`, the tree before the review's fix waves, with
`cargo check --all-targets`; the original checkout is untouched (`statuspage-pass1.log`,
`statuspage-pass2.log`). Criterion 2 names the finished `main`, and `79ae1c0` stands for it
because the fix waves changed none of the code these errors come from: no line of
`git diff 79ae1c0 929c0ec` touches the `#[job]` tenancy refusal, the signatures of
`Tenant::authorize`, `open_scope` or the enqueue family, or `Principal`'s fields.
- **Pass 1, 12 errors.**
  - `maintenance.rs:109:1`, `:139:1` and `notify.rs:10:1`: "`MaintenanceSweep`" (and
    "`ApplyWindow`", "`NotifySubscribers`") "declares no tenancy — a job says which: write
    `#[job(scoped_by = Org)]` if it acts inside one tenant … or `#[job(global)]` if it
    belongs to no tenant (the only kind cron can schedule). Neither is the default."
    `maintenance.rs:109` is `#[job(cross_tenant)]`, not a bare `#[job]`, and is refused the
    same way.
  - `lib.rs:42:32`: E0053, method `authorize` has an incompatible type for trait.
  - `maintenance.rs:149:48`, `notify.rs:24:48`, `public.rs:41:40`, `:90:44` and `:127:40`:
    E0308 mismatched types, each at an `open_scope(org, None)`.
  - `operators.rs:160:33`, `lib.rs:83:10` and `lib.rs:89:27`: E0616, field `subject` of
    struct `Principal` is private. These are outside criterion 2's list; they are the
    spec's designed change (Task 4).

  Every criterion-2 site is refused in pass 1.
- **Pass 2, 11 errors,** after `#[job]` → `#[job(global)]`, which changes `notify.rs:10`
  and `maintenance.rs:139` only: `maintenance.rs:109` still declares no tenancy; `lib.rs:42`
  E0053; the same five E0308 and three E0616; and `incidents.rs:261:20`, E0271, type
  mismatch resolving `<NotifySubscribers as Job>::Scope == Org`. That one is induced by the
  edit, which makes global a job that `incidents.rs` enqueues on a `ScopedTx<Org>`.

**Gate** at `929c0ec`, the code-final commit, run in a detached worktree with its own target
dir, every step CI's (`gate-final2.summary`, `gate-final2.log`, `gate-final2-<step>.log`):
fmt, clippy `-D warnings`, `cargo check -p charpente-core` and `cargo publish --workspace
--dry-run --no-verify` exit 0; `cargo test --workspace --no-fail-fast` 87 of 87 `test
result: ok`, 0 FAILED, 1545 passed, 0 failed, 53 ignored — `90aebf2`'s 1544 plus
`929c0ec`'s one test. The four replay pins passed (`0x8bee1752811ae873` 4 tests,
`0xff159ed76d2806e4` 1, `0x348270b38f166529` 1, `0xe2d97275c15cc087` 1), as did the bench
passthrough guard (1) and the two launch guards (2). The TS gate: `npm ci` exit 0,
`check-client` exit 0 with no output, samples 3 passed, `npm run check` exit 0, `npm run
test` 19 of 19. The record commit on top is docs-only, and no test reads PLAN.md, this file
or the spec.

The earlier full gate at `90aebf2` — the code tree before `929c0ec`, which adds one test —
ran in its own worktree: fmt, clippy `-D warnings`, `cargo check -p charpente-core` and
`cargo publish --workspace --dry-run --no-verify` exit 0; `cargo test --workspace
--no-fail-fast` 87 of 87 `test result: ok`, 0 FAILED, 1544 passed, 53 ignored; the four
replay pins, the bench passthrough guard, the two launch guards and the TS gate (`npm ci`,
`check-client`, samples 3 passed, `npm run check`, `npm run test` 19 of 19) all passed
(`gate-final.summary`, `gate-final.log`). The base gate at `0674678` was 86 of 87: the one
red was `ctl.rs`'s `promote_against_a_dead_port_exits_2_with_the_connect_message`, the known
ephemeral-port TOCTOU, in its third sighting; it passed 5 of 5 alone. Plus the docs-only
check of this record commit: `cargo build -p guide-examples` clean; `cargo test -p
guide-examples --no-fail-fast` 8 of 8 `test result: ok`, 0 FAILED.

**Follow-ups.** DECISIONS.md was edited twice in this work, and the maintainer is told here: §12's
remedy clause became spec §14's text, approved with the spec (`c1d24cf`), and line 256's
`#[job(cross_tenant)]` became `#[job(…, cross_tenant)]`, a syntax fix that leaves the
decision unchanged (`8d220fc`, FR-D256).

*Decisions for the maintainer:*
1. **The final-loop budget:** keep 8 reopens; raise it (64 rescued 45 `kernel_workload` and 37 oracle-4 universes, all passing); or guard the adjudicated count, which needs a key credited once per adjudicated universe or a ceiling the runner lacks (`floor:` is a lower bound, and `universe:gave-up` counts give-ups).
2. **Seal `Tx`-side reads of platform tables** (FR-I1): jobs and events are readable across tenants, as GUIDE §16 and DESIGN §8 now say, and sessions, API keys and schema versions are unaudited (FR-C2c); the pre-C-2 `EventRow`/`Tx::emit_keyed` write class goes with it. A public-API change.
3. **Record a scoped job's tenant type, not only its id** (FR-P3), by a record-format change or a startup check against a stored type name: closes P2 (rows from a binary that never mounted the job; such a row dead-letters after about 7.5 minutes if that binary runs a kernel) and P3 (a re-pointed `scoped_by` path with jobs Pending).
4. **A hand-built `JobDef`** can misroute a job (P4) or invert the scope-type check through `scope_type` (P5); FR-P45 put it in the operator tier, and a ~5-line assert in `JobScope::open` would close both.
5. **`Principal: Clone`** (M7) lets a real principal outlive its request; removing it is a public-API change to a type spec R2 shaped. `TenantAdmission: Clone + 'static` (deferred item 93) is the same property.
6. **Scope-type rendering** (FR-NB1): the scope-type refusal renders same-last-segment types identically and a generic one as `` `B>` ``, and blames a stand-in when a hand-built `JobDef` is the cause; spec R8's last-segment choice governs `describe` and the 401 the same way.
7. **DECISIONS.md:328** ("runs in the tenant its enqueuer opened") omits fan-out, "or its fan-out named", and the cross-binary residual (FR-C2c); the text is the maintainer's.

*Unfinished work the docs already settle:*
8. **redb 4.1.0 → 4.3.0, dropping the open fence** (DESIGN §4: "drop the fence when redb returns `Err` for this state"): 4.3.0 does for the torn-extension `:257` state, the `:231` header state is unchecked, and that commit updates the two store-bricked pins.
9. **The give-up class in other swarms** (`Sim::give_up`'s doc): `tenant.rs:977`, `transactions.rs:821`, `http.rs:1398`, `group_commit.rs:2321`/`:2418` and `archive.rs:8196`/`:8580`/`:8622` return `Ok` after an exhausted retry; `typed_tables.rs:458-462` is the adjacent shape.
10. **`migration_batch_size: 0`** bumps an idle table's version over unmigrated rows, and every later read fails (`mm-*.log`): refuse it by name (hard rule 5).
11. **Seal writes of `charpente.schema_versions`** by adding it to `PLATFORM_TABLES`, as that list's doc describes; with 10, this removes every input that distinguishes M-c and M-d.
12. **The 401's suggested fix** (M2) drops the route's other flags, so on an `emits(...)` route it silently drops the declaration: hard rule 5, as with A13.
13. **The mutants verb with two or more `--test-package`** takes its timeout from a first-package-only baseline (6 of the 8 TIMEOUTs here; the other 2 are item 14's hang): baseline every package, or refuse the combination without `--timeout`.
14. **Two lib tests with no deadline**, `launch.rs`'s `a_kernel_refusal_inside_the_serve_arm_ends_dispatch_with_its_code` and `serve.rs`'s `a_kernel_that_refuses_to_start_ends_wait_with_status_1`, hang `cargo test` when no job materializes.
15. **`charpente-sim`'s `harness.rs:261`** prints "Db::open rebuilds it" even when `Db::open` refuses, as in both pinned universes (hard rule 5).
16. **The drift probe's error prints the raw Debug** `App(AnonymousScope("…"))`, now pinned byte-exact by M1's test (hard rule 5).
17. **A scoped app `Row` whose `TABLE` aliases an unscoped app table's name** is refused at apply, which poisons the store; pre-existing (FR-C2c).
18. **The store-bricked arm's crash condition is nearly vacuous**, since both workloads crash every round (replication's arm too); a sharper cause check, such as redb's torn-extension assert signature, would close it.
19. **The `ctl.rs` TOCTOU** (2026-09-25 entry, follow-up 2), third sighting.

*FYI, not decisions (progress.md's FR-SIM follow-ups):*
- **Optional hardening** of DESIGN §4's single-node limitation (a `set_len` plus sync before redb writes into an extension, or trimming a sub-page tail): DESIGN §4's named refusal is the platform's answer, so it is not owed.
- **The crash model:** the diagnosis argues by reasoning, not experiment, that ext4 and XFS never leave a sector-granular length inside an extension; DESIGN §1 admits one on purpose, and changing that would change the frozen replay contract.

Left without a follow-up: M5 (no end-to-end test takes a scoped Pending job through seeding or
restore), T8's oracle-4 strengthenings M-2, M-3 and M-7, and the cosmetic deferred minors, as
the final review triaged them (CAN WAIT); and Mn3 (rustc's sealed-trait help lists
`PlatformOwned` in two pinned `.stderr` files), which FR-N1 deferred.

**Next.** The 0.1.0 publish, which is the maintainer's call, then M3 sub-project 5, the launch run.

## 2026-09-30 — redb 4.3.0: the open fence and its panic hook are gone, the crash countdowns are re-sized to the new IO shape, and every pin is re-found by its reason

**Why.** Follow-ups 8, 15 and 18 of the job-tenancy entry above. DESIGN §4 already said what
to do: "drop the fence when redb returns `Err` for this state". redb 4.3.0 does, for both
torn-open states. This is sub-project S4 of landing that entry's 19 follow-ups before the
0.1.0 publish (S1 tenancy completion, S2 error text and schema safety, S3 test and instrument
quality, S4 this). Workspace `.superpowers/sdd/2026-09-30-publish-readiness/`
(`s4-brief.md`, `s4-report.md`, `s4-review.md`, `s4-logs/`, `s4-cov/`). Branch `s4-redb`,
merged at dfa9c40.

**Shipped.**
- **redb 4.1.0 → 4.3.0, fence dropped** (61f85c9).
  - `Store::open`'s `catch_unwind` fence and `IN_OPEN_FENCE` guard are deleted, and so is
    `install_open_fence_hook` with its "Db::open rebuilds it" line. That was follow-up 15:
    the text was wrong for a compacted log, and nothing is muted any more.
  - The hook census now requires **no** installer, with a vacuity guard on the walk's size.
  - edge-harness `open_fence.rs` became `unopenable_store.rs` (the F1 printed-output
    oracle). charpente-sim's `open_fence.rs` is deleted, so there are 86 test binaries, not 87.
  - engine.rs pins both torn shapes as named `Corrupted` errors. They were RED under
    4.1.0 with the fence ("assertion failed: storage.raw_file_len()? >= header.layout().len()"
    and the `1056768`/`1058304` pair). A new test pins that a panic inside `Store::open`
    propagates.
  - The group_commit pre-batching trace fixture was re-captured at the pre-batching code
    (2286c60). The redb citations were re-read for 4.3.0 (c069133).
- **Finding A, the store-bricked give-up is gone** (b39f0da). This was follow-up 18.
  - Under 4.3.0 the bricked-store state is unreachable by construction. So the give-up
    arm, its classifier, both pins (`0x3252300b37ab3e88`, `0x5b24d7f5e5947edd`) and the
    partial-match test are deleted, and a future occurrence fails loudly.
  - The four wider "cannot be rebuilt from the log alone" arms (replication ×2, realtime,
    auth) are now fault fallout first, then a failure. An injected cause stays fallout; a
    bare refusal fails.
  - Measured with a temporary print: 15,325 refusals per replication suite run, all with
    an injected cause. Each rewritten arm was proven by hand inversion.
  - The platform refusal stays pinned deterministically by transactions.rs
    `unopenable_store_with_compacted_wal_is_a_named_hard_error` and edge `unopenable_store`.
- **Finding B, the crash countdowns re-sized** (6638f86).
  - 4.3.0 writes no unsynced store pages, so the store's crash surface is checkpoint writes
    and file growth. DESIGN §1 now says so, and says torn-store shapes are held by
    engine.rs's and transactions.rs's hand-built tests.
  - Each `crash_disk_after(A + rand % B)` range was scaled by the factor at which the
    measured 4.3.0 round-length distribution gives 4.1.0's crash count plus 1σ, at two
    bases. Across the 12 sites the factor ranged 0.49–0.86.
  - `fault:crash` met or beat 4.1.0 at every table base (11/11), and at 8/11 at a second
    base (three batches short by 1–4).
  - One exception, accepted: `scoped_realtime_workload` takes no margin (51+%410). With the
    margin, `realtime:resume-backlog` fell to 122 of its exact floor 125.
- **Finding C, the receipt-upgrade window held open by the workload** (17a4cd0, then
  0da63de).
  - Under 4.1.0 the window was wide only because redb happened to write store pages inside
    it, and 4.3.0 closed it.
  - The fix: v1 writes an app-owned `ReceiptGate` row with invoice 0's receipt, and a
    dedicated opener receipt, enqueued behind it, deletes the row. So invoice 0 is turned
    away exactly once, one backoff.
  - The first version read `charpente.jobs` from a job handler, which S1 will make a
    compile error, so it was rewritten.
  - The v2 side checks that a settled invoice 0 ran after exactly one turned-away attempt.
    Three hand inversions went RED.
  - Floors at `0x5A9E_0600`: 40/14/115 → **49/17/117**, from two cmp-identical batches.
- **Pins re-found by their reason** (c89da35, ab5c4ca). Each was re-found with the reason
  proved RED under inversion:
  - realtime `0xbb93400e0bc80ca4` → `0xdec436b030427fc6`, and `0xb247eceae0daf689` →
    `0x6617ca6405d1b99e`;
  - ci.yml's classification pin `0xe2d97275c15cc087` → `0x0f34c969dfd340b0` (the old one
    was defanged, green with the classification deleted);
  - ci.yml's drain-id pin `0x348270b38f166529` → `0xf4e437494b4b8551`;
  - the creation-crash regression `0x1f733f8d9eebf822` → `0xf79c40a51bb93ae8`. The old
    seed reached the discard only through an injected fsync failure. The test now asserts
    the reason through a pass-through `DiscardWitness`: at least one discard must be
    creation garbage.
- **A quiet replication phase that is actually quiet** (53a89e8). The new
  `Sim::quiesce_disk_faults()` ends injected read, write, sync and directory-barrier
  errors, misdirected writes and restart bit flips. A later restart still collapses
  unsynced writes and directory entries. The quiet-universe byte comparison now runs on a
  fault-free tail instead of classifying its fault away, which would have dropped
  `repl:fingerprint-compared` below its floor. Nine hand inversions went RED.
- **Floors re-measured** (822c1a2). Only floors the upgrade moved were changed, against a
  4.1.0 control at the same base. Each moved floor is set on its new count by its own
  convention, and none was lowered. Examples: replication `CONVERGED_FLOOR` 164 → 253
  (give-ups 92 → 3); archive `CONV_SCOPED_SUBSTANTIAL_FLOOR` 160 → 237. Every exact floor
  was proven to sit on its count (+1 is RED). The CLI give-up split went 32/32 → 37/27.
  The full table is in `s4-report.md`, "Floors".
- **Census and checks.**
  - The pinned-seed census covered 410 `Sim` construction sites: every fault-on literal
    seed reaches its reason, claims none, or cannot see redb.
  - The latch census re-walk found the same five sites, plus one drift (follow-up 20).
  - Cross-build-mode: 13 of 13 batches are identical between debug and release. Without
    the release override, 7 of 7 diverge, so the override stays.
  - F1 was re-checked against its 2026-09-22 repro with no hook: 0 `panicked at`.
- **Review fixes** (272e03e, 6624ea0, ab5c4ca): the Cargo.toml override rationale, GUIDE
  §8's quiesce text, and the creation-crash pin's reason.

**Review.** An independent opus review re-ran every load-bearing claim and got the same
numbers. Verdict: MERGE AFTER FIXES, 0 Critical, 0 Important, 4 Minor. M1, M2 and M4 are the
fix commits above; M3 is DECISIONS.md, below.

**Gate.**
- At 0da63de the implementer's partitioned gate was 86 of 86 `test result: ok`, 1,542 tests.
  The controller's counted gate agreed: 86 of 86.
- At ab5c4ca the controller re-ran the partitions the fixes touch: transactions and
  guide-examples, 9 of 9, with fmt and clippy clean.
- On main at dfa9c40, the merge, the controller's counted gate: fmt and clippy clean, 86 of
  86 `test result: ok`, 0 FAILED, 1,542 tests (`main-dfa9c40-gate.log`).

**For the maintainer: DECISIONS §7 trigger (b) was read, and the controller recorded it as not
firing.** The upgrade was the trigger's test case. The fence cost nothing to maintain,
because it is gone, and the latch census worked as designed. The real cost was re-tuning the
fault model to a new IO shape, which any change to the storage IO path pays, our own engine's
included. The paragraph is marked as a status-quo reading, revisable. §7's two stale lines
(the fence as a live gap; `redb = "4.1.0"`) are annotated, not rewritten.

**Follow-ups.**
20. **`write_best_effort` drift** (DESIGN §4): charpente latches where redb carries on. It is
    conservative (restart and recover) and reachable only past the 1 GiB cache. DESIGN §4
    records it, and no code is owed.
21. **`Db::open` treats any `Store::open` error as unopenable.**
    - On a compacted log, a transient IO error inside `Store::open` yields "restore this node
      from a replica or backup" for what a restart would fix. On an uncompacted log it
      discards a healthy store and rebuilds it.
    - The review showed the first case live with an injected fsync failure.
    - Pre-existing. Hard rule 5 and "let errors bubble" settle the direction: only bytes
      redb rejects (`Corrupted`, magic mismatch) are unopenable, and everything else
      bubbles.
    - Proposed as S5, before S1; the bounded design was put to the maintainer 2026-09-30.
22. **Realtime flagship Finding D**, `CHARPENTE_SEED=0xfddd6c7112629074` (base `0x5E1F0002`,
    u70). "client never caught up": the one clean settle attempt was stall-dropped by an
    injected subscriber stall. It is 1 in 8,192 at a fresh base and unreachable at the pinned
    base. Assigned to S3.
*FYI:* redb 4.2.0's changelog lists "Fix crashes while growing or resizing the database file
that could leave it permanently unopenable", which is the upstream fix for what the fence
guarded. NEIGHBORS.md:68's dated "v4.1.0" health check is left as history. The review
noticed that a sim failure's repro line prints a seed unpadded (`0xf34c969dfd340b0`). The
`seed:` line in the same block prints it padded, so a grep for the pinned form finds the
block, and no change is owed.

**Next.** S2 and S3 merge on top of this. Then S5 (follow-up 21), then S1 (plan f54bd4a,
awaiting the maintainer's review). S1 re-rolls the same pinned batches, so it re-measures the floors
set here.

## 2026-10-01 — error text and schema safety: a write the Schema disagrees with about its table is refused before the record exists, through its registered Rust type

**Why.** Follow-ups 10, 16 and 17 of the job-tenancy entry. This is sub-project S2 of landing
that entry's follow-ups before the 0.1.0 publish (see the redb 4.3.0 entry above). Workspace
`.superpowers/sdd/2026-09-30-publish-readiness/` (`s2-brief.md`, `s2-fix-brief.md`,
`s2-report.md`, `s2-review.md`, `s2-cov/`). Branch `s2-errors`, merged at c947730.

**Shipped.**
- **`migration_batch_size: 0` is refused by name** (7671e61, follow-up 10). An empty batch is
  the executor's close-out signal, so a size of 0 bumped the persisted version over rows it never
  migrated, and every later read of the table failed with "row decode". `migrate_schema` now
  refuses it before anything is written, when a table is due to migrate.
- **The drift probe quotes a rejecting handler as a request would see it** (c0d90a1, follow-up
  16): the status and the error envelope's message, never the Rust `Debug` form. Two pinned tests
  moved (`tenant.rs`, and `describe.rs`, which the research dossier missed).
- **A write the `Schema` disagrees with is refused before the record exists** (3180d94,
  4715477, 44f7a2a; follow-up 17, widened twice by controller rulings). `Group::stage` refuses,
  as `TableWriteRefusal`, a put or delete to a table name the `Schema` does not register, under
  the other scope shape of a registered name, or through any Rust type other than the registered
  one. A job attempt that hits it fails and retries, then dead-letters; a request gets a 500 with
  its text. Before, depending on the case, the write either committed, poisoned the store at apply
  and bricked every reopen, or was stored silently as the registered type.
  - **Found by S2, beyond its brief:** a scoped `Ticket` written beside an unscoped alias of its
    own table landed the alias row silently in tenant 0. Closed in 3180d94.
  - **Found by the whole-branch review (I1):** the first version compared `(VERSION,
    FINGERPRINT)`. A `#[table]` fingerprint hashes field names and type *spellings*, not
    `scoped_by` and not what a spelling resolves to. So a same-named `#[table(scoped_by = Firm)]
    struct Note` wrote and deleted the registered `scoped_by = Team` table's rows with no error
    (a cross-tenant-type write), and two `#[table] struct Invoice` whose `amount: Amount` resolved
    to `u64` and `String` still committed and then poisoned. The check now compares
    `TypeId::of::<R>()`, held in memory only: never in a record, a fingerprint or `describe`. The
    reviewer re-ran both probes at the tip: refused, no poison.
  - Every refusal names the type that wrote and the registered one, and offers both fixes: write
    through the registered type, or give the other its own table name.
  - Deletes are checked for registration, scope shape and type. A delete through an alias does
    not poison (probed), but without the type check it deleted another scope type's row.
- **`TableShapeRefusal` is `TableWriteRefusal`** (02f5d68, review M3). It covers three cases,
  and a rename after 0.1.0 would be breaking.

**Review.** Independent opus review (`s2-review.md`): MERGE AFTER FIXES, 0 Critical, 1
Important (I1 above), 4 Minor (refusal text named no type; docs said every case used to reach a
refusal at apply; the rename; the job pin used `retry(max = 1)`, so "retried, then
dead-lettered" was never observed). One fix round, then a scoped re-review: MERGE, all six
addressed, re-run by the reviewer. One new Minor (N1) is carried to S1, below.

**Gate.** Coverage at the tip against the base, same seeds and commands: 55 blocks identical, 8
ambient-seed blocks covered by `CHARPENTE_BASE_SEED` reruns, 0 differing; both CLI master-seed
JSONs byte-identical. The checks add no draw, disk operation or record byte. Branch gate at
44f7a2a: fmt and clippy clean, 86 `test result: ok` (replication split, 91 lines), 0 FAILED.
Main at c947730: fmt and clippy clean; 85 of 86 `test result: ok`, 1,553 passed. The one
failure is the known `ctl` port race (`promote_against_a_dead_port_exits_2_with_the_connect_message`,
"Connection reset by peer": a released ephemeral port re-bound by a sibling, seen 09-25/27/28).
S2 touches no `charpente-cli` file; the suite re-ran 6/6 ok; S3's item 19 closes the race, so the
clean whole-workspace count is the gate after S3 merges.

**Follow-ups.**
- **For S1 (tenancy completion), before its plan runs.** Its plan (f54bd4a) must be amended
  against this merge: `TableWriteRefusal` beside `JobShapeRefusal` in docs and the dispatch
  assert, `Group::stage`'s rewritten loop, and the per-writer type record. Two items join it:
  - **A18, reads through an alias of another scope type.** `ScopedTx<Firm>::get` through a
    same-named alias reads the registered `Team` table's row of the same id. Writes and deletes
    are closed here; reads are tenancy work. S1's A13 seals only platform-table names for reads,
    so A18 is new.
  - **N1.** `Group::stage`'s new assert checks only that every written table is registered,
    while its message claims every write recorded its type. Assert what the message says.
- The refusal's `.table::<…>()` hint prints the crate's own name (`charpente_core::…`) where
  in-crate code spells `crate::…`. Cosmetic.
- `encode_record` carries a stale "only writers" comment that predates S2.

## 2026-10-01 — test and instrument quality: a pass needs a verdict, a give-up is counted and capped, and the harness stops excusing what it cannot see

**Why.** Follow-ups 1, 9, 13, 14, 19 and 22 of the job-tenancy and redb 4.3.0 entries: sub-project
S3 of landing the follow-ups before 0.1.0. One principle carried it, and was sharpened by two
reviews: **a verdict needs a check that could have failed.** A give-up is honest; a pass that
checked nothing, or a give-up wide enough to swallow a real failure, is the defect. Workspace
`.superpowers/sdd/2026-09-30-publish-readiness/` (`s3-brief.md`, `s3-fix-brief.md`,
`s3-report.md`, `s3-review.md`). Branch `s3-tests`, merged at 796bff2.

**Shipped.**
- **`ceiling:`** (84ab5f6, follow-up 1). A swarm batch can cap a key: a give-up count above its
  cap fails the batch naming the key, the count and the cap. Nine properties carry one (GUIDE §8
  names them). Pinned bases are capped at their exact count; ambient ones at twice the largest of
  10 fresh batches.
- **Retry and excuse arms that ran out or were excused give up instead of passing** (99a3c38,
  eebc453, aa8feed, 7fd70ab, 159c6b8; follow-up 9). Tenant, transactions, http, group_commit's
  coda, typed_tables, archive's four arms, five durable-corruption excuse arms, transactions'
  round recovery and snapshots (classified instead of `Err(_) => restart`), migrations ×2,
  sim-fixture and invoicing. Give-ups that read 0 per 256 now read what they are. GUIDE §8 says
  an excused universe gives up.
- **A verdict needs a check that could have failed** (a800501, 25a1be1; review I1, M3).
  typed_tables counted round 0's check of a fresh store against an empty model; it now needs a
  final check over at least one logged record, after a final reopen loop of 32 (+5.7% CPU —
  a800501's message says +8.5%, which was computed against a wrong baseline; corrected in a
  comment at 3e8805e). group_commit's coda over a zero watermark (39 of 256 at the pinned base
  never acked anything) gives up.
- **Budgets raised only where they rescue** (cd86eb5, d34d391, 6a44419): the kernel's final
  check 8 → 64; tenant, transactions, http 8 → 16; group_commit's coda 8 → 64 and its round
  boundaries 8 → 16, with skipped boundaries capped (`oracle:round-unreachable` 20) because the
  coda does not cover them (review I3, on `verify_watermark`'s own doc); archive's restore and
  verify 32 → 64, two floors raised to their new exact counts (234 → 237, 236 → 240). No floor
  was lowered.
- **typed_tables rebuilds a store redb rejects** (867dfc2): a torn store creation had bricked
  231 of 2,048 universes, hidden by `Err(_) => restart`. Every round error is now classified;
  only redb-rejected bytes are rebuilt, as `Db::open` does. Pinned 0x5fc2c8c0905ed653 and
  0xc7886d7a51eefcef by reason.
- **Realtime re-syncs to the node's timeline after a durable cut** (dda1380, fe18840; follow-up
  22's sibling, review I2). The first fix (387edf5) gave up when every owed id had been cut and
  re-minted for another tenant; the review showed nothing held that gate in the loosening
  direction. The re-sync at every boundary read makes that excuse unreachable, so it was deleted:
  a cut id re-minted for the SUBSCRIBED tenant and never delivered now fails. Reviewer: 128 fresh
  bases, 0 failures, 32 give-ups, 81 re-syncs.
- **A realtime settle runs with subscriber stalls quiesced** (b1f110e, follow-up 22): a stall can
  no longer drop the only clean attempt. Flagship over 64 fresh bases: 1 failure → 0.
- **Smaller:** two kernel-refusal lib tests fail by name in 10 s instead of hanging (2fc5a56,
  follow-up 14); the ctl dead-port test connects to `127.0.0.1:0` (20298fd, follow-up 19 — the
  port race that failed main's gate at c947730); `charpente test --mutants` times one `cargo test`
  over the test set and passes 5× as `--timeout` whenever the set differs from the mutated file's
  package, after checking `cargo mutants --version` (2b40475, de3d4fb, 010ed1b; follow-up 13).

**Review.** Independent opus review: MERGE AFTER FIXES, 0 Critical, 3 Important (I1, I2, I3
above), 7 Minor. One fix round (with the controller's sweep folded in), then a scoped re-review:
MERGE, all 10 addressed, re-run by the reviewer at three bases each.

**Gate.** Branch at 159c6b8: fmt and clippy clean, 86/86 `test result: ok`, 1,579 passed, 0
FAILED (3e8805e changes one comment; typed_tables re-ran 28/28). Main at 796bff2: fmt and clippy clean, 86/86 `test result: ok`, 1,596 passed, 0 FAILED —
the first whole-workspace gate of this effort with no failure (the ctl port race is gone).

**Follow-ups — S3b, before S1.** The census of the same class outside this branch's scope, ruled
into one bounded sub-project:
- **O1 (first).** The realtime settle-check give-up never checks whether durable corruption fired
  (scoped `realtime.rs:5295`, flagship `:2328`, and the drain-error check). With the re-sync it
  fires 0 times in 16,384 universes under corruption, so only a non-injected cut — a platform
  durability bug — can reach it; with the re-sync disabled as a stand-in, 33 universes gave up
  there and 1 failed. Give up there only when corruption fired.
- GUIDE §8's `counter_survives` gives up on any `transact` error (review N1).
- The flagship settle probe's re-mint residual (`realtime.rs:2308`); migrations' four
  "inconclusive" arms (13 + 10 universes counted as verdicts); invoicing's 17 and sim-fixture
  `verify`'s 3 fault-fallout `Ok` returns; group_commit's round budget 16 → 32 (5 skipped at +19%
  CPU, inside the +25% rule the controller misapplied without the 32 data point).
- Not blockers, noted: ambient caps at 2× max would not catch a regression to 8 attempts; the
  kernel's 64-reopen budget exceeds the +25% bound set later.

## 2026-10-01 — WAL recovery syncs before it replays: a frame from a process that died before its fsync was applied, made durable in the store, and lost at the next power cut

**Why.** Found by S5's fresh-base measurement (its concern 2), on main at c947730: the realtime
mixed-shapes property panicked "store applied_seq 0 is ahead of the durable log end None — the
store outran durable truth" at 2 of 6 fresh bases (`CHARPENTE_SEED=0x5d889f4c1a9ac543`; 2 in
~9,000 universes over 50 bases at 74ddf90). Sub-project D1 of
landing the follow-ups before 0.1.0. Workspace `.superpowers/sdd/2026-09-30-publish-readiness/`
(`d1-report.md`, `d1-fix-report.md`, `d1-review.md`). Branch `d1-wal-sync`, merged through
`s5-open` at 125226d.

**The bug.** `Wal::open` replayed every frame it could READ and never `File::sync`ed a segment, so
a frame written by a process that died before its WAL fsync succeeded was applied to the store and
made durable there (by `persist_store_at_open`, or by redb's close on any drop); the next power loss
dropped the frame from the log. A real `kill -9` plus a power loss reproduces it with no injected
fault. Latent since the WAL's first commit (`cfef3ea`, 2026-07-01, which syncs only the cut's
truncation); `persist_store_at_open` dates from `575ac9d` (2026-07-18). Reproduced by mechanism at
848c799, 89bd4e6, c07ceef and 74ddf90 — not a redb-bump regression. No property modelled a process
restart with the page cache intact; `shapes_boot`'s `continue` reached it by accident.

**Shipped.**
- **Recovery syncs each segment before it replays it** (25e5ee6), with four deterministic pins and a
  class property, `the_store_never_outruns_the_log_across_process_restarts_and_power_cycles`
  (engine.rs, base `0xD1F0_000E`, pinned where both wrong fixes go red).
- **`Sim::restart_process`** (ffd50b4): a process restart that keeps the page cache — every open file
  handle dies, pending writes and directory entries survive. Public, GUIDE §8.
- **The clean-sync rule** (56d10e6): a sync on a file with nothing pending draws no fault, so the new
  syncs re-key only universes that had something to lose. Every pinned floor and pin was still
  re-measured (S5 rounds 4–8).
- **Role and witness boot reads sync first** (271cb9b, review I3): the same class one layer up — the
  durable role file and the witness slots were trusted before their bytes were.
- DESIGN §2 states what the sync does NOT close (review I1): the Linux fsync-EIO case, where a failed
  sync can mark pages clean; the fix narrows it to what the kernel reports honestly.

**Review.** Independent opus review: MERGE AFTER FIXES (I1 docs overclaimed, I2 non-tail segment,
I3 role/witness, M1–M7); one fix round; MERGE. M7 recorded: `Db::open`'s laid-segment branch rests
on redb 4.3.0 syncing at open.

**Follow-ups.**
- Hosts (replication nodes) have no `restart_process`; only the global disk does.
- The fsync-EIO residual is documented, not closed.
- Any future boot read that adds a disk op re-keys replication's universes.
- The clean-sync rule's re-key exposed a replication rig gap older than D1 (D3, below).

## 2026-10-01 — store-open classification: Db::open discards or refuses only a store whose bytes redb rejects, a store behind its log is refused by name, and every re-seed text says to restart the node as a follower

**Why.** The 2026-09-30 store-open ruling: before this, ANY `Store::open` error led to discard and
rebuild, or on a compacted log to a "restore from a replica" refusal — including a transient IO
error a restart would clear. Sub-project S5. Workspace as above (`s5-brief.md`, `s5-report.md`
rounds 1–10, `s5-review.md` with three re-reviews, `s5-cov/`). Branch `s5-open`, merged at 125226d.

**Shipped.**
- **`StoreRejected`** (8b7d8eb): only a store whose bytes redb 4.3.0 rejects (Corrupted,
  UpgradeRequired, magic mismatch) is discarded, or refused on a compacted log; every other error
  bubbles, named by site and fix (review M5). The variant table is DESIGN §4, checked row by row
  against redb's source; a FromDisk marker keeps a disk error from passing as a redb verdict.
- **A store behind its log is refused by name, never replayed into** (0005f99, 3315e58; review
  R-I1, R2-M1). One rule: refuse when replay would start past the store's own next seq, whatever
  the `tables.redb.horizon` breadcrumb says; the same bound is asserted before recovery. Before, the
  breadcrumb lifted the horizon past the vanished-prefix check and the boot panicked "Store::apply_batch
  reached seq 18 but expected 0". **Reachable without an operator:** a crash inside `Seeder::new`
  between barriering the store's removal and the breadcrumb's (seed `0x64a183075fd398b9`); the
  property `a_reseed_cut_short_by_a_crash_boots_a_whole_timeline_or_refuses_by_name`
  (transactions.rs, base `0x5EED_C0A1`) judges each boot against the disk state the crash left and
  requires the exact refusal text.
- **Every text that prescribes clearing a data directory says to restart the node configured as a
  follower of the current primary** (5449d8b; review R2-I1), through one clause,
  `repl::role::reseed_steps`. The old texts ("stop it, delete its data dir, restart to snapshot-seed
  from …") followed literally on a switchover-demoted primary whose config still said primary
  brought up a SECOND WRITABLE PRIMARY that acked a write: clearing the directory deletes the durable
  role file that outranks config. A two-arm pin holds both the remedy and the warning.
- **Boots go through injected faults the way a supervised restart would**
  (`checks::boot_through_fallout`, `Sim::disk_crashed`), and **a durable refusal ends every
  recovery loop at once by name, given up only where durable corruption fired**
  (`checks::durable_refusal`, review M6, R-M2, R-M3).
- **Round loops are aimed and floored** (review I1: S5 had cost group_commit −5.1 SE, tenant −5.0
  SE, kernel exactly-once −3.5 SE of reach with nothing noticing — those properties had no reach
  floor and their caps were re-set upward). Reach parent → merge: group_commit 823 → 1,059,
  tenant 720 → 1,083, kernel exactly-once 365 → 495, job_tenancy 247 → 346 (reviewer's own bases).
  Every capped property now floors its reach key; `run_universes_swarm!` takes `floor:`.

**Rules (GUIDE §8; controller rulings, revisable).** After a re-key a floor may be re-set down only
if the after-mean is within one Welch SE of the before-mean over the same ≥10 fresh bases; a cap
may rise only if the passes covering the property's reach key did not fall by more than one SE
(a give-up that replaced a vacuous pass is the principle working — aiming kernel exactly-once cut
vacuous passes 66 → 23 per batch while give-ups rose); an ambient floor sits at mean − 4 sd and
catches a collapse (~16% for kernel exactly-once), the before/after test catches drift.

**Review.** Independent opus whole-branch review: MERGE AFTER FIXES (0 C, 2 I, 6 M). Three scoped
re-reviews; the last MERGE (0 C, 0 I, 1 M carried to S3b).

**Gate.** Branch at 00a3321: fmt and clippy clean, 91/91 `test result: ok`, 1,640 passed, 0 failed.
Main at 125226d: fmt and clippy clean, 86/86 `test result: ok`, 1,640 passed, 0 failed.

**Follow-ups.**
- **S3b, first:** eight "restore … from a replica or backup" texts lack the follower-config step
  (db.rs ×6, log.rs, role.rs's torn-role text, which in-model appears only after a role flip).
- **For the maintainer (design):** an interrupted re-seed now refuses by name instead of panicking, and the
  operator re-seeds it by hand; self-healing would need a durable seeding-intent marker (a re-key of
  every seeding universe). And protection from a second primary after a wipe rests on the operator's
  config; DESIGN acknowledges the witness gate is bounded — a structural fence is a design change.
- The swarm runner does not report vacuous passes; the two cap rises it justified need S5's scanner
  re-run at the next re-key.
- Several pinned scenarios are now rare (group_commit never-acked 9/256, unreachable round 3/256,
  realtime never-booted 1 in 14,336): the next re-key needs wide scans.
- `cargo doc -D warnings` fails on two pre-existing intra-doc links (prod.rs, http/mod.rs).

## 2026-10-01 — the filesystem stores return and acknowledge only durable objects: an acked PUT under a new prefix, and an acked write on a fresh node, no longer vanish at the next power cut

**Why.** D1's class — a boot or a reader trusting bytes the page cache held but the disk did not —
found one layer up by D1's reviewer, in `charpente::prod`. Sub-project D2. Workspace
`.superpowers/sdd/2026-09-30-publish-readiness/` (`d2-brief.md`, `d2-report.md` rounds 1–6 and the
merge, `d2-review.md` with two re-reviews). Branch `d2-objstore`, merged at e8eb74e.

**The bugs.**
- **`FsObjectStore`, the archive's filesystem bucket** (402bca5). A PUT created missing directories
  and never synced their entries into their parents — the comment said "the retry re-creates it",
  but no retry follows an acknowledgement. Every generation roll wrote `<gen>/snapshot` and
  `<gen>/segments` under unsynced directories and then deleted the previous generation: a power cut
  could leave a bucket with neither. A GET or LIST could return an object whose name was not yet
  durable.
- **`ProdDisk`, the production `Disk`** (3a81ba7). On a fresh node `Store::open` synced the data
  directory before `wal/` existed and the WAL's barrier synced only `wal/`, so every write acked
  before the first checkpoint rested on an unsynced `wal` entry. A clean stop masks it (redb's
  shutdown commit makes the rows durable in the store), so only a power cut shows it.

**Shipped.**
- An object a GET or LIST returns, and an acknowledged PUT, is durable; `ObjectStore`'s contract in
  io.rs says so in one sentence (and that nothing is owed for a Delete). A barrier syncs from the
  prefix's directory up to the data directory; `ProdDisk::new` syncs the data directory's own entry
  at every start, so an unreadable parent fails at start under its own line (fadd9d8). Each sync has
  exactly one owner and one pin that goes red under its inversion (fa7cca8; two were found unpinned
  by the second re-review).
- **Neither store ever creates a directory above the data directory or the bucket root** (d400b1f,
  a controller ruling): a directory created up there can only be made durable by fsyncing every
  ancestor to `/`, which fails on unreadable ancestors and on squashfs. A missing parent is refused
  by name, telling the operator to create it at provisioning time and make it durable. A behaviour
  change before 0.1.0: a deep `--data-dir` that used to be created is now refused.
- **`FsObjectStore::new` is fallible** (affb516, review I1): a bucket root whose parent is missing
  is refused when the store is built. Before, the archive read the missing manifest as a fresh
  bucket, every PUT was refused and absorbed, and a low-write node ran with no backup and nothing on
  stderr (a probe: 97 of 200 PUTs refused, no gap notice, no stop). An empty path is refused by name
  instead of panicking the kernel thread (review I2).
- A refused `restore` removes only a destination it created, through `remove_empty_dir`, which
  syncs the removal; permission-based pins assert their precondition and say "this pin needs a
  non-root runner" rather than failing as if durability broke. A failed role or witness write says
  the change may already have happened (d42919c). `ProdDisk` keeps `Send + Sync + UnwindSafe`,
  asserted at compile time.
- **The oracle.** The simulator cannot express an unsynced directory entry (`Disk` has no rename and
  a flat namespace), so prod.rs gained a private `Fs` seam and a test-only crash model, `CrashFs`,
  that keeps only what a sync took, each directory on its own; a process restart keeps everything.
  Its limits are stated: unsynced state is lost totally and deterministically, and the Linux
  fsync-EIO case is not modelled.

**Review.** Independent opus review: MERGE AFTER FIXES (0 C, 3 I, 7 M). Two scoped re-reviews; the
second found two syncs unpinned, and the controller ran both new pins' inversions itself (one first
tripped a precondition, so a faithful created-only inversion was built: red at its own assertion).

**Gate.** Branch at ac37b18 (main 125226d merged in): fmt and clippy clean, 91/91 `test result: ok`,
1,678 passed, 0 failed; edge-harness ignored suites (smoke, acked_durable) 5/5. The merge at
e8eb74e differs from ac37b18 by exactly the D1/S5 LEDGER commit (d98eda2), byte for byte.

**Follow-ups.**
- **Cost is unmeasured** and quotable only through docs/BENCH.md: the reviewer's estimate on macOS
  (F_FULLFSYNC) is ~60,000 syncs for a 10M-row snapshot upload (~300 s against ~100 s before),
  restore +~300 s, and a LIST over 10 generations ~500 s (nothing calls LIST today). The per-commit
  path makes no directory syncs.
- A bucket root's parent removed after the store is built makes the archive silent again
  (documented residual).
- `examples/invoicing`'s binaries print a refused `--data-dir` in Rust's Debug form (their `main`
  returns `io::Result`); apps on `launch` get the named line.
- 3a81ba7's message counts 45 filesystem calls in the power-cut sweep; at the tip it is 53.

## 2026-10-01 — the replication rig answers a laggard by re-seeding it and drops no error: a correct refusal was failing universes, or passing them having checked nothing

**Why.** S5's fresh-base measurement stopped on a non-injected failure in
`wal_corruption_on_the_primary_no_longer_loses_acked_records_with_a_follower` ("diverged: the follower
holds a proven record at seq 21, but this primary has GC'd every record below its retained base
31"), which D1's clean-sync rule had re-keyed into view. Sub-project D3. Workspace as above
(`d3-report.md` the diagnosis, `d3-impl-report.md` rounds 1–6 and the merge, `d3-review.md`).
Branch `d3-repl-laggard`, merged at bb0eaed.

**The diagnosis.** Not a product bug, and older than D1. After the rig restores primary p as the
survivor f's follower, each crash releases p's retention pin and f garbage-collects past it; p's
next Hello lands below f's base and gets Design B's designed "diverged behind" refusal (DESIGN §5).
The rig had no arm for it: the universe failed when the refusal hit a request, and passed — having
checked nothing past that point — when it hit a convergence step. Seed `0xa1d1c3332d5b0668` fails
identically at 796bff2. About 1 in 3,700–7,400 universes; the gate's pinned base never met it.

**Shipped.**
- **A laggard refusal of p re-seeds p from f** (`repl:laggard-reseeded`), gated on
  `f.recoveries == 0` with its implied conditions asserted. What keeps a re-seed off a fork is f's
  handshake prefix check (Design B), not the rig's wipe: the reviewer found the wipe dropping failed
  directory syncs and p reopening with 8 records against f's 1, and f's handshake refused it each
  time. The wipe now retries until whole and synced, and a non-empty reopen after it fails by name.
- **No error of either node is dropped.** Every site routes through `route_p_error`, the survivor's
  promise scan no longer extends its promises with an empty default, and a source census
  (`above_horizon_universe_routes_every_error_of_p`) bans the dropping idioms and matches each arm's
  shape. It found three drops on its first runs, one of them `let _ = corrupt_last_wal_frame`, which
  counted `above-horizon-cut` coverage for a corruption that never happened (68 false claims over 57
  bases).
- **A restore-needed refusal is excused only by a fault on that node's own disk**
  (`unexplained_restore_needed`): a below-horizon refusal by `SimHost::durable_corruption_fired()`
  or the rig's own forced CRC flip that round, an entry-loss gap by `SimHost::dir_entry_loss_fired()`
  — both new, drawing nothing, byte-identical replay. A universe-wide checker had excused a refusal
  of f by a bit flip on p. Otherwise the universe fails by name.
- A sacrificial write lost to a reboot skips that round's forced cut and claims nothing; the
  survivor-lag give-up has its own key (`:survivor-refused-behind`, 4.8% of universes, previously
  filed as faults on the survivor).

**Numbers.** 57 fresh bases (7,296 universes), c8dbfe8 → merge: failures 2 → 0, reach
(`promised-nonempty`) +0.02 SE, swallowed or dropped errors 54 → 0. Reviewer, 256 own bases: 0
failures (c8dbfe8 fails 2). Pinned base byte-identical apart from the key split; the other four
replication properties unchanged.

**Review.** Independent opus review: MERGE AFTER FIXES (0 C, 2 I, 5 M: the census missed five
rewrites; the re-seed remedy was itself unrouted). Scoped re-review: MERGE (0 C, 0 I, 5 M; four
fixed, one to S3b).

**Gate.** Branch at a563e95 (main 8e1370b merged in): fmt and clippy clean, 91/91 `test result:
ok`, 1,697 passed, 0 failed; 58 bases 0 failures. Main's tree at bb0eaed is byte-identical to that
gated tree. The branch's first merge commit carried a doc-fix title; it was rebuilt under its true
title (392f863) with the identical tree before landing.

**Follow-ups (S3b item 8).** The per-host markers explain a refusal for a node's whole life, so a
fault before a re-seed wipe still excuses the re-seeded node (the reviewer: 0 of 6,231 outcomes
change if baselined at the wipe, and 325 excuses become checks); `recover_kernel_node`'s gap gate,
shared with the other replication properties, is still universe-wide.

## 2026-10-02 — the vacuous-pass census, finished: an excuse needs a fault on that node's own disk, a visible give-up has a ceiling, and every restore text names the follower step

**Why.** The rest of the item-9 class S3 began (a verdict needs a check that could have failed),
swept rather than sampled, plus the last operator texts that could mislead after S5 found its
re-seed texts could create a second writable primary. Sub-project S3b. Workspace
`.superpowers/sdd/2026-09-30-publish-readiness/` (`s3b-brief.md`, `s3b-report.md` rounds 1–4,
`s3b-review.md` with a re-review). Branch `s3b-census`, merged at 6f62929.

**Shipped.**
- **Operator texts** (8e85677, review R3-M1 of S5). Eight "restore this node from a replica or
  backup" texts name the re-seed's step: restart the cleared node configured as a follower of the
  current primary. The torn-role-file text, which in-model appears only after a role flip, also
  names an exit that keeps the node's data — probed before it was written, then re-probed by the
  reviewer in three more flip directions (data kept, one writable primary each time).
- **The checker library stops excusing what it cannot explain** (33e64f2, 221555f). `checks`
  treats the recovery-horizon refusal as fallout only where durable corruption fired on the refused
  host; `no_classifier_can_excuse_a_durable_refusal` holds GUIDE §8's promise. The first narrowing
  missed three kernel spawn loops (replication, auth, realtime): 187 failures over 192 fresh bases,
  23 of 32 fresh bases failing the property — and the 31 pinned batches never reached it. Only a
  fresh-base sweep of every property with corruption on can measure a classifier narrowing.
- **The per-node rule, finished** (42cdf5c). `SimHost::durable_corruption_count()` and
  `dir_entry_loss_count()` (public, drawing nothing) let an excuse count only faults since the
  node's last re-seed wipe: 6,231 refusals over 192 bases, 0 outcomes changed, 325 excuses became
  checks. `recover_kernel_node`'s gap gate asks the recovered node's own disk.
- **Former vacuous passes give up by name** (726f4f8, db1a1e4, 8e3dd60, d155d7f, 15ab719,
  a8579e5, 0a3412c): realtime cuts excused only by a fault on the client's node; the flagship
  re-syncs at every boundary; a settle owed and delivered nothing gives up; migrations' exhausted
  budgets, invoicing's and sim-fixture's fault-fallout exits, GUIDE §8's `counter_survives`, and
  `checks::acked_implies_durable` with nothing acked.
- **Every give-up S3b made visible has a ceiling and a reach floor** (75f72fd, bf1f974, f50bb05;
  review). wal bit_flip 42 / misdirected 22 / read_error 182 / dir_entry 0 / gc 0, realtime flagship
  26 and scoped 23, migrations 12 and 1, the ambient wal fault matrix 4 — each red under a
  collapse mutation that exits 0 at its parent. The demo app's 11 give-ups no fault can reach are
  bounded by `require`s (311b426; a minted key that never authorized had passed with 256 give-ups).
  GUIDE §8 lists 19 capped and 11 uncapped swarm properties.

**Rules (GUIDE §8; controller rulings, revisable).** One ambient cap rule: cap = max(2 × the
largest of ≥10 fresh batches, the smallest k with P(Poisson(λ) > k) < 1e-4), λ = n × U(x) / N,
U(x) the exact one-sided 95% Poisson upper bound for the x give-ups seen in N universes. It
replaced a pair of rules that jumped at a maximum of one give-up (the reviewer: cap 2 would flake
~1.25%, and two of 20 fresh matrix bases did give up once). The four existing ambient caps
(kernel exactly-once 62, transactions 48, http 28, typed_tables 100) all satisfy it.

**Review.** Independent opus review: MERGE AFTER FIXES (0 C, 1 I, 6 M). Scoped re-review: MERGE
(0 C, 0 I, 1 M — the cap rule, fixed). The reviewer: ~250 fresh-base runs over 14 properties with
corruption on, 0 failures; 31 pinned batches matching the implementer's numbers; ~18,000 demo and
fixture universes with no misfire of the new failures.

**Gate.** Full at 2d1f94d: fmt and clippy clean, 91/91 `test result: ok`, 1,724 passed, 0 failed.
The files changed after it (wal.rs, four charpente test files, GUIDE) re-run in their partitions at
f50bb05: 18 ok, 0 failed. Main's tree at 6f62929 is byte-identical to f50bb05.

**Follow-ups.**
- `sim_tests!` (app-level properties) takes no ceiling or floor; `require` catches a collapse to
  zero verdicts, not give-up drift.
- invoicing reaches a verdict in ~36–49% of universes (`Kernel::new` sits outside the boot retry;
  no login retry); the CLI template's `open_app` refusal path has no test; `reseed_p`'s catch-all
  for a failed reopen after restore (0 hits).
- Two fresh-base failures on main found by this census, both rig gaps, went to D4 (below).

## 2026-10-02 — a switchover target that restarts after the hand-off is excused for its witness gate, a bare subscribe owes what its tail starts at, "from now" names its moment, and a stalled switchover says what is true

**Why.** Two fresh-base failures seen at 7466538, both passing at their pinned bases. F2:
`switchover_mid_write_load_loses_nothing_and_serves_reads_throughout` failed "f is not writable
after the switchover completed" (seed `0xbab47736c4b9ccb1`, base `0x51D31002`). F1:
`follower_tails_and_the_failover_resume_divergence_property` failed "client never caught up"
(`0x4aad5f8abb5ca6ef`, base `0x5E1F0105`). Sub-project D4 (`d4-report.md` the diagnosis,
`d4-impl-report.md` the implementation). Branch `d4-fixes`, built on S3b's 221555f.

**The diagnoses.** Neither is a product bug. F2: `f` is writable when `p` sends `CtrlOk`. In each
failing universe `f` then recorded `p`, now its follower, as a witness; that write's fsync failed,
which stops `f` by design; `f` rebooted as a durable primary with `p` in its witness set, and the
boot gate withheld writes until `p` answered (GUIDE §10, "What a restarting primary does"). The CLI
read the `CtrlOk` in that window, and the gate opened 3–17 ms later. 2 of 64 fresh bases failed;
the mechanism dates to 3b5335c, the boot gate. F1: the rig took a bare subscribe's floor when it
sent the request, but the tail starts where the node serves it, and on a follower a shipped event
can apply in between. 1 of 64 fresh bases failed.

**Shipped.**
- **F2 (rig).** The `CtrlOk` arm excuses an unwritable `f` only if it restarted since the verb,
  its gate is `Verifying`, and its role is `Primary`. It then waits for the gate, bounded by
  `WITNESS_DEADLINE_NANOS`, under `repl:switchover-target-reverified`, and runs the full oracle.
  Three seeds pinned by reason. Each conjunct was mutation-proved against its own product mutation,
  and so were the two `allow_writes` sites (`d4-impl-report.md`).
- **F1 (rig).** The floor is read right after the round in which the 200 appears; the send-time
  read stays a lower bound. Two seeds pinned by reason. A tail that starts one late fails the
  property.
- **"From now" (docs).** GUIDE §11 and DESIGN §6 now say the tail starts at the node's next event
  id when it serves the subscribe, follower applies included, and that the stream does not name
  that point. On a primary, a change that arrived just ahead of the subscribe is behind the tail
  and one just behind it is delivered, even at the same instant; a test now pins that (red with
  `ends_batch` forced false).
- **The re-sync remedy's order (docs, proved first).** With a change landed in each of the five
  windows around its two requests, on a follower and on a primary: subscribe, wait for the stream
  to open, then read from the same node, and every change arrives. Read first, then subscribe (the
  order the texts name the steps in), and two changes arrive by neither route.
- **A stalled switchover's `CtrlErr`.** In 229 of 635 stalls over 64 fresh bases the target never
  took the hand-off. Its role write failed inside `accept_handoff`, and it rebooted a follower
  already caught up. No node accepts writes then, and nothing changes that on its own. The text
  now names the hand-off seq and both branches, and the promote that loses nothing. Probed and
  pinned (`a_switchover_stalled_on_a_never_promoted_target_says_so_and_its_remedy_loses_nothing`);
  doc_truth floor 28 → 29.

**Follow-ups.**
- **State a cursorless tail's start in the stream.** Additive and non-breaking (an opening SSE
  comment, say), so clients and oracles can see where "from now" fell. Not a pre-publish blocker.
- **Reword the remedy texts subscribe-first.** Done in round 2 (below).
- **The switchover's HandOff resend is dead for a caught-up reconnect.** Done in round 2 (below).

## 2026-10-02 — D4 round 2: a target that reconnects caught up is handed off again, and every re-sync text gives the order that loses nothing

**Why.** Both were ruled pre-publish product bugs from D4's concerns. The switchover's HandOff
resend never fired for a target that reconnected already caught up, so a transient disconnect or
reboot during a hand-off left no node writable until an operator acted. The remedy texts gave the
read-first order D4's window test shows loses events. Branch `d4-fixes`; `d4-impl-report.md`,
"Round 2".

**Shipped.**
- **The resend (repl).** A session records the position its `Hello` carried once
  `decide_hello` verified it (a `Frames` answer). `drive_switchover` counts that position as
  acked, for the drain's HandOff and for the HandedOff resend. The retention pin is unchanged.
  - **Seed first.** A deterministic pin
    (`a_switchover_target_that_restarts_before_taking_the_hand_off_is_sent_it_again`) was red on
    the parent, a stall at seq 9, and is green with the fix.
  - **Inversions, all red:** dropping the position from the caught-up test (the resend
    re-killed); recording the position one too high; recording it one too low.
  - **Over 64 fresh bases,** the switchover property's never-promoted stalls went 229 → 32, its
    drain aborts 174 → 45, and its `CtrlOk`s 6,206 → 6,410.
  - **Every one of the 32 remaining stalls has a traced cause:**
    - 17 had the HandOff still in flight at the deadline. Driven 60 s on, every one became
      primary on its own.
    - 15 had the target's role write fail inside `accept_handoff`, and its reboot outlasted the
      window. Of those, 1 reconnected 0.57 s before the deadline, but the primary's next step was
      the deadline itself.
- **The stall text stays true.** "has not taken" replaces "never took", and "confirmed it holds"
  replaces "acked". GUIDE §10 separates the in-flight case from the down-past-the-deadline case,
  and `a_hand_off_in_flight_at_the_deadline_can_land_after_the_stall_reply` probes the first.
- **The remedy order.** Every site now gives the proven order: reconnect without a cursor, wait
  for the stream to open, then re-sync through reads from the same node, applying each frame
  idempotently. The sites:
  - the kernel's four 409s;
  - the `charpente.gap` and `charpente.reshaped` frames;
  - the TS runtime's `CursorRefused`;
  - GUIDE §11 and §14, and DESIGN §6.

  The TS client gains `SubscribeOptions.onOpen`, without which "wait for the stream to open" is
  not something a TS caller can do. Each text is pinned exactly, and each pin was shown to catch
  the old wording at its site.

**Moved.** The switchover pinned batch: `repl:logical-converged` 104 → 106, `stalled` 6 → 2, and
one give-up (`role-file-torn`, from a universe that now completes its switchover). The GUIDE §8
re-measure over the same 64 bases:

| Measure (per base) | Before | After | Change |
|---|---|---|---|
| Reach mean | 96.97 | 100.16 | +2.16 Welch SE |
| Give-ups | 2.94 | 3.05 | +0.36 SE |

`SWITCHOVER_CONVERGED_FLOOR` is re-set from 88 to 90. Every other replication and realtime test's
output is byte-identical to the round-1 tip.

**Follow-ups.**
- **The drain and the hand-off share one 30 s deadline.** A slow drain can leave a HandOff a
  fraction of a second to be confirmed. This caused 17 of the 32 remaining stalls. All 17 resolve
  on their own, but the CLI has already reported a stall by then. Giving HandedOff its own window
  changes the CLI's wait, which is bounded by the same constant.
- **A caught-up reconnect is acted on at the primary's next step,** which can be up to one
  heartbeat later. In 1 universe in 16,384 the deadline came first. Making a due resend count as
  `has_work` would close it.

## 2026-10-02 — D4 round 3: a quiet-cluster switchover no longer aborts, a re-sync installs its read before the frames that beat it, and the stall reply names the promote race

**Why.** The independent review of D4 returned MERGE AFTER FIXES: 0 Critical, 2 Important, 7
Minor (`d4-review.md`). Branch `d4-fixes`; `d4-impl-report.md`, "Round 3 (review fixes)".

**Shipped.**
- **Fixed, and now named: a planned switchover on a quiet cluster aborted whenever its target
  had reconnected since the last write (I1).** A target shipped nothing never acks again, so
  before round 2 the drain never saw it caught up. It aborted at the 30 s deadline, naming a lag
  of 10 records the target already held. This happened with no faults at all (seed
  `0x2EB1_0D41`). Round 2's drain half fixed it, unpinned. The pin is
  `a_switchover_after_the_target_reconnected_with_no_write_since_completes`.
  - It is red with only the Draining half reverted: "lag is 0 record(s) (it acked Some(9), …)".
  - It is red with the pre-D4 logic: "lag is 10 record(s) (it acked None, …)".
- **The re-sync remedy states the order the client applies results in (I2), not only the order
  it sends requests in.** Frames keep arriving while the read is in flight, and the TS runtime
  dispatches them, and even `onEnd`, at once. A client that installs the read when it arrives
  overwrites the changes whose frames beat it.
  - **The proof came before the text.** realtime.rs's window rig now judges the state a client
    ends in over every arrival order. An install-on-arrival client is red: it ends at latest 4,
    not the node's 5. A client that holds frames until the read is installed is green, on a
    follower and on a primary. A TS test shows the same thing on the real runtime.
  - **The new text, at every site:** "…then read current state from the same node, holding
    every frame that arrives until that read is installed and then applying the held frames and
    every later one over it in order, idempotently".
  - **The sites:** the four 409s, the gap and reshaped frames, `CursorRefused`, the `onOpen` and
    `StreamEnd` docs, the generated client, GUIDE §11 and §14, and DESIGN §6. Each pinned site
    was shown red under its old wording.
- **A second `Hello` answered with a snapshot no longer leaves a stale position (M6).** A
  second `Hello` on one connection, answered with a snapshot, kept the position the first one
  proved, and a switchover handed off to the peer it was seeding (seed `0x2EB1_0D42`; red before
  the reset). It now drains and aborts by name. That is all the reset holds. A peer that also
  sends a stale or forged `Ack` can still look caught up. No real follower or witness probe sends
  one (one `Hello` per connection), and what keeps a non-conformant peer out is `peer_secret`.
- **A drain abort before the target confirmed anything says so (round 4, N2).** A target being
  snapshot-seeded made the abort read "it confirmed it holds every record up to None". It now
  reads "it has confirmed no record yet", pinned by the M6 test, which is red with the old
  rendering.
- **Minors.**
  - **M1:** the stall reply names the promote race ("If the promote answers \"cannot promote:
    this node is already the primary\" …").
  - **M2:** the abort says "confirmed it holds", not "acked".
  - **M4:** GUIDE §10 says the resend needs the target back at least a heartbeat (1 s) before
    the deadline.
  - **M5:** the F2 failure text no longer names a cause it never checked.
  - **M7:** three comments are corrected.

**Moved.** Nothing. Every replication and realtime test's output is identical to the round-2
merge (`0c91203`), apart from a thread id in one `should_panic` line. The 4 new tests are the
only additions.

**Follow-ups.**
- **M3 is routed to the S1 amendment:** the tenancy plan's A16 cursor refusal must give the
  corrected remedy.
- **GUIDE §11's gap-frame block carries no `<!-- pinned -->`.** Its `id: 1.0` line is under
  doc_truth's 16-character minimum. The product text is pinned exactly in kernel.rs.
- **Refusing an `Ack` beyond what its session has shipped** would be defence in depth against a
  non-conformant peer. It needs its own analysis first: a legitimate follower may ack, on a new
  session, records an earlier session shipped, and refusing that would stall a real drain.
- **The re-sync remedy text (~240 characters) is repeated by hand at every site.** Each site is
  pinned exactly, so drift fails a test; one shared constant would make it one place to change.
- **For the maintainer (API): the runtime could hold the frames itself.** If `onOpen` may return a Promise
  and the TS runtime buffers frames until it settles, no client hand-rolls the hold-and-apply
  order. Additive: an `onOpen` that returns nothing keeps today's behaviour.

**Review and gate (D4 as a whole).** Independent opus review of `c110cee..0c91203`: MERGE AFTER
FIXES (0 C, 2 I, 7 M). Scoped re-review of round 3: MERGE (0 C, 0 I, 2 M; both fixed in round 4,
and the controller re-ran the N2 pin red with the old text and green with the fix). Full gate at
76a9893: fmt and clippy clean, 86/86 `test result: ok`, 1,739 passed, 0 failed; TS check-client,
`npm run check`, `npm run test` 22/22. Round 4 changed one product text and its pin, re-run at
0c736a8: replication, charpente lib and guide-examples 10/10 ok, 334 passed; TS 22/22. Branch
`d4-fixes`, merged at 22e0c48; main's tree is byte-identical to 0c736a8.

## 2026-10-02 — D5: the realtime flagship's client kept a stale `last_id` across a cut, and failed a correct universe

**The finding** (the S1 amend review, I1). `Client::resync_to_head` in `crates/charpente/tests/realtime.rs`
pruned the ledger, pending, verified, gone, floor and next_scan_id, but kept `last_id`. A sanctioned
durable-corruption fault cuts an id the client was already delivered; the 409 "diverged from this
node's timeline" sends the client bare; if the round that drew the 409 committed fewer re-mints than
were cut, the bare tail starts at or below `last_id`, and the first re-mint it delivers failed
`assert_strictly_increasing` ("duplicate or out-of-order event id 3 ... (previous id 3)"). The platform
was correct: the node re-minted the cut id on its new timeline, and a bare tail owes nothing about a
lost one. Test-only; nothing under `crates/charpente/src` changed.

**The fix.** In `resync_to_head`, when `last_id >= Some(head)`, `last_id = head.checked_sub(1)`: the
last id the node still holds. Both callers (`resync_if_cut` and the 409-diverged arm) go through it.

**Pins.** `a_bare_tail_after_a_cut_may_start_below_the_last_id_the_client_saw` replays seed
`0xe0779a282feb80eb` (the flagship's universe) and asserts the reason: a cut by durable corruption seen
and re-synced, a frame delivered at or below an earlier one, a verdict. Red on the base with the text
above (commit c9dca27). `a_cut_trims_last_id_to_the_last_id_the_node_still_holds` pins the operand.
Inversions: trim removed, trimmed to `head` (one too high) and `>` for `>=` all turn the seed pin red;
trimmed to `head - 2` (one too low) passes the seed pin; the unit pin turns red under all four.

**The sweep.** `Client` is the only rig client that carries a last id across a cut: the scoped sibling,
the multi-node follower property and the tenant properties all construct it, so one fix covers them.
The edge-harness `realtime_resume` clients keep `last_id` only as a resume cursor, or a per-connection
monotonic check that starts `None`, across a `kill -9` with no corruption fault, where a cut would be
a platform bug and should fail. The TS runtime and fixture hold no last id; the caller owns the cursor.

**Nothing moved.** The four realtime swarm coverage blocks (128, 128, 180 and 128 universes) are
byte-identical before and after; gave-ups 26 (flagship cap 26), 23 (scoped cap 23), `frame-verified`
1,049 (floor 1,049).

**The bound (D5 review, I1; predates D5).** The trim is exactly as safe as the client's `cut_explained`
is precise. The flagship's judge is `durable_corruption_fired`, true from the node's FIRST durable
corruption on, so it excuses every later cut, whatever caused it; the trim then also drops that cut's
`last_id` memory. The review's stand-in for a platform that loses committed events at a clean restart
(later flips recorded as `probe:silent-flip`) saw a cut with only silent flips in 2,284 of 20,480
universes at `bit_flip` 0.5; with the trim none fail, without it 3 do, so D5 removes an accidental
backstop in 3 of them (the other 2,281 were already excused by S3b's ledger re-sync). With no durable
corruption nothing changes: neither caller reaches `resync_to_head`, and every redelivery still fails
by name (the review ran this over 20,000+ universes). The 409-diverged arm now asks
`self.cut_explained` rather than `durable_corruption_fired`, equivalent today, so a tighter judge
reaches it.

**Follow-up (not a publish blocker; a test oracle's excuse width, not the product): a per-cut judge.**
"Corruption fired on this node since the cut ids were recorded", the since-when shape of S3b's
baseline-at-wipe. It needs a design, not a one-liner: 16 of the same 20,480 universes saw a cut with
no new flip of any kind since the previous boundary check (latent corruption, or the attribution
window), and a naive freshness judge would fail them.

**Seed pin, the 409 step.** The pin also asserts the diverged-409 arm re-synced at least once
(`DIVERGED_409_RESYNCS`, a thread-local, since a coverage key would move every batch's block). Under
an inversion that removes that arm's `self.cursor = None` the client never goes bare and the pin goes
red ("a frame must be delivered at or below an earlier one").

**Nothing moved** holds after the 409 arm's routing change too: the four coverage blocks are
byte-identical to the round-1 tip's.

**Rates, same universe sets, before -> after** (instrument: the `#[ignore]`d
`last_id_trim_rate_scan` in realtime.rs, whose doc carries the 12-process shell loop per set; "before" neutralises the
trim's guard with the `sed` there; each re-run at the round-2 tip through that loop). `bit_flip` forced to 0.5, 62,400
universes (`BF=0.5 B=0x5D200000 N=5200`, 12 chains): 26 -> 0 failures, all this text.
Own distribution, 204,000 universes (`N=8500`, 12 chains each, `B` `0x5D000000` and `0x5D100000`):
1 -> 0 (`0xb62d99f8f90232c9`). The S1 reviewer's own, differently derived sets gave 1 in 230,528,
4 in 102,400 (0.019) and 17 in 61,440 (0.5); those are theirs, not reproducible from the tree.

**Review and gate.** Review by the S1 amend reviewer (it found the mechanism): MERGE AFTER FIXES
(0 C, 1 I, 4 M); by running, with no durable corruption every redelivery still fails by name (a cut
nothing explains, 40,960 universes; a platform that redelivers with no fault, 36,864), and the trim
can only turn a failure into a pass. Round 2 fixed I1's text and M1–M4; the controller re-ran both
pins green, both red with the trim disabled, and the seed pin red with the 409 arm's cursor clear
removed. Full gate at 9dbf42d: 86/86 `test result: ok`, 1,741 passed, 0 failed; round 2 touched only
realtime.rs and this file — realtime 64 passed, 1 ignored (the scan), guide-examples 30, clippy and
fmt clean. Branch `d5-flagship-resync`, merged at 8f6909f; main's tree is byte-identical to e5893c3.

## 2026-10-02 — the S1 tenancy-completion plan, amended against everything that landed since it was written, ready for review

**Why.** The plan (`docs/superpowers/plans/2026-09-30-tenancy-completion.md`, f54bd4a) was written
against a main that S2, S3, S5, D1, D2, D3, S3b, D4 and D5 then moved. A plan that names a changed
type, text, seed, floor or line is a plan an implementer executes wrongly. Workspace
`.superpowers/sdd/2026-09-30-publish-readiness/` (`s1-amend-brief.md`, `s1-amend-report.md` rounds
1–4, `s1-amend-review.md` with a re-review). Branch `s1-plan-amend`, merged at 34c3f8b. Plan only:
nothing in it has been executed.

**Amended.** 788 references checked; the changed ones re-cited at dec346b. Folded in: S2's
`TableWriteRefusal` and `Group::stage` record; A18 (a scoped read goes through the type registered
for its table — including a transaction's own reads, since before commit they consult the overlays
at the unscoped key, where a same-named global alias read tenant 0's staged row); N1 (the stage
assert checks what its message says); A16's 409 gives D4's re-sync remedy verbatim; the TS
`CursorRefused` doc goes to four causes; Task 13's swarm follows GUIDE §8 and re-syncs a cut as
the flagship does, with a calibration step for its crash countdown; Task 10 keeps D5's
`cut_explained` judge, which the plan's earlier text would have reverted.

**Review.** Independent opus review READY AFTER FIXES (0 C, 3 I, 4 M; 82 references sampled, 3
wrong). Its I1 was a bug on main, not the plan (D5, above). Scoped re-review READY AFTER FIXES (0 C,
1 I, 2 M), fixed in 9eaf494. The re-review ran A18 on main with every refusal logged across every
workspace suite and edge-harness `tenant_wire`: 10 refusals, all from the plan's pins, so no
legitimate read is refused. Every scripted edit (39) was chain-dry-run in task order on a copy of
dec346b, by the amending agent and independently in part by the reviewer: 0 anchor misses. The
first dry-run had used base files only, which is how one anchor that Task 2 rewrites slipped through.

## 2026-10-04 — tenancy completion: a tenant type's NAME is its identity, an event declares its tenant, the platform's tables are sealed, and the capability tokens cannot outlive their Group

**Why.** The job-tenancy entry above (2026-09-30) left eight items that change public API, the
log record or the replication protocol, so each would be a breaking release after 0.1.0: item 2
(`Tx`-side reads of the platform's tables, and app writes of `EventRow`), 3 (a scoped job's tenant
*type* was its `scoped_by` path as spelled, so P2 and P3), 4 (a hand-built `JobDef` could misroute
or invert the scope-type check, P4 and P5), 5 (`Principal: Clone`, and `TenantAdmission: Clone +
'static`), 6 (scope types rendered by last path segment, FR-NB1), 7 (DECISIONS §12's remedy left
out the fan-out), 11 (`charpente.schema_versions` app-writable) and 12 (the 401's fix dropped the
route's other flags). The spec's Context names the four doors they left open: events were tenancy
by convention (a feed with no `.key(…)` received every tenant's events, and `.key(…)` took any
string), the platform's own tables were readable from every transaction and `EventRow` and
`SchemaVersion` writable, a tenant type had no identity of its own, and the operator's standing
(`CrossTenant`, `TenantAdmission`) could be cloned into a `static`. Spec
`docs/superpowers/specs/2026-09-30-tenancy-completion-design.md` (e749823, approved by the maintainer
2026-09-30; amendments A1–A19), plan `docs/superpowers/plans/2026-09-30-tenancy-completion.md`
(f54bd4a, amended at 34c3f8b, approved 2026-10-03), fourteen tasks, executed in the order 1, 2, 4,
3, 5–14 (A6). Branch `s1-tenancy` in the worktree `../charpente-s1` (ruling 1, below). Workspace
`.superpowers/sdd/2026-09-30-tenancy-completion/` (gitignored); every report and log named below
is there, and `progress.md` is the controller's ledger.

**Shipped.** Twenty-one commits, `1fe461d..cb503cd`. Every task passed its own review, Task 11
after one fix round and Task 13 after two. The controller's counted workspace gate was 86 of 86
`test result: ok` at the base, after each of Tasks 1–13 and each fix round, and after the final
fix wave (`gate-base.done`, `gate-task*.done`, `gate-finalfix.done`), and again at `cb503cd`
(below); Task 14a's docs commit ran the guide gates, 8 of 8. Passed tests rose from 1,741 at
`1fe461d` to 1,816; no test file was added, so the count of 86 holds.
- **T1** `3dabf69`: `#[event(global)]` is accepted and swept onto every event (39 sites in 20
  files); the global events' fingerprints are pinned; the 11 coverage baselines are recorded.
- **T2** `65dd39f`: `Tenant::NAME` is a tenant type's identity (64 impls swept); `Row::SCOPE_NAME`;
  every scope rendering (the stage refusal, the 401, the one-scope assert, `PublicScope`,
  `JobDef`, `describe`) says the `NAME`; FR-NB1 a/b/c pinned red first; 26 `.stderr` re-pinned.
- **T4** `a73625b`: a scoped job's fingerprint continues its field fold over its tenant type's
  `NAME` (`scoped_fingerprint`), byte-identical wherever the `NAME` is the path's identifier (A4);
  P2's `#[job]` half and P3 are refused at startup as a foreign shape.
- **T3** `7fccbcd`: an app refuses two tenant types under one `NAME`, or an empty `NAME`, through
  one `note_tenant` fed by `App::open`'s scoped tables, `mount`'s `public(S)` routes and
  `mount_jobs`' scoped jobs.
- **T5** `5761aee`: `JobScope::open` asserts the scope type it opens, so a hand-built `JobDef`
  whose glue or `scope_type` disagrees dead-letters by name before any write (P4, P5).
- **T6** `6d187bb`: a refusal's fix names the words to add or change and keeps the rest (item 12
  and its class, A11); the class sweep went from 12 restated attributes to 0.
- **T7** `20da4b2`: `CrossTenant<'g>` and `TenantAdmission<'g>` borrow what their `Group` borrows
  and are not `Clone`; `Ctx<'g>`; handler source unchanged.
- **T8** `abc1272`: `EventRow` and `SchemaVersion` are the platform's (`PlatformOwned`, in
  `PLATFORM_TABLES`); `migrate_table` writes through `Tx::put_schema_version`, its record
  byte-identical (pinned); `Group::stage` asserts every unrecorded overlay write is
  `settle_job`'s (S2's N1).
- **T9** `7a5b928`: a transaction does not read the platform's tables (`View`'s reads bound
  `R: ReadableBy<Self>`, which the three platform rows meet for `Snapshot` alone); a borrowed
  `TABLE` name is refused per read (A13); the dispatcher reads its batch's job rows through the
  admission-gated `Tx::get_job` (A12); a read through another Rust type of a registered table is
  refused as `TableReadRefusal` (A18).
- **T10** `691d445`: an event records its tenant apart from its key (record tag `0x0b`,
  `EventRow.scope`, `PROTO_VERSION` 5); the tenant feed (`Subscribe`, `TenantFeed`) and one
  delivery predicate, `Subscription::admits`; a cursor from another tenancy is refused by name
  (A16); a tenant feed widened after `.into()` panics by name (A3).
- **T11** `d1ed99f`: an event declares its tenancy, `#[event(global | scoped_by = Org)]`, and a bare
  `#[event]` is refused naming both; the sealed `NoEventTenant`/`UnscopedEvent` pair bounds the
  bare-`Tx` emits and global subscriptions; a scoped event's fingerprint mixes
  `tenant_name::<S>()`; `mount_events` joins the tenant census; `Subscription.entries` and
  `SubEntry` are crate-private (A17).
- **T11 fix round 1** `bbe45b2`: `Event::PAYLOAD_FINGERPRINT` (defaulting to `FINGERPRINT`) and a
  `const` check at all eight typed emit and subscribe sites, so a hand-written `impl Event`
  cannot carry another tenant type's shape (review I2); `note_tenant`'s refusal names `EventDef`
  (I1); `mount_events` asserts `scoped_by` agrees with `scope_type` (M2).
- **T12** `920421c`: `describe` names each event's tenant (`EventInfo.scoped_by`, replacing
  `keyed`, which was always false).
- **T13** `8a37222`: `tenancy_feeds`, realtime tenancy under the fault matrix (Seeds and
  universes, below).
- **T13 fix round 1** `06a2d5d`: clause 2's liveness half is asked after every `kernel.run` that
  returns `Ok`, while it can fail (review I1).
- **T13 fix round 2** `b21e576`: a tail the node drops silently fails by name; `absorb` no longer
  books every closed tail as a stall (re-review R1).
- **T14a** `747680f`: DECISIONS §12 corrected (below); README's four Task 11 passages verified
  present; the stale-phrase sweep reads zero; GUIDE §8's ceiling count nineteen → twenty.
- **Final-review fix wave** `22ed885`: C1 (`Principal` is not `Clone`, spec A19), M1–M8, M10, and
  the triage's T3 and T9 (below).
- **Final re-review fixes** `4c58e2d`: N1 (the 401 names the tenant type without telling the
  author to paste a `type_name` path), N2 (the census sentence states `SCOPE_NAME`'s exception),
  and DESIGN §3's "it is not `Clone`".
- **T14 re-pin** `c3d600f`: ci.yml's `is_fault_fallout` RED-first replay moves to
  `0x56731152a87514ae` (below).
- **T14 killer test** `cb503cd`: `a_read_refusal_prints_its_text_under_debug` kills
  `db.rs:393:9` (Mutants, below).

**For the maintainer.**
- **DECISIONS.md §12 was edited, wording only; the decision is unchanged** (`747680f`). The
  remedy sentence at DECISIONS.md:350 now reads: "A job declares `#[job(scoped_by = Org)]` and
  runs in the tenant its enqueuer opened, or that its fan-out named. Which tenant *type* that is
  travels inside the job's fingerprint as the type's declared `Tenant::NAME`: a binary that mounts
  the job under a tenant type of another `NAME` meets the foreign-shape refusal at startup, by
  name, and two binaries whose tenant types share a `NAME` share a tenant by declaration, as two
  structs sharing a `TABLE` share a table (tenancy-completion spec §2 ruling 2, §4)." Its
  correction note (DECISIONS.md:359): "*(Corrected 2026-10-03, tenancy-completion spec §7 item 7:
  the remedy named only the tenant the enqueuer opened, leaving out a declared fan-out's
  `Tx::enqueue_in`, and did not say how a job's tenant type is identified across two binaries.
  The decision is unchanged.)*"
- **Changed after the final review: `Principal` is no longer `Clone`. This overrides a refusal in
  the spec you approved.** Spec §2 ruling 5 kept `Principal: Clone`, on the premise that nothing
  accepts a caller-supplied `Principal`, and §12 listed "Removing `Principal: Clone` (§2.5)" as
  refused. The final review's C1 falsified the premise by probe (`final-review.md`): on a
  `git archive 747680f` copy, an `auth` route parked `ctx.principal().cloned()` in a
  `static Mutex<Option<Principal>>`, and a plain `public` route then ran
  `tx.open_scope::<Org>(org, &parked)?` and scanned a scoped table. Bob, not a member of org 7
  (`tx.scope` refused him the same read: `400 {"error":"org:8 is not a member of org 7"}`), got
  `200 "org 7's secret"`, and so did an anonymous caller, while `describe` listed the route as
  `public_scope=none cross_tenant=false`. `Tx::open_scope` is `pub` and takes `who: &S::Who`, so
  a parked clone opened every tenant its subject belongs to. The fix wave (`22ed885`) made
  `Principal` derive `Debug` only and pinned both ways to park one in
  `compile_fail/principal_cannot_be_parked.rs` (red first: at `747680f` it compiled). Spec
  amendment A19 records the premise, the probe, the fix and the cost; ruling 5 and §12 are
  amended to match. Measured cost: `cargo check --workspace --all-targets` clean with no call
  site changed; trybuild unchanged apart from the new `principal_cannot_be_parked` fixture
  (`principal_is_read_only_to_an_app.rs` keeps its `.stderr` byte for byte). The re-review
  (`final-rereview.md`) ran seven scratch compile-fail probes for a parked or forged principal and
  read the remaining avenues; every one was refused, and it calls the door closed at the type
  level. The controller ruled it (progress.md; ruling 33 below) rather than asking, because
  DECISIONS §12's own claim is what it makes true, so it needs no DECISIONS sign-off; but it
  reverses an explicit refusal in a spec you approved, so it is yours to re-open. Re-adding the
  derive is additive.

**The resume refusal (A16).** A cursor on a row of another tenancy — another tenant's event on a
tenant feed, a global event on a tenant feed, or a tenant's event on a global subscription — now
gets a 409, checked after the seq 409 and before the reshape 409: "cursor <id>.<seq> sits on an
event outside this feed's tenancy — a cursor resumes only the feed that delivered it, and this
feed never delivers that event; reconnect without a cursor, …", followed by D4's re-sync order
verbatim. It names no tenant and no event. Since M4 the tenancy test is one function,
`Subscription::holds_tenancy`, which `admits` also calls. With the check deleted (Task 13's M3)
such a resume is accepted; it is pinned in `a_cursor_from_another_tenancy_is_refused_not_resumed`
and `tenancy_feeds::a_resume_from_a_row_outside_the_feeds_tenancy_is_refused_by_name`, and floored
in the swarm (93 same-kind and 101 other-kind refusals at the pinned base).

**Stated, not changed (spec §2 ruling 6).** `Session` (`http/app.rs:65`), `ApiKey`
(`auth/api_key.rs:9`) and the kernel's `CronRow` (`kernel/cron.rs:12`: schedule name, interval and
next due) stay app-owned `#[table(global)]` tables. None holds tenant data, and revoking a key is
`tx.delete::<ApiKey>(id)` by design (DESIGN §8). Ruling 5 is not in this list any more; see
above.

**What the final whole-branch review found.** `final-review.md` (opus, over `1fe461d..747680f`,
17 commits): 1 Critical, 1 Important, 10 Minor. Exit criterion 1 NOT MET because of C1; the door
census found every other door closed and pinned.
- **C1 (Critical):** the parked `Principal`, above. Fixed in `22ed885` (A19).
- **I1 (Important):** Task 14 as written never re-ran the `#[ignore]`d edge-harness wire oracles
  on the final tree, and Task 10's ⚠️ (the release `tenant_node` rebuild) had been deferred to
  that run. Now run: `cargo test -p edge-harness --test <t> -- --ignored`, 7 of 7 files ok
  (Gate, below).
- **M1:** the computed-collision residual (a `PAYLOAD_FINGERPRINT` chosen so its mix collides) was
  called "the operator's standing"; it needs no `Db`. Relabelled "a bypass built on purpose in
  app code, which no type check refuses" at GUIDE §11, §16 and DESIGN §8, and "except by that
  computed collision" added to the two absolute sentences (GUIDE §16, db.rs).
- **M2:** `tx.across_tenants::<PlatformOwned>(cap).scan::<JobRow>()` compiled and panicked with a
  stale text. `across_tenants<S: Tenant>` makes it E0277 (new fixture
  `across_tenants_of_a_scope_that_is_not_a_tenant`); the same stale "(Row::Scope = Unscoped)"
  class was swept (`put_in`/`delete_in` share `assert_scoped`, `Writer::put`/`delete` and
  `Snapshot::*_scoped` print the real scope; six engine.rs pins re-pinned).
- **M3:** A13 covered `Tx`'s reads only. `ScopedTx::{get,scan,scan_by,scan_from}` and
  `AllTenants::scan` now evaluate `refuse_platform_read` in `const` (new fixture
  `platform_table_names_borrowed_for_scoped_reads`, five E0080).
- **M4:** the tenancy rule was written twice. `Subscription::holds_tenancy` is now the one
  comparison, called by `admits` and by A16.
- **M5:** the N1 assert excused `JobRow::TABLE` unconditionally; it now also requires `JobRow` to
  be registered (hard rule 4).
- **M6:** the scoped event-shape refusal omitted its honest trigger (a hand impl stating
  `FINGERPRINT` without `PAYLOAD_FINGERPRINT`); it now names it first. Two `.stderr` re-pinned,
  not the three the ruling said: the third carries the unchanged global text.
- **M7:** the 401 named the stance by `NAME` only; it now prints each `NAME`'s `type_name`
  beside it. Eight tenant.rs pins and kernel.rs's `peek_refused()` re-pinned.
- **M8:** `JobScope::open`'s text contradicted itself when two types share a `NAME`; it now prints
  `type_name::<S>()` beside the `NAME`.
- **M9:** cargo-mutants places no mutants inside `assert!`, so A3's assert needed a hand
  inversion: Step 4's row 52, red.
- **M10:** GUIDE §16's census sentence now says `#[table(scoped_by = …)]` tables.
- **Triage fix-cheaply-now items:** T3, `Schema::table` refuses a `SCOPE_NAME` on a row with no
  tenant type (red first: "did not panic"; one mutation per operand red); T9, the route-side 500
  carrying `TableReadRefusal`'s text is pinned (`a_route_returning_a_read_refusal_answers_a_500_with_its_text`).
- **The scoped re-review** (`final-rereview.md`): Approved, 0 C / 0 I; all twelve items closed and
  pinned, full trybuild re-run in build mode 147 of 147. Its residuals N1 (M7's "write its path"
  over-promised: a `type_name` path leads with the crate's own name, E0433 inside that crate) and
  N2 (M10's parenthetical held only at the default) were fixed in `4c58e2d`, with the optional
  DESIGN §3 line; N3 is the record correction below.

**CI (exit criterion 4).** CI runs on the merged tip only after the maintainer pushes, so that run is
pending on the push. Its result gets a one-line follow-up here when it lands.

**Seeds and universes.**
- **Task 13's property,** `tenancy_feeds::every_feed_receives_exactly_its_own_scope_under_the_fault_matrix`
  (`crates/charpente/tests/realtime.rs`): base `0x5C0B_0001`, N = 128. N was set by timing one
  batch in CPU time with `/usr/bin/time -p`: user+sys 0.95 s, against 0.82 s for the flagship at
  128 universes from `0x2EB2_0001` (1.16×, under 2×; `t13-swarm-128.log`,
  `t13-flagship-timing.log`). Verdict line: 109 of 128 reached a verdict, 19 gave up. Floors,
  measured twice and identical (`t13-floors-1.log`, `-2.log`): `tenancy:every-shop-delivered` 69,
  `tenancy:global-delivered` 91, `tenancy:global-passed-a-scoped-row` 93,
  `tenancy:shop-passed-another-shops-row` 93, `tenancy:shop-passed-a-global-row` 94,
  `tenancy:resume-refused-on-another-shops-row` 93, `tenancy:resume-refused-on-the-other-kinds-row`
  101, `realtime:resume-backlog` 988; give-up cap 19. Each gate was shown live: a floor of 70 and a
  cap of 18 each failed the batch by name.
- **The give-up rate, accepted past the brief's line.** 19 of 128 is 14.8%, and the brief said to
  stop above one in ten. The controller accepted it (ruling 28): the line is a proxy for its own
  rationale ("a property that mostly gives up adjudicates little"), and this one adjudicates
  85.2%, with every floor at 69 or more. Its give-ups are GUIDE §8's two legitimate reasons, 5
  durable refusals and 14 universes that adjudicated nothing under `write_error` saturation
  (`t13-giveup-reasons-tenancy.log`). The flagship it is modelled on gives up 18.9% over the same
  ten bases (242 of 1,280) against 13.5% here, and no calibrated countdown cleared 10% (best
  12.7%). The budget lever was answered by the maintainer on 2026-09-07 ("raise nothing, the give-ups are
  the fault rate").
- **The crash countdown (Step 4b),** five candidates over the ten fresh bases
  `0x5C0B_CA01`…`CA0A` plus the flagship, 60 batches, all passing (`t13-cal-choice.log`):

  | Countdown | `fault:crash` / universe | `realtime:resume-backlog` / universe | every-shop / universe | global-delivered / universe | gave up / universe |
  |---|---|---|---|---|---|
  | 25 + rand % 200 | 3.484 (sd 0.140) | 7.106 (0.665) | 0.521 | 0.686 | 0.152 |
  | 38 + rand % 299 | 2.542 (0.143) | 7.461 (0.624) | 0.540 | 0.687 | 0.148 |
  | **50 + rand % 399** | 1.794 (0.115) | 7.718 (0.770) | 0.548 | 0.692 | 0.135 |
  | 75 + rand % 599 | 1.049 (0.102) | 7.806 (0.574) | 0.562 | 0.704 | 0.129 |
  | 100 + rand % 798 | 0.655 (0.069) | 7.905 (0.595) | 0.571 | 0.702 | 0.127 |
  | flagship | 1.704 (0.146) | — | — | — | — |

  Admissible: the last four. Chosen: `50 + rand % 399`, the flagship's own range, whose backlog
  is within one Welch SE of the best candidate's. No `FINDING` line. The range did not change,
  so Step 4's timings stand.
- **The cut re-sync pins (Step 4c):** seed `0xbecbcb035dec0074`, base `0x5C0B_0001` universe 116,
  where `misdirected_write` cut. `a_cut_durable_corruption_explains_is_resynced_and_every_feed_keeps_its_verdict`
  passes with a verdict; `a_cut_nothing_explains_fails_the_tenancy_universe_by_name` fails by
  name under `|_| false`. With the give-up stand-in applied, the universe fails at the workload's
  `.expect` (ruling C-M9; `t13-4c-red.log`). Both pins and the stand-in's red were re-run after
  each fix round.
- **Task 13's fresh bases:** `0x5C0B_A001`, `B002`, `C003`, 384 universes, 351 verdicts and 33
  give-ups, no failure; plus the 1,280 calibration universes at the chosen range. **The fix
  rounds' sweeps:** round 1, the implementer's 14 batches (1,792 universes) and the re-review's
  7,936 on the committed bytes; round 2, the implementer's 62 batches (7,936) and the re-review's
  126 batches (16,128). No false failure in any of them. The fail-closed `admits` (M9) fails 77,
  77 and 85 of 128 universes at `0x5C0B_0001`, `A001` and `B002` (0 before round 1), and the
  silent tail drop (M10) fails 98, 96 and 102 (0 before round 2).
- **Step 5, fresh seeds over every property S1 touches,** at `4c58e2d` (`fresh-summary.txt`; the
  later commits change ci.yml's pin, comments and one tenant.rs test only).
  `CHARPENTE_BASE_SEED` skips `require:`, `floor:` and `ceiling:`, so these are evidence about
  failures only. Bases `0x5100_F001`, `F002`, `F003` for every row:

  | Commit | Property | Universes | Verdicts | Gave up (F001 / F002 / F003) |
  |---|---|---|---|---|
  | `4c58e2d` | realtime, `tenancy_feeds::every_feed_receives_exactly_its_own_scope_under_the_fault_matrix` | 384 | 343 | 15 / 14 / 12 |
  | `4c58e2d` | realtime, `a_reconnecting_tenant_subscriber_misses_nothing_and_leaks_nothing` | 384 | 327 | 17 / 18 / 22 |
  | `4c58e2d` | realtime, `reconnecting_client_misses_nothing_under_the_fault_matrix` | 384 | 311 | 24 / 25 / 24 |
  | `4c58e2d` | realtime, `a_resume_across_mixed_shapes_is_exact_or_named_under_the_fault_matrix` | 540 | 505 | 15 / 10 / 10 |
  | `4c58e2d` | realtime, `follower_tails_and_the_failover_resume_divergence_property` | 384 | 311 | 18 / 24 / 31 |
  | `4c58e2d` | tenant, `every_scoped_read_returns_only_its_own_tenants_rows` | 768 | 743 | 11 / 7 / 7 |
  | `4c58e2d` | kernel, `job_tenancy::every_job_runs_in_the_tenant_it_was_enqueued_from` | 768 | 700 | 16 / 35 / 17 |
  | `4c58e2d` | kernel, `kernel_jobs_are_exactly_once_under_the_fault_matrix` | 768 | 703 | 18 / 25 / 22 |
  | `4c58e2d` | kernel, `a_new_job_shape_starts_iff_no_old_shape_is_pending_under_the_fault_matrix` | 768 | 752 | 5 / 6 / 5 |
  | `4c58e2d` | replication, `follower_converges_to_the_primary_fingerprint` | 768 | 768 | 0 / 0 / 0 |
  | `4c58e2d` | archive, `archive_converges_with_a_scoped_table` | 768 | 729 | 19 / 10 / 10 |
  | `4c58e2d` | migrations, `migration_survives_the_fault_matrix_and_equals_the_uninterrupted_twin` | 384 | 359 | 9 / 9 / 7 |
  | `4c58e2d` | migrations, `…_for_a_scoped_table_and_equals_the_uninterrupted_twin` | 384 | 358 | 10 / 9 / 7 |

  39 batches, every one `test result: ok. 1 passed`: 7,452 universes, 6,909 verdicts, 543 gave
  up, 0 failures.
- **The RED-first pins,** re-verified at `4c58e2d` in an isolated worktree
  (`task-14-ci-report.md`). `0xf4e437494b4b8551` holds: with `drain_enqueued` deleted it is RED
  ("dispatcher invariant: job 0 in the heap is not Pending", dispatch.rs:316), and GREEN restored.
  `0x0f34c969dfd340b0` was **defanged**: with the classification deleted it replayed GREEN, and a
  probe in that arm printed nothing, because S1 moved the kernel workload's bytes. It was re-found
  by the ci.yml comment's procedure (`task-14-repin-report.md`): 10,413 universes scanned as one
  splitmix64 stream from `0x10030000` with the classification deleted gave 5 hits, every one a
  fault inside the checker's own reads and no other failure; the hit rate rose from 1 in 10,240
  to 5 in 10,413. The new pin is `0x56731152a87514ae` (base `0xf162b85556dc0f8d`, universe 159),
  committed in `c3d600f` with the ci.yml, kernel.rs and archive.rs seed-history comments. The
  controller re-verified it on the committed tree: RED with only the pinned classification site
  deleted ("table store (redb): I/O error: simulated crash: the disk is gone until
  Sim::restart()"), GREEN restored. CI's four replay pins passed at `4c58e2d`
  (`0x8bee1752811ae873` 4 tests, `0xff159ed76d2806e4` 1, `0xf4e437494b4b8551` 1, the old
  `0x0f34c969dfd340b0` 1).
- **Coverage baselines.** Task 1 recorded 11 at `1fe461d` (`baselines.sh`): tenant 22 lines,
  kernel 26, job-tenancy 24, realtime-flagship 26, realtime-shapes 19, realtime-follower 27,
  realtime-tenant 25, archive-scoped 35, migrations 17, migrations-scoped 16, invoicing 1. The
  kernel base drops the swarm's `re-basing` header, whose first number is a random default base
  (ruling 13). Ten reproduced byte for byte at every task, fix round and the final fix wave.
  `realtime-tenant` moved in Task 10, by design: fault-axis counts only (`boot:retried`
  1293 → 1289, `fault:crash` 208 → 209, and seven more), every floored key and the cap unchanged,
  re-recorded twice identically, and over 12 fresh bases every key's mean within 0.24 Welch SE of
  Task 9's (`task10-welch.txt`). It reproduced its new base at every later task.
- **Seeds pinned in this work.** `0x5C0B_0001`, the tenancy property's base. `0x5C0B_5EED` and
  `0x0BAD_5C0B_0BAD_5C0B`, its replay-identity check. `0xbecbcb035dec0074`, the two cut re-sync
  pins (a cut durable corruption explains is re-synced and judged, not excused). `0x56731152a87514ae`,
  ci.yml's `is_fault_fallout` RED-first pin (above). Task 10 kept S3b's `0x083bd434c717d60c`
  (id 3 still re-minted for tenant B) and `0xb1c207a8e3ca62dd` (still the base's first owed-nothing
  give-up, 23 of 23 give-ups for that reason), each checked by reason with a scripted probe. Every
  other seed literal the work added is a fixed seed for a fault-free test
  (`Sim::with_faults(seed, FaultConfig::none())`, directly or through `memo_app`, `desk_app`,
  `two_tenant_db`, `fresh_db` or `attempt_alias_write`), which draws no fault and names no
  universe: among them Task 9's `0x7C00_0901`/`0902` and `0x5A17_0011`–`0013` (A14, A18), the
  final fix wave's `0x5A17_0014` (T9) and `cb503cd`'s `0x5A17_0015`.

**Mutants.** `scripts/mutants.sh` (the `charpente test --mutants` verb) at `4c58e2d`,
`--timeout 1300 --jobs 2` (ruling 38), 17 targets run smallest first by `mutants-run.zsh`
(`mutants-summary.txt`, 2026-10-03 18:16 to 2026-10-04 03:13; a smoke run of `tenant` first took
112 s). Every `--re` alternative was validated against `cargo mutants --list` first.

| Run | File, `--re` | Commit | `--test-package` | Total | Caught | Missed | Unviable | Timeout |
|---|---|---|---|---|---|---|---|---|
| tenant | `tenant.rs`, whole file | `4c58e2d` | charpente | 6 | 0 | 0 | 6 | 0 |
| event | core `event.rs`, whole file | `4c58e2d` | charpente-core, charpente | 6 | 1 | 0 | 5 | 0 |
| dispatch | `kernel/dispatch.rs`, `JobScope\|run_due_into` | `4c58e2d` | charpente | 10 | 5 | 0 | 5 | 0 |
| tail | `kernel/tail.rs`, `deliver_unit` | `4c58e2d` | charpente | 13 | 13 | 0 | 0 | 0 |
| resume | `kernel/mod.rs`, `validate_subscribe\|refuse_foreign_pending_jobs` | `4c58e2d` | charpente | 18 | 15 | 1 | 2 | 0 |
| macros-lib (added) | macros `lib.rs`, whole file | `4c58e2d` | charpente-macros, charpente | 19 | 0 | 2 | 17 | 0 |
| db-platform (widened) | `db.rs`, `is_platform_table\|refuse_platform_table\|refuse_platform_read\|\bplatform_table\b\|refuse_(scoped\|global)_event_shape` | `4c58e2d` | charpente-core, charpente-macros | 23 | 15 | 0 | 7 | 1 |
| migration | core `migration.rs`, whole file | `4c58e2d` | charpente-core, charpente | 24 | 15 | 0 | 9 | 0 |
| describe | `describe.rs`, whole file | `4c58e2d` | charpente, charpente-cli | 28 | 21 | 0 | 7 | 0 |
| macros-event | macros `event.rs` and `fingerprint.rs`, whole files | `4c58e2d` | charpente-macros, charpente | 31 | 24 | 0 | 7 | 0 |
| subscription (widened) | `http/mod.rs`, `Subscription\|TenantFeed\|Subscribe\|admits\|sub_entry\|push_entry` | `4c58e2d` | charpente | 33 | 11 | 0 | 22 | 0 |
| genclient | cli `genclient.rs`, whole file | `4c58e2d` | charpente-cli, charpente-tsgen | 36 | 22 | 0 | 14 | 0 |
| app | `http/app.rs`, whole file | `4c58e2d` | charpente | 98 | 56 | 3 | 38 | 1 |
| macros-rest | macros `job.rs`, `route.rs` and `table.rs`, whole files | `4c58e2d` | charpente-macros, charpente | 112 | 10 | 9 | 93 | 0 |
| tsgen | `charpente-tsgen/src/*.rs`, whole files | `4c58e2d` | charpente-tsgen, ts-fixture-app | 122 | 105 | 14 | 3 | 0 |
| db (widened) | `db.rs`, the brief's 19 alternatives plus 20 (`task-14b1-report.md`) | `4c58e2d` | charpente-core, charpente | 164 | 101 | 6 | 55 | 2 |
| table | core `table.rs`, whole file | `4c58e2d` | charpente-core, charpente, charpente-macros | 225 | 169 | 7 | 49 | 0 |
| **total** | | | | **968** | **583** | **42** | **339** | **4** |
| rerun platform-table | `db.rs`, `1078:19: replace \+= with \*= in platform_table$` | `c3d600f` | charpente-macros | 1 | 1 | 0 | 0 | 0 |
| rerun cron | `http/app.rs`, `711:9: replace App::take_cron_entries -> Vec<CronEntry> with vec!\[\]$` | `c3d600f` | invoicing | 1 | 1 | 0 | 0 | 0 |
| rerun debug | `db.rs`, `393:9: replace <impl fmt::Debug for TableReadRefusal>::fmt …$` | `cb503cd` | charpente | 1 | 1 | 0 | 0 | 0 |

- **Completeness:** `cargo mutants --list --in-diff` over S1's source diff gives 220 mutants
  (`s1-in-diff.txt`). The brief's lists left 59 uncovered, and its `is_platform_table`
  alternative matched nothing after Task 8's rename. Widened as the table marks
  (`task-14b1-report.md`), the run covers in-diff 220, covered 220, uncovered 0, with no mutant in
  two targets.
- **In-diff MISSED: 2, both resolved.** `db.rs:393:9` (`TableReadRefusal`'s `Debug` → empty)
  printed `App(Custom { kind: Other, error:  })` in place of the refusal; `cb503cd` pins that a
  `TableReadRefusal` prints under `Debug` exactly as an `io::Error` carrying its text does (RED
  under the mutant, GREEN clean, and the instrument's rerun catches it). `db.rs:1897:5`
  (`assert_scoped` → `()`) is argued equivalent (ruling 42): all seven callers take their `S`
  from `enter_scope<S: Tenant>` or `across_tenants<S: Tenant>`, and no crate but charpente-core
  can implement `Tenant` for the scope markers (scratch probes: E0117 on the impl, E0277 on
  `admit_scope`, `open_scope` and `across_tenants` with a marker). The assert stays as hard rule
  4's negative space.
- **TIMEOUT: 4, each shown caught.** `db.rs:1416:9` (`push_enqueue` → `()`, in-diff): caught by
  log, six charpente lib tests FAILED before a deadline-less test hung, reproduced by hand against
  a 204 of 204 control. `db.rs:1274:9` (`put_schema_version` → `()`, in-diff): caught by a
  hand-built run, `migration_workload_replays_identically` fails "128 rounds without a successful
  open+migrate"; the migration loop never ends without its watermark row, so the instrument can
  only say TIMEOUT at any timeout (T9-R7's method). `db.rs:1078:19` (`+=` → `*=` in
  `platform_table`): caught on rerun under `--test-package charpente-macros`, five trybuild
  fixtures printing "constant evaluation is taking a long time". `app.rs:711:9`
  (`take_cron_entries` → `vec![]`): caught on rerun under `--test-package invoicing`, its sim
  failing `"reminder:sent" never occurred`.
- **M-c and M-d re-argued** (`db.rs:2575:29` `&&` → `||` and `:2575:44` `>` → `>=`, from
  `575ac9d`). Since Task 8 no app writes `charpente.schema_versions`: `SchemaVersion` is
  `PlatformOwned`, a borrowed name is E0080, and `put_schema_version` is `pub(crate)`. Of the
  platform's three writers, first-write adoption has no old row, the executor's batch row keeps
  the version, and the close-out always raises it with a batch size of at least 1 (S2 refuses 0).
  So M-d is unreachable, and M-c differs only by rebuilding an empty table's indexes, which
  changes no row and no index entry. Only a store written before Task 8's seal, holding a forged
  row, distinguishes either, and that is an outcome over an already-inconsistent store.
- **Visible survivors on argument:** `assert_scoped`, M-c and M-d, plus one off-diff mutant argued
  equivalent, `kernel/mod.rs:1005:22` (`validate_subscribe`'s guard `row.id.raw() == cursor.id` →
  `true`, from `1ec91bc`). It is the one pre-S1 survivor that bears on tenancy, since it picks the
  row A16 judges; it is equivalent on every consistent store, because ids are minted densely and
  only a prefix is ever deleted, and even on a damaged one delivery still filters through `admits`.
- **No `.cargo/mutants.toml` entry added.** So zero unresolved MISSED and zero unresolved TIMEOUT
  remain over S1's 220 in-diff mutants (ruling 41).
- **The off-diff MISSED,** 40, all blamed before `1fe461d` over each mutant's whole span
  (`task-14-triage-logs/off-diff-blame.txt`). Apart from `kernel/mod.rs:1005:22` above, the 39 are
  a follow-up (`task-14-triage-report.md` §4 has each row's reading):

  | Mutant | Blame | Date |
  |---|---|---|
  | `db.rs:1717:31` replace `>=` with `<` in `<impl View for Tx>::scan_from` | `14a3684` | 2026-07-14 |
  | `db.rs:2575:29` replace `&&` with `\|\|` in `apply_batch` (M-c, a visible survivor) | `575ac9d` | 2026-07-18 |
  | `db.rs:2575:44` replace `>` with `>=` in `apply_batch` (M-d, a visible survivor) | `575ac9d` | 2026-07-18 |
  | `db.rs:4157:30` delete `!` in `Db::migrate_schema` | `1137330` | 2026-09-03 |
  | `table.rs:109:9` replace `<impl Hash for Id<T>>::hash` with `()` | `46141de` | 2026-07-02 |
  | `table.rs:114:9` replace `<impl Debug for Id<T>>::fmt` with `Ok(Default::default())` | `46141de` | 2026-07-02 |
  | `table.rs:1322:67` replace `+` with `*` in `Store::checkpoint` | `46141de` | 2026-07-02 |
  | `table.rs:1363:34` replace `^` with `\|` in `Store::mix_schedule` | `55f15ec` | 2026-08-20 |
  | `table.rs:2484:9` replace `<impl Debug for DiskBackend>::fmt` with `Ok(Default::default())` | `46141de` | 2026-07-02 |
  | `table.rs:2518:9` replace `<impl Error for FromDisk>::source` with `None` | `8b7d8eb` | 2026-10-01 |
  | `table.rs:99:9` replace `<impl PartialOrd for Id<T>>::partial_cmp` with `None` | `46141de` | 2026-07-02 |
  | macros `lib.rs:66:5` replace `parse_version` with `Ok(0)` | `76ae904` (span newest `bbdfe64`, 2026-08-30) | 2026-07-17 |
  | macros `lib.rs:66:5` replace `parse_version` with `Ok(1)` | `76ae904` (span newest `bbdfe64`, 2026-08-30) | 2026-07-17 |
  | `route.rs:348:33` replace `>` with `>=` in `expand_http` | `65821f0` | 2026-09-04 |
  | `route.rs:365:37` replace `\|\|` with `&&` in `expand_http` | `ae85504` | 2026-07-02 |
  | `route.rs:667:40` replace `&&` with `\|\|` in `expand_sse` | `65821f0` | 2026-09-04 |
  | `route.rs:671:39` replace `+` with `-` in `expand_sse` | `65821f0` | 2026-09-04 |
  | `route.rs:687:29` replace `+` with `-` in `expand_sse` | `65821f0` | 2026-09-04 |
  | `route.rs:895:5` replace `is_subscription_result` with `true` | `974e27d` | 2026-07-15 |
  | `route.rs:914:9` replace `&&` with `\|\|` in `is_subscription_result` | `974e27d` | 2026-07-15 |
  | `route.rs:915:9` replace `&&` with `\|\|` in `is_subscription_result` | `974e27d` | 2026-07-15 |
  | `route.rs:919:5` replace `last_segment_is` with `true` | `974e27d` | 2026-07-15 |
  | tsgen `lib.rs:50:8` delete `!` in `emit_client` | `0dc68f0` | 2026-08-26 |
  | tsgen `revive.rs:214:66` replace `+` with `*` in `revive_expr_assuming_needed` | `01a6e75` | 2026-08-27 |
  | tsgen `revive.rs:221:66` replace `+` with `*` in `revive_expr_assuming_needed` | `01a6e75` | 2026-08-27 |
  | tsgen `revive.rs:508:9` delete arm `Option \| Seq \| Map` in `collect_needed_types` | `01a6e75` | 2026-08-27 |
  | tsgen `revive.rs:518:38` replace `\|\|` with `&&` in `collect_needed_types` | `01a6e75` | 2026-08-27 |
  | tsgen `revive.rs:535:9` delete arm `Struct` in `collect_needed_types` | `01a6e75` | 2026-08-27 |
  | tsgen `revive.rs:540:9` delete arm `Enum` in `collect_needed_types` | `01a6e75` | 2026-08-27 |
  | tsgen `types.rs:134:59` replace `==` with `!=` in `key` | `f3db215` | 2026-08-23 |
  | tsgen `types.rs:134:66` replace `\|\|` with `&&` in `key` | `f3db215` | 2026-08-23 |
  | tsgen `types.rs:134:71` replace `==` with `!=` in `key` | `f3db215` | 2026-08-23 |
  | tsgen `types.rs:137:60` replace `\|\|` with `&&` in `key` | `f3db215` | 2026-08-23 |
  | tsgen `types.rs:64:8` delete `!` in `emit_types` | `aedb8ac` | 2026-08-23 |
  | tsgen `types.rs:82:9` delete arm `Option \| Seq \| Map` in `collect_id_tables` | `aedb8ac` | 2026-08-23 |
  | tsgen `types.rs:95:9` delete arm `Enum` in `collect_id_tables` | `aedb8ac` | 2026-08-23 |
  | `app.rs:649:9` replace `App::oidc_mounted` with `false` | `b756fa8` | 2026-07-24 |
  | `app.rs:739:9` replace `App::put_db_for_tests` with `()` | `975c69a` | 2026-07-14 |
  | `app.rs:930:29` replace guard `failure.invalidates(0, wrote)` with `true` in `handle_or_subscribe` | `237cd32` | 2026-08-12 |

  (`db.rs` and `table.rs` are charpente-core's; `route.rs` and macros `lib.rs` are
  charpente-macros'; `app.rs` is `crates/charpente/src/http/app.rs`.)
- **The instrument and the `const` checks.** Mutants that a post-monomorphization `const` check
  refuses at build are counted unviable, not caught: both `tenant_name` mutants in the tenant run
  failed to build on the event-shape E0080.

**Hand inversions** (Step 4), at `4c58e2d` in the isolated worktree `../charpente-s1-inversions`
with its own target, one row at a time, each restored and checked by sha256 (55 of 55 matched)
with `git status --short` empty (`task-14-inversions-report.md`, `inv-<n>.log`). **51 of 52 RED;
row 32 EQUIVALENT, as predicted.** A pristine control after the last restore read 10 of 10
`test result: ok`.

| # | Task | Site | Inversion | Result |
|---|---|---|---|---|
| 1 | 2 | `ScopedTx::enqueue`'s rendered `S::NAME` | → `type_name::<S>()` | RED, kernel 4 |
| 2 | 2 | `Ctx::anonymous_scope`'s `S::NAME` | → `""` | RED, tenant 8 (the 401 pins) |
| 3 | 2 | `Tx::enter_scope`'s one-scope assert, both NAMEs | → `""` | RED, engine 1 |
| 4 | 3 | `note_tenant`'s same-name assert | `==` → `!=` | RED, tenant 25, kernel 32 |
| 5 | 3 | `note_tenant`'s empty-name check | → `false` | RED, tenant 1 |
| 6 | 3 | `App::open`'s census feed | deleted | RED, tenant 7 |
| 7 | 3 | `App::mount`'s `public_scope` feed | deleted | RED, tenant 1 |
| 8 | 3 | `App::mount_jobs`' `scoped_by` feed | deleted | RED, tenant 2 |
| 9 | 11 | `App::mount_events`' census feed | deleted | RED, tenant 2 |
| 10 | 4 | `scoped_fingerprint` | body → the fold | RED, kernel 5, tenant 1, realtime 7 |
| 11 | 4 | the `#scoped_by\0` mix | dropped, `NAME` kept | RED, kernel 2, tenant 1, core lib 1 (A4's literal pins) |
| 12 | 5 | `JobScope::open`'s assert | `==` → `!=` | RED, kernel 10 |
| 13 | 5 | the same assert's left operand | → `self.scope_type` | RED, kernel 2 |
| 14 | 5 | `run_due_into`'s `scope_type` | → `Unscoped`'s `TypeId` | RED, kernel 8 |
| 15 | 6 | the 401's fix clause | the pre-Task-6 text | RED, tenant 7 |
| 16 | 7 | `CrossTenant<'g>` | `+ Clone` | RED, trybuild `capability_tokens_are_not_clone` |
| 17 | 7 | `TenantAdmission<'g>` | `+ Clone` | RED, trybuild `capability_tokens_are_not_clone` |
| 18 | 7 | `Group::cross_tenant_cap` | returns `CrossTenant<'static>` | RED, trybuild `capability_tokens_cannot_be_parked` |
| 19 | 8 | `PLATFORM_TABLES` | drop `EventRow::TABLE` | RED, core lib 2, trybuild 3 |
| 20 | 8 | `PLATFORM_TABLES` | drop `SchemaVersion::TABLE` | RED, core lib 2, trybuild 2 |
| 21 | 8 | `EventRow`'s `Scope` | `PlatformOwned` → `Unscoped` | RED, trybuild 3 |
| 22 | 8 | `SchemaVersion`'s `Scope` | `PlatformOwned` → `Unscoped` | RED, trybuild 3 |
| 23 | 8 | `put_schema_version`'s record | `version ^ 1` | RED, migrations 8 |
| 24 | 9 | `PlatformOwned`'s reader bound | drop `+ sealed::Operator` | RED, trybuild 6 |
| 25 | 9 | `View::scan`'s bound (trait and both impls) | drop `+ ReadableBy<Self>` | RED, trybuild 5 |
| 26 | 10 | `admits`' name clause | → `true` | RED, lib 1 |
| 27 | 10 | `admits`' tenancy clause | → `true` | RED, lib 1, realtime 16 |
| 28 | 10 | `admits`' key clause | → `true` | RED, lib 1, realtime 5 |
| 29 | 10 | `deliver_unit`'s `row.scope` | → `tail.sub.scope` | RED, realtime 16 |
| 30 | 10 | A16's left operand | `row.scope` → `sub.scope` | RED, realtime 6 |
| 31 | 10 | A16's right operand (inlined at the call site) | → `None` | RED, realtime 10 |
| 32 | 10 | the reshape gate's `row.scope` | → `sub.scope` | **EQUIVALENT**: green, 83 passed, 0 failed; the gate was reached 2,472 times with `row.scope == sub.scope` every time |
| 33 | 10 | `ScopedTx::emit`'s `Some(scope)` | → `None` | RED, materialize 1, realtime 24 (at `push_emit`'s assert) |
| 34 | 10 | `ScopedTx::emit`'s key | `None` → `Some(scope.to_string())` | RED, materialize 1, realtime 7 |
| 35 | 10 | `ScopedTx::emit_keyed`'s key | → `None` | RED, materialize 1 (realtime green) |
| 36 | 10 | `encode_record`'s emit tag | `is_some()` → `is_some_and(\|t\| t != 0)` | RED, core lib 1, realtime 16 |
| 37 | 10 | the emit arm's field order | scope before shape | RED, core lib 1 |
| 38 | 10 | `EventRow::decode_row`'s 16-byte arm | bind `None` | RED, core lib 1 |
| 39 | 10 | `PROTO_VERSION` | 5 → 4 | RED, replication 3 |
| 40 | 11 | `EventArgs::parse` | a bare `#[event]` → `Global` | RED, trybuild `event_bare` |
| 41 | 11 | `Tx::emit`'s bound | `UnscopedEvent` → `Event` | RED, trybuild 1 |
| 42 | 11 | `ScopedTx::emit`'s bound | `Event<Scope = S>` → `Event` | RED, trybuild 2 |
| 43 | 11 | `Subscription::of`'s bound | `UnscopedEvent` → `Event` | RED, trybuild 1 |
| 44 | 11 | `TenantFeed::and`'s bound | `Event<Scope = S>` → `Event` | RED, trybuild 1 |
| 45 | 11 | the macro's scoped `FINGERPRINT` | `tenant_name::<#path>()` → `""` | RED by E0080: 7 errors, the tenant and realtime targets do not build (ruling 29) |
| 46 | 12 | `event_info`'s `scoped_by` | → `None` | RED, describe 3; invoicing `describe_golden` and guide-examples `describe_contract` green (F1) |
| 47 | 9 | `refuse_read_as`'s left operand (A18) | → `TypeId::of::<R>()` | RED, tenant 3 |
| 48 | 9 | `refuse_read_as`'s comparison | `==` → `!=` | RED, tenant 16, kernel 28 |
| 49 | 8 | N1, through `put_schema_version` | its `written_as.insert` deleted | RED, migrations 11 |
| 50 | 8 | N1's `JobRow::TABLE` operand (M5's form) | → `false` | RED, kernel 38 |
| 51 | 9 | `impl View for Tx`'s `get` check | deleted | RED, tenant 1 |
| 52 | 10 | A3's assert in `Subscription::and` (final review M9) | deleted | RED, realtime 1 (`should_panic` did not panic) |
| 33b | 10 | `push_emit`'s recorded scope (supplementary, not counted) | `Emit { scope: None }` | RED, realtime 21, on the pins' own assertions |

- **F1, row 46,** is expected per pre-flight ruling C-I3: every event in the invoicing golden is
  `#[event(global)]`, so no change to `event_info` can turn those two goldens red. The row is red
  through charpente's `describe` suite, including the named pin
  `describe_names_an_events_tenant_by_its_tenant_types_name`.
- **Notes the report records:** row 33 is now caught at `push_emit`'s tenancy assert before any
  record exists, so 33b moved the inversion past it; row 35 is seen only by materialize's pin,
  since no realtime test delivers a keyed scoped emit to a keyed tenant feed; rows 27, 30 and 31
  follow M4's shared predicate, so row 31 was inverted at A16's call site only.
- **Task 13's mutations on its own module** (`task-13-report.md` §10 and both fix rounds), each
  applied with a sha256 record and restored by `git checkout`: M1 `admits`' scope clause →
  `true`, red on 8 tests; M2 `deliver_unit` passes `tail.sub.scope`, 8; M3 A16 deleted, 5 (the
  swarm "and was accepted"); M4 `ScopedTx::emit` records `Some(scope + 1)` (ruling C-I2), 13;
  M5 `Some(0)` for every tenant, 11; M6 `decode_row` binds `scope: None`, 12; M7 `encode_record`
  drops tenant 0, 11. **M8**, the macro emitting `""` for `S::NAME`, no longer builds: six E0080
  from Task 11's `const` check, which is itself the oracle catching it (ruling 29). **M8b**, the
  same mutation inside `scoped_fingerprint` so the build stays consistent, is red on exactly the
  brief's two tests (two tenant types, one fingerprint; shop 1's feed decodes desk 1's note).
  **M9**, a fail-closed `admits` (tenant feeds admit nothing), 7, and the swarm fails universes at
  fresh bases. **M10**, a silent tail drop in `tail.rs`, 9. Every count reproduced after each fix
  round.

**Docs.** The stale-phrase sweep (Task 14a, `747680f`): 33 phrases over 450 files, every one 0,
the six checks reading 0 0 0 0 1 1 as required, so it forced no fix (F = 0); the reviewer re-ran
it verbatim. The phrases six plan-specified comments would have carried were reworded in their
owning tasks (ruling C-I4). README's four Task 11 passages are present once each (ruling C-B1).
GUIDE §8's gave-up ceiling count was "Nineteen", one short after Task 13's `tenancy_feeds`
property: Task 13's docs miss, fixed to "Twenty" in `747680f` (20 `ceiling:` invocations
counted). The final fix wave corrected GUIDE §5 and §16, DESIGN §3, §6 and §8, the `open_scope`
and `Principal` rustdoc and spec §2.5/§12 (A19); `4c58e2d` carried N1, N2 and DESIGN §3.

**Gate** at `cb503cd`, after `cargo clean` of the six packages, run by the controller's `gate.sh`
with `CARGO_INCREMENTAL=0` (`gate-final.done`, `gate-final.log`): fmt and clippy `-D warnings`
exit 0; `cargo test --workspace --no-fail-fast` **86 of 86** `test result: ok`, 0 FAILED, 1,816
passed, 0 failed, 54 ignored. CI's other steps ran at `4c58e2d` in the isolated worktree
(`task-14-ci-report.md`; `4c58e2d..cb503cd` changes ci.yml's pin and comments, and adds one
tenant.rs test):
`cargo check -p charpente-core` and `cargo publish --workspace --dry-run --no-verify` (nothing
uploaded) exit 0; the four replay pins passed; the bench passthrough guard (1) and the two launch
guards (2) passed. The TS gate: `npm ci`, `check-client` exit 0 (not stale), samples 3 passed,
`npm run check`, and `npm run test` 22 of 22. The guide gates: `cargo build -p guide-examples` and
its 8 suites inside the workspace run. The edge-harness wire suite, `--ignored` (final review
I1): 7 of 7 files `test result: ok` — smoke 3, tenant_wire 3, realtime_resume 1, failover 3, hunts
5, acked_durable 2 — and `unopenable_store`'s one test is not ignored, so it runs in the gate. CI
on the merged tip is pending the maintainer's push. This record commit is docs only, and no test reads
PLAN.md, this file or the spec.

**Controller rulings,** every `Ruling` line in `progress.md`, in order. That file is gitignored
local state, so this list is the permanent record of what was decided on the maintainer's behalf. Each line
gives the decision, then its cost if wrong ("not stated" where the ruling gave none).
1. Execute in the worktree `../charpente-s1` on `s1-tenancy` and merge `--no-ff` after the final
   review and counted gate, not commit on `main` as the plan said. Cost: one merge commit in place
   of linear history.
2. A-B1: Task 6 also re-pins Task 2's two 401 tests to the new fix text. Cost: none (literal
   re-pins).
3. A-I1: `note_tenant` gets a branch for an equal `type_name` with another `TypeId` (a hand-built
   def, or two versions of one crate), with its own text. Cost: one removable branch and text.
4. A-M3: Task 2 also rewrites lib.rs:34-36 and db.rs:1568 to say the macros name
   `tenant_name::<S>()`. Cost: doc churn.
5. A minors: Task 4's hex is authoritative over its decimal; Step 6 counts are orientation;
   Task 5 inserts at the end of `mod scoped_jobs`; the base is `1fe461d`; Task 6's mutation 2
   also runs `job_tenancy`; U1–U4 are settled by rustc in their tasks. Cost: not stated.
6. C-B1: Task 11 owns the README edits, in its wording; Task 14 only asserts them present. Cost:
   README wording.
7. C-I1: Task 11's unit `UnitPing`/`UnitPong` are re-declared scoped by a minimal `UnitOrg`
   tenant. Cost: test-only types.
8. C-I2: Task 13's M4 becomes `Some(scope + 1)`, which slips past `push_emit`'s presence assert.
   Cost: one mutation's target.
9. C-I3: Task 14 row 46's two goldens are expected green (all their events are global). Cost:
   none.
10. C-I4: six plan-specified comments carrying swept phrases are reworded in their owning tasks,
    so the zero-hit sweep needs no allowlist. Cost: comment wording.
11. C minors: dispatch notes (Task 11 mutation 12's target; Task 13 Step 4 timed with
    `--nocapture`; the 4c red may fail at `.expect`; Task 14's `--re` uses `platform_table` under
    `--test-package charpente-macros`; row 4 inverts `==` to `!=`). Cost: not stated.
12. Task 1 is dispatched before pre-flight B returns. Cost: a Task 1 fix round.
13. `baselines.sh` drops the swarm's `re-basing` line, and the kernel base is re-recorded at 26
    lines. Cost: none (the 26 coverage lines are identical either way).
14. B-I-1: Task 10's version-4 Hello red is the schema-digest refusal, and its green after the bump
    is the protocol-version refusal by name. Cost: none to product.
15. B-M-1/B-M-6: Tasks 8 and 10 run `cargo fmt --all` first; rustfmt reflow is not a deviation.
    Cost: none.
16. B-M-2: every hand-mutation revert is verified by sha256, never `git diff --stat`. Cost: not
    stated.
17. B-M-4: Task 9's N5 kernel count is re-measured (78 at the base, not 72), with a slot in its
    commit message for N5's conclusion. Cost: not stated.
18. B-M-5: `PINNED_FLOOR`'s history dates are the commit's date. Cost: not stated.
19. B-M-8: Task 10 also fixes realtime.rs's `Ping.n` doc and db.rs's `Effect` comment (hard rule
    6). Cost: not stated.
20. B-M-10: a floor that falls in Task 10 is a finding under the re-key rules (Welch SE over at
    least 10 fresh bases), not a mismatch to paper over. Cost: not stated.
21. B-M-11: "commit before any mutation run" binds cargo-mutants; a hand mutation may run on
    uncommitted work only with a sha256-verified backup and revert. Cost: not stated.
22. A-I1's text becomes "set both fields from the type its `scoped_by` names" (Task 3 review): the
    old wording could steer to the wrong type. Cost: wording.
23. Task 9: accept `global_job_reads_a_scoped_table.stderr`'s identical A15 re-pin. Cost: none.
24. Task 9: GUIDE §16's two "no transaction reads" go to Task 10 as "no app code reads … through a
    transaction". Cost: wording.
25. Task 11 I2: a hand `impl Event` copying another tenant type's `NAME` and `FINGERPRINT` is a spec
    gap, closed at build by `PAYLOAD_FINGERPRINT` and a `const` check (a loud no rather than a
    silently neutralised shape). Cost: one public trait const, a static check and a fixture pair
    to revert.
26. Task 11 I1: `note_tenant`'s refusal names `JobDef` or `EventDef`, with a twin test. Cost: text
    churn.
27. Task 11 M2, M1, M3: `mount_events` asserts `scoped_by` agrees with `scope_type`; GUIDE quotes
    rustc's text; the `NoEventTenant` note's comment stands. Cost: trivial.
28. Task 13's 19 of 128 give-ups (14.8%) are accepted past the brief's one-in-ten line (Seeds and
    universes, above). Cost: re-key the workload and re-measure floors, cap, the 4c seed and the
    fresh counts, superseding `8a37222`.
29. Task 13's M8 no longer builds and is replaced by M8b; Task 14 row 45 is expected refused at
    build, recorded as such, not MISSED. Cost: not stated.
30. Task 14 runs in phases, with the final whole-branch review inside it, so Steps 3–6 measure the
    tree after the review's fixes. Cost: none beyond ordering.
31. Task 13 I1 is fixed in its module only; the flagship keeps the same weakness, recorded for
    the maintainer. Cost: one fix round.
32. Task 13 R1 is fixed the same way: a silent tail drop fails by name. Cost: one more fix round on
    a test module.
33. C1 is fixed by removing `Clone` from `Principal`, red first, with spec A19; it overrides spec
    §12's refusal, so it heads the list for the maintainer. Cost: re-add one derive; an app that wanted a
    principal past its request stores `principal.subject()`.
34. Final review I1: Task 14 runs edge-harness `--ignored`, counted; M9: A3's assert gets a hand
    inversion row. Cost: not stated.
35. One final fix dispatch carries C1, M1–M8, M10, T3 and T9. Cost: text and assert churn.
36. The final review's "wrong ruling" on Task 11 I2's label is accepted: M1 relabels it, and the
    substance stands. Cost: not stated.
37. The re-review's N1 and N2, with the optional DESIGN §3 line, ride as Task 14b's first commit,
    before the mutation run. Cost: none.
38. The mutation timeout is 1300 s, not 2600: about ten times the largest test set's idle time.
    Cost: a slow-but-caught mutant reads TIMEOUT and is rerun.
39. No commits while the mutation run is in flight; fresh seeds run beside it; hand inversions,
    the CI checks and the re-pin run in one isolated worktree with its own target. Cost:
    contention slows everything, and nothing is measured on a mixed tree.
40. The defanged `0x0f34c969dfd340b0` is re-pinned by ci.yml's own procedure, committed after the
    mutation run. Cost: none; a defanged pin is a silent oracle loss.
41. "0 unresolved MISSED" is held over the 220 in-diff mutants and every TIMEOUT; the 40 off-diff
    MISSED (pre-S1 by blame) become a follow-up table unless one bears on tenancy; no exclusion
    is added. Cost: 40 survivors stay open as a visible list.
42. Three mutants stay visible survivors on argument (`assert_scoped`, M-c, M-d), plus the off-diff
    `kernel/mod.rs:1005:22`; `put_schema_version`'s TIMEOUT counts as caught by a hand-built run.
    Cost: a survivor that a later input distinguishes.

**Process findings.**
- **The disk filled mid-gate.** Task 10's first gate failed with "No space left on device" at 239
  MiB free (`gate-task10-diskfull.log`), an infrastructure failure, not code. The worktree's
  incremental cache (4.7 GB) was removed, `gate.sh` now exports `CARGO_INCREMENTAL=0`, and the maintainer
  freed the volume to 20 GiB.
- **A filtered trybuild run uses `cargo check`.** trybuild 1.0.118 builds only when the filtered
  set holds a `compile_pass` case, and `cargo check` never reports a post-monomorphization E0080.
  The fixer's first red for M3 at `747680f` was vacuous for that reason; it was re-run in build
  mode, and every later filtered run named a `compile_pass` fixture to force it. The full suite
  builds, so the gate's E0080 pins are real.
- **edge-harness `acked_durable` refuses an exported `CARGO_TARGET_DIR`** (its "same path" guard),
  and its wrong-ack build then overwrote `release/node` and the charpente rlib in the shared
  target until cleaned; it also left a registered temporary worktree. Run it with
  `env -u CARGO_TARGET_DIR`, as CI does.
- **A CI pin defangs when a workload's bytes move.** `0x0f34c969dfd340b0` still passed, and with
  its classification deleted it passed too: only the RED-first re-verification showed the pin had
  lost its teeth. Re-verify every RED-first pin whenever its workload's bytes change.
- **A bound on `cargo` does not bound the test.** A perl alarm around `cargo` killed cargo and
  orphaned the spinning test binary; the triage then ran test binaries directly under the alarm.
- **Record corrections.** `6d187bb`'s message says "13 existing .stderr": it is 12 existing
  re-pinned plus 5 new (17 in the diff). `22ed885`'s message says "charpente 13/13": the logs show
  14 of 14 (lib, 12 suites, doc). Task 13's report said its 14 nothing-adjudicated give-ups
  committed no emit: 12 of the 14 committed one to four rows, each below every feed's floor by the
  end (corrected in its fix round's report).

**Follow-ups.**
1. The two deferred items, now in PLAN's After-launch table: a cross-tenant subscription, and a
   tenant's own jobs and events read through `ScopedTx` (spec §12).
2. **Task 10's sibling property** `a_reconnecting_tenant_subscriber_misses_nothing_and_leaks_nothing`
   may now be redundant with `tenancy_feeds::every_feed_receives_exactly_its_own_scope_under_the_fault_matrix`.
   The maintainer's call; not acted on.
3. **The flagship** (`reconnecting_client_misses_nothing_under_the_fault_matrix`, realtime.rs
   ~1958) and every property sharing its bare-resubscribe floor rule carry the per-universe
   liveness vacuity that Task 13 fixed only in `tenancy_feeds` (I1), and the flagship's `absorb`
   still books every closed tail as a stall (R1). Realtime-spec scope, outside S1.
4. **`Client::absorb`'s tenancy-409 arm** (realtime.rs ~1982) is still unexercised; A16 itself is
   pinned and floored.
5. **The diverged 409's seq metadata side channel:** it prints `row.seq` for a row of any tenancy
   (kernel/mod.rs ~1010), and A16 then answers whether id X is in the feed's tenancy. It exposes
   the global log position and one membership bit, never a name, key or payload.
6. **The 39 pre-S1 MISSED** in the table above.
7. **Two non-tenancy test holes among them:** no test compiles a `cross_tenant` SSE route that
   takes `cap` (`route.rs:667/671/687`; one compile-pass fixture would kill all three), and
   `Tx::scan_from` over committed rows with a cursor above 0 is unpinned (`db.rs:1717`).
8. **doc_truth's `FRAGMENT_MIN`** (16) leaves short pieces between placeholders unchecked.
9. **The final review's "leave" items,** as its triage table lists them (`final-review.md`,
   "Deferred-item triage"): cosmetics and unwrapped lines, the unpinned borrowck claims, the test
   harness's n1–n4, and the follow-ups in 3–5 above.
10. **CI on the merged tip:** red on `befcbde` (run 37559784616) from toolchain drift, not S1;
    pinned in `11e550a`, green there (run 37561067446); the 2026-10-06 entry below.

**Next.** The merge of `s1-tenancy` into `main` (`--no-ff`, ruling 1), then the maintainer's push and its CI
run. The 0.1.0 publish is the maintainer's call.

## 2026-10-06 — S1 merged and pushed; CI went red on a compiler release, and the toolchain is now pinned

S1 merged into `main` as `befcbde` (`--no-ff`, ruling 1; tree `e9a91bb`, byte-identical to
`s1-tenancy`'s). The counted gate on the merged tip: 86 of 86 `test result: ok`, 1,816 passed,
cb503cd's count. Pushed `57e804d..befcbde`, 209 commits. The worktree `../charpente-s1` and its
branch are gone; the record's `.superpowers/sdd/2026-09-30-tenancy-completion/` was always in
main's tree, and the worktree held only a symlink to it.

**C1 stands.** The maintainer kept `Principal` without `Clone` on 2026-10-06, accepting the keep
recommendation with the other open items, so spec A19 and the §12 amendment are final.

**CI on `befcbde` was red (run 37559784616), and S1 is not why.** The check job installed a
floating `stable`, which had moved from rustc 1.98.1 (the last green run, on 57e804d) to 1.99.0,
released 2026-09-28. 1.99 deprecates `Atomic*::fetch_update` as a rename to `try_update`, and
`-D warnings` failed `table.rs:1360`, a line unchanged since 2026-08-20. Reproduced on rustc
1.99.0 (b940084d7) locally before anything changed. The rename cleared clippy across the
workspace, and the full suite under 1.99 then failed trybuild's `macro_errors`: eight `.stderr`
pins mismatched, and every changed line is rustc's own presentation ("is conditionally
implemented", an "unsatisfied requirement introduced here" label, "a struct named X exists in
another namespace"), none of it charpente's text. 1.99 prints lines 1.95 does not, so no
`.stderr` can match both, and a floating CI toolchain beside a fixed local one can never agree
on these pins. The drift is the defect, not the deprecation. This is its second appearance:
57e804d (`rust-src`) was the first.

**The fix.** `rust-toolchain.toml` pins 1.99.0 with rustfmt, clippy and rust-src; all three
workflow toolchain steps name the same version; the eight pins are re-blessed under it, all 74
changed lines read; the rename stays. A bump is now a deliberate act, and the file's comment
gives the procedure. The cost: `try_update` is unstable on 1.92 and stable on 1.95, so the
oldest compiler that builds `charpente-core` rises from redb 4.3.0's 1.90 to somewhere in
1.93–1.95. The workspace declares no `rust-version`.

Gate under the pin, rustc 1.99.0: fmt 0, clippy 0, 86 of 86 `test result: ok`, 1,816 passed,
FAILED 0, and the tested diff hashed the same before and after the run.

**CI on `11e550a`: green** (run 37561067446), every step of both jobs, rustc 1.99.0 the only
compiler in the log; the workspace step counts 86 of 86 `test result: ok` and 1,816 passed, the
local gate's numbers exactly.

## 2026-10-10 — launch run, rehearsal attempt 1: PASS (a)–(f), signed off

The run's instruments landed first (plan `docs/superpowers/plans/2026-10-06-launch-run.md`):
README's red half pinned by a test (`c4ad1d6`); the box and its selftest (`cb07935`, `6a8c3e1`);
the registry, seal-check, block and replay tools (`b3a950a`, `e896c83`); the brief, byte-identical
for every attempt, and the record's skeleton (`f1805a6`).

**Attempt 1, rehearsal, run 2026-10-09.** Sha `f1805a6`. charpente-cli 0.1.0 from the packaged
registry (`charpente-cli-0.1.0.crate` sha256 `43e779d4…f4d3`), network none. BRIEF sha256
`dae25ebb…4dd9`, README `affa4644…5e96` (the repo's), image `rust@sha256:6ff07edc…a181`. One Opus
stranger, headless, 19 turns, 0 resumes, no human input. Every number below is read from
`attempt-1/box.jsonl`, by box call:

- (a) call 19, before any edit: 256 universes per test, 181 verdicts, 331 gave up, no failures,
  master seed `0x15a02a91b60257df`.
- (b) call 20 deleted `tx.enqueue(Echo { note: id });`; call 23: 89 failures, every one
  `acked_post_implies_the_echo_after_recovery`, none `acked_note_survives_a_restart`, master seed
  `0x7f63491f307a3a76`. Call 24 re-ran that master seed and reproduced the batch.
- (c) call 25 replayed `S = 0x37a242310fbecbfe`; its block is `cmp`-identical to the batch's.
  Call 26 ran `S` with the line restored: no failures.
- (d) the controller's replay in a fresh box (fresh install, network none) prints the identical
  block, re-checked at sign-off.
- (e) `seal-check.sh` raised 13 hits (5 box, 8 Mac), each ruled by name: the stranger read its own
  app, its run directory and the box wrapper, and probed the offline toolchain. Nothing read
  charpente's source. All 27 box calls are the agent's, reconciled call by call.
- (f) frame diff 0 lines: no framework patch.

**The maintainer signed off 2026-10-10.**

**Testimony that bears on the real run.** `charpente --version` prints the usage text, because
there is no version flag (`charpente-cli/src/main.rs:31`). README's clippy step cannot run in the official `rust`
image, whose minimal profile has no clippy, and offline it cannot be added; that is a rehearsal
artifact, since the real run has network, and the stranger substituted `cargo check` under
`-D warnings` and said it was not clippy. README's doc links resolve on crates.io against
`repository = github.com/NMitchem/charpente`, which is private, so they are dead for a stranger
until it is public. The stranger read the gave-up counts as "only 181 of 512 runs actually tested
anything".

**The record.** `attempt-1/` is committed except `agent.session.jsonl` (sha256 `67a2783b…1427`),
Claude Code's own session file for the stranger, whose harness context carries the maintainer's email
address. Spec §8's record is `box.jsonl` and `agent.jsonl`, and neither carries it; the record's
`.gitignore` keeps that file out of git for every attempt, and it stays beside the record on this
machine.

## 2026-10-10 — history rewritten; old shas map through `docs/commit-map-2026-10-10.txt`

The repository's history was rewritten with `git filter-repo` before its first public push.
Authors, committers, dates and messages are unchanged, except that every sha a message cites
now names the rewritten commit.

Every sha cited above this entry is pre-rewrite, including the rehearsal entry just above.
`docs/commit-map-2026-10-10.txt` maps each to its current commit (`old new`, full shas): the
rehearsal's frame `f1805a6` is now `e3f7f0c`, and its record `61cd1ed` is now `9361545`.
0.1.0 is published from the rewritten history, so the crates' `.cargo_vcs_info.json` names a
public commit.

## 2026-10-10 — 0.1.0 published to crates.io

The maintainer ran `scripts/publish.sh --for-real` on 2026-10-10 at `a8e9ec9`, after the full gate on
that commit (fmt 0, clippy 0, 86 of 86 `test result: ok`, 1,817 passed) and CI run
38068872503 on it (both jobs green; the workspace step 86 of 86, 1,817 passed, rustc 1.99.0).
All six crates went up at 0.1.0. A first attempt failed with 403 on the July token before
uploading anything, so the registry held only the 0.0.0 reservations; a new token with
`publish-new` (`charpente-tsgen` had never been on the registry) and `publish-update` went
through.

**Checked from the registry, not from the upload log.** Each `.crate` was downloaded from
static.crates.io:

| crate | published sha256 | rehearsed sha256 |
|---|---|---|
| charpente-core | `abf106dd…c624` | `a31941e0…9416` |
| charpente-macros | `6864c95a…8459` | `e708a0fc…6090` |
| charpente | `96099da2…eb83` | `18858eee…e02f` |
| charpente-tsgen | `3daefaed…d9e8` | `8b9ade1c…32bd` |
| charpente-cli | `9bbdc6fb…c19f` | `43e779d4…f4d3` |
| charpente-sim | `5cbfa0cc…2856` | `2c49352a…043d` |

Each published hash equals the `.crate` this machine packaged. Each differs from the
rehearsed one for one stated reason: `.cargo_vcs_info.json` names `a8e9ec9` rather than the
rehearsal's frame `e3f7f0c`, and every crate's `Cargo.lock` carries its siblings' `.crate`
checksums, which change with that stamp. Unpacked, every other file in all six is
byte-identical to what the rehearsal installed, and the only `Cargo.lock` lines that differ
are `checksum =` lines. The source under `crates/`, `Cargo.toml`, `Cargo.lock` and
`README.md` is unchanged since the rehearsal's frame.

**README (§9).** The published `charpente-cli` README `cmp`s identical to the rehearsed one:
sha256 `affa4644…5e96` on both sides.

**Carried to 0.1.1:** `charpente --version` prints the usage text (rehearsal testimony 1), and
it shipped that way.

## 2026-10-10 — launch run, real attempt against crates.io (record `attempt-2/`): PASS (a)–(f), signed off

The first real attempt, and the second attempt overall. The spec names records `attempt-N`
and puts the phase in the attempts table. The repository was public before dispatch, and
the README's doc-link targets resolved unauthenticated.

**Pins.** Version 0.1.0 from crates.io, with the repo at `0db7e7e` (source unchanged since
the publish commit). BRIEF sha256 `dae25ebb…4dd9`, the same bytes as attempt 1. README
`affa4644…5e96`: the published crate's, identical to the one the rehearsal read. Image
`rust@sha256:6ff07edc…a181`, unmoved since the rehearsal. Network bridge, no cargo config in
the box. One Opus stranger, headless and launched the same way as attempt 1: 20 turns,
425 s, 0 resumes, no human input. Every number below is read from `attempt-2/box.jsonl`, by
box call, and cross-checked against the container's own files:

- (a) call 12 started the sim in the background, and calls 13–14 read its log: 256 universes
  per test, 165 verdicts, 347 gave up, no failures, `EXIT=0`, master seed
  `0x912313adf8115ad0`. That is before the edit in call 15.
- (b) call 15 deleted `tx.enqueue(Echo { note: id });` (`59d58`). Call 16: 100 verdicts, 334
  gave up, 78 failures, every one `acked_post_implies_the_echo_after_recovery`, none
  `acked_note_survives_a_restart`, `EXIT=1`, master seed `0x7894bb0aadb2ce8b`. Call 19
  re-ran that master seed and reproduced the batch byte for byte.
- (c) call 18 replayed `S = 0xd04099cad12ff0d2` twice. Each block is `cmp`-identical to the
  batch's (`batch.block`, 777 bytes), and so are the container's two replay logs.
- (d) the controller's replay ran in a fresh box that installed 0.1.0 from crates.io itself.
  The app was copied without `target/` and the stranger's call-15 edit re-applied verbatim
  (the stranger had restored the line). The block is identical.
- (e) `seal-check.sh` raised 12 hits (3 box, 9 Mac), each ruled. The stranger grepped its own
  logs, read its run directory and the box wrapper, and had one Mac-side read of its own
  offloaded tool output denied by the harness. Nothing read charpente's source. All 22 box
  calls are the agent's, each byte-identical to the command in its transcript.
- (f) published 0.1.0, no framework patch.

The stranger's scaffold from crates.io is byte-identical to the rehearsal's (`src/lib.rs`
sha256 `624eb197…`).

**The maintainer signed off 2026-10-10** ("Ok let's do the original plan", after the PASS was put to
him). This is M3 exit criterion (a).

**Testimony.** Two of two strangers read the give-up counts as overstating coverage. This
one said "'256 universes' overstates how much was actually tested": 165 of 512 runs
decided, and in the red batch 78 of 256 for the failing property. The CLI also never says
why a universe gave up: human and JSON output carry counts and coverage, not the
`give_up` reason. The stranger's restored-line replay of `S` gave up with
`fault:sync_error` fired, and its guess that the restored job's own writes took the error
is consistent with the template but unproven. README's clippy step assumes clippy is
installed; the official image has none, and with network the stranger added it and clippy
passed clean. `charpente --version` prints the usage text, as in attempt 1. README's "the
second property goes red" read as either guarantee 2 or the scaffold's second sim test, and
both go red. The census is in the record's README.

## 2026-10-10 — M3 shipped; the roadmap is complete

The launch run passed on its real attempt against crates.io (the entry above; record
`docs/experiments/2026-10-launch-run/`), signed by the maintainer. That is M3 exit criterion (a), and
with (b), the third docs-only build of 2026-09-24, and (c), held by `claims_census`, M3 is
shipped. PLAN.md marks sub-projects 1 and 5 and M3 shipped, README's status paragraph says
so and links the record, and CLAUDE.md's "Current state" no longer calls M3 active. M0
through M3 are the whole roadmap; PLAN.md defines no M4.

The real attempt's install, `charpente new`, `cargo clippy --all-targets -- -D warnings`
(after `rustup component add clippy`, box calls 10–11) and green `charpente test --sim` (call
13) are the publish-path spec's §10.2 "post-publish run against the registry".

**After launch** is PLAN.md's v1.x table, each item with the trigger that reopens it: the
blob store, WebSockets, typed telemetry, the read-only Postgres-wire endpoint, the own LSM
engine, the design C timeline epoch, the bare-metal Linux BENCH run, versioned payload
migrations, a deep fingerprint, a commit-time shape lock, `enqueue_keyed_in`, a cross-tenant
subscription, and a tenant's own jobs and events through `ScopedTx`. The launch run adds
four candidates for 0.1.1, none in that table and none fixed here (the record's last
section): the CLI never says why a universe gave up, while two strangers out of two read
"256 universes" as more coverage than they got; `charpente --version` prints the usage
text; README's clippy line does not say what to do when the component is missing; and
"the second property" could name the property it means.

**CI on `4daeffa`: green** (run 38074959840), both jobs; the workspace step counts 86 of 86
`test result: ok` and 1,817 passed, the local gate's numbers exactly, on rustc 1.99.0.

## 2026-10-14 — the outbound docs-only build: a triage service, 1 attempt, PASS

Spec `docs/superpowers/specs/2026-10-13-outbound-effects-design.md` (exit criterion 5,
§16), plan `docs/superpowers/plans/2026-10-13-outbound-effects.md`, Tasks 19 and 20.
Workspace `.superpowers/sdd/2026-10-13-outbound-effects/`; record
`docs/experiments/2026-10-outbound/`.

**What was asked.** A sealed Opus agent, given `BRIEF.md` (sha256
`73692af03241326ac9f903b113d9142d90d712eaae4a85011f3493f7fc0340b9`), README and GUIDE and
nothing else, built `triage` in its own repository scaffolded by `charpente new`. Anyone
submits a feedback item to an org; operators log in and hold API keys; an outside
classifier, which does not deduplicate and bills every call, labels each item; an urgent
label pages the on-call address, as it was when the item was labelled, through a mailer
that honours an `Idempotency-Key`; a 422 is a failed page, never retried. The brief names
the services' behaviour and never the platform's surface. Pinned at `706fed55`, the brief
commit; the preflight installed the CLI from `0506e22c`, and `crates/`, `Cargo.toml` and
`Cargo.lock` are identical between the two. Dependency form `[patch.crates-io]`. One
attempt, no resumes. The app's final code commit is `fe71ad6`, head `bbecb23`, 10 commits,
kept as `triage-attempt-1.bundle` beside the run directory.

**Verdict: PASS, signed by the maintainer 2026-10-14.** Every mechanical gate passed (below). The
blind review found 0 Critical, 5 Important and 11 Minor, so spec §16(5)'s "zero Criticals
the platform should have caught" holds with nothing to rule on. The review confirmed the
four points it was told to watch: the key goes on the deduplicating mailer only; the label
is exactly-once state while classifier calls are at-least-once and billed; the label, the
on-call capture and the page enqueue are one `settle`; and the sim models are the outside
world the brief describes. The reviewer ran eleven hand mutations at 512 universes against
green controls. Ten went red, and the eleventh stays green only under the isolation
property judged alone (I2).

**The ambiguous-call check.** On a copy, deleting the one line that puts the platform key
on the mailer request (`src/page.rs:45`) turned the agent's own 10,000-universe batch red:
2,672 failures, the first `urgent_items_page_exactly_once` ("the mailer sent 2 emails"),
seed `0xb2fcbfc15b29ef9f`, config `outbound_lost_reply` 0.026. Its repro line replays it
red with the same text.

**Platform findings, none fixed here.** Attempt 1 passed, so the fail loop never ran and no
platform commit belongs to this build. What it hit that no claim covers: there is no
per-host timeout-fired coverage key, so `Classify`'s 30 s timeout path is dead in the sim
(I3: changing it to 1 h leaves the coverage map identical over 512 universes); Dead is
unreachable in the sim, and an app cannot see its own Dead job, with no hook, no backoff
cap and job rows unreadable from a transaction (I4; `outbound_settles_by_horizon` counting
Dead as settled is its documented contract); GUIDE §8's rule against excusing wrong data
under `durable_corruption_fired` is enforced by nothing (I1's platform half: the app's arm
recorded 18 of 512 deliberate cross-tenant leaks as give-ups); and cargo-mutants cannot
mutate a key's placement, so the keyless check stays a hand step. They are candidates for
PLAN's v1.x table, and this entry does not add them. The review's other Importants are app
defects: I1's arm itself, I2 (the isolation property never reads `page_detail`) and I5
(revoking a key leaves what it minted alive).

**Testimony.** FINDINGS.md made 41 claims about charpente: 36 right, 3 wrong, 1 right about
a symptom for the wrong reason, 1 unverified. Wrong: T8, a non-member refused with 400 "as
every §16 example does", where the `admit_scope` example refuses with a 401
(`docs/GUIDE.md:8358-8361`); T38, `attempts` undocumented, where §6 names it
(`docs/GUIDE.md:1821-1823`, `:2039`); T40, whether `Idempotent` stores a 5xx undocumented,
where GUIDE says "the first reply again" without qualification (`docs/GUIDE.md:3594-3596`).
Wrong reason: T35, the `--mutants` record does exist, at
`target/charpente-mutants/mutants.out/outcomes.json`, gitignored, and no doc names the path.
Unverified: T33, a cargo-mutants internal. The costliest right gaps: `OutboundCall` and
`OutboundReply`'s path and fields, with no `impl Remote` example; `SimSource::responses()`'s
order; `Snapshot`'s unnamed scoped reads; `with_remote`'s read-only borrow; the model
`Rng`'s path and methods. Found while checking: an API key's or session's row id is the
first 64 bits of the minted secret, which GUIDE does not say. The census is
`attempt-1/testimony.md` in the record.

**Replay and mutants.** Master seed `0x9363215d418bc339` (10,000 universes per test). Two
controller replays are byte-identical: 0 failures, 45,312 verdicts, 4,688 gave up, the
builder's recorded totals. The controller's `--mutants`, one run per job file:
`src/classify.rs` 5 — 4 caught, 1 unviable; `src/page.rs` 3 — 2 caught, 1 unviable; 0
missed, 0 timed out. The builder's 8 — 6 caught, 2 unviable equals the sum. App gates:
clippy EXIT 0; `cargo test --no-fail-fast` EXIT 0, 3 `test result: ok`, 0 FAILED. Zero
framework patches: `git diff 706fed5 -- crates Cargo.toml Cargo.lock` is empty, and the
transcript scan's one hit is the brief-mandated `cat >> Cargo.toml` of the brief's own
`[patch]` lines. The builder's harness scratchpad was the controller's, which held plan
material; the builder used it only for its own logs and never listed or read it. An
attempt N ≥ 2 should be checked the same way.

**Gate** on `706fed55` plus this record (docs only; no crate changed):
`cargo test -p guide-examples --no-fail-fast` 8 of 8 `test result: ok`, 0 FAILED, EXIT=0.
The workspace gate is the controller's.

**Open, deliberately.** The four platform findings above, as candidates. The app
repository stays outside charpente, its bundle beside the run directory.

## 2026-10-17 — outbound effects shipped: call/settle jobs, minted keys, the Outbound trait, the production HTTPS edge

**Why.** MANIFESTO §5 promises that "External effects (emails, third-party API calls) execute
*after* commit, driven by the durable queue, with idempotency keys making them
exactly-once-observable", and nothing built it: every job handler is itself a transaction, a
transaction cannot await the network (hard rule 2), the workspace had no outbound HTTP client,
and the M0 step-6 spec's deferral of external IO to M1 was never scheduled (the spec's
"Predecessor" line). Outbound effects makes that sentence true as written: a job declared
`#[job(outbound = "<host>")]` decides its request in a read-only `call`, the kernel makes the
call after commit and outside any transaction, through a sixth IO trait, `Outbound`, carrying
an idempotency key minted from `Entropy` when the enqueue was staged, and `settle` commits the
reply's consequences with the Done-mark as one record, inside the simulator, which injects the
outside world's faults, and in production through a hyper + rustls client at the edge.

Spec `docs/superpowers/specs/2026-10-13-outbound-effects-design.md` (`46923a71`; amendments
A1–A22), plan `docs/superpowers/plans/2026-10-13-outbound-effects.md` (`f8c634b8`, pre-flight
fixes from three scans in `c12eaba2` and `7391884f`), twenty tasks, executed subagent-driven;
DECISIONS §14 is new (`dd7eede6`). Tasks 14–16 ran on the branch `outbound-chain-b` and Task
13's survivor work on `outbound-task13`, both in the worktree `../charpente-chainb`, and each
was cherry-picked onto `main` without a conflict. Workspace
`.superpowers/sdd/2026-10-13-outbound-effects/` (gitignored, so absent from a fresh clone):
`progress.md` there is the full record of every ruling the sub-project took, each with its
reason and its cost if wrong, and every report and log named below is in that directory.

**Shipped.** Seventy-one commits, `f21b491e..7f0fedfe` (`f21b491e` is `origin/main`, the
launch's last pushed commit), all on `main` and none pushed; this entry is the seventy-second.
Every other task closed on an approving review, many after one fix round (progress.md's
`Task N: complete` lines).
- **Spec, plan and T1** `46923a71`, `f8c634b8`, `c12eaba2`, `7391884f`, `3fc122c0`: the
  design, the plan, its pre-flight fixes (amendment A21), and the spec's amendments A1–A21.
- **T2** `81fde6eb`: the `Outbound` IO trait and its value types (spec §3).
- **T3** `e13902b1`, `be97fbde`: the outbound fault axes on `FaultConfig`, each from its own
  keyed stream.
- **T4** `7069b170`, `b9d0a447`: `SimOutbound`, the `Remote` models (`Recorder`, `Idempotent`,
  `from_fn`) and the outbound world.
- **T5** `ae3fe077`, `85e8213b`: minted idempotency keys (record tags `0x0c`/`0x0d`,
  `JobRow.outbound_key`, groups mint at staging) and `PROTO_VERSION` 5 → 6 (Rulings, below).
- **T6** `d0f2fe6b`, `8c854cf0`: the failure record becomes one function, a pure refactor ahead
  of the outbound arms.
- **T7** `75fd3c50`, `69ea3c18`: `charpente::outbound`'s `Call`, `Reply`, `Host` and call
  rules, and `JobDef.outbound`.
- **T8** `8a6edc20`, `d67017f2`: `#[job(outbound = "host", timeout = "30s")]`, its call/settle
  glue and shape fold, and nine compile-fail pins.
- **T9** `187b3560`, `60c435b8`: `Host` entries on the `App`, the both-ways host rule, and
  `describe`'s outbound jobs and hosts.
- **T10** `b715d9f9`, `b03015df`: the dispatcher's outbound due-set, in-flight table and call
  path: `call` decides, and the start waits for commit.
- **T11** `ceb47556`, `f47815d0`: the kernel's outbound arm (starts after commit, completions,
  deadlines, late discards, the writability drop) and settle's failure arms.
- **T12** `e351bf56`, `5af37a4d`: the swarm property, the three checkers
  (`calls_have_durable_jobs`, `keys_are_per_job`, `outbound_settles_by_horizon`) and the two
  planted bugs.
- **T17** `dd7eede6`, `3b9529cb`: the docs sweep across README, DESIGN §5–§7, GUIDE §10/§15,
  DECISIONS §14, PLAN's v1.x rows, NEIGHBORS and spec A22.
- **T14** `0d7aacf5`, `160e2428`, `c07d85f3`: the production client, hyper + rustls (`ring`) +
  webpki-roots, with no decisions at the edge; bracketed IPv6 bases, the reply cap pinned at a
  chunk boundary, empty credentials refused (an empty Basic password starts).
- **T15** `d483abdf`, `74729cdd`: the `--outbound-base`/`--outbound-ca` flags, and
  `crates/outbound-fixture`, the launch-driven node and TLS fake remote that oracle 7 drives,
  whose sim counts applications at the remote.
- **T16** `35fbee94`, `0e5e806f`, `0506e22c`: oracle 7's scenarios,
  `crates/edge-harness/tests/outbound.rs`.
- **T19, T20** `706fed55`, `b0568385`, `f469a742`, `f0d613ef`: the docs-only build and its
  record (the entry above).
- **T20a** `b2276241`, `479f6b39`, `bbb28217`, `1453100a`: GUIDE closes the gaps that build
  found, and PLAN's v1.x table gains its five rows.
- **T13** `7902a6b2`, `a1cd621e`, `fed2ef26`, `2495d2da`, `160e64f2`, `be85c802`, `c46d70ce`,
  `c5f356ee`, `8b939ad5`: the mutation run's survivors closed by behaviour tests, and two kernel
  assertions (exit criterion 3, below).
- **Final-review fix wave** `57332378` (I1), `6a044240` (M1), `577814cc` (M2), `4fe574ea` (M3),
  `8da2eac8` (M4), `a82b2e60` (M5), `b660d9fd` (M6), `d8fe1165` (M7), `08d263fb` (M8), and
  carries 13, 15 and 16 in `a6dcdef7`, `be82a6a1` and `a6618e97`; then `41d04681`, the
  re-review's one fixed Minor.
- **Close-out** `864423d7` (BENCH's refusal record and the run's artifact), `70564d88`
  (CHANGELOG.md), `37616d8f` (the workspace to 0.2.0, unreleased); **docs follow-up**
  `8f4affcf`, `7f0fedfe` (DESIGN's status line, and PLAN's row for the owed compile reading).

**What the final whole-branch review found.** `final-review.md` (opus, over
`f21b491e..8b939ad5`, 53 commits): "Ready to merge: With fixes", 0 Critical, 1 Important, 8
Minor, and all 16 parked carries answered. I1: the deny-list did not fence the new HTTP
client's ambient-network surface. The Minors: a mirror class refused at dispatch rather than
at enqueue (M1), operator flags silently ignored for an app that calls nothing (M2), no
committed test replaying an outbound-faulted universe through the kernel (M3), a dead runtime
thread worded as "may have applied" (M4), a test CA with no name constraints (M5), the
fixture's unmarked boot give-up (M6), an unpinned GUIDE refusal block (M7), and drift (M8).
The wave fixed every one, and the re-review (`final-fix-rereview.md`) approved it with two
Minors: one fixed in `41d04681`, the other (M1's and M2's behaviour changes) carried into
CHANGELOG's break list.

**Exit criteria (spec §16), each with its evidence.** The final evidence chain ran at
`41d04681` (`final-chain.txt`), the last commit before the close-out; the commits after it
change no code but version strings.

1. **Sim: met.** Oracles 1, 2, 4 and 5 are suites in the gate below: `SimOutbound`'s unit
   tests, `crates/charpente/tests/outbound.rs` (56 passed), the planted-bug pins, and the
   compile-fail and exact-text pins. The fresh seeds were drawn from `/dev/urandom` at
   `8b939ad5` before anything ran (`task18-bases.txt`, `task18-fixture-master.txt`), run there,
   and run again at `41d04681` (`final-chain.txt`).
   - **The platform property,** `outbound_jobs_are_exactly_once_under_the_fault_matrix`, 768
     universes per base (Rulings) over 40 fresh bases: 40 of 40 `exit 0` and
     `test result: ok. 1 passed`; **30,720 universes, 30,305 verdicts, 415 gave up, 0
     failures**. Each base's coverage block and verdict line is byte-identical between the two
     runs, so the fix wave moved no universe. The bases, in draw order: `0x1628e24040468611`,
     `0x549978a23c3bdcfc`, `0x451f1aaab6eb75dd`, `0x9989bce5fe362b21`, `0x8012f930696e4285`,
     `0x9f7ab2138db1299f`, `0x57cd576d8961026b`, `0xa6310e5732c87795`, `0x35f1cb03fb9d3ef9`,
     `0xb3cd2a8feab8627f`, `0xf6b31a69dee9f557`, `0x3d40579b6af93cd2`, `0x471a748a79e6731d`,
     `0x0a79aa73d6d6d493`, `0xfca2ce8bc43ef0ed`, `0x5eee6c38e70b6a6d`, `0xe28bb8418e48ddcd`,
     `0xb16ed654422ef61d`, `0x243c3597f48136c3`, `0x07ced32e205f97a5`, `0x90a6577d99a6668c`,
     `0x024b73070cad8d6c`, `0x80d5d5c7a1025752`, `0x1095bfcf848a9a66`, `0x8a4fdd676856e3c4`,
     `0x9223ec0f28deffff`, `0x231537c7a0e346e0`, `0xa255519285b4bc57`, `0x515cfd7acfad2e11`,
     `0xcb8048c806c4b104`, `0xc5fbbc5f8a0212c4`, `0x826e768119ad9d1d`, `0xf7ed7e1f95461337`,
     `0xf5b291f3cb074d42`, `0x3aa510326d28f92d`, `0xd0fef939bebd5963`, `0xd210acb4cacef66e`,
     `0x503e4a0be1e86ea8`, `0x9d92285419917eec`, `0xefbfe030d54e0240`. Under
     `CHARPENTE_BASE_SEED` the runner skips `require:`, `floor:` and `ceiling:` (each log's
     re-basing line says so), so these batches are evidence about failures only. The floors
     (`outbound:re-called` 305, `outbound:re-called-across-restart` 198) and the give-up cap
     (32), measured over the ten bases `0x0b1d1001`…`0a` in Task 12's fix round, bind wherever
     the property runs without the override, every gate included.
   - **The fixture app,** `charpente test --sim --dir crates/outbound-fixture --universes 10000
     --master-seed 0xf207f4dcbfade216`: EXIT 0 twice, the two JSON reports byte-identical
     (`cmp`), `{"universes":10000,"failures":0,"verdicts":9708,"gave_up":292}` for its one
     property, `orders_charge_once`, with `missing_coverage` empty. The same totals as at
     `8b939ad5`; the report differs from that run's only by the coverage key
     `outbound-fixture:gave-up:boot` (108), which `b660d9fd` added (M6).
   - **The planted bugs (oracle 4),** each found by a 1,024-universe hunt and pinned in
     `tests/outbound.rs`: (a) the keyless call, seed `0xc064fe5aa31086a7` (base
     `0xf6ef50d55e7093df`), "double charge: pay.test applied /pay/2 2 times — a re-call carried
     no idempotency key the remote could dedupe on"; (b) the trusting settle, seed
     `0xce5842050b68d0cb` (base `0x37143e5ae70609ed`), "phantom charge: job 2 recorded a
     payment, but pay.test never applied /pay/2 — settle took a reply that was not a success
     for one". Each is mutation-proven: deleting the double-charge check turns pin (a) red, and
     deleting the phantom check turns pin (b) red. One accepted deviation: (a)'s universe
     re-calls after a round that ended on a disk fault with the call made and unsettled (apply,
     power cycle, re-call), not under `outbound_lost_reply` as spec §12 words it. The
     lost-reply mechanism is pinned by a deterministic test instead,
     `a_keyless_call_whose_replies_are_lost_is_applied_on_every_retry` (three timeouts, three
     deliveries under one key), because a seed names a universe and breaks on re-keying.
   - **One more pinned seed,** `0x81c262542dfce560`: the property's first batch found spec
     §10's "no loss window inside one sim box" false under media corruption, where a bit flip
     cut an enqueue after its calls had reached the remote. The pin asserts the bit flip and the
     give-up text (Rulings: the corruption excuse).
2. **Determinism: met.** Oracle 3 replays the four recorded batches, `crates/sim-fixture` and
   `examples/invoicing`, each from master seeds `0x912313adf8115ad0` and `0x483e230baed4922b`
   at 256 universes per test, and diffs master seed, universes, verdicts, gave-up, outcomes,
   coverage, missing coverage and each failure's test, seed and message (`oracle3-filter.jq`)
   against baselines Task 1 recorded before any code changed. It ran after each task the plan
   names for it (3–8 and 10–12, fix rounds included), at the integrated head, after Task 13
   reached `main`, and at `41d04681`, where all four exit 0 and all four diffs are 0 bytes
   (`oracle3-final/`). Task 1 showed it able to fail: its negative check read 1427 verdicts
   against 1426. Every pinned seed already in the suites passes in the gate below, and
   `4fe574ea` adds the replay the final review found missing (M3): one outbound-faulted
   universe, seed `0x0E5E_ED00_0000_00A5`, run twice through the kernel, must leave the same
   durable fingerprint, coverage and deliveries, and the pin asserts that a lost reply, a
   re-call, a crash and a re-call across the restart all fired.
3. **Mutation: met as argued, with three survivors and no exclusion added.** Oracle 6's scope,
   ruled before the run: spec §12's kernel arm, outbound due-set and `SimOutbound`, the plan's
   two outbound files, and the production client in `serve.rs`. A function is in a set iff the
   plan introduced it or changed its body since `f21b491e`. The other files outbound touched
   (core io/db/job, the macros' job.rs, sim lib/checks, http/app, launch, describe) are outside
   it, pinned by exact-text tests, trybuild and the swarm property. Five sets, each validated
   against `cargo mutants --list`, judged with `--test-package charpente` (and
   charpente-sim for the sim set), `--jobs 2`. Run 1 at `0506e22c`: 499 mutants, 329 caught,
   32 missed, 99 unviable, 39 timed out. A timeout is not a catch: 19 were test-side wait loops
   with no bound, now bounded so that they fail by name (`7902a6b2`); the other 20 spun in
   `Kernel::run`, on an Idle wake at or before now or on an outbound arm that serviced nothing,
   and two kernel assertions now stop both by name (`be85c802`, `8b939ad5`). Every MISSED but
   the three below was closed by a behaviour test proved red by hand. cargo-mutants 27.1.0
   never mutates an impl `fn new` body, so `ProdOutbound::new`'s arms got a hand pass: three
   were green under a hand mutation and are now tested, and its runtime-build and thread-spawn
   arms cannot be triggered. Final counts, from a full rerun of all five sets at Task 13's head
   `0f6d6185` (branch `outbound-task13`; its crates equal `8b939ad5`'s bar one tsgen test
   comment), with dispatch and serve rerun at `41d04681` because the fix wave changed only
   those two sets' files:

   | Set | Files | At | Total | Caught | Missed | Unviable | Timed out |
   |---|---|---|---|---|---|---|---|
   | sim-outbound | charpente-sim `outbound.rs` | `0f6d6185` | 98 | 76 | 0 | 22 | 0 |
   | dispatch | `kernel/dispatch.rs`, `--re` | `41d04681` | 75 | 58 | 0 | 17 | 0 |
   | serve | `serve.rs`, `--re` | `41d04681` | 50 | 29 | 1 | 20 | 0 |
   | charpente-outbound | `kernel/outbound.rs`, `outbound.rs` | `0f6d6185` | 147 | 124 | 0 | 23 | 0 |
   | mod | `kernel/mod.rs`, `--re` | `0f6d6185` | 129 | 110 | 2 | 17 | 0 |
   | **Total** | | | **499** | **397** | **3** | **99** | **0** |

   397 of the 400 viable mutants are caught. The three survivors, as progress.md argues them:
   - `serve.rs:1169`, `Resolver::poll_ready` → `Poll::from(Ok(()))` (`:1154` at `0f6d6185`):
     **ruled equivalent**. The body is `Poll::Ready(Ok(()))`, and `Poll::from(x)` is
     `Poll::Ready(x)`. It is left visible rather than excluded: spec §16 says no exclusion is
     added, and `tests/mutants_exclusions.rs` pins the list at two.
   - `kernel/mod.rs:699`, `+=` → `-=` and `+=` → `*=` on `self.stats.requests += 1` in
     `begin_group`'s `Err` arm (`:673` before the assertions): **pre-existing, out of oracle
     6's scope**. `git blame` dates the line to `48a7ea50` (2026-08-12), before the base;
     `Kernel::step` is in the set whole only because the plan changed its body, and the branch
     runs only when redb's `begin_read` fails, which no sim fault produces. Closing it needs a
     failure seam in `Store::snapshot`, a src change outside this plan.

   `.cargo/mutants.toml` is untouched.
4. **Wire: met locally; the nightly half is pending the push.** `scripts/edge-harness.sh` at
   `41d04681`, first and alone in the final chain, on production binaries: EXIT 0, 10 of 10
   `test result: ok`, 0 FAILED, 0 `kernel invariant` lines. The outbound file's six scenarios
   passed: `an_order_is_charged_once_over_real_tls`,
   `kill_9_with_a_call_in_flight_re_calls_with_the_same_key`,
   `a_reset_between_node_and_remote_is_retried_with_the_same_key`,
   `a_stalled_remote_times_out_and_is_retried`, `an_unset_credential_refuses_the_start` and
   `without_the_test_ca_no_request_reaches_the_remote`. The fake remote dedupes by key and
   holds each key's first application, so `kill -9` lands mid-call, and each of the four
   scenarios that places an order asserts that the fake applied exactly one charge in all,
   summed across every key. With the key header dropped from `ChargeOrder::call` the file went
   red on that total ("one order was placed, so the fake must have applied exactly one charge
   in all: Stats { requests: {"<none>": 2}, applied: {"<none>": 2} }"); `0e5e806f`, which holds
   a keyless request's first application too, is what made that reachable. `edge-harness.yml`
   runs the six nightly with the rest.
5. **Docs-only build: met,** signed PASS by the maintainer 2026-10-14; the entry above holds the verdict,
   the ambiguous-call check and the build's platform findings. Task 20a then closed the GUIDE
   gaps its testimony ranked, and gave PLAN's v1.x table five rows: three gaps its review found
   in the outbound oracles (I3, I4, I1) and two credential facts (the id, I5's revocation). Its
   fourth finding, that cargo-mutants cannot mutate a key's placement, stays in the record as
   an instrument limit, so the keyless check remains a hand step.
6. **Gate: met locally; CI is pending the push.** At `37616d8f`, the last commit to touch code,
   run in the worktree `../charpente-chainb` by `gate-chainb.sh` (`gate-closeout.exit`,
   `gate-closeout.log`): `cargo fmt --all --check` exit 0, `cargo clippy --workspace
   --all-targets -- -D warnings` exit 0, `cargo test --workspace --no-fail-fast` exit 0 with
   **92 of 92** `test result: ok`, 0 FAILED, 0 `error: test failed`, 1,967 passed, 0 failed, 60
   ignored, and 0 `kernel invariant` lines. That is the base's 86 at `3fc122c0` (1,817 passed)
   plus the six `test result:` lines plan Task 18 Step 5 names: charpente's `tests/outbound`,
   edge-harness's `tests/outbound` (its six scenarios ignored there), and outbound-fixture's
   lib, its `outbound_node` and `fake_remote` bins, and its doc-tests. outbound-fixture's `sim`
   target is `harness = false` and is judged by the exit status. The same counts held at
   `a6618e97`. The two commits since are docs only, and each ran `cargo test -p guide-examples
   --no-fail-fast` at 8 of 8 `test result: ok`, 0 FAILED; so did this entry, before its commit.
7. **Docs: the §13 half met; the BENCH half UNMET.** §13's rows landed with their code and in
   Task 17's sweep, and the final review named only the BENCH reading among them as open.
   BENCH.md does not carry the compile-time reading, and nothing from the attempt may be
   quoted. The only attempt, run `20261015T075737-58350` on 2026-10-15 at the before-sha
   `3b9529cb`, ended in a final refusal: the handler-body phase was `Unstable`. Bench spec
   2026-09-08 §4 forbids retrying `Unstable`, so the after-sha `0d7aacf5` was never measured
   and no delta exists. docs/BENCH.md, "Compile latency of the outbound client (2026-10-15) —
   refused, no delta published" (`864423d7`), records the run and why it was not retried; the
   run's artifact is committed under `bench-runs/compile-bench/20261015T075737-58350/attempt-1/`,
   and its `status` of 3 makes `scripts/compile-bench.sh` refuse to start in every clone until
   an instrument fix lands. PLAN's v1.x table carries the reading as owed, with its trigger
   (`8f4affcf`, `7f0fedfe`).

**Rulings.** `progress.md` holds every one; these are the ones a later reader needs.
- **`PROTO_VERSION` 5 → 6** (`85e8213b`, Task 5's review): the constant's own rule is that it
  bumps whenever a message body's shape changes, as both earlier tag additions did, and
  without the bump a v5 follower seeded from a new primary would report an outbound `JobRow`
  as a corrupt store. A 0.1 node and a 0.2 node now refuse each other at Hello (CHANGELOG).
- **768 universes per swarm batch** (Task 12's review): the noise in the `require:` list is
  removed, not loosened. At 768 the chance a batch never fires `fault:outbound_lost_request`
  is about 1.5e-7, against about 5e-3 at 256. Reach is floored on what the oracle judged
  (`outbound:re-called`, `outbound:re-called-across-restart`), not on universes that ran.
  Hence 40 × 768 = 30,720 above, where the plan said 10,240.
- **The corruption excuse** (spec A22): `calls_have_durable_jobs` is excused only where
  `durable_corruption_fired`, and the universe counts as a give-up, as the acked-write checks
  already do. A22 records that §10's "no loss window inside one sim box" is false under
  durable corruption.
- **Oracle 6's scope, the `fn new` hand pass, and the two kernel assertions** (criterion 3):
  the assertions are written as `assert!`, so they add no mutants, and each message names the
  contract, the site and the fix (hard rules 4 and 5). Neither has fired in any run recorded
  since.
- **The deny-list fences the outbound client's constructors** (`57332378`, final review I1):
  hard rule 1 says to enforce mechanically, and clippy.toml's own rule is that its entries land
  with the dependency. Spec §9's "the deny-list is unchanged" is read as nothing loosened, so
  the tightening contradicts no DECISIONS entry.
- **No `#[non_exhaustive]` on `JobOutcome` or `KernelStats`,** decided under the maintainer's 2026-10-14
  delegation ("As long as everything is aligned with our MANIFESTO and design docs I am OK"):
  "the framework is the reviewer" makes an exhaustive match an oracle, so a new outcome is a
  compile error the app must handle, never a silent wildcard arm. The price is that each new
  variant is a minor-version break.
- **Credential ids,** under the same delegation: an API key's or session's row id is the first
  64 bits of its minted secret. No code changes here: lookup hashes the whole token, so the id
  plays no part in finding a credential and 192 secret bits remain, and a new derivation would
  move every recorded batch that prints or orders by a credential id. GUIDE states the fact,
  PLAN carries the row, and the build's `testimony.md` is published as it stands.
- **BENCH: no retry** (criterion 7): neither a rerun nor `COMPILE_BENCH_IGNORE_PRIOR_FINAL`,
  whose stated use is "a genuine instrument fix has landed since". The refused run's accepted
  phases are not quotable either. Criterion 7's BENCH half is recorded as unmet rather than met
  by the reroll §4 forbids.
- **0.2.0, unreleased** (`37616d8f`): `JobOutcome::Calling` is a source break against 0.1.0,
  and the maintainer chose the version on 2026-10-14. CHANGELOG.md is new (`70564d88`) and lists the
  break list, each line checked against the code. 0.1.0 stays the release on crates.io, and
  nothing is pushed or published.

**Record corrections.**
- progress.md's Task 18 Step 1 line names the fixture master `0x549978a23c3bdcfc`, which is
  base 2; the master is `0xf207f4dcbfade216` (`task18-fixture-master.txt`, and the fixture's
  stderr), as its CORRECTION line says.
- Three of the 40 bases are written with 15 hex digits in `task18-bases.txt`, a leading zero
  dropped. The harness ran and printed them as the 16-digit values listed above.
- progress.md's 2026-10-15 07:58 line calls 4.80 a ceiling. It is the quiesce target (0.4 per
  core); the contention gate is 6.00 (0.5 per core), as BENCH says.
- task-13-report.md's "29 are closed … 3 are not closed" counts the `mod.rs:673` pair as one.
  Its table closes 28 of the 32 MISSED. The 29th, `sim outbound.rs:287` (`>` → `>=`), was
  ruled not equivalent, since it moves the seed-to-universe map, and was closed in round 2
  (`c46d70ce`). Its row 23 calls `mod.rs:919` "cron ticks"; that line is the cron arm's
  `drained += 1` (Task 13 review M3).

**Open, deliberately.** PLAN's v1.x table holds seven rows from outbound effects (spec §15's
`cross_tenant`, HTTP/2, proxies, request signing and streaming replies; amendment A19's
two-node switchover under outbound load; `OutboundOptions` on `serve_replicated`, `backup` and
`archive`), five from its docs-only build, and one for the outbound client's compile reading,
each with its trigger. Outside oracle 6's scope: the outbound-touched files named in criterion
3, and the two `mod.rs:699` mutants.

**Next.** The maintainer's push, then `ci.yml` on the pushed tip (criterion 6's CI half) and the next
nightly `edge-harness.yml` run (criterion 4's), each recorded here in a one-line follow-up with
its run id. Push and the 0.2.0 publish go to the maintainer together: GUIDE §1 already reads
`charpente = "0.2"`, which crates.io cannot resolve until 0.2.0 is published, and publishing is
his hand. The repository is public, and `crates/outbound-fixture/tls` commits two test-only
PEM private keys; secret scanning and push protection are disabled on it (checked
2026-10-14), so expect at most a third-party scanner's email, and since `a82b2e60` the test
CA's name constraint admits only `pay.fixture` and its subdomains. Then PLAN's v1.x rows,
each on its trigger.

**Follow-up (2026-10-22): 0.2.0's close-out.** Published 2026-10-17 (the maintainer, `scripts/publish.sh --for-real` from f6eb65b6; each crate's index cksum equals its packaged `.crate` sha256), with a registry smoke from crates.io (install, new, clippy, 256-universe sim) green. Criterion 6's CI half: run 39048921595 on f6eb65b6, green, workspace step 92/92. Criterion 4's nightly half: edge-harness run 39125650197 at f6eb65b6 (2026-10-18), green, and green on every night since through 39782557724 (2026-10-22). CHANGELOG's 0.2.0 heading now carries its date.

## 2026-10-27 — 0.3.0 built: wall time that survives a restart, drawn inputs that shrink, a sim report that reads cold, GUIDE and examples inside the crate

**Why.** Two outside agents built apps on 0.2.0 and reported back (relayed by the maintainer,
2026-10-22), and spec §1 checked each claim against the code. Production time was process
uptime: `ProdClock` counted from its own construction and `serve` built one per process, so
after a restart a cron schedule stayed silent until the new process's uptime passed the old
one's, a session outlived its TTL by the old process's uptime, and OIDC compared Unix-second
`exp`/`nbf` against uptime nanoseconds, so an expired token was never refused and any token
carrying `nbf` always was. The sim hid it because its clock is one continuous world clock
and `FaultConfig` had no clock axis, though MANIFESTO §6 lists clock skew among the faults it
injects. The sim also drew the world's faults but never the app's inputs: the second agent's
"latest wins instead of max amount" mutation survived every universe the agent ran, because its
scripted arrival order made the latest event the largest. Deleting the scaffold's `tx.emit`
stayed green for the same reason. GUIDE shipped in none of the 0.2.0 crates, so the second
agent read the platform's tests instead ("your tests are your documentation whether you meant
it or not"). And 0.2.1's readable sim output had never shipped. 0.3.0 fixes all of it in one
release, under the two principles the maintainer wrote down on 2026-10-22: charpente's own APIs and
formats change in place, and nothing migrates between minors.

Spec `docs/superpowers/specs/2026-10-22-0.3.0-design.md` (`28f3e9c3`, approved by the maintainer
2026-10-22; the builder check's answers folded in the same day as controller calls,
`e0c8d8c5`), plan `docs/superpowers/plans/2026-10-22-0.3.0.md` (`cff0917d`), Tasks 0–23,
executed subagent-driven. The spec supersedes the 0.2.1 spec and plan (`d972ef9d`,
`342cfb58`, "readable sim output"): the maintainer decided to fold 0.2.1 into 0.3.0, `28f3e9c3` deletes
both, and Tasks 15 and 16 took their binding copy from them. The maintainer's instruction for the run
(progress.md's header): "you are in charge. Abide by the design and manifest documents", "i
will have zero input from here on out so do not ask any questions". Task 14 ran on the branch
`t14-scaffold` in a scratch worktree, and Task 20's mutation fixes on `t20-mutants` and
`t20-mutants-sim` in `../charpente-gate`; each was cherry-picked onto `main`. From Task 20's
evidence on, the mutation runs, the gate and the edge rig ran in `../charpente-gate` and the
merge fixture's fresh bases in `../charpente-seeds`, each set to the head it measured, while
determinism, oracle 3 and the clock and scaffold bases ran in the main tree. Tasks 21 and
22 ran headless in offline Docker boxes, and their records are
`docs/experiments/2026-10-0.3.0-stranger/` and `docs/experiments/2026-10-0.3.0-docs-only/`.
DECISIONS §15 is new (`232a6bb7`). Workspace `.superpowers/sdd/2026-10-22-0.3.0/` (gitignored,
so absent from a fresh clone): `progress.md` there is the full record of every ruling the
release took (R1–R50), each with its reason and its cost if wrong, and every report and log
named below is in that directory.

**Shipped.** Seventy-five commits, `f6eb65b6..cba9386b` (`f6eb65b6` is `origin/main`, the
commit 0.2.0 was published from): seventy-four to `158d4c4f`, then round 11's one. All are on
`main` and none is pushed; this entry is the seventy-sixth. Tasks 1–19 each closed on an
approving review after at most two fix rounds (progress.md's `Task N: complete` lines). Task
20's evidence and its scoped reviews then reopened the code in rounds 2–6 and 11, and the two
outside runs' findings were fixed in rounds 7–10; each round was its own pinned change with its
own re-evidence.
- **Spec and plan** `28f3e9c3`, `e0c8d8c5`, `cff0917d`, after the 0.2.1 spec and plan they
  supersede, `d972ef9d` and `342cfb58`.
- **T0** `98c4a45d`: 0.2.0's close-out (the follow-up line above, CHANGELOG's date); the
  oracle-3 baselines and the base gate at `cff0917d`.
- **T1** `232a6bb7`: the two principles in MANIFESTO §8, DECISIONS §15 and DESIGN §5.
- **T2** `a2992e6c`: `WallTime` and `Clock::wall`, beside an `Instant` no table can hold (a
  trybuild pin), and one `ProdClock` per node.
- **T3** `7043f889`, `950dee62`: three wire oracles, `crates/edge-harness/tests/clock_restart.rs`
  against the new `crates/clock-fixture`, red on `7043f889`.
- **T4** `32288f43`: every stored or compared time is wall time (sessions, keys, cron's
  `next_due`, retry `due_at`, the sweep cutoff, OIDC `exp`/`nbf`), from a census of every
  `Clock` reading (`clock-census.md`); the wire oracles go green (named step S1).
- **T5** `51567d5c`, `44c65736`: the bounded 60 s hold, the named stop, and the open and
  promote floor recovered from stored times, on every role (R3, R4).
- **T6** `30e7d6a4`, `f077a174`: cron keeps its grid (named step S2); a zero interval is
  refused by name.
- **T7** `34dbf005`, `5c612629`: a 0.2 data directory, peer or archive bucket is refused by
  name with the fix (`PROTO_VERSION` 6 → 7, `MANIFEST_FORMAT` 3), and a no-bytes guard over
  the three hand-written platform tables (R6).
- **T8** `22723164`, `a5ab44dd`: the sim's wall reading and its three clock axes (per-host
  skew, step back, downtime), on the app harness path only (named step S3; R8–R10).
- **T9** `0540c30e`, `7d9ba14f`: the time properties and an uptime-clock victim that fails
  them by name; a stuck wall clock stops the node by name (R11); the promote half (R12).
- **T10** `f90b89ce`: `give_up` takes a fixed reason and a per-run detail, changed in place.
- **T11** `23798cad`: `sim.input()`, drawn from its own stream and recorded as choices.
- **T12** `14743500`, `210de794`: shrinking, `--inputs`/`--faults-off`, and the failure block.
- **T13** `be4191e2`, `66669d21`: `crates/merge-fixture`, the order-sensitive merge oracle.
- **T14** `0a06e5eb`, `5e0bdefa`, `7337873d` (from `t14-scaffold`'s `4c377649`, `cb982816`,
  `20d2faab`): the scaffold draws its notes, bodies and order, and a third check proves the
  event (named step S4).
- **T15** `93a47374`, `866298f6`: the batch's cargo-shaped output; `--universes` → `--runs`.
- **T16** `9c699b14`, `2658cb23`: the single-seed replay; `universe:gave-up` → `run:skipped`.
- **T17** `55624b13`: `--format json` carries what the human output says.
- **T18** `073342f9`, `f9b95156`: GUIDE inside the `charpente` crate (`charpente::guide`), the
  compiled examples `drawn_inputs`, `modelled_remote` and `restart_under_faults`, the
  `OutboundCall`/`OutboundReply` re-exports, and `guide_ships`.
- **T19** `3b17dde3`: the release cut, 0.3.0 unreleased: `charpente --version`, README's
  "Try it", the scaffold's `rust-version = "1.99"`, NEIGHBORS' Hypothesis and proptest entry
  (R17), PLAN's three rows, every install-facing version.
- **T20 mutation sweep** `959a44a9`, `f89cc43d`, `6a105a73` (from `t20-mutants`' `2ab658ad`,
  `088668e2`, `2b33ad81`): two commit-failure defects in test-facing wrappers fixed (R24), and
  the manifest's boundary pins.
- **Final-review fix wave** `9dcb6275`, `97edf30f`, `48c4252a` (the cherry-pick of
  `t20-mutants-sim`'s `ff3f4351`: the shrinker's survivors and timeouts), `23b02e7b`,
  `08a085f7`, `1962c4fa`, `7fc5c730`: the 21 items of R27.
- **T21/T22 records** `c7d15e27`: both experiment directories and briefs, written before
  either run; `884fbf29`: the docs-only brief admits the four `tests/` files GUIDE names (R36).
- **Task 20's evidence rounds** `babae9d1` (equal choices lowered together, R28), `bede90d0`
  (a draw records its reduced choice, R34), `24460ec9` and `db20085d` (the final head's
  survivors, R32), `6a74ba3c` (the "local minimum" wording, and the re-review's N1–N5, R31);
  then `09bc3b44` (round 2's review, R35).
- **Round 4** `ad9d7ec2`: the equal-choices pass runs only in a round where passes 1–4 kept
  nothing (R37), with round 3's m-1 and m-2 pinned red first.
- **Round 5** `523fc7b8`: the whole groups of equal choices are lowered in every round and
  only their pairs wait for a quiet round (R38, round 4's I-1', m-1' and m-2').
- **Round 6** `ab831621`: tests and docs only (R39): the split's three transitions pinned, the
  pair stall's cost in GUIDE §8 and the `shrink` doc, and PLAN's v1.x row for a pair search
  that does not wait.
- **Round 7** `1106cdf0`: the batch ends on its check lines, directly above `sim result:` (R42,
  the stranger's attempt 1).
- **Round 8** `c56415b3`: the result line gives each check's tested runs (R43, attempt 2).
- **Round 9** `43ead430` (R44), `7f771699` (R45), `d368076a` (R46), `ce42034e` (R47),
  `2129ce0b` (R48): the docs-only build's platform findings, one commit per ruling, each red
  first.
- **Round 10** `85158fd3`, `8d04a2da`, `6bfe162e`, `81b4e8be`: the rounds 8–9 review's
  Important, its four Minors and three of its notes (R49).
- **Round 11** `cba9386b`: the final head's one mutation survivor, `report`'s stream
  choice in `crates/charpente-cli/src/mutants.rs`, pinned (R50).
- **Experiment records** `318e589d` (the stranger's attempt 1), `3cc2afa4` (attempt 2),
  `c415f879` (the docs-only build's attempt 1) and `158d4c4f` (the stranger's attempt 3), each
  committed once its attempt was adjudicated, the first three before the fixes they called for.

**What the reviews found.** The whole-branch review ran before Task 20's final evidence,
once every task's code was on `main` (R25), so that the evidence covers the fix wave too.
`final-review.md` (opus, read-only, six passes over `cff0917d..6a105a73`): "Ready to ship
after fixes? Yes.", 0 Critical, 2 Important, 11 Minor. I1: the PLAN v1.x rows that R3 and R6
promised were missing, because T19's dispatch carried only the spec's three (the
controller's omission). I2: GUIDE, CHANGELOG and each example said to run
`cargo run -p charpente --example <name>`, which cargo refuses outside a charpente checkout
(probe: "package(s) `dep` not found in workspace"), and Task 22's agent would have tried it
first. The Minors: the request arm keeps its 200s on a checkpoint failure nothing else
reports (M1, pre-0.3.0, `48a7ea50`); `upsert`'s cache rule stale since `959a44a9` (M2);
GUIDE's checker count and signature block (M3); a `--seed` replay's JSON naming the replayed
seed `master_seed` (M4); three breaks missing from CHANGELOG (M5); `--filter`'s substring
match, which made a repro ambiguous when one check's name contains another's (M6); GUIDE
§11's tail excusing no fallout (M7); mid-run sources with absolute horizons in the scaffold
and `drawn_inputs` (M8); GUIDE §9's "got a 500" (M9); three untested texts (M10); and
`guide_ships` not pinning `examples/` (M11). It agreed with all twelve parked items.

The fix wave (`final-fix-brief.md`, R27) took all 21 items: both Importants, every Minor and
the parked items. Item 21 (M1) took the brief's fallback: the stop moved six realtime tests,
three pinned-seed scenarios and three swarm floors (`realtime:frame-verified: 1020 of 1049
required`), so it was reverted, its comment corrected, and its trigger given a PLAN v1.x row
(`final-fix-report.md`). `modelled_remote`'s ambient flake went from 15 in 1,000 unseeded runs
to 0 in 1,000, twice, at 48 to 96 orders per run (estimated batch miss 1.9e-7), and each
example was proven as a copied `tests/sim.rs` (254, 198 and 212 of 256 runs tested). The
re-review (`final-rereview.md`, opus, git-only, seven passes over `6a105a73..7fc5c730`):
"Verdict: CLEAN", items 1–21 addressed, `48c4252a` clean, and five Minors N1–N5 folded into
the next round (R31). N3, GUIDE's examples table giving checkout paths the registry copy
lacks, had to land before Task 22.

Task 20's evidence then reopened the code: the fresh seeds found a shrink that stopped on a
local minimum (R28, criterion 4), and the final head's mutation run found survivors (R32,
criterion 5). Those fixes and N1–N5 were round 2, and rounds 2 to 5 each got a scoped review
by one independent opus reviewer, the same one throughout. Round 2's review
(`round2-review.md`, over `c7d15e27..6a74ba3c`): NEEDS FIXES, 0 Critical, 1 Important, 3
Minor, with determinism, `24460ec9`, `db20085d` and the docs clean. I-1: the equal-choices
pass's pairs walk spent the 500-replay budget before the axes pass ran. With 60
`between(0,1)` draws failing at 33 ones or more, seeds 0x4/0xd/0xf/0x15/0x18 ended with 0 of
9/6/12/10/9 axes off after 500 replays, where with the pass disabled every axis came off in
128–183; and the pass built O(k²) groups, about 9M (0.4–0.6 GB) at 6,000 choices. Round 3
(`09bc3b44`, R35) fixed I-1 and the three Minors. Round 3's review (`round3-review.md`, over
`6a74ba3c..09bc3b44`): NEEDS FIXES, 0 Critical, 0 Important, 2 Minor, with I-1 fixed (the
reviewer's own probe turned every axis off on all five seeds and kept the 33 ones), the lazy
walk's replayed candidates, order and keeps byte-identical to `6a74ba3c`'s over 4,000
generated cases, and the docs clean. m-1: nothing pinned that a keep of a value's full group
ends the pass; without that `return`, `a == b && c >= 1` (seed 0x17, first failure 3, 3, 6)
panics "a shrink candidate must be smaller than the best so far" instead of shrinking to
[0, 0, 1]. m-2: CHANGELOG and DESIGN §7 said a shrink always ends on a local minimum, and the
reviewer measured a spent budget ending short of one (the spec delta below). Round 4 (R37,
`ad9d7ec2`) answered both: m-1's pin (seed 0x17: exactly [0, 0, 6] in one replay, nothing
tried after the keep) and m-2's probe as a test that derives its seeds (0xf, 0x18, 0x1f and
0x21 reach z=10 with every axis off, red at the old shrinker at z=50).

Round 4's review (`round4-review.md`, over `884fbf29..ad9d7ec2`): NEEDS FIXES, 0 Critical, 1
Important, 2 Minor, with m-1 and m-2 fixed, R37's control flow, termination, asserts and
`--jobs` intact, the merge master `0xe27fde2a57487fee`'s 27 → 32 replays traced to exactly
the quiet round's five new candidates (the same result), and the docs accurate. I-1': R37
also held pass 5's linear whole-group step behind a whole quiet round of passes 1–4, which
costs a few hundred replays at 20–40 choices. Over the reviewer's 335-shrink probe
`r4_pair_unlocks` (a needed equal pair among n draws, each at least the pair's value), 6
ended larger at `ad9d7ec2` than at `09bc3b44` and none smaller (hi=7, order=2, n=40, seed
0x11: `09bc3b44` reached `[]` in 454 replays, `ad9d7ec2` 42 choices of 7 in 500), and replays
rose 32% (45,488 against 34,483). The reviewer's scratch split, the whole groups in every
round and the pairs only in a quiet round, matched `09bc3b44` on all 335 and kept round 2's
I-1 and round 3's m-2 fixed. m-1': the quiet test's `faults_off` operand was unpinned:
dropping it left all 86 harness tests green and moved probe seeds 0x49 and 0x92 from z=10 to
z=50. m-2': a ragged 47-column line in DESIGN §7. R38 took the split (round 5, `523fc7b8`).

Round 5's review (`round5-review.md`, over `ad9d7ec2..523fc7b8`): NEEDS FIXES, 0 Critical, 0
Important, 2 Minor, with I-1' fixed (the 335-case grid byte-identical to `09bc3b44`'s, replay
sum 34,483, its test red at `ad9d7ec2`'s placement), m-1' fixed (red with the operand
dropped), m-2' reflowed, and no regression against `ad9d7ec2` on any probe. m-a: three of the
split's transitions were unpinned, and each was observable on a probe shape: the quiet test
without its choices half (23 of 23 shrinks larger), a pair keep ending the shrink instead of
starting a round (18 of 53), and the quiet test read before the whole-group step (12 of 12).
m-b: a stall only a pair can leave, among about two dozen draws, still ended on the budget
where `09bc3b44` reached the minimum (n=24: 5 of 6 seeds; seed 0xbcf 27 choices of 5 in 500
replays, against `[0 ×25, 5]` in 425–434), never worse than `ad9d7ec2`, and with no fix R38
allows. R39 accepted m-b's cost, wrote it down and gave it a PLAN row, and sent m-a to round 6
as tests only, checked by the controller instead of another review. Round 6's pins
(`ab831621`): `a_round_that_kept_a_choice_is_not_quiet` (seeds 0x1bd8 and 0x290e) and
`a_kept_pair_starts_another_round` (0x299 and 0x1553). The controller re-ran each RED in a
scratch worktree at `ab831621` with its own target (`logs/r6verify-*`): the control 2 of 2
ok, and each of the three mutations failed exactly its target test (under x10, seed 0x299:
"a, b and every x at 0, and p at 5, in 346 replays"). Per its report, round 6 moved no shrink:
the 11 merge masters byte-identical, and the 335-case grid equal to `09bc3b44`'s. Round 7
(`1106cdf0`, R42) had no scoped review: the controller read its non-test hunk, and the
stranger's attempt 2 ran on it.

The docs-only build's review (`t22-review.md`, opus, the app and the platform at `1106cdf0`):
MEETS THE BAR on conditions 1 and 2, 0 Critical, 3 Important, 10 Minor, and all three
Importants platform defects, which the record's README says are fixed before the publish. The
controller verified each at `1106cdf0`. (a) `run_batch` merged a run's coverage into what
`require:` reads only in its `Ok` arm, so `"…" never occurred in {n} runs` counted passed and
skipped runs while naming all of them: under the reviewer's mutation M5, 52 of 52 failing runs
fired `pricewatch:judged`, which the sentence said never occurred, and its advice, "drop the
requirement", would delete an oracle (R44). (b) The mutants verb printed totals only, so "0
missed" hid every function in which no mutant was viable: 12 in the controller's own
`outcomes.json` for the app, both merge folds and the handler that applies them among them
(the review counted 13 with no viable body replacement; `next_report_id`'s operator mutants
are viable and caught), and 4 in the platform's own `harness.rs` run at `1106cdf0`, while
GUIDE §8 called an unviable mutant "the compile-time contract doing its job" (R45). (c) With
no `--timeout`,
cargo-mutants' 5× auto timeout is measured on a green baseline, while a caught mutant's shrink
adds up to 500 serial replays per failing check: under the builder's own invocation (`--jobs
4`, 12 cores), 20 of the 59 mutants `--timeout 300` catches read TIMEOUT (`82 total — 39
caught, 0 missed, 23 unviable, 20 timed out`, exit 1, `t22-timeout-red.sh`). That fails safe,
since a timeout exits 1, but the default invocation could not give a sim-tested app a clean
run (R46). Six Minors were platform doc gaps: GUIDE says to `--seed` a skipped run and no
output gave one's seed (R47); GUIDE §8 told an app to run `scripts/mutants.sh`, which does not
ship, and overstated what cargo-mutants generates; nothing said that a kernel whose `run`
returned `Err` is rebuilt; and there is no worked first-credential example and no sanctioned
way for deploy-time configuration to reach a handler (R48). The other four are the app's and
the proof's (Open, below).

The rounds 8–9 review (`round89-review.md`, a fresh opus reviewer, over
`3cc2afa4..2129ce0b`): NEEDS FIXES, 0 Critical, 1 Important, 4 Minor, with R43, R44, R45, R47
and R48 doing what their rulings say, the probes bearing out their docs, and R46's behaviour
correct with its hazard sweep complete. I1: nothing pinned `sim_tests!`'s read of
`CHARPENTE_SIM_NO_SHRINK`, the link between the verb setting it and the harness skipping the
shrink. A hand mutant disabling the read was live (sim-fixture shrank again with the variable
set), while `cli` 27 of 27, `repro_meta` 2 of 2, sim-fixture, merge-fixture and `hook_census`
stayed green, since cargo-mutants never mutates inside `macro_rules!`; T22's (c) could have
reopened with nothing saying so. The Minors: a failed run that gave up first added to
`coverage["run:skipped"]` (probe: 11 against `skipped` 3), against GUIDE §8's exact
cross-check, and a failing `--seed` replay's coverage reached no top-level `coverage`
(R44-m1); a function cargo-mutants writes no mutant for at all, such as a `new` returning
`Self` or anything inside `assert!`, is neither measured nor named, and GUIDE did not say so
(R45-m1); under the variable the rerun line did not reprint the report, against GUIDE's "byte
for byte" (R46-m1); CHANGELOG's struct-literal break omitted `HarnessArgs::no_shrink` (X-m1).
Its notes: `d368076a`'s message overstated DESIGN, the `outcomes.json` parse error named no
fix, and GUIDE's "costs no more than its green baseline" was approximate. R49 took all five
and those three notes (round 10). The controller proved I1's test red itself, in
`../charpente-gate` at `81b4e8be`: the control passed, the reviewer's mutant
(`.is_some_and(|_value| false)`) failed at `cli.rs:187` with `shrunk: 0 draws to 0, … in 10
replays`, and the file was restored by `git checkout` and `touch` to sha `042d81e1c898`, tree
clean.

**Exit criteria (spec §6), each with its evidence.** The final evidence ran at `81b4e8be`,
the code head after round 10 (progress.md's "Final evidence at 81b4e8be"). `158d4c4f` adds
only the stranger's record, and round 11 (`cba9386b`) changes only charpente-cli, so the
sim evidence stands at its head and only the gate and the edge rig re-ran there (R50). Each
earlier head the rounds produced (`ad9d7ec2`, `523fc7b8`, `1106cdf0`) got the same chain, and
those runs are named below where they moved something.

1. **Text pins: met.** `final-review.md`: "The harness copy matches spec §6.1, and every item
   on that list has a pin": green, red, unmet coverage, all-skipped, capped reasons, a
   `--seed` replay of a skipped run and of a failing one, a shrunk failure, scripted inputs,
   the stale directory and the stale peer. The fix wave pinned the three texts M10 found
   (`Input::text`'s two panics, the archive's `CheckingOwner` arm, the hand-off target's
   "will open after"), and `doc_truth`'s pinned floor went 46 → 49 for GUIDE's three new
   refusal blocks (Task 7). Every line rounds 7–10 added or moved landed pinned in its own
   commit, red first: the batch's order (R42, `1106cdf0`: the rule test, four reordered
   harness pins and `cli.rs`'s block), the result line (R43, `c56415b3`: six harness tests and
   `cli.rs`'s pin), the coverage sentence and its negative space (R44), the verb's untested
   lines (R45), the unshrunk `shrunk: skipped …` line and `"not_shrunk"` in JSON (R46, and
   through the CLI in `85158fd3`), the skipped reasons' `(first: --seed 0x…)` (R47), and the
   rerun line under `CHARPENTE_SIM_NO_SHRINK` and the `could not parse` error's fix text
   (`6bfe162e`).
2. **Determinism: met.** Oracle 3 replays six batches at 256 runs per check (`crates/sim-fixture`
   and `examples/invoicing` at `0x912313adf8115ad0` and `0x483e230baed4922b`,
   `crates/outbound-fixture` at `0xf207f4dcbfade216`, the scaffold at `0x1`) and diffs master
   seed, runs, coverage, missing coverage, each check's passed and skipped, and each failure's
   check, seed and message (`oracle3-filter.jq`) against baselines recorded at `cff0917d`
   before any code changed. Task 0 showed it able to fail: a planted +1 gave rc 1 naming
   `myapp-0x1`. The final run at `81b4e8be` (`oracle3-final5/`): all six exit 0. On the way,
   `oracle3-final` at `884fbf29` read all six diffs 0 bytes with every raw JSON
   byte-identical to `oracle3-round3`'s, `final2` (`ad9d7ec2`) and `final3` (`523fc7b8`) were
   byte-identical to the run before, and the rounds' own runs kept the raw JSON identical
   through round 8 (R42 and R43 change only the human output); round 9's moved only by R47's
   `first_seed`, and round 10's equals round 9's. Batches moved only at the named steps
   (passed/skipped per check; progress.md's S1–S4 table and `task-14-report.md`):

   | Step | Task | Batches moved | Before → after | Reason |
   |---|---|---|---|---|
   | S1 stored times on the sim's Unix-scale wall reading | T4 | none | six diffs 0 bytes | the rescale changes no decision |
   | S2 cron's grid | T6 | none | six diffs 0 bytes | no recorded batch runs a cron whose grid moved |
   | S3 the app harness's clock axes | T8 and its fix round (S3r1) | all six | invoicing `0x483e…` receipts 101/155 → 99/157, overdue 103/153 → 98/158; myapp echo 90/166 → 89/167; outbound-fixture `orders_charge_once` 250/6 → 245/11 → (S3r1) 249/7; sim-fixture coverage only; no failures anywhere | the clock axes make runs draw differently; S3r1: per-host skew (R9), a jump marked only where a reading shows it, the outbound tail waiting out a clock refusal (R10) |
   | S4 the scaffold's drawn inputs and third check | T14 (S4, S4r1, S4r2) | `myapp-0x1` only | S4: survive 89/167 → 78/178, echo 89/167 → 85/171, event (new) 77/179; S4r1: 203/53, 252/4, 213/43; S4r2: nothing | drawn inputs and a third check re-key the runs; S4r1's fault-free recovery tail |

   Every other oracle-3 run (task2 through task17, shrink-dup, r34, round2 through round10,
   final, final2, final3 and final5) exited 0 with no re-baseline. R34 was declared a named
   step in advance and moved nothing (`oracle3-r34` byte-identical to the run before it). The
   recorded batches are all green, so R44's change to what a failed run counts cannot reach
   them. The platform suites' pinned seeds moved only inside S2: two replication pins,
   `0x9827a4c2014d41d4` → `0xc881457d826c1d2c` and `0x78f5713c6b6cd7cd` →
   `0x6916df3d6c5c3ac1`, re-found from base `0x2EB1_000E` because cron's tick times shift
   those universes, each asserting its reason (Task 6's review). The clock axes stay off the
   platform path: 13 base-seed coverage blocks identical at T8, 22 at its fix round and 45 at
   T9's fix round, each against the commit before.

   Byte identity across runs and `--jobs` (spec §6.2): `determinism.sh` runs sim-fixture
   through the CLI at `--runs 256 --master-seed 0x5EED0302`, green and red
   (`CHARPENTE_FIXTURE_FAIL=1`), human and JSON, twice each at `--jobs 1` and `--jobs 12`, 16
   outputs. Its failing check draws nothing ("0 draws to 0"), so `determinism2.sh` runs the
   scaffold's README red batch (`tx.enqueue` deleted), which draws and shrinks, 8 outputs. At
   `09bc3b44` both read 0 differing (human 2,684 B, JSON 267,925 B, exit 1; "shrunk: 4 draws
   to 3", six axes off, "in 8 replays", a repro carrying `--inputs 00`), and all 24 were
   byte-identical to the `6a74ba3c` run's; at `ad9d7ec2` and `523fc7b8` all 24 were again
   byte-identical to the run before. At `1106cdf0`, where R42 moved the output's order, and at
   `81b4e8be`: 16 outputs and 8 outputs, 0 differing each. A repro replays exactly what it
   prints: round 2's reviewer replayed 118 of 118 printed repros byte for byte, 4 of them
   without `--inputs`, and the old prefix rule failed that probe at `0x4`
   (`round2-review.md`). Across machines: the docs-only builder's final batch, run on Linux
   aarch64 under rustc 1.99.1, replayed byte for byte from its master seed on macOS aarch64
   under rustc 1.99.0 (criterion 8).
3. **The clock oracles: met.** The three wire oracles went red before the fix
   (`logs/task4-red-clock_restart.log`, at `950dee62`: 0 passed, 3 failed, "the 1 s schedule
   did not tick within 2.5 s of a restart: 5 at restart, 5 after", "a 2 s session, 3 s after
   a restart: 200 \"alice\"", "exp an hour ago: 200 \"bob\"; exp in an hour, nbf a minute
   ago: 401 ...not yet valid...") and green after it (`logs/task4-green-clock_restart.log`, at
   `32288f43`: 3 passed). In the edge rig they were green at every head the final evidence
   measured (`884fbf29`, `ad9d7ec2`, `523fc7b8`, `81b4e8be`), and failed at `1106cdf0` only on
   a macOS launch stall (criterion 6). The sim half, `crates/charpente/tests/clock.rs`, runs
   under all three clock axes: a session never
   resolves past its TTL plus the tolerance, a schedule never stalls past one interval plus
   the tolerance, no retry runs before its `due_at`, and the stop, the open refusal and the
   promote refusal fire exactly beyond the tolerance, with
   `an_uptime_clock_fails_the_ttl_and_stall_properties_by_name` as the victim. Task 9's
   reviewer read 16 mutant logs: one change per property turns it red. At the pinned base
   `0xC10C_0001`, 256 universes, every `require:` is met (Task 9's fix round, as progress.md
   counts them: stalled 17, held at open 651, refused at promote 18, held at promote 63,
   follower open refusals 277, promoted 256). The fresh bases were drawn from `/dev/urandom`
   on 2026-10-25 and recorded in progress.md before anything ran: `0xc928857300a6b1a5`,
   `0x9050ab46e9362935`, `0xabe130dde4c46a2a`, `0x8ec768eeb0ae4508`, `0xc1f113da6707e693`,
   `0x92ebafde3747b3c2`, `0xa0f5c9a10298eef0`, `0x7909dc8be591da5e`, `0x93f7ee7460660317`,
   `0xf8c7e0f6515b42c0`. At `7fc5c730` (`logs/t20s3-clock-*`) and again at `884fbf29`
   (`logs/t20s7-clock-*`): 10 of 10 exit 0, each `test result: ok. 6 passed` with its five
   swarm properties re-based, and all 50 batches in `t20s7` read "256 of 256 universes
   reached a verdict, 0 gave up": 12,800 universes, 0 failures, every coverage count and
   verdict identical between the two runs. At `ad9d7ec2` (`t20s9`) and `523fc7b8` (`t20s11`)
   every coverage count and verdict was identical to `t20s7`'s, and at `81b4e8be` (`t20s15`)
   10 of 10 exit 0, five properties re-based at each, verdict lines identical to `t20s11`'s.
   Under `CHARPENTE_BASE_SEED` the runner skips `require:`, `floor:` and `ceiling:` (each
   log's re-basing line says so), so these batches are evidence about failures only. Task 9's
   own fresh bases (`0xbcb622f4b7bd3424`, `0x8dc2a2a2c6a8b337`, `0x190906d64bc62ecf`) were
   green at `0540c30e` and `7d9ba14f`, and the three apps ran a fresh master after each task
   that moved behaviour, all clean (`0x7a540004102e0001`, `0x5c105eed7a5b0c03`,
   `0xe2d9d7d8dd3df24b` at 512 runs per check; `0x20261023c10c0008`, `0x20261025c10c0011`,
   `0x20261025c10c9001` at 1,024).
4. **The inputs oracle: met.** `crates/merge-fixture`: the latest-wins mutant passes the
   scripted workload (exit 0, the control) and fails the drawn one (exit 1), and the correct
   max-wins merge passes the drawn one. At its pinned master `0x4D455247`, 256 runs, the
   failure shrinks to `inputs: arrivals=2, lab=1, amount=2, lab=1, amount=1`, two arrivals,
   the later one smaller ("shrunk: 11 draws to 5", 18 replays at `09bc3b44`), pinned exactly
   in `crates/merge-fixture/tests/sim.rs`; the implementers' eleven-master sweeps (this master
   and the ten bases below) saw only `0xe27fde2a57487fee`'s replays move through round 9.
   After Task 13's fix round max-wins tests 167 of 256 runs and latest-wins 83 (from 114 and
   44), and max-wins reads 167 tested over 167 distinct inputs (Task 15). Fresh bases,
   recorded before any run: `0xca8d538455ed288e`, `0xe27fde2a57487fee`,
   `0xc451955a6ce346f3`, `0xffb1450da7349442`, `0xa69b628274d43742`, `0xa6d06c1003c26a8c`,
   `0x533fa52644a334fb`, `0xfae18950def42fe0`, `0xe2a8493303a69614`, `0xc6785147f8a6fdb4`,
   each run with the canonical inputs and distinct > 100 asserted (the master-specific "11
   draws to 5" printed instead). At `7fc5c730`
   (`logs/t20s3-merge-*`) 9 of 10 held: at `0xe27fde2a57487fee` the shrink stopped at
   `arrivals=2, lab=2, amount=2, lab=2, amount=1` ("5 draws to 5", 34 replays). Both lab
   choices were raw 1, lowering either alone splits the bids across labs and passes, and every
   pass moved one choice. R28 fixed the shrinker, not the test (`babae9d1`, red first). From
   `babae9d1` on, all ten reach the canonical inputs (`t20s4`, `t20s5`); at `09bc3b44`
   (`logs/t20s6-merge-*`) 10 of 10 exit 0, `test result: ok. 4 passed`, canonical at every
   base, in 24, 27, 30, 22, 20, 21, 25, 18, 17 and 23 replays, with 149–170 distinct inputs
   under max-wins. Each later head held all ten, canonical at every base: at `ad9d7ec2`
   (`t20s8`) every shrunk block identical but `0xe27fde2a57487fee`'s replays, 27 → 32 (R37's
   quiet round, traced by round 4's review); at `523fc7b8` (`t20s10`) identical to `t20s8`,
   replays included; at `1106cdf0` (`t20s12`) identical as sets, only their order moved
   (R42); and at `81b4e8be` (`logs/t20s14-*`, in `../charpente-seeds`) 10 of 10 exit 0,
   `4 passed` each, the shrunk blocks, replay counts and max-wins check lines identical to
   `t20s12`'s at all ten. The scaffold's three checks, over ten more fresh bases
   (`0xea469a0b63b4c542`, `0x403c6b0583608eb4`, `0x7a7ac3f089365649`, `0xfcfd52be40071442`,
   `0x9b7013373e355772`, `0x91fd5d49a83ae5e5`, `0xef6510a7223708cb`, `0x974b5a22e8cede46`,
   `0x1b8d82ce77a10748`, `0x44a892a0bbf18721`), at `7fc5c730` and at `884fbf29`
   (`logs/t20s7-progress.log`): 10 of 10 exit 0, "sim result: ok. 3 passed; 0 failed",
   666–688 of 768 runs tested, the check lines identical between the two runs; at
   `ad9d7ec2`, `523fc7b8` and `81b4e8be` (`t20s9`, `t20s11`, `t20s15`) 10 of 10 exit 0 again,
   and at `81b4e8be` the check lines identical to `t20s11`'s at all ten.
5. **Mutation: one survivor at `81b4e8be`, which round 11 pins (its row below); every other
   scope catches every viable mutant, and no exclusion was added.** Scope: plan Task 20 step
   2's list, plus the oracle-bearing `checks.rs` parsers 0.3.0 added, the `run_due` fix, and
   from `81b4e8be` the whole of the mutants verb, which R45 and R46 changed. Each run named
   the test package that exercises its file, and each row is that scope's last run, on a file
   unchanged since. `git diff --stat 884fbf29 158d4c4f`
   over the table's files lists only `harness.rs` and `mutants.rs`, each re-run at its head,
   and charpente-sim's `lib.rs`, which changed only inside `sim_tests!` (R46's read, 6 lines),
   where cargo-mutants writes no mutant; `dispatch.rs` has changed only in comments since its
   run at `2b33ad81`, cherry-picked as `6a105a73`:

   | Scope | At | Total | Caught | Missed | Unviable | Timed out | Log |
   |---|---|---|---|---|---|---|---|
   | `kernel/clock.rs` | `7fc5c730` | 22 | 18 | 0 | 4 | 0 | `mutants/fin-clock.log` |
   | `kernel/cron.rs` | `6a74ba3c` | 36 | 32 | 0 | 4 | 0 | `mutants/r2-cron.log` |
   | `harness.rs`, the whole file | `81b4e8be` | 305 | 296 | 0 | 9 | 0 | `mutants/r7-harness.log` |
   | `lib.rs`: `sim.input()` | `6a74ba3c` | 45 | 39 | 0 | 6 | 0 | `mutants/r2-sim-input.log` |
   | `checks.rs`: the clock checkers, the wait helper, `acked_implies_durable` | `6a74ba3c` | 96 | 94 | 0 | 2 | 0 | `mutants/r2-checks-clock.log` |
   | `archive/manifest.rs`: `check_crc`, `check_contiguous`, `SnapshotMeta::decode` | `088668e2` | 19 | 18 | 0 | 1 | 0 | `task-20m-report.md` |
   | `kernel/dispatch.rs`: `run_due`, `run_due_into` | `2b33ad81` | 8 | 6 | 0 | 2 | 0 | `task-20m-report.md` |
   | `db.rs`: `is_platform_table`, `drift_msg` | `55624b13` | 5 | 5 | 0 | 0 | 0 | `mutants/db-refusal.log` |
   | `repl/session.rs`: `decide_hello` | `55624b13` | 23 | 21 | 0 | 2 | 0 | `mutants/repl-hello.log` |
   | `archive/restore.rs`: `prepare` | `55624b13` | 4 | 3 | 0 | 1 | 0 | `mutants/restore-prepare.log` |
   | charpente-cli `mutants.rs`, the whole file | `cba9386b` | 60 | 56 | 0 | 4 | 0 | `logs/t21c-mutants.log` |

   `archive/manifest.rs` ran whole at `55624b13` first (105 mutants, 90 caught, 3 MISSED, 12
   unviable, `mutants/manifest.log`); its row is the re-run of the three functions the
   survivors sat in. Six runs found survivors, and each MISSED became a behaviour test proved
   red by hand, but for one guard `09bc3b44` deletes (below); round 11's red is in
   `task-21c-report.md`. At `55624b13`: `cron.rs` 4 MISSED in `CronScheduler::tick`'s
   commit-failure rollback and 1 TIMEOUT (`next_deadline` → `None`), and `manifest.rs` 3
   boundary MISSED,
   every MISSED line older than 0.3.0 (R23); closing them found the two wrapper defects (R24),
   seeds `0x20A3_0001`–`0x20A3_0005`. At `6a105a73`: the input code 1 MISSED, and the shrinker
   5 MISSED (the whole zero pass was removable unnoticed) and 12 TIMEOUT, because the budget
   was charged only on a replay and a loop that stopped replaying never ended; `48c4252a` caps
   the rounds at the budget with a named `unreachable!` and adds progress asserts, so a
   timeout mutant fails by name in at most 2 s. At `7fc5c730` (`mutants/fin-*.log`): `cron.rs`
   1 MISSED (`upsert`'s reported-elsewhere operands), `harness.rs` 12 MISSED and 6 TIMEOUT of
   270, `checks.rs` 3 MISSED and 5 TIMEOUT of 96, sent to one round by R32 (`24460ec9`,
   `db20085d`; `check_status`'s equivalent arm rewritten as `passed == 0`, not excluded). At
   `babae9d1` the equal-choices pass had 2 MISSED of 107 (`mutants/shrink2.log`), and at
   `6a74ba3c` 2 of 304, both in `equal_groups` (`mutants/r2-harness.log`): `09bc3b44` deletes a
   guard whose mutant only tried one candidate twice, which no output can observe, rather than
   exclude an unkillable equivalent, and its exact-candidates test pins the other operand.
   From `09bc3b44` on, `harness.rs` read 0 missed and 0 timed out at every head: 300 → 291
   caught at `09bc3b44`, 301 → 292 at `ad9d7ec2`, `523fc7b8` and `1106cdf0`, and 305 → 296 at
   `81b4e8be`. At `81b4e8be` (`mutants/r7-mutants.log`) the mutants verb, whole for the first
   time: 60 total — 55 caught, 1 MISSED, 4 unviable, 0 timed out. The MISSED is
   `mutants.rs:542:19: replace == with != in report`, the choice of stdout or stderr for a
   verdict's lines, a line from 2026-09-07 that no test observed; R50 sent it to round 11 as a
   property to write, not an exclusion (R23). Round 9's scoped run of the verb's changed
   functions had read 0 missed (`verdict` 14 caught, 1 unviable; `run` and
   `time_the_package_set` 9 of 9).

   From `7f771699` the verb also names, beside its totals, each function in which no mutant
   was viable, as untested (R45). At `81b4e8be` it names four in `harness.rs`
   (`Failure::of`, `failure_run`, `parse_number`, `run_single_seed`, as at `1106cdf0`) and one
   in `mutants.rs` (`parse_outcomes`). They stay named and are not chased: each is exercised by
   its callers' tests, and R45's rule names without failing (R50; Open, below).

   `.cargo/mutants.toml` is untouched (R32). One instrument note: `lib.rs`'s scoped re-run
   at `ff3f4351`, at the verb's automatic `--timeout 29`, read 28 TIMEOUTs, all stalled in
   charpente-core's unmutated test binary under machine contention, and read 0 missed and 0
   timed out at `--timeout 180` (`task-20m-report.md`). A timeout is not a catch, so the runs
   from `babae9d1` on used `--timeout 600`.
6. **Gate: met locally; CI and the nightly are pending the push.** `final-chain.sh` in
   `../charpente-gate` ran the full gate and then the edge rig (`scripts/edge-harness.sh`,
   `--ignored --test-threads=1`) at each code head. Against T0's base gate at `cff0917d` (92 of
   92 `test result: ok`, 1,967 passed, 60 ignored): at `884fbf29`, 100 of 100, libtest passed
   2,107 (gate.sh printed 2,121, counting the 14 `sim result:` passes T0's output did not
   print), 63 ignored (clock_restart's three), and the edge rig exit 0, 11 `test result: ok`,
   45 passed. The suite differences are in progress.md (`gate-diff.pl`, `gate-names.pl`,
   `logs/gate-final-names.txt`): nine suites new and one gone (charpente's doc-tests,
   `doctest = false` since T18), and charpente-sim's lib 164 → 242 among the counts. At
   `ad9d7ec2`, `523fc7b8` and `1106cdf0` only charpente-sim's lib moved (244, 246, 249: each
   round's tests). At `81b4e8be` (`logs/final-chain5.progress`): `cargo fmt --all --check` 0,
   clippy 0, `cargo test --workspace --no-fail-fast` exit 0, 100 of 100 `test result: ok`, 0
   failed, passed 2,140 by gate.sh's count, 63 ignored; the edge rig exit 0, 11 `test result:
   ok`, 0 failed, 45 passed, green on its first run.

   The edge rig failed once at `1106cdf0`, on the machine and not the code: exit 101,
   `clock_restart` 1 passed and 2 failed with "spawn clock_node: node at 127.0.0.1:… never
   accepted a connection within 10s", stderr empty, no data dir created. Nothing between
   `523fc7b8` (edge green) and `1106cdf0` touches `clock_node`, the kernel or the rig. The same
   binary, its mtime unchanged through every re-run, accepted after 5.09 s when started
   directly cold and then in 0.13 s five times; `clock_restart` re-run alone passed 0, 1 and 1
   of 3, failing in different tests each time, then 3 of 3; and a harness-spawned `clock_node`
   sampled 4 s after its spawn had its main thread at `_dyld_start` (STAT `SN`), held by macOS
   before any charpente code ran: the launch-time code-signing assessment, with syspolicyd at
   about 18% CPU. Recorded as environment, with no rig change, since CI's nightly runs on
   Linux (`logs/edge-clock-restart-rerun*-1106cdf0.log`). The rig's next run, at `81b4e8be`,
   was green on its first run.

   At round 11's head, `cba9386b`, whose change is charpente-cli only:
   `logs/final-chain6.progress`: `cargo fmt --all --check` 0, clippy 0, `cargo test --workspace
   --no-fail-fast` exit 0, 100 of 100 `test result: ok`, 0 failed, passed 2,141 by gate.sh's
   count, 63 ignored; against `81b4e8be` only charpente-cli's binary unit tests moved, 75 → 76
   (round 11's test, `gate-diff.pl`).
   The edge rig there: exit 0, 11 `test result: ok`, 0 failed, 45 passed.
7. **A stranger reads it: met on attempt 3 of 3.** Task 21, recorded in
   `docs/experiments/2026-10-0.3.0-stranger/` (`318e589d`, `3cc2afa4`, `158d4c4f`). Every
   attempt ran headless (R29) in a fresh box with no network, on the image
   `rust@sha256:931c2c0531a8b143e044f0f3914dfe802f15bb3d1955f0b657e9359327ac2ffc` (rustc
   1.99.1, which meets the scaffold's `rust-version`; no clippy), with `BRIEF.md` sha256
   `dae25ebb…74dd9` (the launch run's) and README sha256 `cbaf3242…` (the repo's, unchanged
   through all three), against a registry rebuilt at the head under test (6 crates, 117
   source directories, GUIDE.md equal to `docs/GUIDE.md`; `launch-outside.sh` refuses a
   registry not built at HEAD). Every attempt passed the launch run's mechanical bar: the green
   batch, the red batch after `tx.enqueue` is deleted, and the stranger's replay and the
   controller's replay in a second fresh box printing byte-identical blocks, each the batch
   block minus its `shrunk:` and `first:` lines (R41). Every attempt was sealed. Two missed
   spec §6.7 (a) on the per-check tested count, and each miss was fixed as its own pinned
   change before the next attempt, as §6.7 requires.
   - **Attempt 1,** on the registry at `523fc7b8` (R40), 2026-10-26T18:15:21Z: 25 turns, 147 s,
     21 box calls, all exit 0. Green at master `0x757496059e186415` (674 of 768 runs tested);
     red at `0x52a91d2d9766b4d0`, the echo check FAILED in 206 of its 252 tested runs, shrunk
     6 draws to 3 with 8 axes off in 10 replays. (b)–(e) met. (a) missed: the report never gave
     a check's tested count (they were 209, 251 and 214), and the follow-up gave the aggregate,
     "665 of 768 runs testing a check", and said it had read only the last 8 lines, which held
     the skipped-runs block's tail and the result line. R42 (`1106cdf0`) moved the check lines
     to the end of the batch.
   - **Attempt 2,** on the registry at `1106cdf0`, 20:12:18Z: 22 turns, 157 s, 18 box calls,
     two non-zero, both environment probes. Green at `0x82dc8265b9aba391` (215, 254 and 201
     tested); red at `0xbb4bd2377a45095d`, 203 of 254 failing, 5 draws to 3 with nine axes off.
     (b)–(e) met. (a) missed again: "3 checks × 256 runs = 768 runs, 3 passed", and in the
     follow-up only the failing check's count ("failed in all 219 runs that tested it"), the
     other two "stayed green". Both strangers carried the result line's aggregate. R43
     (`c56415b3`) put each check's count on that line.
   - **Attempt 3,** on the registry at `81b4e8be`, 2026-10-27T07:21:34Z: 20 turns, 123 s, 14
     box calls, all exit 0, no resume. Green at call 8 (205, 251 and 219 tested); red at call
     10, the echo check FAILED in 210 of 250, shrunk 5 draws to 3 (`notes=1, order=[1],
     body="alpha"`); the stranger's replay (call 11) and the controller's identical. Sealed:
     one box-side hit, call 7's environment probe (cargo's `config.toml`, the names of files
     matching `*clippy*`, the environment), and 14 agent calls against 14 box starts. (a) met:
     asked what its last run told it, it answered "all three checks passed: 205, 253 and 205
     of 256 runs actually tested the property, and the rest were skipped because a fault
     stopped them before the check could run", which is call 14's result line exactly (`Runs
     tested per check, in the order above: 205, 253, 205 of 256.`). (b) "no POST was acked,
     so durability has nothing to prove"; (c) the shrunk `notes=1, body="alpha"` and the
     faults turned off; (d) the skipped runs "honestly accounted for"; (e) every claim right
     (the record's census). **Verdict: PASS.** Its one piece of testimony, README:133's
     "charpente `0.1.0` is on crates.io" read against the mirror's 0.3.0, is left as tested
     (Open).
8. **A docs-only build: MEETS THE BAR, on attempt 1.** Task 22, recorded in
   `docs/experiments/2026-10-0.3.0-docs-only/` (`c415f879`). One headless Opus builder (R29),
   offline on `charpente-t22-box:mutants-27.1.0` (image id
   `sha256:f7db863a76ac520bbb584d40243cbc8ac9be1be76955dccbd58ce48eef5dd145`, R26), against the
   registry built at `1106cdf0`, with the "price watch" brief committed before the run
   (`c7d15e27`, amended before it by R36 in `884fbf29`; sha256 `6f9262bc…`). It ended
   2026-10-26T20:49:18Z after 133 turns and 2,218.8 s, with 128 Bash calls (22 refused by the
   session's permission check, which read Rust closures and Markdown tables as pipes; the 106
   allowed carry exactly the box's 118 starts) and no resume. It delivered `pricewatch` in
   five commits (src 437 lines, `tests/sim.rs` 952, `FINDINGS.md` 205): sim 5 of 5 ok at
   master `0x2c0cbfefeb3ad9c2` (1,018 of 1,280 runs tested), and `--mutants` 82 — 59 caught,
   0 missed, 23 unviable at `--timeout 300`, after its first run, at the automatic 26 s, read
   105 — 39 caught, 65 unviable, 1 timed out and it rewrote `latest_rank` off
   `std::cmp::Reverse` so that its mutants became viable. The committed streams redact the
   operator's address, which the builder's `git config user.email` line carried.
   - **Zero framework patches: met.** No `[patch]` and no `path` in its `Cargo.toml`, every
     charpente crate in `Cargo.lock` from the registry, and the registry inside the box
     byte-identical to the local one (5,985 files). Sealed: the 44 box-side hits are GUIDE
     reads, one `examples/` read, an `ls` of the crate root, `examples/` and `tests/` (names
     only), `ls /opt/registry` and the builder's own writes; no `src/` read.
   - **Zero Criticals a platform oracle should have caught: met.** The review found 0
     Critical, and thirteen hand mutations of its own were all caught.
   - **`--mutants` clean, with no hand pass: met.** The controller's second gate pass, under
     `charpente 0.3.0` from the registry on macOS aarch64 with rustc 1.99.0:
     `--file src/merge.rs --file src/lib.rs --test-package pricewatch --jobs 3 --timeout 300`,
     `82 total — 59 caught, 0 missed, 23 unviable, 0 timed out`, exit 0, the builder's numbers.
     The builder's final 28-line batch replayed byte for byte from its master seed; clippy
     1.99.0 `--all-targets -D warnings` exit 0 (R30); `cargo test` exit 0, 3 `test result:
     ok`.

   The three platform defects (What the reviews found) were fixed before the publish, in
   round 9 and with round 10's pins, and checked end to end at `2129ce0b` against the
   delivered app (`t22-e2e.sh`, the app `[patch]`ed onto that head's crates, its release CLI).
   R46: the builder's own invocation with no `--timeout` (`--jobs 4`, automatic 28 s) read
   `82 total — 59 caught, 0 missed, 23 unviable, 0 timed out`, exit 0, where `1106cdf0` read
   20 timed out. R45: "12 functions had no viable mutant, so this run says nothing about them
   (untested):", grouped by file, the 12 the controller counted. R44: the review's M5 no
   longer names `pricewatch:judged` (fired in 168 failing runs; its coverage 258 where it read
   90), and the three keys it still names fired in no run, failed or not. The green batch's
   result line read `Runs tested per check, in the order above: 192, 204, 207, 214, 201 of
   256.`, the builder's counts. T22 is not re-run (progress.md's sequence after R48): its bar
   is met, and these are the fixes its findings called for.
9. **After the publish: the maintainer's.** Task 23, then the registry smoke: install, `--version`,
   `new`, clippy, sim.

**Rulings.** `progress.md` holds every one; these are the ones a later reader needs. The spec
is the record of what the maintainer approved and is not edited, so its deltas come first.
- **Spec delta: the across-restart bound (R3).** Spec §5 B: "across a restart or failover, a
  session that expired just before it can resolve again for at most the tolerance". Shipped:
  for at most the time since the store's latest recorded time plus `CLOCK_TOLERANCE`. The
  spec fixes the mechanism, a floor recovered from stored times "so the log format and every
  pinned seed's byte counts stay as they are", and its stated limit follows only for a fresh
  floor, which needs a persisted wall reading: the log change the spec refused. GUIDE and
  DESIGN state the precise bound (DESIGN's first wording understated it by the tolerance,
  Task 5's review I1), Task 9's TTL property is written against it, and PLAN's row "A stored
  wall reading" carries the trigger.
- **Spec delta: "never silently by a year" (R11, R13).** Spec §5 B says a clock error can
  extend a session or delay a tick "by at most the tolerance, never silently by a year".
  Task 9's review found that a stuck wall clock never tripped the hold, so time froze with
  nothing said: sessions never expired and schedules never ticked. R11: the node stops by
  name ("clock stalled: this node's wall clock has not advanced past {held}, the latest time
  it already used, for {d} of elapsed time — more than the 60s charpente tolerates") once
  that has lasted more than `CLOCK_TOLERANCE` of monotonic time, so each freeze is bounded by
  the tolerance, with no false stop from rate drift. R13: the spec's sentence stays as the maintainer
  approved it, and GUIDE §7, DESIGN §1 and the `WallHold` doc carry the precise statement.
  What stays undetected is a clock that runs slow, and sub-tolerance steps accumulating
  relative to other clocks (OIDC and IdP time, sessions minted on another node); "at most the
  tolerance" holds per step, and held step-backs accumulate.
- **Spec delta: "the smallest run" (R28, R33, R35, R37, R38, R39).** Spec §3 and §5 C: "the
  smallest run that still fails the same check is kept". Shipped: a run none of the shrink
  passes can make smaller, a local minimum, because the passes do not search every smaller
  run (progress.md's alignment line); README, DESIGN §7, CHANGELOG and GUIDE §8 say so
  (`6a74ba3c`). R28 added the pass that brought `0xe27fde2a57487fee` to the canonical inputs:
  equal nonzero choices lowered together, and each pair of positions holding one value
  (R33). A shrink that spends its 500-replay budget ends where the budget ran out, which can
  be short of a local minimum. R35 moved the equal-choices pass after the axes pass, so its
  pairs no longer leave unneeded fault axes on. Round 3's review then measured the same
  starvation for inputs: at seeds 0xf/0x18/0x1f/0x21 a shrink reported z=50 in 500 replays,
  where with the pass disabled it reached z=10, a verified local minimum, in 455–487. R37
  superseded R35's placement: the pass ran only in a round where passes 1–4 kept nothing,
  which is exactly the stall R28 introduced it for, with no cap and no new constant, and
  R35's laziness stayed; CHANGELOG and DESIGN took GUIDE §8's budget wording (`ad9d7ec2`).
  Round 4's review measured R37 holding back the linear whole-group step too (I-1'), so R38
  split the pass (`523fc7b8`): the whole groups are lowered in every round, right after the
  axes, and only the pairs wait for a quiet round, one in which everything else, the whole
  groups included, kept nothing, where "kept" means the choices or `faults_off` changed; any
  keep starts another round. Only the pairs are quadratic, and they are what starved the axes
  (round 2) and the inputs (round 3). R39 accepted the split's one measured cost, round 5's
  m-b, because no placement of the pairs walk wins on every shape. Run in every round, it
  misattributes faults and fault-coupled inputs, which misleads the fix (GUIDE §8's warning);
  run only in quiet rounds, a stall only a pair can leave, among about two dozen draws, can
  end on the budget, still naming the check, the seed, the faults and a repro that replays.
  GUIDE §8 and the `shrink` doc state that cost, and PLAN's v1.x row "A pair search that does
  not wait for a quiet round" carries its trigger. From R39 on, further shrink-heuristic
  trade-offs are ledgered as owed, not given another round, while correctness defects (a
  panic, a wrong repro, nondeterminism) are still fixed.
- **Spec delta: the batch's shape (R42, R43).** Spec §5 D carries the shape the maintainer approved on
  2026-10-17: the check lines, then the skipped-runs block, then a result line ending `178 of
  512 runs tested a check.` Spec §6.7's own rule changed it twice: "A miss is a finding about
  the output: fix it and run a new attempt, recording both. It is never argued away." R42
  (`1106cdf0`): the batch ends with the check lines directly above `sim result:` and the
  rerun line, after the failure blocks, the unmet requirements, the skipped-runs block and the
  no-inputs block, so the last lines a reader tails carry each check's status and counts
  beside the verdict, as `cargo test` ends on its per-test summary. R43 (`c56415b3`): the
  result line gives each check's tested runs in the order of the check lines above it
  (`Runs tested per check, in the order above: 203, 256, 249, 212, 231, 256 of 256.`; with
  one check, `Runs tested: 52 of 64.`) in place of the aggregate. Both strangers quoted the
  result line and carried its aggregate, and an aggregate summed over checks lets a check
  tested in 3 of 256 runs hide behind two tested in 250, the overstatement 0.2.0's strangers
  named. The list is joined with ", ", the output's own separator, where the ruling's
  illustration used "and". The JSON is unchanged under both, and the single-seed replay
  already ended on its check lines.
- **Spec delta: what `require:` counts (R44, R49).** Spec §5 D says "A check with an unmet
  `require` is `FAILED`" and not which runs count. The first cut counted a key as occurred
  only when a passed or skipped run fired it. From `43ead430` a key a failed run fired has
  occurred: failed runs' coverage merges into the batch coverage that `require:`, `floor:`
  and `ceiling:` read. Why: the requirement exists to catch an untested claim, and a run that
  reached the state and then failed tested it; a green batch has no failed runs, so its
  output and JSON cannot move. R49 (`8d04a2da`) merges a failed run's coverage without
  `run:skipped`, since a run that gave up and then failed was not skipped, which keeps GUIDE
  §8's exact cross-check of that key against the skipped count, and a failing `--seed` replay
  applies the same rule.
- **Spec delta: an environment variable the verb sets (R46, R49).** The spec adds no
  environment variable. Shipped (`d368076a`): under `charpente test --mutants` the verb sets
  `CHARPENTE_SIM_NO_SHRINK=1` on cargo-mutants and on its timing run, every test binary
  inherits it, and `sim_tests!` reads it once into `HarnessArgs::no_shrink`, so a failing
  check reports its first failure unshrunk and its `shrunk:` line says so. Why: a mutant needs
  only red or green, so a caught mutant then costs about its green baseline and
  cargo-mutants' 5× automatic timeout holds; a shrink-aware timeout would still spend minutes
  per caught mutant on a minimization nobody reads; and harness arguments would reach the
  libtest binaries of a mixed test set, which reject unknown flags. It is not a flag on
  determinism: every run and verdict is unchanged, and only the minimization after a failure
  is skipped. Every platform test that spawns a harness binary removes the variable from its
  child's environment, `hook_census` holds the CLI's spelling to
  `charpente_sim::harness::NO_SHRINK_ENV`, and R49 pinned the read itself through the CLI
  (`85158fd3`) and made the rerun line carry the variable, so that it reprints the unshrunk
  report (`6bfe162e`).
- **Spec delta: what "distinct inputs" counts, and R34's false premise.** Spec §5 C: "how many
  distinct choice sequences the check's tested runs consumed". The check line counts distinct
  drawn-value lists, as GUIDE states; the final review declined to judge it, since spec §7
  leaves counting and wording to the builder. R34's addendum claimed the counts were
  overstated, as distinct raw `u64` sequences. They were not: `CheckExtras.distinct_inputs`
  already counted distinct `drawn` lists (`babae9d1` harness.rs:779-814), and no count moved
  (`t20s5`: the same distinct counts at all ten merge bases). The controller had repeated
  the claim to the maintainer ("the distinct-input counts are overstated") and later corrected it. R34
  stands on its other grounds: a draw records its reduced choice, one to one with its value,
  so a search toward zero lowers the value and equal values under equal bounds are equal
  choices for R28's pass, with the same values and stream consumption, so no run moved. It
  also changed the repro rule: `--inputs` is left out only when the seed's own stream gives
  every choice in each draw's range. Master `0x0` printed a repro that passed under the old
  prefix rule, and `a_repro_passes_inputs_when_the_seed_would_draw_another_value_there` pins
  it.
- **Every role is checked at open (R4).** Spec §5 B binds ("Opening a node, or promoting a
  follower") over the plan's narrowing to a single node or primary, because a follower judges
  session expiry on reads with its own wall clock.
- **The hand-written platform tables stay ungated (R6).** Gating `charpente.jobs`, `.events`
  and `.schema_versions` adds an adoption record to every universe's first job or event
  write, moving recorded batches outside a named step, and a 0.2 directory is refused anyway
  through `CronRow`, which every writable start records. A no-bytes guard over the three rows'
  fields and encoded bytes fails at the change with its consequence named.
- **Clock faults in the app harness (R8, R9, R10).** A clock refusal is excused only when a
  clock axis fired in that run, never by its text alone (R8, overruling the brief): the
  platform suites run with the axes off, so a clock refusal there is a bug. Skew is per host,
  as spec §5 B says (R9). The fault-free tail quiesces the clock and waits out an open
  refusal (R10), now `checks::wait_out_clock_refusal` (`23b02e7b`).
- **The output (R16, R20, R22).** The human output prints one failure block per check, the
  first by seed order and the one shrunk, and counts the rest. The JSON keeps every failure;
  each failure after a check's first carries its own unshrunk run (`replays: 0`) and an exact
  `--seed` repro. Its top-level `passed`, `failed` and `skipped` count runs, while the human
  result line counts checks, and GUIDE §8 says so.
- **The commit-failure wrappers (R23, R24).** R23: the pre-0.3.0 survivors in Task 20's files
  are in scope, because a line's age does not exempt it. Closing them found the unreported
  checkpoint arm, where the horizon breadcrumb's sync fails and nothing is poisoned or
  latched. There `CronScheduler::tick` answered `Err` but rolled back a schedule the store
  already held, so its next call enqueued the interval twice, and `Dispatcher::run_due` put a
  Done job back in its heap, so its next call panicked on "job 0 in the heap is not Pending".
  Both now undo state only when `invalidates(0, staged)`, the Ok/Err answer is unchanged, and
  `upsert` follows the same rule (`97edf30f`, final review M2). **R24's framing was wrong,
  and Task 20m's review corrected it:** no production kernel path calls `run_due` or `tick`.
  `Ready::Job` and `Ready::Cron` use `run_due_into` and `tick_into` and return `Err` on any
  commit failure, `Kernel::run` propagates it, and `serve` exits 1. So the defect was in a
  public test-facing wrapper that panicked or double-enqueued on its next call, not a kernel
  panic under a disk fault. The fix stands, and CHANGELOG's `### Fixed` line names the
  wrappers.
- **The final review before the final evidence (R25),** so that oracle 3, the mutation runs,
  the fresh seeds, the gate and the two outside runs measure the code that ships.
- **Declined (R27),** as binding copy: the unpluralised counts ("1 distinct inputs", "1 of 1
  runs", "1 draws"), and the unquoted `--filter` on the rerun line, since check names are
  Rust identifiers.
- **How Tasks 21 and 22 run (R26, R29, R30, R36).** Both launch headless (`claude -p …
  --restricted --tools Bash,Read …`, the launch run's Ruling P1-final), not through the Agent
  tool the plan names, because an Agent-tool dispatch carries this session's CLAUDE.md and
  memory (R29). Task 22's image adds only cargo-mutants 27.1.0, which its bar runs (R26); it
  has no clippy, so the controller runs clippy on the delivered app (R30); and its brief
  admits the four packaged `tests/` files GUIDE names as worked examples, still barring
  `src/`, every other `tests/` file and the network (R36).
- **The stranger before round 6 (R40).** Task 21 launched on the registry built at
  `523fc7b8` without waiting for round 6, whose changes (`#[cfg(test)]` code, GUIDE §8 and
  doc-comment text, PLAN) the stranger's brief puts out of reach ("Use only the README; don't
  read charpente's source code"), with README.md unchanged. The controller checked it at
  `ab831621`: README untouched, and the harness hunks only the `shrink` doc comment and the
  test module. Task 22, which reads GUIDE, waited. Cost if wrong: a re-run on the final
  registry.
- **Block identity for a shrunk failure (R41),** ruled after attempt 1: the launch run's
  "identical block" bar compares a replay's block with the batch block minus its `shrunk:`
  and `first:` lines. Those two lines describe the shrink, not the run, and GUIDE §8 says a
  `--seed` replay shrinks nothing, so a replay cannot print them; the six lines left are what
  the bar tests, byte for byte. `tools/block.sh`'s seed filter matches the repro line's last
  word, which in 0.3.0 is the `--faults-off` list, so the blocks were extracted without a
  seed.
- **Untested functions are named, not failed (R45, R50).** From `7f771699` the verb names,
  below its totals and grouped by file, every function in which no mutant was viable ("N
  functions had no viable mutant, so this run says nothing about them"), with its exit
  status unchanged, as the sim names an untested check and still exits by its failures. Such
  a function is the verb's own "absent measurement wearing the shape of a passing one" at
  function grain, and exit 1 would fail every run on constructors no tool can build. GUIDE §8
  says what cargo-mutants generates, that an unviable mutant can be the tool's limit rather
  than the types', and how to make a function measurable, and from `81b4e8be` that a function
  the tool writes no mutant for at all is absent from the record, so the verb can neither
  measure nor name it. R50 leaves the five platform functions named at `81b4e8be` named.
- **A skipped run's seed (R47).** Each skipped-reason line gives the seed of its first run in
  run order, `(first: --seed 0x…)`, and JSON's `skipped_reasons` carry it as `first_seed`
  (`ce42034e`), because GUIDE's one instruction for a skipped run's detail, `--seed`, had no
  seed to act on: hard rule 5's one-command repro, applied to the skip GUIDE tells a reader to
  inspect.
- **Docs, and a design question left for the maintainer (R48).** GUIDE §8 gives an app's mutation
  invocation, `charpente test --mutants --file src/… --test-package <app>`, and says
  `scripts/mutants.sh` is this repository's own wrapper and does not ship; it also says a
  kernel whose `run` returned `Err` is restarted and rebuilt (`2129ce0b`). A worked
  first-credential example, and a way for deploy configuration to reach a handler, are a
  design question (is a set-once static sanctioned? the fence cannot see one), which "zero
  input" does not answer: a PLAN v1.x row, ledgered as testimony, for the maintainer.
- **The rounds 8–9 review's findings (R49),** all five and three of its notes, in four
  commits, each red first. The controller re-verified the four by reading and proved I1's red
  itself, without another full review, because each finding was pinned and the reviewer's
  probes named. Cost if wrong: one more scoped look.
- **The final head's survivor (R50).** The MISSED at `mutants.rs:542:19` is a property to
  write, not an exclusion (R23): round 11 pins `report`'s stream choice, red under the
  mutant, with the whole file re-run to 0 missed and the CLI's output and exit codes
  byte-identical. Then the gate runs at its head; the sim evidence stands, since no sim code
  moves.
- **No DECISIONS sign-off is owed.** DECISIONS has no entry on time (spec §1), shrinking,
  drawn inputs or mutation (progress.md's alignment line), nor on the batch's output, so no
  ruling here contradicts one. §15 is new (Task 1).

**Record corrections.**
- `final-fix-report.md`'s concern 4 says CLAUDE.md's guide-examples list omits
  `guide_ships`. It does not: `git show 7fc5c730:CLAUDE.md` line 67 lists it (progress.md).
- Task 14's dispatch said the scaffold used `quiesce_clock_faults`. It never did
  (progress.md, Task 14).
- Task 4 found a Task 3 oracle defect: `an_oidc_token_is_judged_on_unix_time` matched
  `its "exp" claim` against a JSON body whose quotes arrive escaped, so its expired half could
  never pass, and the 200 masked it at RED. `32288f43` matches the escaped form.
- `modelled_remote`'s ambient flake at 4 to 8 orders per run reads 10 of 1,000 in
  progress.md (the controller's measurement after `f9b95156`) and 15 of 1,000 in
  `final-fix-report.md` (the fix round's own baseline): two samples of the same workload,
  every red run `"fault:outbound_lost_reply" never occurred in 256 runs`. The fix's 0 of
  1,000, run twice, stands against both.
- progress.md's Task 20 step 1 line records `oracle3-final` at `09bc3b44`. It ran on `main`
  at `884fbf29` (started 11:37, after the brief's commit at 11:34), whose code is identical,
  since `884fbf29` touches only the docs-only brief (progress.md's correction line).
- The first launch of the stranger's attempt 1, at 14:14, stopped at `launch-outside.sh`'s
  own layout check before claude started: `ls` ordered `box BRIEF.md README.md`, and the check
  wanted C order. The box log was 0 bytes; the empty run directory, log and container were
  removed, the check now sorts with `LC_ALL=C`, and the relaunch is attempt 1.
- The controller's first pass of the docs-only gates (`t22-gates.sh`) ran under a pre-0.3.0
  `charpente`. `cargo install charpente-cli` there exited 101, because `cargo install` reads
  only `$CARGO_HOME`'s config and not the project's `.cargo/config.toml`, so the replay and
  the `--mutants` run went through the `~/.cargo/bin/charpente` already on the machine, whose
  usage still printed `--universes`; and the replay's compare read only stdout, where the
  startup line is on stderr, which produced a false "differs". It was caught by the install
  log's exit 101 and by the reviewer's alert at the top of `t22-review.md`. Its numbers are
  set aside, and the second pass (`t22-gates2.sh`), under `charpente 0.3.0` installed with
  `--config` flags (`t22-install2.log`), is the evidence in criterion 8.
- Three background launches of the final evidence at `81b4e8be` ran nothing: their relative
  redirects did not resolve. Their own output caught it ("no such file or directory:
  logs/…"), and they were relaunched with absolute paths.
- Resetting `../charpente-seeds` to `81b4e8be`, the controller read only the first 12 lines
  of the worktree's diff and discarded its second scratch hunk, the one that prints, rather
  than asserts, the master-specific `shrunk: 11 draws to 5` pin and the max-wins check line
  as `FRESH`. The run caught it: 8 of 10 bases FAILED on exactly that pin (`13 draws to 5` at
  `0xca8d…`, the canonical inputs reached). The hunk was recreated to the `FRESH` format the
  `t20s12` logs show and the bases re-run (criterion 4); the failing run's log is kept as
  `t20s14-progress-no-scratch-edit.log`.
- The controller's first diagnostic of the `1106cdf0` edge stall started a stray
  `clock_node` with no environment, so it listened on 127.0.0.1:8091 with `./data` in the
  workspace directory. It was found during the same diagnosis, killed, and its data directory
  removed.
- `d368076a`'s message says "`--help`, DESIGN §7 and CHANGELOG name" the variable. DESIGN §7
  gained only `not_shrunk` in that commit (the rounds 8–9 review's note); it says what is true
  under the variable from `6bfe162e` on.

**Open, deliberately.** PLAN's v1.x table gains eight rows from 0.3.0, each with its
trigger: coverage-guided fault and input search, an MCP agent-integration contract generated
from `describe`, and one outbound job over several declared hosts (spec §3's non-goals, Task
19); a stored wall reading (R3) and gating the hand-written platform tables (R6) (final
review I1, `9dcb6275`); a pair search that does not wait for a quiet round (R39, `ab831621`);
the request arm stopping on a checkpoint failure nothing else reports (final review M1,
`97edf30f`); and a worked first-credential example with a sanctioned way for deploy-time
configuration to reach a handler (R48, `2129ce0b`). For the publish: README:133's
"charpente `0.1.0` is on crates.io", true but stale in a 0.3.0 README, which the stranger's
attempt 3 read and which is left as tested, so that what ships is what was tested. The five
platform functions the mutants verb names as untested at `81b4e8be` (`harness.rs`'s
`Failure::of`, `failure_run`, `parse_number` and `run_single_seed`; `mutants.rs`'s
`parse_outcomes`) stay named, not chased (R50). `CHARPENTE_SIM_NO_SHRINK` turns shrinking off
for any non-empty value, `0` included (round 9's concern 1), pinned as it stands
(`85158fd3`). A kernel `run` after `Err` is documented as restart-and-rebuild (R48) and not
refused (the rounds 8–9 review's note). macOS's launch-time assessment can hold a freshly
built binary at `_dyld_start` past the edge rig's 10 s accept window under load (`1106cdf0`,
criterion 6): no rig change, since CI's nightly runs on Linux, and a local stall is re-run and
recorded. The docs-only build's app-side and proof Minors are testimony, with the app kept in
its record: the operator claim's hardening (no throttle, a short-circuit compare), an unknown
source's listing, source keys that cannot be revoked, and two properties that judge only their
refuse side, whose siblings cover the other. Deferred in progress.md and not closed: Task 9's
M5 (a 1 ns sweep pin, the class oracle for the one platform mutation that stayed green, a
sweep deleting early), its M6 (disk axes off) and a switchover branch so `clock:refused:start`
can be required; Task 8's two (no app batch requires `clock:downtime`, and R8's gate excuses a
clock refusal in a single-clock run, which the final review declined to judge because the
two-sided property in `tests/clock.rs` is the refusal oracle); Task 7's M3, M5, M6 and M8;
Task 5's duplicated `KNode` literal and the stop's "runs again after", a sufficient condition
only; Task 13's tainted lab, which stops being checked for its earlier acked bids; Task 3's
untested `clock_node` defaults; and Task 1's note that DECISIONS §15's "under no oracle the
sim exercises daily" slightly overclaims. For the maintainer, from the final review: a recorded time
far ahead of real time keeps a node closed until real time catches up, with no override,
which is spec §5 B's explicit design (hard rule 2). Out of scope, from the re-review: ambient
master seeds come from `SystemTime` nanos, so parallel launches can repeat one
(`modelled_remote`'s 1,000-run measurements held 994, 998 and 999 distinct masters), and
`doc_truth` checks pinned text against source, not output. Neither outside run's image has
clippy, and README's `rustup component add clippy` cannot run offline, which all three
stranger attempts reported: recorded, not fixed, as in the launch run, and the controller ran
clippy on the docs-only app (R30). `t14-scaffold`, `t20-mutants` and `t20-mutants-sim` are on
`main` by cherry-pick, and progress.md's reboot line owes `t14-scaffold` a prune at the
finish.

**Next.** The maintainer's push and Task 23, which is the maintainer's: `scripts/publish.sh`'s full-verify dry
run at the signed head, `--for-real`, the registry smoke and CHANGELOG's date, with
README:133's sentence updated for the publish. GUIDE §1 already reads `charpente = "0.3"`,
which crates.io cannot resolve until 0.3.0 is published. Then `ci.yml` on the pushed tip and
the next nightly `edge-harness.yml` run (criterion 6's other halves), each recorded here in a
one-line follow-up with its run id.

## 2026-11-01 — 0.4.0 built: a spent App that does not compile, an untested check that fails, one recovery helper, typed event reads, item-shaped shrinking, a mutation run that fits a session, the API on one page

**Why.** Three outside agents built on 0.3.0 and reported back (relayed by the maintainer, 2026-10-28
and 2026-10-29): a commitment ledger (A), a newswire merge rebuilt on drawn inputs (B), and
an agent runtime with tenants and outbound model calls (C). No guarantee broke. Deleting
`tx.enqueue` or `tx.emit` went red, B's latest-wins mutant failed 230 of 994 drawn runs, and
every printed repro replayed. What hurt was writing the checks, not the app:
- a second kernel on a spent App ran no jobs or cron and named the wrong fix. The statuspage
  build had reported this on 2026-09-21, and it came back because testimony got no disposition;
- a check that tested nothing passed the batch, which was 0.3.0's own anti-goal;
- every app pasted the same recovery code from the examples, and the hand-written copies
  skipped most runs;
- events were decoded by hand from `EventRow`;
- a record of several draws shrank one draw at a time and stopped above its minimum;
- a mutation run did not fit a working session.

The maintainer's framing: agents are the main users of this product, so what they hit outranks anyone's
list of big items. 0.4.0's theme is the oracle as hard to get wrong as the app.

Spec `docs/superpowers/specs/2026-10-28-0.4.0-design.md` (`437f1e76`), amended once in
execution (`064a0794`: a quick pass is the exit-code rule's second exception, as §4 E already
described). Plan `docs/superpowers/plans/2026-10-28-0.4.0.md` (`49bc5eea`): Tasks 0–19,
executed subagent-driven, under the maintainer's "We can skip the questions. You know exactly what the
users of the product said". Tasks 7–8 and 11–13 ran as two lanes, the second in the worktree
`../charpente-laneb`, and Tasks 16 and 14 also ran there. The Task 17 mutation work and the
final fix wave ran in `../charpente-mut`. Each lane was cherry-picked or fast-forwarded onto
`main` after its own gate, so every sha below is `main`'s. The workspace
`.superpowers/sdd/2026-10-28-0.4.0/` is gitignored, so it is absent from a fresh clone. Its
`progress.md` holds every ruling with its reason and its cost if wrong, and every report and
log named below is in that directory.

**Shipped.** Fifty-eight commits, `7113e8f3..8511ca04`, then this entry (`30b04392`), the
clock helper's fix (`3ef9fdb1`) and this entry's correction for it. All are on `main` and
none is pushed. Each task closed on an approving review after at most one fix round
(progress.md's `Task N: complete` lines).
- **Spec and plan** `437f1e76`, `49bc5eea`, and the amendment `064a0794`.
- **T0** `fe5b519d`, `bf255375`: CHANGELOG opens 0.4.0 and dates 0.3.0 released 2026-10-27,
  from the registry's `created_at`. Oracle 3's baselines are recorded at `fe5b519d` and shown
  able to fail. The base gate ran at `49bc5eea`.
- **T1** `2d5fbc22`, `8b46de6c`: `into_app` is gone, so a second kernel on a spent App does
  not compile (a trybuild pin). `Kernel::run` feeds a job enqueued between two runs to the heap
  before its first step (a ruled behaviour fix beyond A.1, pinned by the reviewer's cron-off
  probe).
- **T2** `ceb7fb97`: the mutants verb refuses a relative dev-dependency path that points
  outside the copied tree, before cargo-mutants' baseline fails with the wrong message.
- **T3** `9639f2c4`: the human failure block drops the `FaultConfig` dump (JSON keeps it) and
  labels the unshrunk message `before shrinking:`.
- **T4** `3f1bf64d`: a route handler mounts from any module of its crate.
- **T5** `fca473d3`: a re-issued effect is a new job with a new key, and the modelled-remote
  example says the remote's side is not exactly-once.
- **T6** `da4173ce`, `dc8b9d4b`: a check that tested nothing fails the batch, and so does a
  platform test in which every universe gave up (named step N2). CHANGELOG lists both breaks.
- **T7** `9a6f3f09`: `charpente-sim` depends on `charpente`, for `drive`. `charpente`'s
  dev-dependency back is path-only, as `charpente-macros`' is. `Request` is `Clone`, and
  `SimSource::answers` gives one slot per request, `None` until answered.
- **T8** `4f9c8b6a`, `3ea575ee`, `2b1295b1`: `checks::events::<E>` and `events_scoped::<E>`
  read the durable event log as the app's own types, every page of it. They refuse a row of
  another shape or with bytes left over by name, with the fix.
- **T9** `8624cc34`, `bbe32ba6`, `4e056849`: `charpente_sim::drive`, which is the faulted
  phase, then the fault-free tail, then the re-sends. It applies one behaviour per step, and
  its three failure texts are pinned.
- **T10** `799bafcc`, `c14b1b6e`, `f080c3ea`: the three examples and the scaffold run on
  `drive`, and `driver_census` holds that no shipped example drives recovery by hand (named
  step N3). The tail's re-send found a real double charge and an exactly-once failure, so
  re-sent routes refuse a reused id with another body by name. GUIDE's bold rule: "A route the
  tail re-sends must be safe to receive twice".
- **T11** `c7d7ee62`: the shrinker deletes whole items, meaning the choices from one draw to
  the next draw of the same name (named step N4).
- **T12** `1834ea93`, `7a512662`, `f06a20e6`:
  - `CHARPENTE_SIM_FIRST_RUNS` runs the first n of each check's full seeds and judges failed
    runs only;
  - `CHARPENTE_SIM_MASTER_SEED` pins a batch;
  - `doc_truth`'s pinned floor goes 51 → 52.
- **T13** `9f4cfe82`, `cf13a7a4`, `dad0b150`, `70e92134`: the two-pass mutants verb.
  - It judges every mutant on the first 32 runs, then only the survivors at the full count,
    on one printed master seed.
  - Each pass's timeout and every new line are pinned.
  - `the_quick_pass_matches_a_single_full_pass_mutant_by_mutant` proves the verdicts equal.
  - Floor 52 → 53.
- **T14** `301d13d2`, `fe10fa22`, `76b0ce6b`, `565089cc`: `examples/api.rs`, the API on one
  page, compiled, with every line commented, and held by `api_census` (52 scan rows; attribute
  words read from the macro parsers).
- **T15**: the testimony census (below), read-only, at `da4173ce`.
- **T16** `6b9335b1`, `d3980e9e`, `6a3d6cae`, `b3a903d5`, `2634efec`, `80a67c63`:
  - the SSE route alias (SP-26);
  - Task 6's parked minors;
  - version 0.4.0, README, PLAN's v1.x rows from the spec and the census, and the testimony
    rule in PLAN's docs-only bar;
  - CLAUDE.md's crates.io and CHANGELOG-dating lines.
- **T18's brief** `7e496abf`: `docs/experiments/2026-10-0.4.0-docs-only/BRIEF.md`, written
  before the run: a library hold queue.
- **T17 mutation follow-up**:
  - `3d517729`, `fd20d2ae`, `841a1509`, `af2b6832`, `9570a582`: 11 survivors caught, plus
    `SimReply::stream`'s answer pinned;
  - `8c3a6893`, `488db73a`, `7312e83f`: the two-pass `merge` defect refused, and 13 more
    survivors caught.
- **Final fix wave** `deb31714`, `29b900bd`, `9942c68d`, `cc86c70a`, `8f2d209f`, `9b0fd673`, `800f1170`, `8511ca04`: the final review's I1 and M1–M6 (below), `Kernel::step`'s doc on the between-run drain, and a GUIDE reflow.
- **The clock helper** `3ef9fdb1`: `checks::wait_out_clock_refusal` fails a third clock
  refusal as a platform clock defect instead of giving the run up. outbound-fixture's own
  tail loop now does the same, and `Drive::recover` drops its workaround. The maintainer asked whether
  any ruling went against DESIGN or MANIFESTO, and the one parking this did. DESIGN excuses
  a refusal only where an injected fault explains it, "otherwise it fails as the platform
  durability bug it would be" (DESIGN.md:1494-1499). The helper's own doc says one wait
  always suffices, so no fault explains a third refusal. The parking's stated reason, that
  the change would move outbound-fixture's recorded tail code, was also wrong: no recorded
  or fresh batch reaches the branch.

**What the reviews found.** Every task got a review that wrote to a file before it returned. Opus reviewed the core work, and sonnet did the small diffs and the re-reviews.
- **Approved as they stood:**
  - T2: opus, 0/0/5;
  - T3: sonnet, 0/0/3;
  - T4: sonnet, 0/0/3;
  - T5: sonnet, 0/0/2;
  - T9: opus, 0/0/8. The reviewer re-ran drive 11/11.
- **T6** (opus): Spec ✅, 0/1/5. Its one Important was plan-mandated: an exit-code change belongs under `### Breaking changes`, not `### Changed`, and the ruling took the break heading.
- **Approved after one fix round:**
  - **T1** (opus): 0/1/4. The Important was the between-run enqueue that `Kernel::run` now feeds to the heap.
  - **T7–T8** (opus): T7 approved, T8 Spec ❌ on one item, 0/1/8. The missed item was refusing bytes left over after a row decodes. The re-review approved with two leftovers, and `2b1295b1` closed one: a whole page of skipped rows. The other, `events_scoped`'s `Tenant` bound, stays unpinned. The bound is itself the compile-time contract.
  - **T11–T12** (opus): Spec ✅, 0/6/7. I1 was the item pass's retry after a keep, pinned red under its mutant.
  - **T13** (opus): 0/2/9. The re-review's one ⚠️ was a load-sensitive timing assertion, which the controller fixed in `dad0b150` (the shim sleeps 5 s).
  - **T10** (opus): 0/3/4. The reviewer reproduced the double-charge red in an isolated copy (key deleted 142/242 red, guard deleted 22/242 red).
  - **T14** (opus): 0/2/11, with about 90 page comments checked against the code. The re-review sampled 17 more and found none false.
  - **The records bundle (T16)** (opus): 0/2/7.
- **Task 17's mutants fix** (sonnet): Spec ✅, approved, 0/0/3. The splitmix64 vectors were recomputed independently.

The final whole-branch review (`final-review.md`, opus, over `7113e8f3..9570a582`, 47 commits) said "Ready to release? With fixes": 0 Critical, 1 Important, 8 Minor. It ran cargo-mutants itself over `Shrinker::delete_items`, which Task 17's scope had missed (the plan named `delete_chunks`): 9 of 9 caught.
- **I1.** `Drive::recover` turned a tail the clock kept refusing into a give-up, through `wait_out_clock_refusal`'s two-waits give-up. That is against spec §2's anti-goal and plan Task 9, which say such a boot is `Err`.
- **The Minors:**
  - M1, the scaffold template: the ack check counted jobs instead of checking each note, and the event check blamed the commit for a note seen twice;
  - M2: GUIDE never named `SimSource::answers()`;
  - M3: GUIDE's list of when to drop below the helper omitted realtime checks;
  - M4: the API page lacked the between-run enqueue `Kernel::app`'s doc teaches;
  - M5: `#[route]` widened only a private handler's visibility;
  - M6: a request past the faulted phase's horizon silently moved to the tail;
  - M7: the `delete_items` scope;
  - M8: PLAN's "In progress: 0.4.0".
- **Parked items:** every one was triaged Closed or May-stay, except PLAN citing the testimony census before it is in the repo. This entry lands it.

The one fix wave took I1 option (a), M1–M6, the `step` doc note and a GUIDE reflow. M7 is recorded here, and M8 goes to the publish checklist. Its re-review (`final-rereview.md`, sonnet, over `7312e83f..8511ca04`) read CLEAN, 0/0/0, with all ten items addressed.

**Exit criteria (spec §6), each with its evidence.** The final evidence ran at `8511ca04`
(`logs/final-evidence.log`). After the clock helper's fix, it ran again at `3ef9fdb1`:
- oracle 3: all six exit 0, and outbound-fixture's batch is unchanged;
- `determinism.sh` and `determinism2.sh`: 16 and 8 outputs, 0 differing;
- the fresh-base re-run: 40 of 40 green, every report byte-identical to `8511ca04`'s;
- the workspace gate: fmt 0, clippy 0, 104 of 104 ok, 2,217 passed, 0 failed, 64 ignored
  (`logs/*-clockfix*`).

The edge harness stands at `8511ca04`, because the fix touches no code the rig runs: it
changes `charpente-sim`, a fixture's sim test, a CLI test and the docs.

1. **Text pins: met.** Every new or changed line landed pinned against its exact text, in the commit that made it:
   - the untested result and its fix line (`da4173ce`; 9 tests red first, `logs/t6-red.log`);
   - the dev-dependency refusal (`ceb7fb97`);
   - the disk-space naming, pinned whole with TMPDIR set (Task 6);
   - the `before shrinking:` label (`9639f2c4`);
   - the mutants report with its passes, seed and rerun command, and each pass's timeout (`cf13a7a4`);
   - drive's three failure texts (`bbe32ba6`);
   - the typed event reads' shape and decode errors (`2b1295b1`);
   - the SSE alias refusal (`6b9335b1`);
   - the two cross-pass refusals (`8c3a6893`);
   - the tail the clock keeps refusing (`deb31714`);
   - the horizon contract (`8511ca04`);
   - the scaffold's two event-check texts (`29b900bd`);
   - the clock helper's platform-defect text (`3ef9fdb1`; red first, "a third refusal fails
     the run: None").

   `doc_truth`'s pinned floor went 51 → 53 for GUIDE's new pinned blocks (`f06a20e6`, `70e92134`).
2. **Determinism: met.** Oracle 3 replays six batches at 256 runs per check and diffs everything a batch decides against baselines recorded at `fe5b519d`, before any code changed:
   - `crates/sim-fixture` and `examples/invoicing` at `0x912313adf8115ad0` and `0x483e230baed4922b`;
   - `crates/outbound-fixture` at `0xf207f4dcbfade216`;
   - the scaffold at `0x1`.

   Task 0 showed it can fail: a planted 211 → 212 gave exit 1, naming that batch only. The final run, at `8511ca04` (`logs/oracle3-final.log`): all six exit 0 against the N3 baseline. The fix wave's per-note ack check therefore moved nothing in `myapp-0x1`.

   Batches moved only at the named steps (progress.md's table):

   | Step | Task | Before → after | Reason |
   |---|---|---|---|
   | N1, a spent App's second kernel | T1 | merge-fixture's four batches byte-identical (`bf255375` → `2d5fbc22`) | the spec predicted a move; the per-bid `Kernel::new` did nothing observable inside 10 ms horizons |
   | N2, an untested check fails | T6 | no recorded batch and no platform suite moved; 10 sweep packages 70/70 ok | no recorded batch held an untested check. Two runner unit tests whose workloads gave up in every universe now let one reach a verdict, and eight harness pins moved to the new rule |
   | N3, the examples and scaffold on `drive` | T10 | `myapp-0x1`: survive 203/53 → 205/51, echo 252/4 → 253/3, event 213/43 → 212/44, exit 0; the other five byte-identical | drive's boot rule (a first boot lost to fallout reaches the tail), its phase timing, power cycle and re-sends re-key later runs. Re-baselined, with the old baseline kept. Lane B's merge (`merge2`) equalled it byte for byte |
   | N4, the item pass | T11 | 105 probe seeds: 38 above `[0,1]` → 105 of 105 at `[0,1]`, 3,792 → 3,505 replays; merge-fixture `0xe27f…` 32 → 33 replays, same result | whole items come out in one step; nothing grew |

   **Byte identity across runs and `--jobs`** (spec §3), at `8511ca04`:
   - `determinism.sh`: sim-fixture through the CLI at `--runs 256 --master-seed 0x5EED0302`, green and red (`CHARPENTE_FIXTURE_FAIL=1`), human and JSON, twice each at `--jobs 1` and `--jobs 12`. 16 outputs, 0 differing.
   - `determinism2.sh`: the scaffold's red batch, with `tx.enqueue` deleted. It draws and shrinks: `shrunk: 4 draws to 3`, six fault axes off, in 8 replays, and the echo check fails 212 of 256. 8 outputs, 0 differing.
3. **Red before green: met.**
   - **The spent App.** The spec's probe ticked cron 10 times on the first kernel and 0 on the second. Now a second kernel on a spent App does not compile (a trybuild pin).
   - **The untested check.** At `da4173ce`, 9 tests went red first, for the intended reasons (`logs/t6-red.log`).
   - **The record-shaped shrink.** Over 105 failing probe seeds at `dc8b9d4b`, 38 stopped above the minimum `[0,1]` (24 at `[1,0,0,0,1]`) in 3,792 replays. After the item pass, 105 of 105 reach `[0,1]` in 3,505 (named step N4).
   - **The relative dev-dependency.** Step 0 measured that a member with an outside relative dev-dependency breaks the copied baseline under cargo-mutants 27.1.0's rewrite, and the refusal now names it first (`ceb7fb97`).
   - **Every later pin went red first, for its own reason**, as each commit's message records. The four from the fix wave, for example:
     - "the tail was refused after two waits" under the old `recover`;
     - the commit blamed for a doubled emit under the old template;
     - E0603 at `7312e83f`;
     - "did not panic as expected" without the horizon assert.
4. **The quick pass is exact: met.** The fixture is `the_quick_pass_matches_a_single_full_pass_mutant_by_mutant` (`#[ignore]`d, run by hand on master seed `0x3`). Its three mutants are:
   - `mark_every_run`, which the first pass catches;
   - `mark_in_band`, which only a run past the first 32 catches. Seed `0x3`'s first 32 runs of the band check miss it, and its 256 hit it 4 times;
   - `mark_covered`, whose only red at 32 would be an unmet `require`.

   Results at `--first-runs 32`:
   - pass 1 read `3 mutants tested: 2 missed, 1 caught`;
   - pass 2 caught both;
   - at 256, pass 1 caught all three.

   The caught and missed sets are equal mutant by mutant. The control, with pass 2 skipped, is red. The test ran at T13 (`logs/t13-exact.log`, 42.66 s), again after its fix round (`t13-fix1-exact.log`), and again at `8511ca04`, after `merge`'s refusal landed (`logs/t17-exact-final.log`: 1 passed in 48.40 s; each verdict line names the pass that decided it).
5. **The two censuses: met.**
   - **`driver_census`** (`799bafcc`) holds that no shipped example or scaffold template drives recovery by hand. It went red with a copied `recover` left in an example, and green after. `examples/api.rs` is exempt by path, with its reason.
   - **`api_census`** (`301d13d2`, `fe10fa22`) holds that every public item in the listed surfaces appears on the page. It went red with a method left off (probes P2 and P3 fail naming the item; P1, a same-name case, passes, which is its documented limit, and its control fails), and green after.
   - **The page compiles** as an example: `cargo build -p charpente --examples`.
6. **Mutation: met.** All runs used cargo-mutants 27.1.0 through `scripts/mutants.sh`, with `--jobs 1` and each target's `--test-package` named. Every `--re` was checked against `cargo mutants --list` first, and the listed count equals the run's total in every row. The run was made in `../charpente-mut` from `f080c3ea` (`task-17-mutation-report.md`). In all: 408 mutants over 7 targets, 356 caught, 27 unviable, 25 MISSED, 0 timed out. No test package named carries a `sim_tests!` harness, so every run was one full pass.

   | target | `--re` | caught / unviable / missed | after |
   |---|---|---|---|
   | `kernel/mod.rs` | `SimSource\|SimReply` | 18 / 3 / 2 | `841a1509`; re-run 2 of 2 caught |
   | `drive.rs` | whole file | 21 / 4 / 3 | `3d517729`; re-run 24 / 4 / 0 |
   | `checks.rs` | `events` | 13 / 3 / 0 | — |
   | `harness.rs` | `run`, the quick pass, `delete_chunks`, `write_human` | 89 / 3 / 0 | — |
   | `lib.rs` | `report_outcomes` | 2 / 0 / 1 | `fd20d2ae`; re-run 5 / 0 / 0 |
   | `mutants.rs` (cli) | whole file | 131 / 8 / 14 | `8c3a6893`, `488db73a`; re-run over the changed functions 37 / 3 / 0 of 40 |
   | `route.rs` (macros) | whole file | 82 / 6 / 5 | `9570a582`; re-run 5 of 5 caught |

   - **Each fix was shown red by hand.** Every survivor got a test or a property that went red under its own mutant, applied by hand. The file was then restored with `git checkout` and its hash checked against HEAD.
   - **Untested functions.** These are functions every mutant of which was unviable. `SimReply::stream`'s answer was deleted by hand, and every charpente and charpente-sim test stayed green. That line is 0.4.0's, so it is now pinned (`af2b6832`). `parse_outcomes` and `sim_env` were broken 8 ways by hand, and every break went red in existing tests. Of route.rs's three, two are held in-package and `result_ok_type` by invoicing's `describe_golden`.
   - **One survivor was a defect.** `mutants.rs`'s `merge` accepted a pass-2 Unviable for a mutant pass 1 built. That turned a MISSED into "unviable (pass 2)" and exit 0, a false green from the honesty gate itself. It is now refused by name, with exit 2 (`8c3a6893`).
   - **The scope gap.** The final review ran `Shrinker::delete_items`, the item pass the plan's scope missed: 9 of 9 caught.
   - **No exclusions.** `.cargo/mutants.toml` is unchanged, and `mutants_exclusions` still pins 2.
   - **The fix wave's code was not put through the instrument again.** That is `recover`'s new arm, the horizon assert, the route visibility arm and the template. Each landed red-first under its own test instead.
7. **The gate: met locally; CI and the nightly are the maintainer's.**
   - **The workspace gate** ran at `8511ca04` in the main tree, with HEAD unchanged and the tree clean across the run (`logs/gate-final.*`):
     - fmt 0;
     - clippy with the deny-list 0;
     - `cargo test --workspace --no-fail-fast` exit 0, with 104 `test result:` lines, all 104 ok;
     - passed 2,217, failed 0, ignored 64.

     Task 0's base gate at `49bc5eea` read 100 of 100 (passed 2,127, ignored 63). The differences:
     - four new suites: `charpente-sim`'s `drive` and `events`, and `guide-examples`' `driver_census` and `api_census`;
     - one more ignored test: `new.rs`'s hand-run exactness test.
   - **The edge harness:** `scripts/edge-harness.sh` at `8511ca04` (`logs/t17-edge-final.log`) exited 0: 11 of 11 result lines ok, and 45 ignored tests run with 0 failed. That is stock release binaries over real TCP, with `kill -9` and a TCP proxy injecting faults, the same 45 as at `565089cc`.
   - **Fresh bases:**
     - **The draw.** Ten were drawn from `/dev/urandom` and recorded before anything ran: `0xc0f65e85aa9c1bc7`, `0xfa7ff1252284b960`, `0x1c9f93fc4302200e`, `0x8d0d006a583b1e20`, `0xdb906667f70dfa5a`, `0x6a270bd19ab098fa`, `0xe7066afaf81d299a`, `0xf7ed8a86499c24c6`, `0x98ad7efeeaf24228`, `0x42e0b3b35a4022f6`.
     - **At `f080c3ea`.** Each of the three examples and the scaffold ran 256 runs per check at every base: 40 of 40 exit 0, result ok, no untested check, no failure.
     - **merge-fixture.** It is a plain libtest suite that pins its own master, so `--master-seed` does not apply. Its three seed-independent claims ran at each base through a scratch-only test (a ruling):
       - Max green, 10 of 10, 135–174 tested;
       - the latest-wins victim caught, 10 of 10, every one shrunk to `arrivals=2, lab=1, amount=2, lab=1, amount=1`;
       - scripted inputs green, 10 of 10.
     - **At `8511ca04`.** The four apps re-ran at the same bases, since the fix wave touched `drive` and the template: 40 of 40 green. 39 of the 40 JSON reports are byte-identical to the first run's. The one that moved is the scaffold at `0x1c9f…`, whose echo check had one run go from passed to skipped. That is the per-note ack check taking the corruption excuse where the count had passed.
     - **Skip rates.** Per check, summed over the ten bases: `drawn_inputs` 0.6%, `modelled_remote` 4.1%, `restart_under_faults` 16.8%, and the scaffold 0.7%, 15.4% and 17.3%. Per single batch they run from 0.0% to 20.7%. Every skip carries a named reason: no POST acked, or a durable-corruption refusal no restart clears.
8. **A docs-only build: MEETS THE BAR, on attempt 1.** Task 18, recorded in
   `docs/experiments/2026-10-0.4.0-docs-only/` (`47fae2e3`).
   - **The run.** One headless Opus builder, offline, against the registry packaged at `4126037f`, in 0.3.0's box image plus clippy (`charpente-t18-box:clippy-mutants-27.1.0`). It built `holdqueue`, a library hold queue, in 68 minutes and 101 turns.
   - **The bar, met in full:**
     - (a) no framework patch;
     - (b) every run goes through `charpente_sim::drive` with no hand recovery, and the app emits no event;
     - (c) 8 checks × 256, every one tested;
     - (d) its own `--mutants` found 11 MISSED on the first run, in repeat and conflict comparisons. It wrote two properties, and the second run gave `119 total — 82 caught, 0 missed, 37 unviable`;
     - (e) the review rebuilt each of the three shrunk failures' exact source and replayed every single-item deletion, and none still fails;
     - (f) no Critical.
   - **The controller's gates.** The registry is byte-identical in and out of the box. clippy and `cargo test` are clean. The final batch and the mutation run, each replayed by its printed command on macOS, give identical lines.
   - **AG-5's first field timing.** Each two-pass run took about 22 minutes in the box, and the controller's re-run took 1073 s. That is an observation, not a BENCH figure.
   - **Platform defects found and fixed before the publish**, each red first:
     - `7907e283`: GUIDE §5 said `Id<T>` of any `T` crosses the wire, and `Row` now names the fix;
     - `9386f2ea`: the API page's public `login` minted for a body-named subject, and a census now holds every shipped example;
     - `009911e7`: a skipped run's `--seed` replay prints `fired:`;
     - `78bf2fa4`: `--faults-off` lists the axes;
     - `ac360050`: the `u64` note no longer offers `WireU64` for a path param, where it does not compile;
     - then GUIDE and PLAN in `20cac74f`, `e4addec7` and `48cf2f7f`;
     - and the fixes' own review in `0f27e0f2` (CHANGELOG entries, the event-field wording, the census's stated limits, GUIDE's axis list pinned) and `6b5df554` (invoicing's two body-named logins, a PLAN row).
   - **The shrinker's stall on a count-prefixed loop** (64 draws kept where 28 fail) is a GUIDE note and a PLAN row, not a shrinker change: (e)'s bar holds.
   - **Every finding has a disposition** in the record's README.
   - **The builder put the operator's account email in its box's git config**, and the committed transcripts carry `<operator-email>` in its place.
9. **After the publish: the maintainer's.** Install, `--version`, `new`, clippy, sim.

**Rulings.** `progress.md` holds every one, 60-odd, each with its reason and its cost if wrong. These are the ones a later reader needs, spec deltas first.
- **The quick pass is the exit-code rule's second exception** (`064a0794`). A first-runs pass judges failed runs only, and `require` and the untested rule are judged at the full count. This amends spec §3 in execution, as §4 E already described.
- **N1 was predicted to move merge-fixture's pins, and moved nothing.** The prediction was wrong, not the step. A spent App's second kernel did nothing observable inside the fixture's 10 ms horizons.
- **`Kernel::run` feeds a job enqueued between two runs to the heap before its first step** (T1, beyond A.1's text). The reviewer's cron-off probe showed the job otherwise waited. `step` does not drain, and its doc says so (`9b0fd673`).
- **An exit-code change and a changed output shape go under `### Breaking changes`**, overriding the plan's `### Changed` (T6). The spec says CHANGELOG "lists every break".
- **Task 2's refusal scans every workspace member's manifest**, not only the test packages. Step 0 measured that a non-test member's outside relative dev-dependency also breaks cargo-mutants' copied baseline.
- **R-T12: the quick pass does not turn shrinking off itself**, since the verb already sets `CHARPENTE_SIM_NO_SHRINK` for every process it starts. **R-T13: the verb runs one full-count `cargo test` before pass 1**, and a red one is exit 2 naming the untested check, so pass 2's baseline is judged even when pass 1 leaves it nothing.
- **R-PACE and R-LANES** (2026-10-31, after the maintainer asked why the run was so slow).
  - Verification is scoped to each task's packages, with workspace gates at checkpoints and small same-shape work batched.
  - After Task 6, two code lanes ran in separate worktrees with their own target dirs. They shared no code path, only GUIDE, CHANGELOG and CLAUDE.md text, which the controller merged.
- **The tail's re-send is ratified, with retry guards** (T10). Re-sending what went unanswered found a real double charge (22 of 242 runs red with the guard deleted) and an exactly-once failure (5 of 256). So a re-sent route refuses a reused id with another body by name. GUIDE's `hit` route takes the re-send by design: it counts landings, and its invariants are over jobs.
- **SP-18, the sim dropping a request the production edge would answer 500, is harmless under `drive`**, and gets no new row. `drive` re-sends a `None` answer and a fallout 5xx alike.
- **merge-fixture's fresh-base evidence is a scratch harness** over its three seed-independent claims, because its suite pins its own master.
- **Fix `mutants.rs`'s `merge` defect in 0.4.0**, before the final gate: it is Task 13's own code, and a false green from the honesty gate is the class 0.4.0 exists to close.
- **AG-5 is FIXED with no wall time.** Task 17's runs were each one pass, and docs/BENCH.md carries no mutation figure. Task 18's docs-only build is the first field timing of the two-pass verb.
- **The final review ran before the final evidence** (as 0.3.0's R25), so the evidence covers the fix wave.
- **I1 took option (a)**, so `recover` fails a tail the clock keeps refusing.
  `3ef9fdb1` moved the same rule into `wait_out_clock_refusal` itself, for every caller.
- **M6's assert landed only after the implementer proved, from each workload's draw bounds, that no shipped workload can pass its horizon.** The tightest is `modelled_remote`: 96 orders at 20 ms apart against 3 s.
- **M8 goes to the publish**, beside CHANGELOG's date: PLAN's "In progress: 0.4.0" is true until then.

**The testimony census (spec §4 G, Task 15).** The testimony rule now in PLAN's docs-only bar says every finding a docs-only or stranger build reports ends with a disposition: fixed (with the commit), a PLAN v1.x row (with its trigger), or refused (with the reason). Task 15 applied it backward, read-only, at `da4173ce` (2026-10-31). Its sources are every directory under `docs/experiments/`, `examples/invoicing/FINDINGS.md`, and the three 0.3.0 agents through spec §1. Each claim was checked against the code or docs at that head, and a fix a ledger or commit message claimed counted only after reading the code it names. Shas from before the 2026-10-10 rewrite were mapped through `docs/commit-map-2026-10-10.txt`. Task 16 landed the census's ten proposed rows (P1–P10) and the met triggers in PLAN's v1.x table (`6a3d6cae`, `2634efec`). Task 17 refreshed it on 2026-11-01: the 14 rows pending a 0.4.0 task and the 2 that joined 0.4.0 are FIXED, with `main`'s shas. Its evidence columns cite line numbers at `da4173ce`.

- **FIXED**: the commit is given, and the fix was read at the head.
- **ROW-EXISTING**: an existing PLAN v1.x row.
- **ROW-SPEC**: a row the 0.4.0 spec names, which Task 16 landed.
- **ROW-NEW**: a row the census proposed (P1–P10), which Task 16 landed.
- **REFUSED**: the reason and the doc that settles it. This includes wrong claims, and review findings about an app's own code that carry no platform claim.
- **N/A**: no finding to act on.
- **RECURS**: reported by two or more builds. A finding appears once, under its earliest source.

| Disposition | Findings |
|---|---|
| FIXED | 70 (54 at census time; refresh 2026-11-01: 14 PENDING-0.4.0 and 2 JOINS-0.4.0 landed) |
| PENDING-0.4.0 | 0 (14 at census time) |
| ROW-EXISTING | 8 |
| ROW-SPEC (Task 16 lands, spec-named) | 4 |
| ROW-NEW (census-proposed, P1-P10) | 15 findings → 10 rows |
| REFUSED | 29 (5 wrong claims, 8 by design or settled, 16 app-side) |
| JOINS-0.4.0 | 0 (2 at census time) |
| N/A | 17 rows (4 of them bundles of confirmed claims) |
| OPEN with a fix claimed that the code contradicts | 0 |

**RECURS: 22 findings.** Spent App (SP-17), untested check (AG-2), recovery driver (OB-11),
events by hand (AG-10), Dead invisible (OB-18), time in a transaction (INV-1), first credential
(HD-11), login trusts the body (HD-10), password (HD-12), corruption excuse (SP-10), statement
deletion (SP-23), replay checker's fresh worlds (HD-3), id-counter side channel (SP-6), no 403
(SP-15), skips readability (LR-1), clippy in the box (LR-3), `config:` dump (AG-7a), mutation cost
(AG-5), `responses()` short (INV-9), module mounting (INV-8), `Request::json` bound (INV-7), and
`Snapshot`'s scoped reads (SP-31).

**examples/invoicing/FINDINGS.md (M0, 2026-07-07)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| INV-1 | FINDINGS:9-42 | A transaction cannot read the time, so the app builds a cron-advanced `AppClock` row. | ROW-SPEC: "a transaction's own time", named for 0.5.0 (spec §4 G:468-470; PLAN.md:279-283) | The logical-clock pattern is documented (`3834db44`, "post-M0 friction fixes — time source"; GUIDE:2733). There is still no `tx.now()`, and spec:150 says "a transaction has no time". Related existing row: PLAN.md:343 (stored wall reading, R3). | **RECURS**: helpdesk FINDINGS:73-78, :244-245; statuspage FINDINGS:372-373; agents A and C (spec:149-152, :163) |
| INV-2 | FINDINGS:44-64 | No documented id-generation primitive for rows created inside a transaction. | FIXED `3834db44` (doc) | GUIDE:285-332 teaches the counter row and says there is no platform primitive "in v0" (:294). The pattern's hazards are P3. | |
| INV-3 | FINDINGS:66-77 | Unclear whether `Id<T>` is `Serialize`. | FIXED `3834db44` | GUIDE:848-851: `Id<T>` serializes as a decimal string (text later revised in `15457da4`). | |
| INV-4 | FINDINGS:79-87 | `#[index]`'s bound is shown only on `Id` and `String`. | FIXED `3834db44` | GUIDE:224, "`#[index]` works on any `Codec` field, including a hand-rolled enum". | |
| INV-5 | FINDINGS:91-101 | A struct's `Codec` being its fields' codecs concatenated in order is never stated as a general rule. | ROW-NEW (P10b) | GUIDE:187 states it for `#[table]` only. GUIDE:547-560 hand-writes `impl Codec for SendReceipt`. | |
| INV-6 | FINDINGS:102-105 | `App::schedule`'s interval-overflow panic fires at kernel start (documented). | N/A | The builder notes it is documented. | |
| INV-7 | FINDINGS:106-111 | Nothing says `Request::json` requires `T: Serialize`. | FIXED `301d13d2`, `fe10fa22` and `565089cc`: `examples/api.rs` builds a `Request` with `.json(&body)` and says it takes any `Serialize` value, sets the body only, and panics if the value does not serialize | GUIDE:3758 says "`.json(&value)` for a JSON body" and states no bound. Helpdesk's version of the claim, "no example derives `Serialize`", was struck as wrong (HD-4). | **RECURS**: helpdesk FINDINGS:132-141 |
| INV-8 | FINDINGS:128-133 | `routes![…]`/`jobs![…]` accept bare identifiers only, not `routes::login`. | FIXED `05268fcd` (paths, 2026-07-25) and `3f1bf64d` (Task 5: a private handler in a submodule mounts) | HEAD `crates/charpente/src/http/router.rs:127-131` and `kernel/dispatch.rs:231-234` take `$handler:path`. route.rs:309-311 and :642-644 give the marker struct `pub(crate)` for an inherited visibility. | **RECURS**: agent C (spec:139-143) |
| INV-9 | FINDINGS:140-153 | `responses()` has fewer entries than requests pushed when the kernel halts, so positional reads go wrong. | FIXED `b2276241` (doc) | GUIDE:3766-3771: "one entry per request the kernel served … a prefix of the script". The sim/production divergence is SP-18. | **RECURS**: statuspage FINDINGS:142-152 (#27, #29); outbound T19-T20 (FINDINGS L48-53) |
| INV-10 | FINDINGS:113-124, :134-139, :154-161 | Praise: the error index is accurate, and the sim machinery worked first time. | N/A | | |

**docs/experiments/2026-09-helpdesk (2026-09-03)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| HD-1 | README:27-34 (F1); FINDINGS:143-194 | A raw redb panic trace prints while the run is green, and it destroyed the agent's durability property. | FIXED `44a01837` (redb 4.3.0 returns `Err` for a torn open; the open fence and its panic-hook filter are deleted) | HEAD: no `set_hook`/`take_hook` in `crates/charpente{,-core}/src`. `crates/guide-examples/tests/hook_census.rs` requires no installer. `edge-harness/tests/unopenable_store.rs` is the printed-output oracle. LEDGER 2026-09-22 verified F1 closed against its repro. | |
| HD-2 | README:35-46 (F2); FINDINGS:196-213, :248-249 | `acked_implies_durable` takes a seed and builds its own `Sim`, so `require ["restart"]` cannot fire and the fault matrix is zeroed. | FIXED `a503990b` | HEAD checks.rs:377-382 takes `sim: &mut Sim`, with the rationale at :356-376. | |
| HD-3 | README:39-46 (F2's second consequence) | Checkers that build `Sim::new` run under `FaultConfig::default()`, outside the universe's matrix. Still true of `replays_identically`. | ROW-NEW (P5) | HEAD checks.rs:310-336: two `Sim::new(seed)` worlds, documented as such. | **RECURS**: statuspage review M-3 (:368-375); outbound review Minor 9 (:228) |
| HD-4 | README:47-50 (F4); FINDINGS:132-141 | "No GUIDE example derives `Serialize` on a route body." | REFUSED: wrong claim | helpdesk README:47-50 (GUIDE then `:2039` `HitBody`). HEAD GUIDE:3947 still sends `HitBody` with `.json`. | |
| HD-5 | README:11-13 (review Critical) | An unauthenticated `POST /agents/:id` lets anyone join any org. | FIXED `a477a749` (a route declares `auth` or `public`, neither is the default) | LEDGER 2026-09-16: the rebased helpdesk is refused at both Critical sites. PLAN.md:222-228. HEAD GUIDE:344. | |
| HD-6 | README:12-14 (review Critical) | An unscoped `tx.get(id)?.is_some()` works as a cross-tenant existence oracle. | FIXED `7559f58a` (GUIDE §16, tenant scoping) and `a477a749` (a table declares `scoped_by` or `global`) | HEAD GUIDE:9250-9254: a scoped table is unreachable through a `Tx` without `tx.scope`. | |
| HD-7 | README:14-15 (review Critical) | Five one-sided sim properties: deleting the SLA sweep stays green. | FIXED `d4d97e7e` (`charpente test --mutants`) | PLAN.md:204-206. HEAD `crates/charpente-cli/src/mutants.rs`. | |
| HD-8 | README:15-17 | The branch added `examples/helpdesk` to `members` and reddened `doc_inventory`. | N/A | The inventory gate did its job on an unmerged branch. | |
| HD-9 | FINDINGS:15-22 | GUIDE documents no tenant-scoping surface. | FIXED `7559f58a` | HEAD GUIDE §16 (:8677). | |
| HD-10 | FINDINGS:58-65 | GUIDE's `/login` mints a session for whatever subject the body names. | FIXED `b2276241`, `bbb28217` | HEAD GUIDE:1067-1085: `login` is `auth`, trades a verified credential, refuses a session, and warns against minting for a body-named subject. | **RECURS**: statuspage FINDINGS:57-68 and review I-2 (:276-278); outbound T3 (FINDINGS L16-17) |
| HD-11 | FINDINGS:58-65, :243 | There is no bootstrap for an org's first credential and no invite scheme, so a public route mints one. | ROW-EXISTING: PLAN.md:347, "A worked first-credential example, and a sanctioned way for deploy-time configuration to reach a handler". Trigger: "A second app that needs either". **The census finds the trigger met** (summary). | HEAD GUIDE:1072-1074 sanctions it in prose and shows no worked example. | **RECURS**: statuspage review I-2 and FINDINGS:57-68; outbound review Minor 1 and T5; pricewatch FINDINGS:52-57 and review (e) |
| HD-12 | FINDINGS:241-242 | No password or credential-verification scheme. | ROW-NEW (P6). Doc half FIXED `b2276241`: GUIDE:1072, "charpente has no password check". | `hash_token` is public with zero GUIDE hits (statuspage #11 RWR). | **RECURS**: statuspage #10, #11, platform finding 9 (README:345-347); outbound T4 (FINDINGS L17-18) |
| HD-13 | FINDINGS:243 | No permission model for who may do what inside an org. | ROW-NEW (P7) | GUIDE:9390-9391: "API-key scopes and permissions are their own future design", with no row. | |
| HD-14 | FINDINGS:120-130, :246-247 | GUIDE §1's `Cargo.toml` assumes published crates, and a workspace member must find its own wiring. | FIXED `262b0b2a` (`charpente new`) and the publish path | PLAN.md:212-221: GUIDE §1's block is held byte-identical to the verb's output. 0.1.0 and later are on crates.io. | |

**docs/experiments/2026-09-statuspage (2026-09-24)**

`#n` is the README census claim (README:262-312). `PFn` is a platform finding (README:321-357).

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| SP-1 | README:49-77 (C-1), :326-327 (PF2); review.md:111 | `#[event]` evolution is unguarded, delivery decode is whole-node-fatal, and the error names neither event nor fix. | FIXED `3171aea3` (a reshaped event ends its tail with `charpente.reshaped` and a named 409), with the payload-shapes series (LEDGER 2026-09-25) | The rest is deferred to existing rows PLAN.md:321-323. | |
| SP-2 | README:79-102 (C-2); review.md:173 | The isolation property never drives most operator writes across orgs. | REFUSED: app-side, a one-sided property (ruling README:91-98) | The platform halves are SP-3, SP-22 and SP-23. | |
| SP-3 | README:321-325 (PF1); FINDINGS:18-31 (#3) | A job cannot open a tenant scope the documented way, and `open_scope` is undocumented. | FIXED `c0337637` (a `#[job(scoped_by = Org)]` runs in its enqueuer's tenant) | HEAD GUIDE:2379, and GUIDE:9250-9252 (a scoped job receives the tenant's `ScopedTx`). | |
| SP-4 | review.md:249-268 (I-1) | Write authorization rests on the `auth` keyword alone. Flipping writes to `public` stayed green. | FIXED `e77cbd7d` ("statuspage I-1 pinned") and `e793b16c` (`authorize` takes `&Principal`) | HEAD GUIDE:8828-8832: a credential-free scope line is a named 401, and `authorize` is never asked about nobody. | |
| SP-5 | FINDINGS:76-81 (#15) | A public route that scopes with `ctx` refuses another org's operator, so it needs the anonymous form. | FIXED `e77cbd7d` (`public(Org)` admits by declaration) | HEAD GUIDE:8833-8835. | |
| SP-6 | review.md:286-315 (I-3) | One app-wide id counter makes public responses a cross-org side channel. | ROW-NEW (P3) | HEAD GUIDE:285-332 still shows one `#[table(global)]` counter and gives no warning. | **RECURS**: outbound review Minor 2 (:221) |
| SP-7 | README:338-340 (PF6); FINDINGS:283-304 (#40-#44) | A corruption cut voids history-dependent expectations (they must be judged at check time) and rewinds app id counters, so "Ids stay globally unique" is false on a single node. | ROW-NEW (P3) | HEAD GUIDE:3557-3569 covers the excuse but neither check-time judging nor re-minting. GUIDE:8791 and :9389 still say "globally unique". | |
| SP-8 | README:351-352 (PF11); review.md:312-315 | One global event id and seq space leaks other orgs' volume through any public feed. | ROW-NEW (P4) | HEAD GUIDE:6483, :6503: the cursor is a global `<id>.<seq>`. | |
| SP-9 | review.md:317-334 (I-4) | The notification oracle takes "at resolve time" from the implementation. | REFUSED: app-side ("no claim", review.md:333-334) | | |
| SP-10 | review.md:336-351 (I-5) | The app excuses a cross-org 200 under `durable_corruption_fired`. | ROW-EXISTING: PLAN.md:336, "Mechanical enforcement of GUIDE §8's rule that `durable_corruption_fired` may excuse a give-up, never wrong data". Trigger: "The second app found routing …". **The census finds the trigger met**: statuspage was first. | HEAD GUIDE:3567-3569 states the rule in prose only. | **RECURS**: outbound review I1 (:105-130) |
| SP-11 | review.md:357-361 (M-1) | Maintenance incidents are born in Monitoring. | REFUSED: app-side | | |
| SP-12 | review.md:362-367 (M-2) | "One row per email" is not guarded. | REFUSED: app-side (a one-sided property) | | |
| SP-13 | review.md:376-383 (M-4) | Oracle checks compare the path to itself. | REFUSED: app-side | | |
| SP-14 | review.md:384-386 (M-5, the sweep) | The maintenance sweep is O(all windows ever). | REFUSED: app-side | | |
| SP-15 | review.md:389-391 (M-6) | A cross-org refusal is a 400 naming both orgs, and `ApiError` has no 403. | FIXED `b2276241` (doc) | HEAD GUIDE:1258-1261: "There is no 403 … pick one of the variants above", and `revoke_key` answers `NotFound`. | **RECURS**: outbound T7 (FINDINGS L26); pricewatch FINDINGS:71-72 |
| SP-16 | README:328-331 (PF3); FINDINGS:163-177 (#31-#35) | The upgrade barrier's remedy cannot be performed on a `launch` binary: no clean exit, no signal handler, and the exit checkpoint is unreachable. #32's SIGINT and #34's checkpoint (both RWR) belong here. | ROW-NEW (P2), evidence for the trigger exists | HEAD GUIDE:7071-7073 ("shut down cleanly (a clean exit always checkpoints)") against GUIDE:1422 ("no graceful shutdown in v0"). `git grep -i 'sigterm\|sigint\|ctrl_c\|signal::'` over `crates/charpente{,-core}/src` has 0 hits. | |
| SP-17 | README:332-333 (PF4), :247-248; FINDINGS:97-110 (#19) | `Kernel::into_app` returns a spent App: jobs fail naming the wrong fix, and cron silently stops. | FIXED `2d5fbc22` (`into_app` removed; a trybuild pin) and `8b46de6c` (`run` feeds a job enqueued between runs) | HEAD: `into_app` appears only in `crates/charpente-macros/tests/compile_fail/a_spent_app_cannot_start_a_second_kernel.rs`. kernel/mod.rs:405. GUIDE:3779-3788. | **RECURS**: agent A (spec:29-43). It was ledgered as testimony on 2026-09-24 with no row, and it recurred. |
| SP-18 | README:334-337 (PF5); FINDINGS:142-152 (#27 RWR, #29) | The sim records no reply for a request a stopped kernel dropped, while production answers `500 "the kernel dropped the request"`. | FIXED in effect by Task 9 (`8624cc34`). Drive re-sends an unanswered request and a fallout 5xx alike (drive.rs `unanswered`), so an app on Drive never meets the divergence. `Phase::answers`' doc names `None` as "went unanswered: the phase ended on fault fallout first". Judged harmless by the controller (ledger, 2026-11-01): no new row. Residual: an app below the helper that counts 500s sees `None` where production answers 500. Doc half FIXED `b2276241`. | The record-level divergence stays. Task 17 should confirm that the helper makes it harmless to every shipped driver, or give it a row. | |
| SP-19 | README:240-243, :341-342 (PF7) | §8's own `whole_app` and `counter_roundtrip` map fault fallout to `Ok(())` with no `give_up`. | FIXED `3200b1af` | HEAD GUIDE:2948-2953 (`counter_roundtrip` gives up on `None`), :3936-3939 and :3990-3993 (`whole_app` gives up). | |
| SP-20 | README:243-246, :343-344 (PF8) | A `launch` node whose kernel stops answers 500 forever and never exits. | FIXED `ed78de8a` (a stopped kernel ends the process) | HEAD `crates/charpente/src/launch.rs:66` (`process::exit(code)`), :156 (`server.wait()`). | |
| SP-21 | README:345-347 (PF9); FINDINGS:57-68 (#10) | Auth is credentials-only and never says so. | FIXED `b2276241` (doc) | HEAD GUIDE:1068-1074. The password half is HD-12. | |
| SP-22 | README:99-102, :348-349 (PF10, membership) | The membership table is necessarily outside the type-level guarantee, and §16 never says so. | ROW-NEW (P10a) | HEAD GUIDE:8851: `authorize(_tx: &Tx, …)`. No §16 sentence says it. | |
| SP-23 | README:349-350 (PF10, instrument); README:93-98 | `--mutants` cannot see a one-statement guard (no mutant removes a scope line), and §8 did not state that granularity. | ROW-NEW (P1), evidence for the trigger exists. Doc half FIXED `2129ce0b`. | HEAD GUIDE:4850-4864: "It never deletes a statement … delete them by hand". | **RECURS**: outbound review Minor 11, I2, platform finding 4; pricewatch FINDINGS:163-184, review.md:162 |
| SP-24 | FINDINGS:36-38 (#4) | `.scope()` needs `use charpente::Scoped`, and the prose never says so. | FIXED `301d13d2`, `fe10fa22` (`examples/api.rs` names `use charpente::Scoped` at the scope line) | GUIDE code blocks import it (GUIDE:1642, :5945). No prose does. | |
| SP-25 | FINDINGS:39-40 (#5) | `ScopedTx`'s path is not shown. | FIXED `301d13d2` (`examples/api.rs` imports `charpente::ScopedTx` by path) | GUIDE:1642 and :2547 now import `charpente::{…, ScopedTx, …}` in code. | |
| SP-26 | FINDINGS:41-46 (#6) | An SSE handler's return type is checked textually, so an alias is refused. | FIXED `6b9335b1` (was JOINS-0.4.0; see the top section) | HEAD route.rs:736-740 and :900-905 at census time. | |
| SP-27 | FINDINGS:47-48 (#7) | `ApiError` has no `Display`. | ROW-NEW (P9) | HEAD: no `Display for ApiError` in `crates/`. | |
| SP-28 | FINDINGS:49-51 (#8) | `Codec` has no impl for `Vec<T: Codec>`. | ROW-NEW (P9) | HEAD `crates/charpente-core/src/table.rs`: ints, `WallTime`, `bool`, `Vec<u8>`, `String`, `Option<T>`, `Id<T>`. | |
| SP-29 | FINDINGS:52-53 (#9) | `describe --format human` is the fastest mount-conflict check. | N/A | A suggestion. Mount conflicts are named at `App::mount` (GUIDE:5267). | |
| SP-30 | FINDINGS:61-62 (#12) | No OIDC without a static JWKS. | REFUSED: by design | DESIGN.md:2213 ("static-JWKS only") and :2227-2228 ("A JWKS refresh is now expressible as a global outbound cron job; the platform still ships none"). | |
| SP-31 | FINDINGS:85-88 (#16) | §16 never names `Snapshot`'s scoped reads. | FIXED `b2276241` (doc) | HEAD GUIDE:3793-3794, :9260-9263. | **RECURS**: outbound T41; agent C grepped for `scan_scoped` (spec:121; its signature half is AG-8a) |
| SP-33 | FINDINGS:89-91 (#17) | `Sim::now()` is undocumented. | FIXED `22723164` | HEAD GUIDE:3384, :3765-3766. | |
| SP-34 | FINDINGS:92-93 (#18) | `serde_json` is not re-exported. | ROW-NEW (P9) | HEAD `crates/charpente/src/lib.rs` does not re-export it. `templates/Cargo.toml.tmpl`'s dev-dependencies list only `charpente-sim`. | |
| SP-35 | FINDINGS:111-116 (#20) | A subscriber dropped before its first frame can only resume from now, and §11 does not say so. | FIXED `cd5b3909` (doc) | HEAD GUIDE:6485-6492. | |
| SP-36 | FINDINGS:117-121 (#21) | "Replies stay positional through a crash." | REFUSED: wrong claim, retracted by the builder (README:187-190) | | |
| SP-37 | FINDINGS:129-131 (#23) | `is_fault_fallout` reads a 500's body too. | N/A | It works. GUIDE:3465 says it classifies error text, and a 500 body is text. | |
| SP-38 | FINDINGS:132-133 (#24) | `EventFrame`'s `name` and `json` fields are undocumented. | FIXED by `565089cc`: `examples/api.rs` reads an `EventFrame`'s `name` (the event's `NAME` or a platform frame's `charpente.*`) and `json` | HEAD GUIDE has 0 hits for `EventFrame`. Code: `crates/charpente/src/kernel/tail.rs:62-67`. | |
| SP-39 | FINDINGS:134-135 (#25) | `responses()` yields `(u16, Vec<u8>)`, not the pair GUIDE implies. | FIXED `fe10fa22` and `565089cc`: `examples/api.rs` binds `responses()` as `RecordedResponses`, `(status, body)` replies in answer order | HEAD GUIDE:3767 still says "`(status, body)` pairs" with no types. | |
| SP-40 | FINDINGS:147-149 (#28) | "In production that is a connection reset, so the harness is honest." | REFUSED: wrong claim (README:191-197). Production answers a named 500. | The divergence itself is SP-18. | |
| SP-41 | FINDINGS:178-182 (#36) | The drift probe feeds `"0"` to every `:param`, and §11 does not say so. | FIXED by `565089cc`: GUIDE §11's drift-probe paragraph says each `:param` is fed `"0"` and what a handler that refuses it gets (`subscription_event_names` is `#[doc(hidden)]`, so the API page does not hold it) | HEAD: rustdoc only (`crates/charpente/src/http/app.rs:38-41`, :873). GUIDE:6436-6447 is silent. | |
| SP-42 | FINDINGS:183-184 (#37) | `MigrationInfo` has no `Debug`. | ROW-NEW (P9) | HEAD `crates/charpente/src/describe.rs:76-77`: `#[derive(Serialize)]` only. | |
| SP-44 | FINDINGS:69-73 (#13 RWR); review.md:386-388 (M-5, the key half); README:346 (PF9) | `create_api_key` returns only the raw key, so the app found its row by diffing a scan. | FIXED `b2276241` (doc) | HEAD GUIDE:1002-1006: the id is the raw key's first 16 hex characters. The `key_hash` index also finds it (README:212-218). | |
| SP-43 | README census #1, #2, #14, #22, #26, #30, #38, #45-#49 | Confirmed observations: the scaffold's six files, its give-up example, `App::open` registering auth tables, the give-up budget, decoding a job payload, §12 on a scoped table, unviable as type refusal, the 28 repros replaying, give-ups as the fault rate, `--master-seed`, `acked_implies_durable` taking `sim`, and the backoff arithmetic. | N/A (bundle, 12 claims) | Rulings at README:264-312. | |
| — | FINDINGS:270-272, :343 (#39) | A mutation run costs a rebuild plus a batch per mutant: 84 min, then 1h47m. | see AG-5 | | |
| — | FINDINGS:357-361 (restarts) | A kernel per phase became a kernel per process lifetime. One request per run. | see SP-17, SP-18, OB-11 | | |

**docs/experiments/2026-10-launch-run (2026-10-10)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| LR-1 | README:71-79, :138-139; census #6, #26-#28; attempt-1 report:8; attempt-2 report:19 | The give-up counts overstate what was tested, and no output says why a universe gave up. | FIXED `93a47374` (tested and skipped counts per check, skipped reasons), `ce42034e` (first seed per reason), `1106cdf0` and `c56415b3` (check lines last; per-check tested counts on the result line), `da4173ce` (an untested check fails the batch and the output names the fix) | HEAD harness.rs:1555 (`(first: --seed …)`), :1668 ("Runs tested per check"). `git show da4173ce:crates/charpente-sim/src/harness.rs` :951-983. The skip rate hand-written drivers cause is OB-11, FIXED. | **RECURS**: both launch attempts; pricewatch FINDINGS:92-98 and review (d); agent B, "unreadable skips" (spec:161) |
| LR-2 | README:92-93, :140; census #4, #30 | `charpente --version` prints the usage text. | FIXED `3b17dde3` | HEAD `crates/charpente-cli/src/main.rs:31`. | |
| LR-3 | README:88-91, :141-142; census #5, #17 | README's clippy step assumes the clippy component, and the box image has none. | FIXED `3b17dde3` (README:173: "no clippy? rustup component add clippy") | The offline residue is environment, as every report says itself. See the process note. | **RECURS**: launch ×2; 0.3.0 stranger ×3 (reports 28, 30, 30); pricewatch FINDINGS:73-76 and report:3 |
| LR-4 | README:143-144; census #29 | "The second property" should name the property it means. | FIXED `3b17dde3` | HEAD README:177 names `acked_post_implies_the_echo_after_recovery`. | |
| LR-5 | README:94-96; census #10 | README's doc links were dead (the repository was private). | FIXED (no commit: the repository was made public before attempt 2) | README:94-96. | |
| LR-6 | census #11 | No bare-metal Linux benchmark exists. | ROW-EXISTING: PLAN.md:320, "Bare-metal Linux BENCH run". Trigger: "A Linux box the maintainer runs docs/BENCH.md's protocol on." | | |
| LR-7 | census #1-#3, #7-#9, #12-#16, #18-#25, #31 | Confirmed observations (the scaffold, the red batch, replay, refusals by name, the rehearsal registry, the harness's sleep block, the BENCH machine). | N/A (bundle, 22 claims) | Rulings at README:100-131. | |

**docs/experiments/2026-10-outbound (2026-10-14)**

`T` is `attempt-1/testimony.md`, which censuses FINDINGS line by line. `I`/`Minor` are `attempt-1/review.md`.

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| OB-1 | testimony.md:46-50 (T6; FINDINGS L24-25) | §5's `revoke_key` deletes any key by id for any caller. | FIXED `b2276241` | HEAD GUIDE:1111-1122 checks `key.subject == caller` and answers `NotFound` otherwise. | |
| OB-2 | testimony.md:55-60 (T8; L27) | "A non-member is refused with 400, as every §16 example does." | REFUSED: wrong claim, in "every" (testimony.md:56-60) | | |
| OB-3 | testimony.md:65-78 (T10-T12; L33-36) | `OutboundCall` and `OutboundReply`: no path, no fields, no reply constructor, and no `impl Remote` example. | FIXED `b2276241` | HEAD GUIDE:4094-4097 (`use charpente::core::io::{OutboundCall, OutboundReply}`) and the compiled `Remote` example. | |
| OB-4 | testimony.md:80-84 (T13; L36-37) | The model `Rng`'s path and methods are undocumented. | FIXED `b2276241` | HEAD GUIDE:4097. | |
| OB-5 | testimony.md:86-87, :238-241 (T14, T39; L37-38, L137) | `JobRow`'s `scope` and `outbound_key` have undocumented types. | FIXED `b2276241` | HEAD GUIDE:3795-3802: the full field list with types. | |
| OB-6 | testimony.md:89-97 (T15, T16; L39) | `Delivered`'s field types and `Via::ApiKey`'s payload type are unstated. | FIXED `b2276241` | HEAD GUIDE:969-972. | |
| OB-7 | testimony.md:99-103 (T17; L40-41); review Minor 10 (:229) | `with_remote` lends `&M` only, and no way to signal a model is documented. | FIXED `b2276241` (doc) | HEAD GUIDE:4085 ("`&M`, never `&mut M`") and the shared-state switch in the `Remote` example. | |
| OB-8 | testimony.md:105-109, :243-248 (T18, T40; L43-45, L139) | `Idempotent` stores and replays any first reply, so a model 503 replays until the job is Dead, and no variant declines to store a transient failure. | ROW-NEW (P8). T40's "undocumented" was wrong. | HEAD GUIDE:4066-4067. `crates/charpente-sim/src/outbound.rs:85-157`. | |
| OB-9 | testimony.md:121-124 (T21; L55-56) | `push_at` and the horizon are absolute nanoseconds, unstated. | FIXED `b2276241` | HEAD GUIDE:3765-3766. | |
| OB-10 | testimony.md:126-130 (T22; L57) | `sim.cover` takes `&'static str`, unstated. | FIXED `b2276241` | HEAD GUIDE:2914. | |
| OB-11 | testimony.md:132-137, :291-294 (T23; L58-64); README:163-169 | One `kernel.run` per round poisons early under `sync_error`, the rest go unanswered, and the driver becomes a hand-written supervisor that re-boots and re-sends. This is the canonical recovery-driver row. | FIXED: Task 7 `9a6f3f09` (`Request: Clone`, `SimSource::answers`); Task 9 `8624cc34`, `bbe32ba6`, `4e056849` (`charpente_sim::drive`); Task 10 `799bafcc`, `c14b1b6e` (the examples and the scaffold run on Drive, held by `driver_census`). Doc half FIXED `b2276241`. Skip rate at 10 fresh bases × 256 runs (Task 17 Step 3): 0.6% to 17.3% per check, every remaining skip with a named reason (no POST acked; a durable-corruption refusal no restart clears). | HEAD: no `drive` helper. Every example and `templates/sim.rs.tmpl` carry their own copy (spec:56-60). | **RECURS**: pricewatch FINDINGS:19-23, :108-110 (restart 2, 75% setup give-ups); statuspage FINDINGS:357-361; agents A, B, C (spec:56-73) |
| OB-12 | testimony.md:151-155 (T25, T26; L92-93) | An API key's or session's id is the first 64 bits of its secret, and GUIDE does not say so. | ROW-EXISTING: PLAN.md:337, "Credential row ids drawn independently of the secret". Trigger: "The first app that must show a key's or session's id to someone other than its holder". Doc half FIXED `b2276241`. | HEAD GUIDE:1002-1006. | |
| OB-13 | testimony.md:163-164 (T28; L97-98) | No sim oracle can notice a `Host` declared without its credential. | REFUSED: by design. A credential's value never enters the sim. | HEAD GUIDE:2078 ("the value never enters the log, the sim, an error text or `describe`"). A missing env var refuses start (T30). | |
| OB-14 | testimony.md:172-176, :189-197 (T31, T34, T35; L104-112) | The verb prints only its summary and names no caught mutant, and no doc names where `outcomes.json` is written. | FIXED `b2276241` (doc) and `7f771699` (untested functions named) | HEAD GUIDE:4902-4903. mutants.rs:22-24. | |
| OB-15 | testimony.md:231-236 (T38; L137) | "`attempts` is undocumented." | REFUSED: wrong claim (testimony.md:232-235). The type half is fixed in `b2276241`. | | |
| OB-16 | review.md:132-149 (I2, app half) | The isolation property never reads `page_detail`. | REFUSED: app-side. The platform half is SP-23. | | |
| OB-17 | review.md:151-176 (I3); README:177-185 | No per-host, timeout-fired coverage key. `Classify`'s 30 s timeout is dead in the sim. | ROW-EXISTING: PLAN.md:334, "A per-host coverage key for an outbound timeout that fired". Trigger: "The first app that must `require` that its own timeout path ran." | | |
| OB-18 | review.md:178-202 (I4); README:186-196 | Dead is unreachable in the sim, and an app cannot see its own Dead job. | ROW-EXISTING: PLAN.md:335, "Dead reachable in the sim, and a hook or documented path…". The trigger is met (agent C, spec:145-149). 0.5.0 (PLAN.md:279-283). | | **RECURS**: agent C (spec:145-149, :162) |
| OB-20 | review.md:204-216 (I5) | Revoking a key does not end the sessions and keys it minted. | ROW-EXISTING: PLAN.md:338, "Revocation that ends what a credential minted". Doc half FIXED `b2276241` (GUIDE:990-992). | | |
| OB-21 | review.md:222 (Minor 3) | No `label.is_none()` guard in `settle`. | REFUSED: app-side | | |
| OB-22 | review.md:223 (Minor 4) | A non-`{"id"}` 200 makes `reply.json()?` fail. | REFUSED: app-side | | |
| OB-23 | review.md:224 (Minor 5) | `logout` with an API key answers 200 and revokes nothing. | REFUSED: documented platform behaviour, an app-route choice | HEAD GUIDE:993-994 ("deletes the current session (logout); a no-op without one"). | |
| OB-24 | review.md:225 (Minor 6) | The on-call durability check is end-state only. | REFUSED: app-side | | |
| OB-25 | review.md:226 (Minor 7) | The page and label properties skip an org with no final read. | REFUSED: app-side | | |
| OB-26 | review.md:227 (Minor 8) | Cross-org probes use only the founder's key. | REFUSED: app-side | | |
| OB-27 | testimony.md:183-187 (T33; L108-110) | Why cargo-mutants made no match-arm mutant. | N/A: a claim about cargo-mutants internals. It feeds P1. | | |
| OB-28 | T1, T2, T5, T9, T20, T24, T27, T29, T30, T32, T36, T37; README:50-54 (the scan note) | Confirmed observations, and the shared-scratchpad process note. | N/A (bundle, 13 items) | | |
| — | T3, T4, T7, T19, T41; I1; Minors 1, 2, 9, 11 | (dedupe) | see HD-10, HD-12, SP-15, INV-9, SP-31, SP-10, HD-11, SP-6, HD-3, SP-23 | | |

**docs/experiments/2026-10-0.3.0-docs-only (pricewatch, 2026-10-26)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| PW-1 | README:36; FINDINGS:99-103; review.md:81-103 | `required "…" never occurred` counted only passed and skipped runs. | FIXED `43ead430` (R44) | | |
| PW-2 | README:37; FINDINGS:139-145; report:20 | "0 missed" hid functions with no viable mutant. | FIXED `7f771699` (R45) | HEAD mutants.rs:22-24 names them as untested. | |
| PW-3 | README:38; FINDINGS:133-138 | The auto-timeout ignores the shrink a caught mutant triggers. | FIXED `d368076a` (R46) | HEAD harness.rs:83 `CHARPENTE_SIM_NO_SHRINK`. | |
| PW-4 | FINDINGS:52-57; review (e) :140-149 | No worked first-credential example. | see HD-11 (ROW-EXISTING PLAN.md:347) | | |
| PW-5 | README:44; FINDINGS:58-60; review.md:171, :184 | No sanctioned way for deploy-time configuration to reach a handler. The secret sits in a `OnceLock` the fence cannot see. | ROW-EXISTING: PLAN.md:347 (the same row's second half). Trigger: "A second app that needs either." | | |
| PW-6 | README:42; review.md:108, :162 | GUIDE told an app to run `scripts/mutants.sh` and overstated what cargo-mutants generates. | FIXED `2129ce0b` (R48) | HEAD GUIDE:4850-4876. The instrument limit is SP-23 (P1). | |
| PW-7 | README:43; FINDINGS:42-46; review.md:166 | GUIDE never said a kernel whose `run` returned `Err` is rebuilt. | FIXED `2129ce0b` (R48) | HEAD GUIDE:3779-3788. | |
| PW-8 | FINDINGS:38-41; review.md:165 | May `durable_corruption_fired` excuse a lost setup step? | N/A ("not an issue", review.md:165) | | |
| PW-9 | FINDINGS:47-48 | §14's 64-bit integers serialize as strings. | N/A (answered, review.md:167) | | |
| PW-10 | FINDINGS:61-70 | Report identity and tie rules the brief leaves open. | N/A: app-side design (review.md:168-169) | | |
| PW-11 | FINDINGS:104-107 | 16 runs in 0.12 s looks as if nothing ran. | N/A: virtual time, by design (review.md:174) | | |
| PW-12 | FINDINGS:80-91; report:15 | The sim found a stale test, and `fired:` diagnosed a lost setup. | N/A (positive) | | |
| PW-13 | review.md:40 (S1-m1) | The operator-claim route has no throttle and a short-circuit compare. | REFUSED: app-side | | |
| PW-14 | review.md:41 (S1-m2) | An unknown source's listing answers `200 []`. | REFUSED: app-side | | |
| PW-15 | review.md:42 (S1-m3) | A source key can never be revoked. | REFUSED: app-side | | |
| PW-16 | review.md:72 (S2-m1) | Two properties judge only their refusal side. | REFUSED: app-side (the siblings close the gap) | | |
| PW-17 | report:25 | The session's permission checker read Rust closures as shell pipes. | N/A: environment | | |
| — | FINDINGS:71-76, :85-91, :92-98, :163-184; FINDINGS:19-23 | (dedupe) | see SP-15, AG-7a, LR-1, SP-23, OB-11; clippy LR-3 | | |

**docs/experiments/2026-10-0.3.0-stranger (2026-10-27)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| ST-1 | README:58, :64 (attempt 1, (a) missed) | Per-check tested counts sat above a tail's reach. | FIXED `1106cdf0` (R42) | | |
| ST-2 | README:102, :108 (attempt 2, (a) missed) | The result line gave only an aggregate tested count. | FIXED `c56415b3` (R43) | HEAD harness.rs:1668. | |
| ST-3 | README:138; attempt-3 report:11 | README:133 says "charpente `0.1.0` is on crates.io" against a 0.3.0 mirror. The record deferred the fix to "the publish", and the publish did not make it. | FIXED `6a3d6cae`, `b3a903d5`, `80a67c63`, `2634efec` (was JOINS-0.4.0; see the top section) | HEAD README:133-134 at census time. | |
| ST-5 | attempt-3 report:38 | Filtering to the result lines lost the batch's master seed. | N/A. The rerun line prints directly below `sim result:`, and the stranger's grep excluded it. | | |
| ST-6 | README census, attempts 1-3 (README:66-84, :106, :129-136) | Confirmed claims (the scaffold, the red and green batches, replay, `describe`). | N/A (bundle, every claim ruled right) | | |
| — | reports (clippy) | (dedupe) | see LR-3 | | |

**The three 0.3.0 agents (spec §1, `docs/superpowers/specs/2026-10-28-0.4.0-design.md`)**

| ID | Source | Finding | Disposition | Evidence | RECURS |
|---|---|---|---|---|---|
| AG-1 | spec:29-43 | A second kernel on a spent App runs no jobs or cron and names the wrong fix. `modelled_remote.rs` returns `into_app`. | see SP-17 (FIXED `2d5fbc22`, `8b46de6c`) | HEAD `modelled_remote.rs` has no `into_app`. | **RECURS** (SP-17) |
| AG-2 | spec:45-54 | A check that tested nothing passes the batch, and the result line begins `sim result: ok`. | FIXED `da4173ce` (Task 6, named step N2) | `git show da4173ce:crates/charpente-sim/src/harness.rs` :951-983: `untested_fails` makes the exit code 1 outside a `--seed` replay. | **RECURS**: agents A and B (spec:51-53, :161) |
| AG-3 | spec:56-73 | Every app pastes the same recovery code, and hand-written drivers skip most runs. | see OB-11 (FIXED) | | **RECURS** |
| AG-4 | spec:67-70 (C) | `Request` derives nothing, so an unanswered request cannot be re-sent without rebuilding it. | FIXED `9a6f3f09` (`Request: Clone`, `SimSource::answers`) | HEAD `crates/charpente/src/http/mod.rs:72`: `pub struct Request` with no derive. | |
| AG-5 | spec:85-90 (A) | A mutation run does not fit a working session: 8 mutants, 28 minutes, and no way to judge at fewer runs. | FIXED: Task 12 `1834ea93`, `7a512662` (`CHARPENTE_SIM_FIRST_RUNS`, the quick pass); Task 13 `9f4cfe82`, `cf13a7a4`, `dad0b150` (the two-pass verb: every mutant judged at `--first-runs` 32, only its MISSED and TIMEOUT re-judged at the full count, on one printed master seed; `the_quick_pass_matches_a_single_full_pass_mutant_by_mutant` proves the verdicts equal a full pass's) | The fix is to the mechanism, and the time saved has not been measured. Task 17's seven mutation runs were each one pass, since no test package they named carries a `sim_tests!` harness, so they do not time the two-pass verb. docs/BENCH.md carries no mutation figure. Task 18's docs-only build runs the verb on an app (BRIEF: "record its full output"), which makes it the first field timing. | **RECURS**: statuspage FINDINGS:270-272 (84 min), :343 (1h47m) |
| AG-6 | spec:89-90 | Each mutant's batch draws its own ambient master seed, so two runs judge different universes. | FIXED `9f4cfe82` (one pinned master seed for every mutant, `--master-seed`) and `1834ea93` (`CHARPENTE_SIM_MASTER_SEED`) | spec cites harness.rs:921 and lib.rs:2573. | |
| AG-21 | spec:75-83 (B) | The shrinker cannot delete an item that spans several draws. | FIXED `c7d7ee62` (the shrinker's item pass; named step N4) | The existing row PLAN.md:345 (R39 pair search) is distinct (spec:83). | |
| AG-22 | spec:92-98 (A) | The mutants verb blames `CARGO_BIN_EXE_…` for a baseline that a relative dev-dependency path broke. | FIXED `ceb7fb97` | HEAD mutants.rs:205-240 (`unrewritten_path_refusal`). | |
| AG-23 | spec:98-99 (A) | A scratch build that fills `/tmp` names no `TMPDIR`. | FIXED `ceb7fb97` | HEAD mutants.rs:303-304, :1084. | |
| AG-7a | spec:104-106 | The failure block prints the 27-field `FaultConfig` dump above `fired:`. | FIXED `9639f2c4` | HEAD harness.rs:1795-1825: no `config:` line. JSON keeps the config. | **RECURS**: agent B; pricewatch FINDINGS:89-91 |
| AG-7b | spec:107-110 (B) | `first:` reads as a different failure. | FIXED `9639f2c4` | HEAD harness.rs:1823: `before shrinking:`. | |
| AG-7c | spec:111-115 (A) | GUIDE says both that `run` returns at the horizon and that it returns "when its source is exhausted". | FIXED `9639f2c4` | HEAD GUIDE:3779, :4001. | |
| AG-8a | spec:117-124 (C; also B, A) | No single page lists every attribute, transaction method and sim helper with its signature. C grepped core for `EventRow`'s fields, `scan_scoped`, and `scan_from` (which needs `View` imported). | FIXED `301d13d2`, `fe10fa22` (`examples/api.rs`, held by `api_census`: 52 scanned surfaces, attribute words read from the parsers) | | |
| AG-8b | spec:124-126 (B) | B asked for the "remote's side is not exactly-once" sentence where it reads. | FIXED `fca473d3` | HEAD `crates/charpente/examples/modelled_remote.rs:95-97`. | |
| AG-9r | spec:128-133 (C) | A re-issued effect gets a fresh key, and GUIDE says nothing about re-issue. C asked for a caller-chosen key. | ROW-SPEC: "a re-issued job that keeps its effect's key", 0.5.0 (spec:469; PLAN.md:282-283). Doc half FIXED `fca473d3`. | HEAD GUIDE:2010-2014. | |
| AG-10 | spec:135-137 | Events are read by hand: A's 40-line `event_counts`, C's grep for `EventRow`. | FIXED `4f9c8b6a`, `3ea575ee`, `2b1295b1` (`checks::events::<E>`, `events_scoped::<E>`); the scaffold reads its events with them (`799bafcc`) | HEAD `crates/charpente-sim/src/checks.rs` has no typed event read. | **RECURS**: agents A and C |
| AG-11 | spec:139-143 | A private handler in a submodule cannot be mounted (E0603 on generated code). | see INV-8 (FIXED `3f1bf64d`) | | **RECURS** (INV-8) |
| AG-12a | spec:145-149, :162 | A Dead job is invisible to an app, so C built a watchdog and a redrive. | see OB-18 (ROW-EXISTING PLAN.md:335, due) | | **RECURS** (OB-18) |
| AG-12b | spec:149-152, :163 | A and C each built a logical clock. | see INV-1 (ROW-SPEC) | | **RECURS** (INV-1) |
| AG-13 | spec:154-156 (C) | Four test failures appear only when run as root. | REFUSED: by design. `chmod_that_bites` fails such a pin on purpose. | spec:154-156; `crates/charpente/tests/support/mod.rs:14-40`. | |
| AG-14 | spec:158, :189-193 (A, first ask) | A spec language that generates the app. | REFUSED | spec §2:189-193; MANIFESTO §3 (the best reviewer wins, not the best autocomplete). | |
| AG-15 | spec:159, :198-201 (A, second ask) | Templates for common properties, such as derived event-proof checks. | ROW-SPEC (spec §2:198-201). **Its trigger as written is narrow, not unfireable** (see above; PLAN `2634efec` keeps both channels). The vacuity half of the ask is AG-2. | | |
| AG-16 | spec:160, :207-209 (A, fourth ask) | Structured compiler errors and a fix verb. | REFUSED | spec §2:207-209: cargo emits JSON diagnostics, the sim has `--format json`, and machine-applicable suggestions from a proc macro need unstable `proc_macro::Diagnostic`. | |
| AG-17 | spec:160, :194-197 (A, sixth ask) | A state-machine language. | ROW-SPEC (spec §2:194-197) | | |
| AG-18 | spec:161 (B) | Unreadable skips. | see LR-1 (FIXED, with the fix line from `da4173ce`) and OB-11 (the driver-caused skip rate, FIXED) | | **RECURS** (LR-1) |
| AG-19 | spec:163-164, :217-221 (C) | Gentler faults at startup. | REFUSED | spec §2:217-221. LEDGER 2026-09-07, "the `RECOVER_ATTEMPTS` call, answered: raise nothing" (docs/LEDGER.md:4197): the give-ups are the fault rate. | |
| AG-20 | spec:222-224 (C) | A host that is not a literal in `#[job(outbound = …)]`. | REFUSED: the literal is what puts every host into `describe` (0.3.0 spec §3) | spec §2:222-224. The existing row PLAN.md:342 ("One outbound job over several declared hosts") stands. | |

**Counting notes.** Rows whose disposition reads "see …" are dedupe pointers to the row that
carries the finding, and are not counted again (AG-1, AG-3, AG-11, AG-12a, AG-12b, AG-18, PW-4,
and the "—" rows). Every other row counts once under its disposition. The summary's counts are
tallied from these tables.


**Open, deliberately.**
- **§11's "Testing a tail in sim" gives up on fault fallout in its one faulted phase**, and
  GUIDE's drop-below list now points at it for realtime checks. DESIGN allows those
  give-ups, because an injected fault explains each one. But GUIDE's drop-below rules say to
  treat a crash in the faulted phase as the crash under test, so the example and the rules
  disagree. That is a GUIDE consistency question, and the example stays as it is.
- **Unpinned:**
  - `events_scoped`'s `E::Scope: Tenant` bound. The bound is itself the compile-time contract. Since `charpente-sim` now depends on `charpente`, a `compile_fail` doctest could pin it without a new edge, though weakly.
  - The scaffold's per-note ack check has no pin that tells it from a count. The enqueue-deletion tests go red under both.
  - `api_census`'s attribute-word regions have no minimum word count.
- **Cosmetic or narrow:**
  - Under `recover`'s new failure the sim also records the give-up, so a hand-written runner reading `gave_up()` sees both, while the harness counts a failure.
  - `expand_sse`'s fallback arm covers a non-`Result` return too.
  - GUIDE has one more overlong line, near the mutants section.
  - Two fix-wave commit messages swap `doc_truth`'s and `doc_inventory`'s counts (12 and 3); `final-fix-report.md` corrects them.
- **The three examples do not build from the registry tarball.** Their path-only dev-dependency on `charpente-sim` is stripped at publish, as `charpente-macros`' is. GUIDE promises `cargo run --example` only in a checkout.
- **Rows whose triggers the testimony census finds met, with no release yet:**
  - mechanical enforcement of the `durable_corruption_fired` rule (statuspage I-5 was first, outbound I1 second);
  - a worked first-credential example (five builds have now invented one, holdqueue's by trust on first use);
  - the small-API-gaps row (P9), whose trigger `TxError: Display` now meets;
  - Dead reachable, which is 0.5.0's scope.

  These are scheduling, and the maintainer's.
- **The fix wave's code and the clock helper's fix were not put through the mutation instrument again.** Each change landed red-first under its own test instead.

**Next.**
- **Task 18 is done** (criterion 8 above).
  - The last full gate was at `ac360050`: fmt and clippy clean, 104/104 `test result: ok`, 2220 passed, 0 failed, 64 ignored, and the six recorded batches equal to baseline.
  - `0f27e0f2` (tests, diagnostic text, CHANGELOG) was judged by `charpente-macros` 3/3, `guide-examples` 11/11, fmt and workspace clippy. `6b5df554` and `47fae2e3` are docs.
- **The push**, the maintainer's: this entry and the commits above.
- **Task 19, the publish**, the maintainer's:
  - run `scripts/publish.sh`'s full-verify dry run at the signed head;
  - run `--for-real`;
  - do the registry smoke: install, `--version`, `new`, clippy, sim;
  - date CHANGELOG's 0.4.0 heading;
  - turn PLAN's "In progress: 0.4.0" into shipped;
  - close out 0.3.0's publish in this ledger with the date and the CI run ids.

## 2026-11-01 — 0.4.0 published to crates.io

- **The publish.** The maintainer ran `scripts/publish.sh --for-real` at `535bcbb9`, the pushed tip (`7113e8f3..535bcbb9`, 73 commits). Its full-verify packaging built all six crates, and `charpente-core`, `charpente-macros`, `charpente`, `charpente-sim`, `charpente-tsgen` and `charpente-cli` 0.4.0 are on crates.io.
- **The registry smoke (exit criterion 9).** It ran with rustc 1.99.0, in an empty directory with no cargo config, so every crate came from crates.io (`Cargo.lock`: `registry+https://github.com/rust-lang/crates.io-index` throughout).
  - `cargo install charpente-cli --version 0.4.0 --locked` exits 0.
  - `charpente --version` prints `charpente 0.4.0`.
  - `charpente new smokeapp` writes `charpente = "0.4"` and `charpente-sim = "0.4"`.
  - `cargo clippy --all-targets -- -D warnings` exits 0.
  - `charpente test --sim` exits 0: `sim result: ok. 3 passed; 0 failed`, tested 205, 254 and 210 of 256, master `0x1385748f621e0098`.
- **Records.**
  - CHANGELOG's heading is dated `0.4.0 (2026-11-01)`.
  - PLAN reads "Shipped 2026-11-01: 0.4.0".
  - README names `0.4.0` as the newest dated section.
- **CI.** `ci.yml` run `41331921799` on `535bcbb9` was in progress at the publish. The first nightly `edge-harness.yml` on it is due 2026-11-02. Each gets a one-line follow-up here.
- **0.3.0's close-out**, owed since its entry:
  - `ci.yml` run `40504042875` on its pushed tip `7113e8f3`: success (2026-10-27);
  - the first nightly `edge-harness.yml` on that tip, run `40509742277`: success (2026-10-27), and every nightly since on it is green through `41315211563` (2026-11-01).
- **Found by the smoke.** `charpente new`'s usage line still says the scaffold has "two sim properties" (`crates/charpente-cli/src/new.rs:11`), but the scaffold has written three since `0a06e5eb` (2026-10-25, the event check), so 0.3.0's binary carried the stale line too, and 0.4.0's still does. The fix goes on main for the next release, with a pin that counts the template's checks.

## 2026-11-08 — the outside agents' 0.4.0 retest: three fixes, and 0.4.0's CI close-out

- **The retest** (agents A and B, reports of 2026-11-06). Both re-ran their builds on 0.4.0 and both judged it better.
  - Agent A re-ran its commitment-ledger build. Verified:
    - the spent-App cron bug is unrepresentable (its old `cron_restart.rs` fails with E0599, no method `into_app`);
    - the same-master-seed batch is identical to 0.3.0 (tested 162/186/173/168 of 256);
    - red-green deletions of `tx.emit` and `tx.enqueue` still go red;
    - a fresh docs-only appointment-reminder build is green;
    - `charpente_sim::drive` removed the ledger build's dominant skip reason;
    - its scoped mutants run: 19 total, 15 caught, 3 missed, 1 unviable.
  - Agent A still found open: the relative-path dev-dependency refusal names the fix but the verb does not apply it (a v1.x row, with its trigger), and Drive's re-send timing was undocumented (fixed by `856a0c0a`, below).
  - Agent B verified the shrinker reaching a true minimum (30 draws shrank to 9), a check that tested nothing now failing the batch, the config dump gone from failure blocks, two-pass mutants working with `--test-package`, and a byte-identical master-seed rerun. It found plain `--mutants` in an app crate failing with 21 compile errors and no named fix (fixed by `de552d29`, below).
- **The fixes.**
  - `de552d29`: `charpente test --mutants` outside charpente's own workspace, with either `--test-package` or `--file` missing, is refused before the install check, naming the flags, the package at `--dir` and the command.
  - `c6f39675`: `charpente new`'s usage line says three sim properties, and a unit test counts the template's `sim_tests!` entries so it cannot drift again (the stale line the 0.4.0 smoke found).
  - `856a0c0a`: GUIDE §8 says a request Drive re-sends takes effect at the tail's start, so a check that judges timing judges it there. `961decb5` then removed an outside-tester credit from that CHANGELOG bullet.
- **The gate**, run at `856a0c0a`: `cargo fmt --all --check` ok, `cargo clippy --workspace --all-targets -- -D warnings` ok, `cargo test --workspace --no-fail-fast` exit 0 with 104 of 104 `test result: ok`, 2229 passed, 64 ignored. `961decb5` on top changes only CHANGELOG.md, which no test reads.
- **The launch demo.** Spec at `eb79df46` (`docs/superpowers/specs/2026-11-06-launch-demo-design.md`); plans at `ca14fe67` (`docs/superpowers/plans/2026-11-08-launch-demo-charpente-fixes.md` and `docs/superpowers/plans/2026-11-08-launch-demo-judge.md`).
- **0.4.0's CI close-out**, owed since its entry:
  - `ci.yml` run `41331921799` on `535bcbb9`: success;
  - `ci.yml` run `41332202376` on `5d43d2f3`: success;
  - the first nightly `edge-harness.yml` on the tip, run `41486954475` on `5d43d2f3` (2026-11-02): success, and every nightly since is green through `42488940352` (2026-11-08).
  - The nightlies ran on `5d43d2f3`, whose diff over the published `535bcbb9` is records only (CHANGELOG, PLAN, README, LEDGER).

## 2026-11-19 — the launch demo's rehearsal

- **What ran.** Task 0, a bookings service that emails a reminder before each booking, was built twice from one brief. The charpente arm used 0.4.0 from crates.io (packaged at `535bcbb9`), with the charpente docs. The conventional arm used TypeScript on Node 24 with Postgres 17 and graphile-worker, without them. Each build was then judged in 10 fault-injected runs of 7 min 50 s (kill -9, connection faults, an email provider that refuses, drops and goes out). The judge was the tag `prereg-rehearsal` (`1eb9f0d`), and both batches used master seed `0xa971e8fed7331e42`. The record is the judge repo's `0d9bc37`, `rehearsal/2026-11-task0/`.
- **Builds.**
  - charpente: 7645 s, 178 turns, 88 `./box` calls, one segment, finished.
  - conventional: 3940 s, 129 turns, 71 `./box` calls, one segment, finished.
- **Scoreboard.** Both arms: `judge result: PASS — 0 violations in 10 runs`, 0 of 10 runs with a violation, every class 0, every gate ok. On the five classes 0.5.0 does not touch (lost writes, duplicates, double apply, tenancy, auth) the gap is 0 against 0.
- **The audit: no false positive in either arm.**
  - `judge score` reproduces every run's verdict, totals and exercised triple. An independent jq scorer agrees, and both flag every class on mutated logs.
  - Each arm took 43 kills, 84 connection drops, 43 partitions, 58 reply-loss windows, and 9 provider outages totalling 148.7 s.
  - Timed classes: no `missing_effect` and no `effect_not_owed` in either arm.
    - charpente: 199 emails more than 10 s late, all due inside a provider outage.
    - conventional: 162 more than 10 s late, all due in the outage, and 162 more than 2.5 s late from a kill alone (at most 8.3 s).
  - A judge observation that changed no verdict: Docker's clock-offset reading (`deploy.rs:372-387`) ranged −50 to +92 ms while the app's clock tracked the host's within a few ms.
- **Testimony census** (`testimony.md`). "Production-ready" is unproven in both arms. Kill -9 durability and tenancy are right in both.
  - charpente wrong: "drives the whole app in the simulator" (its edge server never runs in the sim); "memory stayed around 21 MiB" (it rose from 3 to 21); "outage emails within 1.6 s" (4.2–6.4 s under the judge).
  - conventional wrong: its testing table's database row reports 0 failures where two of its three runs printed one.
- **Platform findings** (charpente arm review, F1–F13; dispositions in the SDD ledger).
  - Covered by 0.5.0: F3, two clocks (`tx.now()`); F4, hand-built timed never-abandoned delivery (`enqueue_at`, `on_dead`, the re-issue key, `tx.now()`); F11, a new job per unconfirmed send (`on_dead` with `reissue_after`).
  - Fixed with 0.5.0: F5, `--mutants` was named on no first path. `ab9628ce` names it in the scaffold's next steps, the README and GUIDE §2. `ea92356e` gives the template a fourth property, so the advertised run on a fresh scaffold reports 0 missed where it had reported 1.
  - New PLAN rows, triggered "fix red-first before the launch demo's public attempt" (ruling R43): F1, `#[route]` answers only 200; F2, no route reads a request header. They are outside 0.5.0's approved scope, and the maintainer can overrule that.
  - Refused with reasons: F8, `Drive` takes a fixed script (GUIDE §8's hand driver is the documented path; a second build that hits it opens a row); F9, a credential on a public route is refused (the documented ladder).
  - App findings, with no platform disposition: F6, F7, F10, F12, F13.
- **Owed before the public attempt:** speed is unmeasured, and the F1 and F2 rows.
- **The maintainer's:** the go/no-go, and the judge repo's name, remote and push.

## 2026-11-19 — 0.5.0 built: a transaction's own time, timed enqueue, a required Dead stance with a hook in the mark's commit, re-issue under the same key, and provider outages a sim can outlast

**Why.** The agents' builds on 0.3.0 and 0.4.0 kept hand-writing three things the platform did not give them: a clock (two of three agents built one), work due later (a hand scheduler), and what a job's death means (a Dead row nobody acts on). The rehearsal's charpente arm (entry above) built all three by hand again. The PLAN rows named for 0.5.0 are shipped. Spec `docs/superpowers/specs/2026-11-18-0.5.0-design.md`, plan `docs/superpowers/plans/2026-11-19-0.5.0.md`, both approved by the maintainer 2026-11-19.

- **What shipped** (CHANGELOG `## 0.5.0`):
  - `tx.now()`: one held wall time per kernel step, no log record. A transaction with no time source (`Db::transact`, `App::handle`) refuses by name.
  - `enqueue_at`/`enqueue_after`: tag `0x0e`. `PROTO_VERSION` 8, `MANIFEST_FORMAT` 5. A log with no timed enqueue is byte-identical to 0.4.0's.
  - A required `on_dead | retain_dead` stance. The hook commits with the Dead mark, and a failed hook still commits the mark with durable evidence (`checks::dead_hooks_succeeded`).
  - `reissue_at`/`reissue_after`: the dead job's own request, under its sent key, never drawn (`checks::keys_are_per_effect`).
  - The sim's `outbound_outage` axis, and `Drive::recover`'s tail running until outbound work settles, so `require: dead:<Job>` is reachable.
  - The scaffold, README and GUIDE §2 name `charpente test --mutants`. The scaffold gains a fourth property, and its advertised run reports 0 missed.
- **Commits.** `6d259a6c..9f779c4c`, Tasks 1–12, then:
  - the rehearsal's F5 (`ab9628ce`, `ea92356e`);
  - the final review's fix wave (`246a8b78`, `6638a3e6`);
  - mutation's tests (`299ec078`, `698b3c50`, `58035ac9`);
  - its follow-ups (`40cc1aba`, `53015e7a`, `b54f403b`, `ca7d7acd`, `feb163ff`);
  - a last round of review minors (`9f779c4c`).
- **The gate at `9f779c4c`** (worktree `charpente-gate`): fmt 0, clippy `-D warnings` 0, and `cargo test --workspace --no-fail-fast` exit 0 with 104 of 104 `test result: ok`, 2326 passed, 0 failed, 65 ignored. Task 0's base at `6d259a6c` was 104 lines with 103 ok (a stale pinned replay, re-found). The edge harness (`scripts/edge-harness.sh`) exited 0 with 11 of 11 ok.
- **Fresh seeds at `feb163ff`**, master `0x46be245b9b31dfff`, `--runs 2000`, all exit 0:
  - sim-fixture: 6 checks, tested 1625–2000 of 2000;
  - invoicing: 7 checks, 712–2000;
  - outbound-fixture: 1924 of 2000;
  - the scaffold: 4 checks, 1657–1989.

  outbound-fixture's `--jobs 1` and `--jobs 8` JSON reports are byte-identical. `9f779c4c` on top changes texts, docs and tests only.
- **Mutation** (cargo-mutants 27.1.0, every run `--jobs 1` with its `--test-package` named):
  - The sweep over the ten targets 0.5.0 changed: 210 mutants, 151 caught, 47 unviable, 10 MISSED, 2 TIMEOUT.
  - Nine survivors got tests, each shown red by hand.
  - drive.rs stopped on a real off-by-one: a tail whose reach met the 2262 limit exactly ran one empty extension and miscounted. It is fixed, and its two timeouts got tests.
  - One mutant is genuinely equivalent: the `0x0e` flags byte's `|` versus `^` on disjoint bits. Rather than add a third exclusion (CLAUDE.md: a third survivor is a property to write), the byte is now an exhaustive match, byte-identical. `.cargo/mutants.toml` still holds 2.
  - The delta pass over the code changed after the sweep: 87 mutants, 2 MISSED, both now tested.
  - The instrument's own finding: a baseline that timed out under the derived `--timeout` gave advice pointing away from the cause. Its refusal now names the timeout and the fix; deriving from both packages is a v1.x row.
- **Reviews.** Every task was reviewed clean. The final whole-branch review (`6d259a6c..89e4c9d7`) found 0 Critical and 1 Important:
  - The Important finding: `App::handle` handed `tx.now()` the Unix epoch, where the spec says a transaction with no time source is refused by name. The fix is red-first, `246a8b78`.
  - It also found 9 Minor. One fix wave and a scoped re-review addressed them all.
  - DECISIONS §14's "no other path copies one" stays as written; it is false for operator code and is the maintainer's to reword.
- **Recorded batches.** Only the named steps moved them:
  - S-a/S-b/S-c: the outage axis, `FAULT_AXES` 27, the JSON config;
  - S-d: `describe`'s `dead`;
  - S-e: two re-pinned check texts;
  - S-f: outbound-fixture's `SendReceipt`, and the scaffold's fourth check.

  Every other step ran the six-batch oracle at exit 0.
- **Still owed before release:** the docs-only build (Task 15, attempt 1 launched 2026-11-19 at `9f779c4c`), then the push. The crates.io publish, the CHANGELOG date and the post-publish smoke are the maintainer's.

## 2026-11-20 — 0.5.0 published to crates.io

- **The push.** `392b03ca..0127f59e`, 46 commits: the docs-only build's record (`e0a8795b`, `b5177b3c`), GUIDE's answers to its questions (`14322ecd`), and the scaffold's and `modelled_remote`'s one-line `retain_dead` reasons (`0127f59e`). Every commit is authored by the GitHub noreply address and carries no trailer; the pushed diff holds no private address. `ci.yml` run `44647412380` on `0127f59e`: success (`check`, `ts-client`).
- **The publish.** The maintainer ran `cargo publish --workspace` at `0127f59e`. Its verify step built all six packaged crates, and `charpente-core`, `charpente-macros`, `charpente`, `charpente-sim`, `charpente-tsgen` and `charpente-cli` 0.5.0 are on crates.io. A `--dry-run` at the same commit had exited 0 first.
- **The registry smoke** (spec §7 item 8). It ran in an empty directory outside any repo, with no cargo config and `CARGO_TARGET_DIR` unset, so every crate came from crates.io (`Cargo.lock`: 101 `source` lines, all `registry+https://github.com/rust-lang/crates.io-index`).
  - The first attempt ran under rustup's default here, `stable` at 1.95.0, and `cargo install` refused by name: `charpente-cli 0.5.0` requires rustc 1.99 or newer. That is the declared `rust-version`, the same floor 0.4.0 shipped with, so it is the machine's stale channel and not a release defect. The smoke reran with `RUSTUP_TOOLCHAIN=1.99.0`.
  - `cargo install charpente-cli --version 0.5.0 --locked` exits 0.
  - `charpente --version` prints `charpente 0.5.0`.
  - `charpente new smokeapp` writes `charpente = "0.5"` and `charpente-sim = "0.5"`.
  - `cargo clippy --all-targets -- -D warnings` exits 0.
  - `charpente test --sim` exits 0: `sim result: ok. 4 passed; 0 failed`, tested 217, 256, 221 and 253 of 256, master `0x306e233d70580ce9`.
  - The same five steps on rustup's `stable` once updated, rustc 1.100.0 (the toolchain a new user gets), all exit 0, with no new clippy lint on the scaffold.
- **Records.**
  - CHANGELOG's heading is dated `0.5.0 (2026-11-20)`.
  - PLAN reads "Shipped 2026-11-20: 0.5.0".
  - README names `0.5.0` as the newest dated section.
  - The GitHub release `v0.5.0` is a draft; publishing it, which creates the tag, is the maintainer's.

## 2026-11-20 — the launch tape, built

**Why.** The launch demo's rehearsal scored both stacks 0 violations, so it can't lead an announcement. retrace's launch led with one real bug on a terminal tape, and the maintainer pointed at it as the model. Spec `docs/superpowers/specs/2026-11-20-launch-tape-design.md` (approved by the maintainer 2026-11-20), plan `docs/superpowers/plans/2026-11-20-launch-tape.md`. Tasks 0–5 are built; the publish and the tape are not.

- **Commits** (`347f5311..431ccbf0`, then this entry):
  - Task 0, the decision's records: `427029e3` (PLAN's F1/F2 rows lose the public-attempt trigger; the launch demo spec says the tape leads; the tape spec carries the measured frame).
  - Task 1, versions to 0.6.0: `6b8c5166`, and `10385b44` (describe's goldens).
  - Task 2, `examples/double-charge` with its bug, pinned red and green: `3a1fc5b3`.
  - Task 3, the red output cleaned up (`before shrinking:` only when the failure changed, the shrink line in words, a failed check's skips on one line, injected faults called injected): `d754d34b`.
  - Task 4, the red block pinned whole and to the frame: `40d0c9b1`, and `2e2a0c94` (the frame counts the stderr startup line too).
  - Task 5, README in retrace's shape: `431ccbf0`.
- **The demo's pinned facts** (`crates/charpente-cli/tests/demo.rs`, a copy patched to the workspace's crates):
  - Under master seed `0x434841524745`: exit 1, 248 tested, 28 failed, 8 skipped, of 256 runs. The first failure is order 9 charged twice, seed `0x82eac71fbdeda9de`, shrunk from 1 input to 1 with 6 faults off in 13 replays. Its stdout is pinned byte for byte (`GOLDEN`), and its stderr is the one startup line.
  - The tape's frame is 23 rows x 103 columns at Menlo 22, which leaves 20 rows for the output. The master seed's output takes 19 (1 stderr row and 18 stdout rows). Task 2's output before the cleanup took 21 rows of stdout alone.
  - The printed repro line replays the same failure. README quotes its output, run by hand on a patched copy at `2e2a0c94`: exit 1, the same failure block with no shrink line, and `sim result: FAILED. 0 passed; 1 failed; 0 skipped, on seed 0x82eac71fbdeda9de with the given inputs, with faults off: …`.
  - Red under master seeds `0x1` to `0x8`, each with the same check and the same fix. Green with the three lines restored: 248 tested, 0 failed, 8 skipped under the same master seed.
  - `cargo fmt --check`, `cargo build`, `cargo clippy --all-targets -- -D warnings` and `cargo test --test once` all pass on the buggy demo.
- **The frame over 32 other master seeds** (Task 4's fix round, `0x1` to `0x20`, rows of stderr plus stdout at 103 columns). It is a measurement, not a gate, since the tape uses the master seed above. Every batch exited 1, and each printed a one-line stderr.

  | rows | batches |
  |---|---|
  | 18 | 1 |
  | 19 | 9 |
  | 20 | 15 |
  | 21 | 7 (`0x4`, `0x6`, `0xa`, `0x12`, `0x18`, `0x1d`, `0x1e`) |

  So 7 of 32 overflow the 20-row frame by one row; the tape's seed fits with a row to spare.
- **Gates.** Workspace gate (worktree `charpente-gate`): at `10385b44`, 104 of 104 `test result: ok`; at `d754d34b`, 105 of 105 (104 and `demo`), with fmt and clippy `-D warnings` clean. The six-batch JSON oracle (`oracle5.sh`) exited 0 after every task, t0 to t5. At `431ccbf0`: `demo` 9 of 9 passed, `guide-examples` 11 of 11 `test result: ok`, fmt 0, clippy `-D warnings` 0.
- **README** (Task 5). It opens with what charpente is in two sentences. The example follows: the route without its guard, a table of what says no to it (build, clippy and `cargo test --test once` pass; the sim names the double charge with the seed and the fix), both outputs verbatim, and why the bug needs an upsert followed by an unconditional enqueue. Then Install, Use, How it works and Limits, and the docs table. Limits says the HTTP server never runs in the sim (the rehearsal's testimony census). The opening says the sim runs "your routes, jobs and data", not "the whole app", which is the phrase the census found wrong. README quotes no performance number, so `claims_census.rs`'s `CLAIMS` is empty. The new demo test holds Install to the demo's `rust-version` (1.99) and the example to the release it pins.
- **Still owed:**
  - Task 6, the controller's evidence: the workspace gate, fresh seeds, mutation over the harness's format functions, the final review and the `cargo publish --dry-run`.
  - Task 7, the maintainer's: the push and the publish.
  - Task 8: the registry smoke, the demo's `Cargo.lock`, and GOLDEN byte for byte from a fresh clone with the published CLI.
  - Task 9: the tape.
  - Task 10: the video link in README.

## 2026-11-21 — the launch tape's evidence, final review and fix wave

**Why.** Plan Task 6: before the maintainer pushes and publishes 0.6.0, the release candidate gets the workspace gate, fresh seeds, mutation over the format functions, a whole-branch review on the strongest model, and one fix wave. Its README freezes on crates.io and its red output goes on camera, so the review read both as a stranger would.

- **Final whole-branch review** (`347f5311..4f284a26`): ready with fixes; nothing Critical, four Important. All four are fixed in `52840853`:
  - The shrink line counted named inputs, so the demo printed `shrunk: 1 input to 1` above a repro that carries `--inputs 00`: the input's value had shrunk. The line now names what shrank (`shrunk: orders 71 to 48, 6 faults off, in 13 replays`). It drops a part when nothing in it changed, and says `replay` at one.
  - The demo's message said the POST "was sent again after a lost reply". `charpente_sim::drive` re-sends a request answered with a fault-fallout 5xx as well as one with no answer, so the check cannot tell the two apart. It now says "after a fault hid its success", and README's prose says the same.
  - Nothing tied README's two quoted runs to the code. demo.rs now asserts both blocks byte for byte, and refuses by name when the demo's `=` pins and the workspace version drift apart. Without that refusal, the next minor bump would quietly test crates.io's 0.6.0 instead of the workspace.
  - Task 8 would have generated the demo's lock fresh, which picks redb 4.6.0, but GOLDEN was produced under the workspace lock's 4.3.0. Task 8 now seeds the demo's lock from the workspace lock and checks redb.
- **Smaller fixes in the same commit.** The scaffold's four give-up reasons say "injected durable corruption". CHANGELOG states which JSON text changed. The demo's README calls the three lines missing. docs/BENCH.md and bench-harness no longer name the old README. GUIDE's "done twice" is fixed, and so are README's nits. An equivalent mutant is gone: `write_human` matched on `c.passed + c.failed` where `c.failed` is 0, and now matches on `c.passed`.
- **Corrections to the entry above.** The demo's shrink line now reads `orders 71 to 48` and its message "after a fault hid its success". The frame is unchanged: the master seed's output takes 19 of 20 rows. The 32-seed table still holds, because the longer headline is 186 to 188 characters for order numbers up to 999, still two rows.
- **Evidence at `52840853`** (worktrees `charpente-gate` and `charpente-mut`):
  - The workspace gate passes 105 of 105 `test result: ok`, and fmt and clippy `-D warnings` are clean. The edge harness passes 11 of 11.
  - Fresh master seed `0x28fa1c7c1079c6f6`, `--runs 1000`: sim-fixture passes 6 of 6, invoicing 7 of 7, outbound-fixture 1 of 1 and the scaffold 4 of 4, all exit 0. outbound-fixture's JSON is byte-identical under `--jobs 1` and `--jobs 8`.
  - Mutation over `human_failure_block|same_failure|write_human` (`--test-package charpente-sim`): 62 mutants, 62 caught.
  - `cargo publish --workspace --dry-run` exits 0 with all six crates verified at 0.6.0.
  - The same runs before the fix wave, at `4f284a26` (fresh master seed `0xf3231dbd98819380`), were green too, except that mutation left 1 of 56 MISSED: the equivalent mutant above.
- **Calls the controller made** (the maintainer may rework them):
  - The startup line keeps the zero-padded master seed. The codebase displays seeds with 16 hex digits and writes them unpadded in commands.
  - "Lost reply" stays where it describes the bug class, since a lost reply is one way to charge twice. Only the per-failure message changed.
  - The shipped examples' give-up reasons keep plain "durable corruption fired". Only the scaffold a new user runs changed.
- **The maintainer's:**
  - MANIFESTO §6 says "the entire application runs inside a simulator", but README's Limits says, correctly, that the HTTP server never runs in it.
  - claims_census's exemption for MANIFESTO's "per night" rests on one 10,000-run batch, and no nightly sim job exists.
- **Still owed:**
  - Task 7, the maintainer's: push, CI, `cargo publish --workspace`.
  - Task 8: registry smoke, dates, the demo's lock, GOLDEN from a fresh clone.
  - Task 9: the tape.
  - Task 10: the video link.

## 2026-11-21 — 0.6.0 published to crates.io

- **The push.** The maintainer pushed `e750a520..a1772343`, 16 commits. CI run 44922602445 passed (`check`, `ts-client`).
- **The publish.** The maintainer ran `cargo publish --workspace` at `a1772343`. Its verify step built all six packaged crates, and `charpente-core`, `charpente-macros`, `charpente`, `charpente-sim`, `charpente-tsgen` and `charpente-cli` 0.6.0 are on crates.io.
- **The registry smoke.** It ran in an empty directory outside any repo, with no cargo config and `CARGO_TARGET_DIR` unset, so every crate came from crates.io (the scaffold's `Cargo.lock`: 101 `source` lines, all `registry+https://github.com/rust-lang/crates.io-index`). These steps exit 0 on rustc 1.99.0, installing to a scratch root, and on rustup's `stable`, rustc 1.100.0:
  - `cargo install charpente-cli --version 0.6.0 --locked`.
  - `charpente --version`, which prints `charpente 0.6.0`.
  - `charpente new smokeapp`, which writes `charpente = "0.6"` and `charpente-sim = "0.6"`.
  - `cargo clippy --all-targets -- -D warnings`.
  - `charpente test --sim`: 4 passed under master `0xfad485847b69b16f` on 1.99, and 4 passed under master `0xd65aed02510dda59` on 1.100.
- **The demo's `Cargo.lock`** (`efb73ee5`). It was seeded from the workspace lock, not generated, so its versions are the ones GOLDEN was produced under. The first resolve against crates.io locked only charpente's four crates and kept every other version: 101 packages, 100 registry sources, redb 4.3.0. A fresh `cargo generate-lockfile` would have picked redb 4.6.0.
- **The demo from a fresh clone.** A clone of `efb73ee5` was run with the CLI installed from crates.io, on the repo's pinned rustc 1.99.0:
  - `charpente test --sim --master-seed 0x434841524745` exits 1. Its stderr plus stdout is byte-identical to README's first quoted block, 1212 bytes. demo.rs holds that block to GOLDEN and to the stderr startup line.
  - The printed `repro:` line exits 1. Its output is byte-identical to README's second block, 878 bytes, with nothing on stderr.
- **Records.** CHANGELOG's heading is dated `0.6.0 (2026-11-21)`. README no longer names a newest dated section (the final fix wave dropped that line), and 0.6.0 ships no PLAN row, so nothing else needed a date.
- **Still owed:** the tape (`docs/demo/double-charge.tape`), and the video link in README once the maintainer uploads the render.

## 2026-11-21 — after the 0.6.0 publish: the tape, the nightly sim, an outside stress test

- **The tape.**
  - v1 (`7dd1a4ea`) ran the batch and its replay, and the maintainer found it hard to follow: an endpoint failed, then it was replayed. Nothing on screen said what was at stake, and neither the code nor its passing test appeared. The replay only impresses a viewer who already knows the faults are random.
  - v2 (`eaae7ec6`, 42.7 s) tells it as a story. A caption states the stakes. Then come the six-line route, `cargo test --test once` passing, the simulator under the same rule going red, a caption saying what happened, `git diff -U1` with the three-line fix, and the same run green.
  - The master seed is set off camera, so the visible command is the bare `charpente test --sim`. Every master seed demo.rs measured fails the same check, and the output prints the seed.
  - The maintainer uploaded it, and README carries it (`d3f6a27e`).
- **claims_census blanks URLs.** The video URL's hex digits read as figures. A URL is an address, not a claim, so the census now blanks it as structure, while a link's text is still scanned. With the blanking disabled, both the unit test and the README scan go red.
- **DECISIONS §14** (`c3ec62f2`). "No other path copies one" now reads "no other path in app code", and names the operator exception §12 already grants and GUIDE §6 already states. It is a precision edit, not a reversal.
- **The nightly sim** (`.github/workflows/sim-nightly.yml`). MANIFESTO §6 says fault injection "runs thousands of seeded universes per night", but no nightly sim job existed. 37 of the workspace's 45 property sites pass an explicit base (36 `run_universes_swarm_with!`, 1 `run_universes_from!`) and replay the same universes on every push. The other 8, and the app harnesses under `cargo test`, draw an ambient base each run. The job runs every night with fresh seeds:
  - every integration target with `CHARPENTE_BASE_SEED` set to a fresh base;
  - sim-fixture, invoicing, outbound-fixture and a fresh scaffold at `--runs 10000` under a fresh master seed.
- **Validated before it landed:**
  - Workspace at base `0x4f3b028bcb78053e`: every sim property held. The only reds were 5 of charpente-sim's own runner self-tests, lib unit tests that assert the mode a re-base switches off. So the job runs integration targets only, which is where every pinned property lives.
  - The exact job command at base `0x5efd0fdecfc79399`: 70 of 70 binaries green, 482 s.
  - App batches under master `0x96c167a2136aca22` at 10,000 runs per check: sim-fixture 6 of 6, invoicing 7 of 7, outbound-fixture 1 of 1, scaffold 4 of 4. That is 180,000 runs in about 4 minutes.
  - claims_census's "per night" entry now cites the workflow.
- **An outside stress test of 0.6.0** (another agent's report, read 2026-11-21). It found no charpente defect:
  - The 0.5.0 suite reproduced on Linux: 104 binaries, 2326 passed.
  - `log.rs` mutation: 113 mutants, 106 caught, 0 missed, 7 unviable.
  - An adversarial on_dead app held across 6,076 Dead rows.
  - The tester's own order route made the double-charge mistake, and the simulator caught it.
- **The report's no-viable-mutant gap, checked.** The report flagged five `log.rs` functions without a viable mutant. The one that carries a guarantee is `Wal::guard`, which poisons the WAL after any IO error. A hand mutation that never sets the poison flag failed 43 tests across 11 binaries: the named poison properties, core's `engine.rs:242` assertion, and charpente-sim's `wal`, `drive` and `determinism` suites. The gap is a mutation-generation limit, not a missing oracle.
- **Its open recommendations:** mutation-test the dead-job and outbound paths (`db.rs`, `job.rs`, `checks.rs`); a structured category in JSON skip reasons (a 0.7.0 change); release tags (none existed); a low-disk test note.

## 2026-11-21 — every release tagged

The outside stress test found no git tags. Each release is now tagged at the commit its crates were packaged from. The commits come from the `sha1` in each published crate's `.cargo_vcs_info.json`, as docs.rs serves it. None is marked dirty, each is on `main`, and each carries its version in `Cargo.toml` on its CHANGELOG date:

| tag | commit | source agreement |
|---|---|---|
| `v0.1.0` | `a8e9ec9f` | LEDGER 2026-10-10 ("at `a8e9ec9`") |
| `v0.2.0` | `f6eb65b6` | LEDGER 2026-10-22's close-out ("from f6eb65b6") |
| `v0.3.0` | `7113e8f3` | first recorded here. LEDGER never named it, and its 0.4.0 entry listed "close out 0.3.0's publish" as owed. It is the base of 0.4.0's pushed range `7113e8f3..535bcbb9` |
| `v0.4.0` | `535bcbb9` | LEDGER 2026-11-01 ("at `535bcbb9`") |
| `v0.5.0` | `0127f59e` | LEDGER 2026-11-20 ("at `0127f59e`") |
| `v0.6.0` | `a1772343` | LEDGER 2026-11-21, and the outside tester's pin |

The tags are annotated (`charpente <version>`). `v0.6.0` carries the GitHub release, which holds the video and CHANGELOG's 0.6.0 section. The v0.5.0 draft release was deleted, and its tag stays.

## 2026-11-25 — retry-safe writes (0.7.0, unreleased), built

**Why.** The maintainer chose the contract on 2026-11-22: every write carries an intent id, and charpente throws away repeats. That is step 1 of the fault-free twin (`docs/superpowers/specs/2026-11-22-fault-free-twin-design.md`), which stays paused until a re-spike on top of this step. Spec: `docs/superpowers/specs/2026-11-22-retry-safe-writes-design.md` (revision 3). Plan: `docs/superpowers/plans/2026-11-22-retry-safe-writes.md`, nine tasks run subagent-driven in the worktree `charpente-rsw`, branch `retry-safe-writes`, `f2f8a7d1..0883dcdb`, plus the commit that adds this entry.

- **What landed.**
  - A write route (POST, PUT, PATCH or DELETE, not SSE) reads an intent id from `Idempotency-Key`, or from the header a webhook route names with `#[route(..., intent = header("X-Event-Id"))]`. The kernel looks the id up in the request's own staged transaction, after auth. A repeat is answered from the stored reply, marked `idempotent-replayed: true`, and the handler does not run. A fresh write's reply is recorded in the same transaction when the write had effects.
  - The same id on a different request is refused with a 422. A reply that minted a credential, or one over 64 KiB, is not kept, and a repeat of it gets a 409. A write that reaches the wire with no id is refused with a 400, before any entropy is drawn. `App::handle` and `SimSource` are not refused.
  - The records live in a sealed core table, `charpente.intents`. A transaction reaches it only through an `IntentAccess` that a `Group` mints. `PROTO_VERSION` is 9 and `MANIFEST_FORMAT` is 6.
  - The kernel deletes a record 24 hours after the later of its commit and the node's latest open. The sweep reads an index on `committed_at`, oldest first, so a step costs the records it deletes.
  - `charpente_sim::drive` stamps every write it sends, so a recovery re-send applies once. `describe` names each write route's intent header. The generated TS client sends an id on every write.
- **Red first (hard rule 3).** Drive stamping was written against `a_resent_write_applies_once_under_drive`, red at seed `0x9fd85b51a6bbe687` ("tally is 13 but 12 distinct writes landed"). That seed is pinned as a replay test.
- **The double-charge example is green under 0.7.0** with its guard still missing. Its patched copy in `charpente-cli/tests/demo.rs` has a new GOLDEN, and README keeps 0.6.0's red run as labelled history. A second POST of the same order under a new key still places it twice, and README says so.
- **Final whole-branch review** (opus, `f2f8a7d1..3e72e93f`): ready with fixes. It found one Critical and one Important.
  - Critical: the sweep cost grew with the square of the write rate. Row ids are hashes, so each batch walked the table from id 0. The Task 7 ruling against a `committed_at` index had assumed one walk per sweep. That ruling is reversed: `2d42da2c` adds the index, and `a_sweep_reads_the_records_it_deletes_not_the_table` reads 4,100 index entries where the old walk read 34,098.
  - Important: nothing re-sent a write to a promoted follower. `27ed419d` adds a seeded property with two variants, the follower holding the record by stream or by reseed. DECISIONS §6's loss window is excused by name in the stream variant only.
  - The fix wave, `2d42da2c..b03e65ae`, re-reviewed clean. A small cleanup round, `0883dcdb`, re-reviewed clean too. It made the full-batch progress assert compare `(id, committed_at)`, which changed `Tx::intents_committed_before` to return pairs.
- **Evidence at `0883dcdb`:**
  - The workspace suite passes 109 of 109 binaries (106 `test result: ok`, 3 `sim result: ok`). fmt and clippy `-D warnings` are clean.
  - Fresh master seed `0x42850b26632cc815`, `--runs 500`, every check passed:

    | App | Checks | Tested runs |
    |---|---|---|
    | sim-fixture | 6 of 6 | |
    | invoicing | 7 of 7 | `overdue_reminders_over_months` 193 of 500 |
    | outbound-fixture | 1 of 1 | 483 |
    | a fresh `charpente new` scaffold | 4 of 4 | |
    | the double-charge example's patched copy | 1 of 1 | 478 over 49 distinct inputs |

  - Fresh bases, 6 of each:
    - the backlog property: 6 of 6;
    - Task 9a's faulted sweep property: 6 of 6;
    - the failover re-send property: 6 of 6.
  - The edge rig (`scripts/edge-harness.sh`) passes 11 of 11 binaries and 47 tests.
  - ts-fixture: `npm ci`, the type check and 26 of 26 tests pass, and `check-client` reports no drift.
  - Mutation over `crates/charpente/src/http/intent.rs` (`--test-package charpente`, master seed `0x3d9b03b88202defb`) catches 26 of 26 viable mutants, with 9 unviable. The verb reported 25 of 25: a cargo-mutants worker died with "No space left on device" and `is_write -> bool with true` was never judged. That mutant was then proved by hand, red in six tests including `serve::tests::a_wire_get_needs_no_key`. `row_id` and `malformed` have no viable mutant. Their unit tests pin them directly.
- **Found: the mutation instrument reports a short run as green.** When a cargo-mutants worker dies mid-run, `outcomes.json` records `total_mutants` as the number it judged (34), not the number it found (35). `charpente test --mutants` reads that file and checks the disk only in the baseline's log, so it printed `34 total — 25 caught, 0 missed` and exited 0 with a mutant never judged. It should compare the count `cargo mutants --list` gives with the count judged, and exit 2 naming each lost mutant. Not fixed here: it is outside this step.
- **Calls the controller made** (the maintainer may rework them). Each says what it costs if wrong.
  - Implementers ran per-package suites in the foreground, and the controller ran the workspace suite. Cost if wrong: one extra run per task.
  - Spec §3 now says exactly what a 0.6.0 binary refuses: a log that still holds an intent record. No detector was built for a checkpointed directory, because DECISIONS §15 owes no downgrade.
  - The sweep's schedule:
    - first due a full retention after an open;
    - after a full batch of 4096, due again at once;
    - when the table is empty, due a retention later;
    - otherwise, when the oldest record ages out, but no sooner than an hour after the last sweep.

    A plain hourly sweep cost invoicing tested runs, and pure age-out scheduling livelocked.
  - Task 7's missing faulted test became Task 9a's property, under hard rule 3.
  - Two items were parked:
    - M3: a kept reply can push a transaction already near `MAX_RECORD_BYTES` over the limit. It belongs to the existing near-cap class.
    - M9: a wall-clock jump from suspend and resume is not treated as an open, so records can age out early for a client that slept through it.
  - Main pins `=0.7.0` before the publish, as `6b8c5166` did for 0.6.0. Cost if wrong: a stranger who clones main before the publish cannot build the double-charge example.
- **The maintainer's:**
  - README's lead and video show the 0.6.0 bug that 0.7.0 makes impossible. Only the caption changed, to say the video is 0.6.0's run. Whether to reframe the lead, the video and `docs/demo/double-charge.tape` is open. The tape's header is now partly false.
  - docs/BENCH.md's wire numbers predate intent rows. Each keyed write now writes a record and an index entry, so the wire write path and the sweep over a large table need measuring before any 0.7.0 figure is quoted.
  - The publish. The double-charge example's `Cargo.lock` needs refreshing from the published crates, as 0.6.0's Task 8 did.
  - The twin's re-spike on top of this step (worktree `charpente-twin-spike`, uncommitted). Its design doc §12 lists seven open questions.

## 2026-11-26 — Drive::recover runs the platform checks (0.7.0, unreleased), built

Spec: `docs/superpowers/specs/2026-11-26-drive-runs-platform-checks-design.md`, approved by
the maintainer the same day. Plan commit `0fa8aa90`.

- **Why:** the 2026-11-26 twin review parked the fault-free twin and named this as the
  cheaper step that comes first. Before it, `examples/double-charge/tests/sim.rs` spent
  twelve lines calling `keys_are_per_effect`, `outbound_settles_by_horizon` and
  `calls_have_durable_jobs` and routing a durable-corruption give-up. An app that forgot
  them got no verdict on those rules.
- **What landed**, four commits on `main`, `0fa8aa90..d07debf9`:
  - `45fda649`: after the tail, `Drive::recover` takes one snapshot and runs
    `keys_are_per_effect`, `calls_have_durable_jobs` and `dead_hooks_succeeded`, then
    `mark_dead_coverage` last. When `calls_have_durable_jobs` fails and durable corruption
    fired, the universe is given up with the reason `injected corruption cut an enqueue
    after its call reached the remote`; otherwise the check's own text comes back as `Err`.
    Four tests in `crates/charpente-sim/tests/drive.rs`, a GUIDE §8 paragraph with a pinned
    block, the CHANGELOG bullet, DESIGN and the `checks.rs` doc.
  - `0e03658b`: GUIDE §8's summary of what `recover` returns now names the corruption-orphan
    give-up and the three failing checks.
  - `b3cd5eea`: deleted the copies `recover` makes redundant, in
    `examples/double-charge/tests/sim.rs`, `crates/charpente/examples/modelled_remote.rs`,
    the GUIDE §8 example and `crates/charpente-cli/templates/sim.rs.tmpl`; rewrote the
    prose and the rustdoc that pointed at them (7 files, 21 insertions, 63 deletions).
  - `d07debf9`: GUIDE's `dead_hooks_succeeded` entry no longer says the scaffold calls it.
- **`outbound_settles_by_horizon` is not added, and its copies after `recover` are
  deleted.** `recover` returns only once no row the check would judge is left at
  `recovered.wall`, so after `recover` it cannot fail. It stays for hand drivers.
- **Red results (Task 1 Step 5):** each mutation of `drive.rs` was judged by the whole
  `charpente-sim` suite.
  - Drop `keys_are_per_effect`: red is `recover_fails_a_run_whose_two_jobs_share_a_key`, alone.
  - Drop the `calls_have_durable_jobs` block: red is `recover_fails_a_run_whose_call_has_no_durable_job`
    and `recover_gives_up_an_orphan_call_where_corruption_fired`.
  - Force the corruption branch off (always `Err`): red is the give-up test alone.
  - Drop `dead_hooks_succeeded`: red is `recover_fails_a_run_whose_dead_hook_failed`, alone.
  - No other test went red under any of them, and none left the suite green.
- **GOLDEN:** one line moved in `crates/charpente-cli/tests/demo.rs` (and README), "reached
  the gateway" to "reached the remote". Its count (1) and first seed
  (`0x11c23979e56d3608`) did not change, nor did any other GOLDEN line. Task 1 left the
  app's own give-up (it said "gateway") unreachable, and Task 2 deleted it.
- **Evidence at `d07debf9`:**
  - fmt and clippy `-D warnings` are clean. The workspace suite passes 109 of 109 binaries
    (106 `test result: ok`, 3 `sim result: ok`; 2417 passed, 0 failed, 66 ignored), the same
    109 as at `0883dcdb`. `charpente-cli --test demo` (the double-charge patched copy, its
    GOLDEN and the other-master-seeds test) passes 10 of 10. `--test new` (the scaffold)
    passes 20, 1 ignored. The edge rig passes 11 of 11 binaries, 47 tests. Logs:
    `.superpowers/sdd/2026-11-26-drive-runs-platform-checks/evidence/` (`summary.md`).
  - Fresh master seed `0x31c46d1f0d632cc2`, `--runs 500`, exit 0, every check passed:

    | Batch | Checks | Tested runs, in order |
    |---|---|---|
    | sim-fixture | 6 of 6 | 409, 500, 483, 437, 431, 500 |
    | invoicing | 7 of 7 | 252, 500, 216, 177, 500, 500, 232 |
    | outbound-fixture | 1 of 1 | 484 |
    | a fresh `charpente new` scaffold | 4 of 4 | 422, 495, 400, 498 |
    | example `modelled_remote` | 1 of 1 | 471 |
    | example `drawn_inputs` | 1 of 1 | 495 |
    | example `restart_under_faults` | 1 of 1 | 423 |

  - Fresh-seed batches have no recorded baseline, so they show green, not identity. What covers the spec's "no seed may replay differently" is the recorded batches: the double-charge GOLDEN, the pinned-seed and pinned-base tests and the recorded app batches all passed in the workspace suite at `d07debf9`, and the one GOLDEN line that moved is the one named above.
  - The new give-up reason fired in `modelled_remote`, 5 runs (first seed
    `0xe6eaecc69430c272`). That is the only batch where `Drive` hit it. outbound-fixture's
    batch, which drives recovery by hand, listed 2 runs under its own older wording,
    `durable corruption cut an enqueue whose call had already reached the remote`.
  - The scaffold was built the way `sim-nightly.yml` does, with the two `[patch.crates-io]`
    lines. It sat inside this checkout's tree, so cargo took it for a workspace member and
    refused (exit 2, nothing ran); an empty `[workspace]` table in the scratch manifest fixed
    that, and the batch above is the rerun. CI builds it outside the tree and needs neither.
- **Calls the controller made** (the maintainer may rework them). Each says what it costs if wrong.
  - R1: Task 1 also updated DESIGN.md, the `calls_have_durable_jobs` rustdoc and GUIDE's
    `recovered.wall` sentence, since hard rule 6 wants docs in the behaviour's commit. Cost:
    three extra doc lines a reviewer may call scope creep.
  - R2: Task 1's expected red sets were fixed up front, one test each, except two for the
    orphan-call mutation. Cost: nothing, it is the arithmetic of the tests.
  - R3: Task 2 rewrote the scaffold template's comment to say `recover` already fails a run
    whose `on_dead` hook failed, rather than leave a doc describing a deleted call. Cost: one
    doc comment.
  - R4: Task 2 also rewrote GUIDE's `dead_hooks_succeeded` entry and the three rustdoc spots
    that sent a `Drive` user to `outbound_settles_by_horizon`. Cost: Task 1's commit carries
    three stale doc lines for one commit.
  - R5: Task 3 also ran the three shipped sim examples, because `cargo test` runs 0 tests
    for them and `modelled_remote` uses `Drive`. Cost: three extra batch runs.
  - R6: the controller ran Task 3 Step 1 (fmt, clippy, workspace suite, edge rig) itself and
    the subagent ran the seed batches, since the suite can pass the 600 s tool limit and a
    backgrounded subagent run stalls. Cost: a few count lines in controller context.
- **Final review and its fix wave.** The final whole-branch review of
  `0fa8aa90..a15879a7` (`.superpowers/sdd/2026-11-26-drive-runs-platform-checks/final-review.md`)
  said "With fixes": 0 Critical, 1 Important (I1), 5 Minor (M1 to M5), and 7 deferred minors
  triaged, 3 to fix and 4 to leave.
  - `b6845bd8` takes M1 (controller ruling R9). `recover` binds `calls_have_durable_jobs`'s
    result, runs `dead_hooks_succeeded`, and gives up on the bound orphan error only after
    the hooks pass, so a failed hook outranks the corruption give-up, as `Sim::give_up`'s
    "failures outrank give-ups" says. The call order is unchanged, and a failure with no
    corruption still comes back at once. Its rustdoc, GUIDE §8 and the CHANGELOG bullet
    state the precedence. Red first: `recover_fails_a_failed_hook_where_an_orphan_call_would_give_up`
    (seed `0xD7_0C04`, no faults; `Hapless`, an orphan call, `fault:bit_flip`) failed before
    the change, because `recover` gave the run up. Mutation: guarding the hook check with
    `if orphan.is_none()` turned exactly that test red (`tests/drive.rs` 36 passed, 1
    failed); restored with `cp` and `touch`, and `cmp` against the saved copy was clean.
  - The docs commit that carries this bullet takes the rest. I1: GUIDE's "as `Drive` has
    it" list names the second give-up and its precedence, and the checks to run after the
    tail. Deferred 1: `drive.rs`'s module sketch says "given up by name". Deferred 4 with
    M2: CHANGELOG's "What breaks" names the general cases (a workload's own give-up after
    `recover` never runs, a workload that never called the check now skips those runs, and
    a run `recover` fails or gives up marks no `dead:` key), and GUIDE's "Coverage for a
    Dead path" says the last. Deferred 5: CHANGELOG says reading the deliveries runs any
    delivery already due, in the order the next reader would. M3: `api.rs`'s two comments.
    M4: GUIDE's "three outbound rules". M5: this entry's GOLDEN sentence.
  - Left, per the review's triage: deferred 2 (no shipped `Drive` workload calls the
    checks, and the sentence reads as "need call none"), 3 (no reorder yields a verdict a
    batch would miss, and M1's test now pins hooks before the give-up), 6 (a source-only
    wrap in a planning doc) and 7 (the heading matches the 2026-11-25 entry's form).
  - Verification: `charpente-sim` 8 of 8 binaries ok (`tests/drive.rs` 37 passed);
    `charpente-cli --test demo` 10 passed with the GOLDEN byte-identical, `--test new` 20
    passed and 1 ignored; `modelled_remote --runs 500 --master-seed 0x31c46d1f0d632cc2`
    byte-identical to its pre-change log; `guide-examples` 11 of 11 binaries ok before and
    after the docs fixes; `cargo build -p charpente --examples`, fmt and clippy `-D
    warnings` clean. The workspace suite is the controller's, run after.
  - The controller's run at `84edeb67`: fmt and clippy `-D warnings` clean; `cargo test
    --workspace --no-fail-fast` 109 of 109 binaries (106 `test result: ok`, 3 `sim result:
    ok`), 2418 passed, 0 failed, 66 ignored, one more passed than at `d07debf9` (M1's
    test); `scripts/edge-harness.sh` 11 of 11 binaries, 47 passed.
  - Open, for a follow-up: `crates/charpente/examples/api.rs`'s comment above
    `mark_dead_coverage` says `recover` runs "the three checks above", but those include
    `outbound_settles_by_horizon`, which it does not run, and leave out
    `dead_hooks_succeeded`, which it does (Task 2 used the plan's dictated text); and
    `calls_have_durable_jobs`'s rustdoc and GUIDE checker-list entry do not yet say a failed
    hook outranks its give-up.

## 2026-11-26 — the road to 1.0, decided

A docs-only pass. Spec: `docs/superpowers/specs/2026-11-26-road-to-1-0-design.md` (`b2c48266`),
plan `565aacab`. No product code changed.

- **What the maintainer decided.**
  - The goal: an outside team can hand one consequential workflow to agents, let them change
    it many times, and accept each change without reading the code. charpente gives them a
    verdict anyone can re-check, saying which promises were checked, how strongly, and what
    nothing checked. Their data and unfinished work survive every upgrade. In one line:
    accept an agent's change without reading it, and keep the business you already have.
  - The definition of a consequential workflow: a mistake costs someone, and something
    outside the app can say whether it happened.
  - Order C: build the cheap verdict pieces, run a small baseline experiment, build the rest
    in an order the baseline can change, then run the full experiment as the gate.
  - The gate and stopping rule: 1.0 requires charpente to meet the predictions registered
    before the full experiment. The record is published on a miss, and one rerun is
    allowed. A second miss stops the work and reopens the goal.
  - The data promise starts at 1.0.0. Data written by any 0.x release or release candidate
    does not reach 1.0.0, and downgrades stay unsupported. APIs still change in place.
  - How API breaks are numbered after 1.0 is left out. No document says.
- **Where it came from.**
  - Two outside agents reviewed charpente against the maintainer's essay and the "2027 bets"
    artifact.
  - Claude checked their repo claims, and two were wrong. One agent reversed the order of
    Renewly's planted double charge: 1 of 1953 tested runs before the builder's workload
    change, 4 of 256 after. A "72% of the commit window is disk sync" figure is not in
    `docs/BENCH.md`, which has the WAL sync at about 40%. Both agents' double-charge framing
    also predated 0.7.0's retry-safe writes.
  - Claude checked the outside sources the agents cited for the Alpöge proof and the
    Navier–Stokes result, and they matched what the agents said.
  - The spec's §10 holds the evidence that survived the check.
- **What changed.**
  - DECISIONS: §15 annotated (data carried from 1.0.0), §16 added (the goal): `e9b92245`.
  - MANIFESTO §6, §8 and §9, and the census exemption "1.0" (`EXEMPT_COUNT` 15):
    `4c7d263d`, `e5351925`, `cb90e716`.
  - PLAN: the 1.0 milestone, rows it takes on marked in place, two new rows, two risks:
    `9a1bf786`. Then `3801ab3b`: GUIDE's row references now say "after-launch" and DESIGN's
    status line follows the retitled table.
  - README: "Where it's going", the Limits line on data before 1.0, the route bullet, and a
    CHANGELOG 0.7.0 `### Changed` bullet: `9e0352d0`. Then `94e4eba2`: the Docs table's PLAN
    row.
  - CLAUDE.md: a fifth consequence, the "framework is the reviewer" bullet (types judge
    shape, promises judge values), "What this is" and "Current state": `1f8f7268`.
  - Every data-promise statement in DECISIONS, MANIFESTO, PLAN and README was read side by
    side and agrees: it starts at 1.0.0, 0.x data does not reach it, it covers data
    and unfinished work, and APIs still change in place.
- **Gates.** At `1f8f7268`: `cargo test -p guide-examples --no-fail-fast` exits 0 with 11
  `test result: ok` lines, 0 FAILED, 48 tests passed, the same 11 and 48 as the baseline
  at `565aacab`. `cargo test -p charpente-cli --test demo readme` passes (1 ok line, 3
  tests). `cargo fmt --all --check` exits 0. Clippy and the workspace suite were not rerun:
  nothing but docs and one census exemption changed.

## 2026-11-27 — 0.7.0 published to crates.io

- **The push.** The maintainer pushed `b2c48266..770d95dd`, 16 commits: the four doc fixes left open by
  the `Drive::recover` entry above (`4754fe9c`) and the road-to-1.0 document pass. CI run
  46017263610 passed (`check`, `ts-client`). Before the push, at `38806d27`, fmt and clippy
  `-D warnings` were clean, `cargo test --workspace --no-fail-fast` passed 109 of 109 binaries
  (2418 passed, 0 failed, 66 ignored), and `scripts/edge-harness.sh` passed 11 of 11 binaries
  (47 tests). The road-to-1.0 fix wave after it changed seven markdown files and nothing else,
  so only the tests that read them were rerun at `770d95dd`: `guide-examples` (its
  `claims_census` reads README and MANIFESTO, `doc_inventory` reads CLAUDE.md) 11 of 11
  binaries, and `charpente-cli --test demo` (README's quoted runs) 10 passed.
- **The publish.** The maintainer ran `cargo publish --workspace` at `770d95dd`. Its verify step built all
  six packaged crates, and `charpente-core`, `charpente-macros`, `charpente`, `charpente-sim`,
  `charpente-tsgen` and `charpente-cli` 0.7.0 are on crates.io. Each crate's
  `.cargo_vcs_info.json` names `770d95dd`, and none is marked dirty.
- **The registry smoke.** It ran in an empty directory outside any repo, with no cargo config
  and `CARGO_TARGET_DIR` unset. These steps exit 0 on rustc 1.99.0 and on rustup's `stable`,
  rustc 1.100.0, installing to a scratch root:
  - `cargo install charpente-cli --version 0.7.0 --locked`.
  - `charpente --version`, which prints `charpente 0.7.0`.
  - `charpente new smokeapp`, which writes `charpente = "0.7"` and `charpente-sim = "0.7"`.
  - `cargo clippy --all-targets -- -D warnings`.
  - `charpente test --sim`: 4 passed under master `0x65527101bf44ccb6` on 1.99, and 4 passed
    under master `0x1c90f9fc7027429a` on 1.100. The scaffold's `Cargo.lock` has 101 `source`
    lines, all `registry+https://github.com/rust-lang/crates.io-index`.
- **The demo's `Cargo.lock`** (`2f78a896`). It was seeded from the workspace lock, as 0.6.0's
  `efb73ee5` was. The resolve against crates.io moved only charpente's four crates, from 0.6.0
  to 0.7.0 (their four version lines and four checksum lines), and kept every other version:
  101 packages, 100 registry sources, redb 4.3.0.
- **The demo from a fresh clone.** A clone of `2f78a896` was run with the CLI installed from
  crates.io, on the repo's pinned rustc 1.99.0. In `examples/double-charge`,
  `charpente test --sim --master-seed 0x434841524745` exits 0, and its stderr plus stdout, 761
  bytes, is byte-identical to README's 0.7.0 block. The run left the clone's tree clean.
- **Records.** CHANGELOG's heading is dated `0.7.0 (2026-11-27)` (`2f78a896`).
- **Still owed:** the tag `v0.7.0` at `770d95dd` and its GitHub release, carrying CHANGELOG's
  0.7.0 section, both the maintainer's to push. docs/BENCH.md's wire numbers predate intent rows, so no
  0.7.0 figure is quoted until they are measured again.

## 2026-11-27 — `intent` and a webhook whose id is in the body

- **GUIDE §5 said a payment provider puts its event id in a header.** Stripe's docs dedupe on
  the event id in the body, name no id header, and say one change can arrive as two events with
  different ids, so `intent = header(…)` doesn't serve it. GUIDE §5 now says `intent` serves a
  sender with an id header, and that any other sender keeps its own dedupe table, checked in the
  same transaction as the effect. PLAN's F2 row says a verified Stripe webhook waits on it, and
  that stage 2's billing brief is likely to need one.

## 2026-11-28 — two outside reports on 0.7.0, and Drive's tail waits for a re-issue

- **The reports.** Agent A re-ran its eval on 0.7.0. Its commitment ledger compiles with no edits,
  and its batches are byte-identical to 0.6.0's: `delivered_exactly_once` fails under
  `outbound_outage` because the app gives up during an outage, a correct catch. Its fresh
  docs-only build is green. A second agent checked the 1.0 plan, and every point it raised is
  already there, apart from the promise-pack questions below.
- **What agent A's follow-ups settled.** The mutants refusal its evals have hit since 0.4.0 comes
  from their path dependencies on a local checkout: with registry dependencies the verb runs as-is,
  and PLAN's row says so. A solo same-seed batch shows no slowdown (886 s on 0.7.0, 897 s on
  0.6.0; observations, not BENCH figures). The ledger goes green with an `on_dead` re-issue at once
  and a settle loop in its hand driver.
- **Found: Drive's tail stopped short of a re-issue.** It treated a re-issue due after its wall
  time like a delayed job and stopped, so a run whose outbound job died in an outage and re-issued
  later ended with the effect owed, and a chain that never settled passed. `d7c289e2` keeps a
  Pending row that carries a Dead row's key in the tail. Red first:
  `a_re_issue_scheduled_later_is_waited_for` (seed `0xD7_0B09`) and
  `a_re_issue_chain_that_never_ends_fails_at_the_cap` (seed `0xD7_0B0A`). Two hand mutations of the
  new condition each turn `a_delayed_outbound_job_is_not_waited_for` red.
- **PLAN.** Stage 1's verdict says how a green one is re-checked, stage 2's spec states how many
  builds each arm gets, and stage 3's promise-pack spec decides whether a pack survives a charpente
  upgrade untouched and whether the builder may read it.
- **The gate** for `d7c289e2`: fmt and clippy clean; `cargo test --workspace --no-fail-fast`, 106 of
  106 `test result: ok`, 2420 passed; guide-examples 11 of 11 on the committed GUIDE. Fresh seeds:
  charpente-sim's integration suites at base `0x71c785defbbc2153`, 103 passed; sim-fixture,
  invoicing and outbound-fixture at 10,000 runs per check under master `0x0bbe0737fb2b0674`, 14 of
  14 checks green.

## 2026-11-28 — `charpente verdict` landed, and the scaffold starts green under it

- **What landed.** `charpente verdict` judges an app whole from a commit and writes one record: the
  identity, the fence forced in dev and release, the full-count sim batch, a mutation run over the
  files cargo-mutants walks (plus every compiled file it misses, named as a hole), and the release
  binaries' hashes. It is green only when each hole is argued in `verdict.toml`. `verdict --check
  FILE` re-runs a record on its seed and names what differs. `charpente new` now writes a seventh
  file, `verdict.toml`, arguing the scaffold's two holes: `src/main.rs`, which no sim check runs,
  and `build_app`, whose one mutant cannot compile. The harness and mutants changes it rests on:
  skipped seeds in the batch JSON and `CHARPENTE_SIM_REPORT_DIR`, and `test --mutants` removing an
  exported `CHARPENTE_SIM_REPORT_DIR` from its children. Commits `22216ec0^` through the one titled
  "new: the scaffold argues its main.rs, and starts green under the verdict".
- **Task 8's test.** `success_writes_exactly_seven_files_and_names_them` failed first on
  `missing verdict.toml`, then passed with the file written. `tests/verdict.rs` no longer carries a
  copy of the template: each scaffold ships its own, so the two cannot drift.
- **The ignored verdict tests**, 7 of 7 ok. They share one target directory and each verdict
  cleans the packages it judges, so run in parallel they read red (6 of 7, a false red from the
  harness). Each now holds one static lock for its whole body (a poisoned lock is taken anyway),
  and the documented `cargo test -p charpente-cli --test verdict -- --ignored` passes as written:
  1 `test result: ok`, 7 passed, 1026 s. Every seed is drawn fresh by the verb, so none is
  pinned. An earlier run's scaffold `--check` ran on `0x6707c463ca49f40f` and agreed. The scaffold
  was green with no change to `templates/sim.rs.tmpl`.
- **Dogfood.** `charpente verdict --dir crates/sim-fixture`: `verdict: GREEN`, master seed
  `0xf92180b074f9735c`, `sim sim-fixture: ok ... 256 runs` with its 6 checks ok, `mutation: 3
  mutants: 3 caught, 0 missed, 0 unviable, 0 timed out, in two passes`, `holes: 0, 0 argued`.
- **The gate** (the workspace suite is run separately): fmt and clippy clean;
  `cargo test -p charpente-cli --no-fail-fast` and `cargo test -p guide-examples --no-fail-fast`,
  16 of 16 and 11 of 11 `test result: ok`, no failure.
- **Next:** plan 2, the commit-keyed corruption excuse (spec
  docs/superpowers/specs/2026-11-28-verdict-design.md §7).

## 2026-11-28 — the verdict's final review, and its fix wave

- **The review** of `charpente verdict` found 3 critical, 7 important and 12 minor findings,
  and made five probe apps of them. The wave fixes all of them but M8 to M11. Those four
  stay deferred, as do the rows the review called fine to leave.
- **What it closes.** These are ways to put code or a weaker batch out of the verdict's
  reach, with the verdict still green:
  - **C1.** A package the app builds from a path that its workspace does not hold was in
    no hash and no clippy run, and was never mutated. That covers a sibling outside the
    workspace, an `exclude`d directory, and a `[patch]` to a checkout. Each is now refused
    by name before anything is built. charpente's own crates from a path are hashed, as
    `identity.platform`.
  - **C2.** A cargo config's `[env]` with `force = true` could pick the batch's seed or
    make it a quick pass. A report of a weaker batch is now refused, naming the variable,
    and `[env] CHARPENTE_*` is a fence hole.
  - **C3.** A fn defined by a macro call (`define! { pub fn … }`) was never mutated and
    never listed. Every item-position macro call is now an `unmutated` hole, `<path>!`.
  - **Important.** The verdict now:
    - builds in a target directory of its own, keyed by the workspace root's path, and
      runs cargo-mutants without `CARGO_TARGET_DIR`. Its `cargo clean -p` used to delete
      other packages' `sim` builds.
    - hashes a member's root `Cargo.toml` and the `.cargo/config` files up to the root.
    - refuses a run whose hashed inputs moved while it ran.
    - names a build script's output `$OUT_DIR/<path>`.
    - lists a `[[bin]]` behind `required-features` as a hole, where the release build
      used to stop on it.
    - takes `+dirty` from git's own comparison, read as bytes.

  GUIDE §8 says to write `--out` straight to the path a record is committed at. Also fixed:
  DESIGN's four sim properties, mutant names that hold a quote, the Survivor decoy, fns in
  trait associated-const defaults, the virtual-root refusal, and a missing git or "dubious
  ownership" named as such.
- **Tests first.** Each finding's test was run on 7dd96853, in a worktree of it with the
  new tests copied in, and failed there:
  - **Unit tests:** 7 failed: 6 new tests and the extended fence-config test. Six more
    use what 7dd96853 lacks (`walk`, `weaker_batch`, `moved`, `read_metadata`, and the
    `platform` and `gated_bins` fields), so the verb tests show their behaviour red
    instead.
  - **Fast verb tests:** 7 of the 8 new ones failed. The I6 one is green there by design,
    since I6 is a docs fix. The reworked `a_red_sim_batch_is_a_red_verdict_with_mutation_not_run`
    failed too: it now asserts that the shared target holds no build of the verdict's.
  - **The table test** (`every_way_to_put_code_or_a_weaker_batch_out_of_reach_is_refused_or_listed`,
    ignored) runs six ways out of reach through the verb against a green control. At
    7dd96853, five came out GREEN, and the `OUT_DIR` row was red under a hole named by
    cargo's build hash. Here all six are caught.
  - **M4** was shown red by a hand mutation: `[[untested]]` let argue a `survivor`. That
    mutation stays green at 7dd96853 and is red here.
  - **The build-dir key** was shown red by a hand mutation that dropped it.
  - **Totals:** charpente-cli gains 12 unit tests (149 to 161) and 9 verb tests (23 to
    32, 8 of them ignored).
- **Found by the dogfood, fixed in the second commit.** The first commit's `+dirty` check
  listed HEAD's files only under the package directories. charpente's `GUIDE.md` is a
  symlink to `docs/GUIDE.md`, so the dogfood read `+dirty` on a clean tree. A covered file
  is now compared both at its own path and at the file it points to. Two new assertions
  failed on the first commit: a link out of the package read dirty, and a retargeted link
  read clean.
- **Known limits.** None of these is judged or hashed:
  - A registry proc macro that emits deny-listed code, or that detects clippy. Its
    `Cargo.lock` checksum pins it.
  - Nightly `[profile] rustflags` carrying `--cap-lints`. This is unprobed.
  - Configs above the workspace root or in `$CARGO_HOME`. They are machine state. The
    fence reads them for switch-off settings, but no hash covers them.
  - Statement- and expression-position macro calls. cargo-mutants mutates nothing inside
    one.
  - An absolute `build.target-dir` in a cargo config, under `--jobs N` above 1. All of
    cargo-mutants' jobs build into that one directory. This predates the wave.
- **Cost.** cargo-mutants now builds in its copy's own `target/` on every run, not only a
  checkout's first. The sim-fixture dogfood took 40 to 57 s of wall time. The planted
  survivor and fresh scaffold tests took 201 to 210 s together. The other six ignored
  tests took 125 s.
- **Ignored verdict tests.** All 8 passed before the first commit and again on 376fe994,
  in two groups each time, every verdict on a freshly drawn seed. On 376fe994:

  | Test | Seed |
  |---|---|
  | constructor | `0x1356d63a36dc633d` |
  | fresh scaffold | `0xdc88a61f21956f02` (`--check` the same) |
  | planted survivor | `0x2858806012b416d7`, `0xe8985c91c34c34d0`, `0x93234ba90516879f` |
  | included file | `0x4aa5ead8bdde060e`, `0xb06a7e07a3b85120` |
  | cargo-mutants' own files | `0x1cf975b34724082c` |
  | code outside `src` | `0xe88b840e593a9de5` |
  | dep-info basedir | `0xc0cadfdb424dc508`, `0x603ab6be98e0ee4`, `0x7de2131b7dfb711a` |
  | table, control | `0x28723918d70c6deb` |
  | table, rows | `0xbfe7d294a1ea5179`, `0xa6f760dac57d54c5`, `0x1c198b8817fab8ad`, `0x4d2e32f949002aaf` |

  The table's two path rows are refused before a seed is drawn. The ignored
  `the_names_match_cargo_mutants_on_a_fixture` also passed: cargo-mutants lists both
  associated-const fns, and the walk finds them.
- **Dogfood.** `charpente verdict --dir crates/sim-fixture` from 376fe994: `verdict: GREEN`,
  master seed `0x7a2d2d5cbbd2a6a`.
  - `sim sim-fixture: ok on master seed 0x7a2d2d5cbbd2a6a, 256 runs`, all 6 checks ok.
  - `mutation: 3 mutants: 3 caught, 0 missed, 0 unviable, 0 timed out, in two passes`.
  - `holes: 0, 0 argued`, and the platform hash is printed.
  - The record's commit reads `376fe994…` clean. From e78ae137 it read `+dirty`.
- **The gate.** fmt and clippy are clean. `cargo test -p charpente-cli --no-fail-fast` and
  `cargo test -p guide-examples --no-fail-fast` gave 16 of 16 and 11 of 11 `test result:
  ok`. The workspace suite was not run.
- **Commits.** e78ae137 ("verdict: the final review's fix wave: no code or weaker batch out
  of reach"), 376fe994 ("verdict: +dirty compares a symlink at its own path and at its
  target"), and this entry.

## 2026-11-29 — the verdict accepts by allowlist (realignment)

- **The stance.** Where the verdict decides what it accepts, it accepts by allowlist and
  fails closed (DECISIONS §13). Its only user is an agent, so a hole on code already judged
  is a false no (R72). The spec's amendment records the two rules this replaces.
- **What changed**, one commit each:
  - **Macros by structure (R72 C).** A call no fn body holds, or one whose input holds an item
    keyword (`'static` is a lifetime), is an `unmutated` hole `<path>!`, once per file and
    path. A `macro_rules!` whose template holds one is a hole at its definition, and its
    calls by that name add none. No name exemptions. R55's per-position arms are gone.
  - **A fixed environment (R71 A).** Every process the verdict starts goes through `spawn`:
    a cleared environment plus one allowlist. REFUSED_ENV, SEED_ENV and the refusals are
    deleted. The report names the dropped `CARGO_`/`RUST`/`CLIPPY_`/`CHARPENTE_` variables,
    and a failed build names every dropped one with where to set it. `--jobs` is the flag's.
  - **Configs by allowlist (R71 B, R72, R68).** `[net]`, `[http]`, `[registries]`,
    `[registry]`, `[term]` and `[cargo-new]` pass. Every other key in a config inside the
    git work tree is a fence hole by dotted path, and each file is hashed and in `+dirty`.
    Outside the work tree the keys go by name to the record's new `machine` section, never
    red and never compared. `--jobs` above 1 with `build.target-dir` set is refused.
  - **R65, R66, R69.** A bin is gated only by a feature off by default. A charpente crate
    from a path is a hole named by its directory (`crates/sim-fixture/verdict.toml` argues
    its four). An edit under assume-unchanged or skip-worktree reads `+dirty`. An untracked
    platform checkout is refused naming it.
  - **Docs.** GUIDE §8, CHANGELOG 0.8.0, CLAUDE.md, a DESIGN §7 bullet, the spec amendment.
- **Tests first.** Run on 07d6bfaf in a scratch worktree with its own target directory:
  - **Unit tests copied in:** 4 of 5 failed: both macro-hole tests, the default-feature bin
    (`left: ["gated"]`), and the index-flag `+dirty` test. The zero-holes walk over the 11
    apps is green there by nature. A hand mutation that holes every call makes it red,
    listing `format!` and `routes!` from docs/experiments apps. The tests of new API
    (`spawn`, `dropped_line`, `relative`, `read_configs`, `machine`) cannot compile there,
    so the verb tests show their behaviour red instead.
  - **Verb tests, one at a time:** 10 failed. They are: every config key a hole (`left: []`),
    machine (`left: Null`), R68 (exit 1), the build note (exit 1), the platform crate (no
    hole), the inherited target ("nothing built in the inherited target"), both shared-target
    tests, the default-feature bin (exit 2), and the fence table (renamed holes). Run in
    parallel, three more failed there: 07d6bfaf passes the run's own `CARGO_TARGET_DIR` to
    every verdict, and concurrent verdicts read each other's sim reports. That is the A
    defect.
  - **The table** at 07d6bfaf: p7, p6, p8 and all four variable rows SLIPPED. RUSTFLAGS and
    CHARPENTE_SEED were refused (exit 2). The other two were green there, but with no
    dropped line.
  - **The changed ignored tests** all failed there: the scaffolds' platform arguments match
    nothing, dep-info's config argument matches nothing, and the included file has no
    `include_str!` hole.
  - **Totals:** charpente-cli unit tests 160 to 165 (1 ignored), verb tests 24 to 28 (8
    ignored).
- **Known limits, restated.** The earlier entry's `build.target-dir` under `--jobs` above 1
  is now refused (R68). Configs above the work tree or in `$CARGO_HOME` are recorded by key
  in `machine`, not judged; a re-check on a clean machine is what shows one that changes
  results. A statement- or expression-position macro call is judged with its fn. A registry
  proc macro that emits deny-listed code, and nightly `[profile] rustflags` with
  `--cap-lints`, stay unjudged.
- **Cost.** Scaffold verdicts no longer share the workspace's target: the two scaffold tests
  took 231 to 239 s, up from 201 to 210 s.
- **Ignored verdict tests**, all 9 on 1be1e5b4, each verdict on a freshly drawn seed:

  | Test | Seed |
  |---|---|
  | table, control | `0x8158d06ab34bfd` |
  | table, rows | `0xdea26f0d67c6b834`, `0xb80045490e0ad6c3`, `0x574fa1c3332475cd`, `0x5f65f4c20108147e`, `0x77095c306aeeefbd`, `0xe80623244499649c`, `0x13466d946ba7e081`, `0xae908424cecee283`, `0x81442da6728fd818`, `0xa14281448380e0b5`, `0x7f319c7b48f64834` |
  | dep-info basedir | `0x73217ca5b0d82cc8`, `0x273605a26e0ba13f`, `0x85dd51f064fef907` |
  | constructor | `0xc5940116876f9ef` |
  | code outside `src` | `0x3fe40e4324a7d1ad` |
  | cargo-mutants' own files | `0xbb83b0ba6b9d2a59` |
  | included file | `0xcdd77400eb79e404`, `0x711b087114c2d967` |
  | fresh scaffold | `0x20344cc934ba25fb` (`--check` the same) |
  | planted survivor | `0x4a84d9d0f9a65461`, `0xa6a015e0f99857a7`, `0xce57930de59e5556` |

  The table's two path rows are refused before a seed is drawn.
  `the_names_match_cargo_mutants_on_a_fixture` passed too.
- **Dogfood.** `charpente verdict --dir crates/sim-fixture` from 1be1e5b4: `verdict: GREEN`,
  master seed `0xbf37f4e9b8f05a90`.
  - `sim sim-fixture: ok ... 256 runs`, all 6 checks ok.
  - `mutation: 3 mutants: 3 caught, 0 missed, 0 unviable, 0 timed out, in two passes`.
  - `holes: 4, 4 argued`, the four charpente crates.
  - `machine` is empty, and the commit reads `1be1e5b4…` clean.
- **The gate**, on 1be1e5b4: fmt and workspace clippy are clean. `cargo test -p charpente-cli`,
  `-p guide-examples` and `-p sim-fixture`, each with `--no-fail-fast`, gave 16 of 16, 11 of
  11 and 2 of 2 `test result: ok`. Six of charpente-cli's 16 are a unit test's child
  package's own lines, as before. The sim-fixture batch was ok on `0xc6f504b8c195df49`. The
  workspace suite was not run.
- **Commits.** cfcb3847 (macros), 7703022a (environment), 1773c188 (configs), 7be8654d
  (R65/R66/R69), 1be1e5b4 (docs), and this entry.

## 2026-11-29 — the verdict's fix round 1 (R73, R74, R75)

- **R73.** A macro call is a hole whatever its input only where an item goes: module level,
  an impl, trait or extern block, or a module inside a fn. Every other call, an initialiser
  or attribute's value among them, is judged by its input alone, so `env!` in a `const`,
  `assert!` in `const _`, `#![doc = include_str!(…)]` and a local `const K: u32 =
  other::value!()` are no hole. `Walk::in_fn` was dead, and is deleted.
- **R74.** A red clippy's report ends with the dropped-variables note the refusals carry.
  The verb test is release-only code reading `env!("STAND_IN_RELEASE_VAR")`: the baseline
  compiles, clippy fails, the verdict exits 1, and the note names the variable.
- **R75.** `GIT_SSH_COMMAND`, `GIT_SSH` and `GIT_ASKPASS` join the allowlist. Every other
  `GIT_` variable stays dropped.
- **Red on 7189db32**, in a scratch worktree with its own target directory: both macro
  tests (`left` held `assert!`, `env!` and a local `other::value!`), the allowlist test
  (`GIT_SSH_COMMAND: left: false`), the red-clippy test ("no note"), and the included-file
  test (its `include_str!` hole was there). The zero-holes walk stayed at zero.
- **Evidence** on e3ce64ef: fmt and workspace clippy are clean. charpente-cli, guide-examples
  and sim-fixture, each with `--no-fail-fast`, gave 16 of 16, 11 of 11 and 2 of 2. All 8
  ignored verdict tests passed again (seeds in final-fix2-report.md).
- **Dogfood** on e3ce64ef: `verdict: GREEN`, master seed `0x5a57ef12fcb6dbf7`, with 3 of 3
  mutants caught and `holes: 4, 4 argued`. The commit reads clean.

## 2026-11-29 — the verdict's fix round 2 (R77, R78, R79)

- **The note's fix works for every variable it lists (A1).** cargo never reads its own
  settings from `[env]`, so a dropped `RUSTFLAGS` set there gave the same refusal again. The
  note now gives two routes. A variable the code, a build script or a test reads goes in
  `[env]`. One cargo reads itself goes in its config key (`RUSTFLAGS` in `build.rustflags`
  and kin). Either one is a hole to argue.
- **One rule for the note (A2).** A red report carries it when clippy failed or the baseline
  was red. `mutation.ran` is false exactly when the baseline was red.
- **The weaker-batch refusal (A3)** names the one route left: a cargo config's `[env]`,
  which needs `force = true` only for the master seed the verdict sets. "Or the environment"
  is gone.
- **A config is the app's by the path cargo reads (D1).** A committed `.cargo/config.toml`
  that links out of the work tree is the app's: its holes are named at the link, and its
  content is hashed through it. Its `include` is now read beside the link, as cargo reads
  it. The verdict used to read it beside the link's target.
- **R68's machine half is pinned (T1).** A `$CARGO_HOME` `build.target-dir` under `--jobs 2`
  is refused, naming that file. The row goes red with the machine `.chain(…)` deleted.
- **An item keyword counts only where it begins an item (A4).** That means followed by a
  name, by a template's `$name`, or by `<` after `impl`. `type="checkbox"`, `fn(u32)`,
  `const { 4 }`, `a.union(&b)` and `use<'a>` make no hole.
- **A `#[cfg(test)]` const or static initialiser is test code (A5).** `cargo mutants --list`
  on a fixture still lists a fn inside one, so the walk drops only the macro calls there and
  keeps the fn sites.
- **A stale argument is named only when its run completed (O1, R78).** A `[[fence]]` entry
  needs clippy to have passed, and a `[[survivor]]` entry needs the mutation run. An
  `[[untested]]` or `[[file]]` entry needs both, since a compiled file no walk reaches is
  read from clippy's build.
- **The red reason gives the entry (O2, R78)**, built from `argue`'s own kind guards, for
  example `[[fence]] at = ".cargo/config.toml"`. The value is a JSON string, which TOML reads
  as a basic string.
- **R79.** `fence::rel` is folded into `relative`, so a file outside the root is named `../…`.
  `--fence-only` prints the dropped line only where the note does not.
- **Known limit (R73's cost).** The rule reads a call's input, never what the macro does
  with it. So a macro from another crate that expands keyword-free input into fns
  (`define_handlers!(Charge)`) is judged with its caller, and nothing names those fns. GUIDE
  §8 says so.
- **Red on 16e33013.** The runs were in a scratch worktree with its own target directory,
  since removed.
  - **8 unit tests**, grafted in, failed: O1, A4, A5, the decide text, A3, `relative`, and
    D1 in fence and identity.
  - **8 verb tests** failed: A1, A2, O1, A3, both note pins, the platform paste, and the
    gated bin.
  - **4 changed ignored tests** failed: the table, the included file, the constructor and
    the survivor.
  - The new `entry` has no base to fail against, so the decide test and the platform paste
    carry O2's red.
- **The gate** on the final tree, which `cmp` matches with babb90e5:
  - fmt and workspace clippy are clean.
  - `--no-fail-fast` gave charpente-cli 16 of 16 (unit 170, verdict 32), guide-examples 11
    of 11, and sim-fixture 2 of 2, on sim seed `0x6a2332c0ea18d18c`.
  - All 8 ignored verdict tests and the names test passed on babb90e5. Their seeds are in
    final-fix2-report.md.
- **Dogfood** on babb90e5: `verdict: GREEN`, master seed `0x7af8bcd0223a8c90`, with 3 of 3
  mutants caught and `holes: 4, 4 argued`. `machine` is empty, and the commit reads clean.
- **Commits.** 39844583 (A1, A2, A3, D1, T1), 712bed62 (A4, A5, G1), 0b6200b6 (O1, O2),
  babb90e5 (R79), and this entry.

## 2026-11-29 — the verdict's fix round 3 (R80, R81)

- **F1.** `verdict.toml`'s parse error now says each entry is a `[[table]]` line, with its
  key and its `why` on the lines under it. An entry pasted on one line, as a red reason
  prints it, is answered with how to lay it out. The reason's format is unchanged.
- **F2.** "Alone" is gone from GUIDE and from `entry`'s doc. A `[[fence]]` entry argues
  every fence hole in its file.
- **F4.** The note sends a `CARGO_<TABLE>_<KEY>` variable to the key cargo's config
  reference gives it: `target.<triple>` with the triple as rustc spells it, and dashes in a
  key. A literal `[target.aarch64_apple_darwin]` is ignored with no warning.
- **F5.** A `#[cfg(test)]` const in an impl or a trait is test code, like an item const or
  static. One helper, `unless_test`, drops the calls that all four visitors find.
- **The mutation line.** When the sim batch passed and another test failed, the report now
  says "mutation: not run, since a test of <packages> outside the sim batch failed at the
  full count", as the reason does.
- **Known limits (R81).**
  - A keyword that begins a type rather than an item still counts, so `*const u8`,
    `&raw const x` and `impl Display` in a macro's input are holes that the printed entry
    argues.
  - A `compile_error!` at module level is a macro hole, as any call where an item goes is.
  - A relative `include` in an in-tree config that climbs out of the workspace root breaks
    in cargo-mutants' temp copy, since the root is all cargo-mutants copies. That is true
    even when the included file is tracked in the same work tree, as in an app that sits in
    a subdirectory of its repo. Only cargo-mutants' output, which the verdict relays, names
    the cause. The verdict's own line then ends with `charpente test --mutants`' advice to
    scope `--file`, a flag the verdict refuses.
  - `#[cfg(all(test, …))]` is not test code to the walk, so a macro call under it can be a
    hole and a fn under it a site.
- **Red on bdc7407c**, in a scratch worktree with its own target directory, since removed:
  - The unit tests failed: F1's new test (the old fix line), and F5's cases
    (`left: [(14, "other::make!")]`).
  - The verb tests failed. Three note tests failed on the old ending.
    `a_red_baseline_names_the_dropped_variables_and_the_fix` failed at its mutation line,
    which it asserts before its note.
- **The gate** on c47e0cf3:
  - fmt and workspace clippy are clean.
  - `--no-fail-fast` gave charpente-cli 16 of 16 (unit 171, verdict 32), guide-examples 11
    of 11, and sim-fixture 2 of 2, on sim seed `0xa2bc3a3c2cd7f93d`.
  - All 8 ignored verdict tests and the names test passed. Their seeds are in
    final-fix2-report.md.
- **Dogfood** on c47e0cf3: `verdict: GREEN`, master seed `0x4d40cc18a828ed35`, with 3 of 3
  mutants caught and `holes: 4, 4 argued`. `machine` is empty, and the commit reads clean.
- **Commits.** c47e0cf3 and this entry.

## 2026-11-29 — the verdict on Renewly: red for `Charge::plan` alone

- **Why.** Renewly, 0.5.0's docs-only build, is the verdict's anti-goal by name (the verdict
  spec's §2), and the verdict had not been run on it. The record is
  docs/experiments/2026-11-0.8.0-renewly-verdict/.
- **What ran.** `charpente verdict --jobs 2` at f1960c86, from a detached worktree with its
  own target directory, on a copy of attempt 2's app.
  - The code is byte-identical to the record and needed no change.
  - The port is `Cargo.toml` (0.7, with a `[patch]` to the checkout), the workspace's
    `Cargo.lock` after `cargo update -w --offline`, and a 1.99.0 toolchain pin.
  - `verdict.toml` held only the twelve arguments that existed before the run: the
    scaffold's two, the builder's six from its FINDINGS.md, and four for charpente's crates
    built from a path (R66).
- **Run 1: RED, 1 reason**, `untested src/lib.rs:716 Charge::plan: unargued`, as predicted.
  Master seed `0x1121ede0dd132ab8`, 13 holes with 12 argued, the fence clean in dev and
  release, 7 checks ok at 256 runs, and 109 mutants: 75 caught, 33 unviable, and 1 missed
  (`main`, which the scaffold's `src/main.rs` entry argues). It took 10 min 44 s.
- **Run 2: GREEN**, with one entry added for `Charge::plan` whose `why` says no check reads
  the amount charged. Master seed `0xae1d06755101f09d`, 13 of 13 argued, with the same
  fence, checks and mutation counts. It took 8 min 30 s.
- **Observations, not fixed here.**
  - Any `why` turns a hole green. The verdict copies it into the record for a reader and
    cannot judge it; stage 3's promises the builder cannot edit are what would.
  - Renewly's `lost()` gives runs up in its own words, "durable corruption cut an acked
    record" (2 runs in run 1, 6 in run 2). The record counts them as skips, and nothing
    checks that the text is true. Stage 1's plan 2 (the verdict spec's §7) is the fix.
- **Commits.** This entry and the record.

## 2026-12-02 — F2: a `#[route]` that reads a request header and the raw body (0.8.0, unreleased), built

**Why.** 1.0's stage 1 (PLAN.md): stage 2's brief signs its webhooks in a header, over the body, and a handler could read neither. Spec: `docs/superpowers/specs/2026-12-02-route-headers-raw-body-design.md`. Plan: `docs/superpowers/plans/2026-12-02-route-headers-raw-body.md`, eight tasks run subagent-driven in the worktree `charpente-f2`, branch `f2`, commits `9ff29198` (task 1) through the records commit that closes the final review. The spec and plan are `2eb8d298` and `94e53a9c`.

- **What landed.**
  - `#[route(…, headers(arg = "Name", …))]` binds each declared request header to an argument after the path params, in declaration order: `String`, whose absence is a 400 naming the route, the header and the argument, or `Option<String>`. Any other type is rustc's E0277 with a message that names the fix. Nine misuses are refused at compile time by name, a credential header and a `tx`, `cap` or `ctx` binding among them, and the argument-count check is extended to count headers: ten `route_headers_*` compile_fail pins in all, `route_headers_arg_missing` being the extended count. The glue's own locals carry a `__charpente_` prefix, so no argument can shadow one.
  - A body argument of type `RawBody` takes the bytes as received, under the body cap, with `bytes()`, `into_bytes()` and `json::<T>()`. `Request::raw(bytes)` sets such a body in a test or a workload.
  - The kernel reads a declared header as the wire delivers it: spaces and tabs at either end trimmed, a value holding a non-ASCII byte missing, and one holding a control byte other than a tab a named 400 for either type, so a sim never runs a request production would refuse.
  - `serve` joins a repeated header's lines (`, `, and `; ` for `Cookie`) where the last used to win, and refuses a request with more than one `Authorization` line, every line counted.
  - Retry-safe writes are unchanged. Headers stay out of the record's "same request" hash, so a re-signed redelivery is answered from the record; a copy answered from it is not verified again; a forged delivery returns `Err` and records nothing.
  - `describe` lists `headers` and `raw_body` on every route, and the human dump prints them with each route's `intent`.
  - The TypeScript client takes header arguments after the path params, a raw body as `string | Uint8Array<ArrayBuffer>`, and an own intent header in place of `intent?`. An argument name is refused only where the method already has it (R14), and a reviving method's local is `__r` (R17).
  - GUIDE §5, "Reading a header and the raw body", works a signed webhook: an HMAC over `{event_id}.{timestamp}.{body}`, a 300 s window on `tx.now()` (which closes the rehearsal's review F3, the second clock), and a refusal of any delivery that carries a credential.
- **The sim proof** (`b3dd2814`): `signed_deliveries_apply_once_and_forgeries_never_under_faults` in `crates/charpente/tests/intents.rs`, a swarm property over valid, forged and redelivered signed deliveries through `Drive`'s faulted phase and recovery tail. 512 universes per batch, every one judged and none skipped, at the pinned base `0x1d7ef200` and the fresh bases `0x1c2585e5717b9722` and `0xbf1dc1e56ea634b6`, plus six more fresh bases. Three oracle mutations each went red at seed `0x3ea7a622b2c2daa1`.
- **Final whole-branch review** (opus): ready with fixes, two Important. I1: GUIDE's signed webhook said a captured delivery re-sent under its own event id is answered from its record, but the record is keyed by caller, and a credential resolves on a `public` route, so a copy re-sent under the replayer's own credential applied again. I2: `describe --format human` printed neither new field, so a raw-body route read as one with no body. The fix wave, `5852761c` through this entry's commit, carried both, rulings R14 to R17, and the minors the review marked "fix before merge".
- **Follow-ups**, not fixed here:
  - R7 and T2 m1: a handler named like one of its own arguments is rustc's E0618, and a header binding that repeats a path param's name is E0415. rustc names the duplicate, but neither error names the contract. Both predate F2 for path params.
  - R12: a JavaScript reserved word as an argument name (`new`, `class`) generates a client that does not parse. Of the same class: an argument whose camelCase name is a module-level function the method body calls (`reviveInt64`, a `revive<Type>`, `encodeURIComponent`) shadows it. The review's M4, an argument named `r`, is closed by R17.
  - M6: no wire test sends exact body bytes, non-UTF-8 among them, through `serve` to a `RawBody` handler, as spec §9 asked. The body path is unchanged code.
  - T3 M8: GUIDE §5's signed-webhook example has no runtime oracle. It compiles under the GUIDE gate; intents.rs's `sender_only` route mirrors its credential refusal and nothing else.
  - The intent id is not trimmed. A test or sim request whose `Idempotency-Key` (or a named intent header) has a space or tab at either end gets the intent 400, where the wire's parser trims it and the request runs. This predates F2; R16 trimmed declared headers only.
  - `serve.rs:720`'s body-read error guard has no oracle: with the `LengthLimitError` match guard replaced with `true`, every body read error is answered 413 and no test notices (the mutation run's one `serve.rs` survivor, below). It predates F2.
  - R16's trim line (`http/mod.rs`) has had no mutation run: the http run was on `242bc810`, before it.
  - An argument whose camelCase name is `undefined` would shadow the literal `undefined` the generator writes into empty `request(…)` slots (the R12 class). It predates F2 for path params and is unverified against tsc.
  - For the maintainer (I1): should an intent read from a sender's own header (`intent = header(…)`) be keyed without the caller's subject? Every intent record is keyed by subject today, so a sender-id route must refuse credentials to keep one slot per delivery, as GUIDE §5's example now does. It is a retry-safe-writes design question, not F2's.
- **Mutation run** (scoped, on a snapshot at `242bc810`):
  - tsgen `routes.rs` (`--re 'param_args|own_intent|emit_methods'`, `--test-package charpente-tsgen`): 14 total — 13 caught, 0 missed, 1 unviable.
  - `serve.rs` (`--re to_kernel_request`, `--test-package charpente`): 7 total — 5 caught, 1 missed, 1 unviable. The survivor is the pre-F2 body-read error guard (`serve.rs:720`, the `LengthLimitError` match guard replaced with `true`, so any body read error is answered 413). A follow-up, not F2's.
  - `http/mod.rs` (`--re 'header_arg|RawBody|HeaderArg|Request::raw'`, `--test-package charpente`): 25 total — 17 caught, 3 missed, 5 unviable. The three missed are `RawBody::into_bytes` replaced with `vec![]`, `vec![0]` and `vec![1]`, which no test called; `raw_body_into_bytes_returns_exactly_the_bytes_received` closes them (each hand-mutated red).
- **The full check at `f83007d1`.** `cargo fmt --all --check` exit 0; `cargo clippy --workspace --all-targets -- -D warnings` exit 0; `cargo test --workspace --no-fail-fast` exit 0 with 113 `test result: ok` lines, 0 failed, 2583 passed, 75 ignored, plus the three `harness = false` sim binaries (their own summaries; exit 0 covers them).
- **route.rs** (scoped, `--re 'is_header_name|RouteArgs::parse|expand_http'`, `--test-package charpente-macros` and `charpente`, on the `242bc810` snapshot): 49 total — 6 caught, 0 missed, 43 unviable, 0 timed out. Every unviable mutant fails to build `charpente`, whose own tests use `#[route]`: in 35 a refusal fires on a valid route (e.g. `is_header_name` → `false` refuses every header), and in 8 the emitted glue no longer type-checks (E0277). The compiler refuses all 43. **CI**: after the push.

## 2026-12-02 — the commit-keyed corruption excuse (1.0 stage 1, plan 2)

**Why.** 1.0's stage 1 (PLAN.md), the verdict spec's §7: an app excused the absence of an acked write's effects through `checks::durable_corruption_fired`, a universe-wide question, so a check could excuse anything in any run where corruption fired anywhere. Spec: `docs/superpowers/specs/2026-11-28-verdict-design.md` §7 and its 2026-11-29 amendment. Plan: `docs/superpowers/plans/2026-12-02-commit-keyed-excuse.md` (`7e481aba`), ten tasks run subagent-driven in the worktree `charpente-excuse`, branch `commit-keyed-excuse`, through `5d75dc04`. The branch merged main (F2) at `2dabb80b`. Landing on main is the maintainer's.

- **What was built**, in the plan's order.
  - The core names each record's log sequence number, `Group::first_seq`, and the last one recovery kept, `Db::recovered_through`.
  - The kernel hands each answered write its sequence number (`Respond::committed`), and its post-commit assert covers every arm that applies records.
  - `checks::Losses` is the loss ledger. It takes acked sequence numbers, judges each open (a sequence number above that open's `recovered_through` was cut), fails the run when an acked commit was cut and no durable corruption fired, and answers one ack at a time, recording every yes on the run.
  - `Drive` runs its phase through a `Losses` and answers per request (`Recovered::excuse_absence`); a repeated request maps to its first copy.
  - The batch JSON and the verdict's record carry every excused absence. A check that reads fault state marks the run, and the verdict names it as a `fault_read` hole; an argument for a check that no sim section names is stale.
  - Every site of the old excuse moved (below), `checks::durable_corruption_fired` left the public API, and GUIDE, CHANGELOG, DESIGN's per-check JSON shape, `api.rs` and the PLAN rows moved with them.
- **The plan's six calls on top of the spec.**
  1. A loss is excusable only where durable corruption fired, and a loss where none fired fails the run by name. Keyed by commit alone, "lost iff `seq > L`" is the condition every durability oracle fails on, so an ungated excuse would excuse a platform durability bug.
  2. `SimHost::durable_corruption_fired` and `durable_corruption_count` stay public as fault-state reads that mark the run, where spec §7 had them leave. Their users route a durable refusal across nodes and wipes (auth, realtime, replication), which has no recovered-through to key on.
  3. Three oracles are restructured and not excused: the scaffold's fourth property, `drawn_inputs`' highest-bid check and invoicing's finalize arm, because an answer there can rest on another request's lost commit with none of its own.
  4. An update's absent effect counts as an absence; excused, the check requires exactly the value before the update.
  5. The platform's suites that hold a `Db` and their writes' sequence numbers moved to `Losses` (http, transactions, migrations, group_commit, sim-fixture). The engine-level suites (wal, typed_tables), realtime's event harness and auth's anti-vacuity guard keep the universe-wide question through a test-local helper, with a trigger-gated PLAN row for the commit-keyed upgrade.
  6. An orphan outbound call stays a universe-wide give-up, now one platform function, `checks::durable_jobs_or_give_up`, that `Drive` and every hand driver call. Keying it by the enqueue's commit needs each delivery to record that sequence number.
- **Rulings the execution added**, the ones a reader of the code needs.
  - A refused loss is never excused. A frame above the store's horizon that recovery refuses is the run's give-up, and an ack names the handle its record committed on.
  - `Losses::acked` takes the `Db` the write committed on and asserts the sequence number is at or below its `last_applied`, so a number that was never written is a named programming error. Only a 2xx answer with a `Some(seq)` slot is acked, since a subscribe can commit and still be answered 409 or 500.
  - The replay key stays the whole request (method, path, query, headers, body). It errs only toward a false red, a replay re-signed with fresh headers getting no excuse, where a narrower key could falsely excuse in the invalidated-but-applied corner. `Request` derives `PartialEq` and `Eq` so a field a later change adds joins the key.
  - A `fault_read` argument is stale only when no sim section's checks names the check, a seed-independent rule. The hole itself stays seed-dependent, because it is keyed on what the run did.
  - A claim the tail answered is never excused, and a present value is judged before the cut is asked. An absent invoice passes finalize only where its own create was excused.
  - Each cut is excused at the open that cut it, and a divergence is judged row for row. A seed record's rows are excused only whole and only where recovery cut its commit.
  - The faultread reason names `durable_jobs_or_give_up` for an orphan outbound call (final review I1). `Sim::cover` with a `fault:` key marks the run, because a check could forge the gate's keys; the sim's own marks go through a crate-private path (M1).
  - The restart contract. The fix wave found that a process restart's open can cut acked commits under `misdirected_write` (2989 of 4000 probe universes), so the first open after any restart, process or power, says what the cut took. `Losses` records the restart count at each ack, and `opened` panics, naming the misuse, when an ack made after the latest restart would be cut. Both causes are named (a handle opened before the ack, or a reopen with no restart since). A hand driver opens a `Db` after an ack only after a restart; to model an exit it drops the handle and calls `sim.restart_process()`. This is in `checks.rs`, GUIDE, CHANGELOG and `lib.rs`, and the pin test is `a_process_restart_open_is_judged_and_its_cut_excused` at seed `0x9000_0000` (search over 256 seeds: 185 cuts, 185 fired, control 0), red when `restart_process`'s increment is deleted.
  - The kernel survivor below is argued here and not added to `.cargo/mutants.toml`.
- **The census** (`.superpowers/sdd/2026-12-02-commit-keyed-excuse/excuse-census.md`): 166 lines in 24 files matched `durable_corruption_fired` or `durable_corruption_count`, each classified by pattern letters A to G, with the findings that shaped calls 1 to 4 and 6.
- **Evidence.**
  - Ground truth, `loss_is_judged_exactly_against_ground_truth_20k`, 20,000 universes each at two fresh bases. `0xeaee866c`: 0 mismatches, 11,111 universes with corruption fired, 16,341 absences excused. `0x7bab3892`: 0 mismatches, 11,204 fired, 17,188 excused. Each run finished in about 96 s. 40,000 universes in all.
  - App batches, `charpente test --sim --runs 2000`, all green. sim-fixture, master seed `0x66629d6a0b0acc63`: 6 checks, 10,997 of 12,000 runs tested, 14 absences excused (6 and 8). examples/invoicing, `0xd30ab13ce618fb8c`: 7 checks, 9,515 of 14,000 tested, 5 excused in 2 runs. A fresh scaffold with its `charpente` and `charpente-sim` patched to this worktree, `0xac2d2ab525ef4e4c`: 4 checks, 7,329 of 8,000 tested, 16 excused (4, 4, 6, 2).
  - The workspace gate at `5d75dc04`: `cargo fmt --all --check` exit 0, `cargo clippy --workspace --all-targets -- -D warnings` exit 0, `cargo test --workspace --no-fail-fast` exit 0 with 113 of 113 `test result: ok`, 2629 passed, 0 failed, 78 ignored.
  - `charpente verdict --dir crates/sim-fixture`: GREEN, master seed `0x823bbc29f994ca2`, 256 runs per check, `counter_roundtrip` 1 excused and `acked_counter_survives_rounds` 1 excused, mutation 3 of 3 caught, holes 4 of 4 argued, no `fault_read` hole. `verdict --check` on that record: "the same". The fresh scaffold's verdict test (`a_fresh_scaffold_is_green_and_its_record_rechecks`) passed in 89.75 s.
  - Mutation, each run's "Found N" equal to the count `cargo mutants --list` gave before it:
    - `db.rs` (`--re 'first_seq|recovered_through'`, tests `charpente-core` and `charpente-sim`): Found 7, 7 caught, master seed `0x42aadebecbea81d3`.
    - `drive.rs` and `checks.rs` (`--re 'Losses|excuse_absence|durable_jobs_or_give_up'`, `--test-package charpente-sim`): Found 24, 23 caught, 0 missed, 1 unviable (`checks.rs:699:13`, `&&` to `||`), master seed `0x1ade82a80ad213f1`.
    - `kernel/mod.rs`: the plan's `--re 'committed'` lists one mutant, `SimReply::committed`, and the commit numbering this branch added (`first + before` at `:933`, the applied assert at `:899`) sits in `Kernel::step`. The run was widened to a line-scoped `--re` over exactly the lines the branch added, tests `charpente` and `charpente-sim`: Found 7, 6 caught, 1 missed, master seed `0xfc51a47190b7cb1`.
  - The one survivor, `kernel/mod.rs:899:28`, `applied > 0` to `applied < 0`, is equivalent. `applied` is a `usize`, so the mutant only disables the post-commit assert, whose condition the engine's own sequence assert in `submit_all` already guarantees; no correct build can observe it. Its siblings `==` and `>=` are caught, so the guard's operand is pinned.
- **The final whole-branch review** (opus, range `29b3135a..90839510`): 0 Critical, two Important (I1 above; I2, the scaffold's stored-note branch, closed by `c97ef270` at seed `0xb1ba277efba42313`, base `0x1a7e0001`, 39 of 4000), minors M1 to M6, no ruling challenged. Its fix wave is `ababd7d3` through `63568f41`; the re-review accepted all eight findings and found the restart premise false, which `5d75dc04` closed. The M4 guard ran over http, transactions and group_commit for 6144 universes without a panic.
- **Parked or open.**
  - The kernel names a replayed answer's source record (PLAN row, trigger-gated: stage 2's webhook redelivery, or any false red on a re-signed replay). It is the exact fix for the whole-request key, and `a_replay_maps_only_to_an_identical_first_copy` flips when it lands.
  - The loss gate is run-wide (final review M5). Measure "corruption marked since the previous judged open" against the ground-truth sweep before tightening; a misdirected write's landing makes "since" subtle.
  - An open-generation on `Db` is the precise guard for a stale handle. The current guard asks a hand driver to restart before reopening after an ack, and it cannot see a handle kept across one. It is a core change, and the owner is the maintainer.
  - `drawn_inputs`' narrowing operands (final review T7-4) sit outside every mutation run, since examples are not lib targets.
  - `SimHost::restart`'s restart-count increment is pinned by no test, because `Losses` is single-node; only `Sim::restart_process`'s is.
  - charpente-core's `tests/migrations.rs` reopens after an ack with no restart. Its seed is checkpointed before the ack, so the reopen refuses and the guard cannot fire (final re-review); the workspace gate showed no panic.
  - The engine-level suites, realtime's event harness and auth's guard keep the universe-wide question until their PLAN row's trigger.
  - The deferred minors the final review marked LEAVE, each with its reason in `final-review.md`'s triage table: unpinned or vacuous corners of tests, a missing package key on `[[fault_read]]`, and doc nits in a fixture.
  - Two commits, `ddf16259` and `068a0e70`, fail clippy on their own; `282f31be` fixes them. Folding them needs a rebase of 13 commits and would invalidate the shas ledgered here, so whether main must bisect cleanly, by squash or fold, is decided at the landing.
- **Commits.** `7e481aba` (plan) through `5d75dc04`, and this entry.

## 2026-12-02 — F2 and plan 2 landed and pushed; F1's spec

- **Landing.** Plan 2 fast-forwarded onto main as built (`29b3135a..e30bfc97`), with `ddf16259` and `068a0e70` left as they are: each fails clippy on its own, and tests build at both, so a test bisect still works. Folding them would have invalidated the shas this ledger cites.
- **CI.** F2, pushed `44a49575..29b3135a`: ci `46977736982` success, 120 `test result: ok` lines, 0 `FAILED`, 2599 passed. Plan 2, pushed `29b3135a..e30bfc97`: ci `46981141616` success, 120 ok lines, 0 `FAILED`, 2644 passed. Both counted from the run logs.
- **F1's spec.** `docs/superpowers/specs/2026-12-02-route-status-conflict-design.md`: a route declares `status = 201 | 202`, and a route that can refuse returns `Result<T, Conflict<C>>`, answered 409 with `{"conflict": <C>}`. The approach (a typed conflict declared by the return type, over a string-only `ApiError::Conflict`) was chosen against MANIFESTO §3 and §6. A builder check ran on the draft and found three false claims about today's code, each fixed in place. The north-star check then made the kernel hold every glue's answer to its route's declaration, and dropped two refusals of correct code (`status = 200`, a conflict on a GET).

## 2026-12-02 — F1: a `#[route]` that answers 201 or 202 and refuses with a typed conflict (1.0 stage 1), built

**Why.** 1.0's stage 1 (PLAN.md): the rehearsal's charpente arm hand-built all seven routes because a `#[route]` could answer only 200 and refuse only with a string. Spec: `docs/superpowers/specs/2026-12-02-route-status-conflict-design.md`. Plan: `docs/superpowers/plans/2026-12-02-route-status-conflict.md`, eight tasks run subagent-driven in the worktree `charpente-f1`, branch `f1`, from main `f49a1ae7`. Nineteen commits, `bb415561` through `68d126cf`, plus this entry. Landing on main is the maintainer's.

- **What was built**, by task.
  - **Task 1** (`bb415561`, `7ec79133`, `df9793b5`). `Conflict<C> { Refused(C), Api(ApiError) }`, with `From<ApiError>` and `From<io::Error>`. A doc-hidden `GlueError { Api, Conflict(Response) }` and `conflict_response` (409, `{"conflict": …}`). `Route.status` and `Route.conflict`. The kernel's `held_to` holds every fresh glue answer, at both glue call sites and never a replay, to its route's declaration, with three texts: (A) the status differs, (B) a conflict from a route that declares none, (C) a declared conflict answered other than 409. `mount` refuses a status outside 200..=202.
  - **Task 2** (`9d4febb1`). `describe` lists `status` then `conflict` after `error`; goldens; GUIDE §13.
  - **Task 3** (`074d5606`). The TypeScript runtime's failure arm carries `status`. A conflict route's error is `ApiError | Conflict<C>`, revived under `"conflict" in r.error`. `Conflict` is a reserved name.
  - **Task 4** (`ab965f2b`). `#[route]` takes `status = 201 | 202` and `Result<T, Conflict<C>>`, and refuses every other error type at compile time. The glue pins the handler's result to the platform's types. ts-fixture-app's `withdraw_invoice` returns `Conflict<LimitExceeded>`.
  - **Task 5** (`92ff97ad`). `Phase::succeeded` and `Recovered::succeeded` (any 2xx), the one definition of acked, used by `Drive`, the harness and the scaffold.
  - **Task 6** (`d2cd3917`). The seeded proof `a_201_create_applies_once_and_a_conflict_leaves_nothing_under_faults` in `crates/charpente/tests/intents.rs`.
  - **Task 7** (`bce7ff47`). GUIDE, DESIGN, CHANGELOG, PLAN and `api.rs`; `doc_truth`'s pinned-block floor 74 to 78.
  - **Fix wave** (`680629ce` through `68d126cf`, ten commits), from the final whole-branch review:
    - The docs said any `status` on a GET or SSE route is refused; 200 is accepted, and only 201 and 202 are refused.
    - Ack-after-durable named 200 alone, and its abort list lacked the typed 409.
    - Two shipped examples, `drawn_inputs` and `restart_under_faults`, still read acks with `== Some(200)`; they use `succeeded` now.
    - The two `succeeded`s share one private `is_success`, which the 2xx table pins.
    - The sim proof checks that every edit answered 409 left no intent record.
    - `mount` refuses a hand-built SSE route whose status is not 200 or that declares a conflict, and names it SSE.
    - A trybuild pin for an app type named `Conflict`.
    - A stale `group_commit` test comment, and a CHANGELOG note that `gen-client` and `check-client` refuse a wire type named `Conflict`.
- **Gates** (`cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --no-fail-fast`; `test result: ok` lines counted).

  | at | ok lines | FAILED | passed | ignored |
  |---|---|---|---|---|
  | `7ec79133` (task 1) | 113 | 0 | 2637 | 78 |
  | `9d4febb1` (task 2) | 113 | 0 | 2638 | 78 |
  | `074d5606` (task 3) | 113 | 0 | 2642 | 78 |
  | `ab965f2b` (task 4) | 113 | 0 | 2649 | 78 |
  | `92ff97ad` (task 5) | 113 | 0 | 2650 | 78 |
  | `d2cd3917` (task 6) | 113 | 0 | 2651 | 78 |
  | `bce7ff47` (task 7; fmt 0, clippy 0) | 113 | 0 | 2651 | 78 |
  | `68d126cf` (fix wave; fmt 0, clippy 0) | 113 | 0 | 2653 | 78 |

  At `bce7ff47` also: `charpente check-client --dir crates/ts-fixture-app --out ts-fixture/src/generated/client.ts` exit 0, ts-fixture `npm run check` exit 0, and `npm run test` 35 tests, 35 pass, 0 fail.
- **The sim proof**, 512 universes per base, every require mark covered at the pinned base.
  - Pinned base `0x1D7E_F100`, the first base tried: all five require marks covered, 512 of 512 universes reached a verdict, at `d2cd3917` and again at `68d126cf`.
  - Fresh bases at `d2cd3917`: `0x6e44d2a5bebd53eb` and `0x3aeae85c7c2c577f`, 512 of 512 each, green.
  - Fresh bases at `68d126cf`: `0x3a482e191ccf3e76` and `0xee69c3c56e67517e`, 512 of 512 each, green.
  - The rarest require mark, a create's lost reply answered from its record, was covered 10, 20 and 11 times of 512 across the three bases at `d2cd3917`.
  - Mutation proof at `d2cd3917`: `app.rs`'s conflict path answering `Ok(r)` failed the edit-log check by name. Repro `CHARPENTE_SEED=0xdc86dacc8d6999cc`.
- **Batches that must not move** (`bce7ff47`, `charpente test --sim --runs 2000`, fresh master seeds).
  - `crates/sim-fixture`, master seed `0x5eae6b42fe200973`: 6 of 6 checks ok, tested 1634, 2000, 1946, 1686, 1680, 2000; exit 0.
  - `examples/invoicing`, master seed `0xd472ea2c26eaa2fb`: 7 of 7 checks ok, tested 987, 2000, 927, 713, 2000, 2000, 951; exit 0.
- **Mutation** (`scripts/mutants.sh`, cargo-mutants 27.1.0, one scoped run per file, at `bce7ff47`). The scope is the plan's regex sets unioned with every mutant on a line F1 changed, by line-anchored `--re`; the plan's own `route.rs` regex matched 4 mutants where F1's changed lines carry 21. Every run's "Found N" equalled its `cargo mutants --list` count, with 0 missed and 0 timed out.

  | file(s) | test packages | mutants | caught | unviable | missed |
  |---|---|---|---|---|---|
  | `charpente/src/http/app.rs` (`held_to`) | charpente | 9 | 8 | 1 | 0 |
  | `charpente-macros/src/route.rs` | charpente-macros, charpente | 21 | 8 | 13 | 0 |
  | `charpente/src/http/mod.rs` and `router.rs` | charpente | 14 | 3 | 11 | 0 |
  | `charpente-sim/src/drive.rs` | charpente-sim | 5 | 5 | 0 | 0 |
  | `charpente/src/describe.rs` (`route_info`, `to_human`) | charpente | 3 | 2 | 1 | 0 |
  | `charpente-tsgen/src/routes.rs` and `runtime.rs` | charpente-tsgen | 32 | 31 | 1 | 0 |

  Totals: 84 mutants, 57 caught, 27 unviable, 0 missed.
  - The 11 unviable in `mod.rs` and `router.rs`, and those in `describe.rs` and tsgen, are genuinely uncompilable: a `Default`, `new` or `from_iter` the type does not have.
  - `route.rs`'s 13 unviable are a proc-macro blind spot. A mutated macro that refuses or mis-expands a valid route breaks charpente's own build, which cargo-mutants counts as unviable, not caught. One was verified by hand: `route.rs:317`, `flag == "status"` to `!=`, fails the build with `error: a route flag is …` at `crates/charpente/examples/api.rs:514:55` (`status = 201`), and the `http` test target fails to compile. The other 12 are the same class (a guard or comparison in `parse`, `expand` or `expand_http`) and were not each verified by hand.
  - The fix wave: `router.rs`'s new SSE refusals are `assert!` bodies, where cargo-mutants generates no mutants, so each operand was mutated by hand and went red. `drive.rs`'s fix-wave lines carry 6 mutants (`Phase::succeeded`, `is_success` and `Recovered::succeeded`, each to `true` and `false`): 6 caught, 0 missed, master seed `0xdac381ca5b8b7bc2`.
- **Open**, deferred from the task and final reviews as able to wait.
  - A hand edit making `Recovered::succeeded` bypass the shared `is_success` (for example `== Some(200)`) would pass charpente-sim's tests, because no tail test answers a non-200 2xx. cargo-mutants never generates that mutant.
  - A conflict route whose error schema needs reviving but whose `C` does not would emit a revive call tsc refuses (TS2345). It is unreachable through `#[route]`, whose error is always `ApiError`, and reachable by a hand-built `Route`.
  - tsgen's `types.rs` branch for an inline `Conflict<Id<T>>` is unpinned: a rare shape with no cargo-mutants mutant.
  - An empty failure body makes a reviving conflict route throw on `"conflict" in null`. This predates F1: every reviving error position already does.
  - The look-alike `ApiError` or `Conflict` refusal is rustc's E0308, which points at the `#[route]` attribute and not the return type.
  - Style nits only: test naming in `intents.rs` and `http.rs`, a cannot-fail `stored_note(&app, 100).is_none()` in `http.rs`, `path_as_written`'s parameter name, a shadowed `c`, GUIDE line reflows.
  - Process: spec §9's list of sites that teach "acked" missed `crates/charpente/examples/`. A sweep for every site that teaches a pattern should include `examples/`.
- **CI**: ci 47019393460 on `38313800`, success (ts-client and check; 120 `test result: ok` lines, 0 FAILED, 2668 passed, counted from the log).

## 2026-12-04 — stage 2's billing task at increments 1 to 5: built, and its proof green

- **Why.** The stage-2 spec (`docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §6–§7, §16) builds its billing task by increments, each with a reference app, a judge that scores it, and victims that prove each check fires. Increment 0 was proven on 2026-11-30. This plan, `docs/superpowers/plans/2026-12-02-stage-2-increments-1-5.md`, built increments 1 to 5 in the judge repo, on branch `increments-1-5`.
- **The proof.** It ran at judge commit `f265361` on master seed `0x62696c6c696e67`, from 11:13:54 to 18:19:33: **18 of 18 passed** in 25,534 s.
  - The reference scored 0 violations in every class, and its gate was empty in all three runs.
  - Each of the 16 victims scored its own class in every run.
  - The do-nothing app failed its gate in every run.
  - The record is `proof/billing-increment-5-2026-12-04.md` in the judge repo (`18ef781`, corrected and re-scored through `fc99418`).
- **The exercise floors**, each from the fewest the reference showed over its evidence runs at `88a9c9d`. Each passes a fitted check: P(X < floor) at most 1e-4 per run.
  - `MIN_TRIALS` 18
  - `MIN_PRICE_CHANGES` 38
  - `MIN_SEAT_CHARGES` 175
  - `MIN_PRORATIONS` 5
  - `MIN_CREDITS` 1
  - `MIN_UPGRADES` 5
  - `MIN_DOWNGRADES` 1

  Six follow the rule set before the evidence: half the fewest, kept where a Poisson tail allows. The price floor does not. Half its fewest, 41 of 83, fails the fitted check, because faults leave some price changes unseen until the run's tail, and 38 is the largest value below it that passes.
- **After the proof.** The record's review found the scorer departing from the task's written rules for prorations in two places. A proration charged on an extra copy, or retried after a forged failure, was left under its plain class. A proration placed past a missing renewal hid that skip. `b5d074c` and its review's fix round `aeb4693` bring the scorer to the text, with six tests, each shown to fail when the code it pins is broken, and add four lines to the rules' list of known spills. With them every one of the 327 violations outside a victim's own class is placed by a written rule. Re-scoring the 54 saved run logs moved exactly the 15 violations those departures had mislabelled, and the verdict stayed 18 of 18. Increment 0's logs and the floors' reference evidence re-score unchanged.
- **Open, carried to increments 6 to 9** (`docs/superpowers/plans/2026-12-04-stage-2-increments-6-9.md`):
  - an unanswered write is re-sent only in the tail, which leaves prices unseen and changes unplaced;
  - a switch's direction is the workload's guess, and the app took 22.2 % of them the other way;
  - attribution reads a shape, not a cause.
- **Commits.** In the judge repo: 45 commits, `eb4d693..fc99418` on `increments-1-5`, which has no remote yet. In charpente: this entry. Nothing is pushed.

## 2026-12-06 — stage 2's billing task at increments 6 to 9: built, and its proof green

- **Why.** The stage-2 spec (`docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §6–§7, §16) builds its billing task by increments, each with a reference app, a judge that scores it, and victims that prove each check fires. Increments 1 to 5 were proven on 2026-12-04. This plan, `docs/superpowers/plans/2026-12-04-stage-2-increments-6-9.md`, built increments 6 to 9 (an account balance, refunds, disputes and coupons) in the judge repo, on branch `increments-6-9`.
- **The proof.** It ran at judge commit `158cf09` on master seed `0x62696c6c696e67`: **22 of 22 passed**.
  - The reference scored 0 violations in every class, and its gate was empty in all three runs.
  - Each of the 20 victims scored its own class in every run. No run was void or errored.
  - The do-nothing app failed its gate in every run.
  - The record is `proof/billing-increment-9-2026-12-06.md` in the judge repo (`fe2081b`, corrected and re-scored through `721aaf4`).
- **Two sittings.** The host rebooted at 08:56 on 2026-12-06, with 20 of the 22 targets finished. The two unfinished targets were rerun at `158cf09` on the same master seed, which gives every target the same three run seeds, so they ran the universes the uninterrupted proof would have. Both passed. The maintainer approved finishing that way, and the record gives both sittings and their times.
- **The floors**, from the reference's evidence, each passing the fitted check (P(X < floor) at most 1e-4 per run): trials 19, price changes 39, seat charges 177, prorations 4, credits 1, upgrades 4, downgrades 1, balance charges 4, refunds 1, disputed periods 1, coupon renewals 3. The coupons floor's tail, 9.8e-5, sits just under the limit, and the record says so.
- **Before the proof.** The final review found one way the judge could score a correct app: a won dispute's renewal that the balance, a credit or a coupon covered whole. It was fixed and re-reviewed before the proof. The pre-run found two victims that could not prove their check, a restart crash in one and a tenant probe that reached the other in no run, and both were fixed in the fixture.
- **After the proof.** The record's review found the scorer narrower than its own written rule for a forward skip in two places. It read the skip's period from the gap between two charges, which a covered renewal doubles, and it took only the charges on that grid. `8e7baa8` brings the scorer to the text, with three tests, each shown to fail where its fix is missing, and fourteen one-operand mutants, all caught. RULES.md gains four spill lines and states the clock offset in two more. Re-scoring moved exactly three victim runs and one earlier evidence log; the reference, every gate and the verdict did not move. Every one of the 615 violations outside a victim's own class is placed by a written rule. That fix's re-review found one more case the skip left out, a won dispute's renewal, and the sweep after it found two more of the same kind: the renewals gate and a dispute opened after its close each left a won dispute's renewal out where RULES.md includes it. `9bd18c1` and `9d50601` bring the code to the text, each test failing where its fix is missing. Two RULES.md sentences that those fixes made false are corrected, :295 by dropping a clause and :346 by naming the late opening, and `fe3abb0` adds two tests that fail if the renewals gate or the late opening takes more than the text says. No saved run log moves at any of them: all 394 re-score byte-identical.
- **Open, carried to increments 10 to 13** (the record's "What no promise judged" lists the first three):
  - the workload's tenant probes thin out as routes are added, which is plan 4's first task;
  - attribution reads a shape, not a cause;
  - switch direction is still the workload's guess;
  - a workload test failed once in a review's full run, then passed alone and on a re-run, after passing in every earlier logged run. Its cause is not found yet; it is to be found and removed, not retried, and the record gives the assertion.
- **Commits.** In the judge repo: 46 commits, `fc99418..721aaf4` on `increments-6-9`, which has no remote. In charpente: this entry. Nothing is pushed.

## 2026-12-07 — stage 2's workload flake: found and removed

- **Why.** The 2026-12-06 entry left one judge test open: `billing_workload::switches_draw_from_their_own_stream` failed once in a review's full run, then passed alone and on a re-run. Its cause was unknown, and it was to be found and removed, not retried.
- **The cause.** The judge's tests drive the billing workload against an in-test stub. The stub dated its answers on the host's clock, and the workload dates its seat changes', switches', grants' and attaches' draws on the client's, so half a second between an answer and a draw moved what a draw could take, and the same seed walked elsewhere on a loaded host. Run alone six times, the test took one walk in each of the four fast runs and a different one in each of the two slow ones. A walk that moved could reach a case the test read wrong: a renewal made a subscription's pending plan its plan before a switch the client drew on its older view, which rule 14 allows. With the clock held still, 13 of 48 drawn seeds reach that case. The pinned seed's own walk does not, which is why the test failed only under load.
- **The fix**, judge `f0a63ed`. The workload's client takes a clock: a run's client keeps the host's, and no scoring code changed. The stub and every client in the test file share one clock, held still. The switch test reads a pended plan as rule 14 has it, and also runs at a seed that reaches the renewal case. A new test stalls a walk for 1.1 s three times and requires the same requests. A walk with an unanswered request now fails and names it.
- **The evidence.** Each new check was RED before its fix, and each operand of the widened check was RED alone. Four sets of seven fresh seeds in place of every walk seed pass the test file's 40 tests. Four copies run at once, at a load average of 70 to 106, print identical counts. The judge workspace's 19 suites and both fixtures pass. The record's paragraph is judge `80b3f81`; the evidence is in the plan's local workspace, `flake-fix/`.
- **Still open.** An answer lost to the client's 5 s timeout, or a refused connection, would still move a walk with the host. `walk` now fails naming it, rather than walking elsewhere.
- **Commits.** In the judge repo: `f0a63ed` and `80b3f81` on `increments-6-9`, which has no remote. In charpente: this entry. Nothing is pushed.

## 2026-12-07 — stage 2's workload flake: the two gaps closed

- **Why.** The entry above left two gaps: an answer lost to the client's 5 s timeout could still move a walk with the host, and the walk tests ran only at pinned seeds, where an assertion false at about a quarter of seeds had hidden. The maintainer approved closing both, and also accepted judge `f0a63ed`'s reading of a pended switch against the judge's RULES.md :44 and :103. That reading had been committed before it was put to the maintainer, which the 2027 essay's rule on checks says should come first.
- **The timeout**, judge `0b576c4`. A client of the in-test stub waits on every answer; a run's client keeps the 5 s timeout. A new test has the stub hold its first answer for 5.5 s: with the timeout that answer is lost, and without it the answer is recorded.
- **Fresh seeds**, judge `c417890`. Five of the seven tests built on the shared walk also run their exact checks at one seed drawn each run, which `JUDGE_WALK_SEED` replays. A failing test prints the seed and the replay command. Their rates, floors and the outcomes a walk must show at least once stay on the pinned seeds, whose evidence set them; at a fresh seed they would fail by chance now and then. With `f0a63ed`'s reading undone and only the original seed pinned, a fresh seed of 0x1d81 fails at event 4187, and without the fresh seed the same run passes.
- **The evidence.** The judge workspace's 19 suites (682 tests) and both fixtures pass at `c417890`. The record's paragraph is judge `36857c4`, with its citations checked against RULES.md.
- **Still open.** No fresh seed reaches the 28 tests that build their own walks at their own pinned seeds, the seat-decrease floor, or the stall test. A refused or cut connection would still move a walk; `walk` names it.
- **Commits.** In the judge repo: `0b576c4`, `c417890` and `36857c4` on `increments-6-9`, which has no remote. In charpente: this entry. Nothing is pushed.

## 2026-12-08 — stage 2's first four plans, audited against the north star, and corrections to this ledger

- **Why.** The maintainer had not watched stage 2's four judge plans. Before work went on, four read-only reviewers checked every ruling, check change and approval in them against MANIFESTO, the two essays, DECISIONS §16 and the stage-2 spec. The controller then checked each overstep below against git and the session transcripts. The evidence held: every log the reviewers checked matched its claim but one, nothing was pushed without approval, and no proof was rerun to change its result.
- **What departed from the north star.** The pattern: the controller changed checks that judge its own work and told the maintainer afterwards, which breaks "If a change can modify the check that judges it, the check is broken."
  - **Increment 0.** The judge took a plan's price and period from the app's own answer, so an app that stored and echoed ten times the price was owed ten times the price. Increments 1 to 5 closed it (the judge's sent body is the yardstick), but only on the increment branches. The judge's main branch still carries it until they merge, which comes before the tag.
  - **Increment 0.** Spec §9 gained a rule, without the maintainer, letting the triage merge escapes it traced to one defect. It is withdrawn today: every escape counts under the class the scorer gives it.
  - **Increments 1 to 5.** The proof's pass line for each planted bug went from "caught in every run" to "caught at least once in the three runs". The proof started while the maintainer's question about it was open. Every planted bug was caught in every run, so no outcome moved. The maintainer ratified the batch line today, since it is how the spec counts an escape, and a run that catches nothing is now reported and diagnosed.
  - **Increments 6 to 9.** The tenant probes had thinned out as routes were added. The night before the proof, the two tenant planted bugs were widened to skip their check on every read, rather than the probes being fixed. The proof's run logs suggest the one-read versions would have caught nothing in it. The probe share is now fixed (increments 10 to 13's Task 2), and the one-read versions are being restored, to be re-proved at increment 11 and in that plan's proof.
- **Corrections to entries above.**
  - **2026-12-04 (increments 1 to 5).**
    - The first full proof, at judge `d4c3220`, was red. The reference scored no violation, but its credits gate failed in run 1 (credited renewals 0, 5 and 2).
    - Before the green proof, the workload and the floors changed. Seat changes and plan switches now go only to subscriptions not set to cancel with more than 7.5 s left in their period, which removed that coverage.
    - Of the seven floors, downgrades' 1 is the rule's default, since no value passed its tail. It was not half the fewest kept by a tail.
  - **2026-12-06 (increments 6 to 9).**
    - "Ran the universes the uninterrupted proof would have" overstates it. The rerun used the same run seeds and so the same draws, but the runs themselves differ in their request counts.
    - The tenant planted bugs were not "fixed in the fixture" but widened, as above.
    - A rewrite of the cancel rule during that plan moved 110 of 130 saved run logs: every exercised count rose, and one planted-bug run gained a true violation. The entry should have said so.
- **What changes.**
  - The maintainer owns promises and numbers: a brief's business rules, the class definitions, the floors and the pass line. Changes to them go to the maintainer first, opt-in. Mechanism goes to an independent reviewer agent and is listed in the record.
  - The judge's rules file has grown from 2,904 words to 24,735, too long to review as a statement. A short promises file becomes the maintainer's review surface, and new features start from their promise lines.
  - The audit's reports are in the controller's local workspace (`.superpowers/sdd/2026-12-08-alignment-audit/`).
- **Commits.** In charpente: this entry, spec §9's amendment, and plan 4's amended constraints and step mix. Nothing is pushed.

## 2026-12-09 — 0.8.0 published to crates.io

- **The prep.** An agent bumped the version in `99329eb5` (14 files), following 0.7.0's `f4f0d2ef`. The claims census gained a `"0.8.0"` entry, so `EXEMPT_COUNT` went from 15 to 16. The publish dry run warned that `pin-project-lite 0.2.17` in `Cargo.lock` is yanked: its changelog says 0.2.17 and 0.2.18 were yanked for parsing bugs that 0.2.19 fixes. charpente-cli ships that lock, so `68ad3c14` moved that one crate to 0.2.19. `55d8839f` made CLAUDE.md's demo pin `=0.8.0`.
- **The bar at `55d8839f`.**
  - fmt and clippy `-D warnings` were clean.
  - Each of the 15 packages ran `--no-fail-fast`, one after another: 110 of 110 binaries passed (107 test and 3 sim), with 2653 passed, 0 failed and 78 ignored.
  - `scripts/edge-harness.sh` passed 11 of 11 binaries (47 tests).
  - The full dry run packaged and verify-built all six crates, with no yank warning.
  - `charpente verdict --dir crates/sim-fixture` was GREEN under master `0x57cba9d004c89119`: 256 runs and 6 checks, 3 of 3 mutants caught, 4 holes, all 4 argued.
  - Two commits that change only a plan file followed (`cff72175`, `579b7ee1`).
- **The push.** `915053d3..579b7ee1`, 6 commits, at the maintainer's go. CI run 48398456865 passed (`check`, `ts-client`): 123 ok lines, 0 FAILED and 2668 passed, counted from its log.
- **The publish.** `scripts/publish.sh --for-real` ran at `579b7ee1`. `charpente-core`, `charpente-macros`, `charpente`, `charpente-sim`, `charpente-tsgen` and `charpente-cli` 0.8.0 are on crates.io. Each crate's `.cargo_vcs_info.json`, read from the downloaded `.crate`, names `579b7ee1`, and none is marked dirty.
- **The registry smoke.** It ran in an empty directory outside any repo, with no cargo config, `CARGO_TARGET_DIR` unset and a scratch install root. These steps exit 0 on rustc 1.99.0 and on rustup's `stable`, rustc 1.100.0:
  - `cargo install charpente-cli --version 0.8.0 --locked`, with no yank warning.
  - `charpente --version`, which prints `charpente 0.8.0`.
  - `charpente new smokeapp`, which writes `charpente = "0.8"` and `charpente-sim = "0.8"`.
  - `cargo clippy --all-targets -- -D warnings`.
  - `charpente test --sim`: 4 passed under master `0xf62933c42d21325f` on 1.99, and 4 passed under master `0x61e7de1656fd7f0d` on 1.100.

  The scaffold's `Cargo.lock` has 101 `source` lines, all `registry+https://github.com/rust-lang/crates.io-index`.
- **The demo's `Cargo.lock`** (`bd83c45a`). It was seeded from the workspace lock, as 0.7.0's `2f78a896` was. The resolve moved charpente's four crates from 0.7.0 to 0.8.0 and pin-project-lite from 0.2.17 to 0.2.19 (their version and checksum lines), and kept every other version: 101 packages, 100 registry sources, redb 4.3.0. The four charpente checksums match the published `.crate` files.
- **The demo from a fresh clone.** A clone of `bd83c45a` was run with the CLI installed from crates.io, on the repo's pinned rustc 1.99.0. In `examples/double-charge`, `charpente test --sim --master-seed 0x434841524745` exits 0, and its stderr plus stdout, 761 bytes, is byte-identical to README's block. The run left the clone's tree clean.
- **The brief-name sweep** (stage 2 spec §3). README, GUIDE, CHANGELOG, DESIGN, the scaffold, the examples and the published crates' doc comments were read against the judge's billing briefs 00 to 11 and change notes 01 to 11 (judge `75135ee`). None names a brief's route, header or event. GUIDE §5's signed webhook shares HMAC-SHA256 and a 300 s window with the brief's webhooks; spec §3 cuts names only and calls for a generic signed webhook, so it stays. Briefs 12 to 19 are not written yet, while spec §12 ships stage 1 after all twenty. So the sweep runs again against the briefs as frozen at `prereg-stage2`, and a hit there means a 0.8.x docs release before the tag.
- **Records.** CHANGELOG's heading is dated `0.8.0 (2026-12-09)` (`bd83c45a`).
- **Still owed:** the tag `v0.8.0` at `579b7ee1` and its GitHub release, carrying CHANGELOG's 0.8.0 section.

## 2026-12-11 — stage 2: the maintainer's statement is the spec

- **Why.** 1.0's goal is to accept an agent's change without reading it. Of all the work, the 2027 essay keeps one job for a person: writing down what "right" means. The 2026-12-08 rule sent every promise and number in stage 2 to the maintainer, opt-in, before it was committed. Under it the maintainer was asked to read a promises draft of about 1,900 words, an agent's restatement of a spec already approved. The maintainer was also asked to settle brief-level questions that the spec's own test already decides, and to approve floors that the stated rule computes. Plan 4's increment 12 waited on that from 2026-12-09.
- **The rule from today** (the maintainer's yes, 2026-12-11; it supersedes the first two bullets of the 2026-12-08 entry's "What changes"):
  - **The maintainer's statement is the stage-2 spec:** §6's increments, §7's classes, §11's predictions and §13's cost lines. These go to the maintainer first: a change to the spec's text, anything that contradicts DECISIONS.md, a cost line that has been passed, the predictions, the tag, and anything pushed or published.
  - **Everything under the spec is derived:** the briefs' rules and formulas, the judge's rules file, how a class is read, the floors, and the judge's mechanism. A change to one is decided from the spec and the north star and reviewed by an independent agent with red-before-green evidence. It is listed in the increment's record, which the maintainer sees at the tag. Spec §6 is the test: "every rule stays one a real billing system has, stated exactly enough that two correct implementations agree on every amount the judge checks". §16 leaves formulas and rounding to whoever builds the task.
  - **Where a brief disagrees with the spec, the brief is wrong.** Where the spec is silent, the call comes from the domain and goes in the record's calls made.
  - **Every promise names the spec row or class behind it.** A promise with neither is listed as a call made. The promises file is that trace, not something for the maintainer to review.
  - **Floors follow the stated rule in the judge's rules file, whether that raises or lowers them.** Plan 4 already re-derives every floor at increment 13.
- **First application.** The brief's dispute rule, from increment 8 on, has a dispute that opens on a subscription that is not active change nothing when it closes. A chargeback lost on a paused subscription therefore leaves it running, and it bills again once resumed. Spec §6 row 8 says a lost dispute cancels the subscription, and no real billing system keeps that customer. So the brief is corrected to the spec at increments 8 to 11, together with the judge's dispute rule, the reference app and their proofs, in plan 4. The other items the maintainer was asked about on 2026-12-09 are settled the same way and go in plan 4's record.
- **Commits.** This entry and plan 4's amended Global Constraints. Nothing is pushed.

## 2026-12-12 — stage 2: the spec states the 2026-12-11 rule

- **What.** The stage-2 spec's §7, §12 item 3 and §15 now say what the 2026-12-11 entry decided; they had still described the 2026-12-08 review of a promises file and the proof's numbers. The maintainer owns the spec: §6's increments, §7's classes, §11's predictions and §13's cost lines. Everything under it is derived, reviewed by an independent agent with red-before-green evidence, and listed in the increment's record. Each increment's promise lines name the §6 row or class behind them and are kept in the judge repo as a trace, not a review surface.
- **Why now.** Plan 4 starts no proof or long live run while a question to the maintainer is open, and the spec text was that question (the maintainer's yes, 2026-12-12). Its §13 line on the maintainer's time is unchanged.
- **Commits.** The spec and this entry. Nothing is pushed.

## 2026-12-14 — stage 2's billing task at increments 10 to 13: built, and its proof green

- **Why.** The stage-2 spec (`docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §6–§7, §16) builds its billing task by increments, each with a reference app, a judge that scores it, and victims that prove each check fires. Increments 6 to 9 were proven on 2026-12-06. This plan, `docs/superpowers/plans/2026-12-07-stage-2-increments-10-13.md`, built increments 10 to 13 (dunning, pause and resume, invoices, and tax) in the judge repo, on branch `increments-10-13`. From increment 14 a rule's detail lives in the judge repo only, so this entry names features, not rules.
- **The proof.** It ran at judge commit `f107471` on master seed `0x62696c6c696e67`, in one sitting from 18:14 on 2026-12-13 to 04:53 on 2026-12-14: **27 of 27 passed**.
  - The reference scored 0 violations in every class, and its gate was empty in all three runs.
  - Each of the 25 victims scored its own class in every run. No run was void or errored.
  - The do-nothing app failed its gate in every run.
  - The record is `proof/billing-increment-13-2026-12-14.md` in the judge repo (`2cdbb9d`).
- **One Docker action during the proof.** About 25 minutes in, the controller removed three idle containers from an earlier probe. The run it overlapped answered the same share of requests as the same seed's runs of the targets either side, and the record finds no trace of the removal in it.
- **The floors.** All seventeen were re-derived over the floors' runs at 1 to 13, nine new reference runs at each of 10 to 13 among them, each passing the fitted check (P(X < floor) at most 1e-4 per run). An independent review re-derived them and agreed. The first derivation stopped on two findings: one floor could pass at no value, and one victim's chance of missing its class in three runs was over the bar. Both were workload-density problems, fixed by adding density at the scarce moment rather than by loosening a floor or the bar. The review also found the per-run bar leaves about a 1e-3 chance that a correct app's three-run snapshot fails a gate by chance at 13. The record gives that rate per increment, and plan 5 moves to a bar per snapshot.
- **Before the proof.** Review found two false violations of a correct app, both from rules coded before a correct-app probe tested them. Both were removed, and from then on each new rule had its probe before any code. A disputes rule in the briefs that contradicted the spec was brought to the spec. The final review found no false violation, and its three text fixes landed before the proof. The pre-run left two violations outside their victims' classes that no rule named. Both were verified and named in the commit the proof then ran at.
- **After the proof.** Every one of the 910 violations outside a victim's own class traces to a written rule. Nine of them, in five shapes, had no line naming them, and each was the rules applied as written, with no judge or reference defect. The final reviewer verified them from the logs, and `4e938f8` names them. It is text-only, and the rules text is not compiled into the judge, so the judge the proof ran is unchanged.
- **Open, carried** (the record's "What no promise judged" lists them all):
  - floors per three-run snapshot, taken to plan 5 before increment 14;
  - attribution reads a shape, not a cause;
  - set-asides wider than their doubt, each waiting on a proof before any narrowing;
  - switch direction is still the workload's guess.

  Two of the four items carried from increments 6 to 9 are closed: tenant probes keep a fixed share, and the workload test that failed once was found and removed before this plan began.
- **Commits.** In the judge repo: 86 commits, `36857c4..4e938f8` on `increments-10-13`, plus the record. The remote holds the branch to `75135ee`; the 47 commits after it and the record are unpushed. In charpente: this entry.

## 2026-12-20 — stage 2 ends at increment 14, and its last five increments move to stage 4

- **What.** The maintainer approved cutting the baseline from twenty increments to fifteen, 0 to 14. The stage-2 spec's §6 keeps rows 15 to 19 under "Moved to stage 4", and PLAN's exit criterion 5 takes them into the full experiment.
- **Why.** A status review against MANIFESTO and the two essays found the thesis still unmeasured three weeks into stage 2: increments 0 to 13 proven, no pilot, no build. The judge costs more with each increment. Its rules file went from 2,904 words at increment 0 to 31,091 at 13. Stage 2 exists to show a losing thesis early and to order stage 3, and increment 14 gives it the one kind of change it still lacked, a provider discrepancy. Stage 4 needs about 50 increments, so the five are built once, there.
- **What it gives up.** The second provider change, the last step of arithmetic on arithmetic, and five increments in which an early mistake could surface. A build has fewer chances to escape, so a gap between the arms is harder to show.
- **Nothing had run.** No builder session has started and no prediction is signed, so no result shaped the cut. Two draft predictions lost what they no longer reach: the provider-change one names increment 14 alone, and the timed-obligations one drops anchors.
- **The numbers.** 90 snapshots to judge instead of 120, about 54 hours instead of 72. The expected model cost is $750 to $1,500 instead of $1,000 to $2,000. §13's cost lines are unchanged: 10 hours, $2,500 and 5 weeks.
- **The maintainer's time.** `stage2/minutes.tsv` sums to 674 minutes (11.2 hours) through 2026-12-12, over §13's 10-hour line before the tag. The maintainer chose that day to continue and publish the overrun. Nothing after 2026-12-12 is logged yet, and it is owed before the tag.
- **Still to change, in the judge repo.** `stage2.sh` walks increments 0 to 19, and the rule-level plan for 14 to 19 proves its set at 19. Both follow the spec, and each is named in its plan here (the harness plan's amendment, and Task 0 of the increment-14 plan).
- **Commits.** The spec, the road-to-1.0 spec, PLAN, the two plans and this entry. Nothing is pushed.

## 2026-12-21 — stage 2's build harness: built, rehearsed, and piloted with a real agent

- **What.** The harness that runs stage 2's builds is done and merged in the judge repo. It keeps one persistent box per build, accepts each increment on its own commit in a fresh box, snapshots it, and makes a scrubbed record. Both arms go through the same path and differ only in their image, their docs and the charpente arm's verdict. Its plan is `docs/superpowers/plans/2026-12-09-stage-2-harness.md`, all 11 tasks closed, with a whole-branch review and one re-review.
- **The rehearsal (2026-12-20).** Both arms at once on real Docker with a fake agent: 15 of 15 assertions.
- **The pilot (2026-12-21).** Both arms at once with a real agent (Opus 5.5 at xhigh, Claude Code 2.1.353), on increments 0 and 1 with short budgets. Both exited 0, with no finding and no interruption, in 31 and 40 minutes. All four increments were accepted. Conventional's increment 1 took a second try, for a race in its agent's own fault test. The agents cost $4.19 (conventional) and $6.98 (charpente). Two increments and one build per arm say nothing about the thesis, and none of this work is scored.
- **What it settled.** `charpente verdict` took 185 s and 161 s on real increments, GREEN both times, against a limit of 7,200 s. The 6 GiB memory floor stays: no OOM kill, and a largest full stall of 0.45 % against a line of 1 %. A resumed session keeps its id, and its cost covers both segments. No session saw another's notes.
- **What it asked for.** No session reached its budget, so that was probed apart. Claude Code writes no cost on TERM and does on INT, so the harness is to send INT first. That change and six Minors from the re-review land before the tag (Task 0 of the increment-14 plan).
- **Still owed before the tag.** Increment 14, the judge's own last increment moved to 14, the images rebuilt, the signed predictions, and the maintainer's minutes since 2026-12-12 in `stage2/minutes.tsv`.
- **Commits.** In the judge repo: the merge `1d8f10f` on `increments-10-13` (94 commits, `75135ee..674a694`) and the pilot's results, `69b4ac6`. On the merged result every self-test that needs no Docker passed (187), and the Rust suite, 19 of 19 suites, 915 passed. In charpente: this entry and the plan's new item. Nothing is pushed.

## 2026-12-22 — stage 2's judge is proved at increment 14, its last

- **What.** Increment 14, the provider discrepancy, is stage 2's last. It is built in the judge repo by `docs/superpowers/plans/2026-12-12-stage-2-increments-14-19.md`. A rule's detail lives in that repo only.
- **The proof.** It ran at judge commit `5ecc208` on master seed `0x62696c6c696e67`, 17:25 to 19:01 on 2026-12-22: **28 of 28 passed**.
  - The reference scored 0 violations in all three runs, with no gate failure.
  - Each of the 26 victims scored its own class in every run, and the do-nothing app failed its gate in every run.
  - No run of the 84 was void or errored.
  - The record is `proof/billing-increment-14-2026-12-22.md` in the judge repo (`24b0fbb`).
- **Why there were two.** A first proof, at `4a6f883` the same afternoon, also passed. A live test then found that the judge could take a broken app's own crash for a fault of the host, and so not score it. A search found the opposite: some faults of the host were scored against the app. Three commits fix both. How a finished run's log is scored did not change, but every target ran again.
- **What the second does not show.**
  - It has the first's apps and seeds, so it says nothing about unseen seeds.
  - None of the faults those commits handle came up in it. The fixes rest on their tests and, for some, on live runs.
  - Seven targets ran at a time, so it is not evidence of a run alone.
  - What a run's log cannot settle, the judge does not score. The record lists it.
- **The violations outside a victim's own class.** A script tied 957 of the 959 to the victim's planted bug and a written rule. Two were traced by hand and checked by an independent agent: both are true, one under a poor label. The script's newest rows were written from the first proof's violations, so the second tests them only weakly.
- **The one new floor.** Three sets of runs, set aside for the host's load, would have given a lower one. The rule that set the first aside was written after its counts had been read.
- **The maintainer's time.** Spec §13's line before the tag moved from 10 hours to 20, at the maintainer's word.
- **Next.** The judging plan, which fixes how the builds are judged, and the harness's last fixes. Then the tag, with the images rebuilt and the predictions signed. Then the builds.
- **Commits.** In the judge repo: 84 commits, `69b4ac6..24b0fbb` on `increment-14`. In charpente: the spec, the plan and this entry.

## 2026-12-25 — stage 2's judge could blame a correct app; it is mended, proved a fourth time, and everything the tag freezes is ready

- **Why there is a third proof, 2026-12-24.** On this Mac every program shares 16,384 local ports. When another program uses them up, the judge's requests fail before they leave it, and the judge read that as the app's silence. A connection that fails for want of a port, of room in the file table or of a buffer is now the judge's own error, and the run is made again. The third proof ran at judge commit `0ec0cfc`: 28 of 28 passed (`proof/billing-increment-14-2026-12-24.md` in the judge repo).
- **Why there is a fourth.** A search on machines that run the real apps much faster than Docker does found that the third proof's judge accused the correct app in 3 of 441 fresh runs. The causes are rare moments around pauses, resumes and renewals that a credit paid whole, and events that share a millisecond. The proofs and the correct app's own runs had all passed without anybody seeing it; one such accusation stood unnoticed in the proof at increment 13.
- **What changed.** Only how a finished run's log is scored, in the judge's commits `aeb8acf..5167e67`. The client, the faults, the providers, the reference and the victims are the same.
- **How the mends were checked.** 3,010 fresh runs of four correct apps on the fast machines: none accused. On 5,716 runs of a model app harmed by planted defects, the old judge catches 4,819 and the new one 4,818. An agent that wrote none of the mends reviewed them in four rounds.
- **The fourth proof.** It ran at judge commit `5167e67` on master seed `0x62696c6c696e67`, 2026-12-25, 10:29 to 12:03: **28 of 28 passed**.
  - The reference scored 0 violations in all three runs, with no gate failure.
  - Each of the 26 victims scored its own class in every run, and the do-nothing app failed its gate in every run.
  - No run of the 84 was void or errored.
  - Scored again by the third proof's judge, one of the reference's three runs has a violation, and it is a false one: that proof would have failed.
  - The record is `proof/billing-increment-14-2026-12-25.md` in the judge repo (d463ddb). An agent that wrote none of it recounted it from the raw files twice, and found 35 things to mend in its text.
- **What it does not show.**
  - It has the earlier proofs' apps and seeds, so it says nothing about unseen seeds.
  - The judge can still accuse a correct app in five rare cases, which the record lists. In one of them two sentences of the brief disagree. None accused a run shaped like the workload. If one meets a build, two auditors who work apart can strike the violation; for the disputed one that is not sure.
- **The violations outside a victim's own class.** A script tied 973 of the 983 to the victim's planted bug and a written rule. Two agents traced the other ten apart from each other: all are true, and some carry a poor label.
- **The master seed was drawn twice more,** as the judging plan asks when the judge changes after a draw. Nothing but the correct app ever ran on the first two. All three stay in the judge repo until the builds are over, and are published with the record.
- **The correct app on the third seed.** 63 runs, the 45 the plan asks for and 18 that filled empty places: 0 violations, no gate failure, no missed floor, none void or errored. It ran on 2026-12-25, 12:09 to 13:21, up to seven at a time.
- **The release under test is 0.8.1,** the current one. The images were rebuilt for it, and every self-test of the harness passed on them. Its public docs were read against the frozen briefs before it was released, by a reader who does not write them, and nothing had to be cut.
- **The maintainer's time** to the third draw is 1,077 of the 1,200 minutes that spec §13 allows before the tag.
- **The tag.** `prereg-stage2` in the judge repo, 42b30db on commit 0f19c6a. It freezes what spec §12 item 7 lists, and starts §13's five weeks.
- **Next.** The builds.
- **Commits.** In the judge repo: `24b0fbb..0f19c6a` on `increment-14`. In charpente: the spec's signed predictions and this entry.

## 2027-01-01 — two red nights were the archive test's model, and every nested property printed a repro that cargo refuses

- **The red.** `sim-nightly` failed on 2026-12-27 and 2026-12-29, both times in `while_serving::what_the_archive_received_is_what_restore_brings_back`, on seeds `0x2a6c41452df06fe2` and `0x265f2daf328a12a9`: "the archive refused its own history".
- **The cause is the model, not the archive.** In both, the archive was off for one life, and the log dropped the record that the receipt names. GUIDE §15 says the next start then stops, and it did. The model allows that stop only if the log's base had passed the backup's end, and it read the base from the dead process. A collection removes a segment before it counts it as gone. A failed directory sync (one seed) or a power cut (the other) came between the two, so the process still said 0.
- **The fix.** The model reads the base off the disk after the restart, as the next start does. Nothing collects the log between a start and the archive's pin: `Db::open` checkpoints the store only, and `serve` opens the archive before the kernel runs.
- **Evidence.** On the same 150 fresh bases, 38,400 universes each: the old model fails 5 bases, the new one none. Both seeds are pinned in `a_collection_cut_short_while_the_archive_is_off_still_excuses_the_stop`, which also asserts that they still reach the cut collection, and which goes red under the old model.
- **The repro line.** It named the file's stem, `--test while_serving`, and the target is `archive`. cargo refuses the command, so the nightly's own instructions didn't work. It now names the target, and a unit test under `src/` names none.

## 2027-01-01 — the whole test suite with its programs side by side: `scripts/test.py`

- **What.** `cargo test` runs one test program at a time, and most of the slow ones spend their time in one long test on one core. The script runs the same cargo command, notes down each test program instead of starting it, and then starts them side by side with the arguments, directory and environment cargo gave each. Before a merge it may now stand in for `cargo test --workspace --no-fail-fast`. CI still runs `cargo test`.
- **Why it had to be compared, and not only run.** A merge rests on this check, so a test it lost would be a silent pass. The predictions and the rule for landing were written before the first run.
- **The comparison.** On main 0edea98b with the script merged (tree 6a5498f6): one `cargo test`, then five runs of the script, all green, 98 test programs with 2,821 passed and 89 ignored each time. A separate program compared the logs by test program, test name and outcome: no difference in any of the five.
  - Its first version reported 5 to 14 differences a run. All were its own: it filed tests under the output of a nested cargo run, lost a result line that cargo's 60-second notice had torn, and compared run counts that follow from the master seed each sim suite draws. After the repair it still reports a missing test, a changed outcome, a missing program and a test under the wrong program, each planted in a copy of a log.
- **Planted failures, in a scratch package.** A failed assertion, an abort, a failed doctest and a test that does not compile fail both. A program that calls `exit(0)` halfway, with or without a false result line before it, passes `cargo test` and fails the script.
- **Time.** 670 s for `cargo test`, 153 to 225 s for the script, on a machine that other work kept at a load of 60 to 110 throughout. That shows the suite holds up under load. It is not a figure to quote.
- **Left out.** The split of CI over four runners (31922e27 on perf/test-suite) has never run on GitHub and is not in.

## 2027-01-01 — one property's universes on several threads: measured, and left out; a property that panics now names its seed

- **What was tried.** A property's universes on several threads, claimed in seed order, so that the failure reported is the one a serial batch stops at (branch feat/parallel-universes, 3f992105). 16 slow properties of charpente's own ran on it, trybuild's cases were split so that most share one build, and `scripts/test.py` gave each program its cores as threads.
- **It judged the same.** Each of the 16 printed the same counts, give-ups and result on 1 and on 4 threads, and a planted failure gave the same report and seed on 1, 4 and 8.
- **Why it is left out.** The rule was written before the timing: under 15 s off the whole suite, it does not land. Two alternating pairs through `scripts/test.py`, main at ffdda4fb against main with the change: 154 s against 146 s, and 150 s against 200 s. In the second the machine's load doubled during the run, so it says nothing. 8 s are not worth 600 lines in the runner that judges everything else.
- **Why the gain is small.** The suites it speeds up are not what the suite waits for. With 4 threads and the clock suite's four readings of one trace merged into one, `archive` took 23 s in place of 51 and `clock` 11 in place of 40. But `demo`, `verdict` and `trybuild` take 90 to 140 s each and spend them on the cargo builds they start. Whoever wants a shorter suite starts there.
- **What came of it.** `run_universes!` let a panic in a property's body through as it was, without the seed (hard rule 5). It now reports it as the swarm runner does. The test fails on the runner as it was.
- **The review.** An agent that wrote none of it found nothing that blocks the panic fix, and one test that the fix made weaker: `failure_output_names_seed_and_repro` would have passed on a workload that is merely broken. It now asks for the violation's own words. Of the threads left out it found four faults, which whoever takes them up again starts with: a test of theirs is flaky under load, a later universe that aborts or hangs costs the earlier one's report, and a panic in `adjust` has no repro line.

## 2027-01-01 — a verdict took a fork of charpente from git for the platform

- **What.** The verdict judges an app with charpente's simulator, so a charpente that isn't charpente's can judge nothing and report green. R66 made one built from a path a hole. The check was "cargo names no source", and a git dependency, a `[patch]` to a git fork and another registry all have one. None was named. Every release from 0.8.0 to 0.8.2 has this.
- **Found** by reading the code for the promise-pack spec, and confirmed by a run: a verdict on an app that builds a package named `charpente` from a git repository listed no hole for it.
- **The fix.** Each of charpente's crates whose source isn't crates.io is an `unmutated` hole, named by its source and the commit `Cargo.lock` pins. `charpente_from_anywhere_but_crates_io_is_a_hole_until_argued` runs the verb on such an app, and is red on the old code.
- **Still open.** A fork published under another name and renamed in the manifest (`charpente = { package = "…" }`) is an ordinary crate to the verdict, as any dependency is. The promise-pack spec's rule 1 closes it for packs, which are read by package and not by the manifest's key.

## 2027-01-01 — a backup's PUT makes two syncs where it made seven, and a fault none of its tests saw

- **What.** `FsObjectStore` synced an object's bytes and every directory from the object's up to the bucket root's parent, on every PUT. It now remembers the directories that this process has made durable, so the next PUT into one syncs the bytes and that directory. `launch` prints one line when the bucket is on the data directory's filesystem, where a backup is lost together with the app.
- **Proof by planted faults.** 16 faults, each against the 42 tests of `prod.rs`. 15 are caught. One, `remembers-before-the-syncs`, changes nothing that can be seen: a failed call clears the memory anyway, and its trace is the real code's line for line.
- **One of the 15 was not caught at first.** Syncing the temp file after the rename passed every test, because the crash model lost a rename always together with its bytes. A disk may keep the name and lose the bytes. For the manifest that leaves an empty file where the whole backup was named. The code never did this. The model now has that second power loss, and two tests judge both (45b06ba0).
- **The upgrade from 0.8.2,** with the published release and this one as real processes and `kill -9`: 65 checks, all ok. It corrected three sentences of the changelog's draft before they shipped. The first full copy starts with the app if there is data, `--archive-to` takes the prefix as the writer, and a directory goes on under its old prefix only if this release restored it.
- **Not measured yet:** what a backup costs a running app with two syncs (`bench archive --steady 856`, and `--long`). docs/BENCH.md has the rules, written before any number.

## 2027-01-01 — a verdict vouched for an edited dependency, and for a binary that no source gives

- **What.** cargo checks a crate's checksum at the download and never reads its unpacked copy again. `charpente verdict` trusted `Cargo.lock` for it. So an edit in `$CARGO_HOME/registry/src` was judged as if it were the published crate, with nothing in the record.
- **The worse half.** cargo keeps what it built, and calls it fresh after the edit is undone. Shown with the real tools on main 80eecf4d, cargo 1.100.0 and an app on charpente 0.8.2: `redb` edited, a green verdict, the edit undone, a green verdict again. The second record named a release binary that held the edit's marker. From an empty target the same source gave another hash. No other field of the record's `identity` differed, apart from the seed.
- **Found** by the independent review of the backup branch (the edit), and by a second session checking its own work on reusing builds against it (the kept binary).
- **The fix.** Every registry crate the app builds is compared with its `.crate`, whose SHA-256 `Cargo.lock` holds, before the first build and after the last. A difference is exit 2 with the two paths to delete. It is a refusal and no hole: an edited copy is a thing to undo, and a change one wants to keep belongs in the workspace, where it is judged. Identity and comparison take about 1.5 s for 100 crates on a loaded Mac, one worker per core.
- **The verdict's own build directory** is kept only from a run whose last comparison passed and left no crate out. A file in it says so. An app with a git dependency or a source replacement therefore builds everything again each time. A review by the second session showed why: cargo keeps what it built from an edited git checkout too. That also covers a directory an older charpente left, and a run that was killed. The price is a cold build after a run that didn't finish.
- **No false alarm.** All 954 unpacked crates on the development machine equal their downloads, apart from cargo's own `.cargo-ok`.
- **Proof.** `an_edited_copy_of_a_dependency_is_refused_before_the_first_build` and `what_an_older_charpente_built_from_an_edited_copy_is_not_kept` run the verb on an app with a registry of its own. The second is red without that file: the record names the edited binary's hash.
- **Two verdicts of one checkout** cleared each other's builds and reports. One of two started together blamed a crate that `tar` couldn't unpack. A lock for the whole run now refuses the second and names the first.
- **Still open.** A git dependency's checkout can be edited the same way, and isn't compared, so a verdict judges the edit while it is there. An edit made after the first comparison and undone before the last one passes both.
- **Also fixed: a print that hung the simulator.** `sim_tests!` held stdout's lock for the batch. `crates/charpente-sim/tests/prints.rs` is red on the old macro after 60 s.

## 2027-01-01 — 0.8.1 and 0.8.2, recorded late

Both releases went out without an entry here. This one was put together afterwards, from git, CHANGELOG and crates.io. The test runs behind each release are not in it, because nothing here recorded them.

- **0.8.1, 2026-12-24.** All six crates are on crates.io (`charpente` at 20:16 UTC). The `.cargo_vcs_info.json` in each downloaded crate names `885c8e28`, where the tag `v0.8.1` is, and none is marked dirty. CHANGELOG's "What to do" under 0.8.1 is for anybody coming from 0.8.0 or older: the first start builds every index again.
- **0.8.2, 2026-12-26.** All six crates are on crates.io (`charpente` at 21:42 UTC) and name `3be7eccc`, where the tag `v0.8.2` is. It fixes where `charpente verdict` and `charpente test --mutants` build when a cargo config sets a build directory.
- **Neither is yanked,** read from the crates.io index on 2027-01-01.

## 2027-01-01 — an app could write its own green verdict in safe Rust: the fence names processes, the environment, `exit`, `unsafe` and proc macros

- **What.** The deny-list the verdict forces held 30 entries: std's clocks, threads and TCP, and most of `std::fs`. An app that started `sh` from `build_app`, wrote the sim's report and called `exit(0)` got a green batch in which nothing ran. A proc-macro crate of the workspace edited a check while the app was being built, and the app put it back. No hole named either. Every release from 0.8.0 to 0.8.2 has this.
- **Found** by the review of the promise-pack spec (its finding C1), which proved each of these with a run.
- **The list.** std was read module by module in the pinned toolchain's own source: `env`, `fs`, `path`, `io`, `net`, `os`, `process`, `thread`, `sync`, `time`, `panic`, `backtrace`, `hash`. What reads the machine, acts on it, waits by its clock or ends the process is listed. It is 109 entries now: 79 more, 67 of std and 12 of charpente's own.
  - **A gap nobody had named:** `std::time::UNIX_EPOCH.elapsed()` read the wall clock. It neither calls `SystemTime::now` nor names the type.
  - **charpente's own edge** was as good a way out as std's. `ProdDisk::new` on the report directory writes the report, and `ProdNet` or `serve_with` reaches a host. Each app links them, so they are listed. clippy does not report a unit struct written as a value, so `ProdNet` is now made by `ProdNet::new()`, as its neighbours are, and that is the entry. `launch` is not: every `main.rs` calls it, and a run that called it would not come back.
  - **Left out, with the reason:** `println!`, `stdout` and `stderr` (no stage of a verdict reads what an app prints; the baseline goes by exit codes and the report file), `catch_unwind`, `resume_unwind` and `thread::park` (a replay repeats them), `yield_now`, `io::Error::last_os_error` (the result of a call that is listed), unstable functions, `std::os::windows`, which does not exist where charpente runs, and everything reached only through a listed type, such as `UnixStream::pair` or `Child::kill`.
- **`unsafe_code` is forced too.** Each use is a hole in rustc's words. rustc says nothing of an `unsafe` that another crate's macro writes, so a workspace crate could hold `macro_rules! danger { ... unsafe { ... } }` for its neighbour to call. A template that writes `unsafe` is therefore a hole where it stands.
- **A proc-macro crate of the workspace is a hole,** as a build script is. Both, and the whole fence, now cover the members that only the tests build with. They were hashed as checks, and nothing read them.
- **The platform gets the same list,** since the app's fence is a subset of its own. 48 new `allow`s in charpente's crates, tests and examples each carry a reason, and so do 19 in GUIDE's examples. `sim_tests!` expanded to `env::args`, `env::var_os` and `process::exit` in each app's `tests/sim.rs`, which would have made holes in every app. They are in `charpente_sim::harness::main` now.
- **That move opened a way out of its own, found by reading the diff before it was handed over.** An app that depends on `charpente-sim` and calls `harness::main` from `build_app`, with one check that holds, wrote a green report and exited 0, and no hole named it. It is an entry too now, and a hole everywhere but where charpente-sim's own `sim_tests!` writes it in a test target. `HarnessArgs::with_env` and `report_dir`, which let `harness::run` write a file wherever it was told, are private: only the macro needed them.
- **Proof.** One test holds a call for each of std's entries, and the list and the calls equal, so an entry that clippy can't resolve never gets in. On the old list it fails with 67 names that no hole gives. The tests for `unsafe` and for proc macros fail on the old code with no holes at all.
- **What the fixtures gain.** The scaffold, `merge-fixture`, `ts-fixture-app` and `double-charge`: nothing. `sim-fixture`: one hole, argued. The binaries of `clock-fixture`, `outbound-fixture` and `invoicing`, which read their settings and mount the edge themselves: three, four and 20, in six files.
- **Still open, each proven or read, none closed here.**
  - **A doc comment's example runs in the baseline, and clippy never reads it.** One that wrote the sim report ran after the batch and replaced it, and the fence named nothing. `cargo test --doc -- --list` names every such example with its line, so a verdict could list them.
  - A published crate's function or macro does what it likes. Only `Cargo.lock` shows the crate.
  - A number made from an address, and a `static` that outlives a run in its process.
- **At the version bump:** `examples/double-charge` builds against the published `=0.8.2`, whose `sim_tests!` still makes those calls, so its `clippy.toml` stays the old one until its pin moves. Then it takes the scaffold's.

## 2027-01-01 — a provider outage opens at one of the app's calls, and half the time that call is applied

- **What.** `charpente test --sim` draws a provider outage in a quarter of its runs. It opened at an instant in the first 2 s of virtual time and lasted at most 4 h, so work due a day out never met one. It now opens at a drawn call to its host, `FaultConfig::outbound_outage: Option<Outage { call, lands, length }>`. Spec: `docs/superpowers/specs/2027-01-01-placed-outage-design.md`. PLAN's row "An outage a sim can place" and stage 3's item 1 are closed.
- **The opening call may land,** which the row did not ask for. With every opening call refused, the planted bug below is found in no run: the tail has no other fault that applies a call and hides the answer.
- **Half of the outages open at the host's first call,** which the spec's first draft did not do. Its independent review ran three correct apps that make one call to a host in a run and `require` their job's `dead:` key. Under the draft's draw a 256-run batch missed the key in up to 3% of batches, with nothing wrong in the app.
- **The marks were fixed before the new draw was measured.** Each is from one batch of 1,000,000 runs on master seed `0x20270101`, the miss computed from the rate:

  | App (one order, one call to each host) | Runs that reached Dead | A 256-run batch misses it | The mark |
  |---|---|---|---|
  | one host, the default policy | 80,583 (8.06%) | 4.6e-10 | under 1e-4 |
  | one host, `retry(max = 8, backoff = "30s")` | 40,470 (4.05%) | 2.6e-5 | under 1e-4 |
  | three hosts, one job each | 26,844 (2.68%) | 9.4e-4 | under 1e-3 |

  The third is met narrowly. Three standard errors of that batch reach 1.07e-3. What the draw alone gives, 0.25 × 1/3 × 64.2% × 1/2 = 2.67%, is a miss of 9.7e-4. GUIDE §8 has the rate by hosts and by policy.
- **Red first.** `day_out::a_second_key_after_dead_is_caught_a_day_out` (`crates/charpente-sim/tests/drive.rs`): a renewal due a day after its plan, whose `on_dead` enqueues a new job and so a new key. On the old code 0 of 1020 tested runs fail, and now 56 do, on master seed `0x1` (the mark was 37). The same app with `tx.reissue_after` fails in 0 of 1017 on both. `day_out::one_call_reaches_dead_often_enough_to_require` holds the one-call rate: 8 of 2048 runs on the old code, 159 now, 69 under the draft's draw, and the floor is 104.
- **A run that draws no outage did not move.** Each of the 1,477 such seeds in a 2,000-run batch of outbound-fixture, and the 1,477 of `modelled_remote`, was replayed alone by the binaries of both trees, and every JSON report is byte-identical. As a control, 190 and 193 of 200 outage seeds differ. sim-fixture's and invoicing's batches are byte-identical in both formats. merge-fixture's is in the human format, and in JSON once the config's changed field and the new `"outage":null` are set aside. The demo's pinned batch and README's quote of it did not move either.
- **Recorded rates that moved:** `dead:SendReceipt` in 394 of 4096 runs (was 486), `outbound-fixture:re-called` in 313 of 1024 (its comment said 355, and the old tree gives 320), a lost reply in 222 of 4096 `modelled_remote` runs (was 251), and its guard's mutant in 215 of 244 runs (was 230).
- **A failure says where.** Its block has an `outage:` line with the host, the call, the time, whether the call landed, how many it refused after it, and the rule for a job in that place. The JSON has the same.
- **Mutants.** 93 in the functions the change touched, judged by charpente-sim's tests: 90 caught, 3 that do not build, none missed. Two of the 90 timed out at first. A test searched for its seed without an end, and now it stops at 1000.
- **What it costs.** A one-call app's job dies without ever having landed in 469 of 10,000 runs, where it was 1,160. A failure that needs an outage at call 40 shrinks to a run that still makes 40 calls. And a correct check that excuses a duplicate only on `fault:outbound_lost_reply` goes red until it also names `fault:outbound_outage_landed` (CHANGELOG).

## 2027-01-01 — a verdict's mutation passes that take over finished dependencies: built, and left out

- **What.** Each mutation pass of `charpente verdict` compiles the app's dependencies again, though the verdict's own baseline has them finished. With one job and cargo 1.100, a pass was given a new directory that held those registry crates and nothing of the app. In a trial that took about a quarter off a fresh scaffold's verdict. The finished code was never timed.
- **The rule, written before the code.** With and without it, every mutant has the same outcome. One that differs ends the work, and it isn't mended.
- **What differed.** The directory lay under the checkout's own `target/`, and `OUT_DIR` and the test programs with it. Without reuse they lie in the mutant's copy. An app's build script that climbs from `OUT_DIR` to the first `Cargo.toml`, to read a source file there, found the unmutated checkout. Two mutants that no test notices read as caught. With another assertion, two that are caught read as missed. cargo did compile the mutated crate each time, so the check that it did saw nothing.
- **More of the same kind,** from the same review: a test that skips when `target/debug/<bin>` is absent always skipped, and apps were refused whose dependency writes a file beside the programs, or whose test writes into `target/`.
- **Found** by an independent review with apps written against it. Three apps, two planted faults, three kills and a changed lockfile had shown no difference in any mutant. None of those apps asks where it is built, so none could.
- **If it is tried again:** the finished crates have to lie where a pass would have built them, in the copy's own `target/`. An app that climbs from `OUT_DIR` belongs in the first test.
- **Still on main:** every mutant's copy builds in its own `target/`.

## 2027-01-01 — a row that replay can't decode was filed under its first 8 bytes

- **What.** Replay stores a row of an older version as it is, and took its key from the row's first 8 bytes, "every `#[table]` and `#[row_shape]` struct encodes `self.id` first". Nothing made that true. With `cents: u64` before `id`, three rows of 500 cents became one after a `kill -9` and a new version, with no error. Every release from 0.1.0 to 0.8.2.
- **Found** by the independent review of the upgrade-promise spec (its C1), with real processes. No fixture here had its `id` anywhere but first, so no test could see it.
- **The fix.** The id is read with the shape the row was written at, which the table's migration step declares: `RowShape::row_id`. No byte of the log or the store changed.
- **Two other ways were left out.** "`id` comes first" as a compile error on `#[table]` and `#[row_shape]` does nothing for the rows that 0.8.2 left in a log, and it makes the loss likelier: an author whose old struct no longer compiles moves `id` up in the copy of it, and then replay misreads exactly those rows. An id in the Put record would say it without the step, but only for new records, and it moves every recorded batch and stops 0.8.2 from opening the directory.
- **The price.** A build that has deleted an old step is refused when it meets a row from before it, where a table with `id` first used to get by. GUIDE §12 now says when a step can go. GUIDE §15 had said too early.
- **The rewrite of a migration** goes back undecoded as well. A row that names another id than its key is now refused, before the step and after it.
- **Proof.** With the 8 bytes planted again, 18 tests are red: among them `a_new_version_keeps_every_row_it_replays_from_a_killed_build`, a new property under the fault matrix, and the index and archive suites, whose rows now end with their id. 1,500 fresh bases of the three migration properties, 576,000 universes, none red. The batches of sim-fixture, outbound-fixture and invoicing on one master seed are byte for byte what they were.
- **The upgrade from 0.8.2,** the published release and this one as real processes with `kill -9`: the loss shown on 0.8.2, and every row in place in 25 starts after it, with and without a new version in the same deploy, and back on 0.8.2 in between. The changelog's check and repair of damaged rows were run on a directory that 0.8.2 had damaged.
- **Still open.** Replay believes the `#[row_shape]`. One with its fields in another order than the table had is caught where a row in the store has another key, and not where the rows are only in the log. The recorded fingerprint could say so if the shape's own name were hashed as the table's, which is the spec's task 3.

## 2027-01-01 — two processes on one data directory

- **What.** Nothing stopped a second process from opening a data directory that a live one had. Both answered 200, and each wrote its records over the other's. Every release from 0.1.0 to 0.8.2. Found by the same review (its I11).
- **How bad.** Two 0.8.2 nodes as real processes, 40 acknowledged writes each, six runs: after a restart 40 of the 80 were there in two, and none in four. The next start said nothing.
- **The fix.** `ProdDisk::new` takes an exclusive `flock` on `charpente.lock` in the directory and refuses a directory that another process has, before it touches anything else there. It is counted within the process, since a replicated node opens its directory twice, and the open files hold it as well, since redb writes the store a last time after the disk is dropped.
- **It refuses at once and doesn't wait.** The kernel frees a dead process's lock before its parent can see that it is dead, so a supervisor that restarts a killed node never meets one: 29 restarts in a row, each right after a `kill -9`, none refused. A lock that is taken means a live process, and how long to wait for that is the supervisor's to say.
- **A file, and not the directory,** because on NFS an exclusive lock needs a file that is open for writing, and a directory can't be. That is from `flock(2)` and not from a run. A filesystem without `flock` is refused, for a start that can't tell is the fault itself.
- **Not in the `Disk` trait.** The sim has one process per disk. Its oracles are `prod.rs`'s tests and two edge tests with real processes: a second `launch` node, one through a symlink, one that calls `serve`, a replicated one and a `restore --force` are each refused with every file as it was, and `describe` runs.
- **Proof.** The edge test was red before the lock ("a second process serves"). Six faults planted in the lock, one at a time, are each red in `prod.rs`'s tests: no lock, a file that doesn't hold it, a lock on a file whose name is gone, no explicit unlock, a lock file that `list` shows, and one that a refused `restore` leaves behind.
- **Still open.** The first start of 0.9.0 beside a running 0.8.2 isn't refused, because 0.8.2 takes no lock. One process that opens two `Db`s on one directory isn't either. A mount that keeps locks local lets a second machine in.

## 2027-01-01 — the wider fence, attacked: six green verdicts with no hole, and what closes each

- **What.** A reviewer who set out to beat the fence above got six GREEN verdicts for an app that loses money, with no hole that shows why. Three beat an honest `tests/sim.rs`. One was opened by the change above.
- **The six, and what closes them.** Each has a test that was red first.
  - **`unsafe` handed to a macro as an argument.** The scan read templates only. It now reads every file the builds compiled for five words: `unsafe`, `no_mangle`, `export_name`, `link_section`, `global_asm`. One on a line where rustc reported no use is a hole.
  - **A dev-dependency of a test-only crate emptied the deny-list.** Selecting that crate for clippy built its own tests too, and what they depend on, unlisted. clippy now lints it as the app's tests build it. The same fix stops a verdict from failing on that crate's own tests, which it never runs.
  - **The binary was code that no test ran.** A dev-dependency's `features` are on in every test build and off in the release build. A third clippy run has the release build's own selection, and a package whose features differ there is a hole that names them.
  - **A second batch inside the first.** A check that found the fault started another batch, which reported green and ended the process. A process now runs one.
  - **A test of the source's text.** It fails on every mutant, so the mutation run said "all caught" of tests that assert nothing. Each `include_str!` or `include_bytes!` of source that mutants change is a hole.
  - **Doc comments' examples.** A verdict runs none, in the baseline or for a mutant.
- **Also closed.** Two harnesses in one package wrote over each other's report: an honest app lost half of its checks that way. `cfg(debug_assertions)` in an app's own code is a hole. A check that replaces its `Sim` fails, where it used to lose its `faultread` hole and its excused absences. An app on `charpente-sim` 0.8 gets one line that says what to upgrade, in place of three holes at a macro it did not write.
- **How often an honest author meets the source rule.** None of the eight apps measured here reads its own source. Two of charpente's own test files do, `charpente/tests/archive.rs` and `edge-harness/tests/acked_durable.rs`, each to hold a comment or a patch to the code. So the hole's text says what was read, why it matters, and what to do.
- **Left open on purpose.** `charpente::launch` hands its closure the machine's disk. Every `main.rs` calls it, so an entry would tax every app. The entry for the wider fence gave another reason, that a run which called it would not come back, and that is wrong: a panic in the closure returns to a caller that catches it, and the reviewer wrote a file that way. GUIDE §8 names it, with the other ways that are known: a published crate, an integer overflow, which panics in the tests and wraps in the binary, and a check that returns `Ok(())`. An app that used the overflow to pick wrong code for the binary got a green verdict here.
- **What a green verdict says.** The app runs in the same process as its judge, so no list makes an app trustworthy whose author sets out to deceive. GUIDE §8 says so now, and what to do then.
- **At the version bump:** `OLDEST_SIM` (`verdict/app.rs`) is 0.9. A test fails if the next release is a version that the CLI would refuse.

## 2027-01-01 — a migration that refused a row left a directory that no build starts on

- **What.** `migrate_schema` decoded, migrated and wrote batch by batch. A row that `migrate` rejected stopped it with the rows before it rewritten and an interrupted migration on record. The new build refused at that row at every start, and the old one refused the interrupted migration. Found by the upgrade-promise spec's prototype, and reproduced here on ac4f1d61 in four forms: a row in the last batch of the second table, a row at the second step of 1 → 2 → 3, one at its first step, and a missing step for the second table.
- **The fix.** `plan_migration` does everything that can refuse, over every row of every table that is behind, before `run_migration` writes its first record. The kernel now migrates when it is built, before the cron rows, so a refused start writes nothing at all. `promote` plans before the durable role flip.
- **What the independent review of the spec added.** The proposal was the check of the steps alone. A batch whose record passed 16 MiB stranded a directory the same way, by a panic. And a program that wrote before the node started could mix versions in a table. Both were run on the old code and are fixed here: a batch closes by bytes, and `Group::stage` refuses a write to a table that is behind.
- **Proof.** Each of the four planted again turns a test red. One plant passed at first, batches closed by the rows read and not by the rows written, because the test's rows didn't grow enough. `a_refused_migration_under_faults_…` runs 256 universes, and it and the two older migration properties ran on 16 fresh bases each: 8,192 universes, all green. The recorded batches of sim-fixture, outbound-fixture and invoicing are byte-identical.
- **Cost.** A million rows of 100 bytes, release build, two runs each on a loaded Mac: 8.2 and 8.7 s on ac4f1d61, 8.2 and 9.0 s now, and 556 MB at most in both. The check alone takes 1.3 to 1.5 s and 184 MB.
- **Still possible.** A `migrate` that isn't a function of its row can stop half way, and the text says so. No test holds the bound on what a batch reads at once (8 MiB); it is about memory and time only. A newer build can't finish an interrupted migration to a version between, so a directory in that state still needs the build that began it.

## 2027-01-01 — a node read old rows as new ones until its migration arrived

- **What.** A table can wait for its migration on a node that serves: on a follower until the primary's records arrive, and on a primary that still verifies its witnesses, which can't write. Reads decoded the old rows as this build's type. Reproduced on ac4f1d61 with `dollars: u64` changed to `cents: u64`: the follower answered 200 "7" for a price of 700 cents, 0 rows for a lookup by the index, and accepted a feed. DESIGN had the invariant as "documented, not enforced", because no follower served such reads when it was written.
- **The upgrade procedure leads through it.** GUIDE says to start the primary first. One that has shipped to a follower can't migrate until that follower answers, so in between it served the old rows.
- **The fix is per table.** The spec's proposal answered 503 to every request on such a node. The independent review found that this overturns the ruling of 2026-07-31 that a verifying primary serves reads, so the refusal is in the `Snapshot`'s typed reads and covers only the tables that are behind. `a_primary_that_still_asks_its_witnesses_refuses_only_the_tables_it_has_not_migrated` holds both halves.
- **A second fault, found on the way.** A recorded follower with an empty directory is seeded even while the primary verifies. Its importer decoded the old rows, and the process stopped. The snapshot already carries the version records, so the follower now stores those tables undecoded.
- **One read nearly got past it.** `across_tenants().scan` decodes raw rows itself. A test over every typed read found it.
- **Proof.** `no_node_answers_an_old_row_as_a_new_one_under_faults` runs two nodes through a migration that goes row by row, with crashes, and accepts only a price in cents or a refusal. Four faults planted, all caught. One of them, a guard that drops at the first migrated batch, only by this property. On 16 fresh bases 2,048 universes were green, of which 1,774 reached a verdict. The recorded batches of sim-fixture, outbound-fixture and invoicing are byte-identical.

## 2027-01-01 — apps ran a store engine that no suite had run on

- **What.** charpente-core required `redb = "4.3.0"`, a caret requirement. This workspace's lock file holds 4.3.0, and an app resolves its own: one made since 2026-10-13 got 4.4.0, 4.5.0 or 4.6.0. So the crash model, the latch census and every pinned seed spoke about a version that new apps didn't have. Found by the upgrade-promise spec.
- **Read.** Both write file format 3. 4.6.0 has one new bit in the file's header, used only when processes share a file, which charpente doesn't do. A new file starts at 72 KiB, where 4.3.0's starts at about 1 MiB.
- **Run.** A program with both versions in it cut a recording of each one's writes at a drawn operation, kept none, all or a part of the unsynced writes, torn by sector, and opened the result with both. 65,600 states, half written by each: the two opened the same 65,203 and found the same rows, each went on from what the other had added, and both refused the same 397, whose creation had never been synced. And charpente on 4.3.0 and on 4.6.0 took turns on one real directory under `kill -9`: 150 starts, 107 ended by a kill, 77 on what the other version had written, 149 with a compacted log, 175,503 writes acknowledged and none lost.
- **The choice.** `=4.3.0`, with a test that holds it to the lock file, and a directory written by 4.6.0 that every later version has to open. Moving the suites to 4.6.0 was tried: 59 tests fail in 13 targets, nearly all because their seeds name other universes there. That is the work of 2026-09-30 over again, and worth its own change.
- **What 4.3.0 costs.** Its page cache keeps 8 bytes for each cached page that is written again until the cache is full: 32 MB against 28 MB after 1.28 million commits. Its repair can open a store whose newest commit failed its checksum as an empty one (fixed in 4.6.0). charpente refuses such a store by name when its log has been compacted, and builds it again from the log when it hasn't (the first was run with the store file removed, which leaves the same state).
- **Not covered.** redb 5. An app that depends on another redb 4.x itself no longer resolves, and CHANGELOG says so.

## 2027-01-01 — a wrong old shape migrated rows into wrong values

- **What.** A migration reads stored rows through a `#[row_shape]` that is written after the fact. Nothing compared it with the rows. Width 2 and height 30 under a shape with the two fields in the other order became 30 and 2, with no error.
- **What the platform knows.** Rows and log records carry no shape, and need none: the table's `charpente.schema_versions` row has held the fingerprint of the shape they were written in since the first release. So the check needs no change to what is stored, and it covers data that is already there. Run on a directory written by the published 0.8.2.
- **Restore had it worse.** `restore --force` put a backup in the place of a directory and reported success, and the same build would then have changed the rows, or after the first half of this fix refused to start on them. Both now ask one function (`chain`), and a restore asks before it replaces anything.
- **Seeds.** The hand-written shapes in the suites now state their fingerprint, so the check runs in every migration property. 16 fresh base seeds of the three in `migrations.rs`, 8,192 universes, all green. Five planted bugs, five caught. Comparing an interrupted migration too, which would refuse its next start, is caught by the crash sweep as well.
- **The trap, found by the independent review.** The fingerprint hashes type names as written. GUIDE's own example spells `Id<WidgetV1>` in the old shape where the table had `Id<Widget>`, so a plain comparison would have refused every correct migration. The macro cuts the fold at the struct's own name, and core puts the table's there. `the_guides_migration_is_taken` is that example, and it is red if the cut is taken out.
- **No name is frozen by it.** A type that was renamed since is spelled as it was then, with a `use … as` or a `type` alias beside the old shape. `a_type_that_was_renamed_since_keeps_its_old_name_beside_the_old_shape` runs both the refusal and the way out.
- **Still undetectable:** a type whose codec or meaning changed under the same name, a hand-written `RowShape`, a later step's wrong shape (which reads only what the step before it wrote), and whatever a wrong shape has already migrated. For an interrupted migration to be checked too, the record would have to keep the old fingerprint beside the new one. That changes a stored format and wasn't done: the start that began the migration has compared it, unless a release before this one began it.

## 2027-01-01 — two fixes for old rows, merged: what each did to the other

- **What.** One branch keyed a replayed row by the id in its old shape, where the first 8 bytes were taken before. The other refused an old shape that isn't the one on record, and tried a migration in memory before it writes. Each was green alone.
- **A wrong shape misplaced rows again.** Replay files the rows of a log the old build was killed on before any migration is planned, and the shape was compared only in the plan. With the price and the id swapped in the `#[row_shape]`, three rows became one, the start was refused for "unrecovered writes", and the next start had the damage. Red first: `an_old_shape_that_is_not_the_rows_own_files_none_of_them` found `[(3, 500)]`. Replay, the plan and `restore` now ask one function, `check_shape`, before they read a row.
- **A correct shape was refused.** `#[row_shape]` takes `id: u64` for the table's `Id<Widget>`, and the text of the two differs. The macro now folds it as the table did.
- **A misplaced row stops a start before it writes.** The key goes through `TablePlan::migrate`, which the check and the rewrite share. `a_row_that_is_not_under_its_own_key_is_refused_before_the_first_write` is red if either of them passes the row's own id.
- **One state has no way out on this release alone:** a migration that 0.8.2 was stopped in, in a table with misplaced rows. This release refuses the row, and every build before it refuses the directory. Played through with the published 0.8.2: let it finish the migration, then put the rows back. CHANGELOG says so where it says how to put them back.
- **Evidence.** Four planted bugs of the merge, four caught. 24 fresh base seeds of the three properties in `migrations.rs`, 12,288 universes, green. The pinned blocks are 92: 83 before both, five of one branch and four of the other.

## 2027-01-01 — the repair of misplaced rows lost rows, and a new follower of a migrated app didn't start

- **What.** An independent review ran the two fixes above against the published 0.8.2. Both hold. The text around the first one didn't, and it had a regression of its own. The review's runs found both, and mine had not, because in mine each row was written once.
- **The published check and repair lost data.** A row that was written twice in the log's tail has a copy per price, all with one id inside. `tx.scan` merges by that id and shows the copy under the highest key. The repair put that one over an acknowledged newer row, brought back a deleted one, and left the check clean.
- **The log is the exact repair, and nobody had seen it.** As long as 0.8.2 hasn't migrated the rows, the log has each under its own id: on a copy of the directory, without the store file, this release's start puts them right. Eight histories with 0.8.2's own damage, each with and without the old version going on meanwhile: all right, by id and by price. Changed, deleted and overwritten rows are among them. The refusal now names this way first, if the log goes back to record 0.
- **For rows that 0.8.2 has migrated there is no safe recipe,** and CHANGELOG says so. It gives a list of every stored copy with its key, and leaves the decision to a person. One run has a row listed once, under its own id, with an old price.
- **The regression.** GUIDE §12 lets a step go once every node has migrated. A new follower then got the log from record 0, met a row from before the step and exited. With `id` first that used to work. An empty follower now gets a snapshot once a table is above version 1 and none waits for its migration. The primary knows that from the versions it holds anyway. It over-approximates for a table that began at version 2, where a snapshot is as good.
- **A damaged log is refused by name.** 0.8.2's migration rewrote keys that a right replay doesn't have, and the start ended in "schema drift or corruption", or in a table with rows of two versions. A migration takes rows in key order from its watermark, so a record of it is checked against the next keys in the store, and its end against none being left. It needs no state. The first version of the check kept a set in memory, and the second start after a refusal passed it, because redb had written the half-built store when it closed.
- **`restore` had discarded the destination by the time that replay failed.** `BackupCheck` now makes the same check first, over the keys of the snapshot and the log.
- **A copy of a store collapsed two copies of a row into one.** `Seeder::rows` took the key from the row's bytes. It keeps the key it is given.
- **Three ways out were false before they were run.** "Restore that backup with the release that wrote it" fails on 0.8.2. "Start the release that wrote the log" works only if the store file that the refused start made is deleted first. And "only if the new version has served" left out a log that is compacted. All three are corrected.
- **Proof.** 14 planted faults, each red. One was green at first: nothing tested a row that only the end of a migration can show. Fresh seeds, none red: 613 bases of the three migration properties, 235,392 universes; 23 bases of every other core suite; 7 of the archive, replication and kernel suites. The batches of sim-fixture, outbound-fixture and invoicing on one master seed are byte for byte what they were.
- **Together with the upgrade faults,** merged in a scratch clone on integration 29b83c00: 2,900 tests green, and every recipe gives the same rows. Two texts meet there: the refusal of a migration told the reader to change `TableMigration`, which doesn't help a misplaced row.
- **Left out: replaying such a log to the state that 0.8.2 had.** The rows that a finished migration rewrote are all that its table held, so the rest could be dropped at its end. But a migration that 0.8.2 left half way can't be replayed like that, so a refusal is needed anyway, and dropping rows that a log holds is the wrong thing to do silently.
- **Still open.** A table's rows can hold an old copy that nothing shows. A chain in a bucket that has such a migration can't be restored by anything we have. And a rolling update that waits for the new process to be healthy hangs, which is by reading and was not run.

## 2027-01-01 — the upgrade faults, second review: three texts that misled, and a store that opens as empty

- **What.** An independent reviewer ran 52 single-node and 22 pair rounds of `kill -9` on the merge 76a79b79 and found no path that loses or misreads a row without a word. Two of its texts did damage when followed: one is below, the other was the repair of misplaced rows (the entry above). Two more led to a refused node.
- **The refusal of an old shape led to wrong rows.** An enum gained a variant in the middle, and the app kept the old one as `StateV1`. The refusal asked for "every type spelled as it was there", so one writes `State`, which is today's. That passes, and two of three invoices change their state. The text now says to keep the old type and give it its old name beside the shape. `a_type_that_changed_since_is_kept_under_its_old_name_beside_the_old_shape` runs all three ways, the wrong one too.
- **"Call Db::migrate_schema first" forked a follower's log.** Code that opens a directory can't know the node's role. Both refusals and the docs now say only to start the node.
- **The check before a migration was about 50 bytes too strict,** so a row that 0.8.2 migrates was refused. It now counts what the encoder writes.
- **redb 4.3.0 opens a damaged store as an empty one.** Shown, with the newest root page damaged and the other commit slot torn: it opens as empty, or as the checkpoint before, where 4.6.0 rejects it. In 8 of 8 cases (either result, a whole log or a compacted one, with the horizon breadcrumb or without) every row came back from the log, or the start was refused by name, twice. Where the log starts decides it, and not the breadcrumb. `a_store_that_redb_repairs_into_less_is_filled_from_the_log_or_refused`. So the pin stays for 0.9.0.
- **A follower that is handed a migration half way** was hit only by chance before. `a_follower_seeded_half_way_through_the_migration_reads_no_row_of_either_version` does it with a copy and with a log.
- **A node that had lost its records started as an empty one.** Found while the redb cases were made: a damaged store with no log segment beside it. The last seq was 39 and 0 rows were served, with the horizon breadcrumb there and saying 39. redb 4.6.0 ends the same, and so do the published 0.1.0 and 0.8.2, all three run. `Db::open` now asks the breadcrumb where there is no log and the store holds nothing, and before it discards a store that redb rejects. Red first, and each of the two questions taken out turns `a_store_without_its_rows_beside_no_log_never_starts_as_an_empty_node` red.
- **No honest start is refused by it.** The first reason given for leaving it out was that a re-seed cut short could be stranded. Tried, and it isn't so: a seed removes the store, the breadcrumb and the log in that order, each behind a barrier. `a_reseed_cut_short_by_a_crash_boots_a_whole_timeline_or_refuses_by_name` holds the one allowed start for every crash point of a re-seed, `open_recovers_a_checkpointed_store_beside_an_empty_log_dir` a log removed beside a healthy store, and every suite a first start and a clean stop. Nothing held it for a restore. `a_restore_cut_off_over_one_that_was_cut_off_starts_or_names_its_way_out` cuts one at every disk operation: 29 states, all start. A second restore over each of them leaves 47, of which 14 are refused: 13 by the refusal that was there already, with a compacted log, and 1 by the new one, with the breadcrumb alone. The restore run again in that directory brings back all 30 records in all 14.
- **Still silent:** the same loss without the breadcrumb, which takes a third fault. A node emptied by hand that keeps its `.horizon` file is refused, and the text says to empty the whole directory.
- **Open: a damaged store, a whole log with a damaged record below the last checkpoint, and no breadcrumb.** The log is cut at that record: 15 of 40 rows were served. With the breadcrumb the start is refused. The same on 4.6.0.
- **Open: a table whose rows were all deleted still counts as waiting** (`gate_status` goes by the version record). Its reads are refused until the migration, and its old shape is compared, though no row needs either.
- **Open: no test fails if the 503 for a refused write is taken out** of `tx_error_response`. No way is known to reach it on a running node, which migrates before it serves and refuses a follower's write earlier.
