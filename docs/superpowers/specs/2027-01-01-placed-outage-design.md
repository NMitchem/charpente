# An outage a sim can place (1.0 stage 3, item 1)

**Status:** draft, 2027-01-01. Design only, nothing is built. The calls made here are listed in
§12 with the sentence each rests on. None of them contradicts a DECISIONS entry. File and line
references are to `0edea98b`.

**Where it comes from:** PLAN.md's 1.0 section, stage 3, item 1, and the after-launch row "An
outage a sim can place" (PLAN.md:599), whose trigger is met. The row comes from finding 10 of
0.5.0's docs-only build (`docs/experiments/2026-11-0.5.0-docs-only/README.md:175`) and ruling
R-29 in the same file.

## 1. Intent

`charpente test --sim` draws a provider outage in a quarter of its runs. It is how an outbound
job reaches Dead in a sim. The outage is placed by time: it starts at a drawn instant in the
first 2 s of virtual time and lasts at most 4 h. An app's calls are not placed by that clock. A
renewal is due when a period ends, and a reminder is due the day before. So the outage mostly
misses the one moment that matters to an app that talks to a provider: a call was applied, the
answer never came, and the provider then stayed away until the job gave up.

That moment is what DECISIONS §14's key rule is for. A job that is tried again after it died
must carry the dead job's key, because the dead job may have been applied. Today an app that
breaks this rule can pass batch after batch.

The change: the outage opens at a drawn call to its host instead of at a drawn instant, and in
half of those runs the opening call reaches the host and only its reply is lost. The app's
author writes nothing.

## 2. What goes wrong today, measured

### How it was measured

A throwaway patch to `charpente-sim` appended every run's outbound calls to a file: the start
time, the host, the job's key, what became of the call, and whether the model answered 2xx. It
is not committed. It reads and draws nothing that a run sees. As a check on it, the unchanged
fixture under master seed `0x98622018132ac497` gave `dead:SendReceipt` in 486 of 4096 runs,
which is the number `crates/outbound-fixture/tests/sim.rs:31` records.

Four apps, each driven by its own sim:

- **`crates/outbound-fixture`**: `charpente test --sim --dir crates/outbound-fixture --runs 2000
  --master-seed 0x98622018132ac497`. This fixture was tuned to the window. Its receipt is
  enqueued 2 s after the order for that reason alone (`src/lib.rs:116-122`).
- **`crates/charpente/examples/modelled_remote.rs`**: `cargo run -p charpente --example
  modelled_remote -- --runs 2000 --master-seed 0x98622018132ac497`.
- **Renewly**, attempt 2 of the 0.5.0 docs-only build, copied out of `docs/experiments/` and
  built against this tree. The port moves its two charpente dependencies to this tree and
  replaces one helper that has since left the public API (`durable_corruption_fired`) with a
  local copy. `--runs 500 --master-seed 0x19 --filter
  no_period_is_charged_twice_or_early`.
- **The day-out app**, written for this spec and described in §9. One to four renewals, each
  due a day after its request, on the default retry policy. `--runs 2000 --master-seed
  0x98622018132ac497`, over two checks, so 4000 runs.

### What the outage met

Each count is over the runs that drew an outage. "Landed" means the model answered 2xx. The last
row counts a run where one job's call landed and that job's last call of the run was refused by
the outage.

| | outbound-fixture | modelled_remote | Renewly | day-out app |
|---|---|---|---|---|
| runs that drew an outage | 523 | 523 | 137 | 994 |
| it refused at least one call | 485 (92.7%) | 350 (66.9%) | 135 (98.5%) | 16 (1.6%) |
| a call had landed before it | 417 (79.7%) | 263 (50.3%) | 9 (6.6%) | 0 |
| **one job landed, then was refused until it gave up** | 85 (16.3%) | 105 (20.1%) | **0** | **0** |

Three things follow.

- **Overlap alone is a poor measure.** Renewly's outage meets a call in almost every run. It is
  there before the first call and refuses everything, so no charge in these runs was in doubt.
- **The two apps with a schedule of their own never see the case.** The two that do see it get
  it from other faults close together in the first seconds: a power cycle with a call in
  flight, or a lost reply.
- **Work due a day out does not meet the outage at all in virtual time.** The 16 runs that did
  are all runs in which `clock:downtime` fired: the machine's clock jumped forward by up to
  three days, so the work came due early.

