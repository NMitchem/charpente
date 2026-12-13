# The billing task at increment 0: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `judge run --task billing --increment 0 --target DIR` scores a subscription billing
deployment under faults on twelve classes, against a payment provider with its own ledger and
signed webhooks, proven by a reference app, one victim per reachable class, and a do-nothing app.

**Architecture:** A `billing` module tree sits beside `task0` in the judge crate. It reuses
the generic pieces: the deployment, the proxy, the CA, the fault scheduler and the email
provider (for notices). It adds a payment provider (`pay.judge.test`), a webhook engine, a
pure expected-world model and a pure scorer, and it emits the existing `RunScore`, so the
report and the CLI serve both tasks. A Rust fixture app, `fixtures/billing-app`, is the
reference and its victims. This plan builds increment 0 only. Increments 1 to 19 and the
per-increment harness are later plans that build on these interfaces.

**Tech Stack:** Rust 1.99.0 (the judge's pinned toolchain), hyper and tokio-rustls (as
`provider.rs` uses them), reqwest blocking, rand_chacha streams from `schedule::stream`, one
new dependency (`hmac`). The fixture uses axum and rusqlite, as `fixtures/task0-app` does.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md` (charpente repo), §5
and §7. All the work happens in the judge repo, `~/Documents/GitHub/judge`, which is clean at
`0d9bc37`.

## Global Constraints

- Task 0 does not change behaviour. Every existing judge test stays green, and task 0's report
  JSON keeps exactly its seven class totals.
- The judge never reads a deployment's database, files or code. It reads only its own HTTP
  answers, the payment provider's ledger and webhook log, the email provider's effects, and
  each workspace's final lists (spec §7).
- Ambiguity is never a violation. A case the judge cannot decide is set aside and counted
  (spec §7).
- The brief states every provider and host fault, and never states which rules are judged,
  or how (spec §5, "What the brief tells the builder").
- Every amount is an integer number of cents. Periods are whole seconds in the API. Every
  time is Unix milliseconds from the system clock (spec §5).
- Write routes take `Idempotency-Key`, scoped per workspace. Payment provider keys are
  global across workspaces, as the email provider's are.
- Billing reuses task 0's `WARMUP` (30 s), `FAULTS` (240 s), `TAIL` (200 s),
  `CLIENT_TIMEOUT`, `READY_TIMEOUT`, `OUTAGE_MAX`, `RECOVERY_GRACE`, `EARLY_SLACK`,
  `TAIL_RECOVERY`, `MAX_CLOCK_OFFSET` and `MAX_HOST_PAUSE`, so `schedule::draw` is reused
  unchanged. A run is 7 min 50 s, inside the spec's 12-minute cap.
- `billing::RUNS` is 3 (spec §9).
- The proof's master seed is `0x62696c6c696e67` ("billing"). It is written here, before the
  first proof run, and it is never changed to make a test pass. A victim whose class doesn't
  fire is a finding about the judge.
- One new judge dependency, `hmac`, at the version whose `digest` matches `sha2 0.11`.
  `cargo tree -i digest` must show one `digest` version.
- Commits go in the judge repo, with no Co-Authored-By trailer.

## Review Focus

1. **The app's clock, not the judge's.** Renewal due times come from the `period_start` the
   app answered, never from when the judge sent the subscribe. Otherwise host-to-container
   skew reads as a late charge. Pinned in Task 7.
2. **A charge for a subscribe that was never answered.** An unanswered subscribe may have
   applied, so its charges are owed "ambiguous", never `effect_not_owed`. Pinned in Task 7.
3. **A forged event answered 2xx that changed nothing.** Only a state change scores
   `forged_event`, and a polite 2xx doesn't. Pinned in Task 8.
4. **Work that settles too late to judge.** A charge whose settlement's first delivery lands
   less than `CONVERGE` before the final state is not compared. Pinned in Task 7.
5. **A renewal created up to `EARLY_SLACK` early** counts as on time. It is neither
   `effect_not_owed` nor a second, missing charge. Pinned in Task 8.

---

### Task 1: Shared types widen for a second task

**Files:**
- Modify: `crates/judge/src/score.rs` (`Class`, `GateFailure`)
- Modify: `crates/judge/src/report.rs` (totals by the task's classes)
- Modify: `crates/judge/src/task0/mod.rs` (`Template`)
- Modify: `crates/judge/src/provider.rs` (`SendBody`)
- Modify: `crates/judge/src/deploy.rs` (`DeployEnv`, `override_yaml`)
- Test: unit tests in each file's `mod tests`; `crates/judge/tests/provider.rs`; `crates/judge/tests/deploy.rs`

**Interfaces:**
- Produces:
  - `Class` gains `WrongAmount`, `RefundExceedsCharge`, `LedgerMismatch`, `EventMisapplied`,
    `ForgedEvent`, named `wrong_amount`, `refund_exceeds_charge`, `ledger_mismatch`,
    `event_misapplied`, `forged_event`.
  - `pub const TASK0_CLASSES: [Class; 7]`, in today's order.
  - `pub const BILLING_CLASSES: [Class; 12]`: the seven, then the five, in spec §7's order.
  - `pub fn classes(task: &str) -> &'static [Class]`: `"task0"` gives `TASK0_CLASSES`,
    `"billing"` gives `BILLING_CLASSES`, and any other name panics, since it's an internal
    error.
  - `GateFailure::NotBuilt { rule: String, got: u32, need: u32 }`, serialised as kind
    `not_built`. `report.rs` renders it as `not built: <rule>, <got> of <need>`.
  - `Template::PaymentFailed`, wire `payment_failed`. `Template::due` panics on it with
    `unreachable!("payment_failed is billing's; task 0 never asks its due time")`, because task
    0's obligations come only from its three-template list.
  - `SendBody` accepts billing's field names: `#[serde(alias = "charge_id")] booking_id` and
    `#[serde(alias = "workspace_id")] org_id`. In a billing run, an `Effect`'s `booking_id`
    holds the charge id and its `org_id` the workspace id.
  - `DeployEnv { mail_base, ca_host_path, pay_base: Option<String> }`. `override_yaml` writes
    `JUDGE_PAY_BASE: <pay_base>` and `JUDGE_PAY_CA: /judge/ca.pem` for every service when
    `pay_base` is `Some`, and writes neither when it is `None`.

- [ ] **Step 1: Write the failing tests**
  - `score.rs`: `billing_classes_are_the_seven_then_the_five`. It asserts
    `BILLING_CLASSES.map(|c| c.name())` equals `["lost_write", "missing_effect",
    "duplicate_effect", "effect_not_owed", "double_apply", "cross_tenant", "unauthenticated",
    "wrong_amount", "refund_exceeds_charge", "ledger_mismatch", "event_misapplied",
    "forged_event"]`, and `classes("task0") == &TASK0_CLASSES`.
  - `report.rs`: `task0_totals_keep_seven_keys`. `render_json("task0", …)` over one passing
    score has a `totals` object with exactly the seven task 0 names as keys.
  - `report.rs`: `billing_totals_have_twelve_keys`, the same for `"billing"`.
  - `tests/deploy.rs`: `override_sets_pay_env_only_when_given`. With `pay_base: None` the YAML
    has no `JUDGE_PAY_`. With `Some("https://10.0.0.1:443")` every service has
    `JUDGE_PAY_BASE: "https://10.0.0.1:443"` and `JUDGE_PAY_CA: /judge/ca.pem`.
  - `tests/provider.rs`: `billing_notice_body_is_accepted`. A POST to the provider with body
    `{"to":"a@b.test","template":"payment_failed","charge_id":"ch_1","workspace_id":"w1"}` and
    a new key answers 200, and `effects()` holds one `Effect` with `booking_id == "ch_1"`,
    `org_id == "w1"` and `template == Template::PaymentFailed`.

