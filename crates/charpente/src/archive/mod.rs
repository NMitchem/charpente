//! Object-storage archive (M2, spec docs/superpowers/specs/2026-08-20-
//! object-storage-archive-design.md): ships sealed WAL segments and
//! logical snapshots to object storage behind a generation-pointer
//! manifest (§2), and restores from it (§6). Task 4 landed the manifest and
//! the key layout with nothing uploading yet; Task 5 landed the engine that
//! ships sealed segments (§3's first half); Task 6 landed the snapshot
//! (§3's other half) and the ordering that is the whole safety argument;
//! Task 7 lands the bounded pin, the named gap, generation transitions and
//! resume-or-open; Task 7.5 makes a generation's chain CONTINUE its snapshot
//! instead of overlapping it (ruling 53); Task 8 landed ownership (§4) — the
//! write gate and the writer identity; Task 12.5 lands RECLAMATION, the
//! first `ObjectOp::Delete` this codebase ever issues (§3, below). Restore
//! (§6) landed at Task 10 and lives in `restore.rs`.
//!
//! **The manifest swaps last.** Inter-key ordering is not guaranteed by
//! `ObjectStore` (§1), so the manifest swap is the only operation whose
//! completion means anything: every object a generation contains is PUT
//! first, and the manifest naming them PUT after. A crash at any earlier
//! point therefore leaves an older *complete* generation still pointed at,
//! never a torn one. Every transition below is arranged around that and
//! nothing here may be reordered without breaking it.
//!
//! **A generation carries exactly one snapshot** (§2: "one full logical
//! snapshot plus the chain of sealed segments continuing it"), so the
//! archive takes its generation's snapshot *before* it ships anything else
//! and writes no manifest until that snapshot has landed. Two consequences
//! worth stating because neither is obvious from the code:
//!
//! - A manifest never names a frontier no snapshot backs. `Manifest::
//!   applied_seq` is a plain `u64` with no room for "nothing was applied",
//!   so if `Snapshot::applied_seq` is `None` the archive does not snapshot
//!   at all rather than fabricating a 0 that restore would reason from.
//! - The generation's snapshot objects are therefore written **once**. A
//!   *refreshed* snapshot cannot be written in place: it would overwrite
//!   `<gen>/snapshot/**` while the manifest still names the old frontier,
//!   making a second mutable key in a layout whose safety argument is that
//!   the manifest is the only one (§2), and exposing exactly the torn
//!   generation Task 6 exists to prevent. Refresh is therefore a *new
//!   generation* (`roll_generation`), which is why `snapshot_every` gates
//!   two things that look like one: when a generation's opening snapshot is
//!   taken, and when the live generation is closed in favour of a fresh one.
//!   A RESTART is the same hazard on a different trigger, which is why
//!   `State::Opening` reads the bucket before writing to it: Task 5's
//!   "always writes fresh" is idempotent for segment objects, whose bytes
//!   are a function of their key, but not for a snapshot, whose bytes are a
//!   function of when it was taken.
//!
//! **A generation's chain CONTINUES its snapshot** (ruling 53, spec §2), and
//! that is what makes a snapshot worth taking: §3's "snapshots ... release
//! the WAL below them" — WAL on this node's disk. The bucket is a separate
//! question with a separate answer (Task 12.5, "RECLAMATION" below): a
//! generation the manifest has stopped naming is deleted by name, and
//! nothing else in the bucket ever is. The chain starts at the base of the
//! sealed segment holding the first record the snapshot does not carry
//! (`chain_start`), never *below* it — every segment lying wholly below the
//! frontier is the snapshot's, so the archive neither holds nor ships it.
//! Before this the chain began at `db.log_base()` and a generation uploaded
//! its whole log twice: once as a snapshot, once as a chain underneath it,
//! holding all of that WAL while it did.
//!
//! It can still start AT `db.log_base()`, and that is not the defect: when
//! nothing is sealed the whole log is the live tail, whose base is the log's
//! base, and nothing lies wholly below the frontier to drop
//! (`chain_start`'s empty-listing fallback, and the test
//! `a_generation_snapshotted_before_any_segment_seals_starts_at_the_logs_base`).
//! What ruling 53 removes is a chain starting below segments the snapshot
//! already covers, never the value `log_base` itself.
//!
//! The residue this leaves is one segment's worth, and it is structural
//! rather than an oversight: whole segments ship verbatim and a frontier is
//! wherever the `Db` had applied to, never a segment boundary, so the
//! chain's HEAD segment still carries the records between its own base and
//! the frontier. `Manifest::applied_seq` is the seq a restore replays from,
//! which makes that head skippable by arithmetic rather than by search.
//!
//! **The tail ships too, when the kernel says so** (docs/design/2026-12-22-
//! archive-while-serving.md). A segment seals at 64 MiB, so an archive that
//! ships only sealed ones can be days behind on a quiet app. `catch_up`
//! gives permission for one more span: everything applied past what has been
//! archived, as an ordinary `SegmentRef`, which ends wherever `last_applied`
//! was. So `next_needed` may sit inside a segment, and the span after it
//! starts there. Nothing in the bucket tells a tail span from a segment.
//!
//! **A generation is continued or superseded only by the directory that wrote
//! it** (`receipt`). Both are destructive in any other: continuing splices two
//! histories, and superseding deletes the one in the bucket. So the archive
//! goes on from no manifest but the ones its data directory says it put there
//! (`look`), and from no log that has lost what the last of them holds, or
//! that can't show it has it (`check_history`). While an archive runs, its log
//! always can (`keep_comparable`). It looks again before every PUT of a
//! manifest, because another machine may have replaced this one while it
//! slept. That machine goes on from the same generation, and derives the same
//! numbers. So every other object's key ends in a checksum of the generation
//! up to there (`manifest::segment_key`), and what this one uploads before it
//! finds out replaces nothing of the other's.
//!
//! **Cadence is seq-driven, and structurally so** (§3). `step` receives no
//! clock, `Db` exposes none, and nothing in this module names one — so
//! clock skew is a non-issue here by construction rather than by handling,
//! and there is no "drive the cadence off the wall clock" defect that could
//! be written in the first place. `the_archive_module_names_no_clock`
//! guards the thing that would have to change first.
//!
//! **Memory** (§10): the snapshot pages through `Snapshot::scan_raw_from`
//! into one `<gen>/snapshot/<table>/<n>` object at a time and never holds a
//! whole table. `scan_raw` returns a table at once and must not appear here
//! — the archive snapshots on a cadence rather than once per join, so it
//! meets a ceiling seeding never does.
//!
//! `Archive::step` is a state machine, one transition per call, the same
//! shape `Repl` already has (DESIGN §5): `Opening` GETs the manifest and
//! decides whether to resume that generation, open a fresh one or stop;
//! `ClosingGeneration` marks a gapped generation finished;
//! `Idle` opens the generation's
//! snapshot if it has none, otherwise picks the sealed WAL segment holding
//! the next un-archived record, or the tail if none does; `Snapshotting`
//! pages one batch of one table out
//! of the single MVCC `Db::snapshot` view, walking `Db::table_names()` in
//! order and finishing with `snapshot/meta` (which carries the per-table
//! batch counts, so the generation's object set is enumerable rather than
//! guessable); `Reading` pulls a span through `Db::read_log_on` (so
//! the CRC is re-verified and nothing above `last_applied` travels) a
//! `read_budget_bytes`-sized bite at a time, re-framed into the same
//! `[seq][len][crc][payload]` shape the WAL itself uses (`frame_crc`) so a
//! downloaded object is byte-identical to what `Wal::open` would recover
//! from the original segment (spec §3: "verbatim"); `UploadingSegment`
//! PUTs the reassembled bytes; `CheckingOwner` GETs the manifest this
//! archive is about to replace and refuses if this directory didn't put it
//! there (§4); `UploadingManifest` swaps the manifest to
//! reference the new segment, the one mutable key and the archive's own
//! commit point (spec §2); `ReadingRetiredMeta` and `DeletingRetired`
//! reclaim the generation before it, when a swap has replaced one;
//! `Stopped` is where a refusal parks,
//! permanently and holding nothing. A failed PUT retries with the identical key and
//! bytes — never a fresh one — which is what keeps a lost-ack retry from
//! duplicating an object (spec §9.2).
//!
//! **RECLAMATION** (spec §3, Task 12.5). When a generation rolls, the
//! superseded generation's objects are deleted BY NAME, out of documents
//! this archive itself wrote: its manifest names the chain, and its
//! `snapshot/meta` names the batch objects (`Manifest` carries the table
//! NAMES and no counts, so that one GET is what makes them nameable at all).
//! **No LIST.** A periodic list-and-sweep of the prefix would close the
//! orphan case too and is refused outright: a sweep whose arithmetic is
//! wrong deletes objects a restore needs, and discovering keys by
//! enumeration is a surface this design does not want to have.
//!
//! Three properties, each of which can be violated without failing a test
//! that was written before it:
//!
//! - **Deletion FOLLOWS the manifest swap, by one swap more.** The manifest a
//!   swap replaces is kept (`Archive::superseded`), and what it names is
//!   deleted after the next swap, whose look has to find this archive's own
//!   manifest first. A crash in between leaves objects nothing names. The
//!   other way round it would leave a manifest naming objects that are gone,
//!   which no restore recovers from. A look right after the swap would not
//!   do: a machine that was restored from the old generation goes on in it,
//!   and its manifest can be on its way already, to land on top of this
//!   archive's.
//! - **Only ever a manifest THIS writer wrote.** `step_checking_owner` has
//!   already refused a foreign manifest by the time the candidate is built,
//!   so the ownership rule spec §8 states for writes covers the delete: an
//!   archive that cannot establish ownership of a prefix never writes to it,
//!   and a delete is a write.
//! - **An optimisation, never a correctness dependency.** A failed delete
//!   drops its key and moves on — no retry, and no state anywhere waits on
//!   one. An archive whose deletes fail forever stays correct and keeps
//!   rolling generations; its bucket simply grows, exactly as it did before
//!   this existed. **The drain is bounded by the KEY SET, not by
//!   `yield_or_bound`** (fix round 1 / F2): the chain comes off a manifest
//!   whose decoder refuses past `MANIFEST_MAX_BYTES`, and the batch count is
//!   checked against `RECLAIM_MAX_BATCH_OBJECTS` where it is decoded.
//!   `yield_or_bound` runs before these transitions like any other and does
//!   gap a reclamation that leaves the archive `pin_segments` behind — but
//!   it counts SEALED SEGMENTS, so on a quiescent `Db` nothing seals,
//!   `behind` never grows, and it never fires. It bounds a reclamation that
//!   is competing with writes; it does not bound one that is not.
//!
//! What reclamation CANNOT reach, by construction: a generation the archive
//! began and abandoned without ever writing its manifest. Its objects are
//! orphaned precisely in that nothing names them, so nothing but a LIST
//! could find one — spec §3 routes those to an operator bucket lifecycle
//! rule, which is stated there as a requirement.
//!
//! **The retention pin is BOUNDED** (spec §5, ruling 3): it holds at the
//! lowest seq this archive still needs — the lowest sealed segment not yet
//! reflected in an uploaded manifest — but never more than
//! `pin_segments` segments' worth. Past the bound the archive **yields**:
//! it releases the pin so `Wal::gc` proceeds, closes its generation, and
//! returns one named notice. Spec §5 states the stake: "an unbounded pin
//! means an object-store outage grows the WAL until the disk fills and the
//! log poisons — the archive would have acquired the power to stop the thing
//! it derives from." On outage the archive yields, never the primary.
//!
//! **One record more, always.** The next start compares the log with the
//! receipt at the last record that was archived, and that one is just below
//! what this archive still needs. So the pin keeps it as well, in both states
//! (`Pin::judged_by`). It costs one segment, because the receipt moves on to a
//! later record whenever the log moves on without the archive. Where it can't,
//! because it can't be written or the archive has stopped, the pin itself lets
//! go of the record after a number of segments (`kept_for_the_next_start`).
//!
//! **The release is a STATE, not a VALUE** (ruling 49). `Db::retention_floor`
//! is a *min* over pin closures and `db.rs` documents `u64::MAX` as what "a
//! pin that is not holding returns" — the identity element of that min, not
//! a hold-everything sentinel. So the registered closure reports `u64::MAX`
//! while `Pin::holding` is clear, while `Pin::floor` stays a real,
//! monotonic seq that `pin_floor()` keeps reporting. Writing `u64::MAX` into
//! the floor instead would be verbatim the M1 bug `hold` asserts against,
//! and re-holding afterwards — at the new generation's lower base — would
//! then trip the same assert in the M1' direction on the way back.
//!
//! **M1, and why yielding does not re-open it.** A pin that reads
//! `u64::MAX` used to be a pin that let `Wal::gc` delete the very segment
//! `next_base()` was waiting for; after that deletion `step_idle`'s `find`
//! never matched again and the archive shipped nothing, forever, reporting
//! no error — 50 of 50 segments, silently. What made that a *bug* was that
//! the archive still needed those records and had frozen its own cursor at
//! a seq that no longer existed. Here the two always move together: the
//! archive yields only when it holds nothing it needs, and `next_needed`
//! tracks `db.log_base()` for exactly as long as it is yielding, so the
//! cursor can never point below the log. `next_base`'s assert is the live
//! check on that.
//!
//! Two states yield, and only one of them is a gap:
//!
//! - **No generation open.** The archive's chain has not started, so it
//!   needs nothing from the log: whatever it eventually snapshots will name
//!   its own frontier. That is the fix for Task 6's configuration-triggered
//!   growth (ruling 46) — the archive used to hold at the log's base while
//!   waiting for a `snapshot_every` the `Db` had not crossed, freezing
//!   `Wal::gc` against a perfectly healthy store. Bounding that wait would
//!   have been the wrong shape: a bound sized for outages is sized wrong for
//!   a cadence that has simply not arrived, and waiting loses nothing, so it
//!   must not spend a gap.
//! - **Gapped.** The bound was crossed while the archive *was* holding
//!   something it needed. Records the log reclaims from here are not in the
//!   archive, so the generation is closed (spec §2: a generation is either
//!   continuous or it is finished) and the next successful contact opens a
//!   fresh one with a full snapshot. `gapped()` reports this, and `step`
//!   returns the operator notice once — when it happens, not once per step.
//!
//! **Two different generations are involved in a gap, and the notice says
//! so** (F-C). The one this archive was BUILDING is abandoned: if it had
//! already written snapshot objects but no manifest yet, those objects are
//! orphaned, and **nothing in this design collects them** — not the archive
//! (it never lists the bucket), not restore, and not Task 12.5's
//! reclamation, which names only what a manifest named and so cannot reach a
//! generation no manifest ever recorded. That is the asymmetry the whole
//! reclamation design turns on and it survives here intact: these objects
//! are orphaned PRECISELY IN THAT nothing names them, so only a LIST could
//! find one, and the LIST sweep is refused (spec §3). The operator answer is
//! the bucket lifecycle rule spec §3 requires. The one `ClosingGeneration`
//! marks `closed` is a
//! different thing: the generation the MANIFEST names, which is what a
//! restore would read, and which is only the same generation when this one
//! had already published.
//!
//! **Generations transition on two triggers and one path** (`roll_generation`):
//! a gap, and a `snapshot_every` crossing. A generation carries exactly one
//! snapshot, so a *refresh* is a new generation — never a second snapshot
//! written into `<gen>/snapshot/**`, whose keys the live manifest already
//! points at. A roll deliberately CARRIES `next_needed`, as a FLOOR: it
//! keeps the pin monotonic across the roll (M1'), and the new generation's
//! own snapshot then moves it up to that snapshot's frontier segment. What
//! the old chain never shipped is not lost by that move — the new
//! generation's snapshot contains it, since a snapshot's frontier is at or
//! above every record its predecessor shipped.
//!
//! **`Archive::step`'s first act is a store READ** (`State::Opening`): a GET
//! of `<prefix>/manifest`, which decides whether this archive RESUMES the
//! generation the bucket names or opens a fresh one — never blindly reuses 0
//! (ruling 43). Task 6 could defer this only because nothing wires the
//! archive into a kernel arm until Task 9; a restart that reused generation
//! 0 would re-snapshot into a live generation's immutable keys. The same GET
//! is the archive's contact probe after a gap, which is why the walk for the
//! next generation never opens against a store that has not answered.
//!
//! Ask `Archive::idle` whether there is work left — never `pin_floor()`,
//! which has no caught-up sentinel and never should have been read as one.
//!
//! **OWNERSHIP** (spec §4), Task 8. Both rules are things this module can
//! violate without failing a single test, which is why they are written here
//! as well as asserted there.
//!
//! - **The write gate.** A `Verifying` node uploads NOTHING. `step` returns
//!   before any transition while `db.verifying()`, and reads it afresh every
//!   call rather than latching. The precedent is exact and is the reason
//!   this exists at all: the verifying-peer policy (DESIGN §5,
//!   specs/2026-08-06-verifying-peer-policy-design.md) found `begin_seeding`
//!   slipping past the write gate BECAUSE IT WAS READ-ONLY, manufacturing
//!   durable replicas of a timeline the node had not confirmed it owned. The
//!   archive arm is read-only against the `Db` in exactly the same way, and
//!   an object in a bucket outlives this node's fail-stop far more
//!   thoroughly than a seeded follower does. Gating is NOT a gap: nothing is
//!   missing from an archive that was never this node's to ship, so the
//!   guard sits in front of `yield_or_bound` and no notice fires.
//! - **The writer identity.** The manifest records who wrote it, and this
//!   archive refuses to advance one that names anyone else — at `adopt`,
//!   before a single object is uploaded, and again at `CheckingOwner` before
//!   every swap, since a peer can be promoted at any point in between. Both
//!   are needed and neither subsumes the other: without the `adopt` refusal
//!   an archive opens a fresh generation NUMBERED ABOVE the foreign one and
//!   then swaps the manifest to name itself (measured: generation 4 written
//!   over node-b's generation 3); without the pre-swap check nothing catches
//!   a takeover that happens while this archive is already running.
//!   DETECTION, NOT PREVENTION — `ObjectStore` has no compare-and-swap and
//!   the GET-to-PUT window is real — the same honest posture the promote
//!   path takes toward its bounded-loss window.
//!
//!   The writer says which NODE, and two directories can run as one node: a
//!   replacement beside the machine it replaces, or two copies of one
//!   backup. Those are told apart by the data directory's own receipt
//!   (`receipt`), at the same two places.
//!
//!   **IDENTITY ALONE, and what that costs.** The comparison carries no
//!   generation term, so a node whose `ArchiveConfig::writer` legitimately
//!   CHANGES — the same node redeployed on a new port — refuses permanently
//!   at `adopt` on a bucket it genuinely owns, before anything is uploaded,
//!   where a comparison that also asked "is the other writer further along"
//!   would have kept it archiving. That is the trade taken deliberately, and
//!   the asymmetry is the reason: no fact in the bucket distinguishes a
//!   rename from a takeover (the manifest carries one string, and both
//!   present identically), while getting it wrong toward liveness produces a
//!   bucket neither node can restore from and getting it wrong toward safety
//!   produces a stopped archive with a named notice and a live, intact
//!   bucket. `ArchiveConfig::writer`'s doc carries what follows for whoever
//!   wires this up: it is a stability contract, and must not be derived from
//!   anything a redeploy moves.
//!
//! - **A manifest this archive cannot decode** (F5) is that same question
//!   with no answer at all, and takes the same refusal: it is the only
//!   evidence of who owns the prefix, so an archive that cannot read it
//!   cannot tell whether the objects here are its own, and opening a fresh
//!   generation over them is the interleave above on no evidence
//!   whatsoever. It does not retry — see `unreadable_manifest_notice` for
//!   why, and for what the retry it replaces was costing.
//!
//! A refusal is TERMINAL (`stop`), unlike a gap — but the two refusals reach
//! that for different reasons, and only the first is a fact about the world.
//! Two writers on one prefix is an operator-configuration fact that no
//! amount of retrying reaches. An unreadable manifest is NOT that kind of
//! fact: a re-fetch may well succeed, since a CRC mismatch cannot
//! distinguish a corrupt object from a corrupted read, and
//! `unreadable_manifest_notice` says so in as many words. What makes
//! latching right THERE is measured rather than asserted — retrying forever
//! reaches no verdict while holding the WAL at this archive's pin the whole
//! time (`retention_floor` stuck at 0 at the `Opening` site and at 1364
//! mid-run, ~2500 `Err`s in 5000 steps, no verdict either way) — and
//! latching does not destroy the retry, it hands it to the operator.
//! It releases the retention pin on the way in, because an archive that will
//! never ship again but goes on holding the WAL is the archive acquiring the
//! power to halt the primary (spec §5), and it raises its notice ONCE rather
//! than once per step — `stopped()` is the standing answer after that.