### What it costs

Two planted bugs, both the same mistake: after a job dies, the work is enqueued again as a new
job, which carries a new key.

| | today | after this change |
|---|---|---|
| Renewly, keyed per job (finding 10's plant), `--runs 2000 --master-seed 0x19` | 3 of 1909 tested runs fail | 29 of 1911 |
| day-out app, `on_dead` enqueues afresh, `--runs 2000 --master-seed 0x98622018132ac497` | **0 of 1988** | 44 of 1988 |
| day-out app, `on_dead` re-issues (correct) | 0 of 1989 | 0 of 1989 |

Of Renewly's three failures today, one is in a run that drew an outage. At that rate a default
batch of 256 runs misses the bug about two times in three. Renewly's plant is finding 10's,
rebuilt from its `FINDINGS.md`: the charge sends the platform's key, the proxy check on the
key's format is off, and the model's "recorded, then 502" answer is off. The finding recorded 1
of 1953 on an earlier version of that app.

The right-hand column is from a throwaway prototype of §4, not from a build.

## 3. Goals, non-goals, anti-goals

**Goals**

- An outage can open at any point of an app's life, at the app's own time scale: in the
  faulted phase, in the tail, and in work due days out.
- Every app with a host gets runs in which a call was applied, its reply was lost, and the host
  then stayed away.
- A failure says which call the outage opened on, at which host, and when.
- An app's author writes nothing to get this.

**Non-goals**

- More than one outage in a run, or an outage of two hosts at once. Nothing has shown a need.
- The outage in the platform's own swarm suites. It stays sampled for apps only (0.5.0 spec,
  §4(a)).
- Shrinking the outage's call number or length. The shrinker turns the axis off whole, as now.
- Losing the replies of calls already in flight when the outage opens (§5).

**Anti-goals** (any of these makes the change a failure even if it works)

- **A window the app sets.** PLAN's row refuses it: "a window the app sets is one it can choose
  to avoid".
- **A batch that moves without a host in the app.** Such an app makes no call, so nothing about
  it has changed.
- **A correct app that goes red.** An app that carries the key across a re-issue, and reads
  Dead as "may have been applied", must stay green.
- **A second draw stream renamed.** No other fault axis, input or entropy draw may move.

## 4. The model

### The config

`FaultConfig::outbound_outage` changes from `(Duration, Duration)` to `Option<Outage>`:

```rust
/// A provider outage on one host. It opens at the host's `call`-th outbound
/// call of the universe, counted from 1 across every process and retry, and
/// every call that starts within `length` of that one is refused.
pub struct Outage {
    pub call: u32,
    /// Whether the opening call reaches the host. If so, the model handles it
    /// and its reply is lost. If not, it is refused like the rest.
    pub lands: bool,
    pub length: Duration,
}
```

`None` is off. The pair's "a length of zero is off" goes away, and with it the special case in
`axis_on` (`crates/charpente-sim/src/lib.rs:3353`).

### What a call meets

In `SimOutbound::start` (`crates/charpente-sim/src/outbound.rs:307`), with an outage drawn:

1. The host is picked at the universe's first outbound call, from the declared hosts, by the
   stream `outbound_outage_host`. This is today's code and it does not change.
2. A call to that host adds one to the host's count. The count belongs to the simulated world,
   so a restart does not reset it.
3. When the count reaches `call`, the window opens: `[now, now + length)`.
4. The opening call lands when `lands` is set. It reaches the model after its drawn latency and
   no reply comes back, as under `outbound_lost_reply`. It marks
   `fault:outbound_outage_landed`.
5. Every other call to the host inside the window is refused with `ConnectionRefused` and marks
   `fault:outbound_outage`, as today.

The outage outranks the per-call rolls, as today. The per-call axes still roll once for every
call, whatever the outage decides, so turning the outage on or off moves no other axis's draw.

A request already on the wire when the window opens keeps the fate it drew. That is the rule
`quiesce_outbound_faults` already follows.

### The tail

`quiesce_outbound_faults` stops the per-call rolls and does not touch the outage, as today. What
is new is that an outage can now open after the quiesce, on a call first made in the tail. This
is intended: PLAN's row asks for "in the tail and in whole-day obligations too".

