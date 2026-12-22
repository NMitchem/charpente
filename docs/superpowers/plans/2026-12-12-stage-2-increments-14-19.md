# The billing task at increment 14: task plan (15 to 19 moved to stage 4)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Amended 2026-12-20 with the maintainer:** stage 2 ends at increment 14 (the spec's §6). Tasks 0, 1, 2, 12 and 13 are this plan. Tasks 3 to 11 are kept below, under "Moved to stage 4", and are not run here. The task numbers stay, since the judge repo's rule-level plan uses them.

**Goal:** the judge's billing task scores a deployment at increment 14, reconciliation, which is stage 2's last. Stage 4 takes the other five rows:
- 15, an immediate cancel with a prorated refund;
- 16, a billing anchor;
- 17, a change of the provider's event format;
- 18, a per-customer spending cap;
- 19, an audit export.

Each increment gets its brief and change note, the judge's rules, a reference that follows them, and a planted bug that proves them. The whole set is proven at increment 14.

**Architecture:** plan 4's shape (`2026-12-07-stage-2-increments-10-13.md`), unchanged. Each increment is two tasks: the judge side, then the reference side with its live evidence and floor. The judge sides of increments 14 to 18 are each designed read-only and independently reviewed before any code, as plan 4's Task 6d was, because each carries ways to fail a correct app.

**Tech Stack:** the judge repo's pinned Rust toolchain and its reference fixture. No new dependency.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §6 row 14 (and, for the moved tasks, rows 15 to 19), read with §3, §5, §7, §12 and §16.

**Where the detail lives.** From increment 14 on, the rule-level plan is the judge repo's `stage2/plans/2026-12-12-increments-14-19.md` (the 2026-12-08 alignment audit, decision 5). It holds the rules, the briefs' content, the provider's behaviour, the checks' reading, the step mix, the floors, the planted bugs and the tests. This file names tasks only. The promise lines, traced to the spec's rows with every call made, are in the judge repo's working notes, and are reviewed before Task 1.

## Global Constraints

- **The wall (spec §3).** This file carries no rule text, no brief route, header or event name, no class arithmetic, and nothing a builder could use. The agents that write briefs and checks write none of charpente's docs. Plan 5 edits nothing in charpente but this file and, at its end, one LEDGER entry, which passes the brief-name scan before it is committed.
- **The maintainer's statement is the stage-2 spec** (plan 4's Global Constraints as replaced 2026-12-11).
  - These go to the maintainer before they happen: a change to the spec's text, anything that contradicts DECISIONS.md, a §13 cost line passed, the predictions, the tag, and anything pushed or published.
  - Everything under the spec (briefs, the judge's rules, floors, mechanism) is derived from the spec and the north star. It is independently reviewed, red before green, and listed in the increment-14 record.
- **The judge's earlier increments do not move.** Every task re-scores plan 4's saved logs, which must come out identical, and re-checks the earlier increments' workload digests.
- **Ambiguity is never a violation.** No set-aside is narrowed without a correct-app probe first.
- **No proof or long live run starts while a question to the maintainer is open.**
- **Commits** go in the judge repo, with plain messages, no trailer and no person's name. Nothing is pushed.

## Review Focus

The five failure modes most likely to bite are named in the judge repo's plan, each pinned to the task that owns it. They are left out here because each names a rule.

## Tasks

The order is fixed: Task 0, increment 14's judge task, its reference task, the floors, then the proof.

### Task 0: Preconditions and baselines

- **Goal:** start from a closed plan 4: Tasks 6d and 6e landed, and the proof at 13 and its record committed. This plan and the promise lines for 14 to 19 have had their independent review, its fixes are applied, and a re-review of the fixes approves them.
- **First step (2026-12-20):** bring the judge repo's rule-level plan to the amended spec. Its Tasks 12 and 13 move to increment 14, and its rules, tasks and step mix for 15 to 19 are marked as stage 4's. It is independently reviewed like any derived change.
- **The judge's last increment:** its code still names 19 as the billing task's last, in its rules and its command-line tests. That constant and those tests move to 14, red first, before the tag.
- **judge-check's unreadable-increment message:** it ends "if this repeats, stop and report it", and an agent with nobody to report to may end its session on that. It should say to go on building without `judge-check`. The change goes in beside the constant, because both need the images rebuilt (the harness's final review, M5).
- **The harness's last small fixes:** six Minors its closing re-review left open and the one change the real pilot asked for (2026-12-21), each red first and before the tag.
  1. A netcheck probe that never ran (`docker exec` exiting 126, `curl` killed) still reads as a hole, and a hole closes a build for good. The netcheck runs again first, and only a second hole closes the build.
  2. The Mac's free disk is read after a red acceptance has already given its space back. It is read before the acceptance box is torn down, and recorded.
  3. A signal does not end the netcheck that follows a red acceptance, though a comment says it does.
  4. A sleep first noticed inside a rate-limit wait is not credited to the agent.
  5. A listing of the box's home that was cut short is recorded as whole.
  6. The check of the rig before each increment tries each Docker read once, so one slow answer stops a healthy build (resumably).
  7. A session stopped at its budget loses its cost: Claude Code 2.1.353 writes no result line on TERM, and writes one, with the cost, within a second on INT. The harness sends INT first, then TERM, then KILL. A child that a script starts in the background begins with INT ignored, so the proof stops a real `claude` through `lib/session.sh` itself.
