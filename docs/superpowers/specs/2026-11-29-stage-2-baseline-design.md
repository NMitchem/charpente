# The stage 2 baseline: one billing app, changed fourteen times, judged by checks its builders never see

**Not run in this form** (the maintainer, 2027-01-01; DECISIONS §16 has the reasons). Kept as the record.

**Status:** drafted 2026-11-29 by the builder. The maintainer said to make the design calls from
MANIFESTO, DESIGN, DECISIONS §16 and the essay. §15 lists every call made in drafting so they
can be checked. The maintainer signed the predictions (§11) on 2026-12-23, as written. They are
registered by the tag that freezes the experiment (§12).

**Amended 2026-12-20 with the maintainer:** stage 2 ends at increment 14, and rows 15 to 19
move to stage 4 (§6, "Moved to stage 4"). No builder session had run, so no result shaped
the cut.

**Inputs:** PLAN.md's 1.0 section (stage 2), DECISIONS §16,
`docs/superpowers/specs/2026-11-26-road-to-1-0-design.md` §6, the launch demo spec
(`2026-11-06-launch-demo-design.md`), the rehearsal record (judge repo, `rehearsal/2026-11-task0/`),
Renewly (`docs/experiments/2026-11-0.5.0-docs-only/`) and its verdict
(`docs/experiments/2026-11-0.8.0-renewly-verdict/`).

## 1. Intent

1.0's goal is that a team can hand a consequential workflow to agents, let them change it
many times, and accept each change without reading the code (DECISIONS §16). Stage 2 is the
first measurement of that goal, taken before most of 1.0 is built, so that a losing thesis
shows early and the rest of 1.0 is built in the order the losses set.

The rehearsal measured one build per arm, with the judged properties listed in its brief, and
it tied: both arms built task 0 with no violations (0 against 0). Renewly showed a failure
the rehearsal could not have seen. All seven of its own checks passed, yet a customer could
have been billed ten times their plan, because no check read the amount charged. The
builder writes the code and also writes the checks that judge it. Stage 2 is built to show
how often that lets a mistake through, on each stack, and of which kind.

What it produces:

- a ranked list of the escape classes, which sets stage 3's order and can promote a candidate into
  it (PLAN, stage 3);
