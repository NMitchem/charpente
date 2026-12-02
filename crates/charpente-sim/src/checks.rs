//! Reusable oracles for sim workloads (step-7 spec §Platform-checker
//! library). v0 shipped exactly three. The rest earned their way in, each
//! when something needed it, and more will in the same way:
//!
//! - `boot_through_fallout`, when `Db::open` stopped absorbing an injected
//!   fault inside the table store's open (follow-up 21);
//! - `calls_have_durable_jobs`, `keys_are_per_effect` and
//!   `outbound_settles_by_horizon`, with outbound effects (outbound-effects
//!   spec §10);
//! - `clock_refused`, `clock_fallout` and `clock_reopens_after`, with the
//!   sim's clock axes, and `wait_out_clock_refusal` once the tail loop that
//!   uses the last two had five copies (0.3.0);
//! - `events` and `events_scoped`, when sim tests kept decoding `EventRow` by
//!   hand (0.4.0);
//! - `dead_hooks_succeeded`, with the `on_dead` hook, whose failure leaves
//!   only a prefix in a Dead row, and `mark_dead_coverage`, once a sim could
//!   reach Dead and `require:` that it did (0.5.0);
//! - `Losses`, when an excuse for a missing acked write had to name the
//!   write's own commit, not any fault in the run, and
//!   `durable_jobs_or_give_up`, once `Drive` and every hand driver needed the
//!   one give-up an orphan call allows (0.8.0).
//!
//! `durable_corruption_fired` came in with the durable-corruption fault axes
//! (segment-mgmt T5) and left in 0.8.0, when `Losses` keyed the excuse it
//! gave by the cut commit.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use charpente::http::App;
use charpente_core::db::{Db, Event, Tenant};
use charpente_core::event::EventRow;
use charpente_core::io::{Clock, IdempotencyKey, WallTime};
use charpente_core::job::{HOOK_FAILED, JobRow, JobStatus};
use charpente_core::table::{Snapshot, View};

use crate::{Excused, Sim, World};

/// Why a universe's error text is (or is not) excusable fault fallout — the
/// typed successor to substring-matching at call sites (spec §3.2). The
/// prose stays product surface (DESIGN §7); classification keys on the
/// variant. Centralizing does not eliminate prose-coupling — a reworded
/// exemplar is still one `classify` body away from silently drifting to
/// `Unrelated` — but it makes that coupling a SINGLE point instead of four
/// (this file plus three test-local `is_injected` copies that had
/// hand-rolled the same substring list), so a reword failure surfaces here,
/// by name, instead of leaking into whichever workload's oracle saw the text
/// first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultReason {
    /// The sim's own injected-fault wordings (write/sync/read, and the
    /// crash-disk-is-gone text). `misdirected_write` is deliberately absent:
    /// it returns `Ok` and has no wording at all — see `classify`.
    Injected,
    /// Our WAL/engine poison wording.
    Poisoned,
    /// redb's latch ("close and re-open the database").
    RedbLatch,
    /// The WAL's durable-horizon hard error: acknowledged records failed
    /// their check at or below the store's horizon. Loud by design, and
    /// fallout only where durable corruption fired on that node's disk,
    /// which its text cannot say, so [`is_fault_fallout`] never excuses it.
    DurableHorizon,
    /// The kernel's clock stops (backwards or stalled) or its open/promote
    /// refusal ([`clock_refused`]).
    ClockRefused,
    /// Everything else: NOT fallout; fails the universe for adjudication.
    Unrelated,
}

/// Classifies `text` (an error's Display/to_string output) into one of five
/// recognized families or `Unrelated`. Families 1-3 are fault fallout by their
/// text alone ([`is_fault_fallout`]); families 4 and 5 are only named here:
///  1. the sim's own injected-fault wordings — including the `read_error`
///     axis (segment-mgmt T5), whose error text is "injected" too.
///     `misdirected_write` is NOT in this family and cannot be: it returns
///     `Ok` with the payload landed past the requested offset, so it produces
///     no error text of its own (T7 review, corrected at T14 — the earlier
///     doc listed it here). What surfaces later is the corrupt frame it
///     leaves behind: family 4 below when the frame is provably durable, and
///     an ordinary torn-tail cut otherwise,
///  2. our WAL/engine poison wording,
///  3. redb's latch ("close and re-open the database") — its internal
///     already-saw-an-IO-error signal,
///  4. the WAL's durable-horizon hard error (segment-mgmt T4's recovery-
///     horizon rule): `bit_flip`/`misdirected_write` corrupting an
///     already-acknowledged frame is a legitimate consequence of the fault
///     matrix, surfaced loudly by design. But only then: the same text is
///     what a durability bug in the platform looks like (D1's WAL bug showed
///     itself in 8 of 21 failing bases only as this refusal), so this family
///     is a NAME, not an excuse. Only a check that durable corruption fired
///     excuses it: [`durable_refusal`] in a single-node workload, and
///     [`SimHost::durable_corruption_fired`](crate::SimHost::durable_corruption_fired)
///     for the refusing node in a multi-node one (S3b item 0),
///  5. the kernel's clock stops and its open/promote refusal
///     ([`clock_refused`]). The sim's clock axes produce them, and so does a
///     platform bug: a recovered floor above a time the store saw refuses a
///     node whose clock is right. So this family is a name too, excused only
///     where a clock axis fired ([`clock_fallout`]). Whether one fired exactly
///     when the clock was beyond `CLOCK_TOLERANCE` is a clock property's to
///     judge, not this classifier's.
///
/// Anything else is `Unrelated`: NOT fallout, must fail the universe for
/// adjudication. So is [`Losses::opened`]'s finding, an acked commit lost
/// where no durable corruption fired, matched before every family: it quotes
/// the ack's label, which may hold any of their words. Recognizing families
/// 1-3 cannot mask a real bug so long as the workload's end-state oracle
/// (e.g. exactly-once on reopen) still runs either way.
///
/// First-match-wins, and the order is load-bearing: transactions.rs's,
/// http.rs's and tenant.rs's narrower `matches!(classify(t), Injected)`
/// wrappers accept injected text only because `Injected` is tested before
/// `Poisoned`/`RedbLatch` — text carrying both an injected wording and a
/// poison wording must land `Injected`, not `Poisoned`, or those call sites
/// would silently start rejecting text they used to accept. Reordering the arms below is exactly the class of drift this
/// classifier exists to prevent; see the precedence pin in
/// `classify_pins_each_family_to_its_exemplar`.
pub fn classify(text: &str) -> FaultReason {
    if text.contains(LOSS_WITHOUT_CORRUPTION) {
        // A finding that quotes a label the app chose (`Drive`'s are
        // `"<METHOD> <path>"`), so the words below may be in it.
        FaultReason::Unrelated
    } else if text.contains("simulated") || text.contains("injected") {
        FaultReason::Injected
    } else if text.contains("poisoned") {
        FaultReason::Poisoned
    } else if text.contains("close and re-open the database") {
        FaultReason::RedbLatch
    } else if text.contains("durable horizon") {
        FaultReason::DurableHorizon
    } else if clock_refused(text) {
        FaultReason::ClockRefused
    } else {
        FaultReason::Unrelated
    }
}

/// `true` for the families an error's text alone excuses: injected,
/// poisoned and the redb latch (`classify`'s families 1-3). Never for the
/// clock stop or refusal, which [`clock_fallout`] excuses only where a clock
/// axis fired, so a platform suite, whose clock axes are off, fails one. Never
/// for the durable-horizon refusal: whether that is fallout depends on whether durable
/// corruption fired, which text cannot say, so it is `false` here and a
/// caller that retries or gives up on fallout fails it unless it asks
/// [`durable_refusal`] (or, for one node of several,
/// [`SimHost::durable_corruption_fired`](crate::SimHost::durable_corruption_fired))
/// first. Until S3b item 0 this returned `true` for every recognized family,
/// so any such workload excused the refusal where no fault had fired.
pub fn is_fault_fallout(text: &str) -> bool {
    matches!(
        classify(text),
        FaultReason::Injected | FaultReason::Poisoned | FaultReason::RedbLatch
    )
}

/// `true` for the kernel's clock stops ("clock went backwards: …" and
/// "clock stalled: …") and for its refusal to open or promote a node whose
/// wall clock is more than `CLOCK_TOLERANCE` behind the latest time its data
/// directory recorded (charpente's `kernel/clock.rs`): `classify`'s
/// `ClockRefused`. A name, not an excuse; a workload asks [`clock_fallout`]
/// whether this run's faults explain one, and a clock property marks one
/// when it sees it.
pub fn clock_refused(text: &str) -> bool {
    text.contains("clock went backwards:")
        || text.contains("clock stalled:")
        || text.contains("refusing to open: this node's wall clock")
        || text.contains("refusing to promote: this node's wall clock")
}

/// `true` when `text` is the kernel's clock stop or open/promote refusal
/// ([`clock_refused`]) and one of the sim's clock axes acted in this run:
/// a clock read with its own skew (`clock:skewed`), a step back
/// (`clock:stepped-back`) or a downtime jump (`clock:downtime`). That is when
/// the stop or refusal is fault fallout: a step back past the tolerance, or
/// one that keeps the clock at or below the hold for longer than that, stops the
/// node, and leaves it behind its store's recorded time until true time
/// catches up, and two hosts' skews put one behind times the other recorded.
/// Where no axis acted, nothing excuses one, and it is a platform bug, the
/// rule [`durable_refusal`] follows for its family. An app workload's fallout
/// filter is `|t| is_fault_fallout(t) || clock_fallout(sim, t)`. The answer is
/// the platform's, so its read of the clock keys leaves the run unmarked, as
/// [`durable_refusal`]'s, [`Losses`]' and [`durable_jobs_or_give_up`]'s reads do:
/// a check built on them is no `faultread` hole.
pub fn clock_fallout(sim: &Sim, text: &str) -> bool {
    if !clock_refused(text) {
        return false;
    }
    sim.world
        .fired(&["clock:skewed", "clock:stepped-back", "clock:downtime"])
}

/// The instant a clock stop or refusal ([`clock_refused`]) names as the one
/// after which the node runs again: its last "after <instant>", written to the
/// millisecond, so wait a little past it. `None` for any other text, and for
/// the stall stop ("clock stalled: …"), which names no instant: its clock
/// stopped advancing, and no wait fixes that. For a fault-free tail: after
/// `Sim::quiesce_clock_faults` the clock's offset is frozen, so a node refused
/// at open reaches this instant as virtual time passes, and a workload sleeps
/// until then and restarts the process. A frozen offset still advances, so a
/// tail's kernel never stalls, and one that does is a bug the `None` reports.
pub fn clock_reopens_after(text: &str) -> Option<WallTime> {
    if !clock_refused(text) {
        return None;
    }
    let tail = &text[text.rfind(" after ")? + " after ".len()..];
    let stamp = tail.get(..24)?;
    let b = stamp.as_bytes();
    let field = |range: std::ops::Range<usize>| -> Option<i64> {
        let digits = stamp.get(range)?;
        digits
            .bytes()
            .all(|c| c.is_ascii_digit())
            .then(|| digits.parse().ok())?
    };
    if [b[4], b[7], b[10], b[13], b[16], b[19], b[23]] != *b"--T::.Z" {
        return None;
    }
    let (year, month, day) = (field(0..4)?, field(5..7)?, field(8..10)?);
    let (hour, minute, second, millis) = (
        field(11..13)?,
        field(14..16)?,
        field(17..19)?,
        field(20..23)?,
    );
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    // Howard Hinnant's days_from_civil, the inverse of `WallTime`'s Display.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let nanos = u64::try_from(secs).ok()?.checked_mul(1_000_000_000)?;
    Some(WallTime::from_nanos(
        nanos.checked_add(millis as u64 * 1_000_000)?,
    ))
}

/// A fault-free tail's boot loop, waiting out a clock refusal (GUIDE §8, "A
/// fault-free tail"). Calls `boot` and returns what it returns, `Ok(Some(t))`
/// booted and `Ok(None)` given up by the caller, unless it fails with a clock
/// stop or refusal that this run's clock faults explain ([`clock_fallout`])
/// and that names an instant ([`clock_reopens_after`]). Then it sleeps one
/// second past that instant on `sim.clock()`, restarts the process
/// (`Sim::restart_process`: a refused node exits, and its supervisor starts it
/// again) and calls `boot` again. One wait is enough, since nothing moves the
/// clock or the recorded time in between; it waits twice at most, and a third
/// refusal is an `Err` naming a platform clock defect, with the refusal last.
/// It never gives that run up: no injected fault explains a third refusal,
/// and a skip would hide the defect. Any other error comes back unchanged,
/// the stall stop included:
/// it names no instant, because no wait fixes a clock that stopped advancing.
/// Call it after `Sim::quiesce_clock_faults`, which freezes the clock's offset
/// so it reaches the instant as virtual time passes.
pub fn wait_out_clock_refusal<T>(
    sim: &Sim,
    mut boot: impl FnMut() -> Result<Option<T>, String>,
) -> Result<Option<T>, String> {
    let mut waits = 0;
    loop {
        let refusal = match boot() {
            Ok(booted) => return Ok(booted),
            Err(e) => e,
        };
        let Some(at) = clock_reopens_after(&refusal).filter(|_| clock_fallout(sim, &refusal))
        else {
            return Err(refusal);
        };
        if waits == 2 {
            return Err(format!(
                "the boot was refused for the clock a third time, after two waits past the \
                 instant each refusal named. One wait always suffices, since nothing moves the \
                 clock or the recorded time in between, so this is a platform clock defect, not \
                 the app's: report it with this run's seed. The third refusal: {refusal}"
            ));
        }
        waits += 1;
        let wait = at.as_nanos().saturating_sub(sim.clock().wall().as_nanos()) + 1_000_000_000;
        sim.clock().sleep(Duration::from_nanos(wait));
        sim.restart_process();
    }
}

/// True when the `dir_entry_loss` axis actually fired in this universe — a
/// pending directory create vanished, or a pending removal resurrected
/// (`FaultConfig.dir_entry_loss`, coverage key `fault:dir-entry`). The
/// fire-time-marked companion to that axis, the discipline
/// [`durable_refusal`] keeps for a durable-horizon refusal: a workload that
/// routes a recovery gap (`Db::open`'s "a segment is missing … refusing to
/// guess") to a restore path must do so ONLY when entry loss could have
/// gapped the directory. With the recovery-cut ordering fixed (log.rs), the
/// platform never itself leaves a durable gap, so a gap without this axis
/// firing is a genuine platform regression that must fail loud — not be
/// masked as a routine restore. In a multi-node workload, ask
/// [`SimHost::dir_entry_loss_fired`](crate::SimHost::dir_entry_loss_fired)
/// instead: it answers for one host's disk, so one node's gap is never
/// excused by entry loss on another. Reading it marks the run, as
/// `Sim::coverage` does.
pub fn dir_entry_loss_fired(sim: &Sim) -> bool {
    sim.world.mark_fault_read();
    sim.world.fired(&["fault:dir-entry"])
}

/// Determinism oracle: runs `workload` twice, each on its own fresh
/// `Sim::new(seed)` world, and asserts both the returned value and the
/// durable end-state (`Sim::durable_fingerprint`) match. Always constructs
/// its worlds via plain `Sim::new` — never swarm `FaultConfig` derivation —
/// so a caller replaying a swarm universe's exact fault schedule must
/// pre-wrap `workload` to reconstruct that `Sim` itself; this checker has no
/// way to recover a swarm config from a bare seed.
pub fn replays_identically<T: PartialEq + std::fmt::Debug>(
    seed: u64,
    workload: impl Fn(&mut Sim) -> Result<T, String>,
) -> Result<(), String> {
    let mut first = Sim::new(seed);
    let r1 = workload(&mut first)
        .map_err(|e| format!("replays_identically: first run failed under seed {seed:#x}: {e}"))?;
    let fp1 = first.durable_fingerprint();

    let mut second = Sim::new(seed);
    let r2 = workload(&mut second)
        .map_err(|e| format!("replays_identically: second run failed under seed {seed:#x}: {e}"))?;
    let fp2 = second.durable_fingerprint();

    if r1 != r2 {
        return Err(format!(
            "replays_identically violated under seed {seed:#x}: results diverged — {r1:?} vs {r2:?}"
        ));
    }
    if fp1 != fp2 {
        return Err(format!(
            "replays_identically violated under seed {seed:#x}: durable fingerprints diverged — {fp1:#x} vs {fp2:#x} (same result, different durable state)"
        ));
    }
    Ok(())
}

