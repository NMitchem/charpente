# The billing task at increments 1 to 5: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `judge run --task billing --increment N` for N in 1..=5 scores a deployment against
the rules in force at increment N (trials, price changes, seats, mid-period seat changes with
proration and credit, plan switches). Each increment ships a full `BRIEF.md` and a `CHANGE.md`.
The reference app follows the increment number the judge gives it. Each new rule is proven
detectable by a victim of its own, and the whole set is proven at increment 5.

**Architecture:** One `Rules` value, derived from the run log's increment, gates every new
behaviour in the workload, the expected world, the scorer, the gate and `judge check`, so
increment 0 stays byte-for-byte what plan 1 proved. The judge injects `JUDGE_INCREMENT` into
a billing deployment, and the fixture app reads it. Each increment is two tasks: the judge
side (brief, change note, RULES.md, workload, expected world, scorer, gate floor, check step,
unit tests against synthetic logs), then the reference side (the fixture follows the rule, a
rule victim, live runs that set the floor from measurement).

**Tech Stack:** Rust 1.99.0 (the judge's pinned toolchain); the fixture's axum, rusqlite and
reqwest. No new dependency in either crate.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md` (charpente repo), §5,
§6, §7 and §16, amended 2026-12-02 (53f2f8b2). Plan 1, which built increment 0, is
`docs/superpowers/plans/2026-11-29-stage-2-billing-task.md`. All work happens in the judge
repo, in a worktree `~/Documents/GitHub/judge-inc` on branch `increments-1-5` from judge
`main` at `eb4d693`.

## Global Constraints

- **Increment 0 does not move.** Every existing judge test stays green. At increment 0 the
  workload sends the same requests for the same seed, and `judge score` gives byte-identical
  JSON for each of the 39 proof logs in `~/Documents/GitHub/judge-billing/proof-runs/billing/`
  (Task 1 proves both). Task 0 does not change at all.
- **The judge never reads a deployment's database, files or code** (spec §7).
- **Ambiguity is never a violation.** A case the judge cannot decide is set aside and counted.
- **Every rule is the domain's** (spec §3, "A brief that leans on either stack"). A rule
  exists because a real billing system has it, and is stated exactly enough that two correct
  implementations agree on every amount the judge checks. No brief names a stack, a
  language, a framework, a scoring class, or how anything is judged.
- **The brief states every provider and host fault** and hides only the checks (spec §5).
- **Money** is integer cents. "Rounded half up" means, for an exact quotient n/d with n ≥ 0,
  the integer ⌊(2n + d) / (2d)⌋, and each brief that rounds says so in those words. Periods
  are whole seconds in the API; every time is Unix milliseconds.
- **The class list is frozen** at the twelve in `BILLING_CLASSES`. No class is added.
- **A run stays within 12 minutes** (spec §16); the phases keep plan 1's lengths.
- **The proof's master seed stays `0x62696c6c696e67`.** Interim live runs in Tasks 3, 5, 7,
  9 and 11 use master seed `0x696e6372656d` ("increm"), written here before the first run.
  Neither is changed to make a test pass; a victim whose class does not fire is a finding
  about the judge.
- **The wall (spec §3):** the agents that write briefs and checks write none of charpente's
  docs. This plan edits nothing in charpente but this plan file and, in Task 12, one LEDGER
  entry naming no brief route, header or event.
- **Commits** go in the judge repo with plain messages, no `Co-Authored-By` trailer and no
  person's name.

## Review Focus

1. **A price change racing a renewal.** A renewal that falls due inside the change's window
   may charge either price; neither is `wrong_amount`. Pinned in Task 4.
2. **An unanswered seat change or plan switch.** It may or may not have applied, so later
   amounts of that subscription are set aside and counted, never `wrong_amount`. Pinned in
   Tasks 8 and 10.
3. **A proration that rounds to 0 cents.** No charge is owed, and a 0-cent charge is
   `effect_not_owed`. Pinned in Task 8.
4. **Credit that covers a whole renewal.** No provider charge is owed, the period still
   moves, and the remainder carries; no `missing_effect`. Pinned in Task 8.
5. **A cancel racing a trial's end.** Within `CANCEL_MARGIN` of the end, a conversion charge
   is owed ambiguously, never `effect_not_owed`. Pinned in Task 2.

## The rules of increments 1 to 5

The briefs state these and the expected world computes them. Notation: a subscription's
current period is [s, e); q is its quantity; u is the period's price (cents per seat); c is
its credit in cents; rhu(n/d) is the rounding defined above.

**Increment 1, trials.** A plan gains `trial_s` (an integer ≥ 0, optional in the create body,
default 0; the Plan JSON always carries it). Subscribing to a plan whose `trial_s` > 0
creates the subscription as `trialing` with period [t, t + trial_s × 1000) and charges
nothing. At the `period_end` of a `trialing` subscription: if `cancel_at_period_end` is true
it becomes `cancelled` with nothing charged; otherwise it renews exactly as an `active`
subscription does at its `period_end` (it becomes `renewing`, its period moves to [e, e + P),
and that period is charged at once). Cancel on a `trialing` subscription sets the flag and
keeps the status. Retry on it answers 409. The status list gains `trialing`.

**Increment 2, price changes.** `POST /workspaces/{ws}/plans/{id}/price` with body
`{"price_cents": integer}` answers `200 {"plan": Plan}`; another workspace's plan answers
404. Brief 00's "Every charge, whether a first charge, a renewal or a retry, is at the plan's
price" becomes: a period's first charge is at the plan's price at the moment it is made, and
that is the period's price; a retry charges the period's price again; a price change never
charges, refunds or re-charges a period already charged. A price change thus applies from
each subscription's next period (a renewal or a trial's conversion).

**Increment 3, seats.** The subscribe body gains an optional `quantity` (an integer ≥ 1,
default 1); anything else is a bad body. The Subscription JSON carries `quantity`. A period's
charge is the period's price × `quantity`.

**Increment 4, seat changes.** `POST /workspaces/{ws}/subscriptions/{id}/quantity` with body
`{"quantity": integer}` answers `200 {"subscription": Subscription, "changed_at": integer}`,
where `changed_at` is when the change took effect. On a `trialing` subscription the quantity
changes and nothing is charged or credited. On an `active` one, at t = `changed_at`:
- an increase from q to q′ charges rhu((q′ − q) · u · (e − t) / (e − s)) at once, unless that
  is 0. The charge sends `period_start` s and `prorated_at` t. The subscription becomes
  `pending` until it settles: `succeeded` makes it `active`; `failed` makes it `past_due` and
  owes one `payment_failed` email; a retry charges the same amount with the same
  `prorated_at`;
- a decrease adds rhu((q − q′) · u · (e − t) / (e − s)) to `credit_cents` and charges nothing;
- the same quantity changes nothing.
On any other status it changes nothing and answers 409. The Subscription JSON carries
`credit_cents`. A renewal or a trial's conversion charges u · q − min(c, u · q) and takes
what it used from the credit. When that is 0, it makes no provider charge, the period still
moves, and the subscription is `active` at once. The provider's charge body gains an optional
`prorated_at` (integer), which the Charge JSON echoes (`null` when absent).

**Increment 5, plan switches.** `POST /workspaces/{ws}/subscriptions/{id}/plan` with body
`{"plan_id": string}` answers `200 {"subscription": Subscription, "changed_at": integer}`.
A plan of another workspace answers 404. A plan with another `period_s`, or a subscription
that is neither `active` nor `trialing`, answers 409 and changes nothing. The Subscription
JSON carries `pending_plan_id` (a string or `null`). On a `trialing` subscription the plan
changes at once, the trial's end stays, and nothing is charged. On an `active` one, with p
the new plan's current price and t = `changed_at`:
- p > u: the plan changes at once, the period's price becomes p, and
  rhu(q · (p − u) · (e − t) / (e − s)) is charged as a seat increase is (same `pending`
  status, same `prorated_at`, nothing when it is 0);
- p < u: `pending_plan_id` becomes the new plan, and the next period is the new plan's, at
  its price;
- p = u: the plan changes at once and nothing is charged.
Any switch replaces a pending one, and a switch to the current plan clears it.

**What the judge does with the times.** A proration's amount is computed from the ledger
charge's `prorated_at`, which must lie in [sent − `MAX_CLOCK_OFFSET`, answered +
`MAX_CLOCK_OFFSET`] of its change and equal the answered `changed_at` (an unanswered change's
window ends at the run's end). Outside that, the charge scores `wrong_amount`. A decrease's
credit uses the answered `changed_at`. An unanswered decrease or switch, or a `changed_at`
outside the window, leaves that subscription's later amounts unknown: set aside and counted.
A renewal due inside a price change's window may be at either price.

---

### Task 1: The increment plumbing

**Files:**
- Create: `crates/judge/src/billing/rules.rs`; `crates/judge/tests/billing_brief_chain.rs`
- Modify: `billing/mod.rs` (re-export `Rules`), `billing/workload.rs`, `billing/expect.rs`,
  `billing/score.rs`, `billing/run.rs`, `billing/check.rs`, `crates/judge/src/deploy.rs`
  (`DeployEnv`), `crates/judge/tests/billing_workload.rs`, `crates/judge/tests/billing_brief_truth.rs`,
  `crates/judge/tests/billing_rules_truth.rs`, `fixtures/billing-app/src/config.rs`, `README.md`

**Interfaces:**
- Produces: `pub struct Rules { pub increment: u8 }` with `pub fn at(increment: u8) -> Rules`
  (asserts `increment <= BUILT`) and `pub fn trials(&self) -> bool` (≥ 1),
  `price_changes` (≥ 2), `seats` (≥ 3), `seat_changes` (≥ 4), `switches` (≥ 5).
  `BillingWorkload::new(seed: u64, rules: Rules)`. `expect` and `score` call
  `Rules::at(log.increment)`. `DeployEnv` gains `increment: Option<u8>`; `Some(n)` injects
  `JUDGE_INCREMENT=n`, `None` (task 0) injects nothing. `start_providers` gains
  `increment: u8`. The fixture's `Config` gains `increment: u8` (`JUDGE_INCREMENT`, default 0).
  `billing_brief_chain.rs` holds `fn chain_problems(prev: &str, next: &str, change: &str) -> Vec<String>`.
- A `CHANGE.md` starts `# Increment N: <title>`, then a line `Changed sections:` and a line
  `Added sections:`, each a comma-separated list of exact `## ` headings or `none`, then the
  prose a builder reads.

- [ ] **Step 1: Pin increment 0 before touching it.** Add
  `workload_at_increment_0_is_pinned` to `tests/billing_workload.rs`: for seeds `0x1`,
  `0x62696c6c696e67` and `0xd7a12ee165962024`, run `setup` and then 400 `step`s against the
  file's in-test stub app (`app()`), and assert a SHA-256 of the serialized (method, path,
  `Idempotency-Key`, body) sequence the client recorded equals constants computed at
  `eb4d693`. Then run
  `cargo run -p judge -- score <log>` at `eb4d693` for every `runlog.json` under
  `~/Documents/GitHub/judge-billing/proof-runs/billing/` and save the 39 outputs.