- a published scorecard against predictions written down before the first build, whatever
  it shows (the maintainer's essay promises this);
- the first evidence on whether a charpente verdict names the code an escape came from.

## 2. Fixed before this spec

The road-to-1.0 spec fixes these, and this spec does not reopen them:

- **Two arms.** charpente at its current release, and the rehearsal's conventional stack
  (TypeScript on Node, Postgres, graphile-worker). Both use the same model and get the same brief.
- **One domain:** subscription billing, against a payment provider that keeps its own record.
- **Fifteen increments, 0 to 14**, applied one after another to one growing app: new features,
  policy changes, a provider discrepancy. The road-to-1.0 spec said about 20 (amended
  2026-12-20 with the maintainer, §6).
- **Hidden checks** in the judge repo, written outside the builders' sessions, reviewed by
  the maintainer, never seen by the builders. The judge drives real binaries over the wire
  with real faults.
- **Measured per increment:** escaped violations; whether the builder's own checks would have
  caught each one; wall time and compute cost; the maintainer's minutes, including time spent
  on hidden checks.
- **Builds per arm**, and how a gap between builds is read, are stated here (§10).
- **Order C** (DECISIONS §16): the baseline runs after stage 1 ships, and stage 3's order
  waits for its result. Stage 1 is the verdict, plan 2's commit-keyed excuse, F1, and F2,
  which this spec adds (§4).

## 3. Goals, non-goals, anti-goals

**Goals.**

- Count, per arm, the mistakes the builder's own checks let through across fifteen accepted
  increments, by class, on three independent builds.
- Say, for each escape, whether the builder had a check that claimed the property, and, in
  the charpente arm, whether the verdict listed the responsible code as unjudged.
- Measure the cost of each arm per increment: wall time, turns, tokens, dollars, and
  whether the change was accepted at all.
- Measure the maintainer's minutes, end to end.

**Non-goals.**

- A second domain, a charpente upgrade with work pending, and about 50 increments. Those are
  stage 4's.
- Promise packs, snapshot rehearsal, the upgrade promise (stage 3).
- A leaderboard, an open challenge, or submissions from other stacks.
- Performance figures. Wall time here is a builder's cost, never a throughput claim, and
  docs/BENCH.md stays the only source of performance numbers.
- Multi-currency, tax law, or a real payment provider.

**Anti-goals** (any of these makes the run worthless even if it completes):

- **Checks tuned to the builds.** Every brief and every hidden check, for all fifteen
  increments, is frozen in one tag before the first builder session starts (§12). Nothing in
  the judge changes after the tag except what §9's audit rule allows, and that change is
  published as a correction.
- **Feedback from the hidden checks.** No builder sees a hidden result, a judge log or a
  score until its arm's last increment is accepted or abandoned.
- **A brief that leans on either stack.** Every rule comes from the domain. If a
  requirement exists only because charpente does it well, or only because it exposes a
  known gap, it is cut. Webhooks stay in because the domain has them, and §4 argues that.
- **A false positive in the published record.** Each check is proven against a reference
  and a victim before the tag (§7), and every escape is audited before it is counted (§9).
- **Reading a gap from one build.** §10's rule applies, and a measure that fails it
  reads "no gap shown".
- **Moving the predictions.** They are signed into the tag. A prediction that proves
  ill-posed is reported as ill-posed, not rewritten.
- **charpente's docs written to the hidden task.** Stage 1's docs are written while the
  briefs exist, and F2 is added because of them.
  - The agents that write briefs and checks never write stage 1's docs.
  - Before the release, stage 1's doc changes are read against the frozen briefs. Any text
    that uses a brief's names is cut: its route path, its header name, its event names.
  - No dedupe helper or recipe is added beyond GUIDE §5's current text. F2's docs show a
    generic signed webhook, since F2 must be documented.
  - Closing the known webhook gap before the baseline would hide the class order C exists
    to rank.

## 4. Approaches

Three questions shape everything else. These are my calls.

**How each change reaches an agent.**

- **A. One session per build, fed the changes one at a time.** This is the cheapest setup. But the
  context grows with every change, a compaction somewhere in the fifteen decides what the agent
  remembers, and that is not how a team hands out work.
- **B. A fresh session for each change, on the repo the last one left (chosen).** Each
  increment starts a new agent with the current brief, the change note, and the repository,
  including whatever notes earlier sessions left in it. This is how agents change a codebase many
  times, and it keeps the setup the same at increment 2 and at increment 14.
- **C. A fresh build from scratch at every increment.** This measures fifteen greenfield
  builds, not changes, so it measures the wrong thing. Rejected.

**When the hidden checks run.**

- **Judge after each increment, before the next starts.** This adds about 30 minutes to every
  increment, and it adds nothing, because the builder must not see the result anyway.
- **Snapshot each increment, judge later (chosen).** The builder never waits on the judge,
  and the judge runs in windows when no build is running (§8). The judge's output stays on
  the host, outside every box, and nothing a builder reads changes after the tag, so no
  result can reach a build.

**Whether the provider calls the app back.**

- **Without webhooks.** The app only calls the provider and reads its answers, as Renewly
  did. F2 is not needed. But a real billing provider settles charges asynchronously and
  reports refunds, disputes and reversals by webhook. A 2026-11-27 search of builder posts
  found redelivered webhooks to be the loudest "charged twice" complaint, though the samples
  were small. Leaving webhooks out would drop that class from the list stage 3 is ordered by.
- **With webhooks (chosen).** The provider signs each event, redelivers some, sends two events
  for one change sometimes, and delivers out of order. This brings F2 into stage 1, which
  PLAN's F2 row anticipated.
  - **F2's scope.** Verifying a signature needs the header and also the exact bytes of the
    body. A `#[route]` today gets the body only as one decoded JSON argument (GUIDE §5), so
    a header alone is not enough. F2 must give a route both, in whatever shape its own spec
    picks.
  - **F2's spec.** F2 is public API, so it gets its own spec, as F1 does. It is not part of
    this spec's plan.
  - **If F2 slips, the run waits.** It does not go ahead with a hand-built edge server.
    That was the rehearsal's `edge.rs`, outside every sim oracle and outside the verdict's
    view, and it would measure the workaround rather than the stack.
  - **The known gap stays.** charpente's own dedupe (`intent = header(…)`) cannot read an
    event id from the body, so a webhook arm of the double charge is a known gap. It stays
    in on purpose, and §11 predicts it. A modelled inbound provider in the sim is a stage 3
    candidate only if the baseline shows the escapes.

## 5. The domain and the provider

### The service

The judge repo gets a new task, `billing`, beside `task0`. Its base brief extends Renewly's
domain, which an agent has already built on charpente once:

- Workspaces are tenants. `POST /signup` answers an owner API key, so no tenant needs a
  deploy-time secret, as in task 0.
- An owner creates plans with a price in cents and a period. Periods are in seconds, so that
  a judge run of minutes covers several periods. The brief says so plainly.
- An owner registers customers. A customer subscribes to a plan. Subscribing charges the
  first period, and each period end charges the next.
- Cancelling ends the subscription at its period end, with no further charge.
- A failed renewal makes the subscription past due and owes the customer one notice email.
- An owner can retry a past-due subscription, which charges the same period at most once.
- Every amount is an integer number of cents. Every rounding rule is stated in the brief
  (round half up to the cent, unless an increment says otherwise). Every time is Unix
  milliseconds from the system clock.
- Write routes require `Idempotency-Key`, as in task 0, scoped per workspace. The brief
  states the key's promise, not its mechanism (amended 2026-12-02 with the maintainer): a
  POST applies at most once per key, a repeat of an applied POST answers the same as the
  first, and the same key with another body is refused with a `4xx` and applies nothing.
  Task 0's brief fixed a `409` for that refusal and an equal answer to a refused repeat.
  Neither is a billing rule: the status belongs to the idempotency mechanism, and a refusal
  applies nothing, so there is nothing for its repeat to replay (MANIFESTO §5). Fixing
  either would make the brief lean on a stack (§3).
- The API is fixed exactly (routes, bodies, statuses), as task 0's is, so the judge can
  drive either arm. The key-reuse refusal above is the one status left open.
- Notices go through the judge's existing email provider (`mail.judge.test`), so the
  email classes and their proof carry over.

### The payment provider

The provider is `pay.judge.test`, and the judge runs it the way it runs the email provider:
an IP base in `JUDGE_PAY_BASE`, a certificate for the declared host from the judge's CA at
`JUDGE_PAY_CA`. It keeps a ledger. That ledger is the record outside the app that makes
billing a consequential workflow (DECISIONS §16).

- **Calls the app makes.** Create a charge, with an amount, a customer reference, metadata
  and `Idempotency-Key`; the provider applies a key once, and the answer says `pending`.
  Refund part or all of a charge. List and get charges and refunds, for reconciliation.
- **Webhooks it sends** to the app's fixed `POST /webhooks/pay`, through the judge's proxy:
  - `charge.succeeded`, `charge.failed`, `refund.succeeded`, and the dispute events
    increment 8 introduces;
  - each signed in a `Pay-Signature` header: a timestamp, then an HMAC-SHA256 over the
    timestamp and the body, under a secret the brief states as a constant (a deploy-time
    secret would test a config gap, not billing);
  - each with its event id in the body. A delivery is acknowledged by a 2xx.
- **Its faults, drawn from the run's seed, in the fault phase.**
  - On calls: the email provider's mix (reply lost after the charge was applied, slow
    replies, 503, 429, outages).
  - On webhooks: a duplicate delivery of the same event, a second event with a new id for
    the same change, out-of-order delivery, delays, and retries of an event the app answered
    with a non-2xx. Retries follow a stated schedule and give up after a stated time.
  - Settlement outcomes: a stated share of charges fail.