/// Ack-durability oracle: runs `rounds` rounds of drive-then-restart-then-
/// verify on THE CALLER'S `Sim`. Each round, `drive` performs one round of
/// app work and returns what it answered success for, as the caller's own
/// `A` — `drive` classifies its own faults via `is_fault_fallout` so a write
/// only appears here if the app actually promised durability for it.
/// `sim.restart()` then collapses the disk as usual, and `verify` checks
/// that every write acked so far (not just this round's) is still present.
/// A `verify` failure fails the whole check, prefixed with the round and
/// seed so a repro can target the exact round. A run in which no round acked
/// anything checked nothing, and gives the universe up by name
/// (`Sim::give_up`) instead of passing.
///
/// One [`Losses`] serves the whole run, handed to both closures, since an
/// ack is judged 1 to `rounds` power cycles after it was made. `drive` acks
/// each write in it with the handle the write committed on (keep the index
/// in `A`), and both closures pass every `Db` they open to
/// [`Losses::opened`] before acking through it or reading from it: any of
/// them can be the first open after a restart, the checker's power cycle or a
/// boot retry's. `verify` excuses a missing acked write only through
/// [`Losses::excuse_absence`]. A workload with no `Db` acks nothing in it, so
/// nothing of its is ever excused.
///
/// **Takes `&mut Sim`, not a seed, and the distinction is load-bearing** —
/// unlike [`replays_identically`] above, which takes a seed because it needs
/// two worlds identical AT TIME ZERO and a used sim cannot provide that. The
/// rule: a checker that needs a FRESH world takes a seed; one that continues
/// THIS world takes `&mut Sim`. This one continues yours, for two reasons that
/// were defects until 2026-09-05:
///
///  - **Coverage.** `Sim::restart` credits the `restart` key on the sim it is
///    called on, and the harness reports the keys of the sim it handed the
///    workload. A checker restarting a private world credits nothing the
///    harness can see, so `require: ["restart"]` over it could never fire —
///    and the `Losses` that says whether a data-loss shortfall may be
///    EXCUSED would answer from the wrong world entirely.
///  - **Faults.** `Sim::new` is `FaultConfig::default()`, which zeroes eleven
///    axes a swarm universe may have set. Building a world here silently ran
///    the property outside the matrix its universe declared while reading as
///    though it were inside it.
///
/// Neither is recoverable from a bare seed: `Sim::with_faults` derives its RNG
/// streams at construction with no rewind, so a seed cannot reconstruct a
/// caller's fault SCHEDULE even given its config.
pub fn acked_implies_durable<A>(
    sim: &mut Sim,
    rounds: u32,
    mut drive: impl FnMut(&mut Sim, &mut Losses) -> Result<Vec<A>, String>,
    mut verify: impl FnMut(&mut Sim, &mut Losses, &[A]) -> Result<(), String>,
) -> Result<(), String> {
    // Named for the error text below, which stays seed-prefixed so a repro line
    // is copy-pasteable — and now names the seed the caller is actually running.
    let seed = sim.seed();
    let mut losses = Losses::new(sim);
    let mut acked: Vec<A> = Vec::new();
    for round in 1..=rounds {
        let mut new_acks = drive(sim, &mut losses).map_err(|e| {
            format!(
                "acked-implies-durable: drive failed in round {round} under seed {seed:#x}: {e}"
            )
        })?;
        acked.append(&mut new_acks);
        sim.restart();
        verify(sim, &mut losses, &acked).map_err(|e| {
            format!("acked-implies-durable violated after round {round} under seed {seed:#x}: {e}")
        })?;
    }
    // Every `verify` above ran over an empty list, so none could have failed.
    if acked.is_empty() {
        sim.give_up(
            "acked-implies-durable: no round acked anything, so there was no claim to check",
            format!("{rounds} rounds"),
        );
    }
    Ok(())
}

/// Boots the way a supervised process boots after a failed boot: restart and
/// retry, which is `Db::open`'s own contract for an IO failure (DESIGN §4).
/// Calls `boot`; when it fails with an error `is_fallout` accepts (injected
/// fault fallout, by the caller's own classifier), calls it again, up to
/// `tries` boots in all. A durable-horizon refusal is judged by
/// [`durable_refusal`] before `is_fallout` sees it, so a caller's classifier
/// cannot excuse one where no durable corruption fired. Each retry marks `boot:retried`, and a retry that
/// boots marks `boot:booted-after-retry`, so a batch can require that retries
/// do more than run. A retry after an injected IO error restarts the process
/// first (`Sim::restart_process`): the failed boot's handles die, the page
/// cache survives, and an armed crash countdown keeps counting. A retry after
/// a crash power-cycles first (`Sim::restart`), since the disk is gone until
/// then. Power-cycling after every failure instead would turn each injected
/// IO error into a crash, collapsing unsynced writes and rolling the
/// restart-time bit flip, which no restarted process does.
///
/// - `Ok(Some(t))`: the first boot that succeeded.
/// - `Ok(None)`, one of two ways, and the sim is left as the last failed boot
///   left it:
///   - every boot met fallout (marked `boot:exhausted`). What happens next is
///     the caller's: a workload whose only node never came up gives up by
///     name (`Sim::give_up`); a round or epoch of a multi-round workload
///     restarts and moves on, because a later phase still has to adjudicate
///     or give up.
///   - a boot was refused for durable corruption at or below the store's
///     horizon, in a universe where durable corruption fired
///     ([`durable_refusal`]). Those bytes are on the disk, so no restart
///     clears them: the helper stops at once, marks `boot:durable-refusal`
///     and gives the universe up under that name. The give-up is the first,
///     so a caller's own later one cannot replace it.
/// - `Err(e)`: the first error `is_fallout` rejects, unchanged and at once. A
///   non-injected error is a finding, never a reason to boot again. So is a
///   durable refusal where no durable corruption fired: nothing excuses it.
///
/// One injected fault used to cost the phase it hit: a workload that booted
/// once gave up on fallout, and a round or an epoch skipped itself. That was
/// cheap only while `Db::open` absorbed a fault inside the table store's open
/// by discarding the store and rebuilding it from the log in the same call.
/// It no longer does (it returns the error, and the next boot retries the same
/// file), so a boot site that does not retry loses the universes, and the
/// rounds, that rebuild used to hand it for free. That includes a round loop:
/// its next round boots again, but the round a failed boot skips is work the
/// property never checks. Aiming one is a measured trade. Unaimed, S5 cost
/// group_commit 8.9% of its verified checks and tenant 11% of its
/// multi-tenant writes over 10 fresh bases (2026-10-01, review I1); aimed, both
/// checked more than before S5.
pub fn boot_through_fallout<T, E: std::fmt::Display>(
    sim: &Sim,
    tries: u32,
    is_fallout: impl Fn(&str) -> bool,
    mut boot: impl FnMut() -> Result<T, E>,
) -> Result<Option<T>, E> {
    assert!(tries > 0, "boot_through_fallout needs at least one boot");
    for attempt in 0..tries {
        if attempt > 0 {
            sim.cover("boot:retried");
            if sim.disk_crashed() {
                sim.restart();
            } else {
                sim.restart_process();
            }
        }
        match boot() {
            Ok(t) => {
                if attempt > 0 {
                    sim.cover("boot:booted-after-retry");
                }
                return Ok(Some(t));
            }
            Err(e) => {
                let text = e.to_string();
                match durable_refusal(sim, &text) {
                    Ok(true) => return Ok(None),
                    Ok(false) => {}
                    Err(_) => return Err(e),
                }
                if !is_fallout(&text) {
                    return Err(e);
                }
            }
        }
    }
    sim.cover("boot:exhausted");
    Ok(None)
}

/// What a boot refused for durable corruption at or below the store's horizon
/// (`FaultReason::DurableHorizon`) ends, for any loop that boots again on
/// fallout: [`boot_through_fallout`] and every final verification's reopen
/// loop. Those bytes are on the disk, so no restart clears them, and booting
/// again only spends the loop's budget before it gives up under the wrong
/// name (S5 re-review R-M2).
///
/// - `Ok(false)`: `text` is no durable refusal; the loop carries on.
/// - `Ok(true)`: it is one, and durable corruption (`bit_flip` or
///   `misdirected_write`) fired in this universe. The universe is given up
///   under the refusal's own name and `boot:durable-refusal` is marked; the
///   loop ends.
/// - `Err(..)`: it is one, but no durable corruption fired, so nothing
///   excuses it. The text names it, and the universe fails.
pub fn durable_refusal(sim: &Sim, text: &str) -> Result<bool, String> {
    if !matches!(classify(text), FaultReason::DurableHorizon) {
        return Ok(false);
    }
    if !sim.world.durable_corruption_fired() {
        return Err(format!(
            "a boot was refused for durable corruption at or below the store's horizon, but no \
             durable corruption fired in this universe, so nothing excuses the refusal: {text}"
        ));
    }
    sim.cover("boot:durable-refusal");
    sim.give_up(
        "the boot was refused: injected corruption reached durable data at or below the store's \
         horizon, which no restart clears, so nothing past it was adjudicated",
        text,
    );
    Ok(true)
}

/// How [`Losses::opened`]'s finding begins; [`classify`] reads it first.
const LOSS_WITHOUT_CORRUPTION: &str =
    "Losses::opened: an acked commit was lost where no durable corruption fired";

/// Which acked writes recovery cut, judged one open at a time: the one rule
/// for when an acked write's absence is excused.
///
/// Recovery refuses a bad frame at or below the store's horizon and cuts the
/// log at one above it, never leaving a hole, so an open keeps exactly the
/// records of the timeline before it through [`Db::recovered_through`], and
/// an acked write whose record's sequence number is above that was cut. Two
/// rules keep the comparison exact. It is made at the first open after the
/// cut, before the new timeline commits anything, because the new
/// timeline's next record takes the first cut number and a later open
/// recovers through numbers a cut ack also had. And a cut ack leaves the
/// pending set at that open, so a number reused on the next timeline is
/// never matched to it. An ack that survived stays pending, since a later
/// restart, a power cycle or a process restart, can cut it too.
///
/// Only durable corruption (`bit_flip`, `misdirected_write`) may cut an
/// acked commit, so [`opened`](Losses::opened) fails the run where none fired,
/// and the acks it would have cut leave the pending set refused, never to be
/// excused. [`excuse_absence`](Losses::excuse_absence) licenses an absence
/// and never requires one, and it excuses no value that is present but
/// wrong: such a value has no cut commit to cite.
///
/// Single-node: the gate asks whether durable corruption fired anywhere in
/// the run, so a workload of several nodes must not use one to excuse one
/// node's loss by a fault on another (each node's disk answers for itself
/// through `SimHost::durable_corruption_fired`). A workload with a converged
/// follower excuses nothing: a record the primary lost to media corruption
/// still lives on the follower, so it asserts that every acked write survives
/// there (spec §4 property 8, the promise M1 replication makes good).
pub struct Losses {
    world: Arc<World>,
    acks: Vec<Ack>,
}

struct Ack {
    seq: u64,
    label: String,
    standing: Standing,
    /// The world's restart count when it was acked (`World::restarts`).
    restarts: u64,
}

/// Where an ack stands. Only a `Pending` one is judged at an open.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// No open has cut it yet.
    Pending,
    /// An open cut it where durable corruption fired: its absence is excused.
    Cut,
    /// An open cut it where none fired, and `opened` failed the run: never
    /// excused, whatever fires later.
    Refused,
}

impl Losses {
    /// An empty ledger for `sim`'s run.
    pub fn new(sim: &Sim) -> Losses {
        Losses {
            world: sim.world.clone(),
            acks: Vec::new(),
        }
    }

    /// Records that the write whose record took sequence number `seq` on
    /// `db`, the handle it committed on, was acknowledged, under `label` (for
    /// `Drive`, `"<METHOD> <path>"`), and returns its index. Ack a write only
    /// once its answer is a success, with the number its own record took:
    /// `db.last_applied()` right after a `Db::transact` that wrote one record,
    /// or a kernel request's slot in `SimSource::commits()`. A write that
    /// committed nothing has no number and is never acked.
    ///
    /// Panics when `seq` is past `db.last_applied()`: no write committed a
    /// number past the log's end, so acking one is a programming error, and
    /// a check could otherwise excuse the absence of a write that never was.
    pub fn acked(&mut self, db: &Db, seq: u64, label: impl std::fmt::Display) -> usize {
        let label = label.to_string();
        let last = db.last_applied();
        assert!(
            last.is_some_and(|last| seq <= last),
            "Losses::acked(&db, {seq}, \"{label}\"): sequence number {seq} is past the end of \
             this handle's log, {}, so no write committed it and it cannot be acked. Ack the \
             record the write committed: `db.last_applied()` read right after the commit, on \
             the handle it committed on, or the request's `SimSource::commits()` slot",
            match last {
                Some(last) => format!("whose last record is {last} (`db.last_applied()`)"),
                None => "which holds no record (`db.last_applied()` is None)".to_string(),
            }
        );
        self.acks.push(Ack {
            seq,
            label,
            standing: Standing::Pending,
            restarts: self.world.restarts(),
        });
        self.acks.len() - 1
    }

    /// Judges one open. Call it with every `Db` opened after an ack, in open
    /// order, each before anything is acked through it (writes through it
    /// before the call are fine): `recovered_through` is fixed at open, and the
    /// first open after a restart is the one that says what the cut took,
    /// after a process restart (`Sim::restart_process`) as after a power
    /// cycle, since recovery cuts a misdirected frame above the store's
    /// horizon at either (a process restart keeps the page cache, and a store
    /// whose close failed, as a kill's does, keeps its last checkpoint's
    /// horizon). Open a `Db` after an ack only after a restart: to model an
    /// exit, drop the old handle and call `sim.restart_process()`. Every
    /// pending ack whose number is above `db.recovered_through()` was cut, and
    /// leaves the pending set.
    ///
    /// `Err` when it would mark an ack cut and no durable corruption fired in
    /// this run: the workload acked a record that was not durable, or the
    /// platform lost one. That is a finding, never fallout, so return it as
    /// the run's error. Nothing is marked cut then: those acks leave the
    /// pending set refused, so nothing is ever excused for them, even where
    /// corruption fires later.
    ///
    /// Panics when an ack made since the last restart would read as cut:
    /// either `db` was opened before that ack (a handle kept across rounds,
    /// or the first open judged after acks made through it), and judging it
    /// would excuse an absence nothing caused, or it was reopened with no
    /// restart since, which this contract does not allow: such a reopen can
    /// cut legitimately (a store whose close failed), and the guard cannot
    /// tell it from a stale handle. A guard, not a proof: a handle kept
    /// across a restart passes it.
    pub fn opened(&mut self, db: &Db) -> Result<(), String> {
        let through = db.recovered_through();
        let cut: Vec<usize> = (0..self.acks.len())
            .filter(|&i| {
                let ack = &self.acks[i];
                ack.standing == Standing::Pending && through.is_none_or(|through| ack.seq > through)
            })
            .collect();
        let shown = match through {
            Some(through) => through.to_string(),
            None => "nothing (the log it recovered was empty)".to_string(),
        };
        let restarts = self.world.restarts();
        if let Some(&i) = cut.iter().find(|&&i| self.acks[i].restarts == restarts) {
            let ack = &self.acks[i];
            panic!(
                "Losses::opened(&db): ack {i} (\"{}\") was acknowledged at log sequence {} after \
                 the disk last restarted, and this Db recovered through {shown}, below it, with \
                 no restart since: either the Db was opened before that ack, or it was reopened \
                 without a restart. Pass opened each Db as it opens, before anything is acked \
                 through it, never a handle kept from before an ack: judged by one, every later \
                 ack reads as cut, and its absence would be excused though nothing lost it. Open \
                 a Db after an ack only after a restart: to model an exit, drop the old handle, \
                 then call sim.restart_process()",
                ack.label, ack.seq
            );
        }
        if let Some(&first) = cut.first()
            && !self.world.durable_corruption_fired()
        {
            let ack = &self.acks[first];
            let through = shown;
            let finding = format!(
                "{LOSS_WITHOUT_CORRUPTION}: ack {first} (\"{}\") was acknowledged at log \
                 sequence {}, but this open recovered through {through}, so recovery cut \
                 it, and neither bit_flip nor \
                 misdirected_write fired in this run, the only faults that may cut an acked \
                 commit. Either the workload acked a record that was not durable, or the \
                 platform lost one. Ack the sequence number a write's own record took, once its \
                 answer is a success: `db.last_applied()` right after a `transact` that wrote \
                 one record, or the request's `SimSource::commits()` slot. If the acks are \
                 right, the platform lost a durable commit: report it with this run's seed.",
                ack.label, ack.seq
            );
            for i in cut {
                self.acks[i].standing = Standing::Refused;
            }
            return Err(finding);
        }
        for i in cut {
            self.acks[i].standing = Standing::Cut;
        }
        Ok(())
    }

