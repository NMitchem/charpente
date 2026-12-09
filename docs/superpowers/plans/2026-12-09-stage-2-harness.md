# Stage 2's harness Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A rig that runs one stage-2 build, twenty increments of the billing task in one persistent box, with the spec's acceptance, budgets, resumes and snapshots. Both arms can run at once. A rehearsal with a fake agent proves it end to end before any model is spent.

**Architecture:** The rehearsal's `h2h/` rig carries over, in the judge repo (worktree `~/Documents/GitHub/judge-inc`):
- the box (`mkbox.sh`, `box.template`, `teardown.sh`), the proxy policy, `collect.sh` and `scrub.sh` are reused;
- `launch.sh`'s session loop moves into a sourced library that `launch.sh` and a new orchestrator, `stage2.sh`, both call;
- acceptance and snapshots are their own scripts, so the orchestrator stays a loop over increments.

**Tech Stack:** bash and jq on the macOS host, as the rig is now; Docker Desktop (arm64); perl only where a script needs a clock or `stat`, as `launch.sh` does; the `h2h-box` images.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §8 (the harness), §12 items 4-5 (harness and pilot), §13 (budgets and the wall clock). The maintainer's decision 5 of 2026-12-08 adds: "the harness runs the network self-test (no GitHub, no web) before every build session".

## Global Constraints

- Work in a new worktree, `~/Documents/GitHub/judge-h2h`, on branch `stage2-harness` cut from `increments-10-13` at `75135ee`. Plan 4 keeps `judge-inc`. Neither worktree's `target/` is shared (CARGO_TARGET_DIR unset).
- Scripts are bash with `set -euo pipefail`, in the existing scripts' style. The host has no `timeout`/`gtimeout`, so bound host-side waits with a perl alarm or a `SECONDS` loop, as `launch.sh` does. Inside a box, Debian's coreutils `timeout` exists.
- **Budgets** (spec §8): increment 0 is 8 hours (28800 s), and each later increment 3 hours (10800 s). An acceptance resume happens only if at least 30 minutes (1800 s) of the increment's budget remain, and at most twice per increment.
- **The harness's own acceptance runs do not count against the agent's budget.** A rate-limit wait stops the budget clock and is recorded.
- The charpente image adds `cargo-mutants` 27.1.0. Both images are rebuilt at the tag and their digests recorded.
- **The tag** is `prereg-stage2` (spec §12 item 7). A non-pilot build refuses a judge tree that differs from it, as `launch.sh` refuses one that differs from `prereg-rehearsal`.
- Two build boxes may run at once, **one per arm**, each with equal `--cpus` and `--memory` caps. Load averages are recorded at each session's start and end.
- **Prompts:** increment 0 is each arm's rehearsal prompt, adapted to the billing task. Later increments say: read `CHANGE.md` and `BRIEF.md`, change the service in `/work/app` to match, keep `check` honest.
  - Each prompt names its arm's acceptance: `check` exits 0 for the conventional arm; `check` exits 0 and `charpente verdict` is GREEN for charpente.
  - Both prompts say that once a change is accepted, the service is tested by checks the builder does not see.
  - The two prompts differ only in the stack and its acceptance tool.
- **The builder's smoke check** is `judge-check --task billing --increment N --target /work/app`. It already exists in `crates/judge/src/bin/judge-check.rs`.
- Commits: named paths only, no `Co-Authored-By` trailer, and no person's name (the controller's scrub grep runs on every staged diff). Nothing is pushed.

## Review Focus