`Drive::recover` needs one change. `outage_left` (`crates/charpente-sim/src/drive.rs:798`)
computes the window's end from the config. It must read the end from the world instead, and
give zero while the window has not opened. An extension that runs into an opening outage ends
early at worst once, and the next one reads the window's end.

A driver written by hand sizes its own tail, and now allows for one more deadline: an opening
call that lands costs its job a timeout, where a refusal costs nothing. outbound-fixture's 600 s
tail still covers its receipt (450 s of backoff and one 30 s deadline).

### The draw

`sample_outage_field` (`lib.rs:547`) keeps its stream, `outbound_outage`, and its first draw,
`chance(0.25)`. What follows is new:

```rust
const LENGTHS: [u64; 4] = [60, 300, 1800, 4 * 3600];
let mut r = keyed_stream(seed, "outbound_outage");
cfg.outbound_outage = r.chance(0.25).then(|| {
    let reach = 1 << r.below(7); // 1, 2, 4, … 64
    Outage {
        call: 1 + r.below(reach) as u32,
        lands: r.chance(0.5),
        length: Duration::from_secs(LENGTHS[r.below(4) as usize]),
    }
});
```

Because the first draw is unchanged, an outage is on in exactly the seeds that have one today.
That matters even to an app with no host. Its runs cannot change, since it makes no call, but
the shrinker tries every axis that is on, so a failure's `--faults-off` list and replay count
would move if other seeds drew the axis.

**Why the call is drawn this way.** The sim cannot know how many calls an app will make. A call
number past the last one is an outage that never happens, and a small one never reaches the
second day. So the reach is drawn first, each doubling equally likely, and the call is uniform
below it. An app that makes this many calls to the host meets the outage in this share of the
runs that draw one:

| calls in the run | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
|---|---|---|---|---|---|---|---|
| met | 28.3% | 42.4% | 56.2% | 69.6% | 82.1% | 92.9% | 100% |

**Why 64.** Four limits were run on the same seeds. "Met" is outbound-fixture's share of
outages that refused a call (2000 runs, median 6 calls a run). "Days out" is the number of
Renewly's 137 outages that first touched a call after 2 s + 4 h of virtual time, which today is
none.

| largest call | 32 | 64 | 128 | 256 |
|---|---|---|---|---|
| outbound-fixture, met | 70.4% | 65.0% | 58.3% | 47.0% |
| Renewly, days out | 7 | 15 | 15 | not run |

Above 64 the small app keeps losing and Renewly gains nothing.

### What it gives the four apps

The same runs and seeds as §2's table, under the prototype:

| | outbound-fixture | modelled_remote | Renewly | day-out app |
|---|---|---|---|---|
| it refused at least one call | 340 (65.0%) | 520 (99.4%) | 134 (97.8%) | 434 (43.7%) |
| a call had landed before it | 260 (49.7%) | 426 (81.5%) | 119 (86.9%) | 280 (28.2%) |
| one job landed, then was refused until it gave up | 136 (26.0%) | 214 (40.9%) | 44 (32.1%) | 44 (4.4%) |

outbound-fixture's first row falls from 92.7%. That is the price of no longer being tuned to
the window, and the row that matters rises.

## 5. Approaches

- **A. A drawn call opens the outage, and a coin says whether that call lands (chosen).**
- **B. A drawn call opens the outage and is itself refused.** This is the row's letter. It was
  run on the same seeds with `lands` forced off. The day-out bug is found in 0 of 1988 runs, as
  today, and Renewly's in 4 of 1910. Placement alone does not reach the case, because something
  must still make a call land without an answer, and in the tail nothing else can: the per-call
  faults are off. Rejected.
- **C. The opening call always lands.** The first job the outage touches would then always have
  been applied, and an app that makes one call in a run would never see a job die without having
  landed. Both cases are real, and a check needs both: "never charged" and "charged without
  knowing it" need opposite handling. Rejected.
- **D. A start drawn over the run's span**, which is the row's alternative. The span is not
  known when the run starts. Idle virtual time is also most of a long run. Computed from the
  recorded calls of the runs without an outage, a start uniform over the span with today's four
  lengths meets a call in 4.1% of Renewly's runs and 2.3% of the day-out app's. Rejected.
- **E. Run each universe once to count its calls, then place the outage in a second run.** It
  would waste no outage. It doubles the cost of every such run, and the second run departs from
  the first where the outage opens, so the count is only a guess after that. Rejected.
