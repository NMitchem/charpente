# The verdict (1.0 stage 1, part 1)

**Status:** draft, 2026-11-28. Approach B and re-check A chosen by the maintainer in
conversation; the rest is proposed. A builder check ran on the first draft and a spike on §7;
their findings are settled below, each marked as my call.

**Where it comes from:** PLAN.md's 1.0 section, stage 1 ("A verdict file" and "Close the ways
a builder can weaken its own oracle unnoticed"), and DECISIONS §16. F1 and the NEIGHBORS sweep
are stage 1 too, but they are separate pieces of work with their own specs.

## 1. Intent

1.0's goal is that a team accepts an agent's change without reading the code, on a verdict
anyone can re-check, which says what was checked, how strongly, and what nothing checked
(DECISIONS §16). Today the evidence exists but is scattered and partly hidden:

- `charpente test --sim --format json` reports each check's counts, the master seed and the
  skip reasons, but nothing ties the report to the code it judged.
- `charpente test --mutants` names functions with no viable mutant and never fails on them.
  That is how Renewly's `Charge::plan` went unchecked while the bar read as met (R4).
- The builder chooses the mutation scope (`--file`, `--re`), so it can mutate only what passes.
- The fence can be switched off in three places the builder controls, none of which anything
  reports: an `allow` in source, an entry deleted from the app's `clippy.toml` (the scaffold
  copies the deny-list into the app), and `[lints.clippy]` in the app's `Cargo.toml`.
- An app's `.cargo/mutants.toml` can exclude functions from mutation entirely.
- Three apps routed wrong data through `durable_corruption_fired` (PLAN's enforcement row).

The verdict closes these: one command produces one record that covers everything, binds it to
the code it judged, lists every hole, and is green only when every hole is argued.

## 2. Goals, non-goals, anti-goals

**Goals**
- `charpente verdict` writes one machine-readable record and a human report from one run.
- The record names what it judged (source, lockfile, toolchain, charpente version, checks,
  binaries), how (seed, counts, mutation results), and every place nothing judged.
- Each way listed in §1 to weaken the oracle shows in the verdict, and an unargued one makes
  it red.
- `charpente verdict --check FILE` re-runs a verdict and says whether it matches.

**Non-goals**
- Byte-identical binaries across machines (re-check option B). The binary hash is recorded so
  a deploy can be matched to its verdict, not so a third party can reproduce it.
- Moving the checks out of the builder's reach. That is stage 3's promise pack; until then the
  check sources are hashed, so a change to them shows.
- Deciding who may accept a verdict or gating a deploy on one. Adopters' CI does that.
- F1, F2 and the NEIGHBORS sweep.

**Anti-goals** (a failure even if everything else passes)
- A green verdict with anything unjudged that it does not list. Renewly is the case.
- A verdict that a builder can make green by editing something the verdict does not show.
- A partial verdict that reads as a whole one.
- Nondeterminism in the record: two runs of the same source and seed on the same machine
  must write the same record, apart from fields that state wall times.

## 3. Approaches

**How the record is produced.**
- **B. A new verb, `charpente verdict` (chosen).** It runs everything and writes the record.
  A verdict is always complete; `charpente test` stays the inner loop, and `verdict` is what a
  change is accepted on; the platform, not the builder, sets the mutation scope; re-checking
  has a natural home (`--check`). Costs: a new top-level verb with docs and tests, and a long
  run, since it includes a full mutation pass.
- A. Both existing verbs write the same record, a sim-only one marking mutation "not run".
  Rejected: a partial verdict is the one a careless gate accepts.
- Two files merged afterwards. Rejected: they can drift apart.

**What "anyone can re-check it" means.**
- **A. Re-run and compare (chosen).** The record names source, lockfile, toolchain and master
  seed; a re-run on that source must produce the same results. The simulator is deterministic,
  so this holds today.
- B. Also match the binary hash. Rejected for now: Rust release builds are not byte-identical
  across machines without path remapping and a pinned toolchain, which is a project of its own.

## 4. The verb

`charpente verdict [--dir PATH] [--out FILE] [--jobs N] [--timeout SECS]` and
`charpente verdict --check FILE [--dir PATH]`.

**What "the app" is** (my call, from the builder check). The package at `--dir`, plus every
path dependency of it that lives in the same workspace. An app split across crates (stage 3's
promise packs will make that normal) is judged whole, so logic moved into a sibling crate
cannot leave the verdict's reach. Workspace-level settings the packages inherit
(`[workspace.lints]`, the root `clippy.toml`, the workspace `Cargo.lock`) count as the app's.

**The seed** (my call). A fresh verdict takes no `--master-seed`: the verb draws the seed and
records it, and only `--check` replays a recorded one. Otherwise a check that fails a few runs
in a batch could be made green by trying seeds, and the record could not show it; this way
each try costs a full verdict run, mutation included.

A run, in order:
1. **Identity.** Hash the inputs (§5) before anything builds.
2. **Fence.** Compare the app's deny-list and lint levels with charpente's, scan the app's
   source for `allow` and `expect` of `disallowed_methods`/`disallowed_types`, read every
   `.cargo/config.toml` that applies to the build for settings that switch the fence off
   (`rustflags` with `-A` or `--cap-lints`, `[env] CLIPPY_CONF_DIR`), then run
   `cargo clippy --all-targets -- -D warnings` over the app. Each finding is a fence exception,
   and a clippy failure is red.
3. **Mutation, with the sim batch as its baseline.** Run the mutants machinery over every file
   of every app package's `src/`, binaries included (my call: invoicing's `bin/tenant_node.rs`
   holds a tenancy `authorize`, so leaving binaries out is a hole), with `--no-config` so an
   app's `.cargo/mutants.toml` cannot narrow it. Every test target of the app's packages
   judges, as `--test-package` does today, so a golden or a unit test that catches a mutant
   counts. The baseline is the full-count sim batch; its results become the record's sim
   section, so the batch runs once. The two-pass mode, the derived timeout and the refusals
   the mutants verb has today apply.
