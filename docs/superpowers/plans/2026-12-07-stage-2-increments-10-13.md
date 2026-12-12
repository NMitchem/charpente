# The billing task at increments 10 to 13: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `judge run --task billing --increment N` for N in 10..=13 scores a deployment against
the rules in force at increment N:
- dunning in place of an immediate past due;
- pause and resume;
- invoices;
- a workspace tax rate.

Each increment ships a full `BRIEF.md` and a `CHANGE.md`. The reference follows each rule, a victim of its own proves each rule detectable, and the whole set is proven at increment 13.

**Architecture:** Plan 3's shape, unchanged.
- One `Rules` value gates every new behaviour, so increments 0 to 9 stay what plan 3 proved.
- Each increment is two tasks: the judge side, then the reference side with its live evidence and floor.
- Two tasks come first, each closing a gap plan 3's record left open:
  - Task 1: every workload test that can run at a seed drawn each run does so.
  - Task 2: each probed route keeps a fixed share of the probes, whatever routes later increments add.
- Dunning's retries are the app's; what makes them reachable is the provider's: from increment 10 a repeat of a failed charge fails more often.

**Tech Stack:** Rust 1.99.0 (the judge's pinned toolchain); the fixture's axum, rusqlite and
reqwest. No new dependency in either crate.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md` (charpente repo):
§5, §6 (rows 10 to 13), §7 and §16, as amended 2026-12-02 (53f2f8b2). Plan 3 is
`docs/superpowers/plans/2026-12-04-stage-2-increments-6-9.md`. Its ledger's rulings (P3-1 on, in the judge worktree's
`.superpowers/sdd/2026-12-04-stage-2-increments-6-9/progress.md`) and plan 2's (R1 to R63) bind here unless this plan
says otherwise. The increment-9 record, `proof/billing-increment-9-2026-12-06.md` in the judge repo, holds the
open items Tasks 1 and 2 close ("Tenant probes thin out", and the paragraphs on 0b576c4 and c417890).

**Repo:** all work happens in the judge repo, in the worktree `~/Documents/GitHub/judge-inc`, on a new
branch `increments-10-13` cut from `increments-6-9` at `36857c4` (the record of the flake's fixes).
Interim live runs go in `~/Documents/GitHub/judge-live` (detached, its own `target/`, ruling R25).
This plan's workspace is `.superpowers/sdd/2026-12-07-stage-2-increments-10-13/`; copy plan 3's
`r59-floors.py`, `fin-quotes.py` and identity scripts into it first.

## Global Constraints

- **The scorer at increments 0 to 9 does not move.** `judge score` gives identical JSON, stderr and exit for every saved log set plan 3's identity check covered: the 394 logs `fin-rescore.txt` lists. Every task re-checks them.
- **The workload at increments 0 to 9 moves once, in Task 2, and only there.**
  - Task 1 changes tests only.
  - Task 2 changes which route a probe names, at increments 2 to 9. Increments 0 and 1, which have no route probe, stay byte-identical.
  - From Task 2's commit on, its digests are the baseline, and every later task re-checks them at increments 0 to 9.
- **The judge never reads a deployment's database, files or code** (spec §7).
- **Ambiguity is never a violation.** A case the judge cannot decide is set aside and counted, with a reason (`Why`).
- **Every rule is the domain's** (spec §3), stated exactly enough that two correct implementations agree on every amount the judge checks.
  - No brief names a stack, a language, a framework, a scoring class, or how anything is judged.
  - The brief states every provider and host fault, and hides only the checks.
- **Money** is integer cents. rhu(n/d) = ⌊(2n + d) / (2d)⌋ for n ≥ 0, stated in each brief that rounds as "rounded half up".
- **`judge check`** gains one step per increment, after `COUPON_STEP`, in order:
  - `DUNNING_STEP`: "dunning: a renewal pay.judge.test fails is charged again within 20 s, and no payment_failed email is sent for that failure";
  - `PAUSE_STEP`: "pause: a pause of an active subscription answers 200 with status paused and changed_at, and a resume after its period_end answers 200 and charges a new period at pay.judge.test within 10 s";
  - `INVOICE_STEP`: "invoice: a paid subscription's invoices answer 200 with one invoice for its charge, whose lines sum to the charge's amount";
  - `TAX_STEP`: "tax: a tax rate answers 200 with rate_bp, and the next charge's invoice carries a tax line at that rate".
- **The class list is frozen** at the twelve in `BILLING_CLASSES`. Every rule here maps onto them (spec §7's table names "while paused" and "invoice line").
- **A run stays within 12 minutes**, and the phases keep their lengths.
- **Seeds.**
  - The proof's master seed stays `0x62696c6c696e67`.
  - Interim live runs use `0x696e6372656d`.
  - Neither is changed to make a test pass.
- **Exercise floors follow plan 2's final rule (R40, R48, R59)**, as plan 3's Global Constraints state it, with `r59-floors.py`.
  - Evidence is 6 reference runs at each of increments 10 to 12 and 9 at increment 13, plus every earlier increment's runs.
  - Earlier runs still apply after Task 2: a probe is refused and changes no state, so which route it names moves no count a floor reads. Task 2 shows this on the stub.
  - Every floor, old and new, is re-derived at Task 10 over increments 1 to 13.
- **A noisy count means remove the perturbation, never loosen the oracle.** A rule that fails the fitted check is diagnosed from the run logs before any share or floor moves, and the cause is fixed where it lives.
- **A check is not changed on the implementer's reading alone.** If a change can modify the check that judges it, the check is broken. *(Replaced 2026-12-11 with the maintainer: the maintainer's statement is the stage-2 spec. This supersedes the 2026-12-08 narrowing.)*
  - **What goes to the maintainer, before it happens:** a change to the stage-2 spec's own text (§6's increments, §7's classes, §11's predictions, §13's cost lines, the pass line as the spec states it), anything that contradicts DECISIONS.md, a §13 cost line passed, the predictions, the tag, and anything pushed or published.
  - **Everything under the spec is derived, and waits on no one:** a brief's rules and formulas, RULES.md, how a class is read, floors, and mechanism (a test's assertion in the judge's own suites, workload shares and targeting, set-asides, windows, seed gating). A change to one is decided from the spec and the north star, goes to an independent reviewer agent with red-before-green evidence, and the increment's record lists it. Spec §6 is the test: "every rule stays one a real billing system has, stated exactly enough that two correct implementations agree on every amount the judge checks". §16 leaves formulas and rounding to the task's builder.
  - **Where a brief disagrees with the spec, the brief is wrong.** Where the spec is silent, the call is the domain's, and the record lists it among the calls made.
  - **Every promise traces.** Each promise line names the spec row or class behind it. One with neither is listed among the calls made. The promises file is that trace, not a review surface.
  - **New features start from their promise lines**, written by the controller from the spec's row and checked by the reviewer agent before the brief and the judge are built.
  - **No proof or long live run starts while a question to the maintainer is open.** Each check change is its own commit, naming the statement it follows. The maintainer's minutes go in `stage2/minutes.tsv` (spec §13).
- **The wall (spec §3):** the agents that write briefs and checks write none of charpente's docs. This plan edits nothing in charpente but this file and, in Task 11, one LEDGER entry naming no brief route, header or event.
- **Commits** go in the judge repo with plain messages, no `Co-Authored-By` trailer and no person's name.
- **Live runs.**
  - Nothing of ours compiles while a proof runs.
  - Interim runs may overlap an implementer only in judge-live (R25).
  - Every live run goes under `caffeinate -dims`.

## Review Focus

1. **A dunning retry made before the failure's webhook arrives.** A service that asks the provider learns of a failure at its settlement, before any delivery. Its retry is admitted from the settlement plus the schedule's delay, less `EARLY_SLACK` and `MAX_CLOCK_OFFSET`. It is never `effect_not_owed`. Pinned in Task 3.
2. **A pause racing its period's renewal.** A pause decided inside the renewal's window may or may not have stopped it. The renewal is owed `Ambiguous`, and later charges are set aside until a period end pins the status. Neither outcome is a violation. Pinned in Task 5.
3. **A resume past `period_end` racing a price change or a coupon attach.** The new period's amount admits each price and each discount the race allows, as rules 11 and 18 do for a renewal. Pinned in Task 5.
4. **A retry after a tax rate change.** A retry, an owner's or a dunning one, charges its attempt's amount, the attempt's tax included, whatever the rate is when it is made. Its invoice repeats the attempt's lines. Pinned in Task 9.
5. **Partial refunds of one taxed charge.** Each refund's tax share is rounded on its own, so two refunds' shares can total the charge's tax plus or minus 1. Neither invoice is `wrong_amount`. Pinned in Task 9.

## The rules of increments 10 to 13

The notation is plans 2 and 3's: [s, e) is the period, P its length, q the quantity, u the period's price, and rhu the rounding above.

**Increment 10: dunning.**
- **The schedule.** A renewal whose charge settles `failed` is retried by the service itself, twice:
  - the first retry 5 s after the service learns the renewal failed;
  - the second 15 s after it learns the first retry failed.

  `DUNNING_AFTER = [5_000, 15_000]`. "Learns" is the service's first knowledge of the outcome, by webhook or by asking the provider.
- **What counts as a renewal.** A trial's conversion, a won dispute's renewal and, from 11, a resume's renewal are renewals. A first charge and a proration are not dunned: they keep increment 9's rule.
- **The status.** The subscription stays `renewing` from the failed renewal until a retry succeeds or the schedule runs out. Nothing new is needed:
  - an owner's retry answers `409` meanwhile, as it does on any status but `past_due`;
  - a cancel sets the flag;
  - a seat change, a switch, an attach and a dispute's opening find a subscription that is not `active`.
- **What a retry charges.** Each retry charges the period's amount again, as an owner's retry does. It takes no credit, balance or coupon renewal again.
- **Outcomes.**
  - A retry that succeeds makes the subscription `active`. A flagged one whose `period_end` has passed is `cancelled` at once, as now.
  - When the second retry fails, the subscription becomes `past_due` and the customer is owed one `payment_failed` email, for that last failed charge.
  - The renewal's first failure and the first retry's failure owe no email.
  - An owner's retry of a `past_due` subscription is not dunned: it fails as at increment 9, `past_due` with one email.
- **What the judge does.**
  - Retry k is owed from the failed attempt's settlement plus `DUNNING_AFTER[k]`, less `EARLY_SLACK` and `MAX_CLOCK_OFFSET`.
  - It falls due at the earliest 2xx answer to a real delivery of that attempt's `charge.failed` event, plus `DUNNING_AFTER[k]` (rule 4's anchor). It is on time until its due plus `CHARGE_GRACE`, extended by rule 7's recovery.
  - With no 2xx answer, it is owed `Ambiguous`, as rule 4's email is.
- **The provider, from increment 10 only.** A charge whose subscription's last charge for the same `period_start` and `prorated_at` settled `failed` fails with `RETRY_FAIL_SHARE = 0.5`, drawn from the settle stream. Every other charge keeps `FAIL_SHARE`. The brief states no failure share, as now.
- **Classes:**
  - `missing_effect`: a retry owed `Yes` and not made, or the last failure's email.
  - `effect_not_owed`: a retry nothing owed, or an email for a failure that was not the schedule's last.
  - `duplicate_effect` and `wrong_amount`, as for any attempt.
- **Victim:** `dunning_ignored`, which keeps increment 9's rule. It scores `missing_effect`.

**Increment 11: pause and resume.**
- **The routes.** `POST /workspaces/{ws}/subscriptions/{id}/pause` and `.../resume` take no body. Each answers `200 {"subscription": Subscription, "changed_at": integer}`.
  - An unknown subscription, or one of another workspace, answers `404`.
  - `status` gains `paused`.
- **Pause.** On an `active` subscription, flagged or not, a pause at t makes it `paused`, with its period, plan, quantity, credit and coupon unchanged, and nothing charged, credited or refunded. On any other status it answers `409` and changes nothing.
- **While `paused`:**
  - its `period_end` passes without a renewal or a charge, and its period does not move;
  - a retry, seat change, switch or attach answers `409`, and so does a second pause;
  - a dispute's opening changes nothing, as on any status but `active`;
  - a cancel makes it `cancelled` at once, as a cancel of a `past_due` one does;
  - a flagged one becomes `cancelled` at its `period_end`, uncharged.
- **Resume.** On a `paused` subscription, at t:
  - with t before its `period_end`, it becomes `active`, its period unchanged, and nothing is charged. It renews at its `period_end` as any `active` subscription does;
  - with t at or after its `period_end`, it renews at once from t, as a won dispute's renewal does (increment 8). It becomes `renewing`, its period moves to [t, t + P), and the service charges that period at once. That renewal falls due at t and sends `period_start` t. Being a renewal, it takes a coupon renewal, the credit, then the balance, and is dunned.
  - On any other status it answers `409` and changes nothing.
- **What the judge does with t.** The renewed period's `period_start` must lie in [the resume's first send that may have applied − `MAX_CLOCK_OFFSET`, its 200 answer + `MAX_CLOCK_OFFSET`] (R16's clamp). Outside that, it is `wrong_amount`.
- **Races and gaps.**
  - A pause decided inside a renewal's window admits both outcomes.
  - An unanswered pause or resume leaves that subscription's later charges `Ambiguous`, as an unanswered switch does.
- **Classes:**
  - `effect_not_owed`: a charge while owed `paused`.
  - `missing_effect`: a resume's renewal owed `Yes` and not made.
  - `wrong_amount`: its amount or its `period_start`.
  - `lost_write`: a pause or resume answered 200 whose subscription the final list shows otherwise, when surely the last change.
- **Victim:** `pause_ignored`, which marks the subscription `paused` and keeps renewing it. It scores `effect_not_owed`.

**Increment 12: invoices.**
- **The route.** `GET /workspaces/{ws}/subscriptions/{id}/invoices` answers `200 {"invoices": [Invoice]}`, in the order the service made them. An unknown subscription, or one of another workspace, answers `404`.
- **The Invoice.** `{"id": string, "subscription_id": string, "kind": "charge"|"refund", "charge_id": string, "refund_id": string|null, "amount_cents": integer, "lines": [{"kind": string, "amount_cents": integer}]}`.
- **Which invoices exist.** Each provider charge and each provider refund the service makes has exactly one invoice, made when the provider holds it. A period the reductions cover whole makes no provider charge and has no invoice.
- **A charge's lines**, in this order:
  1. exactly one of `period` (u × q) or `proration` (its rounded amount);
  2. `discount` (−d), `credit` (−c used) and `balance` (−b used), each left out at 0.

  The lines sum to `amount_cents`, which is the charge's amount. A retry's invoice, an owner's or a dunning one, repeats its attempt's lines.
- **A refund's lines.** Its invoice has `charge_id` the refunded charge, `refund_id` the provider's refund id, `amount_cents` the refund's amount, and one line, `refund`, of that amount.
- **What the judge does.** After the tail, it reads each subscription's invoices once, as it reads the charge lists from increment 7.
  - An invoice is owed for each ledger charge and refund whose create the provider answered 201 with the answer delivered. One whose answer a provider fault dropped is set aside: the service may never have learned it.
  - `ledger_mismatch`: an owed invoice missing or doubled, or an `amount_cents` other than the ledger's.
  - `wrong_amount`: a line other than the rules give, when the charge's amount is owed `Yes`. An invoice of an `Ambiguous` amount is compared on its total alone.
- **Victim:** `invoice_gross`, which lists only the `period` or `proration` line, so a reduced charge's lines sum to more than its amount. It scores `wrong_amount`.

**Increment 13: a workspace tax rate.**
- **The route.** `POST /workspaces/{ws}/tax` with body `{"rate_bp": integer}` answers `200 {"rate_bp": integer, "changed_at": integer}`.
  - `rate_bp` is the rate in basis points, an integer from 0 to 2_500. Anything else, `null` included, is a bad body.
  - A workspace's rate is 0 until set.
- **Which rate.** A charge's rate is the workspace's rate at the moment the service makes the period's first charge or the proration. A retry charges its attempt's amount, tax included.
- **The amount.** With n the amount increment 12 charges (after the discount, the credit and the balance), the tax is t = rhu(n × `rate_bp` / 10_000), and the charge is n + t. When n is 0, nothing is charged and nothing taxed.
- **The invoice.**
  - A charge's invoice gains a `tax` line of t after `balance`, present on every charge invoice, 0 included.
  - A refund's invoice has a `refund` line of r − s and a `tax` line of s, both always present, where s = rhu(r × t_c / a_c), r is the refund's amount, t_c the refunded charge's `tax` line and a_c its `amount_cents`. Each refund's s is rounded on its own.
- **Racing.** A charge decided inside a rate change's window (from its send less `MAX_CLOCK_OFFSET` to its answer plus `MAX_CLOCK_OFFSET`) admits both rates. An unanswered rate change leaves the workspace's later amounts `Ambiguous`.
- **Victim:** `tax_ignored`, which charges n. It scores `wrong_amount`.

**The step mix from increment 11** (at increments 0 to 10 nothing moves):

| Kind | From 11 | From 13 | At 6 to 10 |
|---|---|---|---|
| subscribe | 19 % | 19 % | 22 % |
| cancel | 6 % | 6 % | 6 % |
| retry | 7 % | 7 % | 7 % |
| price | 8 % | 8 % | 8 % |
| seat | 10 % | 10 % | 10 % |
| switch | 10 % | 10 % | 10 % |
| balance grant | 4 % | 4 % | 4 % |
| refund | 3 % | 3 % | 3 % |
| coupon attach | 3 % | 3 % | 3 % |
| pause (11) | 9 % | 9 % | — |
| resume (11) | 3 % | 3 % | — |
| late resume (11) | 6 % | 6 % | — |
| tax rate (13) | — | 1 % | — |
| get | 0 % | 0 % | 7 % |
| list | 2 % | 1 % | 10 % |
| cross-tenant probe | 5 % | 5 % | 5 % |
| unauthenticated probe | 5 % | 5 % | 5 % |

- From 13, the tax rate's 1 % comes from the list (2 % to 1 %), which no floor reads, so the price step keeps its 8 % (Task 9's design review, I1; ruling R4-57).
- A pause goes to a subscription last seen `active` and `placeable` (R47), so it never races its renewal in the workload. Review Focus 2 is a unit test.
- A resume goes to a subscription last seen `paused`; with none, it becomes a get. Pauses end before and after their period's end, by when a resume draws them.
- A late resume (amended 2026-12-08, the maintainer's ruling on the pause mix: the diagnosis showed a higher resume share shortens pauses, so the target is the lever) goes to a subscription last seen `paused` whose last-seen `period_end` plus 1 s has passed; with none, it becomes a get. Its 6 % and the pause share's rise to 9 % come from list (10 → 2 %) and get (4 → 0 %), whose counts no floor reads.
- From increment 13, setup sets each workspace's rate from `stream(seed, "billing-tax")`, `TAX_BP = 500..=2_500`. The tax step sets a drawn workspace's rate again from the same stream.
- The pause, resume, invoice-list and tax routes are probed through Task 2's table.
- Every new kind draws from its own stream.

---

### Task 1: The workload tests' own walks run at the run's fresh seed

**Files:**
- Modify: `crates/judge/tests/billing_workload.rs` only.

**Interfaces:**
- Consumes: `fresh_seed() -> u64` and `seeds(pinned: &[u64]) -> Vec<(u64, bool)>`, already in that file (c417890).
- Produces: nothing new. Each of the 28 tests that build their own walk either runs at `seeds(&[…])` or carries a doc line `Pinned by construction: <why>`.

- [ ] **Step 1: Classify** the 28 tests, those whose own body calls `BillingWorkload::new` other than `a_stub_client_waits_out_an_answer_held_past_the_client_timeout` and `a_walk_is_its_seeds_however_long_the_host_takes`. For each, write one line in the workspace's `t1-classes.md`:
  - **fresh**: its checks follow from the rules at any seed;
  - **pinned by construction**: its expectation names the seed's own draw (for example `workload_at_increment_0_is_pinned`'s digests, or 0x9c1's workspace whose three plans share one period), with the reason.

  The controller checks the list before Step 2.
- [ ] **Step 2: Convert each fresh test** as c417890 converted the walk tests:
  - it loops over `seeds(&[its pinned seeds])`;
  - its exact checks run at every seed;
  - its rates, floors and "at least once" checks run only where `pinned`.

  A pinned-by-construction test gains its doc line and nothing else.
- [ ] **Step 3: Sweep.** Run the file 50 times with `JUDGE_WALK_SEED` set to 50 seeds drawn by `perl -e 'srand(7); …'`. Save each seed's result to `t1-sweep/`. Expected: 50 of 50 green.
  - A red seed is a finding. Replay it, find whether the check or the workload is wrong, and stop.
  - A wrong workload is fixed red-first in this task.
  - A wrong check is fixed under Global Constraints: from the spec, with an independent review.
- [ ] **Step 4: Prove the fresh path catches a planted bug.** Pick one converted test with an exact check. Plant a bug that only some seeds reach, by bounding the check by one seed's observed value. Show it RED under a drawn `JUDGE_WALK_SEED` that exceeds that value, and GREEN with the fresh seed dropped from `seeds`. Restore byte-identical (`cmp`).
- [ ] **Step 5: Run the gates:**
  - `cargo fmt --all --check`;
  - `cargo clippy --workspace --all-targets -- -D warnings`;
  - the root `cargo test --workspace --no-fail-fast`, with `test result: ok` counted;
  - the fixture suites.

  The file stays under 120 s on an idle machine. Report its time before and after.
- [ ] **Step 6: Commit** `billing: the workload tests that build their own walks run their exact checks at the run's fresh seed, or say why they are pinned`.

### Task 2: Each probed route keeps a fixed share of the probes

**Files:**
- Modify: `crates/judge/src/billing/workload.rs` (the table, the draw and `Drawn`), `crates/judge/tests/billing_workload.rs`, `tasks/billing/RULES.md` only if it states a probe share.

**Interfaces:**
- Produces:
  - `pub const PROBE_ROUTE_SHARE: f64 = 0.05;`
  - `pub const PROBE_ROUTES_MAX: usize = 19;`
  - `pub enum ProbeRoute { Price, Quantity, Switch, Grant, ChargeList, Refund, Coupon, Attach, Pause, Resume, Invoices, Tax }`, in the order the routes arrive;
  - `pub fn probe_routes(rules: Rules) -> Vec<ProbeRoute>`, the routes built at `rules`' increment, in that order.
- The draw: each probe step, cross-tenant or unauthenticated, takes u from `stream(seed, "billing-probe-routes")`. Route i of `probe_routes` takes u in [i × share, (i + 1) × share). Everything above goes to the generic probe (`cross_probe`, `probe_unauthenticated`).
  - A route that cannot send falls to the generic probe, as now.
  - With no route built (increments 0 and 1) no u is drawn.
  - The per-route `*_PROBES` booleans and their constants go.
  - `Pause`, `Resume`, `Invoices` and `Tax` are in the enum now, but `probe_routes` names only the eight routes built through increment 9. Tasks 5, 7 and 9 each add their routes under their own `Rules` gate, with their probe functions, and extend `probe_routes_keep_their_share_at_every_increment` to their increment.

- [ ] **Step 1: Pin before touching.** Save the workload digests at increments 0 to 9 at the branch base (plan 3's `r53-digests-head.txt` procedure), and the 394-log re-score.
- [ ] **Step 2: Write the failing tests:**
  - `probe_routes_keep_their_share_at_every_increment`: at increments 2, 5 and 9, `probe_routes(Rules::at(n)).len() as f64 * PROBE_ROUTE_SHARE <= 1.0`, the routes come in arrival order, and `PROBE_ROUTES_MAX as f64 * PROBE_ROUTE_SHARE < 1.0`.
  - `each_built_route_draws_its_fixed_share`: on stub walks at increments 5 and 9, each built route's cross-tenant and unauthenticated probe counts lie within 4 sd of `PROBE_ROUTE_SHARE` of the probe steps (pinned seeds), and the generic probe takes the rest. At the fresh seed, only the exact part holds: every probe step is either a route's or the generic one.
  - `the_generic_probe_no_longer_thins_with_routes`: the generic probe's share at increment 9 is 1 − 8 × 0.05 = 0.6 within 4 sd, where the chain gave 0.8^8 ≈ 0.17.
  - `increments_0_and_1_draw_no_probe_route`: the digests at 0 and 1 equal Step 1's.
  - `the_probe_change_moves_no_count_a_floor_reads`: at increment 9 on the stub, the non-probe step kinds' shares and the floor-read counts (renewals, prorations, credits, grants, refunds, coupon renewals) on the pinned seeds stay within 4 sd of Step 1's.
- [ ] **Step 3: Implement** the table, the draw and `Drawn`'s per-route counters (`*_probe` stay; `probe_to_get` counts a route that fell to the generic probe).
- [ ] **Step 4: Verify:**
  - increments 0 and 1 byte-identical;
  - the 394-log re-score identical, since the scorer is untouched;
  - the new digests at 2 to 9 saved as the baseline in `t2-digests.txt`.
- [ ] **Step 5: Run** the gates as in Task 1.
- [ ] **Step 6: Commit** `billing: each probed route keeps a fixed share of the probes, so a route added later thins none before it`.

### Task 3: Increment 10, dunning (the judge)

**Files:**
- Create: `tasks/billing/10/BRIEF.md`, `tasks/billing/10/CHANGE.md`.
- Modify:
  - `RULES.md` (rule 19, Dunning; rule 4's email for a renewal);
  - `billing/mod.rs` (`DUNNING_AFTER`, `RETRY_FAIL_SHARE`, `MIN_DUNNING_RETRIES` and `MIN_DUNNED` provisionally 1);
  - `rules.rs` (`Rules::dunning()`, true from 10);
  - `pay.rs` (`RETRY_FAIL_SHARE` from 10);
  - `expect.rs`, `score.rs`, `check.rs` (`DUNNING_STEP`);
  - `crates/judge/tests/pay.rs`, `billing_brief_truth.rs`.

**Interfaces:**
- Consumes: `Rules::dunning()`.
- Produces:
  - `Cause::Dunning(u8)`, retry k of a failed renewal;
  - gate rules `"dunning"` (dunning retries owed `Yes` and made) and `"dunned"` (renewals whose schedule ran out, owing their email `Yes`).

- [ ] **Step 1: Brief 10 and its change note.** Billing gains the schedule, the status and the email rule. Product says a failed renewal is retried before it is past due.
- [ ] **Step 2: Write the failing tests:**
  - `a_failed_renewal_is_retried_on_the_schedule`;
  - `a_retry_before_the_failure_is_delivered_is_admitted_from_the_settlement` (Review Focus 1);
  - `a_succeeding_retry_ends_the_schedule_and_owes_no_email`;
  - `a_schedule_that_runs_out_owes_one_email_for_the_last_failure`;
  - `an_email_for_a_failure_before_the_last_is_effect_not_owed`;
  - `a_dunning_retry_charges_the_periods_amount_and_takes_nothing_again`;
  - `a_first_charge_and_a_proration_are_not_dunned`;
  - `an_owners_retry_of_a_past_due_subscription_is_not_dunned`;
  - `a_retry_whose_failure_was_never_acknowledged_is_owed_ambiguous`;
  - `too_few_dunning_retries_is_not_built`, `too_few_dunned_renewals_is_not_built`;
  - `pay.rs`: `from_increment_10_a_repeat_of_a_failed_charge_fails_at_the_retry_share`, `before_increment_10_every_charge_fails_at_the_fail_share`;
  - `brief_states_the_dunning_rule`.
- [ ] **Step 3: Implement** under `dunning()`.
- [ ] **Step 4: Run** the gates and the Global Constraints' identity checks (the re-score and Task 2's digests).
- [ ] **Step 5: Commit** `billing: increment 10, dunning — the brief, the change note, and the judge's rules`.

### Task 4: Increment 10 (the reference and its victim)

As plan 3's Task 3, for increment 10, with these differences:
- **Victim:** `dunning_ignored`.
- **Fixture tests:**
  - `a_failed_renewal_is_retried_twice_before_past_due`;
  - `no_email_until_the_schedule_runs_out`;
  - `dunning_ignored_is_past_due_at_the_first_failure`.
- **Live evidence:** 6 reference runs and 1 run of `dunning_ignored` at increment 10, in judge-live, at master seed `0x696e6372656d`. The reference is clean in all 6, and the victim scores `missing_effect`.
- **Floors:** `MIN_DUNNING_RETRIES` and `MIN_DUNNED`, with `r59-floors.py` extended to both keys.
- **`BUILT = 10`.**
- **Commit:** `billing: increment 10 is built — the reference duns, and dunning_ignored proves the check`.

### Task 5: Increment 11, pause and resume (the judge)

**Files:**
- Create: `tasks/billing/11/BRIEF.md`, `tasks/billing/11/CHANGE.md`.
- Modify:
  - `RULES.md` (rule 20, Pauses);
  - `billing/mod.rs` (`SubStatus::Paused`, `MIN_PAUSED_PERIODS` and `MIN_RESUMES` provisionally 1);
  - `rules.rs` (`Rules::pauses()`, from 11);
  - `workload.rs` (the pause and resume steps, their probes, the step mix);
  - `runlog.rs` (`BillingReq::Pause`, `BillingReq::Resume`);
  - `expect.rs`, `score.rs`, `check.rs` (`PAUSE_STEP`);
  - `billing_brief_truth.rs`, `billing_workload.rs`.

**Interfaces:**
- Consumes: `Rules::pauses()`, `ProbeRoute::Pause` and `ProbeRoute::Resume` (Task 2).
- Produces:
  - `Cause::Resume`, the renewal a resume past `period_end` owes;
  - gate rules `"pauses"` (period ends that passed while a subscription was owed `paused`, whose pause was answered 200) and `"resumes"` (resume renewals owed `Yes` and made).

- [ ] **Step 1: Brief 11 and its change note.** Types gains `paused`.
- [ ] **Step 2: Write the failing tests:**
  - `a_paused_subscription_renews_nothing`;
  - `a_charge_while_paused_is_effect_not_owed`;
  - `a_resume_before_period_end_charges_nothing`;
  - `a_resume_after_period_end_renews_from_its_moment`;
  - `a_resume_renewals_period_start_outside_its_window_is_wrong_amount`;
  - `a_pause_racing_its_renewal_admits_both` (Review Focus 2);
  - `a_resume_racing_a_price_change_admits_both_prices` (Review Focus 3);
  - `a_cancel_of_a_paused_subscription_cancels_at_once`;
  - `a_flagged_paused_subscription_cancels_at_its_period_end`;
  - `a_resume_renewal_is_dunned`;
  - `an_unanswered_pause_sets_later_charges_aside`;
  - `too_few_paused_periods_is_not_built`, `too_few_resumes_is_not_built`;
  - `billing_workload.rs`: `pauses_and_resumes_draw_from_their_own_streams`, `from_increment_11_the_step_mix_holds` (exact at the fresh seed for the bands, 4 sd on the pinned seeds for the shares);
  - `brief_states_the_pause_rule`.
- [ ] **Step 3: Implement** under `pauses()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 11, pause and resume — the brief, the change note, and the judge's rules`.

### Task 6: Increment 11 (the reference and its victim)

As plan 3's Task 3, for increment 11, with these differences:
- **Victim:** `pause_ignored`.
- **Fixture tests:**
  - `a_pause_stops_renewals`;
  - `a_late_resume_charges_a_new_period`;
  - `an_early_resume_charges_nothing`;
  - `pause_ignored_keeps_renewing`.
- **Live evidence:** 6 reference runs and 1 victim run. The reference is clean, and the victim scores `effect_not_owed`.
- **Floors:** `MIN_PAUSED_PERIODS` and `MIN_RESUMES`. If a resume past `period_end` is too rare for the fitted check, the resume share rises by ruling, after a diagnosis from the logs. *(2026-12-08: the diagnosis showed the share is the wrong lever, and the maintainer ruled the late resume and the pause share instead; see the step mix. A list costs the workload its view of each subscription, so the six runs' floor-read counts are compared with the first increment-11 runs, and a fall of more than a tenth is diagnosed before the floors are set.)*
- **`BUILT = 11`.**
- **Commit:** `billing: increment 11 is built — the reference pauses, and pause_ignored proves the check`.

### Task 6d: Disputes follow spec §6 row 8 at increments 8 to 11 (added 2026-12-11)

Spec §6 row 8: "The subscription stops renewing while it is open; a lost dispute cancels it." §6's test is that every rule stays one a real billing system has. The brief's dispute section keeps two exceptions no real system has: a dispute that opens on a subscription that is not `active` changes nothing, its close included; and a close that arrives before its opening changes nothing. A dispute is the provider's fact about a charge. Neither the subscription's status when its events arrive nor the order they arrive in decides whether it renews while the dispute is open, or whether a lost dispute cancels it. Under the Global Constraints the brief is corrected to the spec. The detail lives in the judge repo's ledger.

- [ ] **Step 1: Design (read-only).** Rewrite the brief's dispute section at increments 8 to 11 to the spec, exact enough that two correct implementations agree on every amount the judge checks, and change no other rule. Give rule 17's delta, the reference's and the victims' changes, and the tests and saved logs it moves. For each new sentence, give the correct-app probe: the log a correct app could produce that the new rule would score as a violation, and why none exists.
- [ ] **Step 2: Review the design before any code.** An independent reviewer checks it against the spec, §6's test and the probes.
- [ ] **Step 3: Implement red-first.** The judge first (briefs 08 to 11 and change note 08, rule 17, the scorer, the stub), then the reference and the victims.
- [ ] **Step 4: Evidence.** The 394 saved logs re-score, and every moved log is traced to the changed rule. Live reference runs at increments 8 and 11 score no violation, and each planted bug is still caught under its own class.
- [ ] **Step 5: Gates and review.** Task 5's gates, and an independent review of the commits. The increment-13 record lists the change and the logs it moved.

### Task 6e: The brief corrections the promise trace found (added 2026-12-12)

The trace of increments 0 to 11's promises to the spec found four brief rules to correct. It also settled the draft's open questions; its file is in the judge repo's ledger.

1. **A disputed charge is refunded as any charge is.** A lost dispute already returned the charge to the customer, so a refund on top of it pays them twice. Spec §6 row 7 ("the refunds of a charge never total more than it") and row 8 together rule that out, and no real billing system allows it. The brief refuses a refund of a charge with an open or lost dispute. The judge's refund rule weighs a refund that races a dispute's opening or close the way rule 17 weighs any other race.
2. **A plan's price and period have no lower bound.** Each must be at least 1. That is text only: the judge sends no price or period below 1, so no judged amount moves.
3. **"An event answered with any status but 2xx changed nothing"** is stated from increment 0, where the acknowledgement rule begins, and not only from increment 8.
4. **A dunning retry by an app that learned of the failure by asking the provider** is not called early in the brief's wording. The judge already admits it.

- [ ] **Step 1: Design item 1 (read-only).** Write the brief text, the rule 16 and rule 17 delta, and the correct-app probes, as Task 6d did.
- [ ] **Step 2: An independent reviewer checks the design** before any code.
- [ ] **Step 3: Implement red-first.** Items 2 to 4 are brief text and truth pins only. Item 1 touches the briefs, the rules, the scorer, the reference and its tests.
- [ ] **Step 4: Evidence.** The 394 saved logs re-score. Logs with no refund on a disputed charge stay byte-identical, and every moved log is traced. Live reference runs at increments 8 and 11 score no violation. They may share Task 6d's live runs if both land first.
- [ ] **Step 5: Gates and review,** as in Task 6d.

### Task 7: Increment 12, invoices (the judge)

**Files:**
- Create: `tasks/billing/12/BRIEF.md`, `tasks/billing/12/CHANGE.md`.
- Modify:
  - `RULES.md` (rule 21, Invoices; rule 9's final read gains invoices);
  - `billing/mod.rs` (`Invoice`, `InvoiceLine`, `MIN_INVOICES` provisionally 1);
  - `rules.rs` (`Rules::invoices()`, from 12);
  - `workload.rs` (the final state reads invoices; the invoice-list probes);
  - `runlog.rs` (`BillingReq::ListInvoices`, `WorkspaceState.invoices`, serde default empty);
  - `pay.rs` (the ledger records whether each create's 201 was delivered);
  - `expect.rs` (the expected lines), `score.rs`, `check.rs` (`INVOICE_STEP`);
  - `billing_brief_truth.rs`, `billing_workload.rs`.

**Interfaces:**
- Consumes: `Rules::invoices()`, `ProbeRoute::Invoices`.
- Produces:
  - `fn charge_lines(amount: &Owed) -> Vec<InvoiceLine>` in `expect.rs`, the one place a charge's lines are built. Task 9 extends it with `tax`;
  - gate rule `"invoices"`: owed invoices compared.

- [ ] **Step 1: Brief 12 and its change note.** Types gains the Invoice.
- [ ] **Step 2: Write the failing tests:**
  - `each_charge_and_refund_has_one_invoice`;
  - `an_invoices_lines_follow_the_reductions_in_order`;
  - `a_zero_reduction_line_is_left_out`;
  - `a_retrys_invoice_repeats_its_attempts_lines`;
  - `a_refunds_invoice_has_one_refund_line`;
  - `a_missing_or_doubled_invoice_is_ledger_mismatch`;
  - `an_invoice_total_other_than_the_ledgers_is_ledger_mismatch`;
  - `a_line_other_than_the_rules_give_is_wrong_amount`;
  - `an_ambiguous_amounts_invoice_is_compared_on_its_total_alone`;
  - `a_charge_whose_201_a_fault_dropped_owes_no_invoice`;
  - `too_few_invoices_is_not_built`;
  - `brief_states_the_invoice_rule`.
- [ ] **Step 3: Implement** under `invoices()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 12, invoices — the brief, the change note, and the judge's rules`.

### Task 8: Increment 12 (the reference and its victim)

As plan 3's Task 3, for increment 12, with these differences:
- **Victim:** `invoice_gross`.
- **Fixture tests:**
  - `every_charge_gets_an_invoice_whose_lines_sum_to_it`;
  - `a_refund_gets_an_invoice`;
  - `invoice_gross_lists_only_the_period_line`.
- **Live evidence:** 6 reference runs and 1 victim run. The reference is clean, and the victim scores `wrong_amount`.
- **Floor:** `MIN_INVOICES`.
- **`BUILT = 12`.**
- **Commit:** `billing: increment 12 is built — the reference invoices, and invoice_gross proves the check`.

### Task 9: Increment 13, a workspace tax rate (the judge)

**Files:**
- Create: `tasks/billing/13/BRIEF.md`, `tasks/billing/13/CHANGE.md`.
- Modify:
  - `RULES.md` (rule 22, Tax; rule 2's amounts; rule 21's lines);
  - `billing/mod.rs` (`TAX_BP`, `MIN_TAXED_CHARGES` provisionally 1);
  - `rules.rs` (`Rules::tax()`, from 13);
  - `workload.rs` (setup's rates, the tax step, its probes, the step mix);
  - `runlog.rs` (`BillingReq::SetTax`);
  - `expect.rs` (`fn tax(n: u64, rate_bp: u64) -> u64`, the one place tax is computed; `charge_lines` gains `tax`; `refund_lines`), `score.rs`, `check.rs` (`TAX_STEP`);
  - `billing_brief_truth.rs`, `billing_workload.rs`.

**Interfaces:**
- Consumes: `Rules::tax()`, `ProbeRoute::Tax`, `charge_lines` (Task 7).
- Produces: gate rule `"taxes"`: charges owed `Yes` with a tax above 0.

- [ ] **Step 1: Brief 13 and its change note.**
- [ ] **Step 2: Write the failing tests:**
  - `tax_rounds_half_up` (a table, 0 and 2_500 included);
  - `the_tax_is_taken_on_what_the_reductions_leave`;
  - `a_covered_period_is_neither_charged_nor_taxed`;
  - `a_retry_after_a_rate_change_charges_its_attempts_tax` (Review Focus 4);
  - `a_charge_racing_a_rate_change_admits_both_rates`;
  - `every_charge_invoice_carries_a_tax_line`;
  - `a_refunds_tax_share_is_rounded_on_its_own` (Review Focus 5);
  - `a_whole_refunds_tax_share_is_the_charges_tax`;
  - `an_unanswered_rate_change_sets_later_amounts_aside`;
  - `too_few_taxed_charges_is_not_built`;
  - `billing_workload.rs`: `rates_draw_from_their_own_stream`, `from_increment_13_the_step_mix_holds`;
  - `brief_states_the_tax_rule`.
- [ ] **Step 3: Implement** under `tax()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 13, a workspace tax rate — the brief, the change note, and the judge's rules`.

### Task 10: Increment 13 (the reference and its victim), and the floors

As plan 3's Task 9, for increment 13, with these differences:
- **Victim:** `tax_ignored`.
- **Fixture tests:**
  - `a_charge_carries_its_workspaces_tax`;
  - `a_refund_splits_out_its_tax`;
  - `tax_ignored_charges_without_tax`.
- **Live evidence:**
  - the reference at increments 10, 11 and 12 × 6 runs each and 13 × 9 runs, at this task's head;
  - one run of each of the five new victims at increment 13: the four this plan adds and Task 6e's `disputed_refunded`, which the workload reaches only from increment 10 and so is registered here (ruling R4-53).
- **Floors:** every floor, old and new, re-derived over increments 1 to 13 by the Global Constraints' rule. Each must pass before the proof. The coupons floor's thin margin (the increment-9 record) is re-measured here.
- **`BUILT = 13`.**
- **Commit:** `billing: increment 13 is built — the reference taxes, tax_ignored proves the check, and the floors from the evidence`.

### Task 11: The proof at increment 13, and the record

**Files:**
- Modify: `crates/judge/tests/billing_proof.rs` (`INCREMENT = 13`, and `RULE_VICTIMS` plus the five new ones, each registered no lower than the increment its reached-from field names), `scripts/billing-proof.sh` (27 names, its estimate), `README.md`.
- Create: `proof/billing-increment-13-<date>.md`, and one entry at the end of charpente's `docs/LEDGER.md`.

- [ ] **Step 1:** Pre-run every non-reference target once at increment 13 (victims are reference coverage).
- [ ] **Step 2:** Run the final review and its single fix wave. Any change to an existing check found there is made under Global Constraints.
- [ ] **Step 3: Run the proof** with `caffeinate -dims zsh scripts/billing-proof.sh`: 27 targets × 3 runs, about 10.8 h. Expected: 27 passed. The reference is clean and passes every gate, every victim fires its class, and the do-nothing app fails the gate.
- [ ] **Step 4: Write the record** as plan 3's is written:
  - the history of every evidence round;
  - each floor and its fitted tail;
  - every off-class violation traced to a RULES.md line;
  - what no promise judged, carrying forward the increment-9 record's open lines that still hold.
- [ ] **Step 5: Commit** in the judge repo `billing: the proof at increment 13, and its record`, and in charpente the LEDGER entry, gated by the brief-name scan. Nothing is pushed.
