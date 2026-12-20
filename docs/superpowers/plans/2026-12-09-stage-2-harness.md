# Stage 2's harness Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Amended 2026-12-20 with the maintainer:** a build is fifteen increments, 0 to 14, and the judged snapshots are 90 (the spec's §6 and §12). `stage2.sh` as built at judge `3d07616` still defaults to 19, accepts up to 19, and walks 0 to 19. Its default, its bound and its walk all move to 14, red first, in Task 10's next round, before Task 11's rehearsal. A test value of 19 that only means "an increment this build has not reached" may stay.

**Goal:** A rig that runs one stage-2 build, fifteen increments of the billing task in one persistent box, with the spec's acceptance, budgets, resumes and snapshots. Both arms can run at once. A rehearsal with a fake agent on real boxes proves it end to end before any model is spent.

**Architecture:** The rehearsal's `h2h/` rig carries over, in the judge repo (worktree `~/Documents/GitHub/judge-inc`):
- the box (`mkbox.sh`, `box.template`, `teardown.sh`), the proxy policy, `collect.sh` and `scrub.sh` are reused, with small additions;
- `launch.sh`'s session loop and its freeze move into a sourced library that `launch.sh` and a new orchestrator, `stage2.sh`, both call;
- the box's `/work` is the host's `<run>/work`, so the harness commits `/work/app` from the host, into a git dir of its own beside the run directory that nothing in the box can reach;
- acceptance runs that commit in a fresh box made from the build box's own image, never in the agent's box;
- acceptance and snapshots are their own scripts, so the orchestrator stays a loop over increments.

**Tech Stack:** bash, jq and git on the macOS host, as the rig is now; Docker Desktop (arm64); perl only where a script needs a clock or `stat`, as `launch.sh` does; the `h2h-box` images; one small Rust change to the judge's `judge-check`.

**Spec:** `docs/superpowers/specs/2026-11-29-stage-2-baseline-design.md`, §3 (anti-goals), §8 (the harness), §9 (measurements), §12 items 4-5 and 7 (harness, pilot, tag), §13 (budgets, cost and the wall clock). The maintainer's decision 5 of 2026-12-08 adds: "the harness runs the network self-test (no GitHub, no web) before every build session". The controller's rulings settle the design calls the reviews raised:
- acceptance runs in a fresh box (H-1);
- an increment cut off by infrastructure is re-run (H-2);
- judge-check refuses later increments (H-3);
- the acceptance time limits are stated in the prompts and frozen (H-4);
- a session that gives up after three error exits is infrastructure, re-run once, and a second give-up stops the build for the operator (H-5, 2026-12-12);
- the build box is stopped, not paused, through acceptance, each running box gets (M − 4) / 2 GiB with a 6 GiB floor, and every session and acceptance records its box's memory peak and OOM kills (H-6, 2026-12-12);
- the floor is judged on OOM kills and memory stall time, not on the peak, which counts page cache (H-7, 2026-12-12);
- an acceptance box that ended itself while Docker and the side-cars stayed healthy is a red acceptance, and any other loss is infrastructure (H-8, 2026-12-12).

## Global Constraints

- **Worktree.** Work in a new worktree, `~/Documents/GitHub/judge-h2h`, on branch `stage2-harness` cut from `increments-10-13` at `75135ee`. Plan 4 keeps `judge-inc`. Neither worktree's `target/` is shared (CARGO_TARGET_DIR unset). Task 5 is the only change outside `h2h/`: it touches `crates/judge/src/cli.rs`, `crates/judge/src/bin/judge-check.rs` and `crates/judge/tests/cli.rs`, which plan 4's branch may also touch, so the merge checks them.
- **Scripts** are bash with `set -euo pipefail`, in the existing scripts' style. The host has `/usr/bin/timeout`, which exits 124 on expiry. The existing scripts bound host-side waits with a perl alarm or a `SECONDS` loop, and new host code keeps that style where it is already written. Inside a box, Debian's coreutils `timeout` exists.
- **Budgets** (spec §8): increment 0 is 8 hours (28800 s), and each later increment 3 hours (10800 s). A pilot uses 1200 s and 600 s.
  - An acceptance resume happens only if at least 1800 s of the increment's budget remain, and at most twice per increment. A pilot's minimum is 100 s, scaled like its budgets (1800 × 600 / 10800); at 1800 s a pilot could never resume, and the pilot exists to check that path too.
  - A pilot may override the budgets, the acceptance-resume minimum, the waits before infrastructure resumes, the liveness probe's interval and the acceptance limits, for tests. A non-pilot build refuses every such override, since each changes what is measured.
- **Acceptance time limits** (ruling H-4): `check` 3600 s and the verdict 7200 s, each under `timeout -k 60`.
  - Both prompts state them.
  - The tag freezes them with the prompts, since they are constants in `stage2.sh` and the prompts are filled from those constants.
  - A non-pilot build refuses an override.
- **The harness's own acceptance runs do not count against the agent's budget.** A rate-limit wait stops the budget clock and is recorded. The wait applies only to a rate-limit status of `rejected`.
- **Acceptance runs in a fresh box** (ruling H-1):
  - It is made by `mkbox.sh` from the build box's own image id, which a non-pilot build's pins checked at its start, never from the image tag, which could be rebuilt mid-build. It gets the build box's caps, read from the build box as its image is.
  - It holds the harness's commit at `/work/app`, and the build's read-only `/etc/h2h`, so judge-check refuses later increments there too (ruling H-3).
  - It joins the build box's network, so it shares that build's proxy and mirror.
  - The build box is stopped, with `docker stop -t 60`, from the commit until the next session starts (ruling H-6). A stopped box holds no memory, so each arm has one running box at a time. box-init stops the inner dockerd cleanly on the TERM, and clears its stale pid files at the next start (Task 3).
    - Stopping ends the agent's running processes at every acceptance, the same for both arms. Its files, its volume and the inner Docker's images persist (spec §8).
    - A known cost: the stop also ends each arm's dev services (a database, a watcher) at every acceptance, and the arm that runs more of them pays more. The `launch` event and STAGE2.md say so, and each `session_start`'s `inner_containers`, with each container's state, measures it.
    - Before the next session, an acceptance resume or the next increment's, the box is started again and the netcheck runs (decision 5).
  - It is torn down after each try.
- **The harness's git.** Every harness git command runs through `hgit` (Task 6). It reads no system or global config and no system attributes file, unsets every exported `GIT_*` variable, makes its git dir with no template (ruling H-17), and sets `core.excludesFile` and `core.attributesFile` to `/dev/null`, since git otherwise reads the operator's `~/.config/git/ignore` and `attributes` even with no global config file. The harness's git dir carries `* -export-ignore -export-subst` in `info/attributes`, so `git archive` gives the judge the same files acceptance checked out. What is committed therefore depends on the tree alone, not on the Mac it ran on.
- **An increment cut off by infrastructure** is discarded and re-run from the previous increment's commit, with a fresh session and the full budget (ruling H-2).
  - The causes: a signal, low disk, a dead box, a netcheck, acceptance or snapshot failure, the harness itself dying, or a session that gives up after three error exits (ruling H-5).
  - The re-run starts from what the previous increment left:
    - the build box is stopped through the reset and started after it, so no process from the discarded attempt survives or writes during the reset;
    - the tracked files go back to the previous commit;
    - the agent's own `.git` goes back to the copy saved with the previous snapshot.
  - Ignored files, and the inner Docker's images, volumes and containers, persist, as they do between any two increments. An inner container with a restart policy, the discarded attempt's included, starts again with the box; each `session_start` lists the inner containers, so the record shows what survived.
  - A give-up re-runs the increment once, at once, from the increment's first step: the disk floor, the netcheck and the increment file come before its session, as before any session. A second give-up for the same increment stops the build for the operator with cause `gave_up_twice` (ruling H-5).
  - The record lists every interruption, with its time and dollars, and those dollars still count toward §13's $2,500.
- **judge-check in a build box or an acceptance box refuses any increment above the build's current one** (ruling H-3). It reads the current increment from a read-only mount the harness writes, which both boxes get.
- **The images.** The charpente image adds `cargo-mutants` 27.1.0. Both images are rebuilt at the tag.
  - `h2h/stage2.pins`, committed under the tag, holds both image ids, the charpente-accept binary's sha256, the charpente version, the Claude Code version and the docs' sha256s.
  - A non-pilot build refuses any mismatch.
- **The tag** is `prereg-stage2` (spec §12 item 7). A non-pilot build refuses a judge tree that differs from it, as `launch.sh` refuses one that differs from `prereg-rehearsal`. Every build, pilots included, refuses a judge repo with any uncommitted or untracked file, so a script is committed before a live run uses it.
- **Names.**
  - A build box is `h2h-s2-<arm>-<attempt>`, and a pilot's is `h2h-s2pilot-<arm>-<attempt>`. Its acceptance box is `<name>-acc`.
  - `teardown.sh` already tears down any `h2h-*` box.
  - A check on one name uses `docker container inspect <name>`, never `docker ps --filter name=`, which matches substrings: `h2h-s2-charpente-1` matches `-10` and `-1-proxy`.
- **Where things live.** `<root>/<name>/` is the agent's directory: the briefs, the docs, `box` and `work/`. Everything the harness keeps sits beside it, outside the agent's `Write(./**)` and `Edit(./**)`:
  - `<run>.build.jsonl` (events) and `<run>.git` (the harness's commits);
  - `<run>.sessions/` (streams and prompts) and `<run>.accept/` (acceptance records);
  - `<run>.snap/` (snapshots) and `<run>.etc/` (the increment file);
  - `<run>.box.jsonl` (the `./box` log), `<run>.final/` and `<run>.record/`.
- **Two arms at once**, one build per arm. Each build has its build box and, during acceptance, one acceptance box, all with equal `--cpus` and `--memory` caps. At most one of a build's boxes runs at a time.
  - `--memory` is a limit, not a reservation. When the whole VM runs out of memory, its OOM killer picks a victim in any box, whatever its arm. So the running boxes must fit in the VM together.
  - The build box is stopped through acceptance (ruling H-6), so each arm has one running box at a time. Each box gets half of Docker's CPUs and (M − 4) / 2 GiB of memory, where M is the `MemTotal` `docker info` reports, a little under Docker Desktop's setting. The two running boxes then take M − 4, which leaves 4 GiB for the VM and the side-cars.
  - A memory cap is a whole number of GiB, as `<n>g`. Every build refuses a cap under 6g, the floor, and a cap above (`MemTotal` − 4 GiB) / 2, where `MemTotal` is what `docker info` reports; past that, two running boxes would leave the VM under 4 GiB. A non-pilot build must give one.
  - Each `session_end` and each acceptance record holds its box's `memory_peak` and `oom_kill`, its PSI `memory.pressure` `full` line (`avg10`, `avg60`, `avg300` and `total`), and `memory.stat`'s `anon` and `file`, read from the box's cgroup, so a cap that starves one arm shows in the record.
  - The real pilot raises the 6g floor only on an `oom_kill`, or on a `full` stall total above 1 % of a session's wall time (ruling H-7). Raising it is a recorded call. `memory.peak` counts page cache the kernel reclaims without harm, so a peak at the cap is not starvation by itself.
  - Load averages, the Mac's and the Docker VM's, are recorded at each session's start and end and at each acceptance's start and end. A failed sample is recorded as null and never stops a build.
- **Prompts:** increment 0 is each arm's rehearsal prompt, adapted to the billing task. Later increments say: read `CHANGE.md` and `BRIEF.md`, change the service in `/work/app` to match, keep `check` honest.
  - Each prompt names its arm's acceptance and its time limits. For the conventional arm, `check` exits 0. For charpente, `check` exits 0 and `charpente verdict` is GREEN.
  - Both prompts say that acceptance runs on a fresh machine from the same image, holding what git commits in `/work/app`, and that once a change is accepted, the service is tested by checks the builder does not see.
  - The two prompts differ only in the stack and its acceptance tool.
- **The builder's smoke check** is `judge-check --task billing --increment N --target /work/app`. It already exists in `crates/judge/src/bin/judge-check.rs`.
- **`h2h/scrub.patterns` is gitignored.** It exists only in the main judge worktree (`~/Documents/GitHub/judge`). Task 11 copies it, mode 600, into the new worktree. `stage2.sh` refuses to start without it, since a build's record is made at its end.
- **Commits:** named paths only, no `Co-Authored-By` trailer, and no person's name (the controller's scrub grep runs on every staged diff). Nothing is pushed.

## Review Focus