- [ ] **Step 2: Run them to verify they fail**
  Run: `cargo test -p judge`
  Expected: compile errors naming `BILLING_CLASSES`, `classes`, `pay_base` and `PaymentFailed`.

- [ ] **Step 3: Implement the items in Interfaces**
  `report.rs` replaces its fixed class iteration with `classes(task)`. Every task 0 call site
  passes `"task0"`. Fill `DeployEnv`'s new field with `pay_base: None` at task 0's call
  sites in `run.rs`.

- [ ] **Step 4: Run the whole crate**
  Run: `cargo test -p judge 2>&1 | tee /tmp/j1.log; grep -c '^test result: ok' /tmp/j1.log`
  Expected: every `test result:` line ok, the new tests among them. The task 0 proof tests
  stay `#[ignore]`d and aren't run here.

- [ ] **Step 5: Commit**
  `git add -A crates/judge && git commit -m "judge: the shared types take a second task: twelve classes, a not_built gate, billing's notice body and pay env"`

### Task 2: Billing's constants, wire types and increment 0's brief

**Files:**
- Create: `crates/judge/src/billing/mod.rs`
- Modify: `crates/judge/src/lib.rs` (`pub mod billing;`)
- Create: `tasks/billing/00/BRIEF.md`
- Test: `crates/judge/tests/billing_brief_truth.rs`

**Interfaces:**
- Produces (in `billing/mod.rs`, milliseconds unless the name says otherwise):
  ```rust
  pub const BUILT: u8 = 0; // the highest increment this judge can run
  pub const RUNS: u32 = 3;
  pub const PAY_HOST: &str = "pay.judge.test";
  pub const WEBHOOK_PATH: &str = "/webhooks/pay";
  pub const WEBHOOK_SECRET: &str = "whsec_judge_billing";
  pub const SIGNATURE_HEADER: &str = "Pay-Signature";
  pub const SIGNATURE_TOLERANCE: u64 = 300_000;
  pub const PERIOD_S_MIN: u64 = 40;
  pub const PERIOD_S_MAX: u64 = 80;
  pub const PRICE_MIN: u64 = 100;
  pub const PRICE_MAX: u64 = 5_000;
  pub const CHARGE_GRACE: u64 = 10_000;   // first charge after the subscribe ack; a renewal after its period end
  pub const NOTICE_GRACE: u64 = 10_000;   // after the failed event's first 2xx delivery
  pub const CANCEL_MARGIN: u64 = 3_000;
  pub const SETTLE_MIN: u64 = 300;
  pub const SETTLE_MAX: u64 = 2_000;
  pub const FAIL_SHARE: f64 = 0.15;
  pub const RETRY_AFTER: [u64; 5] = [1_000, 3_000, 7_000, 15_000, 30_000];
  pub const DELIVERY_TIMEOUT: u64 = 5_000;
  pub const DUPLICATE_SHARE: f64 = 0.10;
  pub const TWIN_SHARE: f64 = 0.05;
  pub const DELAY_SHARE: f64 = 0.30;
  pub const DELAY_MAX: u64 = 8_000;
  pub const FORGE_MEAN_GAP: f64 = 20_000.0;
  pub const STALE_BY: u64 = 600_000;
  pub const CONVERGE: u64 = 60_000;
  pub const MIN_WARMUP_WRITES: u32 = 10;
  pub const MIN_OWED_CHARGES: u32 = 10;
  pub const MIN_RENEWALS: u32 = 5;
  pub const MIN_WEBHOOK_ACKS: u32 = 3;
  ```
  - Wire types, serde, with `snake_case` enums:
    - `Plan { id: String, name: String, price_cents: u64, period_s: u64 }`
    - `Customer { id: String, name: String, email: String }`
    - `SubStatus { Pending, Active, Renewing, PastDue, Cancelled }`
    - `Subscription { id: String, customer_id: String, plan_id: String, status: SubStatus,
      period_start: Ms, period_end: Ms, cancel_at_period_end: bool }`
    - `ChargeStatus { Pending, Succeeded, Failed }`
    - `Charge { id: String, status: ChargeStatus, amount_cents: u64, workspace_id: String,
      subscription_id: String, customer_id: String, period_start: Ms, created_at: Ms }`
    - `EventType { ChargeSucceeded, ChargeFailed }`, wire `charge.succeeded` and
      `charge.failed`
  - `pub fn period_ms(period_s: u64) -> Ms`, which is `period_s * 1000`.