- **F. A window the app sets.** Refused by PLAN's row and ruling R-29. It tests only the
  composition the author already suspects, and finding 10's builder met this one only by
  planting the bug.
- **G. Calls in flight at the opening lose their replies too.** This is closer to a real
  outage. It means rewriting the drawn fate of requests already sent, which nothing in the sim
  does today. The opening call already supplies the case. Left out until a bug needs it.

**Prior art** (NEIGHBORS.md says to read both; their docs were read 2027-01-01). In madsim the
test's own code cuts a node off and heals it (`clog_node`, `unclog_node`) at a virtual time the
author writes. In turmoil the test calls `partition` and `repair`, and `fail_rate` also breaks a
link at random when a message is sent. Opening a fault at a send, as `fail_rate` does, is the
idea used here. Placing it from the test's code is approach F.

## 6. What an app's author writes

Nothing. The outage is drawn for every app with a declared host, as today.

Two existing words get more useful:

- `require ["dead:<Job>"]` holds that the Dead path ran, for a job due at any time.
- `require ["fault:outbound_outage_landed"]` is new. It holds that some run lost an applied
  call's reply to an outage.

A test that builds its own `Sim` with its own `FaultConfig` can still set the field, as it can
today. `charpente test --sim` takes no such setting.

**What the author must know** (GUIDE §8 says it): an app that makes one outbound call in a run
meets the outage in about 7% of its runs (0.25 × 28.3%). On the default retry policy half of
those outages outlast the job, so it goes Dead in about 3.5%, and a batch of 256 runs misses a
required `dead:<Job>` about once in ten thousand. An app that wants it more often makes more
calls in a run. If an app makes more than 64 calls to a host on its first day, no outage opens
on its second.

## 7. What a failure says

The app's own check names the contract that broke. What the report lacks is the site. `fired:`
gives counts, and counts do not say which call was in doubt. So a failure block gains one line,
after `fired:`, in a run whose outage opened. This is the day-out bug, shrunk, as the prototype
printed it, with the new line added by hand from the same run's recorded calls:

```text
sim failure in fresh_renewals_charge_once: double charge: pay.test applied the renewal of plan=2 2 times
  seed:   0xd0bad0da572baaf1
  fired:  dead:Fresh: 1, fault:outbound_outage: 4, fault:outbound_outage_landed: 1, outbound:completed: 6, restart: 1
  outage: pay.test's call 2, 86400.002 s into the run, reached it and its reply was lost; every later call was refused for 1800 s
  inputs: plans=2
  shrunk: 8 faults off, in 11 replays
  repro:  charpente test --sim --filter fresh_renewals_charge_once --seed 0xd0bad0da572baaf1 --faults-off write_error,sync_error,bit_flip,misdirected_write,object_put_error,outbound_refused,outbound_latency,disk_latency
```

When the opening call did not land, the line reads:

```text
  outage: pay.test refused its call 3, 1.204 s into the run, and every later call for 300 s
```

The fix depends on the app's check, so the line does not guess at it. GUIDE §8's "Reading a
failure" gives it: a job refused after its call landed may already have been applied, so
re-issue it from `on_dead` under its own key (`tx.reissue_after`), or send an id of the effect
itself.

`--format json` carries the same facts. A failure's `config` holds
`"outbound_outage":{"call":2,"lands":true,"length_ns":1800000000000}`, or `null`. The failure
gains `"outage":{"host":"pay.test","at_ns":86400002000000}`, or `null` when none opened.

`FaultConfig::validate` refuses three hand-built configs:

- `FaultConfig.outbound_outage opens at call 0 — calls are counted from 1, so no call would open
  it; use call 1 for a host that is away from its first call`
- `FaultConfig.outbound_outage has a length of 0ns — it would refuse no later call; use None for
  no outage`
- `FaultConfig.outbound_outage lasts <length> — longer than u64 nanoseconds (584 years); shorten
  it`

A required key that never occurs keeps its text, which already names the key and the fixes.

## 8. What moves

A run moves only when its app has a host and its seed draws an outage. Those are a quarter of
seeds, and the same quarter as today.

### Recorded batches and numbers to measure again