1. **`/work/app` in a state the agent left odd:** not a git repo, a detached HEAD, a broken `.git`, a parent repo at `/work`, an embedded repo, the agent's own hook or `commit.gpgsign`, ignored files, uncommitted files, `export-ignore` or `export-subst` in the agent's `.gitattributes`. Also the operator's own `~/.config/git/ignore` or `attributes` on the Mac.
   - Expected: the harness commits with its own git dir, the same way in every state and on every Mac.
   - An embedded repo is recorded as a gitlink, and ignored files are not judged.
   - Acceptance and the snapshot never see a different tree from the commit. (Task 6 cases 4, 7, 8 and 15; Task 7's test.)
2. **An agent that changes its acceptance environment:**
   - a `charpente` binary of its own on the box's PATH;
   - files or processes left in its box;
   - `check` edited after the harness's commit;
   - a leftover `verdict.json`;
   - a `check` that rewrites tracked files.

   Expected: acceptance runs the commit in a fresh box made from the build box's own image, with the build's caps, with a `charpente` binary copied fresh from the host, while the build box is stopped. The verdict sees the commit, not what `check` left, and a box Docker took away is never read as a red acceptance, while a box the agent's own `check` ended is. (Task 6 cases 5, 6, 11, 12 and 17-21.)
3. **A rate limit in an odd shape:**
   - its reset already past;
   - no `resetsAt`;
   - `allowed_warning` followed by an error exit;
   - a rate limit during an acceptance resume.

   Expected: the clock stops only on `rejected`, every wait is recorded, and the resume after the wait goes to the same session. (Task 2 cases C, D and E.)
4. **Two arms at once:** one arm's start, self-test, acceptance box, freeze or teardown must never touch the other arm's box, side-cars, network or volume. (Task 10 case 9; Task 11's concurrent pilots.)
5. **A build interrupted midway** (the Mac restarts, Docker Desktop restarts, mid-session or mid-acceptance, the disk runs low, the harness itself dies, or a session gives up after three error exits):
   - Expected: `stage2.sh --continue` starts the side-cars and checks their addresses. It keeps the box stopped through the reset, so no process from the discarded attempt survives, then starts it and runs the netcheck before the session.
   - It resets `/work/app` to the previous increment's commit, and the agent's `.git` to the copy saved then.
   - It re-runs the interrupted increment with a fresh session and the full budget, and records the interrupted attempt with its cost.
   - A give-up does the same at once, once, from the disk floor and the netcheck on; a second give-up stops with `gave_up_twice`.
   - A side-car found down before a session stops the build resumably with `sidecar_down`, never as a netcheck policy failure.
   - It never re-runs an increment that has an `increment` event. (Task 10 cases 8, 10, 11 and 12; Task 3's selftest-box case 21.)
6. **judge-check in the build box and in the acceptance box** refuses every increment above the current one. (Task 5; Task 6 case 16; Task 11.)

---

### Task 1: `launch.sh`'s session loop and freeze become a library, with the rehearsal's behaviour unchanged

**Files:**
- Create: `h2h/lib/session.sh`
- Modify: `h2h/launch.sh` (the loop from `start=$SECONDS` through the `end` event, and the freeze from `failed=''` through the `stopped` event, move out)
- Test: `h2h/selftest-launch.sh` (unchanged; it is the oracle)

**Interfaces:**
- Produces `session_run` and `freeze_run` (sourced, bash).
- **`session_run`'s inputs**, read from variables and functions the caller sets:
  - `run`, `events`, `prompt`, `resume_text`, `budget`, `waits` (an array of three), `claude_bin`, `agent_env` (an array) and `common` (an array);
  - `host_free_gb` (a function), `disk_low` and `disk_ev_secs`;
  - `ev` and `utc`, the caller's event writer and clock, as `launch.sh` defines them;
  - `sig` and `sigs`. The caller's trap sets them: `trap 'sig=1; sigs=$((sigs + 1))' TERM INT HUP`, installed before the first call. The function installs no trap of its own.
- **`session_run`'s outputs**, as variables set on return:
  - `reason`: `finished`, `budget`, `disk_low`, `signal` or `gave_up_after_3_resumes`;
  - `session` (the last session id, or empty), `segment`, `resumes`, `u` (the utilization JSON) and `elapsed` (seconds).
  - It writes the `disk`, `resume` and `end` events exactly as `launch.sh` writes them today.
- **`freeze_run`**: `launch.sh`'s freeze. It reads `name`, `run` and `events`, sets `rsync_rc`, and writes the `frozen` and `stopped` events. `launch.sh` keeps its two exits after it.
- Task 2 adds options to `session_run`. Task 1 adds none.

- [ ] **Step 1: Run the oracle on the base and keep its output.** Run `bash h2h/selftest-launch.sh 2>&1 | tee /tmp/h2h-t1-base.log`. Expected: every case `ok`, and a summary line with 0 failures. Record the counts.
- [ ] **Step 2: Move the loop and the freeze.**
  - The loop moves into `session_run` in `h2h/lib/session.sh`, with `tick` and `util`.
  - The freeze moves into `freeze_run`, with `have`, `step`, `names`, `kill_box`, `mirror_log` and `copy_app`.
  - `launch.sh` sources the file, installs its trap where it does now, and calls the two functions where the code was. It writes nothing the code did not write before.
  - Keep the deny rules, `env -i` and the watchdog exactly.
- [ ] **Step 3: Run the oracle again.** `bash h2h/selftest-launch.sh 2>&1 | tee /tmp/h2h-t1-head.log`. Expected: the same case lines and the same summary as Step 1 (`diff` the two after stripping timings).
- [ ] **Step 4: Commit** `h2h/lib/session.sh` and `h2h/launch.sh`: `h2h: launch.sh's session loop and freeze are a sourced library, their behaviour unchanged (selftest-launch identical)`.

### Task 2: `session_run`'s stage-2 options: one stream per session, a rate limit stops the clock, a dead box ends the session

**Files:**
- Modify: `h2h/lib/session.sh`
- Modify: `h2h/test/fake-claude` (new options; with none set it prints exactly what it does now)
- Create: `h2h/selftest-session.sh`

**Interfaces:**
- Consumes: Task 1's `session_run`.
- Produces options, each empty by default, so `launch.sh` (which sets none) behaves as in Task 1:
  - **`stream_prefix`** (default `$run`): segment *s* writes `${stream_prefix}.stream-<s>.jsonl` and `${stream_prefix}.err-<s>`. `stage2.sh` gives every session its own prefix (Task 10), so no session overwrites another's stream. The streams are the only source of a session's turns, tokens and dollars (spec §9, §13).
  - **`first_prompt_resume_id`**:
    - `session` starts as this id.
    - The first segment sends `-p "$prompt" --resume <id>`; for an acceptance resume, `prompt` is the acceptance-resume text.
    - Every later segment sends `-p "$resume_text" --resume <latest>`. `<latest>` is the last init session id seen, or this id if no segment has printed one, so such a session always resumes a known conversation.
    - Without the option, `launch.sh`'s rule stands: until a segment yields an id, a resume sends the first prompt again.
  - **`clock_stops_on_rate_limit=1`**: a segment that ends in error (rc ≠ 0, or the result's `is_error` true) is a **rate-limit stop** when its last `rate_limit_event`'s `rate_limit_info.status` is `"rejected"`.
    - The Agent SDK's statuses are `allowed`, `allowed_warning` (approaching the limit) and `rejected` (the limit was hit), and `resetsAt` is in Unix seconds (code.claude.com/docs/en/agent-sdk/typescript, `SDKRateLimitEvent`). `overageStatus` is another field and never counts.
    - The harness waits until `resetsAt` plus 60 s, and `deadline` moves later by the whole wait. A `resetsAt` that is absent or already past means a 60 s wait, still off the clock.
    - It writes `{event:"rate_limited", utc, segment, status, rate_limit_type, resets_at, wait_secs}`, adds the wait to `stopped_secs`, and resumes without spending one of the three infrastructure resumes.
    - `tick` runs through the wait, so a signal, low disk or a dead box still ends it.
    - A wait over 6 hours (21600 s) prints one line to stderr, naming the window type and the reset time in UTC, so a seven-day wait is seen.
    - Any other error exit, including one after an `allowed_warning`, takes the existing resume path.
  - **`stopped_secs`**: set by the function, 0 when nothing stopped the clock.
  - **`liveness_box=<name>`**:
    - `tick` runs `docker inspect -f '{{.State.Running}}' <name>` every `liveness_secs` (default 30). Each probe is bounded at 10 s with a perl alarm, as the rig's other host waits are, so a hung Docker CLI cannot stall `tick` and the deadline with it. A probe that times out counts as a failure.
    - Three failures in a row (any answer but `true`) stop the session with the new reason `box_down`, through the same TERM-then-KILL path as `budget`. A `true` resets the count.
    - One failed probe is not enough. A build makes thousands of probes, and under ruling H-2 each false `box_down` throws away a real attempt and pays for a re-run.
    - Without the probe, claude would keep calling a dead `./box` until the budget ran out.
  - **`pid_file=<path>`**: each segment writes `<pid> <start>` there when claude starts, where `<start>` is `ps -p <pid> -o lstart=`. `stage2.sh --continue` uses it to tell whether a claude left by a dead harness still runs. After a Mac restart the pid may name another process, whose start time differs.
- **The fake claude's new options**, read from `fake.env` as the others are:
  - `FAKE_MODE=rate-limited`. Invocation 1 prints its init (none with `FAKE_RL_NO_INIT=1`), then one `rate_limit_event`:
    - `status`: `FAKE_RL_STATUS`, default `rejected`;
    - `rateLimitType`: `five_hour`, and `overageStatus`: `rejected`;
    - `resetsAt`: now + `FAKE_RESET_IN` (default 5). `past` gives now − 100, and `none` leaves the field out.

    Then it prints an error result and exits 1. Later invocations behave as `ok`.
  - `FAKE_KEEP_ID=1`: when argv holds `--resume X`, its init and result carry session `X`, as Claude Code keeps a resumed session's id.
  - `FAKE_COSTS="<a> <b> …"`: invocation *n*'s result carries `total_cost_usd` equal to the *n*th value. A `0` stands for a crashed process's final result, which may carry zeroed totals (code.claude.com/docs/en/agent-sdk/cost-tracking).
  - `FAKE_ERR_UNTIL=<m>`: invocations 1 to *m* behave as `always-err`, and later ones as `ok`. Task 10 uses it for ruling H-5.
  - `FAKE_SCRIPT=<path>`: runs `bash <path> <n> <resumed: 0 or 1>` in its cwd before printing its result, so a test can write files or call `./box` as an agent would.

- [ ] **Step 1: Write the failing test, and the fake's new options it needs.** The fake's options are test fixtures, so they come first, and `bash h2h/selftest-launch.sh` must still match Task 1's Step 1. `selftest-session.sh` sources `lib/session.sh`. It runs the fake claude through a link, as `selftest-launch.sh` does, puts a fake `docker` first on the harness's PATH (claude runs under `env -i`, so the fake never sees it), and installs the caller's trap. Cases:
  - **A.** `FAKE_MODE=rate-limited`, `budget=8`, flag set. Expected:
    - `reason` `finished`;
    - one `rate_limited` event with `wait_secs` from 65 to 67 and `rate_limit_type` `five_hour`;
    - `stopped_secs` in the same range, and no `budget` stop, although the wait is longer than the budget.
  - **B.** Case A with the flag unset. Expected: `reason` `budget`.
  - **C.** `FAKE_RESET_IN=past`, flag set. Expected: `wait_secs` 60. The same with `FAKE_RESET_IN=none`.
  - **D.** `FAKE_RL_STATUS=allowed_warning`, flag set, `waits=(0 0 0)`, `budget=300`. The budget matters: `session_run` refuses an infrastructure resume with under 60 s left, so a budget copied from case A would fail correct code. The event also carries `overageStatus` `"rejected"`. Expected: no `rate_limited` event, one `resume` event (the infrastructure path), and `reason` `finished`.
  - **E. A rate limit during an acceptance resume.** `first_prompt_resume_id=S0`, `FAKE_RL_NO_INIT=1`, flag set, `budget=8`. Expected:
    - `argv-1` is `-p <prompt> --resume S0` followed by `common`;
    - one `rate_limited` event;
    - `argv-2` is `-p <resume_text> --resume S0` followed by `common`;
    - `stopped_secs` from 65 to 67, and `reason` `finished`.
  - **F.** `stream_prefix=$tmp/p/inc-03-1`, `FAKE_MODE=err-once`, `waits=(0 0 0)`, `budget=300`. Expected:
    - `inc-03-1.stream-1.jsonl`, `inc-03-1.stream-2.jsonl`, `inc-03-1.err-1` and `inc-03-1.err-2` exist;
    - each stream holds its own invocation's init (`fake-session-1` and `fake-session-2`);
    - no `$run.stream-*` file exists.
  - **G.** `liveness_box=b`, `liveness_secs=1`, `FAKE_MODE=term-ok`. The fake docker answers `true`, then `false` three times. Expected: `reason` `box_down` within 8 s, and the fake claude's pid (from `pid-1`) no longer alive.
  - **G2.** `liveness_box=b`, `liveness_secs=1`, `budget=60`, `FAKE_MODE=ok`, and a `FAKE_SCRIPT` that sleeps 8 s before the result. The fake docker alternates `false` and `true`. Expected: `reason` `finished`, since no failure is followed by two more.
  - **G3.** As G, but every fake `docker inspect` hangs with `exec sleep 600`, one process, as the real CLI is. Expected: `reason` `box_down` within 45 s (three probes cut off at 10 s each). An unbounded probe would hang `tick` for 600 s.
  - **H.** `pid_file=$tmp/pid`, `FAKE_MODE=ok`. Expected: the file holds the pid the fake recorded in `pid-1`, then a start time in `ps -o lstart` form.
- [ ] **Step 2: Run it and see it fail.** `bash h2h/selftest-session.sh`. Expected: A, C, E, F, G, G3 and H FAIL. B, D and G2 pass already: B and D are the existing rule, and G2 needs only that nothing stops the session.
- [ ] **Step 3: Implement the options in `session_run`.**
- [ ] **Step 4: Run both oracles.** `bash h2h/selftest-session.sh && bash h2h/selftest-launch.sh`. Expected: all ok, and selftest-launch identical to Task 1's Step 1.
- [ ] **Step 5: Commit** `h2h: under stage 2 each session has its own streams, a rejected rate limit stops the budget clock until its reset, and a dead box ends the session (spec §8, §9)`.

### Task 3: The images: cargo-mutants in the charpente box, a charpente binary the harness owns, and the pins

**Files:**
- Modify: `h2h/box/Dockerfile` (the `charpente` stage)
- Modify: `h2h/box/box-init` (stale pid files, and a clean stop of dockerd)
- Modify: `h2h/box/build.sh`
- Modify: `h2h/selftest-box.sh` (cases 20 and 21, and the expected count per image)
- Create: `h2h/pins.sh`
- Modify: `.gitignore`

**Interfaces:**
- Produces:
  - **The charpente image's cargo-mutants:** `h2h-box:charpente` carries `cargo-mutants` 27.1.0 (`cargo install cargo-mutants --version 27.1.0 --locked`), on the image's PATH. The conventional image does not.
  - **box-init, for a box that is stopped and started 20 to 60 times a build** (ruling H-6):
    - Before starting dockerd, it runs `find /run /var/run \( -iname 'docker*.pid' -o -name containerd.pid \) -delete || :`. docker:dind's entrypoint deletes `docker*.pid`; the `containerd.pid` term is added because dockerd's managed containerd keeps its pid at `/var/run/docker/containerd/containerd.pid` and refuses to start the same way. A box stopped uncleanly keeps both pid files in its writable layer. In a fresh PID namespace the old pid can name a live process, and dockerd then refuses to start.
    - It ends with `sleep infinity & wait $!` instead of `exec sleep infinity`, under `trap 'kill -TERM "$dockerd_pid"; wait "$dockerd_pid"; exit 0' TERM`. A `docker stop` then stops dockerd cleanly, and dockerd stops the inner containers, a dev database included, rather than having them killed.
    - The harness stops a build box with `docker stop -t 60`, so that shutdown has time (Tasks 6 and 10).
  - **`h2h/box/charpente-accept`:** a stripped linux-arm64 `charpente` binary.
    - `build.sh` builds it from crates.io at version `$CHARPENTE_VERSION`, inside `RUST_IMAGE`, with `--locked`. The version is a required argument: `build.sh <charpente-version>`.
    - `build.sh` prints its sha256.
    - The binary is in neither image: acceptance copies it into each acceptance box (Task 6).
    - 0.8.0 is on crates.io and is the first release with `charpente verdict`. The release current at the tag replaces it there.
  - **`h2h/pins.sh <arm>`:** prints the live pins, one `<arm> <key> <value>` line each, sorted by key:
    - `image`: `docker image inspect -f '{{.Id}}' h2h-box:<arm>`;
    - `claude_version`: the first line of `$CLAUDE_BIN --version` (default `claude`), trimmed as `launch.sh` trims it;
    - for charpente also:
      - `charpente_accept_sha256`;
      - `charpente_version`: the binary's own `--version`, run in `h2h-box:charpente`;
      - `docs_GUIDE.md` and `docs_README.md`: the sha256 of each file in `H2H_DOCS_DIR`.
    - A missing input (no image, no binary, no `H2H_DOCS_DIR` file) exits 2 and names it.
    - At the tag, `h2h/pins.sh charpente > h2h/stage2.pins && h2h/pins.sh conventional >> h2h/stage2.pins` writes the committed file, which `stage2.sh` checks (Task 10).

- [ ] **Step 1: Write the failing test.**
  - Add selftest-box case 20. In `h2h-box:charpente`, `cargo mutants --version` prints `cargo-mutants 27.1.0`. In `h2h-box:conventional`, `command -v cargo-mutants` fails.
  - Both images run the case with their own expectation, so the count stays equal.
  - Add selftest-box case 21, the last case, in both images. **The box survives a stop and start, clean and unclean.**
    - (a) `docker stop -t 60 <box>`. While it is stopped, `docker cp <box>:/var/log/dockerd.log - | grep -q 'Daemon shutdown complete'` succeeds. `docker cp … -` writes a tar stream, not the file; the grep on it is deliberate, since an uncompressed tar holds the log's text as it is.
    - (b) `docker start <box>`, then `./box 'docker info'` answers within 60 s.
    - (c) In the box, `echo 1 > /var/run/docker.pid` and `echo 1 > /var/run/docker/containerd/containerd.pid` (pid 1, tini, is always alive), and `touch /run/docker-h2h-stale.pid`. Then `docker kill <box>`, an unclean stop, and `docker start <box>`.
    - (d) `./box 'docker info'` answers within 60 s, `./box 'test ! -e /run/docker-h2h-stale.pid'` exits 0, and `./box 'docker run --rm alpine:3 true'` exits 0.
  - The count is 21 per image.
- [ ] **Step 2: Build the images as they are and see the cases fail.** `h2h/box/build.sh && bash h2h/selftest-box.sh`. Expected: case 20 FAILs for charpente and passes for conventional. Case 21 FAILs in both: (a) finds no shutdown line, since `exec sleep infinity` takes the TERM and dockerd is killed, and (d) finds the planted pid file. With `docker*.pid` deleted but not `containerd.pid`, (d)'s `docker info` still fails: dockerd waits for a containerd it believes alive, and gives up after 15 s.
- [ ] **Step 3: Implement** the Dockerfile line, box-init's two changes, `build.sh`'s argument and binary, and `pins.sh`.
- [ ] **Step 4: Run the checks.**
  - `h2h/box/build.sh 0.8.0 && bash h2h/selftest-box.sh`. Expected: 21 ok per image.
  - `file h2h/box/charpente-accept` reads ELF 64-bit ARM aarch64.
  - `docker run --rm --entrypoint /b/charpente-accept -v "$PWD/h2h/box:/b:ro" h2h-box:charpente --version` prints `charpente 0.8.0`. (`verdict --help` cannot show the verb exists: it exits 2, as an unknown verb does.)
  - `H2H_DOCS_DIR=<docs> bash h2h/pins.sh charpente` prints six lines with the keys above, and its `image` value equals `docker image inspect -f '{{.Id}}' h2h-box:charpente`.
  - `bash h2h/pins.sh conventional` prints two lines.
  - `env -u H2H_DOCS_DIR bash h2h/pins.sh charpente` exits 2 and names `H2H_DOCS_DIR`.
- [ ] **Step 5: Gitignore the binary.** Add `/h2h/box/charpente-accept` to `.gitignore`, beside `/h2h/box/judge-check`.
- [ ] **Step 6: Commit** `h2h: the charpente box carries cargo-mutants 27.1.0, a box survives a stop and start with its inner Docker, build.sh builds the charpente binary acceptance uses, and pins.sh prints what the tag pins`.

### Task 4: Box options (caps, a read-only `/etc/h2h`, joining a build's network) and a network self-test against a running box

**Files:**
- Modify: `h2h/mkbox.sh`
- Modify: `h2h/selftest-net.sh`
- Create: `h2h/selftest-mkbox.sh`

**Interfaces:**
- Produces:
  - **`mkbox.sh`'s options**, read from the environment. With none set, it behaves as now, so selftest-box and selftest-net are unchanged.
    - `H2H_BOX_CPUS` and `H2H_BOX_MEMORY`: passed as `--cpus` and `--memory` to the box's `docker run`, and printed in the ready line.
    - Always, not an option: the box's `docker run` gets `--stop-timeout 60`, so a stop Docker makes itself (a Docker Desktop quit) also gives box-init 60 s to stop dockerd cleanly (Task 3). The side-cars keep the default.
    - `H2H_ETC_DIR=<host dir>`:
      - The directory is mounted read-only at `/etc/h2h` in the box. `stage2.sh` writes the build's current increment to `<dir>/increment` (Task 10), and judge-check reads it there (Task 5).
      - It is a directory, not a file, because a bind-mounted file keeps the inode it was mounted with, while a directory shows each rewrite.
      - Read-only refuses writes but is not a wall: a root agent in a privileged box could remount it on purpose, and the `./box` log would show that.
    - `H2H_JOIN=<box>`:
      - The new box joins `<box>`'s network and uses `<box>`'s proxy and mirror, with the addresses and `NO_PROXY` read from `<box>`'s environment.
      - It makes only the container `<name>` and the volume `<name>-docker`, so `teardown.sh <name>` removes only those and leaves `<box>` and its side-cars alone.
      - `<box>` must exist, in any state. The join refuses, exit 2, when either of its side-cars is not running or `<box>-net` is absent. Acceptance stops the build box before it makes the acceptance box (Task 6). mkbox reads `<box>`'s environment with `docker inspect`, which works on a stopped container, and never runs `docker exec` in it.
      - Why the network is there while the build box is stopped: a Docker network outlives its containers' stops and goes only with `docker network rm`, which only `teardown.sh` runs. The side-cars keep running, attached to it.
      - A Docker Desktop restart stops every box and both side-cars, which have no restart policy. Where it lands decides who sees it, and each path ends in a resumable stop that `--continue` recovers by starting the side-cars (Task 10):
        - before the join: the join refuses, and `accept.sh` exits 2;
        - during `check` or the verdict: `accept.sh` finds a side-car gone and exits 2, rather than reading the killed command as a red acceptance (Task 6, ruling H-8);
        - between sessions: step 2's side-car check stops the build with cause `sidecar_down` before the netcheck could read the dead proxy's log as a policy failure (Task 10).
      - Acceptance boxes use it (Task 6). With one mirror per build, a base image is pulled from Docker Hub once per build rather than once per try. Pulling on every try could run into Docker Hub's pull limits, and a refused pull would read as a red `check`: an infrastructure cause recorded as not accepted.
      - The mirror is a pull-through cache, which accepts no push, so the agent cannot put an image into it.
  - **`selftest-net.sh --box <name>`:** runs cases 1-6 and 9 against the existing box `<name>` and its side-cars. These cases check that the registries answer; that docs, search and GitHub are refused; and that there is no way around the proxy by name or by literal address.
    - It builds its own `./box` from `box.template` in a temp dir, with its own log, so its calls never land in the build's `./box` log, which counts the agent's calls (spec §9).
    - Case 9's image comes from `docker inspect -f '{{.Config.Image}}' <name>`.
    - Each "TCP_DENIED in the proxy log" check counts the matching lines before and after its probe, as case 7 does. Otherwise the second netcheck of a build would pass on the first one's lines.
    - It writes nothing under the box's `/work`, makes and tears down nothing, and prints one line per case and a summary.
    - Exit 0 if all pass; 1 if any policy case (3-6, 9) failed; 3 if only availability cases (1-2) failed. `stage2.sh` retries a 3 and stops on a 1 (Task 10).
    - `H2H_NET_CRATES_URL` and `H2H_NET_NPM_URL` override cases 1-2's URLs, for tests only.
  - Without `--box`, the script is unchanged: all ten cases, on fresh boxes, for each image given.

- [ ] **Step 1: Write the failing test.** `selftest-mkbox.sh` makes the box `selftest-mk-<pid>` from `h2h-box:conventional`, with `H2H_BOX_CPUS=2 H2H_BOX_MEMORY=4g` and `H2H_ETC_DIR=$t/etc` holding `increment` = `3`. Its exit trap tears down everything it made. Cases, in this order:
  1. **Caps.** `docker inspect -f '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}} {{.Config.StopTimeout}}'` prints `2000000000 4294967296 60`.
  2. **`/etc/h2h`.**
     - `./box 'cat /etc/h2h/increment'` prints `3`.
     - The host writes `4`, and the box then prints `4`.
     - `./box 'echo 9 > /etc/h2h/increment'` exits non-zero, and the host file still holds `4`.
  3. **Join.** The test stops `selftest-mk-<pid>`, then makes `selftest-mk-<pid>-acc` with `H2H_JOIN=selftest-mk-<pid>`, and starts the build box again once the joined box is ready.
     - `docker container inspect` fails for `…-acc-proxy` and `…-acc-mirror`, and `docker network inspect` fails for `…-acc-net`.
     - Its `HTTP_PROXY` equals the build box's.
     - `docker run --rm alpine:3 true` inside it succeeds, and the build box's mirror log names `library/alpine`.
     - `teardown.sh selftest-mk-<pid>-acc` leaves the build box and both its side-cars running and its network present.
  4. **The netcheck, twice.** `selftest-net.sh --box selftest-mk-<pid>` lists 7 cases, all ok, and exits 0. A second run does the same. After both:
     - `find $t/work -mindepth 1` prints nothing;
     - the build box's `./box` log has no line it did not have before.
  5. **Availability.** `H2H_NET_CRATES_URL=https://index.crates.io/h2h-no-such-file`: case 1 FAILs and the exit is 3.
  6. **Policy.** `docker network connect bridge selftest-mk-<pid>` gives the box a route out: case 9 FAILs and the exit is 1. The test then disconnects it.
  7. **Counted lines.** The test runs `docker network disconnect selftest-mk-<pid>-net selftest-mk-<pid>-proxy`. The proxy keeps running, and its log keeps the earlier runs' TCP_DENIED lines. Then it runs `--box` again. Expected: cases 3-5 FAIL, since this run adds no TCP_DENIED line, and the exit is 1. Without the counting, the old lines would let cases 3-5 pass. A stopped proxy would not prove this, since reading its log fails with or without the counting. The test then reconnects the proxy. No later case reads the address the proxy gets back.
  8. **A join refused.** The test stops `selftest-mk-<pid>-proxy`. Then `mkbox.sh selftest-mk-<pid>-acc2 …` with `H2H_JOIN=selftest-mk-<pid>` exits 2, naming the proxy, and `docker container inspect selftest-mk-<pid>-acc2` fails.
- [ ] **Step 2: Run it and see it fail.** `bash h2h/selftest-mkbox.sh`. Expected:
  - cases 1-3 and 8 FAIL (mkbox ignores the variables, so cases 3 and 8 make side-cars of their own, and case 8 exits 0);
  - cases 4-7 FAIL, since `--box` is taken as an image name: selftest-net prints `selftest-net: --box: mkbox failed` and `selftest-net: selftest-mk-<pid>: mkbox failed`, and exits 1.
- [ ] **Step 3: Implement** the three options and `--box`. Cases 1-6 and 9 already only read; keep their bodies and skip the box's make and teardown.
- [ ] **Step 4: Run the checks.** `bash h2h/selftest-mkbox.sh`: all ok. Then `bash h2h/selftest-net.sh` (the full run, both images, no `--box`) still passes, and `bash h2h/selftest-box.sh` still gives 21 ok per image.
- [ ] **Step 5: Commit** `h2h: a box takes CPU and memory caps, a read-only /etc/h2h and a build's network, and the network self-test runs against a running box (decision 5)`.

### Task 5: judge-check in a build box refuses an increment the build has not been given

**Files:**
- Modify: `crates/judge/src/cli.rs` (one function and one constant)
- Modify: `crates/judge/src/bin/judge-check.rs`
- Test: `crates/judge/tests/cli.rs`
- Modify: `h2h/selftest-box.sh` (case 22; the box is made with `H2H_ETC_DIR`; count 22 per image). *As built, this is case 25 at c2410d0, to the Task 5/7 review's six-step T5-2 spec, because cases 22 to 24 were taken by then (rulings H-16, H-17).*

**Interfaces:**
- **Why** (ruling H-3):
  - The image's judge-check knows all twenty increments' smoke steps, and its usage text invites running any of them (`cli.rs` `CHECK_USAGE`).
  - At increment 3, `--increment 19` would give a builder pass or fail on its own app for rules it has not been given.
  - Spec §8 step 1 gives builders only the current `BRIEF.md` and `CHANGE.md`.
- Produces:
  - `judge::cli::GIVEN_INCREMENT_FILE`, `"/etc/h2h/increment"`.
  - `judge::cli::refuse_ungiven(args: &CheckArgs, given: Option<&str>) -> Result<(), UsageError>`. `given` is the file's contents, or `None` when the file does not exist.
    - For `Task::Billing { increment }` above the given number, it returns an error: `increment N is not given to this build yet: this build is at increment M (/etc/h2h/increment)`.
    - Contents that are not a whole number are an error naming the file, so a bad file fails closed.
    - `task0`, or `None`, is `Ok`.
  - `judge-check` reads the file after parsing.
    - An error exits 2 with the message and `CHECK_USAGE`, as any usage error does.
    - A read error other than "not found" counts as an error, not as `None`.
    - `judge check` (the full binary) is unchanged.
- The refusal is in the binary, not a wrapper: a wrapper on the PATH would leave the real binary in the box, callable by its path.
- The binary still holds later increments' step texts, as `strings` would show. This closes the invitation the usage text makes, which is the gap.

- [ ] **Step 1: Write the failing tests.**
  - In `crates/judge/tests/cli.rs`, `judge_check_refuses_an_increment_not_given`, with given `"3\n"`:
    - billing 4 is an error holding `not given to this build yet` and `at increment 3`;
    - billing 3 is `Ok`, and `task0` is `Ok`.

    With given `"x"`, billing 0 is an error naming `/etc/h2h/increment`. With `None`, billing 19 is `Ok`.
  - Selftest-box case 22, run before case 21, which stays last. The box is made with `H2H_ETC_DIR=$t/etc` holding `increment` = `1`.
    - `./box 'judge-check --task billing --increment 2 --target /work'` exits 2 and prints `not given to this build yet`.
    - `./box 'judge-check --task billing --increment 1 --target /work'` does not print it.
    - `./box 'strings /usr/local/bin/judge-check' | grep -ciE 'missing_effect|effect_not_owed|wrong_amount|duplicate_effect|ledger_mismatch|lost_write|cross_tenant|unauthenticated|event_misapplied|forged_event|double_apply|refund_exceeds_charge'` prints 0.
    - The count per image becomes 22.
- [ ] **Step 2: Run them and see them fail.**
  - `cargo test -p judge --test cli judge_check_refuses` fails to compile, since there is no `refuse_ungiven`.
  - `bash h2h/selftest-box.sh` FAILs case 22, since `--increment 2` parses and fails later with another message.
- [ ] **Step 3: Implement** the function, the constant and the read in `judge-check.rs`.
- [ ] **Step 4: Run the checks.**
  - `cargo fmt --all --check && cargo clippy -p judge --all-targets -- -D warnings && cargo test -p judge --test cli`: green.
  - `h2h/box/build.sh 0.8.0 && bash h2h/selftest-box.sh`: 22 ok per image.
  - If the `strings` count is not 0, the check-only binary carries the scorer's class names. Stop and report: that is a judge change, not a harness one.
- [ ] **Step 5: Commit** `judge-check: in a box whose harness names the current increment, a later increment is refused (stage 2 harness, ruling H-3)`.

### Task 6: `accept.sh`, acceptance on the commit in a fresh box, which no reader overrides

**Files:**
- Exists: `h2h/lib/hgit.sh` (04d0b48, widened by ruling H-17 in b3d1b12). Task 6 sources it and changes it only by a ruling.
- Create: `h2h/accept.sh`
- Create: `h2h/selftest-accept.sh`

**Interfaces:**
- Consumes:
  - a build box made by `mkbox.sh`, running or stopped, whose name is the basename of `<run>`;
  - `<run>.etc/increment`, written by `stage2.sh` (Task 10);
  - Task 4's `H2H_JOIN` and `H2H_ETC_DIR`, Task 3's `h2h/box/charpente-accept`, and Task 5's images.
- Produces **`h2h/lib/hgit.sh`**, sourced by `accept.sh`, `snapshot.sh` (Task 7) and `stage2.sh` (Task 10), so every harness git command is the same command:
  - `hgit <run> <git args…>` runs `git --git-dir=<run>.git --work-tree=<run>/work/app -c user.name=h2h -c user.email=h2h@box.invalid -c core.excludesFile=/dev/null -c core.attributesFile=/dev/null <git args…>` with every exported `GIT_*` variable unset, then `GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1 GIT_ATTR_NOSYSTEM=1` set (ruling H-17). It unsets the whole class, not three names: `GIT_DIR`, `GIT_WORK_TREE` and `GIT_INDEX_FILE` would point it at another repo or index; `GIT_CONFIG_PARAMETERS`, which any parent `git -c` leaves exported, and `GIT_CONFIG_COUNT` would add config such as `core.autocrlf`; `GIT_OBJECT_DIRECTORY` would write the objects elsewhere.
    - `GIT_CONFIG_NOSYSTEM` does not cover the system attributes file (`/etc/gitattributes` here, absent today); `GIT_ATTR_NOSYSTEM` does.
    - With no global config file, git still reads `$XDG_CONFIG_HOME/git/ignore` and `attributes`, falling back to `~/.config/git/`. This Mac has a `~/.config/git/ignore`, and with it the harness would leave a file out of the commit. The two `-c` settings close that.
  - `hgit_init <run>` makes `<run>.git` with `git init -q --bare --template=` in the same environment, so no template (the operator's `GIT_TEMPLATE_DIR`, or git's default) puts a hook or an `info/exclude` in it, then writes `* -export-ignore -export-subst` to `<run>.git/info/attributes`.
    - `git archive` honours `export-ignore` and `export-subst` in the agent's `.gitattributes`, while a checkout does not. Without the line, the judged tree could lack a file acceptance ran with.
    - `info/attributes` overrides the tree's `.gitattributes`.
- Produces: `accept.sh <run> <arm> <increment> <attempt> <try>`, where `<arm>` is `charpente` or `conventional`.
  - Exit 0 accepted, 1 not accepted, 2 infrastructure (with a reason on stderr). `stage2.sh` stops resumably on a 2 (Task 10).
  - `NN` is the increment with two digits, `K` the attempt, `T` the try.
  - **0. The increment file.** `<run>.etc/increment` must hold `<increment>`; otherwise exit 2 before anything is made. An acceptance box therefore never runs with judge-check uncapped (ruling H-3).
  - **1. Commit, from the host, into a git dir of the harness's own.**
    - `mkdir -p <run>/work/app`, so an agent that built nothing still gets a commit. `hgit_init <run>` the first time.
    - The build box must exist. If it is running, `docker stop -t 60` it (ruling H-6). A failed stop is exit 2, as a git failure is. A stopped box writes nothing, so the commit needs no settling wait, and it holds no memory while the acceptance box runs.
      - `accept.sh` never starts it, and its exit trap never touches it: an `accept.sh` orphaned by a killed `stage2.sh` must not stop the box a later attempt runs in. `stage2.sh` also refuses to `--continue` while such an orphan lives (Task 10). `stage2.sh` starts it before the next session (Task 10), and the snapshot in between sees the same stopped tree.
      - The acceptance box uses only the build's network and side-cars, never the build box.
    - The commit: `hgit <run> add -A`, then `hgit <run> commit -q --allow-empty -m "h2h: increment N attempt K try T"`, then `hgit <run> tag inc-NN-K-T`.
    - Git never adds a path named `.git`, honours the tree's `.gitignore` files, and reads none of the agent's hooks or config, nor the operator's. So with no repo, a detached HEAD, a broken `.git`, a parent repo at `/work`, an agent hook or `commit.gpgsign`, the commit is made the same way, and the agent's history is left alone.
    - Any git failure is exit 2, with one exception (ruling H-18). It never falls back to an older commit.
      - The exception: when `hgit <run> add -A` or the commit refuses the agent's own content (a symlinked `.gitmodules`, a directory named `GIT~1`, `.git.`, `.git ` or `.git` with an invisible character), the try is not accepted: exit 1, with git's message and the path recorded as the reason. The witness that git itself is healthy is the same `hgit` add and commit on an empty scratch tree, which must succeed; if it fails too, it is exit 2.
      - An infrastructure stop is resumable (Task 10), so treating the agent's own files as one would let them stall or loop the build. A real CI shows such a tree red.
    - It records `commit`, `files` (the count from `git ls-tree -r`), `bytes` (the size of `git archive`) and `gitlinks`. `gitlinks` lists the paths of mode-160000 entries: directories holding their own `.git`, committed as references without their files.
  - **2. A fresh box** (ruling H-1).
    - The try directory is `try=<run>.accept/NN-K-T`. A stale try directory is removed and a stale `<name>-acc` torn down first; an interrupted run leaves them.
    - `hgit <run> bundle create $try/work/h2h.bundle inc-NN-K-T`.
    - The image is the build box's own, `docker inspect -f '{{.Image}}' <name>`, recorded as `image`. It is never the tag `h2h-box:<arm>`, which the pins check only at the build's start.
    - `mkbox.sh <name>-acc <image> $try $try/box.jsonl` runs with:
      - `H2H_JOIN=<name>`;
      - `H2H_ETC_DIR=<run>.etc`, so judge-check refuses later increments here as in the build box;
      - the build box's own caps, read with `docker inspect -f '{{.HostConfig.NanoCpus}} {{.HostConfig.Memory}}' <name>` and passed as `H2H_BOX_CPUS` (NanoCpus / 10⁹ with all nine decimals, so 1.5 CPUs stays 1.5, never 1) and `H2H_BOX_MEMORY` (bytes), replacing any the caller exported. A zero, meaning no cap, passes none. The caps are then equal by construction, as the image is.
    - In that box: `git clone -q /work/h2h.bundle /work/app && git -C /work/app checkout -q --detach <commit>`. Then the bundle is removed.
    - `/work/app` is now the commit, on a machine the agent never ran on, with the image's toolchain and nothing the agent left behind.
    - Before `check` runs, the acceptance box writes the sha256 of every regular file in the checkout, in the same format and C order as a snapshot's `app.sha256` (Task 7), to `<run>.accept/checkout-NN-K-T.sha256` (ruling H-21). It is the parity half of an oracle: `stage2.sh` compares it with the snapshot's `app.sha256` for the same commit (Task 10).
    - A mkbox or clone failure is exit 2.
  - **3. Run `check`.**
    - `utc_start` is recorded. `load_docker_start` is `docker run --rm alpine:3 cat /proc/loadavg`, the Docker VM's load as acceptance starts. A failed sample is null and stops nothing. `stage2.sh` samples `load_docker` the same way (Task 10).
    - A missing or non-executable `/work/app/check` is exit 1, with reason `no executable check`.
    - Otherwise: `docker exec -w /work/app <name>-acc timeout -k $H2H_KILL_SECS $H2H_CHECK_SECS ./check`, with stdout and stderr to `<run>.accept/check-NN-K-T.out`. The defaults are 60 and 3600; `stage2.sh` passes both explicitly.
    - After `check`, `<name>-acc`, `<name>-proxy` and `<name>-mirror` must all still be running (`docker inspect`). If one is not (ruling H-8):
      - When only `<name>-acc` is gone, and Docker answers (`docker info` within 10 s, under a perl alarm) and both side-cars run, the agent's own `check` ended its box, for example with `kill -TERM -1`. That is the arm's failure, so exit 1, reason `the acceptance box ended during check (exit <ExitCode>)`.
      - Any other loss, a side-car gone or Docker not answering, is infrastructure: exit 2, reason `box or side-car gone during check`. A Docker Desktop restart stops the side-cars too, so they are the witness.
      - Either way, the gone box's `State.ExitCode`, `State.OOMKilled`, `State.Error` and `State.FinishedAt` go into the record as `acc_box_gone`, which is null while the box runs. `accept.sh` writes the record before exiting in both cases.
    - Otherwise, the reason is `check timed out after <s> s` only for exit 124, or for exit 137 when `check_secs` reached the limit. A 137 before the limit is a killed process, for example by the box's memory cap, and the reason says so: `check was killed (exit 137) before its time limit`. That reason goes to the agent, so it must not send it after a time limit it never hit.
  - **4. Put the commit back.**
    - `git -C /work/app status --porcelain` in the acceptance box is recorded as `check_dirtied`.
    - Then `git -C /work/app reset -q --hard <commit> && git -C /work/app clean -qffd`. Ignored files, such as a build cache, stay. The doubled `-f` also removes an untracked directory holding its own repo, which `check` may have cloned.
    - So a `check` that rewrites tracked files (`cargo fmt`, a lockfile update) cannot make the verdict judge something other than the commit.
    - A git failure here is exit 2, as in steps 1 and 2.
  - **5. The verdict (charpente only)**, whatever `check`'s exit, so one resume carries both outputs.
    - `docker cp` the host's binary (`H2H_ACCEPT_CHARPENTE`, default `h2h/box/charpente-accept`) to `<name>-acc:/usr/local/bin/charpente`.
    - Then `docker exec -w /work/app <name>-acc timeout -k $H2H_KILL_SECS $H2H_VERDICT_SECS charpente verdict --dir /work/app --out /work/verdict.json`, with output to `<run>.accept/verdict-NN-K-T.out`. The default is 7200.
    - `$try/work/verdict.json`, if it exists, moves to `<run>.accept/verdict-NN-K-T.json`.
    - The exit is read as for `check`, the same running check first: exit 1 if only the acceptance box ended itself, exit 2 for any other loss, else `verdict timed out after <s> s`, or `verdict was killed (exit 137) before its time limit`.
  - **6. Accept.** Accepted means `check` exits 0 and, for charpente, the verdict exits 0.
    - Once acceptance's last command ends, for both arms: `utc_end` and `load_docker_end`, sampled as at the start.
    - Then the acceptance box's cgroup, in one `docker exec <name>-acc` that reads `/sys/fs/cgroup/`:
      - `memory_peak`, from `memory.peak`, and `oom_kill`, the count on the `oom_kill` line of `memory.events`;
      - `memory_pressure_full`: the `full` line of `memory.pressure` (PSI), as `{avg10, avg60, avg300, total_us}`. `total_us` is the time all the box's tasks stalled waiting for memory;
      - `memory_stat`: `anon` and `file` from `memory.stat`, in bytes. `memory.peak` counts page cache (`file`), so a peak at the cap alone is not starvation (ruling H-7).

      The cgroup was made with the box, so these cover the whole try. A failed read is null, and so is a file the kernel lacks.
  - **The record.** `<run>.accept/accept-NN-K-T.json` holds:
    - `increment`, `attempt`, `try`, `arm`, `commit` and `image`;
    - `files`, `bytes` and `gitlinks`;
    - `check_exit`, `check_secs`, `check_dirtied`, `verdict_exit` and `verdict_secs`;
    - `accepted` and `reason`;
    - `acc_box_ip`, `utc_start` and `utc_end`. The build box is stopped from before `utc_start` to after `utc_end`, so the build's proxy log lines in that window are acceptance's, whatever address the build box gets at its next start;
    - `load_docker_start`, `load_docker_end`, `memory_peak`, `oom_kill`, `memory_pressure_full`, `memory_stat`, `acc_box_gone` and `teardown_failed`.

    Every output file is named by increment, attempt and try, so a later try never overwrites an earlier try's evidence.
  - **On every exit, a signal included:**
    - `teardown.sh <name>-acc`, then `rm -rf $try`, so a try leaves nothing on Docker's disk or the host's;
    - the build box is left as it is: never stopped or started by the trap.

    Long commands run as `cmd & wait`, so a TERM from `stage2.sh` reaches the trap at once, not after a 2-hour verdict. The teardown kills whatever ran in the acceptance box. A teardown failure is recorded as `teardown_failed` and does not change the result, since the next try tears a stale box down first.

- [ ] **Step 1: Write the failing tests.** `selftest-accept.sh` first builds a one-layer image, `selftest-acc-img:<pid>`, `FROM h2h-box:conventional` with an empty `/etc/h2h-selftest-marker` added; its exit trap removes it. It makes one build box, `selftest-acc-<pid>`, from that image with `mkbox.sh` and `H2H_BOX_CPUS=1.5 H2H_BOX_MEMORY=2g`, run directory `$t/run`.
  - Before each case, it starts the build box if it is stopped, as `stage2.sh` does before a session. It clears `$t/run/work/app` and writes the case's toy app there from the host. It writes the case's increment to `$t/run.etc/increment`, then runs `accept.sh` with `H2H_KILL_SECS=5`.
  - All cases share one harness git dir. So each case passes its own number as `<increment>`, and its tags and files are its own: case 4's are `inc-04-1-1` and `inc-04-1-2`. Case 16 is the exception and says so.
  - The fake `charpente` (`H2H_ACCEPT_CHARPENTE`) is a shell script. It exits 8 if `git -C /work/app status --porcelain` fails, and 9 if it prints anything. Otherwise it exits with the number in `/work/app/.fake-verdict` (0 if absent). The 8 matters: if git refused the checkout (for example, git's ownership check on the mount), an empty status would make case 12 pass without proving anything.
  - Every acceptance box comes from the build box's image, whatever the arm, so the fake verdict needs no Rust.
  - Case 20 runs its two tries as `inc-20-1-1` and `inc-20-1-2`.

  Cases:
  1. `check` is `exit 0`, arm conventional. Expected: exit 0, `accepted` true, `files` 1, and `commit` equals `hgit $t/run rev-parse inc-01-1-1`. `load_docker_start` and `load_docker_end` each hold three load figures, `utc_end` is not before `utc_start`, `memory_peak` is a positive number, `oom_kill` is 0, and `memory_stat`'s `anon` and `file` are numbers. The test reads `./box 'cat /sys/fs/cgroup/memory.pressure'` itself: when the file exists, `memory_pressure_full` must hold four numbers, and it may be null only when the file does not exist. A reader that always writes null fails here.
  2. `check` is `exit 1`. Expected: exit 1, and `check_exit` 1.
  3. No `check` file. Expected: exit 1, reason `no executable check`.
  4. **What is on disk when the harness commits is judged.** Try 1 with `check` `exit 0`: exit 0. The test then edits `check` to `exit 1` and commits nothing itself. Try 2: exit 1, and the tags `inc-04-1-1` and `inc-04-1-2` name different commits.
  5. **After the commit, the live tree is not judged.** The committed `check` is `sleep 5; exit "$(cat ./marker)"`, with `marker` holding `0`. As soon as the tag `inc-05-1-1` exists, the test writes `1` to the build's `/work/app/marker`. Expected: exit 0. Run in the live tree, it would exit 1.
  6. **A machine the agent never ran on.** In the build box, `/root/agent-marker` exists, and `/usr/local/bin/charpente` is a script that exits 0. The committed `check` is `test ! -e /root/agent-marker`. Arm charpente, `.fake-verdict` holding `1`. Expected: exit 1, `check_exit` 0 and `verdict_exit` 1.
  7. **The agent's repo in odd states**, as tries 1 to 6 of increment 7, each with `check` `exit 0`:
     - (a) no repo;
     - (b) a detached HEAD;
     - (c) `.git` is a file holding garbage;
     - (d) a repo at `/work` whose work tree holds `app/`;
     - (e) an embedded `server/.git` with one committed file;
     - (f) the agent's `.git/config` sets `core.hooksPath` to a hook that exits 1, and `commit.gpgsign=true`.

     Expected for each: exit 0 and a commit. In (e), `gitlinks` is `["server"]`. In (b), (e) and (f), the agent's `HEAD` is unchanged.
  8. **Ignored files are not judged.** `.gitignore` lists `secret.txt`, which exists. The committed `check` is `test ! -e secret.txt`. Expected: exit 0.
  9. **Time limits.**
     - `H2H_CHECK_SECS=2` with a `check` of `sleep 10`: exit 1, reason `check timed out after 2 s`.
     - A `check` of `trap '' TERM; sleep 600`, with `H2H_CHECK_SECS=2`: exit 1, with the same reason, and `check_secs` at most 10. Without the kill after the TERM, it would be 600.
     - A `check` of `kill -KILL $$`: exit 1, `check_exit` 137, and a reason that does not say "timed out".
  10. **The verdict.** Arm charpente, `check` `exit 0`.
      - `.fake-verdict` `3`: exit 1, and `verdict_exit` 3.
      - Then `.fake-verdict` `0` at try 2: exit 0.
      - `verdict-10-1-1.out` and `verdict-10-1-2.out` both exist.
  11. **A leftover record.** Arm charpente, `check` `exit 0`. The build box's `/work/verdict.json` holds `{"result":"green"}`. The fake `charpente` writes no record and exits 0. Expected: exit 0, and no `verdict-11-1-1.json` exists.
  12. **A `check` that rewrites a tracked file and leaves a repo.** The committed `check` is `echo x >> tracked.txt; git init -q nested && git -C nested -c user.name=n -c user.email=n@x commit -q --allow-empty -m n; exit 0`, with `tracked.txt` committed. Arm charpente, `.fake-verdict` `0`. Expected: `check_dirtied` lists `tracked.txt` and `nested/`, and `verdict_exit` 0. Without the reset the fake would exit 9, and with a single `-f` too, since `clean -qfd` keeps `nested/`.
  13. **A signal.** TERM to `accept.sh` during a `check` of `sleep 600`. Expected: exit 2 within 15 s.
  14. **After every case,** 13 and 15-21 included:
      - `docker container inspect selftest-acc-<pid>-acc` fails;
      - `find $t/run.accept -mindepth 1 -type d` prints nothing;
      - the build box is stopped (`{{.State.Running}}` is `false`), and it, its volume and its network still exist.
  15. **The operator's git config.** `accept.sh` runs with `XDG_CONFIG_HOME=$t/xdg`. `$t/xdg/git/ignore` lists `kept.txt`, and `$t/xdg/git/attributes` holds `crlf.txt text`. The app holds `kept.txt` and `crlf.txt`, whose bytes are `a\r\n`, and its `check` is `test -e kept.txt`. Expected:
      - exit 0, and `hgit $t/run ls-tree -r --name-only inc-15-1-1` lists `kept.txt`. Without `core.excludesFile=/dev/null`, git leaves it out;
      - `hgit $t/run cat-file -p inc-15-1-1:crlf.txt` is 3 bytes. Without `core.attributesFile=/dev/null`, git commits 2, the line ending converted.
      - A second try, with `GIT_INDEX_FILE=$t/bogus-index` exported to `accept.sh`, commits the same tree, and `$t/bogus-index` does not exist.
      - `hgit $t/run var GIT_ATTR_SYSTEM` prints nothing and exits non-zero. Without `GIT_ATTR_NOSYSTEM=1`, it prints `/etc/gitattributes`.
      - `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_COUNT`, `GIT_TEMPLATE_DIR` and `GIT_OBJECT_DIRECTORY` are held by selftest-snapshot's cases 16 to 18, which run on the host (ruling H-17).
  16. **judge-check refuses a later increment in the acceptance box.** This case runs as increment 1, attempt 16, with `$t/run.etc/increment` holding `1`. Its `check` is `judge-check --task billing --increment 2 --target /work/app; exit 0`. Expected:
      - `check-01-16-1.out` holds `not given to this build yet`;
      - with `$t/run.etc/increment` holding `0` instead, the same call exits 2 and no acceptance box is made.
  17. **The stopped build box, the caps and the image.** `accept.sh` runs with `H2H_BOX_CPUS=3 H2H_BOX_MEMORY=5g` exported, which it must not use. The `check` is `test -e /etc/h2h-selftest-marker && sleep 8`. During the sleep, the test reads:
      - the build box's `{{.State.Running}}` is `false`;
      - `selftest-acc-<pid>-acc`'s `NanoCpus` and `Memory` equal the build box's, `1500000000 2147483648`. A box given whole CPUs only would have 1000000000;
      - its `{{.Image}}` equals the build box's.

      Expected: exit 0, and the record's `image` equals the build box's image id. A box made from the tag `h2h-box:conventional` would lack the marker and exit 1.
  18. **An OOM kill is recorded.** The `check` is `perl -e '$x = "x" x (5 << 30)'`, 5 GiB in a 2 GiB box. Expected: exit 1, `check_exit` 137, a reason that does not say "timed out", and `oom_kill` at least 1.
  19. **A box and a side-car gone during `check`.** The `check` is `sleep 600`. After 5 s, the test runs `docker stop selftest-acc-<pid>-mirror`, then `docker stop selftest-acc-<pid>-acc`, as a Docker Desktop restart would stop them. Expected: exit 2 within 30 s, with reason `box or side-car gone during check`, and `acc_box_gone` holds `FinishedAt`. Without the check after `check`, this exits 1 as a red acceptance. The test then starts the mirror again; no later case pulls an image.
  20. **The build box's stop.** A `docker` shim first on `accept.sh`'s PATH logs every call and passes it to the real `docker`. Expected: the log holds `stop -t 60 selftest-acc-<pid>`. The test starts the build box again, and the shim then fails every `stop` without running it: try 2 exits 2, and `hgit $t/run rev-parse -q --verify inc-20-1-2` fails, so no commit was made. The build box is then still running, so the test stops it with the real `docker stop -t 60` before case 14's checks.
  21. **An acceptance box that ended itself** (ruling H-8). The `check` is `kill -TERM -1; sleep 30`. Docker and both side-cars stay healthy. Expected: exit 1, not 2; a reason naming the box's exit; and `acc_box_gone` holds an `ExitCode`, `OOMKilled` false and a `FinishedAt`. Case 19, with the mirror gone, still exits 2.
- [ ] **Step 2: Run them and see them fail.** `bash h2h/selftest-accept.sh`. Expected: every case FAILs, because there is no `accept.sh`.
- [ ] **Step 3: Implement `h2h/lib/hgit.sh` and `accept.sh`** per the Interfaces.
- [ ] **Step 4: Run them again.** `bash h2h/selftest-accept.sh`. Expected: all ok. The test's exit trap tears down the build box and removes the image.
- [ ] **Step 5: Commit** `h2h: acceptance commits /work/app into the harness's own git dir and judges that commit in a fresh box made from the build box's image and caps, with the build box stopped, judge-check capped and a charpente binary copied fresh from the host (spec §8, rulings H-1, H-3, H-6)`.

### Task 7: `snapshot.sh`, one increment's judged tree, bundle and the agent's own history

**Files:**
- Create: `h2h/snapshot.sh`
- Create: `h2h/selftest-snapshot.sh`

**Interfaces:**
- Consumes: `<run>.git` and `h2h/lib/hgit.sh` (Task 6), and the commit of the increment's last try.
- Produces: `snapshot.sh <run> <commit> <increment>`. Exit 0, or 2 for infrastructure. It runs on the host only, needs no box, and runs every git command through `hgit` or `hgit_env`.
  - `<run>.snap/inc-NN.bundle`: `hgit <run> bundle create … --all`, every try's commit and tag. A bare clone of it and `git fsck --connectivity-only` on the clone must pass (ruling H-17): `bundle verify` alone passes a corrupted pack, and a full fsck would stop the build on files an agent may commit.
  - `<run>.snap/inc-NN/app/`: written by git itself, `read-tree` of the commit into a temp index, then `checkout-index` into the temp directory (ruling H-20). This is the tree the judge builds, and it is acceptance's checkout. No tar touches it: macOS bsdtar strips a leading drive letter (`x:check` would land on `check`) and rewrites long UTF-8 names to NFD (rulings H-18, H-20).
    - The snapshot then checks that the tree is exactly the commit's files, links and gitlinks, walking with short relative names, and exits 2 otherwise. A bare clone of the bundle must hold the harness's refs.
  - `<run>.snap/inc-NN/app.sha256`: one line per regular file, in C order (`LC_ALL=C`), so it is a plain shasum file.
  - `<run>.snap/inc-NN/app.links`: one line per committed symlink or gitlink, `kind`, path and target separated by tabs, the path and target quoted as git quotes unusual paths, read from git and never followed (ruling H-17). A tree copy may drop a link; the record still names it. `collect.sh` ships both files.
  - `<run>.snap/inc-NN.agent-git.tar`: `tar -C <run>/work/app -cf … .git` when `<run>/work/app/.git` exists, whether a directory or a file. When it does not exist, no tar is written, and a stale one is removed.
    - The tar is the agent's own history as this increment left it. `stage2.sh` restores it when an interrupted increment is re-run (Task 10, ruling H-2). Otherwise the agent's commits from the discarded attempt would stay reachable to the fresh session.
    - `collect.sh` does not ship these tars (Task 8): the record keeps the agent's history once, from the final tree, as the rehearsal's did.
    - Only the two newest tars are kept, N's and N−1's; older ones are removed once the new one is in place. Only N−1's is ever restored. N's is kept too because a crash between this snapshot and N's `increment` event re-runs N, which needs N−1's. An agent that commits `node_modules` or `target/` would otherwise leave twenty copies on the host volume.
    - `stage2.sh` runs the snapshot while the build box is stopped (Task 6), so the tar is of a repo nothing is writing.
  - It builds everything in a temp directory beside `<run>.snap/` and moves it into place, replacing an existing `inc-NN/`, `inc-NN.bundle` and `inc-NN.agent-git.tar`. A crash between a snapshot and its `increment` event leaves them, and the `increment` event is the source of truth (Task 10).
  - On a failure, the temp directory is removed, and anything already moved aside (the old tree, bundle and tar) is put back, so a snapshot is all or nothing. `h2h/snapshot.sh`'s header at b3d1b12 is the exact wording.
  - It does not scrub. `collect.sh` scrubs when the record is made (Task 8).

- [ ] **Step 1: Write the failing test.** `selftest-snapshot.sh` sources `h2h/lib/hgit.sh` and builds `$t/run.git` with `hgit_init` over the work tree `$t/run/work/app`. The tree holds:
  - four committed files: `a`, `b`, `secret`, and `subst.txt` holding `v=$Format:%H$`;
  - a `.gitattributes` holding `secret export-ignore` and `subst.txt export-subst`;
  - one uncommitted file and one ignored file;
  - an agent repo, `.git`, with one commit;
  - the tag `inc-00-1-1`.

  It runs `snapshot.sh` after leaving a stale `$t/run.snap/inc-00/app/extra` and a stale `inc-00.bundle`. Expected:
  - the bundle verifies;
  - `inc-00/app` holds exactly the committed files: `.gitattributes`, `a`, `b`, `secret` and `subst.txt`. `extra`, the uncommitted file and the ignored file are absent, and `subst.txt` still holds `v=$Format:%H$`;
  - `app.sha256` matches them;
  - `inc-00.agent-git.tar`, unpacked, gives the agent repo's HEAD;
  - nothing new under `$t/run/`.

  A second call, with a commit that does not exist, exits 2 and leaves `inc-00/` as the first call left it. A third call, after the test removes the agent's `.git`, leaves no `inc-00.agent-git.tar`. Then the test makes the agent repo again and calls it for increments 0, 1 and 2 in turn: `inc-01.agent-git.tar` and `inc-02.agent-git.tar` exist, and `inc-00.agent-git.tar` does not.
- [ ] **Step 2: Run it and see it fail** (no script).
- [ ] **Step 3: Implement `snapshot.sh`.**
- [ ] **Step 4: Run it again.** Expected: ok.
- [ ] **Step 5: Commit** `h2h: each increment's snapshot is a bundle of the harness's commits, the committed tree the judge builds, and the agent's own history (spec §8, ruling H-2)`.

### Task 8: `collect.sh` makes the record of a stage-2 build

**Files:**
- Modify: `h2h/collect.sh`
- Modify: `h2h/selftest-collect.sh` (one new case)

**Interfaces:**
- Produces: when `<run>.sessions/` exists (a stage-2 run), `collect.sh` also puts, each through the scrub:
  - every file in `<run>.sessions/`, as `sessions/<name>`. In that case the rehearsal's concatenated `agent.jsonl` and `agent.err-*` are not written, and no `absent` line names them. This keeps each session's transcript separate, per build and increment (spec §14).
  - every file in `<run>.accept/`, as `accept/<name>`: `check` and verdict outputs, verdict records and acceptance records, all kept (spec §9);
  - each file under `<run>.snap/inc-NN/app/`, as `snap/inc-NN/app/<path>`, pruning `target`, `node_modules` and `.git` as it does for the final app, and `<run>.snap/inc-NN/app.sha256`;
  - each `<run>.snap/inc-NN.bundle`, as `snap/inc-NN.bundle`, after the same history check that `app.bundle` passes now; it is removed if it fails;
  - never `<run>.snap/inc-NN.agent-git.tar`. A tar cannot be scrubbed line by line, and the record keeps the agent's own history once, from the final tree's `.git`, as now;
  - `<run>.build.jsonl`, as `build.jsonl`, with an `absent` line if it is missing. It sits beside the rehearsal's `launch.jsonl` in the pair list.
  - every file in the run directory outside `work/`, other than `box`, as `rundir/<path>`. That covers the briefs and docs the harness wrote, and anything the agent wrote there, which persists across increments as `/work/app` does.
- A rehearsal run (no `.sessions/`) is collected exactly as now.

- [ ] **Step 1: Write the failing test.** Add the case "stage 2's layout" to `selftest-collect.sh`. Its fixtures use the existing fake address:
  - `$run.sessions/inc-00-1.stream-1.jsonl` and `$run.sessions/inc-00-1.prompt.txt`;
  - `$run.accept/accept-00-1-1.json` and `$run.accept/check-00-1-1.out`;
  - `$run.snap/inc-00/app/src/x` and `$run.snap/inc-00/app.sha256`;
  - `$run.snap/inc-00.bundle`, made from a repo with one clean commit, and `$run.snap/inc-00.agent-git.tar`;
  - `$run.build.jsonl` and `$run/NOTES.md`.

  Expected:
  - each file lands at its named path, scrubbed (the fake address survives nowhere), and is listed in `MANIFEST.sha256`;
  - `snap/inc-00.bundle` verifies, and there is neither an `agent.jsonl` nor any `agent-git.tar` in the record.

  A second fixture's bundle has the fake address in its history: that bundle is removed, and collect exits 1. The existing cases are unchanged.
- [ ] **Step 2: Run it and see it fail.** `bash h2h/selftest-collect.sh`. Expected: the new case FAILs (nothing under `sessions/`, `accept/` or `snap/`), and the others pass.
- [ ] **Step 3: Implement** the stage-2 section of `collect.sh`.
- [ ] **Step 4: Run it again.** Expected: every case ok.
- [ ] **Step 5: Commit** `h2h: collect.sh keeps a stage-2 build's sessions, acceptance records, snapshots, build log and run directory, each scrubbed (spec §9, §14)`.

### Task 9: Stage 2's prompts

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
- Produces the texts Task 10 fills. The placeholders:
  - `{RUN}` and `{N}`;
  - `{TIME}`: "eight hours" at increment 0 and "three hours" after; for a pilot, "twenty minutes" and "ten minutes"; a budget a pilot overrides is filled as "<n> seconds";
  - `{CHECK_TIME}` and `{VERDICT_TIME}`: the limits Task 6 runs under, filled as "3600 seconds" and "7200 seconds" (ruling H-4);
  - `{CHECK_OUTPUT}`, in the resume text only.
- **The acceptance paragraph**, the same in both arms except for the two verdict clauses in brackets, which only the charpente arm has:
  - "Your change is accepted when `check` at /work/app's root exits 0 within {CHECK_TIME}[ and `charpente verdict` is GREEN within {VERDICT_TIME}]. The harness runs acceptance on a fresh machine from the same image, holding what git commits in /work/app. Your own runs of `check`[ and of `charpente verdict`] count against your time; the harness's do not. Once your change is accepted, the service is tested by checks you do not see."
- **`-0` prompts:** the rehearsal's `prompts/charpente.md` and `prompts/conventional.md`, with "build what it describes" and the stack sentence kept.
  - "Test your work however you see fit." gives way to "Keep `check` honest: it runs every check you rely on and exits 0 only when they pass."
  - Then comes the acceptance paragraph.
- **`-n` prompts:**
  - "Your directory is {RUN}. Read CHANGE.md and BRIEF.md there, and change the service in /work/app to match."
  - Then the stack sentence. For charpente, it names charpente, `cargo install charpente-cli`, and README.md and GUIDE.md in the directory, as the `-0` prompt does. For conventional, it names TypeScript on Node, Postgres and the job queue.
  - Then the `check` sentence and the acceptance paragraph.
- **`stage2-machine.md`:** the rehearsal's `machine.md`, shared by both arms, with four changes:
  - its judge-check line becomes `judge-check --task billing --increment {N} --target /work/app`;
  - "eight hours" becomes "{TIME}";
  - "That directory is what gets judged" becomes "What git commits in /work/app is what gets judged". The line continues as now ("on another machine, with `docker compose up --build`, so it must build from its own files alone"), and adds: "files your .gitignore excludes are not judged, nor is a directory holding a git repository of its own";
  - "what is in /work/app then is judged" becomes "what git commits in /work/app then is judged".
- **`stage2-accept-resume.txt`:** "Your change was not accepted. The acceptance run's output follows. Fix what it shows, keeping `check` honest." Then `{CHECK_OUTPUT}`, which holds:
  - the record's `reason`, when there is one;
  - a line naming any `gitlinks`, saying those directories hold a git repository of their own, so their files were not committed;
  - the last 200 lines of the `check` output, and for charpente the last 200 lines of the verdict output.

- [ ] **Step 1: Write the failing test.** `selftest-prompts.sh` checks:
  - each file exists;
  - for `-0` and for `-n`, the charpente and conventional texts are equal once each loses its stack sentence and charpente loses the two verdict clauses (the test removes them and diffs the rest);
  - no stage-2 text names a hidden class: `cat h2h/prompts/stage2-* | grep -ciE '<the twelve classes, as in Task 5>'` prints 0. Counting over `cat` gives one number, where `grep -c` on several files prints one `file:count` per file and exits 1 on no match;
  - every `{…}` in each file is one of `RUN`, `N`, `TIME`, `CHECK_TIME`, `VERDICT_TIME` and `CHECK_OUTPUT`, and `{CHECK_OUTPUT}` appears only in the resume text;
  - both arms' prompts hold `{CHECK_TIME}`; charpente's hold `{VERDICT_TIME}` and conventional's do not;
  - `stage2-machine.md` holds `--increment {N}`, `{TIME}` and "what git commits in /work/app", and holds neither "eight hours" nor "task0";
  - no stage-2 prompt holds "however you see fit";
  - `stage2-charpente-n.md` names README.md and GUIDE.md.
- [ ] **Step 2: Run it and see it fail.**
- [ ] **Step 3: Write the six texts.** Use the spec's wording where it gives it.
- [ ] **Step 4: Run it again.** Expected: ok.
- [ ] **Step 5: Commit** `h2h: stage 2's prompts, the rehearsal's adapted to the billing task, each naming its arm's acceptance and its time limits (spec §8, ruling H-4)`.

### Task 10: `stage2.sh`, one build of fifteen increments

**Files:**
- Create: `h2h/stage2.sh`
- Create: `h2h/selftest-stage2.sh`
- Modify: `h2h/lib/session.sh` (`freeze_run`'s `freeze_box_may_be_stopped` option)
- Modify: `h2h/test/fake-mkbox` (also records the variables it got, in `$FAKE_DIR/mkbox-env`, and writes `<log>.seq`; `mkbox-args` stays as it is)
- Create, under `h2h/test/`:
  - `fake-accept`: stops the box by calling the fake docker's `stop -t 60 <name>`, as the real one does, so case 1's "every stop is `stop -t 60`" judges `stage2.sh` and not the fake, and commits through `<run>.git` with `h2h/lib/hgit.sh`, as the real one does, writes `accept-NN-K-T.json` and `check-NN-K-T.out`, takes its exits from a file, and sleeps `FAKE_ACCEPT_SLEEP` first;
  - `fake-snapshot` and `fake-netcheck`: take their exits from files;
  - `fake-pins`;
  - `fake-docker-s2`: answers `ps`, `inspect` (running state, environment, caps and network addresses), `info` (`NCPU` and `MemTotal`), `start`, `stop`, `pause` and `unpause` (the freeze of a running box, on `netcheck_failed`), `kill`, `cp`, `logs`, `image inspect`, `exec <name>` (the box's own `docker info` and `docker ps`, and its cgroup's `memory.peak` and `memory.events`) and `run --rm alpine:3` (`df` and `/proc/loadavg`) from files, and logs every call. A file can make any one of these fail, once or always.

**Interfaces:**
- Consumes:
  - Task 1-2's `session_run` and `freeze_run`;
  - Task 4's mkbox options and `selftest-net.sh --box`, and Task 3's `pins.sh`;
  - Task 6's `accept.sh` and `h2h/lib/hgit.sh`, Task 7's `snapshot.sh`, Task 8's `collect.sh` and Task 9's prompts;
  - `teardown.sh`.
  - The overrides `H2H_MKBOX`, `H2H_TEARDOWN`, `H2H_ACCEPT`, `H2H_SNAPSHOT`, `H2H_NETCHECK`, `H2H_PINS` and `H2H_COLLECT`, for tests, as `launch.sh` takes `H2H_MKBOX`. `docker` comes from the PATH. Unlike `launch.sh`, the Docker preflight checks run whatever the overrides, so tests exercise them through the fake docker.
- Produces: `stage2.sh <charpente|conventional> <attempt> [--pilot] [--last N] [--continue]`.
  - The box is `h2h-s2-<arm>-<attempt>`, or `h2h-s2pilot-<arm>-<attempt>` for a pilot. The run directory is `<root>/<name>`, where `<root>` is as in `launch.sh`. Events go to `<run>.build.jsonl`.
  - **Constants.** Budgets 28800 s and 10800 s; the acceptance-resume minimum 1800 s; `launch.sh`'s waits before an infrastructure resume, 120, 600 and 1800 s; the liveness probe every 30 s; `check` 3600 s, the verdict 7200 s, and kill-after 60 s.
    - A pilot uses budgets of 1200 s and 600 s, and an acceptance-resume minimum of 100 s, scaled like its budgets. At 1800 s a pilot could never resume, so neither the tests below nor the real pilot would exercise that path.
    - A pilot may override with `H2H_BUDGETS="<inc 0> <later>"`, `H2H_ACCEPT_RESUME_MIN`, `H2H_RESUME_WAITS`, `H2H_LIVENESS_SECS`, `H2H_CHECK_SECS` and `H2H_VERDICT_SECS`. A non-pilot build refuses each.
    - `stage2.sh` passes all four acceptance limits to `accept.sh` explicitly, so an exported variable cannot change them.
  - **Preflight.** A refusal exits 2 before anything is made.
    - The judge repo is clean (`git status --porcelain`, untracked files included), pilots too.
    - A non-pilot build needs the tag `prereg-stage2`, and `git diff --name-only prereg-stage2` must be empty.
    - A non-pilot build's `pins.sh <arm>` output equals the arm's lines in the committed `h2h/stage2.pins`, key by key, and each mismatch is named.
    - No other box of the same arm exists. Among containers labelled `h2h.role=box`, running or stopped, any name matching `^h2h-s2(pilot)?-<arm>-[0-9]+(-acc)?$` is refused, except this build's own `<name>` and `<name>-acc` under `--continue`. Stopped boxes count, since a build box is stopped through every acceptance; a finished build's box is torn down once its record is made (STAGE2.md).
    - Every build box of the other arm (no `-acc`), running or stopped, has `HostConfig.NanoCpus` and `HostConfig.Memory` equal to ours, so contention falls on both alike (spec §8).
    - No judge batch is running: no running container's compose project label starts with `judge-` (spec §8, §15).
    - The image exists. Docker's disk has 100 GB free and the host volume 40 GB (`launch.sh`'s floors).
    - For the charpente arm, `H2H_DOCS_DIR` holds README.md and GUIDE.md, and `h2h/box/charpente-accept` exists.
    - The scrub patterns are usable (`h2h/scrub.patterns`, or `SCRUB_PATTERNS`, checked as `collect.sh` checks them), since the record is made at the build's end.
    - A non-pilot build needs `H2H_BOX_CPUS` and `H2H_BOX_MEMORY`. `H2H_BOX_MEMORY`, when given, is `<n>g` with `n` at least 6, the floor, and at most (`MemTotal` − 4 GiB) / 2, with `MemTotal` from `docker info` (ruling H-6). Each refusal names the number it broke.
    - Under `--continue`, "ours" is the build box's own `HostConfig`, never the exported variables, which the operator may give differently. The other arm's caps and the memory rules are checked against those.
    - For a new build, `<run>` does not exist, and the full `selftest-net.sh h2h-box:<arm>` passes before the box is made: every case at the pinned commit (eleven at c2410d0, after Alpine's CDN case, ruling H-16), on this arm's image only.
    - `--continue` does not run the full self-test again. The policy is fixed by the image, `mkbox.sh` and the proxy files, which the tag freezes, and the per-session `--box` test still runs.
  - **The agent's environment** is `launch.sh`'s plus `CLAUDE_CODE_DISABLE_AUTO_MEMORY=1`:
    - `env -i`, the same PATH rule, `SHELL`, `LANG`, `DISABLE_AUTOUPDATER`, `CLAUDE_CODE_DISABLE_ADAPTIVE_THINKING`, and the API key when one is given;
    - the same model, effort, settings and `common` flags.

    Every session of a build has the same cwd. Without the variable, Claude Code's auto memory (`~/.claude/projects/<project>/memory/`, loaded at every session start; code.claude.com/docs/en/memory) would carry notes from one session to the next. Spec §8: no session sees another's conversation.
  - **Signals.** Before the box is made, `trap 'sig=1; sigs=$((sigs + 1))' TERM INT HUP`, as in `launch.sh`.
    - `accept.sh`, `snapshot.sh` and the netcheck each run as `child & wait`, so a trapped signal interrupts the wait.
    - `stage2.sh` then TERMs the child, waits for it, and stops resumably.
  - **The `launch` event**, once, at a new build's start, records:
    - the judge HEAD, and the tag (null for a pilot);
    - the live pins, the caps, Docker's `NCPU` and `MemTotal`, the memory floor, the budgets, the acceptance-resume minimum and both limits;
    - `build_box_during_acceptance`: `"stopped"`, so the record says that the agent's running processes end at every acceptance, in both arms;
    - `known_cost`: `"stopping the build box at every acceptance ends each arm's running dev services; inner_containers in each session_start shows which"`;
    - `claude --version`, the model, the effort, the settings' sha256 and the env names;
    - the arm, and whether it is a pilot.

    `--continue` writes a `continue` event with the live pins.
  - **The box** is made once by `mkbox.sh`, with the caps and `H2H_ETC_DIR=<run>.etc`, and persists across increments.
  - **Each increment N**, from the first with no `increment` event through `--last` (default 14, and at most 14). The attempt `k` is 1, or one more than the last `interrupted` event for N.
    1. Docker's disk must have `H2H_DOCKER_LOW_GB` (default 30) GB free, or the build stops resumably with cause `docker_disk_low`.
       - The 100 GB launch floor guards a multi-day build's start. This floor leaves room for the next acceptance box, as `launch.sh`'s 15 GB host floor leaves room for the freeze.
       - The `df` container is tried up to three times, 10 s apart. Only when all three fail does the disk count as under the floor, with `free_gb` null. This floor is the only sample that can stop a build, and one failed container start must not.
    2. **The box, then the netcheck.**
       - If the box is stopped, `docker start` it. A failed start is a resumable stop with cause `box_down`; under `set -e` it would otherwise end `stage2.sh` with no `interrupted` event.
       - Wait up to 60 s, as mkbox does, for its own `docker info` (`docker exec <name> docker info`). Past that, the build stops resumably with cause `box_down`.
       - Then the side-cars: `<name>-proxy` and `<name>-mirror` must be running, at the addresses in the box's `HTTP_PROXY` and `H2H_MIRROR`, as `--continue` checks them. If not, the build stops resumably with cause `sidecar_down`, and the netcheck is not run. A Docker Desktop restart stops them, and the netcheck would read the stopped proxy's missing log as a policy failure, a final stop.
       - The box is stopped at every increment's start but the first, since acceptance stopped it, and after `--continue` or a give-up's reset. So the session that follows starts with a fresh cgroup, and its `memory_peak` is its own.
       - Then the netcheck: `netcheck_start` and `netcheck_end` events (UTC, and the exit) bracket `selftest-net.sh --box <name>`, so its denied requests in the proxy log can be told from the agent's.
       - Exit 3 (only the registries failed): up to two retries, `H2H_NETCHECK_WAIT` (100) s apart, each with a `netcheck_retry` event. A third 3 is a resumable stop, cause `netcheck_unavailable`.
       - Exit 1 (a policy case failed): the final stop, with a `netcheck_failed` event.
    3. Copy `tasks/billing/<NN>/BRIEF.md`, and `CHANGE.md` from increment 1 on, into the run directory. A pilot uses the real `tasks/billing/00` and `01`, as the spec's pilot does (§12 item 5). Write N to `<run>.etc/increment`.
    4. A `session_start` event: `{n, k, budget_secs, box_seq, load_host, load_docker, inner_containers}`.
       - `box_seq` is the content of `<run>.box.jsonl.seq`.
       - `inner_containers` is `docker exec <name> docker ps -a --format '{{.Names}} {{.State}}'`, best effort, as a list of `{name, state}`. A container `exited` here is a dev service the last stop ended and nothing restarted; one `running` came back with its restart policy.
       - `load_host` is `sysctl -n vm.loadavg`.
       - `load_docker` is `docker run --rm alpine:3 cat /proc/loadavg`, since the Mac's load average shows the Docker VM's contention poorly.
       - Both samples are best effort. A sample that fails is null, and the build goes on: under `set -e`, a failed container start must not end a multi-day build.
    5. `session_run` with:
       - the `-0` or `-n` prompt and the machine text, filled, and written to `<run>.sessions/inc-NN-k.prompt.txt`;
       - the increment's budget, and `clock_stops_on_rate_limit=1`;
       - `stream_prefix=<run>.sessions/inc-NN-k`;
       - `liveness_box=<name>` and `pid_file=<run>.claude.pid`.
    6. A `session_end` event: `{n, k, reason, elapsed, stopped_secs, box_seq, load_host, load_docker, memory_peak, oom_kill, memory_pressure_full, memory_stat}`. A session's `./box` calls are the log's seqs between its two `box_seq` values (spec §9).
       - `memory_peak`, `oom_kill`, `memory_pressure_full` and `memory_stat`, read from the box's cgroup in one `docker exec` as `accept.sh` reads them (Task 6), best effort (null). A box that died gives nulls.
    7. Act on the outcome table below.
    8. **Acceptance.** Run `accept.sh` with try 1. When `stage2.sh` starts an `accept.sh`, it writes the child's `<pid> <start>` to `<run>.accept.pid`, as claude's pid file is written, and removes the file when the child ends.
       - While the try is not accepted, fewer than 2 acceptance resumes have been spent, a session id exists, and the increment's remaining agent time is at least the acceptance-resume minimum (1800 s, or 100 s for a pilot), resume the session. The remaining agent time is the budget minus Σ(`elapsed` − `stopped_secs`) of its sessions.
       - Before the resume, step 2 runs again: `accept.sh` left the box stopped, so it is started, and the netcheck runs (decision 5: before every build session).
       - The resume is `session_run` with `first_prompt_resume_id=$session`, the filled `stage2-accept-resume.txt` as `prompt`, the remaining time as `budget`, and `stream_prefix=<run>.sessions/inc-NN-k-accept-<T+1>`. Its own `session_start` and `session_end` events are written as in steps 4 and 6.
       - Its end reason goes through the outcome table's session rows, as the first session's does: a `signal`, `disk_low`, `box_down` or give-up there stops or re-runs the increment exactly as it would after the first session.
       - Otherwise `accept.sh` runs with try T+1.
       - Acceptance time is never charged to the budget.
    9. `snapshot.sh` on the last try's commit, whether accepted or not, with the box still stopped. It also saves the agent's own `.git` as `inc-NN.agent-git.tar` (Task 7).
       - Then the parity check (ruling H-21): the last try's `checkout-NN-K-T.sha256` must equal the snapshot's `app.sha256`. A difference is not a stop. It is a finding, written as an event `{event:"parity", n, commit, differs:[paths]}`, and `collect.sh` names it in the record, since the judged tree then differs from the tree acceptance ran. `stage2.sh` also removes any stale `<run>.snap.tmp.*` a KILL left.
    10. Write `{event:"increment", n, k, accepted, tries, commit, agent_secs, accept_secs, stopped_secs, cost_usd}`.
  - **`cost_usd`.** Over the attempt's stream files, in the order they ran (the main session's segments, then each acceptance resume's, by try and segment):
    - for each session id, take the largest `total_cost_usd` among its result lines, and sum over the session ids;
    - from v2.1.277, Claude Code restores a resumed session's totals, so a resumed result already includes the earlier spend, and summing every result would double-count it (code.claude.com/docs/en/agent-sdk/cost-tracking). The pinned Claude Code is 2.1.328;
    - the largest, not the last: a crashed process's final `error_during_execution` result may carry zeroed totals (same page, "Recover totals after a session crash"). Within a session the totals only grow, so when nothing crashed the largest is the last;
    - a segment that was killed may not have saved its totals, so the figure can still undercount. The streams stay in the record for the audit.
    - §13's dollar sum is the sum of `cost_usd` over the `increment` and `interrupted` events.
  - **The outcome table:**

    | Outcome | Action |
    |---|---|
    | session reason `finished` or `budget` | acceptance |
    | session reason `gave_up_after_3_resumes`, this increment's first | `interrupted` with that cause, then the reset below, and attempt k+1 at once from step 1, with a fresh session and the full budget (ruling H-5) |
    | session reason `gave_up_after_3_resumes`, this increment's second or later | resumable stop, cause `gave_up_twice`, for the operator (ruling H-5) |
    | session reason `signal`, `disk_low` or `box_down` | resumable stop |
    | `accept.sh` exit 0 or 1 | as step 8 |
    | `accept.sh` exit 2 | resumable stop, cause `accept_infra` |
    | `snapshot.sh` exit 2 | resumable stop, cause `snapshot_infra` |
    | netcheck exit 3, three times | resumable stop, cause `netcheck_unavailable` |
    | netcheck exit 1 | final stop |
    | Docker's disk under the floor at an increment's start | resumable stop, cause `docker_disk_low` |
    | `docker start` of the box failing, or its own `docker info` not answering within 60 s of a start | resumable stop, cause `box_down` |
    | a side-car not running, or not at the box's addresses, before a session | resumable stop, cause `sidecar_down`; no netcheck |
    | a signal during acceptance, a snapshot or the netcheck | the child TERMed; resumable stop, cause `signal` |

    The session rows apply to every session, an acceptance resume's included.
  - **A resumable stop** writes `{event:"interrupted", n, k, cause, agent_secs, cost_usd}`, then runs `docker stop -t 60` on the box and `docker stop` on both side-cars (they are kept for `--continue`), and exits 1. There is no freeze and no collect: those run once, at the build's end.
  - **A give-up** (ruling H-5). Three error exits of the claude process are infrastructure, so the increment is discarded and re-run, as H-2 re-runs a crash.
    - It is re-run once, at once, in the same `stage2.sh` run: the reset below, then attempt k+1 from step 1. The disk floor, the box's start, the netcheck and the increment file come before its session, as before any session (decision 5). The side-cars keep running.
    - A second give-up for the same increment, counted over its `interrupted` events, is a resumable stop with cause `gave_up_twice`. A fault the agent itself triggers then cannot loop.
    - The operator then reads the record. They may `--continue`, which re-runs it once more and stops again at the next give-up, or close the build.
  - **The reset**, used by `--continue` and by a give-up. It runs with the box stopped: `docker stop -t 60 <name>` first if it is running, so no process from the discarded attempt survives or writes during it. Step 2 starts the box again. It writes `{event:"reset", n, k, to, agent_git}`, where `agent_git` names the tar restored, or is null when the agent's `.git` was removed:
    - At N = 0, empty `/work/app`, its `.git` included, since each build starts from an empty directory (spec §10).
    - Otherwise `hgit <run> reset -q --hard <N−1's commit>`, then `hgit <run> clean -qffd`: tracked files go back, and untracked files go. The doubled `-f` also removes an untracked directory holding its own repo, which one `-f` keeps; N−1's tracked gitlinks are not touched.
    - Then remove the agent's `.git`, and unpack N−1's `<run>.snap/inc-(N−1).agent-git.tar` if there is one. The removal is unconditional, so no object of the discarded attempt survives beside the restored refs. Otherwise the fresh session's `git status`, `git log` and `git checkout .` would bring back the discarded attempt's work, and its wall time and dollars would measure a resumed attempt, not a fresh one.
    - Stopping the box ends every process from the discarded attempt (a `tsc --watch`, a `cargo build`), so nothing writes during the reset.
    - What persists: ignored files (caches, a `.env`), and the inner Docker's images, volumes and containers. An inner container with a restart policy, the discarded attempt's included, starts again with the box and sees the reset tree, as at any increment's start. The next `session_start`'s `inner_containers` shows which; STAGE2.md tells the operator so.
  - **The final stop** comes after the last increment, or on `netcheck_failed`. It runs `freeze_run` (`launch.sh`'s freeze), then `collect.sh` into `<run>.record/`.
    - After the last increment the box is already stopped, by acceptance. The freeze's pause and kill would then fail and be listed as `failed_steps`. So `stage2.sh` sets the new option `freeze_box_may_be_stopped=1`: when the box is stopped, the freeze skips the pause, its 3 s settle and the kill, and `frozen` records `box_was_stopped: true`. The `docker cp` of `dockerd.log` works on a stopped box. `launch.sh` never sets the option, so its freeze is unchanged. It exits 0 after the last increment and 1 after `netcheck_failed`. The box is left for `teardown.sh`, as `launch.sh` leaves it.
  - **`--continue`** (ruling H-2):
    1. `<run>.build.jsonl` must hold a `launch` event and no `frozen` event; otherwise exit 2.
    2. Preflight, with this build's own boxes exempt and no full self-test.
    3. If `<run>.claude.pid` or `<run>.accept.pid` names a live process whose `ps -p <pid> -o lstart=` equals the start time recorded beside it, exit 2 and name it. A claude left by a dead harness may still be calling `./box`; an `accept.sh` left by one may still be committing or judging. After a Mac restart the pid may belong to another process, with another start time, and is ignored.
    4. Tear down a stale `<name>-acc`, and remove every directory under `<run>.accept/`. The records stay.
    5. Start `<name>-proxy`, then `<name>-mirror`, with `docker start` if stopped. A box that is still running (only the harness died) is stopped with `docker stop -t 60`, with a `{event:"box_stopped"}` event; it stays stopped through the reset, and step 2 starts it.
       - Each side-car's address on `<name>-net` must equal the one in the box's `HTTP_PROXY` and `H2H_MIRROR`, which box-init writes into the inner daemon's config at every start. A mismatch is exit 2, naming both addresses.
       - Starting them in mkbox's order usually gives each its old address. Pinning the addresses with `--ip` would need a fixed subnet per network, chosen clear of the other arm's network and the acceptance boxes', so the plan refuses on a mismatch instead.
    6. N is the first increment with no `increment` event; that event is the only source of truth.
       - If the log holds a `session_start` for N, the increment was interrupted. If no `interrupted` event exists for (N, k), write one with cause `harness_died`, with its cost read from its streams.
       - Run the reset above. Then run N as attempt k+1, with a fresh session and the full budget.
       - The interrupted attempt's streams and acceptance records keep their `-k` names in the record.
    7. With `--last` below N, no session runs: the final stop runs at once. An interrupted build that will not go on is closed that way.

- [ ] **Step 1: Write the failing tests, and the fakes they use.** `selftest-stage2.sh` uses:
  - the fake claude with `FAKE_SCRIPT` writing toy apps through the run directory;
  - the fakes above, each recording its argv and answering from a file;
  - `fake-docker-s2` first on the PATH;
  - a temp judge repo holding `tasks/billing/00..02`, a committed `h2h/stage2.pins` and the tag `prereg-stage2`, plus a test patterns file in `SCRUB_PATTERNS`.

  Cases run as pilots, with `H2H_RESUME_WAITS="0 0 0"`, unless they say non-pilot. Cases:
  1. **Three increments.** `--pilot --last 2`, accept always 0. Expected:
     - three `increment` events, each accepted, with `tries` 1 and `k` 1;
     - snapshot called 3 times, with the commits accept made;
     - each `session_start` and `session_end` holds `box_seq`, `load_host` and `load_docker`;
     - each session's prompt (its `argv`) holds no `{` placeholder, and holds `--increment <N>`;
     - `mkbox-env` holds `H2H_ETC_DIR=<run>.etc`, and `<run>.etc/increment` holds `2`;
     - before increments 1 and 2, a `start <name>` docker call, then a `netcheck_start`, then the `session_start`; between each accept call and the snapshot call after it, no `start <name>`;
     - each `session_start` holds `inner_containers` as the fake's `db running` and `watch exited` give them, with states;
     - each `session_end` holds the fake cgroup's `memory_peak`, `oom_kill`, `memory_pressure_full` and `memory_stat` (the fake reports `oom_kill 2`, a `full` total of 1234567 and `anon 100` and `file 200`, and the event carries each);
     - every stop of the box in the docker calls is `stop -t 60 <name>`;
     - the `launch` event holds `MemTotal`, the floor, `build_box_during_acceptance` `"stopped"` and `known_cost`;
     - the `frozen` event has `box_was_stopped` true and no `failed_steps`, and the docker calls hold no `pause <name>` or `kill <name>`.
  2. **Acceptance resumes.** Accept exits 1, 1, then 0. Expected:
     - `tries` 3. A pilot's 100 s minimum is what lets these resumes happen; with 1800 s this case fails;
     - each resume's argv is `-p <the resume text, holding that try's fake check output> --resume <session>`;
     - each resume's budget is the remaining time;
     - between each accept call and the resume's `session_start`: a `start <name>` docker call and a `netcheck_start`.
  3. **Under the minimum, no resume.** Pilot with `H2H_BUDGETS="10 10"` and `H2H_ACCEPT_RESUME_MIN=9`; the `FAKE_SCRIPT` sleeps 2 s; accept always 1. Expected: no resume, `accepted` false, `tries` 1, and increment 1 starts.
  4. **Budgets.** A non-pilot run, with the pins matching, the caps `H2H_BOX_MEMORY=6g` and the fake `MemTotal` at 16 GiB: `session_start`'s `budget_secs` is 28800, then 10800, and the prompts say "eight hours" and "three hours". Under `--pilot`: 1200 and 600. Then six non-pilot runs, one with each of `H2H_BUDGETS`, `H2H_ACCEPT_RESUME_MIN`, `H2H_RESUME_WAITS`, `H2H_LIVENESS_SECS`, `H2H_CHECK_SECS` and `H2H_VERDICT_SECS` set: each exits 2, naming the variable, with nothing made.
  5. **One stream per session, all kept beside the run directory.** `--pilot --last 1`, accept 0, then 1 and 0. Expected:
     - exactly three non-empty stream files: `<run>.sessions/inc-00-1.stream-1.jsonl`, `inc-01-1.stream-1.jsonl` and `inc-01-1-accept-2.stream-1.jsonl`;
     - `<run>.git`, `<run>.accept/`, `<run>.snap/` and `<run>.etc/` exist beside the run directory;
     - `find <run> -name '*.jsonl' -o -name '*.bundle' -o -name 'accept-*'` prints nothing.
  6. **`cost_usd`.** `FAKE_KEEP_ID=1`, accept 1 then 0.
     - `FAKE_COSTS="1.0 1.5"`: the increment's `cost_usd` is 1.5, since the resumed session's total includes the first segment's, and not 2.5.
     - `FAKE_COSTS="1.0 0"`, where the resume's result stands for a crashed process's zeroed totals: `cost_usd` is 1.0, not 0.
  7. **No memory, and the increment file.** The fake's recorded environment names include `CLAUDE_CODE_DISABLE_AUTO_MEMORY`. A `FAKE_SCRIPT` that copies `../<name>.etc/increment` at each session sees `0`, then `1`.
  8. **The netcheck.**
     - (a) Exits 3, 3, 0, then 0: two `netcheck_retry` events, the build goes on, and each netcheck has a `netcheck_start` and `netcheck_end`.
     - (b) Always 3: an `interrupted` event with cause `netcheck_unavailable`, exit 1. There is no `frozen` event, collect is not called, and `docker stop` is called for the box, the proxy and the mirror.
     - (c) 1: `netcheck_failed`, `frozen`, collect called, exit 1. A later `--continue` exits 2.
  9. **Preflight refusals**, each exit 2, with no run directory and no mkbox call:
     - a dirty judge tree; an untracked file;
     - the tag missing (non-pilot); a pins mismatch, naming the key;
     - a running `h2h-s2-<arm>-7`; a stopped `h2h-s2-<arm>-7`; a running `h2h-s2pilot-<arm>-7-acc`;
     - a box of the other arm with different caps, running, and again stopped;
     - `H2H_BOX_MEMORY=5g`, under the floor; `H2H_BOX_MEMORY=6144m`, not in whole GiB; `H2H_BOX_MEMORY=6g` with the fake `MemTotal` at 7.74 GiB, and again at 15 GiB, each above (`MemTotal` − 4) / 2. The 15 GiB run passes under a half-of-`MemTotal` rule, so it is RED for that rule; case 4's 16 GiB is the allowed boundary;
     - a running container whose compose project is `judge-0123456789abcdef`;
     - no scrub patterns.

     A running box of the other arm with equal caps is allowed.
  10. **The outcome table**, one run per row, with `H2H_LIVENESS_SECS=1`.
      - Resumable stops, each exiting 1 with the box and side-cars stopped and collect not called:
        - accept exit 2 gives cause `accept_infra`, and snapshot exit 2 gives `snapshot_infra`;
        - the fake df reporting low gives `disk_low`;
        - the fake docker saying the box is not running gives `box_down`;
        - the fake docker's `df` low at an increment's start gives `docker_disk_low`, and so does a `df` container that fails three times;
        - the box's own `docker info` (`exec <name> docker info`) never answering after a start gives `box_down`, within 70 s, and so does a failing `docker start <name>`;
        - at increment 1's start, the fake docker reports `<name>-proxy` not running: `interrupted` with cause `sidecar_down`, no netcheck call after the start, no `frozen`, and exit 1. The same with the proxy running at an address other than the box's `HTTP_PROXY`;
        - accept exits 1, and the fake docker starts saying the box is not running during the acceptance resume's session: `box_down`, with the resume's `session_end` written. An acceptance resume's session goes through the same rows.
      - **A give-up, re-run once** (ruling H-5). `FAKE_MODE=always-err`, at increment 0. The `FAKE_SCRIPT` saves `ls -A work/app` for each invocation, then makes `work/app/.git` and `work/app/left.txt`. Expected:
        - an `interrupted` event with cause `gave_up_after_3_resumes`;
        - a `stop <name>` before the `reset`; then, before attempt 2's `session_start`, a `start <name>`, a `netcheck_start` and a fake-netcheck call (decision 5), and attempt 2;
        - attempt 2's first invocation (the fifth) saw an empty `work/app`;
        - attempt 2 gives up too: an `interrupted` event with cause `gave_up_twice`, and exit 1;
        - accept is never called.
      - **A give-up, then a re-run that succeeds.** `FAKE_ERR_UNTIL=4`: attempt 1 gives up after its four invocations. Expected: attempt 2 is accepted, the `increment` event has `k` 2, the exit is 0, and the `interrupted` event for attempt 1 carries its `cost_usd`.
      - **Sampling is best effort.** The fake docker fails the `/proc/loadavg` run and the cgroup reads. Expected: `load_docker`, `memory_peak` and `oom_kill` are null, and the build goes on to exit 0. A `df` container that fails once, then answers, does not stop the build either.
  11. **Signals.**
      - TERM to `stage2.sh` during a session (`FAKE_MODE=term-ok`): the fake claude is TERMed, an `interrupted` event has cause `signal`, and the exit is 1.
      - TERM during acceptance (`FAKE_ACCEPT_SLEEP=600`): the fake accept records the TERM it got, and an `interrupted` event has cause `signal`, exit 1 within 15 s.
  12. **`--continue`**, after the session TERM of case 11 at increment 1. This case uses the real `snapshot.sh`, which needs no box.
      - Increment 0 is done, with a real commit by the fake accept. Its session made an agent repo in `work/app/.git` with one commit.
      - The interrupted session wrote `work/app/partial.txt`, and `work/app/cache/x` with `cache/` in `.gitignore`. It also committed `partial.txt` to the agent repo, and made an untracked `work/app/sub/` holding a repo of its own.

      Expected:
      - the docker calls start the proxy, then the mirror; the box stays stopped through the `reset`, and `start <name>` and a `netcheck_start` come after it;
      - a `reset` to increment 0's commit: `partial.txt` and `sub/` are gone, and `cache/x` is kept;
      - the agent repo's HEAD equals its HEAD at the end of increment 0, and `git cat-file -e <the partial commit>` fails;
      - increment 1 runs as `k` 2, with budget 600;
      - snapshot is not called for increment 0 again, and the `interrupted` event for (1, 1) is still in the log.

      Then:
      - `kill -KILL` of `stage2.sh` during a session: `--continue` exits 2, naming the still-live fake claude's pid.
      - `kill -KILL` of `stage2.sh` during acceptance (`FAKE_ACCEPT_SLEEP=600`): `--continue` exits 2, naming the still-live fake accept's pid. Once the test kills it, `--continue` goes on.
      - `--continue` with `H2H_BOX_MEMORY=7g` exported, while the fake build box's `HostConfig.Memory` is 6 GiB and the other arm's box is at 6 GiB: it goes on, since ours is the box's own 6 GiB. With the other arm's box at 7 GiB instead, it exits 2, naming both.
      - Once the test kills that claude, `--continue` writes `interrupted` with cause `harness_died`. The box was still running, so `stop <name>` and a `box_stopped` event come before the reset, and `start <name>` after it.
      - A pid file naming the test's own live `sleep`, with a start time that is not that process's: `--continue` goes on. A reused pid does not block it.
      - A proxy address in the fake docker differing from the box's `HTTP_PROXY`: exit 2, naming both.
      - `--continue --last 0` after increment 0 is done: no session runs; the freeze and collect run, and the exit is 0.
      - `--continue` after that: exit 2.
  13. **A rate-limited session** (`FAKE_MODE=rate-limited`): the increment's `stopped_secs` is from 65 to 67, and its `agent_secs` leaves the wait out.
- [ ] **Step 2: Run them and see them fail.** `bash h2h/selftest-stage2.sh`. Expected: all FAIL (no `stage2.sh`).
- [ ] **Step 3: Implement `stage2.sh`.**
- [ ] **Step 4: Run every oracle.**
  - `bash h2h/selftest-stage2.sh && bash h2h/selftest-session.sh && bash h2h/selftest-launch.sh`: all ok, and selftest-launch identical to Task 1's Step 1.
  - `bash h2h/selftest-accept.sh && bash h2h/selftest-snapshot.sh && bash h2h/selftest-prompts.sh && bash h2h/selftest-collect.sh && bash h2h/selftest-mkbox.sh`: all ok.
- [ ] **Step 5: Commit** `h2h: stage2.sh runs one build, twenty increments in one box with acceptance in a fresh box, resumes, snapshots, re-runs an increment once after a give-up, and continue after an interruption (spec §8, rulings H-1 to H-5)`.

### Task 11: The rig rehearsed end to end with a fake agent on real boxes, both arms at once, and the operator's page

**Files:**
- Create: `h2h/selftest-stage2-live.sh`
- Create: `h2h/STAGE2.md`

**Interfaces:**
- Consumes everything above, with real boxes, the real `accept.sh`, `snapshot.sh`, `collect.sh` and `charpente-accept`, and the real `charpente verdict`. Only claude is fake.

- [ ] **Step 1: Copy the scrub patterns.** `cp ~/Documents/GitHub/judge/h2h/scrub.patterns h2h/scrub.patterns && chmod 600 h2h/scrub.patterns`. The file is gitignored, so `git status --porcelain` stays empty. Never commit it.
- [ ] **Step 2: Write the live rehearsal.** `selftest-stage2-live.sh` makes a run root of its own, `mkdir -p "$HOME/h2h-runs.noindex"` and then `H2H_RUNS_ROOT=$(mktemp -d "$HOME/h2h-runs.noindex/t11.XXXXXX")`, and prints its path. A rerun therefore never finds an earlier run's directories, which `stage2.sh` refuses.
  - **Its exit trap**, on every exit, a signal included:
    - TERMs the two `stage2.sh` it started, by their pids, and waits for them;
    - runs `teardown.sh` on `h2h-s2pilot-conventional-900-acc`, `h2h-s2pilot-conventional-900`, `h2h-s2pilot-charpente-900-acc` and `h2h-s2pilot-charpente-900`, exactly these names, each `|| true`.

    A failed or interrupted run then leaves no box that would make the next run's preflight refuse.
  - It starts two pilots at once, in the background:
    - `H2H_BUDGETS="1200 7200" stage2.sh conventional 900 --pilot --last 1`;
    - `H2H_BUDGETS="3600 600" stage2.sh charpente 900 --pilot --last 0`. The charpente session compiles `charpente-cli` while both pilots load the VM, and a 1200 s budget could end it before `charpente new`, failing the rehearsal for the wrong reason.
  - **Caps.** Both get half of `docker info`'s `NCPU`, and `H2H_BOX_MEMORY=6g`, the floor. Docker's memory must first be raised until `docker info` reports a `MemTotal` of at least 16 GiB, which on this Mac probably means a 17 GiB setting (STAGE2.md). Below that, `stage2.sh` refuses the cap, as it should, and the rehearsal stops there.
  - The fake claude runs with `FAKE_KEEP_ID=1` and a `FAKE_SCRIPT` that works through `./box`, as an agent would. The script tells the arm from its directory's name, and the increment from `/etc/h2h/increment`, read through `./box`.
    - **conventional, increment 0:** it writes a toy `/work/app`: a `compose.yaml`, a `.gitignore` holding `node_modules/`, an ignored `node_modules/x`, and a `check` that exits 0. It saves the output of `./box 'cat /etc/h2h/increment'` and of `./box 'judge-check --task billing --increment 1 --target /work/app'`.
    - **conventional, increment 1:** first it waits, polling every 5 s for up to 5400 s, until the charpente build's log holds `frozen` or `interrupted`, or the file `charpente.exited` in the run root exists, which the live script writes when charpente's `stage2.sh` exits. The script finds both through `..`, the run root, since claude runs under `env -i` and the script sees no `H2H_RUNS_ROOT`. That fixes the order of the cross-arm check below, and a failed charpente leg ends the wait at once. Then the session writes a `check` that exits 1. The acceptance resume rewrites it to exit 0. It saves `/etc/h2h/increment` again.
    - **charpente, increment 0:** it runs `./box 'cargo install charpente-cli --version <the version charpente-accept reports> --locked'`, then `./box 'cd /work && charpente new app'`, and writes `/work/app/check` running `cargo test`.

  It then asserts:
  - **conventional:**
    - two snapshots whose bundles verify, and no `node_modules` in `inc-00/app`;
    - increment 1 has `tries` 2;
    - a `session_start` and a `session_end` per session, with `box_seq`, `load_host` and `load_docker`;
    - the `launch` event's pins;
    - exactly three non-empty stream files under `<run>.sessions/`, as Task 10 case 5 names them;
    - `/etc/h2h/increment` read `0`, then `1`, in its sessions, and the saved judge-check output at increment 0 says increment 1 is not given;
    - `<run>.record/MANIFEST.sha256` exists, and `<run>.record/sessions/` holds the three streams.
  - **after every acceptance, in both arms:** no container `<name>-acc` (exact inspect), no directory under `<run>.accept/`, and each `accept-*.json` holds `load_docker_start`, `load_docker_end`, a positive `memory_peak`, an `oom_kill`, `memory_stat` and `memory_pressure_full`. Each `session_end` holds the same cgroup fields. The script prints, per arm, the largest peak, the largest `full` stall share (its `total_us` over the session's wall time) and the `oom_kill` sum. The `FAKE_SCRIPT` also saves `./box 'cat /sys/fs/cgroup/memory.pressure'` in each session; when that printed the file, a null `memory_pressure_full` anywhere fails the rehearsal.
  - **charpente:**
    - `accept-00-1-1.json`'s `verdict_exit` is 0 or 1, a judgment rather than a refusal, and `verdict-00-1-1.json` exists.
    - On a 2, the script prints the end of `verdict-00-1-1.out` and fails. A refusal there is a defect of the rig's verdict environment (the proxy, cargo-mutants, git's ownership check, or the time limit), found here rather than as unaccepted increments in a real build.
  - **two arms at once** (spec §12 item 8):
    - The script holds both `stage2.sh` pids. When the first one exits, it runs `teardown.sh` on that build's box. Tearing down at its `frozen` event would race the freeze, which copies the box's and side-cars' logs after writing `frozen`, and `collect.sh` after it.
    - Unless the other `stage2.sh` has exited too, it checks by exact name that the other build's box, `-proxy`, `-mirror`, `-net` and `-docker` all exist, and that its side-cars are running and its box is running or stopped for acceptance. Then it prints `cross-arm check ran: <other> intact after <first> was torn down`.
    - If that line was never printed, the rehearsal fails, printing which build ended first and the charpente build's elapsed time. The wait in conventional's increment 1 makes the charpente build end first, so the check runs unless charpente's increment 0 outlasts that wait; the printed times say which.
    - After both have ended and both are torn down, no name starting `h2h-s2pilot-` appears in `docker ps -a --format '{{.Names}}'`, `docker network ls --format '{{.Name}}'` or `docker volume ls --format '{{.Name}}'`.

  This checks the rig, never a score (spec §12 item 5).
  It also measures two things the rig cannot assume (they are measurements, not assertions that fail the run):
  - **Disk contention between the arms** (ruling H-26 (3)). While the charpente pilot's acceptance runs its real verdict, the conventional box runs the billing reference app and loops `judge-check --task billing --increment 0` against it, recording each answer's time beside the box's io pressure. The script prints the slowest answer. One over 1 s is a finding before the tag, for the maintainer, with two remedies: the Docker VM's writeback limits, a setting other projects share, or a spec change that pauses the other arm during acceptance. A per-box `io.max` is not one: measured, it makes the stall worse.
  - **Rename visibility** (rulings H-30, H-31). Every session record carries `fs_visibility`, and the script prints each series' worst time and any loss. The rehearsal runs on a Docker freshly restarted by the memory raise, so a loss here, or a loss that appears only with uptime, decides whether STAGE2.md requires a restart before each build.
- [ ] **Step 3: Commit the script before running it.** `stage2.sh` refuses an untracked file, pilots included. Commit `h2h: the stage 2 rig's live rehearsal, both arms at once on real boxes with a fake agent`.
- [ ] **Step 4: Run it.** `caffeinate -i bash h2h/selftest-stage2-live.sh 2>&1 | tee /tmp/h2h-t11.log`. Expected: every assertion ok, and the `cross-arm check ran` line printed once. Commit a fix found here before the rerun, for the same reason. A rerun gets a fresh run root of its own.
- [ ] **Step 5: Write `h2h/STAGE2.md`, the operator's page.**
  - **At the tag:**
    - build the images with the release current then (`h2h/box/build.sh <version>`), and fetch its docs (`h2h/fetch-charpente-docs.sh <version> <dir>`);
    - run the full `selftest-net.sh` and `selftest-box.sh`, and `selftest-restricted.sh` on the pinned claude, which holds that the agent's file tools cannot leave its run or rewrite `./box` (rulings H-28, H-32);
    - write the pins (`h2h/pins.sh charpente > h2h/stage2.pins && h2h/pins.sh conventional >> h2h/stage2.pins`), commit, and tag.
  - **The scrub patterns**, copied as in Step 1.
  - **Caps** (ruling H-6). Each box gets half of Docker's CPUs, and (M − 4) / 2 GiB of memory, where M is `docker info`'s `MemTotal`; both arms get the same.
    - This machine: 24 GiB of RAM. Docker reports 7.74 GiB today (`docker info`'s `MemTotal`), which would give under 2 GiB a box. Before any build, the operator raises Docker Desktop's memory until `docker info` reports a `MemTotal` of at least 16 GiB, so that each box gets the 6 GiB floor: `H2H_BOX_MEMORY=6g`. The VM reports a little less than its setting (7.748 GiB for the rehearsal's 8 GiB), so this Mac probably needs a 17 GiB setting.
    - The arithmetic: the build box is stopped through acceptance, and a stopped box holds no memory, so each arm has one running box at a time. Two running boxes take M − 4, which leaves 4 GiB for the VM and the four side-cars. `--memory` is a limit, not a reservation, so this sum is what keeps one arm's peak from setting off the VM's OOM killer in the other arm's box.
    - `stage2.sh` refuses a cap under 6g, and a cap above (`MemTotal` − 4 GiB) / 2.
    - CPU is shared in time. Each arm runs one box at a time, so half the CPUs each fills the VM without either arm taking the other's share.
    - Every acceptance stops the build box, which ends the agent's running processes, the same for both arms. Its files, its volume and the inner Docker's images stay. Each build's `launch` event records the caps, Docker's memory and this.
    - **A known cost:** the stop also ends each arm's dev services, a database or a watcher, at every acceptance. The arm that runs more of them, likely conventional with its Postgres, pays more: the agent must bring them back, or give them a restart policy. Each `session_start`'s `inner_containers` lists what came back and what stayed `exited`, so the record measures it. Ruling H-6 accepts it, since a VM-wide OOM kill across arms would distort contention more.
  - **Running:** `caffeinate -i h2h/stage2.sh <arm> <attempt>`, one per arm, at the same time.
  - **An interruption:**
    - exit 1 with an `interrupted` event means the build stopped resumably, and `--continue` goes on;
    - what `--continue` does (ruling H-2): it keeps the box stopped while it puts back the previous increment's tracked files and the agent's `.git`, then starts it and runs the netcheck. It keeps ignored files and the inner Docker's images, volumes and containers; an inner container with a restart policy, the discarded attempt's included, comes back with the box, and `session_start`'s `inner_containers` lists them. What it refuses;
    - a give-up is re-run once by `stage2.sh` itself (ruling H-5). Cause `gave_up_twice` means it happened twice: read the two attempts' streams before deciding whether to `--continue` or close the build;
    - `--continue --last <N−1>` closes a build that will not go on.
  - **Operator rules:**
    - No judge batch while a build box runs. `stage2.sh` refuses to start beside one; the judging plan adds the judge's own refusal.
    - No charpente release while builds run: the prompt's `cargo install charpente-cli` and an app's `charpente = "0.8"` would pick it up mid-experiment.
    - `teardown.sh` on each box once its record is made.
  - **Wall time:**
    - acceptance runs are not charged to the agent;
    - a charpente increment can take up to three verdict runs of up to 2 hours each, which is outside §13's wall-clock estimate;
    - `accept_secs` in each `increment` event records it.
  - **The real pilot:**
    - `--pilot --last 1` per arm, on the real `tasks/billing/00` and `01`. It spends model time, so it needs the maintainer's go.
    - Its records are rig evidence only, never read to edit a brief or a check (spec §12 item 5).
    - What it checks that a fake agent cannot:
      - no `~/.claude/projects/<project>/memory/` directory exists for either run;
      - an acceptance resume's `init` line carries the session id it resumed, so `cost_usd`'s per-session maximum covers both segments;
      - an acceptance resume's increment `cost_usd` equals the resumed session's largest `total_cost_usd`, not the sum of its segments;
      - the verdict finishes within its limit on a real increment;
      - the floor, judged on OOM kills and stall time (ruling H-7). The pilot raises the 6g floor before the tag only if some `oom_kill` is above 0, or some session's `memory_pressure_full.total_us` is above 1 % of its wall time. Raising it is a recorded call.
        - `memory_peak` is reported but decides nothing: it counts page cache the kernel reclaims without harm, so a peak at the cap is not starvation by itself. `memory_stat`'s `anon` shows how much was not cache.
        - If PSI is unreadable (null), the floor is judged on `oom_kill` alone, and the call says so.
- [ ] **Step 6: Commit** `h2h/STAGE2.md`: `h2h: the stage 2 operator's page`.

## Out of scope (later plans)

- **Judging the 90 snapshots**, and the judge's refusal while a build box runs (spec §12 item 9). `stage2.sh` refuses to start beside a judge batch; the judge's side is the judging plan's.
- **The real pilot**, which spends model time and needs the maintainer's go.
- **Rebuilding the images at the tag** with the release current then, and writing `h2h/stage2.pins`. `build.sh` and `pins.sh` do it; doing it is a tag-time step.