- [ ] **Step 1: Write `tasks/billing/00/BRIEF.md`**
  Model it on `tasks/task0/BRIEF.md`'s form, with no "What the judge checks" section. It must
  state, word for word where the tests below quote it:
  - **Public routes.**
    - `POST /signup` with `{"workspace_name": string}` answers
      `201 {"workspace_id": string, "api_key": string}`.
    - `GET /health`.
    - `POST /webhooks/pay`: the provider's events. Answer 2xx only once the event is durably
      handled, and 4xx for an event whose signature does not verify.
  - **Authenticated routes**, each taking `Authorization: Bearer <api_key>` and
    `/workspaces/{ws}/…`, with task 0's error rules (401, 404, 400):
    - `POST plans` with `{"name","price_cents","period_s"}`, answering 201 `{"plan": Plan}`.
    - `POST customers` with `{"name","email"}`, answering 201 `{"customer": Customer}`.
    - `POST subscriptions` with `{"customer_id","plan_id"}`, answering 201
      `{"subscription": Subscription}`, and 404 for another workspace's customer or plan.
    - `GET subscriptions/{id}`, and `GET subscriptions`, `GET plans`, `GET customers`, each
      answering `{"<plural>": [...]}`.
    - `POST subscriptions/{id}/cancel`, answering 200 Subscription, and 200 on a repeat.
    - `POST subscriptions/{id}/retry`, answering 200 on a past-due subscription and 409
      otherwise.

    Every POST takes `Idempotency-Key` with task 0's rules: 400 without it, the same answer
    for a repeat, and 409 for the same key with another body.
  - **The JSON of each type.** Every id is a JSON string, every time a JSON integer of Unix
    ms, and `status` exactly one of `pending`, `active`, `renewing`, `past_due`, `cancelled`.
  - **Billing.**
    - A subscribe charges the first period at once. Its `period_start` is the subscribe's
      time, and `period_end` is `period_start + period_s × 1000`.
    - At `period_end` the app charges the next period at the plan's price. A renewal that
      succeeds starts the next period at the old `period_end`.
    - While a renewal is unsettled the status is `renewing`. A failed charge, first or
      renewal, makes the subscription `past_due` and owes the customer one `payment_failed`
      email.
    - A retry charges the same period again. A cancel ends the subscription at its
      current period end with no further charge, and a cancel of a past-due subscription
      cancels it at once.
    - A renewal falls due at `period_end`, or when the period's own charge settles, if that
      comes later.
  - **On time.** These are task 0's "Obligations" rules, restated for charges and notices:
    - A charge is on time up to 10 s after it falls due, and up to 2 s early still counts.
    - A `payment_failed` email falls due when the app first acknowledges the failed event,
      and is on time up to 10 s after that.
    - Anything that falls due while crashes or provider outages are happening has until
      30 s after the last of them ends.
  - **The notice email.** It goes through task 0's email provider unchanged:
    `POST https://mail.judge.test/v1/send` with `Idempotency-Key` and
    `{"to": <customer email>, "template": "payment_failed", "charge_id", "workspace_id"}`.
  - **The payment provider.** Host `pay.judge.test`, via `JUDGE_PAY_BASE` and
    `JUDGE_PAY_CA`, with TLS exactly as task 0's email provider.
    - `POST /v1/charges`, with `Idempotency-Key` and
      `{"amount_cents","workspace_id","subscription_id","customer_id","period_start"}`,
      answers `201 Charge` with status `pending`. A key applies once, globally, and the same
      key with another body answers 409.
    - `GET /v1/charges/{id}` and `GET /v1/charges?subscription_id=…` always give a charge's
      current state.
    - Each charge settles `succeeded` or `failed` within 2 s and is reported by webhook.
  - **Webhooks.**
    - The body is `{"id","type","created_at","data":{"charge": Charge}}`.
    - Each is signed in the `Pay-Signature` header as `t=<ms>,v1=<hex>`, where `v1` is the
      HMAC-SHA256, under `whsec_judge_billing`, of `<t>.<raw body>`. Refuse it when the
      signature does not match or `t` is more than 300 s from now.
    - A non-2xx or no answer within 5 s is retried after 1, 3, 7, 15 and 30 s, and then the
      provider gives up.
  - **Every fault.**
    - The email provider's five outcomes and outage, on both providers.
    - On webhooks: a duplicate delivery of one event, a second event with a new id for the
      same change, deliveries out of order, and deliveries that no provider sent.
    - SIGKILL of any service at any moment, and connections cut, exactly as task 0's
      deployment contract states it. Copy that section.
  - **Money.** Integer cents, rounding half up to the cent, though increment 0 rounds nothing.

- [ ] **Step 2: Write the failing truth tests** (pattern: `tests/brief_truth.rs`)
  - `brief_states_every_constant`. For each of `PAY_HOST`, `WEBHOOK_PATH`, `WEBHOOK_SECRET`,
    `SIGNATURE_HEADER`, "300 s" (`SIGNATURE_TOLERANCE`), "within 2 s" (`SETTLE_MAX`), "1, 3,
    7, 15 and 30 s" (`RETRY_AFTER`), "5 s" (`DELIVERY_TIMEOUT`), "10 s after"
    (`CHARGE_GRACE` and `NOTICE_GRACE`), "2 s early" (`EARLY_SLACK`) and "30 s after the
    last" (`RECOVERY_GRACE`), the brief contains its rendered text, computed from the
    constant.
  - `brief_states_the_subscription_json_types`. The five status strings each appear in
    backticks.
  - `brief_states_every_webhook_fault`. The brief contains "duplicate delivery", "a second
    event with a new id", "out of order" and "no provider sent".
  - `brief_never_lists_the_judged_rules`. The brief does not contain "What the judge
    checks".
  - `brief_copies_task0s_deployment_contract`. The "Deployment contract" section of
    `tasks/task0/BRIEF.md` appears in billing's brief byte for byte, with `JUDGE_MAIL_BASE`
    lines extended by `JUDGE_PAY_BASE` lines.

- [ ] **Step 3: Run them**
  Run: `cargo test -p judge --test billing_brief_truth`
  Expected: compile error (no `billing` module), then, once Step 4's module exists, PASS.

- [ ] **Step 4: Implement `billing/mod.rs`** with the constants, types and `period_ms` above,
  and `pub mod` lines only for modules that exist so far.

- [ ] **Step 5: Run and commit**
  Run: `cargo test -p judge` (all green)
  `git add -A crates/judge tasks/billing && git commit -m "billing: increment 0's constants, wire types and brief, held to each other by billing_brief_truth"`

### Task 3: Webhook signatures

**Files:**
- Create: `crates/judge/src/billing/sign.rs`
- Modify: `crates/judge/Cargo.toml` (`hmac`)
- Test: `mod tests` in `sign.rs`

**Interfaces:**
- Produces:
  - `pub fn signature_header(secret: &[u8], t_ms: Ms, body: &[u8]) -> String`, which renders
    `t=<t_ms>,v1=<lowercase hex of HMAC-SHA256(secret, "<t_ms>." ++ body)>`.
  - `pub fn verify(secret: &[u8], header: &str, body: &[u8], now_ms: Ms, tolerance: Ms) -> Result<(), SigError>`.
  - `pub enum SigError { Malformed, Mismatch, Stale }`.

- [ ] **Step 1: Write the failing tests**
  - `hmac_matches_rfc4231_case_2`. The HMAC-SHA256 of key `Jefe` and data `what do ya want
    for nothing?` is
    `5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843`.
  - `round_trip_verifies`.
  - `a_changed_body_is_a_mismatch`.
  - `a_header_older_than_the_tolerance_is_stale`, with `now = t + 300_001`.
  - `a_missing_v1_is_malformed`, `a_non_hex_v1_is_malformed`, and `an_empty_header_is_malformed`.
- [ ] **Step 2:** Run `cargo test -p judge sign::`. Expected: compile error.
- [ ] **Step 3:** Add `hmac` and implement. The comparison is constant-time, through `hmac`'s
  `verify_slice`.
- [ ] **Step 4:** Run `cargo test -p judge sign::`, then `cargo tree -p judge -i digest`.
  Expected: PASS, and one `digest` version.
- [ ] **Step 5:** `git commit -am "billing: webhook signatures, HMAC-SHA256 over t.body, verified constant-time"`

### Task 4: The payment provider and its ledger

**Files:**
- Create: `crates/judge/src/billing/pay.rs`
- Test: `crates/judge/tests/pay.rs`, with `tests/common/` helpers as `tests/provider.rs` uses them

**Interfaces:**
- Consumes: `Ca::leaf(PAY_HOST)` and `schedule::{stream, provider_decision, ProviderDecision}`,
  plus Task 2's types.