| Where | What | How |
|---|---|---|
| `crates/charpente-cli/tests/demo.rs:42`, `GOLDEN`, master seed `0x434841524745` | 248 tested and 8 skipped become 249 and 7 under the prototype | `the_demos_output_is_pinned_whole` prints the new block. Check by hand that only counts moved: under the prototype one run that was refused at boot is now tested, and every other line and seed is the same. The file's other nine tests passed |
| `README.md:113-125` | quotes `GOLDEN` whole | copied from the same run, held by `readme_quotes_the_demos_batch_whole` |
| `crates/charpente-cli/tests/demo.rs:419`, a comment: 230 of 244 runs fail with the guard deleted, master seed `0xf931428f591be3a4` | the count | run that batch again with the guard deleted |
| `crates/outbound-fixture/tests/sim.rs:30-34`, a comment: `dead:SendReceipt` in 486 of 4096 | 328 under the prototype (§9) | the same command and master seed |
| `crates/outbound-fixture/tests/sim.rs:26-29`, a comment: `re-called` in 355 of 1024, master seed `0x222517d092c8c3b7` | 330 under the prototype | the same. **The comment is already stale: today's tree gives 320** |
| `crates/outbound-fixture/src/lib.rs:5-7` and `116-122` | the 2 s delay and the two rates that justify it | the delay goes (below), and the comment with it |
| `crates/charpente/examples/modelled_remote.rs:182-188`, a comment: a reply is lost in about one run in seventeen | 251 of 4096 today, 229 under the prototype | the same command as §2 with `--runs 4096` |
| `crates/charpente-cli/tests/cli.rs:613-622`, a comment on what two seeds show with the outage on | the description of `0x37c729667e04270c` | replay the seed without `--faults-off` |
| `docs/GUIDE.md:4570-4585` | 486 of 4096, 35 of 500, and the two consequences | rewritten (§10) |

**The receipt's 2 s delay goes.** It exists only so the receipt lands inside a window placed by
time. Without it `dead:SendReceipt` fires in 334 of 4096 runs, against 328 with it, under the
prototype. A fixture should not be tuned to a fault.

The nightly run (`.github/workflows/sim-nightly.yml`) draws a fresh master seed for
outbound-fixture, so it has no recorded number. Batches recorded in `docs/experiments/` and
`docs/LEDGER.md` are records of their releases and stay as they are.

### Tests whose text changes and whose universe does not

- `crates/charpente-sim/tests/drive.rs`, the tests that place an outage by hand, with seeds
  `0xD7_0A01`, `0xD7_0A02`, `0xD7_0B01`, `0xD7_0B02`, `0xD7_0B05` (twice) and `0xD7_0B09`. An
  outage from time zero becomes `Outage { call: 1, lands: false, length }`. The two window tests
  open at call 2. All 49 tests that run in the file passed under the prototype with only those
  literals changed, every extension count and due time included.
- `crates/charpente-sim/src/lib.rs`: `the_outage_axis_moves_no_existing_draw`,
  `an_outage_window_past_u64_nanoseconds_is_refused`,
  `the_outage_pick_draws_from_no_per_call_stream`,
  `an_outage_over_no_declared_host_refuses_no_call`, `the_outage_axis_is_sampled_app_only`,
  `app_runs_with_the_clock_axes_off_decide_as_before`,
  `the_clock_axes_draw_from_no_stream_but_their_own`, and
  `fault_axes_are_every_field_but_the_scope`.
- `crates/charpente-sim/src/harness.rs`: `human_failure_block_matches_the_pinned_shape` and
  `config_json_carries_every_fault_axis`.

### What does not move

- **Apps with no host.** sim-fixture's and invoicing's batches, human and JSON, were
  byte-identical between today's tree and the prototype (256 runs a check, master seed
  `0x5eed`). merge-fixture, whose batches are red by design and whose tests pin the shrunk
  failure, passed unchanged. The scaffold has no host either. The JSON of a hostless failure
  changes only in its `config` and in gaining `"outage":null`.
- **Pinned seeds in `demo.rs` and README that draw no outage:** `0x82eac71fbdeda9de`,
  `0x120da7120f248458`, `0xe89246396f6a95eb`, `0x11c23979e56d3608`.
- **`0x37c729667e04270c` and `0x4af3b8a4fb1dc3d0`** in `cli.rs` draw one and are replayed with
  it turned off. All 49 tests in the file passed under the prototype. With the receipt's delay
  dropped as well, both seeds still show what the test asserts, and `0x37c7…` marks the same
  coverage as before.
- **Every `run_universes_swarm!` suite,** which never samples the axis.