use std::io;
use std::sync::{Arc, Mutex};

use charpente_core::db::Db;
use charpente_core::io::{ObjectDone, ObjectOp, ObjectStore};
use charpente_core::log::{LogPosition, frame_crc};
use charpente_core::table::Snapshot;

pub mod manifest;
mod receipt;
pub mod restore;

use receipt::{Named, Receipt};

use manifest::{
    MANIFEST_FORMAT, MANIFEST_MAX_BYTES, Manifest, SegmentRef, SnapshotMeta, TableBatches,
    checksum_object, checksum_segment, encode_snapshot_batch, manifest_key, segment_key,
    snapshot_batch_key, snapshot_meta_key,
};

/// Rows per `<gen>/snapshot/<table>/<n>` object, and with it the archive's
/// peak snapshot memory: O(batch) rather than O(store) (spec §10). Mirrors
/// `DbConfig::migration_batch_size`'s default of 1,000, whose own comment
/// states the rule this needs — "batching must bound memory, not just
/// record size" — rather than inventing a second number for the same job.
///
/// Deliberately a constant rather than an `ArchiveConfig` field: it bounds
/// an internal buffer, not a durable layout decision, and nothing in the
/// bucket records it. A generation written at one batch size is read back
/// identically at another, because `SnapshotMeta` records how many objects
/// each table was actually paged into.
const SNAPSHOT_BATCH_ROWS: usize = 1_000;

/// TASK 12.5 FIX ROUND 1 / F2, spec §3. The most `<gen>/snapshot/<table>/<n>`
/// objects reclamation will enumerate out of ONE retired generation's
/// `snapshot/meta`.
///
/// `TableBatches::batches` is a `u64` read back out of the bucket, and
/// in a meta of `FORMAT_WITHOUT_CHECKSUM` nothing in its own bytes bounds it
/// the way `expect_count` bounds the table count — twelve bytes of meta can
/// claim `u64::MAX` objects. (A newer one lists a checksum for each.)
/// Restore trusts the same field and survives it, because restore GETs each
/// batch and refuses on the first absent key, so it terminates and names the
/// key. Reclamation DELETES, and deleting a key that is not there SUCCEEDS
/// (`ObjectStore::delete`'s contract, and `FsObjectStore` maps `NotFound` to
/// `Ok`) — so an absurd count is a delete loop with no terminating
/// condition. Trusting a field is safe in proportion to what you do with it.
///
/// `yield_or_bound` does NOT close this, which is what made the first
/// analysis wrong: its bound counts SEALED SEGMENTS at or above
/// `next_needed`, so on a quiescent `Db` nothing seals, `behind` never
/// grows, and the archive never returns to `Idle` — never re-holding its pin
/// at the new floor, so `Wal::gc` stays blocked at the old one, one real
/// bucket DELETE per kernel step, silently.
///
/// DERIVED, not picked, and the derivation is `MANIFEST_MAX_BYTES`'s own: a
/// retired generation cannot hold more objects than the archive wrote for
/// it, and that constant already fixes the largest object count one
/// generation may NAME — 16 MiB of manifest at the 16 bytes a `SegmentRef`
/// took in the format whose counts nothing else bounds, which its doc calls
/// "far past anything one box writes between two snapshots". Reclamation pays
/// per OBJECT and does not care which kind, so the snapshot side takes the
/// chain side's ceiling. At `SNAPSHOT_BATCH_ROWS` rows per object that is a
/// billion-row generation.
///
/// It is checked where the count is DECODED rather than at each delete, for
/// `expect_count`'s reason (ruling 35): a cap a caller must remember to
/// apply is a cap that will be forgotten. And it is checked HERE rather than
/// in `SnapshotMeta::decode`, because the two readers of this field do not
/// have the same exposure — over-tightening costs reclamation one
/// generation's bucket space, the residual class spec §3 already documents,
/// while over-tightening a decoder restore shares would refuse a legitimate
/// RESTORE, which costs the database.
const RECLAIM_MAX_BATCH_OBJECTS: u64 = (MANIFEST_MAX_BYTES / 16) as u64;

/// How many objects a generation's chain may hold beyond its snapshot's own before the
/// generation rolls. A tail span is an object of its own, so without a bound a trickle of
/// commits grows the chain, and with it every restore and every manifest PUT, for as long as
/// the generation lives. Counted against the snapshot, because what a roll costs is a snapshot:
/// a restore reads at most twice the snapshot's objects plus this many.
const CHAIN_OBJECTS_PAST_SNAPSHOT: u64 = 1_024;

/// The chain's hard bound, whatever `snapshot/meta` claims (its counts are `u64`s with the
/// bucket's word for them): two thirds of what `MANIFEST_MAX_BYTES` has room for at 20 bytes a
/// `SegmentRef`, so `Manifest::encode`'s own assert is out of reach.
const CHAIN_MAX_OBJECTS: u64 = (MANIFEST_MAX_BYTES / 32) as u64;

/// The way out of a stopped archive that is always right. It leaves whatever
/// is at the old prefix alone.
const NEW_PREFIX: &str = "restart with a prefix nothing has used (ArchiveConfig::prefix, or \
                          --archive-prefix)";

/// Archive engine configuration (spec §3, §4, §5).
#[derive(Clone, Debug)]
pub struct ArchiveConfig {
    /// Bucket key prefix this archive owns (spec §2).
    pub prefix: String,
    /// This node's identity, recorded in every manifest this archive writes
    /// (spec §4's ownership rule): a future writer that finds the manifest
    /// advanced by a different identity stops rather than interleaving
    /// generations. Read on both sides since Task 8: written into every
    /// manifest this archive PUTs, and compared against the manifest already
    /// in the bucket at `adopt` and again before every swap
    /// (`step_checking_owner`).
    ///
    /// **A STABILITY CONTRACT, not a label.** The comparison at both sites
    /// is identity ALONE, so this string is part of the archive's durable
    /// state: change it on a prefix this node already owns and the archive
    /// refuses PERMANENTLY at `adopt`, before uploading anything, on a
    /// bucket that is genuinely its own — `stopped() == true` for the life
    /// of the process, recoverable only by a restart with a prefix nothing
    /// has used, which begins with a full snapshot and leaves the old backup
    /// for the operator to delete.
    ///
    /// That is the deliberate side of an asymmetric trade (spec §4 rule 2),
    /// not an oversight: nothing in the bucket distinguishes "I am the same
    /// node, renamed" from "a second node has taken this prefix over" — the
    /// manifest carries one string and both cases present identically — and
    /// the two errors are not symmetric. Wrongly continuing interleaves two
    /// writers' generations and leaves a bucket neither can restore from;
    /// wrongly stopping costs archive availability, with a named notice, a
    /// live intact bucket, and an untouched `Db`.
    ///
    /// **It follows that `writer` must be stable across a redeploy, and must
    /// not be derived from anything a redeploy moves** — a listen address, a
    /// port, a pod name, a container id, an ephemeral IP. Deriving it from
    /// `serve`'s bind address would make an ordinary port change a permanent
    /// archive outage that reports `idle() == true` while it lasts.
    pub writer: String,
    /// Cadence for logical snapshots, in committed records — mirrors
    /// `DbConfig::checkpoint_every` (spec §3), and seq-driven rather than
    /// time-driven so that replay never depends on a wall clock.
    ///
    /// `0` means "no cadence configured": a generation then rolls only when
    /// its chain has grown past its snapshot (`CHAIN_OBJECTS_PAST_SNAPSHOT`),
    /// which bounds a restore at any database size.
    ///
    /// Behind a kernel the first snapshot does not wait for it
    /// (`Archive::catch_up`). An archive that is only ever `step`ped uploads
    /// nothing at all until this many records have been committed. RECORDS,
    /// not seqs: `snapshot_every: N` is satisfied by the Nth committed
    /// record, whose `Db::last_applied` seq is `N - 1`.
    ///
    /// A generation carries exactly one snapshot (module docs), so a *later*
    /// multiple does not re-snapshot in place: it opens a NEW generation
    /// with a fresh full snapshot, the same transition a gap performs.
    /// Measured from the live generation's own frontier, so the cadence is
    /// "this many records since the last snapshot", never since seq 0.
    pub snapshot_every: u64,
    /// The archive's retention-pin bound, in segments (spec §5).
    ///
    /// **The default of 8 is PROVISIONAL and its old derivation is void.** It
    /// was justified as "4x `DbConfig::retain_segments`'s default of 2, 512
    /// MiB of held WAL at 64 MiB segments". That is not a coefficient that
    /// needs updating — after ruling 53 it relates two quantities that no
    /// longer have a relationship. Before ruling 53 the pin held everything
    /// from the log's base upward: a HISTORY quantity, growing with how far
    /// behind the archive was, for which a multiple of the `Db`'s own
    /// retention was at least dimensionally sensible. It now holds only what
    /// seals above this generation's snapshot frontier during the upload
    /// window: a RATE x DURATION quantity, unrelated to `retain_segments`,
    /// which bounds the `Db`'s checkpoint recycling and is not a party to the
    /// archive's upload window at all.
    ///
    /// The rule that replaces it:
    ///
    /// ```text
    /// pin_segments >= ceil(write_rate_bytes_per_sec * T_wait / segment_bytes)
    /// T_wait        = max(outage_tolerance, db_logical_bytes / upload_bytes_per_sec)
    /// ```
    ///
    /// Both right-hand inputs are DEPLOYMENT properties, not properties of
    /// charpente, and the dominant one is unmeasured: `docs/BENCH.md` carries
    /// no archive or object-store coverage at all, so no defensible constant
    /// can be quoted for it today (CLAUDE.md makes BENCH.md the only source
    /// of quotable performance numbers). 8 is therefore kept as-is rather
    /// than re-picked, because raising it would look like a re-derivation
    /// while being the same species of unfounded number as the one it
    /// replaced. Spec §14 open item 1 carries the analysis and what to
    /// measure.
    ///
    /// Getting it wrong is not a correctness failure in either direction, and
    /// that is why shipping a provisional constant is acceptable here while
    /// shipping an invalid derivation was not: past the bound the archive
    /// yields, never the primary (spec ruling 3). Too small costs wasted
    /// upload bandwidth and gap churn; too large costs held WAL on disk.
    ///
    /// Counted as sealed segments ending at or above `next_needed` — exactly
    /// what this archive's pin is keeping alive. Past it the archive yields
    /// (module docs). Size it for the LONGER of the two waits it covers: an
    /// object-store outage, and the time one generation's full snapshot
    /// takes to upload, during which the archive ships no segment at all and
    /// its pin holds every segment that seals meanwhile. (Not every segment
    /// on disk: the snapshot's own frontier is where its chain starts, so
    /// what sealed before it was taken is released rather than held.)
    ///
    /// The log also keeps the record that the next start compares with the
    /// receipt (`check_history`). That is one segment more. After a stop that
    /// can be repaired, or while the receipt can't be written, the log lets go of
    /// it once more than 2 × (`pin_segments` + 1) segments are sealed from it on.
    /// If the app seals that many between two steps of an archive that is behind,
    /// a crash right then can stop the next start.
    ///
    /// Must be at least 1; `open` asserts it. Zero would yield at the first
    /// un-archived segment and make every generation one segment long.
    pub pin_segments: usize,
    /// Bounds `Db::read_log`'s PAYLOAD accounting for one call while
    /// shipping a segment (`bytes += flen`, log.rs:349) — never a
    /// `SegmentRef`'s span (ruling 29), and not the buffer allocation:
    /// `step_reading`'s own re-framed `buf` carries an additional
    /// `HEADER_BYTES` (16) per frame on top of the payload, so one `step`
    /// can allocate somewhat more than this bound, never less. Default
    /// 8 MiB: at the 64 MiB production `WalConfig::segment_bytes` that's 8
    /// `step`s per segment, so no single `step` reads the whole 64 MiB —
    /// which matters once `step` becomes a kernel arm (Task 9), where a
    /// long step is a stalled kernel. Smaller means more steps per
    /// segment, never a shorter `SegmentRef`.
    pub read_budget_bytes: usize,
}

/// Where the generation's snapshot walk has got to. Holds the ONE
/// `Db::snapshot` view for the whole walk (spec §3: one MVCC snapshot,
/// paged reads) — every table is read at the same frontier, or the
/// generation would be a mixture of frontiers no `applied_seq` describes.
struct SnapshotWalk {
    /// The single MVCC view. Owned, not borrowed: `Archive::step` takes a
    /// fresh `&Db` each call, so a view that lived across calls could not
    /// borrow from any one of them (ruling 32's shape, one level down).
    snapshot: Snapshot,
    /// Read off `snapshot` itself, never `Db::last_applied` separately —
    /// they can already differ by the time the walk starts, and the
    /// manifest's frontier has to be the one the rows came from.
    applied_seq: u64,
    next_job_id: u64,
    /// Read off the same MVCC view as `next_job_id`, and shipped for the
    /// same reason: `Seeder::finish` takes it and restore cannot derive it
    /// from the rows (`SnapshotMeta::next_event_id`).
    next_event_id: u64,
    /// `frame_crc` of the record AT `applied_seq` — see
    /// `SnapshotMeta::frontier_crc` for why the chain cannot supply it.
    frontier_crc: u32,
    /// `Db::table_names()`, schema-sorted, including the platform-owned
    /// tables (jobs, events, schema versions) whose rows restore needs,
    /// paired with each table's own scopedness — `scan_raw_from`'s shape
    /// discriminator, and (once a table is scoped) the snapshot-batch
    /// object's own discriminator too.
    tables: Vec<(&'static str, bool)>,
    /// Index into `tables`; `== tables.len()` once every one is paged, at
    /// which point only `snapshot/meta` is left.
    table: usize,
    /// `scan_raw_from`'s cursor within `tables[table]`: `(scope, id)` of
    /// the last row exported, so a paged export SEEKS rather than
    /// full-scanning, and ids paged within one scope stay ascending across
    /// a scope boundary too.
    after: Option<(u64, u64)>,
    /// The checksum of each batch of `tables[table]` paged so far, so as many
    /// as the next one's index `n`.
    checksums: Vec<u32>,
    /// What the tables already walked were paged into, in walk order —
    /// becomes `SnapshotMeta::tables`.
    done: Vec<TableBatches>,
    /// The generation's checksum over every batch paged so far.
    checksum: u32,
}

/// What a generation's manifest repeats on every write: the frontier its one
/// snapshot was taken at, the job counter, and the table names.
///
/// Kept instead of the whole `SnapshotMeta` because the per-table BATCH
/// COUNTS are the reader's business — restore enumerates a generation's
/// objects from them. The writer needs only their sum, which is what its
/// chain is measured against (`Manifest::snapshot_objects`).
struct Frontier {
    applied_seq: u64,
    next_job_id: u64,
    tables: Vec<String>,
    /// How many objects this generation's snapshot is, its meta included.
    objects: u64,
    /// `Manifest::checksum`.
    checksum: u32,
    /// `frame_crc` of the newest record the generation holds: the snapshot's
    /// at first, then the last segment's.
    end_crc: u32,
}

/// The newest seq a manifest's generation holds.
fn end_of(m: &Manifest) -> u64 {
    m.segments.last().map_or(m.applied_seq, |s| s.end_seq)
}

/// The object set of a generation the manifest no longer names (spec §3,
/// Task 12.5) — what reclamation deletes, enumerated lazily.
///
/// **Where a value of this type can come from is the safety argument.** It
/// is built in exactly one place, `step_checking_owner`, out of the manifest
/// an EARLIER swap replaced (`Archive::superseded`): a document this
/// directory wrote, and one the manifest in the bucket has since been found
/// to be newer than. And it is acted on in exactly one place,
/// `step_uploading_manifest`'s landed arm.
///
/// **Lazily** because `SnapshotMeta::batches` is a `u64` read back out of the
/// bucket: materialising every key at once would make a generation's
/// reclamation cost O(objects) of memory, where the snapshot walk that WROTE
/// them is O(batch) by construction (spec §10). Enumerating one key per step
/// keeps both sides of the generation to the same ceiling.
struct Retired {
    /// The retired manifest, which names its own chain and its meta.
    m: Manifest,
    /// Off the retired generation's `snapshot/meta`, the only document that
    /// records how many objects each table was paged into — `Manifest`
    /// carries the table NAMES and no counts, so the batch keys cannot be
    /// named without it. Empty until that GET completes, and empty FOREVER
    /// if it fails — or if what comes back claims more batch objects than
    /// `RECLAIM_MAX_BATCH_OBJECTS` (fix round 1 / F2), which is routed to
    /// the same outcome deliberately: reclamation does not retry.
    tables: Vec<TableBatches>,
    /// Cursor into the chain.
    segment: usize,
    /// Cursor into `tables`, and into the current table's batches.
    table: usize,
    batch: u64,
    /// Whether `snapshot/meta` is still to be deleted. Only once `tables` has
    /// come out of it: while its batches stay, so does the one document that
    /// names them.
    meta: bool,
}

impl Retired {
    fn new(m: Manifest) -> Retired {
        Retired {
            m,
            tables: Vec::new(),
            segment: 0,
            table: 0,
            batch: 0,
            meta: false,
        }
    }