    /// `true` exactly when an open marked ack `ack` cut, and never for one
    /// [`opened`](Losses::opened) refused. Then the absence of that write's
    /// effect (a row, a job, an event) is excused: the run records an
    /// [`Excused`] carrying `missing` (`Sim::excused`) and marks
    /// `excuse:absence`. On `false` it records nothing, and the absence is
    /// the check's to fail. Panics when `ack` is not an index
    /// [`acked`](Losses::acked) returned.
    pub fn excuse_absence(&self, ack: usize, missing: impl std::fmt::Display) -> bool {
        self.excuse_absence_as(ack, ack, missing)
    }

    /// [`excuse_absence`](Losses::excuse_absence), recording the excuse under
    /// `shown` rather than the ack's own index: `Drive` names an excuse by
    /// the request it was asked about, whose ack may be another request's
    /// (an answer replayed from its first copy's record).
    pub(crate) fn excuse_absence_as(
        &self,
        ack: usize,
        shown: usize,
        missing: impl std::fmt::Display,
    ) -> bool {
        let n = self.acks.len();
        let Some(entry) = self.acks.get(ack) else {
            panic!(
                "Losses::excuse_absence({ack}, ..): no ack has index {ack}, since Losses::acked \
                 has returned {n} (the indices below {n}); pass the index acked returned for the \
                 write whose absence this is"
            );
        };
        if entry.standing != Standing::Cut {
            return false;
        }
        let mut state = self.world.lock();
        state.cover("excuse:absence");
        state.excused.push(Excused {
            ack: shown,
            label: entry.label.clone(),
            seq: entry.seq,
            missing: missing.to_string(),
        });
        true
    }
}

/// Rows `events` reads per `scan_from` call; it pages until a call returns
/// fewer, so no read is capped at one page.
pub const EVENTS_PAGE: usize = 256;

/// Every durable event of type `E` in `snap`, decoded, in log order, across
/// every tenant. Reads the whole log a page at a time, so it holds past
/// [`EVENTS_PAGE`] events. A row is decoded only under the shape it was
/// written with, as delivery does: a different fingerprint, a payload that
/// does not decode as `E`, or bytes left over after it is an `Err` naming the
/// event, the row id and the fix (read it with the type that wrote it), never
/// a skipped row.
pub fn events<E: Event>(snap: &Snapshot) -> Result<Vec<E>, String> {
    read_events("events", snap, None)
}

/// [`events`] for the events emitted in one tenant's scope (`#[event(scoped_by
/// = ..)]`), where `tenant` is the raw id. A `#[event(global)]` type does not
/// compile here: it has no tenant, so the read could only be empty.
pub fn events_scoped<E: Event>(snap: &Snapshot, tenant: u64) -> Result<Vec<E>, String>
where
    E::Scope: Tenant,
{
    read_events("events_scoped", snap, Some(tenant))
}

// `EventRow` is one platform table holding every tenant's rows, so a tenant's
// events are the rows whose `scope` matches, not a `scan_from_scoped` range.
fn read_events<E: Event>(
    who: &str,
    snap: &Snapshot,
    tenant: Option<u64>,
) -> Result<Vec<E>, String> {
    let mut out = Vec::new();
    let mut from = 0;
    loop {
        let at = from;
        let page: Vec<EventRow> = snap
            .scan_from(from, EVENTS_PAGE)
            .map_err(|e| format!("{who}: reading the event log from id {from}: {e}"))?;
        for row in &page {
            from = row.id.raw() + 1;
            if row.name != E::NAME || tenant.is_some_and(|t| row.scope != Some(t)) {
                continue;
            }
            let id = row.id.raw();
            if row.shape != Some(E::FINGERPRINT) {
                let written = row
                    .shape
                    .map_or("none".to_string(), |shape| format!("{shape:#018x}"));
                return Err(format!(
                    "{who}: event \"{}\" row {id} was written under fingerprint {written}, but \
                     this type's is {:#018x}; the log holds another shape of the event — read it \
                     with the type that wrote it (a changed event is a new #[event] type under a \
                     new name, GUIDE §11)",
                    E::NAME,
                    E::FINGERPRINT
                ));
            }
            let undecodable = |detail: String| {
                format!(
                    "{who}: event \"{}\" row {id} does not decode: {detail}. It was written by a \
                     different shape of the event, through a change inside a type one of its \
                     fields holds, which the fingerprint cannot see (GUIDE §12), so read it with \
                     the type that wrote it; if no such type changed, the stored bytes are corrupt",
                    E::NAME
                )
            };
            let mut input = &row.payload[..];
            let event = E::decode(&mut input).map_err(|e| undecodable(e.to_string()))?;
            if !input.is_empty() {
                return Err(undecodable(format!(
                    "{} bytes left over after the payload",
                    input.len()
                )));
            }
            out.push(event);
        }
        if page.len() < EVENTS_PAGE {
            return Ok(out);
        }
        // A full page that left the cursor where it was would be read again
        // forever: the cursor moves past every row read, matched or not.
        assert!(
            from > at,
            "{who}: a full page of the event log from id {at} left the cursor at {from}; it must \
             move past every row read, matched or not, or the read never ends"
        );
    }
}

/// Every call that reached a remote carries the key of a job in `snap`, the
/// recovered store (outbound-effects spec §10): a call never fires for an
/// enqueue that is not durable. Single-node. One sim box's only loss window is
/// media corruption: where `bit_flip` or `misdirected_write` fired, a cut
/// enqueue whose call was already made fails this check, so such a failure
/// gives the universe up, never passes it: [`durable_jobs_or_give_up`] runs
/// this check and gives such a universe up, and `Drive::recover` and a hand
/// driver call that, once [`dead_hooks_succeeded`] has passed, since a
/// failure outranks the give-up. Attributes by `OutboundCall::key`, never by
/// where the app put the key.
pub fn calls_have_durable_jobs(sim: &Sim, snap: &Snapshot) -> Result<(), String> {
    let keys: BTreeSet<[u8; 16]> = snap
        .scan::<JobRow>()
        .map_err(|e| format!("calls_have_durable_jobs: scanning the jobs: {e}"))?
        .into_iter()
        .filter_map(|row| row.outbound_key)
        .collect();
    for d in sim.outbound_deliveries() {
        if !keys.contains(d.key.as_bytes()) {
            return Err(format!(
                "calls_have_durable_jobs: a call to {} with key {} reached the remote at {}ns, but \
                 no job in the recovered store carries that key — a call fired for an enqueue \
                 that never became durable",
                d.host,
                d.key.as_str(),
                d.at
            ));
        }
    }
    Ok(())
}

/// The reason [`durable_jobs_or_give_up`] gives a run up under.
const ORPHAN_CALL: &str = "injected corruption cut an enqueue after its call reached the remote";

/// [`calls_have_durable_jobs`] on `snap`, with the one give-up it allows,
/// shared by `Drive::recover` and every hand driver. Single-node: one sim
/// box's only loss window is media corruption, which can cut an
/// acknowledged enqueue whose call was already made, and no request's
/// commit names the enqueue, so the excuse is the run's, not one request's.
///
/// - `Ok(false)`: every call carries a durable job's key.
/// - `Ok(true)`: one did not, and durable corruption (`bit_flip`,
///   `misdirected_write`) fired in this run. The run is given up under
///   `injected corruption cut an enqueue after its call reached the remote`,
///   with the check's text as the detail; the caller returns `Ok(())`.
/// - `Err`: one did not, and nothing fired that could cut an enqueue: the
///   check's text, a finding.
///
/// A failure outranks a give-up, so run [`dead_hooks_succeeded`] first: a
/// run whose `on_dead` hook failed fails, whatever this would have given up.
pub fn durable_jobs_or_give_up(sim: &Sim, snap: &Snapshot) -> Result<bool, String> {
    match calls_have_durable_jobs(sim, snap) {
        Ok(()) => Ok(false),
        Err(e) if sim.world.durable_corruption_fired() => {
            sim.give_up(ORPHAN_CALL, e);
            Ok(true)
        }
        Err(e) => Err(e),
    }
}

/// A key carries exactly one request (0.5.0 spec §5 D, DECISIONS §14): every
/// row that holds one has the same name and the same payload bytes, and at
/// most one of them is not Dead. A constant or data-derived key puts two
/// requests under one; two live rows under a key would send the effect twice.
/// Only a re-issue from `on_dead` copies a key, together with its request, and
/// the row it copies is Dead by then.
pub fn keys_are_per_effect(snap: &Snapshot) -> Result<(), String> {
    struct Held {
        first: JobRow,
        live: Option<u64>,
    }
    let mut seen: BTreeMap<[u8; 16], Held> = BTreeMap::new();
    for row in snap
        .scan::<JobRow>()
        .map_err(|e| format!("keys_are_per_effect: scanning the jobs: {e}"))?
    {
        let Some(key) = row.outbound_key else {
            continue;
        };
        let live = (row.status != JobStatus::Dead).then(|| row.id.raw());
        let Some(held) = seen.get_mut(&key) else {
            seen.insert(key, Held { first: row, live });
            continue;
        };
        let differs = if held.first.name != row.name {
            Some("name")
        } else if held.first.payload != row.payload {
            Some("payload")
        } else {
            None
        };
        if let Some(differs) = differs {
            return Err(format!(
                "keys_are_per_effect: jobs {} and {} carry the same idempotency key {} but not the \
                 same request (their {differs} differs) — a key carries exactly one request; \
                 only a re-issue from on_dead copies a key, and it copies the request with it",
                held.first.id.raw(),
                row.id.raw(),
                IdempotencyKey::from_bytes(key).as_str()
            ));
        }
        if let (Some(a), Some(b)) = (held.live, live) {
            return Err(format!(
                "keys_are_per_effect: jobs {a} and {b} carry the same idempotency key {} and \
                 neither is Dead — a key is copied only by a re-issue of a Dead job, so two \
                 live jobs under one key would send the effect twice",
                IdempotencyKey::from_bytes(key).as_str()
            ));
        }
        held.live = held.live.or(live);
    }
    Ok(())
}

/// After the tail, every outbound job that is due at `at` is Done or Dead
/// (spec §10; 0.5.0 spec §5 E). It is for a hand driver: `Drive::recover`
/// returns only once no Pending outbound row is due at `Recovered::wall`, so
/// after it this cannot fail. `at` is the wall time the tail ended at,
/// `sim.clock().wall()` read after the hand driver's last run. A Pending row
/// with no attempt made and a due time after `at` is not judged: a delayed
/// enqueue, or a re-issue scheduled later, is not yet due. Every other
/// Pending outbound row fails, the first by id. Call it only after
/// `quiesce_disk_faults`, `quiesce_outbound_faults`, and a run until the
/// outbound work settles, which `Drive::recover` makes.
pub fn outbound_settles_by_horizon(snap: &Snapshot, at: WallTime) -> Result<(), String> {
    for row in snap
        .scan::<JobRow>()
        .map_err(|e| format!("outbound_settles_by_horizon: scanning the jobs: {e}"))?
    {
        let not_yet_due = row.attempts == 0 && row.due_at > at;
        if row.outbound_key.is_some() && row.status == JobStatus::Pending && !not_yet_due {
            return Err(format!(
                "outbound_settles_by_horizon: job {} (\"{}\") is still Pending at {at} after the \
                 tail, at attempt {}, due {} — an outbound job that is due settles or retries \
                 to Dead; one that does neither was lost by the kernel",
                row.id.raw(),
                row.name,
                row.attempts,
                row.due_at
            ));
        }
    }
    Ok(())
}

/// Marks `dead:<job>`, the job's `JobDef::dead_coverage`, once per Dead row
/// in `app`'s store, whatever the job's stance, so a sim can `require:` that
/// a job's Dead path ran (0.5.0 spec §5 E). `Drive::recover` calls it last;
/// a hand driver calls it once, on the App of its last kernel
/// (`kernel.app()`), after the tail. It reads the store and draws nothing,
/// so a run in which nothing goes Dead marks nothing and replays as before. A
/// Dead row of a job this App does not mount has no key, and marks nothing.
/// Its `Err` is a failed read of the store, in the store's own words.
pub fn mark_dead_coverage(sim: &Sim, app: &App) -> Result<(), String> {
    let snap = app.db().snapshot().map_err(|e| e.to_string())?;
    for row in snap.scan::<JobRow>().map_err(|e| e.to_string())? {
        if row.status != JobStatus::Dead {
            continue;
        }
        if let Some(key) = app.dead_coverage_for_sim(&row.name) {
            sim.cover(key);
        }
    }
    Ok(())
}