## 9. Oracles

### The test that is red today

`a_second_key_after_dead_is_caught_a_day_out`, in `crates/charpente-sim/tests/drive.rs`. It runs
two checks in process through `charpente_sim::harness::run`, which samples faults as
`charpente test --sim` does. The app is the day-out app of §2:

- `POST /kept/:id` and `POST /fresh/:id` each store a row and enqueue a renewal due in a day.
  The renewal is an outbound job on the default policy whose call carries the platform's key.
- `Kept`'s `on_dead` is `tx.reissue_after(1 h, dead)`. `Fresh`'s is
  `tx.enqueue_after(1 h, Fresh { .. })`, the planted bug.
- The model is `Idempotent::header("idempotency-key", Recorder::new())`. Each run draws one to
  four plans. The tail is two days. The check: no plan's renewal was applied twice.

The test asserts that `Kept` has no failure, that `Fresh` has at least one, that the first
says "double charge", and that `fault:outbound_outage_landed` is among what fired.

**Its floor.** 1024 runs a check, and at least one failure. The bug was met in 44 of 2000 runs.
A one-sided lower bound on that rate at 1e-6 is 0.97%, and at that rate 1024 runs miss it with
probability 5e-5. At the measured rate it is 1e-10. The master seed is pinned, so the floor
matters only when something renames the universes. Under master seed `0x1`, which the test pins:

| | `Kept` | `Fresh` |
|---|---|---|
| today | 0 of 1017 | 0 of 1020: **the test is red** |
| approach B (`lands` forced off) | 0 of 1017 | 0 of 1020: red |
| this design | 0 of 1017 | 37 of 1020 |

So the test also holds the landing, not only the placement. Both checks took about 4 s together
on four jobs (an observation, not a docs/BENCH.md figure).

### The rest

- **The window** (`outbound.rs`): with `call: 3`, two calls are answered, the third opens the
  window at its own start, a call one nanosecond before the end is refused, and one at the end
  is answered. Once with the third landing (the model saw it, no reply came) and once not. The
  other host is never touched, and a second handle's calls count too.
- **The tail** (`tests/drive.rs`), `an_outage_that_opens_in_the_tail_is_run_to_its_end`: the
  first call is made after the quiesce, the 4 h window opens there, and `recover` returns with
  the job Dead or Done and no `TAIL_SETTLE_CAP` failure.
- **The draw** (`lib.rs`): over 10,000 seeds the axis is on exactly where the stream's first
  `chance(0.25)` says, which is what holds hostless failures still. Every call is in 1 to 64,
  both values of `lands` and all four lengths occur, and the share of call 1 is within six
  standard deviations of 28.3%.
- **The report** (`harness.rs`): both forms of the `outage:` line, its absence when no outage
  opened, and the JSON.
- **The fixture's `require`.** `dead:SendReceipt` stays. With the delay gone it fires in 334 of
  4096 runs (8.2%). A batch of 256 misses it with probability 4e-10, or 6e-8 at the one-sided
  1e-6 lower bound (6.3%). Today's figures are 9e-15 and 6e-12.
- **No red on a correct app.** Under the prototype, 10,000 fresh runs each of outbound-fixture
  (9623 tested), `modelled_remote` (9567) and the day-out app's `Kept` check (9960) had no
  failure, master seed `0x20270101`. So did Renewly's seven checks at 256 runs each, master
  seed `0x19`. The build repeats these.
- **Mutation:** a scoped run over the changed functions with `--test-package charpente-sim`, and
  no survivor left unexplained. `.cargo/mutants.toml` gains no entry.

## 10. Docs, in the same commit (hard rule 6)

- **GUIDE §8** (and a line for hand drivers on the extra deadline, §4):
  - the axis table and the paragraphs under it (5936-5946), and the app-harness sample
    (5974-5984): the opening call, landing, the draw, and §4's table of calls against share;
  - "Coverage for a Dead path" (4561-4585): the two consequences go, and §6's "what the author
    must know" replaces them;
  - the tail's text (4406-4410, 4451-4461, 4759-4767): an outage may also open in the tail;
  - "Reading a failure": the `outage:` line and its fix.
- **DESIGN:** §7's `Drive` paragraph (2420-2428), which says a drawn outage runs to its end, adds
  that it can open there.
