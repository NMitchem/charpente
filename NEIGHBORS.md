# Neighbors & prior art

charpente's quadrant is Rust, single-binary, typed end to end,
deterministic-simulation-native and self-hostable. This is who lives near it, what each
neighbor proves, and why the quadrant was still empty as of mid-2026, followed by the
technique lineage an implementer must study.

## Products near the quadrant

| Neighbor | What it proves | Why it isn't charpente |
|---|---|---|
| Convex (convex.dev; backend OSS'd 2024, FSL) | Closest in spirit: typed transactional functions and reactive subscriptions in one platform, and developers love the model | It's TypeScript, so its checks run at runtime and there is no compile-time oracle. It's hosted-first, has no determinism or DST story, and is separate components instead of one binary |
| SpacetimeDB (Clockwork Labs) | Closest in shape: the database and server are fused into one process, "reducers" run inside the database, and realtime subscriptions are built in | Reducers are WASM modules, so a serialization boundary comes back and host languages vary. Since 2026-06 its engine runs under a deterministic simulation runtime (`crates/runtime`: virtual time, seeded randomness, a single-threaded scheduler, fault injection; an engine DST test merged 2026-07-01), and since 2.12 (2026-10) module authors can unit-test against an in-memory store with a deterministic clock and random numbers. Storage and network are outside the simulator, and nothing runs an app's reducers under injected faults. 2.0 (2026-03) took it from games into general web dev. Study it seriously, because it validates demand for the fused shape |
| PocketBase (Go) | A massive appetite for "backend in one file" (auth, DB, realtime and files on SQLite) | An untyped, dynamic surface in Go, with no transactional queue and no sim, and it explicitly positions itself as hobby or small-scale |
| Supabase / Firebase | The bundle (auth, DB, realtime, storage and jobs) is the right product | The opposite shape: N separate services composed behind a dashboard, so they operate every boundary charpente deletes |
| Cloudflare Durable Objects (+ SQLite-in-DO, 2024) | Data next to compute with zero-latency storage is real and shipping at scale, and single-threading each object tames concurrency | Proprietary runtime, JS/WASM, a per-object sharding model, no self-host and no sim |
| TigerBeetle (Zig) | The engineering discipline charpente adopts: DST-native from day one (VOPR), a single-threaded state machine over a replicated log, static allocation and TIGER_STYLE | It's a ledger database, by design not a general app platform, with no HTTP or app layer. charpente takes its playbook and leaves the product |
| FoundationDB | The origin of industrial DST. Deterministic C++ actors and a simulated cluster found bugs nothing else could, and Apple runs it under iCloud | A distributed KV store you still build an app stack around. The technique stayed niche because it has to be designed in from day one, and agents now make that tax cheap |
| rqlite / Litestream / Turso(libsql) | SQLite plus replication or backup covers a huge share of real durability needs, and log shipping is a proven, simple way to replicate | Storage layer only. The app tier, queue, jobs and realtime are all still BYO |
| Loco.rs (Rails-of-Rust) | Someone tried human-era conventions in Rust | Convention over configuration, aimed at humans, on SQL and an ORM, with no new guarantees. It's the clone-the-past trap DECISIONS.md §3 rejects |
| Rama (Red Planet Labs, Clojure) | "Collapse the backend into one programmable system" resonates, and it is log-first dataflow end to end | Dynamic language, a dataflow/PState paradigm, a heavyweight cluster model, and proprietary |
| EdgeDB (now Gel) | A typed, schema-first database with rich tooling can win people's love | Database only and query-language-first, and it keeps the client-server shape. Gel Data Inc. announced its shutdown on 2025-12-02, its team joining Vercel, and closed Gel Cloud on 2026-01-31; the database stays open source |

Each neighbor validates one edge of the quadrant: Convex typed transactional functions,
SpacetimeDB the fused process, PocketBase the demand for a single binary, TigerBeetle and FDB
the DST discipline, and Durable Objects data beside compute. None combines them. The two edges
hardest to retrofit, the compile-time oracle and determinism, are the two charpente starts
from. That asymmetry is the moat, and it is narrower than it was: SpacetimeDB began
retrofitting determinism in 2026-06, and its engine now runs under a simulator. What no
neighbor offers is an app's own code run under injected faults from a seed, which is where
charpente starts. For charpente, adding the neighbors' features is milestone work.

## Technique lineage (read before implementing)

**Deterministic simulation testing**
- Will Wilson, *Testing Distributed Systems w/ Deterministic Simulation* (Strange Loop
  2014): the FoundationDB origin story, and the argument for owning every IO source.
- TigerBeetle: the VOPR simulator, and TIGER_STYLE.md, their engineering-style doc
  (assertions, static limits, negative-space programming). Adopt the spirit in CLAUDE.md.
- Antithesis (antithesis.com) sells DST as a service through a deterministic hypervisor,
  which is proof the market values the property. charpente builds it in at the language
  level instead.
- turmoil (tokio-rs) is network simulation for tokio. madsim is a deterministic tokio
  replacement that RisingWave uses in production CI. Study both APIs before designing the
  `Net`/`Clock` traits. madsim's trick of staying compatible with tokio's API is the
  likeliest way to keep the ecosystem usable at the edges.
- TigerBeetle's Vörtex (2025) is the black-box complement to the VOPR: stock release
  binaries, TCP-proxy network faults, real process kill and pause. It's the model for
  testing charpente's hyper edge, which the in-process sim cannot reach (PLAN M1).
- Jepsen's TigerBeetle analysis (2025) is the sharpest independent critique of DST.
  Corruption granularity is its own fault axis (whole-sector injection missed a single-byte
  bug), and heavy fuzzing still leaves pattern gaps. Read it before expanding the fault
  matrix.
- Polar Signals' "theater of state machines" and S2.dev's DST writeup (2025) show Rust
  practitioners converging on bus-owned scheduling and total entropy control. Their gotchas
  (ambient HashMap seeds, wall-clock timestamps in log lines) are why this deny-list exists.
  S2's mad-turmoil fuses turmoil's net-sim with madsim's libc-level determinism.
- sled's simulation writeup (Tyler Neely) and FoundationDB's `flow` docs, on the failure
  modes of half-deterministic designs.

**Single-threaded state machines over logs**
- LMAX Disruptor (Fowler's writeup): mechanical sympathy, with business logic on one thread
  at millions of ops/sec.
- Redis: a single-threaded command loop as a feature, for simplicity and serializability.
- The Kafka and event-sourcing literature, for the log-is-the-truth framing. charpente is
  state-machine-first, though, not stream-processing-first.

**Storage**
- redb (a pure-Rust B-tree with a `StorageBackend` trait: mount it behind the `Disk`
  boundary). Compare sled's postmortems. For LSM background, the RocksDB wiki and the
  LevelDB paper. Health check 2026-07: actively maintained (v4.1.0, 2026-04). Its 2026
  changelogs credit AI coding agents with finding real corruption-class bugs. That's a data
  point for the thesis, and a reminder that the engine under our tables has had fresh
  corruption bugs, which is why the fault matrix runs through it.
- Litestream's WAL-shipping design doc, the blueprint for M1's replication and backup.

**Durable execution**
- Temporal's activities are the shape `call`/`settle` takes, with the transaction as the
  workflow: a side effect runs outside the deterministic part, and its result re-enters it.
  Restate journals the same idea per handler. DBOS keeps workflow state in Postgres beside
  the app's own. charpente differs in three ways. There is one log, with no workflow history
  kept beside the data. The simulator drives the remote itself, so the outside world's
  faults are injected and replayed from a seed. And the idempotency keys are minted at
  staging rather than derived from ids or app data (DECISIONS §14).

**Shrinking a failing run**
- Hypothesis (hypothesis.works) shrinks the recorded sequence of choices a test consumed,
  not the generated values, so any value built from those choices shrinks without a
  per-type shrink strategy. `sim.input()` and the shrinker follow that model. A run records
  the choice each draw used (the raw value, reduced into the draw's range), so a smaller
  choice is a simpler value, and a failure is replayed with smaller sequences.
- proptest (github.com/proptest-rs/proptest) keeps a value tree per strategy, and
  shrinking walks each value through the strategy that generated it. It's listed for
  contrast, since charpente has no strategies to carry.
- charpente differs from both in two ways. The fault axes are part of the same shrink,
  turned off one at a time. And a candidate counts only if it still fails the same check,
  since a smaller input can move where faults land and slip to a different bug.

**Proving the code instead of simulating it**
- PDD Kit (github.com/githubnext/pdd-kit, MIT; Microsoft Research and GitHub Next, a research
  prototype first published 2026-12, read 2026-12-21) gives a coding agent skills and tools to
  write a spec, prove the code against it and gate CI on the proof. Its Rust backend is Verus.
  A proof covers every input its spec allows, where a sim samples them. The database, the
  network and the framework stay trusted, and those are what charpente runs under faults.
- Its report labels each property proven, tested, trusted or not applicable, which is close to
  what the verdict says (DECISIONS §16). The specs sit in the code the agent edits. Its skills
  forbid weakening an approved one, but no check comparing a spec with its approved version was
  found in its trust gate or progress code. Promise packs (PLAN, 1.0's stage 3) exist to make
  that change show.
- It mutates the spec as well as the code, and a clause whose mutant survives is one no example
  pins. Read its `packages/core/docs/spec-quality.md` before specifying promise packs, since a
  promise that checks nothing also passes.
- Proving app code waits on its PLAN row. Verus has not been tried on charpente code.

**Deployment/scale stance**
- "Use One Big Server" (specbranch.com, 2022): the capacity math behind MANIFESTO §7.
- SQLite's "when to use" doc: the original argument for being honest about what a single node
  can do.

**Hot reload (open question DESIGN §9)**
- Dioxus "subsecond" and hot-patching work (2025), prior art for patching Rust at dev time.
  It's unproven for server handlers, so do not make anything depend on it.

## Standing intel questions

Check these quarterly. Each would change positioning if its answer flips. Last checked
2026-11-28, by a primary-source sweep (the one before was 2026-07-02):
1. Does Convex ship any determinism or replay story? No. It has only 2022-era property
   tests and a JS mock backend. Its agent push has moved from agents as app users (an
   "Agent" component) to agents as developers: since 2026-07 it publishes one-shot evals of
   agents building apps on Convex and on Postgres.
2. Does SpacetimeDB generalize beyond games, and add a testing story? It generalized, yes,
   with 2.0 (2026-03), an explicit web-dev push. It has started a testing story: its engine
   runs under a deterministic simulator since 2026-06, and module authors got deterministic
   unit-test helpers in 2.12 (2026-10). Neither runs an app's code under injected faults (the
   row above). Reducers are still WASM, and no funding round since the 2022 Series A was
   found.
3. Does anyone else publish an "agent-native framework" explicitly targeting feedback-loop
   quality? Still no framework, but closer: Antithesis, a simulation-testing service, now
   sells itself as "an automated quality gate in your agentic coding loop". Agent tooling is
   table stakes everywhere (Encore "for Humans and Agents", Supabase's $500M
   agents-build-databases raise, Cloudflare Project Think). The moat is specifically determinism plus the compile-time oracle. Being
   "agent-friendly" no longer sets anyone apart on its own. Added 2026-12-21, outside the
   sweep: PDD Kit (above) aims at the same feedback loop with proofs. It is a set of skills
   and tools for an existing codebase, not a framework.
4. Do Rust compile times improve enough (parallel frontend, cranelift backend) to void the
   compile-latency risk in PLAN.md? Not yet. The parallel frontend is still nightly-only,
   and its target was walked back to 20 to 25% at 8 threads. Cranelift is a ≈5% total
   clean-build win, with no debug info. The risk stands.
