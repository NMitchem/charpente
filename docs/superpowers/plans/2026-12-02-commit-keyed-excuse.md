# The commit-keyed corruption excuse: implementation plan (1.0 stage 1, plan 2)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An app may excuse the absence of an acked write's effects only when the platform says recovery cut that write's commit in a run where durable corruption fired. Every excuse is in the run's record, a check that reads fault state itself is a hole the verdict names, and the universe-wide `checks::durable_corruption_fired` leaves the public API.

**Architecture:** The core names each record's log sequence number (`Group::first_seq`) and the last one recovery kept (`Db::recovered_through`). The kernel hands each answered write its sequence number (`Respond::committed`). A loss ledger, `checks::Losses`, takes acked sequence numbers, judges each open (a sequence number above that open's `recovered_through` was cut), fails the run when an acked commit was cut and no durable corruption fired, and answers one ack at a time, recording every yes on the run. `Drive` runs its phase through a `Losses` and answers per request (`Recovered::excuse_absence`). The batch JSON and the verdict carry every excused absence, and a check that reads fault state is a `fault_read` hole.

**Tech stack:** Rust (toolchain pinned 1.99.0), the workspace's existing crates only. No new dependency.

**Spec:** `docs/superpowers/specs/2026-11-28-verdict-design.md` §7, and its 2026-11-29 amendment for how holes are argued. The spike that measured the design: `.superpowers/sdd/2026-11-28-verdict/spike-commit-loss.md`, branch `spike/commit-loss` (worktree `../charpente-spike-loss`, 6 commits over 5f0c967f). Since 5f0c967f only `charpente-sim/src/harness.rs` and one line of `charpente-sim/src/lib.rs` moved among the files the spike touched, so its diff and its pinned seeds apply to main as they stand. The census of every call site of the old excuse, with file, line, enclosing function and what each excuses: `.superpowers/sdd/2026-12-02-commit-keyed-excuse/excuse-census.md` (pattern letters A to G; line numbers at 44a49575). Every brief that migrates sites cites its section.

## Calls this plan makes on top of the spec

The census found what spec §7 did not settle. Each call is the builder's, recorded in the ledger as a ruling.

1. **Loss is excusable only where durable corruption fired, and a loss where none fired fails the run.** Keyed by commit alone, "lost iff `seq > L`" is the very condition every durability oracle fails on, so an excuse with no gate would excuse a platform that cut a synced frame with nothing behind it (census §0.1). The spike measured "no loss without corruption" over 40,000 universes (0 cases); this plan makes it an assertion the platform holds, in `Losses` and so in `Drive`.
2. **`SimHost::durable_corruption_fired` and `SimHost::durable_corruption_count` stay public, as fault-state reads that mark the run** (Task 6), where spec §7 said they leave. Their only users route a durable refusal across nodes and wipes (census A and D sites: auth, realtime, replication), which has no recovered-through to key on, and an app that reads one in a check becomes a `fault_read` hole the verdict names. `checks::durable_corruption_fired`, the universe-wide excuse the scaffold and GUIDE taught, leaves as the spec says.
3. **Three oracles are restructured rather than excused**, because an answer there can rest on another request's lost commit while having none of its own (a repeat answered 200 writes nothing, a refusal records nothing; census §0.3, E1 to E3): the scaffold's fourth property, `drawn_inputs`' highest-bid check and invoicing's finalize arm. Task 7 and Task 8 state each new rule.
4. **An update's absent effect is an absence.** A finalize whose commit was cut leaves the invoice at its value before the update; excused, the check then requires exactly that value (census E3).
5. **The platform's own suites move to `Losses` where they hold a `Db` and their writes' sequence numbers** (http, transactions, migrations, group_commit, sim-fixture). Those that judge at the engine level (wal, typed_tables), the realtime event harness (census E4 to E6, shape 7) and auth's anti-vacuity guard (shape 8) keep the universe-wide question through a test-local helper reading `sim.coverage()`. A trigger-gated PLAN row records the commit-keyed upgrade for them (Task 9).
6. **An orphan outbound call stays a universe-wide give-up**, now one platform function, `checks::durable_jobs_or_give_up`, that `Drive` and every hand driver call (census F2 and shape 5). Keying it by the enqueue's commit needs each delivery to record that sequence number, which no stage 1 item asks for.

## Global constraints