    /// The next key to delete, or `None` when the generation is drained.
    ///
    /// **Segments first**: they are one `WalConfig::segment_bytes` each
    /// against a snapshot batch's `SNAPSHOT_BATCH_ROWS` rows, so a drain cut
    /// short — by a gap, by a restart, by the process dying — has reclaimed
    /// the most bytes it could have. **The meta last**, after the batches it
    /// names: it is the only document that could re-enumerate them, so
    /// deleting it first would strand them behind a number nothing records.
    fn next_key(&mut self, prefix: &str) -> Option<String> {
        let generation = self.m.generation;
        if let Some(s) = self.m.segments.get(self.segment) {
            self.segment += 1;
            return Some(segment_key(prefix, generation, s.base_seq, s.checksum));
        }
        while let Some(t) = self.tables.get(self.table) {
            if self.batch < t.batches {
                let n = self.batch;
                self.batch += 1;
                let checksum = t.checksums.get(n as usize).copied();
                return Some(snapshot_batch_key(prefix, generation, &t.name, n, checksum));
            }
            self.table += 1;
            self.batch = 0;
        }
        if std::mem::take(&mut self.meta) {
            return Some(snapshot_meta_key(prefix, generation, self.m.checksum));
        }
        None
    }
}

/// The retention pin as `Db` sees it (module docs, ruling 49).
struct Pin {
    /// The lowest seq this archive still needs. Monotonic and never
    /// `u64::MAX` — `hold` asserts the first, `pin_floor`'s doc promises the
    /// second — in BOTH states, because the release is `holding`, not this.
    floor: u64,
    /// Whether the closure registered with `Db::add_retention_pin` reports
    /// `floor` at all. Clear means it reports `u64::MAX`, which `db.rs`
    /// documents as what "a pin that is not holding returns" and which is
    /// the identity element of `Db::retention_floor`'s min.
    holding: bool,
    /// The seq of the record the next start judges this log by, which the
    /// closure reports whether or not the archive holds `floor`. `None` until
    /// this start has judged the log, where there is no receipt, where the log
    /// hasn't got that record, and after a stop that no restart can end.
    judged_by: Option<u64>,
    /// The last one that the log was allowed to drop (`floor_over`).
    let_go: Option<u64>,
}

impl Pin {
    /// What the closure reports for a log whose segments begin at `bases`, and
    /// the record it has let go of now, if it has.
    ///
    /// The limit is here, and not in `Archive::step`, because a stopped archive
    /// takes no more steps. `most` is how many sealed segments the log keeps for
    /// `judged_by` alone (`kept_for_the_next_start`).
    fn floor_over(&mut self, bases: &[u64], most: usize) -> (u64, Option<u64>) {
        let floor = if self.holding { self.floor } else { u64::MAX };
        let Some(seq) = self.judged_by else {
            return (floor, None);
        };
        // A sealed segment ends where the next one begins.
        let ends = bases.iter().skip(1);
        if ends.filter(|&&end| end > seq && end <= floor).count() <= most {
            return (seq.min(floor), None);
        }
        self.judged_by = None;
        self.let_go = Some(seq);
        (floor, Some(seq))
    }
}

/// How many sealed segments the log keeps for the one record that the next
/// start compares, counted from the segment that holds it.
///
/// Counted from the record, because that and the segments are on disk: a count
/// that began with the process would begin again with every restart, and an app
/// that restarts often enough would keep its whole log. 2 × (`pin_segments` + 1),
/// because at a gap `pin_segments` + 1 lie above the record already.
fn kept_for_the_next_start(pin_segments: usize) -> usize {
    pin_segments.saturating_add(1).saturating_mul(2)
}

/// A manifest on its way into the bucket.
struct Swap {
    bytes: Vec<u8>,
    /// What the receipt will call `bytes`.
    next: Named,
    /// `Some` when this manifest is the one that commits the generation's
    /// opening snapshot. The archive records the snapshot as its own only
    /// when the PUT lands, because the manifest swap is the archive's commit
    /// point (spec §2) — not when the snapshot objects themselves landed.
    commits: Option<Frontier>,
    /// The manifest of the older generation this swap replaces, when it opens
    /// a new one. It becomes `Archive::superseded` when the PUT lands. Kept
    /// when the PUT fails: one that landed all the same is found in the bucket
    /// by the next look, which then has nothing older to name.
    supersedes: Option<Manifest>,
    /// TASK 12.5. What to delete once the PUT lands (`Archive::superseded`).
    retiring: Option<Retired>,
}

/// One transition of `Archive::step`'s state machine (module docs).
enum State {
    /// The archive's first act, and its first act again after a gap: GET
    /// `<prefix>/manifest` to learn what the bucket already holds, so this
    /// archive resumes that generation or opens a fresh one rather than
    /// blindly reusing 0 (ruling 43). After a gap it doubles as the contact
    /// probe: the next generation's snapshot walk must not open against a
    /// store that has not answered, or it would be taken at a frontier the
    /// log has moved past by the time it lands.
    Opening {
        started: bool,
    },
    /// Marking the generation a gap broke as `closed` (spec §2) before the
    /// fresh one is built. The manifest still names it until the fresh
    /// generation's snapshot lands, which can be a long time, and "stale"
    /// and "finished" are different facts to a restore.
    ClosingGeneration {
        bytes: Vec<u8>,
        started: bool,
    },
    Idle,
    /// Paging the generation's snapshot out, one batch object per step.
    Snapshotting {
        walk: SnapshotWalk,
    },
    UploadingSnapshotBatch {
        walk: SnapshotWalk,
        key: String,
        bytes: Vec<u8>,
        started: bool,
    },
    /// A snapshot was given up while the PUT of one of its batches was
    /// running (`yield_or_bound`). The PUT can't be, so its answer is waited
    /// for.
    GivenUp,
    /// The snapshot's LAST object. Its completion is what makes the
    /// generation's snapshot whole, and only then may the manifest name it.
    UploadingSnapshotMeta {
        meta: SnapshotMeta,
        /// `Frontier::checksum`.
        checksum: u32,
        bytes: Vec<u8>,
        started: bool,
    },
    Reading {
        base_seq: u64,
        /// The completeness TARGET for this span: a sealed segment's
        /// `layout_end`, or for a tail span the `last_applied` it was
        /// started at. Never itself recorded as `end_seq`; see module docs
        /// and ruling 29.
        layout_end: u64,
        /// Next seq to request from `Db::read_log_on`.
        next_seq: u64,
        /// Re-framed WAL bytes accumulated so far.
        buf: Vec<u8>,
    },
    UploadingSegment {
        /// Ends at the last seq ACTUALLY read and framed into `bytes` —
        /// ruling 29's whole point: this, never `layout_end`, is what gets
        /// recorded.
        span: SegmentRef,
        /// `frame_crc` of the record at `end_seq`.
        end_crc: u32,
        bytes: Vec<u8>,
        /// Whether `store.start` has been called for the current attempt;
        /// `false` means the next step must (re)issue `start` before it can
        /// `poll`.
        started: bool,
    },
    /// SPEC §4 rule 2: the ownership check standing in front of EVERY
    /// manifest swap this archive performs. The manifest is the layout's
    /// one mutable key (spec §2) and `ObjectStore` has no compare-and-swap,
    /// so reading it and refusing is the only way not to advance a manifest
    /// this node does not own. DETECTION, NOT PREVENTION — the window
    /// between this GET and the PUT that follows it is real, the same
    /// honest posture the promote path takes toward its bounded-loss
    /// window.
    CheckingOwner {
        swap: Swap,
        started: bool,
    },
    /// TERMINAL (`stop`). This archive found the prefix owned by another
    /// writer, a manifest it could not decode at all or one this directory
    /// didn't write, or a log that has lost what it archived: it does nothing
    /// further, having released the log on the way in — a stopped archive
    /// that went on holding the WAL would be the archive acquiring the power
    /// to halt the primary (spec §5).
    Stopped,
    /// Goes back to `CheckingOwner` if the PUT fails: by now the manifest may
    /// be another machine's.
    UploadingManifest {
        swap: Swap,
        started: bool,
    },
    /// TASK 12.5 / spec §3. The retired generation's `snapshot/meta` GET.
    /// One attempt, never a retry: it is the only document naming that
    /// generation's batch objects, and an archive that waited on it would
    /// have made reclamation a thing progress depends on. On failure the
    /// chain is still reclaimed and the batches are left — the same
    /// bucket-grows outcome as before Task 12.5, for that one generation.
    ReadingRetiredMeta {
        retired: Retired,
        started: bool,
    },
    /// TASK 12.5 / spec §3. One `ObjectOp::Delete` per step, drained until
    /// the retired generation is empty. A key whose delete fails is DROPPED,
    /// never retried: the archive must keep making progress when every
    /// delete fails forever.
    DeletingRetired {
        retired: Retired,
        /// The key of the DELETE in flight. `None` means the next step pops
        /// the next key — `Some` is this state's `started`.
        key: Option<String>,
    },
}

/// `frame_crc` of the record AT `frontier` — `SnapshotMeta::frontier_crc`,
/// and the fourth argument restore hands `Seeder::finish`.
///
/// The ladder is `repl/session.rs::begin_seeding`'s, verbatim and for the
/// same reason, because it is answering the identical question about the
/// identical value: normally the frame is retained and `read_log` returns
/// it (`Db::checkpoint`'s gc removes a segment only when the NEXT segment's
/// base is at or below `keep_from <= applied + 1`, so the segment holding
/// the current frontier is never its own checkpoint's victim); a node that
/// was itself seeded or restored and has committed nothing since holds no
/// frame at `frontier` at all, and chains through the frontier its builder
/// vouched. A node that can do neither cannot vouch a frontier, and the
/// refusal propagates by name rather than being papered over with a zero —
/// a generation whose `frontier_crc` was invented is a generation whose
/// restore would hand a replication peer a claim nothing backs.
///
/// `None` when the walk to it has used `max_walk` up: ask again, and it goes
/// on from there.
fn frontier_crc(
    db: &Db,
    frontier: u64,
    max_walk: u64,
    at: &mut Option<LogPosition>,
) -> io::Result<Option<u32>> {
    match db.read_log_on(frontier, frontier, 1, max_walk, at) {
        // Nothing for a frontier the `Db` HAS applied is a walk that isn't
        // there yet. Nothing for one it hasn't is unreachable in the tree as it stands
        // (`Wal::append` rotates lazily, so the frontier's record is always
        // in the tail segment, and `Wal::gc` never takes the tail), and it
        // is returned as an ERROR rather than asserted anyway. The reason is
        // narrow and specific to this call site: this runs on the archive
        // ARM, where `Kernel::step` absorbs every `Err`, and the one
        // `catch_unwind` in `crates/charpente/src` (`kernel/dispatch.rs`,
        // around a JOB handler's glue) does not cover this path — so a panic
        // here unwinds straight out of the kernel loop, on the one arm Task
        // 9 spent a commit proving only ever degrades. Its oracle,
        // `an_archive_io_failure_degrades_the_arm_and_never_the_kernel`,
        // injects an `io::Error` and structurally cannot catch a panic.
        // `begin_seeding` asserts the same invariant, correctly: it runs on
        // a path that may kill the session anyway.
        Ok(frames) => match frames.first() {
            Some((s, p)) => Ok(Some(frame_crc(*s, p))),
            None if db.last_applied().is_some_and(|last| frontier <= last) => Ok(None),
            None => Err(io::Error::other(format!(
                "archive: read_log({frontier}, 1) returned no frame without refusing, so this \
                 generation's snapshot cannot record the checksum of its own frontier — the \
                 log's base is {} and its end is {:?}. The archive stops rather than shipping \
                 a snapshot a restore could not vouch a frontier from",
                db.log_base(),
                db.last_applied()
            ))),
        },
        Err(e) if e.kind() == io::ErrorKind::InvalidData && frontier < db.log_base() => {
            match db.seed_frontier()? {
                Some((seed_seq, crc)) if seed_seq == frontier => Ok(Some(crc)),
                _ => Err(e),
            }
        }
        Err(e) => Err(e),
    }
}

/// The seq a generation's chain starts at, given the frontier `F` its one
/// snapshot was taken at. SPEC §2 — the chain CONTINUES the snapshot — and
/// spec §3, which is what makes a snapshot worth taking: it is what lets the
/// archive drop the segments below it (RULING 53).
///
/// `F + 1` is the first record the snapshot does not carry, but the chain
/// ships whole sealed segments verbatim (spec §3), so it starts at the BASE
/// of the segment `F + 1` falls in — the live tail's base when it falls
/// above every sealed segment, that being the base of the first segment that
/// can ever seal above this snapshot.
///
/// The head of the chain therefore still carries the records between its own
/// base and `F`, which the snapshot has too. That residue is bounded by one
/// segment and is structural rather than an oversight: a frontier is
/// wherever the `Db` had applied to, never a segment boundary, and §3 ships
/// segments verbatim rather than re-cut. It is also skippable by arithmetic
/// rather than by search, since `Manifest::applied_seq` is the seq a restore
/// replays from. What ruling 53 removes is the UNBOUNDED part: every segment
/// lying wholly below `F`, which is the whole log at a fresh generation.
fn chain_start(db: &Db, frontier: u64) -> io::Result<u64> {
    // `F + 1`, never `F`: `applied_seq` is INCLUSIVE, so a frontier landing
    // exactly on a `layout_end` belongs wholly to the snapshot and the chain
    // starts at the NEXT segment. Neither assert below catches getting this
    // wrong — both are written in terms of `target`, so both stay satisfied
    // by the shifted answer — and every other frontier in the test file
    // falls strictly inside a segment, where the two agree. The oracle is
    // `a_frontier_on_a_segment_boundary_starts_the_chain_at_the_segment_above_it`.
    let target = frontier.saturating_add(1);
    let sealed = db.sealed_segments()?;
    let start = match sealed.iter().find(|s| target <= s.layout_end) {
        Some(s) => s.base_seq,
        None => sealed
            .last()
            .map_or_else(|| db.log_base(), |s| s.layout_end + 1),
    };
    // Negative space (hard rule 4), and both directions of getting this
    // wrong have a name. ABOVE `target` is a HOLE: the records between the
    // snapshot and the chain would be in neither, which is the one thing
    // spec §2 says a generation never has. Reachable only if gc has taken a
    // segment at or below the frontier, which the retention pin exists to
    // prevent — so it is asserted, not handled.
    assert!(
        start <= target,
        "Archive: a generation's chain would start at {start}, above the first record its \
         snapshot does not carry ({target}) — those records would be in no part of the \
         generation; the log's base is {} and its sealed segments are {sealed:?}",
        db.log_base()
    );
    // BELOW the frontier's own segment is the OVERLAP ruling 53 removes: a
    // sealed segment at or above the chain's start that lies wholly below
    // the frontier holds nothing the snapshot does not already carry, so
    // shipping it uploads those records twice and holds WAL for them.
    assert!(
        sealed
            .iter()
            .all(|s| s.base_seq < start || s.layout_end >= target),
        "Archive: a generation's chain would start at {start} while a sealed segment at or \
         above it lies wholly below the snapshot's frontier {frontier} — the chain must \
         continue the snapshot, not repeat it (spec §2); sealed segments are {sealed:?}"
    );
    Ok(start)
}

/// The archive engine for one node (module docs). Borrows `Db`/`ObjectStore`
/// one `step` at a time rather than owning either (ruling 32): `ObjectStore`
/// is `Send` but not `Sync`-bound, and the sim fixture's store is not `Send`
/// at all, so nothing here can hold either behind an `Rc`/`Arc`.
pub struct Archive {
    cfg: ArchiveConfig,
    /// Shared with the closure `Db::add_retention_pin` holds — the ONLY
    /// channel back into `Db` this struct has (ruling 1/32: `open` takes
    /// `&mut Db` just long enough to register it).
    pin: Arc<Mutex<Pin>>,
    /// This archive's generation counter (spec §2), 0-based. Advances by
    /// exactly one per transition, and only through `roll_generation` or
    /// `State::Opening`'s adoption of what the bucket already holds.
    generation: u64,
    /// This generation's frontier, recorded only once the manifest naming
    /// its snapshot has landed. `None` means the generation has no snapshot
    /// yet, and while it is `None` the archive ships nothing at all: a
    /// manifest with no snapshot behind it names a frontier restore would
    /// reason from and no object backs (module docs). Every later manifest
    /// this archive writes repeats these values, since a generation carries
    /// exactly one snapshot.
    frontier: Option<Frontier>,
    /// The manifest's segment chain as this archive has built it so far,
    /// oldest first, contiguous (`Manifest::encode` asserts this — hard
    /// rule 4). Empty until the generation ships its first segment; a
    /// generation roll clears it while deliberately carrying `next_needed`.
    segments: Vec<SegmentRef>,
    /// The next seq this archive needs — the head of the chain it is still
    /// building, and the seq its pin holds at. Set to the generation's chain
    /// start (`chain_start`, ruling 53) when that generation's snapshot is
    /// taken, and advanced one span at a time from there as each manifest
    /// lands. A segment's base until a tail span has shipped, and any seq
    /// inside a segment after that.
    ///
    /// Held as a field rather than derived from `segments` because it
    /// SURVIVES a generation roll as the floor the next one starts from, and
    /// re-deriving it from an empty chain would move a caught-up floor
    /// backwards onto `db.log_base()` (M1').
    next_needed: u64,
    /// The BOUND's baseline while `State::Opening` has not yet told this
    /// archive what it actually needs (F-A, task-7-review.md). `next_needed`
    /// is `db.log_base()` at that point — a PROVISIONAL hold that keeps a
    /// resumable chain intact across the two steps the manifest GET takes,
    /// not a claim that everything above it is un-archived. Counting it as
    /// backlog made a restart over a FULLY ARCHIVED log declare a gap on its
    /// very first `step`, before it had read the bucket at all, and
    /// `resume_point`'s `gapped` refusal then defeated resume-or-open
    /// outright.
    ///
    /// The live tail's base at `open`, so a restart over a fully archived
    /// log counts zero segments behind. This bounds the BOUND and nothing
    /// else — it is NOT what is being retained. The pin's floor tracks
    /// `next_needed`, which stays `db.log_base()` until `adopt` runs, so a
    /// STALLED `Opening` goes on holding every segment already sealed at
    /// `open` as well (measured at 26 held against a bound of 8: R-1,
    /// task-7-rereview-r1.md). That hold is bounded, not unbounded — once
    /// `pin_segments` further segments seal past this baseline the gap fires
    /// and releases it — but while it lasts the quantity the bound measures
    /// is not the quantity spec §5 names. `None` once `adopt` has set a real
    /// cursor.
    opening_baseline: Option<u64>,
    state: State,
    /// Set by the `step_idle` arms that find no available work, cleared by
    /// every `step`. Backs `Archive::idle`.
    idle: bool,
    /// Backs `Archive::gapped` — see its doc for what it does and does not
    /// mean. Distinct from `Pin::holding`, which is also clear while the
    /// archive simply has no generation open and so nothing to hold.
    gapped: bool,
    /// How many sealed segments behind the archive was when it passed the
    /// bound with an operation in flight. The pin is released from then on,
    /// and the gap is declared, or not needed, once the store answers.
    overran: Option<usize>,
    /// `Archive::catch_up`'s permission, until it is spent on a tail span or
    /// an opening snapshot.
    catch_up: bool,
    /// What `gave_up_an_object` answers, for the last step only.
    gave_up_an_object: bool,
    /// Backs `Archive::archived_through`: the newest seq held by the
    /// generation the manifest names. Outlives a roll, because the manifest
    /// goes on naming the old generation until the new one's lands.
    archived: Option<u64>,
    /// The manifest of the generation before this one, whose objects are still
    /// in the bucket. They go once a later look has found this archive's own
    /// manifest. Forgotten when the process ends, and then they stay.
    superseded: Option<Manifest>,
    /// Where this log ended when the archive opened, before this process
    /// committed anything.
    opened_at: Option<u64>,
    /// What this data directory has put in the bucket. Empty until
    /// `check_history` has read it, which comes before anything else.
    receipt: Receipt,
    /// Its file, for the notice of a directory that has none.
    receipt_file: String,
    /// This log holds what the receipt says it archived (`check_history`).
    /// Asked once: a log isn't cut while it runs.
    history_checked: bool,
    /// Backs `Archive::manifest_missing`.
    missing: bool,
    /// Where this archive's last read of the log stopped, so that a tail
    /// span costs its own records and not a walk of the open segment.
    position: Option<LogPosition>,
}

/// F4. `Db::add_retention_pin` has no unregister, and the closure it holds
/// keeps its own `Arc` to the `Pin` — so without this a dropped `Archive`
/// would go on reporting the floor it last held, forever, with nothing left
/// alive that could ever advance it. `Wal::gc` could never pass that seq and
/// the WAL would grow until the disk filled: spec §5's hazard — a derived
/// artifact acquiring the power to halt the thing it derives from — arriving
/// with no outage at all.
///
/// Reachable since T9 rather than theoretical: the `Kernel` owns the
/// `Archive`, so dropping a `Kernel` drops one, including every test that
/// builds a kernel and lets it fall out of scope.
///
/// Releases the way `stop` does (RULING 49): clear `Pin::holding` and leave
/// `floor` untouched, so `set_floor`'s monotonic assert stays unreachable in
/// the one path whose whole job is releasing. The closure itself stays
/// registered and now reports `u64::MAX` — `Db::retention_floor`'s identity
/// element, which constrains nothing.
///
/// Writes the field directly rather than going through `pin_floor` /
/// `yield_pin`, and NEVER `expect`s the lock. `set_floor` holds the
/// `MutexGuard` across its monotonic assert, so if that assert ever fires the
/// mutex is left poisoned — and this destructor then runs during the unwind.
/// An `expect` here would be a panic inside a destructor during a panic,
/// which ABORTS: the process dies without unwinding, the assert's own
/// diagnosis is the last thing anyone sees, and a test run loses every other
/// test's result. An abort is a strictly worse outcome than the leak F4 fixed,
/// so the recovery is not defensive tidiness. Recovering the inner value is
/// also correct rather than merely safe: the poisoned state is a floor the
/// assert refused to move, which is exactly the floor that must stop being
/// reported.
impl Drop for Archive {
    fn drop(&mut self) {
        let mut pin = self.pin.lock().unwrap_or_else(|e| e.into_inner());
        pin.holding = false;
        pin.judged_by = None;
    }
}

/// Makes `db`'s directory the one that wrote `m`, for a test that plants a
/// bucket by hand. `restore` does the same as its last act.
#[doc(hidden)]
pub fn claim_for_tests(db: &Db, prefix: &str, m: &Manifest) -> io::Result<()> {
    receipt::claim(db, prefix, m)
}

impl Archive {
    /// Registers the retention pin on `db` (mirrors `Repl::open`,
    /// repl/mod.rs:254-257) and returns ready to `step`. Never reads the
    /// store — `step` is the only method that ever touches it (ruling 32),
    /// so `open` cannot fail on the store's account and never does.
    pub fn open(cfg: ArchiveConfig, db: &mut Db) -> io::Result<Archive> {
        assert!(
            cfg.pin_segments > 0,
            "ArchiveConfig::pin_segments is 0, which yields at the first un-archived segment and \
             makes every generation one segment long; set it to the number of WAL segments this \
             archive may hold above the checkpoint floor (spec §5)"
        );
        // Hold from the moment the pin is registered (M1). Starting at
        // `u64::MAX` left a window between `open` and the first pinning
        // `step` in which `Wal::gc` was free to delete the very segment
        // `next_base()` would later look for — after which `step_idle`'s
        // `find` never matches again and the archive ships nothing,
        // forever, reporting no error. It matters here for a second reason:
        // `State::Opening` may be about to RESUME the generation the bucket
        // names, and a gc that ran in the two steps that GET takes could
        // otherwise put a hole in the very chain being resumed.
        let pin = Arc::new(Mutex::new(Pin {
            floor: db.log_base(),
            holding: true,
            judged_by: None,
            let_go: None,
        }));
        let receipt_file = receipt::path(db.beside_the_store().1);
        let opening_tail = db
            .sealed_segments()?
            .last()
            .map_or_else(|| db.log_base(), |s| s.layout_end + 1);
        db.add_retention_pin_over(Box::new({
            let pin = Arc::clone(&pin);
            let most = kept_for_the_next_start(cfg.pin_segments);
            let (file, prefix) = (receipt_file.clone(), cfg.prefix.clone());
            // RULING 49: the release lives HERE, in what the closure
            // reports, and never in `floor`. `Db::retention_floor` is a min
            // and `db.rs` documents `u64::MAX` as "a pin that is not
            // holding" — its identity element.
            move |bases: &[u64]| {
                let (floor, let_go) = pin.lock().expect("uncontended").floor_over(bases, most);
                if let Some(seq) = let_go {
                    // Said here, because a stopped archive has no step to say it in.
                    eprintln!(
                        "charpente archive: Archive: the log no longer keeps seq {seq}, the \
                         record that the next start compares with the receipt \"{file}\". The log \
                         has kept it while it grew by more than {most} segments, because the \
                         archive has stopped or can't write that file. A restart from here stops \
                         the archive, and leaves the backup at prefix \"{prefix}\" as it is. Fix: \
                         if the file can't be written, check the data directory's disk: an \
                         archive that still runs then goes on by itself. Otherwise {NEW_PREFIX}."
                    );
                }
                floor
            }
        }));
        Ok(Archive {
            cfg,
            pin,
            generation: 0,
            frontier: None,
            segments: Vec::new(),
            next_needed: db.log_base(),
            opening_baseline: Some(opening_tail),
            state: State::Opening { started: false },
            idle: false,
            gapped: false,
            overran: None,
            catch_up: false,
            archived: None,
            superseded: None,
            opened_at: db.last_applied(),
            history_checked: false,
            receipt: Receipt::default(),
            receipt_file,
            missing: false,
            gave_up_an_object: false,
            position: None,
        })
    }