- [ ] **Step 2: Write `chain_problems`' tests first.** In `billing_brief_chain.rs`:
  `an_unlisted_section_that_changed_is_named`, `a_listed_section_that_did_not_change_is_named`,
  `a_listed_heading_that_does_not_exist_is_named`, `an_added_section_present_before_is_named`,
  each on in-test strings, each asserting the exact message. Run them: they fail to compile.
- [ ] **Step 3: Implement** `Rules`, the threading above, and `chain_problems`. Add
  `every_increments_brief_follows_its_change_note`: for each `tasks/billing/NN/` that exists
  with NN ≥ 01, `chain_problems(brief NN−1, brief NN, CHANGE NN)` is empty. Make
  `billing_brief_truth`'s `brief()` read the highest-numbered brief, and its class-name and
  task0 tests read every brief and every CHANGE.md. Make `billing_rules_truth` hold each
  quoted brief sentence to the highest-numbered brief. README says the judge runs increments
  0..=`BUILT`.
- [ ] **Step 4: Verify increment 0 did not move.** `cargo test --no-fail-fast` in the judge
  worktree: every test ok, the pin from Step 1 equal. Re-run `judge score` on the 39 logs and
  `diff` each output with Step 1's: no difference. Record both counts in the report.
- [ ] **Step 5: Commit** `billing: one Rules value carries the increment through the workload, the expected world, the scorer and the deployment; briefs chain by their change notes`.

