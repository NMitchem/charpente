# Benchmarks

Honest numbers or none (PLAN's own risk rule). Method before results.

Everything here is reproducible with one command. The instrument is
`crates/bench-harness`; the design is
`docs/superpowers/specs/2026-08-06-benchmark-harness-design.md`.

## Method

### The four layers

Each layer's delta from the one beneath it localizes cost, and no number is
published without the layer beneath it in the same invocation.

**device** — the hardware ceiling. Two loops against a file on the target data
directory's filesystem, through the production `Disk` impl: a sync-only loop
(repeated `sync` on a dirty file) and an append-shaped loop (`write_at` at the
tail + `sync`, the WAL's op shape). This is the number every other layer is a
ratio against.

**core** — `Db::transact` in a closed loop against the production `Disk` on a
throwaway data directory: the commit path alone (WAL append + sync + apply +
store materialization). No kernel, no HTTP.

**kernel** — a `Kernel` fed by an in-process source through the same
`RequestSource` seam `SimSource` and `ProdSource` share, with requests pre-built
and no TCP. Adds loop scheduling, dispatch, and job execution to core's cost.

**wire** — the server spawned as a real child process, driven over real
HTTP/1.1 keep-alive connections by in-process client threads. Two targets:
`bench-app` (a purpose-built vehicle running the canonical transaction) and
`examples/invoicing` (a real application, labeled as such — its handler mix
measures an app, not the platform's limit).

### The workload

The **canonical transaction** covers a route's whole write path: get one row,
mutate it, put it back, enqueue one job, emit one event. The job handler is a
no-op state transition — but its Done-mark still commits a transaction, which
is the point.

Two write metrics are always reported together, because reporting either alone
invites flattering double-counting in one direction or the other:

- **acked writes/sec** — `Ok` from `Db::transact` at the core layer, 200s at the
  kernel and wire layers. Charpente acks only after the WAL sync, so this is
  honest by construction rather than by convention.
- **log records/sec** — the canonical request commits one effects record and its
  job's Done-mark commits another, so at the kernel and wire layers this is ≈2×
  the acked rate at steady state.

**The wire layer's record rate is DERIVED, not counted.** A client outside the
process cannot see the server's log, so that layer multiplies its counted
request rate by a per-target constant: 2.0 for `bench-app` (the canonical
transaction's own dual-write invariant) and 1.0 for invoicing's route, which is
a get + put with no enqueue.

**The gate's numerator was derived too, and for `bench-app` it no longer is.**
The 2026-08-10 group-commit interlude's T1 fix wave set `syncs_per_sec` to
`syncs_per_request * throughput` — the same per-target multiplier, honestly
named for what it bounds — and named the owed work in the same breath: a
group-commit primary path breaks the one-fsync-per-commit premise that
multiplier assumes, so either a server-reported sync counter lands or the gate
gets re-scoped and this doc says so. **The counter landed** (2026-08-14).
`bench-app` wraps its `Disk` in a `wal/`-scoped counting impl and publishes the
tally through a `/__syncs` route; the harness samples it at both window edges
and gates on the delta, so that target's sync rate is COUNTED. `invoicing`
mounts no such route and derives at 1.0 × throughput. The derived form is
unsound by construction under batching, which is why every contended invoicing
point below was refused rather than published.

**Since 2026-08-19 the derived form is not published either, and this paragraph
describes the runs below rather than today's harness (T13, maintainer ruling (b)).**
The gate now runs on a COUNTED sync rate and on nothing else, at unchanged
strictness — a counted WAL sync rate above the counted WAL ceiling still
refuses — and a derived rate is WITHDRAWN: `null` in the artifact,
`n/a (derived, unsound under batching)` in the human render. The reasoning is
that a physical-plausibility gate applied to `syncs_per_request × throughput`
tests the CONSTANT rather than the system, and group commit made that constant
false at every contended point, so the gate could not fail to fire. What settled
it was an asymmetry the harness had been carrying without noticing: the wire
`device_ratio` is `records_per_request × throughput / ceiling`, the same shape of
derivation, and it is published ungated at 3.4x the ceiling — two derived
quantities, identical form, opposite treatment. So the numbers below stand as
measured, and a re-run today would produce the same invoicing throughput and
latencies with no sync rate beside them and no refusal.

**Today's harness marks which is which; the artifacts these numbers come from
do not.** Every point emits a `syncs_counted` flag — the counter itself landed
2026-08-14, the flag that reports which kind a point is landed 2026-08-15 — so
two numbers of different evidentiary standing never sit alike in one table. Both
runs published below finished about a quarter of an hour before that second
commit landed and **carry no such key**, so counted was told from derived here
by arithmetic instead: a derived figure is exactly
`syncs_per_request × throughput`, and `invoicing`'s `syncs_per_sec` equals its
throughput to the digit at all ten of its points while `bench-app`'s differs
from `2 × throughput` at all ten of its. That test is the whole basis for
treating the `bench-app` sync rates below as measured and the invoicing ones as
arithmetic; it is stated rather than assumed, because re-running the matrix on
today's harness would answer it by inspection and nobody re-ran it.

**One key in the artifact means two different things by layer. This is a known
defect, recorded rather than left to be inferred.** `device_ratio` is the SYNC
ratio at core and kernel (`core_accounting.rs:278`, `kernel_accounting.rs:219`)
and the RECORD ratio at wire (`wire_accounting.rs:286`); the wire gate itself
fires on the sync ratio, which the JSON artifact publishes under no name at
all. The human render does print it — `…x dev (sync, gated)` beside
`…x dev (records, ungated)`, computed inline from the same line's fields — so a
reader of the terminal output and a reader of the JSON are not looking at the
same set of quantities. Do not read a wire `device_ratio` as a sync ratio: at 64
connections below it reads 26.87 while the gated sync ratio is 0.42. Both
operands of the honest quantity are in the artifact — compute
`syncs_per_sec / max(device_appends_per_sec_before, device_appends_per_sec_after)`
yourself. Every wire sync ratio in this document was computed that way.

Since T13 this applies to COUNTED points only. A point whose sync rate was
withdrawn carries `"syncs_per_sec": null` in the artifact and prints
`n/a (derived, unsound under batching)` with no sync ratio at all — there is no
gate on that arm, so there is no gated ratio to show. The records ratio is
printed in both arms, unchanged and still ungated.

### What can invalidate a run

A run that trips any of these exits non-zero and says which, by name. The
thresholds are not tunable from the command line.

- **A heartbeat guard** spans every measured window. A laptop that sleeps, or a
  process starved of CPU, is detected and named rather than silently producing a
  fast-looking number over a wall-clock gap.
- **Totals two ways.** Per-thread counters are cross-checked against a shared
  counter; disagreement is a harness bug and invalidates the run that produced
  it.
- **Client saturation.** Client CPU time is measured against wall time; a point
  where the client is more than 90% busy is measuring the client, not the
  server, and is marked. Every point below is under 2%.
- **The device-ratio gate.** No layer may report a durable SYNC rate above what
  the device was measured to sustain, beyond that measurement's own error. The
  comparison is **syncs/sec against the device's own sync ceiling, not
  records/sec** (2026-08-10 group-commit interlude, T1): records per second
  only ever equalled the physical quantity because `Engine::submit` costs
  exactly one fsync per transaction with no batching, and that equality is
  what a group-commit primary path (N transactions under one fsync) breaks —
  a gate still comparing records/sec would refuse every healthy batched run.
  Each layer brackets the device either side of its own window and compares
  against the spread those two samples show. A gate this close to 1.0 cannot
  detect a violation smaller than its own measurement error, and does not
  claim to; it catches the class that matters — acking without syncing —
  which is an order-of-magnitude effect. **At the wire layer it applies to a
  COUNTED sync rate only** (T13, 2026-08-19): where a target reports no count,
  the rate would be `syncs_per_request × throughput`, which batching makes
  false, so it is withdrawn from the artifact rather than published and gated.
  Gating it would have tested the multiplier, not the system. Core and kernel
  count their own syncs in-process and are unaffected.
- **The bracket-stability gate.** The two device brackets either side of a
  window must agree to within **20%**. Past that they are not two samples of one
  quantity — the device's own capability moved *during* the measurement — so the
  rate has no stable denominator and the point is refused whichever bracket
  would have bounded it. This is independent of the device-ratio gate above and
  is checked even when that one passes: a plausible-looking ratio does not
  rescue a window whose denominator moved underneath it. The threshold is set
  from measured populations and the margin is narrow, which is stated rather
  than smoothed over: the worst spread a run this repo calls clean has produced
  is **15.7%** (and the core row in the table below is 14.0%), while the run
  this gate was added for produced **33.5%, 34.0% and 41.6%** at three of ten
  points after an unrelated build started mid-measurement. 20% is roughly
  forced by those two bounds — 15% would refuse the clean core row below.
- **Floors.** A window under one second, or under five operations, is refused
  rather than divided into a rate.

### Two disclosures that ride every wire number

**Closed-loop.** Each client thread issues its next request only after the
previous response arrives. A slow response therefore suppresses the arrivals
that would have queued behind it, which flatters tail latencies relative to an
open-loop arrival process. This is coordinated omission, and the tails below are
understated because of it.

**The kernel is single-threaded by design.** Rising connection counts mainly
measure queueing delay, not added capacity. The `bench-app` p50 at 256
connections below is 2.27 s against 8.8 ms at one connection, on flat
throughput; that is the design working as documented, not a defect the harness
found.

## Numbers of record — dev hardware, before group commit (NOT the launch claim)

**This table is the 2026-08-10 measurement, and it is the baseline the
group-commit section below is read against — not what today's binary produces.**
It is kept because it is the number group commit had to beat and because the
prediction's verdict below is argued from it. `scripts/bench.sh` on today's tree
reproduces the *method*, not these rows: the kernel and wire layers batch now.

| | |
|---|---|
| Hardware | Apple M4 Pro, Darwin 25.5.0 arm64, 12 cores |
| Filesystem | apfs |
| Sync semantics | `F_FULLFSYNC` via `sync_all` |
| Build profile | release (with redb's debug-assertions ON — a workspace override, see below) |
| Window | 5 s warmup + 30 s measure, per window — device, core, and each wire point. The kernel layer is count-driven instead: a fixed 50,000 requests with no warmup, 460 s here. |
| Repro | `scripts/bench.sh` |

On macOS every measured write is `F_FULLFSYNC`-durable — a full device cache
flush, drastically slower than a Linux server's `fsync`. These numbers
**undersell** a server deliberately rather than oversell it. The workspace also
pins redb's `debug-assertions` on even in release (the 2026-07-15 mode-skew
fix), so the store path here carries assertion cost a tuned build would not.

| layer | metric | value | repro |
|---|---|---|---|
| device | durable syncs/sec | **199** | `cargo run --release -p bench-harness --bin bench -- device` |
| device | durable appends/sec (WAL op shape) | **215** | as above |
| core | acked writes/sec | **215** | `… -- core --json` |
| core | log records/sec | **215** | as above |
| core | snapshot reads/sec | **2,650,516** | as above |
| core | device ratio | **0.83×** (brackets 222 / 258) | as above |
| kernel | acked writes/sec | **109** | `… -- kernel --json` |
| kernel | log records/sec | **217** | as above |
| kernel | device ratio | **0.84×** (brackets 258 / 242) | as above |
| wire · bench-app | acked req/sec, 1 → 256 conns | **111, 99, 103, 110, 112** | `… -- wire --target bench-app --json` |
| wire · bench-app | p50 latency, 1 → 256 conns | **8.8 ms, 38 ms, 149 ms, 563 ms, 2.27 s** | as above |
| wire · invoicing | acked req/sec, 1 → 256 conns | **199, 202, 201, 170, 185** | `… -- wire --target invoicing --json` |
| wire · invoicing | p50 latency, 1 → 256 conns | **4.9 ms, 19 ms, 76 ms, 348 ms, 1.34 s** | as above |

The full artifact, including p99/p999 and both bracket samples per point, is
`target/bench/report.json` after a run. This run reported no INVALID entries.

### The single most informative row is not in the table

Read the **log-records/sec** column down the layers:

| layer | records/sec |
|---|---|
| device (append-shaped ceiling) | 215 |
| core | 215 |
| kernel | 217 |
| wire · bench-app | 198 – 225 |
| wire · invoicing | 170 – 202 |

Four different code paths — a bare fsync loop, an in-process commit loop, the
full kernel with job execution, and a real HTTP server driven over TCP —
converge on the same number. Adding the kernel halves the *request* rate
(109 vs 215) precisely because each request then costs two durable records
instead of one, and leaves the *record* rate untouched. Adding HTTP, TCP,
session cookies and a child process costs almost nothing on top.

The system is fsync-bound end to end. Everything above the log is, at this
workload, free.

**Group commit is what breaks that convergence, and the break is the whole
point.** Post-batching the same column reads 222 at core — still a group of one
— and 5,292 at the kernel, because a kernel record rate is no longer pinned to
the device's sync rate. It is `records-per-sync × sync rate`, and batching moved
the first factor from 1 to as much as 64. The system is still fsync-bound; what
changed is how many transactions one fsync buys. The measurement is below.

## The prediction's verdict

The spec committed to testing one prediction: *the core write path measures at
≈1× the device's durable-sync rate — sync-bound, far below the headline claim on
any hardware.*

**Confirmed.** Core commits 215 records/sec against a device append ceiling
measured at 215–258/sec in the same invocation. The mechanism was not in doubt
and was visible in the source: `Engine::submit` was `wal.append` →
`wal.sync()` → `apply`, one durable sync per transaction, and the platform had
no group commit anywhere.

**The second half of that sentence stopped describing the code on 2026-08-15,
and the verdict survives the change — so the sentence is corrected here rather
than left for a reader to trip over.** The production commit path is now
`Db::begin_group` → N × `Group::stage` → `Group::commit`, and `Group::commit`
calls `Engine::submit_all`, which appends every staged record, syncs **once**,
then applies in seq order (`charpente-core/src/engine.rs`,
`charpente-core/src/db.rs`). `Engine::submit` survives only as the length-1
convenience `submit_all(&[payload])` and has no production caller. Core still
pays one durable sync per transaction, but now because `Db::transact` is a
*group of one*, not because the platform cannot batch — and the ≈1x reading
reproduces after batching at 222 records/sec against a 215–261/sec ceiling. What
batching changed is the kernel and the wire, measured under *Numbers of record —
group commit* below.

MANIFESTO §7 and README claimed "hundreds of thousands of transactions per second" on one
big box until 2026-09-22, when the claims audit (docs/LEDGER.md) replaced that headline
with this instrument's figure. This instrument measures **215/sec** for the canonical
transaction on this laptop. That gap is roughly three orders of magnitude, and naming it
plainly is the point of building the instrument.

Two things the gap is **not**:

- It is not a Linux-server number. `F_FULLFSYNC` on an Apple SSD is the
  slow end of durable; a server with a battery-backed controller does far
  better per sync. The launch numbers come from bare metal (spec ruling 4) and
  do not exist yet.
- It is not evidence about redb. See below.

**What closes part of the gap is group commit** — amortizing one sync over a
batch of transactions — and it shipped as M2 sub-project 2 on 2026-08-15. It
keeps ack-after-durable rather than trading it away: `stage` never touches the
WAL, every reply is held until after `commit` returns, and apply stays strictly
after sync, so no record is ever acked before it is durable. (The batch is not
durability-atomic — one straddling a segment boundary can leave a durable
prefix, since `Wal::rotate` syncs the old tail mid-append. Nothing was acked, so
no guarantee moves; DESIGN §2 carries it.) This harness sized it and the
result is below. It closes the *amortization* component of the gap and none of
the device-speed component — three orders of magnitude was never one problem.

### DECISIONS §7 trigger (a)

Trigger (a) is "benchmarks show redb limiting the headline throughput claim."
**These benchmarks do not show that on the path they measure, and the LSM engine
stays deferred.** That path is the *unbatched* one, and the scoping note at the
end of this section is where that stopped being the whole story.

The attribution is available rather than ambiguous, because the core layer sits
*at* the device ceiling: 215 records/sec against 215–258 device appends/sec. If
redb's materialization were costing anything material at this rate, core would
sit well below that ceiling instead of within measurement error of it. Reads
tell the same story from the other side — 2.65 million/sec, four orders of
magnitude above the write path, because reads never touch the log.

Stated with its limits, so this section is not read wider than it is: the core
layer bundles WAL append + sync + apply + store materialization into one number,
so this rules out redb as *the binding constraint at this workload on this
hardware*. It does not measure redb's cost in isolation, and it says nothing
about a workload whose store cost is not swamped by an fsync. A finer
attribution would need per-phase profiling inside the commit path, which this
instrument does not do.

**Superseded in scope on 2026-08-20, and correct as written for the workload it
was taken on.** Group commit is exactly the workload whose store cost is no
longer swamped by an fsync, and the per-phase profiling this paragraph says the
instrument does not do now exists — see *"Where a batched commit's time goes"*
below. On the batched path the store *path* holds more of the commit window
than the WAL path does as a **group**. The spec's pre-committed criterion,
however, is field-level and singular — "redb apply is the **largest single
non-idle phase** at batch cap" — and at the field level the largest phase in
every published run is still the durable sync, `wal_sync_io` at 40.5–41.2%,
against `gap_within_store`'s 39.6–40.1%. A counted phase ahead of a residual
one, on all three runs. **Trigger (a) therefore does not fire on the reading the
spec pre-committed to**, and the deferral holds on fresh evidence rather than on
the 2026-08-10 reading. Two readings of the criterion's own wording would reverse
that — "phase" as one of `submit_all`'s three blocks rather than one of the
fourteen trace fields, and "non-idle" as excluding the device-blocked fsync — and
**both reverse it by far more than the reading taken decides it.** The reading
taken decides *does not fire* by 0.4–1.5 points; the block reading fires by 13.7,
and the CPU-only reading fires by 28.3–37.1 once `wal_sync_io` leaves the
comparison. The choice of reading, not the closeness of any measurement, is what
settles this, and both alternatives are put to the maintainer in the draft rather than
settled here.
`DECISIONS.md` §7 is untouched pending the maintainer's sign-off,
per CLAUDE.md's reopen-don't-override rule; the draft re-reading is
`.superpowers/sdd/2026-08-19-phase-attribution/trigger-a-rereading.md`. Nothing
in the paragraphs above is withdrawn — the core layer really does sit at the
device ceiling, and that is reproduced below at 90.3–90.6% of its window inside
`wal_sync_io`.

**Superseded again the same day, and this time the ambiguity above dissolves rather
than being resolved.** That draft is marked superseded: it concludes on the
per-record apply path, which per-batch apply deleted. On the re-measurement — *Per-batch
apply — the store path amortized (2026-08-20)* below — **all three readings of the
criterion agree, and by wide margins instead of 0.4 points.** Field level, the sync
leads by ~71 points (72.4–73.4% against `gap_within_store`'s 0.23–0.26%); CPU-only,
`gap_within_store` is 1.2–1.4% of all-gap time and is not the largest residual either;
block level, the store path is 16.2–17.5% against the WAL path's 77.1–78.5%. Trigger (a)
does not fire under any of them. The 0.42× gap the section below set out to attribute has
its owner: **charpente's call pattern into redb — one write transaction and one read
transaction per record inside an already-amortized batch — not redb.** `DECISIONS.md` §7
is still the maintainer's alone.

## Numbers of record — group commit (2026-08-15)

Same instrument, same box, same workload; the binary batches now. **The claim
these numbers support, in the only form spec §8 permits:** group commit removes
the one-fsync-per-transaction ceiling, and on hardware whose fsync is slow
enough to keep a queue deep it recovers up to ~31x — and nothing at all at one
connection. Never *"group commit makes charpente 31x faster."*

**This device flatters group commit, and that conditioning travels with the
number wherever it is quoted.** A ~215–260/sec `F_FULLFSYNC` ceiling keeps
queues deep at high connection counts, and greedy drain converts queue depth
directly into batch size. A faster device drains queues faster, so queues are
shallower, so batches are **smaller**. The multiple below is therefore closer to
an upper bound for this mechanism than to what a server would show. The
connection sweep is that conditioning quantified rather than asserted: at one
connection the batch is one and the win is 1.02x. The bare-metal Linux run stays
owed (sub-project 1 spec ruling 4) and is the correction that will resize this
result.

**Provenance, because it bounds what may be quoted.** Two full matrix runs on
2026-08-15, windows 14:12:08–14:21:25 and 14:24:00–14:33:02 EDT, artifacts
`task-10-report-run{1,2}.json` under `.superpowers/` (gitignored, so this
document is the durable copy). **Neither run is green on its own** — the box was
not quiet and the bracket-stability gate refused a different layer in each:

| layer | run 1 | run 2 |
|---|---|---|
| core | green (bracket spread 17.65%) | refused (23.04%) |
| kernel | refused (46.05%) | green (17.61%) |
| wire · bench-app 1c | refused (24.9%) | green |
| wire · bench-app 4c | green | green |
| wire · bench-app 16c | green | refused (20.2%) |
| wire · bench-app 64c, 256c | green | green |
| wire · invoicing 1c | green | green |
| wire · invoicing 4c / 16c / 64c / 256c | refused | refused |

Every figure below comes from a point the gate passed, and **no point mixes
runs**: its throughput, its sync rate and its latencies all come from the same
window. That rule is load-bearing rather than tidy — run 2's `bench-app` 64c and
256c points carry p99→p999 excursions of 9.0x and 3.9x that neither the bracket
gate nor the heartbeat guard saw, so a run-1 throughput published beside a run-2
tail would be a composite of two different machines. Both runs exited non-zero;
on this matrix, **as the harness stood on 2026-08-15**, `invalid: []` was
unreachable, for the reason the invoicing note below gives. T13's ruling (b)
removed that: a derived sync rate is no longer gated, so those four invoicing
refusals would not fire on today's harness and `invalid: []` is reachable again.
The green map above is the record of what those two runs did, not a statement
about the current instrument.

### The kernel layer — the primary evidence

Both operands are counted in-process here, which is why this is the headline and
the wire numbers are corroboration.

> **The "after" column is the 2026-08-15 binary and has been superseded twice over
> by per-batch apply.** Measured on a quieter box on 2026-08-20 the same arm reads
> 6,224–6,265 acked writes/sec and 12,448–12,530 log records/sec at a `device_ratio`
> of 0.766–0.772 — see *Per-batch apply — the store path amortized* below, which
> carries its own interleaved baseline. This table is left as the record of its own
> two runs, which is how every dated table in this document is treated.

| metric | before | after | |
|---|---|---|---|
| acked writes/sec | 109 | **2,646** | 24.3x |
| log records/sec | 217 | **5,292** | 24.4x |
| durable syncs/sec | 217 | **85** | |
| device ratio (syncs ÷ ceiling) | 0.84x | **0.36x** | |
| 50,000 canonical requests | 460 s | **18.9 s** | |

From run 2, the green kernel window. Run 1 was refused by the bracket gate and
agreed anyway (5,697 records/sec, 92 syncs/sec, 17.55 s), which is an
observation, not a second measurement. "Before" reads syncs off the record rate
because pre-batching the two were the same quantity — one record, one fsync.

`jobs_done == requests_total == 50,000` in both runs. The dual-write invariant
holds under batching, so this is not fewer syncs bought by dropping records.

**Amortization is argued from two sides, because the ceiling test alone cannot
establish it.** A sync-skipping engine also reports a low sync rate, so "syncs
fell" is consistent with both the feature and a durability bug. The two bounds
together are not:

- **Every counted sync rate stays below the device ceiling.** The largest
  counted ratio anywhere in either run is **0.9388** (`bench-app`, 1 connection,
  run 2). Nothing acked faster than the device could sync.
- **The batch factor stays below its cap.** The kernel commits **61.96 records
  per durable sync** — 61.9602 in run 1 and 61.9614 in run 2 — against
  `MAX_BATCH = 64`, which is enforced by an assertion in `Group::stage` that
  stays on in release. A skipped sync would show a factor above the cap, not
  below it.

The reconciliation closes to the record: the same fixed workload paid **1,614 ±
1 durable syncs in both runs**, and 2 arms × ⌈50,000 / 64⌉ = 1,564 of those are
batch syncs, the remaining ~50 being store checkpoints and `.horizon` writes
that the kernel's unscoped counter also tallies. That unscoped counter is why
61.96 is a **lower bound** on the true batch factor: the wire's counter is
`wal/`-scoped and the kernel's is not, while both divide by the same
append-shaped bracket.

### The wire layer — the connection sweep

`bench-app` only. Its sync rate is COUNTED through `/__syncs`; its record rate
is derived at 2.0 × throughput, so the records-per-sync column is a derived
numerator over a counted denominator.

| conns | acked req/sec | vs. before | durable syncs/sec | syncs ÷ ceiling | records/sync | p50 | p99 | run |
|---|---|---|---|---|---|---|---|---|
| 1 | 113 | 1.02x | 226 | 0.94x | 1.0 | 8.2 ms | 17 ms | 2 |
| 4 | 475 | 4.80x | 238 | 0.92x | 4.0 | 8.0 ms | 13 ms | 1 |
| 16 | 1,590 | 15.44x | 199 | 0.76x | 16.0 | 10.0 ms | 19 ms | 1 |
| 64 | 3,462 | **31.47x** | 108 | 0.42x | 64.0 | 17.2 ms | 41 ms | 1 |
| 256 | 2,792 | 24.93x | 88 | 0.41x | 63.2 | 85.7 ms | 175 ms | 1 |

"vs. before" is against the pre-group-commit table's `111, 99, 103, 110, 112`
req/sec at the same connection counts. The `syncs ÷ ceiling` column is computed
here from `syncs_per_sec` and the point's own brackets; it is **not** the
artifact's wire `device_ratio`, which is the record ratio (method section
above).

**Read the curve, not the peak.** The win exists only where the queue is deep
enough to fill a batch — 1.0 records per sync at one connection, 4.0 at four,
16.0 at sixteen, the cap at sixty-four. Past that, 256 connections buy queueing
delay rather than capacity (the kernel is single-threaded, as the disclosures
above say): throughput turns over, the batch falls back off its cap to 63.2, and
the p50 goes to 85.7 ms. One point of the curve quoted alone is the thing this
section exists to prevent.

**Records/sync at 256 connections in run 2 reads 64.17, over a cap of 64.** That
is the derived numerator's error, not a batch that broke its bound — the
denominator is counted, the numerator is `2.0 × throughput`, and the assertion
that enforces the cap runs inside the process. It is left visible here because
it is the cleanest evidence in the artifact for which half of the wire ratio is
evidence and which half is arithmetic.

### `examples/invoicing` was refused at every contended point, and the refusal was replaced rather than relaxed

Eight of its ten points across the two runs are INVALID and the harness was
right to refuse them **on the evidence it had at the time**. invoicing mounts no
`/__syncs`, so its sync numerator falls back to 1.0 × throughput — and group
commit is exactly what makes that multiplier unsound. The harness read
2.06x–30.49x the device ceiling and refused its own numerator, which is
precisely what the owed-work paragraph in `wire_accounting.rs` predicted it
would do. Only the 1-connection point is green (215 and 226 req/sec across the
two runs), because a batch of one is where the multiplier still holds. **No
invoicing speedup is published here.** Its pre-group-commit 1-connection
baseline row is separately withdrawn — last section.

**What changed on 2026-08-19 (T13, maintainer ruling (b)), and why this is not a
relaxation.** Refusing an unsound number every single time is not a gate: a
check that must fire teaches a reader to skip refusals, and `invalid: []` had
become unreachable, so a genuine regression in this matrix would have looked
exactly like the expected failure. The instrument no longer computes that
numerator for publication at all — a derived sync rate is WITHDRAWN (`null` in
the artifact, `n/a (derived, unsound under batching)` in the human render) and
reaches no gate, while a COUNTED rate is gated at exactly the strictness it
always was. Nothing was widened: `RATIO_TOLERANCE_FLOOR` is untouched, and a
counted WAL sync rate above the counted WAL ceiling still refuses. The four
invoicing refusals recorded above would therefore not fire today, and the
absence of a sync figure beside invoicing's throughput is the point — it says
the harness cannot see that quantity from outside the process, which is true,
where the old refusal said it could see it and disbelieved what it saw.

**What is still owed, unchanged by the above.** A counted sync rate for
`examples/invoicing` needs a server-reported counter it does not have. Option
(a) of T13's investigation costs the example its single-dependency-on-`charpente`
property (`CountingDisk` lives in `bench-harness`), needs an unauthenticated
introspection route in an app whose every other route carries `auth`, and
instruments the one target whose evidentiary value is that it is a stock,
uninstrumented real application. It was investigated and deliberately not taken;
withdrawal is the honest interim, not a substitute.

### Core is unchanged, and that is the correct result

| metric | before | after |
|---|---|---|
| acked writes/sec | 215 | 222 |
| log records/sec | 215 | 222 |
| device ratio (syncs ÷ ceiling) | 0.83x | 0.85x |
| snapshot reads/sec | 2,650,516 | 2,527,819 |

From run 1, the green core window. `Db::transact` is a group of one —
`begin_group`, one `stage`, `commit` — so a serial loop has nothing to
amortize; batching acts through `Group::commit`, which is what the kernel calls
when a step drains more than one item. A core layer that had "improved" here
would mean the batch-of-one path had stopped being the pre-batching path, which
spec §3 makes an acceptance criterion rather than a win.

### What this measurement does not establish

- **Not a platform claim.** DECISIONS §6's measure-first discipline is satisfied
  on the mechanism and **not** on the platform: MANIFESTO §7's bet is about a
  server and no server has been measured. The three-order gap named above has
  two components, device speed and amortization; only the second is addressed
  here.
- **Not a settled box.** The bracket instability that refused a layer in each
  run is **undiagnosed**. A foreign workload was observed on the machine during
  the session, but it post-dates run 1's refusals by at least 2m43s and cannot
  explain them. Both headline points are also the closest passing points to
  refusal in the whole matrix (17.65% and 17.61% against a 20% ceiling, and
  against the 15.7% worst clean spread this document records elsewhere).
- **Not a latency result.** The closed-loop disclosure above applies unchanged,
  and batching raises what it hides: up to 64 requests now share one fsync, so a
  request's tail is a property of the batch it landed in. The two run-2
  excursions named under Provenance are the visible edge of that and were seen
  by no gate.

## Where a batched commit's time goes — per-phase attribution (2026-08-20)

> **The kernel column below measures a code path that no longer exists** —
> `Store::apply` opening one redb write transaction, and one read transaction, per
> record. Per-batch apply replaced it the same day, and *Per-batch apply — the store
> path amortized (2026-08-20)* below re-measures both arms against a fresh
> interleaved baseline. `gap_within_store` goes from 39.6–40.1% of the kernel window
> to 0.23–0.26%, and the `device_ratio` from 0.42× to 0.77×. **This section is
> superseded, not withdrawn**: its figures come from its own windows, they were
> correct for the binary they were taken on, and the reading it argues is what
> pointed at the change. The core (batch 1) column is unaffected by construction and
> was separately re-measured as a control.

Reproduce with `cargo run --release -p bench-harness --bin bench -- kernel --json
--requests 50000 --overhead-ns-per-op 586` (and `-- core --json
--overhead-ns-per-op 586` for the batch-1 column); the overhead figure itself
comes from `bench kernel --trace-overhead`.

The connection sweep above leaves one number unexplained. At 64 connections the
batch is exactly at `MAX_BATCH`, p50 is 17.2 ms, and the device is **58% idle**
— `syncs ÷ ceiling` of 0.42x. That section explains the *256*-connection
turnover and does not attribute the 64-connection gap at all. This section
attributes it.

**The answer, before the method — at two levels, which do not agree, and the
disagreement is the result.**

*Field by field.* The durable sync is still the largest single phase at batch
≈62: `wal_sync_io` at **40.48 / 40.53 / 41.15%** of the window, with
`gap_within_store` — the store-side apply residual — second at **40.05 / 39.81 /
39.62%**. Group commit cut the sync's share from ~90% to ~40%; it did not
displace it from first place, and the two are **0.42 / 0.72 / 1.53 points
apart**.

*Grouped into `submit_all`'s three blocks.* **The store path holds 55.1–55.9%
of the commit window and the WAL path 42.1–43.0%, while everything outside the
commit path — the single-threaded kernel loop, dispatch, the handler, job
execution — holds 1.27–1.30%.** On the unbatched path the same instrument reads
91.3–91.5% WAL and 7.95–8.17% store.

**The prediction this task was set up against is falsified, which is a result in
its own right.** The spec fixed a reference point before the run: the device
ceiling of 215 appends/sec implies ~4.65 ms per append+sync, "amortized across a
full batch that is ~73 µs per record — so at 64 connections **the fsync accounts
for a small minority of the per-record budget**, and the attribution's job is to
say what holds the rest." Measured at batch ≈62 the per-record budget is **141.06
µs**, of which `wal_sync_io` is **57.09 µs — 40.5%** and WAL append + sync
together are 59.21 µs — **42.0%**. The arithmetic was good (73 µs predicted
against 59 µs measured, right order and on the conservative side); the
characterization was not. **After being amortized 62×, the durable sync is not a
small minority of the per-record budget — it is the largest single item in it**,
and the "rest" the attribution was built to explain is smaller than the question
assumed.

What is settled either way: group commit did **not** move the bottleneck to the
kernel's single-threaded serialization, which is ~1.3% of the commit window here
and ~1% in every machine state measured below. What it produced instead is a
window with **two comparable occupants** — one durable sync and the apply run
that follows it — and which of the two "leads" depends on whether you count
fields or blocks. The 0.4–1.5-point field-level margin is well inside this
instrument's own noise amplitude (5.5% of the window, below), so at the field
level the ordering is not resolvable in either direction. The 13.7-point group
margin sits outside that amplitude and is real — but it belongs to a grouping,
and the criterion the trigger-(a) note above is read against asks about a single
phase. Both readings are published here so the difference is visible rather than
chosen.

### How the phases are measured, and why no clock went into the core

Hard rule 1 forbids a wall clock inside `charpente-core`, so `Engine::submit_all`
is not timed from the inside. It does not have to be. redb is mounted behind
charpente's own `Disk` trait — `DiskBackend` implements redb's `StorageBackend`
over a `File` (`charpente-core/src/table.rs`) — and the WAL goes through the same
trait, so **every byte either one touches crosses a seam the harness already
owns.** The harness wraps `ProdDisk` in a `TracingDisk`
(`crates/bench-harness/src/tracing_disk.rs`) that records `(path class, op kind,
start, end)` per call and decides nothing; all arithmetic lives in
`phase_accounting.rs`, which the tracer never calls.

Two facts turn the recording into an attribution. First, the op *pattern*
recovers the phases with no core change: `submit_all` is N appends to `wal/`, one
`wal/` sync, then N applies against `tables.redb`, so a path-class transition is a
phase boundary. Second — the load-bearing one — **the gaps between recorded ops
are attributable only because the arm is single-threaded.** The core and kernel
arms are in-process and serial; the wire arm is not, and `attribute` refuses an
overlapping trace by name rather than publishing a share nobody could defend.

The partition is exact by construction and asserted: the fourteen fields sum to
`window_end_nanos - window_start_nanos` on every run, and a window stamped from
the wrong place is caught from two directions — an event straddling a boundary is
refused, and a window wider than the caller's own independently-measured
`Instant` elapsed time is refused (`window_brackets_measured_section`).

Two arms, chosen for the contrast the question needs. **core — batch 1**:
`Db::transact` is a group of one, so one durable sync per record; this is the
workload the 2026-08-10 trigger-(a) reading was taken on. **kernel — batch ≈62**:
the kernel drains what is ready and commits it as one group, at 62.0 log records
per durable sync in every run below — the same quantity the group-commit section
above publishes as 61.96, and a **lower bound** for the same reason it gives
there: `kernel_bench`'s sync counter is unscoped and tallies store checkpoints
and `.horizon` writes alongside batch syncs. It is used here only to establish
that every run below committed the same batch shape, never as a denominator for
a phase share. The wire arm is not instrumented — it is multi-threaded and out of
process, so its trace would be refused rather than published.

### The instrument's own cost: below the noise floor of n=9, and not "0 ns/op"

`bench kernel --trace-overhead` runs the kernel arm alternately with the trace
recording and passed through, and reports **CPU** time per pair — a descheduled
process accumulates wall clock it never spent computing, and instrument overhead
is compute. Three invocations, nine alternating pairs, every one reported:

| invocation | ns of CPU per recorded op, per pair | cpu/wall |
|---|---|---|
| 1 | −32.2, −211.3, +60.6 | 0.49–0.50 |
| 2 | −1285.2, +68.6, +585.9 | 0.49–0.58 |
| 3 | +139.7, −63.4, +292.1 | 0.50–0.52 |

Pooled: n=9, mean **−49.5**, median +60.6, range **[−1285.2, +585.9]**, four
pairs negative. Dropping the single pair whose two runs disagree in `cpu/wall`
(invocation 2's first — the exclusion criterion is `run_trace_overhead`'s own
doc, not hindsight) gives n=8, mean +105.0, range [−211.3, +585.9], three
negative. **Both are published because the verdict is identical either way, which
is the only thing that makes the exclusion safe to mention.**

**The result is that the trace's own cost is below this machine's noise floor at
n=9 — not that it is zero.** A negative pair means passthrough measured slower
than recording, which no real cost produces; four of nine is noise, not a small
effect. Task 4's `--trace-overhead` result (range [−770.8, +619.9] on a contended
box) is improved on but not resolved.

Every phase block below is therefore published with
`phases_overhead_gated: true`, `phases_overhead_gate_ns_per_op: 586` — the high
end of the observed range — and `phases_overhead_gate_resolvable: false`. 586
ns/op is a **noise amplitude, not a measured cost**, so the refusals it produces
mean *this machine cannot certify these phases at that amplitude*, never *the
instrument is too expensive*. At 586 ns/op the gate refuses **every** IO phase of
**every** published kernel run — `wal_sync_io`, the largest field in that column,
included — and every IO phase of the core arm **except its own `wal_sync_io`**
(plus `store_write_io` on core run 2, which clears the threshold by a hair). The
kernel column is published entirely uncertified at that amplitude; that is what
each artifact's `invalid` array says, and the table below now carries the gate
outcome per row so the two statements cannot drift apart. The gap fields are
outside the gate by design, because an IO phase has a referent outside the trace
and a gap is defined as a residual.

That bound is worth stating in the direction that matters, and **it does not
spread across the fourteen fields.** 586 ns/op × 1.334 M recorded ops is 782 ms
against a 14.1 s kernel window — 5.5% of the window — but two facts about the
instrument decide where it lands, and both are in the code's own words.
`Trace::record` samples `end` *before* the mutex-guarded push, so recording's own
cost falls into the gap that FOLLOWS an op and never into the IO phase it timed
(`tracing_disk.rs`; `phase_accounting`'s gate-scope doc: "by construction … it
becomes part of what that gap IS"). And the ops are not evenly distributed:
100,000 log records at 62.0 records/sync is ≈100 k WAL appends plus ≈1.6 k WAL
syncs, so ≈102 k of the 1.334 M recorded ops are WAL ops and **≈92% are on
`tables.redb`**. Roughly 92% of the bound therefore lands in one field:
**≈720 ms, or 12.7% of `gap_within_store`** and ≈5.1 points of window — and
`gap_within_store` is the one field the gate never checks.

Correcting for it moves the reading against the store side, not toward it.
Subtract 720 ms from `gap_within_store` and from the window and run 1 reads
store path ≈53.5% against WAL ≈44.4%; at the field level `wal_sync_io` goes to
≈42.7% against `gap_within_store`'s ≈36.8%, so the field-level margin **widens**
from 0.42 points to ≈5.8 on run 1. The correction can only push that way,
because the sink is the store-side residual.

The bound is generous, and one field says so arithmetically: ≈100,000 append
recordings at 586 ns is ≈59 ms of claimed cost against a `gap_within_wal` that
totals 22.4 ms in run 1 — larger than the whole field it would have to land in.
That is what "noise amplitude, not a measured cost" means when it is spent. It
is still the figure every block is gated at, because publishing against the
generous end is the conservative choice.

What survives all of it: 782 ms cannot convert a 1.3% phase into a 40% one, so
the kernel loop's ~1.3% and the 54-point gap over it stand, as does the 13.7-point
group margin. The 0.4–1.5-point margin between the two largest *fields* does
not survive it, in either direction — which is why this section reports those two as
comparable rather than ranked, and why the gate refusing them is the gate being
right rather than strict.

**A correction to Task 4's own reading, recorded because it was wrong in this
document's working notes and would otherwise be inherited.** Task 4 saw
`cpu/wall` of 0.41–0.52 and read it as contention: "this process got roughly half
a core." The runs above read 0.49–0.52 across three invocations on this box. An
earlier draft added "on a box sampled at 91.9–93.0% idle with no process over ~5%
CPU"; **that is withdrawn for the same reason as the idleness gate at the end of
this section** — no per-run idle sample was transcribed, and the top-5 `%CPU`
lists that *were* recorded show single processes at 37–57% either side of some
overhead windows. The correction does not need it. **0.50 is this arm's
structural signature, not a contention read** — the kernel arm spends about half
its wall time blocked inside `fsync`, which burns no CPU, and the same 0.49–0.52
appears on contended runs and quiet ones alike. The contention read that survives
is the *spread* between the two arms of a pair, not the level of either.

### The table

One row per phase, share of that arm's own measured window, **all three
observations shown rather than an average**. Nanosecond totals are in the JSON
artifact; shares are what the question is about.

| phase | core, batch 1 — % of window (3 obs) | kernel, batch ≈62 — % of window (3 obs) | provenance of the ns total the % is taken from | overhead gate at 586 ns/op — core · kernel |
|---|---|---|---|---|
| `wal_append_io` | 0.86 / 0.95 / 0.80 | 1.50 / 1.75 / 1.68 | counted (traced IO) | refused 3/3 · refused 3/3 |
| `wal_read_io` | 0.00 / 0.00 / 0.00 | 0.00 / 0.00 / 0.00 | counted; zero by design on the steady-state commit path | not gated (phase is exactly zero) |
| `wal_sync_io` | **90.60 / 90.28 / 90.51** | **40.48 / 40.53 / 41.15** | counted (traced IO) | **passed 3/3** · **refused 3/3** |
| `store_write_io` | 1.98 / 2.21 / 1.99 | 11.53 / 11.49 / 11.21 | counted (traced IO) | refused 2/3 (passed on run 2) · refused 3/3 |
| `store_read_io` | 0.00 / 0.00 / 0.00 | 0.00 / 0.00 / 0.00 | counted (traced IO) | refused 3/3 · refused 3/3 |
| `store_sync_io` | 0.02 / 0.01 / 0.01 | 1.33 / 1.33 / 1.31 | counted (traced IO); checkpoints only | refused 3/3 · refused 3/3 |
| `other_io` | 0.01 / 0.01 / 0.01 | 0.64 / 0.65 / 0.64 | counted (traced IO); the `.horizon` breadcrumb | refused 3/3 · refused 3/3 |
| `gap_within_wal` | 0.01 / 0.02 / 0.02 | 0.16 / 0.15 / 0.15 | residual between two traced ops | outside the gate by design |
| `gap_wal_to_store` | 5.90 / 5.89 / 6.04 | 2.93 / 2.95 / 2.90 | residual | outside the gate by design |
| `gap_within_store` | 0.05 / 0.06 / 0.05 | **40.05 / 39.81 / 39.62** | residual | outside the gate by design — and the sink for ≈92% of the instrument's own bound |
| `gap_store_to_wal` | 0.54 / 0.55 / 0.55 | 1.30 / 1.28 / 1.27 | residual | outside the gate by design |
| `gap_other` | 0.02 / 0.02 / 0.02 | 0.06 / 0.07 / 0.06 | residual | outside the gate by design |
| `lead_in` | 0.00 / 0.00 / 0.00 | 0.01 / 0.00 / 0.01 | residual (window edge) | outside the gate by design |
| `tail` | 0.00 / 0.00 / 0.00 | 0.00 / 0.00 / 0.00 | residual (window edge) | outside the gate by design |
| **window** | 30.004 / 30.001 / 30.004 s | 14.106 / 14.042 / 14.434 s | counted | — |
| **traced ops** | 102,963 / 102,391 / 102,979 | 1,334,073 / 1,333,354 / 1,333,692 | counted | — |

Every figure in the "counted" rows is a sum of durations the tracer timed at the
`Disk` boundary. Every "residual" row is *the time that was not any traced op* —
measured as a subtraction, which is exactly what makes the reading below an
inference rather than a measurement. **The two percentage columns are derived**
(a counted phase over a counted window), which is why the provenance column
labels the ns total behind the percentage rather than the percentage itself; no
share here is built on the sweep table's `records/sync`, which is already a
derived numerator over a counted denominator, and **no ratio here crosses
layers.**

**The gate column is provenance too, and it is why the two largest kernel rows
are printed without a winner.** The gate outcome is per row and per run, so it
belongs beside the number rather than in prose that can drift from it: at 586
ns/op the kernel arm's `wal_sync_io` — the largest field in that column — is
refused on all three runs, exactly like every other kernel IO row, while the core
arm's `wal_sync_io` passes on all three. Every published kernel observation
therefore exited non-zero, by design. A refusal means *this machine cannot
certify this phase at that amplitude*; it does not withdraw the number, and the
`invalid` array in each artifact carries the same list.

Both arms' throughput for the same windows: core 221.6 / 220.7 / 221.5 records/s
at `device_ratio` 0.891 / 0.902 / 0.929; kernel 7,089 / 7,121 / 6,928 records/s
at `device_ratio` 0.429 / 0.425 / 0.419, **62.0 log records per durable sync in
all three**. These are new observations on a quieter box than the 2026-08-15
matrix, and they do **not** revise its rows — that table's figures come from its
own windows and stay as measured.

### The reading: which gap is redb, and which is the kernel

This is the inference the spec called the primary design requirement, and it is
argued here rather than encoded in a field name. `phase_accounting`'s module doc
is explicit about why: "This module reports where the time went. It does not
decide whose CPU runs during a gap — that reading belongs in `docs/BENCH.md`
where it can be argued with, not buried in a field name or a test message."

The separation the trace supports is **positional**. It says where in the commit
path the process was, and from that infers whose code was most likely running:

- **`gap_within_store` is the redb-side candidate.** Between two consecutive
  `tables.redb` ops, inside one batch's apply run, the stack is `Store::apply`
  and redb beneath it — `begin_write`, the B-tree descent, page allocation and
  dirtying, the `Durability::None` commit — plus charpente's own per-record
  dispatch through the `Schema` registry. The kernel loop cannot run here; it is
  blocked inside `Group::commit`.
- **`gap_store_to_wal` is everything OUTSIDE the commit path** — last store op of
  one batch to first WAL append of the next. That is where the kernel loop lives:
  dispatch, the handler, job execution, response construction, ready-set
  scheduling — but **not** HTTP decode, which this arm does not do at all
  (`kernel_bench` pushes pre-built `Request` structs), so no decode cost is being
  claimed here. It is the field that answers the kernel-serialization candidate
  separately from redb, and it reads **1.27–1.30%** of the window.
- **`gap_wal_to_store` is the sync→apply transition**, paid once per batch rather
  than once per record — 2.90–2.95% at batch ≈62 against 5.89–6.04% at batch 1,
  which is amortization behaving exactly as it should.
- **`gap_within_wal` is WAL framing CPU** between two appends of one batch.

Grouped that way, the batched commit window is **store path 55.1–55.9%, WAL path
42.1–43.0%, outside the commit path 1.27–1.30%**, with the remaining ~0.7% in
`other_io`, `gap_other` and the window edges. Against batch 1: WAL 91.3–91.5%,
store 7.95–8.17%, outside 0.54–0.55%.

**So the 58% idle device at batch cap is not the kernel's serialization**, and
the balance sits between the durable sync and `Store::apply` rather than in any
one of them. The spec named four candidates for that gap; this measurement puts
the kernel loop at ~1.3% of the commit window and the WAL append at ~1.7%, leaves
the wire edge unmeasured by construction, and splits the remainder ~40/40 between
`wal_sync_io` and `gap_within_store`.

**The transfer from this arm to the sweep's 64-connection point needs its own
argument, and there is one.** The 58% figure is the *wire* sweep's; this arm has
no TCP and pushes pre-built `Request` structs, so two of the spec's four
candidates — the wire edge, and whatever serialization the wire edge adds — are
absent here by construction. What licenses the transfer is published two pages
above and is worth citing here rather than assuming: the kernel arm independently
reproduces a `device_ratio` of **0.419–0.429**, the same 0.42x the sweep records
at 64 connections, **with no wire at all**. The wire edge is therefore not
required to produce the gap. That does not prove it contributes nothing at 64
connections; it establishes that the gap survives its removal, which is the claim
this section needs.

Two things sharpen that, and one weakens it.

**Sharpening (1): the store-path cost per record FELL under batching, while its
share rose.** Core spends 359–370 µs of store-path time per log record; kernel
spends 78.0–79.5 µs. The spec's §2 argument — that redb's share of a commit rises
with batch size because `Store::apply` opens a write transaction per record while
the fsync is amortized 62× — is confirmed for the *share* and falsified for the
*absolute cost*, which is a better result than the argument predicted. **The
mechanism is amortization of the sync→apply transition, not cache warmth**, and
the decomposition says so — per log record, from run 1 of each arm (the other two
runs of each are within a few percent):

| field | core (batch 1) | kernel (batch ≈62) | Δ |
|---|---|---|---|
| `gap_wal_to_store` | 266.5 µs | 4.14 µs | **−262.3** |
| `store_write_io` | 89.5 µs | 16.3 µs | −73.2 |
| `store_sync_io` | 0.8 µs | 1.9 µs | +1.1 |
| `gap_within_store` | 2.0 µs | **56.5 µs** | **+54.5** |

262 of the 280 µs fall — 94% of it — is `gap_wal_to_store` alone, and *per batch*
that field is 266 µs at batch 1 against 257 µs at batch ≈62 — one fixed cost
divided by 62,
which is the same amortization the bullet two above already names. Meanwhile the
field this section reads as redb's compute, `gap_within_store`, **rises 27.7× per
record** under batching (2.04 → 56.50 µs). Cache warmth does not predict that; per-batch
amortization predicts all of it. This is a per-record derivation (window ÷
counted records) across two arms with different workload shapes — the kernel arm
commits two records per request, the core arm one — so treat it as an
order-of-magnitude statement, not a coefficient.

**Sharpening (2): `gap_within_store` behaves like CPU under a CPU load, which is
evidence it *is* CPU.** Under 24 synthetic spinners (below), the kernel arm's
`gap_within_store` rises from 39.6–40.1% to 46.6–55.4% of the window while
`wal_sync_io` falls from ~40.5% to ~19.7%. Time that was idle or device-bound
would not grow when cores are taken away. Time that is compute would, and does.

**Weakening: `gap_within_store` is a residual, and residuals do not name their
occupants.** redb's in-memory work never reaches the `Disk` boundary at all, so
it is only ever visible here, and inside this field it cannot be separated from
allocator time, page-fault time, or charpente's own `Schema`-registry dispatch
and row serialization. The instrument times IO directly and CPU only by
subtraction, and a subtraction cannot say what it subtracted. **Reading
`gap_within_store` and `gap_wal_to_store` as "redb's apply work" is a gloss on a
positional argument, not a measurement**, and the next measurement that would
sharpen it is a CPU profile of the apply path, which this instrument does not do.

### Three controls

**1. The loaded box, and the gate defect a quiet-only run would have hidden.** The
protocol required both arms on a loaded box as well as a quiet one, on the
`MIN_MEASURED_WINDOW` precedent: a loaded box makes some plausibility gates
*pass*, so deferring the smoke to a quiet machine is what hides that class of
bug. The load is synthetic and deliberately CPU-only — **24 `awk` spinners, twice
the 12 cores, with no filesystem access of any kind**, because a disk-heavy load
would perturb the very `Disk` boundary the instrument measures.

It reproduced the precedent exactly. At 586 ns/op the overhead gate refuses the
kernel arm's `wal_sync_io` on every quiet run — 782 ms of overhead against a
threshold of 10% of the phase, i.e. 569–594 ms — and **passes it on loaded run 2**
(alongside `store_write_io`), where contention stretched the window to 43.7 s and
the sync phase to 8.36 s, clearing the 836 ms threshold by 55 ms. Nothing
about the instrument got cheaper; the machine got slower, and a threshold defined
as a fraction of a measured phase moved with it. A quiet-only run would have
recorded that gate as uniformly strict.

The loaded runs also push the *device-ratio* gate toward its limit from the other
side: the core arm reads 0.968 / 0.971 / 0.973 loaded against 0.891 / 0.902 /
0.929 quiet, because CPU contention barely touches an fsync-bound write loop
while it collapses the read loop in the same window (2.24–2.25 M reads/s quiet,
448 K–898 K loaded). The bracket-stability gate did not fire in either arm — the
device is indifferent to CPU load, which is the correct behaviour and worth
having observed rather than assumed.

**2. The machine's own state, which moves the share and not the kernel loop.**
The same shipping *configuration* — two separate compilations in two target dirs,
not one binary — on the same 50,000-request workload, run before and after the
24-spinner arm, reads materially differently: 14.04–14.43 s per window before,
17.62–21.16 s after. The most likely cause is thermal — the spinners ran every
core flat out for twelve minutes on a laptop — and the correct response is not to
pick a number but to report what the share does across states:

| machine state | store path | WAL path | outside the commit path |
|---|---|---|---|
| quiet, before the loaded arm (3 obs) | 55.05–55.86% | 42.13–42.98% | 1.27–1.30% |
| quiet, after the loaded arm (6 obs) | 56.95–64.47% | 33.35–40.81% | 1.08–1.29% |
| 24 CPU spinners (3 obs) | 73.67–76.27% | 21.42–23.43% | 1.34–2.51% |

**The store path is the largest *group* in every state, and the kernel loop is
about 1% in every state.** The exact share is machine-dependent and is not a
constant; the group ordering is not close in any state.

**The single-*field* ordering, which is what the pre-committed criterion asks
about, is not state-stable and is worth recording as such.** In the published
quiet era `wal_sync_io` leads `gap_within_store` on all three runs (40.5–41.2%
against 39.6–40.1%). In the post-thermal era `gap_within_store` leads in five of
six runs, and under 24 spinners it leads in all three — because contention adds
CPU time to a residual while leaving an fsync alone. Those two eras are published
here as *controls* on a degraded machine, not as the measurement; the table above
publishes the quiet pre-heat era, which is both the fastest and the least
favourable to a store-side reading — the conservative choice. The honest summary
is that a 0.4–1.5-point field-level margin is not a stable fact about this
system in either direction, and no verdict should be built on its sign.

**3. redb's debug assertions, and how much of the store path they are.** This
workspace forces `[profile.release.package.redb] debug-assertions = true` on
purpose, to keep the seed-replay promise identical across build modes and redb's
own asserts live in production. Every published figure above is taken under it.
It is, however, a *charpente* choice rather than a property of redb, so a verdict
that reads "the store path is the bottleneck" owes an answer to "how much of that
is the flag?"

Rebuilt with `--config 'profile.release.package.redb.debug-assertions=false'` in
its own `CARGO_TARGET_DIR` and **interleaved in time with a control build of the
shipping configuration**, because control 2's finding above is that a control
from another era measures the era rather than the flag.

**The probe's build provenance is not verifiable from the record, and that is
stated here rather than glossed.** The run log records the three binary paths and
every invocation, but no `cargo build` command for the probe or its control; the
only machine-readable provenance field in the artifact, `build_profile`, reads
`release (redb debug-assertions on, workspace override)` on **all eleven runs**,
because it is a literal keyed off the *harness's* own `cfg!(debug_assertions)`
and cannot track a per-package override at all; and both probe target dirs have
since been deleted, so it cannot be re-run. An earlier draft of this section
claimed the flag was "verified at the rustc invocation" — **that check has no
record and the claim is withdrawn.** What the record does support is a complete
timing separation between two eras of binaries built for the purpose, which is
suggestive and is not the same thing.

**Nothing above depends on this probe.** The published table, the phase shares,
and the trigger-(a) re-reading all rest on the shipping-configuration runs; the
probe is a sensitivity observation with unverifiable build provenance, reported
for what it is worth to a future reader deciding whether the override is worth
re-examining. Eleven runs, every one reported, in the order taken:

| taken at | build | window | log records/s | `gap_within_store`, µs/record | store path |
|---|---|---|---|---|---|
| 01:13 | shipping | 20.25 s | 4,938 | 82.33 | 62.12% |
| 01:17 | assertions off | 13.55 s | 7,379 | 35.19 | 48.51% |
| 01:20 | assertions off | 12.68 s | 7,889 | 33.90 | 47.30% |
| 01:24 | assertions off | 12.19 s | 8,205 | 30.34 | 46.30% |
| 01:27 | shipping | 20.20 s | 4,950 | 86.29 | 63.45% |
| 01:35 | shipping | 21.16 s | 4,726 | 80.58 | 64.47% |
| 01:42 | shipping | 19.78 s | 5,055 | 76.51 | 63.17% |
| 02:02 | shipping | 18.19 s | 5,499 | 72.71 | 60.45% |
| 02:06 | assertions off | 13.50 s | 7,406 | 38.91 | 49.04% |
| 02:09 | shipping | 17.62 s | 5,674 | 57.95 | 56.95% |
| 02:11 | assertions off | 14.27 s | 7,010 | 47.38 | 53.47% |

**The two populations separate completely and the effect size does not.** Every
one of the five assertions-off windows (12.19–14.27 s) is shorter than every one
of the six shipping windows (17.62–21.16 s), with the last four runs strictly
alternating so drift subtracts out of each pair — and yet adjacent pairs put the
`gap_within_store` reduction anywhere from **18% to 65%**, and end-to-end
throughput anywhere from **+23% to +66%**. The direction is not in doubt; the
coefficient is, and quoting a single figure for it would be inventing precision
this run does not have. **All eleven runs read 62.0 log records per durable sync**
on the same lower-bound counter used above, so this is one workload shape
measured twice, not two.

The honest statement is that redb's debug assertions are the largest single lever
this measurement found — a substantial fraction of the apply phase and a
substantial fraction of end-to-end kernel throughput, for a change to one line of
a profile override rather than a new storage engine.

**"One line" is the size of the edit, not the size of the change, and the
difference is load-bearing.** `Cargo.toml`'s comment records why the override
exists: redb's open path walks pages only under `debug_assertions`, drawing sim
IO rolls debug-only and skewing every downstream draw (seed
`0xff159ed76d2806e4`), and `.github/workflows/ci.yml` carries two pinned seeds as
the cross-build-mode replay tripwire for exactly that fix. Turning the flag off
in release alone forfeits the cross-mode replay promise; turning it off in both
modes keeps the promise and **re-rolls the sim IO stream, so every seed recorded
under hard rule 3 stops reproducing its bug.** Hard rule 4's "assertions stay on
in release until a measured reason says otherwise" is also engaged rather than
sidestepped — this measurement is arguably that reason, and saying so is a case
to be made explicitly, not assumed. Either route is a project. That does not
weaken the recommendation to re-examine the override; it makes it decidable.

**What the flag does to the ordering, per run rather than by range.** Grouping
the five assertions-off runs the same way as the table above:

| run | store path | WAL path | larger |
|---|---|---|---|
| 01:17 | 48.51% | **48.78%** | WAL |
| 01:20 | 47.30% | **49.79%** | WAL |
| 01:24 | 46.30% | **50.79%** | WAL |
| 02:06 | **49.04%** | 48.23% | store |
| 02:11 | **53.47%** | 44.14% | store |

With the flag off the two paths are **statistically indistinguishable and the
group ordering is not established in either direction** — the WAL path is larger
in three of five runs — and at the field level `wal_sync_io` (41.81–48.72%)
exceeds `gap_within_store` (24.89–33.21%) in **all five**. Quoting the two ranges
side by side and concluding "the store path is still the largest thing in it"
would be a range-overlap fallacy; the pairing above is what the same runs
actually say. The kernel loop stays at 1.3–1.6% throughout, which is the one
thing the flag does not touch. **This probe is a sensitivity observation, not a
published column** — no figure in the table above is taken from it, it is one arm
on one build, and its build provenance is unverifiable as stated above.

### What this measurement does not resolve

- **It does not measure redb in isolation.** It measures `Store::apply` and
  everything on the stack beneath it, at the `Disk` boundary and by subtraction
  between `Disk` calls. redb's in-memory work is inside `gap_within_store` and
  inseparable there from allocator and page-fault time.
- **It does not cover the wire edge.** The kernel arm has no TCP and pre-built
  requests. One of the spec's four candidates for the 58% is untested here, and
  the wire arm cannot be traced by this instrument at all — it is multi-threaded,
  and `attribute` refuses an overlapping trace rather than publishing a share.
- **It is two points, not a curve.** batch 1 and batch ≈62. The 4-, 16- and
  256-connection points of the sweep have no phase attribution.
- **It is one device, and the field-level ordering is sensitive to that.**
  `F_FULLFSYNC` on an Apple SSD is the slow end of durable, which is what makes
  the fsync large enough to have dominated batch 1 in the first place. On a device
  with a battery-backed controller the sync shrinks and the store path's share
  rises further — so for the *group* reading this device is the conservative
  choice, but for the *field* reading it is the opposite: `wal_sync_io` leads
  `gap_within_store` by 0.4–1.5 points here largely because this device's fsync
  is slow, and a faster one is the most likely thing to invert that ordering. Any
  verdict read off that margin travels no further than this device.
- **The box was not quiet, and could not be made quiet.** It is shared with other
  agents whose jobs restarted faster than they could be waited out: a `pytest -q`
  from an unrelated repo peaking above 200% CPU (terminated on sight under a
  standing grant, every sighting timestamped in the run log), a booted iOS
  Simulator, a `retrace` debug binary and the `syspolicyd` signing load it
  generates. **Docker Desktop's Virtualization VM was deliberately left running**
  (10–30% CPU) — it holds a 1 TB sparse `Docker.raw` and killing it to recover
  under 1.5% of a 12-core box risks the volumes. **The quiet-box discipline is
  disclosed here at the strength its own record supports, which is less than an
  earlier draft claimed.** The protocol fixed before the run (P3) required load
  averages within ~1.5x across a window and said "discard and re-run; do not
  pool"; **every published observation violates it** (core run 1 reads 1.92x
  before and 2.23x after; kernel run 3 reads 4.5x). It was superseded at 00:33 by
  a direct `top` idleness check, on the defensible ground that macOS load average
  lags badly and counts non-runnable threads — measured at 00:33, `uptime` read
  7.71/15.05/20.57 while `top` read 90.8% idle with no process above 5.4% CPU.
  Two things about that substitution are stated rather than smoothed: a
  pre-committed criterion was replaced *after* the first observations existed,
  which is the move a pre-commitment exists to prevent; and **the substitute's own
  samples were not transcribed** — the run log holds the load averages either side
  of every window and the top-5 `%CPU` lists, not an idle percentage per run. So
  the honest form is "each run was preceded by a direct `top` idleness check,
  whose samples the record does not carry", and a reader who wants to audit the
  box's state has the load averages and process lists to do it with.

## Per-batch apply — the store path amortized (2026-08-20)

Reproduce with `cargo run --release -p bench-harness --bin bench -- kernel --json
--requests 50000 --overhead-ns-per-op 2840` (and `-- core --json --requests 50000
--overhead-ns-per-op 2840` for the batch-1 control); the overhead figure itself comes from
`bench kernel --trace-overhead --requests 50000`.

**This section moves published numbers.** The phase attribution above measured a code path
that no longer exists: `Store::apply` opened one redb write transaction per record, and one
read transaction per record on top of it, inside a batch whose WAL cost group commit had
already amortized 62×. `StateMachine::apply_batch` gives the batch one write transaction.
The sections above keep their own figures, each with a pointer to this one; not a figure of
theirs is rewritten. What they measured is superseded, not withdrawn.

**Provenance, because it bounds what may be quoted.** Two binaries, both release, built
minutes apart on 2026-08-20: the **baseline** at `89cb165`, the last commit before this
change, in an isolated `CARGO_TARGET_DIR`, and the **new** binary at `6c0bd11`. The
baseline is a fresh re-run on this machine, interleaved with the new arm — never a figure
copied out of the table above, whose run was a different day. `diff -r crates/bench-harness`
between the two trees is empty, so both arms are the same instrument; the workspace
`Cargo.toml` is identical in both, and redb compiled to the **same rlib hash
`0f310560c7234221` in both target dirs**, which is a mechanical proof that
`[profile.release.package.redb] debug-assertions = true` was in force on both sides. (The
2026-08-20 redb-assertions probe above could not produce that proof for itself and said so;
this is what the check looks like when it can be made.) That override is untouched here —
turning it off would have looked like a free speedup on this section's own benchmark.

**Quiet box, gated at both ends.** A mechanical precondition script — no `cargo`, `rustc`,
`cc1` or `lld` process from **any** repo, Spotlight family under 40% CPU, 1-minute load
under half the core count, matched on process name rather than command line — ran **before
the first arm and again after the last**, and both exited 0. (It lives under `.superpowers/`,
which is gitignored, so this document is the durable copy of what it checked.) It went red once at 17:53 when another repo's test suite started, and the
measurement waited 17 minutes for that suite to finish on its own; nothing was killed.
Load averages either side of each set are in the run log, and they are disclosed rather
than smoothed: the kernel arms ran between a 5.74 and a 4.02 one-minute load, still
decaying from that suite, while the core control ran between 1.15 and 4.29. The arms are
interleaved (baseline, new, baseline, new, baseline, new) precisely so drift subtracts out
of each pair, and the result below is not close enough for a load effect to reach.

**The instrument's own cost, re-taken FIRST, before any arm was measured.** That ordering
is not stylistic: the phase-attribution protocol originally ran the arms first and would
have published every one of them ungated, which a reviewer caught. Nine alternating
recording/passthrough pairs across three invocations, every pair reported, CPU time not
wall clock:

| invocation | ns of CPU per recorded op, per pair | cpu/wall |
|---|---|---|
| 1 | −185.1, −421.6, +358.6 | 0.20–0.27 |
| 2 | +790.5, −279.0, +134.7 | 0.26–0.27 |
| 3 | +2839.5, −4887.9, +2565.3 | 0.21–0.27 |

Pooled n=9: mean **+101.7**, median +134.7, range **[−4887.9, +2839.5]**, four pairs
negative. A negative pair means passthrough measured slower than recording, which no real
cost produces. **The result is again that the trace's own cost is below this machine's
noise floor — not that it is zero.** Every phase block below is published with
`phases_overhead_gated: true`, `phases_overhead_gate_ns_per_op: 2840` (the pooled range's
high end, the same rule the 586 ns/op figure above was taken under) and
`phases_overhead_gate_resolvable: false`. Dropping invocation 3, whose three pairs each
disagree by 0.03–0.04 in `cpu/wall` while invocations 1 and 2 agree to within 0.01 — the
exclusion criterion is `run_trace_overhead`'s own doc — gives n=6, mean +66.4, range
[−421.6, +790.5], i.e. 791 ns/op. Both are recorded; 2840 is used because publishing
against the generous end is the conservative choice, and the verdict is identical either
way. One figure gates both arms, as the run above also did across its two arms: the per-op
cost is a property of the tracer, not of the arm it is pointed at.

**`cpu/wall` reads 0.20–0.27 here against 0.49–0.52 on the pre-batching arm, and that is
the change working rather than the box being busy.** This arm now spends a much larger
fraction of its wall time blocked inside `fsync`, which burns no CPU, because the store-side
compute that used to fill the rest of it is gone. The correction recorded above — that 0.50
was the pre-batching arm's structural signature and not a contention read — applies here in
the same form at a different level.

### The result

**The pre-committed criterion is met.** Fixed in the design spec §7 before the run and
repeated in the run protocol so it could not be restated afterwards: *on a quiet box at
n≥3, batch ≈62, `gap_within_store` below 5% of the kernel window and `device_ratio` above
0.7.*

| | run 1 | run 2 | run 3 | criterion |
|---|---|---|---|---|
| `gap_within_store`, % of kernel window | **0.23** | **0.26** | **0.23** | < 5% — met |
| `device_ratio` (counted syncs ÷ bracket max) | **0.766** | **0.772** | **0.766** | > 0.7 — met |
| log records per durable sync | 61.96 | 61.96 | 61.96 | ≈62 — met |

The baseline arm, on the same box, in the same interleave: `gap_within_store` **41.21 /
42.25 / 39.18%** and `device_ratio` **0.423 / 0.411 / 0.426**. The ranges do not come close
to overlapping on either quantity.

**The fresh baseline reproduces the published pre-batching run, and that is what licenses
reading these as one comparison** rather than two unrelated measurements: window 14.52 /
15.03 / 14.29 s against the published 14.106 / 14.042 / 14.434; `device_ratio` 0.423 /
0.411 / 0.426 against 0.429 / 0.425 / 0.419; `gap_within_store` 41.21 / 42.25 / 39.18%
against 40.05 / 39.81 / 39.62%; 1,336,879 / 1,337,409 / 1,334,846 traced ops against
1,334,073 / 1,333,354 / 1,333,692.

### The kernel layer, before and after

Both operands counted in-process. Three observations each, interleaved, all shown.

| metric | baseline `89cb165` (3 obs) | per-batch apply `6c0bd11` (3 obs) | |
|---|---|---|---|
| acked writes/sec | 3,444 / 3,327 / 3,500 | **6,265 / 6,235 / 6,224** | 1.78–1.88× |
| log records/sec | 6,888 / 6,654 / 7,000 | **12,530 / 12,470 / 12,448** | |
| durable syncs/sec | 111.2 / 107.4 / 113.0 | 202.2 / 201.3 / 200.9 | |
| `device_ratio` (syncs ÷ ceiling) | 0.423 / 0.411 / 0.426 | **0.766 / 0.772 / 0.766** | |
| 50,000 canonical requests | 14.52 / 15.03 / 14.29 s | **7.98 / 8.02 / 8.03 s** | |
| traced Disk ops | 1,336,879 / 1,337,409 / 1,334,846 | **123,197 / 123,779 / 123,719** | 10.8× fewer |
| Disk ops per log record (derived) | 13.37 / 13.37 / 13.35 | **1.23 / 1.24 / 1.24** | |
| log records per durable sync | 61.96 / 61.96 / 61.96 | 61.96 / 61.96 / 61.96 | |
| `requests_total` = `jobs_done` | 50,000 in all three | 50,000 in all three | |

`jobs_done == requests_total == 50,000` on every run in both arms: the dual-write invariant
holds, so this is not throughput bought by dropping records. **Records per durable sync is
unchanged at 61.96**, which is the load-bearing control here — the batch shape is the same
on both sides, so nothing below is a comparison between two different workloads. It is a
derived numerator over a counted denominator and a **lower bound** on the true batch
factor, for the reason the group-commit section gives: `kernel_bench`'s sync counter is
unscoped and tallies store checkpoints and `.horizon` writes alongside batch syncs.

**Totals two ways, since a rate is a quotient and a quotient hides a moved denominator.**
Reconstructing the counts from each window's own rate and length gives **99,961–100,034 log
records** against the 100,000 the workload fixes — agreement to within 0.04% on all six runs
— and **1,613.4–1,614.5 durable syncs**, from which 100,000 ÷ syncs reads 61.94–61.98,
against the 61.957–61.960 the two published rates divide to. The two derivations agree to
within 0.02 and both agree with the 61.96 the group-commit section above publishes, so the
batch shape is established from the counts rather than assumed from the ratio.

**The device ratio is the number this change was aimed at.** At batch cap the device was
58% idle; it is now 23% idle. What was holding it idle was not the device, the kernel loop,
or redb's design — it was charpente calling redb 62 times where it appended once.

### Where the time goes now

One row per phase, share of that arm's own measured window, all three observations shown.
Nanosecond totals are in `target/bench/report.json` after a run.

| phase | baseline, batch ≈62 — % of window (3 obs) | per-batch apply, batch ≈62 — % of window (3 obs) | provenance of the ns total | overhead gate at 2840 ns/op — base · new |
|---|---|---|---|---|
| `wal_append_io` | 1.47 / 1.57 / 1.61 | 4.83 / 4.99 / 4.65 | counted (traced IO) | refused 3/3 · refused 3/3 |
| `wal_read_io` | 0.00 / 0.00 / 0.00 | 0.00 / 0.00 / 0.00 | counted; zero by design on the steady-state commit path | not gated (phase is exactly zero) |
| `wal_sync_io` | 39.55 / 38.38 / 40.78 | **72.36 / 71.53 / 73.38** | counted (traced IO) | refused 3/3 · **passed 3/3** |
| `store_write_io` | 11.44 / 11.29 / 11.81 | 1.56 / 1.66 / 1.60 | counted (traced IO) | refused 3/3 · refused 3/3 |
| `store_read_io` | 0.01 / 0.01 / 0.00 | 0.01 / 0.01 / 0.01 | counted (traced IO) | refused 3/3 · refused 3/3 |
| `store_sync_io` | 1.36 / 1.51 / 1.44 | 1.54 / 1.75 / 1.72 | counted (traced IO); checkpoints only | refused 3/3 · refused 3/3 |
| `other_io` | 0.61 / 0.60 / 0.64 | 1.14 / 1.16 / 1.11 | counted (traced IO); the `.horizon` breadcrumb | refused 3/3 · refused 3/3 |
| `gap_within_wal` | 0.16 / 0.15 / 0.16 | 0.51 / 0.52 / 0.50 | residual between two traced ops | outside the gate by design |
| `gap_wal_to_store` | 2.86 / 2.91 / 2.95 | 13.46 / 13.80 / 12.66 | residual | outside the gate by design |
| `gap_within_store` | **41.21 / 42.25 / 39.18** | **0.23 / 0.26 / 0.23** | residual | outside the gate by design |
| `gap_store_to_wal` | 1.27 / 1.22 / 1.29 | 4.14 / 4.14 / 3.89 | residual | outside the gate by design |
| `gap_other` | 0.06 / 0.11 / 0.12 | 0.21 / 0.17 / 0.25 | residual | outside the gate by design |
| `lead_in` | 0.00 / 0.01 / 0.00 | 0.01 / 0.00 / 0.01 | residual (window edge) | outside the gate by design |
| `tail` | 0.00 / 0.00 / 0.00 | 0.00 / 0.00 / 0.00 | residual (window edge) | outside the gate by design |
| **window** | 14.52 / 15.03 / 14.29 s | 7.98 / 8.02 / 8.03 s | counted | — |
| **traced ops** | 1,336,879 / 1,337,409 / 1,334,846 | 123,197 / 123,779 / 123,719 | counted | — |

**The two percentage columns are derived** (a counted phase over a counted window), which is
why the provenance column labels the ns total rather than the percentage. Every "residual"
row is *the time that was not any traced op*, measured by subtraction — and a subtraction
cannot say what it subtracted.

**The gate column carries a genuine change in evidentiary standing, and it is the reason to
read this column with more confidence than the one above it.** The bound is the same
arithmetic in both arms — ns/op × recorded ops — but the op count fell 10.8×, so the bound
falls with it: **3.79–3.80 s, or 25.3–26.5% of the baseline window, against 0.35 s, or
4.37–4.38% of the new one.** On the baseline arm no IO phase can pass by arithmetic (a phase
would need to be ≥ 38 s inside a 14.5 s window). On the new arm the largest field —
`wal_sync_io`, at 5.775 / 5.736 / 5.894 s against thresholds of 3.499 / 3.515 / 3.514 s —
**passes on all three runs.** No published kernel run before this one had a single certified
IO phase. Every run here still exited non-zero, by design, and each artifact's `invalid`
array carries the same list.

**The concentration argument inverts, which matters for the criterion.** The pre-batching
section computes that ≈92% of recorded ops are `tables.redb` ops, so ≈92% of the
instrument's own bound lands in `gap_within_store` — the very field a store-side verdict
would rest on. That arithmetic reproduces here on the baseline arm to the digit
(≥ 92.4% on all three runs, derived: the workload fixes WAL ops at 100,000 appends plus
≈1,614 counted syncs, and the sync counter is unscoped so that is an upper bound and the
store share a lower one). On the new arm the same derivation gives **≥ 17.5–17.9%**. The
residual the criterion is stated on is no longer the preferential sink for the instrument's
cost; it is now the least likely place for it, and the criterion clears its threshold by a
factor of ~20 regardless.

### Per log record, which is where the attribution is unambiguous

Window ÷ 100,000 log records — the count the workload fixes, since `requests_total ==
jobs_done == 50,000` and the canonical request commits two records. Run 1 of each arm; the
other two are within a few percent and are in the run log. Microseconds.

| field | baseline | per-batch apply | Δ |
|---|---|---|---|
| `wal_sync_io` | 57.42 | 57.75 | **+0.33** |
| `wal_append_io` | 2.13 | 3.86 | +1.73 |
| `gap_within_wal` | 0.23 | 0.40 | +0.17 |
| `gap_wal_to_store` | 4.15 | 10.75 | +6.60 |
| `store_write_io` | 16.62 | 1.25 | **−15.37** |
| `store_sync_io` | 1.98 | 1.23 | −0.75 |
| `gap_within_store` | 59.84 | 0.18 | **−59.66** |
| `gap_store_to_wal` | 1.84 | 3.30 | +1.47 |
| five fields under 1 µs | 0.99 | 1.09 | +0.10 |
| **per-record budget** | **145.18** | **79.81** | **−65.37** |

The five fields folded into one row are `store_read_io`, `other_io`, `gap_other`, `lead_in`
and `tail`; they are listed as a sum so the column adds up rather than nearly adding up.
Across all three runs the budget reads 145.18 / 150.29 / 142.85 µs against 79.81 / 80.19 /
80.33 µs.

**`wal_sync_io` per record is unchanged — 57.42 against 57.75 µs, and 57.4–58.3 against
57.4–58.9 across all six runs.** That is the strongest single control in this section. The
durable sync is the one thing this change does not touch, the instrument confirms it costs
exactly what it cost before, and every other movement in the table is therefore attributable
to the apply path rather than to the box being faster on the day.

Grouped into `submit_all`'s three blocks — the same grouping the section above publishes:

| | baseline (3 obs) | per-batch apply (3 obs) |
|---|---|---|
| WAL path | 41.17 / 40.10 / 42.55% | **77.70 / 77.05 / 78.52%** |
| store path | **56.89 / 57.96 / 55.38%** | 16.80 / 17.48 / 16.23% |
| outside the commit path | 1.27 / 1.22 / 1.29% | 4.14 / 4.14 / 3.89% |
| the remaining `other_io`, `gap_other`, window edges | 0.67 / 0.72 / 0.77% | 1.36 / 1.33 / 1.37% |

The two blocks swap places, and not narrowly: the store path led the WAL path by **12.8–17.9
points** before and trails it by **59.6–62.3** now. Per record the store path falls **82.59 →
13.41 µs**, a 6.2× reduction, and that −69.18 µs is the whole of the −65.37 µs per-record
budget improvement, offset by +2.24 µs on the WAL path, +1.47 µs outside the commit path and
+0.10 µs across the five small fields.

The +2.2 µs on the WAL path is mostly `wal_append_io` (+1.73 µs per record), and **this
measurement does not say why.** The workload issues the same 100,000 appends in both arms,
into a window half as long in the new one; a write that more often meets the OS's writeback
under that pressure is a plausible mechanism and is not something this instrument can
distinguish from any other. It is 2.2% of the new per-record budget and it moves against the
result, so it is reported rather than explained.

**Part of `gap_within_store`'s fall is a boundary move, not a cost that vanished, and the
honest figure is the 6.2× on the block rather than the 300× on the field.** A residual is
defined by the traced ops on either side of it, and per-batch apply moved those ops: with one
write transaction per batch, redb's B-tree descent, page allocation and dirtying happen
*before* the batch's first disk write rather than between 62 of them. So work that used to
land in `gap_within_store` now lands in `gap_wal_to_store` (+6.60 µs per record, and per
*batch* 257–271 → 630–686 µs) and in `gap_store_to_wal` (+1.47 µs per record, 114 → 194–206
µs per batch). That last field is the one the section above reads as "everything outside the
commit path"; **it is not evidence that the kernel loop got more expensive**, because the
same relocation feeds it, and the instrument cannot separate the two. What survives the
relocation is the block total, which nets all of it out: 82.59 → 13.41 µs per record.

### The core layer, batch 1 — unchanged, which is the required result

Same protocol, separately bracketed by its own pair of quiet-box checks, three observations
per arm interleaved.

| | baseline (3 obs) | per-batch apply (3 obs) |
|---|---|---|
| acked writes/sec | 234.1 / 215.0 / 249.9 | 227.6 / 248.8 / 256.0 |
| `device_ratio` | 0.881 / 0.901 / 0.931 | 0.862 / 0.937 / 0.947 |
| snapshot reads/sec | 2,675,078 / 2,654,654 / 2,682,957 | 2,645,895 / 2,655,027 / 2,709,506 |
| `wal_sync_io` % of window | 95.64 / 96.19 / 93.89 | 95.50 / 95.32 / 94.08 |
| `gap_within_store` % of window | 0.02 / 0.02 / 0.04 | 0.02 / 0.02 / 0.03 |

Completely overlapping on every field. `Db::transact` is a group of one, and a one-record
batch performs one read transaction, one `begin_write` and one commit — bit for bit what a
per-record apply performed. A core layer that had "improved" here would mean the batch-of-one
path had stopped being the pre-batching path. **This is corroboration and not the primary
evidence**: that identity is pinned mechanically and byte-exactly by
`a_never_contended_universe_traces_identically_to_the_pre_batching_fixture` against
`crates/charpente/tests/fixtures/pre-batching-trace.txt`, which is a stronger oracle than any
benchmark. These figures also sit a few points off the core column published above
(`wal_sync_io` 94–96% here against 90.3–90.6% there) — a machine-era difference of exactly the
kind control 2 above documents, and one that does not touch a control whose two arms were
interleaved on one box inside fifteen minutes.

### DECISIONS §7 trigger (a), re-read on these numbers

The re-reading taken on the pre-batching path
(`.superpowers/sdd/2026-08-19-phase-attribution/trigger-a-rereading.md`) is **superseded**:
it concludes on the code path this change deletes. It is left readable as what was true then.

That reading landed on outcome 2 — present but not the largest — by 0.4–1.5 points at the
field level, and recorded that two other readings of the criterion's own wording would have
fired the trigger by 13.7 and 28.3–37.1 points. **It is the size of that disagreement, not
the closeness of any measurement, that made the choice of reading the maintainer's.** On these numbers
the disagreement is gone:

- **Field level, "non-idle" excluding only the window's dead edges.** `wal_sync_io` leads at
  72.36 / 71.53 / 73.38%; `gap_within_store` is **0.23 / 0.26 / 0.23%**. The lead is
  **72.13 / 71.27 / 73.15 points**, and it is a *counted* phase over a *residual* one.
  Trigger (a) does not fire.
- **CPU only, "non-idle" excluding the device-blocked fsync.** `gap_within_store` no longer
  leads that comparison either: with `wal_sync_io` out, the largest field is
  `gap_wal_to_store` at 12.66–13.80%, and `wal_append_io` (4.65–4.99%) and `gap_store_to_wal`
  (3.89–4.14%) also exceed it. Excluding every traced IO phase and comparing only the
  residuals, `gap_within_store` is **1.24–1.38% of all-gap time**, against 89.6–90.6% on the
  baseline arm. Trigger (a) does not fire.
- **Block level, "phase" as one of `submit_all`'s three blocks.** The store path is
  16.23–17.48% against the WAL path's 77.05–78.52%. Present, and dominated by a factor of
  **4.4–4.8**. Trigger (a) does not fire.

**All three readings now agree, and they agree by wide margins rather than by 0.4 points.**
The pre-committed outcome the field-level reading lands on is the third one — *redb apply
negligible → trigger (a) does not fire, and the 0.42× gap gets its actual owner* — and that
owner is now named: **the gap was charpente's own call pattern into redb, not redb.** One
redb write transaction and one read transaction per record, inside a batch whose WAL cost was
already amortized 62×, cost 12.1 of every 13.4 Disk operations the workload performed. At the
block level the reading is outcome 2, present but dominated; under no reading is it outcome 1.

**What this does not say.** It does not say the store path is free — it is 16.2–17.5% of a
batched commit window, and the redb debug-assertions probe above (whose build provenance is
unverifiable, as that section states) is untouched by this and still points at a lever nobody
has priced properly. It does not measure redb in isolation, and it says nothing about a
workload with larger rows, more secondary indexes, or a different record mix. `DECISIONS.md`
§7 stays the maintainer's to edit; nothing here edits it.

### What this measurement does not establish

- **Not a platform claim, and not the launch claim.** Dev-laptop numbers under
  `F_FULLFSYNC`. The bare-metal Linux run stays owed, and this result makes it *more* owed,
  not less: with the store path amortized, the durable sync is 71.5–73.4% of the commit
  window, so the next binding constraint is precisely the quantity a different device
  changes most.
- **The wire layer was not re-measured.** The sweep table above is unchanged and its
  `bench-app` rows still describe the pre-batching binary. The kernel arm's `device_ratio`
  of 0.766–0.772 is not a wire number, and the 64-connection point has not been re-run.
- **The instrument still cannot see inside a residual.** `gap_within_store` at 0.23% is a
  residual reading 0.18 µs per record; that it is small does not make it a measurement of
  redb, any more than 41% did. What can be said without inference is counted: Disk ops per
  log record fell from 13.4 to 1.2.
- **The load averages were not ideal and are disclosed above**, along with the 17-minute
  wait for another repo's suite. The gate is mechanical and passed at both ends of both
  sets; the margins here are large enough that no plausible load effect reaches them, which
  is stated as a judgement rather than as something the gate proved.
- **`gap_store_to_wal` rose and cannot be read as the kernel loop getting slower**, for the
  boundary-move reason given above.
- **Two points, not a curve.** batch 1 and batch ≈62, as before.

## What these numbers are not

**Not the launch claim.** These are dev-laptop numbers under `F_FULLFSYNC`,
labeled as such. The numbers of record for launch come from a rented bare-metal
Linux box when launch nears.

**Not a comparison with any other stack.** No incumbent was run. Anyone quoting
these against Postgres or anything else is inventing a comparison this document
refuses to make.

**Not a latency guarantee.** Closed-loop tails understate open-loop tails, as
disclosed above.

**Not a claim about scaling with connections.** The kernel is single-threaded;
the connection sweep exists to show queueing behaviour honestly, not to suggest
throughput grows with load. It does not.

## A note on one bracket sample

The invoicing 1-connection point recorded device brackets of 48 and 220
appends/sec either side of its window. The 48 is an outlier — most likely
contention with the child process spawning — and it is disclosed rather than
dropped.

The harness divides by the *larger* of the two samples, so this point's ratio is
198.68 / 219.59 = 0.905, and it passed. That rule is load-bearing here rather
than cosmetic: against the smaller sample the same point reads 4.14, which the
gate's hard limit of 1.5 refuses outright — a bad bracket would have failed the
run in place of a bad server.

The tolerance rule cuts the other way at this point. Tolerance widens with
bracket disagreement, and these two samples disagree by 78%, so the tolerance arm
alone would have admitted a ratio up to 1.78; the 1.5 hard limit is what actually
bounded it. The honest reading is that this point's gate was far more permissive
than the ~1.10 a well-bracketed point gets, and that the hard limit — not the
tolerance — is what kept it bounded at all. The artifact carries both samples for
every point so a reader can check this without taking the summary's word for it.

**This point does not survive the bracket-stability gate, and the row above
stands only because it predates it.** A 78% disagreement is nearly four times the
20% ceiling; re-measured today the point is refused rather than disclosed, which
is the outcome this section was already arguing for in prose. It is left in place
rather than deleted because the reasoning above is the record of how the gate came
to exist — the paragraph that says "this point's gate was far more permissive than
a well-bracketed point gets" is the observation the gate was built from. Treat the
invoicing 1-connection number as withdrawn, not as evidence; every other point in
the table brackets within the ceiling.

---

## Compile latency (2026-09-09)

DESIGN §9.5 names compile latency "the adoption risk": a schema change that
becomes a compile error is only a better oracle than a 500 if the compile is
fast enough that a person stays in the loop. PLAN's risk table wants a number
against that claim. **This section publishes one.** The reading was taken
2026-09-09 at 00:00:45 EDT; `summarize()` accepted all three phases.

**There is no headline number here, and asking for one is the error the
three-phase split exists to prevent.** `Clean` is not "the compile time" — it
is the once-per-checkout worst case, and it costs 13.7x the wall clock of the
edit an agent actually makes hundreds of times a day. Quoting either figure as
"charpente's compile time" misdescribes the other by better than an order of
magnitude. Every citation out of this section carries its phase name.

### What the instrument measures

Three phases against `examples/invoicing`, each repeated:

- **Clean** — `cargo clean` then a full build. The worst case, and the one a
  new contributor meets first.
- **Handler body** — one statement added inside a route body. No signature
  changes, so nothing downstream can need re-typechecking. This is the inner
  loop: the edit an agent makes hundreds of times.
- **Schema** — an `#[index]` added to an existing `#[table]` field. A real
  schema change that still compiles. Adding a *field* would break every
  constructor and measure a build failure instead of a recompile, which is a
  different quantity.

It splits measure from accounting the way every other instrument in this file
does. `compile.rs` samples; `compile_accounting.rs` decides what is
publishable and carries no deny-list suppression, so hard rule 1 mechanically
holds the judging half free of clocks and IO. Its module header adjudicates
each of the six invalidation rules above against this instrument — including
the device-ratio gate, which **does not apply and is not replaced**, a real
reduction in defences that is stated rather than papered over.

**Child CPU is the measurement that makes this instrument possible at all.**
A build's work happens in `rustc` processes, not in the harness, so
`getrusage(RUSAGE_SELF)` sees essentially nothing — the parent's CPU came back
at ~10 ms against builds that really cost 44 seconds. The harness reads
`RUSAGE_CHILDREN`, which accumulates waited-for children and their
descendants, and `Invalid::ChildCpuNotAggregated` refuses any observation
whose child CPU does not exceed the parent's. Without that gate a plausible,
entirely wrong number would print.

### The reading

| phase | n | median wall | median compiler CPU | fastest | slowest | spread |
|---|---|---|---|---|---|---|
| clean | 3 | 5.969 s | 37.63 s | 5.697 s | 6.012 s | 6% |
| handler body | 3 | 436.1 ms | 1.838 s | 430.2 ms | 436.4 ms | 1% |
| schema | 3 | 515.0 ms | 1.964 s | 495.4 ms | 533.8 ms | 8% |

Full-precision figures are in the artifact (below); these are that log's own
`SUMMARY` lines rounded. Build parallelism — compiler CPU over wall — ran
6.21–6.62 on clean, 4.19–4.23 on handler body, 3.68–3.97 on schema, against 12
heterogeneous cores.

**The two phases an agent meets constantly are both under 550 ms, and they are
close to each other**: a schema edit costs 1.18x a handler-body edit on wall
clock and 1.07x on compiler CPU. The only expensive phase is the one met once
per checkout.

### Conditioning, which travels with the number

- **Machine:** MacBook Pro (Mac16,8), Apple M4 Pro, 12 cores (8 performance +
  4 efficiency), 24 GB. **A laptop, not a server and not a CI runner.**
- **Profile:** `dev` (unoptimized + debuginfo) throughout. Release is unmeasured.
- **App:** `examples/invoicing`, the M0 demo — **a small app.** Its dependency
  graph is 60-odd crates plus `charpente-macros`, `charpente-core` and
  `charpente`.
- **Target dir:** dedicated, outside the repository, as the instrument requires.
- **n = 3 per phase**, which is `MIN_OBSERVATIONS` — the minimum the instrument
  accepts, not a comfortable margin above it.
- **The machine was not idle, and much of the load was the harness's own.** The
  whole run finished in 53 seconds, i.e. inside a single one-minute
  load-average window, so `load_before` climbed 2.06 → 4.58 as the harness's own
  compilation entered the average. Accepted observations sampled **0.17–0.38
  runnable threads per core** against the 0.5/core ceiling; seven of the nine
  sat at 0.34–0.38, and only the first two saw the pre-run box at 0.17–0.21.
  The quiesce loop (0.4/core) blocked twice, 20.0 s after `clean[1]` and 10.0 s
  after `clean[2]`. Under the gate, then, but not a quiet machine — and since
  the residual load was mostly self-inflicted, these wall figures are
  conservative rather than flattering.

### The floor is calibrated, not assumed

`MIN_CHILD_CPU = 500 ms` exists to refuse builds in which no compiler ran. Its
rationale claims a genuine no-op settle sits an order of magnitude below it.
This run measured that claim rather than asserting it: the three `NOOP
handler[i]` settles spent **41.0 / 42.1 / 43.1 ms** of compiler CPU — 12x under
the floor, and 44x under the real incremental builds the floor is there to
admit. That is the first time the constant's stated rationale has been shown
against an accepted run.

The schema phase's settle is deliberately *not* floor evidence and prints as
`SETTLE`: it recompiles the handler edit its guard has just reverted, so it is
a full incremental build (416–425 ms wall, 1.87–1.92 s compiler CPU). Reading
it as a no-op would put `MIN_CHILD_CPU` an order of magnitude too high and
start refusing real builds, with the instrument's own output appearing to
authorize the move.

### Attempts and refusals, per spec §4

A reading earned on the fourth night is a different claim from one earned on
the first, so the count is published with the number.

| night | attempt | outcome |
|---|---|---|
| 2026-09-07 | hand-run, before the runner existed | **all nine observations refused, all three summaries empty** |
| 2026-09-09 | 1 of a maximum 4 | **accepted, all three phases** |

**2026-09-09 refused nothing.** `scripts/compile-bench.sh` had never been run
before; it took the reading on its first attempt and exited 0. There is no
retry history to disclose because no retry happened.

**2026-09-07 refused everything, and only part of that was the machine.**

| phase | n | refusal |
|---|---|---|
| clean | 3 | `Contended` — load 7.9–9.4 across 12 cores, over the 0.5-per-core ceiling |
| handler body | 3 | `BelowFloor` — 456–802 ms, under a 1500 ms **wall** floor |
| schema | 3 | `BelowFloor` — 621–897 ms, same |

The contention refusals were correct in kind: the box carried a sustained
1.4–2.0 runnable threads per core from a browser, a media player, a compositor
and two unrelated agent sessions. The floor refusals were the instrument's own
defect. `MIN_WALL = 1500 ms` existed to exclude builds where cargo's startup
and fingerprint scan dominate, and the data refuted its own premise: those
456–897 ms builds spent **1.5–2.1 seconds of compiler CPU** at a parallelism of
2.6–3.7. Real `rustc` work, discarded by a rule that mistook a short wall clock
for an absent compiler — and it discarded precisely the phase DESIGN §9.5 cares
most about. The floor was moved onto compiler CPU (`MIN_CHILD_CPU`), which is
what the rule always meant. A gate moving right after it refuses a reading is
how a live oracle turns into decoration, so the bar was that the old rule
contradicted its own stated reason; it did, and the CPU figures are the
evidence. Separately, the driver had been manufacturing part of its own
contention by sampling `load_before` immediately after its own 44-second clean
build, and now quiesces first.

**Those refused observations corroborate this reading, and remain
unquotable.** 2026-09-07's handler and schema builds — 456–897 ms wall,
1.5–2.1 s compiler CPU, parallelism 2.6–3.7 — bracket 2026-09-09's handler
body at 430–436 ms, 1.80–1.85 s, 4.19–4.23. Same machine, same workload, two
nights apart, with the instrument changed in between; the higher wall clock and
lower parallelism are what a contended box looks like. They were refused on
gate grounds, not because they were wrong, and they stay refused: they are a
consistency check on the accepted number, never a figure to cite.

### What this reading does NOT settle

- **It is not a cross-platform claim.** One reading, one Apple-silicon laptop,
  12 cores, `dev` profile, n=3. An x86 CI runner, a cold filesystem cache, a
  machine with fewer or slower cores, or a Linux linker can differ by far more
  than the spreads above.
- **It is not a claim about large apps.** `examples/invoicing` is a demo. The
  clean figure's dependency portion is roughly fixed, but an application's own
  crate grows with the application, and nothing here bounds how it grows.
- **It does not decompose the 436 ms** into macro expansion, typecheck, codegen
  and link. Which of those a mitigation would move is unmeasured, so no
  mitigation can be sized from this table.
- **It says nothing about `release`.** Every figure is `dev`.
- **n=3 is the minimum, and spread is not a confidence interval.** The 1% and
  6% spreads say the three observations agree; they do not say the next three
  would land in the same place on a different night.

### Reproducing it

`scripts/compile-bench.sh` (holds `caffeinate`, encodes spec §4's retry rule in
its exit codes, records every attempt under `bench-runs/compile-bench/`, and
refuses to start while any recorded attempt's status file holds a final
refusal). The instrument beneath it is `cargo run -p bench-harness --bin
compile-bench` with a dedicated `CARGO_TARGET_DIR`; it refuses to start without
one and refuses one that resolves *inside the repository*. The stated reason has
always been that the clean phase deletes artifacts and would destroy the working
cache. The reason that corrupts a *number* is quieter, and is why this is a
refusal rather than a warning: a concurrent `cargo` on a shared target directory
blocks the measured build on the target-dir lock, and that wait lands in wall
time while child CPU and the load average stay perfectly normal — so
`BelowFloor`, `Contended` and `Unstable` all pass and an inflated figure is
published as accepted.

This reading's artifact, committed as its provenance:
`bench-runs/compile-bench/20260909T000045-25002/attempt-1/` (`run.log`, and
`status` holding 0).

---

## Compile latency of the outbound client (2026-10-15) — refused, no delta published

The outbound-effects spec (§13) asked this file for one number: the clean-build
compile-time delta of its §9 dependencies, the production outbound client that
landed in `0d7aacf5` — `hyper`'s client, `hyper-util`'s `client-legacy`,
`rustls` with the `ring` provider, `hyper-rustls` and `webpki-roots`. The
workload would have been this instrument's own, `examples/invoicing`, which
depends on `charpente` and so compiles whatever `charpente` links. The plan was
three runs of the compile instrument at `3b9529cb`, the commit before the client,
and three at `0d7aacf5`, with the delta read off the `Clean` phase.

**There is no delta here, and nothing in this section may be quoted.** The run at
the before-sha ended in a final refusal, spec §4 forbids retrying one, and a delta
needs an accepted reading at both ends.

### The run

- **Commit:** `3b9529cb`, the before-sha, checked out in a dedicated worktree.
- **Run:** `20261015T075737-58350`, started 2026-10-15 at 07:57:37 EDT, **attempt
  1 of a maximum 4**.
- **Exit:** 3, a final refusal. The runner stopped on it, as §4 requires, so the
  driver never reached `0d7aacf5`.
- **Conditions:** the 12-core laptop, `dev` profile, workload and dedicated target
  directory of the 2026-09-09 reading above.

| night | attempt | outcome |
|---|---|---|
| 2026-10-15 00:41 | none | the runner refused to start (exit 2): a `cargo` or `rustc` was already running. Nothing was measured, so nothing was recorded under `bench-runs/` |
| 2026-10-15 07:57 | 1 of a maximum 4 | **handler body `Unstable`, spread 40%: a final refusal, exit 3, not retried** |

`verdict()` accepted every observation one at a time (each `OBS` line in the log is
followed by `accepted`). The refusal is the handler-body phase's, over its three
observations taken together:

| observation | wall | child CPU | `load_before` | parallelism |
|---|---|---|---|---|
| clean[0] | 6.843 s | 42.81 s | 3.14 | 6.26 |
| handler[0] | 454.1 ms | 1.771 s | 3.50 | 3.90 |
| schema[0] | 531.8 ms | 2.084 s | 3.50 | 3.92 |
| clean[1] | 6.938 s | 42.98 s | 3.50 | 6.20 |
| handler[1] | 578.0 ms | 1.660 s | 3.86 | 2.87 |
| schema[1] | 654.6 ms | 1.971 s | 4.35 | 3.01 |
| clean[2] | 7.755 s | 47.07 s | 4.35 | 6.07 |
| handler[2] | 636.5 ms | 1.746 s | 4.32 | 2.74 |
| schema[2] | 641.1 ms | 1.957 s | 4.38 | 3.05 |

These are the log's `OBS` lines rounded, in the order they ran. The verdicts, verbatim:

```text
SUMMARY clean: n=3 median_wall=6.937767708s fastest=6.843220917s slowest=7.755049417s median_cpu=42.984317s spread=13%
VERDICT clean: Accepted
SUMMARY handler-body: REFUSED — the observations spread 40%, over the 30% limit — they are not samples of one quantity, and a median over them would have no defensible meaning
VERDICT handler-body: Final
SUMMARY schema: n=3 median_wall=641.1235ms fastest=531.803791ms slowest=654.561ms median_cpu=1.970987s spread=23%
VERDICT schema: Accepted
VERDICT exit=3 (0 accepted, 1 refused-retryable, 2 usage, 3 refused-final)
```

### The refusal

The handler-body edit took **454 / 578 / 636 ms** of wall clock. Slowest over
fastest is 1.40, a 40% spread against `MAX_SPREAD_PERCENT = 30`. That is
`Unstable`, which `Invalid::is_environmental` classifies as describing the
measurement rather than the machine, so the phase is `Final` and the run exits 3.

**The compiler did the same work each time; the wall clock is what spread.** Child
CPU held at **1.77 / 1.66 / 1.75 s**, within 7% of each other. What fell was
build parallelism (compiler CPU over wall): 3.90, 2.87, 2.74 across the three
handler builds, while `load_before` rose 3.50, 3.86, 4.32, and 3.14 to 4.38 across
the whole run. Every load sample sat under the quiesce target of 4.80
(`QUIESCE_TARGET_PER_CORE = 0.4` on 12 cores; the quiesce loop never had to wait)
and so under the contention gate's 6.00 (`CONTENTION_CEILING_PER_CORE = 0.5`), at
0.26–0.36 runnable threads per core. **The gate that exists to catch a busy machine
passed all nine observations, so by the instrument's rules the spread belongs to
the measurement.**

### No retry, and no run at the after-sha

Spec §4 is explicit: "Never retry `Unstable`", because "rerolling it is precisely
p-hacking". The runner's override, `COMPILE_BENCH_IGNORE_PRIOR_FINAL`, exists for
one case, "a genuine instrument fix has landed since", and none has. Measuring
`0d7aacf5` alone would produce an after with nothing to subtract it from, since a
delta needs an accepted before. The only way to get one is to measure `3b9529cb`
again, and a second attempt accepted *because* the first was refused is that
reroll. 2026-09-09's accepted clean reading cannot stand in either: it was taken
five weeks earlier, so a subtraction against it would charge every change to
`charpente` since then, outbound effects' own included, to §9's dependencies.

### Two phases were accepted, and are still not quotable

`summarize()` accepted the clean phase (spread 13%) and the schema phase (23%).
Both come from a run that ended in a final refusal, and keeping the phases that
passed from a run that failed is choosing results after seeing them. They have
the standing of 2026-09-07's refused observations: a consistency check against the
2026-09-09 reading, never a figure to cite.

**As a consistency check only:** on compiler CPU, the two incremental phases did
2026-09-09's work. Handler-body CPU was 1.66–1.77 s against 1.80–1.85 s, and schema
CPU 1.96–2.08 s against a 1.964 s median. The wall clock and parallelism moved
instead: handler body ran 454–636 ms at 2.74–3.90 against 430–436 ms at 4.19–4.23.
The load average does not explain that by itself: 2026-09-09 ran two of its three
handler builds at a `load_before` of 4.22–4.27, as high as this run's, and held its
parallelism. The clean phase's median, 6.938 s wall and 42.98 s compiler CPU against
5.969 s and 37.63 s, is about 16% and 14% higher. `3b9529cb` predates the outbound
client, and its clean build compiles the same 67 crates as 2026-09-09's apart from
`redb` 4.1.0 becoming 4.3.0, so that rise belongs to what changed in those five
weeks, `charpente`'s own code and `redb`, not to §9's dependencies.

### What was on the box

The contention gate passed, so the instrument attributes the spread to the
measurement, and this section does the same. One thing was seen **shortly after
the run, and is not proven to have been running during it**: a
Virtualization.framework `VirtualMachine` process at about 180% CPU, running an
unrelated repository's VM-backed tests. If it ran during the measurement, it would
fit the shape above, with cores taken from `rustc` and the compiler's work
unchanged. No sample taken during the run shows it, and a reading cannot rest on
an explanation found after its refusal.

### What this leaves

- **The runner is blocked in every clone.** This run's artifact is committed as its
  provenance: `bench-runs/compile-bench/20261015T075737-58350/attempt-1/`
  (`run.log`, and `status` holding 3). Under the script header's "§4 across nights"
  rule, `scripts/compile-bench.sh` refuses to start while any recorded attempt's
  status file holds 3, so every compile-bench run, in every clone, stops there until
  an instrument fix lands.
- **The clean-build cost of the outbound dependencies is unmeasured.** The
  2026-09-09 reading above predates them, and the rest of outbound effects, and
  describes only the commit it was taken at.

---

## Restoring from an archive

**On one laptop, a database of 1,000,000 rows is back and answering in 2.5 seconds, and in 12.4
seconds with three indexes. 100,000 rows take 0.4 seconds, and 28 seconds with the longest log
that the defaults allow.** All of that is without the download, which depends on your connection
("What it can't show"). Reproduce with `cargo run --release -p bench-harness --bin bench --
restore`, with `--dir PATH` to measure another disk.

Taken on 2026-12-25 (Apple M4 Pro, 12 cores, Darwin 27.2.0 arm64, apfs, F_FULLFSYNC, `release`
with redb's debug assertions on), in one invocation. In seconds:

| case | total, median of 5 | lowest to highest | download | check | rows | replay | start |
|---|---|---|---|---|---|---|---|
| 1M rows | **2.480** | 2.459 to 2.949 | 0.006 | 0.040 | 2.351 | 0.000 | 0.083 |
| 100k rows, longest log | **28.101** | 27.316 to 28.629 | 0.012 | 0.573 | 0.299 | 26.856 | 0.362 |
| 1M rows, 3 indexes | **12.401** | 12.312 to 12.496 | 0.006 | 0.031 | 12.188 | 0.000 | 0.175 |
| 100k rows | **0.368** | 0.358 to 0.395 | 0.000 | 0.035 | 0.311 | 0.000 | 0.021 |

No run was refused. The spreads are 20%, 5%, 1% and 10%, and before each run the disk took 3.0 to
4.0 ms for its 4 KiB, with a limit of 6.06 ms.

- **Replaying a write costs about ten times what storing a row does.** The longest log holds
  1,121,000 writes, 24 µs each. A row of the snapshot takes 2.4 µs without an index. So for a small
  database the log since the last snapshot decides how long a restore takes, and
  `ArchiveConfig::snapshot_every` can keep it shorter.
- **Three indexes made the same restore five times as long.** They add 9.8 s for a million rows,
  about 3.3 µs for each index entry.
- **The first start was slower.** In the very first run the app took 0.474 s to answer, and 0.077 to
  0.096 s in the other four of that case. That run alone makes the spread of 20%. A new machine
  starts the app for the first time as well, so it may see the longer time. Nothing here says why.

### What it measures

How long a person waits once a machine is lost, from an empty data directory to the first
answered request. The instrument fills a database, archives it into a directory beside it with
the settings of `--archive-to` (GUIDE §15), and reads that archive into memory. Then the clock
starts, and it restores the archive into an empty directory. Then it starts a new process there
and asks it for the row that was written last. A wrong answer fails the run. Each case is
restored five times, and the run with the median total is published whole, so its parts add up:

| part | what it is |
|---|---|
| download | handing the objects over from memory, all GETs together |
| check | reading what the backup holds and checking its log, before anything is written |
| rows | storing the snapshot's rows and opening the database on them |
| replay | replaying the log since the snapshot, up to the last checkpoint |
| start | starting the app on the restored directory, up to its first answer |

| case | rows in the snapshot | log since the snapshot | GETs | bytes |
|---|---|---|---|---|
| 1M rows | 1,000,000 | none | 1,004 | 240.0 MB |
| 100k rows, longest log | 100,000 | as many objects as the defaults allow, 1,000 writes in each | 2,354 | 611.4 MB |
| 1M rows, 3 indexes | 1,000,000 | none | 1,004 | 240.0 MB |
| 100k rows | 100,000 | none | 104 | 24.0 MB |

A row is about 230 bytes, and a write is a commit that replaces one row.

**Building an index is no part of its own.** `restore` writes a row's index entries together with
the row, so what three indexes cost is the difference between the first case and the third.

**How long the longest log is.** With the defaults, the archive takes its next snapshot when the
log holds 1,024 objects more than the snapshot does. The instrument fills the log to within one
object of that, and fails if a little more doesn't bring the next snapshot. The archive ships
about once a second, so this is a little under twenty minutes of an app that takes 1,000 writes a
second. **The limit counts objects, not bytes.** An app that writes more has more in each object,
up to a whole log segment of 64 MiB, and replays that much more.

### What it can't show

- **The download.** A real one adds the time that the case's bytes take on your connection and
  about one round trip for each of its GETs, because `restore` asks for one object at a time. The
  log is read twice, once to check it and once to replay it, and both are counted.
- **A folder as the bucket.** `FsObjectStore` syncs an object and the directories above it before
  it hands the object over, six or seven syncs for a GET. What that costs depends on the disk.
- **A busy disk.** Each run waits for a calm one. "The first method", below, shows how much longer
  a restore can take without that.
- **Anything before the restore:** noticing, finding a machine, and building or copying the app.
- **A restore with a newer version of the app.** Migrations run when it starts, and no case has
  one.

### What refuses a run

The rules of the compile-latency instrument (above): a machine that was busy before the run or
slept during it, fewer than three accepted runs, or runs that lie more than 30% apart.

And a busy disk. Before the first case, the instrument writes 4 KiB and syncs them, 20 times, and
takes the median. It does that again before each run, and waits until the median is at most twice
the first one. After five minutes it takes the run anyway and refuses it. Each run prints its
value.

**These were settled before the first number.** The cases run in the order of the table, the most
telling first, and each prints its result when its fifth run is over. So an invocation that is cut
off keeps the cases it has finished, and a case without all five runs has no figure, however many
it had. A case that has a figure isn't measured again to get a better one. A refused case may be
measured again, whole, and then this section says how often it was refused.

### The first method (2026-12-25)

The first run left the archive in its directory, on the disk that it restored to, and before each
restore it waited only for the load to fall. (Apple M4 Pro, 12 cores, Darwin 27.2.0 arm64, apfs,
F_FULLFSYNC, `release` with redb's debug assertions on.) It accepted one case and refused three:

| case | total | of it download | |
|---|---|---|---|
| 1M rows | 2.599 s (2.571 to 2.834) | 0.179 s | accepted, spread 10% |
| 100k rows, longest log | 25.0 to 34.9 s | 0.9 to 4.6 s | **refused**, spread 39% |
| 1M rows, 3 indexes | 20.9 to 33.4 s | 7.1 to 18.6 s | **refused**, spread 60% |
| 100k rows | 0.57 to 3.79 s | 0.14 to 2.79 s | **refused**, spread 565% |

**Why the method changed.** Handing over the same 240 MB took 0.2 s in one case and up to 18.6 s
in another. `FsObjectStore` syncs what it reads, and a sync waits for whatever else its disk has
still to write, from this restore or from one before it. That is the likely reason, from reading
the code; nothing has measured it apart. Whoever has lost a machine has the archive on another
disk. So the objects now come from memory, and each run waits for a calm disk.

**This was decided before any number from the new method existed.** All four cases are measured
with it, the accepted one too, so that they can be compared. Its 2.599 s stays here and is not a
figure of the new method. The refused ranges are no figures at all.

## What a backup costs a running app

**While a full copy of the database is made, a backup to the app's own disk makes the median reply 28%
longer and p99 26%, and one to a bucket elsewhere makes the median 6% longer. Once the copy is there,
a steady load costs 3% at the median on the app's own disk, and nothing measurable elsewhere.** Those
are 20 rounds each on 0.9.0's code ("The longer steady run: the numbers"). By the limits below, the
copy on the app's own disk is a reason to change the design.

The first measurement follows. It was taken before `FsObjectStore` went from seven syncs for an object
to two, and it is the only one of an app under full load: that took 8% fewer requests with the bucket
on its own disk, and showed no measurable cost with it elsewhere.

Reproduce with `cargo run --release -p bench-harness --bin bench -- archive`, with `--dir PATH` to
measure another disk.

Taken on 2026-12-25, 19:30 to 19:50, on 9ba43248 (Apple M4 Pro, 12 cores, Darwin 27.2.0 arm64, apfs,
F_FULLFSYNC, `release` with redb's debug assertions on), in one invocation. No run was refused. The
medians of five rounds, times in ms:

| case | backup | requests a second | p50 | p99 | p99.9 | slowest |
|---|---|---|---|---|---|---|
| steady, during the first backup | off | 856 | 6.9 | 19.4 | 44.0 | 47.0 |
| | **same-disk** | 856 | **12.0** | 39.1 | 54.6 | 64.8 |
| | elsewhere | 856 | 7.2 | 23.6 | 43.9 | 50.4 |
| as many requests as it takes | off | 4,278 | 13.4 | 68.4 | 88.3 | 108.4 |
| | **same-disk** | **4,042** | 13.7 | 67.2 | 90.2 | 90.6 |
| | elsewhere | 4,829 | 11.1 | 64.0 | 79.5 | 94.2 |
| steady | off | 856 | 6.9 | 22.4 | 43.3 | 48.4 |
| | same-disk | 856 | 7.2 | 27.5 | 50.1 | 57.9 |
| | elsewhere | 856 | 8.2 | 29.3 | 53.4 | 59.5 |

How much worse than without a backup, round by round: the median change, and the least and the most.
A minus is better. What decides is this table and not the difference between two medians above.

| case | backup | requests a second | p50 | p99 | p99.9, in syncs | slowest, in syncs | in all |
|---|---|---|---|---|---|---|---|
| steady, during the first backup | same-disk | 0% | **+73% (+26 to +86)** | +102% (-99 to +124) | +2.4 (-707 to +5.0) | +3.0 (-708 to +5.6) | **a reason to change the design** |
| | elsewhere | 0% | +7% (-22 to +21) | +17% (-99 to +90) | +0.4 (-710 to +5.9) | +1.1 (-711 to +8.0) | unresolved |
| as many requests as it takes | same-disk | **+7.7% (+4.6 to +12.8)** | +6.0% (+2.7 to +11.7) | -1% (-8 to +7) | +0.6 (-6.4 to +3.1) | -0.7 (-9.9 to +2.0) | **noticeable** |
| | elsewhere | +1.1% (-14.0 to +4.5) | -2.7% (-17.0 to +3.3) | -5% (-14 to -2) | 0.0 (-9.6 to +0.8) | -0.6 (-10.5 to +1.0) | no measurable cost |
| steady | same-disk | 0% | +5.1% (-12.6 to +11.5) | +27% (-3 to +69) | +0.8 (-0.2 to +8.7) | +2.4 (-0.3 to +10.7) | unresolved |
| | elsewhere | 0% | +2.2% (-23.5 to +24.1) | +13% (-15 to +74) | +2.5 (-0.5 to +21.9) | +2.8 (0.0 to +24.6) | unresolved |

A sync was 4.01 ms.

- **Unresolved doesn't mean free.** Under the steady load, p99 was longer in four of five rounds with
  the bucket on the same disk, and in three of five with it elsewhere. DESIGN §9 item 11 has the run
  that would settle it.
- **One run without a backup stood still for about 2.8 s.** It was the first run of the case with the
  first backup, right after its database had been filled, and nothing here says why. No rule refuses
  it, so it counts, and all the changes near -99% and -700 syncs come from it. It hides a cost. In
  the other four rounds p50 and p99 were longer in each: with the bucket on the same disk by 64 to
  86% and by 73 to 124%, and with it elsewhere by 4 to 21% and by 9 to 90%.
- **The archive's receipt is not what costs.** It was written once a second and took 2.4 to 4.5 ms,
  while the app answers nobody. That doesn't show as a stall every second. Moments with replies slower
  than the p99.9 of the run without a backup came 0.00 to 0.35 times a second with one, and 0.10 to
  0.25 times without.
- **What probably costs is the bucket's syncs on the disk that the log needs.** `FsObjectStore` makes
  seven for each object of a full copy, one after the other, and a commit waits for the one that is
  running. In between it makes 14 a second. This is read from the code, and it fits that the same
  copy to a bucket elsewhere cost much less. DESIGN §9 item 10 has what could be changed.

**What else was running.** Spotlight indexed from about 19:34 to 19:36, with up to 290% of a core. To
go by the length of the runs, that was during the case with as many requests as it takes, where three
of the five rounds took fewer requests in all three kinds of run. Docker was up with four idle
databases. Nothing was measured again.

### The first backup again: the numbers

**With two syncs for an object, the median reply during a full copy on the app's own disk took 30%
longer than without a backup. With the old seven it took 49% longer, in the same rounds.** Both are
over the limit that is a reason to change the design. These five rounds showed no change in the
slowest replies with two syncs. The 20 rounds below do: p99 was 26% longer.

Taken on 2027-01-01, 18:25 to 18:35, on 5be444ad, the code of 0.9.0 (the same machine and system as
above), by `bench -- archive --steady 856`. No run was refused, and nothing was measured again. The
medians of five rounds, times in ms:

| backup | requests a second | p50 | p99 | p99.9 | slowest | files in the bucket |
|---|---|---|---|---|---|---|
| off | 856 | 8.99 | 32.03 | 55.25 | 65.05 | |
| **same-disk** | 856 | **11.87** | 33.10 | 46.46 | 57.04 | 518 (496 to 555) |
| every-path, as before | 856 | **13.61** | 42.61 | 57.80 | 64.47 | 466 (437 to 501) |

| backup | p50 | p99 | p99.9, in syncs | slowest, in syncs | in all |
|---|---|---|---|---|---|
| same-disk | **+30% (+29 to +33)** | +4% (-88 to +9) | -2.6 (-110.4 to +1.4) | -2.9 (-111.8 to +7.3) | **a reason to change the design** |
| every-path | **+49% (+33 to +54)** | +21% (-84 to +66) | +0.2 (-103.6 to +9.1) | -0.3 (-101.7 to +12.6) | **a reason to change the design** |

- **The copy itself is hardly faster, and DESIGN had expected a third of the time.** In equally long
  runs about a tenth more files were there at the end. So the syncs aren't what a copy mostly waits
  for, and nothing here says what is.
- **These figures compare with each other and not with the table above.** The app holds three times as
  many rows, and without a backup its median reply took 9.0 ms instead of 6.9.
- **One run without a backup was slow,** in the second round: p99 was 249 ms. All the changes near
  -88% and -110 syncs come from it.
- **What else was running.** Spotlight used about one core from 18:27 to 18:29. The load stayed under 4.

### The longer steady run: the numbers

**Once the first full copy is made, a backup costs next to nothing under a steady load.** With the
bucket on the app's own disk the median reply took 3% longer, which is the smallest cost that the
limits know, and with it elsewhere nothing was measurable. **During the full copy it is another
matter:** on the app's own disk the median took 28% and p99 26% longer, in each of the 20 rounds.

Taken on 2027-01-01, 18:35 to 19:35, on 5be444ad, right after the run above and on the same machine,
by `bench -- archive --steady 856 --long`. No run was refused, and nothing was measured again. The
medians of 20 rounds, times in ms:

| case | backup | requests a second | p50 | p99 | p99.9 | slowest |
|---|---|---|---|---|---|---|
| steady | off | 856 | 8.97 | 33.79 | 60.43 | 73.36 |
| | same-disk | 856 | 9.24 | 37.20 | 61.66 | 71.04 |
| | elsewhere | 856 | 9.11 | 35.28 | 58.69 | 68.56 |
| steady, during the first backup | off | 856 | 8.39 | 23.66 | 46.14 | 52.81 |
| | **same-disk** | 856 | **10.63** | **28.36** | 41.30 | 51.90 |
| | elsewhere | 856 | 8.99 | 21.69 | 37.66 | 47.15 |

The median change, the least and the most, and in how many of the 20 rounds it was worse. It counts
from 15 on:

| case | backup | p50 | p99 | p99.9, in syncs | slowest, in syncs | in all |
|---|---|---|---|---|---|---|
| steady | same-disk | **+2.8% (-2.6 to +8.9), 18** | +8% (-89 to +1069), 11 | +0.7 (-86 to +114), 11 | +0.8 (-88 to +115), 11 | **small** |
| | elsewhere | +1.5% (-5.7 to +7.0), 16 | +4% (-90 to +1040), 11 | -0.3 (-87 to +94), 9 | +0.8 (-88 to +95), 10 | no measurable cost |
| steady, during the first backup | same-disk | **+28% (+19 to +49), 20** | **+26% (+3 to +807), 20** | -0.3 (-2.4 to +69), 7 | +0.4 (-2.7 to +72), 10 | **a reason to change the design** |
| | elsewhere | **+5.8% (-2.3 to +17.5), 18** | -7% (-19 to +864), 6 | -1.7 (-5.5 to +72), 2 | -1.5 (-5.3 to +73), 4 | **noticeable** |

Requests a second were the same to 0.05% in every run.

- **This settles what the five rounds of 2026-12-25 left open.** Their p99 was 13 to 27% longer under
  the steady load. Over 20 rounds it was longer in 11, which is what chance does.
- **Single runs are slow for a reason that isn't the backup.** Under the steady load four of the 20
  runs without one had a p99 over 100 ms, and the worst was 302 ms. The widest ranges above come from
  such runs, on either side.
- **The first full copy is the cost to plan for,** and only on the app's own disk does it reach the
  slow replies too.
- **What else was running.** Three times in the hour a system process used 60 to 80% of a core for one
  sample of 20 s. The load stayed under 4.1.

### What it can't show

- **A real network.** `elsewhere` answers from memory after 30 ms. A client for a cloud store also
  needs CPU, for encryption above all, and shares the machine's connection with the app's users.
- **Another app.** This one writes in every request, one small row at a time. Reads wait for the same
  thread, and an app that mostly reads commits less.
- **Another disk.** With a slower sync than 4 ms, a backup on the same disk costs more.

Everything below was written before the first number.

### What it measures

What the users of an app notice when it runs with `--archive-to` (GUIDE §15). The instrument starts
`bench-app` on a new directory and sends it the canonical transaction over 64 connections. It does
that with the same binary and the same requests in three ways:

| run | the backup |
|---|---|
| off | none |
| same-disk | to a directory on the app's own disk. This is the worst case for that disk, because the bucket's syncs compete with the log's. GUIDE §15 says to use another one |
| elsewhere | to a bucket that takes 30 ms for each operation and never touches this disk. It stands in for one on another machine, and leaves what the app itself has to do |

There are three cases:

- **As many requests as it takes.** Each connection sends its next request when it has the reply to
  the last one.
- **Steady.** A fifth of what the first case reached without a backup. The requests are due on a
  schedule that doesn't wait for replies. One that is held up counts from when it was due, so a
  stall is charged to every request that it holds up.
- **Steady, during the first backup.** The app holds 2,000,000 rows of about 230 bytes, and the
  whole window lies within the snapshot. Each new generation makes such a snapshot again. (It is
  6,000,000 rows since the change below.)

A run is 5 s of warmup, which don't count, and a window of 20 s. A round is the three runs one after
the other, and they take turns at going first. Each case has five rounds. `bench-app` also times the
archive's receipt, the one file that a backup writes and syncs on the app's own disk while no
request can go on.

### How it is judged

**These limits were settled before the first number.** Each run with a backup is compared with the
one without in its own round. The median of the five changes decides, by this table:

| value | no measurable cost | small | a reason to change the design |
|---|---|---|---|
| requests a second | under 2% fewer | up to 5% | over 10% |
| p50 | under 2% longer | up to 5% | over 10% |
| p99 | under 5% longer | up to 10% | over 25% |
| p99.9, and the slowest reply | under half a sync longer | up to 2 syncs | over 5 syncs |

A sync is what 4 KiB take to be durable on this disk before the first case. One sync of the receipt
can hold a request up by that much, and by as much again if it just misses a commit, so two are what
the design is expected to cost. Between small and the last column a cost is noticeable, and GUIDE §15
has to state it.

If one of the five changes goes the other way, there is no measurable cost as long as the median
isn't above small. If it is, the case is unresolved and says nothing. The worst value of a case
counts for the whole case.

### What refuses a run

The rules of the restore benchmark (above): a machine that was busy before the run or slept during
it, and a disk that takes more than twice as long for a small write as before the first case. And:

- a request that wasn't answered with 200, which ends the invocation;
- a client that was busy for more than 90% of the window;
- a backup in the wrong state: any notice of the archive but `caught up`, no `caught up` before the
  window opens, or, in the third case, one before it closes.

A refused run takes its whole round with it, and at most two rounds are run again for that. A case
without five rounds has no figure. A case that has a figure isn't measured again to get a better
one. The cases run in the order above, and an invocation that is cut off keeps the ones it has
finished.

### The first backup again, with two syncs for an object

**Written on 2026-12-25, after the numbers above and before the first new one.** `FsObjectStore` now
syncs an object and the directory that names it, and no longer the whole path each time (DESIGN §9
item 10). So the case that gave a reason to change the design is measured once more, alone, with
`bench -- archive --steady 856`. The limits, the refusals, the window and the five rounds are the
ones above. What differs:

- **The third run of a round is `every-path`**, a bucket on the same disk for which the whole path is
  synced for each object, as before. The old way and the new one are then in the same rounds. For a
  bucket elsewhere nothing has changed.
- **The app holds 6,000,000 rows.** With 2,000,000 the faster copy could end within the window, which
  refuses the run. So the new figures compare with their own round and not with the table above.
- **The disk rests for 60 s after the app has been filled.** The run that stood still for 2.8 s was
  the first one after that.
- **The files in the bucket are counted when the window closes.** The runs are equally long, so this
  says how much faster the copy is. It has no limit and decides nothing.

`same-disk` and `every-path` are each judged against the run without a backup. The estimate in DESIGN
is that the copy takes about a third of the time, and that p50 stays over the limit while it lasts.

### The longer steady run

**Written on 2026-12-26, before its first number.** Under the steady load the five rounds above
contradict each other too much to say what a backup costs. DESIGN §9 item 11 planned 15 more to be
added to them. Since then `FsObjectStore` makes two syncs where it made seven, so those five were
taken on other code, and this run has 20 rounds of its own: `bench -- archive --steady 856 --long`.

- **Both steady cases**, each with the three runs of the first measurement: off, same-disk and
  elsewhere. The app of the second case holds 6,000,000 rows, and the disk rests for 60 s after it has
  been filled.
- **A value is worse if it is worse in at least 15 of the 20 rounds**, and then its median says by how
  much, by the limits above. With fewer, there is no measurable cost as long as the median isn't above
  small. If it is, the value is unresolved.
- Chance alone makes one value worse in 15 of 20 rounds in 2 of 100 runs. There are 20 values here,
  five for each backup in each case, so one of them alone, with nothing like it beside it, is weak
  evidence.
- A cost that shows in four of five rounds is found with a probability of 0.8. One that shows in three
  of five is mostly missed.
- What refuses a run is the same. At most eight rounds of a case are run again for that.