/// No `on_dead` hook failed in `snap`, the recovered store (0.5.0 spec §5 C):
/// no Dead row's `last_error` begins with `HOOK_FAILED`. A failed hook's
/// Dead mark commits alone under that prefix, so what the hook was to do
/// never happened, and the prefix is the durable evidence, read here through
/// any number of restarts. Only the dispatcher writes it: an app's own text
/// that begins with it is stored behind `job error: `, so app text can
/// neither forge a failure here nor hide one. Fails on the first such row,
/// by id. A hook's platform fault is not a failure, since the job re-runs.
pub fn dead_hooks_succeeded(snap: &Snapshot) -> Result<(), String> {
    for row in snap
        .scan::<JobRow>()
        .map_err(|e| format!("dead_hooks_succeeded: scanning the jobs: {e}"))?
    {
        if row.status != JobStatus::Dead {
            continue;
        }
        let Some(rest) = row
            .last_error
            .as_deref()
            .and_then(|e| e.strip_prefix(HOOK_FAILED))
        else {
            continue;
        };
        return Err(format!(
            "dead_hooks_succeeded: job {} (\"{}\") is Dead and its on_dead hook failed: {rest} — \
             the Dead mark committed alone, so what the hook was to do (tell someone, re-issue the \
             effect) did not happen; fix the hook and replay this seed",
            row.id.raw(),
            row.name
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use charpente_core::db::{Db, DbConfig, Job, Schema, Tx, outbound_fingerprint};
    use charpente_core::io::{Disk, Entropy};
    use charpente_core::io::{HttpMethod, Outbound, OutboundCall};
    use charpente_core::table::{Codec, Unscoped};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn recognizes_all_recognized_families_and_nothing_else() {
        for fallout in [
            "simulated disk write error (injected fault)",
            "simulated fsync failure — durability of writes since the last successful sync is unknown",
            "WAL poisoned by an earlier IO failure",
            "engine poisoned: a durable record failed to apply",
            "Storage error: close and re-open the database",
            "injected read error",
        ] {
            assert!(is_fault_fallout(fallout), "must classify: {fallout}");
        }
        for real_bug in [
            "row decode: needed 8 bytes for u64, 3 left — schema drift or corruption",
            "assertion failed: durable.is_some_and(|d| d >= applied)",
            "exactly-once violated: hits 3, done 2 for key 7",
            // A recognized family, but not fallout by its text: only a check
            // that durable corruption fired excuses it (S3b item 0).
            "log frame 3 is invalid but at-or-below the store's durable horizon 7 — this is \
             corruption of acknowledged records, not a torn tail, and truncating it would \
             silently lose data; restore this node from a replica or backup (DESIGN §2)",
        ] {
            assert!(!is_fault_fallout(real_bug), "must NOT classify: {real_bug}");
        }
    }

    // ---------------------------------------------------------- classify

    #[test]
    fn classify_pins_each_family_to_its_exemplar() {
        use FaultReason::*;

        for injected in [
            "simulated disk write error (injected fault)",
            "simulated fsync failure — durability of writes since the last successful sync is unknown",
            "injected read error",
        ] {
            assert_eq!(classify(injected), Injected, "{injected}");
        }
        for poisoned in [
            "WAL poisoned by an earlier IO failure",
            "engine poisoned: a durable record failed to apply",
        ] {
            assert_eq!(classify(poisoned), Poisoned, "{poisoned}");
        }
        assert_eq!(
            classify("Storage error: close and re-open the database"),
            RedbLatch
        );

        // Precedence pin (review I1): transactions.rs's/http.rs's/tenant.rs's
        // narrower `matches!(classify(t), Injected)` wrappers accept injected
        // text only because `Injected` is tested before `Poisoned`/`RedbLatch`
        // above. A text carrying both an injected AND
        // a poisoned wording must land `Injected` — is_fault_fallout's own
        // tests are order-invariant (a union can't see arm order) and every
        // other exemplar here is single-family, so nothing else in the
        // workspace would catch an arm reorder that demoted `Injected`.
        assert_eq!(
            classify(
                "simulated disk write error (injected fault) — WAL poisoned by an earlier IO failure"
            ),
            Injected
        );

        assert_eq!(
            classify(
                "log frame 3 is invalid but at-or-below the store's durable horizon 7 — this is \
                 corruption of acknowledged records, not a torn tail, and truncating it would \
                 silently lose data; restore this node from a replica or backup (DESIGN §2)"
            ),
            DurableHorizon
        );
        for real_bug in [
            "row decode: needed 8 bytes for u64, 3 left — schema drift or corruption",
            "assertion failed: durable.is_some_and(|d| d >= applied)",
            "exactly-once violated: hits 3, done 2 for key 7",
        ] {
            assert_eq!(classify(real_bug), Unrelated, "{real_bug}");
        }

        // db.rs's compacted-log rebuild refusal (Db::open) shares NO needle
        // with any family today — it is Unrelated here, and the replication
        // workload's own arm (tests/replication.rs, matching on "cannot be
        // rebuilt from the log alone") is its handler, not this classifier.
        // Pinned so a future needle addition can't silently absorb it here.
        assert_eq!(
            classify(
                "table store cannot open (...) and the log is compacted to seq 3 — the records \
                 below the store's last checkpoint no longer exist locally, so the store cannot \
                 be rebuilt from the log alone; restore this node from a replica or backup, or \
                 widen DbConfig::retain_segments (DESIGN §4)"
            ),
            Unrelated
        );

        // The reword discriminator: a deliberate rewording of the
        // durable-horizon exemplar sharing NO needle with any recognized
        // family (contrast "WAL was poisoned earlier", which still contains
        // "poisoned" and would wrongly classify Poisoned). Proves a
        // product-text reword now fails HERE, loudly and by name — the one
        // prose-coupling point — instead of silently reclassifying inside
        // whichever workload's oracle happened to see the text first.
        assert_eq!(
            classify("the write-ahead log was corrupted by an earlier fault"),
            Unrelated
        );
    }

    /// The kernel's clock stop and its open and promote refusals (charpente's
    /// `kernel/clock.rs`) are a name, like the durable-horizon refusal: text
    /// alone never excuses one, since a platform suite runs with the clock axes
    /// off and a refusal there is a bug. `clock_fallout` excuses one only once
    /// a clock axis acted in the run: a skewed read, a step back, or a read
    /// after a downtime jump. One exemplar of each text, verbatim, and no
    /// other family's exemplar reads as one.
    #[test]
    fn a_clock_refusal_is_fallout_only_where_a_clock_axis_fired() {
        use crate::FaultConfig;
        use charpente_core::io::Clock;

        let texts = [
            "clock went backwards: this node's wall clock reads 2026-01-01T00:00:39.000Z, 61s \
             behind 2026-01-01T00:01:40.000Z, the latest time it already used — more than the \
             60s charpente tolerates (CLOCK_TOLERANCE). The node stopped rather than extend \
             sessions or delay schedules by that much. Fix the system clock (check NTP) and \
             restart; if the clock is right, the earlier reading came from a clock that ran \
             ahead, and the node runs again after 2026-01-01T00:00:40.000Z.",
            "clock stalled: this node's wall clock has not advanced past \
             2026-01-01T00:01:40.000Z, the latest time it already used, for 61s of elapsed time \
             — more than the 60s charpente tolerates (CLOCK_TOLERANCE). The node stopped rather \
             than hold sessions open and schedules still. Fix the system clock (check NTP) and \
             restart.",
            "refusing to open: this node's wall clock reads 2026-01-01T00:00:39.000Z, 61s behind \
             2026-01-01T00:01:40.000Z, the latest time this data directory recorded — more than \
             the 60s charpente tolerates (CLOCK_TOLERANCE). Fix the system clock (check NTP); if \
             the clock is right, the recorded time came from a clock that ran ahead, and the \
             node will open after 2026-01-01T00:00:40.000Z.",
            "refusing to promote: this node's wall clock reads 2026-01-01T00:00:39.000Z, 61s \
             behind 2026-01-01T00:01:40.000Z, the latest time this data directory recorded — \
             more than the 60s charpente tolerates (CLOCK_TOLERANCE). Fix the system clock \
             (check NTP); if the clock is right, the recorded time came from a clock that ran \
             ahead, and the node will promote after 2026-01-01T00:00:40.000Z.",
        ];
        let quiet = Sim::with_faults(0xC10C_F001, FaultConfig::none());
        quiet.clock().wall();
        let skewed = Sim::with_faults(
            0xC10C_F002,
            FaultConfig {
                clock_skew: 90_000_000_000,
                ..FaultConfig::none()
            },
        );
        let stepped = Sim::with_faults(
            0xC10C_F003,
            FaultConfig {
                clock_step_back: (1.0, std::time::Duration::from_secs(120)),
                ..FaultConfig::none()
            },
        );
        let jumped = Sim::with_faults(
            0xC10C_F004,
            FaultConfig {
                clock_downtime: (1.0, std::time::Duration::from_secs(3 * 86_400)),
                ..FaultConfig::none()
            },
        );
        jumped.restart();
        for text in texts {
            assert_eq!(classify(text), FaultReason::ClockRefused, "{text}");
            assert!(clock_refused(text), "{text}");
            assert!(!is_fault_fallout(text), "text alone excuses it: {text}");
            assert!(
                !clock_fallout(&quiet, text),
                "excused with no clock axis on: {text}"
            );
            assert!(
                !clock_fallout(&jumped, text),
                "excused by a jump no reading has shown yet: {text}"
            );
        }
        skewed.clock().wall();
        stepped.clock().wall();
        jumped.clock().wall();
        for (sim, axis) in [
            (&skewed, "skew"),
            (&stepped, "a step back"),
            (&jumped, "downtime"),
        ] {
            for text in texts {
                assert!(clock_fallout(sim, text), "not excused after {axis}: {text}");
            }
        }
        for other in [
            "simulated disk write error (injected fault)",
            "WAL poisoned by an earlier IO failure",
            "Storage error: close and re-open the database",
            "log frame 3 is invalid but at-or-below the store's durable horizon 7",
            "exactly-once violated: hits 3, done 2 for key 7",
            // A refusal to open for another reason is not a clock refusal.
            "refusing to open: the data directory was written by charpente 0.2",
        ] {
            assert!(!clock_refused(other), "{other}");
            assert_ne!(classify(other), FaultReason::ClockRefused, "{other}");
            assert!(!clock_fallout(&stepped, other), "{other}");
        }
    }

    /// The instant each clock text names round-trips through `WallTime`'s
    /// Display, and nothing else parses.
    #[test]
    fn clock_reopens_after_reads_the_instant_each_clock_text_names() {
        let stop = "clock went backwards: this node's wall clock reads 2026-01-01T00:00:39.000Z, \
                    61s behind 2026-01-01T00:01:40.000Z, the latest time it already used — more \
                    than the 60s charpente tolerates (CLOCK_TOLERANCE). The node stopped rather \
                    than extend sessions or delay schedules by that much. Fix the system clock \
                    (check NTP) and restart; if the clock is right, the earlier reading came from \
                    a clock that ran ahead, and the node runs again after 2026-01-01T00:00:40.000Z.";
        assert_eq!(
            clock_reopens_after(stop),
            Some(WallTime::from_nanos(1_767_225_640_000_000_000))
        );
        for verb in ["open", "promote"] {
            let refusal = format!(
                "refusing to {verb}: this node's wall clock reads 2024-02-29T23:59:58.250Z, \
                 79.62s behind 2024-03-01T00:01:17.870Z, the latest time this data directory \
                 recorded — more than the 60s charpente tolerates (CLOCK_TOLERANCE). Fix the \
                 system clock (check NTP); if the clock is right, the recorded time came from a \
                 clock that ran ahead, and the node will {verb} after 2024-03-01T00:00:17.870Z."
            );
            let at = clock_reopens_after(&refusal).expect(&refusal);
            assert_eq!(at.to_string(), "2024-03-01T00:00:17.870Z");
        }
        let mut state = 0x0A57_7E11_u64;
        for _ in 0..2_000 {
            // Up to the year 2554, at millisecond precision.
            let nanos = crate::rng::splitmix64(&mut state) / 1_000_000 * 1_000_000;
            let t = WallTime::from_nanos(nanos);
            let text = format!("clock went backwards: … the node runs again after {t}.");
            assert_eq!(clock_reopens_after(&text), Some(t), "{t}");
        }
        let stall = "clock stalled: this node's wall clock has not advanced past \
                     2026-01-01T00:01:40.000Z, the latest time it already used, for 61s of \
                     elapsed time — more than the 60s charpente tolerates (CLOCK_TOLERANCE). The \
                     node stopped rather than hold sessions open and schedules still. Fix the \
                     system clock (check NTP) and restart.";
        assert!(clock_refused(stall));
        assert_eq!(
            clock_reopens_after(stall),
            None,
            "a stall names no instant: a clock that stopped advancing is not waited out"
        );
        for other in [
            "simulated disk write error (injected fault): retry after 2026-01-01T00:00:40.000Z.",
            "clock went backwards: the node runs again after a while.",
            "clock went backwards: the node runs again after 2026-13-01T00:00:40.000Z.",
            "clock went backwards: the node runs again after 2026-01-01T00:00:40.000",
        ] {
            assert_eq!(clock_reopens_after(other), None, "{other}");
        }
    }

    /// Each time field is refused alone one past its range, and the last
    /// millisecond of a day is read. A text naming no real instant gives
    /// `None`, never a wait for one.
    #[test]
    fn clock_reopens_after_refuses_each_time_field_past_its_range() {
        let at = |stamp: &str| {
            clock_reopens_after(&format!(
                "clock went backwards: … the node runs again after {stamp}."
            ))
        };
        for stamp in [
            "2026-01-01T24:00:00.000Z",
            "2026-01-01T23:60:00.000Z",
            "2026-01-01T23:59:60.000Z",
        ] {
            assert_eq!(at(stamp), None, "{stamp}");
        }
        assert_eq!(
            at("2026-01-01T23:59:59.999Z"),
            Some(WallTime::from_nanos(1_767_311_999_999_000_000))
        );
    }

    /// The date arithmetic across the months it treats apart: January and
    /// February count from the year before, 29 February of a leap year, the
    /// first of March after it, and a year boundary. Each instant's Display is
    /// the text, and it is read back to the millisecond. Epoch milliseconds
    /// from Python's `datetime`.
    #[test]
    fn clock_reopens_after_reads_dates_across_months_and_years() {
        for (stamp, millis) in [
            ("2023-01-31T08:15:30.125Z", 1_675_152_930_125_u64),
            ("2023-02-01T00:00:00.000Z", 1_675_209_600_000),
            ("2023-02-28T23:59:59.999Z", 1_677_628_799_999),
            ("2024-02-29T12:34:56.789Z", 1_709_210_096_789),
            ("2024-03-01T00:00:00.001Z", 1_709_251_200_001),
            ("2025-12-31T23:59:59.999Z", 1_767_225_599_999),
            ("2026-01-01T00:00:00.000Z", 1_767_225_600_000),
        ] {
            let t = WallTime::from_nanos(millis * 1_000_000);
            assert_eq!(t.to_string(), stamp);
            let text = format!(
                "refusing to open: this node's wall clock … and the node will open after {t}."
            );
            assert_eq!(clock_reopens_after(&text), Some(t), "{stamp}");
        }
    }

    /// Each outcome, with what it leaves on the run: a clock refusal this run's
    /// faults explain is waited out (one second past its instant, then one
    /// process restart) and booted again; a third refusal fails, naming a
    /// platform clock defect, and gives nothing up; and anything else, the stall stop or a
    /// refusal no clock fault explains included, comes back at once, with no
    /// wait and no restart.
    #[test]
    fn wait_out_clock_refusal_waits_past_the_instant_twice_at_most() {
        use crate::FaultConfig;

        // A skew acted at the first read, so `clock_fallout` excuses a clock
        // refusal on this run.
        let sim = Sim::with_faults(
            0xC10C_F005,
            FaultConfig {
                clock_skew: 90_000_000_000,
                ..FaultConfig::none()
            },
        );
        let refused_until = |sim: &Sim, ahead: u64| {
            let at = WallTime::from_nanos(sim.clock().wall().as_nanos() + ahead);
            format!("refusing to open: this node's wall clock … and the node will open after {at}.")
        };
        let restarts = |sim: &Sim| sim.coverage().get("restart:process").copied().unwrap_or(0);

        let mut boots = 0;
        let booted = wait_out_clock_refusal(&sim, || {
            boots += 1;
            Ok(Some(boots))
        });
        assert_eq!(booted, Ok(Some(1)), "a clean boot is returned as it is");
        assert_eq!(
            (sim.now().as_nanos(), restarts(&sim)),
            (0, 0),
            "with no refusal there is no wait and no restart"
        );

        let first = refused_until(&sim, 30_000_000_000);
        // The text names its instant to the millisecond.
        let wait = clock_reopens_after(&first).unwrap().as_nanos() - sim.clock().wall().as_nanos()
            + 1_000_000_000;
        assert!((30_000_000_000..=31_000_000_000).contains(&wait), "{wait}");
        let mut boots = 0;
        let booted = wait_out_clock_refusal(&sim, || {
            boots += 1;
            if boots == 1 {
                Err(first.clone())
            } else {
                Ok(Some(boots))
            }
        });
        assert_eq!(booted, Ok(Some(2)), "boots again after the wait");
        assert_eq!(
            (sim.now().as_nanos(), restarts(&sim)),
            (wait, 1),
            "one wait sleeps one second past the instant the refusal names, then restarts the \
             process once"
        );
        assert_eq!(sim.gave_up(), None);

        // A fourth call panics, so a loop that never stops waiting fails here
        // instead of sleeping forever.
        let mut boots = 0;
        let booted = wait_out_clock_refusal(&sim, || -> Result<Option<u32>, String> {
            boots += 1;
            assert!(boots <= 3, "wait_out_clock_refusal booted a fourth time");
            Err(refused_until(&sim, 5_000_000_000))
        });
        assert_eq!(
            (boots, restarts(&sim)),
            (3, 3),
            "three refusals: two waits, each with its restart, and no third"
        );
        let defect = "the boot was refused for the clock a third time, after two waits past the \
                      instant each refusal named. One wait always suffices, since nothing moves \
                      the clock or the recorded time in between, so this is a platform clock \
                      defect, not the app's: report it with this run's seed. The third refusal: \
                      ";
        let err = booted.expect_err("a third refusal fails the run");
        assert!(
            err.strip_prefix(defect)
                .is_some_and(|refusal| refusal.starts_with("refusing to open: ")),
            "the text names the defect, then the last refusal: {err}"
        );
        assert_eq!(sim.gave_up(), None, "a platform defect is never a give-up");

        let stall = "clock stalled: this node's wall clock has not advanced past \
                     2026-01-01T00:01:40.000Z, the latest time it already used, for 61s of \
                     elapsed time — more than the 60s charpente tolerates (CLOCK_TOLERANCE). The \
                     node stopped rather than hold sessions open and schedules still. Fix the \
                     system clock (check NTP) and restart.";
        let quiet = Sim::with_faults(0xC10C_F006, FaultConfig::none());
        for (sim, text) in [
            (&sim, stall.to_string()),
            (
                &sim,
                "simulated disk write error (injected fault)".to_string(),
            ),
            (&quiet, refused_until(&quiet, 5_000_000_000)),
        ] {
            let (now, before) = (sim.now(), restarts(sim));
            let mut boots = 0;
            let out = wait_out_clock_refusal(sim, || -> Result<Option<()>, String> {
                boots += 1;
                Err(text.clone())
            });
            assert_eq!(out, Err(text.clone()), "comes back unchanged");
            assert_eq!(
                (boots, sim.now(), restarts(sim)),
                (1, now, before),
                "no wait and no restart: {text}"
            );
        }
        assert!(quiet.gave_up().is_none());
        let mut ended = false;
        let out = wait_out_clock_refusal(&quiet, || -> Result<Option<()>, String> {
            assert!(!ended, "boot is not called again after it gave up");
            ended = true;
            Ok(None)
        });
        assert_eq!(
            out,
            Ok(None),
            "the caller's own give-up is returned as it is"
        );
    }

    // ------------------------------------------------- the corruption gate

    /// The gate `Losses::opened`, `durable_refusal` and
    /// `durable_jobs_or_give_up` read: the two corruption axes, and nothing
    /// else, from the coverage keys they mark at fire time.
    #[test]
    fn the_corruption_gate_tracks_the_two_corruption_axes_only() {
        use crate::FaultConfig;

        // Quiet world: nothing fired.
        let sim = Sim::with_faults(0xD0C_0001, FaultConfig::none());
        assert!(!sim.world.durable_corruption_fired());

        // A read error is NOT durable corruption (it produces errors, never
        // silent wrongness).
        let sim = Sim::with_faults(
            0xD0C_0002,
            FaultConfig {
                read_error: 1.0,
                ..FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/f").unwrap();
        file.write_at(0, b"x").unwrap();
        file.sync().unwrap();
        let mut out = [0u8; 1];
        let _ = file.read_at(0, &mut out);
        assert!(!sim.world.durable_corruption_fired());

        // A misdirected write in scope IS.
        let sim = Sim::with_faults(
            0xD0C_0003,
            crate::FaultConfig {
                misdirected_write: 1.0,
                ..crate::FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/f").unwrap();
        file.write_at(0, b"x").unwrap();
        assert!(sim.world.durable_corruption_fired());

        // A bit flip at restart IS.
        let sim = Sim::with_faults(
            0xD0C_0004,
            crate::FaultConfig {
                bit_flip: 1.0,
                ..crate::FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/f").unwrap();
        file.write_at(0, b"x").unwrap();
        file.sync().unwrap();
        sim.restart();
        assert!(sim.world.durable_corruption_fired());
        assert!(
            !sim.world.read_fault_state(),
            "the platform's own reader marks nothing"
        );
    }

    // ------------------------------------------------ dir_entry_loss_fired

    #[test]
    fn dir_entry_loss_fired_tracks_the_dir_entry_axis() {
        use crate::FaultConfig;

        // Quiet world: nothing fired.
        let sim = Sim::with_faults(0xD1E_0001, FaultConfig::none());
        assert!(!dir_entry_loss_fired(&sim));

        // A crash with the axis off, even with a pending removal, never fires
        // it (zero-draw fast path — the frozen replay contract).
        let sim = Sim::with_faults(0xD1E_0002, FaultConfig::none());
        let file = sim.disk().open("wal/f").unwrap();
        file.write_at(0, b"x").unwrap();
        file.sync().unwrap();
        sim.disk().sync_dir("wal/").unwrap();
        sim.disk().remove("wal/f").unwrap();
        sim.restart();
        assert!(!dir_entry_loss_fired(&sim));

        // The axis forced hot: an un-barriered removal resurrects at the
        // crash and marks the coverage key.
        let sim = Sim::with_faults(
            0xD1E_0003,
            FaultConfig {
                dir_entry_loss: 1.0,
                ..FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/f").unwrap();
        file.write_at(0, b"x").unwrap();
        file.sync().unwrap();
        sim.disk().sync_dir("wal/").unwrap();
        sim.disk().remove("wal/f").unwrap();
        sim.restart();
        assert!(dir_entry_loss_fired(&sim));
    }

    // ---------------------------------------------------- replays_identically

    #[test]
    fn replays_identically_catches_a_workload_that_reads_ambient_state() {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let seed = 1;
        let err = replays_identically(seed, |_: &mut Sim| {
            Ok::<u64, String>(COUNTER.fetch_add(1, Ordering::SeqCst))
        })
        .unwrap_err();
        assert!(err.contains("results diverged"), "{err}");
        assert!(err.contains(&format!("{seed:#x}")), "{err}");
    }

    #[test]
    fn replays_identically_wraps_a_first_run_error() {
        let err = replays_identically(7, |_: &mut Sim| Err::<u8, String>("boom".to_string()))
            .unwrap_err();
        assert!(err.contains("first run failed under seed"), "{err}");
        assert!(err.contains("boom"), "{err}");
    }

    #[test]
    fn replays_identically_passes_an_honest_workload() {
        replays_identically(42, |sim: &mut Sim| {
            let mut byte = [0u8; 1];
            sim.entropy().fill(&mut byte);
            Ok::<u8, String>(byte[0])
        })
        .unwrap();
    }

    // ------------------------------------------------- acked_implies_durable

    /// A toy app: each round writes one byte at an advancing offset in a sim
    /// file, optionally syncing before acking it. Faults from `open`/
    /// `write_at`/`sync` are classified via `is_fault_fallout` and turned
    /// into "no ack this round" rather than a hard failure — a real app's
    /// `drive` is expected to do the same (per the doc comment above). It
    /// holds no `Db`, so it acks nothing in the ledger.
    fn toy_drive(
        sync_before_ack: bool,
    ) -> impl FnMut(&mut Sim, &mut Losses) -> Result<Vec<String>, String> {
        let mut round: u64 = 0;
        move |sim: &mut Sim, _: &mut Losses| {
            let file = match sim.disk().open("toy") {
                Ok(f) => f,
                Err(e) if is_fault_fallout(&e.to_string()) => return Ok(vec![]),
                Err(e) => return Err(e.to_string()),
            };
            if let Err(e) = file.write_at(round, &[0xAA]) {
                let msg = e.to_string();
                return if is_fault_fallout(&msg) {
                    Ok(vec![])
                } else {
                    Err(msg)
                };
            }
            if sync_before_ack && let Err(e) = file.sync() {
                let msg = e.to_string();
                return if is_fault_fallout(&msg) {
                    Ok(vec![])
                } else {
                    Err(msg)
                };
            }
            let id = format!("byte-{round}");
            round += 1;
            Ok(vec![id])
        }
    }

    fn toy_verify(sim: &mut Sim, _: &mut Losses, acked: &[String]) -> Result<(), String> {
        let file = sim.disk().open("toy").map_err(|e| e.to_string())?;
        let len = file.len().map_err(|e| e.to_string())?;
        for id in acked {
            let offset: u64 = id
                .strip_prefix("byte-")
                .expect("toy ack ids are \"byte-N\"")
                .parse()
                .expect("toy ack ids carry a numeric offset");
            if offset >= len {
                return Err(format!("{id} missing after restart (file len {len})"));
            }
            let mut byte = [0u8];
            file.read_at(offset, &mut byte).map_err(|e| e.to_string())?;
            if byte[0] != 0xAA {
                return Err(format!("{id} corrupted after restart"));
            }
        }
        Ok(())
    }

    #[test]
    fn acked_implies_durable_wraps_a_drive_error() {
        let mut sim = Sim::new(9);
        let err = acked_implies_durable(
            &mut sim,
            3,
            |_sim: &mut Sim, _: &mut Losses| Err::<Vec<String>, String>("boom".to_string()),
            toy_verify,
        )
        .unwrap_err();
        assert!(err.contains("drive failed in round 1"), "{err}");
        assert!(err.contains("boom"), "{err}");
    }

    /// A run in which no round acked anything checked nothing: `verify` ran
    /// over an empty list every round. It gives up by name rather than pass.
    #[test]
    fn acked_implies_durable_gives_up_when_nothing_was_ever_acked() {
        let mut sim = Sim::new(0xACE0);
        acked_implies_durable(
            &mut sim,
            3,
            |_sim: &mut Sim, _: &mut Losses| Ok(vec![]),
            toy_verify,
        )
        .unwrap();
        assert_eq!(
            sim.gave_up(),
            Some("acked-implies-durable: no round acked anything, so there was no claim to check")
        );
        assert_eq!(
            sim.gave_up_detail().as_deref(),
            Some("3 rounds"),
            "the round count is the caller's runtime value, so it is the detail, never part of \
             the fixed reason"
        );
    }

    /// One ack in any round is a claim, and the run reaches a verdict on it.
    #[test]
    fn acked_implies_durable_reaches_a_verdict_on_a_single_ack() {
        let mut sim = Sim::new(0xACE1);
        let mut drive = toy_drive(true);
        let mut round = 0;
        let once = move |sim: &mut Sim, losses: &mut Losses| {
            round += 1;
            if round == 2 {
                drive(sim, losses)
            } else {
                Ok(vec![])
            }
        };
        acked_implies_durable(&mut sim, 3, once, toy_verify).unwrap();
        assert_eq!(sim.gave_up(), None);
    }

    #[test]
    fn acked_implies_durable_passes_when_synced_before_ack() {
        let mut sim = Sim::new(0xACED);
        acked_implies_durable(&mut sim, 5, toy_drive(true), toy_verify).unwrap();
    }

    /// The checker must restart the CALLER'S world, because that is the world
    /// the harness reads coverage from — `run_app_universe` hands the workload a
    /// `Sim` and reports that sim's keys. A checker that restarts a private
    /// world of its own credits `restart` where nothing can see it, so a
    /// workload writing `require: ["restart"]` over this checker gets a key
    /// that cannot fire: green, permanently, for a reason no reader can find.
    /// Exact count, not merely non-zero, so shortening the loop is also red.
    #[test]
    fn acked_implies_durable_credits_restart_on_the_callers_sim() {
        use crate::FaultConfig;
        let mut sim = Sim::with_faults(0x0BAD_C0DE, FaultConfig::none());
        acked_implies_durable(&mut sim, 3, toy_drive(true), toy_verify).unwrap();
        assert_eq!(
            sim.coverage().get("restart").copied().unwrap_or(0),
            3,
            "one `restart` credit per round, on the sim the caller passed in"
        );
    }

    /// And it must run under the caller's FAULT CONFIG. `Sim::new` is
    /// `FaultConfig::default()`, which zeroes eleven axes the swarm sets —
    /// `bit_flip`, `misdirected_write`, `dir_entry_loss`, `read_error`,
    /// `conn_drop`, `net_spike`, `subscriber_stall` and the four `object_*` —
    /// so a checker that built its own world would silently run a property
    /// OUTSIDE the matrix its universe declared, while reading as though it
    /// were inside it. Here `read_error: 1.0` must reach `toy_verify`'s read
    /// and come back named: `len()` does not roll the axis, `read_at` does.
    #[test]
    fn acked_implies_durable_runs_under_the_callers_fault_config() {
        use crate::FaultConfig;
        let mut sim = Sim::with_faults(
            0x0BAD_F00D,
            FaultConfig {
                read_error: 1.0,
                ..FaultConfig::none()
            },
        );
        let err = acked_implies_durable(&mut sim, 1, toy_drive(true), toy_verify).unwrap_err();
        assert!(err.contains("injected read error"), "{err}");
        assert!(err.contains("violated after round 1"), "{err}");
    }

    /// The outcomes, each with what it leaves on the universe: a boot that
    /// clears after two injected IO errors returns it, after two process
    /// restarts and no power cycle; one whose disk crashed is power-cycled
    /// before the next boot; one that never clears returns `None`, marked and
    /// with no give-up of its own; a non-fallout error comes back at once,
    /// unchanged.
    #[test]
    fn boot_through_fallout_boots_again_and_power_cycles_only_a_crashed_disk() {
        let sim = Sim::new(0xB007);
        let mut calls = 0;
        let booted = boot_through_fallout(&sim, 8, is_fault_fallout, || {
            calls += 1;
            if calls < 3 {
                Err(format!(
                    "simulated disk write error (injected fault) #{calls}"
                ))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(booted, Ok(Some(3)));
        assert_eq!(sim.coverage().get("boot:retried"), Some(&2));
        assert_eq!(
            sim.coverage().get("boot:booted-after-retry"),
            Some(&1),
            "a retry that boots says so, once"
        );
        assert_eq!(
            sim.coverage().get("restart"),
            None,
            "an IO error is no crash"
        );
        assert_eq!(
            sim.coverage().get("restart:process"),
            Some(&2),
            "each retry after an IO error restarts the process, so the failed boot's handles die"
        );
        assert_eq!(sim.gave_up(), None);

        let sim = Sim::new(0xB007);
        let mut calls = 0;
        let booted = boot_through_fallout(&sim, 8, is_fault_fallout, || {
            calls += 1;
            if calls == 1 {
                sim.crash_disk_now();
                return Err("simulated crash: the disk is gone until Sim::restart()".to_string());
            }
            if sim.disk_crashed() {
                return Err("booted against a disk that was never power-cycled".to_string());
            }
            Ok(calls)
        });
        assert_eq!(booted, Ok(Some(2)));
        assert_eq!(sim.coverage().get("restart"), Some(&1));

        let sim = Sim::new(0xB007);
        let never = boot_through_fallout(&sim, 4, is_fault_fallout, || {
            Err::<(), _>("injected read error")
        });
        assert_eq!(never, Ok(None));
        assert_eq!(sim.coverage().get("boot:retried"), Some(&3));
        assert_eq!(sim.coverage().get("boot:exhausted"), Some(&1));
        assert_eq!(
            sim.coverage().get("boot:booted-after-retry"),
            None,
            "retries that never boot must not read as recovery"
        );
        assert_eq!(sim.gave_up(), None, "what exhaustion means is the caller's");

        // A durable refusal where durable corruption fired: a bit flip on a
        // durable WAL byte at the power cycle.
        let sim = Sim::with_faults(
            0xB007,
            crate::FaultConfig {
                bit_flip: 1.0,
                ..crate::FaultConfig::none()
            },
        );
        let disk = sim.disk();
        let file = disk.open("wal/00000000000000000000.log").unwrap();
        file.write_at(0, &[7; 16]).unwrap();
        file.sync().unwrap();
        disk.sync_dir("wal/").unwrap();
        sim.restart();
        assert!(sim.world.durable_corruption_fired());
        let mut calls = 0;
        let refused = boot_through_fallout(&sim, 8, is_fault_fallout, || {
            calls += 1;
            Err::<(), _>(
                "log frame 7 is invalid but at-or-below the store's durable horizon 9".to_string(),
            )
        });
        assert_eq!(refused, Ok(None));
        assert_eq!(
            calls, 1,
            "a durable refusal is never booted past: no restart clears it"
        );
        assert_eq!(sim.coverage().get("boot:durable-refusal"), Some(&1));
        assert_eq!(sim.coverage().get("boot:retried"), None);
        assert_eq!(sim.coverage().get("boot:exhausted"), None);
        let reason = sim
            .gave_up()
            .expect("a durable refusal gives the universe up at once");
        assert!(
            reason.starts_with("the boot was refused: injected corruption reached durable data"),
            "under its own name: {reason}"
        );
        assert!(
            sim.gave_up_detail()
                .is_some_and(|d| d.contains("durable horizon 9")),
            "carrying the refusal as its detail: {:?}",
            sim.gave_up_detail()
        );

        // The same refusal where no durable corruption fired is a finding:
        // it comes back unchanged and at once, and nothing is given up (S5
        // re-review R-M3).
        let sim = Sim::new(0xB007);
        let mut calls = 0;
        let unexcused = boot_through_fallout(&sim, 8, is_fault_fallout, || {
            calls += 1;
            Err::<(), _>(
                "log frame 7 is invalid but at-or-below the store's durable horizon 9".to_string(),
            )
        });
        assert_eq!(
            unexcused,
            Err("log frame 7 is invalid but at-or-below the store's durable horizon 9".to_string())
        );
        assert_eq!(
            calls, 1,
            "an unexcused durable refusal is never booted past"
        );
        assert_eq!(sim.coverage().get("boot:durable-refusal"), None);
        assert_eq!(sim.coverage().get("boot:retried"), None);
        assert_eq!(sim.gave_up(), None);

        let sim = Sim::new(0xB007);
        let mut calls = 0;
        let real = boot_through_fallout(&sim, 8, is_fault_fallout, || {
            calls += 1;
            Err::<(), _>("row decode: needed 8 bytes for u64, 3 left")
        });
        assert_eq!(real, Err("row decode: needed 8 bytes for u64, 3 left"));
        assert_eq!(calls, 1, "a non-fallout error is never booted past");
        assert_eq!(sim.coverage().get("boot:retried"), None);
        assert_eq!(sim.gave_up(), None);
    }

    /// `durable_refusal`'s three answers, for a loop that boots on its own:
    /// anything but a durable refusal carries on; a durable refusal gives up
    /// under its name only where durable corruption fired, and fails by name
    /// everywhere else (S5 re-review R-M2, R-M3).
    #[test]
    fn durable_refusal_ends_a_loop_by_name_and_is_excused_only_where_corruption_fired() {
        const REFUSAL: &str = "log frame 3 is invalid but at-or-below the store's durable \
                               horizon 7 — restore this node from a replica or backup";
        let sim = Sim::new(0xD0E5);
        assert_eq!(
            durable_refusal(&sim, "simulated disk write error (injected fault)"),
            Ok(false)
        );
        let err = durable_refusal(&sim, REFUSAL).expect_err("no corruption fired");
        assert!(
            err.starts_with(
                "a boot was refused for durable corruption at or below the store's horizon, but \
                 no durable corruption fired in this universe"
            ) && err.ends_with(REFUSAL),
            "{err}"
        );
        assert_eq!(sim.gave_up(), None);
        assert_eq!(sim.coverage().get("boot:durable-refusal"), None);

        let sim = Sim::with_faults(
            0xD0E5,
            crate::FaultConfig {
                misdirected_write: 1.0,
                ..crate::FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/00000000000000000000.log").unwrap();
        file.write_at(0, &[7; 16]).unwrap();
        assert!(sim.world.durable_corruption_fired());
        assert_eq!(durable_refusal(&sim, REFUSAL), Ok(true));
        assert_eq!(sim.coverage().get("boot:durable-refusal"), Some(&1));
        let reason = sim
            .gave_up()
            .expect("an excused refusal gives the universe up");
        assert!(
            reason.starts_with(
                "the boot was refused: injected corruption reached durable data at or below the \
                 store's horizon, which no restart clears"
            ),
            "{reason}"
        );
        assert_eq!(sim.gave_up_detail().as_deref(), Some(REFUSAL));
    }

    /// GUIDE §8's promise that no classifier of the caller's can excuse a
    /// durable refusal (S3b review M5). Every other caller passes
    /// `is_fault_fallout`, which already rejects the refusal's text, so only a
    /// classifier that accepts everything can tell whether
    /// `boot_through_fallout` judges the refusal itself. With no corruption
    /// fired, the first refusal comes back at once, unchanged, and nothing
    /// gives up. Where corruption did fire, it gives up at once by name.
    #[test]
    fn no_classifier_can_excuse_a_durable_refusal() {
        const REFUSAL: &str =
            "log frame 7 is invalid but at-or-below the store's durable horizon 9";
        let sim = Sim::new(0xB7F5);
        let mut calls = 0;
        let booted = boot_through_fallout(
            &sim,
            8,
            |_| true,
            || {
                calls += 1;
                Err::<(), _>(REFUSAL.to_string())
            },
        );
        assert_eq!(
            booted,
            Err(REFUSAL.to_string()),
            "nothing fired, so the refusal is the answer, whatever the classifier says"
        );
        assert_eq!(calls, 1, "and it is not booted again");
        assert_eq!(sim.gave_up(), None);
        assert_eq!(sim.coverage().get("boot:retried"), None);

        let sim = Sim::with_faults(
            0xB7F5,
            crate::FaultConfig {
                misdirected_write: 1.0,
                ..crate::FaultConfig::none()
            },
        );
        let file = sim.disk().open("wal/00000000000000000000.log").unwrap();
        file.write_at(0, &[7; 16]).unwrap();
        let mut calls = 0;
        let booted = boot_through_fallout(
            &sim,
            8,
            |_| true,
            || {
                calls += 1;
                Err::<(), _>(REFUSAL.to_string())
            },
        );
        assert_eq!(booted, Ok(None), "corruption fired: the refusal gives up");
        assert_eq!(calls, 1, "at once, not after the classifier's retries");
        assert!(
            sim.gave_up_detail().as_deref() == Some(REFUSAL),
            "{:?}",
            sim.gave_up_detail()
        );
    }

    // ------------------------------------------------------------- Losses

    #[charpente::table(global)]
    struct Held {
        id: charpente::Id<Held>,
        n: u64,
    }

    fn open_held(sim: &Sim) -> std::io::Result<Db> {
        Db::open(
            Box::new(sim.disk()),
            DbConfig::default(),
            Schema::new().table::<Held>(),
        )
    }

    /// Puts `Held n` in a transaction of its own and returns the sequence
    /// number its one record took.
    fn put_held(db: &mut Db, n: u64) -> u64 {
        db.transact(|tx| {
            tx.put(&Held {
                id: charpente::Id::from_raw(n),
                n,
            });
            Ok::<_, std::io::Error>(())
        })
        .unwrap();
        db.last_applied()
            .expect("a write that committed has a record")
    }

    fn held(db: &Db, n: u64) -> bool {
        db.snapshot()
            .unwrap()
            .get::<Held>(charpente::Id::from_raw(n))
            .unwrap()
            .is_some()
    }

    /// A universe in which recovery cut the last of three acked writes and
    /// kept the first two, handed over right after the reopen, before
    /// anything judged it.
    struct CutUniverse {
        sim: Sim,
        losses: Losses,
        acks: [usize; 3],
        seqs: [u64; 3],
        db: Db,
    }

    const CUT_BASE: u64 = 0x1055_0000;
    const CUT_SEARCH: u64 = 512;

    /// Three `Held` writes, each acked with the sequence number its record
    /// took, a power cycle under `bit_flip: 1.0` (the checkpoint horizon
    /// stays below all three, `checkpoint_every` being 4096), and the reopen:
    /// the first seed from `CUT_BASE` whose recovery kept exactly the first
    /// two. Most seeds are other cases: a flip in an earlier frame cuts more,
    /// and one that misses every frame cuts nothing.
    fn the_last_of_three_cut() -> CutUniverse {
        for seed in CUT_BASE..CUT_BASE + CUT_SEARCH {
            let sim = Sim::with_faults(
                seed,
                crate::FaultConfig {
                    bit_flip: 1.0,
                    ..crate::FaultConfig::none()
                },
            );
            let mut db = open_held(&sim).unwrap();
            let mut losses = Losses::new(&sim);
            let mut acks = [0; 3];
            let mut seqs = [0; 3];
            for k in 0..3 {
                let n = k as u64 + 1;
                seqs[k] = put_held(&mut db, n);
                acks[k] = losses.acked(&db, seqs[k], format!("put Held {n}"));
            }
            sim.restart();
            drop(db);
            let Ok(db) = open_held(&sim) else {
                continue;
            };
            if db.recovered_through() == Some(seqs[1]) {
                eprintln!(
                    "Losses: seed {seed:#x} cut the last of three acked writes (seqs {seqs:?}), \
                     recovering through {}",
                    seqs[1]
                );
                return CutUniverse {
                    sim,
                    losses,
                    acks,
                    seqs,
                    db,
                };
            }
        }
        panic!(
            "no seed in {CUT_BASE:#x}..{:#x} cut the last of three acked writes and kept the \
             first two",
            CUT_BASE + CUT_SEARCH
        );
    }

    #[test]
    fn an_ack_above_the_first_opens_recovered_through_is_lost() {
        let CutUniverse {
            sim,
            mut losses,
            acks,
            seqs,
            db,
        } = the_last_of_three_cut();
        // The cut really happened: the open succeeded, it recovered through
        // the second write's record, below the third's, and the third's row
        // is gone.
        assert_eq!(db.recovered_through(), Some(seqs[1]));
        assert!(seqs[1] < seqs[2], "{seqs:?}");
        assert!(held(&db, 1) && held(&db, 2) && !held(&db, 3));
        assert!(
            sim.coverage().get("fault:bit_flip").copied().unwrap_or(0) > 0,
            "the cut's cause fired"
        );
        assert_eq!(losses.opened(&db), Ok(()));
        assert!(
            losses.excuse_absence(acks[2], "Held 3"),
            "an ack above the first open's recovered_through was cut"
        );
    }

    #[test]
    fn an_ack_at_or_below_it_survived() {
        let CutUniverse {
            sim,
            mut losses,
            acks,
            seqs,
            db,
        } = the_last_of_three_cut();
        assert_eq!(losses.opened(&db), Ok(()));
        assert_eq!(
            db.recovered_through(),
            Some(seqs[1]),
            "the second ack sits exactly at recovered_through"
        );
        assert!(held(&db, 1) && held(&db, 2));
        assert!(
            !losses.excuse_absence(acks[1], "Held 2"),
            "an ack at recovered_through survived"
        );
        assert!(
            !losses.excuse_absence(acks[0], "Held 1"),
            "an ack below it survived"
        );
        assert_eq!(sim.excused(), Vec::new());
    }

    /// The first log segment of a fresh `Db`, whose base sequence number is 0.
    const SEGMENT: &str = "wal/00000000000000000000.log";

    /// `n` `Held` writes, each acked, a power cycle with every fault off, and
    /// the log's last byte flipped by hand before the reopen: the last record
    /// fails its check and recovery cuts it, as it would after a platform lost
    /// a durable commit. No fault axis fires, so no coverage key marks it.
    /// Each write is acked under the label `POST <path>/<k>`.
    fn lost_without_a_fault(
        seed: u64,
        n: u64,
        path: &str,
    ) -> (Sim, Losses, Vec<usize>, Vec<u64>, Db) {
        let sim = Sim::with_faults(seed, crate::FaultConfig::none());
        let mut db = open_held(&sim).unwrap();
        let mut losses = Losses::new(&sim);
        let (mut acks, mut seqs) = (Vec::new(), Vec::new());
        for k in 1..=n {
            let seq = put_held(&mut db, k);
            seqs.push(seq);
            acks.push(losses.acked(&db, seq, format!("POST {path}/{k}")));
        }
        sim.restart();
        drop(db);
        let file = sim.disk().open(SEGMENT).unwrap();
        let end = file.len().unwrap();
        let mut last = [0u8; 1];
        file.read_at(end - 1, &mut last).unwrap();
        file.write_at(end - 1, &[last[0] ^ 0xFF]).unwrap();
        file.sync().unwrap();
        drop(file);
        let db = open_held(&sim).unwrap();
        assert!(!sim.world.durable_corruption_fired(), "no fault axis fired");
        (sim, losses, acks, seqs, db)
    }

    /// Review focus 3: an acked commit cut where no durable corruption fired
    /// (its record damaged on the disk by hand, as a platform that lost a
    /// durable commit would leave it) is caught by name. The refused ack
    /// leaves the pending set and is never excused, even once corruption
    /// fires, and the gate reads the coverage keys every other reader does.
    #[test]
    fn a_loss_where_no_corruption_fired_fails_by_name() {
        let (sim, mut losses, acks, seqs, db) = lost_without_a_fault(0x1055_0F00, 2, "/held");
        assert_eq!(db.recovered_through(), Some(seqs[0]));
        assert!(held(&db, 1) && !held(&db, 2), "the cut really happened");
        let err = losses
            .opened(&db)
            .expect_err("an acked commit was cut and nothing fired");
        assert_eq!(
            err,
            format!(
                "Losses::opened: an acked commit was lost where no durable corruption fired: ack \
                 1 (\"POST /held/2\") was acknowledged at log sequence {}, but this open \
                 recovered through {}, so recovery cut it, and neither bit_flip nor \
                 misdirected_write fired in this run, the only faults that may cut an acked \
                 commit. Either the workload acked a record that was not durable, or the \
                 platform lost one. Ack the sequence number a write's own record took, once its \
                 answer is a success: `db.last_applied()` right after a `transact` that wrote \
                 one record, or the request's `SimSource::commits()` slot. If the acks are \
                 right, the platform lost a durable commit: report it with this run's seed.",
                seqs[1], seqs[0]
            )
        );
        assert_eq!(
            classify(&err),
            FaultReason::Unrelated,
            "a finding, never fallout"
        );
        assert!(
            !losses.excuse_absence(acks[1], "Held 2"),
            "a judgement that failed licenses nothing"
        );
        assert_eq!(sim.excused(), Vec::new());
        assert_eq!(sim.gave_up(), None);

        // Corruption that fires after the refusal never turns it into an
        // excuse: the refused ack left the pending set, so a later judgement
        // of the same open finds nothing to cut and nothing to excuse.
        sim.cover("fault:bit_flip");
        assert_eq!(losses.opened(&db), Ok(()));
        assert!(
            !losses.excuse_absence(acks[1], "Held 2"),
            "a refused loss is never excused"
        );
        assert_eq!(sim.excused(), Vec::new());

        // The same universe again, with the signal forged before a fresh
        // ledger judges the open: its cut is excused.
        let (sim, mut fresh, acks, _, db) = lost_without_a_fault(0x1055_0F00, 2, "/held");
        sim.cover("fault:bit_flip");
        assert_eq!(fresh.opened(&db), Ok(()));
        assert!(!fresh.excuse_absence(acks[0], "Held 1"));
        assert!(fresh.excuse_absence(acks[1], "Held 2"));
    }

    /// `Drive` labels an ack `"<METHOD> <path>"`, and a path is the app's: a
    /// label holding the fallout classifier's words never makes the gate's
    /// finding read as fallout.
    #[test]
    fn the_gate_is_never_fallout_whatever_its_label_says() {
        let (_sim, mut losses, _, _, db) =
            lost_without_a_fault(0x1055_0F05, 1, "/injected/simulated/poisoned");
        let err = losses
            .opened(&db)
            .expect_err("the only acked commit was cut");
        assert!(
            err.contains("ack 0 (\"POST /injected/simulated/poisoned/1\")"),
            "the label is in the text: {err}"
        );
        assert_eq!(classify(&err), FaultReason::Unrelated, "{err}");
        assert!(!is_fault_fallout(&err), "{err}");
    }

    /// The text names an empty recovery as such, not as a number.
    #[test]
    fn a_loss_to_an_empty_log_names_it() {
        let (_sim, mut losses, _, _, db) = lost_without_a_fault(0x1055_0F01, 1, "/held");
        assert_eq!(db.recovered_through(), None);
        assert!(!held(&db, 1), "the cut really happened");
        let err = losses
            .opened(&db)
            .expect_err("the only acked commit was cut");
        assert!(
            err.contains(
                "ack 0 (\"POST /held/1\") was acknowledged at log sequence 0, but this open \
                 recovered through nothing (the log it recovered was empty), so recovery cut it"
            ),
            "{err}"
        );
    }

    #[test]
    #[should_panic(
        expected = "Losses::acked(&db, 1, \"POST /held/2\"): sequence number 1 is past the end \
                    of this handle's log, whose last record is 0 (`db.last_applied()`), so no \
                    write committed it and it cannot be acked. Ack the record the write \
                    committed: `db.last_applied()` read right after the commit, on the handle it \
                    committed on, or the request's `SimSource::commits()` slot"
    )]
    fn acked_panics_on_a_number_past_the_logs_end() {
        let sim = Sim::with_faults(0x1055_0F03, crate::FaultConfig::none());
        let mut db = open_held(&sim).unwrap();
        let mut losses = Losses::new(&sim);
        let written = put_held(&mut db, 1);
        losses.acked(&db, written + 1, "POST /held/2");
    }

    #[test]
    #[should_panic(
        expected = "Losses::acked(&db, 0, \"POST /held/1\"): sequence number 0 is past the end \
                    of this handle's log, which holds no record (`db.last_applied()` is None), \
                    so no write committed it and it cannot be acked."
    )]
    fn acked_panics_on_any_number_of_an_empty_log() {
        let sim = Sim::with_faults(0x1055_0F04, crate::FaultConfig::none());
        let db = open_held(&sim).unwrap();
        let mut losses = Losses::new(&sim);
        losses.acked(&db, 0, "POST /held/1");
    }

    /// Final review M4: a hand driver that keeps a `Db` across rounds and
    /// judges it again. The round's open is judged as it opens and a write is
    /// acked through it; the next round restarts nothing and hands `opened`
    /// the same handle, whose `recovered_through` predates the ack, so the
    /// ack reads as cut. Durable corruption fired in the run, so the gate
    /// would let it through and a check would excuse the absence of a write
    /// nothing lost: the one misuse that errs toward a false excuse. With no
    /// restart since the ack, the `Db` either predates it or was reopened
    /// without one, which the contract does not allow, so `opened` refuses.
    #[test]
    #[should_panic(
        expected = "Losses::opened(&db): ack 1 (\"POST /held/2\") was acknowledged at log \
                    sequence 1 after the disk last restarted, and this Db recovered through 0, \
                    below it, with no restart since: either the Db was opened before that ack, \
                    or it was reopened without a restart. Pass opened each Db as it opens, before \
                    anything is acked through it, never a handle kept from before an ack: judged \
                    by one, every later ack reads as cut, and its absence would be excused though \
                    nothing lost it. Open a Db after an ack only after a restart: to model an \
                    exit, drop the old handle, then call sim.restart_process()"
    )]
    fn opened_panics_on_a_db_opened_before_an_ack_it_would_cut() {
        let sim = Sim::with_faults(0x1055_0F06, crate::FaultConfig::none());
        let mut losses = Losses::new(&sim);
        let mut db = open_held(&sim).unwrap();
        assert_eq!(losses.opened(&db), Ok(()));
        let first = put_held(&mut db, 1);
        losses.acked(&db, first, "POST /held/1");
        sim.restart();
        drop(db);
        let mut db = open_held(&sim).unwrap();
        assert_eq!(
            losses.opened(&db),
            Ok(()),
            "the round's open, judged as it opens"
        );
        assert_eq!(db.recovered_through(), Some(first));
        let second = put_held(&mut db, 2);
        losses.acked(&db, second, "POST /held/2");
        // The simulator's own mark, as a bit flip leaves it.
        sim.world.lock().cover("fault:bit_flip");
        // The next round restarts nothing and judges the handle it kept.
        let _ = losses.opened(&db);
    }

    /// The universe `a_process_restart_open_is_judged_and_its_cut_excused`
    /// runs: the first seed of 0x9000_0000..+256 whose reopen, under that
    /// test's own setup, cut an acked write. 185 of the 256 reopens cut, each
    /// one where misdirected_write fired, and none was refused; the same
    /// writes with the drop before the restart (an exit, whose store close
    /// succeeds) cut nothing.
    const PROCESS_CUT_SEED: u64 = 0x9000_0000;

    /// Final re-review, minor 2: a process restart is a restart. Six acked
    /// `Held` writes under `misdirected_write: 0.2`, then a kill
    /// (`restart_process` before the drop, so the store's close fails and its
    /// horizon stays at its last checkpoint) and the reopen: recovery cuts the
    /// stale frame and everything after it, with no power cycle in the run. The
    /// open is judged as the first after a restart, and each cut ack's absence
    /// is excused. Were only power cycles counted, every ack would read as
    /// made since the last restart, and `opened` would panic.
    #[test]
    fn a_process_restart_open_is_judged_and_its_cut_excused() {
        let sim = Sim::with_faults(
            PROCESS_CUT_SEED,
            crate::FaultConfig {
                misdirected_write: 0.2,
                ..crate::FaultConfig::none()
            },
        );
        let mut db = open_held(&sim).unwrap();
        let mut losses = Losses::new(&sim);
        let (mut acks, mut seqs) = (Vec::new(), Vec::new());
        for n in 1..=6 {
            let seq = put_held(&mut db, n);
            seqs.push(seq);
            acks.push(losses.acked(&db, seq, format!("POST /held/{n}")));
        }
        sim.restart_process();
        drop(db);
        let db = open_held(&sim).unwrap();
        // The scenario: one process restart and no power cycle, the
        // corruption fired, and recovery cut the last acked write.
        let coverage = sim.coverage();
        assert_eq!(coverage.get("restart:process"), Some(&1), "{coverage:?}");
        assert_eq!(
            coverage.get("restart"),
            None,
            "no power cycle: {coverage:?}"
        );
        assert!(
            coverage
                .get("fault:misdirected_write")
                .is_some_and(|&n| n > 0),
            "the cut's cause fired: {coverage:?}"
        );
        let through = db.recovered_through();
        assert!(
            through.is_none_or(|through| through < seqs[5]),
            "recovered through {through:?}, acked {seqs:?}"
        );
        assert_eq!(losses.opened(&db), Ok(()));
        let mut excused = 0;
        for (k, (&ack, &seq)) in acks.iter().zip(&seqs).enumerate() {
            let n = k as u64 + 1;
            let cut = through.is_none_or(|through| seq > through);
            assert_eq!(
                held(&db, n),
                !cut,
                "Held {n}, recovered through {through:?}"
            );
            assert_eq!(
                losses.excuse_absence(ack, format!("Held {n}")),
                cut,
                "ack {ack} at {seq}, recovered through {through:?}"
            );
            excused += usize::from(cut);
        }
        assert!(excused > 0);
        assert_eq!(sim.excused().len(), excused);
    }

    /// Review focus 4: sequence numbers are reused after a cut. An ack lost
    /// at the first open and a new ack at the same number on the next
    /// timeline are two acks, and the second open judges only the second.
    #[test]
    fn a_reused_seq_is_a_new_ack() {
        let CutUniverse {
            sim,
            mut losses,
            acks,
            seqs,
            mut db,
        } = the_last_of_three_cut();
        assert_eq!(losses.opened(&db), Ok(()));
        let reused = put_held(&mut db, 4);
        assert_eq!(
            reused, seqs[2],
            "the new timeline's first record takes the first cut number"
        );
        let again = losses.acked(&db, reused, "put Held 4");
        // A second power cycle that cuts nothing: the next open recovers
        // through the reused number, where a late judgement of the first ack
        // would read it as survived.
        sim.quiesce_disk_faults();
        sim.restart();
        drop(db);
        let db = open_held(&sim).unwrap();
        assert_eq!(db.recovered_through(), Some(reused));
        assert!(held(&db, 4) && !held(&db, 3));
        assert_eq!(losses.opened(&db), Ok(()));
        assert!(
            losses.excuse_absence(acks[2], "Held 3"),
            "the first ack at this number was cut at the first open, and stays cut"
        );
        assert!(
            !losses.excuse_absence(again, "Held 4"),
            "the second, at the same number on the next timeline, survived"
        );
    }

    #[test]
    fn excuse_absence_records_every_yes_and_nothing_else() {
        let CutUniverse {
            sim,
            mut losses,
            acks,
            seqs,
            mut db,
        } = the_last_of_three_cut();
        assert!(
            !losses.excuse_absence(acks[2], "Held 3"),
            "before any open judged it, nothing is lost"
        );
        assert_eq!(losses.opened(&db), Ok(()));
        let ninth = put_held(&mut db, 9);
        let unjudged = losses.acked(&db, ninth, "put Held 9");
        assert!(!losses.excuse_absence(acks[0], "Held 1"));
        assert!(losses.excuse_absence(acks[2], "Held 3"));
        assert!(!losses.excuse_absence(acks[1], "Held 2"));
        assert!(!losses.excuse_absence(unjudged, "Held 9"));
        assert!(losses.excuse_absence(acks[2], format_args!("Held {}'s total", 3)));
        let excused = |missing: &str| Excused {
            ack: acks[2],
            label: "put Held 3".to_string(),
            seq: seqs[2],
            missing: missing.to_string(),
        };
        assert_eq!(
            sim.excused(),
            vec![excused("Held 3"), excused("Held 3's total")]
        );
        assert_eq!(sim.coverage().get("excuse:absence"), Some(&2));
    }

    #[test]
    #[should_panic(
        expected = "Losses::excuse_absence(2, ..): no ack has index 2, since Losses::acked has \
                    returned 2 (the indices below 2); pass the index acked returned for the \
                    write whose absence this is"
    )]
    fn excuse_absence_panics_on_an_index_acked_never_returned() {
        let sim = Sim::with_faults(0x1055_0F02, crate::FaultConfig::none());
        let mut db = open_held(&sim).unwrap();
        let mut losses = Losses::new(&sim);
        for n in 1..=2 {
            let seq = put_held(&mut db, n);
            losses.acked(&db, seq, format!("put Held {n}"));
        }
        losses.excuse_absence(2, "Held 3");
    }

    #[test]
    fn acked_implies_durable_catches_a_toy_that_never_syncs() {
        // Pinned: under this seed the round-1 write's crash-collapse draw
        // lands on "dropped" rather than "applied" (a 1-byte write's only
        // outcomes are those two — see disk::tear), so the missing-sync bug
        // is caught on round 1, deterministically — given the current
        // disk::collapse/tear code and FaultConfig::default()'s crash rates.
        // Re-pin if either changes.
        let seed = 0x5eed_ca11;
        let mut sim = Sim::new(seed);
        let err = acked_implies_durable(&mut sim, 5, toy_drive(false), toy_verify).unwrap_err();
        assert!(
            err.starts_with("acked-implies-durable violated after round"),
            "{err}"
        );
        assert!(err.contains(&format!("{seed:#x}")), "{err}");
    }

    /// One ledger serves the run, handed to both closures: round 1's ack is
    /// still its own when round 3's `verify` asks about it, since asking a
    /// ledger about an index it never returned panics. Nothing fires here, so
    /// every open keeps the ack and nothing is excused.
    #[test]
    fn acked_implies_durable_keeps_one_ledger_for_every_round() {
        let mut sim = Sim::with_faults(0xACE2, crate::FaultConfig::none());
        let mut round = 0u64;
        let drive = |sim: &mut Sim, losses: &mut Losses| -> Result<Vec<(u64, usize)>, String> {
            round += 1;
            let mut db = open_held(sim).map_err(|e| e.to_string())?;
            losses.opened(&db)?;
            if round > 1 {
                return Ok(vec![]);
            }
            let seq = put_held(&mut db, round);
            Ok(vec![(round, losses.acked(&db, seq, "put Held 1"))])
        };
        let mut verified = 0;
        let verify =
            |sim: &mut Sim, losses: &mut Losses, acked: &[(u64, usize)]| -> Result<(), String> {
                verified += 1;
                let db = open_held(sim).map_err(|e| e.to_string())?;
                losses.opened(&db)?;
                assert_eq!(acked, [(1, 0)], "round {verified}");
                assert!(held(&db, 1), "round {verified}");
                assert!(!losses.excuse_absence(0, "Held 1"), "round {verified}");
                Ok(())
            };
        acked_implies_durable(&mut sim, 3, drive, verify).unwrap();
        assert_eq!(verified, 3);
        assert_eq!(sim.gave_up(), None);
        assert_eq!(sim.excused(), Vec::new());
    }

    // ------------------------------------------------- the outbound checkers

    struct Charge;
    impl Codec for Charge {
        fn encode(&self, _out: &mut Vec<u8>) {}
        fn decode(_input: &mut &[u8]) -> std::io::Result<Charge> {
            Ok(Charge)
        }
    }
    impl Job for Charge {
        const NAME: &'static str = "charge";
        const FINGERPRINT: u64 = outbound_fingerprint(0x7E57_0C0C);
        type Scope = Unscoped;
        const OUTBOUND: bool = true;
    }

    struct Refund(u8);
    impl Codec for Refund {
        fn encode(&self, out: &mut Vec<u8>) {
            out.push(self.0);
        }
        fn decode(input: &mut &[u8]) -> std::io::Result<Refund> {
            Ok(Refund(u8::decode(input)?))
        }
    }
    impl Job for Refund {
        const NAME: &'static str = "refund";
        const FINGERPRINT: u64 = outbound_fingerprint(0x7E57_0C0D);
        type Scope = Unscoped;
        const OUTBOUND: bool = true;
    }

    /// Hands out `keys` in order, so a test can give two jobs one key, as a
    /// constant or data-derived key would: what `keys_are_per_effect` catches.
    struct Scripted(std::cell::RefCell<Vec<[u8; 16]>>);
    impl Entropy for Scripted {
        fn fill(&self, buf: &mut [u8]) {
            buf.copy_from_slice(&self.0.borrow_mut().remove(0));
        }
    }

    /// One Pending outbound job per key, each enqueued through a minting
    /// group over a fresh `Sim`.
    fn jobs_with_keys(keys: &[[u8; 16]]) -> (Sim, Db) {
        let sim = Sim::with_faults(0x0c4, crate::FaultConfig::none());
        let mut db = Db::open(Box::new(sim.disk()), DbConfig::default(), Schema::new()).unwrap();
        let mint = Scripted(std::cell::RefCell::new(keys.to_vec()));
        let mut group = db.begin_group_minting(&mint).unwrap();
        group
            .stage(|tx: &mut Tx| {
                for _ in keys {
                    tx.enqueue(Charge);
                }
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        (sim, db)
    }

    fn orphan_call(key: [u8; 16]) -> OutboundCall {
        OutboundCall {
            host: "pay.test",
            method: HttpMethod::Post,
            path: "/x".into(),
            headers: Vec::new(),
            body: Vec::new(),
            key: IdempotencyKey::from_bytes(key),
        }
    }

    /// Two jobs under one key that are the same request and both live: the
    /// second failure text.
    #[test]
    fn keys_are_per_effect_names_two_live_jobs_under_one_key() {
        let (_sim, db) = jobs_with_keys(&[[1; 16], [2; 16], [1; 16]]);
        let snap = db.snapshot().unwrap();
        assert_eq!(
            keys_are_per_effect(&snap),
            Err(
                "keys_are_per_effect: jobs 0 and 2 carry the same idempotency key \
                 01010101010101010101010101010101 and neither is Dead — a key is copied only \
                 by a re-issue of a Dead job, so two live jobs under one key would send the \
                 effect twice"
                    .to_string()
            )
        );
    }

    /// One `Refund(7)` row per status, all under key `[5; 16]`, written
    /// through the operator's `settle_job` standing so a chain of re-issues
    /// can be laid out without a kernel: row `i` has id `i`.
    fn chain_of(statuses: &[JobStatus]) -> (Sim, Db) {
        let sim = Sim::with_faults(0x0c7, crate::FaultConfig::none());
        let mut db = Db::open(Box::new(sim.disk()), DbConfig::default(), Schema::new()).unwrap();
        let mut group = db.begin_group().unwrap();
        let admission = group.tenant_admission();
        group
            .stage(|tx: &mut Tx| {
                for (i, status) in statuses.iter().enumerate() {
                    tx.settle_job(
                        &JobRow {
                            id: charpente_core::table::Id::from_raw(i as u64),
                            name: Refund::NAME.into(),
                            payload: vec![7],
                            key: None,
                            status: *status,
                            attempts: 0,
                            due_at: charpente_core::io::WallTime::UNIX_EPOCH,
                            last_error: None,
                            shape: Some(Refund::FINGERPRINT),
                            scope: None,
                            outbound_key: Some([5; 16]),
                        },
                        &admission,
                    );
                }
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        (sim, db)
    }

    /// A chain of re-issues: Dead, Dead, then one Pending under one key and
    /// one request passes.
    #[test]
    fn keys_are_per_effect_passes_a_chain_of_dead_rows_and_one_pending() {
        let (_sim, db) = chain_of(&[JobStatus::Dead, JobStatus::Dead, JobStatus::Pending]);
        assert_eq!(keys_are_per_effect(&db.snapshot().unwrap()), Ok(()));
    }

    /// Pending, Dead, Pending: the Dead row between does not clear the first
    /// live one, so the pair is named (pins `held.live` carrying across rows).
    #[test]
    fn keys_are_per_effect_remembers_a_live_row_across_a_dead_one() {
        let (_sim, db) = chain_of(&[JobStatus::Pending, JobStatus::Dead, JobStatus::Pending]);
        assert_eq!(
            keys_are_per_effect(&db.snapshot().unwrap()),
            Err(
                "keys_are_per_effect: jobs 0 and 2 carry the same idempotency key \
                 05050505050505050505050505050505 and neither is Dead — a key is copied only \
                 by a re-issue of a Dead job, so two live jobs under one key would send the \
                 effect twice"
                    .to_string()
            )
        );
    }

    /// One row per distinct key passes.
    #[test]
    fn keys_are_per_effect_passes_distinct_keys() {
        let (_sim, db) = jobs_with_keys(&[[1; 16], [2; 16], [3; 16]]);
        assert_eq!(keys_are_per_effect(&db.snapshot().unwrap()), Ok(()));
    }

    /// Two requests under one key: the first failure text, naming which part
    /// of the request differs, and it is checked before liveness (both rows
    /// here are Pending).
    #[test]
    fn keys_are_per_effect_names_a_key_carrying_two_requests() {
        let sim = Sim::with_faults(0x0c5, crate::FaultConfig::none());
        let mut db = Db::open(Box::new(sim.disk()), DbConfig::default(), Schema::new()).unwrap();
        let mint = Scripted(std::cell::RefCell::new(vec![[4; 16]; 3]));
        let mut group = db.begin_group_minting(&mint).unwrap();
        group
            .stage(|tx: &mut Tx| {
                tx.enqueue(Refund(1));
                tx.enqueue(Refund(2));
                tx.enqueue(Charge);
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        let snap = db.snapshot().unwrap();
        assert_eq!(
            keys_are_per_effect(&snap),
            Err(
                "keys_are_per_effect: jobs 0 and 1 carry the same idempotency key \
                 04040404040404040404040404040404 but not the same request (their payload \
                 differs) — a key carries exactly one request; only a re-issue from on_dead \
                 copies a key, and it copies the request with it"
                    .to_string()
            )
        );
        // Without the second Refund the name is what differs.
        let sim = Sim::with_faults(0x0c6, crate::FaultConfig::none());
        let mut db = Db::open(Box::new(sim.disk()), DbConfig::default(), Schema::new()).unwrap();
        let mint = Scripted(std::cell::RefCell::new(vec![[4; 16]; 2]));
        let mut group = db.begin_group_minting(&mint).unwrap();
        group
            .stage(|tx: &mut Tx| {
                tx.enqueue(Refund(1));
                tx.enqueue(Charge);
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        let err = keys_are_per_effect(&db.snapshot().unwrap()).unwrap_err();
        assert!(err.contains("(their name differs)"), "{err}");
    }

    #[test]
    fn calls_have_durable_jobs_names_an_orphan_call() {
        let (sim, db) = jobs_with_keys(&[[1; 16]]);
        let snap = db.snapshot().unwrap();
        sim.remote("pay.test", crate::outbound::Recorder::new());
        let ob = sim.outbound(&["pay.test"]).unwrap();
        ob.start(0, orphan_call([9; 16])).unwrap();
        let err = calls_have_durable_jobs(&sim, &snap).unwrap_err();
        assert!(
            err.starts_with(
                "calls_have_durable_jobs: a call to pay.test with key \
                 09090909090909090909090909090909 reached the remote at 0ns, but no job in the \
                 recovered store carries that key"
            ),
            "{err}"
        );
    }

    /// The orphan call's three answers: none held (`Ok(false)`), one where no
    /// durable corruption fired (`Err`, the check's text), and one where it
    /// fired (given up under the pinned reason, `Ok(true)`).
    #[test]
    fn durable_jobs_or_give_up_fails_an_orphan_call_unless_corruption_fired() {
        let (sim, db) = jobs_with_keys(&[[1; 16]]);
        let snap = db.snapshot().unwrap();
        sim.remote("pay.test", crate::outbound::Recorder::new());
        let ob = sim.outbound(&["pay.test"]).unwrap();
        ob.start(0, orphan_call([1; 16])).unwrap();
        assert_eq!(durable_jobs_or_give_up(&sim, &snap), Ok(false));
        assert_eq!(sim.gave_up(), None);

        ob.start(1, orphan_call([9; 16])).unwrap();
        let err = durable_jobs_or_give_up(&sim, &snap).unwrap_err();
        assert_eq!(Err(err), calls_have_durable_jobs(&sim, &snap));
        assert_eq!(sim.gave_up(), None, "nothing fired, so nothing excuses it");

        // The simulator's own mark, as a misdirected write leaves it:
        // `Sim::cover` of a `fault:` key would mark the run itself.
        sim.world.lock().cover("fault:misdirected_write");
        assert_eq!(durable_jobs_or_give_up(&sim, &snap), Ok(true));
        assert_eq!(
            sim.gave_up(),
            Some("injected corruption cut an enqueue after its call reached the remote")
        );
        assert_eq!(
            sim.gave_up_detail(),
            calls_have_durable_jobs(&sim, &snap).err(),
            "the detail is the check's text"
        );
        assert!(
            !sim.world.read_fault_state(),
            "the platform's give-up asks whether corruption fired without marking the run"
        );
    }

    #[test]
    fn outbound_settles_by_horizon_names_a_stuck_job() {
        let (_sim, db) = jobs_with_keys(&[[1; 16]]); // Pending
        let snap = db.snapshot().unwrap();
        let err = outbound_settles_by_horizon(&snap, WallTime::from_nanos(1)).unwrap_err();
        assert!(
            err.starts_with("outbound_settles_by_horizon: job 0 (\"charge\") is still Pending"),
            "{err}"
        );
    }

    /// One `Refund(7)` row per entry, laid out through the operator's
    /// `settle_job` standing: row `i` has id `i`, key `[i; 16]` when it is
    /// outbound (`true`) and none when it is not, and the entry's status,
    /// attempts and due time.
    fn rows_of(rows: &[(JobStatus, u32, WallTime, bool)]) -> (Sim, Db) {
        let sim = Sim::with_faults(0x0c8, crate::FaultConfig::none());
        let mut db = Db::open(Box::new(sim.disk()), DbConfig::default(), Schema::new()).unwrap();
        let mut group = db.begin_group().unwrap();
        let admission = group.tenant_admission();
        group
            .stage(|tx: &mut Tx| {
                for (i, &(status, attempts, due_at, outbound)) in rows.iter().enumerate() {
                    tx.settle_job(
                        &JobRow {
                            id: charpente_core::table::Id::from_raw(i as u64),
                            name: Refund::NAME.into(),
                            payload: vec![7],
                            key: None,
                            status,
                            attempts,
                            due_at,
                            last_error: None,
                            shape: Some(Refund::FINGERPRINT),
                            scope: None,
                            outbound_key: outbound.then_some([i as u8; 16]),
                        },
                        &admission,
                    );
                }
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        (sim, db)
    }

    /// (f), 0.5.0 spec §7.3: a row not yet due at the time judged, no attempt
    /// made and due after it (a delayed enqueue, a later re-issue), is not
    /// judged. Every other Pending outbound row fails: one due and never
    /// attempted (lost), one due exactly then, and a retry the tail did not
    /// run past. A pure job's Pending row is never this check's.
    #[test]
    fn a_delayed_outbound_row_not_yet_due_passes_and_a_lost_one_fails() {
        const SEC: u64 = 1_000_000_000;
        let at = WallTime::from_nanos(1_000 * SEC);
        let later = WallTime::from_nanos(4_600 * SEC);
        let delayed = (JobStatus::Pending, 0, later, true);
        let (_sim, db) = rows_of(&[
            delayed,
            (JobStatus::Done, 1, WallTime::UNIX_EPOCH, true),
            (JobStatus::Dead, 5, WallTime::UNIX_EPOCH, true),
            (JobStatus::Pending, 0, WallTime::UNIX_EPOCH, false),
        ]);
        assert_eq!(
            outbound_settles_by_horizon(&db.snapshot().unwrap(), at),
            Ok(())
        );
        // The epoch is "due now": an enqueue no attempt ever reached.
        let (_sim, db) = rows_of(&[delayed, (JobStatus::Pending, 0, WallTime::UNIX_EPOCH, true)]);
        assert_eq!(
            outbound_settles_by_horizon(&db.snapshot().unwrap(), at),
            Err(
                "outbound_settles_by_horizon: job 1 (\"refund\") is still Pending at \
                 1970-01-01T00:16:40.000Z after the tail, at attempt 0, due \
                 1970-01-01T00:00:00.000Z — an outbound job that is due settles or retries \
                 to Dead; one that does neither was lost by the kernel"
                    .to_string()
            )
        );
        let (_sim, db) = rows_of(&[(JobStatus::Pending, 0, at, true)]);
        let err = outbound_settles_by_horizon(&db.snapshot().unwrap(), at).unwrap_err();
        assert!(
            err.contains(
                "job 0 (\"refund\") is still Pending at 1970-01-01T00:16:40.000Z after \
                 the tail, at attempt 0, due 1970-01-01T00:16:40.000Z —"
            ),
            "a row due exactly at the time judged is due: {err}"
        );
        let (_sim, db) = rows_of(&[(JobStatus::Pending, 2, later, true)]);
        let err = outbound_settles_by_horizon(&db.snapshot().unwrap(), at).unwrap_err();
        assert!(
            err.contains("at attempt 2, due 1970-01-01T01:16:40.000Z —"),
            "a retry due later is judged, since the tail did not run past it: {err}"
        );
    }

    /// Each of the five axes at 1.0, quiesced: the call is answered at once
    /// with the model's 200, and no outbound fault marks coverage. Each
    /// axis's own failure differs (an error, no completion, a 429/503, a
    /// reply seconds late), so every one of the five gates is held.
    #[test]
    fn quiesced_outbound_faults_never_fire_again() {
        let on = |set: fn(&mut crate::FaultConfig)| {
            let mut cfg = crate::FaultConfig::none();
            set(&mut cfg);
            cfg
        };
        for (axis, cfg) in [
            ("refused", on(|c| c.outbound_refused = 1.0)),
            ("lost_request", on(|c| c.outbound_lost_request = 1.0)),
            ("lost_reply", on(|c| c.outbound_lost_reply = 1.0)),
            ("throttle", on(|c| c.outbound_throttle = 1.0)),
            ("slow", on(|c| c.outbound_slow = 1.0)),
        ] {
            let sim = Sim::with_faults(5, cfg);
            sim.remote("pay.test", crate::outbound::Recorder::new());
            sim.quiesce_outbound_faults();
            let ob = sim.outbound(&["pay.test"]).unwrap();
            ob.start(0, orphan_call([1; 16])).unwrap();
            let done = ob
                .poll()
                .map(|(t, r)| (t, r.map(|r| r.status).map_err(|e| e.kind())));
            assert_eq!(done, Some((0, Ok(200))), "{axis}");
            let fired: Vec<&str> = sim
                .coverage()
                .into_keys()
                .filter(|k| k.starts_with("fault:outbound_"))
                .collect();
            assert!(fired.is_empty(), "{axis}: {fired:?}");
        }
    }

    /// What every job below fails with, at its one attempt.
    const JOB_ERROR: &str = "the widget was upside down";

    #[charpente::job(global, retain_dead, retry(max = 1))]
    struct Kept {}

    impl Kept {
        fn run(self, _tx: &mut Tx) -> Result<(), charpente::kernel::JobError> {
            Err(charpente::kernel::JobError::app(JOB_ERROR))
        }
    }

    /// Its hook succeeds, doing nothing.
    #[charpente::job(global, on_dead, retry(max = 1))]
    struct Mourned {}

    impl Mourned {
        fn run(self, _tx: &mut Tx) -> Result<(), charpente::kernel::JobError> {
            Err(charpente::kernel::JobError::app(JOB_ERROR))
        }

        fn on_dead(
            self,
            _tx: &mut Tx,
            _dead: charpente::Dead<Self>,
        ) -> Result<(), charpente::kernel::JobError> {
            Ok(())
        }
    }

    /// Its hook fails.
    #[charpente::job(global, on_dead, retry(max = 1))]
    struct Hapless {}

    impl Hapless {
        fn run(self, _tx: &mut Tx) -> Result<(), charpente::kernel::JobError> {
            Err(charpente::kernel::JobError::app(JOB_ERROR))
        }

        fn on_dead(
            self,
            _tx: &mut Tx,
            _dead: charpente::Dead<Self>,
        ) -> Result<(), charpente::kernel::JobError> {
            Err(charpente::kernel::JobError::app(
                "the hook could not tell anyone",
            ))
        }
    }

    /// Its own error forges a hook failure's prefix.
    #[charpente::job(global, retain_dead, retry(max = 1))]
    struct Forger {}

    impl Forger {
        fn run(self, _tx: &mut Tx) -> Result<(), charpente::kernel::JobError> {
            Err(charpente::kernel::JobError::App(format!(
                "{HOOK_FAILED}a forged hook failure"
            )))
        }
    }

    /// An app on a fault-free sim with the four jobs above mounted, and a
    /// dispatcher over them.
    fn dead_jobs_app() -> (Sim, charpente::http::App, charpente::kernel::Dispatcher) {
        // Fault-free, so the seed only names the universe.
        let sim = Sim::with_faults(0x0dea_d000, crate::FaultConfig::none());
        let mut app = charpente::http::App::open(
            Box::new(sim.disk()),
            Schema::new(),
            Box::new(sim.entropy()),
            charpente::http::AppConfig::default(),
        )
        .unwrap()
        .mount_jobs(charpente::jobs![Kept, Mourned, Hapless, Forger]);
        let dispatcher = charpente::kernel::Dispatcher::new(app.take_job_defs_for_tests());
        (sim, app, dispatcher)
    }

    /// Enqueues `job` and runs it to its Dead mark, which its one attempt
    /// reaches; returns its row as the store then holds it.
    fn run_to_dead(
        app: &mut charpente::http::App,
        dispatcher: &mut charpente::kernel::Dispatcher,
        job: impl charpente_core::table::UnscopedJob,
    ) -> JobRow {
        let db = app.db_for_tests();
        db.transact(|tx| {
            tx.enqueue(job);
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        dispatcher.note_enqueued(db.drain_enqueued());
        let now = charpente::kernel::Now {
            mono: charpente_core::io::Instant::from_nanos(0),
            wall: WallTime::from_nanos(0),
        };
        let outcome = dispatcher.run_due(db, now).unwrap();
        let charpente::kernel::JobOutcome::Dead { id, .. } = outcome else {
            panic!("one attempt marks the job Dead: {outcome:?}");
        };
        let row = db.snapshot().unwrap().scan::<JobRow>().unwrap();
        row.into_iter().find(|r| r.id.raw() == id).unwrap()
    }

    /// A retained Dead, a hooked Dead whose hook succeeded, and an app error
    /// that forges the prefix, stored defused: none is a hook failure.
    #[test]
    fn dead_hooks_succeeded_passes_a_retained_a_hooked_and_a_defused_dead() {
        let (_sim, mut app, mut dispatcher) = dead_jobs_app();
        let kept = run_to_dead(&mut app, &mut dispatcher, Kept {});
        let mourned = run_to_dead(&mut app, &mut dispatcher, Mourned {});
        let forged = run_to_dead(&mut app, &mut dispatcher, Forger {});
        assert_eq!(
            [kept, mourned, forged].map(|r| (r.status, r.last_error)),
            [
                (JobStatus::Dead, Some(JOB_ERROR.to_string())),
                (JobStatus::Dead, Some(JOB_ERROR.to_string())),
                (
                    JobStatus::Dead,
                    Some("job error: charpente: on_dead failed: a forged hook failure".to_string())
                ),
            ],
            "three Dead rows, one of them carrying the prefix behind `job error: `"
        );
        let snap = app.db_for_tests().snapshot().unwrap();
        assert_eq!(dead_hooks_succeeded(&snap), Ok(()));
    }

    /// Every Dead row marks its job's `dead:<name>` once, whatever its stance
    /// and whether its hook failed. A row that is not Dead marks nothing, nor
    /// does a Dead row of a job this App never mounted. The dispatcher took
    /// the App's job defs, as a kernel does, so the labels outlive the take.
    #[test]
    fn mark_dead_coverage_marks_retained_and_hooked_deads() {
        let (sim, mut app, mut dispatcher) = dead_jobs_app();
        run_to_dead(&mut app, &mut dispatcher, Kept {});
        run_to_dead(&mut app, &mut dispatcher, Mourned {});
        run_to_dead(&mut app, &mut dispatcher, Mourned {});
        let failed = run_to_dead(&mut app, &mut dispatcher, Hapless {});
        assert!(
            failed
                .last_error
                .is_some_and(|e| e.starts_with(HOOK_FAILED)),
            "the case: a Dead row whose hook failed"
        );
        let db = app.db_for_tests();
        db.transact(|tx| {
            tx.enqueue(Kept {});
            Ok::<(), std::io::Error>(())
        })
        .unwrap();
        let mut group = db.begin_group().unwrap();
        let admission = group.tenant_admission();
        group
            .stage(|tx: &mut Tx| {
                tx.settle_job(
                    &JobRow {
                        id: charpente_core::table::Id::from_raw(9),
                        name: "Unmounted".into(),
                        payload: Vec::new(),
                        key: None,
                        status: JobStatus::Dead,
                        attempts: 1,
                        due_at: WallTime::UNIX_EPOCH,
                        last_error: None,
                        shape: None,
                        scope: None,
                        outbound_key: None,
                    },
                    &admission,
                );
                Ok::<(), std::io::Error>(())
            })
            .unwrap();
        group.commit().map_err(|f| f.error).unwrap();
        let dead_keys = |sim: &Sim| -> BTreeMap<&'static str, u64> {
            sim.coverage()
                .into_iter()
                .filter(|(k, _)| k.starts_with("dead:"))
                .collect()
        };
        assert!(dead_keys(&sim).is_empty());
        assert_eq!(mark_dead_coverage(&sim, &app), Ok(()));
        assert_eq!(
            dead_keys(&sim),
            BTreeMap::from([("dead:Hapless", 1), ("dead:Kept", 1), ("dead:Mourned", 2)])
        );
    }

    /// A failed hook's Dead mark fails the check, which names the first such
    /// job by id and its name, and quotes what follows the prefix.
    #[test]
    fn dead_hooks_succeeded_names_the_first_failed_hook() {
        let (_sim, mut app, mut dispatcher) = dead_jobs_app();
        run_to_dead(&mut app, &mut dispatcher, Kept {});
        let failed = run_to_dead(&mut app, &mut dispatcher, Hapless {});
        run_to_dead(&mut app, &mut dispatcher, Hapless {});
        assert_eq!(failed.id.raw(), 1);
        let snap = app.db_for_tests().snapshot().unwrap();
        assert_eq!(
            dead_hooks_succeeded(&snap),
            Err(
                "dead_hooks_succeeded: job 1 (\"Hapless\") is Dead and its on_dead hook failed: \
                 the hook could not tell anyone — the job's own last error: the widget was upside \
                 down — the Dead mark committed alone, so what the hook was to do (tell someone, \
                 re-issue the effect) did not happen; fix the hook and replay this seed"
                    .to_string()
            )
        );
    }
}