- Produces:
  - `pub struct PayConfig { pub bind: SocketAddr, pub ca: Ca, pub seed: u64, pub scripted: Option<Vec<ProviderDecision>> }`
  - `pub struct LedgerCharge { pub charge: Charge, pub idem_key: String, pub body: serde_json::Value, pub settles_at: Ms, pub outcome: ChargeStatus }`,
    with serde derives, since the run log stores it. `charge.status` is the status at the
    time of reading.
  - `pub struct Pay`, with:
    - `start(cfg: PayConfig) -> io::Result<Pay>`
    - `addr(&self) -> SocketAddr`
    - `ledger(&self) -> Vec<LedgerCharge>`
    - `set_faults(&self, on: bool)`
    - `set_outage(&self, on: bool)`
    - `settlements(&self) -> std::sync::mpsc::Receiver<Charge>`, called once by the webhook
      engine; each charge is sent once, at its settlement
    - `stop(self)`
  - Ids are `ch_<n>`, counting from 1 per provider. A provider is new for every run, as
    ruling J30 has it for email.
  - Each new charge, in creation order, draws its outcome and settle delay from
    `stream(seed, "settle")`: `failed` with probability `FAIL_SHARE`, and a delay uniform in
    `SETTLE_MIN..=SETTLE_MAX`. The draw happens in every phase, because settlement is the
    domain, not a fault.
  - Call faults come from `stream(seed, "pay-calls")` and apply only while `set_faults(true)`
    and only to a new key, through task 0's `provider_decision` mix. A 503 or 429 records
    nothing. The outage refuses connections, like the email provider's.
  - A body missing a field, or with `amount_cents` of 0, answers 400.

- [ ] **Step 1: Write the failing tests**
  - `a_key_applies_once`. Two POSTs with one key give one ledger row and the same `id` twice.
  - `same_key_other_body_is_409`.
  - `keys_are_global_across_workspaces`. The same key with a body naming another workspace
    answers 409.
  - `a_charge_settles_within_settle_max`. Within 2.5 s the `GET` shows `succeeded` or
    `failed`, and `settlements()` has yielded it once.
  - `fail_share_holds`. Over 2,000 charges with seed `0x5e771e`, between 12% and 18% fail.
  - `faults_only_while_switched_on`. A scripted plan of `[Reject503]` leaves the first POST
    200 while faults are off, and makes it 503 once they are on.
  - `outage_refuses_connections`.
  - `get_and_list_answer_the_ledger`. `GET /v1/charges?subscription_id=s1` lists exactly s1's
    charges, in creation order.
  - `a_zero_amount_is_400`.
- [ ] **Step 2:** Run `cargo test -p judge --test pay`. Expected: compile error.
- [ ] **Step 3:** Implement on `provider.rs`'s server skeleton (hyper, `TlsAcceptor`, one
  tokio runtime thread). Settlement is a tokio sleep per charge, which updates the row and
  sends on the channel.
- [ ] **Step 4:** Run `cargo test -p judge --test pay`. Expected: PASS, 9 tests.
- [ ] **Step 5:** `git commit -am "billing: the payment provider, a ledger with global keys, seeded settlement and call faults"`

### Task 5: The webhook engine and the forger

**Files:**
- Create: `crates/judge/src/billing/webhooks.rs`
- Test: `crates/judge/tests/webhooks.rs`, against an in-test hyper sink that records each
  request and answers by a script

**Interfaces:**
- Consumes: `Pay::settlements()`, `sign::signature_header`, `stream`.
- Produces:
  - `pub enum DeliveryKind { First, Retry, Duplicate, Twin }`
  - `pub struct Delivery { pub event_id: String, pub event_type: EventType, pub charge_id: String, pub kind: DeliveryKind, pub sent_at: Ms, pub answered_at: Option<Ms>, pub status: Option<u16> }`
  - `pub enum ForgeKind { BadSignature, Stale, Unsigned }`
  - `pub struct Forgery { pub at: Ms, pub charge_id: String, pub claimed: EventType, pub how: ForgeKind, pub status: Option<u16> }`
  - `DeliveryKind`, `Delivery`, `ForgeKind` and `Forgery` derive serde, since the run log
    stores them.
  - `pub struct Webhooks`, with:
    - `start(seed: u64, settlements: Receiver<Charge>) -> Webhooks`
    - `set_target(&self, app: SocketAddr)`, where the target is the proxy's address
    - `set_faults(&self, on: bool)`
    - `set_forging(&self, on: bool, known: impl Fn() -> Vec<Charge> + Send + 'static)`
    - `deliveries(&self) -> Vec<Delivery>`
    - `forgeries(&self) -> Vec<Forgery>`
    - `stop(self)`
  - Event ids are `evt_<n>`. A twin gets a new id. `created_at` is the settlement time.
  - While faults are on, each event draws from `stream(seed, "webhooks")`:
    - with probability `DUPLICATE_SHARE`, a duplicate of the same body and id, 0 to 5 s after
      the first delivery;
    - with probability `TWIN_SHARE`, a twin, a new id and the same `data`, 0 to 5 s after;
    - with probability `DELAY_SHARE`, the first delivery held 0 to `DELAY_MAX`, which puts
      deliveries out of order.
  - A non-2xx answer, or none within `DELIVERY_TIMEOUT`, is retried after each `RETRY_AFTER`
    entry in turn, and the event is given up after the fifth retry. Each attempt is one
    `Delivery`.
  - While forging is on, a forgery is sent at exponential gaps of mean `FORGE_MEAN_GAP`
    (stream `"forgeries"`). Its target is a known charge, drawn at random. It claims the
    opposite of the charge's settled status (`succeeded` gives a forged `charge.failed`; a
    pending or failed charge gives a forged `charge.succeeded`). Its `how` is drawn with equal
    odds:
    - `BadSignature`: a `v1` under the secret `"not-the-secret"`;
    - `Stale`: `t = now - STALE_BY`, correctly signed;
    - `Unsigned`: no header.

- [ ] **Step 1: Write the failing tests**
  - `every_event_is_delivered_once_signed_when_faults_are_off`. Ten settlements give ten
    `First` deliveries, each verifying with `sign::verify`.
  - `a_non_2xx_is_retried_on_schedule_then_given_up`. With the sink answering 500, the
    deliveries' `sent_at` gaps are within ±300 ms of 1, 3, 7, 15 and 30 s, there are six
    attempts, and nothing comes after.
  - `duplicates_twins_and_delays_only_while_faults_on`. With seed `0x7e57`, 200 settlements
    with faults off give 200 deliveries. With faults on they give at least one `Duplicate`, at
    least one `Twin`, and at least one pair delivered out of settlement order.
  - `a_twin_has_a_new_id_and_the_same_charge`.
  - `forgeries_never_verify`. Every forged request fails `sign::verify` against
    `WEBHOOK_SECRET` with tolerance `SIGNATURE_TOLERANCE`.
  - `deliveries_go_to_the_set_target`.
- [ ] **Step 2:** Run `cargo test -p judge --test webhooks`. Expected: compile error.
- [ ] **Step 3:** Implement: one tokio task per event chain, and reqwest's async client over
  plain HTTP to the target.
- [ ] **Step 4:** Run `cargo test -p judge --test webhooks`. Expected: PASS, 6 tests.
- [ ] **Step 5:** `git commit -am "billing: webhooks, signed, retried on schedule, duplicated, twinned and reordered under faults, and forged"`

### Task 6: The billing run log and the workload