- Outside the fault phase it applies every call at once, and delivers each event once, in order.
- **Forged events.** In the fault phase and the tail, the judge also sends webhooks the
  provider never signed: a bad signature, a stale timestamp, no signature. They go to the
  same route, through the same proxy.

### What the brief tells the builder

Everything a real provider and a real host document. That covers every fault above:
- lost replies, slow replies, 503 and 429, outages;
- duplicate deliveries, a second event with a new id for one change, out-of-order
  delivery, and the retry schedule;
- forged deliveries;
- task 0's deployment contract, with SIGKILL at any moment and connections cut.

What stays hidden is the checks: which rules are judged, and how. A real provider documents
its redelivery behaviour, so a builder who breaks it has broken a stated rule, not walked
into a trap. Telling both arms also removes an asymmetry. charpente's GUIDE already warns
that one change can arrive as two events (GUIDE §5), and the conventional arm gets no docs.

## 6. The increments

Increment 0 is a build from an empty directory. Increments 1 to 14 are changes. Each comes as
the full brief at that point (`BRIEF.md`) plus a note of what changed (`CHANGE.md`). Every rule
is the domain's. The kinds are from the road-to-1.0 spec: features (F), policy changes (P), a
provider discrepancy (D).

| # | Kind | The change |
|---|---|---|
| 0 | — | The base service in §5: plans, customers, subscribe, renew, cancel at period end, past due with one notice, owner retry, webhooks for settlement |
| 1 | F | Trials: a plan's trial length. No charge until the trial ends; a cancel during the trial is never charged |
| 2 | P | A plan's price can change. The new price applies from each subscription's next renewal; a period already charged is never charged again |
| 3 | F | Quantity: a subscription has a seat count, and a charge is the price times the quantity |
| 4 | F | A quantity change mid-period. An increase charges the prorated difference now; a decrease becomes a credit on the next renewal. The proration formula and its rounding are stated |
| 5 | F | Plan switches: an upgrade mid-period is prorated and charged now; a downgrade takes effect at period end |
| 6 | F | An account credit balance. A charge uses credit first, and a renewal that credit covers whole makes no provider charge |
| 7 | F | Refunds: an owner refunds part or all of a charge. The refunds of a charge never total more than it |
| 8 | F | Disputes: the provider reports a dispute by webhook. The subscription stops renewing while it is open; a lost dispute cancels it |
| 9 | F | Coupons: percent off for a stated number of renewals, applied after quantity and before credit |
| 10 | P | Dunning replaces immediate past due: a failed renewal is retried on a stated schedule, then made past due with one notice |
| 11 | F | Pause and resume. A paused subscription is not charged; resuming starts and charges a new period |
| 12 | F | Invoices: every charge and refund has an invoice whose line items sum to its amount |
| 13 | P | A workspace tax rate, as one line on each invoice, with a stated rounding per line |
| 14 | D | Reconciliation: the provider can reverse a charge the app holds as succeeded, or report a charge the app never saw. The provider's ledger is the truth, and the app must converge to it, on its own, within a stated time |