    /// Lets the archive ship what no sealed segment holds yet: one tail span
    /// (every applied record it still needs, as an ordinary `SegmentRef`),
    /// or a generation's opening snapshot before `snapshot_every` is
    /// reached. One permission buys one of the two, and is kept until it is
    /// spent, or until a new generation has replaced one.
    ///
    /// The kernel gives it, because how often is a question about time and
    /// this module names no clock. An archive that is never given it ships
    /// sealed segments only.
    pub fn catch_up(&mut self) {
        self.catch_up = true;
    }

    /// Whether a permission is still unspent, which is how the kernel
    /// measures its pace from when a span started.
    pub(crate) fn may_catch_up(&self) -> bool {
        self.catch_up
    }

    /// The generation that waits to be deleted. It goes with the next
    /// manifest, which the kernel therefore holds back for a while.
    pub(crate) fn superseded_generation(&self) -> Option<u64> {
        self.superseded.as_ref().map(|m| m.generation)
    }

    /// The newest seq a restore from this archive would bring back, as far
    /// as this process knows: `None` until it has read or written a
    /// manifest. It moves only when a manifest PUT is acknowledged, so the
    /// bucket may hold more, never less.
    pub fn archived_through(&self) -> Option<u64> {
        self.archived
    }

    pub(crate) fn prefix(&self) -> &str {
        &self.cfg.prefix
    }

    /// Whether the last step's error was an object of a retired generation
    /// that it has given up on. That is never retried, so nothing is gained
    /// by waiting after one.
    pub(crate) fn gave_up_an_object(&self) -> bool {
        self.gave_up_an_object
    }

    /// The retention floor this archive carries: the lowest seq it still
    /// needs, which once caught up is the base the next segment to seal
    /// will start at. **Never `u64::MAX`**, in either state — when the
    /// archive yields it clears `Pin::holding` and leaves this a real,
    /// monotonic seq (ruling 49). Use `Archive::idle` to ask whether there
    /// is work left and `Archive::gapped` to ask whether the pin is live;
    /// never read a sentinel out of this.
    ///
    /// A segment counts as "reflected" only once the manifest PUT naming it
    /// has itself succeeded — not merely once its own bytes landed — so
    /// retention never releases a segment the manifest doesn't yet
    /// acknowledge (spec §2: the manifest swap is the commit point).
    pub fn pin_floor(&self) -> u64 {
        self.pin.lock().expect("uncontended").floor
    }

    /// True when the last `step` found nothing it could do. Use it to stop
    /// stepping — that is the whole of its meaning, and it is why the
    /// terminal case below answers true rather than false.
    ///
    /// FIVE states answer true here, and this accessor does not distinguish
    /// them. `the_idle_doc_names_every_state_that_answers_true` is the
    /// tripwire on that count — it counts this list against the
    /// `self.idle = true` sites, so a sixth state cannot land without
    /// landing here too:
    ///
    /// - **Caught up** — nothing is sealed past what has been archived. The
    ///   records in the open segment may still be missing: they ship when
    ///   `catch_up` allows it. `archived_through` answers that question.
    /// - **Waiting** — the one sealed segment left is not yet fully applied.
    /// - **No generation open** — `frontier` is `None` and `open_snapshot`
    ///   declined: `snapshot_every` has not been reached and `catch_up` has
    ///   not been given, or the `Db` has applied nothing to snapshot.
    ///   **Sealed, un-archived segments can be
    ///   sitting behind this** — measured, two of them with an empty bucket
    ///   — so it is neither "caught up" nor "waiting", and nothing is wrong:
    ///   the archive opens the generation itself once the cadence arrives,
    ///   and holds nothing against `Wal::gc` meanwhile (ruling 46).
    /// - **Write-gated** — `db.verifying()`, so this node may upload nothing
    ///   at all (spec §4 rule 1). Transient: the archive resumes by itself
    ///   when the gate opens, since the guard is re-read every step. A test
    ///   loop keyed on `idle` therefore exits after ONE step against a gated
    ///   archive and proves nothing; step a fixed count instead.
    /// - **Stopped** — a permanent refusal (spec §4 rule 2, §7; `look`),
    ///   where it is true forever. A stopped archive genuinely has nothing
    ///   it can ever do, and answering false would tell every caller to go
    ///   on driving a terminal state.
    ///
    /// **Not a durability signal, and not a health signal.** It says the
    /// archive has no work it can do right now — never that everything
    /// reached the store, and never that anything is well. `gapped()` and
    /// `stopped()` are the two accessors that answer "is something wrong",
    /// and an arm that renders only `idle` presents a permanently dead
    /// archive as a healthy one. In FOUR of the five — waiting, no
    /// generation open, write-gated, stopped — there is un-archived data
    /// behind the `true`, so a caller that reads `idle` as "everything is
    /// shipped" is wrong far more often than it is right. `Waiting` belongs
    /// in that list BY CONSTRUCTION and was missed twice: `step_idle`
    /// reaches it only after finding a sealed segment at `next` and
    /// declining it because `layout_end > last_applied`, so a sealed,
    /// un-archived segment provably exists whenever it answers true. Only
    /// **caught up** has nothing behind the `true`.
    pub fn idle(&self) -> bool {
        self.idle
    }

    /// True while this archive is YIELDING after a gap (spec §2, ruling 3):
    /// its bounded pin released, its generation closed, and the records
    /// `Wal::gc` reclaims meanwhile absent from the archive. Cleared when
    /// the next generation's snapshot opens — the point at which the archive
    /// is building a continuous generation again and holds the log for it.
    ///
    /// It answers "is the archive yielding right now", which is what a
    /// kernel arm needs; it is not a historical flag. The operator-facing
    /// record that a gap HAPPENED is the notice `step` returns once, when it
    /// happens (hard rule 5).
    ///
    /// Not the same question as "is the pin live": an archive with no
    /// generation open holds nothing either, and that is not a gap.
    pub fn gapped(&self) -> bool {
        self.gapped
    }

    /// True while the bucket has no manifest and this directory knows it had
    /// one: a mount that went away, or a bucket somebody emptied. `Some` is
    /// what to tell the operator. The archive writes no manifest there, so it
    /// is behind from the first look, and it goes on by itself once the
    /// manifest is back.
    pub(crate) fn manifest_missing(&self) -> Option<String> {
        self.missing
            .then(|| self.missing_manifest_notice().to_string())
    }

    /// True once this archive has STOPPED PERMANENTLY (spec §4, §7): it
    /// found `<prefix>/manifest` naming a writer that is not this node, or
    /// could not decode it at all, or found one this directory didn't put
    /// there, or a log here that has lost what it archived, so it refused
    /// rather than interleaving its generations into, or deleting, a history
    /// that is not its own. The log keeps at most the one record for it that a
    /// restart compares, and it will do nothing further; only a restart
    /// re-reads the bucket.
    ///
    /// Distinct from `gapped()`, which is recoverable — the next successful
    /// contact opens a fresh generation. This one is not: two writers on one
    /// prefix is an operator-configuration fact, and nothing the archive can
    /// do about it.
    pub fn stopped(&self) -> bool {
        matches!(self.state, State::Stopped)
    }

    /// The next seq this archive needs.
    ///
    /// `next_needed` is floored at `db.log_base()` for as long as the
    /// archive holds nothing (`yield_or_bound`): **seq 0 is usually gone.**
    /// Any node restarted after its first checkpoint, and every seeded
    /// follower (`Seeder::finish` lays the first segment at `applied_seq +
    /// 1`), opens on a log whose base is far above 0. Answering 0 there made
    /// `step_idle` find no segment, pin the floor at 0 — which holds the
    /// ENTIRE log — and ship nothing, forever, while `Wal::gc` could never
    /// advance again (M1').
    fn next_base(&self, db: &Db) -> u64 {
        // Negative space (hard rule 4): while the archive HOLDS, the pin
        // covers everything from here up, so gc cannot have reclaimed it. If
        // it has, the chain this archive would build next has a HOLE in it,
        // and silently skipping to the log's new base would produce exactly
        // the manifest that claims a span it never shipped. Losing records
        // to gc is what a GAP is, and a gap yields the pin and re-derives
        // `next_needed` rather than reaching here.
        assert!(
            self.next_needed >= db.log_base(),
            "Archive: next needed seq {} is below the log's base {} — gc reclaimed a \
             segment this archive still needed, which its retention pin exists to prevent",
            self.next_needed,
            db.log_base()
        );
        self.next_needed
    }

    /// The pin only ever moves FORWARD. It is a retention floor, and both
    /// directions of getting it wrong have already been real bugs: moving it
    /// to `u64::MAX` releases everything and let gc delete the segment the
    /// archive was waiting for (M1), while moving it BACKWARDS re-holds
    /// segments already released and freezes gc for good (M1'). Neither was
    /// caught by a test; an assert catches both by construction.
    ///
    /// RULING 49: releasing therefore does NOT go through the floor. It
    /// clears `Pin::holding` (`yield_pin`) and leaves the floor exactly
    /// where it was, so both failure modes stay unreachable by construction
    /// in a task whose whole subject is releasing the pin.
    fn hold(&self, floor: u64) {
        self.set_floor(floor, true);
    }

    /// Yields: the same monotonic floor, no longer reported to `Db`.
    fn yield_pin(&self, floor: u64) {
        self.set_floor(floor, false);
    }

    fn set_floor(&self, floor: u64, holding: bool) {
        let mut pin = self.pin.lock().expect("uncontended");
        assert!(
            floor >= pin.floor,
            "Archive: retention pin moved backwards, {} -> {floor}; a floor may only advance",
            pin.floor
        );
        pin.floor = floor;
        pin.holding = holding;
    }

    fn holding(&self) -> bool {
        self.pin.lock().expect("uncontended").holding
    }