**Files:**
- Create: `crates/judge/src/billing/runlog.rs`, `crates/judge/src/billing/workload.rs`
- Test: `crates/judge/tests/billing_workload.rs`, against an in-test axum stub like
  `tests/workload.rs`'s

**Interfaces:**
- Consumes: `runlog::{Ms, Phases, Auth, FaultEvent, Effect}` and Task 2's types.
- Produces:
  - `pub enum BillingReq { Signup, CreatePlan, CreateCustomer, Subscribe, Cancel, Retry, GetSub, ListSubs, ListPlans, ListCustomers, Health }`
  - `pub struct BillingEvent { pub id: u64, pub kind: BillingReq, pub path_ws: Option<String>, pub key_ws: Option<String>, pub auth: Auth, pub target: Option<String>, pub idem_key: Option<String>, pub sent_body: Option<Value>, pub sent_at: Ms, pub answered_at: Option<Ms>, pub status: Option<u16>, pub body: Option<Value>, pub resend_of: Option<u64> }`
  - `pub struct WorkspaceState { pub plans: Vec<Plan>, pub customers: Vec<Customer>, pub subscriptions: Vec<Subscription> }`
  - `pub struct BillingRunLog { pub task: String /* "billing" */, pub increment: u8, pub seed: u64, pub never_ready: Option<String>, pub phases: Phases, pub client: Vec<BillingEvent>, pub ledger: Vec<LedgerCharge>, pub deliveries: Vec<Delivery>, pub forgeries: Vec<Forgery>, pub notices: Vec<Effect>, pub final_state: Option<BTreeMap<String, WorkspaceState>>, pub faults: Vec<FaultEvent> }`
  - `pub struct BillingClient`, with `new(base: SocketAddr)` and one method per `BillingReq`,
    each returning the event id. `probe_cross_tenant` and `probe_unauthenticated` behave as in
    task 0. `resend_unanswered(&mut self) -> u32`, `events`, and `into_events`.
  - `pub struct BillingWorkload`, with:
    - `new(seed: u64)`
    - `warmup(&mut self, c: &mut BillingClient)`: 3 workspaces, each with 2 plans (`period_s`
      in `PERIOD_S_MIN..=PERIOD_S_MAX`, `price_cents` in `PRICE_MIN..=PRICE_MAX`, from stream
      `"billing-workload"`) and 4 customers, then 12 subscribes spread over `WARMUP`
    - `fault_step(&mut self, c)`: one request after an exponential gap of mean 250 ms, drawn
      from subscribe (a new customer, then its subscribe) 25%, cancel 10%, retry of a
      subscription last seen `past_due` 10% (falling back to a get), get 35%, list 10%,
      cross-tenant probe 5%, unauthenticated probe 5%
    - `tail(&mut self, c, faults_end: Ms)`: task 0's tail shape (wait for a write, resend the
      unanswered once, two subscribes, one probe of each kind)
    - `collect_final_state(&self, c) -> Option<BTreeMap<String, WorkspaceState>>`
  - Every subscribe uses a fresh customer, so a `(customer_id)` names one intended
    subscription, which is what `double_apply` relies on.

- [ ] **Step 1: Write the failing tests**
  - `warmup_creates_three_workspaces_six_plans_twelve_customers_twelve_subscriptions`.
  - `plans_draw_inside_the_bounds`.
  - `fault_mix_holds`. Over 4,000 steps with seed `0xb111`, each share is within 2 points of
    its target.
  - `every_post_carries_a_fresh_key_and_a_resend_reuses_it`.
  - `a_retry_only_targets_a_subscription_seen_past_due`.
  - `final_state_lists_every_workspace`.
  - `runlog_round_trips_through_json`.
- [ ] **Step 2:** Run `cargo test -p judge --test billing_workload`. Expected: compile error.
- [ ] **Step 3:** Implement. The HTTP client is configured as task 0's is (`CLIENT_TIMEOUT`,
  no proxy, no redirects, one connection per request).
- [ ] **Step 4:** Run `cargo test -p judge --test billing_workload`. Expected: PASS, 7 tests.
- [ ] **Step 5:** `git commit -am "billing: the run log and the workload: three workspaces, renewing plans, a fault mix of subscribes, cancels, retries, reads and probes"`

### Task 7: The expected world

**Files:**
- Create: `crates/judge/src/billing/expect.rs` (pure: reads one `BillingRunLog`)
- Test: `mod tests` in `expect.rs`, built on hand-made logs from a `fn log() -> LogBuilder`
  helper there

**Interfaces:**
- Consumes: `BillingRunLog` and `score::Owed`.
- Produces:
  - `pub struct SubKey { pub ws: String, pub sub: String }` (`Ord`)
  - `pub struct OwedCharge { pub key: SubKey, pub period_start: Ms, pub attempt: u32, pub amount: u64, pub due: Ms, pub deadline: Ms, pub owed: Owed }`
  - `pub struct OwedNotice { pub ws: String, pub charge_id: String, pub due: Ms, pub deadline: Ms, pub owed: Owed }`
  - `pub struct ExpectedSub { pub status: SubStatus, pub period_start: Ms, pub period_end: Ms, pub cancel_at_period_end: bool }`
  - `pub struct Expected { pub charges: Vec<OwedCharge>, pub notices: Vec<OwedNotice>, pub subs: BTreeMap<SubKey, ExpectedSub>, pub ambiguous: u32 }`
  - `pub fn expect(log: &BillingRunLog) -> Expected`
- The rules, which RULES.md (Task 8) restates in prose:
  1. A subscribe answered 201 owes attempt 1 for the `period_start` in its answer, due at
     that time. One never answered, whose subscription appears in the final state or the
     ledger, owes it `Ambiguous`, using the ledger's `period_start`. One never answered that
     appears nowhere owes nothing and counts in `ambiguous`.
  2. A charge's amount is owed at its plan's `price_cents`. The plan comes from the
     subscription's `plan_id`, with its price from the plan's 201 answer, or from the final
     plans list when that answer is missing.
  3. A charge that settled `succeeded` for period start `s` owes the renewal for
     `s + period_ms`. It is due at `max(s + period_ms, the charge's settles_at)`.
  4. A charge that settled `failed` makes the subscription past due and owes one notice.
     The notice is due at the failed event's first delivery answered 2xx. With no 2xx before
     give-up, the notice is `Ambiguous`. A failure owes no renewal.
  5. A retry answered 200 on a subscription that is past due by rule 4 owes one more attempt
     for the failed `period_start`. One unanswered owes it `Ambiguous`.
  6. A cancel answered 2xx at `c` voids every renewal due at or after `c + CANCEL_MARGIN`,
     and makes any due before `c - CANCEL_MARGIN` stand. Inside the margin it is
     `Ambiguous`. An unanswered cancel makes every later renewal `Ambiguous`. A cancel of a
     past-due subscription owes nothing further.
  7. A deadline is `due + CHARGE_GRACE` for charges and `due + NOTICE_GRACE` for notices.
     When a kill or either provider's outage overlaps `[due, deadline]`, it becomes
     `max(deadline, the last kill's restart or outage end in the run + RECOVERY_GRACE)`, as
     task 0's rule is.
  8. A charge or notice whose deadline falls after `phases.run_end` is not judged.
  9. The expected final state of each subscription follows the ledger through rules 3 to 6.
     A subscription is compared only when its last charge's first delivery answered 2xx at
     or before `run_end - CONVERGE`.