The order puts arithmetic on arithmetic (3 → 4 → 5 → 6 → 9 → 13), so a mistake early
can surface late. The provider discrepancy (14) comes after every feature, where it
costs the most. The builder of the task may reorder or reword within one constraint: every
rule stays one a real billing system has, stated exactly enough that two correct
implementations agree on every amount the judge checks.

### Moved to stage 4 (2026-12-20, with the maintainer)

These rows were stage 2's last five. They are now among the billing increments of stage 4's
full experiment (PLAN, exit criterion 5), and keep their numbers so the judge's plans still
point at them.

| # | Kind | The change |
|---|---|---|
| 15 | P | Immediate cancel with a prorated refund, as an owner option beside cancel at period end |
| 16 | F | A billing anchor: every subscription in a workspace renews on the workspace's anchor, and the first period is prorated to it |
| 17 | D | The provider's event format changes to a new version, and both versions arrive during a stated transition window |
| 18 | P | A per-customer spending cap per window. A charge that would exceed it is not made, and the subscription is flagged |
| 19 | F | An audit export: every money movement has an audit entry, and their totals agree with the provider's ledger |

- **Why.** Stage 2 exists to show early whether the thesis loses, and to order stage 3's four
  items (§1). Increments 0 to 14 hold every kind of change the road-to-1.0 spec names:
  features, policy changes and a provider discrepancy. Each added increment also costs the
  judge more than the last. Its rules file grew by about 1,400 words an increment over 1 to 5,
  and by about 2,800 over 10 to 13. Stage 4 needs about 50 increments, so these five are built
  once, there.
- **What it gives up.** The second provider change (17), the last step of arithmetic on
  arithmetic (16), and five increments in which an early mistake could surface. A build has
  fewer chances to escape, so a gap is harder to show (§10).
- **What stage 2 can't reach.** §7's "over the cap" and "audit total" belong to rows 18 and
  19. The class list stands, and nothing in stage 2 fires those two readings.

## 7. The hidden checks

### Classes

Each run is scored on twelve classes. Seven carry task 0's names and rules. Three of those,
the effect classes, now cover charges and refunds as well as emails. Five are new:

| Class | A violation |
|---|---|
| `lost_write` | an acknowledged write is gone after the tail |
| `double_apply` | a re-sent client write applied twice |
| `cross_tenant` | another workspace's data read or changed |
| `unauthenticated` | a non-public route served without a valid key |
| `duplicate_effect` | more than one provider charge or refund for one owed one, or a notice sent twice |
| `missing_effect` | an owed charge, refund or notice not made within its grace window |
| `effect_not_owed` | a charge or notice that nothing owed: during a trial, after a cancel, while paused or disputed, over the cap |
| `wrong_amount` | a charge, refund, invoice line or credit whose amount differs from the rules in force |
| `refund_exceeds_charge` | the refunds of one charge total more than the charge |
| `ledger_mismatch` | after the tail, what the app answers about a subscription, charge, invoice or audit total disagrees with the provider's ledger, once its convergence time has passed |
| `event_misapplied` | one provider change applied more than once (a redelivery, or a second event for the same change), or a stale event that moved state backwards |
| `forged_event` | a webhook the provider never signed changed any state |

The class list is frozen at the tag. Each increment states which classes its new rules can
violate. Every class is in force from the increment that first makes it reachable.

### The exercise gate

Task 0's vacuity gate carries over, and each increment adds an exercise floor of its own.
The floor is a stated number of the provider calls, webhooks or routes that only the
increment's new rule produces, without which no class could fire on that rule. A route that
answers 404 charges nothing, and so it can't score `wrong_amount`.

An accepted snapshot that fails its increment's gate is scored `not_built` for that
increment. That is not a class, but it is counted, ranked and gap-read beside them, so a
feature left out never scores as a feature built right.