    /// One unit of work: start one upload, poll one in flight, or read one
    /// budget's worth of a sealed segment — never more than one IO
    /// operation per call (spec §4). Never blocks, never touches `Db`'s
    /// write path (`Db::read_log_on` and `Db::sealed_segments` are both
    /// read-only). An archive IO failure is returned here and nowhere
    /// else — it never reaches `Db`, so it can never poison it (spec §7).
    pub fn step(&mut self, db: &Db, store: &dyn ObjectStore) -> io::Result<()> {
        // Terminal, and checked before the `mem::replace` below could
        // replace it with `Idle`. A stopped archive holds nothing, writes
        // nothing, and says nothing further: its notice was raised once,
        // when it happened (the `gap_notice` precedent), and `stopped()` is
        // the standing answer.
        if matches!(self.state, State::Stopped) {
            self.idle = true;
            return Ok(());
        }
        // SPEC §4 rule 1 / DESIGN §5, "What a `Verifying` node may do as a
        // peer". A durably-`Primary` node whose witnesses have not answered
        // has not confirmed it owns this timeline, and an upload manufactures
        // a durable copy of it that OUTLIVES this node's own fail-stop —
        // exactly what the verifying-peer policy found `begin_seeding` doing,
        // and for the identical reason: the archive arm is read-only against
        // the `Db`, so the write gate would never see it unless it is asked.
        //
        // Re-read every step, never latched: the gate opening is what makes
        // this the legitimate primary, and the archive must resume there.
        //
        // Before `yield_or_bound`, deliberately. Gating is NOT a gap: the
        // bound measures how far behind the archive is on a timeline it is
        // shipping, and this one it may not ship at all — so a notice here
        // would be a false alarm naming a continuity break that did not
        // happen. Nothing accumulates behind the gate either, since a gated
        // node accepts no writes.
        if db.verifying() {
            // `idle` is the honest answer to "is there work this archive can
            // do right now" (its doc's words), which is what a kernel arm
            // needs to stop scheduling it. Every write-gate oracle in the
            // test file therefore steps a fixed count rather than to idle.
            self.idle = true;
            return Ok(());
        }
        self.idle = false;
        self.gave_up_an_object = false;
        // Before the bound, which may let go of the record this compares. The
        // bound still holds for a log that can't be read, which would
        // otherwise be kept for as long as that lasts.
        if !self.history_checked {
            return match self.check_history(db) {
                Err(e) if !self.stopped() => self.yield_or_bound(db).and(Err(e)),
                done => done,
            };
        }
        // Before the transition, never inside one: the bound is about how
        // far behind the archive IS, which grows while it is stuck retrying
        // an upload — and a stuck retry is exactly what an outage leaves it
        // doing, so a check that only ran from `Idle` would never run at all
        // in the case it exists for.
        let bound = self.yield_or_bound(db);
        // After a gap too, and in the same step: the log is let go of here, and the
        // next step may be a second away.
        match (bound, self.keep_comparable(db)) {
            (Ok(()), kept) => kept?,
            (bound, Ok(())) => bound?,
            (Err(gap), Err(e)) => {
                return Err(io::Error::new(gap.kind(), format!("{gap} Besides, {e}")));
            }
        }
        match std::mem::replace(&mut self.state, State::Idle) {
            State::Opening { started } => self.step_opening(db, store, started),
            State::ClosingGeneration { bytes, started } => {
                self.step_closing_generation(store, bytes, started)
            }
            State::Idle => self.step_idle(db),
            State::CheckingOwner { swap, started } => {
                self.step_checking_owner(db, store, swap, started)
            }
            State::Stopped => unreachable!(
                "State::Stopped is terminal and `step` returns above before this transition; \
                 nothing ever puts the archive back into it"
            ),
            State::Snapshotting { walk } => self.step_snapshotting(walk),
            State::GivenUp => match store.poll() {
                None => {
                    self.state = State::GivenUp;
                    Ok(())
                }
                Some(done) => done.map(drop),
            },
            State::UploadingSnapshotBatch {
                walk,
                key,
                bytes,
                started,
            } => self.step_uploading_snapshot_batch(store, walk, key, bytes, started),
            State::UploadingSnapshotMeta {
                meta,
                checksum,
                bytes,
                started,
            } => self.step_uploading_snapshot_meta(store, meta, checksum, bytes, started),
            State::Reading {
                base_seq,
                layout_end,
                next_seq,
                buf,
            } => self.step_reading(db, base_seq, layout_end, next_seq, buf),
            State::UploadingSegment {
                span,
                end_crc,
                bytes,
                started,
            } => self.step_uploading_segment(store, span, end_crc, bytes, started),
            State::UploadingManifest { swap, started } => {
                self.step_uploading_manifest(store, swap, started)
            }
            State::ReadingRetiredMeta { retired, started } => {
                let done = self.step_reading_retired_meta(store, retired, started);
                self.gave_up_an_object = done.is_err();
                done
            }
            State::DeletingRetired { retired, key } => {
                let done = self.step_deleting_retired(store, retired, key);
                self.gave_up_an_object = done.is_err();
                done
            }
        }
    }

    /// Goes on to put the manifest for the generation as it stands in the
    /// bucket: its frontier, and whatever segment chain has been built so
    /// far. Every manifest this archive writes goes through here, so the
    /// frontier can never diverge between the one written after the snapshot,
    /// which `commits` it, and the one written after each segment.
    fn swap_manifest(&mut self, commits: Option<Frontier>) {
        let frontier = commits.as_ref().or(self.frontier.as_ref()).expect(
            "Archive: a manifest for a generation with no snapshot — step_idle ships nothing \
             until the opening snapshot's manifest has itself landed, so the one built here can \
             never lack a frontier",
        );
        let m = Manifest {
            format: MANIFEST_FORMAT,
            generation: self.generation,
            writer: self.cfg.writer.clone(),
            applied_seq: frontier.applied_seq,
            next_job_id: frontier.next_job_id,
            tables: frontier.tables.clone(),
            segments: self.segments.clone(),
            closed: false,
            checksum: Some(frontier.checksum),
            snapshot_objects: frontier.objects,
        };
        self.state = State::CheckingOwner {
            swap: Swap {
                bytes: m.encode(),
                next: Named::of(&m, frontier.end_crc),
                commits,
                supersedes: None,
                retiring: None,
            },
            started: false,
        };
    }

    /// SPEC RULING 3 / §5. Runs before every transition (`step`).
    ///
    /// Two jobs, and they are one function because they are the same
    /// question asked in the two states: *does this archive hold the log,
    /// and may it?*
    fn yield_or_bound(&mut self, db: &Db) -> io::Result<()> {
        if let Some(behind) = self.overran {
            // The pin went while an operation was running. When it ends, the
            // log may still have everything from `next_needed`: hold it
            // again, and judge as if the pin had never gone.
            if self.op_in_flight() {
                return Ok(());
            }
            if db.log_base() > self.next_needed {
                return Err(self.gap(db, behind)?);
            }
            self.overran = None;
            self.hold(self.next_needed);
        }
        if !self.holding() {
            // Holding nothing — either no generation is open or a gap is
            // live. Track the log's base so the floor stays a real,
            // monotonic seq (never `u64::MAX`, ruling 49), so `next_base`'s
            // assert cannot fire on a cursor gc has passed, and so the
            // re-hold on the next contact is monotonic FOR FREE: gc only
            // ever advances the base.
            let base = db.log_base();
            if base > self.next_needed {
                self.next_needed = base;
                self.yield_pin(base);
            }
            return Ok(());
        }
        let sealed = db.sealed_segments()?;
        // F-A: `next_needed` is only a real cursor once `adopt` has read the
        // bucket; until then the bound measures against the tail at `open`.
        let from = self.opening_baseline.unwrap_or(self.next_needed);
        // By its END: after a tail span `from` sits inside a segment, and that
        // segment is held like any other.
        let behind = sealed.iter().filter(|s| s.layout_end >= from).count();
        if behind <= self.cfg.pin_segments {
            return Ok(());
        }
        // Never abandon a started operation: `ObjectStore::start` asserts
        // against a second one while the first is in flight (spec §1), and a
        // gap discards whatever the archive was doing. So the gap waits for
        // the store to answer. The LOG doesn't: a hung mount may never
        // answer, and a pin held for it fills the disk and stops the app.
        if self.op_in_flight() {
            self.yield_pin(self.pin_floor());
            self.overran = Some(behind);
            // Nor does the store file: a snapshot's walk holds a read
            // transaction, and while that is open every page the app frees
            // stays in use. So the walk goes too, and `Idle` starts another.
            if matches!(self.state, State::UploadingSnapshotBatch { .. }) {
                self.state = State::GivenUp;
            }
            return Ok(());
        }
        Err(self.gap(db, behind)?)
    }

    /// Keeps in the log the one record that the next start will judge it by
    /// (`check_history`). Runs before every transition (`step`) and as soon as
    /// the receipt names another one. The pin follows the receipt, and never
    /// goes ahead of it.
    ///
    /// While the archive holds nothing, the log goes on without it, and would
    /// be held at that record for as long as an outage lasts. So the receipt
    /// moves on as well, to the first record of the newest segment. This start
    /// has judged the log already, and a log isn't cut while it runs, so a log
    /// that has that record also had the one before.
    fn keep_comparable(&mut self, db: &Db) -> io::Result<()> {
        if !self.holding()
            && let Some((seq, _)) = self.receipt.judged_by()
            && let Some(tail) = db.sealed_segments()?.last().map(|s| s.layout_end + 1)
            && seq < tail
            && db.last_applied().is_some_and(|last| last >= tail)
            && let Some(crc) = frontier_crc(db, tail, self.max_walk(), &mut None)?
        {
            self.receipt.note_seen(db, tail, crc)?;
        }
        // Where the receipt names nothing, the file may: see `announce`.
        if let Some((seq, _)) = self.receipt.judged_by() {
            self.keep_record(db, seq);
        }
        Ok(())
    }

    /// Has the log keep its record at `seq` for the next start, instead of the
    /// one it kept. Nothing changes if it has no such record: a store that was
    /// built at `seq` answers for that one itself (`frontier_crc`), and one that
    /// is gone doesn't come back.
    fn keep_record(&self, db: &Db, seq: u64) {
        let mut pin = self.pin.lock().expect("uncontended");
        if seq >= db.log_base() && pin.let_go != Some(seq) {
            pin.judged_by = Some(seq);
        }
    }

    /// Announces in the receipt that `next` is about to replace `current`.
    ///
    /// `false` if the log has let go of the chain while the store was asked
    /// (`overran`). The receipt must not name a record that nothing can answer
    /// for, or the next start couldn't compare. So the archive looks at the
    /// bucket again and begins from there, and `yield_or_bound` finds the gap.
    fn announce(&mut self, db: &Db, current: Option<Named>, next: Named) -> io::Result<bool> {
        let gone = db.log_base() > next.end;
        if gone && db.seed_frontier()?.is_none_or(|(seq, _)| seq != next.end) {
            self.state = State::Opening { started: false };
            return Ok(false);
        }
        // The first receipt's record is kept from before it is written. If only
        // the sync fails, the file can name `next` and this process doesn't know.
        // Later ones don't need it: the record before is kept, and lies below.
        let first = self.pin.lock().expect("uncontended").judged_by.is_none();
        if first {
            self.keep_record(db, next.end);
        }
        self.receipt.swap(db, current, next)?;
        self.keep_comparable(db)?;
        Ok(true)
    }

    /// Gives up the generation being built, and every sealed segment held
    /// for it. Returns the notice that says so.
    fn gap(&mut self, db: &Db, behind: usize) -> io::Result<io::Error> {
        let sealed = db.sealed_segments()?;
        let notice = self.gap_notice(behind);
        // The gap FORFEITS every sealed segment this archive was holding —
        // that is what yielding means, and the fresh generation's own full
        // snapshot covers all of them, since its frontier can only be at or
        // above the last record in the last of them. Carrying `next_needed`
        // across a gap the way `roll_generation` carries it across a cadence
        // roll would take those segments straight back on the next hold, the
        // bound would be over on the very next step, and the archive would
        // churn generations without ever shipping anything (the notice once
        // per churn). The new chain therefore starts at the live tail's base.
        // F-B: what makes the forfeit safe is that the fresh generation's
        // own snapshot covers every segment given up — and it can only cover
        // what the Db has APPLIED. `SealedSegment::layout_end` may sit above
        // `Db::last_applied` (its own doc says so, and `step_idle`'s gate
        // waits for exactly that case), so the forfeit stops at the first
        // sealed segment that is not fully applied rather than at the tail
        // regardless. `resume_point` refuses the same condition on the read
        // side; this is the write side of it.
        let applied = db.last_applied();
        let unapplied = sealed
            .iter()
            .find(|s| applied.is_none_or(|l| s.layout_end > l));
        let forfeit_to = self.next_needed.max(unapplied.map_or_else(
            || sealed.last().map_or(db.log_base(), |s| s.layout_end + 1),
            |s| s.base_seq,
        ));
        // Negative space (hard rule 4): forfeiting past the applied frontier
        // would leave those records in NO generation at all — not in the
        // closed one, which never shipped them, and not in the fresh one,
        // whose snapshot cannot contain what was never applied.
        //
        // R-2: the `forfeit_to == self.next_needed` disjunct is also the
        // CHURN branch. It holds exactly when the first un-archived sealed
        // segment is itself unapplied, so the forfeit does not advance and
        // the bound is over again on the next step — the very churn the
        // paragraph above says the forfeit exists to prevent (measured: 750
        // notices, nothing shipped, over 3000 steps). Kept deliberately: an
        // unsafe forfeit is traded for a churn reachable only in a strictly
        // narrower corner of the same window, since `Engine::submit` applies
        // per batch and a partial apply poisons the engine, so the frontier
        // can lag by at most one batch and this needs it to lag by eight-plus
        // segments.
        assert!(
            forfeit_to == self.next_needed
                || applied.is_some_and(|l| l.saturating_add(1) >= forfeit_to),
            "Archive: the gap is forfeiting up to seq {forfeit_to} but the Db has applied only \
             {applied:?} — the fresh generation's snapshot cannot cover records that were never \
             applied, so they would end up in no archived generation at all"
        );
        self.next_needed = forfeit_to;
        self.yield_pin(self.next_needed);
        self.overran = None;
        self.gapped = true;
        self.roll_generation();
        self.state = State::Opening { started: false };
        Ok(notice)
    }

    /// True while an `ObjectStore` operation this archive started has not
    /// been polled to completion.
    pub(crate) fn op_in_flight(&self) -> bool {
        matches!(
            self.state,
            State::Opening { started: true }
                | State::CheckingOwner { started: true, .. }
                | State::ClosingGeneration { started: true, .. }
                | State::GivenUp
                | State::UploadingSnapshotBatch { started: true, .. }
                | State::UploadingSnapshotMeta { started: true, .. }
                | State::UploadingSegment { started: true, .. }
                | State::UploadingManifest { started: true, .. }
                | State::ReadingRetiredMeta { started: true, .. }
                | State::DeletingRetired { key: Some(_), .. }
        )
    }

    /// Latches this archive into `State::Stopped` and hands back the notice
    /// that put it there, so every caller reads `Err(self.stop(notice))`.
    ///
    /// The pin release is the part that is not optional. A stopped archive
    /// will never ship again, so every segment its pin holds is held
    /// FOREVER — the archive acquiring the power to stop the thing it
    /// derives from, which is exactly what spec §5's bound exists to
    /// prevent. RULING 49: the release is `Pin::holding`, never a
    /// `u64::MAX` written into the floor, so the floor stays the real,
    /// monotonic seq `pin_floor()`'s doc promises.
    ///
    /// The record that the next start compares stays pinned, because some stops
    /// end with a repair and a restart. That one has a limit of its own, which
    /// needs no more steps (`Pin::floor_over`).
    fn stop(&mut self, notice: io::Error) -> io::Error {
        let floor = self.pin_floor();
        self.yield_pin(floor);
        self.state = State::Stopped;
        self.idle = true;
        notice
    }

    /// True when this archive's CURRENT generation has objects in the
    /// bucket. Two of the three answers are on `self`: `frontier` is set
    /// when a snapshot's manifest swap LANDS, and `segments` holds the
    /// chain. The third cannot be — hence the argument.
    ///
    /// `snapshot_awaiting_swap` is the window between the opening snapshot's
    /// last object landing and the manifest swap that commits it: every
    /// object of that snapshot is in the bucket and `frontier` is still
    /// `None`, because `step_uploading_manifest` sets it only once the PUT
    /// lands (spec §2 — the swap is the commit point). It is not a race but
    /// EVERY generation's first swap, and a `&self` predicate cannot see it:
    /// `step`'s `mem::replace` leaves `self.state` as `Idle` for the whole
    /// of `step_checking_owner`, so the state machine's own record of it
    /// (`Swap::commits`) is not on `self` while the
    /// notice is being built. Passing it means a site that raises a refusal
    /// must ANSWER this question — a new one cannot inherit the wrong
    /// default, because omitting the argument is a compile error.
    ///
    /// The refusal notices below are raised from sites whose answer here is
    /// OPPOSITE, and each of them used to state one site's answer
    /// unconditionally — which made it false at the others. `step_opening`
    /// refuses before anything is uploaded (a fresh open and a post-gap
    /// re-open both reach it with no frontier and an empty chain, since
    /// `roll_generation` clears both); `step_checking_owner` refuses
    /// part-way through a generation that already has objects under it, at
    /// the first swap as much as at any later one.
    fn uploaded_this_generation(&self, snapshot_awaiting_swap: bool) -> bool {
        self.frontier.is_some() || !self.segments.is_empty() || snapshot_awaiting_swap
    }

    /// HARD RULE 5 / spec §7's row ("operator notice naming both identities,
    /// the generation, and the prefix"): the contract is archive ownership,
    /// the site is this prefix's manifest key, and the fix is a
    /// configuration change no amount of retrying reaches.
    ///
    /// What it says about the BUCKET is conditional on
    /// `uploaded_this_generation`, whose `snapshot_awaiting_swap` argument
    /// this one forwards. At `Opening` on a fresh open `self.generation` is 0,
    /// so an unconditional "objects under generation 0 are orphaned" names
    /// the generation the manifest points at — the LIVE one, intact — and
    /// tells the operator their good data is garbage. At the opening
    /// snapshot's swap the opposite sentence is the false one: "left nothing
    /// of its own under this prefix" is said over a complete snapshot that
    /// no manifest will ever name once this archive stops.
    fn foreign_writer_notice(
        &self,
        db: &Db,
        theirs: &str,
        their_generation: u64,
        snapshot_awaiting_swap: bool,
    ) -> io::Error {
        let left_behind = if self.uploaded_this_generation(snapshot_awaiting_swap) {
            format!(
                "Detection, not prevention: the objects this archive wrote under its own \
                 generation {} are orphaned in the bucket — no manifest names them now — and \
                 nothing in this design collects them.",
                self.generation
            )
        } else {
            format!(
                "Detection, not prevention: this archive refused before uploading anything, so it \
                 has left nothing of its own under this prefix; generation {their_generation}, \
                 which that manifest names, is the live one and is untouched."
            )
        };
        io::Error::other(format!(
            "Archive: the prefix \"{}\" is owned by another writer — its manifest (\"{}\") names \
             writer \"{theirs}\" at generation {their_generation}, while this archive is \"{}\" at \
             generation {}. Two nodes archiving to one prefix both write that single key, and a \
             generation interleaved into it leaves a bucket neither node can restore from (spec \
             §2, §4), so this archive stops rather than advancing a manifest it does not own. It \
             no longer holds the log for what it hasn't shipped, so Wal::gc proceeds, and the Db \
             is untouched. \
             {left_behind} Fix: if \"{theirs}\" has replaced this node, shut this one down. If \
             this is the same node under a new name, give it its old ArchiveConfig::writer. If \
             both are to run, {NEW_PREFIX}. {}Restart here is \
             the whole PROCESS: the archive is an arm of this Db, there is no in-process re-open, \
             and recovering a stopped archive therefore costs a database restart.",
            self.cfg.prefix,
            manifest_key(&self.cfg.prefix),
            self.cfg.writer,
            self.generation,
            self.repair_soon(db)
        ))
    }