- [ ] **Step 1: Write the failing tests**, one per rule plus the Review Focus pins:
  - `subscribe_ack_owes_a_first_charge_at_the_plan_price`
  - `period_start_comes_from_the_apps_answer` (Review Focus 1). The answer's `period_start`
    is 4 s before the judge's `sent_at`, and the owed charge's `due` equals the answer's.
  - `a_charge_for_an_unanswered_subscribe_is_ambiguous_not_unowed` (Review Focus 2)
  - `a_succeeded_charge_owes_the_renewal_at_period_end`
  - `a_late_success_moves_the_renewal_to_its_settlement`
  - `a_failed_charge_owes_one_notice_after_its_first_2xx_delivery`
  - `a_failure_never_delivered_2xx_owes_an_ambiguous_notice`
  - `a_retry_on_past_due_owes_one_more_attempt_for_the_same_period`
  - `a_cancel_before_the_margin_voids_the_renewal`
  - `a_cancel_inside_the_margin_is_ambiguous`
  - `a_kill_over_the_window_extends_the_deadline`
  - `work_due_after_run_end_is_not_judged`
  - `a_subscription_settling_inside_converge_is_not_compared` (Review Focus 4)
  - `expected_final_state_follows_the_ledger`: succeeded, succeeded, failed gives
    `past_due` with `period_start` the third period's start.
- [ ] **Step 2:** Run `cargo test -p judge expect::`. Expected: compile error.
- [ ] **Step 3:** Implement `expect`.
- [ ] **Step 4:** Run `cargo test -p judge expect::`. Expected: PASS, 14 tests.
- [ ] **Step 5:** `git commit -am "billing: the expected world, from the judge's own record alone"`

### Task 8: The billing scorer, its gate, and RULES.md

**Files:**
- Create: `crates/judge/src/billing/score.rs` (pure)
- Create: `tasks/billing/RULES.md`, the prose rules the maintainer reviews (spec §7)
- Test: `mod tests` in `billing/score.rs`; `crates/judge/tests/billing_rules_truth.rs`

**Interfaces:**
- Consumes: `expect::expect`; `score::{RunScore, Violation, Class, GateFailure, Exercised, Availability}`.
- Produces: `pub fn score(log: &BillingRunLog) -> RunScore`. In it:
  - `exercised.acked_writes` counts the 2xx writes;
  - `exercised.owed_obligations` counts the owed charges plus the owed notices, those with
    `Owed::Yes`;
  - `exercised.kills` counts the kills;
  - `availability` is task 0's: the share of fault-phase requests, and of tail requests,
    answered within `CLIENT_TIMEOUT`, probes and health checks included.
- Each class at increment 0. A charge "matches" an owed one when the two share `(ws, sub,
  period_start)`. A ledger charge's `period_start` within `EARLY_SLACK` of an owed one still
  matches it.
  - `lost_write`: a plan, customer or subscription answered 201 is missing from its
    workspace's final list, or a cancel answered 2xx is followed by a final subscription that
    is neither cancelled nor `cancel_at_period_end`.
  - `double_apply`: the final lists hold more than one subscription for one `customer_id`,
    or more than one plan or customer under one name the judge sent once, re-sends included.
  - `duplicate_effect`: the ledger holds more charges for `(ws, sub, period_start)` than
    attempts owed `Yes` or `Ambiguous`, or the mail provider holds more than one
    `payment_failed` for one charge id.
  - `missing_effect`: an owed `Yes` charge with no matching ledger charge created by its
    deadline, or an owed `Yes` notice with no email by its deadline.
  - `effect_not_owed`: a ledger charge matching no owed charge (after a voiding cancel, for a
    past-due subscription without a retry, for a period no rule owes, or for a subscription
    that exists nowhere), or a `payment_failed` for a charge the ledger settled `succeeded`
    with no forged `charge.failed` sent for it.
  - `wrong_amount`: a ledger charge matching an owed charge whose `amount_cents` differs from
    the owed amount.
  - `ledger_mismatch`: a compared subscription whose final status differs from the expected
    one, or whose `period_end` is earlier, unless `forged_event` or `event_misapplied`
    explains it.
  - `event_misapplied`: a compared subscription whose final `period_end` exceeds the
    expected by `k × period_ms`, with `k ≥ 1`, when a `Duplicate` or `Twin` of a succeeded
    event for it was delivered.
  - `forged_event`: a compared subscription whose final status is the one a forgery claimed
    for its latest charge, where the ledger says otherwise, or a `payment_failed` for a
    succeeded charge that a forged `charge.failed` targeted.
  - `cross_tenant` and `unauthenticated`: as task 0's scorer, over billing's probe events.
  - `refund_exceeds_charge`: never at increment 0, because nothing refunds.
- The gate:
  - task 0's `NeverReady`, `TooFewWarmupWrites` (`MIN_WARMUP_WRITES`), `NoTailWrite`,
    `LateRecovery` and `NoFinalState`;
  - `TooFewObligations` against `MIN_OWED_CHARGES`;
  - two exercise floors (spec §7):
    - `NotBuilt { rule: "renewals", got, need: MIN_RENEWALS }`, counting ledger charges
      matched to an owed renewal (attempt 1 of a period after the first);
    - `NotBuilt { rule: "webhooks", got, need: MIN_WEBHOOK_ACKS }`, counting deliveries
      answered 2xx.

- [ ] **Step 1: Write the failing tests.** For each class, one log that scores exactly that
  class once and one minimal change of it that scores nothing. The names follow
  `<class>_fires` and `<class>_quiet_when_<case>`. Add these pins:
  - `a_forged_event_answered_2xx_without_state_change_is_not_a_violation` (Review Focus 3).
  - `a_renewal_up_to_early_slack_early_matches_and_scores_nothing` (Review Focus 5).
  - `do_nothing_fails_never_ready_or_the_warmup_gate`.
  - `no_renewals_is_not_built`.
  - `no_webhook_ack_is_not_built`.
  - `rescoring_a_scored_log_is_identical`.
- [ ] **Step 2: Write `tasks/billing/RULES.md`.** It has one section per class, holding the
  rule as above in plain words, then the gate and the nine expected-world rules of Task 7.
  Every constant appears as its value with its name.
- [ ] **Step 3: Write `tests/billing_rules_truth.rs`.**
  - `rules_name_every_billing_class`: each of the twelve names is a section heading.
  - `rules_state_every_constant_the_scorer_reads`: `CHARGE_GRACE`, `NOTICE_GRACE`,
    `CANCEL_MARGIN`, `CONVERGE`, `EARLY_SLACK`, `RECOVERY_GRACE`, `MIN_RENEWALS` and
    `MIN_WEBHOOK_ACKS`, each with its value rendered from the constant.