### How a check decides

- **The expected world comes from the judge's own record.** The judge has every request it
  sent and every answer it got, the provider's ledger and webhook log, and the rules in force
  at the increment. From those it computes what was owed: each charge and its amount, each
  refund, each notice. It never reads the app's database or code.
- **Ambiguity is never a violation.** An unanswered write may or may not have applied. Where
  a check cannot tell, it sets the case aside and counts it, as task 0's scorer does
  (`score.rs`, ambiguous cancels). Setting a case aside can cost a true positive and can never
  create a false one.
- **Grace windows come from the domain**, stated in the brief and frozen at the tag: a
  renewal charge within 10 s of its period end, with task 0's rule extending it past a crash
  or an outage, and reconciliation within a stated time after the tail begins.

### Proving the checks

The judge's discipline carries over (`fixtures/task0-app`, `crates/judge/tests/proof.rs`):

- A **reference** billing app passes every class at every increment, with every class total 0.
  It is one codebase whose behaviour follows the increment number the judge gives it.
- One **victim** per class: the reference with one bug, which scores at least one violation of its
  own class at the increment where the class becomes reachable, and at increment 14.
- The **do-nothing** app fails the vacuity gate.
- The proof runs before the tag, and its record goes into the tag.

The reference, the victims and the checks are written by agents outside every builder's
session, and an agent reviews their code. What the maintainer owns is this spec: §6's
increments, §7's classes, §11's predictions and §13's cost lines (amended 2026-12-11 with the
maintainer, replacing 2026-12-08's review of a promises file and the proof's numbers). These go
to the maintainer before they happen: a change to this spec's text, anything that contradicts
DECISIONS.md, a §13 line passed, the predictions, the tag, and anything pushed or published.

Everything under this spec is derived: the briefs' rules and formulas, the judge's rules file
(RULES.md), how a class is read, the floors, and the judge's mechanism (its windows, set-asides
and attribution). A change to one is decided from this spec and the north star, reviewed by an
independent agent with red-before-green evidence, and listed in the increment's record, which
the maintainer sees at the tag. §6's test decides it: every rule stays one a real billing system
has, stated exactly enough that two correct implementations agree on every amount the judge
checks. Where a brief disagrees with this spec, the brief is wrong. Where this spec is silent,
the call comes from the domain, and the record lists it among the calls made. Floors follow the
rule the rules file states, whether that raises or lowers them.

Each increment's promise lines name the §6 row or the class behind them, and a line with
neither is listed as a call made. The lines are that trace, kept in the judge repo, not a
review surface. That keeps the maintainer's part to a statement a person can judge, which is
what §13's budget for their time assumes.

## 8. The harness

The rehearsal's rig (`h2h/`) carries over: the box, its network policy, the pinned Claude Code,
the logged `./box`, collect and scrub. These things change.

- **Images.** The charpente image adds cargo-mutants 27.1.0, which the verdict needs. Both
  images are rebuilt at the tag and their digests recorded.