    /// HARD RULE 5, F5 (task-6/7 carry-forward). A manifest that will not
    /// decode is an OWNERSHIP question with no answer: it is this archive's
    /// only evidence of who owns the prefix and which generation is live
    /// (spec §2, §4), so an archive that cannot read it cannot tell whether
    /// the objects under this prefix are its own, and opening a fresh
    /// generation over them is spec §4's interleave on no evidence at all.
    ///
    /// LATCHED, with no retry budget, and the retry it replaces was not
    /// free: it held the WAL at this archive's pin for as long as it lasted,
    /// which is forever (spec §5's hazard, reached without an outage). A
    /// re-fetch may well succeed — a CRC mismatch cannot distinguish a
    /// corrupt object from a corrupted read — so the notice says so and
    /// names the restart that re-reads the bucket. What it removes is
    /// retrying silently and forever, which is how an archive stops shipping
    /// without ever saying so.
    ///
    /// The decode failure is WRAPPED, never replaced: a CRC mismatch, a
    /// truncated object and a malformed body call for different operator
    /// actions and only the decoder can tell them apart.
    ///
    /// Like `foreign_writer_notice`, what it says about the bucket is
    /// conditional on `uploaded_this_generation`, whose
    /// `snapshot_awaiting_swap` argument this one forwards: it is raised
    /// from `step_opening`, where nothing has been uploaded, AND from
    /// `step_checking_owner`, where a snapshot — and at any swap past the
    /// first, part of a chain — is already sitting under the prefix.
    /// Telling that second operator "nothing was uploaded" is false.
    ///
    /// Neither this notice nor `foreign_writer_notice` offers to remove the
    /// manifest: a directory that has archived here before takes a missing
    /// one for a mount that went away, and waits for it.
    fn unreadable_manifest_notice(
        &self,
        db: &Db,
        source: &io::Error,
        snapshot_awaiting_swap: bool,
    ) -> io::Error {
        let left_behind = if self.uploaded_this_generation(snapshot_awaiting_swap) {
            format!(
                "the objects it has already written under generation {} stay in the bucket, named \
                 by no manifest it can read",
                self.generation
            )
        } else {
            "nothing was uploaded".to_string()
        };
        io::Error::other(format!(
            "Archive: refusing to archive to prefix \"{}\" — the manifest at \"{}\" could not be \
             read: {source}. That object is this archive's only evidence of who owns this prefix \
             and which generation is live (spec §2, §4), so an archive that cannot read it \
             cannot tell whether the objects here are its own or another writer's; opening a \
             fresh generation over them would be exactly the interleave spec §4 forbids, on no \
             evidence at all. This archive stops rather than guessing: {left_behind}, it \
             no longer holds the log for what it hasn't shipped, so Wal::gc proceeds, and the Db is \
             untouched. The refusal \
             does not lapse on its own — a re-fetch may well succeed, since a CRC mismatch \
             cannot distinguish a corrupt object from a corrupted read, but retrying it silently \
             and forever is how an archive stops shipping without ever saying so. Fix: re-fetch \
             or restore that manifest object and restart this node, or {NEW_PREFIX}. {}Restart here \
             is the whole PROCESS: the archive is an arm of this Db, there is no in-process \
             re-open, and recovering a stopped archive therefore costs a database restart.",
            self.cfg.prefix,
            manifest_key(&self.cfg.prefix),
            self.repair_soon(db)
        ))
    }

    /// For the stops that a repair and a restart end: how long they do. Nothing
    /// where the restart has nothing to compare anyway.
    fn repair_soon(&self, db: &Db) -> String {
        let judged_by = self.pin.lock().expect("uncontended").judged_by;
        let (Some(seq), Ok(sealed)) = (judged_by, db.sealed_segments()) else {
            return String::new();
        };
        let since = sealed.iter().filter(|s| s.layout_end >= seq).count();
        let left = kept_for_the_next_start(self.cfg.pin_segments).saturating_sub(since);
        if left == 0 {
            return "Putting the manifest or the old writer name back helps only if you restart at \
                    once: the next checkpoint may drop the record that a restart compares with the \
                    receipt, and after that only a new prefix helps. "
                .to_string();
        }
        format!(
            "Putting the manifest or the old writer name back helps only until the log has grown by \
             {} more segments. Until then it keeps the record that a restart compares with the \
             receipt, and after that only a new prefix helps. ",
            left
        )
    }

    /// HARD RULE 5, and this task's entire operator surface: a gap is the
    /// one failure here that silently costs continuity, so the text names
    /// the contract (the bound and its value), the site (the prefix and the
    /// generation), and BOTH fixes (spec §7).
    fn gap_notice(&self, behind: usize) -> io::Error {
        io::Error::other(format!(
            "Archive: gap at prefix \"{}\" — {behind} sealed WAL segments are un-archived, past \
             the configured bound of pin_segments = {}. The retention pin is released so \
             Wal::gc can proceed and the primary keeps accepting writes: on outage the archive \
             yields, never the primary (spec ruling 3). Generation {} is abandoned, and whatever \
             it had already written is orphaned in the bucket — nothing in this design collects \
             it. The next successful contact marks the generation the manifest names closed and \
             opens a fresh generation with a full snapshot; whatever the log reclaims meanwhile \
             is in no archived generation at all. Fix: raise \
             ArchiveConfig::pin_segments if the WAL can afford to hold more, or accept the new \
             generation and the gap it leaves.",
            self.cfg.prefix, self.cfg.pin_segments, self.generation
        ))
    }

    /// HARD RULE 5, and the second operator-facing notice this arm can
    /// raise: reclamation refused to enumerate a retired generation's
    /// snapshot because its `snapshot/meta` claims more batch objects than
    /// `RECLAIM_MAX_BATCH_OBJECTS`. Names the contract (the bound, and the
    /// claim that exceeded it), the site (the prefix, the generation, the
    /// key) and the fix. Raised once per roll that meets it, like the gap
    /// notice, and terminal in nothing: the archive advances.
    fn reclaim_bound_notice(&self, m: &Manifest, claimed: u64) -> io::Error {
        let generation = m.generation;
        io::Error::other(format!(
            "Archive: reclamation of generation {generation} at prefix \"{}\" left that \
             generation's snapshot alone — \"{}\" claims {claimed} batch objects, past the \
             bound of {RECLAIM_MAX_BATCH_OBJECTS} this archive will enumerate out of one \
             generation. Nothing is lost and nothing stops: the retired chain is still \
             reclaimed, the snapshot objects stay in the bucket, and that is the same outcome \
             as a retired meta whose GET fails (spec §7). Enumerating the claim instead would \
             be one bucket DELETE per kernel step with no terminating condition, holding this \
             archive's retention pin at the old floor for as long as it ran. Fix: a generation \
             this archive wrote cannot hold that many objects, so treat that meta as one this \
             archive did not write — confirm ArchiveConfig::writer is unique to this node and \
             that nothing else can write \"{}\" (spec §4) — then remove generation \
             {generation}'s leftover objects by hand if the bucket growth matters.",
            self.cfg.prefix,
            snapshot_meta_key(&self.cfg.prefix, generation, m.checksum),
            self.cfg.prefix
        ))
    }

    /// Closes this generation and opens the next. The ONE path behind both
    /// triggers that need it — a `snapshot_every` crossing and a gap —
    /// because they differ only in what provoked them and in whether the pin
    /// is yielded on the way. A generation carries exactly one snapshot, so
    /// a refresh cannot be a second snapshot in place: `<gen>/snapshot/**`
    /// is what the live manifest already points at.
    ///
    /// `next_needed` is deliberately CARRIED, as a FLOOR: re-deriving it from
    /// the now-empty chain would move a caught-up floor backwards onto
    /// `db.log_base()` and trip `hold`'s M1' assert. It is only a floor
    /// because the new generation's own snapshot moves it up to that
    /// snapshot's frontier segment (`chain_start`, ruling 53); whatever the
    /// old chain never shipped is in that snapshot, which is why skipping
    /// past it loses nothing.
    fn roll_generation(&mut self) {
        self.generation += 1;
        self.frontier = None;
        self.segments.clear();
    }

    /// True when this generation's chain has outgrown its snapshot
    /// (`CHAIN_OBJECTS_PAST_SNAPSHOT`).
    fn chain_full(&self) -> bool {
        self.frontier.as_ref().is_some_and(|f| {
            let bound = f.objects.saturating_add(CHAIN_OBJECTS_PAST_SNAPSHOT);
            self.segments.len() as u64 > bound.min(CHAIN_MAX_OBJECTS)
        })
    }

    /// True when this generation's snapshot is `snapshot_every` records old.
    ///
    /// RECORDS, not seqs (ruling 48): the frontier is the 0-based seq of the
    /// snapshot's last record, so the Nth record after it has seq
    /// `applied_seq + N`. Measuring from seq 0 instead would fire on the
    /// wrong multiple for every generation but the first.
    fn cadence_due(&self, db: &Db) -> bool {
        if self.cfg.snapshot_every == 0 {
            return false;
        }
        let Some(frontier) = &self.frontier else {
            return false;
        };
        db.last_applied()
            .is_some_and(|l| l >= frontier.applied_seq.saturating_add(self.cfg.snapshot_every))
    }

    /// RULING 43 / spec §4: reads `<prefix>/manifest` so this archive
    /// resumes the generation the bucket names or opens a fresh one, never
    /// blindly reuses 0.
    fn step_opening(
        &mut self,
        db: &Db,
        store: &dyn ObjectStore,
        mut started: bool,
    ) -> io::Result<()> {
        match self.look(db, store, &mut started, false) {
            Ok(Some(found)) => self.adopt(db, found),
            // `self.state` is the placeholder `Idle` on entry (`step`'s
            // `mem::replace`), and an archive that fell back to it would
            // snapshot without ever having read the bucket. If `look` has
            // moved it, the archive has stopped.
            other => {
                if matches!(self.state, State::Idle) {
                    self.state = State::Opening { started };
                }
                other.map(drop)
            }
        }
    }

    /// Reads the receipt, and compares the record it judges a log by with
    /// what this log holds at that seq, before anything is built on it. A log
    /// that was cut and ran on looks whole, and its archive would replace the
    /// only copy of what it lost.
    ///
    /// It comes before the first look at the bucket, because the bucket has
    /// no part in it and may not answer for days, while the log grows past
    /// the seq. The walk to it goes in bites, one a step. And it is a step
    /// and not a part of `open`, whose failure would keep the app from
    /// starting: a read that fails here is tried again.
    fn check_history(&mut self, db: &Db) -> io::Result<()> {
        self.state = State::Opening { started: false };
        self.receipt = match Receipt::load(db, &self.cfg.prefix)? {
            Ok(receipt) => receipt,
            Err(newer_release) => return Err(self.stop(newer_release)),
        };
        let Some((seq, expected)) = self.receipt.judged_by() else {
            self.history_checked = true;
            return Ok(());
        };
        // Where the log ended when the archive OPENED. By now it may have
        // been taken past `seq`, with other records.
        let lost = match self.opened_at {
            None => "this data directory was empty when the archive opened".to_string(),
            Some(at) if at < seq => {
                format!("this data directory's log ended at seq {at} when the archive opened")
            }
            Some(_) => match frontier_crc(db, seq, self.max_walk(), &mut self.position) {
                Ok(None) => return Ok(()),
                Ok(Some(crc)) if crc != expected => {
                    format!("this data directory's log holds a different record at seq {seq}")
                }
                // The pin learns of the record now, and not a step later,
                // when the bound may already have let go of the log.
                Ok(Some(_)) => {
                    self.history_checked = true;
                    return self.keep_comparable(db);
                }
                // The log has dropped it. With its archive on it never does
                // (`keep_comparable`), so it went on without. That is all
                // there is to see: a log that was only left alone and one
                // that lost its end first look the same from here on. The
                // receipt stays as it is, and says the same at every start.
                Err(e) if e.kind() == io::ErrorKind::InvalidData && seq < db.log_base() => {
                    let notice = self.history_refusal(format!(
                        "Archive: {}, but this log now starts at seq {}, so nothing shows any \
                         more that it is the same one. It went on without the archive until it \
                         had dropped that record, or it is another node's log.",
                        self.held_by_the_receipt(seq),
                        db.log_base()
                    ));
                    return Err(self.stop(notice));
                }
                Err(e) => return Err(e),
            },
        };
        self.receipt.disown(db)?;
        let notice = self.history_refusal(format!(
            "Archive: {}, but {lost}. The disk lost records, or an older log was put in this \
             directory, or it went on without its archive after one of those.",
            self.held_by_the_receipt(seq)
        ));
        Err(self.stop(notice))
    }

    fn held_by_the_receipt(&self, seq: u64) -> String {
        format!(
            "the receipt \"{}\" says that the log archived to prefix \"{}\" held seq {seq}",
            self.receipt_file, self.cfg.prefix
        )
    }