4. **Binaries.** `cargo build --release --locked` the app's `[[bin]]` targets and hash each.
5. **Write** the record to `--out` (default `target/charpente/verdict.json`) and the human
   report to stdout. The report's last line is the command that reproduces the run.

Exit codes follow the other verbs: 0 green, 1 red (any failure, or any unargued hole), 2 usage
or infrastructure. `--check` exits 0 on a match, 1 on a difference, 2 if it could not run.

## 5. The record

JSON, with a `format` version field first. Sections:

- **identity:** charpente's version; the toolchain's release and commit hash (`rustc -Vv`'s
  `release` and `commit-hash`, `cargo -V`), with the host triple recorded but not compared, so
  a re-check on another machine is not refused for its architecture; a hash of the source:
  the files `cargo package --list` names for each app package, by path and the bytes on disk,
  which is what an outside re-checker receives and leaves out `.git/`, ignored files such as
  the scaffold's `./data`, and earlier records (my call, from the builder check); a hash of
  the `Cargo.lock` that resolved the build; a hash of the check sources (the files of every
  test target that judges); a hash of the arguments file (§6); each binary's name and hash.
- **sim:** the master seed and run count; per check, tested, failed and skipped counts, the
  failures with their repro lines, and every skipped run grouped by reason with the seed of
  each (an excused run is a skipped run, so this is the spec's "every excused run, with the
  excuse"); coverage requirements and whether each was met.
- **fence:** each exception, by kind (a source `allow`/`expect` with file and line; a deny-list
  entry missing from the app's `clippy.toml`; a lint level other than `deny` in the app's
  `Cargo.toml`), whether it is argued, and the clippy result.
- **mutation:** totals (caught, missed, unviable, timed out); each missed and timed-out mutant
  with file, line and replacement; each function with no viable mutant; each function that
  got no mutant at all (cargo-mutants generates none for some, such as a method named `new`);
  for every one of those, whether it is argued and the argument.
- **result:** green or red, and every reason it is red.

Green means: every check passed and was tested, every coverage requirement met, clippy clean,
no mutant missed or timed out unless argued (a timeout is never a catch), and every fence
exception, untested function and surviving mutant argued.

## 6. Arguments

An app argues a hole in one file at its root, `verdict.toml` (name the builder's call), one
entry per hole, each with a `why`:

```toml
[[untested]]
function = "src/billing.rs: Charge::plan"
why = "its return type has no buildable value; the amount it returns is checked by billed_amount_matches_plan"

[[survivor]]
mutant = "src/lib.rs:63: replace RxState::as_str -> &'static str with \"\""
why = "the string is only logged; no behaviour reads it"

[[fence]]
at = "src/bin/fake_remote.rs"
why = "a test double run outside the deterministic boundary"
```

An entry can also argue a whole file (`[[file]]`, with `path` and `why`), for a binary that
only starts the server or a test double such as outbound-fixture's `fake_remote.rs`. The
scaffold ships a `verdict.toml` arguing its `src/main.rs`, so a fresh `charpente new` app is
green, and the argument is in its record (my call).

The file is hashed into the identity and every entry is copied into the record, so arguing a
hole is always visible. An entry that matches nothing fails the run by name, so stale
arguments cannot pile up. This is how `.cargo/mutants.toml` and its pinned count work for
charpente itself (`tests/mutants_exclusions.rs`).

## 7. The corruption excuse (the spec's open question)

GUIDE §8's rule is that `durable_corruption_fired` may excuse a give-up, never wrong data.
Today an app check calls it and returns `Ok` whenever corruption fired, so three apps excused
wrong data with it. That is an escape hatch the builder controls, and MANIFESTO §6 and §8 say
the design is wrong when it needs one.

**Rejected: keying the excuse by row** (this doc's first draft). The builder check found two
faults. The signal stays public (`Sim::coverage()`, `SimHost::durable_corruption_fired` and
`durable_corruption_count`, and `give_up` with any reason), so hiding one function changes
nothing. And the scaffold's own four uses (`templates/sim.rs.tmpl`) excuse a missing job and a
missing event, not only rows; in one drawn order ([bravo, alpha, alpha], bravo acked then cut,
alpha re-sent by the tail) a correct app leaves the row present, and a row-keyed excuse would
fail it.

**Chosen: key the excuse by commit.** charpente has one commit point and one log, so the
platform knows, without asking the app, which acked requests' commits survived recovery. An
app may excuse only the absence of a lost request's effects: rows, jobs and events alike. A
present but wrong value, such as a cross-org 200, has no lost commit to cite, so nothing
excuses it. In the drawn order above, bravo's request is reported lost and alpha's presence
needs no excuse.

**The spike** (2026-11-28, report at `.superpowers/sdd/2026-11-28-verdict/spike-commit-loss.md`,
throwaway branch `spike/commit-loss`) found it buildable, with these facts the build rests on:

- The kernel knows each answered write's commit and drops it: `Engine::submit_all` returns the
  sequence numbers (`engine.rs:210`) and `Group::commit` discards them (`db.rs:5440`). Group
  commit keeps one sequence number per record. A re-send answered from its intent record has
  none of its own and takes its first copy's.
- Recovery refuses or cuts, and never leaves a hole: a bad frame at or below the store's
  horizon refuses the boot, and one above it cuts the log there (`log.rs:247`). So a request is
  lost exactly when its sequence number is above `L`, the store's last applied sequence at the
  **first** open after the power cycle. Read any later, the answer is wrong, because the tail's
  own commits reuse the cut numbers: read at the end of the tail, about a third of lost
  requests read as survived.
- Measured against ground truth with the corruption axes forced on: 0 disagreements in 40,000
  universes (spike, bases 0x5B10000 and 0x9E370000), and 0 in 5,000 at a fresh base
  (0x3C1A0000, re-run independently: 21,339 judgements); turning `>` into `>=` makes 729 of
  2,000 universes disagree. The bravo/alpha case is pinned on seeds 0xBAA07D1 (bit flip) and
  0xBAA0679 (misdirected write): only bravo's request is reported lost.
- A planted wrong-data bug over 5,000 universes was caught in 1,392, of which 159 would pass
  today under a `durable_corruption_fired` excuse.

**What the design takes from it** (my calls):

- `Drive` records each acked request's sequence number and judges loss at the first open after
  each power cycle. Events carry their sequence number and job rows are rows, so one rule
  covers all three.
- The excuse licenses an absence and never requires one: a lost request can be present again
  because the tail re-ran a same-intent copy (84 of 4,111 lost requests at the fresh base).
- The app asks one request at a time whether its absence is excused, and every yes is copied
  into the record with the request and seed. There is no readable set of lost requests, since
  one would bring back `if lost { return Ok }`.
- `durable_corruption_fired`, `SimHost::durable_corruption_fired` and
  `SimHost::durable_corruption_count` leave the public API. Charpente's own multi-restart
  suites that use them (23 source files) move to a per-recovery loss record. The scaffold's
  four uses and GUIDE §8 move to the new excuse.

**What it does not close, listed rather than hidden:**

- The platform cannot check that a missing row belonged to the request the app cites.
  Recording each commit's write set (table and key) would close that, and is not in this
  stage; until then every excused absence is in the record for a reader to judge.
- A re-send whose first copy committed in an earlier process has no sequence number to map
  to. Its absence is not excusable; the builder measures whether correct apps hit that.

**The accounting.** A run whose only excuses the platform answered passes, and its excused
absences are listed in the record (§5). A `give_up` stays a skipped run with its reason, and
lowers the tested count: a give-up is a skip, as a timeout is not a catch. Reading fault
coverage keys in a check's own logic (outside `require:`) is listed as a hole, as a fence
`allow` is, because a builder who writes the checks can always write a weak one; stage 3's
promise packs, which take the checks out of the builder's hands, are what stop that.

## 8. Re-checking

`charpente verdict --check FILE` reads the record, recomputes the identity hashes and refuses
by name if source, lockfile, toolchain release or charpente version differ (it cannot re-check other
code). Otherwise it runs the same verdict with the record's master seed and compares: the sim
section must match exactly; the mutation section must match in every mutant's outcome. A
mutant that times out on the re-checking machine is reported as the machine being too slow for
the recorded timeout, with the flag to raise, rather than as a different verdict. The binary
hashes are reported, matched or not, without failing the check (re-check option A).

## 9. Constraints

- Hard rules 1 to 6 apply. The verb is edge tooling in `charpente-cli`, which may spawn
  processes; nothing in it enters the deterministic core.
- Public API changes update GUIDE, CHANGELOG (0.8.0, unreleased) and `examples/api.rs` in the
  same commit (hard rule 6). GUIDE §8 gets a section on the verdict, and its corruption-excuse
  text changes with §7.
- New test files join CLAUDE.md's lists (`doc_inventory.rs` holds them).
- Error and refusal text is product surface (hard rule 5): each refusal names the problem, the
  site and the fix, and is pinned by a test.
- The existing `--mutants` refusals (shared target dir, relative path dependencies, outside the
  workspace) apply unchanged.

## 10. Left to the builder

- The arguments file's name and exact schema, within §6.
- How the source-tree hash walks files, and the hash function, within §5.
- How functions that got no mutant at all are found (cargo-mutants' listing against a parse of
  the source, or another way).
- How the record encodes skipped seeds when there are thousands.
- Whether `charpente test --mutants` keeps its own report unchanged or shares the verdict's
  mutation section code.
- The exact API of §7's per-request excuse, within its rules (one request at a time, every yes
  recorded, no readable set).
- The order of the two plans (my call: the verdict verb first, then the excuse, whose excused
  absences join the record when it lands).
- Commit boundaries.

## Amendment (2026-11-29, the maintainer)

Where the verdict decides what it accepts, it accepts by allowlist and fails closed
(DECISIONS §13 applied to the verb). Its only user is an agent, so a hole on code already
judged is a false no, and a list of known-bad settings is a list an agent can walk past. Two
rules above are replaced where they conflict:

- **A fixed environment replaces §9's "existing refusals apply unchanged"** where they
  conflict. Every process the verdict starts gets a cleared environment with one allowlist
  passed through (where the tools and their homes are, who runs them, the locale and
  terminal, and what a registry fetch needs), then what the verdict sets. A variable that
  would change the build or the batch (`RUSTFLAGS`, `CARGO_TARGET_DIR`, `CARGO_MUTANTS_JOBS`,
  `CHARPENTE_SEED`, and every one nobody has listed yet) never reaches it, so none is refused
  by name: the report names the dropped ones in one line, and a build that fails names every
  dropped variable with where to set the one it needs (the app's `.cargo/config.toml`
  `[env]`, where it is a hole to argue). `--jobs` comes from the flag alone, and is refused
  above 1 when a cargo config sets `build.target-dir`, argued or not.
- **The config allowlist replaces §4 step 2's list of keys.** A cargo config may set `[net]`,
  `[http]`, `[registries]`, `[registry]`, `[term]` and `[cargo-new]`. Inside the app's git
  work tree, by the path cargo reads, every other key is a fence hole named by its dotted path. Outside it (above the
  work tree, `$CARGO_HOME`) a config is the machine's: its other keys are recorded by name in
  the record's `machine` section, never a value, never red, never compared by `--check`, and
  a re-check on a clean machine is what catches one that changes results.

The same stance sets three holes. A macro is judged by its structure, never its name: a call
where an item goes, a call whose input begins an item with a keyword, and a `macro_rules!`
whose template does are holes, and every other call is judged with the code around it. A
macro from another crate that expands input with no keyword into fns is judged with its
caller, and nothing names those fns: the cost of reading the input, never the expansion. A package named like one
of charpente's crates that the app builds from a path is a hole named by its directory. A
`[[bin]]` is a hole only when it needs a feature off by default.