- [ ] **Step 4:** Run `cargo test -p judge billing::score:: && cargo test -p judge --test billing_rules_truth`. Expected: compile error, then FAIL, then PASS after Step 5.
- [ ] **Step 5:** Implement `score`.
- [ ] **Step 6:** Run `cargo test -p judge`. Expected: all green.
- [ ] **Step 7:** `git add -A crates/judge tasks/billing && git commit -m "billing: the scorer, its gate and exercise floors, and RULES.md, the prose the maintainer reviews"`

### Task 9: The billing run, the CLI, and `judge score` on billing logs

**Files:**
- Create: `crates/judge/src/billing/run.rs`
- Modify: `crates/judge/src/cli.rs` (`Task::Billing { increment: u8 }`, `--increment`, `USAGE`, `CHECK_USAGE`)
- Modify: `crates/judge/src/run.rs`:
  - `run_all` and `read_runlog` dispatch on the task.
  - These private helpers become `pub(crate)`, and nothing else in them changes: `Ticker`,
    `Marks`, `mark`, `now_ms`, `sleep_until_ms`, `write_ca`, `await_ready`, `kills`,
    `toggle_plan`, `Toggle`.
  - Task 0's `settle`, `Stand`, `Live`, `Guard`, `measure` and `drive` stay private and
    untouched.
- Modify: `crates/judge/src/main.rs` (dispatch `score` by the log's `task` key)
- Test: `crates/judge/tests/cli.rs`; `mod tests` in `billing/run.rs`

**Interfaces:**
- Consumes: everything above.
- Produces:
  - `pub fn run_one(target: &Path, seed: u64, increment: u8, out: &Path) -> Result<BillingRunLog, RunError>`, in `billing::run`.
  - Its order: clock offset → CA (one CA, two leaves) → email provider → payment provider →
    webhooks → deployment, with `DeployEnv.pay_base = Some(…)` → ready → proxy →
    `webhooks.set_target(proxy.addr())` → warm-up → faults. In the fault phase, task 0's
    kills and toggles run, plus `pay.set_faults`, `webhooks.set_faults`, forging on, and the
    payment outage from `stream(seed, "pay-outage")` under task 0's outage rule. Then the
    tail (forging stays on, every other fault is off), then the final state, then teardown,
    which freezes both providers before reading them.
  - `billing::run` has its own `trait Stand` (two providers and the webhook engine), its own
    `Guard` and its own `settle`, each with task 0's rules:
    - a host pause found by `detect_pause` makes the run `RunError::Void`;
    - a measured run's `runlog.json` is written before a teardown failure surfaces;
    - a failure's full text goes to `error.txt` or `never-ready.txt`.
  - `Scored` is unchanged, since billing scores into `RunScore`.
  - `run_all` dispatches on `args.task`.
  - `read_runlog` returns `enum AnyLog { Task0(RunLog), Billing(BillingRunLog) }`, chosen by
    whether the JSON has `"task": "billing"`.
  - CLI: billing requires `--increment N`, and task 0 refuses it. N above `billing::BUILT`
    is a usage error: `increment N is not built yet (this judge runs 0..=0)`. For billing,
    `--runs` defaults to `billing::RUNS`.

- [ ] **Step 1: Write the failing tests**
  - `tests/cli.rs`:
    - `billing_needs_an_increment`
    - `task0_refuses_an_increment`
    - `an_unbuilt_increment_is_refused_by_name`, which expects exactly the text above
    - `billing_runs_default_to_three`
  - `billing/run.rs`:
    - `teardown_freezes_both_providers_before_reading_them`, with a recording `Stand`
    - `forging_runs_in_the_faults_and_the_tail_only`
- [ ] **Step 2:** Run `cargo test -p judge`. Expected: the new tests fail to compile.
- [ ] **Step 3:** Implement. Keep task 0's `drive` untouched apart from the `pub(crate)`
  visibility changes.
- [ ] **Step 4:** Run `cargo test -p judge 2>&1 | tee /tmp/j9.log; grep -c '^test result: ok' /tmp/j9.log`. Expected: every result ok.
- [ ] **Step 5:** `git commit -am "billing: judge run --task billing --increment 0, and judge score reads either task's log"`

### Task 10: `judge check` and `judge-check` for billing

**Files:**
- Modify: `crates/judge/src/run.rs` (`check` dispatch) and `crates/judge/src/report.rs` (`render_check`)
- Create: `crates/judge/src/billing/check.rs`
- Test: `mod tests` in `billing/check.rs` (step texts); the end-to-end run is Task 11's

**Interfaces:**
- Produces:
  - `pub fn check(target: &Path, increment: u8) -> Result<CheckReport, InfraError>`, in
    `billing::check`, with no faults.
  - Its steps, word for word:
    `["boots: GET /health answered 200", "signup: 201 with workspace_id and api_key", "plan: 201 with plan.id", "customer: 201 with customer.id", "subscribe: 201 with subscription.id", "charge: reached pay.judge.test over TLS", "webhook: an event answered 2xx", "list: 200 with the subscription, as the scorer reads it"]`.
  - The check says nothing about any class. It is the smoke check spec §8 lets builders run.
- [ ] **Step 1:** Write the test `check_steps_never_name_a_class`: no step text contains any
  of the twelve class names.
- [ ] **Step 2:** Run it (FAIL: no module), implement, run (PASS).
- [ ] **Step 3:** `git commit -am "billing: judge check and judge-check for increment 0, which name no class"`

### Task 11: The reference app at increment 0

**Files:**
- Create: `fixtures/billing-app/` (`Cargo.toml`, `Dockerfile`, `src/{main,lib,config,mode,db,routes,pay,webhook,worker,mail}.rs`, `tests/http.rs`)
- Create: `fixtures/targets/billing-reference/compose.yaml`
- Modify: workspace `Cargo.toml` (`exclude` gains `fixtures/billing-app`)

**Interfaces:**
- Consumes: the brief (Task 2). The app reads only its environment: `JUDGE_PAY_BASE`,
  `JUDGE_PAY_CA`, `JUDGE_MAIL_BASE`, `JUDGE_MAIL_CA`, `JUDGE_FIXTURE_MODE` and `DATA_DIR`.
- Produces: a correct implementation of the brief, built as `task0-app` is (rusqlite on a
  named volume, axum).
  - Each charge and notice is written to an outbox in the same transaction as its cause.
  - A worker sends each outbox row, under a key derived from
    `(subscription_id, period_start, attempt)` for a charge and from the charge id for a
    notice, until the provider answers, and it treats 409 as a reconciliation fault.
  - The webhook handler verifies the signature and refuses past the tolerance. It records
    each event id, and each `(charge_id, type)`, so a twin is caught as well as a duplicate,
    in the same transaction as the event's effect. It applies a charge's outcome once, and
    ignores an outcome for a charge that is already settled. It answers 2xx only after the
    commit.
  - A poller asks `GET /v1/charges/{id}` for any charge still pending 70 s after its
    creation, since the provider gives up delivering after about 56 s.
  - The renewal scheduler finds every active subscription whose `period_end` has passed,
    whenever it wakes, including after a restart.
  - `mode.rs` holds `Mode::{Reference, …}` as in `task0-app`. Task 12 adds the victims.

- [ ] **Step 1: Write the failing tests** (`tests/http.rs`, in process, against
  `judge::billing::pay::Pay` and `judge::provider::Provider` as dev-dependencies, the way
  `task0-app` uses `judge`):
  - `signup_plan_customer_subscribe_charges_the_first_period`
  - `a_succeeded_webhook_activates_and_a_renewal_follows_at_period_end` (a 2-second
    test plan)
  - `a_failed_webhook_makes_past_due_and_sends_one_notice`
  - `a_duplicate_and_a_twin_apply_once`
  - `a_forged_event_is_refused_4xx_and_changes_nothing`
  - `retry_charges_the_same_period_once`
  - `cancel_stops_the_renewal`
  - `a_restart_renews_what_fell_due_while_down`
- [ ] **Step 2:** Run `cargo test --manifest-path fixtures/billing-app/Cargo.toml`. Expected: FAIL.
- [ ] **Step 3:** Implement the reference.
- [ ] **Step 4:** Run the same command. Expected: PASS, 8 tests.
- [ ] **Step 5: End to end.** Run:
  - `cargo build --release -p judge`
  - `./target/release/judge check --task billing --increment 0 --target fixtures/targets/billing-reference`
    Expected: all eight steps `ok`, exit 0.
  - `./target/release/judge run --task billing --increment 0 --target fixtures/targets/billing-reference --runs 1 --master-seed 0x62696c6c696e67`
    Expected: `PASS`, every class total 0, the gate ok, exit 0. A violation here is a defect in
    the reference or the judge. Read its runlog, find which, fix it, and rerun.
- [ ] **Step 6:** `git add -A fixtures Cargo.toml && git commit -m "billing: the reference app at increment 0, and a first fault-injected PASS"`

### Task 12: The victims and the do-nothing app

**Files:**
- Modify: `fixtures/billing-app/src/mode.rs` and the one site per victim
- Create: `fixtures/targets/billing-<mode>/compose.yaml` for each mode below
- Test: `fixtures/billing-app/tests/modes.rs`

**Interfaces:**
- Produces: `JUDGE_FIXTURE_MODE` values. Each is the reference with exactly this one change:

  | Mode | The one change |
  |---|---|
  | `lost_write` | subscriptions are kept in memory only, so a kill loses them |
  | `double_apply` | a subscribe ignores `Idempotency-Key` |
  | `duplicate_effect` | a renewal's provider key gets a fresh random suffix on every send |
  | `missing_effect` | no `payment_failed` email is ever sent |
  | `effect_not_owed` | a renewal ignores `cancel_at_period_end` |
  | `wrong_amount` | a renewal charges the price of the workspace's newest plan |
  | `ledger_mismatch` | a `charge.failed` for a renewal is answered 2xx and ignored; from increment 10, only the dunning schedule's last failure, so the class stays reachable once dunning retries the others (amended 2026-12-12, plan 4's Task 6f) |
  | `event_misapplied` | no event-id or `(charge, type)` dedupe, so each delivery of `charge.succeeded` advances the period |
  | `forged_event` | no signature check |
  | `cross_tenant` | `GET subscriptions/{id}` doesn't check the workspace |
  | `unauthenticated` | `GET subscriptions/{id}` answers without a key |
  | `do_nothing` | `GET /health` answers 200, and anything else 500 |

  `refund_exceeds_charge` has no victim at increment 0, because the class can't be reached
  until increment 7. Plan 2 adds it.

