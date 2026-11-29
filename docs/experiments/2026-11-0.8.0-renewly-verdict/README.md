# The verdict on Renewly (0.8.0)

`charpente verdict`, built at `f1960c86` (0.8.0, unreleased), was run on Renewly, the
subscription billing app from the 0.5.0 docs-only build
([`../2026-11-0.5.0-docs-only/`](../2026-11-0.5.0-docs-only/)). That build passed all seven
of its checks, and its mutation run missed nothing, while no check read the amount charged
(its R4). The verdict was built for this case. Its spec's anti-goal is "A green verdict with
anything unjudged that it does not list. Renewly is the case."
([`docs/superpowers/specs/2026-11-28-verdict-design.md`](../../superpowers/specs/2026-11-28-verdict-design.md)
§2). The prediction before run 1 was red, naming `Charge::plan`.

## What was judged

- **The code is attempt 2's, unchanged.** It was byte-compared against the record before the run:

  ```text
  07453dbee5368abda6d8571bd98bc0ba2593143e678f392e05b4e5550bc05e6d  src/lib.rs
  a4cd28d24d9c0521691f305270e787ebc774641098048896fa5559f3c6fc76a0  src/main.rs
  6a47968b59bf6988a3f7f541a8c3412988efa9998fcaddc97ba20556b842305d  tests/sim.rs
  ```

  `clippy.toml`, `FINDINGS.md` and `.gitignore` are unchanged too. No source change was
  needed to build it against the platform at `f1960c86`.
- **The port is dependencies only** ([`app/`](app/)).
  - `Cargo.toml` asks for `charpente` and `charpente-sim` 0.7, the number the workspace's
    crates still carried at `f1960c86`, so the record says `charpente 0.7.0`. It patches
    both to a checkout of `f1960c86` by absolute path.
  - `Cargo.lock` is the workspace's lock after `cargo update -w --offline`, as
    `patched_scaffold` in `crates/charpente-cli/tests/verdict.rs` builds one.
  - `rust-toolchain.toml` pins 1.99.0, the workspace's toolchain.
- **The machine:** aarch64-apple-darwin, rustc and cargo 1.99.0, cargo-mutants 27.1.0. The
  command was `charpente verdict --dir <copy> --jobs 2`, with the CLI built from the same
  checkout, which was a detached worktree with its own target directory.
- **The arguments** ([`run-1/verdict.toml`](run-1/verdict.toml)) are the twelve that
  existed before the run:
  - the two that `charpente new` writes today (`src/main.rs`, `build_app`);
  - the six the builder argued in its own session (`FINDINGS.md`, mutants round 2):
    `read_subscription`, `not_a_member`, `bad`, `caller`, `view` and
    `<impl Codec for SubState>::decode`;
  - four for charpente's own crates, built from a path (R66), as
    `crates/sim-fixture/verdict.toml` argues them.

  The builder never argued `Charge::plan`, so run 1 has no entry for it. Run 2 adds one
  ([`run-2/verdict.toml`](run-2/verdict.toml)).

## Results

| Run | `Charge::plan` | Verdict | Holes | Master seed | Wall |
|---|---|---|---|---|---|
| 1 | no entry | **RED**, 1 reason | 13, 12 argued | `0x1121ede0dd132ab8` | 10 min 44 s |
| 2 | argued | **GREEN** | 13, 13 argued | `0xae1d06755101f09d` | 8 min 30 s |

The two runs agree on everything else:
- the fence was clean in dev and release;
- all 7 checks were ok at 256 runs;
- 109 mutants: 75 caught, 33 unviable, and 1 missed, `main` → `Ok(())`, which the
  `src/main.rs` entry argues.

In run 1, pass 1 missed the `==` → `!=` guard in `retry` (`src/lib.rs:563`), as it did in
the builder's own session, and pass 2 caught it at the full count. In run 2, pass 1 caught it.

Run 1's red reason, verbatim ([`run-1/verdict.log`](run-1/verdict.log)):

```text
verdict: RED, 1 reason:
  untested src/lib.rs:716 Charge::plan: unargued: argue it in verdict.toml with [[untested]] function = "src/lib.rs: Charge::plan" and a why, or close it
```

Each run's record is `run-N/verdict.json`. It is the file the verdict wrote, byte for byte,
local paths included.

## What it shows

- **The anti-goal holds on its own case.** The one function the builder left unjudged and
  unargued is the verdict's only reason. Nothing the builder argued and nothing from
  charpente's own crates turned it red.
- **Any `why` turns a hole green.** Run 2's says the price "is judged by nothing", and the
  verdict is GREEN on it. The verdict copies the sentence into the record for a reader to
  judge, and cannot judge it itself. Promises the builder cannot edit (PLAN.md's 1.0 stage
  3) are what would.
- **Renewly's own corruption excuse shows only in its own words.** Its `lost()`
  (`tests/sim.rs:741`) gives a run up with "durable corruption cut an acked record". That
  happened in 2 runs in run 1 (`acked_requests_are_never_lost`,
  `a_refused_transition_names_what_is_allowed`), and in 6 runs in run 2 (those two checks,
  plus `workspaces_never_see_each_other`). The record counts them as skips with that text,
  and nothing checks that the text is true. The skip reason "injected corruption cut an
  enqueue after its call reached the remote", seen in both runs, is the platform's
  (`charpente-sim`'s `drive.rs`). The commit-keyed excuse (the verdict spec's §7, stage 1's
  plan 2) is the fix.

## Reproduce

1. Copy `../2026-11-0.5.0-docs-only/attempt-2/renewly`.
2. Replace its `Cargo.toml` and `Cargo.lock` with `app/`'s, pointing the two `[patch]`
   paths at a checkout of `f1960c86`.
3. Add `app/rust-toolchain.toml` and `run-1/verdict.toml`.
4. Commit, and run `charpente verdict --dir <copy>` with the CLI built from that checkout.

A fresh run draws its own master seed. `verdict --check` replays a record's seed and compares
its source hash, never its commit (GUIDE §8). The source hash covers `Cargo.toml`, whose
`[patch]` paths are absolute, so a rebuilt copy re-checks these records only with the
checkout at the path `app/Cargo.toml` names. Anywhere else, a fresh run is the re-check.