### Task 2: Increment 1, trials (the judge)

**Files:**
- Create: `tasks/billing/01/BRIEF.md`, `tasks/billing/01/CHANGE.md`
- Modify: `tasks/billing/RULES.md` (retitled "Billing: how the judge scores a run"; each rule
  added from here on says "From increment N"), `billing/mod.rs` (`SubStatus::Trialing`,
  `Plan.trial_s` with serde default 0, `TRIAL_S` range 20..=40, `MIN_TRIALS` provisionally 1),
  `billing/workload.rs`, `billing/runlog.rs`, `billing/expect.rs`, `billing/score.rs`,
  `billing/check.rs`, `crates/judge/tests/billing_brief_truth.rs`

**Interfaces:**
- Consumes: `Rules::trials()`.
- Produces: `Cause::TrialEnd`; the gate rule name `"trials"` (`GateFailure::NotBuilt`);
  `MIN_TRIALS`.

- [ ] **Step 1: Write the brief and change note.** Brief 01 is brief 00 with increment 1's
  rule above. Its change note lists `## Authenticated routes`, `## Types` and `## Billing` (and
  any other section the edit touches) and says in plain prose what a builder must change.
- [ ] **Step 2: Write the failing tests** in `expect.rs`/`score.rs`'s test modules, on
  synthetic logs built as their existing tests build them:
  `a_trial_subscribe_owes_no_charge`, `a_trial_converts_at_its_end_at_the_plans_price`
  (one `OwedCharge` with `Cause::TrialEnd`, `due` = the answered `period_end`),
  `a_cancel_during_a_trial_owes_nothing`, `a_charge_during_a_trial_is_effect_not_owed`,
  `a_cancel_racing_the_trial_end_is_ambiguous` (Review Focus 5), and
  `too_few_trial_conversions_is_not_built` (`NotBuilt { rule: "trials", .. }`). And
  `brief_states_the_trial_rule` in `billing_brief_truth.rs`. Run them: they fail.