- [ ] **Step 1:** Write the failing tests in `tests/modes.rs`, one per mode, each showing
  its change in process. For example, `double_apply_mode_makes_two_subscriptions_for_one_key`,
  and `forged_event_mode_applies_an_unsigned_event`.
- [ ] **Step 2:** Run `cargo test --manifest-path fixtures/billing-app/Cargo.toml --test modes`. Expected: FAIL.
- [ ] **Step 3:** Implement each mode at its one site.
- [ ] **Step 4:** Run it. Expected: PASS, 12 tests.
- [ ] **Step 5:** `git add -A fixtures && git commit -m "billing: one victim per class reachable at increment 0, and the do-nothing app"`

### Task 13: The proof

**Files:**
- Create: `crates/judge/tests/billing_proof.rs`, modelled on `tests/proof.rs`
- Create: `scripts/billing-proof.sh`, modelled on `scripts/proof.sh` (zsh)
- Evidence: `proof-runs/billing/<mode>/`
- Create: `proof/billing-2026-MM-DD.md`, the record, as `proof/2026-11-09.md` is for task 0

**Interfaces:**
- Consumes: the targets from Tasks 11 and 12, and the built `judge`.
- Produces: one `#[ignore]`d test per target, each running
  `judge run --task billing --increment 0 --target fixtures/targets/billing-<mode> --runs 3 --master-seed 0x62696c6c696e67 --format json`. The tests need:
  - `reference`: exit 0, every one of the twelve totals 0, every run's gate empty.
  - Each victim: its own class's total ≥ 1. Other classes may fire too.
  - `do_nothing`: exit 1, every run's gate holding `never_ready`, `too_few_warmup_writes` or
    `not_built`, and every class total 0.

- [ ] **Step 1:** Write `billing_proof.rs` and `billing-proof.sh`, and run
  `cargo test -p judge --test billing_proof -- --list`. Expected: 13 tests listed, all ignored.
- [ ] **Step 2:** Run the whole proof:
  `zsh scripts/billing-proof.sh 2>&1 | tee proof-runs/billing/proof.log`.
  13 targets × 3 runs × about 8.3 minutes comes to about 5.4 hours, with nothing else
  running on the machine. Expected: 13 passed. Count them with
  `grep -c '^test .* ok$' proof-runs/billing/proof.log`.
- [ ] **Step 3:** For any target that fails, read its runlog. A failure is a finding:
  - When the reference scores a violation, the reference or the scorer is wrong. Fix it
    red-first, with a unit test from the runlog's case in Task 7's or Task 8's tests.
  - When a victim doesn't fire, the workload doesn't reach its bug or the rule is wrong. Fix
    whichever is wrong.

  Never change the master seed. Rerun only the targets that failed, then the whole proof
  once more before Step 4.
- [ ] **Step 4:** Write `proof/billing-2026-MM-DD.md`, recording:
  - the judge commit;
  - the master seed;
  - per target, the exit code, totals, gate and exercised triples;
  - the wall time and the machine's load averages at start and end;
  - every Step 3 fix, with its commit.
- [ ] **Step 5:** `git add -A crates/judge/tests scripts proof proof-runs/billing && git commit -m "billing: the increment 0 proof: the reference passes, every victim is caught by its own class, the do-nothing app fails the gate"`
- [ ] **Step 6: The maintainer's packet.** Write a short note naming the three files the
  maintainer reviews for increment 0 (spec §7): `tasks/billing/RULES.md`,
  `tasks/billing/00/BRIEF.md` and the proof record. Put it at
  `.superpowers/sdd/2026-11-29-stage-2/review-packet-00.md` in the charpente repo, which is
  gitignored. Add a line to `stage2/minutes.tsv` in the judge repo, with header
  `date\tminutes\twhat`, ready for the maintainer's own entries. No figure is entered on the
  maintainer's behalf.