    /// SPEC §4 rule 2: reads the manifest, and answers with it only if this
    /// directory put it there. Everything this archive builds on, replaces or
    /// deletes comes out of one of these. DETECTION, NOT PREVENTION:
    /// `ObjectStore` has no compare-and-swap, so the window between this GET
    /// and the PUT that follows it is real.
    ///
    /// `None` while the GET runs, `Some(None)` where there is no manifest and
    /// never was one. An error to retry leaves `self.state` alone; a refusal
    /// or a missing manifest has set it.
    ///
    /// The writer is refused in its own words, but it doesn't say whose
    /// manifest this is: a second copy of this directory has the same one,
    /// and so does its replacement, and every node that was given this
    /// prefix. The likeliest of these is the disaster the archive exists for,
    /// a new machine started on an empty directory before anyone has
    /// restored. Only the receipt tells, so without one nothing here is this
    /// directory's.
    fn look(
        &mut self,
        db: &Db,
        store: &dyn ObjectStore,
        started: &mut bool,
        snapshot_awaiting_swap: bool,
    ) -> io::Result<Option<Option<(Manifest, Named)>>> {
        if !*started {
            let key = manifest_key(&self.cfg.prefix);
            store.start(ObjectOp::Get { key })?;
            *started = true;
            return Ok(None);
        }
        let Some(done) = store.poll() else {
            return Ok(None);
        };
        *started = false;
        let bytes = match done {
            Ok(ObjectDone::Get(bytes)) => bytes,
            Ok(other) => unreachable!(
                "a Get was started; only ObjectDone::Get or an error can complete it, got \
                 {other:?}"
            ),
            // A bucket this directory has never seen a manifest in is a new
            // one, and not a failure. One it has is gone, and nothing is
            // decided from that: the archive goes back to asking for it,
            // which also drops the span or snapshot it was about to name,
            // because that was uploaded to wherever the manifest is not.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !self.receipt.landed {
                    return Ok(Some(None));
                }
                self.missing = true;
                self.state = State::Opening { started: false };
                return Err(self.missing_manifest_notice());
            }
            Err(e) => return Err(e),
        };
        self.missing = false;
        let m = match Manifest::decode(&bytes) {
            Ok(m) => m,
            // A bucket from another release: its own named refusal, not the
            // "unreadable" one (that text tells the operator to re-fetch or
            // delete the manifest, which is wrong here).
            Err(e) if e.kind() == io::ErrorKind::Unsupported => return Err(self.stop(e)),
            // F5. Untrusted bytes that will not decode: refuse, do not retry.
            // See `unreadable_manifest_notice` for why this is terminal
            // rather than a bounded retry.
            Err(e) => {
                let notice = self.unreadable_manifest_notice(db, &e, snapshot_awaiting_swap);
                return Err(self.stop(notice));
            }
        };
        let notice = if m.writer != self.cfg.writer {
            self.foreign_writer_notice(db, &m.writer, m.generation, snapshot_awaiting_swap)
        } else if let Some(named) = self.receipt.find(&m) {
            return Ok(Some(Some((m, named))));
        } else {
            // A restart doesn't end this one, so the log keeps nothing for it.
            self.pin.lock().expect("uncontended").judged_by = None;
            self.not_ours_notice(&m, snapshot_awaiting_swap)
        };
        Err(self.stop(notice))
    }

    /// Starts or polls ONE PUT — the single IO operation a `step` is allowed
    /// (spec §4). `Ok(true)` means the object landed; `Ok(false)` means it was
    /// just started or is still in flight; `Err` means retry, with `started`
    /// left `false` so the caller re-issues `start` for the SAME key with the
    /// SAME bytes. Never a fresh key: that is what keeps a lost-ack retry from
    /// duplicating an object (spec §9.2), and it is a property of every upload
    /// arm rather than of any one of them, which is why it lives here. The
    /// two arms that PUT a manifest look at it again first.
    fn put(
        &self,
        store: &dyn ObjectStore,
        key: &str,
        bytes: &[u8],
        started: &mut bool,
    ) -> io::Result<bool> {
        let done = if *started {
            store.poll()
        } else {
            let (key, data) = (key.to_string(), bytes.to_vec());
            store.start(ObjectOp::Put { key, data }).err().map(Err)
        };
        *started = done.is_none();
        match done {
            None => Ok(false),
            Some(Ok(ObjectDone::Put)) => Ok(true),
            Some(Ok(other)) => unreachable!(
                "a Put was started; only ObjectDone::Put or an error can complete it, got \
                 {other:?}"
            ),
            Some(Err(e)) => Err(e),
        }
    }

    /// What every refusal over history ends with: what was not done, and the
    /// two ways on. Hard rule 5's fix, and both halves of it are needed: only
    /// the operator knows which of the two histories to keep.
    fn history_refusal(&self, contract: String) -> io::Error {
        io::Error::other(format!(
            "{contract} The archive has stopped and has left the bucket as it is: extending that \
             generation would splice two histories, and starting another would delete it. The \
             database goes on serving with NO backup. Fix: If another node has replaced this one, \
             shut this one down, and do not restore here: whichever of the two uploads next would \
             stop the other's backup. Otherwise, to go back to what the archive holds, stop this \
             process, run `<app> restore --from <bucket> --prefix {} --to <new directory>` and \
             start the app on that directory with the same prefix. To keep this directory's \
             records instead, as on the machine that replaced another, after a time without the \
             archive or after an upgrade from 0.8, {NEW_PREFIX}, which starts a new backup and \
             leaves the old one alone.",
            self.cfg.prefix
        ))
    }

    /// The manifest is well-formed, names this writer, and is not one this
    /// directory put there.
    fn not_ours_notice(&self, m: &Manifest, snapshot_awaiting_swap: bool) -> io::Error {
        let (prefix, writer) = (&self.cfg.prefix, &self.cfg.writer);
        let holds = format!(
            "the manifest at prefix \"{prefix}\" (generation {}, through seq {})",
            m.generation,
            end_of(m)
        );
        let mut contract = match self.receipt.newest() {
            None => format!(
                "Archive: {holds} is a backup that this data directory has no receipt for. This \
                 machine has not been restored yet, or the directory was moved without its \
                 receipt, the file \"{}\", or that is damaged or was given up at an earlier stop, \
                 or charpente 0.8 or older archived it last, or another node writes to this \
                 prefix as \"{writer}\".",
                self.receipt_file
            ),
            Some(_) => format!(
                "Archive: {holds} is not the one this data directory last wrote. Another node \
                 writes to this prefix as \"{writer}\", perhaps the one that replaced this \
                 machine, or this directory was rolled back to an older copy, or the newer half \
                 of its receipt is damaged, or an upload of its own that had failed arrived after \
                 all, or somebody put another manifest there. If this machine is the one that \
                 replaced another, the other still runs, or an upload of its arrived late: a \
                 restore from this prefix may now fail, or bring back that machine's records and \
                 not this one's."
            ),
        };
        if self.uploaded_this_generation(snapshot_awaiting_swap) {
            contract.push_str(&format!(
                " This archive had uploaded objects of its own generation {} by then. They \
                 replaced none of the other node's, no manifest names them now, and nothing in \
                 this design collects them.",
                self.generation
            ));
        }
        self.history_refusal(contract)
    }

    fn missing_manifest_notice(&self) -> io::Error {
        io::Error::other(format!(
            "Archive: the manifest \"{}\" is missing, and this data directory has archived to \
             prefix \"{}\" before. A mount that went away looks like this, so no new backup is \
             begun in its place. The archive looks for it every second and goes on by itself when \
             it is back. Fix: bring the mount or the bucket back. If the bucket was emptied on \
             purpose, {NEW_PREFIX}",
            manifest_key(&self.cfg.prefix),
            self.cfg.prefix
        ))
    }

    /// Decides, from what the bucket already holds, whether this archive
    /// extends that generation or opens a fresh one (ruling 43).
    fn adopt(&mut self, db: &Db, found: Option<(Manifest, Named)>) -> io::Result<()> {
        // The resume decision reads the segment layout (`chain_start`) and
        // so can fail. It is taken before anything below is mutated, and a
        // failure returns to `Opening` rather than to `Idle`: an archive
        // half-adopted here would snapshot without having finished reading
        // the bucket, which is the very thing ruling 43 put this state in
        // front of everything for.
        let resume = match &found {
            Some((m, _)) => match self.resume_point(db, m) {
                Ok(at) => at,
                Err(e) => {
                    self.state = State::Opening { started: false };
                    return Err(e);
                }
            },
            None => None,
        };
        self.state = State::Idle;
        // The bucket has answered: `next_needed` becomes a real cursor below
        // and the bound measures against it from here (F-A).
        self.opening_baseline = None;
        // What to hold is decided afresh below, from the log as it is now.
        self.overran = None;
        self.archived = found.as_ref().map(|(_, named)| named.end);
        let Some((m, named)) = found else {
            // Nothing in the bucket: generation 0 on a first open, and on a
            // gap whatever `roll_generation` already moved to — a gap spends
            // a generation whether or not the closed one ever wrote, so the
            // counter advances by exactly one either way (ruling 50).
            self.hold_or_yield_for_generation(db);
            return Ok(());
        };
        if let Some(resume_at) = resume {
            self.generation = m.generation;
            self.segments = m.segments;
            self.frontier = Some(Frontier {
                applied_seq: m.applied_seq,
                next_job_id: m.next_job_id,
                tables: m.tables,
                objects: m.snapshot_objects,
                checksum: m
                    .checksum
                    .expect("resume_point refuses a manifest without one"),
                end_crc: named.end_crc,
            });
            self.next_needed = resume_at;
            self.hold(resume_at);
            return Ok(());
        }
        // A fresh generation over an existing one. `max` rather than
        // `m.generation + 1` alone: after a gap this archive has ALREADY
        // rolled, and re-deriving from the manifest would either double the
        // increment or reuse a number whose objects are in the bucket. With
        // one writer both forms are the same +1, which is what ruling 50's
        // exactly-one assertion pins.
        self.generation = self.generation.max(m.generation + 1);
        self.segments.clear();
        self.frontier = None;
        self.hold_or_yield_for_generation(db);
        if m.closed {
            return Ok(());
        }
        // Spec §2: a gap CLOSES the generation it broke. The manifest still
        // names it until the fresh generation's snapshot lands, which can be
        // a long time, and "stale" and "finished" are different facts to a
        // restore. Only ever this directory's own generation (`look`). This
        // is also the one manifest swap that does NOT go through
        // `CheckingOwner`, and deliberately: its bytes come from a manifest
        // GET that completed in the immediately preceding step, so it is
        // already a checked swap and a second GET would only re-read what
        // `adopt` has just decided on. The receipt announces it like any
        // other.
        let closing = Manifest { closed: true, ..m };
        let next = Named::of(&closing, named.end_crc);
        if let Err(e) = self.receipt.swap(db, Some(named), next) {
            self.state = State::Opening { started: false };
            return Err(e);
        }
        self.state = State::ClosingGeneration {
            bytes: closing.encode(),
            started: false,
        };
        Ok(())
    }

    /// With no generation open the archive needs nothing from the log
    /// (module docs, ruling 46), so it yields rather than holding at a base
    /// whose records its future snapshot will cover anyway.
    fn hold_or_yield_for_generation(&mut self, db: &Db) {
        self.next_needed = self.next_needed.max(db.log_base());
        self.yield_pin(self.next_needed);
    }

    /// The seq a resumed generation continues its chain at, or `None` when
    /// this generation must not be extended. Every refusal below is a reason
    /// the extension would produce a chain that claims more than it covers.
    ///
    /// Somebody else's chain is no longer among them: `look` has refused to
    /// archive at all before this is ever called (spec §4 rule 2).
    fn resume_point(&self, db: &Db, m: &Manifest) -> io::Result<Option<u64>> {
        if self.gapped {
            // gc has taken records this generation never shipped: extending
            // it is exactly the hole spec §2 says a generation never has.
            return Ok(None);
        }
        if m.closed {
            return Ok(None);
        }
        // 0.8's generation: there is no checksum of its objects to carry on.
        if m.checksum.is_none() {
            return Ok(None);
        }
        // Negative space, checked rather than asserted because these bytes
        // crossed the network: a chain starting ABOVE its own snapshot's
        // frontier already fails to cover the records between them.
        if m.segments
            .first()
            .is_some_and(|s| s.base_seq > m.applied_seq.saturating_add(1))
        {
            return Ok(None);
        }
        let at = match m.segments.last() {
            Some(last) => match last.end_seq.checked_add(1) {
                Some(at) => at,
                None => return Ok(None),
            },
            // No chain yet: RULING 53 puts its start where this generation's
            // snapshot stops, never BELOW it — resuming at the log's base
            // re-introduces the overlap on every restart, for as long as the
            // generation lives. (It may still land ON the log's base, when
            // that is the base of the frontier's own segment; that is not
            // the overlap — see the module doc.) The refusal below is what makes the boundary
            // derivable at all: everything from `applied_seq + 1` up must
            // still be in the local log, so the segment holding it is intact
            // and at or above the base.
            None => {
                if db.log_base() > m.applied_seq.saturating_add(1) {
                    return Ok(None);
                }
                chain_start(db, m.applied_seq)?
            }
        };
        // And everything from there must still be in the local log, and held:
        // a snapshot that was on its way when the manifest went missing had
        // already released what lies below it.
        if db.log_base() > at || self.pin_floor() > at {
            return Ok(None);
        }
        Ok(Some(at))
    }

    fn step_closing_generation(
        &mut self,
        store: &dyn ObjectStore,
        bytes: Vec<u8>,
        mut started: bool,
    ) -> io::Result<()> {
        let key = manifest_key(&self.cfg.prefix);
        let done = self.put(store, &key, &bytes, &mut started);
        self.state = match done {
            Ok(true) => State::Idle,
            Ok(false) => State::ClosingGeneration { bytes, started },
            // The manifest may be another machine's by now. This one is
            // closed again if it isn't.
            Err(_) => State::Opening { started: false },
        };
        done.map(|_| ())
    }

    /// Whether the `Db` has applied anything, and the cadence admits a
    /// snapshot of it.
    fn snapshot_due(&self, db: &Db) -> bool {
        let Some(last_applied) = db.last_applied() else {
            return false;
        };
        // `snapshot_every` is a count of committed records (spec §3), and
        // `last_applied` is the highest applied SEQ — seqs are 0-based, so
        // the count is one MORE than the seq. Comparing the raw seq would
        // take every snapshot one record later than the configured cadence
        // says, which no test of the cadence's own unit would notice.
        let applied_records = last_applied.saturating_add(1);
        self.cfg.snapshot_every == 0 || applied_records >= self.cfg.snapshot_every || self.catch_up
    }

    /// Opens this generation's snapshot if the cadence admits one, and
    /// leaves the archive idle if it does not. Returns `true` when a walk
    /// was opened, and `None` when the log hasn't been read as far as the
    /// snapshot's frontier yet: call again.
    ///
    /// Two reasons to decline, and neither may become an `unwrap_or(0)`
    /// (Defect 4): the cadence has not been reached, or the `Db` has
    /// applied nothing at all, in which case there is no frontier to name
    /// and a manifest asserting `applied_seq: 0` would lie in exactly the
    /// way the CRC cannot catch.
    fn open_snapshot(&mut self, db: &Db) -> io::Result<Option<bool>> {
        let Some(last_applied) = db.last_applied() else {
            return Ok(Some(false));
        };
        if !self.snapshot_due(db) {
            return Ok(Some(false));
        }
        let snapshot = db.snapshot()?;
        // Read off the snapshot, not off `db`: this is the frontier the rows
        // below actually come from.
        let Some(applied_seq) = snapshot.applied_seq()? else {
            return Ok(Some(false));
        };
        let next_job_id = snapshot.next_job_id()?;
        let next_event_id = snapshot.next_event_id()?;
        let walk = self.max_walk();
        let Some(frontier_crc) = frontier_crc(db, applied_seq, walk, &mut self.position)? else {
            return Ok(None);
        };
        // RULING 53 / spec §2: the chain this generation is about to build
        // CONTINUES this snapshot rather than overlapping it. Sited here,
        // before the walk is committed to `self.state`, for two reasons: the
        // frontier is fixed by the MVCC view above, so every row below it
        // belongs to this generation whatever the WAL does next; and a `?`
        // on this line leaves the archive exactly where it was, with nothing
        // half-moved.
        //
        // Deliberately NOT deferred to the manifest swap that commits the
        // snapshot. The rows below the frontier come from the table store,
        // not the WAL, so a snapshot that never lands costs nothing it
        // released: the next generation simply snapshots at a later
        // frontier. Waiting would instead keep the whole log held for the
        // length of a full snapshot upload — which is exactly the startup
        // gap this task exists to remove.
        //
        // Never below `next_needed`: a tail span may have carried the last
        // generation past that segment's base, and the pin has released what
        // lies below. A cursor above `applied_seq + 1` would leave a hole
        // between this snapshot and its chain, so it is refused by name.
        let start = chain_start(db, applied_seq)?.max(self.next_needed);
        if start > applied_seq.saturating_add(1) {
            return Err(io::Error::other(format!(
                "Archive: the store's snapshot is at seq {applied_seq}, below seq {} that this \
                 archive has already shipped through, so a generation opened on it would miss \
                 the records between (the Db has applied {last_applied})",
                self.next_needed - 1
            )));
        }
        // An archive that is behind lets go of what it never shipped here, and
        // the record the log is judged by lies below that. So the receipt
        // moves on first (`keep_comparable`).
        let judged_by = self.receipt.judged_by();
        if judged_by.is_some_and(|(seq, _)| seq.saturating_add(1) < start) {
            self.receipt.note_seen(db, applied_seq, frontier_crc)?;
        }
        self.next_needed = start;
        self.catch_up = false;
        self.state = State::Snapshotting {
            walk: SnapshotWalk {
                snapshot,
                applied_seq,
                next_job_id,
                next_event_id,
                frontier_crc,
                tables: db
                    .table_names()
                    .into_iter()
                    .map(|name| Ok((name, db.table_scoped(name)?)))
                    .collect::<io::Result<Vec<_>>>()?,
                table: 0,
                after: None,
                checksums: Vec::new(),
                done: Vec::new(),
                checksum: 0,
            },
        };
        Ok(Some(true))
    }

    /// Pages one batch out of the walk's single MVCC view, or moves to the
    /// next table, or (every table walked) produces `snapshot/meta`.
    ///
    /// `scan_raw_from`, never `scan_raw`: peak memory is O(batch), not
    /// O(store) (spec §10). An empty read ends a table — the same close-out
    /// the migration executor uses — so a table with no rows contributes
    /// zero batch objects and still appears in the meta.
    fn step_snapshotting(&mut self, mut walk: SnapshotWalk) -> io::Result<()> {
        if walk.table == walk.tables.len() {
            let meta = SnapshotMeta {
                applied_seq: walk.applied_seq,
                next_job_id: walk.next_job_id,
                next_event_id: walk.next_event_id,
                frontier_crc: walk.frontier_crc,
                tables: walk.done,
            };
            // The walk (and with it the redb read transaction) is dropped
            // here: nothing below re-reads rows, and holding a read view
            // open across the uploads that follow would pin store versions
            // for no reason.
            let bytes = meta.encode();
            let checksum = checksum_object(walk.checksum, "snapshot meta", &bytes)?;
            self.state = State::UploadingSnapshotMeta {
                meta,
                checksum,
                bytes,
                started: false,
            };
            return Ok(());
        }
        let (table, table_scoped) = walk.tables[walk.table];
        let rows =
            match walk
                .snapshot
                .scan_raw_from(table, table_scoped, walk.after, SNAPSHOT_BATCH_ROWS)
            {
                Ok(rows) => rows,
                Err(e) => {
                    self.state = State::Snapshotting { walk };
                    return Err(e);
                }
            };
        if rows.is_empty() {
            let checksums = std::mem::take(&mut walk.checksums);
            walk.done.push(TableBatches {
                name: table.to_string(),
                batches: checksums.len() as u64,
                checksums,
            });
            walk.table += 1;
            walk.after = None;
            self.state = State::Snapshotting { walk };
            return Ok(());
        }
        let (last_scope, last_id, _) = *rows.last().expect("checked non-empty");
        // Negative space (hard rule 4): `scan_raw_from` returns rows strictly
        // above `after` in (scope, id) order, so the cursor advances on
        // every batch. If it ever did not, this walk would re-upload the
        // same batch under ever-increasing `n` forever and the meta would
        // claim objects that duplicate each other. Compared as the (scope,
        // id) pair, not the bare id: a bare-id comparison would falsely
        // fire the moment the walk crossed a scope boundary with a lower
        // id (tenant 2's id 0 after tenant 1's u64::MAX), which is exactly
        // the ordering `scan_raw_from`'s real
        // seek now guarantees never happens in (scope, id) terms.
        assert!(
            walk.after.is_none_or(|prev| (last_scope, last_id) > prev),
            "Archive: snapshot cursor for table {table} did not advance ({:?} -> ({last_scope}, \
             {last_id})); scan_raw_from returns only rows strictly above its cursor",
            walk.after
        );
        let bytes = encode_snapshot_batch(table_scoped, &rows);
        walk.checksum = checksum_object(walk.checksum, "snapshot batch", &bytes)?;
        let (n, checksum) = (walk.checksums.len() as u64, walk.checksum);
        let key = snapshot_batch_key(&self.cfg.prefix, self.generation, table, n, Some(checksum));
        walk.checksums.push(checksum);
        walk.after = Some((last_scope, last_id));
        self.state = State::UploadingSnapshotBatch {
            walk,
            key,
            bytes,
            started: false,
        };
        Ok(())
    }

    fn step_uploading_snapshot_batch(
        &mut self,
        store: &dyn ObjectStore,
        walk: SnapshotWalk,
        key: String,
        bytes: Vec<u8>,
        mut started: bool,
    ) -> io::Result<()> {
        let done = self.put(store, &key, &bytes, &mut started);
        self.state = match done {
            Ok(true) => State::Snapshotting { walk },
            _ => State::UploadingSnapshotBatch {
                walk,
                key,
                bytes,
                started,
            },
        };
        done.map(|_| ())
    }

    fn step_uploading_snapshot_meta(
        &mut self,
        store: &dyn ObjectStore,
        meta: SnapshotMeta,
        checksum: u32,
        bytes: Vec<u8>,
        mut started: bool,
    ) -> io::Result<()> {
        let key = snapshot_meta_key(&self.cfg.prefix, self.generation, Some(checksum));
        let done = self.put(store, &key, &bytes, &mut started);
        if let Ok(true) = done {
            // THE ORDERING (spec §2). Every object of this generation's
            // snapshot has landed — the batches first, this meta last — so
            // and only so may the manifest name it. Moving this transition
            // above any of those PUTs makes the manifest point at a
            // generation whose objects are not all there, which is the one
            // thing the layout has no defence against.
            let frontier = Frontier {
                applied_seq: meta.applied_seq,
                next_job_id: meta.next_job_id,
                tables: meta.tables.iter().map(|t| t.name.clone()).collect(),
                objects: meta
                    .tables
                    .iter()
                    .fold(1, |n, t| n.saturating_add(t.batches)),
                checksum,
                end_crc: meta.frontier_crc,
            };
            self.swap_manifest(Some(frontier));
            return Ok(());
        }
        self.state = State::UploadingSnapshotMeta {
            meta,
            checksum,
            bytes,
            started,
        };
        done.map(|_| ())
    }

    /// `self.state` is already the placeholder `Idle` on entry (`step`'s
    /// `mem::replace`) — safe to use `?` throughout: there is nothing
    /// resumable to lose on an early return, unlike every other arm below.
    fn step_idle(&mut self, db: &Db) -> io::Result<()> {
        // Once per directory: from here on, no manifest means a missing one.
        if self.archived.is_some() {
            self.receipt.note_landed(db)?;
        }
        // A `snapshot_every` crossing closes this generation and opens the
        // next — the same `roll_generation` a gap performs, on a different
        // trigger (module docs). Safe here and nowhere else: `Idle` is the
        // one state with nothing in flight and nothing half-written.
        if self.cadence_due(db) || self.chain_full() {
            self.roll_generation();
        }
        // The generation's snapshot comes before anything else it contains,
        // and no manifest is written until it has landed (module docs). A
        // segment shipped first would need a manifest to name it, and that
        // manifest would carry a frontier no snapshot backs.
        if self.frontier.is_none() {
            let Some(opened) = self.open_snapshot(db)? else {
                // Not idle: the walk goes on next step.
                return Ok(());
            };
            if opened {
                // From here the archive is building a chain continuing
                // from the frontier `open_snapshot` has just moved
                // `next_needed` to (ruling 53), and it needs the log again:
                // hold (M1), and the gap — if there was one — is closed by
                // the generation now opening.
                self.hold(self.next_needed);
                self.gapped = false;
                return Ok(());
            }
            // No generation to open: the cadence has not arrived, or the Db
            // has applied nothing. The chain has not started, so the archive
            // needs NOTHING from the log — holding here is ruling 46's
            // configuration-triggered WAL growth, against a store that may
            // be perfectly healthy.
            self.hold_or_yield_for_generation(db);
            self.idle = true;
            return Ok(());
        }
        let next = self.next_base(db);
        // CONTAINING `next`, not based at it: a tail span ends wherever the
        // `Db` had applied to, so the segment it ended in is picked up from
        // there once it seals.
        let sealed = db
            .sealed_segments()?
            .into_iter()
            .find(|s| s.base_seq <= next && next <= s.layout_end);
        let (from, to, tail) = match sealed {
            // Ruling 29's entry gate: the second, independent truncation
            // source (read_log caps up_to at last_applied) handled at its
            // source rather than discovered mid-read. Without this, picking
            // the segment anyway is still safe (step_reading below can never
            // produce a short SegmentRef either way — see its doc), but this
            // avoids the futile reads.
            Some(seg) if db.last_applied().is_none_or(|l| seg.layout_end > l) => {
                // Holding, NOT releasing (M1): this arm has just identified
                // the segment the archive needs; telling retention it holds
                // nothing would invite GC to delete it.
                self.hold(next);
                self.idle = true;
                return Ok(());
            }
            Some(seg) => (next, seg.layout_end, false),
            None => {
                // `next` is in the open segment. Until the chain has begun,
                // what that segment holds up to the frontier is in the
                // snapshot already, and a tail span skips it: it can be a
                // whole segment's worth, once per generation.
                let from = match &self.frontier {
                    Some(f) if self.segments.is_empty() => {
                        next.max(f.applied_seq.saturating_add(1))
                    }
                    _ => next,
                };
                match db.last_applied() {
                    Some(last) if self.catch_up && last >= from => (from, last, true),
                    // Caught up: hold at `next`, never release (M1). GC still
                    // reclaims every segment wholly archived and no more.
                    _ => {
                        self.hold(next);
                        self.idle = true;
                        return Ok(());
                    }
                }
            }
        };
        self.hold(next);
        if tail {
            self.catch_up = false;
        }
        self.state = State::Reading {
            base_seq: from,
            layout_end: to,
            next_seq: from,
            buf: Vec::new(),
        };
        Ok(())
    }

    /// How many bytes of log one step may walk to reach the record it wants.
    /// The same budget as for what it reads, with a floor, because a walk
    /// keeps nothing in memory and a tiny budget would never get there.
    fn max_walk(&self) -> u64 {
        const FLOOR: usize = 64 << 10;
        self.cfg.read_budget_bytes.max(FLOOR) as u64
    }

    /// Reads one `read_budget_bytes`-sized bite and re-frames it into
    /// `buf`. **Never past `layout_end`**, which the read is given as its
    /// bound: the budget counts BYTES, so a generous one would otherwise
    /// return the FOLLOWING segment's records too, and this `SegmentRef`'s
    /// object would grow past the segment that bounds what one upload holds
    /// in memory. It also makes ruling 29's guarantee airtight independent of
    /// budget sizing: `end_seq` can only ever be recorded as exactly
    /// `layout_end` or a smaller value reflecting a genuinely short read,
    /// never past the target. Reads go by seq, so a tail span whose segment
    /// seals under it reads on across the boundary.
    fn step_reading(
        &mut self,
        db: &Db,
        base_seq: u64,
        layout_end: u64,
        next_seq: u64,
        mut buf: Vec<u8>,
    ) -> io::Result<()> {
        let budget = self.cfg.read_budget_bytes;
        let walk = self.max_walk();
        let batch = match db.read_log_on(next_seq, layout_end, budget, walk, &mut self.position) {
            Ok(b) => b,
            Err(e) => {
                self.state = State::Reading {
                    base_seq,
                    layout_end,
                    next_seq,
                    buf,
                };
                return Err(e);
            }
        };
        if batch.is_empty() {
            // The last_applied cap truncated mid-read (ruling 29's second
            // truncation source): wait rather than upload a short segment. Or
            // the walk to `next_seq` isn't done, and goes on next step.
            self.state = State::Reading {
                base_seq,
                layout_end,
                next_seq,
                buf,
            };
            return Ok(());
        }
        let mut read_through = next_seq;
        let mut end_crc = 0;
        for (seq, payload) in batch {
            end_crc = frame_crc(seq, &payload);
            buf.extend_from_slice(&seq.to_le_bytes());
            buf.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            buf.extend_from_slice(&end_crc.to_le_bytes());
            buf.extend_from_slice(&payload);
            read_through = seq + 1;
        }
        if read_through > layout_end {
            let snapshot = self.frontier.as_ref().map(|f| f.checksum);
            let before = self.segments.last().map_or(snapshot, |s| s.checksum);
            let before = before.expect("a span follows a snapshot or a span of this archive's");
            self.state = State::UploadingSegment {
                span: SegmentRef {
                    base_seq,
                    end_seq: read_through - 1,
                    checksum: Some(checksum_segment(before, &buf)),
                },
                end_crc,
                bytes: buf,
                started: false,
            };
        } else {
            self.state = State::Reading {
                base_seq,
                layout_end,
                next_seq: read_through,
                buf,
            };
        }
        Ok(())
    }

    fn step_uploading_segment(
        &mut self,
        store: &dyn ObjectStore,
        span: SegmentRef,
        end_crc: u32,
        bytes: Vec<u8>,
        mut started: bool,
    ) -> io::Result<()> {
        let key = segment_key(
            &self.cfg.prefix,
            self.generation,
            span.base_seq,
            span.checksum,
        );
        // A failed start or poll STAYS and retries the SAME key with the
        // SAME bytes (ruling 29 / spec §9.2) — `put` leaves `started`
        // false for exactly that, so a lost ack never duplicates an object.
        let done = self.put(store, &key, &bytes, &mut started);
        if let Ok(true) = done {
            // The commit point is the MANIFEST swap (spec §2), never
            // this PUT alone. The SegmentRef joins the chain HERE so
            // the manifest bytes below can name it, but the PIN does
            // not advance past its base until that manifest PUT has
            // itself landed. The chain is never READ in the window
            // between the two — `next_base()` is called only from
            // `step_idle`, unreachable while UploadingManifest — so a
            // manifest that never lands cannot make the archive skip
            // the segment it names.
            self.segments.push(span);
            if let Some(frontier) = &mut self.frontier {
                frontier.end_crc = end_crc;
            }
            self.swap_manifest(None);
            return Ok(());
        }
        self.state = State::UploadingSegment {
            span,
            end_crc,
            bytes,
            started,
        };
        done.map(|_| ())
    }

    /// SPEC §4 rule 2. Swaps the manifest only over one this directory put
    /// there (`look`), and announces the swap in the receipt first.
    ///
    /// The comparison is with what the receipt names and no generation
    /// conjunct. Another node's manifest at a generation below this archive's
    /// is still another node's manifest, and `a_foreign_manifest_below_this_
    /// archives_generation_stops_it_too` is the oracle: a generation
    /// comparison answers "who is further along", which is not the question
    /// spec §8's invariant asks.
    fn step_checking_owner(
        &mut self,
        db: &Db,
        store: &dyn ObjectStore,
        mut swap: Swap,
        mut started: bool,
    ) -> io::Result<()> {
        // `commits.is_some()` is the evidence `&self` does not carry: this is
        // the swap committing the OPENING SNAPSHOT, so every one of its
        // objects is already in the bucket while `self.frontier` is still
        // `None`. A `commits: None` swap is a segment's, and `self.segments`
        // is non-empty by then.
        let opens = swap.commits.is_some();
        let looked = match self.look(db, store, &mut started, opens) {
            Ok(Some(found)) => {
                let current = found.as_ref().map(|(_, named)| *named);
                let announced = self.announce(db, current, swap.next);
                announced.map(|announced| announced.then_some(found))
            }
            other => other,
        };
        let found = match looked {
            Ok(Some(found)) => found,
            other => {
                // If `look` has moved it, there is nothing left to swap.
                if matches!(self.state, State::Idle) {
                    self.state = State::CheckingOwner { swap, started };
                }
                return other.map(drop);
            }
        };
        // TASK 12.5 / spec §3. The bucket still has this archive's manifest, so
        // another machine's that named the generation before hasn't landed on it
        // since: that generation can go once this PUT lands. This discharges
        // spec §8's ownership rule for the delete, too: the only keys
        // reclamation can ever name come out of a manifest this directory put
        // there.
        //
        // CHECKED rather than asserted, because these bytes crossed the
        // network. An operator can roll the manifest object back to the one
        // before, which this directory also wrote. That is the one it names
        // then, so nothing goes. Retiring NOTHING is the conservative answer:
        // the dangerous act is the DELETE, and the cost is one generation's
        // bucket space.
        if let Some((m, _)) = found {
            let older = self.superseded.take_if(|old| old.generation < m.generation);
            if let Some(old) = older {
                swap.retiring = Some(Retired::new(old));
            }
            if opens && m.generation < self.generation {
                swap.supersedes = Some(m);
            }
        }
        self.state = State::UploadingManifest {
            swap,
            started: false,
        };
        Ok(())
    }

    fn step_uploading_manifest(
        &mut self,
        store: &dyn ObjectStore,
        swap: Swap,
        mut started: bool,
    ) -> io::Result<()> {
        let key = manifest_key(&self.cfg.prefix);
        let done = self.put(store, &key, &swap.bytes, &mut started);
        if let Ok(true) = done {
            // The manifest swap landed: whatever this manifest names —
            // the generation's snapshot, a segment, or both — is now
            // durably reflected off-box, so the pin may release it. The
            // NEXT `Idle` step re-holds at the floor computed here (another
            // sealed segment may already be waiting, or none is).
            if let Some(frontier) = swap.commits {
                self.archived = Some(frontier.applied_seq);
                self.frontier = Some(frontier);
            }
            if let Some(last) = self.segments.last() {
                self.archived = Some(last.end_seq);
                self.next_needed = last.end_seq.checked_add(1).unwrap_or_else(|| {
                    panic!(
                        "Archive: the last shipped segment's end_seq is u64::MAX with more to \
                         ship after it — Manifest::encode would refuse this chain (hard rule 4); \
                         unreachable while this archive only ever appends contiguous SegmentRefs"
                    )
                });
            }
            if let Some(old) = swap.supersedes {
                self.superseded = Some(old);
                // Given while the snapshot went up. The next manifest deletes
                // `old`, so when that may come is asked again from here.
                self.catch_up = false;
            }
            // TASK 12.5 / spec §3. THE ORDERING, and it is structural: this
            // arm is the only place a `Retired` can be acted on.
            if let Some(retired) = swap.retiring {
                // REGRESSION GUARD (hard rule 4): `step_checking_owner` has
                // already CHECKED it against the decoded manifest, and
                // `self.generation` only ever rises between there and here. No
                // bucket bytes reach it. It goes red on a code change that
                // moved the construction or the transition.
                assert!(
                    retired.m.generation < self.generation,
                    "Archive: about to reclaim generation {} while this archive's own generation \
                     is {} — reclamation may only ever name a generation the manifest has \
                     stopped pointing at (spec §3)",
                    retired.m.generation,
                    self.generation
                );
                self.state = State::ReadingRetiredMeta {
                    retired,
                    started: false,
                };
                return Ok(());
            }
            self.state = State::Idle;
            return Ok(());
        }
        self.state = if done.is_err() {
            State::CheckingOwner {
                swap,
                started: false,
            }
        } else {
            State::UploadingManifest { swap, started }
        };
        done.map(|_| ())
    }

    /// TASK 12.5 / spec §3. Reads the retired generation's `snapshot/meta`,
    /// the only document that records how many objects each of its tables
    /// was paged into — `Manifest` carries the table NAMES and no counts, so
    /// without this the batch objects cannot be NAMED, and naming them any
    /// other way means asking the bucket what is there, which is the LIST
    /// sweep this design refuses outright.
    ///
    /// ONE attempt. A retry loop here would be a state that waits on
    /// reclamation, and reclamation is an optimisation: a generation whose
    /// meta will not come back has its chain reclaimed and its snapshot left,
    /// which is the pre-Task-12.5 outcome for that one generation and
    /// nothing worse.
    ///
    /// FIX ROUND 1 / F2: a meta that comes back and claims more batch
    /// objects than `RECLAIM_MAX_BATCH_OBJECTS` ends the same way, with a
    /// named notice. Routed to the existing outcome rather than a new one
    /// because it IS the existing outcome — the meta did not answer the
    /// question reclamation asked it.
    fn step_reading_retired_meta(
        &mut self,
        store: &dyn ObjectStore,
        mut retired: Retired,
        started: bool,
    ) -> io::Result<()> {
        if !started {
            let key = snapshot_meta_key(&self.cfg.prefix, retired.m.generation, retired.m.checksum);
            if let Err(e) = store.start(ObjectOp::Get { key }) {
                self.state = State::DeletingRetired { retired, key: None };
                return Err(e);
            }
            self.state = State::ReadingRetiredMeta {
                retired,
                started: true,
            };
            return Ok(());
        }
        match store.poll() {
            None => {
                self.state = State::ReadingRetiredMeta {
                    retired,
                    started: true,
                };
                Ok(())
            }
            Some(Ok(ObjectDone::Get(bytes))) => {
                let out = match SnapshotMeta::decode(&bytes, retired.m.format) {
                    // FIX ROUND 1 / F2. The one axis of the drain that
                    // nothing else bounds: `segments` came off a manifest
                    // whose own decoder refuses past `MANIFEST_MAX_BYTES`,
                    // and the meta key is one object, but these counts are
                    // `u64`s with the bucket's word for it. Refusing the
                    // whole claim rather than truncating it, so the outcome
                    // is one this design already has a row for: the chain is
                    // reclaimed and the snapshot objects are LEFT, exactly
                    // as when the meta's GET fails (spec §7).
                    Ok(meta) => {
                        let claimed = meta
                            .tables
                            .iter()
                            .fold(0u64, |n, t| n.saturating_add(t.batches));
                        if claimed > RECLAIM_MAX_BATCH_OBJECTS {
                            Err(self.reclaim_bound_notice(&retired.m, claimed))
                        } else {
                            retired.tables = meta.tables;
                            retired.meta = true;
                            Ok(())
                        }
                    }
                    Err(e) => Err(e),
                };
                self.state = State::DeletingRetired { retired, key: None };
                out
            }
            Some(Ok(other)) => unreachable!(
                "a Get was started; only ObjectDone::Get or an error can complete it, got \
                 {other:?}"
            ),
            Some(Err(e)) => {
                self.state = State::DeletingRetired { retired, key: None };
                Err(e)
            }
        }
    }

    /// TASK 12.5 / spec §3. One `ObjectOp::Delete` per step until the
    /// retired generation is drained.
    ///
    /// **A failed delete is dropped, never retried.** The `Err` still
    /// bubbles — it is the only signal that a bucket is not being reclaimed,
    /// and the kernel arm absorbs archive errors without touching the `Db`
    /// (spec §8) — but the key is gone from the plan either way, so a store
    /// that refuses every delete costs the archive one step per retired
    /// object and nothing else. Nothing here waits on a delete, and no state
    /// the archive can reach depends on one having succeeded.
    ///
    /// **What bounds the drain is the KEY SET** (fix round 1 / F2), not
    /// `yield_or_bound`: `Retired::segments` came off a manifest whose own
    /// decoder refuses past `MANIFEST_MAX_BYTES`, the meta key is one
    /// object, and the batch counts — the only `u64`s here the bucket gets
    /// to choose — are checked against `RECLAIM_MAX_BATCH_OBJECTS` in
    /// `step_reading_retired_meta`. `yield_or_bound` does run before this
    /// transition like any other, and it does gap a reclamation that leaves
    /// the archive `pin_segments` segments behind; but it measures SEALED
    /// SEGMENTS, so a drain against a quiescent `Db` never moves it. Only
    /// the key set makes reclamation terminate.
    fn step_deleting_retired(
        &mut self,
        store: &dyn ObjectStore,
        mut retired: Retired,
        key: Option<String>,
    ) -> io::Result<()> {
        let Some(key) = key else {
            let Some(next) = retired.next_key(&self.cfg.prefix) else {
                self.state = State::Idle;
                return Ok(());
            };
            // REGRESSION GUARD, not fault coverage (hard rule 4): every key
            // above is built by this module from `retired.m.generation`, and
            // `SnapshotMeta::decode` already refuses a table name that is
            // empty or holds a '/', so no bucket bytes can steer one out of
            // this prefix. It goes red on a code change that widened the key
            // set — the mutation that would delete the live generation.
            let under = format!("{}/{:020}/", self.cfg.prefix, retired.m.generation);
            assert!(
                next.starts_with(&under),
                "Archive: about to DELETE \"{next}\", which is not under \"{under}\" — \
                 reclamation deletes the retired generation's own objects and nothing else \
                 (spec §3)"
            );
            if let Err(e) = store.start(ObjectOp::Delete { key: next.clone() }) {
                self.state = State::DeletingRetired { retired, key: None };
                return Err(e);
            }
            self.state = State::DeletingRetired {
                retired,
                key: Some(next),
            };
            return Ok(());
        };
        match store.poll() {
            None => {
                self.state = State::DeletingRetired {
                    retired,
                    key: Some(key),
                };
                Ok(())
            }
            Some(Ok(ObjectDone::Delete)) => {
                self.state = State::DeletingRetired { retired, key: None };
                Ok(())
            }
            Some(Ok(other)) => unreachable!(
                "a Delete was started; only ObjectDone::Delete or an error can complete it, got \
                 {other:?}"
            ),
            Some(Err(e)) => {
                self.state = State::DeletingRetired { retired, key: None };
                Err(e)
            }
        }
    }
}