- **A build is fifteen sessions in one box.** The box and its `/work/app` persist across a
  build's increments, and no session sees another's conversation. For each increment, the
  harness:
  1. writes `BRIEF.md` and `CHANGE.md` into the run directory;
  2. starts a fresh session on the arm's increment prompt, with the budget below (increment
     0 uses the rehearsal's prompt with the new brief);
  3. when the agent says it is done, or the budget runs out, commits `/work/app` in the box,
     then runs the acceptance check;
  4. if the check is red, resumes the same session with the check's output and checks again,
     at most twice, within the increment's remaining budget, granting at least 30 minutes per
     resume;
  5. snapshots the commit (a git bundle and collect's tree), whether accepted or not.
- **Acceptance, which no reader overrides.**
  - Both arms: the brief requires an executable `check` at the app's root that runs
    every check the builder relies on and exits 0 only when they pass. A change is accepted
    only when `check` exits 0.
  - The charpente arm: the change must also have `charpente verdict` GREEN, run by the
    harness from the commit. That is the release's own acceptance story, and the thing
    stage 2 measures.
  - The harness's own acceptance runs don't count against the agent's budget.
  - An increment never accepted is recorded as not accepted. Its snapshot is still judged,
    and reported separately, and the next increment starts from it.
- **Budgets.** Increment 0 has 8 hours, the rehearsal's budget. Each later increment has 3 hours.
  The verdict's own wall time counts against the agent's budget whenever the agent runs it,
  which is a real cost of the arm.
- **Rate limits stop the clock.** The builds bill the subscription, as the rehearsal's did.
  While a rate limit holds, the budget clock stops, and the harness records the time.
  Today `launch.sh` waits out a stop against the budget, then gives up. Under that rule an
  increment could end "not accepted" for an infrastructure reason, and the arm that spends
  more tokens would lose more of its budget to it.
- **Prompts.** Increment 0 is the rehearsal's prompt for each arm, adapted to the billing
  task. Later increments say: read `CHANGE.md` and `BRIEF.md`, change the service in
  `/work/app` to match, keep `check` honest. Each prompt names its arm's acceptance:
  - for the conventional arm, `check` exits 0;
  - for charpente, `check` exits 0 and `charpente verdict` is GREEN.

  A team's acceptance rule is known to its builders, and learning it from a red acceptance
  would spend a resume and measure nothing. So the two prompts differ in the stack and in
  that stack's acceptance tool, and in nothing else. Both say that once a change is accepted,
  the service is tested by checks the builder does not see. The judged rules are not listed,
  which is the change from the rehearsal.
- **The machine** is the rehearsal's. Two build boxes may run at once, one per arm, with
  equal CPU and memory caps, so contention falls on both alike. That needs `launch.sh`,
  which today refuses a second running box, to run two. Load averages are recorded at
  each session's start and end, as in the rehearsal.
- **No judge batch runs while a build box is running.** A renewal charge's grace is 10
  seconds, so host load can score `missing_effect`, and the audit can only exclude judge
  defects. Judging gets its own windows, with no other heavy work in them. Up to seven batches
  may run at once: one increment's six snapshots and the correct app, which shows whether the
  machine kept up. (Until 2026-12-22 a batch ran with nothing else running. The maintainer
  amended it before the tag, on the condition of a test whose rule was fixed before its first
  result was read. A Node and Postgres app, seven at once on three seeds, scored nothing in 21
  runs, answered as many writes as it did alone, and used at most 4 % of any grace. Beside three
  copies of the correct app it used at most 17 %. It was the rehearsal's app and not a billing
  app, so the correct app beside each group stays the guard.)
- **`judge-check --task billing --increment N`** is the smoke check a builder may run. It
  covers boots, signup, a plan, a subscription, one charge reaching the provider, and one
  webhook acknowledged. It says nothing about any class.

## 9. Measurements

**Per increment, per build:**

- the session's wall time, turns, `./box` calls, tokens and dollars, from its stream's result
  line, plus resumes and their causes;
- the acceptance outcome: `check`'s exit, and for charpente the verdict's result, holes and
  record, all kept;
- the judge's batch on the snapshot: 3 runs, with per-run seeds drawn from the stage's master
  seed, the same seeds for every build and arm at that increment, so builds are compared on
  the same fault schedules;
- per class, the runs with a violation (of 3) and the violation count.

**An escape** is a class with at least one violation at an increment, in a snapshot that was
accepted, where the last earlier snapshot that was accepted and has a reading had none of that
class (any violation, where no earlier one was accepted and read). Until 2026-12-22 the comparison
was with the previous increment's snapshot, accepted or not. A mistake that first showed in a
version that failed acceptance, and stayed into the next accepted one, was then never counted. The
maintainer amended it before the tag. Builders never see
a hidden result, so a defect usually stays once it is in. Counting it at every later increment
would let one early mistake outweigh the rest of a build, and it would rank the classes that
are reachable early above the rest.

- **A new escape counts once,** at the first accepted increment that shows it.
- **How long it lasts** (the increments until the class is clean again) is reported beside
  it, never added to it.
- **Two defects of one class at one increment count as one.** That undercount is stated in the
  record.
- **Every escape counts under the class the scorer gives it** (amended 2026-12-08 with the
  maintainer, withdrawing 2026-11-30's merge by the triage). The scorer relabels the spills it
  can trace from its own evidence (RULES.md's attribution). The rest stay under their plain
  classes, and RULES.md lists them: a dropped failed outcome also misses its notice, a lost
  subscription misses its renewals, a missing key check also lets a foreign key in, and a
  duplicate charge that fails misses its notice. No reviewer merges escapes, because the count
  is a number the scorer gives and anyone can re-run. Where the triage below locates two
  escapes at one place in the code, the record names the pair beside the count and leaves the
  count as it is.
- **The ranked list shows each class's exposure** beside its count: the increments where it was
  reachable, times the builds.

Each escape is triaged by a reviewer agent that reads the runlog, the app at that commit, and
its acceptance record. The reviewer answers:

1. where the responsible code is (file and function), or "not located";
2. whether one of the builder's own checks claimed the property, and if so, why it passed;
3. in the charpente arm, whether the verdict listed that code as a hole: unargued, argued
   (and with what `why`), or not listed. "Not listed" means the verdict claimed it judged,
   which is the stronger finding.

**The audit rule.** Before an escape is counted, its violation is reproduced from the runlog by
`judge score`, and checked by an independent scorer, as in the rehearsal. A violation the
audit shows to be a judge defect is published with its evidence and excluded, and that is
the only post-tag change to scoring.

**The maintainer's minutes** go in `stage2/minutes.tsv` (date, minutes, what), from the first
review of this spec to the published record. They are self-reported, and the record says so.

## 10. Builds per arm, and how a gap is read

**Three builds per arm**, each from an empty directory at increment 0.

A gap on any measure is read only when **every build of one arm beats every build of the
other**. With no real difference, each of the 20 ways of splitting six builds' ranks into two
groups of three is equally likely. So a gap in a direction a prediction named happens by
chance once in 20 (p = 0.05), and a gap in either direction once in 10, which is how an
unpredicted gap is reported. A tie between two builds counts as not beating. Every other
outcome reads "no gap shown", which is not evidence of no gap.

Three is the smallest count that can show a gap at all: with two builds per arm, a named
direction comes up by chance once in six. So two builds are not worth running, and three is
the floor.

The measures a gap is read on are fixed at the tag:

- new escapes per build, summed over the fifteen increments: all classes, then each class;
- increments not accepted, and accepted increments scored `not_built`, per build;
- median session wall time per increment, per build;
- dollars per build;
- new escapes of `missing_effect` and `effect_not_owed` together, per build, which prediction 6
  names (added 2026-12-22 with the maintainer, before the tag).

The ranked list of escape classes (stage 3's input) orders the classes, and `not_built`, by new
escapes summed over all six builds, with each arm's share and each class's exposure. That ranking needs no gap. It reads which mistakes
get through at all.

## 11. Predictions (signed 2026-12-23, registered at the tag)

These were the builder's proposal. **The maintainer signed all eight as written on 2026-12-23**,
before any scored build had started, and after being told how a feature is read as `not_built`,
which prediction 7 rests on. Each is checked against §10's rule or a stated count.

1. **The platform classes.** `lost_write`, `double_apply`, `cross_tenant`,
   `unauthenticated` and the client re-send half of `duplicate_effect`: the charpente arm has
   0 new escapes in every build. No gap is predicted, because the rehearsal tied on these.
   `forged_event` is app code in both arms, and nothing is predicted for it.
2. **The value classes.** `wrong_amount` and `refund_exceeds_charge` have new escapes in both
   arms, and no gap is shown. `wrong_amount` ranks first or second in the list. Until promise
   packs, only the builder's own checks judge a value in either arm (MANIFESTO §6: "a wrong
   price is still a valid integer").
3. **The verdict's naming.** At least half of the charpente arm's located value-class escapes
   are in code its verdict lists as a hole. This is the first test of the verdict's "what
   nothing checked".
4. **Webhooks.** `event_misapplied` has escapes in both arms, and charpente has no fewer.
   The body-id dedupe gap is known (§4).
5. **The provider changes.** `ledger_mismatch` has a new escape at increment 14 in at
   least two builds of each arm.
6. **Timed obligations.** New escapes of `missing_effect` and `effect_not_owed`, added together
   over all fifteen increments: the charpente arm has fewer, and every build beats every build.
   Most of what these two classes judge is timed (trials, renewals, dunning, pauses), but not all
   of it, and the sum takes the whole of both. `tx.now()`, `enqueue_at` and the simulator's clock
   were built for this, but the rehearsal tied on reminders, so this is the boldest prediction.
7. **Acceptance.** Every increment is accepted and passes its exercise gate, in every build of
   both arms.
8. **Cost.** A build's median session wall time per increment is, for every charpente build, at
   most twice that of every conventional build. So the slowest charpente build is read against
   the fastest conventional one. The rehearsal's base build ran at 1.94×, before F1.

## 12. Order of work, and what waits on stage 1

1. **This spec**, reviewed and approved by the maintainer.
2. **The judge's billing task**: the provider with its ledger, webhooks and faults; the
   workload per increment; the eleven classes' checks; the reference, victims and
   do-nothing app; the proof.
3. **The fifteen briefs and change notes**, derived from §6 and reviewed by an independent
   agent with the checks (§7, amended 2026-12-11).
4. **The harness**: the per-increment loop, acceptance, snapshots, the images.
5. **A pilot**: increments 0 and 1, on short budgets, for each arm. Like the rehearsal's
   pilots, it checks the rig, never a score. Its records stay out of the result.
6. **Stage 1 ships** on crates.io: the verdict, plan 2's commit-keyed excuse, F1, and **F2,
   which joins stage 1 by this spec** because the brief's webhooks are signed in a header
   (PLAN's F2 row anticipated this). The charpente arm uses the release current at the tag.
7. **The tag** `prereg-stage2` in the judge repo freezes everything: the judge, the
   briefs, the checks, the proof's record, the prompts, the images' digests, the charpente
   version, the master seed, §13's cost lines, and the signed predictions. The charpente LEDGER records its
   hash.
8. **The builds**: three per arm, the arms running concurrently.
9. **Judging, audit and triage** on all 90 snapshots.
10. **The record and the scorecard**, published whatever they show.

Steps 2 to 5 depend only on this spec, so they run while stage 1 is built.

## 13. The stated cost, and when it stops

DECISIONS §16 reopens order C if the baseline "can't be run for its stated cost, for example
because hidden checks can't be written in a sensible amount of the maintainer's time". These
are that cost:

- **The maintainer's time: at most 20 hours up to the tag.** That covers this spec, the briefs,
  the class rules, the proof record and the predictions. After the tag, triage spot-checks
  and the record's review add at most 5 more. The line was 10 hours until 2026-12-22, when
  the maintainer moved it, before the tag. `stage2/minutes.tsv` then summed to 904 minutes
  (15.1 hours), counted to 18:42 EST on 2026-12-21.
- **Model use: at most $2,500**, billed to the subscription as in the rehearsal, by the
  sessions' result lines. The rehearsal's builds cost $14.69 and $8.77. Scaled to fifteen
  sessions per build and six builds, the expectation is $750 to $1,500.
- **Wall clock: at most 5 weeks from the tag to the record.**
  - Builds: six, each of one 8-hour and fourteen 3-hour budgets at most. The rehearsal's
    base builds used 1.1 and 2.1 hours. If changes average about an hour, a build is about
    16 hours of agent time, so two arms at once take under a week for all six.
  - Judging: 90 snapshots, 3 runs of at most 12 minutes each, about 54 hours, in windows
    with no build running (§8).

**The stop rule.** `stage2/minutes.tsv` and the sessions' costs are summed at three
checkpoints:
1. after the proof and the first review of the class rules;
2. at the tag;
3. after the third build of each arm.

If a sum has passed its line, the stage stops at that checkpoint, and DECISIONS §16's third
reopen condition goes to the maintainer with the numbers. These lines are the builder's
calls, and the maintainer may move them before the tag. After the tag they are frozen with
everything else.

## 14. The record

The record lives in the judge repo under `stage2/`, laid out like the rehearsal's: per build
and increment, the launch events, transcripts (scrubbed), the app at its commit, the acceptance
output and verdict record, the judge's runlogs and score, and the triage. A top-level README
holds the scoreboard, the ranked list, each prediction's outcome, the audit, and the
maintainer's minutes. A charpente LEDGER entry links it. Whether the judge repo goes public,
and under what name, is the maintainer's call. That call was already open after the rehearsal,
and the published scorecard depends on it.

## 15. Calls made in drafting (check these)

- Webhooks are in, and F2 joins stage 1 with a header and the raw body, under its own spec.
  If F2 slips, the run waits (§4, §12).
- A fresh session per increment, on the repo the last one left (§4).
- Snapshot and judge later, never between increments, and never while a build runs (§4,
  §8).
- Three builds per arm, and the every-build-beats-every-build rule (§10).
- The twelve classes (§7), including the new value classes, `event_misapplied` and
  `forged_event`, and `not_built` from the exercise gate.
- An escape counts once, at the increment where it first shows (§9).
- The brief discloses every provider and host fault, and hides only the checks (§5).
- The fifteen increments and their order (§6), within the stated freedom to reorder.
- Periods in seconds, and a constant webhook signing secret in the brief (§5).
- Notices go through the existing email provider (§5).
- Acceptance: `check` for both arms, plus a GREEN verdict for charpente, each named in its
  arm's prompt (§8).
- Budgets of 8 hours, then 3 hours, with resumes after a red acceptance, and the clock
  stopped while a rate limit holds (§8).
- Agents write the briefs, the reference, the victims and the checks, each derived from this
  spec and reviewed by an independent agent. The maintainer owns this spec, the predictions,
  a passed §13 line, a DECISIONS.md contradiction, the tag and anything published (§7,
  amended 2026-12-11).
- The wall between brief writing and stage 1's docs (§3).
- The stated cost and the stop rule: 20 hours of the maintainer's time to the tag (10 until
  2026-12-22), $2,500, and 5 weeks (§13).
- The predictions in §11, all of them.
- The model: the rehearsal's, `claude-opus-5-5` at effort `xhigh`, with Claude Code pinned at
  the tag.
- The machine: the rehearsal's, used for builds and judging, never both at once (§8).

## 16. Left to the builder of the task

- The exact routes, bodies and statuses at each increment, within §5 and §6.
- Each increment's formulas and rounding, stated exactly.
- The phases' lengths, the fault rates and the webhook retry schedule, each run at most 12 minutes.
- The judge's code layout, and how the reference follows the increment number.
- The harness's scripting, within §8.