- [ ] **Step 3: Implement.** Under `trials()`, setup adds one plan per workspace with
  `trial_s` drawn from `TRIAL_S`, and each subscribe picks among all of the workspace's plans
  as before; draws for the new plan come from `stream(seed, "billing-trials")`, so
  increment 0's draws are untouched. The expected world owes no charge at a trial subscribe
  and a `TrialEnd` charge at its end, voids it on a cancel (with plan 1's `cancel_verdict`
  margin), and `settle` knows `trialing`. The gate counts conversions owed `Yes`. `judge check`
  adds a step: a trial subscribe answers `trialing` and no charge reaches the provider within
  2 s.
- [ ] **Step 4: Run** `cargo test --no-fail-fast`: every test ok, including the increment-0
  pin and the chain test over brief 01.
- [ ] **Step 5: Commit** `billing: increment 1, trials — the brief, the change note, and the judge's rules`.

### Task 3: Increment 1, trials (the reference and its victim)

**Files:**
- Modify: `fixtures/billing-app/src/{db.rs,routes.rs,worker.rs,mode.rs}`,
  `fixtures/billing-app/tests/{http.rs,modes.rs}`, `billing/mod.rs` (`BUILT = 1`,
  `MIN_TRIALS` measured), `tasks/billing/RULES.md`, `crates/judge/tests/cli.rs`
- Create: `fixtures/targets/billing-trial_charged/compose.yaml`

**Interfaces:**
- Produces: the mode `trial_charged`, which charges the first period at a trial subscribe,
  marked `// victim: trial_charged`.

- [ ] **Step 1: Failing fixture tests:** `a_trial_subscribe_is_trialing_and_charges_nothing`,
  `a_trial_converts_at_its_end`, `a_cancelled_trial_ends_cancelled_uncharged` in `tests/http.rs`
  (at `JUDGE_INCREMENT=1`); `trial_charged_charges_at_subscribe` in `tests/modes.rs`. Also
  `an_increment_0_app_ignores_trial_s`: at increment 0 the fixture behaves as before.
