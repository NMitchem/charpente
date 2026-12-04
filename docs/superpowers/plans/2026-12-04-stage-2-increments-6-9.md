# The billing task at increments 6 to 9: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `judge run --task billing --increment N` for N in 6..=9 scores a deployment against
the rules in force at increment N:
- an account credit balance;
- refunds;
- disputes;
- coupons.

Each increment ships a full `BRIEF.md` and a `CHANGE.md`. The reference follows each rule, a victim of its own proves each rule detectable, and the whole set is proven at increment 9.

**Architecture:** Plan 2's shape, unchanged.
- One `Rules` value gates every new behaviour, so increments 0 to 5 stay what plan 2 proved.
- Each increment is two tasks: the judge side, then the reference side with its live evidence and floor.
- Task 1 first lands plan 2's open items that every later increment leans on:
  - unanswered changes re-sent promptly;
  - the `drawn` counters in `runlog.json`;
  - the step mix re-cut for four more write kinds.
- Disputes are the provider's, not the workload's. The judge's provider opens and closes them from its own stream.

**Tech Stack:** Rust 1.99.0 (the judge's pinned toolchain); the fixture's axum, rusqlite and
reqwest. No new dependency in either crate.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md` (charpente repo):
§5, §6 (rows 6 to 9), §7 and §16, as amended 2026-12-02 (53f2f8b2). Plan 2 is
`docs/superpowers/plans/2026-12-02-stage-2-increments-1-5.md`, and its ledger's rulings (R1 to R63, in the judge worktree's
`.superpowers/sdd/2026-12-02-stage-2-increments-1-5/progress.md`) bind here unless this plan
says otherwise.

**Repo:** all work happens in the judge repo, in the worktree `~/Documents/GitHub/judge-inc`, on a new
branch `increments-6-9` cut from `increments-1-5` at the commit that records plan 2's proof.
Interim live runs go in `~/Documents/GitHub/judge-live` (detached, its own `target/`, ruling R25).

## Global Constraints

- **Increments 0 to 5 do not move.** Every existing judge test stays green.
  - At increments 0 to 3 the workload sends byte-identical requests for the same seed.
  - At increments 4 and 5 the request digest is not byte-stable (wall-clock stub bodies, R61). There, the request counts and the `drawn` counters are identical.
  - `judge score` gives identical JSON for:
    - the 39 increment-0 proof logs;
    - the 88a9c9d evidence logs (`judge-live/proof-runs/inc2` to `inc5`, and `judge-inc/proof-runs/inc1`);
    - plan 2's increment-5 proof logs.
  - Task 1 proves all three, and every later task re-checks them.
- **The judge never reads a deployment's database, files or code** (spec §7).
- **Ambiguity is never a violation.** A case the judge cannot decide is set aside and counted, with a reason (`Why`).
- **Every rule is the domain's** (spec §3), stated exactly enough that two correct implementations agree on every amount the judge checks.
  - No brief names a stack, a language, a framework, a scoring class, or how anything is judged.
  - The brief states every provider and host fault, and hides only the checks.
- **Money** is integer cents. rhu(n/d) = ⌊(2n + d) / (2d)⌋ for n ≥ 0, stated in each brief that rounds as "rounded half up".
- **`judge check`** gains one step per increment, after the existing thirteen, in order: `balance` (a grant answers the new balance), `refund` (a refund of a succeeded charge answers 201 and reaches the provider), `dispute` (a provider-opened dispute leaves the subscription `disputed`), `coupon` (an attach answers the coupon's renewals).
- **The class list is frozen** at the twelve in `BILLING_CLASSES`. `refund_exceeds_charge` becomes reachable at increment 7 and gets its victim there (spec §7).
- **A run stays within 12 minutes**, and the phases keep their lengths.
- **Seeds.**
  - The proof's master seed stays `0x62696c6c696e67`.
  - Interim live runs use `0x696e6372656d`.
  - Neither is changed to make a test pass.
- **Exercise floors follow plan 2's final rule, from the first measurement** (R40, R48, R59):
  - Evidence is 6 reference runs at each increment from 6 to 8 and 9 runs at increment 9, plus every earlier increment's runs that still apply.
  - The fewest count over every increment the rule applies at gives R40's floor: the largest f ≤ max(1, ⌊fewest/2⌋) with Poisson P(X < f) ≤ 0.001, else 1.
  - That floor must pass R48's fitted check: at every such increment, a negative binomial with that increment's per-run mean and variance gives P(X < f) ≤ 1e-4.
  - R59: when it fails, the floor is the largest f below it that passes, if that f is at least half R40's floor; otherwise the workload rises first.
  - `r59-floors.py` in plan 2's workspace computes all of it and is copied into this plan's workspace.
  - Every earlier floor is re-derived at Task 10 over increments 1 to 9.
- **A noisy count means remove the perturbation, never loosen the oracle.** A rule that fails the fitted check is diagnosed from the run logs before any share or floor moves, and the cause is fixed where it lives.
- **The wall (spec §3):** the agents that write briefs and checks write none of charpente's docs. This plan edits nothing in charpente but this file and, in Task 10, one LEDGER entry naming no brief route, header or event.
- **Commits** go in the judge repo with plain messages, no `Co-Authored-By` trailer and no person's name.
- **Live runs.**
  - Nothing of ours compiles while a proof runs.
  - Interim runs may overlap an implementer only in judge-live (R25).
  - Every live run goes under `caffeinate -dims`.

## Review Focus

1. **A credit grant racing a charge.** A charge whose decision falls inside a grant's window may or may not use the grant. Both amounts are admitted, and the balance after it is known only once a later charge pins it. Neither amount is `wrong_amount`. Pinned in Task 2.
2. **A refund racing its charge's settlement**, or two refunds of one charge racing each other. The remaining refundable amount is computed from the provider's ledger, never the app's answers, so a 409 the reference gives under a race is not a lost write. Pinned in Task 4.
3. **A dispute opened, closed and redelivered out of order.** A `dispute.opened` that arrives after its `dispute.closed` must not re-dispute the subscription. Applied, it is `event_misapplied`. Answered and ignored, it is nothing. Pinned in Task 6.
4. **A coupon attached while a renewal is due.** The renewal may be at either amount, and the coupon's count of renewals left is set aside until a later renewal pins it. Pinned in Task 8.
5. **Credit, coupon and subscription credit on one renewal.** The order is quantity, then coupon, then the subscription's own credit (increment 4), then the account balance. A renewal all of them cover whole makes no provider charge, and the period still moves. Pinned in Task 8.

## The rules of increments 6 to 9

The notation is plan 2's: [s, e) is the period, q the quantity, u the period's price, c the subscription's `credit_cents`, and rhu the rounding above. For a customer, B is the account balance.

**Increment 6: the account credit balance.**
- The Customer JSON gains `balance_cents` (an integer ≥ 0, 0 when none).
- `POST /workspaces/{ws}/customers/{id}/balance` with body `{"amount_cents": integer}` adds that amount to the balance and answers `200 {"customer": Customer}`.
  - An amount that is not an integer of 1 or more, `null` included, is a bad body.
  - An unknown customer, or one of another workspace, answers `404`.
- Every charge the service makes for a customer uses the balance first:
  - which charges: a first charge, a renewal, a trial's conversion, and a proration (seat increase or upgrade);
  - how: with a the amount that charge would otherwise be (for a renewal or conversion, after increment 4's subscription credit), it charges a − min(B, a) and takes min(B, a) from B, when the charge is made.
- **A charge the balance covers whole.** When the amount is 0, no provider charge is made, and the charge counts as succeeded at once:
  - a first charge or renewal leaves the subscription `active` with its period moved;
  - a proration leaves it `active`.
- **A retry** charges the amount of the attempt it retries and takes nothing more from the balance. A failed charge does not give back what it took.
- **Racing a grant.** A charge decided inside a grant's window (from its send less `MAX_CLOCK_OFFSET` to its answer plus `MAX_CLOCK_OFFSET`, or to the run's end when unanswered) may or may not include the grant.
- **Classes:** `wrong_amount` for a charge or final balance that differs, and `missing_effect` and `effect_not_owed` as before.
- **Victim:** `balance_ignored`, which never uses the balance.

**Increment 7: refunds.**
- **The app's charges.** `GET /workspaces/{ws}/subscriptions/{id}/charges` answers `200 {"charges": [Charge]}`: the subscription's provider charges as the service holds them, in creation order. Each is `{"id": the provider's charge id, "amount_cents", "status": "pending"|"succeeded"|"failed", "refunded_cents"}`, with `refunded_cents` the sum of its succeeded refunds.
- **The refund route.** `POST /workspaces/{ws}/charges/{id}/refund` with body `{"amount_cents": integer}` refunds through the provider and answers `201 {"refund": Refund}`. A Refund is `{"id", "charge_id", "amount_cents", "status": "pending"|"succeeded"}`.
  - A bad body is an amount that is not an integer of 1 or more.
  - An unknown charge, or one of another workspace, answers `404`.
  - A charge that is not `succeeded` answers `409`.
  - So does an amount above the charge's amount less every refund of it already made, pending ones included. A 409 refunds nothing.
- **The provider.**
  - It gains `POST /v1/refunds`, which takes `Idempotency-Key` and body `{"charge_id": string, "amount_cents": integer}`. It answers `201 Refund` with status `pending`, and later sends a `refund.succeeded` webhook whose `data.refund` is the Refund.
  - It checks nothing against the charge. The brief says so.
  - Its call faults are the charge call's.
  - A refund never fails.
- **Owed.** A refund answered 201 owes one provider refund of that amount for that charge. An unanswered one may or may not have applied.
- **Classes:**
  - `refund_exceeds_charge` when the provider's refunds of one charge total more than the charge. That is read from the provider's ledger alone, so no ambiguity enters it.
  - `missing_effect`, `duplicate_effect` and `wrong_amount` for owed refunds.
  - `ledger_mismatch` when a charge's final `refunded_cents` differs from the provider's.
  - `event_misapplied` when that difference is a redelivered refund counted twice.
- **The workload** draws a refund's amount above the remaining refundable amount 20 % of the time, so a 409 is exercised.
- **Victim:** `refund_exceeds_charge`, which skips the total check. It is the class's own victim and this rule's.

**Increment 8: disputes.**
- **The events.** The provider sends `dispute.opened` and `dispute.closed` to the same webhook route, with the same envelope and signing. `data.dispute` is `{"id", "charge_id", "subscription_id", "status": "open"|"won"|"lost"}`.
- **Which subscriptions.** The provider disputes only a subscription's latest charge, once it has succeeded.
- **Opening.** A `dispute.opened` applied to an `active` subscription makes it `disputed`, keeping its period and flag. On any other status, the opening and its close change nothing.
- **While `disputed`:**
  - its `period_end` passes without a renewal or a charge, and the period does not move;
  - a retry, seat change or switch answers `409`;
  - a cancel sets the flag and keeps the status.
- **Closing.**
  - A `dispute.closed` with `won` makes the subscription `active`. If its `period_end` has passed, it renews at once: the period becomes [t, t + P) with t the moment the service applied the event, and that period is charged. A flagged one becomes `cancelled` instead, uncharged.
  - With `lost`, it becomes `cancelled` at once, uncharged.
- **Out of order.** An opening that arrives after its own close changes nothing.
- **What the judge does with t.** The renewed period's `period_start` must lie in [the delivery's send − `MAX_CLOCK_OFFSET`, its 2xx answer + `MAX_CLOCK_OFFSET`] (R16's clamp). Outside that, it is `wrong_amount`, as a `prorated_at` is.
- **The status list** gains `disputed`.
- **The provider's draw**, from `stream(seed, "billing-disputes")`, in the fault phase only:
  - each succeeded renewal is disputed with probability 0.25, 1 to 5 s after its success event;
  - each dispute closes 20 to 60 s later, won or lost with even odds;
  - every close is sent before the tail ends.
- **Victim:** `dispute_ignored`, which keeps renewing a disputed subscription. It scores `effect_not_owed`.

**Increment 9: coupons.**
- **Creating a coupon.** `POST /workspaces/{ws}/coupons` with body `{"percent_off": integer, "renewals": integer}` answers `201 {"coupon": Coupon}`.
  - A Coupon is `{"id", "percent_off", "renewals"}`.
  - `percent_off` is an integer from 1 to 100, and `renewals` an integer of 1 or more. Anything else is a bad body.
- **Attaching it.** `POST /workspaces/{ws}/subscriptions/{id}/coupon` with body `{"coupon_id": string}` answers `200 {"subscription": Subscription, "changed_at": integer}`.
  - The Subscription JSON gains `coupon_id` (a string or `null`) and `coupon_renewals_left` (an integer, 0 when none).
  - Attaching sets `coupon_renewals_left` to the coupon's `renewals` and replaces any coupon already attached.
  - An unknown coupon or subscription, or one of another workspace, answers `404`.
  - A subscription that is neither `active` nor `trialing` answers `409`.
- **Applying it.**
  - Each renewal or trial conversion of a subscription with `coupon_renewals_left` > 0 is discounted by rhu(u · q · `percent_off` / 100). The rest then meets the subscription's credit, then the account balance.
  - `coupon_renewals_left` falls by 1 at that charge, even when the rest is 0. At 0, `coupon_id` becomes `null`.
  - A first charge, a proration and a retry are never discounted. A retry charges what its attempt charged.
- **Racing.** An attach decided inside a renewal's window admits both amounts. An unanswered attach leaves that subscription's later amounts unknown, as an unanswered switch does.
- **Victim:** `coupon_never_ends`, which keeps discounting after `renewals`. It scores `wrong_amount`.

**The step mix from increment 6** (ruling P3-1; at increments 0 to 5 nothing moves):

| Kind | From 6 | Was at 5 |
|---|---|---|
| subscribe | 22 % | 25 % |
| cancel | 6 % | 10 % |
| retry | 7 % | 10 % |
| price | 8 % | 8 % |
| seat | 10 % | 10 % |
| switch | 10 % | 10 % |
| balance grant (6) | 4 % | — |
| refund (7) | 3 % | — |
| coupon attach (9) | 3 % | — |
| get | 7 %, plus any band not yet built | 7 % |
| list | 10 % | 10 % |
| cross-tenant probe | 5 % | 5 % |
| unauthenticated probe | 5 % | 5 % |

- Setup creates two coupons per workspace from increment 9 (`percent_off` 5 to 50, `renewals` 1 to 3).
- A grant goes to a customer the workload subscribed exactly once, whose subscription is `placeable` (R47). The balance then pays one subscription's charges in time order, and two charges never race for it.
- A refund goes to a charge the workload last saw `succeeded` in that subscription's charge list. The list step gains that route from increment 7.
- Every new kind draws from its own stream, and every new route is probed for cross-tenant and unauthenticated access from its own stream (R22).
- These shares are where the evidence starts. A share moves only by a ruling that names the run logs' diagnosis.

---

### Task 1: Plan 2's open items, before increment 6

**Files:**
- Modify: `crates/judge/src/billing/{workload.rs,runlog.rs,run.rs}`, `crates/judge/tests/billing_workload.rs`, `tasks/billing/RULES.md` (if it states re-send timing), `README.md`.

**Interfaces:**
- Produces:
  - `RunLog.drawn: Option<Drawn>`, `#[serde(default)]`. The scorer never reads it.
  - `Rules::prompt_resends(&self) -> bool`, true from increment 6.

- [ ] **Step 1: Pin before touching.** Save plan 2's digests (`r53-digests-head.txt` procedure) at the branch base. Save the rescores of the three log sets named in the Global Constraints.
- [ ] **Step 2: Write the failing tests:**
  - `drawn_reaches_the_run_log`: a stub run's `runlog.json` carries `drawn`, and it equals `BillingWorkload::drawn()`.
  - `from_increment_6_an_unanswered_change_is_re_sent_at_the_next_step`, on the stub with a lost answer: the re-send carries the first send's key and body, and comes before the next draw.
  - `before_increment_6_re_sends_wait_for_the_tail`.
- [ ] **Step 3: Implement.**
  - `run.rs` writes `drawn` into the log.
  - From increment 6, `step` first re-sends each own write that went unanswered in the fault phase, once, before drawing.
    - Which writes: a price change, seat change, switch, and each new kind.
    - The tail's `resend_unanswered` (J32) still covers anything left.
    - Before increment 6, nothing changes.
- [ ] **Step 4: Verify** that increments 0 to 5 did not move: digests, counts and `drawn`, and the three rescores, all identical.
- [ ] **Step 5: Run the gates:**
  - `cargo fmt --all --check`;
  - `cargo clippy --workspace --all-targets -- -D warnings`;
  - the root `cargo test --workspace --no-fail-fast`, with `test result: ok` counted;
  - the fixture's suite.
- [ ] **Step 6: Commit** `billing: the run log keeps the workload's draws, and from increment 6 an unanswered change is re-sent at the next step`.

### Task 2: Increment 6, the account balance (the judge)

**Files:**
- Create: `tasks/billing/06/BRIEF.md`, `tasks/billing/06/CHANGE.md`.
- Modify: `RULES.md`; `billing/mod.rs` (`Customer.balance_cents` with serde default 0, `MIN_BALANCE_CHARGES` provisionally 1); `workload.rs`; `runlog.rs` (`BillingReq::GrantBalance`); `expect.rs`; `score.rs`; `check.rs`; `billing_brief_truth.rs`.

**Interfaces:**
- Consumes: `Rules::balance()` (≥ 6, added here).
- Produces:
  - gate rule `"balances"`: charges owed `Yes` that the balance reduced or covered whole;
  - `fn apply_balance(a: u64, b: &mut Balance) -> Amount` in `expect.rs`, the one place the balance is spent. `Balance` is `Exact(u64)` or a bounded `OneOf` set, so a race admits both outcomes.

- [ ] **Step 1: Brief 06 and its change note.** The change note lists every section the edit touches.
- [ ] **Step 2: Write the failing tests:**
  - `a_grant_reduces_the_customers_next_charge`;
  - `a_balance_that_covers_a_renewal_whole_owes_no_charge_and_moves_the_period`;
  - `the_balance_meets_what_subscription_credit_leaves`;
  - `a_retry_takes_nothing_more_from_the_balance`;
  - `a_charge_inside_a_grants_window_may_include_it_or_not` (Review Focus 1);
  - `a_final_balance_that_differs_is_wrong_amount`;
  - `a_proration_uses_the_balance`;
  - `too_few_balance_charges_is_not_built`;
  - `brief_states_the_balance_rule`.
- [ ] **Step 3: Implement** under `balance()`: the grant step and its probes, the expected world's balance, the final-state compare, the gate, and a `judge check` step (a grant answers the new balance).
- [ ] **Step 4: Run** the gates and the Global Constraints' identity checks.
- [ ] **Step 5: Commit** `billing: increment 6, an account credit balance — the brief, the change note, and the judge's rules`.

### Task 3: Increment 6 (the reference and its victim)

As plan 2's Task 3, for increment 6, with these differences:
- **Victim:** `balance_ignored`.
- **Fixture tests:**
  - `a_grant_adds_to_the_balance`;
  - `a_renewal_spends_the_balance_after_subscription_credit`;
  - `a_covered_first_charge_makes_no_provider_charge`;
  - `balance_ignored_charges_in_full`.
- **Live evidence:** 6 reference runs and 1 run of `balance_ignored` at increment 6, in judge-live, at master seed `0x696e6372656d`. The reference is clean in all 6, and the victim scores `wrong_amount`.
- **Floor:** `MIN_BALANCE_CHARGES` from the Global Constraints' rule, with `r59-floors.py` extended to the new key.
- **`BUILT = 6`.**
- **Commit:** `billing: increment 6 is built — the reference spends the balance, and balance_ignored proves the check`.

### Task 4: Increment 7, refunds (the judge)

**Files:**
- Create: `tasks/billing/07/BRIEF.md`, `tasks/billing/07/CHANGE.md`.
- Modify:
  - `RULES.md`;
  - `billing/mod.rs` (`Refund`, `Charge.refunded_cents` with serde default 0, `MIN_REFUNDS` provisionally 1);
  - `pay.rs` (`POST /v1/refunds`, its faults, `refund.succeeded` deliveries with the webhook faults);
  - `workload.rs` (the charge-list step and the refund step);
  - `runlog.rs` (`BillingReq::ListCharges`, `BillingReq::Refund`);
  - `expect.rs`, `score.rs`, `check.rs`;
  - `crates/judge/tests/pay.rs`, `billing_brief_truth.rs`.

**Interfaces:**
- Consumes: `Rules::refunds()` (≥ 7).
- Produces:
  - `Cause::Refund`, and an `OwedRefund { charge_id, amount, request }` matched to the ledger by `(charge_id, amount)` in request order;
  - gate rule `"refunds"`: provider refunds owed `Yes` and made;
  - the class `refund_exceeds_charge`, computed from the provider ledger alone.

- [ ] **Step 1: Brief 07 and its change note.** The provider section adds the refund call and its webhook, and says the provider checks nothing against the charge.
- [ ] **Step 2: Write the failing tests:**
  - `a_refund_answered_201_owes_one_provider_refund`;
  - `a_refund_over_the_remaining_amount_is_refused_and_owes_nothing`;
  - `refunds_totalling_more_than_the_charge_are_refund_exceeds_charge`;
  - `a_refund_racing_another_is_judged_from_the_providers_ledger` (Review Focus 2);
  - `a_redelivered_refund_counted_twice_is_event_misapplied`;
  - `a_final_refunded_cents_that_differs_is_ledger_mismatch`;
  - `an_unanswered_refund_is_set_aside`;
  - `too_few_refunds_is_not_built`;
  - `pay.rs`: `a_refund_is_pending_then_succeeds_by_webhook`, `the_provider_refunds_any_amount`;
  - `brief_states_the_refund_rule`.
- [ ] **Step 3: Implement** under `refunds()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 7, refunds — the brief, the change note, and the judge's rules`.

### Task 5: Increment 7 (the reference and its victim)

As Task 3, for increment 7, with these differences:
- **Victim:** `refund_exceeds_charge`.
- **Fixture tests:**
  - `a_refund_goes_through_the_provider`;
  - `a_refund_over_the_remainder_answers_409`;
  - `refunded_cents_follows_refund_succeeded_once`;
  - `refund_exceeds_charge_refunds_past_the_charge`.
- **Live evidence:** 6 reference runs and 1 victim run. The reference is clean, and the victim scores `refund_exceeds_charge`.
- **Floor:** `MIN_REFUNDS`.
- **`BUILT = 7`.**
- **Commit:** `billing: increment 7 is built — the reference refunds, and refund_exceeds_charge proves its class`.

### Task 6: Increment 8, disputes (the judge)

**Files:**
- Create: `tasks/billing/08/BRIEF.md`, `tasks/billing/08/CHANGE.md`.
- Modify:
  - `RULES.md`;
  - `billing/mod.rs` (`SubStatus::Disputed`, `MIN_DISPUTED_PERIODS` provisionally 1);
  - `pay.rs` (the dispute draw from `stream(seed, "billing-disputes")`, and both events through the existing delivery faults);
  - `expect.rs`, `score.rs`, `check.rs`;
  - `crates/judge/tests/pay.rs`, `billing_brief_truth.rs`.

**Interfaces:**
- Consumes: `Rules::disputes()` (≥ 8).
- Produces:
  - `Cause::DisputeWon`, for the renewal a won dispute owes;
  - gate rule `"disputes"`: period ends that passed while a subscription was owed `disputed`, whose opening was answered 2xx.

- [ ] **Step 1: Brief 08 and its change note.**
- [ ] **Step 2: Write the failing tests:**
  - `an_opened_dispute_stops_the_renewals`;
  - `a_charge_while_disputed_is_effect_not_owed`;
  - `a_won_dispute_renews_at_once_when_the_period_has_passed`;
  - `a_won_disputes_period_start_outside_its_delivery_window_is_wrong_amount`;
  - `a_lost_dispute_cancels`;
  - `an_opening_after_its_close_changes_nothing`, and its applied form scored `event_misapplied` (Review Focus 3);
  - `a_dispute_on_a_subscription_not_active_changes_nothing`;
  - `too_few_disputed_periods_is_not_built`;
  - `pay.rs`: `disputes_are_drawn_only_in_the_fault_phase_and_close_before_the_tail_ends`;
  - `brief_states_the_dispute_rule`.
- [ ] **Step 3: Implement** under `disputes()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 8, disputes — the brief, the change note, and the judge's rules`.

### Task 7: Increment 8 (the reference and its victim)

As Task 3, for increment 8, with these differences:
- **Victim:** `dispute_ignored`.
- **Fixture tests:**
  - `a_dispute_stops_renewals_until_it_closes`;
  - `a_won_dispute_renews_a_lapsed_period`;
  - `a_lost_dispute_cancels`;
  - `a_stale_opening_is_ignored`;
  - `dispute_ignored_keeps_renewing`.
- **Live evidence:** 6 reference runs and 1 victim run. The reference is clean, and the victim scores `effect_not_owed`.
- **Floor:** `MIN_DISPUTED_PERIODS`. If the fitted check fails, the dispute rate or the open time rises by ruling, after a diagnosis.
- **`BUILT = 8`.**
- **Commit:** `billing: increment 8 is built — the reference honours disputes, and dispute_ignored proves the check`.

### Task 8: Increment 9, coupons (the judge)

**Files:**
- Create: `tasks/billing/09/BRIEF.md`, `tasks/billing/09/CHANGE.md`.
- Modify:
  - `RULES.md`;
  - `billing/mod.rs` (`Coupon`, `Subscription.coupon_id` and `coupon_renewals_left` with serde defaults, `MIN_COUPON_RENEWALS` provisionally 1);
  - `workload.rs` (setup's coupons, and the attach step);
  - `runlog.rs` (`BillingReq::CreateCoupon`, `BillingReq::AttachCoupon`);
  - `expect.rs`, `score.rs`, `check.rs`;
  - `billing_brief_truth.rs`.

**Interfaces:**
- Consumes: `Rules::coupons()` (≥ 9).
- Produces:
  - gate rule `"coupons"`: renewals and conversions owed `Yes` at a coupon's discount;
  - `fn discount(units: u64, price: u64, percent: u64) -> u64` in `expect.rs`, the one place a discount is computed.

- [ ] **Step 1: Brief 09 and its change note.**
- [ ] **Step 2: Write the failing tests:**
  - `discount_rounds_half_up` (a table);
  - `a_coupon_discounts_its_stated_renewals_then_stops`;
  - `a_coupon_applies_after_quantity_and_before_credit_and_balance` (Review Focus 5);
  - `a_covered_discounted_renewal_still_counts_down`;
  - `a_first_charge_proration_and_retry_are_never_discounted`;
  - `an_attach_racing_a_renewal_admits_both_amounts` (Review Focus 4);
  - `an_unanswered_attach_sets_later_amounts_aside`;
  - `a_new_coupon_replaces_the_old`;
  - `too_few_coupon_renewals_is_not_built`;
  - `brief_states_the_coupon_rule`.
- [ ] **Step 3: Implement** under `coupons()`.
- [ ] **Step 4: Run** the gates and the identity checks.
- [ ] **Step 5: Commit** `billing: increment 9, coupons — the brief, the change note, and the judge's rules`.

### Task 9: Increment 9 (the reference and its victim)

As Task 3, for increment 9, with these differences:
- **Victim:** `coupon_never_ends`.
- **Fixture tests:**
  - `a_coupon_discounts_then_expires`;
  - `the_discount_comes_before_credit_and_balance`;
  - `coupon_never_ends_keeps_discounting`.
- **Live evidence:**
  - the reference at increments 6, 7 and 8 × 6 runs each and 9 × 9 runs, at this task's head;
  - one run of each of the four new victims at increment 9.
- **Floors:** every floor, old and new, re-derived over increments 1 to 9 by the Global Constraints' rule. Each must pass before the proof.
- **`BUILT = 9`.**
- **Commit:** `billing: increment 9 is built — the reference discounts, coupon_never_ends proves the check, and the floors from the evidence`.

### Task 10: The proof at increment 9, and the record

**Files:**
- Modify: `crates/judge/tests/billing_proof.rs` (`INCREMENT = 9`, and `RULE_VICTIMS` plus the four new ones), `scripts/billing-proof.sh` (22 names, its estimate), `README.md`.
- Create: `proof/billing-increment-9-<date>.md`, and one entry at the end of charpente's `docs/LEDGER.md`.

- [ ] **Step 1:** Pre-run every non-reference target once at increment 9 (victims are reference coverage).
- [ ] **Step 2:** Run the final review and its single fix wave.
- [ ] **Step 3: Run the proof** with `caffeinate -dims zsh scripts/billing-proof.sh`: 22 targets × 3 runs, about 8.8 h. Expected: 22 passed. The reference is clean and passes every gate, every victim fires its class, and the do-nothing app fails the gate.
- [ ] **Step 4: Write the record** as plan 2's is written:
  - the history of every evidence round;
  - each floor and its fitted tail;
  - every off-class violation traced to a RULES.md line;
  - what no promise judged.
- [ ] **Step 5: Commit** in the judge repo `billing: the proof at increment 9, and its record`, and in charpente the LEDGER entry, gated by the brief-name scan. Nothing is pushed.