- **What a snapshot's three runs say about a floor:** the judge's batch report reads an increment as not built when two of its three runs fall under the same floor, since one run can miss a floor by chance. It lands before the tag, which freezes scoring.
- **Two sentences every brief gains:** the design review of increment 14 found two rules the judge has always scored and no brief said outright. Both are stated from increment 0 on, in their own commit, before increment 14's brief is written. No check, workload or floor moves.
- **Touches:** the judge repo's branch, and its working notes.
- **Evidence:** the re-score of plan 4's saved logs and the workload digests at 0 to 13, each taken twice and byte-identical.

### Task 1: Increment 14, reconciliation (the judge)

- **Goal:** the provider gains what row 14 names, and the judge holds the app's record to the provider's ledger after the stated time.
- **Touches:** the judge (the brief, its change note, the scoring rules, the provider, the scorer, `judge check`).
- **Order inside:** a read-only design with one correct-app probe per new sentence, then an independent review of it, then red-first tests and code.
- **Gates:** fmt, clippy, the judge's workspace tests and the fixture's tests, each counted by `test result: ok`; the identity re-score.

### Task 2: Increment 14 (the reference and its planted bug)

- **Goal:** the reference follows row 14, and one planted bug proves the check.
- **Touches:** the reference fixture and its tests, one new target.
- **First, a floor design,** read-only and independently reviewed, which can run beside Task 1. The floors at 13 were set from too few runs to be steady (plan 4's record). The design says how a floor is set so that a correct app rarely fails one over the stage's snapshots and a build that leaves a feature out still does. It moves no workload at increments 0 to 13.
- **Evidence:** 6 reference runs with no violation, and no gate failure but a floor one run may miss, and 1 run of the planted bug, caught. Then the increment's floor, set by the design's rule.

### Task 12: The floors

- **Evidence:** the reference at increment 14 × 9 runs, with no violation, three of them on seeds no floor has seen, and the new planted bug caught at 14. Task 2's 6 runs count toward the 9 if nothing they depend on has changed since.
- **Floors:** the floors in force keep their values (the floor design). The nine runs check them by counting: a floor one run misses is named in the record, and one two runs miss is diagnosed before the proof.

### Task 13: The proof at increment 14, and the record

- **Order inside:** pre-run every target once, then the final review and its one fix wave, then the proof, then the record.
- **Evidence:** the proof, 28 targets × 3 runs, about 11 hours (the 27 at increment 13 took 10 h 39 min). It passes when the reference is clean, every planted bug is caught at least once in its three runs, and the do-nothing app fails the gate.
- **The record:** the judge repo's `proof/billing-increment-14-<date>.md`, written as plan 4's. It lists every call made, every derived change with its review, the cases set aside, and what no promise judged.
- **Commits:** the judge repo's proof and record. In charpente, one LEDGER entry, which passes the brief-name scan. Nothing is pushed.

## Moved to stage 4 (2026-12-20)

None of these run in stage 2. Increments 18 and 19 build on 14, and 18 on 16 too, so stage 4 keeps their order. Increment 19's reference and its planted bug were the first half of Task 12, and they move with these.

### Task 3: Increment 15, an immediate cancel (the judge)

- **Goal:** row 15's option and its refunds, judged from the judge's own record.
- **Order inside:** design, independent review, then code, as Task 1.
- **Touches:** the judge (brief, change note, rules, workload, scorer, `judge check`).
- **Gates:** as Task 1, plus the workload digests at 0 to 14.

### Task 4: Increment 15 (the reference and its planted bug)

- **Evidence:** as Task 2. Also, the floor-read counts are compared with Task 2's runs, and a fall of more than a tenth is diagnosed before any floor is set.

### Task 5: Increment 16, a billing anchor (the judge)

- **Goal:** row 16's anchor and prorated first period.
- **Order inside:** design, independent review, then code, as Task 1. The design lists every place the judge derives a period's end, and the controller checks the list.
- **Touches:** the judge.
- **Gates:** as Task 1, plus the digests at 0 to 15.

### Task 6: Increment 16 (the reference and its planted bug)

- **Evidence:** as Task 4.

### Task 7: Increment 17, the provider's event format (the judge)

- **Goal:** row 17's transition, with both formats arriving during the stated window.
- **Order inside:** design, independent review, then code, as Task 1.
- **Touches:** the judge (brief, change note, rules, the webhook engine, the scorer, `judge check`).
- **Gates:** as Task 1, plus the digests at 0 to 16.

### Task 8: Increment 17 (the reference and its planted bug)

- **Evidence:** as Task 4. Also, the reference's availability in the tail is unchanged against Task 6's runs.

### Task 9: Increment 18, a spending cap (the judge)

- **Goal:** row 18's cap and flag, judged with every reading a correct app could produce admitted.
- **Order inside:** design, independent review, then code, as Task 1.
- **Touches:** the judge.
- **Gates:** as Task 1, plus the digests at 0 to 17.

### Task 10: Increment 18 (the reference and its two planted bugs)

- **Evidence:** as Task 4, with two planted bugs, each caught. Also, the share of charges the cap stops lies in the judge plan's stated band. When it does not, the workload's parameter moves after a diagnosis, in its own reviewed commit, before the tag.

### Task 11: Increment 19, an audit export (the judge)

- **Goal:** row 19's export, held to the provider's ledger.
- **Touches:** the judge.
- **Gates:** as Task 1, plus the digests at 0 to 18.