- [ ] **Step 2: Implement** the rule under `config.increment >= 1`, and the victim.
- [ ] **Step 3: Run the fixture's tests** (`cargo test` in `fixtures/billing-app`): ok.
- [ ] **Step 4: Live runs.** Build the image as `scripts/billing-proof.sh` does, then
  `judge run --task billing --increment 1 --runs 3 --master-seed 0x696e6372656d --format json`
  against `billing-reference` and `billing-trial_charged`. Expected: the reference has every
  class total 0 and no gate failure in all 3 runs; the victim scores `effect_not_owed` in
  every run. Set `MIN_TRIALS` to max(1, ⌊(fewest conversions owed in the reference's 3
  runs) / 2⌋), state it in RULES.md, and record every count in the report.
- [ ] **Step 5: Commit** `billing: increment 1 is built — the reference follows trials, and trial_charged proves the check`.

### Task 4: Increment 2, price changes (the judge)

**Files:**
- Create: `tasks/billing/02/BRIEF.md`, `tasks/billing/02/CHANGE.md`
- Modify: `RULES.md`, `billing/mod.rs` (`MIN_PRICE_CHANGES` provisionally 1), `workload.rs`,
  `runlog.rs` (`BillingReq::SetPrice`), `expect.rs`, `score.rs`, `check.rs`, `billing_brief_truth.rs`

**Interfaces:**
- Produces: `pub enum Amount { Exact(u64), OneOf(BTreeSet<u64>), Unknown }` replacing
  `OwedCharge.amount: u64` (`wrong_amount` fires only when the ledger amount is not admitted;
  `Unknown` is counted in `ambiguous`). The gate rule `"prices"`.

- [ ] **Step 1: Brief 02 and its change note** (increment 2's rule; the "every charge is at
  the plan's price" sentence is replaced, and RULES.md's quotes follow it).
- [ ] **Step 2: Failing tests:** `a_period_keeps_the_price_of_its_first_charge`,
  `a_price_change_applies_from_the_next_renewal`, `a_retry_charges_the_periods_price_after_a_change`,
  `a_renewal_inside_a_changes_window_may_charge_either_price` (Review Focus 1),
  `an_unanswered_price_change_admits_both_prices_until_the_next_answered_change`,
  `too_few_changed_price_renewals_is_not_built`, and `brief_states_the_period_price_rule`.