- Hard rules 1 to 6 (CLAUDE.md). Nothing here reads a clock or draws entropy: the new state is sequence numbers the engine already assigns, and nothing new draws from an RNG, so pinned seeds keep their universes. A test that pins a seed asserts the scenario's reason (the phase's answers), not only the outcome.
- Public-API changes update GUIDE, `CHANGELOG.md` (its `## 0.8.0 (unreleased)` section) and `crates/charpente/examples/api.rs` in the same commit (hard rule 6; `guide-examples`' `api_census` fails a `pub fn` the page does not use). A pinned ```text block in GUIDE (`<!-- pinned -->`) must still appear in the code (`doc_truth`).
- Error and refusal text is product surface (hard rule 5): every new message names the contract, the site and the fix, and a test pins it.
- Assertions stay on in release (hard rule 4). Where the spike asserted, the build asserts.
- No new test file is planned. If one is added, it joins CLAUDE.md's per-crate list in the same commit (`doc_inventory` enforces it).
- F2 (`#[route]` headers and raw body) is being built at the same time in `../charpente-f2`, branch `f2`. It touches the macro, the http glue, `serve`, `describe`, tsgen, GUIDE §5 and §8's `Request::raw` lines, `api.rs` and CHANGELOG. Rebase onto main before each task's commit and commit named paths only. Expect conflicts in `CHANGELOG.md`, `api.rs` and GUIDE §8, and keep both sides.
- Evidence (CLAUDE.md): a core change is done when the sim suites are green over fresh seeds, with the count in the commit. Count green with `grep -c "^test result: ok"` on a `tee`d log, never from an absent `FAILED`. The shell is zsh: `${pipestatus[1]}`. Restore a hand mutation with `git checkout`, never `mv` (it keeps the mutated file's mtime and cargo reuses the mutated build).

## Review focus

The inputs the spec implies that no task's headline test exercises, most likely first. Each has its test in the task named.

1. **An app whose `build` commits while it opens** (a seed row, a migration): a boot that fails after that commit leaves a later open recovering more than the first. The judgement must use the first open after the power cycle. Test in Task 4 (`a_build_that_commits_at_open_is_judged_by_the_first_open`).
2. **A scripted duplicate under the same intent id from another principal**: a replayed answer maps to its own first copy, never to a same-route request from someone else. Test in Task 4 (`a_replay_maps_only_to_an_identical_first_copy`).
3. **A workload that acks a sequence number that never became durable** (it read `last_applied` before the commit, or after a write that wrote nothing): with no corruption, `Losses::opened` fails the run by name instead of excusing it. Test in Task 3.
4. **A sequence number reused after a cut**: an ack lost at one open, and a new ack at the same sequence number on the next timeline, are two acks; the new one is judged on its own. Test in Task 3.
5. **The same batch at `--jobs 1` and `--jobs 4`**: the excused lists come out in run order, byte-identical. Test in Task 5.

---

## Part A: the platform says which acked commits recovery cut

### Task 1: the core names a record's sequence number and what recovery kept

**Files:**
- Modify: `crates/charpente-core/src/db.rs` (the `Db` struct near :3680, `Db::open` near :3999, the `Group` impl near :5034, accessors near :4533)
- Test: `crates/charpente-core/tests/group_commit.rs`

**Interfaces:**
- Produces: `Group::first_seq(&self) -> u64`, the log sequence number the group's first staged record takes when it commits: one past the engine's last applied sequence number, `0` on an empty log. Record `k` of the group takes `first_seq() + k` (the engine assigns contiguously and asserts it, `engine.rs:242`).
- Produces: `Db::recovered_through(&self) -> Option<u64>`, the engine's `last_applied()` the moment `Db::open` finished recovery (right after replay, before any post-replay step that could commit), `None` for an empty log. It never changes for the handle's life.

- [ ] **Step 1: Write the failing tests** in `crates/charpente-core/tests/group_commit.rs`, using the file's `fresh_db(seed)` and `cfg()`:
  - `a_groups_records_take_first_seq_onward`: commit one transaction, then `begin_group`, assert `first_seq() == db.last_applied().unwrap() + 1` as read before the group, stage three writes, commit, assert `db.last_applied() == Some(first + 2)`.
  - `first_seq_follows_what_the_log_holds`: on a `fresh_db`, `begin_group().first_seq()` equals `db.last_applied().map_or(0, |s| s + 1)`. (charpente's own suite notes `last_applied()` is already `Some(0)` after an app's open, `crates/charpente/tests/group_commit.rs:1056`; this asserts against the log, not a literal.)
  - `recovered_through_is_fixed_at_open`: commit three transactions, power-cycle with no faults (`sim.restart()`, drop the handle, reopen on `sim.disk()`), assert `recovered_through() == last_applied()` at open, commit one more, assert `recovered_through()` is unchanged while `last_applied()` moved by one.
- [ ] **Step 2: Run, expect FAIL** (no such methods): `cargo test -p charpente-core --test group_commit`.
- [ ] **Step 3: Implement** `Group::first_seq` from `self.db.engine.last_applied()` and the `recovered_through` field, set in `Db::open` from `engine.last_applied()` right after replay (the spike's placement: `git diff 5f0c967f...spike/commit-loss -- crates/charpente-core/src/db.rs`). The doc comments carry the two facts the judgement rests on (spike §2): recovery refuses a bad frame at or below the store's horizon and cuts at one above it, never leaving a hole, so everything at or below `recovered_through` survived and everything above was cut; and sequence numbers are reused after a cut, so the value names the pre-crash timeline only as read at this open.
- [ ] **Step 4: Run, expect PASS**, then the crate: `cargo test -p charpente-core --no-fail-fast 2>&1 | tee <log>; grep -c "^test result: ok" <log>` (every suite ok).
- [ ] **Step 5: Docs and census.** Both are public: `crates/charpente/examples/api.rs` in the section that holds `Db` and `Group` (`cargo test -p guide-examples --test api_census` says where it wants them), a CHANGELOG `### Added` line, one sentence each in GUIDE beside `last_applied` (grep docs/GUIDE.md).
- [ ] **Step 6: Commit** `core: a group names its records' sequence numbers, and a Db what its recovery kept`.

### Task 2: the kernel tells a reply which commit its answer stands for

**Files:**
- Modify: `crates/charpente/src/kernel/mod.rs` (the `Respond` trait at :60, the request arm :829 to :930, `SimSource`/`SimReply` near :1790 to :1990)
- Test: `crates/charpente/tests/group_commit.rs` (charpente's own group-commit suite; it drives batches through `SimSource` and has failed-commit harnesses near :747)

**Interfaces:**
- Consumes: `Group::first_seq` (Task 1). `App::begin_group` (`http/app.rs:774`) returns the core `Group`.
- Produces: `Respond::committed(&mut self, seq: u64)`, a provided method with an empty default body, so `serve`'s reply and every other implementor are unchanged. The kernel calls it before `send` or `stream`, only for a request that staged a record and whose answer the commit left standing (no `CommitFailure` invalidates it).
- Produces: `pub type Commits = Arc<Mutex<Vec<(Option<u64>, bool)>>>` and `SimSource::commits(&self) -> Commits`, one slot per `push_at`, slot for slot with `answers()`: the sequence number the request's own record took, and whether its answer came from its intent record (the response carries `idempotent-replayed`, `http/intent.rs:32`). A replayed answer has no record of its own: `(None, true)`.

- [ ] **Step 1: Write the failing tests** in `crates/charpente/tests/group_commit.rs`, on an app with one write route and one read route, the requests pushed at one instant so they land in one batch:
  - `a_batch_names_each_writes_record_and_none_for_the_rest`: write A, a read, write B, a write the route refuses with a 4xx; `commits()` is `[(Some(s), false), (None, false), (Some(s + 1), false), (None, false)]`, `s` being `last_applied` before the run plus one. The test's comment says how it knows the four ran as one batch (a stat or a one-commit check the file already uses).
  - `a_replayed_write_has_no_record_and_is_marked_replayed`: two copies of one write under one `Request::intent`, the second pushed after the first is answered; slots `[(Some(s), false), (None, true)]`.
  - `a_request_a_failed_commit_invalidates_names_no_record`, on the file's existing failed-commit harness: every invalidated slot is `(None, false)`, and every request the failure did not invalidate keeps its sequence number.
- [ ] **Step 2: Run, expect FAIL**: `cargo test -p charpente --test group_commit`.
- [ ] **Step 3: Implement** from the spike's kernel diff (`git diff 5f0c967f...spike/commit-loss -- crates/charpente/src/kernel/mod.rs`), taking `first` from `group.first_seq()` right after `begin_group` instead of re-deriving it. Keep the spike's two asserts as invariants whose messages name what broke: a request staged at most one record, and after a successful commit `last_applied == first + records - 1`. No `SPIKE` marker survives.
- [ ] **Step 4: Run, expect PASS**, then `cargo test -p charpente --test group_commit --test intents --test kernel --no-fail-fast`, counted (3 ok).
- [ ] **Step 5: Docs and census.** `Respond::committed`, `Commits` and `SimSource::commits` into `api.rs` where the kernel section holds `Respond` and `SimSource`; CHANGELOG `### Added`; GUIDE's text on implementing `Respond` gains one sentence (`committed` is optional; the sim uses it).
- [ ] **Step 6: Commit** `kernel: a reply learns the record its answer stands for`.

### Task 3: `Losses`, the one rule that says which acked commits recovery cut

**Files:**
- Modify: `crates/charpente-sim/src/checks.rs` (the ledger), `crates/charpente-sim/src/lib.rs` (`Excused`, the run's list of excuses on `World` near :846, `Sim::excused`, and a crate-private reader of whether durable corruption fired)
- Test: unit tests in `crates/charpente-sim/src/checks.rs` beside `durable_refusal`'s
- Docs: GUIDE §8 "The checkers" and "Giving up", `api.rs`, CHANGELOG

**Interfaces:**
- Consumes: `Db::recovered_through` (Task 1).
- Produces: `pub struct Excused { pub ack: usize, pub label: String, pub seq: u64, pub missing: String }` in `charpente_sim` (lib.rs), deriving `Clone, Debug, PartialEq, Eq`. `ack` is the ack's index, `label` what the workload named it when it acked (for `Drive`: `ack` is the request's index and `label` is `"<METHOD> <path>"`).
- Produces: `Sim::excused(&self) -> Vec<Excused>`, every absence this run has excused so far, in order. Public: it lists only answers the workload already received.
- Produces, in `charpente_sim::checks`:
  ```rust
  pub struct Losses { /* private */ }
  impl Losses {
      pub fn new(sim: &Sim) -> Losses;
      pub fn acked(&mut self, seq: u64, label: impl std::fmt::Display) -> usize;
      pub fn opened(&mut self, db: &Db) -> Result<(), String>;
      pub fn excuse_absence(&self, ack: usize, missing: impl std::fmt::Display) -> bool;
  }
  ```
  - `acked` records that a write whose record is `seq` was acknowledged, and returns its index. A `Db::transact` that wrote one record has its sequence number in `db.last_applied()` right after; a kernel request's is in `SimSource::commits()`.
  - `opened` judges one open. It is called with every `Db` opened after an ack, in open order, before the workload reads anything (`recovered_through` is fixed at the open, so a later call on the same handle reads the same value; a different, later handle does not). Every pending ack whose sequence number is above `db.recovered_through()` is lost and leaves the pending set, so a sequence number reused on the next timeline is never matched to it. When it marks any ack lost and no durable corruption fired in the run, it returns `Err` naming the first such ack's label and sequence number, the recovered-through value, and that an acked commit was lost with no corruption injected: the workload acked a record that was not durable, or the platform lost one. That is a finding, never fallout.
  - `excuse_absence` is `true` exactly when ack `ack` was marked lost. On `true` it records an `Excused` on the run and marks coverage `excuse:absence`; on `false` it records nothing. It licenses an absence and never requires one. Panics when `ack` is not an index `acked` returned.
- Produces: a crate-private reader of whether durable corruption fired in the run (a `World` method or a `pub(crate)` fn), which the simulator's own code uses wherever it asks that question, so Task 6's marking never sees the platform's own reads.

- [ ] **Step 1: Write the failing tests** (checks.rs unit tests, on `Sim`s with explicit `FaultConfig`s and a one-table `Db`):
  - `an_ack_above_the_first_opens_recovered_through_is_lost` and `an_ack_at_or_below_it_survived`, on a universe the test finds by a bounded in-test search under `bit_flip: 1.0` (assert one was found, print its seed) where recovery cut the last of three acked writes.
  - `a_loss_where_no_corruption_fired_fails_by_name` (review focus 3): no faults, ack `db.last_applied().unwrap() + 1` (a record that was never written), restart, reopen; `opened` returns `Err` whose text names the label, the sequence number, the recovered-through value and the fix. Pin the text.
  - `a_reused_seq_is_a_new_ack` (review focus 4): an ack lost at the first open, a new ack at the same sequence number on the next timeline, a second open that keeps it; the first ack is lost, the second survived.
  - `excuse_absence_records_every_yes_and_nothing_else`: `sim.excused()` holds one `Excused` per `true`, with the ack's label, its sequence number and the `missing` text, and nothing for a `false`.
- [ ] **Step 2: Run, expect FAIL**: `cargo test -p charpente-sim --lib checks`.
- [ ] **Step 3: Implement.** The rule is the spike's (`git diff 5f0c967f...spike/commit-loss -- crates/charpente-sim/src/drive.rs`, its `lost`), moved into one type so `Drive` and every hand driver share it. Switch `durable_refusal` to the crate-private reader in the same change.
- [ ] **Step 4: Run, expect PASS**, then `cargo test -p charpente-sim --no-fail-fast`, counted.
- [ ] **Step 5: Docs.** GUIDE §8 "The checkers" gains `Losses`: what each method does, the call order, the gate's failure text quoted. "Giving up"'s `counter_survives` is rewritten to ack its write in a `Losses`, judge the reopen, and excuse the absent row with `excuse_absence`, which no longer gives the run up (a run whose only excuses the platform answered passes, spec §7). It is a compiled block: `cargo build -p guide-examples`. CHANGELOG `### Added`; `api.rs`.
- [ ] **Step 6: Commit** `sim: Losses, the one rule for which acked commits recovery cut, gated on corruption having fired`.

### Task 4: `Drive` runs its phase through `Losses` and answers one request at a time

**Files:**
- Modify: `crates/charpente-sim/src/drive.rs`, `crates/charpente-sim/src/checks.rs` (`durable_jobs_or_give_up`)
- Test: `crates/charpente-sim/tests/drive.rs`
- Docs: GUIDE §8 "A fault-free tail for an end-of-run check", `api.rs`, CHANGELOG

**Interfaces:**
- Consumes: `SimSource::commits` (Task 2), `Losses` and `Excused` (Task 3).
- Produces: `Recovered::excuse_absence(&self, i: usize, missing: impl std::fmt::Display) -> bool`: `Losses::excuse_absence` for the ack that `requests[i]`'s phase answer stands for, which is its own record or, for an answer replayed from its intent record, the record of its first copy in this phase. `false` for a request with no such record (unanswered, refused, read-only, or a replay whose first copy the phase did not commit). Panics when `i` is out of range, as `status` does.
- `Phase` keeps its two public fields and gains private ones; `Recovered` gains private ones only. There is no public set of lost requests (spec §7).
- Coverage: `drive:unmapped-replay` once per replayed phase answer whose first copy the phase did not commit (never excusable; spec §7 asks to measure how often correct apps hit it).
- Produces: `checks::durable_jobs_or_give_up(sim: &Sim, snap: &Snapshot) -> Result<bool, String>`. `Ok(false)` when `calls_have_durable_jobs` holds. When it fails and durable corruption fired, it gives the run up under the pinned reason `injected corruption cut an enqueue after its call reached the remote` (GUIDE :3984, held by `doc_truth`) with the check's text as detail, and returns `Ok(true)`. Otherwise `Err` with the check's text. The caller runs `dead_hooks_succeeded` first, since a failure outranks a give-up. `Drive::recover` calls it in place of its inline excuse.

- [ ] **Step 1: Port the spike's ground-truth app and write the failing tests.** The spike's `ledger` app, its sweep, its search and its pinned case are in `git show spike/commit-loss:crates/charpente-sim/tests/drive.rs`. Port the app as it is (`POST /write/:id/:value` puts `Entry { id, value }` and the shared `Slot`; twelve writes 1 ms apart, values drawn from alpha/bravo/charlie; request 7 re-sends request 3 under intent `dup-3`). Against public API only:
  - `loss_is_judged_exactly_against_ground_truth`: 1,000 universes from base `0x5B10000` on the spike's per-seed config (`FaultConfig::swarm` plus `sample_extended_fields`, then `bit_flip` from {0, 0.25, 1.0} and `misdirected_write` from {0, 0.01, 0.05, 0.2}). For every request the phase answered 200: if `excuse_absence(i, ..)` is `true`, its `Entry` is absent unless the tail re-sent its same-intent twin; if `false`, its `Entry` is present with its value. No excuse where neither corruption axis fired, and no run fails on the gate (the test reads coverage; test code may). Assert 0 mismatches, more than 0 excused requests, and more than 0 universes where request 7's replayed answer was excused. Print the counts.
  - The same body behind `#[ignore]` as `loss_is_judged_exactly_against_ground_truth_20k`, taking `SWEEP_RUNS` and `SWEEP_BASE` from the environment (defaults 20,000 and `0x5B10000`), for Task 10.
  - `bravo_alpha_alpha_reports_only_bravo_lost`: seeds `0xBAA07D1` (`bit_flip: 1.0`) and `0xBAA0679` (`misdirected_write: 0.3`), on the spike's configs (`write_error`/`sync_error` 0.3 over `FaultConfig::default()`; copy them from its pinned test). Assert the reason first: phase answers `[200, 500, 500]`. Then `excuse_absence(0, ..)` is `true`, `(1, ..)` and `(2, ..)` are `false`, and `Slot` holds alpha. If a seed no longer gives `[200, 500, 500]`, its universe moved: run the ported `#[ignore]`d `search_bravo_alpha_alpha` (base `0xBAA0000`), pin a hit, and say so in the commit.
  - `a_wrong_value_is_caught_where_the_old_excuse_passed_it`: the spike's planted bug (entry 5 stored as "wrong"), 1,000 universes; at least one universe fails on the wrong value in which a corruption axis fired, a run the old `durable_corruption_fired` excuse passed. Print both counts.
  - `excuse_absence_refuses_what_was_not_lost_and_records_nothing`: one run under `FaultConfig::none()`; `false` for an acked write, an unanswered request, a 4xx and a GET, and `sim.excused()` empty.
  - `an_excused_absence_is_recorded_with_its_request`: on `0xBAA07D1`, `excuse_absence(0, "Entry 0 (bravo)")` leaves `sim.excused()` holding one `Excused` with `ack: 0`, `label` the request's method and path as sent, the phase's sequence number, and the `missing` text.
  - `a_build_that_commits_at_open_is_judged_by_the_first_open` (review focus 1): an app whose `build` commits a seed row on every open and fails its first post-cycle boot after that commit (a counter in the closure); a request lost at the first open stays excused although the second open recovered more.
  - `a_replay_maps_only_to_an_identical_first_copy` (review focus 2): two requests with one intent id, path and body under two API keys; the second's answer never maps to the first's record. Find a universe in-test where only the first's commit was cut (bounded search, assert found, print the seed).
- [ ] **Step 2: Run, expect FAIL**: `cargo test -p charpente-sim --test drive`.
- [ ] **Step 3: Implement** from the spike's drive diff with these differences:
  - The phase's acks go into a `Losses`. `recover` calls `opened` with the first `Db` opened after its `sim.restart()` (the boot wrapper sees every App built). It does not assert that later opens agree (the spike did; a `build` that commits breaks that), only that none recovered less than the first, since disk faults are quiesced after the one power cycle; the message names both values. A gate `Err` from `opened` is `recover`'s `Err`.
  - The replay key is the whole request (`method`, `path`, `query`, `headers`, `body`), compared field by field since `Request` has no `PartialEq`, never the spike's narrower tuple: another principal is another intent record.
  - The inline orphan-call excuse becomes `durable_jobs_or_give_up`.
- [ ] **Step 4: Run, expect PASS**, then `cargo test -p charpente-sim --no-fail-fast`, counted.
- [ ] **Step 5: Prove the judgement's operands.** By hand, one at a time, each followed by `cargo test -p charpente-sim --test drive loss_is_judged` (and the gate's test for the fourth) and a `git checkout` restore: `>` to `>=` in `Losses::opened`'s comparison; `first + before` to `first + before + 1` in the kernel's request arm; every replay left unmapped; the gate's "corruption fired" read forced to `true`. The first three must go red with mismatches; the fourth must turn `a_loss_where_no_corruption_fired_fails_by_name` red. Record each result in the commit message.
- [ ] **Step 6: Docs.** GUIDE §8 "A fault-free tail for an end-of-run check" gains a subsection on loss: what `excuse_absence` answers, the gate, that it licenses an absence and never a present-but-wrong value, that every yes is in the run's record, the coverage key, and the two things it cannot close (the platform cannot check which request a missing effect belonged to; a replay whose first copy committed in an earlier process is never excusable). The hand-driver rules near GUIDE :4138 name `durable_jobs_or_give_up` and `Losses` in place of `durable_corruption_fired`. `api.rs`; CHANGELOG `### Added`.
- [ ] **Step 7: Commit** `drive: an acked request's absence is excused only when recovery cut its commit, and every excuse is recorded`, with the sweep counts and the four operand mutations' results in the body.

### Task 5: the batch and the verdict report every excused absence

**Files:**
- Modify: `crates/charpente-sim/src/lib.rs` (`UniverseEnd` near :3026, `end_of` near :3037), `crates/charpente-sim/src/harness.rs` (`CheckTally` near :1007, `tally` near :1291, `render_json` near :1500, the human renderer, the `--seed` replay near :1220), `crates/charpente-cli/src/verdict/mod.rs` (the per-check lines near :1138)
- Test: unit tests in `crates/charpente-sim/src/harness.rs` beside `json_carries_untested_and_the_batch_exit`
- Docs: GUIDE §8 "Reading a batch" and the verdict section, CHANGELOG

**Interfaces:**
- Consumes: `Excused`, `Sim::excused` (Task 3).
- Produces: `UniverseEnd.excused: Vec<Excused>`, filled by `end_of`.
- Produces, in `--format json`, on each check after `skipped_reasons`: `"excused":[{"seed":"0x…","ack":0,"label":"POST /notes/1","seq":3,"missing":"…"}, …]`, every excused absence of the batch in run order (the order `skipped_reasons`' `seeds` use, the same for any `--jobs`), `[]` when none. The verdict's sim section is this JSON verbatim, so the record carries it with no record change.
- Produces, in the human report, one line under a check that excused anything: `  excused: <n> absence(s) of acked writes whose commits recovery cut, in <m> run(s) (first: --seed 0x…)`. A `--seed` replay prints each: `  excused: ack <i> <label> (seq <s>): <missing>`.
- Produces, in the verdict's report, the excused count beside each check's passed/failed/skipped line. `decide` is unchanged: an excused run passed.

- [ ] **Step 1: Write the failing tests** in harness.rs: `json_lists_every_excused_absence_in_run_order` (two runs, one excusing two absences of one ack: the check's `excused` holds two entries under one seed, and the human line says `2 absence(s) … in 1 run(s)`); `excused_lists_are_identical_for_any_jobs` (review focus 5: one master seed at `--jobs 1` and `--jobs 4`, JSON byte-identical); `a_seed_replay_prints_each_excused_absence`. Update, in the same commit, every pinned JSON string the new field moves (grep `skipped_reasons` in harness.rs's tests and in `crates/charpente-cli/tests/`).
- [ ] **Step 2: Run, expect FAIL**: `cargo test -p charpente-sim --lib harness`.
- [ ] **Step 3: Implement** `UniverseEnd.excused`, a per-check `Vec<(u64, Excused)>` on `CheckTally` filled in run order, and the three renderings; the verdict reads `excused` off each check's JSON.
- [ ] **Step 4: Run, expect PASS**, then `cargo test -p charpente-sim -p charpente-cli --no-fail-fast`, counted.
- [ ] **Step 5: Docs.** GUIDE §8 "Reading a batch" shows the line and the field; the verdict section says the record's sim section carries every excused absence for a reader to judge, since the platform cannot check which request a missing effect belonged to. CHANGELOG `### Changed` (the JSON gains a field).
- [ ] **Step 6: Commit** `sim: a batch reports every excused absence, and the verdict's record carries them`.

### Task 6: a check that reads fault state is a hole the verdict names

Spec §7's accounting: "Reading fault coverage keys in a check's own logic (outside `require:`) is listed as a hole, as a fence `allow` is." Keyed on what the run did, never on a name in the source: a scan for `coverage(` misses an alias (`let read = Sim::coverage; read(sim)`), and an exemption by name reopens the hole.

**Files:**
- Modify: `crates/charpente-sim/src/lib.rs` (a per-run flag on `World`, set by every public reader of fault state), `crates/charpente-sim/src/checks.rs` and `drive.rs` (every internal read through the crate-private reader), `crates/charpente-sim/src/harness.rs` (count per check), `crates/charpente-cli/src/verdict/holes.rs` and `record.rs` (a hole kind and a table)
- Test: harness unit tests; `crates/charpente-cli/tests/verdict.rs` (its hole tests' fixture-app pattern)
- Docs: GUIDE §8 ("The checkers" and the verdict section), CHANGELOG

**Interfaces:**
- Produces: `UniverseEnd.read_fault_state: bool`. Set by `Sim::coverage`, `checks::durable_corruption_fired` (until Task 9 removes it), `checks::dir_entry_loss_fired`, `SimHost::durable_corruption_fired`, `SimHost::durable_corruption_count`, `SimHost::dir_entry_loss_fired`, `SimHost::dir_entry_loss_count`, and any other public function that returns whether or how often a fault fired (find them with `grep -n 'pub fn' crates/charpente-sim/src/lib.rs crates/charpente-sim/src/checks.rs`, and list them in the commit message).
- Not marking: the simulator's own reads (`end_of`, `require:`/`floor:`/`ceiling:`, `clock_fallout`, `durable_refusal`, `boot_through_fallout`, `Losses`, `Drive`, `durable_jobs_or_give_up`). The platform answers those. After the change, `grep -n '\.coverage()' crates/charpente-sim/src` shows only test code and the public function itself.
- Produces, per check in the batch JSON, after `excused`: `"read_fault_state":<runs>`.
- Produces: `HoleKind::FaultRead` (record word `faultread`, as `TimedOut` is `timedout`), one hole per check whose `read_fault_state` is above 0: `name` the check, `file` the package as its sim section names it, `line` 0. Argued by a fifth table, `[[fault_read]] check = "<check>"` with `why`, complete when the sim batch ran. Its unargued red reason, like the others, gives the entry that argues it, and names the fix: move the read into `require:`, `floor:` or `ceiling:`, or ask `excuse_absence` for an absence.

- [ ] **Step 1: Write the failing tests**: `a_check_that_reads_coverage_is_counted` (a check calling `sim.coverage()` reports `read_fault_state` equal to its run count); `the_platforms_own_reads_mark_nothing` (a check that drives an app through `Drive` and `boot_through_fallout`, under a config that fires clock and disk faults, reports 0); in the verdict suite, an app whose check reads `sim.coverage()` is red with one `fault_read` hole and the entry in its reason, and green once `verdict.toml` argues it; a `[[fault_read]]` entry naming no such check is a red reason by name.
- [ ] **Step 2: Run, expect FAIL.**
- [ ] **Step 3: Implement.** The negative space is the hard part: every read inside `charpente-sim/src` goes through the crate-private reader, or every scaffold check becomes a hole. The arguments file's parse error (`holes.rs:485`, "it reads four tables") names five.
- [ ] **Step 4: Run, expect PASS**, then `cargo test -p charpente-sim -p charpente-cli --no-fail-fast`, counted, and `cargo run -p charpente-cli -- verdict --dir crates/sim-fixture`. sim-fixture still calls `durable_corruption_fired` until Task 8, so it may now show `fault_read` holes; record what it shows in the ledger. Task 8 removes them.
- [ ] **Step 5: Docs.** GUIDE §8: the verdict's holes gain `fault_read`, with the reason; "The checkers" says which readers mark a run, and that `SimHost`'s per-host readers are for routing a durable refusal across nodes. CHANGELOG `### Added`; the CHANGELOG line that lists the verdict's four tables lists five.
- [ ] **Step 6: Commit** `verdict: a check that reads fault state is a hole, named by the check`.

## Part B: the universe-wide excuse leaves the public API

### Task 7: the scaffold, the examples and GUIDE move to the new excuse

**Files:**
- Modify: `crates/charpente-cli/templates/sim.rs.tmpl`, `crates/charpente/examples/drawn_inputs.rs`, `crates/charpente/examples/restart_under_faults.rs`, `docs/GUIDE.md` (every remaining mention; census, "docs/GUIDE.md"), `crates/charpente/examples/api.rs`
- Test: `crates/charpente-cli/tests/new.rs` (it builds and runs a fresh scaffold), and the examples' own sim runs (how `crates/charpente/Cargo.toml` runs its `examples` today)

**Interfaces:**
- Consumes: `Recovered::excuse_absence` (Task 4).

- [ ] **Step 1: The scaffold's first three properties** (census B sites :127, :185, :254): an absent row, `Echo` job or `NoteAdded` event of an acked note is excused by `recovered.excuse_absence(i, "<what>")` for that note's request index, and the property goes on to judge the rest. No `give_up` remains for an absence. `post_then_crash` returns the acked notes with their request indices.
- [ ] **Step 2: The scaffold's fourth property** (census E1) gets a new rule, each answer judged against the state of its own timeline:
  - The phase's answers that the tail did not re-send are judged against `first`, the body of the first such answer, which must be 200: each POST with `first`'s body answered `200 "1"`, each with another body answered the route's 400.
  - Stored note 1: if `first`'s request is not excused (`excuse_absence` is `false`), the stored body is `first`. If it is excused, note 1 is absent or holds the body of a tail re-sent POST answered 200.
  - The tail's answers are judged against the stored body, as today.
  - Exactly-once (at most one `Echo`, at most one `NoteAdded`) as today.
  Tests: the census's three orders, each pinned on a seed found by a bounded search: [alpha, alpha, bravo] with alpha#1 cut, [alpha, bravo, bravo] with alpha cut and bravo#2 re-sent, and [bravo, alpha, alpha] with alpha#1 answered 400. Each passes, and the mutation the template's header names (`==` to `!=` in `add_note`) still turns the property red.
- [ ] **Step 3: `drawn_inputs.rs`** (census B :173, E2 :184): an acked bid's claim (the lab's `Best` holds at least its amount) is excused only by an acked bid on the same lab, at the same or an earlier request index, with an amount at least its own, whose absence `excuse_absence` excuses. That covers a no-op bid whose basis was cut. The absence arm and the below-maximum arm both use this rule, and the file's header comment says why. Test: the census's counter-case (b1=500 acked then cut, b2=300 acked as a no-op) passes on a seed found in-test.
- [ ] **Step 4: `restart_under_faults.rs`** (census B :126): `excuse_absence` for the acked entry.
- [ ] **Step 5: GUIDE.** Every remaining `durable_corruption_fired` in prose and blocks (the census's docs/GUIDE.md list) moves to `excuse_absence`, `Losses` or `durable_jobs_or_give_up`; the multi-node paragraph says the per-host readers route refusals and are a `fault_read` hole in a check. `cargo build -p guide-examples` and `cargo test -p guide-examples --no-fail-fast`, counted.
- [ ] **Step 6: Run** `cargo test -p charpente-cli --test new --no-fail-fast` and the examples' runs, counted, and a fresh scaffold's `charpente test --sim` and `charpente verdict` (`new.rs` has the pattern), which must be green with no `fault_read` hole.
- [ ] **Step 7: Commit** `scaffold, examples, GUIDE: an acked write's absence is excused per request, and answers are judged in their own timeline`.

### Task 8: the fixtures and invoicing move to the new excuse

**Files:**
- Modify: `crates/sim-fixture/tests/sim.rs` (census C :117, :234), `crates/outbound-fixture/tests/sim.rs` (census C :222), `examples/invoicing/tests/sim.rs` (census E3 :210), `crates/charpente-sim/src/checks.rs` (`acked_implies_durable` runs its rounds through a `Losses`)
- Test: `crates/charpente-cli/tests/cli.rs:365-412` (`a_universe_whose_acked_write_durable_corruption_cut_gives_up`, four pinned seeds), and the fixtures' and invoicing's own suites
- Docs: GUIDE's `acked_implies_durable` entry, `api.rs`, CHANGELOG

**Interfaces:**
- Consumes: `Losses` (Task 3), `durable_jobs_or_give_up` (Task 4), `SimSource::commits` (Task 2).
- Produces: `acked_implies_durable`'s `verify` closure gains what it needs to excuse per ack; the exact signature is the implementer's, and GUIDE's entry and `api.rs` change with it. Its rounds ack each write in a `Losses` and judge every open (1 to 3 power cycles between an ack and its judgement, census shape 3).

- [ ] **Step 1: sim-fixture.** `counter_roundtrip_result` acks its one transaction in a `Losses` and excuses the absent row per ack (census shape 2). `acked_counter_survives_rounds` uses the reworked `acked_implies_durable`.
- [ ] **Step 2: outbound-fixture.** The orphan-call excuse becomes `durable_jobs_or_give_up`.
- [ ] **Step 3: invoicing.** It drives one kernel run by hand: ack each 200 through `source.commits()` in a `Losses`, call `opened` in the reopen's boot closure, and excuse per ack. The finalize arm (census E3): an excused finalize requires the invoice to be exactly Draft; an unexcused one requires Final or Paid, as today.
- [ ] **Step 4: The pinned seeds.** cli.rs:365-412 pins four seeds whose runs gave up on the old excuse (`fixture:acked-round-cut` 0xd11f0d8598465913; invoicing's customer, invoice and finalize at 0xbdcf73ee53d9348f, 0xd394d77bc8102880 and 0x2421cf2bd53cb2c1). Each now passes with an excused absence. Re-pin each to assert its reason (the corruption key it fired) and its `excused` entry, and rename the test to say so.
- [ ] **Step 5: Run** the three crates' suites and `charpente-cli`'s with `--no-fail-fast` (package names from each `Cargo.toml`), counted, and `cargo run -p charpente-cli -- verdict --dir crates/sim-fixture`, which must be green with no `fault_read` hole. Paste its result line in the commit.
- [ ] **Step 6: Commit** `fixtures and invoicing: excuse per ack, judged at every open`.

### Task 9: the platform's suites, and `checks::durable_corruption_fired` leaves

**Files:**
- Modify: `crates/charpente/tests/{http,transactions,group_commit,outbound,realtime,auth,typed_tables}.rs`, `crates/charpente-core/tests/migrations.rs`, `crates/charpente-sim/tests/{wal,drive}.rs`, `crates/charpente-sim/src/checks.rs` and `lib.rs` (the removal and its unit tests), `PLAN.md`, `DESIGN.md` (its four mentions), `api.rs`
- Docs: CHANGELOG `### Breaking changes`

Per the census's §5 shapes and §7 list:
- **To `Losses`:** http (:1346, :1442) and transactions (:625, :828), whose write `k` is sequence number `k`; migrations (:398), judged at every open including the remedy's (its plain variant's seed is one record, so only the whole seed can be excused; its scoped variant's records carry their sequence numbers); group_commit's burst workload (:2225), acking each 200 through `source.commits()`. An excused absence lets the universe go on to judge the rest, so the pinned give-up reasons (http.rs:1569, transactions.rs:1036) become excused-absence assertions, and every `ceiling:` or `floor:` that moves is re-pinned with its old and new counts in the commit.
- **Test-local helper:** wal (:396, engine-level; a held fence is its verdict), typed_tables (:531, engine-level; it already holds its sequence numbers), realtime's event harness (census E4, E5; :4843 becomes `|_| false`, census E6), auth's anti-vacuity guard (:1041). Each file gets one private `fn corruption_fired(sim: &Sim) -> bool` reading `sim.coverage()`, with a comment naming the PLAN row below.
- **Kept per-host readers:** auth (:251, :307, :309), realtime (:4184, :4248) and replication (:5996, :6166, :6925) are unchanged (call 2). replication's source census at :8818-:8826 still matches.
- **To `durable_jobs_or_give_up`:** outbound.rs (:3326); its pin at :3494 keeps its reason.
- **Forged signals** (`sim.cover("fault:bit_flip")` at migrations.rs:428, drive.rs:2623 and :2760, realtime.rs:6586, :6638 and :6673): the crate-private reader reads the same coverage keys, so these keep working. Confirm each still means what its name says.

- [ ] **Step 1: Migrate** the sites above, one suite per commit, each suite run with `--no-fail-fast` and counted before its commit.
- [ ] **Step 2: Remove** `checks::durable_corruption_fired` and its unit test. `git grep -n 'durable_corruption_fired('` then shows only the kept `SimHost` method, its tests and docs. CHANGELOG `### Breaking changes`: what left, what replaces it (`excuse_absence`, `Losses`, `durable_jobs_or_give_up`), and that an excused absence now passes where it gave up. `api.rs`; DESIGN's four mentions.
- [ ] **Step 3: PLAN.md.** Stage 1's corruption-excuse bullet records what was built. Add a trigger-gated row, **Commit-keyed excuses for the platform's own event, engine-level and anti-vacuity suites** (realtime's ledger, wal, typed_tables, auth), with the trigger: a defect in one of them that the universe-wide question hid, or stage 3's snapshot rehearsal needing per-event loss. The row "Mechanical enforcement of GUIDE §8's rule…" is marked taken by 1.0 stage 1 if it is not already.
- [ ] **Step 4: Run** the whole workspace with `--no-fail-fast`, counted against the baseline (113 ok, 2,545 passed at 2eb8d298): every suite ok; state the new totals and why they moved.
- [ ] **Step 5: Commit** each suite's migration as it lands, then `sim: the universe-wide durable_corruption_fired leaves the public API`.

### Task 10: evidence and close-out

- [ ] **Step 1: Fresh seeds.** `loss_is_judged_exactly_against_ground_truth_20k` at two fresh bases (not the spike's), 0 mismatches each. The app batches at fresh master seeds: `cargo run -p charpente-cli -- test --sim --runs 2000 --dir crates/sim-fixture`, and the same for invoicing and a fresh scaffold, each green. The universe count goes in the LEDGER entry.
- [ ] **Step 2: Mutation.** `df -h` first (91% full at setup). `scripts/mutants.sh --file crates/charpente-sim/src/drive.rs --file crates/charpente-sim/src/checks.rs --re 'Losses|excuse_absence|durable_jobs_or_give_up'` with `--test-package charpente-sim`, and `--file crates/charpente/src/kernel/mod.rs --re 'committed'` with `--test-package charpente`; check "Found N mutants" against the total. 0 MISSED, or each survivor argued in the LEDGER.
- [ ] **Step 3: The verdict.** `cargo run -p charpente-cli -- verdict --dir crates/sim-fixture` green; a fresh scaffold's verdict green; `verdict --check` on the sim-fixture record exits 0.
- [ ] **Step 4: Workspace gate** at the branch tip: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace --no-fail-fast`, counted.
- [ ] **Step 5: LEDGER** entry `2026-12-?? — the commit-keyed corruption excuse (1.0 stage 1, plan 2)`: what was built, the calls above, the census, the evidence with seeds and counts, and what is parked.
- [ ] **Step 6: Commit** `ledger: the commit-keyed corruption excuse`.