1. **`/work/app` in a state the agent left odd:**
   - not a git repo, a detached HEAD, a broken `.git`, or uncommitted and untracked files.
   - Expected: the harness commits exactly what is on disk, or records an infrastructure failure. It never accepts or snapshots a different tree. (Task 5's tests.)
2. **An agent that changes its acceptance environment:**
   - a `charpente` binary of its own on the box's PATH;
   - `check` edited after the harness's commit;
   - a leftover `verdict.json`.

   Expected: acceptance runs the committed tree, with a `charpente` binary copied fresh from the host for that run. (Task 5.)
3. **A rate limit in an odd shape:**
   - its reset already past;
   - no `resetsAt`;
   - a rate limit during an acceptance resume.

   Expected: the clock stops only for a real wait, and every wait is recorded. (Task 2.)
4. **Two arms at once:** one arm's start, self-test, freeze or teardown must never touch the other arm's box, side-cars, network or volume. (Tasks 4 and 8.)
5. **A build interrupted midway** (the Mac restarts, Docker Desktop restarts, or the disk runs low):
   - Expected: `stage2.sh --continue` restarts the stopped box and carries on at the first increment with no snapshot. It never re-runs an increment that already has one. (Task 8.)

---

### Task 1: `launch.sh`'s session loop becomes a library, with the rehearsal's behaviour unchanged

**Files:**
- Create: `h2h/lib/session.sh`
- Modify: `h2h/launch.sh` (the loop from `start=$SECONDS` through the `end` event moves out)
- Test: `h2h/selftest-launch.sh` (unchanged; it is the oracle)

**Interfaces:**
- Produces: `session_run` (sourced, bash).
  - **Inputs, read from variables the caller sets:**
    - `run`, `events`, `prompt`, `resume_text`, `budget`, `waits` (an array of three), `claude_bin`, `agent_env` (an array) and `common` (an array);
    - `host_free_gb` (a function), `disk_low` and `disk_ev_secs`.
  - **Outputs, as variables set on return:**
    - `reason`: `finished`, `budget`, `disk_low`, `signal` or `gave_up_after_3_resumes`;
    - `session` (the last session id, or empty), `segment`, `resumes`, `u` (the utilization JSON) and `elapsed` (seconds).
  - It writes the `resume` and `end` events exactly as `launch.sh` writes them today.
  - Optional inputs, empty by default and read by Task 2 and Task 8:
    - `first_prompt_resume_id`: resume this session id instead of sending `prompt`;
    - `clock_stops_on_rate_limit`;
    - `stopped_secs`, set by the function.

- [ ] **Step 1: Run the oracle on the base and keep its output.** Run `bash h2h/selftest-launch.sh 2>&1 | tee /tmp/h2h-t1-base.log`. Expected: every case `ok`, and a summary line with 0 failures. Record the counts.
- [ ] **Step 2: Move the loop.** Move it, with `tick` and `util`, into `session_run` in `h2h/lib/session.sh`. `launch.sh` sources the file and calls `session_run` where the loop was, then writes nothing the loop did not write before. Keep the deny rules, `env -i` and the watchdog exactly.
- [ ] **Step 3: Run the oracle again.** `bash h2h/selftest-launch.sh 2>&1 | tee /tmp/h2h-t1-head.log`. Expected: the same case lines and the same summary as Step 1 (`diff` the two after stripping timings).
- [ ] **Step 4: Commit** `h2h/lib/session.sh` and `h2h/launch.sh`: `h2h: launch.sh's session loop is a sourced library, its behaviour unchanged (selftest-launch identical)`.

### Task 2: A rate limit stops the budget clock (stage 2 only)

**Files:**
- Modify: `h2h/lib/session.sh`
- Modify: `h2h/test/fake-claude` (a new `FAKE_MODE`)
- Create: `h2h/selftest-session.sh`

**Interfaces:**
- Consumes: Task 1's `session_run`.
- Produces: with `clock_stops_on_rate_limit=1`, a segment that ends in error (rc ≠ 0, or the result's `is_error` true) is a **rate-limit stop** when its last `rate_limit_event`'s `rate_limit_info.status` is not `"allowed"`.
  - The harness then waits until that event's `resetsAt` plus 60 s, and `deadline` moves later by the whole wait.
  - It writes `{event:"rate_limited", utc, segment, status, resets_at, wait_secs}`, adds the wait to `stopped_secs`, and resumes the session without spending one of the three infrastructure resumes.
  - A `resetsAt` that is absent or already past means a 60 s wait, still off the clock.
  - With the flag unset, behaviour is Task 1's, so the rehearsal keeps its rule.
- Note: the rehearsal's record shows only `"status":"allowed"`. The name of the limiting status was never observed, so the rule keys on "not allowed" rather than on one string.

- [ ] **Step 1: Write the failing test.** `selftest-session.sh` sources `lib/session.sh` with a fake claude in `FAKE_MODE=rate-limited`. That mode's first segment emits one `rate_limit_event` with `status` `"rejected"` and `resetsAt` = now + 5, then exits 1 with `is_error` true; later segments behave as `ok`.
  - Case A: `budget=8`, flag set. Expected: `reason` `finished`, one `rate_limited` event with `wait_secs` from 65 to 67, `stopped_secs` in the same range, and no `budget` stop, although the wait is longer than the budget.
  - Case B: the same with the flag unset. Expected: `reason` `budget`.
  - Case C: `resetsAt` in the past, flag set. Expected: `wait_secs` 60.
  - Case D: status `"allowed"` and exit 1, flag set. Expected: no `rate_limited` event, and the existing resume path (wait from `waits`).
- [ ] **Step 2: Run it and see it fail.** `bash h2h/selftest-session.sh`. Expected: cases A and C FAIL (no `rate_limited` event).
- [ ] **Step 3: Implement the rule in `session_run`.**
- [ ] **Step 4: Run both oracles.** `bash h2h/selftest-session.sh && bash h2h/selftest-launch.sh`. Expected: all ok, and selftest-launch identical to Task 1's Step 1.
- [ ] **Step 5: Commit** `h2h: under stage 2 a rate limit stops the budget clock until its reset, and the wait is recorded (spec §8)`.

### Task 3: The images: cargo-mutants in the charpente box, and a charpente binary the harness owns

**Files:**
- Modify: `h2h/box/Dockerfile` (the `charpente` stage)
- Modify: `h2h/box/build.sh`
- Modify: `h2h/selftest-box.sh` (one new case)

**Interfaces:**
- Produces:
  - **The charpente image's cargo-mutants:** `h2h-box:charpente` carries `cargo-mutants` 27.1.0 (`cargo install cargo-mutants --version 27.1.0 --locked`), on the image's PATH.
  - **`h2h/box/charpente-accept`:** a stripped linux-arm64 `charpente` binary, built by `build.sh` from crates.io at version `$CHARPENTE_VERSION` (a required argument: `build.sh <charpente-version>`) inside `RUST_IMAGE`, with `--locked`. `build.sh` prints its sha256. The binary is not in either image: acceptance copies it into the box per run (Task 5).
  - `build.sh` prints each image's digest, which the orchestrator records (Task 8).

- [ ] **Step 1: Write the failing test.** Add a selftest-box case: in `h2h-box:charpente`, `cargo mutants --version` prints `cargo-mutants 27.1.0`.
- [ ] **Step 2: Build the images and see the case fail.** `h2h/box/build.sh 0.8.0 && bash h2h/selftest-box.sh h2h-box:charpente`. Expected: the new case FAILs. 0.8.0 is the first release with `charpente verdict`, which acceptance runs, so it must be on crates.io before this step. If it is not, stop and report rather than build an earlier version: an older binary builds and passes this task, and then Task 9's verdict run only records an unknown verb. The release current at the tag replaces 0.8.0 there.
- [ ] **Step 3: Implement** the Dockerfile line and `build.sh`'s new argument and binary.
- [ ] **Step 4: Run the checks.** `h2h/box/build.sh 0.8.0 && bash h2h/selftest-box.sh` (both images). Expected: every case ok, `file h2h/box/charpente-accept` reads ELF 64-bit ARM aarch64, and `docker run --rm --entrypoint /b/charpente-accept -v "$PWD/h2h/box:/b:ro" h2h-box:charpente --version` prints `charpente 0.8.0` (`verdict --help` cannot show the verb exists: it exits 2, as an unknown verb does).
- [ ] **Step 5: Gitignore the binary.** Add `h2h/box/charpente-accept` to `.gitignore`, beside `judge-check` if that is ignored (check how `judge-check` is handled and follow it).
- [ ] **Step 6: Commit** `h2h: the charpente box carries cargo-mutants 27.1.0, and build.sh builds the charpente binary acceptance uses`.

### Task 4: Box caps, and a network self-test against a running box

**Files:**
- Modify: `h2h/mkbox.sh`
- Modify: `h2h/selftest-net.sh`

**Interfaces:**
- Produces:
  - **Box caps:** `mkbox.sh` reads `H2H_BOX_CPUS` and `H2H_BOX_MEMORY`. When set, it passes `--cpus` and `--memory` to the box's `docker run`, and prints both in its ready line. When unset, behaviour is as now.
  - **`selftest-net.sh --box <name>`:** runs cases 1-6 and 9 against the existing box `<name>` and its side-cars. Those are: the registries answer, docs, search and GitHub are refused, and there is no way around the proxy by name or by literal address. It writes nothing under the box's `/work`, makes and tears down nothing, prints one line per case and a summary, and exits 0 only if all pass.
  - Without `--box`, the script is unchanged: all ten cases, on fresh boxes.

- [ ] **Step 1: Write the failing test.** Make a box with `bash h2h/mkbox.sh selftest-t4 h2h-box:conventional /tmp/t4 /tmp/t4.log`, then run `bash h2h/selftest-net.sh --box selftest-t4`. Expected: exit 2 or a usage error, since `--box` is unknown.
- [ ] **Step 2: Implement `--box`.** Cases 1-6 and 9 already only read; keep their bodies and skip the box's make and teardown. Implement the caps.
- [ ] **Step 3: Run the checks.**
  - `bash h2h/selftest-net.sh --box selftest-t4` lists 7 cases, all ok.
  - Then `find /tmp/t4/work -mindepth 1 | wc -l` must print 0.
  - With `H2H_BOX_CPUS=2 H2H_BOX_MEMORY=4g`, make `selftest-t4b`; `docker inspect -f '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}' selftest-t4b` prints `2000000000 4294967296`.
  - Tear down both, and confirm that `bash h2h/selftest-net.sh` (the full run, no `--box`) still passes.
- [ ] **Step 4: Commit** `h2h: a box takes CPU and memory caps, and the network self-test runs against a running box (decision 5)`.

### Task 5: `accept.sh`, acceptance that no reader overrides

**Files:**
- Create: `h2h/accept.sh`
- Create: `h2h/selftest-accept.sh`

**Interfaces:**
- Consumes: a running box (`mkbox.sh`), and Task 3's `h2h/box/charpente-accept`.
- Produces: `accept.sh <box> <arm> <increment> <try> <out-dir>`, where `<arm>` is `charpente` or `conventional`. Exit 0 accepted, 1 not accepted, 2 infrastructure (with a reason on stderr).
  - **1. Commit.** In the box, make `/work/app` a git repo if it is not one (`git init -q`). Then `git add -A` and `git -c user.name=h2h -c user.email=h2h@box.invalid commit -q --allow-empty -m "h2h: increment <N> try <T>"`. Record `git rev-parse HEAD` as the commit. Any git failure is exit 2, and it never falls back to an older commit.
  - **2. Check out.** Into `/root/h2h-accept/<N>-<T>/app`, by `git clone -q /work/app` then `git checkout -q <commit>`. The checked tree holds only committed files, so a later edit to `/work/app` changes nothing.
  - **3. Run `check`.** Run `./check` in that checkout, under `timeout ${H2H_CHECK_SECS:-3600}`, with output to `check.out`. A missing or non-executable `check` is exit 1, with reason `no executable check`.
  - **4. The verdict (charpente only).** `docker cp` the host's `h2h/box/charpente-accept` to `/root/h2h-accept/<N>-<T>/bin/charpente`, a fresh copy every run. Then run `/root/h2h-accept/<N>-<T>/bin/charpente verdict --dir <checkout> --out /root/h2h-accept/<N>-<T>/verdict.json` under `timeout ${H2H_VERDICT_SECS:-7200}`.
  - **5. Accept.** Accepted means `check` exits 0, and for charpente the verdict also exits 0.
  - **The record.** `docker cp` `check.out`, `verdict.out` and `verdict.json` to `<out-dir>`. Write `<out-dir>/accept-<N>-<T>.json`, holding `{increment, try, arm, commit, check_exit, check_secs, verdict_exit, verdict_secs, accepted, reason}`.
  - `H2H_ACCEPT_CHARPENTE` overrides the host binary's path, for tests.

- [ ] **Step 1: Write the failing tests.** `selftest-accept.sh` makes one box from `h2h-box:conventional` with `mkbox.sh`. It writes toy apps into its `/work/app` through the run directory, and uses a fake `charpente` (a shell script at `$H2H_ACCEPT_CHARPENTE` that exits with the number in `/work/app/.fake-verdict`). Cases:
  1. `check` is `exit 0`, arm conventional: exit 0, `accepted` true, and `commit` equals the box's HEAD.
  2. `check` is `exit 1`: exit 1, and `check_exit` 1.
  3. No `check` file: exit 1, reason `no executable check`.
  4. **Uncommitted after the commit.** The test commits, then edits `check` to `exit 1` without committing, and calls with `<try>` 2. The harness commits again, so the edit IS judged, and exit is 1. (The rule is "what is on disk when the harness commits".) A second sub-case checks that an edit made after `accept.sh`'s commit step does not reach the checkout: run with a `check` that sleeps 5, edit `/work/app/check` 1 s in, and expect the result for the committed `check`.
  5. Arm charpente, `.fake-verdict` 3: exit 1, and `verdict_exit` 3.
  6. **A planted `charpente`.** A script at `/usr/local/bin/charpente` in the box that always exits 0, with `.fake-verdict` 1: exit 1. The copied binary ran, not the planted one.
  7. **No git repo.** `/work/app` starts as plain files: a commit exists after, and the result is accepted.
  8. **`H2H_CHECK_SECS=2`** with a `check` that sleeps 10: exit 1, and reason `check timed out`.
- [ ] **Step 2: Run them and see them fail.** `bash h2h/selftest-accept.sh`. Expected: all 8 FAIL, because there is no `accept.sh`.
- [ ] **Step 3: Implement `accept.sh`** per the Interfaces.
- [ ] **Step 4: Run them again.** `bash h2h/selftest-accept.sh`. Expected: 8 ok, and the box torn down.
- [ ] **Step 5: Commit** `h2h: acceptance commits what is on disk and judges that commit, with a charpente binary copied fresh from the host (spec §8)`.

### Task 6: `snapshot.sh`, one increment's judged tree and bundle

**Files:**
- Create: `h2h/snapshot.sh`
- Create: `h2h/selftest-snapshot.sh`

**Interfaces:**
- Consumes: a box, and the commit recorded by Task 5's last try of the increment.
- Produces: `snapshot.sh <box> <commit> <increment> <dest>`. Exit 0, or 2 for infrastructure.
  - `<dest>/inc-<NN>.bundle`: `git bundle create … --all` of `/work/app`, made in the box and copied out. `git bundle verify` on the host must pass.
  - `<dest>/inc-<NN>/app/`: `git archive <commit>` extracted, which is the tree the judge builds.
  - `<dest>/inc-<NN>/app.sha256`: one line per file, sorted.
  - It does not scrub; `collect.sh` scrubs when the record is made (Task 8's freeze).

- [ ] **Step 1: Write the failing test.** `selftest-snapshot.sh` makes a box, commits two files in `/work/app`, and leaves one uncommitted file. Expected:
  - the bundle verifies;
  - `inc-00/app` holds exactly the two committed files;
  - `app.sha256` matches them;
  - the uncommitted file is absent.
- [ ] **Step 2: Run it and see it fail** (no script).
- [ ] **Step 3: Implement `snapshot.sh`.**
- [ ] **Step 4: Run it again.** Expected: ok, and the box torn down.
- [ ] **Step 5: Commit** `h2h: each increment's snapshot is a git bundle and the committed tree the judge builds (spec §8)`.

### Task 7: Stage 2's prompts

**Files:**
- Create:
  - `h2h/prompts/stage2-charpente-0.md`
  - `h2h/prompts/stage2-conventional-0.md`
  - `h2h/prompts/stage2-charpente-n.md`
  - `h2h/prompts/stage2-conventional-n.md`
  - `h2h/prompts/stage2-machine.md`
  - `h2h/prompts/stage2-accept-resume.txt`
- Create: `h2h/selftest-prompts.sh`

**Interfaces:**
- Produces: the texts Task 8 fills, with placeholders `{RUN}`, `{N}` and `{HOURS}`, and `{CHECK_OUTPUT}` (the resume text only).
  - **`-0` prompts:** the rehearsal's `prompts/charpente.md` and `prompts/conventional.md`, with "build what it describes" kept, plus one paragraph naming the arm's acceptance. For charpente, the paragraph is: "Your change is accepted when `check` at /work/app's root exits 0 and `charpente verdict` is GREEN. Once it is accepted, the service is tested by checks you do not see." For conventional, it is the same paragraph without the verdict clause.
  - **`-n` prompts:** "Your directory is {RUN}. Read CHANGE.md and BRIEF.md there, change the service in /work/app to match, and keep `check` honest: it runs every check you rely on and exits 0 only when they pass." That is followed by the same acceptance paragraph.
  - **`stage2-machine.md`:** the rehearsal's `machine.md`, with three changes:
    - its judge-check line becomes `judge-check --task billing --increment {N} --target /work/app`;
    - "eight hours" becomes "{HOURS} hours";
    - for the charpente arm, it adds that `charpente verdict` run by the builder counts against its time.
  - **`stage2-accept-resume.txt`:** "Your change was not accepted. The acceptance run's output follows. Fix what it shows, keeping `check` honest." Then `{CHECK_OUTPUT}`, the last 200 lines of `check.out`, and for charpente of `verdict.out`.

- [ ] **Step 1: Write the failing test.** `selftest-prompts.sh` checks:
  - each file exists;
  - the charpente and conventional texts differ only in the stack sentence and the verdict clause (the test strips those and diffs the rest);
  - no prompt names a hidden class (`grep -ciE 'missing_effect|effect_not_owed|wrong_amount|duplicate_effect|ledger_mismatch|lost_write|cross_tenant|unauthenticated|event_misapplied|forged_event|double_apply|refund_exceeds_charge'` prints 0);
  - every placeholder used is one Task 8 fills.
- [ ] **Step 2: Run it and see it fail.**
- [ ] **Step 3: Write the six texts.** Use the spec's wording where it gives it.
- [ ] **Step 4: Run it again.** Expected: ok.
- [ ] **Step 5: Commit** `h2h: stage 2's prompts, the rehearsal's adapted to the billing task, each naming its arm's acceptance (spec §8)`.

### Task 8: `stage2.sh`, one build of twenty increments

**Files:**
- Create: `h2h/stage2.sh`
- Create: `h2h/selftest-stage2.sh`
- Modify: `h2h/test/fake-claude` (a mode that writes a toy app with a `check`)

**Interfaces:**
- Consumes:
  - Task 1/2's `session_run` with `clock_stops_on_rate_limit=1`;
  - Task 4's `mkbox.sh` caps and `selftest-net.sh --box`;
  - Task 5's `accept.sh`, Task 6's `snapshot.sh` and Task 7's prompts;
  - `collect.sh` and `teardown.sh`.
  - The overrides `H2H_MKBOX`, `H2H_TEARDOWN`, `H2H_ACCEPT`, `H2H_SNAPSHOT` and `H2H_NETCHECK`, for tests, as `launch.sh` takes `H2H_MKBOX`.
- Produces: `stage2.sh <charpente|conventional> <attempt> [--pilot] [--last N] [--continue]`. The run is `<root>/s2-<arm>-<attempt>` (`s2pilot-` for a pilot), and its events go to `<run>.build.jsonl`.
  - **Preflight (refusals exit 2, before anything is made):**
    - the judge repo is clean;
    - a non-pilot build needs the tag `prereg-stage2`, and `git diff --name-only prereg-stage2` must be empty;
    - no running box named `s2*-<arm>-*`, and at most one other box with the label `h2h.role=box`;
    - the image exists;
    - Docker's disk and the host volume pass `launch.sh`'s floors;
    - for the charpente arm, `H2H_DOCS_DIR` holds README.md and GUIDE.md, and `h2h/box/charpente-accept` exists;
    - the full `selftest-net.sh` passes, once per build, before the box is made.
  - **The box.** It is made once with `H2H_BOX_CPUS` and `H2H_BOX_MEMORY` (both required for a non-pilot build) and persists across increments.
  - **Each increment N, from 0 through `--last` (default 19):**
    1. `selftest-net.sh --box` must pass, or the build stops with `{event:"netcheck_failed"}` and the freeze.
    2. Copy `tasks/billing/<NN>/BRIEF.md`, and `CHANGE.md` from increment 1 on, into the run directory.
    3. Write a `session_start` event with the load averages (`sysctl -n vm.loadavg`).
    4. Run `session_run` with the `-0` or `-n` prompt and the machine text filled in. The budget is 28800 s for increment 0 and 10800 s after; a pilot uses 1200 s and 600 s.
    5. Write a `session_end` event with the load averages, `reason`, `elapsed` and `stopped_secs`.
    6. Run `accept.sh` with try 1. While it is not accepted, and fewer than 2 resumes have been spent, and at least 1800 s of the increment's budget remain, resume the same session with `stage2-accept-resume.txt` for the remaining budget, then run `accept.sh` with the next try.
       - Acceptance time is not charged: the increment's budget is the agent's time only.
    7. Run `snapshot.sh` on the last try's commit, whether accepted or not.
    8. Write `{event:"increment", n, accepted, tries, commit, agent_secs, accept_secs, stopped_secs}`.
  - **The freeze** happens after the last increment, or on a stop: as `launch.sh`'s freeze, plus `collect.sh` into `<run>.record/`.
  - **`--continue`.** Read `<run>.build.jsonl`, `docker start` the box if it is stopped, and resume at the first increment with no `increment` event. A partial increment's session is not resumed; that increment starts fresh.
  - The `launch` event records the judge HEAD, the tag, both image digests (`docker image inspect -f '{{.Id}}'`), the charpente-accept sha256, the caps, the budgets, `claude --version`, and the arm.

- [ ] **Step 1: Write the failing tests.** `selftest-stage2.sh` uses a fake claude, mkbox, accept, snapshot and netcheck (each a script that records its argv and answers from a file), plus a temp judge repo holding `tasks/billing/00..02` and a `prereg-stage2` tag. Cases:
  1. `--last 2` with accept always 0: three `increment` events, accepted, `tries` 1, and snapshot called 3 times with the commits accept reported.
  2. Accept fails twice, then passes: `tries` 3, and the two resumes used the resume text with the check output.
  3. Accept always fails, with the fake session using up all but 1700 s: no resume, `accepted` false, and the next increment starts.
  4. **Budget.** The increment 0 session gets 28800 and increment 1 gets 10800; under `--pilot`, 1200 and 600.
  5. Netcheck fails before increment 1: a `netcheck_failed` event, the freeze ran, and exit 1.
  6. **A dirty judge tree, or the tag missing (non-pilot):** exit 2, with nothing made.
  7. **A running box of the same arm:** exit 2. A running box of the other arm: allowed.
  8. **`--continue`** after a run killed during increment 1: it resumes at increment 1, does not call snapshot for 0 again, and calls `docker start`.
  9. **A rate-limited session:** the increment's `stopped_secs` > 0, and it is not charged to the budget.
- [ ] **Step 2: Run them and see them fail.** `bash h2h/selftest-stage2.sh`. Expected: all FAIL (no `stage2.sh`).
- [ ] **Step 3: Implement `stage2.sh`.**
- [ ] **Step 4: Run every oracle.**
  - `bash h2h/selftest-stage2.sh && bash h2h/selftest-session.sh && bash h2h/selftest-launch.sh`: all ok.
  - `bash h2h/selftest-accept.sh && bash h2h/selftest-snapshot.sh && bash h2h/selftest-prompts.sh`: all ok.
- [ ] **Step 5: Commit** `h2h: stage2.sh runs one build, twenty increments in one box with acceptance, resumes, snapshots and continue (spec §8)`.

### Task 9: The rig rehearsed end to end with a fake agent, and the operator's page

**Files:**
- Create: `h2h/STAGE2.md`
- Create: `h2h/selftest-stage2-live.sh`

**Interfaces:**
- Consumes: everything above, with real boxes and the real `accept.sh` and `snapshot.sh`. Only claude is fake.

- [ ] **Step 1: Write the live rehearsal.** `selftest-stage2-live.sh` runs `stage2.sh conventional 900 --pilot --last 1`. The fake claude writes, through `./box`:
  - for increment 0, a toy `/work/app` with a `compose.yaml` and a `check` that exits 0;
  - for increment 1, a `check` that exits 1 on the first try and 0 after the resume.

  It then asserts:
  - two snapshots whose bundles verify;
  - increment 1 has `tries` 2;
  - a `session_start` and a `session_end` with load averages per session;
  - the `launch` event's digests;
  - the box frozen, and `collect.sh`'s record present.

  Then it runs `stage2.sh charpente 900 --pilot --last 0`, with `H2H_ACCEPT_CHARPENTE` pointing at Task 3's real `charpente-accept`, on a toy app whose `check` exits 0. Expected: `verdict_exit` is recorded, whatever its value. This checks the rig, never a score (spec §12 item 5).
- [ ] **Step 2: Run it.** Use `caffeinate -i bash h2h/selftest-stage2-live.sh 2>&1 | tee /tmp/h2h-t9.log`. Expected: every assertion ok, and `docker ps -a --filter name=s2pilot` empty after the teardown.
- [ ] **Step 3: Write `h2h/STAGE2.md`, the operator's page.**
  - Building the images: `h2h/box/build.sh <charpente-version>`, run at the tag with the release current then, with the digests recorded.
  - Fetching the docs.
  - Choosing caps for two boxes: half of Docker's CPUs and memory each, less 2 GB.
  - `caffeinate -i h2h/stage2.sh <arm> <attempt>`, and `--continue`.
  - No judge batch while a build box runs (spec §8), stated as the operator's rule; the judging plan adds the refusal.
  - The real pilot is `--pilot --last 1` per arm. It spends model time, so it needs the maintainer's go.
- [ ] **Step 4: Commit** `h2h: the stage 2 rig rehearsed end to end with a fake agent on real boxes, and its operator's page`.

## Out of scope (later plans)

- **Judging the 120 snapshots**, and the judge's refusal while a build box runs (spec §12 item 9).
- **The real pilot**, which spends model time and needs the maintainer's go.
- **Rebuilding the images at the tag** with the release current then. `build.sh` does it; doing it is a tag-time step.