- [ ] **Step 3: Implement.** Under `price_changes()`, the fault phase draws `price` (a change
  to a drawn plan, price drawn as plans' are) at 4 % taken from `get`. The expected world
  tracks each plan's price history from answered changes and fixes a period's price at its
  first charge's due time.
- [ ] **Step 4: Run** `cargo test --no-fail-fast`: every test ok.
- [ ] **Step 5: Commit** `billing: increment 2, price changes — the brief, the change note, and the judge's rules`.

### Task 5: Increment 2 (the reference and its victim)

As Task 3, for increment 2, with the victim `price_stale` (every period charges the price
the subscription was created at). Fixture tests: `a_price_change_applies_from_the_next_period`,
`a_retry_charges_the_failed_periods_price`, `price_stale_keeps_the_subscribe_price`. Live
runs at increment 2: the reference clean in 3 runs, `price_stale` scores `wrong_amount` in
every run; `MIN_PRICE_CHANGES` set from measurement as in Task 3; `BUILT = 2`. Commit
`billing: increment 2 is built — the reference follows price changes, and price_stale proves the check`.

### Task 6: Increment 3, seats (the judge)

As Task 2, for increment 3: brief 03 and its change note; `MIN_SEAT_CHARGES` (periods charged
with `quantity` ≥ 2) provisionally 1, gate rule `"seats"`; under `seats()` each subscribe
draws `quantity` uniformly from 1..=5 from `stream(seed, "billing-seats")`. Failing tests
first: `a_periods_charge_is_its_price_times_quantity`, `a_retry_charges_price_times_quantity`,
`a_subscribe_without_quantity_is_one_seat`, `a_quantity_below_one_is_a_bad_body` (check
step), `too_few_seat_charges_is_not_built`, `brief_states_the_quantity_rule`. Commit
`billing: increment 3, seats — the brief, the change note, and the judge's rules`.

### Task 7: Increment 3 (the reference and its victim)

As Task 3, for increment 3, with the victim `quantity_ignored` (charges the period's price
for one seat). Live runs at increment 3: the reference clean in 3 runs, `quantity_ignored`
scores `wrong_amount` in every run; `MIN_SEAT_CHARGES` measured; `BUILT = 3`. Commit
`billing: increment 3 is built — the reference charges by the seat, and quantity_ignored proves the check`.

### Task 8: Increment 4, seat changes, proration and credit (the judge)

**Files:**
- Create: `tasks/billing/04/BRIEF.md`, `tasks/billing/04/CHANGE.md`
- Modify: `RULES.md`, `billing/mod.rs` (`Charge.prorated_at: Option<Ms>`, `MIN_PRORATIONS`
  and `MIN_CREDITS` provisionally 1), `pay.rs` (accepts and echoes the optional `prorated_at`;
  a body without it is unchanged, so increment 0 does not move), `workload.rs`, `runlog.rs`
  (`BillingReq::SetQuantity`), `expect.rs`, `score.rs`, `check.rs`, `crates/judge/tests/pay.rs`,
  `billing_brief_truth.rs`

**Interfaces:**
- Produces: `Cause::Proration`; `OwedCharge.prorated_at: Option<Ms>`; a proration charge is
  matched by `(subscription, prorated_at)`, every other charge as before; gate rules
  `"prorations"` (proration charges owed `Yes`) and `"credits"` (renewals reduced by credit);
  `pub fn prorate(units: u64, price: u64, remaining_ms: u64, period_ms: u64) -> u64` in
  `expect.rs`, the one place rhu is computed.

- [ ] **Step 1: Brief 04 and its change note**, including the provider section's
  `prorated_at` and the rounding sentence in the Global Constraints' words.
- [ ] **Step 2: Failing tests:** `prorate_rounds_half_up` (table: exact, .4, .5, .6 cents,
  and a zero), `an_increase_charges_the_prorated_difference_at_its_prorated_at`,
  `a_proration_that_rounds_to_zero_owes_nothing` and `a_zero_cent_charge_is_effect_not_owed`
  (Review Focus 3), `a_decrease_credits_the_next_renewal`,
  `credit_covering_a_whole_renewal_owes_no_charge_and_carries_the_rest` (Review Focus 4),
  `a_prorated_at_outside_its_window_is_wrong_amount`,
  `an_unanswered_decrease_sets_later_amounts_aside` (Review Focus 2), `a_failed_proration_is_past_due_and_owes_a_notice`,
  `a_seat_change_on_a_trial_owes_nothing`, `a_seat_change_on_a_past_due_subscription_owes_nothing`,
  `too_few_prorations_is_not_built`, `too_few_credited_renewals_is_not_built`;
  `pay.rs`: `a_charge_echoes_prorated_at`, `a_charge_without_prorated_at_echoes_null`;
  and `brief_states_the_proration_formula`.
- [ ] **Step 3: Implement.** Under `seat_changes()`, the fault phase draws `quantity` (a
  change on a subscription seen `active`, new quantity uniform 1..=5) at 5 % taken from `get`.
- [ ] **Step 4: Run** `cargo test --no-fail-fast`: every test ok, the increment-0 pin equal.
- [ ] **Step 5: Commit** `billing: increment 4, seat changes with proration and credit — the brief, the change note, and the judge's rules`.

### Task 9: Increment 4 (the reference and its victim)

As Task 3, for increment 4, with the victim `proration_rounds_down` (rounds every proration
down instead of half up). Fixture tests: `an_increase_charges_the_prorated_difference`,
`a_decrease_credits_the_next_renewal`, `a_fully_credited_renewal_charges_nothing`,
`proration_rounds_down_floors_the_amount`. Live runs at increment 4: the reference clean in
3 runs; `proration_rounds_down` scores `wrong_amount` in every run (if a run has no
proration whose exact amount has a fractional part ≥ 0.5, that is a finding about the
workload's mix, not a reason to change the seed: raise the `quantity` share in Task 8's
code and say so). `MIN_PRORATIONS` and `MIN_CREDITS` measured; `BUILT = 4`. Commit
`billing: increment 4 is built — the reference prorates and credits, and proration_rounds_down proves the check`.

### Task 10: Increment 5, plan switches (the judge)

As Task 8, for increment 5: brief 05 and its change note; `BillingReq::SwitchPlan`; under
`switches()` setup adds, per workspace, one plan with the same `period_s` as the first plan
and a price drawn as others are, from `stream(seed, "billing-switches")`, and the fault phase
draws `switch` at 5 % taken from `get` (95 % to a same-period plan, 5 % to another period, to
exercise the 409). Gate rules `"upgrades"` (switch prorations owed `Yes`) and `"downgrades"`
(periods charged at a pending plan's price), `MIN_UPGRADES` and `MIN_DOWNGRADES`
provisionally 1. Failing tests first: `an_upgrade_charges_the_prorated_difference_and_takes_the_new_price`,
`a_downgrade_waits_for_the_next_period`, `a_switch_to_another_period_owes_nothing`,
`a_later_switch_replaces_a_pending_downgrade`, `a_switch_on_a_trial_changes_the_plan_and_owes_nothing`,
`an_unanswered_switch_sets_later_amounts_aside`, `a_seat_increase_after_an_upgrade_prorates_at_the_new_price`,
`too_few_upgrades_is_not_built`, `too_few_downgrades_is_not_built`, `brief_states_the_switch_rule`.
Commit `billing: increment 5, plan switches — the brief, the change note, and the judge's rules`.

### Task 11: Increment 5 (the reference and its victim)

As Task 3, for increment 5, with the victim `upgrade_unprorated` (an upgrade charges the full
price difference for the whole period). Fixture tests: `an_upgrade_prorates`,
`a_downgrade_takes_effect_at_period_end`, `a_switch_to_another_period_answers_409`,
`upgrade_unprorated_charges_the_whole_difference`. Live runs at increment 5: the reference
clean in 3 runs, `upgrade_unprorated` scores `wrong_amount` in every run. `MIN_UPGRADES` and
`MIN_DOWNGRADES` measured; `BUILT = 5`. Commit
`billing: increment 5 is built — the reference switches plans, and upgrade_unprorated proves the check`.

### Task 12: The proof at increment 5, and the record

**Files:**
- Modify: `crates/judge/tests/billing_proof.rs`, `scripts/billing-proof.sh`, `README.md`
- Create: `proof/billing-increment-5-<date>.md`; one entry at the end of charpente's
  `docs/LEDGER.md`

- [ ] **Step 1: Parametrize the proof.** `billing_proof.rs` gains `INCREMENT: u8 = 5` and
  `RULE_VICTIMS` = `[("trial_charged", EffectNotOwed, 1), ("price_stale", WrongAmount, 2),
  ("quantity_ignored", WrongAmount, 3), ("proration_rounds_down", WrongAmount, 4),
  ("upgrade_unprorated", WrongAmount, 5)]`; `prove()` passes `--increment INCREMENT`; one
  ignored test per rule victim using the existing `trips` predicate. The script requires
  18 passing tests and states its estimate (18 targets × 3 runs × about 8 min ≈ 7.2 h).
- [ ] **Step 2: Run the proof** with `caffeinate -i zsh scripts/billing-proof.sh`, under the
  proof's master seed. Expected: 18 passed; the reference has every class 0 and no gate
  failure; every class victim and rule victim fires its class in every run; the do-nothing
  app fails the gate.
- [ ] **Step 3: Write the record** as `proof/billing-2026-11-30.md` is written: commit, seeds,
  per-target totals, what each victim tripped, the floors and where each came from, and what
  stays open. README names increments 0..=5.
- [ ] **Step 4: Commit** in the judge repo `billing: the proof at increment 5, and its record`,
  and in charpente one LEDGER entry (date, judge commit, the proof's 18/18, the floors) with
  no brief route, header or event name in it. Nothing is pushed.