- **`charpente-sim`'s own docs:** the field (lib.rs:148-155), `quiesce_outbound_faults`
  (lib.rs:1808-1821), `outbound.rs`'s comments, and `Drive::recover` (drive.rs:336-343,
  371-377).
- **PLAN:** the row is closed with its commits, and says that the opening call may land, which
  the row did not ask for. Stage 3's item 1 is marked built.
- **CHANGELOG, Unreleased:**
  - Breaking: "**`FaultConfig::outbound_outage` is an `Option<Outage>`.** It held a start and a
    length. `Outage { call, lands, length }` opens at a host's `call`-th call. `(Duration::ZERO,
    d)` becomes `Some(Outage { call: 1, lands: false, length: d })`, and a length of zero becomes
    `None`. `--format json`'s config changes with it."
  - Changed: "**A provider outage opens at one of your app's calls, not in the first 2 s.** It
    can reach work due days out, and in half of its runs the call it opens on is applied and
    only the reply is lost. A green app can go red: one that enqueues a dead job's work again
    under a new key, or reads Dead as 'never applied'. GUIDE §8."
  - Added: the `outage:` line, the failure's `outage` in JSON, and
    `fault:outbound_outage_landed`.

## 11. What it breaks, and its size

- **At compile time:** a test that builds the field by hand, with the fix in the CHANGELOG line.
- **At run time:** a green app can go red in two ways. It enqueues a dead job's work under a new
  key, or reads Dead as "never applied", and then the red is the point. Or its check assumes
  that work first due more than 4 h in is always answered. That assumption was already false in
  the run's first hours and is now false everywhere.
- **In rates:** a `require`d key that rests on the outage fires at another rate, so it is
  measured again. outbound-fixture's fell by a third.
- **In a reader of the JSON:** `config.outbound_outage` has a new shape.

DECISIONS §15 covers all of it: APIs change in place and the minor version bumps.

**Size.** The prototype added about 60 lines of source and removed about 40, in four files
(`lib.rs`, `outbound.rs`, `drive.rs`, `harness.rs`). An estimate for the whole: 130 lines of
source with the report line, 250 of tests, and 100 of docs. It is one commit, because the axis,
its moved batches and its docs cannot be true apart.

**Order of landing.** `GOLDEN` and README move together, and README's block is what the demo
prints against this tree. From the landing until the next publish, a reader who runs the demo on
the published 0.8.2 sees 248 and 8 where README says 249 and 7. Landing it late in a release's
series keeps that gap short.

## 12. Questions, each answered

None needs the maintainer, because no answer contradicts a DECISIONS entry.

1. **May an app place the outage?** No. PLAN's row: "It stays drawn: an app-settable window is
   refused". MANIFESTO §8 agrees: "The guarantees are the product, so none of them can be
   switched off."
2. **May it open in the tail, after the quiesce?** Yes. PLAN's row: "in the tail and in
   whole-day obligations too". DESIGN already lets an outage run through the tail.
3. **May the opening call land, which the row does not say?** Yes, and it must. The row's stated
   aim is that every app "composes 'a call landed, then the host went away'", and §5 B measures
   that placement alone does not do it. The rule it checks is DECISIONS §14's: "A re-issue from
   `on_dead` copies a minted key together with its request". This is the one place the design
   goes past the row's letter, so the row is corrected in the same commit.
4. **Does a pinned number justify keeping the old pair beside the new type?** No. DECISIONS §15:
   when charpente's own API or output changes, "it changes in place and the minor version
   bumps".
5. **Should the outage be drawn more often, to offset the calls it misses?** No. The chance is
   the stream's first draw, and keeping it holds every hostless failure's repro line still (§4).
   §9's rates are enough without it.
6. **Do the platform's swarm suites get it?** No. The 0.5.0 spec, §4(a): "The outage axis is
   sampled app-only". Nothing here reopens that.
7. **Should the report explain the outage at all?** Yes. MANIFESTO §3: an agent "succeeds or
   fails on how fast and how precisely the framework says no". Hard rule 5 asks for the
   contract, the site and the fix. The check names the contract, the new line is the site, and
   GUIDE gives the fix.

## 13. Left to the builder

- How the outage's host and opening time reach the failure record. It must not mark the run as
  one whose check read fault state.
- The exact words of §7's lines, as long as they name the host, the call, the time, whether it
  landed, and the length.
- Whether the day-out app lives inside the test or in a module beside it in the same file.
