//! Typed transactions over the log (DESIGN.md §2, PLAN.md M0 step 4): a
//! transaction is `fn(&mut Tx) -> Result<T, E>` — reads come from a snapshot
//! plus the transaction's own writes; effects buffer and serialize as ONE
//! log record; the store applies them only after the record is durable.
//! Serializable by construction: `transact` takes `&mut Db`, so two
//! transactions cannot exist at once.
//!
//! Record payload v0: `[n: u32 le]` then n tagged effects —
//! `0x00 [table][row]` put, `0x01 [table][id: u64 le]` delete,
//! `0x04 [table][id: u64 le][row]` migrate-put,
//! `0x05 [table][scope: u64 le][row]` scoped put,
//! `0x06 [table][scope: u64 le][id: u64 le]` scoped delete,
//! `0x07 [table][scope: u64 le][id: u64 le][row]` scoped migrate-put,
//! `0x08 [job][payload][key: Option<String>][shape: u64 le]` shaped enqueue,
//! `0x09 [event][payload][key: Option<String>][shape: u64 le]` shaped emit,
//! `0x0a [job][payload][key: Option<String>][shape: u64 le][scope: u64 le]`
//! scoped enqueue, for a `#[job(scoped_by = …)]` job (job-tenancy spec §6),
//! `0x0b [event][payload][key: Option<String>][shape: u64 le][scope: u64 le]`
//! scoped emit, an event emitted on a `ScopedTx` (tenancy-completion spec §6),
//! `0x0c [job][payload][key: Option<String>][shape: u64 le][okey: 16 bytes]`
//! outbound enqueue, and `0x0d` the same with `[scope: u64 le]` before `okey`,
//! for a job declared `outbound`, its idempotency key minted at staging
//! (outbound-effects spec §6) — strings and byte fields length-prefixed per
//! the `Codec` layout. `0x0e [flags: u8][job][payload][key: Option<String>]
//! [shape: u64 le][scope: u64 le if flags & 0x01][okey: 16 bytes if flags &
//! 0x02][due_at: u64 le nanos]` is a timed enqueue, a job carrying the wall
//! time it is due (0.5.0 spec §5 B); flags `0x01` = scoped and `0x02` =
//! outbound, any other bit refused by name. An enqueue with no due time is
//! still `0x08`/`0x0a`/`0x0c`/`0x0d`, byte for byte as 0.4.0 wrote it, so
//! a log that times nothing is unchanged; `0x0f` is the next free tag. `0x02`/`0x03` (the same
//! without the shape) still decode, with the shape unknown, and are never
//! written — `TxEffects` holds a bare shape, so a shapeless enqueue or emit
//! cannot be represented.
//! `0x05`/`0x06`/`0x07`, `0x0a`, `0x0b`, `0x0d` and `0x0e` (when its scoped
//! flag is set) are the ONLY tags that carry a scope. A table effect's is chosen by the table's own
//! `Row::Scope`, not by the scope value (tenant 0 is a legal tenant, so a
//! scoped table's records always use `0x05`/`0x06`/`0x07`, never
//! `0x00`/`0x01`/`0x04`, even at scope 0). A scoped enqueue is `0x0a`
//! rather than a widened `0x08` for the same reason, chosen by the job's own
//! `Job::Scope` through the enqueue family; a scoped emit is `0x0b` rather
//! than a widened `0x09`, chosen by the `ScopedTx` it was emitted on. The
//! same presence-not-value rule applies to both: an enqueue or emit carrying
//! `Some(0)` is `0x0a`, `0x0b` or `0x0d`. An emit's tenant is never folded
//! into its key, which stays the app's own filter.
//! A binary that does not know a tag refuses it by name (`decode_record`'s
//! unknown-tag error) rather than misreading a wider record. `0x07` is a
//! NEW tag rather than a widened `0x04`, the same choice `0x05`/`0x06` made
//! over `0x00`/`0x01` (tenant-scoping Task 6b): a follower on an older
//! binary must refuse an unrecognized tag by name, not misread a longer
//! record as a shorter one.
//! Table effects are the transaction's collapsed overlay in (table, scope,
//! id) order: intermediate overwrites inside a transaction are invisible to
//! every observer and are not logged. Enqueues and emits keep call order.
//! The enqueue key is the app's own identity for the job — carried, never
//! interpreted inside the deterministic boundary. An outbound job's
//! idempotency key is the minted `okey`, not this.

use std::any::TypeId;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::ops::Bound;

use crate::engine::{Engine, StateMachine, SubmitFailure};
use crate::event::EventRow;
use crate::intent::{COMMITTED_AT_INDEX, IntentRow};
use crate::io::{Disk, Entropy, File, WallTime};
use crate::job::JobRow;
use crate::log::{LogPosition, MAX_RECORD_BYTES, WalConfig, parse_segment_name, segment_name};
use crate::table::{
    Behind, Codec, INDEX_CHUNK, Id, IndexDef, ReadableBy, Rejection, Row, RowShape, Snapshot,
    Store, StoreRejected, UnscopedEvent, UnscopedJob, UnscopedRow, View, WHOLE, WritableRow,
    Writer, index_table,
};

// ---------------------------------------------------------------- config

#[derive(Clone, Debug)]
pub struct DbConfig {
    pub wal: WalConfig,
    /// The store's file name inside the `Disk` namespace.
    pub store_path: String,
    /// Segments `Db::checkpoint` always retains past the checkpoint floor,
    /// even when GC would otherwise delete more.
    pub retain_segments: usize,
    /// Auto-`checkpoint` after this many committed records; `0` disables the
    /// cadence (manual `Db::checkpoint` only).
    pub checkpoint_every: u64,
    /// How many of the most recent `EventRow`s `checkpoint`'s GC retains;
    /// `0` retains nothing beyond the current tail. Count-based rather than
    /// time-based: v0 has no transactional wall-time source (DESIGN §6).
    pub event_retention: u64,
    /// Rows per transaction while a table migrates (spec §3) — bounds one
    /// migration commit's WAL record size. At least 1: `migrate_schema`
    /// refuses 0 by name when a table is due to migrate.
    pub migration_batch_size: u64,
}

impl Default for DbConfig {
    fn default() -> DbConfig {
        DbConfig {
            wal: WalConfig::default(),
            store_path: "tables.redb".to_string(),
            retain_segments: 2,
            checkpoint_every: 4096,
            event_retention: 65_536,
            migration_batch_size: 1000,
        }
    }
}

// ---------------------------------------------------------------- traits

/// A queued unit of work (DESIGN.md §6). `tx.enqueue` records it atomically
/// with the transaction's state changes; dispatch lives in
/// `charpente::kernel`. v0: implemented by hand; `#[job]` derives it.
pub trait Job: Codec {
    const NAME: &'static str;
    /// The payload's structural fingerprint — `#[job]` computes it from the
    /// fields (the helper `#[table]` uses). A `#[job(scoped_by = Org)]` job's
    /// continues that fold over `Org`'s `Tenant::NAME` (`scoped_fingerprint`),
    /// so its tenant's identity is part of its shape. Recorded beside every
    /// enqueue. A Pending job is decoded only by a binary whose `FINGERPRINT` matches:
    /// a Pending job of a foreign shape is refused before dispatch can start
    /// (`Db::pending_job_shape_refusal`), an enqueue under another shape of a
    /// mounted name refuses its transaction (`Group::stage`), and dispatch
    /// asserts it. No default, unlike `Row::FINGERPRINT`: a hand-written impl
    /// must state one, or a hand-written job would opt out of the check
    /// silently.
    const FINGERPRINT: u64;
    /// The tenant scope type a `#[job(scoped_by = Org)]` job runs in, or
    /// `Unscoped` for a `#[job(global)]` one (job-tenancy spec §5). No
    /// default, for `FINGERPRINT`'s reason: a hand-written impl states it,
    /// or it would slip past the enqueue family's bounds unseen. `'static`
    /// because `push_enqueue` compares it by `TypeId`.
    type Scope: 'static;
    const RETRY: crate::job::RetryPolicy = crate::job::RetryPolicy::DEFAULT;
    /// `#[job(…, outbound = "<host>")]` (outbound-effects spec §5): its
    /// enqueue mints an idempotency key from the staging node's `Entropy` and
    /// records tag `0x0c`/`0x0d`, and dispatch runs `call`/`settle` rather
    /// than `run`. `#[job]` folds it into `FINGERPRINT` (`outbound_fingerprint`).
    const OUTBOUND: bool = false;
}

/// A realtime event (DESIGN.md §6). Emits materialize into `charpente.events`
/// at apply, the same way enqueues materialize `JobRow` — subscribers read
/// through the ranged scan (`View::scan_from`), not the log directly.
/// `#[event(global)]` and `#[event(scoped_by = Org)]` derive it; a hand-written
/// impl states all three items below.
pub trait Event: Codec {
    const NAME: &'static str;
    /// The payload's structural fingerprint, as for `Job::FINGERPRINT`:
    /// recorded beside every emit. Delivery decodes a stored event only
    /// under the shape it was written with (payload-shapes spec §3). For a
    /// `#[event(scoped_by = Org)]` event it also covers the tenant's
    /// `Tenant::NAME` (`scoped_fingerprint`), so a change of tenancy is a
    /// change of shape.
    const FINGERPRINT: u64;
    /// The payload's own field fold, before any tenant is mixed in. For a
    /// `#[event(global)]` event it is `FINGERPRINT` itself, which is the
    /// default, so a global hand-written impl states only `FINGERPRINT`. For a
    /// `#[event(scoped_by = Org)]` event, `FINGERPRINT` is
    /// `scoped_fingerprint(PAYLOAD_FINGERPRINT, <Org as Tenant>::NAME)`.
    /// Every typed emit and subscribe site checks that equation at build
    /// time, against the tenant its own bound names
    /// (`refuse_scoped_event_shape`, `refuse_global_event_shape`). So a
    /// hand-written impl cannot carry another tenant type's `FINGERPRINT` into
    /// its own tenant's feed, which the declared bound alone would let it do,
    /// except by a `PAYLOAD_FINGERPRINT` computed so that its mix collides
    /// (FNV-1a is not a cryptographic hash): a bypass built on purpose in app
    /// code, which no type check refuses. A hand-written scoped impl states
    /// both constants; left at its default, this one fails the check.
    const PAYLOAD_FINGERPRINT: u64 = Self::FINGERPRINT;
    /// The tenant scope type a `#[event(scoped_by = Org)]` event belongs to,
    /// or `Unscoped` for a `#[event(global)]` one (tenancy-completion spec
    /// §6). No default, for `Job::Scope`'s reason: a hand-written impl states
    /// it, or it would slip past the emit and subscribe bounds unseen.
    /// `'static` because `push_emit` compares it by `TypeId`.
    type Scope: 'static;
}

/// Why a transaction did not return `Ok`: the application's own rejection,
/// or a platform IO failure. The distinction is load-bearing — `App` means
/// nothing was written; `Io` after the WAL sync means the record is durable
/// but unacknowledged and will resurface on recovery. An `Io` carrying one of
/// `Group::stage`'s two refusals, a `JobShapeRefusal` or a
/// `TableWriteRefusal` (each type's own `of`), is the exception, not a
/// platform failure at all: `Group::stage` refused, before anything was
/// written, an enqueue of a mounted job name under another shape or the other
/// tenancy, or a write the `Schema` disagrees with about its table (not
/// registered, or registered under another scope shape or `Row` type), and a
/// retry cannot succeed. `Group::stage` also checks the write gate directly, but
/// that surfaces as `NotPrimary`/`Verifying` below, never as a `Refusal`.
/// The only ordinary `Refusal` an `Io` here can carry is
/// `resolve_effect_scope`'s or `check_replay_version`'s — a replicated
/// record decoded under a mismatched or unscoped shape — raised by apply,
/// after the WAL sync, same as any other `Io`. Every OTHER `Refusal` (a
/// table-gate barrier, a witness conflict, a strict-witness deadline) never
/// reaches `TxError` at all: those come from `Db::open`/`migrate_schema` and
/// `Repl::step`, all outside any transaction. `Refusal::of` finds `Refusal`
/// and both wrappers; each wrapper's `of` finds only itself.
#[derive(Debug)]
pub enum TxError<E> {
    App(E),
    Io(io::Error),
    /// The follower rejection (DESIGN §5): this node has been marked a
    /// read-only follower (`Db::forbid_writes`) and the transaction had at
    /// least one effect to write — nothing was attempted. `primary` names
    /// where to send it instead. Reads and effect-free transactions never
    /// see this; the gate only looks at `f`'s buffered effects.
    NotPrimary {
        primary: String,
    },
    /// The witness-verification rejection (M2 sub-project 0b, dual-primary
    /// gap): this node was a durable primary before restarting and has not
    /// yet confirmed that none of the followers it shipped to (its
    /// "witnesses") were promoted in its absence (`Db::verify_writes`).
    /// Unlike `NotPrimary`, this node does not know whether a primary exists
    /// elsewhere — it may still be the legitimate one — so there is nothing
    /// honest to name as "the" primary. `unreached` is the witness set this
    /// node is verifying, captured when the gate closed: the replication
    /// caller sets it once and never rewrites it, so it does NOT shrink as
    /// individual witnesses answer (`Repl::resolve_witness_gate` carries the
    /// reason a per-tick re-gate would be unsafe). The gate resolves
    /// automatically (to `Allowed` or a demotion) once every witness has
    /// answered. Reads and effect-free transactions never see this, same as
    /// `NotPrimary`.
    Verifying {
        unreached: Vec<String>,
    },
}

/// What "restore this node from a replica or backup" asks of a replicated
/// node, carried by every text that prescribes that restore (DESIGN §5's
/// re-seed rule). Restoring a follower, or a primary a follower has replaced,
/// from a replica is a re-seed, and a re-seed clears the data dir, which holds
/// the durable role file that outranks config and the witness set. A cleared
/// node started with a primary config is a second writable primary that no
/// witness gate sees, so the restore names the config step in the same text
/// (S5 re-review 3, R3-M1). `repl::role::reseed_steps` is the replication
/// layer's copy, naming the primary it knows.
pub(crate) const RESTORE_IS_A_RESEED: &str = "For a follower, or a primary once a follower \
     is promoted in its place, that is a re-seed: stop the node, delete its data dir, and \
     restart it configured as a follower of the current primary so it snapshot-seeds from it, \
     never with a primary config: the durable role file that outranks config is deleted with \
     the data dir, so a cleared node started as a primary comes up as a second writable primary";

/// A named refusal: the platform declining to proceed on state it will not
/// guess about — a Pending job of a foreign shape
/// (`Db::pending_job_shape_refusal`), an enqueue of a mounted job name under
/// another shape or a write the `Schema` disagrees with about its table
/// (`Group::stage`, as `TxError::Io`), a table-gate barrier, a row that
/// doesn't decode where an index is built from it (`Db::build_indexes`), a
/// witness conflict, a strict-witness deadline, a replicated record decoded
/// under a mismatched or unscoped shape (`resolve_effect_scope`,
/// `check_replay_version`), the primary's refusal of a diverged or
/// unrecognized follower, or a switchover hand-off with nowhere to land.
/// Carried as an `io::Error`'s inner error — `io::Error::other` at most call
/// sites, `io::Error::new(io::ErrorKind::InvalidData, ..)` where the site
/// already has a more specific kind to keep — so every `io::Result` path is
/// untouched, and read back with `Refusal::of`. The distinction it exists to
/// carry (DESIGN §7, payload-shapes spec §5): a platform IO failure MAY clear
/// on a restart; a refusal never does on its own — its own text names what
/// has to change first — so whoever reports the error must tell the two
/// apart rather than treat every `io::Result::Err` as transient.
pub struct Refusal(pub String);

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The bare text's own `Debug`, so an `io::Error` carrying a refusal prints
/// under `main`'s `Error: …` exactly as one carrying the text alone does: the
/// marker is for `Refusal::of`, not for the operator.
impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// `Some` when `e` carries a `Refusal` — a bare one, or one of
    /// `Group::stage`'s `JobShapeRefusal`/`TableWriteRefusal` special cases,
    /// so every caller that only needs "is this a refusal at all"
    /// (`kernel_stop_line`, spec §5) sees all three without knowing the
    /// wrappers exist.
    pub fn of(e: &io::Error) -> Option<&Refusal> {
        e.get_ref().and_then(|inner| {
            inner
                .downcast_ref::<Refusal>()
                .or_else(|| inner.downcast_ref::<JobShapeRefusal>().map(|j| &j.0))
                .or_else(|| inner.downcast_ref::<TableWriteRefusal>().map(|t| &t.0))
        })
    }
}

/// One of the two refusals `Group::stage` itself can produce
/// (`TableWriteRefusal` is the other): an enqueue of a
/// mounted job name under a foreign shape, or under the same shape with the
/// other tenancy (a tenant for a `global` job, none for a `scoped_by` one).
/// A distinct type, not a flag on
/// `Refusal`, because the ATTEMPT's stage (`kernel/dispatch.rs`,
/// `run_due_into`'s first `group.stage` — the handler's own transaction)
/// asserts that every `Io` error out of it is one of the two; the
/// failure-record stage that follows carries no such assert. `Group::stage`
/// also checks the write gate, but that surfaces as `NotPrimary`/`Verifying`
/// (`TxError`'s own variants), never a `Refusal`, so these two are the only
/// `Refusal`s `Group::stage` can raise at all, and each names a case that
/// IS the handler's own deterministic bug, distinct in kind from a refusal
/// naming node state (payload-shapes spec §5). A second caller relies on the
/// same distinct type: `http/app.rs`'s `tx_error_response` (~line 882)
/// answers a request's own enqueue refusal with a 500 carrying this text,
/// instead of the generic storage-failure response. Wraps a `Refusal`
/// rather than duplicating its text and `Display`, so `Refusal::of` still
/// finds it.
pub struct JobShapeRefusal(pub Refusal);

impl fmt::Display for JobShapeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// `Refusal`'s `Debug`, for the same reason.
impl fmt::Debug for JobShapeRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for JobShapeRefusal {}

impl JobShapeRefusal {
    /// `Some` only for THIS refusal — the narrow question both callers ask:
    /// dispatch's attempt stage and the request path's `tx_error_response`.
    pub fn of(e: &io::Error) -> Option<&JobShapeRefusal> {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<JobShapeRefusal>())
    }
}

/// `Group::stage`'s other refusal: a write the `Schema` disagrees with about
/// its table. Three cases: a table name the `Schema` does not register; a
/// write whose scope shape is not the registered `Row`'s (a scoped `Row`
/// whose `TABLE` is an unscoped table's, or the reverse); and a put or delete
/// through any Rust type other than the registered one, compared by `TypeId`.
/// Two `#[table] struct Invoice` in different modules both declare `TABLE =
/// "Invoice"`, and can share `VERSION` and `FINGERPRINT` too: a fingerprint
/// folds field names and type spellings, not `scoped_by` and not what a
/// spelling resolves to. `Schema::table` registers one type per name, so in
/// the last two cases the writer is a second, unregistered type, and the text
/// names it and the registered one. Refused before the record exists. Before
/// this check, apply refused such a write after the WAL sync (the `Schema`
/// lookup, `resolve_effect_scope`, the registered type's `decode_row`), where
/// the record is durable and every restart replays it into the same refusal;
/// or, where the bytes decoded as the registered type, or the write was a
/// delete, apply stored it as the registered type's, with no error: under
/// another `scoped_by`, in the registered scope type's tenant of the same id.
/// Its own type for `JobShapeRefusal`'s reason: the attempt stage in
/// `kernel/dispatch.rs` and `http/app.rs`'s `tx_error_response` both
/// classify it, as the handler's own deterministic bug with nothing written.
pub struct TableWriteRefusal(pub Refusal);

impl fmt::Display for TableWriteRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// `Refusal`'s `Debug`, for the same reason.
impl fmt::Debug for TableWriteRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for TableWriteRefusal {}

impl TableWriteRefusal {
    /// `Some` only for THIS refusal, as `JobShapeRefusal::of`.
    pub fn of(e: &io::Error) -> Option<&TableWriteRefusal> {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<TableWriteRefusal>())
    }
}

/// A read the `Schema` disagrees with about its table's `Row` type
/// (tenancy-completion amendment A18): a `Tx` or `ScopedTx` read, or an
/// `across_tenants` scan, through a Rust type other than the one
/// `Schema::table` registered under its `TABLE`, compared by `TypeId`. A read
/// keys on the table name and the raw scope id, so before this check a
/// same-named type with another `scoped_by` read the registered scope type's
/// tenant of the same id, and a `#[table(global)]` one read tenant 0's rows
/// staged earlier in its own batch (`UNSCOPED` is 0). Returned by the read
/// itself, before it reads, so no row reaches the caller. Its own type for
/// `TableWriteRefusal`'s reason: a
/// job handler's `?` hands it to the dispatcher as `JobError::Io`, and
/// `kernel/dispatch.rs` classifies it as an attempt, not a platform fault.
pub struct TableReadRefusal(pub Refusal);

impl fmt::Display for TableReadRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// `Refusal`'s `Debug`, for the same reason.
impl fmt::Debug for TableReadRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for TableReadRefusal {}

impl TableReadRefusal {
    /// `Some` only for THIS refusal, as `JobShapeRefusal::of`.
    pub fn of(e: &io::Error) -> Option<&TableReadRefusal> {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<TableReadRefusal>())
    }
}

/// A table whose rows still wait for their migration, used as if they had had
/// it (`Db::behind`). `Group::stage` refuses a put or a delete there: the new
/// row would be one that the build before this one can't read, among rows that
/// this one can't. A read there is refused by itself, before it reads
/// (`Snapshot`): an old row can decode as a new one, with a wrong value and no
/// error. The HTTP layer answers it 503.
pub struct TableBehindRefusal(pub Refusal);

impl fmt::Display for TableBehindRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0, f)
    }
}

/// `Refusal`'s `Debug`, for the same reason.
impl fmt::Debug for TableBehindRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, f)
    }
}

impl std::error::Error for TableBehindRefusal {}

impl TableBehindRefusal {
    /// `Some` only for THIS refusal, as `JobShapeRefusal::of`.
    pub fn of(e: &io::Error) -> Option<&TableBehindRefusal> {
        e.get_ref()
            .and_then(|inner| inner.downcast_ref::<TableBehindRefusal>())
    }
}

/// Collapses a `TxError` from a platform-internal transaction (the schema
/// migration executor) into a plain `io::Error`: those transactions have no
/// application error type worth preserving, and both `NotPrimary` and
/// `Verifying` are unreachable (`migrate_schema` asserts `writes_allowed()`
/// before running, and both variants are exactly the states where that's
/// false).
fn tx_err_to_io<E: fmt::Debug>(e: TxError<E>) -> io::Error {
    match e {
        TxError::Io(e) => e,
        TxError::App(e) => io::Error::other(format!("schema migration transact rejected: {e:?}")),
        TxError::NotPrimary { primary } => io::Error::other(format!(
            "schema migration ran on a non-primary node (primary: {primary}) — unreachable: \
             migrate_schema asserts writes are allowed before running"
        )),
        TxError::Verifying { unreached } => io::Error::other(format!(
            "schema migration ran on a witness-verifying node (unreached: {unreached:?}) — \
             unreachable: migrate_schema asserts writes are allowed before running"
        )),
    }
}

// ---------------------------------------------------------------- schema

#[derive(Clone)]
struct TableOps {
    // `scope` is `table::UNSCOPED` for an unscoped table, the record's own
    // decoded scope for a scoped one — `apply_batch`'s effect dispatch
    // resolves which (`resolve_effect_scope`, below), the one place that
    // holds both the record's tag and the table's own `scoped` bit.
    // `Some(key)` stores the row under that key, whatever its own id is.
    apply_put: fn(&mut Writer<'_>, u64, Option<u64>, &[u8]) -> io::Result<()>,
    apply_delete: fn(&mut Writer<'_>, u64, u64) -> io::Result<()>,
    // Rebuilds the named secondary index from the table's rows; see
    // `Unindexed`. The number is how many entries it holds in memory.
    rebuild_index: fn(&mut Writer<'_>, &str, usize) -> io::Result<()>,
    version: u32,
    fingerprint: Option<u64>,
    // `Row::Scope != Unscoped` — which wire tag (`0x00`/`0x01` vs
    // `0x05`/`0x06`) this table's Put/Delete effects must carry.
    scoped: bool,
    // The registered `Row` type, which `Group::stage` requires of every
    // write to this table: `TypeId::of::<R>()`, compared in memory only (it
    // is not stable across builds, so it never reaches the log, a
    // fingerprint or `describe`), and `type_name::<R>()` for refusal text.
    row_type: TypeId,
    row_name: &'static str,
    // `IndexDef<R>` is generic per-`Row`, so no `&'static [&'static str]` of
    // names exists to borrow — projected once at registration time instead.
    index_names: Vec<&'static str>,
    // `Row::SCOPE_NAME`, with the scope type's `TypeId` and `type_name`:
    // what `App::open` needs to refuse two tenant types under one `NAME`
    // (tenancy-completion spec §4, plan amendment A2). The name is
    // `Some` only for a `#[table(scoped_by = …)]` row. The `type_name` is for
    // the refusal's text only and is never recorded.
    scope_name: Option<&'static str>,
    scope_type: TypeId,
    scope_type_name: &'static str,
}

impl TableOps {
    /// Whether rows recorded at this version and fingerprint, if there is a
    /// record, are of this binary's type. A type without a fingerprint isn't
    /// checked, here or by the gate.
    fn is_type_of(&self, recorded: Option<&(u32, u64)>) -> bool {
        match (self.fingerprint, recorded) {
            (Some(own), Some(recorded)) => (self.version, own) == *recorded,
            _ => true,
        }
    }
}

fn apply_put<R: Row>(
    w: &mut Writer<'_>,
    scope: u64,
    key: Option<u64>,
    row: &[u8],
) -> io::Result<()> {
    let row = R::decode_row(row)?;
    w.put_at(scope, key.unwrap_or(row.id().raw()), &row)
}

fn apply_delete<R: Row>(w: &mut Writer<'_>, scope: u64, id: u64) -> io::Result<()> {
    w.delete::<R>(scope, Id::from_raw(id))
}

fn rebuild_index<R: Row>(w: &mut Writer<'_>, name: &str, chunk: usize) -> io::Result<()> {
    let mut named = R::INDEXES.iter().filter(|i| i.name == name);
    named.try_for_each(|i| w.rebuild_index(i, chunk))
}

/// One registered table's introspectable identity — the describe walk's raw
/// material (spec §1.3). Read-only; constructed only by `Db::describe_tables`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDescription {
    pub name: &'static str,
    pub version: u32,
    pub fingerprint: Option<u64>,
    pub index_names: Vec<&'static str>,
    /// Registered migration steps as (from_version, to_version), ascending.
    pub migrations: Vec<(u32, u32)>,
    /// Carried straight from `TableOps::scoped` (`Schema::table`'s
    /// `row_is_scoped::<R>()` call) — never recomputed here. Same value
    /// `Db::table_scoped` already hands the archive/replication callers;
    /// describe just gives it a third reader.
    pub scoped: bool,
}

/// One sealed WAL segment, as `Db::sealed_segments` reports it (M2
/// object-storage-archive T5, ruling 30).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SealedSegment {
    pub base_seq: u64,
    /// The segment's end BY LAYOUT (the next segment's base minus one),
    /// INCLUSIVE — the archive's completeness TARGET for this segment,
    /// never the value it is entitled to record in a `SegmentRef`, which
    /// must come from what `Db::read_log` actually returned (a sealed
    /// segment whose tail records are not yet applied short-reads; ruling
    /// 29).
    pub layout_end: u64,
}

/// A mounted job's declared tenancy, as `Db::register_job_shapes` takes it:
/// `None` for a `global` job, or the `scoped_by` scope type's `Tenant::NAME`
/// (`JobDef.scoped_by`, as `describe` lists it) with its `TypeId`
/// (`JobDef.scope_type`). The `TypeId` is compared in memory only and never
/// recorded, so it may differ between builds without touching the log.
pub type DeclaredTenancy = Option<(&'static str, TypeId)>;

/// The set of tables a `Db` can replay log records into. Every `#[table]`
/// type the application writes must be registered — replay works on raw
/// record bytes and needs the typed codecs to maintain indexes.
#[derive(Default, Clone)]
pub struct Schema {
    tables: BTreeMap<&'static str, TableOps>,
    migrations: BTreeMap<&'static str, Vec<crate::migration::MigrationStep>>,
    /// `Job::NAME` → (`Job::FINGERPRINT`, its `DeclaredTenancy`, the host its
    /// `JobDef.outbound` calls) for every
    /// job type this binary mounts (`Db::register_job_shapes`). Here rather than
    /// on `Db` because a snapshot re-seed rebuilds the `Db` from its schema,
    /// and a registry kept anywhere else would come back empty (spec
    /// amendment A4). Not part of `schema_digest_of`: job shapes are refused
    /// at promote, never compared in Hello (spec §8).
    job_shapes: BTreeMap<&'static str, (u64, DeclaredTenancy, Option<&'static str>)>,
    /// `INDEX_CHUNK`, unless a test has set another.
    index_chunk: Option<usize>,
}

impl Schema {
    pub fn new() -> Schema {
        Schema::default()
    }

    /// How many entries a build of an index holds in memory. Not for apps: a
    /// test makes it small, so that a few rows take several chunks.
    #[doc(hidden)]
    pub fn index_chunk(mut self, entries: usize) -> Schema {
        self.index_chunk = Some(entries);
        self
    }

    pub fn table<R: Row>(mut self) -> Schema {
        // `table_tenants` hands `SCOPE_NAME` to `App::open`'s tenant census,
        // so a row that is not tenant-scoped and states one would put a tenant
        // type in the census that no scoped row of the app has (hard rule 4).
        assert!(
            R::SCOPE_NAME.is_none() || crate::table::row_is_scoped::<R>(),
            "Schema: table \"{}\" states SCOPE_NAME = {:?}, but its Row::Scope is {}, which is \
             not a tenant type — SCOPE_NAME is the Tenant::NAME of a tenant-scoped row's scope \
             type, and App::open adds it to the app's tenant census; fix: derive the row with \
             #[table(scoped_by = S)], or leave SCOPE_NAME at its default, None",
            R::TABLE,
            R::SCOPE_NAME,
            std::any::type_name::<R::Scope>()
        );
        let prev = self.tables.insert(
            R::TABLE,
            TableOps {
                apply_put: apply_put::<R>,
                apply_delete: apply_delete::<R>,
                rebuild_index: rebuild_index::<R>,
                version: R::VERSION,
                fingerprint: R::FINGERPRINT,
                scoped: crate::table::row_is_scoped::<R>(),
                row_type: TypeId::of::<R>(),
                row_name: std::any::type_name::<R>(),
                index_names: R::INDEXES.iter().map(|d| d.name).collect(),
                scope_name: R::SCOPE_NAME,
                scope_type: TypeId::of::<R::Scope>(),
                scope_type_name: std::any::type_name::<R::Scope>(),
            },
        );
        assert!(
            prev.is_none(),
            "Schema: table \"{}\" registered twice — register each #[table] type once",
            R::TABLE
        );
        self
    }

    /// Every registered table name, sorted (`BTreeMap` order) — the export
    /// path's walk order: a caller builds the same `Schema` on both sides
    /// and iterates this to know which tables to `Snapshot::scan_raw`.
    pub fn table_names(&self) -> Vec<&'static str> {
        self.tables.keys().copied().collect()
    }

    /// Every registered table's tenant type, as `(NAME, TypeId, type_name)`,
    /// in `TABLE` order: the tables `App::open` checks for two tenant types
    /// under one `NAME` (tenancy-completion spec §4). A row carries a `NAME`
    /// (`Row::SCOPE_NAME`) when `#[table(scoped_by = …)]` states it, or when a
    /// hand-written scoped `Row` does; one left at the default `None` is not
    /// listed.
    pub fn table_tenants(&self) -> Vec<(&'static str, TypeId, &'static str)> {
        self.tables
            .values()
            .filter_map(|ops| {
                ops.scope_name
                    .map(|name| (name, ops.scope_type, ops.scope_type_name))
            })
            .collect()
    }

    /// Registers one migration step for `table` (which must already be
    /// `.table::<R>()`-registered under the same name). Steps may be
    /// registered in any order; the executor looks them up by
    /// `from_version`.
    pub fn migration<Step: crate::migration::TableMigration>(
        mut self,
        table: &'static str,
    ) -> Schema {
        assert!(
            self.tables.contains_key(table),
            "Schema: migration() registered for table \"{table}\" but it was never .table()'d \
             — call .table::<R>() for \"{table}\" before registering its migrations"
        );
        self.migrations
            .entry(table)
            .or_default()
            .push(crate::migration::MigrationStep {
                from_version: Step::Prev::VERSION,
                to_version: Step::VERSION,
                from_fingerprint: Step::Prev::fingerprint(table),
                row_id: crate::migration::prev_row_id::<Step>,
                apply: crate::migration::migration_step_fn::<Step>,
            });
        self
    }

    pub fn migrations_for(&self, table: &str) -> &[crate::migration::MigrationStep] {
        self.migrations.get(table).map_or(&[], Vec::as_slice)
    }

    /// A registered table's `(version, fingerprint)`.
    pub fn table_meta(&self, table: &str) -> Option<(u32, Option<u64>)> {
        self.tables
            .get(table)
            .map(|ops| (ops.version, ops.fingerprint))
    }

    /// Drops one table's ops. Used only by `Db::into_seeder` to strip the
    /// platform-owned registrations — `JobRow`, `EventRow`, `SchemaVersion`,
    /// `IntentRow` (`Db::open` always adds all four) — before handing the
    /// schema to a fresh `Seeder`, which re-adds them itself; without this,
    /// that would hit `table`'s own duplicate-registration assert.
    pub(crate) fn remove(&mut self, table: &'static str) {
        self.tables.remove(table);
    }

    /// `site` names the caller for the refusal below — this lookup runs
    /// from log-record apply, `Db`/`Seeder::table_scoped` (archive export,
    /// repl seeding, archive restore) and `Seeder::rows` (seed/restore
    /// import), none of which share one honest description. This binary's own
    /// writes never reach apply's lookup unregistered: `Group::stage` refuses
    /// them before the record exists (`TableWriteRefusal`), so at apply the
    /// refusal names a log from elsewhere — another binary's, or shipped —
    /// replayed under a `Schema` that no longer has the table.
    fn ops(&self, table: &str, site: &str) -> io::Result<&TableOps> {
        self.tables.get(table).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{site} references table \"{table}\" but the Schema does not include \
                     it — register it in the Schema passed to Db::open, or migrate the log"
                ),
            )
        })
    }
}

/// The jobs, events, schema-versions and intents tables are platform-owned; an
/// app registering any itself hits the duplicate-registration assert.
fn with_platform_tables(schema: Schema) -> Schema {
    schema
        .table::<JobRow>()
        .table::<EventRow>()
        .table::<crate::migration::SchemaVersion>()
        .table::<IntentRow>()
}

/// The pure fold behind `Db::schema_digest` (kept free so unit tests can
/// build a `Schema` directly without a `Db`/`Disk`): one aggregate over
/// every versioned table's `(name, version, fingerprint)`, sorted by name
/// (BTreeMap order). `FINGERPRINT: None` tables are excluded — platform
/// tables are covered by PROTO_VERSION, and a hand-written app `Row` impl
/// opts out of the digest exactly as it opts out of the gate (spec §4
/// scope note).
pub(crate) fn schema_digest_of(schema: &Schema) -> u64 {
    let mut buf = Vec::new();
    for table in schema.table_names() {
        let Some((version, Some(fingerprint))) = schema.table_meta(table) else {
            continue;
        };
        buf.extend_from_slice(table.as_bytes());
        buf.push(0);
        buf.extend_from_slice(&version.to_le_bytes());
        buf.extend_from_slice(&fingerprint.to_le_bytes());
    }
    crate::migration::fnv1a_hash(&buf)
}

// ---------------------------------------------------------------- record

#[derive(Debug, PartialEq)]
enum Effect {
    // `scope` is `None` for the `0x00`/`0x01` (unscoped) tag, `Some` for the
    // `0x05`/`0x06` (scoped) tag — the wire presence, not the value, is what
    // `resolve_effect_scope` checks against the table's own `TableOps::
    // scoped`: scope 0 is a legal tenant, indistinguishable by value alone
    // from "no scope field" (R35).
    Put {
        table: String,
        scope: Option<u64>,
        row: Vec<u8>,
    },
    Delete {
        table: String,
        scope: Option<u64>,
        id: u64,
    },
    // `shape`: `None` for the pre-shape tags `0x02`/`0x03`, `Some` for
    // `0x08`/`0x09`/`0x0a`/`0x0b`/`0x0c`/`0x0d` — the wire presence, like
    // `scope` above. `None` is foreign to every check downstream
    // (payload-shapes spec §2). `scope`: `Some` exactly for `0x0a` and
    // `0x0d`, the scoped enqueues (job-tenancy spec §6).
    Enqueue {
        job: String,
        payload: Vec<u8>,
        key: Option<String>,
        shape: Option<u64>,
        scope: Option<u64>,
        // `Some` exactly for `0x0c`/`0x0d`, and for `0x0e` with its outbound flag.
        outbound_key: Option<[u8; 16]>,
        // `Some` exactly for `0x0e`, the timed enqueue; `None` rows are due at once.
        due_at: Option<WallTime>,
    },
    // `scope`: `Some` exactly for `0x0b`, the scoped emit (tenancy-completion
    // spec §6) — presence, not value, as for `Enqueue` above.
    Emit {
        event: String,
        payload: Vec<u8>,
        key: Option<String>,
        shape: Option<u64>,
        scope: Option<u64>,
    },
    // `scope`: same presence-not-value convention as `Put`/`Delete` above —
    // `None` for tag `0x04` (unscoped), `Some` for tag `0x07` (scoped).
    MigratePut {
        table: String,
        scope: Option<u64>,
        id: u64,
        row: Vec<u8>,
    },
}

/// The shape of a collapsed table overlay: table -> (scope, id) -> optional
/// row bytes (`None` = tombstone). Both a transaction's own buffered writes
/// (`TxEffects::overlay`, below) and a `Group`'s accumulated writes across a
/// batch (spec §2) are this same alias — the sameness holds by compiler,
/// not by comment, since `stage` merges one into the other. Widened from a
/// bare `u64` key ahead of the composite-key work (design doc §2): once
/// scoped tables exist, two tenants writing the same
/// app-minted id within one batch would otherwise alias in this map, the
/// second write silently clobbering the first and read-your-writes
/// surfacing the wrong tenant's row. `scope` is `UNSCOPED` (`0`) for an
/// unscoped table and the tenant `ScopedTx` carries for a scoped one, and
/// `encode_record` reads it to build a scoped table's record: a scoped
/// table's `0` slot is tenant 0, a real tenant (R35), not an unset marker.
type GroupOverlay = BTreeMap<&'static str, BTreeMap<(u64, u64), Option<Vec<u8>>>>;

/// The overlay key's scope slot for a table that is not tenant-scoped.
/// Named rather than a bare `0` so the sites that compute a real scope for a
/// `#[table(scoped_by = …)]` table are exactly the ones that do not use this
/// constant.
const UNSCOPED: u64 = 0;

/// One buffered enqueue. `shape` is bare because a shapeless enqueue cannot
/// be represented (payload-shapes amendment A2). `scope` is the tenant a
/// `#[job(scoped_by = …)]` job was enqueued in, `None` for a `global` job:
/// presence, not value, selects tag `0x0a`, so `Some(0)` is tenant 0
/// (job-tenancy spec §6).
struct Enqueue {
    job: &'static str,
    payload: Vec<u8>,
    key: Option<String>,
    shape: u64,
    scope: Option<EnqueuedTenant>,
    /// `J::OUTBOUND`, set by `push_enqueue`.
    outbound: bool,
    /// The idempotency key, drawn by `Group::stage` just before the record is
    /// encoded (a re-issue's is copied from its Dead record, not drawn).
    /// `Some` exactly when `outbound`; `encode_record` asserts it.
    okey: Option<[u8; 16]>,
    /// The wall time the job is due, `Some` selects tag `0x0e`.
    due: Option<WallTime>,
}

/// The tenant a scoped job was enqueued in: the id the record carries, and
/// the scope type it was opened or named as, which the record does not. A
/// tenant id names a tenant only together with its type, and the dispatcher
/// opens a row's id as the type its MOUNTED job declares, so `Group::stage`
/// refuses an enqueue whose job's scope type is not that one (job-tenancy
/// final review N1). In memory only: the record format is unchanged.
struct EnqueuedTenant {
    id: u64,
    /// `TypeId::of::<J::Scope>()`, compared with the mounted declaration's.
    scope_type: TypeId,
    /// The scope type's `Tenant::NAME`, for the refusal's text only.
    scope_name: &'static str,
}

/// One buffered emit. `shape` is bare because a shapeless emit cannot be
/// represented (payload-shapes amendment A2). `scope` is the tenant of the
/// `ScopedTx` it was emitted on, `None` for an emit on a bare `Tx`: presence,
/// not value, selects tag `0x0b`, so `Some(0)` is tenant 0. It is never
/// folded into `key`, which stays the app's own filter (tenancy-completion
/// spec §2.3).
struct Emit {
    event: &'static str,
    payload: Vec<u8>,
    key: Option<String>,
    shape: u64,
    scope: Option<u64>,
}

/// A transaction's buffered effects: the collapsed per-table overlay
/// (`None` = tombstone) plus enqueues and emits in call order. `scoped_tables`
/// names which of `overlay`'s tables `encode_record` must tag `0x05`/`0x06`
/// (scoped) rather than `0x00`/`0x01` — `Tx::put`/`Tx::delete` populate both
/// together, from `row_is_scoped::<R>()`, since the overlay's `(scope, id)`
/// key alone cannot tell "scope 0" apart from "no scope" (R35).
/// `migrate_puts`' own scope slot is `Option<u64>` directly (`Some` tags
/// `0x07`, `None` tags `0x04`) rather than a parallel set: `Tx::migrate_put`
/// is not generic over a `Row` type (spec §3's whole point — it is the
/// decode-free path), so it cannot compute `row_is_scoped::<R>()` itself;
/// its caller (`Db::migrate_table`, which has the `Schema`) passes the
/// table's own scoped-ness in per call, already resolved.
#[derive(Default)]
struct TxEffects {
    overlay: GroupOverlay,
    scoped_tables: BTreeSet<&'static str>,
    // Every `Row` type an app put or delete wrote, as `(TABLE,
    // type_name::<R>(), scoped, TypeId::of::<R>())`, `scoped` meaning it went
    // through `put_in`/`delete_in` rather than `Tx::put`/`Tx::delete`. Per
    // writer, not per table, so `Group::stage` sees an unscoped write to a
    // scoped table even beside a scoped write to it, which `scoped_tables`
    // cannot show, and can name the type that wrote. The encoding never
    // reads it.
    written_as: BTreeSet<(&'static str, &'static str, bool, TypeId)>,
    enqueues: Vec<Enqueue>,
    emits: Vec<Emit>,
    migrate_puts: Vec<(&'static str, Option<u64>, u64, Vec<u8>)>,
}

impl TxEffects {
    fn is_empty(&self) -> bool {
        self.overlay.values().all(BTreeMap::is_empty)
            && self.enqueues.is_empty()
            && self.emits.is_empty()
            && self.migrate_puts.is_empty()
    }
}

fn encode_bytes(bytes: &[u8], out: &mut Vec<u8>) {
    (u32::try_from(bytes.len()).expect("field exceeds u32 length")).encode(out);
    out.extend_from_slice(bytes);
}

fn encode_record(effects: &TxEffects) -> Vec<u8> {
    let n = effects.overlay.values().map(BTreeMap::len).sum::<usize>()
        + effects.enqueues.len()
        + effects.emits.len()
        + effects.migrate_puts.len();
    let mut out = Vec::new();
    (u32::try_from(n).expect("transaction exceeds u32 effects")).encode(&mut out);
    for (table, entries) in &effects.overlay {
        let scoped = effects.scoped_tables.contains(table);
        for (&(scope, id), entry) in entries {
            if !scoped {
                // A table outside `scoped_tables` is written only UNSCOPED:
                // by `Tx::put`/`Tx::delete`, `Tx::settle_job`,
                // `Tx::put_schema_version` and the SchemaVersion adoption
                // row. The scoped writers, `put_in`/`delete_in`, populate
                // `scoped_tables` in lockstep with the overlay — negative
                // space, not a resolvable input.
                assert_eq!(
                    scope, UNSCOPED,
                    "record encode: table \"{table}\" id {id} carries scope {scope} but is not \
                     in TxEffects::scoped_tables — Tx::put/Tx::delete populate both together; \
                     this is an encode_record bug, not a resolvable input"
                );
            }
            match entry {
                Some(row) => {
                    if scoped {
                        out.push(5);
                        encode_bytes(table.as_bytes(), &mut out);
                        scope.encode(&mut out);
                    } else {
                        out.push(0);
                        encode_bytes(table.as_bytes(), &mut out);
                    }
                    encode_bytes(row, &mut out);
                }
                None => {
                    if scoped {
                        out.push(6);
                        encode_bytes(table.as_bytes(), &mut out);
                        scope.encode(&mut out);
                    } else {
                        out.push(1);
                        encode_bytes(table.as_bytes(), &mut out);
                    }
                    id.encode(&mut out);
                }
            }
        }
    }
    for Enqueue {
        job,
        payload,
        key,
        shape,
        scope,
        outbound,
        okey,
        due,
    } in &effects.enqueues
    {
        assert_eq!(
            okey.is_some(),
            *outbound,
            "record encode: job \"{job}\" reached encode with outbound={outbound} and a key \
             {} — Group::stage mints every outbound enqueue's key before encoding",
            if okey.is_some() { "present" } else { "absent" }
        );
        out.push(match (scope.is_some(), okey.is_some(), due.is_some()) {
            (_, _, true) => 14,
            (false, false, false) => 8,
            (true, false, false) => 10,
            (false, true, false) => 12,
            (true, true, false) => 13,
        });
        if due.is_some() {
            out.push(match (scope.is_some(), okey.is_some()) {
                (false, false) => 0,
                (true, false) => 1,
                (false, true) => 2,
                (true, true) => 3,
            });
        }
        encode_bytes(job.as_bytes(), &mut out);
        encode_bytes(payload, &mut out);
        key.encode(&mut out);
        shape.encode(&mut out);
        if let Some(tenant) = scope {
            tenant.id.encode(&mut out);
        }
        if let Some(okey) = okey {
            out.extend_from_slice(okey);
        }
        if let Some(due) = due {
            due.as_nanos().encode(&mut out);
        }
    }
    for Emit {
        event,
        payload,
        key,
        shape,
        scope,
    } in &effects.emits
    {
        out.push(if scope.is_some() { 11 } else { 9 });
        encode_bytes(event.as_bytes(), &mut out);
        encode_bytes(payload, &mut out);
        key.encode(&mut out);
        shape.encode(&mut out);
        if let Some(tenant) = scope {
            tenant.encode(&mut out);
        }
    }
    for (table, scope, id, row) in &effects.migrate_puts {
        match scope {
            None => {
                out.push(4);
                encode_bytes(table.as_bytes(), &mut out);
            }
            Some(scope) => {
                out.push(7);
                encode_bytes(table.as_bytes(), &mut out);
                scope.encode(&mut out);
            }
        }
        id.encode(&mut out);
        encode_bytes(row, &mut out);
    }
    out
}

fn decode_record(payload: &[u8]) -> io::Result<Vec<Effect>> {
    let input = &mut &payload[..];
    let n = u32::decode(input)?;
    let mut effects = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let tag = u8::decode(input)?;
        effects.push(match tag {
            0 => Effect::Put {
                table: String::decode(input)?,
                scope: None,
                row: Vec::<u8>::decode(input)?,
            },
            1 => Effect::Delete {
                table: String::decode(input)?,
                scope: None,
                id: u64::decode(input)?,
            },
            2 => Effect::Enqueue {
                job: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: None,
                scope: None,
                outbound_key: None,
                due_at: None,
            },
            3 => Effect::Emit {
                event: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: None,
                scope: None,
            },
            4 => Effect::MigratePut {
                table: String::decode(input)?,
                scope: None,
                id: u64::decode(input)?,
                row: Vec::<u8>::decode(input)?,
            },
            5 => Effect::Put {
                table: String::decode(input)?,
                scope: Some(u64::decode(input)?),
                row: Vec::<u8>::decode(input)?,
            },
            6 => Effect::Delete {
                table: String::decode(input)?,
                scope: Some(u64::decode(input)?),
                id: u64::decode(input)?,
            },
            7 => Effect::MigratePut {
                table: String::decode(input)?,
                scope: Some(u64::decode(input)?),
                id: u64::decode(input)?,
                row: Vec::<u8>::decode(input)?,
            },
            8 => Effect::Enqueue {
                job: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: None,
                outbound_key: None,
                due_at: None,
            },
            9 => Effect::Emit {
                event: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: None,
            },
            10 => Effect::Enqueue {
                job: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: Some(u64::decode(input)?),
                outbound_key: None,
                due_at: None,
            },
            11 => Effect::Emit {
                event: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: Some(u64::decode(input)?),
            },
            12 => Effect::Enqueue {
                job: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: None,
                outbound_key: Some(decode_outbound_key(input)?),
                due_at: None,
            },
            13 => Effect::Enqueue {
                job: String::decode(input)?,
                payload: Vec::<u8>::decode(input)?,
                key: Option::<String>::decode(input)?,
                shape: Some(u64::decode(input)?),
                scope: Some(u64::decode(input)?),
                outbound_key: Some(decode_outbound_key(input)?),
                due_at: None,
            },
            14 => {
                let flags = u8::decode(input)?;
                if flags & !0x03 != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "record decode: a timed enqueue (0x0e) carries flag bits {:#04x} \
                             this binary does not know — this log was written by a newer \
                             record format; upgrade the binary or restore the old one",
                            flags & !0x03
                        ),
                    ));
                }
                let job = String::decode(input)?;
                let payload = Vec::<u8>::decode(input)?;
                let key = Option::<String>::decode(input)?;
                let shape = Some(u64::decode(input)?);
                let scope = if flags & 0x01 != 0 {
                    Some(u64::decode(input)?)
                } else {
                    None
                };
                let outbound_key = if flags & 0x02 != 0 {
                    Some(decode_outbound_key(input)?)
                } else {
                    None
                };
                let Some((due, rest)) = input.split_first_chunk::<8>() else {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!(
                            "record decode: a timed enqueue (0x0e) ends before its 8-byte due \
                             time; restore from a replica or backup. {RESTORE_IS_A_RESEED}"
                        ),
                    ));
                };
                *input = rest;
                Effect::Enqueue {
                    job,
                    payload,
                    key,
                    shape,
                    scope,
                    outbound_key,
                    due_at: Some(WallTime::from_nanos(u64::from_le_bytes(*due))),
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "record decode: unknown effect tag {other} — this log was written \
                         by a newer record format; upgrade the binary or restore the old one"
                    ),
                ));
            }
        });
    }
    if !input.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "record decode: {} trailing bytes after {n} effects — record corruption \
                 or format drift",
                input.len()
            ),
        ));
    }
    Ok(effects)
}

fn decode_outbound_key(input: &mut &[u8]) -> io::Result<[u8; 16]> {
    let Some((key, rest)) = input.split_first_chunk::<16>() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "record decode: an outbound enqueue (0x0c/0x0d) ends before its 16-byte \
                 idempotency key; restore from a replica or backup. {RESTORE_IS_A_RESEED}"
            ),
        ));
    };
    *input = rest;
    Ok(*key)
}

// ---------------------------------------------------------------- tx

/// The tables only the platform writes, by name: the job queue, the event
/// log, the migration record and the intents record. Each one's own type is
/// refused by `Tx::put`'s bound (`table::PlatformOwned`), but apply routes a
/// record's effect by TABLE NAME, so any other `Row` whose `TABLE` borrows
/// one of these would write rows the platform trusts: the dispatcher a job's
/// tenant, every subscription its feed, the migration gate a table's
/// version, the request path a re-sent write's reply. The app-facing writes
/// (`Tx::put`/`delete`, `ScopedTx::put`/`delete`) refuse such a type in a
/// `const` block. That refusal is a post-monomorphization error: `cargo
/// build` and `cargo test` report it at the app's call site, and `cargo
/// check`, which never monomorphizes, does not. No binary that performs the
/// write can be built. Sealing another
/// platform table is its name here, its `type Scope = PlatformOwned`, and an
/// arm of its own in `refuse_platform_table`, `refuse_platform_read`, and
/// under `AppWritable` and `ScopeReadableBy`.
const PLATFORM_TABLES: [&str; 4] = [
    JobRow::TABLE,
    EventRow::TABLE,
    crate::migration::SchemaVersion::TABLE,
    IntentRow::TABLE,
];

/// Which of `PLATFORM_TABLES` `table` names, by index, or `None` for a table
/// of the app's own. A whole-name match: `charpente.jobs2` is not
/// `charpente.jobs`.
const fn platform_table(table: &str) -> Option<usize> {
    let table = table.as_bytes();
    let mut i = 0;
    while i < PLATFORM_TABLES.len() {
        let name = PLATFORM_TABLES[i].as_bytes();
        if name.len() == table.len() {
            let mut j = 0;
            while j < name.len() && name[j] == table[j] {
                j += 1;
            }
            if j == name.len() {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// `PLATFORM_TABLES`' refusal, evaluated in a `const` block per written row
/// type, so it fails the build rather than a request. Each text names the
/// table it matched and the one way that table's rows are written.
const fn refuse_platform_table(table: &str) {
    match platform_table(table) {
        None => {}
        Some(0) => panic!(
            "this Row's TABLE is \"charpente.jobs\", the platform's job queue — job rows are the \
             platform's: only the enqueue family writes one, because the dispatcher runs a job \
             in the tenant its row names; give this table a name of its own, and run a job by \
             enqueueing it (`tx.enqueue`, `ScopedTx::enqueue`, or `tx.enqueue_in` from a \
             `cross_tenant` route or job)"
        ),
        Some(1) => panic!(
            "this Row's TABLE is \"charpente.events\", the platform's event log — event rows are \
             the platform's: only an emit writes one, because every subscription's feed is read \
             from them; give this table a name of its own, and publish an event by emitting it \
             (`tx.emit`, or `emit` on the `ScopedTx` of the tenant it belongs to)"
        ),
        Some(2) => panic!(
            "this Row's TABLE is \"charpente.schema_versions\", the platform's migration record \
             — schema-version rows are the platform's: only a table's first write and \
             `Db::migrate_schema` write one, because the migration gate trusts them for each \
             table's version and a migration's resume point; give this table a name of its \
             own, and change a table's version by declaring it (`#[table(version = N)]` with \
             its `TableMigration`), which the kernel migrates at startup"
        ),
        Some(3) => panic!(
            "this Row's TABLE is \"charpente.intents\", the platform's record of answered \
             writes — intent rows are the platform's, and app code cannot write them: only the \
             request path writes one, in the transaction of the write it records, because a \
             re-sent request is answered from it; give this table a name of its own, and keep \
             what a handler records in a table of the app's own"
        ),
        Some(_) => panic!(
            "PLATFORM_TABLES names a table refuse_platform_table has no text for — give it an \
             arm of its own"
        ),
    }
}

/// The read twin of `refuse_platform_table` (tenancy-completion amendment A13):
/// `Tx`'s four `View` reads evaluate it in a `const` block per read row type.
/// `View`'s `ReadableBy` bound refuses the platform's own row types; this
/// refuses any other `Row` whose `TABLE` borrows one of their names, which a
/// bound on the row type cannot see. Post-monomorphization, like the write
/// refusal: `cargo build` and `cargo test` report it, and `cargo check` does
/// not.
const fn refuse_platform_read(table: &str) {
    match platform_table(table) {
        None => {}
        Some(0) => panic!(
            "this Row's TABLE is \"charpente.jobs\", the platform's job queue — a transaction \
             does not read the platform's tables, because the queue holds every tenant's job \
             payloads and the tenant each one runs in; give this table a name of its own, and \
             read the queue through `db.snapshot()` from code that holds the `Db`"
        ),
        Some(1) => panic!(
            "this Row's TABLE is \"charpente.events\", the platform's event log — a transaction \
             does not read the platform's tables, because the log holds every tenant's events; \
             give this table a name of its own, and read the log through `db.snapshot()` from \
             code that holds the `Db`, or subscribe to its events"
        ),
        Some(2) => panic!(
            "this Row's TABLE is \"charpente.schema_versions\", the platform's migration record \
             — a transaction does not read the platform's tables, because the record is the \
             migration gate's own state; give this table a name of its own, and read the record \
             through `db.snapshot()` from code that holds the `Db`"
        ),
        Some(3) => panic!(
            "this Row's TABLE is \"charpente.intents\", the platform's record of answered \
             writes — intent rows are the platform's, and app code cannot read them: the record \
             holds every principal's stored replies; give this table a name of its own, and read \
             the record through `db.snapshot()` from code that holds the `Db`"
        ),
        Some(_) => panic!(
            "PLATFORM_TABLES names a table refuse_platform_read has no text for — give it an arm \
             of its own"
        ),
    }
}

/// The transaction handle: reads see this transaction's own buffered
/// writes first, then the enclosing group's accumulated writes (`group`,
/// below), then the store snapshot the group began from — a three-level
/// order, txn -> group -> snapshot (spec §2). `Db::transact` runs a group
/// of exactly one, so `group` is always empty there and this degenerates to
/// "snapshot plus this transaction's own writes". Writes, enqueues, and
/// emits buffer until commit; buffering cannot fail, so the write methods
/// return nothing.
pub struct Tx<'a> {
    snapshot: &'a Snapshot,
    /// The group's accumulated writes, `None` for a lone transaction. Reads
    /// fall through txn overlay -> group overlay -> snapshot (spec §2).
    group: Option<&'a GroupOverlay>,
    effects: TxEffects,
    /// The tenant scope this transaction opened, as
    /// `(TypeId::of::<S>(), S::NAME, type_name::<S>(), scope.raw())`. A
    /// transaction opens ONE scope (spec §8). `enter_scope` asserts against
    /// this: it compares the `TypeId` and the id, and prints the other two.
    opened_scope: Option<(TypeId, &'static str, &'static str, u64)>,
    /// The `Schema` the `Group` stages against: a read checks its
    /// `Row` type against the one registered for its table (amendment A18).
    schema: &'a Schema,
    /// The step's held wall reading, handed in by the caller (the kernel arm's
    /// `Now`, `Db::transact_at`, `Group::set_now`); core never reads a clock.
    now: Option<WallTime>,
}

impl<'a> Tx<'a> {
    /// `pub(crate)`, deliberately, not `pub` (maintainer ruling): a `pub`
    /// constructor would let an app holding a `&Db` mint a free-floating
    /// `Tx` from `Db::snapshot()`, write into it, drop it, and lose the
    /// writes silently — exactly the bug class `examples/invoicing/DEMO.md`
    /// exists to show app code cannot express. `transact` and
    /// `Group::stage` (below) are the only routes to a live `Tx`.
    pub(crate) fn over(snapshot: &'a Snapshot, schema: &'a Schema) -> Tx<'a> {
        Tx {
            snapshot,
            schema,
            group: None,
            effects: TxEffects::default(),
            opened_scope: None,
            now: None,
        }
    }

    /// The step's held wall reading: every transaction in one kernel step
    /// reads the same time. Panics by name when the transaction has none.
    pub fn now(&self) -> WallTime {
        self.now.expect(
            "contract: tx.now() reads the transaction's time, and this transaction has none \
             — the kernel gives every route, job, job a schedule enqueued and Dead hook its \
             step's time, but Db::transact, Db::begin_group and App::handle carry none; pass \
             one explicitly with Db::transact_at(now, f), Group::set_now(now) or \
             App::handle_at(request, now), or in a test App::transact_for_tests_at(now, f)",
        )
    }

    /// Stages a row on an UNSCOPED table. `R: WritableRow` is the write
    /// half of spec §1's compile-time property: a scoped row cannot be
    /// staged under `UNSCOPED` because it cannot reach this method at all,
    /// which is a stronger statement than any assertion here could make.
    /// Scoped writes go through `put_in` (or, in an app, `ScopedTx::put`).
    ///
    /// The same bound refuses a platform row (`JobRow`, `EventRow`,
    /// `SchemaVersion`, `IntentRow`), and the `const` block refuses any other
    /// row type whose `TABLE` borrows a platform table's name
    /// (`PLATFORM_TABLES`).
    pub fn put<R: WritableRow>(&mut self, row: &R) {
        const { refuse_platform_table(R::TABLE) };
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        self.effects.written_as.insert((
            R::TABLE,
            std::any::type_name::<R>(),
            false,
            TypeId::of::<R>(),
        ));
        self.effects
            .overlay
            .entry(R::TABLE)
            .or_default()
            .insert((UNSCOPED, row.id().raw()), Some(bytes));
    }

    /// `put`'s tombstone, under the same two refusals.
    pub fn delete<R: WritableRow>(&mut self, id: Id<R>) {
        const { refuse_platform_table(R::TABLE) };
        self.effects.written_as.insert((
            R::TABLE,
            std::any::type_name::<R>(),
            false,
            TypeId::of::<R>(),
        ));
        self.effects
            .overlay
            .entry(R::TABLE)
            .or_default()
            .insert((UNSCOPED, id.raw()), None);
    }

    /// The dispatcher's write of a job's outcome: the Done mark, or the
    /// failure record that retries or dead-letters it. Outside the enqueue
    /// family this is the only write of a job row: `Tx::put` and `Tx::delete`
    /// refuse `JobRow` at compile time, because the dispatcher opens the
    /// tenant a row's `scope` names without asking anyone, and a row app
    /// code could write would run a job in any tenant.
    ///
    /// It takes a `TenantAdmission`, which only a `Group` mints. A handler
    /// holds `&mut Tx` and `&Ctx`, never a `Group`, and a job's glue holds a
    /// `JobScope` whose admission is private, so no app code can call this.
    /// Operator code that holds a `Group` can: it is trusted by that
    /// standing (job-tenancy spec §3, §7), since whoever holds the `Db`
    /// already holds the store.
    pub fn settle_job(&mut self, row: &JobRow, admission: &TenantAdmission<'_>) {
        let TenantAdmission(_) = admission;
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        self.effects
            .overlay
            .entry(JobRow::TABLE)
            .or_default()
            .insert((UNSCOPED, row.id.raw()), Some(bytes));
    }

    /// The migration executor's write of a table's schema-version row: its
    /// watermark while a migration runs, and its close-out when it ends
    /// (`Db::migrate_table`). `Tx::put` refuses `SchemaVersion` at compile
    /// time, because the migration gate trusts these rows for each table's
    /// version and a migration's resume point. This is `put`'s body without
    /// that bound, and crate-private, so no app code reaches it. Its record is
    /// the one `tx.put` wrote before the seal, byte for byte (`migrations.rs`,
    /// `migrate_schema_records_each_schema_version_as_an_unscoped_put`).
    pub(crate) fn put_schema_version(&mut self, row: &crate::migration::SchemaVersion) {
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        self.effects.written_as.insert((
            crate::migration::SchemaVersion::TABLE,
            std::any::type_name::<crate::migration::SchemaVersion>(),
            false,
            TypeId::of::<crate::migration::SchemaVersion>(),
        ));
        self.effects
            .overlay
            .entry(crate::migration::SchemaVersion::TABLE)
            .or_default()
            .insert((UNSCOPED, row.id.raw()), Some(bytes));
    }

    /// The dispatcher's read of a job row inside its batch: the row a due
    /// job's attempt runs, and again in the failure stage, which must see what
    /// an earlier stage of the same batch settled (dispatch.rs, the
    /// retry-policy read). `View` refuses `JobRow` on a `Tx` at compile time,
    /// because the queue holds every tenant's payloads and tenants, and
    /// `Group` exposes no snapshot, so this is the one door. It reads exactly
    /// as `View::get` does: this transaction's writes, then the group's, then
    /// the snapshot.
    ///
    /// It takes a `TenantAdmission`, which only a `Group` mints, for
    /// `settle_job`'s reason: no handler and no job's glue holds one, so no
    /// app code can call this. Operator code that holds a `Group` can.
    pub fn get_job(
        &self,
        id: Id<JobRow>,
        admission: &TenantAdmission<'_>,
    ) -> io::Result<Option<JobRow>> {
        let TenantAdmission(_) = admission;
        self.get_any(id)
    }

    /// The request path's read of an intent record (retry-safe-writes spec
    /// §4.2): this transaction's writes, then the group's, then the snapshot,
    /// as `View::get` reads, so a second copy of a request staged in the same
    /// group finds the first copy's record. `View` refuses `IntentRow` on a
    /// `Tx` at compile time, because the record holds every principal's
    /// stored replies; this is the one door, and it takes an `IntentAccess`,
    /// which only a `Group` mints and no handler or job holds.
    pub fn get_intent(
        &self,
        id: Id<IntentRow>,
        access: &IntentAccess<'_>,
    ) -> io::Result<Option<IntentRow>> {
        let IntentAccess(_) = access;
        self.get_any(id)
    }

    /// Stages an intent record, in this transaction, beside the write it
    /// records. `Tx::put` refuses `IntentRow` at compile time; this is `put`'s
    /// body without that bound, behind an `IntentAccess`. It records its type
    /// in `written_as` as `put` does, so `Group::stage` holds it to the
    /// registered `IntentRow` like any other write.
    pub fn put_intent(&mut self, row: &IntentRow, access: &IntentAccess<'_>) {
        let IntentAccess(_) = access;
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        self.effects.written_as.insert((
            IntentRow::TABLE,
            std::any::type_name::<IntentRow>(),
            false,
            TypeId::of::<IntentRow>(),
        ));
        self.effects
            .overlay
            .entry(IntentRow::TABLE)
            .or_default()
            .insert((UNSCOPED, row.id.raw()), Some(bytes));
    }

    /// `put_intent`'s tombstone: the retention sweep's delete (spec §4.4).
    pub fn delete_intent(&mut self, id: Id<IntentRow>, access: &IntentAccess<'_>) {
        let IntentAccess(_) = access;
        self.effects.written_as.insert((
            IntentRow::TABLE,
            std::any::type_name::<IntentRow>(),
            false,
            TypeId::of::<IntentRow>(),
        ));
        self.effects
            .overlay
            .entry(IntentRow::TABLE)
            .or_default()
            .insert((UNSCOPED, id.raw()), None);
    }

    /// The retention sweep's read (spec §4.4): each id, with its `committed_at`,
    /// of at most `limit` intent records whose `committed_at` is strictly before `before`,
    /// oldest first (ties by id), over the snapshot, the group's writes and
    /// this transaction's, as `View::scan` merges them.
    ///
    /// It reads the snapshot through `IntentRow`'s `committed_at` index,
    /// oldest entry first, and stops at `limit` matches or at the first entry
    /// not older than `before`, whichever comes first. It reads no stored
    /// row, so its cost is the entries it returns, the overlays' entries, and
    /// one more, plus redb's seek to the first entry: never the table. Its
    /// memory is the two overlays plus `limit` ids, and it never holds a kept
    /// reply, which runs to 64 KiB.
    pub fn intents_committed_before(
        &self,
        before: WallTime,
        limit: usize,
        access: &IntentAccess<'_>,
    ) -> io::Result<Vec<(Id<IntentRow>, WallTime)>> {
        let IntentAccess(_) = access;
        let staged = self.staged_intents();
        let mut older = Vec::new();
        for (&id, entry) in &staged {
            if let Some(bytes) = entry {
                let at = IntentRow::committed_at_of(bytes)?;
                if at < before {
                    older.push((at, id));
                }
            }
        }
        // An overlay decides every id it holds, so the snapshot's entry for
        // one is skipped and does not count against `limit`: the overlays'
        // matches are all in `older` already.
        let mut from_snapshot = 0;
        self.snapshot
            .walk_index::<IntentRow>(COMMITTED_AT_INDEX, |key, id| {
                let at = IntentRow::committed_at_of_key(key)?;
                if at >= before {
                    return Ok(false);
                }
                if !staged.contains_key(&id) {
                    older.push((at, id));
                    from_snapshot += 1;
                }
                Ok(from_snapshot < limit)
            })?;
        older.sort_unstable();
        older.truncate(limit);
        Ok(older
            .into_iter()
            .map(|(at, id)| (Id::from_raw(id), at))
            .collect())
    }

    /// The retention sweep's other read (spec §4.4): the earliest
    /// `committed_at` of any intent record, over the snapshot, the group's
    /// writes and this transaction's, or `None` when none remains. The sweep
    /// reads it after staging its deletes, to set its next due time.
    ///
    /// The snapshot's earliest is the first entry of `IntentRow`'s
    /// `committed_at` index that no overlay decides, so it reads the entries
    /// the overlays hide (the sweep's own deletes, which are the oldest) and
    /// one more. Like `intents_committed_before` it reads no stored row.
    pub fn earliest_intent_committed_at(
        &self,
        access: &IntentAccess<'_>,
    ) -> io::Result<Option<WallTime>> {
        let IntentAccess(_) = access;
        let staged = self.staged_intents();
        let mut earliest: Option<WallTime> = None;
        for bytes in staged.values().flatten() {
            let at = IntentRow::committed_at_of(bytes)?;
            earliest = Some(earliest.map_or(at, |e| e.min(at)));
        }
        self.snapshot
            .walk_index::<IntentRow>(COMMITTED_AT_INDEX, |key, id| {
                if staged.contains_key(&id) {
                    return Ok(true);
                }
                let at = IntentRow::committed_at_of_key(key)?;
                earliest = Some(earliest.map_or(at, |e| e.min(at)));
                Ok(false)
            })?;
        Ok(earliest)
    }

    /// The intent entries the overlays hold, this transaction's over the
    /// group's: each id they decide, with its row's bytes or `None` for a
    /// delete. The sweep's reads skip the snapshot's row under each.
    fn staged_intents(&self) -> BTreeMap<u64, Option<&[u8]>> {
        let mut staged = BTreeMap::new();
        let levels = [
            self.group.and_then(|g| g.get(IntentRow::TABLE)),
            self.effects.overlay.get(IntentRow::TABLE),
        ];
        for (&(scope, id), entry) in levels.into_iter().flatten().flatten() {
            // `merge_overlay_rows`'s negative space: `put_intent` and
            // `delete_intent` stage `UNSCOPED` only.
            assert_eq!(
                scope,
                UNSCOPED,
                "table \"{}\" is not tenant-scoped but its overlay holds id {id} under scope \
                 {scope} — Tx::put_intent/Tx::delete_intent stage UNSCOPED only",
                IntentRow::TABLE
            );
            staged.insert(id, entry.as_deref());
        }
        staged
    }

    /// Whether this transaction has staged anything its commit would record:
    /// a put or delete, an enqueue, an emit, or a migration write. A read is
    /// not one. A first write's schema-version adoption row is added by
    /// `Group::stage` after the transaction returns, so it never counts here.
    pub fn has_effects(&self) -> bool {
        !self.effects.is_empty()
    }

    /// `View::get`'s read without `View`'s bounds: this transaction's own
    /// writes, then the group's, then the snapshot. Private: `View::get`
    /// (after its refusals), `Tx::get_job` and `Tx::get_intent` are its only
    /// callers.
    fn get_any<R: UnscopedRow>(&self, id: Id<R>) -> io::Result<Option<R>> {
        match self
            .effects
            .overlay
            .get(R::TABLE)
            .and_then(|t| t.get(&(UNSCOPED, id.raw())))
        {
            Some(Some(bytes)) => Ok(Some(R::decode_row(bytes)?)),
            Some(None) => Ok(None),
            None => match self
                .group
                .and_then(|g| g.get(R::TABLE))
                .and_then(|t| t.get(&(UNSCOPED, id.raw())))
            {
                Some(Some(bytes)) => Ok(Some(R::decode_row(bytes)?)),
                Some(None) => Ok(None),
                None => self.snapshot.get_any(id),
            },
        }
    }

    /// Stages a row on a SCOPED table under `scope` — the primitive
    /// `ScopedTx::put` delegates to once its scope was entered, either by
    /// `Tenant::authorize` passing or by a `TenantAdmission` — the
    /// operator's, or the platform's on a `public(S)` route.
    ///
    /// PRIVATE, and the whole seam is: `ScopedTx` is the only caller, and
    /// `Tx::open_scope`/`Tx::admit_scope` are `ScopedTx`'s only constructors,
    /// so naming a tenant requires either that tenant's own check or one of
    /// those admissions to have run. A `pub` version of this method is
    /// reachable from every handler holding a bare `&mut Tx`, which makes
    /// spec §7's exit criterion 1 false however the wrappers are written.
    ///
    /// `scope: Id<S>` with `R: Row<Scope = S>`, not a bare `u64`: "this scope
    /// value belongs to this table's tenant type" stays a compile error at the
    /// primitive itself, not only at `ScopedTx`'s wrapper. `S` is bounded only
    /// `'static` here: the one caller, `ScopedTx`, holds an `S` its
    /// constructors bounded `Tenant`, which `assert_scoped` relies on.
    fn put_in<S: 'static, R: Row<Scope = S>>(&mut self, scope: Id<S>, row: &R) {
        assert_scoped::<R>("put_in");
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        self.effects.scoped_tables.insert(R::TABLE);
        self.effects.written_as.insert((
            R::TABLE,
            std::any::type_name::<R>(),
            true,
            TypeId::of::<R>(),
        ));
        self.effects
            .overlay
            .entry(R::TABLE)
            .or_default()
            .insert((scope.raw(), row.id().raw()), Some(bytes));
    }

    /// `delete`'s scope-taking counterpart; see `put_in`.
    fn delete_in<S: 'static, R: Row<Scope = S>>(&mut self, scope: Id<S>, id: Id<R>) {
        assert_scoped::<R>("delete_in");
        self.effects.scoped_tables.insert(R::TABLE);
        self.effects.written_as.insert((
            R::TABLE,
            std::any::type_name::<R>(),
            true,
            TypeId::of::<R>(),
        ));
        self.effects
            .overlay
            .entry(R::TABLE)
            .or_default()
            .insert((scope.raw(), id.raw()), None);
    }

    /// Buffers one decode-free migration write (spec §3). `row` must
    /// already be encoded under the table's TARGET version. `scope` is
    /// `None` for an unscoped table (tag `0x04`), `Some` for a scoped one
    /// (tag `0x07`) — the caller (`Db::migrate_table`) already knows the
    /// table's own scoped-ness from `Schema`, since this method is not
    /// generic over a `Row` type and cannot ask `row_is_scoped::<R>()`
    /// itself (spec §3: this is the decode-free path). Used only by
    /// `Db::migrate_schema`'s executor — deliberately not `pub`.
    pub(crate) fn migrate_put(
        &mut self,
        table: &'static str,
        scope: Option<u64>,
        id: u64,
        row: Vec<u8>,
    ) {
        self.effects.migrate_puts.push((table, scope, id, row));
    }

    /// The one body of the enqueue family (job-tenancy spec §5–§6). `scope`
    /// is the tenant a scoped job runs in, with its tenant type's `NAME` for
    /// `Group::stage`'s refusal; it is `None` for a `global` job. The public
    /// methods' bounds decide which. This asserts that they agree with the
    /// job's own declaration, so a scoped job is never written without its
    /// tenant and a global one never with one (hard rule 4).
    fn push_enqueue<J: Job>(
        &mut self,
        scope: Option<(u64, &'static str)>,
        key: Option<String>,
        due: Option<WallTime>,
        job: J,
    ) {
        assert_eq!(
            scope.is_some(),
            TypeId::of::<J::Scope>() != TypeId::of::<crate::table::Unscoped>(),
            "contract: job \"{}\" was enqueued with tenant {:?}, but a scoped job carries \
             its tenant and a global one none — the enqueue family's bounds guarantee this, so \
             reaching here is a platform bug",
            J::NAME,
            scope.map(|(id, _)| id)
        );
        if let Some(key) = &key {
            assert!(
                !key.is_empty(),
                "contract: an `enqueue_keyed` app key names the job's external identity — it \
                 cannot be empty"
            );
        }
        let mut payload = Vec::new();
        job.encode(&mut payload);
        self.effects.enqueues.push(Enqueue {
            job: J::NAME,
            payload,
            key,
            shape: J::FINGERPRINT,
            scope: scope.map(|(id, name)| EnqueuedTenant {
                id,
                scope_type: TypeId::of::<J::Scope>(),
                scope_name: name,
            }),
            outbound: J::OUTBOUND,
            okey: None,
            due,
        });
    }

    /// Enqueues a `global` job into this transaction's record. A
    /// `#[job(scoped_by = Org)]` job does not compile here: it names a
    /// tenant, and a bare `Tx` names none (`NoJobTenant`'s note says where to
    /// enqueue it instead).
    pub fn enqueue<J: UnscopedJob>(&mut self, job: J) {
        self.push_enqueue(None, None, None, job);
    }

    /// Enqueues a `global` job due at `at`: the dispatcher does not run it
    /// before that wall time, and a time already past is due at once. The
    /// record is the timed enqueue (tag `0x0e`). There is no keyed or
    /// cross-tenant timed variant yet.
    pub fn enqueue_at<J: UnscopedJob>(&mut self, at: WallTime, job: J) {
        self.push_enqueue(None, None, Some(at), job);
    }

    /// `enqueue_at` for `delay` after this transaction's time (`tx.now()`,
    /// so it refuses with `now()`'s text when the transaction has none). The
    /// due time saturates at the far future rather than overflowing.
    pub fn enqueue_after<J: UnscopedJob>(&mut self, delay: std::time::Duration, job: J) {
        let at = self.due_after(delay);
        self.push_enqueue(None, None, Some(at), job);
    }

    /// From an `on_dead` hook: resends the dead job's own request as a new
    /// Pending job due at `at`: its name, payload bytes and shape, and for an
    /// outbound job the key every call of the dead job was sent under, copied
    /// and never drawn, so a remote that honours keys applies the effect once
    /// whichever timeline calls first (DECISIONS §14). It takes no payload
    /// and no key: it consumes the `Dead`, so one Dead makes one re-issue, and
    /// a re-issued job that dies again hands its own `Dead` with the same key.
    /// A pure job's re-issue carries no key. It carries the dead row's app key
    /// (`enqueue_keyed`'s), which is never deduped on. The record is the timed
    /// enqueue (tag `0x0e`).
    ///
    /// # Panics
    ///
    /// For a scoped record, unless this transaction opened that tenant: it
    /// is re-issued from its own `on_dead`, whose `ScopedTx` is that tenant.
    pub fn reissue_at<J: Job>(&mut self, at: WallTime, dead: crate::job::Dead<'_, J>) {
        let record = dead.record;
        assert_eq!(
            record.scope.is_some(),
            TypeId::of::<J::Scope>() != TypeId::of::<crate::table::Unscoped>(),
            "contract: a Dead record of job \"{}\" {} a tenant, but a scoped job carries its \
             tenant and a global one none — the record is made from the row of this job, so \
             reaching here is a platform bug; make it from the job's own row (`DeadRecord::from_row` \
             inside the dispatcher, or a hand-built row that matches the job's tenancy)",
            J::NAME,
            if record.scope.is_some() {
                "names"
            } else {
                "lacks"
            }
        );
        let scope = record.scope.map(|id| {
            let opened = self
                .opened_scope
                .filter(|o| o.0 == TypeId::of::<J::Scope>() && o.3 == id);
            let Some(opened) = opened else {
                panic!(
                    "contract: a re-issue of scoped job \"{}\" must stay in tenant {id}, the \
                     one its Dead record names — re-issue it from its own on_dead, whose \
                     ScopedTx is that tenant",
                    J::NAME
                );
            };
            EnqueuedTenant {
                id,
                scope_type: opened.0,
                scope_name: opened.1,
            }
        });
        assert_eq!(
            record.outbound_key.is_some(),
            J::OUTBOUND,
            "contract: a Dead record of job \"{}\" has OUTBOUND = {} but {} a key — the \
             record is made from the row of this job, which carries a key exactly when it is \
             outbound; make it from that job's own row, so a pure job's record has no key and an \
             outbound job's has its minted one",
            J::NAME,
            J::OUTBOUND,
            if record.outbound_key.is_some() {
                "carries"
            } else {
                "lacks"
            }
        );
        self.effects.enqueues.push(Enqueue {
            job: J::NAME,
            payload: record.payload,
            key: record.key,
            shape: J::FINGERPRINT,
            scope,
            outbound: J::OUTBOUND,
            okey: record.outbound_key,
            due: Some(at),
        });
    }

    /// `reissue_at` for `delay` after this transaction's time (`tx.now()`,
    /// which refuses with its own text when the transaction has none). The
    /// due time saturates at the far future.
    pub fn reissue_after<J: Job>(
        &mut self,
        delay: std::time::Duration,
        dead: crate::job::Dead<'_, J>,
    ) {
        let at = self.due_after(delay);
        self.reissue_at(at, dead);
    }

    fn due_after(&self, delay: std::time::Duration) -> WallTime {
        let delay = u64::try_from(delay.as_nanos()).unwrap_or(u64::MAX);
        WallTime::from_nanos(self.now().as_nanos().saturating_add(delay))
    }

    /// Enqueues with a key: the app's own identity for the job, carried on
    /// its row and never deduped on. Not the outbound idempotency key: that
    /// one the platform mints (outbound-effects spec §6). Inside the
    /// deterministic boundary the key means nothing — exactly-once state effects
    /// are structural, so the platform neither indexes nor dedupes on it.
    pub fn enqueue_keyed<J: UnscopedJob>(&mut self, key: impl Into<String>, job: J) {
        self.push_enqueue(None, Some(key.into()), None, job);
    }

    /// The declared fan-out (job-tenancy spec §2 R5): enqueues a scoped job
    /// into the tenant `scope` names, from a route or job that declared
    /// `cross_tenant`. The token is the declaration, so one inventory,
    /// `describe`'s `cross_tenant=true`, answers "what reaches every tenant
    /// here", by reads and by fan-out. The job runs in `scope` exactly as if
    /// it had been enqueued from inside it.
    ///
    /// The job is taken in argument position (`impl Job`) so that `S` is the
    /// only nameable type parameter: `NoJobTenant`'s note teaches
    /// `tx.enqueue_in::<Org>(scope, job, cap)`, which a second named parameter
    /// would make E0107 (job-tenancy spec amendment A13).
    pub fn enqueue_in<S: Tenant>(
        &mut self,
        scope: Id<S>,
        job: impl Job<Scope = S>,
        cap: &CrossTenant<'_>,
    ) {
        let CrossTenant(_) = cap;
        self.push_enqueue(Some((scope.raw(), S::NAME)), None, None, job);
    }

    /// The one body of the emit family (tenancy-completion spec §6). `scope`
    /// is the tenant a scoped event belongs to, and `None` for a `global`
    /// one. The public methods' bounds decide which, and this asserts that
    /// they agree with the event's own declaration. A scoped event is never
    /// recorded without its tenant, where every global feed would receive it,
    /// and a global one never with one (hard rule 4) — `push_enqueue`'s
    /// assert, for the other effect that carries a tenant.
    fn push_emit<Ev: Event>(&mut self, scope: Option<u64>, key: Option<String>, event: Ev) {
        assert_eq!(
            scope.is_some(),
            TypeId::of::<Ev::Scope>() != TypeId::of::<crate::table::Unscoped>(),
            "contract: event \"{}\" was emitted with tenant {scope:?}, but a scoped event \
             carries its tenant and a global one none — the emit family's bounds guarantee \
             this, so reaching here is a platform bug",
            Ev::NAME
        );
        let mut payload = Vec::new();
        event.encode(&mut payload);
        self.effects.emits.push(Emit {
            event: Ev::NAME,
            payload,
            key,
            shape: Ev::FINGERPRINT,
            scope,
        });
    }

    /// Emits a `global` event into this transaction's record (tag `0x09`). A
    /// `#[event(scoped_by = Org)]` event does not compile here: it belongs to
    /// a tenant, and a bare `Tx` names none (`NoEventTenant`'s note says
    /// where to emit it instead).
    pub fn emit<Ev: UnscopedEvent>(&mut self, event: Ev) {
        const { refuse_global_event_shape(Ev::FINGERPRINT, Ev::PAYLOAD_FINGERPRINT) };
        self.push_emit(None, None, event);
    }

    /// `emit`, with an app key: an exact-match narrowing filter that
    /// `Subscription::key` selects on (a per-user feed, say). Never a tenant.
    /// A tenant is an event's declared scope, recorded apart from any key
    /// (tenancy-completion spec §2.3).
    pub fn emit_keyed<Ev: UnscopedEvent>(&mut self, key: impl Into<String>, event: Ev) {
        const { refuse_global_event_shape(Ev::FINGERPRINT, Ev::PAYLOAD_FINGERPRINT) };
        self.push_emit(None, Some(key.into()), event);
    }
}

/// One table's staged writes, as both overlay levels hold them.
type TableOverlay = BTreeMap<(u64, u64), Option<Vec<u8>>>;

/// Applies one overlay level's entries for ONE scope onto a merged read,
/// keyed by bare id. The `entry_scope != scope` skip is the whole of spec
/// §2's overlay rule on the read side: `self.group` is the BATCH-level
/// overlay, shared by every transaction in the batch, so it holds other
/// tenants' staged rows and tombstones. Merging it by bare id makes tenant
/// B's row 7 overwrite tenant A's row 7 in A's own scan, and B's tombstone
/// for row 7 delete A's row 7 out of A's own scan — both endorsed by the
/// types, since the call is `ScopedTx<A>::scan`. Filtering has to happen
/// BEFORE the merge: `(scope, id)` iterates in scope order, so the highest
/// scope would win a merge-then-hope-ordering-saves-you.
///
/// One function rather than a loop per call site because the six call sites
/// (txn overlay and group overlay, for `scan`/`scan_from`, scoped and not)
/// differ only in their inputs — and a copy of this loop that forgot the
/// filter is a silent cross-tenant read, which is exactly the drift a
/// shared function makes unrepresentable.
fn merge_overlay_rows<R: Row>(
    merged: &mut BTreeMap<u64, R>,
    overlay: Option<&TableOverlay>,
    scope: u64,
    from_id: u64,
) -> io::Result<()> {
    let Some(overlay) = overlay else {
        return Ok(());
    };
    let scoped = crate::table::row_is_scoped::<R>();
    for (&(entry_scope, id), entry) in overlay {
        if scoped {
            if entry_scope != scope {
                continue;
            }
        } else {
            // Negative space (hard rule 4): an unscoped table's overlay is
            // written only by `Tx::put`/`Tx::delete` (both `R: WritableRow`),
            // `Tx::settle_job`, `Tx::put_schema_version`, the SchemaVersion
            // adoption row and `Tx::put_intent`/`Tx::delete_intent`, all of
            // which stage `UNSCOPED`. A skip here would turn a staging bug
            // into a silently missing row instead of a loud one.
            assert_eq!(
                entry_scope,
                UNSCOPED,
                "table \"{}\" is not tenant-scoped but its overlay holds id {id} under scope \
                 {entry_scope} — Tx::put/Tx::delete stage UNSCOPED only",
                R::TABLE
            );
        }
        if id < from_id {
            continue;
        }
        match entry {
            Some(bytes) => {
                merged.insert(id, R::decode_row(bytes)?);
            }
            None => {
                merged.remove(&id);
            }
        }
    }
    Ok(())
}

/// `merge_overlay_rows` for an index read: the overlay overrides the
/// snapshot for an id either way — a tombstone, or a row whose indexed key
/// may no longer match — so every surviving entry is removed first and
/// re-inserted only if it still matches `wanted`. Same scope filter, same
/// reason.
fn merge_overlay_by_index<R: Row>(
    merged: &mut BTreeMap<u64, R>,
    overlay: Option<&TableOverlay>,
    scope: u64,
    index: &IndexDef<R>,
    wanted: &[u8],
) -> io::Result<()> {
    let Some(overlay) = overlay else {
        return Ok(());
    };
    let scoped = crate::table::row_is_scoped::<R>();
    for (&(entry_scope, id), entry) in overlay {
        if scoped {
            if entry_scope != scope {
                continue;
            }
        } else {
            assert_eq!(
                entry_scope,
                UNSCOPED,
                "table \"{}\" is not tenant-scoped but its overlay holds id {id} under scope \
                 {entry_scope} — Tx::put/Tx::delete stage UNSCOPED only",
                R::TABLE
            );
        }
        merged.remove(&id);
        if let Some(bytes) = entry {
            let row = R::decode_row(bytes)?;
            let mut row_key = Vec::new();
            (index.key)(&row, &mut row_key);
            if row_key == wanted {
                merged.insert(id, row);
            }
        }
    }
    Ok(())
}

/// The named index on `R`, or a panic naming the table and the fix — the
/// lookup `scan_by`/`scan_by_in` share.
fn index_on<R: Row>(index_name: &str) -> &'static IndexDef<R> {
    R::INDEXES
        .iter()
        .find(|i| i.name == index_name)
        .unwrap_or_else(|| {
            panic!(
                "no index named \"{index_name}\" on table {} — declare it with #[index] (check \
                 the field's index name)",
                R::TABLE
            )
        })
}

impl View for Tx<'_> {
    fn get<R: UnscopedRow + ReadableBy<Self>>(&self, id: Id<R>) -> io::Result<Option<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.refuse_read_as::<R>("Tx::get")?;
        self.get_any(id)
    }

    fn scan<R: UnscopedRow + ReadableBy<Self>>(&self) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.refuse_read_as::<R>("Tx::scan")?;
        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self.snapshot.scan_any::<R>()? {
            merged.insert(row.id().raw(), row);
        }
        merge_overlay_rows(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            UNSCOPED,
            0,
        )?;
        merge_overlay_rows(&mut merged, self.effects.overlay.get(R::TABLE), UNSCOPED, 0)?;
        Ok(merged.into_values().collect())
    }

    fn scan_by<R: UnscopedRow + ReadableBy<Self>>(
        &self,
        index_name: &str,
        key: &impl Codec,
    ) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.refuse_read_as::<R>("Tx::scan_by")?;
        let index = index_on::<R>(index_name);
        let mut wanted = Vec::new();
        key.encode(&mut wanted);

        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self.snapshot.scan_by_any::<R>(index_name, key)? {
            merged.insert(row.id().raw(), row);
        }
        merge_overlay_by_index(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            UNSCOPED,
            index,
            &wanted,
        )?;
        merge_overlay_by_index(
            &mut merged,
            self.effects.overlay.get(R::TABLE),
            UNSCOPED,
            index,
            &wanted,
        )?;
        Ok(merged.into_values().collect())
    }

    fn scan_from<R: UnscopedRow + ReadableBy<Self>>(
        &self,
        from_id: u64,
        limit: usize,
    ) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.refuse_read_as::<R>("Tx::scan_from")?;
        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self.snapshot.scan_any::<R>()? {
            if row.id().raw() >= from_id {
                merged.insert(row.id().raw(), row);
            }
        }
        merge_overlay_rows(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            UNSCOPED,
            from_id,
        )?;
        merge_overlay_rows(
            &mut merged,
            self.effects.overlay.get(R::TABLE),
            UNSCOPED,
            from_id,
        )?;
        Ok(merged.into_values().take(limit).collect())
    }
}

/// The scope-taking reads: `View`'s four methods, bounded to ONE tenant of
/// ONE scoped table, over the same txn -> group -> snapshot order. PRIVATE,
/// like `put_in`/`delete_in`: `ScopedTx` below is the only caller, and
/// `Tx::open_scope`/`Tx::admit_scope` are `ScopedTx`'s only constructors, so
/// naming a tenant requires either that tenant's own `Tenant::authorize` to
/// have passed, or an admission in its place — the operator's, or the
/// platform's on a `public(S)` route. `Id<S>` with `R: Row<Scope = S>` — see
/// `put_in`.
///
/// Each asserts `row_is_scoped::<R>()` (`assert_scoped`, hard rule 4,
/// negative space): the type system rules out a scope/table mismatch, and
/// `ScopedTx`'s constructors rule out a scope marker, so an unscoped table
/// read through here would mean a seam was reopened. It would find no
/// overlay entries and then open a physical table the unscoped write path
/// never creates — a wrong answer, not an error.
impl Tx<'_> {
    /// Amendment A18: a read goes through the `Row` type the `Schema`
    /// registered for its table, compared by `TypeId`, as `Group::stage`
    /// holds a put or delete to. `Tx`'s own `View` reads call it too: before
    /// commit they read the batch's overlays, where an unscoped type's key
    /// `(UNSCOPED, id)` is tenant 0's. Checked before the read, so a refused read
    /// returns no row. A table the `Schema` does not register is not checked:
    /// no registered type is there to read as.
    fn refuse_read_as<R: Row>(&self, read: &str) -> io::Result<()> {
        let Some(ops) = self.schema.tables.get(R::TABLE) else {
            return Ok(());
        };
        if ops.row_type == TypeId::of::<R>() {
            return Ok(());
        }
        let (table, registered, reader) = (R::TABLE, ops.row_name, std::any::type_name::<R>());
        Err(io::Error::other(TableReadRefusal(Refusal(format!(
            "table \"{table}\" is registered as `{registered}`, but this transaction read it \
             through `{reader}` ({read}) — two Row types declare TABLE = \"{table}\", and a read \
             keys on the table name and the raw tenant id, so it returns the registered type's \
             rows, from the registered scope type's tenant of the same id when the two types' \
             scoped_by differ; the read was refused and returned nothing — read `{registered}` \
             instead, or give `{reader}` a table name of its own (a #[table] type's table name \
             is its struct name)"
        )))))
    }

    fn get_in<S: 'static, R: Row<Scope = S>>(
        &self,
        scope: Id<S>,
        id: Id<R>,
    ) -> io::Result<Option<R>> {
        assert_scoped::<R>("get_in");
        self.refuse_read_as::<R>("ScopedTx::get")?;
        let key = (scope.raw(), id.raw());
        match self.effects.overlay.get(R::TABLE).and_then(|t| t.get(&key)) {
            Some(Some(bytes)) => Ok(Some(R::decode_row(bytes)?)),
            Some(None) => Ok(None),
            None => match self
                .group
                .and_then(|g| g.get(R::TABLE))
                .and_then(|t| t.get(&key))
            {
                Some(Some(bytes)) => Ok(Some(R::decode_row(bytes)?)),
                Some(None) => Ok(None),
                None => self.snapshot.get_scoped(scope.raw(), id),
            },
        }
    }

    fn scan_in<S: 'static, R: Row<Scope = S>>(&self, scope: Id<S>) -> io::Result<Vec<R>> {
        assert_scoped::<R>("scan_in");
        self.refuse_read_as::<R>("ScopedTx::scan")?;
        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self.snapshot.scan_scoped::<R>(scope.raw())? {
            merged.insert(row.id().raw(), row);
        }
        merge_overlay_rows(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            scope.raw(),
            0,
        )?;
        merge_overlay_rows(
            &mut merged,
            self.effects.overlay.get(R::TABLE),
            scope.raw(),
            0,
        )?;
        Ok(merged.into_values().collect())
    }

    fn scan_by_in<S: 'static, R: Row<Scope = S>>(
        &self,
        scope: Id<S>,
        index_name: &str,
        key: &impl Codec,
    ) -> io::Result<Vec<R>> {
        assert_scoped::<R>("scan_by_in");
        self.refuse_read_as::<R>("ScopedTx::scan_by")?;
        let index = index_on::<R>(index_name);
        let mut wanted = Vec::new();
        key.encode(&mut wanted);

        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self
            .snapshot
            .scan_by_scoped::<R>(scope.raw(), index_name, key)?
        {
            merged.insert(row.id().raw(), row);
        }
        merge_overlay_by_index(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            scope.raw(),
            index,
            &wanted,
        )?;
        merge_overlay_by_index(
            &mut merged,
            self.effects.overlay.get(R::TABLE),
            scope.raw(),
            index,
            &wanted,
        )?;
        Ok(merged.into_values().collect())
    }

    fn scan_from_in<S: 'static, R: Row<Scope = S>>(
        &self,
        scope: Id<S>,
        from_id: u64,
        limit: usize,
    ) -> io::Result<Vec<R>> {
        assert_scoped::<R>("scan_from_in");
        self.refuse_read_as::<R>("ScopedTx::scan_from")?;
        let mut merged: BTreeMap<u64, R> = BTreeMap::new();
        for row in self.snapshot.scan_scoped::<R>(scope.raw())? {
            if row.id().raw() >= from_id {
                merged.insert(row.id().raw(), row);
            }
        }
        merge_overlay_rows(
            &mut merged,
            self.group.and_then(|g| g.get(R::TABLE)),
            scope.raw(),
            from_id,
        )?;
        merge_overlay_rows(
            &mut merged,
            self.effects.overlay.get(R::TABLE),
            scope.raw(),
            from_id,
        )?;
        Ok(merged.into_values().take(limit).collect())
    }
}

/// The `row_is_scoped` guard shared by the six scope-taking primitives and
/// `AllTenants::scan`. Negative space: each one's `S` is a `Tenant`, because
/// `ScopedTx`'s only constructors (`open_scope`, `admit_scope`) and
/// `Tx::across_tenants` bound it so, and the scope markers `Unscoped` and
/// `PlatformOwned` implement no `Tenant`, nor can an app's impl give them one
/// (both types and the trait are this crate's).
fn assert_scoped<R: Row>(method: &str) {
    assert!(
        crate::table::row_is_scoped::<R>(),
        "Tx::{method}: table \"{}\" has `Row::Scope = {}`, a scope marker and not a tenant type, \
         but reached a primitive bounded to one tenant type's tenants — every caller's scope \
         type is a `Tenant` and no scope marker implements one, so this is a charpente bug, \
         not an app's",
        R::TABLE,
        std::any::type_name::<R::Scope>()
    );
}

// ---------------------------------------------------------------- scopes

/// The app's own membership check for a tenant scope: "may this caller act
/// as this tenant?" (spec §1). `#[table(scoped_by = Org)]` requires an impl
/// for `Org` — enforced through the macros' `tenant_name::<S>()` call,
/// whose bound is `TenantScope` (tenancy-completion plan amendment A7).
/// `#[table(version = …)]` requires a `TableMigration` impl by a const
/// assert instead (DESIGN §3).
///
/// Generic over `Who` and `Error` because the deterministic core cannot name
/// `charpente::auth::Principal` or `charpente::http::ApiError` — DESIGN §8
/// keeps auth at the platform edge and there is no reverse dependency
/// (ruling R2, amended by R45). An app writes the platform's specialization,
/// `charpente::TenantScope` (`Who = Principal`, `Error = ApiError`), which is
/// blanket-implemented for every such impl and carries the house diagnostic.
///
/// A tenant type names itself with `NAME`, as a table does with `TABLE`.
/// That is a declared identity, never the compiler's printer: `type_name`
/// cuts a generic at the wrong place and cannot tell two types spelled alike
/// apart (tenancy-completion spec §4). No two tenant types of one app may
/// share a `NAME`: `App` refuses them, and an empty `NAME`, when it mounts them.
///
/// The platform calls `authorize` in exactly one place, `Tx::open_scope`
/// below, and only with a principal — and never DERIVES a scope: the tenant
/// is named by the app at the one `tx.scope::<S>(…)` line and nowhere else,
/// and no key is ever parsed back into one (the standing `emit_keyed`
/// ruling, DESIGN.md §6).
/// What it records of a scope is its raw id — beside a scoped enqueue
/// (`0x0a`) and a scoped emit (`0x0b`), apart from any app key
/// (tenancy-completion spec §6) — recording out, never resolving in.
pub trait Tenant: Sized + 'static {
    /// This tenant type's identity: persisted inside every scoped job's and
    /// scoped event's fingerprint, and rendered wherever a scope type is
    /// named. Renaming it is a change of identity, as renaming a table's
    /// `TABLE` is.
    const NAME: &'static str;
    /// Whoever is asking. `?Sized` so an app can key membership on an
    /// unsized witness (a `str` subject) as readily as on a struct.
    type Who: ?Sized;
    /// The refusal an app returns; `open_scope` returns it unchanged.
    type Error;

    /// Asked only about a real `who`: there is no `None` to pass
    /// (job-tenancy spec §3). A way into a scope with no one to ask about is
    /// declared instead: `Tx::admit_scope`, whose `TenantAdmission` only a
    /// `Group` mints.
    fn authorize(tx: &Tx<'_>, who: &Self::Who, scope: Id<Self>) -> Result<(), Self::Error>;
}

/// A scoped job's fingerprint (tenancy-completion spec §4): the payload's field
/// fold `fold`, which is `#[job]`'s fingerprint for a `global` job (FNV-1a over
/// `name\0<type tokens>\0` per field), continued over `#scoped_by\0`, the tenant
/// type's `NAME` and `\0`. FNV-1a is streaming, so this is one hash over the
/// concatenated bytes. A tenant type whose `NAME` is the `scoped_by` path's one
/// identifier therefore fingerprints exactly as the path's rendering did (plan
/// amendment A4). A `const fn`, so `#[job]` can emit `FINGERPRINT` as a constant
/// over `Tenant::NAME`, which macro expansion cannot read. No identifier begins
/// with `#`, so no field list can produce the suffix.
pub const fn scoped_fingerprint(fold: u64, tenant: &str) -> u64 {
    fnv_continue(
        fnv_continue(fnv_continue(fold, b"#scoped_by\0"), tenant.as_bytes()),
        b"\0",
    )
}

/// FNV-1a continued over `bytes` — the one mixer both fingerprint folds use.
const fn fnv_continue(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x100000001b3);
        i += 1;
    }
    hash
}

/// An outbound job's fingerprint (outbound-effects spec R8): its fingerprint
/// as a pure job, continued over `#outbound\0`. Declaring or removing
/// `outbound` is therefore a shape change, refused while Pending jobs of the
/// old shape exist, by the existing refusal and with its existing fix. The
/// host is not folded in: a minted key is host-agnostic. No identifier begins
/// with `#`, so no field list can produce the suffix.
pub const fn outbound_fingerprint(fingerprint: u64) -> u64 {
    fnv_continue(fingerprint, b"#outbound\0")
}

/// The scoped emit and subscribe sites' check (tenancy-completion spec §6):
/// an event scoped by `S` is recorded under its payload's fold mixed with
/// `S`'s `NAME`, and nothing else. `ScopedTx::emit`/`emit_keyed`,
/// `Subscribe::subscription` and `TenantFeed::and` evaluate it in a `const`
/// block per event type, with `S` from their own bound. A hand-written
/// `impl Event` that copies another tenant type's `NAME` and `FINGERPRINT`
/// under its own `type Scope` therefore fails the build, where it would
/// otherwise read or write that type's feed at every raw id the two types
/// share. Jobs refuse the like at `Group::stage` against the mounted def;
/// events cannot, because delivery deliberately has no registry (realtime
/// spec §3). Post-monomorphization, like `refuse_platform_read`. Public only
/// because the platform crate's subscribe sites evaluate it too.
#[doc(hidden)]
pub const fn refuse_scoped_event_shape(fingerprint: u64, payload: u64, tenant: &str) {
    if fingerprint != scoped_fingerprint(payload, tenant) {
        panic!(
            "contract: a scoped event's recorded shape is its payload's field fold mixed with its \
             declared tenant's NAME — `FINGERPRINT == scoped_fingerprint(PAYLOAD_FINGERPRINT, \
             <S as Tenant>::NAME)` for an event scoped by `S` — and this event's is not; the \
             likely causes are a hand-written `impl Event` that states `FINGERPRINT` but not \
             `PAYLOAD_FINGERPRINT`, which then defaults to `FINGERPRINT` (a scoped event states \
             both), or one whose `FINGERPRINT` was copied from another event type, or whose \
             `type Scope` names another tenant than the one its `FINGERPRINT` mixes, either of \
             which would let its rows read as another tenant type's event; fix: derive it with \
             `#[event(scoped_by = S)]`, or set `PAYLOAD_FINGERPRINT` to its fields' fold and \
             `FINGERPRINT` to `charpente::core::db::scoped_fingerprint(Self::PAYLOAD_FINGERPRINT, \
             <S as Tenant>::NAME)` (docs/GUIDE.md §11, \"An event's tenancy\")"
        );
    }
}

/// `refuse_scoped_event_shape`'s twin at the global sites, `Tx::emit`/
/// `emit_keyed` and `Subscription::of`/`and`: a global event is recorded
/// under its payload's fold alone, so `FINGERPRINT` equals
/// `PAYLOAD_FINGERPRINT`, which is its default.
#[doc(hidden)]
pub const fn refuse_global_event_shape(fingerprint: u64, payload: u64) {
    if fingerprint != payload {
        panic!(
            "contract: a global event's recorded shape is its payload's field fold alone — \
             `FINGERPRINT == PAYLOAD_FINGERPRINT` for an event whose `type Scope` is \
             `Unscoped` — and this event's two differ, so its rows would read as another event \
             type's; the likely cause is a hand-written `impl Event` whose `FINGERPRINT` was \
             copied from a scoped event, or whose `type Scope` was changed to `Unscoped` and \
             its `FINGERPRINT` was not; fix: derive it with `#[event(global)]`, or set \
             `FINGERPRINT` to its fields' fold and drop `PAYLOAD_FINGERPRINT`, which defaults \
             to it (docs/GUIDE.md §11, \"An event's tenancy\")"
        );
    }
}

impl<'a> Tx<'a> {
    /// The one body both scope constructors share (job-tenancy spec §3). The
    /// one-scope contract is checked FIRST, because it is decidable without
    /// asking anyone: a second tenant on this transaction gets no handle
    /// whatever `admit` would answer, so the app's `authorize` — and any
    /// audit entry or side effect it performs — is never invoked for a scope
    /// no handle is issued for.
    fn enter_scope<S: Tenant, E>(
        &mut self,
        scope: Id<S>,
        admit: impl FnOnce(&Tx<'a>) -> Result<(), E>,
    ) -> Result<ScopedTx<'_, 'a, S>, E> {
        let opening = (
            TypeId::of::<S>(),
            S::NAME,
            std::any::type_name::<S>(),
            scope.raw(),
        );
        if let Some(prev) = self.opened_scope {
            assert!(
                (prev.0, prev.3) == (opening.0, opening.3),
                "contract: a transaction opens ONE tenant scope (spec §8) — this one already \
                 opened `{}` {} ({}) and is now asked for `{}` {} ({}); run the second \
                 tenant's work in its own transaction",
                prev.1,
                prev.3,
                prev.2,
                opening.1,
                opening.3,
                opening.2
            );
        }
        admit(self)?;
        self.opened_scope = Some(opening);
        Ok(ScopedTx { tx: self, scope })
    }

    /// Opens a tenant scope on a member's word: `S::authorize` runs, and its
    /// refusal is returned unchanged. With `admit_scope` below, the only
    /// constructors of `ScopedTx` — the only route to the six scope-taking
    /// primitives above, which are private.
    ///
    /// Apps call `tx.scope::<Org>(org, ctx)?` (`charpente::Scoped`), which
    /// delegates here with the request's principal as `who` — or to
    /// `admit_scope` on a route declared `public(S)`, or to a 401 for a
    /// caller with no credential (job-tenancy spec §4). The name differs
    /// because an inherent method shadows an extension trait's method of the
    /// same name, and the app-facing spelling is the one with the `Ctx`.
    ///
    /// `open_scope` is generic over `Who` (this trait's own `type Who`), so
    /// this rule is about the platform's own path, `Who = Principal`: `who`
    /// is whoever the app is asking about, and `tx.scope` passes the
    /// request's principal. An app holds no other: `Principal` is not
    /// `Clone`, so the `&Principal` a request's `Ctx` lends cannot outlive
    /// that request, and no principal parked by an earlier request reaches
    /// this call (tenancy-completion amendment A19). A caller with no
    /// principal has no business here — it enters by a declaration
    /// (`admit_scope`), or not at all. A scope type with a different `Who` (a
    /// `Who = str` asker, say) names its own caller its own way; operator
    /// code with no principal at all is an ordinary `who` for one of those.
    ///
    /// # Panics
    ///
    /// A transaction opens ONE scope (spec §8). A second `open_scope` or
    /// `admit_scope` naming a different tenant — including one reached
    /// through `ScopedTx`'s `DerefMut` — is a contract violation, not a
    /// cross-tenant write. Re-opening the SAME scope is a no-op.
    pub fn open_scope<S: Tenant>(
        &mut self,
        scope: Id<S>,
        who: &S::Who,
    ) -> Result<ScopedTx<'_, 'a, S>, S::Error> {
        self.enter_scope(scope, |tx| S::authorize(tx, who, scope))
    }

    /// Opens a tenant scope on the operator's word, with no
    /// `Tenant::authorize` (job-tenancy spec §7): the `TenantAdmission` is
    /// the proof that the holder of a `Group` — whoever holds the `Db` —
    /// admitted this transaction, and there is no principal to ask about.
    /// The one-scope contract and the handle are exactly `open_scope`'s: the
    /// two share one body.
    ///
    /// # Panics
    ///
    /// As `open_scope`: a second, different tenant on one transaction.
    pub fn admit_scope<S: Tenant>(
        &mut self,
        scope: Id<S>,
        admission: &TenantAdmission<'_>,
    ) -> ScopedTx<'_, 'a, S> {
        let TenantAdmission(_) = admission;
        let Ok(scoped) = self.enter_scope(scope, |_| Ok::<(), std::convert::Infallible>(()));
        scoped
    }
}

/// A transaction narrowed to one tenant of one scope type — the only handle
/// an app has on a scoped table (spec §1). `Tx::open_scope` and
/// `Tx::admit_scope` are its only two constructors (job-tenancy spec §3): the
/// former runs `S::authorize` before handing one back, the latter takes a
/// `TenantAdmission` that only a `Group` mints — the operator's standing, or
/// the platform's own on a `public(S)` route, never a handler's. Either way
/// there is no second way to reach a scoped row and no way to reach one
/// without the tenant's own membership check, or one of those admissions in
/// its place, having run.
///
/// Two lifetimes, not one. `'t` is the borrow of the transaction; `'a` is
/// the transaction's own borrow of the snapshot it reads from. They cannot
/// be collapsed: `&'t mut Tx<'a>` is invariant in `'a`, so a handler holding
/// `&'t mut Tx<'a>` (with `'a` strictly longer, since the snapshot outlives
/// the transaction) can never produce the `&'t mut Tx<'t>` a single-lifetime
/// `ScopedTx<'t>` would need. Handlers write `tx.scope::<Org>(org, ctx)?`
/// and never name either.
///
/// `Deref`/`DerefMut` to `Tx` are required, not conveniences: opening a
/// scope must not lock a handler out of unscoped tables (spec §1). Method
/// resolution does NOT fall through the deref when an inherent method of the
/// same name exists but its bound fails, so an unscoped access from inside a
/// scope is written through an explicit deref:
///
/// ```ignore
/// let tx = tx.scope::<Org>(org, ctx)?;
/// tx.scan::<Invoice>()?;      // scoped:   Invoice is scoped_by = Org
/// (*tx).scan::<Region>()?;    // unscoped: Region has no tenant
/// ```
///
/// What the deref does NOT reopen is the seam: `put_in`/`delete_in`/
/// `get_in`/`scan_in`/`scan_by_in`/`scan_from_in` are private to this
/// module, so `(*tx)` reaches unscoped tables and a second `open_scope`
/// (which authorizes, and which the one-scope assert bounds) — never another
/// tenant's rows.
pub struct ScopedTx<'t, 'a, S> {
    tx: &'t mut Tx<'a>,
    scope: Id<S>,
}

impl<'a, S: 'static> ScopedTx<'_, 'a, S> {
    /// The tenant every read and write on this handle is bounded to (R18:
    /// the scope is explicit, and this field is its source). Also the reason
    /// a scope cannot be nested: this shadows the `Scoped::scope` the deref
    /// would otherwise reach, and spec §8 rules nested scopes out.
    pub fn scope(&self) -> Id<S> {
        self.scope
    }

    /// This tenant's row of `R` with this id. The `const` block in each of
    /// the four reads is `Tx`'s (amendment A13): a scoped row type whose
    /// `TABLE` borrows a platform table's name is refused at build, as its
    /// `put` and `delete` are.
    pub fn get<R: Row<Scope = S>>(&self, id: Id<R>) -> io::Result<Option<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.tx.get_in(self.scope, id)
    }

    /// Every row of `R` belonging to this tenant, in id order.
    pub fn scan<R: Row<Scope = S>>(&self) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.tx.scan_in(self.scope)
    }

    /// Exact-match secondary index lookup within this tenant, in id order.
    pub fn scan_by<R: Row<Scope = S>>(
        &self,
        index_name: &str,
        key: &impl Codec,
    ) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.tx.scan_by_in(self.scope, index_name, key)
    }

    /// This tenant's rows with `id >= from_id`, in id order, at most `limit`.
    pub fn scan_from<R: Row<Scope = S>>(&self, from_id: u64, limit: usize) -> io::Result<Vec<R>> {
        const { refuse_platform_read(R::TABLE) };
        self.tx.scan_from_in(self.scope, from_id, limit)
    }

    /// Stages a row of this tenant. The `const` block is `Tx::put`'s: a row
    /// type whose `TABLE` borrows a platform table's name is refused here too.
    pub fn put<R: Row<Scope = S>>(&mut self, row: &R) {
        const { refuse_platform_table(R::TABLE) };
        self.tx.put_in(self.scope, row)
    }

    pub fn delete<R: Row<Scope = S>>(&mut self, id: Id<R>) {
        const { refuse_platform_table(R::TABLE) };
        self.tx.delete_in(self.scope, id)
    }

    /// Emits an event scoped by this tenant's type, recorded with this tenant
    /// (tag `0x0b`), so only this tenant's feed receives it
    /// (tenancy-completion spec §6). This shadows `Tx::emit` the way
    /// `enqueue` shadows `Tx::enqueue`. A `global` event emitted inside a
    /// scope is written `(*tx).emit(event)` in a handler that owns its
    /// `ScopedTx`, and `(**tx).emit(event)` in a scoped job's `run`, which
    /// holds `&mut ScopedTx`. The `const` block checks that the event's
    /// `FINGERPRINT` mixes this tenant type's `NAME`
    /// (`refuse_scoped_event_shape`).
    pub fn emit<Ev: Event<Scope = S>>(&mut self, event: Ev)
    where
        S: Tenant,
    {
        const { refuse_scoped_event_shape(Ev::FINGERPRINT, Ev::PAYLOAD_FINGERPRINT, S::NAME) };
        let scope = self.scope.raw();
        self.tx.push_emit(Some(scope), None, event);
    }

    /// `emit`, with `Tx::emit_keyed`'s app key. The tenant is still this
    /// scope, recorded beside the key, never in it.
    pub fn emit_keyed<Ev: Event<Scope = S>>(&mut self, key: impl Into<String>, event: Ev)
    where
        S: Tenant,
    {
        const { refuse_scoped_event_shape(Ev::FINGERPRINT, Ev::PAYLOAD_FINGERPRINT, S::NAME) };
        let scope = self.scope.raw();
        self.tx.push_emit(Some(scope), Some(key.into()), event);
    }

    /// Enqueues a job scoped by this tenant's type; it runs in this tenant
    /// (job-tenancy spec §5). This shadows `Tx::enqueue` the way `emit`
    /// shadows `Tx::emit`. A `global` job enqueued inside a scope is written
    /// `(*tx).enqueue(job)` in a handler that owns its `ScopedTx`, and
    /// `(**tx).enqueue(job)` in a scoped job's `run`, which holds
    /// `&mut ScopedTx`.
    pub fn enqueue<J: Job<Scope = S>>(&mut self, job: J)
    where
        S: Tenant,
    {
        let scope = (self.scope.raw(), S::NAME);
        self.tx.push_enqueue(Some(scope), None, None, job);
    }

    /// `Tx::enqueue_at` for a job scoped by this tenant's type.
    pub fn enqueue_at<J: Job<Scope = S>>(&mut self, at: WallTime, job: J)
    where
        S: Tenant,
    {
        let scope = (self.scope.raw(), S::NAME);
        self.tx.push_enqueue(Some(scope), None, Some(at), job);
    }

    /// `Tx::enqueue_after` for a job scoped by this tenant's type.
    pub fn enqueue_after<J: Job<Scope = S>>(&mut self, delay: std::time::Duration, job: J)
    where
        S: Tenant,
    {
        let at = self.tx.due_after(delay);
        let scope = (self.scope.raw(), S::NAME);
        self.tx.push_enqueue(Some(scope), None, Some(at), job);
    }

    /// `enqueue`, with `Tx::enqueue_keyed`'s app key: carried on the job's
    /// row, never deduped on, and not the outbound idempotency key.
    pub fn enqueue_keyed<J: Job<Scope = S>>(&mut self, key: impl Into<String>, job: J)
    where
        S: Tenant,
    {
        let scope = (self.scope.raw(), S::NAME);
        self.tx
            .push_enqueue(Some(scope), Some(key.into()), None, job);
    }
}

impl<'a, S> std::ops::Deref for ScopedTx<'_, 'a, S> {
    type Target = Tx<'a>;
    fn deref(&self) -> &Tx<'a> {
        self.tx
    }
}

impl<'a, S> std::ops::DerefMut for ScopedTx<'_, 'a, S> {
    fn deref_mut(&mut self) -> &mut Tx<'a> {
        self.tx
    }
}

// ------------------------------------------------------- cross-tenant reach

/// The capability a route or job declares with `cross_tenant` (spec §3,
/// job-tenancy spec §2 R5): naming a tenant from inside it is always
/// allowed; reaching tenants from outside every one is declared. That reach
/// is two doors, and both take this token: enumerating a scoped table across
/// every tenant (`Tx::across_tenants`) and fanning a scoped job out into a
/// tenant the caller names (`Tx::enqueue_in`). A handler that was not handed
/// a token can do neither — and because the declaration is on the route or
/// the job, `charpente describe` can list every endpoint that can.
///
/// Unforgeable from a handler, which is what keeps that listing an inventory
/// rather than a hint: the struct's field is private and
/// `Group::cross_tenant_cap` is the only constructor. A handler holds
/// `&mut Tx` and `&Ctx`, never a `Group` — while whoever holds the `Db` the
/// group borrows is the operator, who already reaches every tenant through
/// `Db::snapshot` (ruling R48).
///
/// Tied to the `Group` that minted it, and not `Clone` (tenancy-completion
/// spec §5): `'g` is that group's borrow of the `Db`, so a token cannot
/// outlive the borrow — not into a `static` or a `thread_local!`, both of
/// which need `'static`, and not into the `Db`'s next group, which needs the
/// `Db` back. The platform keeps the one token in the request's `Ctx` and
/// hands the handler `&CrossTenant`, which it can neither copy into a token
/// of its own nor keep. Only a `Db` borrowed for `'static` — a leaked one —
/// mints a `'static` token: that is the operator, whose standing
/// `Db::snapshot` already is (ruling R48), building a bypass on purpose.
pub struct CrossTenant<'g>(std::marker::PhantomData<&'g ()>);

impl<'a> Group<'a> {
    /// Mints the token the platform hands a route or job that declared
    /// `cross_tenant`. See `CrossTenant`: this is the only constructor, and
    /// it takes a `&Group` because that is a handle a handler never has.
    ///
    /// The token borrows what the group borrows (`'a`, the `Db`), not the
    /// group itself: every holder mints first and then stages in the same
    /// group, which a token borrowing `&self` would forbid.
    pub fn cross_tenant_cap(&self) -> CrossTenant<'a> {
        CrossTenant(std::marker::PhantomData)
    }
}

// ------------------------------------------------------- admission

/// Proof that the operator, or a route's `public(S)` declaration, admitted
/// this transaction into one tenant — `Tx::admit_scope`'s argument
/// (job-tenancy spec §3, §4, §7), and `Tx::settle_job`'s, the one write of
/// a job row outside the enqueue family.
///
/// Holders: the operator, through a `Group`; the platform, which mints
/// one per request for a route declared `public(S)` and keeps it private in
/// that request's `Ctx`, so `tx.scope::<S>` admits by the declaration; and
/// the dispatcher, which mints one per job run, hands a scoped job's glue
/// a `JobScope` that opens only the tenant id its row carries, and settles
/// the row with it.
///
/// Sealed exactly as `CrossTenant` is, and for the same reason: its field is
/// private and `Group::tenant_admission` is the only constructor, and a
/// handler holds `&mut Tx` and `&Ctx`, never a `Group`. Whoever holds the
/// `Db` a group borrows is the operator, who already reaches every tenant
/// through `Db::snapshot` (ruling R48); the admission makes that standing
/// explicit at a scope line instead of leaving it an exception to the
/// guarantee.
///
/// Tied to its `Group` and not `Clone`, exactly as `CrossTenant` is: a
/// `public(S)` route's admission stays in that request's `Ctx`, the
/// dispatcher's lives for one job run, and an operator's for the `Db`
/// borrow its group holds — none of them in a `static` or a
/// `thread_local!`.
pub struct TenantAdmission<'g>(std::marker::PhantomData<&'g ()>);

impl<'a> Group<'a> {
    /// Mints the admission `Tx::admit_scope` takes. The only constructor;
    /// see `TenantAdmission`. Borrows what the group borrows, as
    /// `cross_tenant_cap` does, for the same reason.
    pub fn tenant_admission(&self) -> TenantAdmission<'a> {
        TenantAdmission(std::marker::PhantomData)
    }
}

/// Proof that the platform's request staging, its retention sweep, or the
/// operator reaches `charpente.intents`: the argument of `Tx::get_intent`,
/// `Tx::put_intent`, `Tx::delete_intent`, `Tx::intents_committed_before` and
/// `Tx::earliest_intent_committed_at` (retry-safe-writes spec §4.2, §4.4).
/// The record holds every principal's stored replies, and a re-sent request
/// is answered from it without running, so a row app code could write would
/// answer a request that never ran.
///
/// Sealed exactly as `TenantAdmission` is: its field is private,
/// `Group::intent_access` is the only constructor, and a handler holds
/// `&mut Tx` and `&Ctx`, never a `Group`, so no app code reads or writes the
/// record. Operator code that holds a `Group` can, by `Tx::settle_job`'s
/// standing: whoever holds the `Db` already holds the store (ruling R48).
///
/// Tied to its `Group` and not `Clone`, as `TenantAdmission` is.
pub struct IntentAccess<'g>(std::marker::PhantomData<&'g ()>);

impl<'a> Group<'a> {
    /// Mints the access `Tx`'s intent methods take. The only constructor;
    /// see `IntentAccess`. Borrows what the group borrows, as
    /// `tenant_admission` does, so a caller mints it and then stages in the
    /// same group.
    pub fn intent_access(&self) -> IntentAccess<'a> {
        IntentAccess(std::marker::PhantomData)
    }
}

impl<'a> Tx<'a> {
    /// The global reader (spec §3). Enumerates a scoped table across every
    /// tenant, which is why it takes the declared capability: `cap` is the
    /// proof that some route or job said `cross_tenant` out loud, and
    /// nothing else about it is read.
    ///
    /// No `Tenant::authorize` runs here, and none could: there is no single
    /// tenant to ask about. The declaration is the authorization, and it is
    /// auditable because `charpente describe` enumerates it.
    ///
    /// `S: Tenant`, because only a tenant type has tenants to enumerate.
    /// `Unscoped` and `PlatformOwned` are scope markers, not tenant types, so
    /// `across_tenants::<PlatformOwned>()` is a compile error rather than a
    /// handle whose `scan` could only panic on the request path.
    pub fn across_tenants<S: Tenant>(&self, cap: &CrossTenant<'_>) -> AllTenants<'_, 'a, S> {
        let CrossTenant(_) = cap;
        AllTenants {
            tx: self,
            scope: std::marker::PhantomData,
        }
    }
}

/// A read handle over every tenant's rows of one scope type — what
/// `Tx::across_tenants` hands back. Read-only by construction: it borrows
/// the transaction immutably, so the cross-tenant surface is a reader and
/// there is no `put`/`delete` here to write one tenant's row under another's
/// scope.
pub struct AllTenants<'t, 'a, S> {
    tx: &'t Tx<'a>,
    scope: std::marker::PhantomData<S>,
}

impl<S: 'static> AllTenants<'_, '_, S> {
    /// Every tenant's rows of `R`, in `(scope, id)` order, each PAIRED WITH
    /// ITS SCOPE — `Vec<(Id<Org>, Invoice)>`, never `Vec<Invoice>` (spec
    /// §3). The tenant rides on every row, so a cross-tenant result cannot
    /// be quietly handed to code expecting one tenant's data: the types
    /// differ, and stripping the scope is a visible `.map`.
    ///
    /// Same txn -> group -> snapshot order as every other read, merged by
    /// `(scope, id)` rather than by bare id: ids are not unique across
    /// tenants, so a merge keyed by id alone would let one tenant's row
    /// overwrite another's in the answer.
    pub fn scan<R: Row<Scope = S>>(&self) -> io::Result<Vec<(Id<S>, R)>> {
        const { refuse_platform_read(R::TABLE) };
        assert_scoped::<R>("across_tenants().scan");
        self.tx.refuse_read_as::<R>("across_tenants().scan")?;
        self.tx.snapshot.refuse_behind::<R>()?;
        let mut merged: BTreeMap<(u64, u64), R> = BTreeMap::new();
        for (scope, id, bytes) in self.tx.snapshot.scan_raw(R::TABLE, true)? {
            merged.insert((scope, id), R::decode_row(&bytes)?);
        }
        merge_overlay_all_scopes(&mut merged, self.tx.group.and_then(|g| g.get(R::TABLE)))?;
        merge_overlay_all_scopes(&mut merged, self.tx.effects.overlay.get(R::TABLE))?;
        Ok(merged
            .into_iter()
            .map(|((scope, _), row)| (Id::from_raw(scope), row))
            .collect())
    }
}

/// `merge_overlay_rows` without the scope filter — the one read that wants
/// every tenant's staged rows, keyed by `(scope, id)` so no tenant's entry
/// can land on another's. A separate function rather than a `scope:
/// Option<u64>` parameter on `merge_overlay_rows`: that filter is the whole
/// of spec §2's overlay rule, and a nullable filter is a filter one `None`
/// away from being absent everywhere.
fn merge_overlay_all_scopes<R: Row>(
    merged: &mut BTreeMap<(u64, u64), R>,
    overlay: Option<&TableOverlay>,
) -> io::Result<()> {
    let Some(overlay) = overlay else {
        return Ok(());
    };
    // NO assertion on the scope slot here, deliberately — the mirror of the
    // `assert_eq!` on the unscoped path in `merge_overlay_rows`, which is
    // correct because there the two values genuinely differ in meaning.
    // Here they do not: on a SCOPED table `0` is tenant 0, a real tenant
    // (R35, `GroupOverlay` above), not a sentinel, and it is reachable off
    // the wire — `Id::from_raw` takes any `u64` and `FromParam for Id<T>`
    // passes straight through it. An `assert_ne!(scope, UNSCOPED)` here
    // therefore fires on LEGAL data, and since `crates/charpente/src` has no
    // `catch_unwind` and assertions stay on in release (hard rule 4), it
    // unwinds out of the kernel loop and takes the node down. Worse, this
    // function also reads the GROUP overlay, which accumulates across a
    // batch, so one request's tenant-0 write would kill a different
    // request's cross-tenant read. Pinned by
    // `tenant_zero_is_a_real_tenant_to_a_cross_tenant_read`.
    //
    // The staging bug the assertion was reaching for cannot happen anyway:
    // `Tx::put`/`Tx::delete` take `R: WritableRow`, so a scoped row "cannot
    // reach this method at all, which is a stronger statement than any
    // assertion here could make" (`Tx::put`'s own doc, above).
    for (&(scope, id), entry) in overlay {
        match entry {
            Some(bytes) => {
                merged.insert((scope, id), R::decode_row(bytes)?);
            }
            None => {
                merged.remove(&(scope, id));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- machine

/// One job materialized since the last `Db::drain_enqueued`. `outbound` is
/// read from the record's tag at apply, so the kernel routes the job without
/// a store read (plan amendment A8: a read would draw sim fault rolls and
/// re-roll every universe).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Enqueued {
    pub id: Id<JobRow>,
    pub outbound: bool,
    /// The row's due time: the record's for a timed enqueue (`0x0e`), the
    /// epoch for every older tag.
    pub due_at: WallTime,
}

/// The state machine the engine drives: decodes effect records and applies
/// them to the store through the schema's vtables. Records at or below the
/// store's `applied_seq`-at-open are skipped during recovery replay.
struct TableMachine {
    store: Store,
    schema: Schema,
    skip_through: Option<u64>,
    /// Jobs materialized since the last `Db::drain_enqueued` — the
    /// kernel's incremental feed for its due-heap.
    enqueued: Vec<Enqueued>,
    /// Per-table persisted schema state as of replay progress: seeded
    /// from the checkpointed store at open, updated whenever a
    /// `charpente.schema_versions` put applies. Consulted before any row
    /// byte decodes (spec §2 — the upgrade barrier, enforced at the exact
    /// dangerous point). Keyed by table name; value is
    /// `(version, fingerprint)`.
    versions: BTreeMap<String, (u32, u64)>,
    /// Tables for which a below-compiled-version ordinary record was replayed
    /// decode-free during this recovery (spec §2 — a full rebuild-from-WAL of a
    /// store whose history crosses a version bump). Post-replay, a table in
    /// this set whose FINAL declared version reached compiled is admitted (its
    /// own history migrated forward in the WAL — a rebuilt store reopens after
    /// its migration); one still below compiled is a genuine unrecovered tail
    /// and the barrier fires (fail-closed preserved) unless it is a resumable
    /// in-flight migration to the compiled target.
    saw_below: BTreeSet<String>,
    unindexed: Unindexed,
    /// The tables whose rows aren't this binary's type yet (`Db::behind`).
    /// The gate says which at open, and each version record after that.
    behind: BTreeSet<&'static str>,
}

/// The indexes whose entries don't match their table's rows. Without it such
/// an index is an ordinary one, and a lookup through it misses rows, finds
/// them by what they used to hold, or panics on one that is gone. In a run of
/// one binary there are none.
///
/// The store lists the ones that do match (`Writer::set_indexed`), so an index
/// has to be built when it is new to the table, when the binary that wrote
/// here last doesn't have it or keeps no list, and when a binary of another
/// version or shape applied rows it couldn't read. A migration's close-out
/// builds a table's, and `Db::build_indexes` the rest before anything reads
/// them.
#[derive(Clone)]
struct Unindexed {
    tables: BTreeMap<&'static str, BTreeSet<&'static str>>,
    /// Whether the store's list agrees. At open it may not: it can name an
    /// index that this binary doesn't have and so won't keep. The first record
    /// this binary applies then corrects it, in the same transaction, and
    /// until then nothing in the store has changed.
    saved: bool,
}

impl Unindexed {
    fn at_open(store: &Store, schema: &Schema) -> io::Result<Unindexed> {
        let listed = store.indexed()?;
        let is_listed = |name: &str| {
            let value = listed.as_ref().and_then(|names| names.get(name));
            value == Some(&WHOLE)
        };
        let mut tables = BTreeMap::new();
        for (&table, ops) in &schema.tables {
            let mut missing = BTreeSet::new();
            for &index in &ops.index_names {
                let name = index_table(table, index);
                // Without rows, an index without entries is right.
                if !is_listed(&name) && !(store.len(table)? == 0 && store.len(&name)? == 0) {
                    missing.insert(index);
                }
            }
            if !missing.is_empty() {
                tables.insert(table, missing);
            }
        }
        let mut unindexed = Unindexed {
            tables,
            saved: false,
        };
        unindexed.saved = listed == Some(unindexed.indexed(schema));
        Ok(unindexed)
    }

    /// None of `table`'s indexes can be relied on: a row was written or deleted
    /// without its entries, or they come from rows that were misread.
    fn add(&mut self, schema: &Schema, table: &str) {
        let Some((&table, ops)) = schema.tables.get_key_value(table) else {
            return;
        };
        if ops.index_names.is_empty() {
            return;
        }
        let missing = self.tables.entry(table).or_default();
        if missing.len() < ops.index_names.len() {
            missing.extend(&ops.index_names);
            self.saved = false;
        }
    }

    /// `index` of `table` has been built.
    fn remove(&mut self, table: &str, index: &str) {
        if let Some(missing) = self.tables.get_mut(table) {
            missing.remove(index);
        }
        self.tables.retain(|_, missing| !missing.is_empty());
    }

    /// The list for the store: the index tables of `schema` whose entries do
    /// match.
    fn indexed(&self, schema: &Schema) -> BTreeMap<String, u64> {
        let mut indexed = BTreeMap::new();
        for (table, ops) in &schema.tables {
            let missing = self.tables.get(table);
            for index in &ops.index_names {
                if !missing.is_some_and(|missing| missing.contains(index)) {
                    indexed.insert(index_table(table, index), WHOLE);
                }
            }
        }
        indexed
    }

    /// Writes the list, which nothing else does. Whatever the caller has built
    /// or kept, an index goes on it only if its table's rows are recorded as
    /// this binary's type (`versions`). Any others it can at best misread, and
    /// the binary that can read them builds the index.
    fn save(
        &mut self,
        schema: &Schema,
        versions: &BTreeMap<String, (u32, u64)>,
        w: &mut Writer<'_>,
    ) -> io::Result<()> {
        for (&table, ops) in &schema.tables {
            if !ops.is_type_of(versions.get(table)) {
                self.add(schema, table);
            }
        }
        w.set_indexed(&self.indexed(schema))?;
        self.saved = true;
        Ok(())
    }
}

impl TableMachine {
    /// The version `table`'s rows are at, and this binary's.
    fn behind_by(&self, table: &str) -> (u32, u32) {
        (
            self.versions.get(table).map_or(1, |recorded| recorded.0),
            self.schema.table_meta(table).map_or(1, |meta| meta.0),
        )
    }

    /// Builds one index and lists it, in a transaction of their own: what is
    /// done survives a kill, so on a large table each start gets further.
    fn build_index(&mut self, table: &'static str, index: &'static str) -> io::Result<()> {
        let mut rest = self.unindexed.clone();
        rest.remove(table, index);
        let ops = self.schema.ops(table, "Db::build_indexes")?;
        let chunk = self.schema.index_chunk.unwrap_or(INDEX_CHUNK);
        let rows = self.store.len(table)?;
        eprintln!(
            "charpente: building the index \"{index}\" of table \"{table}\" from {rows} rows; the \
             app starts when every index is built"
        );
        self.store
            .build(|w| {
                (ops.rebuild_index)(w, index, chunk)?;
                rest.save(&self.schema, &self.versions, w)
            })
            .map_err(|e| {
                let failed = format!(
                    "table \"{table}\" has an index, \"{index}\", that this binary has to build \
                     before it starts, and that failed: {e}. No row was changed"
                );
                if Refusal::of(&e).is_none() {
                    return io::Error::new(
                        e.kind(),
                        format!("{failed}, so it can be started again"),
                    );
                }
                io::Error::other(Refusal(format!(
                    "{failed}. Unless its bytes are damaged, a type inside the row has changed \
                     without a new version of the table: start the build that wrote the row, or \
                     change the type back (GUIDE §12)"
                )))
            })?;
        eprintln!("charpente: built the index \"{index}\" of table \"{table}\" from {rows} rows");
        self.unindexed = rest;
        Ok(())
    }
}

impl StateMachine for TableMachine {
    /// One record is a batch of one — and a batch of one does exactly the disk
    /// work this did before batching (one read txn, one write txn, one commit),
    /// which is the batch-of-1 identity the pre-batching trace fixture pins.
    fn apply(&mut self, seq: u64, payload: &[u8]) -> io::Result<()> {
        self.apply_batch(&[(seq, payload)]).map_err(|f| f.error)
    }

    /// Atomic where the trait default is per-record: the whole batch commits in
    /// one store transaction, or none of it does.
    fn apply_batch(&mut self, records: &[(u64, &[u8])]) -> Result<(), SubmitFailure> {
        // Skipped records are a contiguous prefix: `skip_through` is the
        // store's own `applied_seq` (`Db::recover`), so `seq <= skip_through`
        // is exactly what the store already holds, and the live tail starts at
        // `skip_through + 1` gapless.
        let skip_through = self.skip_through;
        let start = records
            .iter()
            .position(|(seq, _)| skip_through.is_none_or(|s| *seq > s))
            .unwrap_or(records.len());
        let live = &records[start..];
        if live.is_empty() {
            return Ok(());
        }

        let last = live[live.len() - 1].0;
        let schema = &self.schema;
        // The dynamic version map is mutated in pass 1 (adoption/watermark
        // rows declare their table's version) and read in pass 2 (the gate);
        // a disjoint-field borrow alongside `schema`, both distinct from the
        // `self.store` the `apply_batch` call borrows.
        let versions = &mut self.versions;
        let saw_below = &mut self.saw_below;
        let unindexed = &mut self.unindexed;
        let behind = &mut self.behind;
        // `w.materialize_job` returns the new id; collected locally because
        // the closure can't also hold `&mut self.enqueued` while `schema`
        // (borrowed from `self`) is captured — and, load-bearing now that the
        // batch shares one transaction, because a rolled-back batch must not
        // hand the job runner ids for rows the store never took. Extended into
        // `self.enqueued` only after the batch commits.
        let mut new_ids = Vec::new();

        let result = self.store.apply_batch(live, |w, seq, payload| {
            // Decoding moved INSIDE the transaction when batching landed — it
            // used to run before the store was touched at all. That is
            // load-bearing, not incidental: a malformed payload now fails with
            // earlier records already written into this same transaction, so it
            // rolls all of them back instead of leaving a committed prefix.
            // Moving it back out would restore per-record commit semantics for
            // exactly the failure this batch is supposed to be atomic across.
            let effects = decode_record(payload)?;
            // Pass 1: schema-table effects first, so a record that both
            // adopts a table and writes its first rows has declared the
            // table's version by the time pass 2 checks it.
            for effect in &effects {
                if let Effect::Put { table, scope, row } = effect
                    && table == crate::migration::SchemaVersion::TABLE
                {
                    // Close-out detection (spec §3): a version transition
                    // with no in-flight marker rebuilds the migrated table's
                    // indexes — at apply, so primary, replay, and followers
                    // rebuild at the same log position. A table that was
                    // empty never had the marker, and there is nothing to
                    // rebuild unless an entry was left behind.
                    let new = crate::migration::SchemaVersion::decode_row(row)?;
                    let ops = schema.ops(table, "a log record")?;
                    let old = w
                        // SchemaVersion is always unscoped — literal None, not a
                        // computed scoped/UNSCOPED pair that reads as if it could
                        // ever disagree.
                        .get_raw(table, None, new.id.raw())?
                        .map(|b| crate::migration::SchemaVersion::decode_row(&b))
                        .transpose()?;
                    let resolved = resolve_effect_scope(table, ops.scoped, *scope, "Put")?;
                    (ops.apply_put)(w, resolved, None, row)?;
                    let closed_out = new.migrating_to.is_none()
                        && old.as_ref().is_some_and(|o| new.version > o.version);
                    if (closed_out || new.migrating_to.is_some())
                        && let Some(ops) = schema.tables.get(new.table.as_str())
                    {
                        let keys = rewritten(&effects, &new.table);
                        let after = old.as_ref().and_then(|o| o.migrating_through);
                        let here =
                            w.keys_after(&new.table, ops.scoped, after, keys.len().max(1))?;
                        if let Some(found) = misplaced(&here, &keys) {
                            return Err(io::Error::other(Refusal(format!(
                                "the log's migration of table \"{}\" {found}. Most likely a \
                                 charpente before 0.9.0 wrote it over rows that it had misplaced, \
                                 and then this release can't build the store from the log. Fix: \
                                 put back the store file that you took away. On a follower, clear \
                                 the data directory and start it again: its primary sends it a \
                                 copy. If the file is lost, the charpente that wrote the log can \
                                 sometimes still build it. \"Misplaced rows\" in CHANGELOG.md, \
                                 under 0.9.0, says when and how",
                                new.table
                            ))));
                        }
                    }
                    if closed_out {
                        // LOAD-BEARING (T4 review): the rebuild presumes every
                        // migrated row is already durably applied. A MigratePut
                        // in this same record only lands in pass 2 (below), so a
                        // close-out sharing a record with one would rebuild over
                        // pre-migration bytes. `migrate_table` guarantees the
                        // close-out is its own transaction, strictly after every
                        // rewrite batch.
                        assert!(
                            !effects
                                .iter()
                                .any(|e| matches!(e, Effect::MigratePut { .. })),
                            "close-out version bump for \"{}\" shares a record with a \
                             MigratePut — the index rebuild would run before pass 2 applies \
                             the rewritten rows",
                            new.table
                        );
                        // Rows of another version or shape than this binary's
                        // can't be indexed here. If a later record migrates
                        // them again, that close-out does it. If none does, the
                        // gate refuses.
                        if let Some(ops) = schema.tables.get(new.table.as_str())
                            && ops.is_type_of(Some(&(new.version, new.fingerprint)))
                            && let Some(missing) = unindexed.tables.remove(new.table.as_str())
                        {
                            let chunk = schema.index_chunk.unwrap_or(INDEX_CHUNK);
                            for index in missing {
                                eprintln!(
                                    "charpente: building the index \"{index}\" of table \"{}\", \
                                     which has been migrated",
                                    new.table
                                );
                                (ops.rebuild_index)(w, index, chunk)?;
                            }
                            unindexed.saved = false;
                        }
                    }
                    let recorded = (new.version, new.fingerprint);
                    if let Some((&name, ops)) = schema.tables.get_key_value(new.table.as_str()) {
                        if ops.is_type_of(Some(&recorded)) {
                            behind.remove(name);
                        } else {
                            behind.insert(name);
                        }
                    }
                    versions.insert(new.table.clone(), recorded);
                }
            }
            // Pass 2: everything else, version-checked before any row byte
            // decodes.
            for effect in &effects {
                match effect {
                    Effect::Put { table, scope, row } => {
                        if table == crate::migration::SchemaVersion::TABLE {
                            continue; // pass 1 applied it
                        }
                        let ops = schema.ops(table, "a log record")?;
                        let resolved = resolve_effect_scope(table, ops.scoped, *scope, "Put")?;
                        // A below-compiled-version ordinary record (a full
                        // rebuild-from-WAL replaying history that predates a
                        // version bump) is applied as it is: its bytes are at
                        // the old version, and decoding them under the compiled
                        // type is the very misdecode the upgrade barrier exists
                        // to prevent (spec §2's organizing rule). Its key comes
                        // from the old version's own shape. A later
                        // MigratePut overwrites the row and the close-out
                        // rebuilds indexes; if the table never reaches compiled
                        // the post-replay barrier fires (saw_below).
                        if is_below_compiled(schema, versions, table) {
                            // `put_raw` carries the resolved scope, so a scoped
                            // table's pre-migration history replays under its
                            // own scope even decode-free.
                            let id = older_row_id(schema, table, versions[table], row)?;
                            saw_below.insert(table.clone());
                            unindexed.add(schema, table);
                            w.put_raw(table, ops.scoped.then_some(resolved), id, row)?;
                        } else {
                            check_replay_version(schema, versions, table)?;
                            (ops.apply_put)(w, resolved, None, row)?;
                        }
                    }
                    Effect::Delete { table, scope, id } => {
                        let ops = schema.ops(table, "a log record")?;
                        let resolved = resolve_effect_scope(table, ops.scoped, *scope, "Delete")?;
                        if is_below_compiled(schema, versions, table) {
                            // `delete_raw` carries the resolved scope; see the
                            // Put arm above.
                            saw_below.insert(table.clone());
                            unindexed.add(schema, table);
                            w.delete_raw(table, ops.scoped.then_some(resolved), *id)?;
                        } else {
                            check_replay_version(schema, versions, table)?;
                            (ops.apply_delete)(w, resolved, *id)?;
                        }
                    }
                    Effect::MigratePut {
                        table,
                        scope,
                        id,
                        row,
                    } => {
                        // The rewrite itself: exempt from the version
                        // equality check (its whole point is bytes at the
                        // target version over rows at the old one), still
                        // registered-table-checked, still decode-free.
                        let ops = schema.ops(table, "a log record")?;
                        let resolved =
                            resolve_effect_scope(table, ops.scoped, *scope, "MigratePut")?;
                        unindexed.add(schema, table);
                        w.put_raw(table, ops.scoped.then_some(resolved), *id, row)?;
                    }
                    Effect::Enqueue {
                        job,
                        payload,
                        key,
                        shape,
                        scope,
                        outbound_key,
                        due_at,
                    } => {
                        let due_at = due_at.unwrap_or(WallTime::UNIX_EPOCH);
                        let id = w.materialize_job(
                            job,
                            payload,
                            key.as_deref(),
                            *shape,
                            *scope,
                            *outbound_key,
                            due_at,
                        )?;
                        new_ids.push(Enqueued {
                            id: Id::from_raw(id),
                            outbound: outbound_key.is_some(),
                            due_at,
                        });
                    }
                    Effect::Emit {
                        event,
                        payload,
                        key,
                        shape,
                        scope,
                    } => {
                        w.materialize_event(seq, event, payload, key.as_deref(), *shape, *scope)?;
                    }
                }
            }
            if !unindexed.saved {
                unindexed.save(schema, versions, w)?;
            }
            if seq == last {
                w.set_indexed_seq(seq)?; // once a transaction is enough
            }
            Ok(())
        });

        match result {
            Ok(()) => {
                self.enqueued.extend(new_ids);
                Ok(())
            }
            // A rolled-back batch applied nothing, so the count is 0 — with one
            // transaction per batch there is no longer a mid-batch boundary to
            // report. `versions`, `saw_below`, `unindexed` and `behind` are
            // in-memory and were mutated inside the closure, so they keep mutations the store
            // discarded. That divergence is tolerable ONLY because this path
            // poisons the engine: the process must restart and recover, and
            // recovery rebuilds them all. Do not try to roll them back.
            Err(error) => Err(SubmitFailure { applied: 0, error }),
        }
    }
}

// ---------------------------------------------------------------- gate

/// One table's gate verdict (spec §2), computed from the compiled schema
/// and the persisted `charpente.schema_versions` row. Pure — T9's
/// naive-gate meta-test runs a check-skipping variant side by side with
/// this real one against the same real store.
#[derive(Debug, Clone, PartialEq)]
pub enum GateStatus {
    /// Persisted matches compiled — nothing to do.
    Current,
    /// No persisted row: baseline (rows predate versioning) or a fresh
    /// table. Adoption happens at first write, not at open.
    Adopt,
    /// Persisted version is behind the compiled one; the executor runs
    /// (on a writable node) from `from`.
    Migrate { from: u32 },
    /// A named refusal — the message is the product surface (hard rule 5).
    Refuse(String),
}

pub fn gate_status(
    table: &str,
    compiled: (u32, u64),
    persisted: Option<&crate::migration::SchemaVersion>,
    rows_exist: bool,
) -> GateStatus {
    let (compiled_version, compiled_fingerprint) = compiled;
    let Some(row) = persisted else {
        if rows_exist && compiled_version > 1 {
            // Pre-versioning data (baseline 1) under a bumped binary:
            // migrate from 1. Post-versioning tables always have a row by
            // first-write adoption, so baseline-1 is unambiguous (spec §1).
            return GateStatus::Migrate { from: 1 };
        }
        return GateStatus::Adopt;
    };
    if let (Some((through_scope, through_id)), Some(to)) = (row.migrating_through, row.migrating_to)
        && to != compiled_version
    {
        return GateStatus::Refuse(format!(
            "table \"{table}\" has an interrupted migration to version {to} in flight \
             (resumable watermark at scope {through_scope} row id {through_id}) but this \
             binary is compiled for version {compiled_version} — rows on either side of the \
             watermark are at different versions and no single chain start covers both; \
             finish the interrupted migration with the binary that started it, or restore"
        ));
    }
    // In-flight-target FINGERPRINT refusal (spec §2/§5): a migration TO the
    // compiled version, but begun by a binary whose TARGET shape differs from
    // this one's. The persisted `fingerprint` field already holds the original
    // target's fingerprint (the executor writes it from the first watermark
    // on), so no extra field is needed. Resuming under a different shape would
    // leave rows below the watermark at the original target's bytes and rows
    // above at this binary's — a silently mixed-shape table, the very drift the
    // fingerprint mechanism exists to prevent. The version-equality drift arm
    // below never runs mid-resume (row.version stays at `from` until
    // close-out), so the check must live here.
    if let (Some((through_scope, through_id)), Some(to)) = (row.migrating_through, row.migrating_to)
        && to == compiled_version
        && !crate::migration::fingerprint_matches(Some(row.fingerprint), compiled_fingerprint)
    {
        return GateStatus::Refuse(format!(
            "table \"{table}\" has an interrupted migration to version {to} in flight \
             (resumable watermark at scope {through_scope} row id {through_id}) begun by a \
             binary whose target shape (fingerprint {:#x}) differs from this binary's \
             (fingerprint {compiled_fingerprint:#x}) — resuming would mix two shapes in one \
             table; finish the interrupted migration with the binary that started it, or \
             restore",
            row.fingerprint
        ));
    }
    if row.version == compiled_version {
        if !crate::migration::fingerprint_matches(Some(row.fingerprint), compiled_fingerprint) {
            return GateStatus::Refuse(drift_msg(
                table,
                row.fingerprint,
                compiled_fingerprint,
                compiled_version,
            ));
        }
        return GateStatus::Current;
    }
    if row.version > compiled_version {
        return GateStatus::Refuse(downgrade_msg(table, row.version, compiled_version));
    }
    GateStatus::Migrate { from: row.version }
}

/// The steps that bring `table` from version `from` to the schema's own, in
/// order. Or why they can't: one isn't registered, or the first reads rows in
/// another shape than `record` says they have.
fn chain(
    schema: &Schema,
    table: &str,
    from: u32,
    record: Option<&crate::migration::SchemaVersion>,
) -> Result<Vec<crate::migration::MigrationStep>, String> {
    let (compiled, _) = schema.table_meta(table).expect("a registered table");
    let steps = schema.migrations_for(table);
    let mut chain = Vec::new();
    let mut cursor = from;
    while cursor != compiled {
        let step = steps
            .iter()
            .find(|s| s.from_version == cursor)
            .ok_or_else(|| {
                format!(
                    "table \"{table}\" has no registered migration from version {cursor} — \
                     persisted version is {from}, compiled version is {compiled}; register \
                     Schema::migration::<Step>(\"{table}\") for the version-{cursor} step, or \
                     this data cannot be opened by this binary"
                )
            })?;
        chain.push(*step);
        cursor = step.to_version;
    }
    // A record with a migration in flight holds the fingerprint of the version
    // that it goes to, and the one of these rows is gone.
    if let Some(record) = record.filter(|r| r.migrating_to.is_none()) {
        check_shape(&chain[0], table, record.fingerprint)?;
    }
    Ok(chain)
}

/// What `migrate_schema` will do, one entry for each table that is behind.
/// Only `Db::plan_migration` makes one, and it has tried every row by then.
#[derive(Debug)]
pub struct MigrationPlan {
    tables: Vec<TablePlan>,
    /// The last record there was. `run_migration` takes the plan only if
    /// nothing has been written since.
    made_at: Option<u64>,
}

#[derive(Debug)]
struct TablePlan {
    table: &'static str,
    scoped: bool,
    from: u32,
    to: u32,
    fingerprint: u64,
    steps: Vec<crate::migration::MigrationStep>,
}

/// What a migration reads at a time, and then one row more. It bounds the
/// memory a batch takes, whatever `DbConfig::migration_batch_size` says.
const MIGRATION_READ_BYTES: usize = MAX_RECORD_BYTES / 2;

impl TablePlan {
    /// The bytes a batch's record has for rows: all but its count and the
    /// watermark that it commits with them (`encode_record`).
    fn room(&self) -> usize {
        let mut watermark = Vec::new();
        self.progress(Some((0, 0))).encode_row(&mut watermark);
        let table = crate::migration::SchemaVersion::TABLE;
        MAX_RECORD_BYTES - 4 - (1 + 4 + table.len() + 4 + watermark.len())
    }

    /// The bytes that a row of `len` takes of `room`: its tag, its table's
    /// name, its tenant if it has one, its id and two lengths.
    fn cost(&self, len: usize) -> usize {
        let tenant = if self.scoped { 8 } else { 0 };
        1 + 4 + self.table.len() + tenant + 8 + 4 + len
    }

    /// The table's version record while rows of it are still to be migrated.
    fn progress(&self, through: Option<(u64, u64)>) -> crate::migration::SchemaVersion {
        crate::migration::SchemaVersion {
            id: crate::migration::schema_version_id(self.table),
            table: self.table.to_string(),
            version: self.from, // not done until the close-out
            fingerprint: self.fingerprint,
            migrating_through: through,
            migrating_to: Some(self.to),
        }
    }

    /// `id` is the key that the row is stored under, before and after.
    fn migrate(&self, id: u64, row: Vec<u8>) -> Result<Vec<u8>, crate::migration::MigrationError> {
        let mut steps = self.steps.iter();
        steps.try_fold(row, |row, s| (s.apply)(id, &row))
    }

    /// `row 9`, or `row 9 of tenant 3`.
    fn row(&self, scope: u64, id: u64) -> String {
        if self.scoped {
            format!("row {id} of tenant {scope}")
        } else {
            format!("row {id}")
        }
    }
}

/// Whether `step` reads rows in the shape that their version's record has.
/// Asked before the first row is read through it: a shape that is not theirs
/// can decode them all the same, into another row's id or wrong values.
fn check_shape(
    step: &crate::migration::MigrationStep,
    table: &str,
    recorded: u64,
) -> Result<(), String> {
    let from = step.from_version;
    match step.from_fingerprint {
        Some(compiled) if compiled != recorded => Err(format!(
            "table \"{table}\" has rows of version {from}, and the #[row_shape(version = {from})] \
             in this binary is not the shape that its rows were written in ({compiled:#x} \
             compiled, {recorded:#x} recorded with the rows). It could take one row for another, \
             or read wrong values, and report nothing. No row was changed. Fix: give the \
             #[row_shape] the fields that the #[table] had at version {from}, with the same \
             names, in the same order, and with every type spelled as it was there, and start \
             again. If one of those types has changed since, don't put today's there: it passes \
             this check and can read wrong values. Keep the old one, and give it its old name \
             beside the shape, in a module of its own, as in `use super::StateV1 as State;` \
             (GUIDE §12, \"A type that changed since\")"
        )),
        _ => Ok(()),
    }
}

fn upgrade_barrier_msg(table: &str, persisted: u32, compiled: u32) -> String {
    format!(
        "table \"{table}\" has unrecovered writes from the previous binary (persisted version \
         {persisted}, this binary is compiled for version {compiled}) — run the previous \
         binary once to a clean shutdown, then upgrade (spec §2's upgrade barrier)"
    )
}

/// The tables the platform itself registers: the `charpente.*` names, and the
/// three `#[table]`-built ones (`App::open`) whose names carry no prefix. A
/// foreign shape here means the data directory came from another release, not
/// that an app's struct changed.
fn is_platform_table(table: &str) -> bool {
    table.starts_with("charpente.") || matches!(table, "Session" | "ApiKey" | "CronRow")
}

fn drift_msg(table: &str, persisted_fp: u64, compiled_fp: u64, version: u32) -> String {
    if is_platform_table(table) {
        return format!(
            "this data directory was written by another charpente release: the platform table \
             \"{table}\" has a different shape ({persisted_fp:#x} stored, {compiled_fp:#x} \
             compiled). charpente does not migrate its own formats between releases (DECISIONS \
             §15). Start this node from an empty data directory, or restore an archive written \
             by this release."
        );
    }
    format!(
        "table \"{table}\"'s shape changed but its #[table(version = ...)] did not — \
         persisted fingerprint {persisted_fp:#x} != compiled fingerprint {compiled_fp:#x} at \
         version {version}; bump the version and add a TableMigration, or revert the struct \
         change"
    )
}

fn downgrade_msg(table: &str, persisted: u32, compiled: u32) -> String {
    format!(
        "table \"{table}\" is at persisted version {persisted} but this binary is compiled for \
         version {compiled} — the binary is older than the data; run a binary built for at \
         least version {persisted}"
    )
}

/// Resolves a decoded Put/Delete effect's scope against the table's own
/// registered scopedness (`TableOps::scoped`, from `Row::Scope`). The wire
/// tag (`0x00`/`0x01` vs `0x05`/`0x06`, carried here as `tag_scope`'s
/// `None`/`Some`) must agree with it — an unscoped table's record must
/// never carry a scope field, and a scoped table's record must always carry
/// one, even at scope 0 (R35: tenant 0 is a legal tenant, not "no scope",
/// so the check is on the tag's PRESENCE, never the scope's value). A
/// disagreement is a schema/log mismatch: the record was written for a
/// different shape of this table than the one this binary has registered,
/// and applying it anyway would silently write under the wrong scope (or
/// none) rather than refuse (hard rule 5). This binary's own writes never
/// reach it disagreeing: `Group::stage` refuses those before the record
/// exists (`TableWriteRefusal`), so here it names a record from elsewhere,
/// shipped or written by another binary.
fn resolve_effect_scope(
    table: &str,
    table_scoped: bool,
    tag_scope: Option<u64>,
    kind: &str,
) -> io::Result<u64> {
    match (table_scoped, tag_scope) {
        (false, None) => Ok(crate::table::UNSCOPED),
        (true, Some(scope)) => Ok(scope),
        (true, None) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            Refusal(format!(
                "record decode: table \"{table}\" is tenant-scoped (Row::Scope != Unscoped) \
                 but this {kind} effect carries no scope (tag 0x00/0x01) — the record was \
                 written for an unscoped shape of this table; restore from a replica or \
                 backup, or replay under the schema that wrote it. {RESTORE_IS_A_RESEED}"
            )),
        )),
        (false, Some(scope)) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            Refusal(format!(
                "record decode: table \"{table}\" is not tenant-scoped (Row::Scope = \
                 Unscoped) but this {kind} effect carries scope {scope} (tag 0x05/0x06) — \
                 the record was written for a scoped shape of this table; restore from a \
                 replica or backup, or replay under the schema that wrote it. \
                 {RESTORE_IS_A_RESEED}"
            )),
        )),
    }
}

/// Refuses, by name, replaying an ordinary record for a table whose
/// declared version/fingerprint does not match the compiled one (spec
/// §2): the barrier (version behind), the downgrade (version ahead), and
/// drift (same version, different shape) — all BEFORE decoding row bytes.
/// A fingerprinted table with NO declared version cannot occur for
/// records written by an adoption-aware binary (first-write adoption);
/// seeing one is corruption-or-foreign-data and refuses by name.
/// True if `table` is a versioned table whose CURRENT declared version (in the
/// replay-time `versions` map) is strictly below the compiled version — i.e.
/// the record about to apply is at an older shape and must be handled
/// decode-free (spec §2).
fn is_below_compiled(
    schema: &Schema,
    versions: &BTreeMap<String, (u32, u64)>,
    table: &str,
) -> bool {
    let Some((compiled_version, Some(_))) = schema.table_meta(table) else {
        return false; // FINGERPRINT: None — not a versioned table.
    };
    versions
        .get(table)
        .is_some_and(|&(v, _)| v < compiled_version)
}

/// What the store records of `schema`'s versioned tables: each one's version
/// and fingerprint.
fn recorded_versions(store: &Store, schema: &Schema) -> io::Result<BTreeMap<String, (u32, u64)>> {
    let mut versions = BTreeMap::new();
    let snap = store.snapshot()?;
    for table in schema.table_names() {
        if !matches!(schema.table_meta(table), Some((_, Some(_)))) {
            continue; // FINGERPRINT: None — not a versioned table.
        }
        if let Some(row) =
            snap.get::<crate::migration::SchemaVersion>(crate::migration::schema_version_id(table))?
        {
            versions.insert(row.table.clone(), (row.version, row.fingerprint));
        }
    }
    Ok(versions)
}

/// The rows of `table` that a record's migration rewrites, as `(scope, id)`.
fn rewritten(effects: &[Effect], table: &str) -> Vec<(u64, u64)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::MigratePut {
                table: t,
                scope,
                id,
                ..
            } if t == table => Some((scope.unwrap_or(UNSCOPED), *id)),
            _ => None,
        })
        .collect()
}

/// A migration takes the rows that there are, in order, from its watermark on.
/// So what a record of it rewrites is what comes `next` after the watermark, and
/// nothing comes after the last one. A charpente before 0.9.0 replayed a row
/// under its first 8 bytes and migrated it there. A replay that has the row
/// under its id must not go on: the table would have rows of two versions.
/// Returns what doesn't match.
fn misplaced(next: &[(u64, u64)], rewritten: &[(u64, u64)]) -> Option<String> {
    let same = next.iter().zip(rewritten).take_while(|(a, b)| a == b);
    let at = same.count();
    match (next.get(at), rewritten.get(at)) {
        (None, None) => None,
        (Some(here), other) if other.is_none_or(|other| here < other) => {
            Some(format!("left out row {}", here.1))
        }
        (_, other) => other.map(|row| format!("rewrote row {}, which isn't there", row.1)),
    }
}

/// The id of a row written at `version`, an older one than this binary's, read
/// with the shape that the step from that version declares. A Put carries no id
/// of its own, and nothing else knows where in the bytes it is: an `id` can be
/// any of a struct's fields. So a version without a step is refused, and a step
/// with another shape than the row's, before the row is stored under a key that
/// is another row's: the next start finds it there, whatever this one goes on to
/// refuse.
fn older_row_id(
    schema: &Schema,
    table: &str,
    (version, fingerprint): (u32, u64),
    row: &[u8],
) -> io::Result<u64> {
    let mut steps = schema.migrations_for(table).iter();
    let Some(step) = steps.find(|s| s.from_version == version) else {
        return Err(io::Error::other(Refusal(format!(
            "the log holds a row that table \"{table}\" took at version {version}, and this \
             binary registers no migration from that version, so it can't tell which row it is. \
             Fix: keep that version's #[row_shape] and \
             Schema::migration::<Step>(\"{table}\") in the build (GUIDE §12)"
        ))));
    };
    check_shape(step, table, fingerprint).map_err(|why| io::Error::other(Refusal(why)))?;
    (step.row_id)(row).map_err(|e| {
        io::Error::other(Refusal(format!(
            "the log holds a row that table \"{table}\" took at version {version}, and the \
             #[row_shape] this binary has for that version can't read it: {e}. Fix: give the \
             struct the fields the table had at version {version}, in the same order (GUIDE §12)"
        )))
    })
}

fn check_replay_version(
    schema: &Schema,
    versions: &BTreeMap<String, (u32, u64)>,
    table: &str,
) -> io::Result<()> {
    let Some((compiled_version, Some(compiled_fp))) = schema.table_meta(table) else {
        return Ok(()); // FINGERPRINT: None — not a versioned table.
    };
    let Some(&(persisted_version, persisted_fp)) = versions.get(table) else {
        return Err(io::Error::other(Refusal(format!(
            "replaying a record for versioned table \"{table}\" with no adoption row on \
             record — this log was not written by an adoption-aware binary, or is corrupt; \
             restore from a replica or backup. {RESTORE_IS_A_RESEED}"
        ))));
    };
    // Every caller (both effect arms above) already calls `is_below_compiled`
    // first and routes a below-compiled record through `put_raw`/`delete_raw`
    // instead of here, on the exact same `persisted_version < compiled_version`
    // comparison over the same `versions` map — so this branch never observes
    // a below-compiled record. Kept for the message text (`upgrade_barrier_msg`
    // is also the post-replay barrier's producer, db.rs `check_schema_gate`)
    // and as a fail-closed backstop if that routing ever changes.
    if persisted_version < compiled_version {
        return Err(io::Error::other(Refusal(upgrade_barrier_msg(
            table,
            persisted_version,
            compiled_version,
        ))));
    }
    if persisted_version > compiled_version {
        return Err(io::Error::other(Refusal(downgrade_msg(
            table,
            persisted_version,
            compiled_version,
        ))));
    }
    if persisted_fp != compiled_fp {
        return Err(io::Error::other(Refusal(drift_msg(
            table,
            persisted_fp,
            compiled_fp,
            compiled_version,
        ))));
    }
    Ok(())
}

/// Whether a schema can take in a backup, asked before anything is written:
/// the snapshot's version records go in first, then every record of the log
/// after it. Replay refuses what this refuses, but only when it gets there.
/// A follower asks it which tables of a snapshot are at an older version.
pub struct BackupCheck {
    schema: Schema,
    versions: BTreeMap<String, crate::migration::SchemaVersion>,
    /// The tables it holds rows of. One with neither a row nor a version
    /// record is new to the app, and needs no migration.
    tables: BTreeSet<String>,
    /// By table, the scope and id of every row that a replay would hold at an
    /// older version.
    older: BTreeMap<String, BTreeSet<(u64, u64)>>,
}

impl BackupCheck {
    /// `schema` as `Seeder::new` takes it.
    pub fn new(schema: Schema) -> BackupCheck {
        BackupCheck {
            schema: with_platform_tables(schema),
            versions: BTreeMap::new(),
            tables: BTreeSet::new(),
            older: BTreeMap::new(),
        }
    }

    /// One row of `charpente.schema_versions`.
    pub fn version(&mut self, row: &[u8]) -> io::Result<()> {
        let row = crate::migration::SchemaVersion::decode_row(row)?;
        self.versions.insert(row.table.clone(), row);
        Ok(())
    }

    /// Whether `table`, which the backup holds rows of, is tenant-scoped.
    /// Refuses one the schema doesn't have.
    pub fn table_scoped(&mut self, table: &str) -> io::Result<bool> {
        let ops = self.schema.tables.get(table).ok_or_else(|| {
            io::Error::other(Refusal(format!(
                "the backup holds writes to table \"{table}\", which this binary does not \
                 register, so it has nowhere to put them. Fix: register the table's row type \
                 again, as it was, and run restore with that build. The build without it can \
                 start on the restored directory"
            )))
        })?;
        self.tables.insert(table.to_string());
        Ok(ops.scoped)
    }

    /// Whether `table`'s rows are at an older version than the schema's, as
    /// far as the version records have said. Rows with no record are at
    /// version 1, as in `gate_status`.
    pub fn is_older(&self, table: &str) -> bool {
        let Some((compiled, Some(_))) = self.schema.table_meta(table) else {
            return false; // FINGERPRINT: None — not a versioned table.
        };
        self.versions.get(table).map_or(1, |row| row.version) < compiled
    }

    /// One record of the log.
    pub fn record(&mut self, payload: &[u8]) -> io::Result<()> {
        let effects = decode_record(payload)?;
        // First, as in replay: a table's first write comes with its version.
        for effect in &effects {
            if let Effect::Put { table, row, .. } = effect
                && table == crate::migration::SchemaVersion::TABLE
            {
                let new = crate::migration::SchemaVersion::decode_row(row)?;
                let old = self.versions.get(&new.table);
                let closed_out = old.is_some_and(|old| new.version > old.version);
                if (closed_out || new.migrating_to.is_some()) && self.is_older(&new.table) {
                    let keys = rewritten(&effects, &new.table);
                    let after = old.and_then(|old| old.migrating_through);
                    let after = after.map_or(Bound::Unbounded, Bound::Excluded);
                    let there = self.older.entry(new.table.clone()).or_default();
                    let there = there.range((after, Bound::Unbounded));
                    let there: Vec<_> = there.copied().take(keys.len().max(1)).collect();
                    if let Some(found) = misplaced(&there, &keys) {
                        return Err(io::Error::other(Refusal(format!(
                            "the backup's migration of table \"{}\" {found}. Most likely a \
                             charpente before 0.9.0 wrote it over rows that it had misplaced, and \
                             then this release can't restore the backup. Fix: if the node that \
                             wrote it is still there, start this release on it and archive to a \
                             new prefix. Otherwise use an older backup (CHANGELOG.md, 0.9.0)",
                            new.table
                        ))));
                    }
                }
                self.version(row)?;
            }
        }
        for effect in &effects {
            let (table, scope) = match effect {
                Effect::Put { table, scope, row } => {
                    if let Some(at) = self.versions.get(table)
                        && self.is_older(table)
                    {
                        let at = (at.version, at.fingerprint);
                        let id = older_row_id(&self.schema, table, at, row)?;
                        let rows = self.older.entry(table.clone()).or_default();
                        rows.insert((scope.unwrap_or(UNSCOPED), id));
                    }
                    (table, scope)
                }
                Effect::Delete { table, scope, id } => {
                    if let Some(rows) = self.older.get_mut(table) {
                        rows.remove(&(scope.unwrap_or(UNSCOPED), *id));
                    }
                    (table, scope)
                }
                Effect::MigratePut { table, scope, .. } => (table, scope),
                Effect::Enqueue { .. } | Effect::Emit { .. } => continue,
            };
            if self.table_scoped(table)? != scope.is_some() {
                let (scoped, unscoped) = match scope {
                    Some(_) => ("the backup", "this binary"),
                    None => ("this binary", "the backup"),
                };
                return Err(io::Error::other(Refusal(format!(
                    "table \"{table}\" is tenant-scoped in {scoped} and not in {unscoped}. Fix: \
                     run restore with the binary that last archived to this prefix"
                ))));
            }
        }
        Ok(())
    }

    /// Rows of the snapshot, for a table that `is_older`, before any `record`.
    /// What the log's migrations rewrite can only be judged with all of them.
    pub fn older_rows(&mut self, table: &str, rows: &[(u64, u64, Vec<u8>)]) {
        let held = self.older.entry(table.to_string()).or_default();
        held.extend(rows.iter().map(|(scope, id, _)| (*scope, *id)));
    }

    /// The gate, over what the last record leaves behind.
    pub fn finish(&self) -> io::Result<()> {
        for table in self.schema.table_names() {
            let Some((version, Some(fingerprint))) = self.schema.table_meta(table) else {
                continue; // FINGERPRINT: None — not a versioned table.
            };
            let record = self.versions.get(table);
            let status = gate_status(
                table,
                (version, fingerprint),
                record,
                self.tables.contains(table),
            );
            let refusal = match status {
                GateStatus::Refuse(why) => Some(why),
                GateStatus::Migrate { from } => chain(&self.schema, table, from, record).err(),
                GateStatus::Current | GateStatus::Adopt => None,
            };
            if let Some(why) = refusal {
                let or = if why.contains("Fix: ") { "Or" } else { "Fix:" };
                return Err(io::Error::other(Refusal(format!(
                    "{why}. {or} run restore with the binary that last archived to this prefix"
                ))));
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------- horizon breadcrumb

/// Design A (`.superpowers/sdd/horizon-collapse-investigation.md`, maintainer-ruled,
/// progress.md line 252): the recovery-horizon rule's ONLY witness used to be
/// the store's own `applied_seq` — a store discard-and-rebuild (`Db::open`,
/// below) erases it before `Engine::recover` ever runs, so a durable
/// corruption of an already-acked frame was silently cut instead of raising
/// the named hard error (`log.rs`'s recovery-horizon check). This sidecar
/// file, `<store_path>.horizon`, is a durable copy of the store's
/// `applied_seq` at its last checkpoint, written and barriered strictly
/// AFTER the store's own checkpoint persists — so it is always a lower bound
/// on the true durable horizon, never an over-claim. `Db::open` reads it and
/// feeds `max(store.applied_seq, breadcrumb)` into recovery instead of the
/// store's value alone.
///
/// Two fixed 12-byte slots (`u64` LE `applied_seq` + its `u32` LE CRC) at
/// offsets 0 and 12 in one file. `Disk` has no rename, so a write-new-then-
/// rename scheme isn't available; two slots are the smallest mechanism that
/// still satisfies "a torn UPDATE must not destroy the previous valid
/// witness" (each `write_at` call is its own independently-torn op in the
/// sim's crash model — module docs, `charpente-sim/src/disk.rs` — so a tear
/// of one slot's bytes can never touch the other slot's already-durable
/// bytes). Every write targets whichever slot holds the smaller (or
/// invalid/absent) value, leaving the slot holding the larger value
/// untouched; the read side takes the max of whichever slots verify. A
/// missing, torn, or CRC-invalid breadcrumb degrades to exactly `None` —
/// today's pre-breadcrumb semantics.
const HORIZON_SLOT_BYTES: u64 = 12; // u64 LE applied_seq + u32 LE crc32

fn horizon_path(store_path: &str) -> String {
    format!("{store_path}.horizon")
}

/// Reads one slot; `None` for absent, short, or CRC-invalid — never an
/// error, since a torn or missing breadcrumb must degrade silently to "no
/// witness", exactly like no breadcrumb file existing at all.
fn read_horizon_slot(file: &dyn File, len: u64, slot: u64) -> io::Result<Option<u64>> {
    let offset = slot * HORIZON_SLOT_BYTES;
    if len < offset + HORIZON_SLOT_BYTES {
        return Ok(None);
    }
    let mut buf = [0u8; HORIZON_SLOT_BYTES as usize];
    file.read_at(offset, &mut buf)?;
    let value = u64::from_le_bytes(buf[0..8].try_into().expect("8-byte slice"));
    let stored_crc = u32::from_le_bytes(buf[8..12].try_into().expect("4-byte slice"));
    Ok(if crate::crc::crc32(&buf[0..8]) == stored_crc {
        Some(value)
    } else {
        None
    })
}

/// The breadcrumb witness: the max of whichever of the two slots verify, or
/// `None` if the file is absent or neither slot verifies. Checks existence
/// via `list` first (never `Disk::open`, which creates-if-absent) so a
/// database that has never checkpointed pays no extra disk op reading a
/// breadcrumb that doesn't exist.
fn read_horizon_breadcrumb(disk: &dyn Disk, store_path: &str) -> io::Result<Option<u64>> {
    let path = horizon_path(store_path);
    if !disk.list(&path)?.iter().any(|name| name == &path) {
        return Ok(None);
    }
    let file = disk.open(&path)?;
    let len = file.len()?;
    let a = read_horizon_slot(&*file, len, 0)?;
    let b = read_horizon_slot(&*file, len, 1)?;
    Ok(match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(v), None) | (None, Some(v)) => Some(v),
        (None, None) => None,
    })
}

/// Writes `applied_seq` into whichever slot holds the smaller (or invalid)
/// existing value, then barriers the write (`File::sync` + `Disk::sync_dir`
/// — the file's directory entry must survive a crash right after this
/// returns, same fence-2 discipline as everywhere else). The OTHER slot —
/// holding the prior checkpoint's still-valid witness — is never touched, so
/// a crash mid-write leaves the breadcrumb readable at its PREVIOUS value,
/// never gone and never over-claiming.
fn write_horizon_breadcrumb(disk: &dyn Disk, store_path: &str, applied_seq: u64) -> io::Result<()> {
    let path = horizon_path(store_path);
    let file = disk.open(&path)?;
    let len = file.len()?;
    let a = read_horizon_slot(&*file, len, 0)?;
    let b = read_horizon_slot(&*file, len, 1)?;
    let slot = match (a, b) {
        (None, _) => 0,
        (_, None) => 1,
        (Some(a), Some(b)) if a <= b => 0,
        _ => 1,
    };
    let mut buf = [0u8; HORIZON_SLOT_BYTES as usize];
    buf[0..8].copy_from_slice(&applied_seq.to_le_bytes());
    let crc = crate::crc::crc32(&buf[0..8]);
    buf[8..12].copy_from_slice(&crc.to_le_bytes());
    file.write_at(slot * HORIZON_SLOT_BYTES, &buf)?;
    file.sync()?;
    disk.sync_dir(&path)?;
    Ok(())
}

/// Deletes the breadcrumb file, if any — `Seeder::new` already discards
/// `store_path` and every `wal/` segment because seeding always replaces the
/// timeline, never merges into one (its own module doc); the breadcrumb is
/// durable state ABOUT that discarded store and must go with it. Without
/// this, a stale breadcrumb from a higher-numbered prior timeline sharing
/// this disk (e.g. a demoted primary being re-seeded in place) would survive
/// into the new timeline and over-claim protection for seqs the new
/// timeline never actually acknowledged — the exact over-claim Design A's
/// lower-bound invariant forbids.
fn remove_horizon_breadcrumb(disk: &dyn Disk, store_path: &str) -> io::Result<()> {
    let path = horizon_path(store_path);
    match disk.remove(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    disk.sync_dir(&path)?;
    Ok(())
}

/// `Db::open`'s refusal of a directory where the breadcrumb alone says that
/// there were records: `held` is what the store beside no log was found to be.
/// Every honest way to an empty directory leaves no breadcrumb, except a
/// second restore that was cut off over one that had no log yet.
fn empty_node_refusal(store: &str, held: &str, through: u64) -> io::Error {
    io::Error::other(format!(
        "table store {store} {held}, and there is no log beside it, but {} says that it was \
         checkpointed through seq {through}. Nothing in this directory can give back the \
         acknowledged records from seq 0 to seq {through}, and a start would serve an empty node. \
         Nothing was deleted. Damage to the store file leaves this state, and so does a restore \
         that was cut short. Fix: run that restore again, into this directory or an empty one, or \
         restore this node from a replica or backup. {RESTORE_IS_A_RESEED}. A node that is meant \
         to start empty needs an empty directory (DESIGN §4)",
        horizon_path(store)
    ))
}

// ---------------------------------------------------------------- db

/// `Db`'s write gate (M2 sub-project 0b): three states, not a boolean or an
/// `Option`, because `Verifying` is neither "allowed" nor "forbidden and I
/// know where to send you" — it is "forbidden, and I don't yet know whether
/// I'm even in the wrong." Private to `Db`; `TxError::Verifying` is the
/// public surface a caller ever sees.
#[derive(Debug)]
enum WriteGate {
    Allowed,
    NotPrimary(String),
    Verifying(Vec<String>),
}

/// A job's declared tenancy as the tenancy refusals render it: `global`, or
/// `scoped_by = Org` with the scope's name as `JobDef.scoped_by` carries it.
fn declared_tenancy(scoped_by: Option<&str>) -> String {
    scoped_by.map_or_else(|| "`global`".to_string(), |s| format!("`scoped_by = {s}`"))
}

/// A mounted job's outbound declaration as the refusals render it.
fn declared_outbound(host: Option<&str>) -> String {
    host.map_or_else(
        || "a pure job".to_string(),
        |h| format!("`outbound = \"{h}\"`"),
    )
}

/// The lowest seq a pin still needs, given the first seq of each segment of the log.
type RetentionPin = Box<dyn Fn(&[u64]) -> u64 + Send>;

/// The composed deterministic core: WAL + store + schema. One `Db` is the
/// single writer; `transact` takes `&mut self`, so transactions are
/// serializable because two cannot exist at once.
// `Debug` is hand-written, not derived: `retention_pins` is a
// `Vec<Box<dyn Fn>>`, whose element has no `Debug` impl, and the derive
// would require one. `Db::open(..).unwrap_err()` needs SOME `Debug` bound on
// the `Ok` type, so `engine` and `cfg` are shown and `retention_pins` is
// simply omitted.
pub struct Db {
    engine: Engine<TableMachine>,
    cfg: DbConfig,
    retention_pins: Vec<RetentionPin>,
    records_since_checkpoint: u64,
    /// `WriteGate::Allowed` (the default) permits commits; `NotPrimary`
    /// (`forbid_writes`) and `Verifying` (`verify_writes`) both refuse every
    /// effectful `transact` with their own `TxError`. Gates `transact` only
    /// — `apply_shipped` is the follower's own write path and bypasses it.
    gate: WriteGate,
    /// Tables that already carry a `charpente.schema_versions` row (T6's
    /// first-write adoption): rebuilt from the store at open and by
    /// `migrate_schema`. Omitted from `Debug` like `retention_pins`.
    adopted: BTreeSet<String>,
    /// The engine's `last_applied` the moment recovery finished in `Db::open`,
    /// before anything on this handle committed.
    recovered_through: Option<u64>,
}

impl fmt::Debug for Db {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Db")
            .field("engine", &self.engine)
            .field("cfg", &self.cfg)
            .field("records_since_checkpoint", &self.records_since_checkpoint)
            .field("gate", &self.gate)
            .finish()
    }
}

impl Db {
    /// Opens the store, then recovers the WAL, replaying every durable
    /// record past the store's checkpoint into it. Recovery can fail under
    /// IO faults; it is idempotent — restart and retry. Opening the store
    /// fails one of two ways, and only one is about the file:
    ///
    /// - redb rejects the file's bytes ([`StoreRejected`]: corrupted, a
    ///   format that needs a manual upgrade, or not a redb file at all). The
    ///   store is discarded and rebuilt from the WAL — it is a
    ///   materialization of the log, never a second source of truth (DESIGN
    ///   §4) — but only while the log still holds everything back to seq 0.
    ///   Once `Db::checkpoint` has GC'd segments below its floor
    ///   (`DbConfig::retain_segments`/`checkpoint_every`), the records the
    ///   store would need no longer exist locally: rebuild is impossible and
    ///   this is a named hard error instead of a silent (wrong) rebuild.
    /// - Anything else — the disk's own IO error, or redb's latch after one —
    ///   says nothing about the bytes, so the store is left alone and the
    ///   error is returned with this site and its fix named, its kind and
    ///   text kept: a restart retries the same file. One of these no restart
    ///   fixes, and its text says so: a store file cut shorter than redb's
    ///   header with the magic number intact, which only damage outside the
    ///   crash model leaves. `Store::open` names the damage and this the fix,
    ///   by the log beside it: remove the file while the log reaches seq 0,
    ///   restore from a replica once it is compacted (DESIGN §4).
    ///
    /// The recovery-horizon rule (DESIGN §2, segment-mgmt T4): the store's
    /// `applied_seq` is the durable horizon threaded into `Engine::recover`,
    /// so a corrupt frame at-or-below it is a named hard error rather than a
    /// cut. The other half of the same rule lives here, before recovery
    /// runs at all — if the replay would start past the store's own next
    /// seq (`applied_seq + 1`, or seq 0 for a store holding no records), an
    /// entire prefix of acknowledged records has vanished from both the
    /// store and the log; that is never a shape `checkpoint`'s own gc
    /// produces, so it is refused rather than silently replayed from
    /// wherever the log happens to start. The breadcrumb never lifts that
    /// bound: it outlives the store by design, but it holds a horizon, not
    /// the records below the log's base (DESIGN §2). An empty log beside a
    /// checkpointed store replays from the horizon, so there a breadcrumb
    /// past the store refuses too. Beside no log and a store without records,
    /// it is the only word on there having been any, and the start is refused
    /// instead of serving an empty node.
    pub fn open(disk: Box<dyn Disk>, cfg: DbConfig, schema: Schema) -> io::Result<Db> {
        Db::open_gated(disk, cfg, schema, true)
    }

    fn open_gated(
        disk: Box<dyn Disk>,
        cfg: DbConfig,
        schema: Schema,
        gated: bool,
    ) -> io::Result<Db> {
        let schema = with_platform_tables(schema);
        let store = match Store::open(&*disk, &cfg.store_path) {
            Ok(store) => store,
            Err(e) => {
                // Only redb's verdict on the file's bytes may cost the store.
                // An IO error — the disk's own, or redb's latch after one —
                // is not one: discarding here deleted a healthy store, and on
                // a compacted log refused a boot with the wrong fix, over a
                // fault a restart retries (follow-up 21; found by the S4
                // review, an injected fsync failure inside `Store::open`).
                let Some(rejected) = StoreRejected::of(&e) else {
                    // `Store::open` named a file cut too short to open, which
                    // no restart fixes. Its fix is the log's: removal rebuilds
                    // the store only from a log that still reaches seq 0
                    // (S5 R-I1).
                    if e.kind() == io::ErrorKind::UnexpectedEof {
                        let prefix = format!("{}/", cfg.wal.dir);
                        let base = match disk.list(&prefix)?.first() {
                            Some(first) => Some(parse_segment_name(&cfg.wal.dir, first)?),
                            None => None,
                        };
                        let fix = match base {
                            Some(0) => format!(
                                "The log beside it still reaches seq 0, so remove {} and \
                                 restart: the next boot rebuilds the store from the log",
                                cfg.store_path
                            ),
                            Some(base) => format!(
                                "The log beside it starts at seq {base}, so this store holds \
                                 the only copy of the records below it and cannot be rebuilt: \
                                 restore this node from a replica or backup. \
                                 {RESTORE_IS_A_RESEED}"
                            ),
                            None => format!(
                                "The log beside it is empty, so this store holds the only \
                                 copy of its records and cannot be rebuilt: restore this node \
                                 from a replica or backup. {RESTORE_IS_A_RESEED}"
                            ),
                        };
                        return Err(io::Error::new(e.kind(), format!("{e}. {fix} (DESIGN §4)")));
                    }
                    return Err(io::Error::new(
                        e.kind(),
                        format!(
                            "table store {} failed to open on an IO error, which says nothing \
                             about the file's bytes, so the store was left as it is: {e}. \
                             Restart to retry the same file; if every restart fails the same \
                             way, the disk under it is failing (DESIGN §4)",
                            cfg.store_path
                        ),
                    ));
                };
                // Peek the log's floor before touching the store: if it has
                // been compacted past seq 0, the records below the store's
                // last checkpoint are gone for good and rebuilding would
                // silently lose them — refuse instead (DESIGN §4).
                let prefix = format!("{}/", cfg.wal.dir);
                let names = disk.list("")?;
                if let Some(first) = names.iter().find(|name| name.starts_with(&prefix)) {
                    let base = parse_segment_name(&cfg.wal.dir, first)?;
                    if base > 0 {
                        return Err(io::Error::other(match rejected.reason {
                            Rejection::UpgradeRequired { version } => format!(
                                "table store cannot open ({e}) and the log is compacted to seq \
                                 {base} — redb reads the store as file format version \
                                 {version}, which it opens only after a manual upgrade, and the \
                                 records below its last checkpoint no longer exist locally, so \
                                 it cannot be rebuilt from the log alone. No charpente release \
                                 has written a format below 3, so on a store this node created \
                                 the version byte is damage: restore this node from a replica \
                                 or backup. {RESTORE_IS_A_RESEED}. Only a format-2 file written \
                                 by something else can \
                                 be upgraded in place, with redb 2.6's `Database::upgrade()`; \
                                 format 1 has no in-place upgrade (DESIGN §4)"
                            ),
                            Rejection::Corrupted | Rejection::NotARedbFile => format!(
                                "table store cannot open ({e}) and the log is compacted to seq \
                                 {base} — the records below the store's last checkpoint no \
                                 longer exist locally, so the store cannot be rebuilt from the \
                                 log alone; restore this node from a replica or backup, or \
                                 widen DbConfig::retain_segments. {RESTORE_IS_A_RESEED} \
                                 (DESIGN §4)"
                            ),
                        }));
                    }
                } else if names.contains(&horizon_path(&cfg.store_path))
                    && let Some(through) = read_horizon_breadcrumb(&*disk, &cfg.store_path)?
                {
                    // No log to rebuild it from. What a crash tears is a
                    // store's creation, before there is a breadcrumb.
                    return Err(empty_node_refusal(
                        &cfg.store_path,
                        &format!("can't be opened ({e})"),
                        through,
                    ));
                }
                // A store redb rejects is discarded and rebuilt from the WAL
                // — it is a materialization of the log, never a second source
                // of truth (DESIGN §4). E.g. a crash can tear the store's
                // creation, leaving durable bytes redb rejects on every later
                // open (found by seed 0x1f733f8d9eebf822).
                match disk.remove(&cfg.store_path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                // Barrier the removal before rebuilding: an unsynced removal
                // that a later crash resurrects must not shadow the rebuilt
                // store with the bricked one it was discarded for.
                disk.sync_dir(&cfg.store_path)?;
                Store::open(&*disk, &cfg.store_path)?
            }
        };
        let skip_through = store.applied_seq()?;
        // The recovery-horizon WITNESS (horizon breadcrumb, above): a store
        // discard leaves `skip_through` at `None`, but a durable breadcrumb
        // from the store's last checkpoint can still supply the horizon —
        // `max` because the breadcrumb is only ever a lower bound (never
        // written ahead of the store's own checkpoint) and the store's own
        // value, when present, is always at least as current. Deliberately
        // NOT used for `TableMachine.skip_through` below: that field decides
        // whether a replayed record's writes are already reflected in the
        // store and must be skipped, which must stay tied to the store's
        // TRUE state — a discarded (fresh, empty) store has nothing to skip,
        // breadcrumb or not.
        let witness = match read_horizon_breadcrumb(&*disk, &cfg.store_path)? {
            Some(b) => Some(skip_through.map_or(b, |s| s.max(b))),
            None => skip_through,
        };
        // Recovery-horizon rule, vanished-prefix half (segment-mgmt T4; T2/T3
        // review adjudication). Checkpoint-driven gc can only ever leave the
        // log's floor at or below its own checkpoint's applied_seq + 1 (T2's
        // safety proof) — never above it. So a replay that would start past
        // the store's own next seq means the records between them are gone
        // from the log AND the store: nothing can rebuild them. Measured
        // against the store, never the breadcrumb (S5 R2-M1): the breadcrumb
        // outlives the store by design and holds a horizon, not the records
        // below the log's base, so a store removed by hand (or by a re-seed a
        // crash cut short, seed 0x64a183075fd398b9) or an older copy put back
        // over a newer breadcrumb used to pass a check against it and panic
        // in the replay. Peeked here, before Engine::recover runs, so the
        // hard error mutates nothing (same peek style as the unopenable-store
        // branch above).
        let next = skip_through.map_or(0, |applied| applied + 1);
        let horizon = witness.map_or(0, |applied| applied + 1);
        let prefix = format!("{}/", cfg.wal.dir);
        let log_base = match disk.list(&prefix)?.first() {
            Some(first) => Some(parse_segment_name(&cfg.wal.dir, first)?),
            None => None,
        };
        if let (None, None, Some(through)) = (skip_through, log_base, witness) {
            return Err(empty_node_refusal(
                &cfg.store_path,
                "holds no records",
                through,
            ));
        }
        // Where the replay starts: the log's base, or for an empty log beside
        // a checkpointed store the segment the arm below lays at the horizon.
        let replay_from = match log_base {
            Some(base) => Some(base),
            None if skip_through.is_some() => Some(horizon),
            None => None,
        };
        if let Some(from) = replay_from
            && from > next
        {
            let (held, cause) = match skip_through {
                None => (
                    "holds no records".to_string(),
                    "Removing the store by hand leaves this state, and so does a re-seed a \
                     crash cut short",
                ),
                Some(applied) => (
                    format!(
                        "holds records only through seq {applied}, the durable horizon its own \
                         checkpoint vouches for"
                    ),
                    "Putting back an older copy of the store without its log leaves this \
                     state, and so do corruption and entry loss",
                ),
            };
            let log = match log_base {
                Some(base) => format!("the log beside it starts at seq {base}"),
                None => format!(
                    "the log beside it is empty, and the horizon breadcrumb records a \
                     checkpoint through seq {}",
                    from - 1
                ),
            };
            return Err(io::Error::other(format!(
                "table store {} {held}, but {log}: the acknowledged records from seq {next} to \
                 seq {} exist in neither the store nor the log, so the store cannot be rebuilt \
                 from the log. {cause}; restore this node from a replica or backup. \
                 {RESTORE_IS_A_RESEED} (DESIGN §4)",
                cfg.store_path,
                from - 1
            )));
        }
        // A checkpointed store beside an EMPTY log directory: the
        // mid-seed-finish crash shape (found by replication T6, seed
        // 0xcaef83b2feb5edf5). `Seeder::finish` checkpoints the store at
        // N and only then lays the seed segment and barriers its name —
        // a crash between the two leaves exactly this state. It proves
        // nothing was lost: every other route to a checkpointed store
        // leaves at least one name-barriered segment (a segment's
        // directory entry is barriered before any frame lands in it —
        // DESIGN §2's fence 2), so no record above the horizon can have
        // been acknowledged. Lay the segment `finish` would have — base
        // = applied_seq + 1, this fn's `next`, which the refusal above has
        // made equal to the horizon (§2 calls applied_seq itself the
        // horizon, so in §2's words base = horizon + 1), nothing to replay
        // — instead of letting `Wal::open` start a fresh log at 0 and trip
        // the outran-durable-truth assert below. Safe only because the
        // store was durable when `applied_seq` was read: a failed seed
        // leaves it in the page cache, and nothing here syncs it — redb
        // 4.3.0's writable open does (DESIGN §4, pinned by `a_seeded_store_-
        // a_restarted_node_lays_its_segment_from_survives_the_next_power_loss`).
        if log_base.is_none() && skip_through.is_some() {
            disk.open(&segment_name(&cfg.wal.dir, next))?;
            disk.sync_dir(&prefix)?;
        }
        // Seed the replay-time version map (the two-pass gate) from the
        // CHECKPOINTED store; tail records update it live as their
        // adoption/watermark rows apply.
        let versions = recorded_versions(&store, &schema)?;
        let machine = TableMachine {
            unindexed: Unindexed::at_open(&store, &schema)?,
            store,
            schema,
            skip_through,
            enqueued: Vec::new(),
            versions,
            saw_below: BTreeSet::new(),
            behind: BTreeSet::new(),
        };
        // Negative space: a replay starts at or below the store's own next
        // seq. Starting past it applies records across a gap, and the store
        // panics at the first one; the refusal above must have caught this.
        assert!(
            replay_from.is_none_or(|from| from <= next),
            "Db::open is about to replay a log starting at seq {replay_from:?} into a store whose \
             next seq is {next} — a replay must start at or below the store's own next seq, and \
             the vanished-prefix refusal above must have caught this"
        );
        let mut engine = Engine::recover(disk, cfg.wal.clone(), machine, witness)?;
        // Recovery replay must not leak into the kernel's incremental feed —
        // the dispatcher rebuilds its due-heap from a Pending scan at open.
        engine.machine_mut().enqueued.clear();
        if let Some(applied) = skip_through {
            let durable = engine.last_applied();
            assert!(
                durable.is_some_and(|d| d >= applied),
                "store applied_seq {applied} is ahead of the durable log end {durable:?} — \
                 the store outran durable truth, which append→sync→apply forbids"
            );
        }
        let replayed = engine.last_applied() != skip_through;
        let recovered_through = engine.last_applied();
        let mut db = Db {
            engine,
            cfg,
            retention_pins: Vec::new(),
            records_since_checkpoint: 0,
            gate: WriteGate::Allowed,
            adopted: BTreeSet::new(),
            recovered_through,
        };
        // Post-replay: the authoritative pure checks against the now-current
        // store (a drifted/downgraded table with a CLEAN tail still refuses;
        // a bump with a clean tail is fine here — the executor runs later, on
        // a writable node, via migrate_schema).
        let behind = db.check_schema_gate(gated)?;
        db.reload_adopted()?;
        // Persist-store-at-open-after-replay (spec §2): makes "boot the
        // previous binary once" the complete barrier remedy. Conditional on
        // having replayed so no-op opens add zero disk ops (the pinned-seed
        // rule, same rationale as adoption-at-first-write). Deliberately a
        // store persist only, NOT a full `Db::checkpoint` — see
        // `persist_store_at_open`.
        if replayed {
            db.persist_store_at_open()?;
        }
        db.build_indexes(&behind)?;
        db.engine.machine_mut().behind = behind;
        Ok(db)
    }

    /// Runs one transaction: `f` reads through `tx` and buffers effects; on
    /// `Ok` the effects commit as one durable log record and apply to the
    /// store; on `Err(TxError::App)` nothing was written; on
    /// `Err(TxError::Io)` the outcome is unknown — an append or sync that
    /// failed after `f` returned may still leave the record durable, and the
    /// next recovery replays it. A transaction with no effects writes nothing
    /// and consumes no seq.
    ///
    /// A group of one (spec §1): `transact` is exactly `begin_group` + one
    /// `stage` + `commit`, so the single-transaction path and a batched path
    /// run the identical instruction sequence — batch-of-one byte identity
    /// (spec §7) is a property of the code, not something tests must keep
    /// true by hand.
    ///
    /// It cannot mint, so `f` enqueueing an outbound job (`Job::OUTBOUND`)
    /// panics by name. Stage one through `Db::begin_group_minting`, or in a
    /// test through `App::transact_for_tests`.
    pub fn transact<T, E>(
        &mut self,
        f: impl FnOnce(&mut Tx) -> Result<T, E>,
    ) -> Result<T, TxError<E>> {
        self.transact_with(None, f)
    }

    /// `transact` with the transaction's time in hand, so `tx.now()` reads
    /// `now` rather than panicking.
    pub fn transact_at<T, E>(
        &mut self,
        now: WallTime,
        f: impl FnOnce(&mut Tx) -> Result<T, E>,
    ) -> Result<T, TxError<E>> {
        self.transact_with(Some(now), f)
    }

    fn transact_with<T, E>(
        &mut self,
        now: Option<WallTime>,
        f: impl FnOnce(&mut Tx) -> Result<T, E>,
    ) -> Result<T, TxError<E>> {
        let mut g = self.begin_group().map_err(TxError::Io)?;
        g.now = now;
        let out = g.stage(f)?;
        // `applied` is consulted through the SAME rule the kernel's batched
        // tail uses (`CommitFailure::invalidates`), not discarded. A lone
        // transaction does have a partial-batch question after all — the
        // degenerate one — and answering it differently here is what broke
        // batch-of-one response identity (maintainer ruling 2026-08-12). A record
        // that reached the store keeps its `Ok` even if the cadence
        // checkpoint then failed.
        //
        // But only swallow a failure something ELSE will report (T6 review
        // I-1, maintainer ruling 2026-08-12). The original form ended "the engine
        // is poisoned either way and the kernel stops on its own check",
        // which is measurably false: `write_horizon_breadcrumb` is raw
        // `Disk` IO behind neither `Wal::guard` nor `DiskBackend`, so a sync
        // failure there latches nothing, poisons nothing, and — swallowed —
        // freezes WAL GC and the breadcrumb forever with nobody told. That
        // is the shape of the gap M2 sub-project 0a existed to close, and it
        // would have reached every `transact` caller: jobs reported `Done`,
        // cron, `migrate_schema`, app code.
        let staged = !g.is_empty();
        if let Err(failure) = g.commit() {
            let reported_elsewhere = self.poisoned() || self.store_failed();
            if failure.invalidates(0, staged) || !reported_elsewhere {
                return Err(TxError::Io(failure.error));
            }
        }
        Ok(out)
    }

    /// Opens a group over one store snapshot (spec §1–§2): `Group::stage`
    /// runs handlers against it, buffering each one's effects and merging
    /// its overlay into the group's; `Group::commit` appends every queued
    /// record, syncs ONCE for however many staged, then applies each in seq
    /// order — the append→sync→apply discipline of a lone transaction,
    /// N-wide, and apply stays strictly after sync either way.
    ///
    /// The group cannot mint: staging a fresh outbound enqueue (`Job::OUTBOUND`)
    /// into it panics by name (a re-issue's key is copied from its Dead
    /// record, not drawn, so it stages). `Db::begin_group_minting` opens one that can,
    /// and a test can use `App::transact_for_tests`.
    pub fn begin_group(&mut self) -> io::Result<Group<'_>> {
        let snapshot = self.snapshot()?;
        Ok(Group {
            snapshot,
            overlay: GroupOverlay::new(),
            records: Vec::new(),
            staged_adoptions: BTreeSet::new(),
            mint: None,
            now: None,
            db: self,
        })
    }

    /// `begin_group` for the App's staging paths (plan amendment A9): what
    /// they stage can enqueue an outbound job, whose idempotency key is drawn
    /// from `mint` when it is staged — never at apply, which must stay a pure
    /// function of the record (outbound-effects spec §6).
    pub fn begin_group_minting<'g>(&'g mut self, mint: &'g dyn Entropy) -> io::Result<Group<'g>> {
        let mut group = self.begin_group()?;
        group.mint = Some(mint);
        Ok(group)
    }

    /// A consistent read-only view for queries outside transactions.
    ///
    /// Handing one out hands out every tenant (ruling R48). A `Snapshot`
    /// carries no principal, so its scope-taking reads
    /// (`get_scoped`/`scan_scoped`/`scan_from_scoped`/`scan_by_scoped`) and
    /// its raw reads name a tenant on the caller's word, with no
    /// `Tenant::authorize` anywhere on the path. The tenancy guarantee covers
    /// the typed surface the framework hands app logic — a handler and a job
    /// receive a `Tx`, and reaching a scoped table through one requires
    /// `Tx::open_scope` and the tenant's own check. Whoever holds a `Db`
    /// holds the store, with the operator's standing.
    ///
    /// A read of a table that still waits for its migration (`Db::behind`) is
    /// refused with a `TableBehindRefusal`, here and in a transaction, which
    /// reads through one of these. The raw reads aren't.
    pub fn snapshot(&self) -> io::Result<Snapshot> {
        let machine = self.engine.machine();
        let mut snapshot = machine.store.snapshot()?;
        if !machine.behind.is_empty() {
            let version = |&table| (table, machine.behind_by(table));
            snapshot.behind = Some(Box::new(Behind {
                tables: machine.behind.iter().map(version).collect(),
                arrives: match &self.gate {
                    WriteGate::Allowed => "Start the app's node, which migrates before it \
                                           serves, and read then"
                        .to_string(),
                    WriteGate::NotPrimary(primary) => format!(
                        "This node follows {primary}: the migration comes from there, and the \
                         table can be read here as soon as it has arrived"
                    ),
                    WriteGate::Verifying(_) => "This node was the primary before it restarted, \
                                                and migrates them itself as soon as its \
                                                followers have answered that none of them was \
                                                promoted"
                        .to_string(),
                },
            }));
        }
        Ok(snapshot)
    }

    /// How many index entries this node's reads have walked since it opened
    /// (`Store::index_entries_walked`): the intent sweep's, the only reads
    /// that walk an index. Not for apps: a test pins the sweep's cost with it,
    /// since no result of the sweep shows how much of the record it read.
    #[doc(hidden)]
    pub fn index_entries_walked(&self) -> u64 {
        self.engine.machine().store.index_entries_walked()
    }

    /// This node's store write-transaction schedule digest
    /// (`Store::write_schedule`) — how its records were grouped into store
    /// commits, which is what redb's physical layout depends on. Two nodes at
    /// the same log position agree on rows and counters regardless; they agree
    /// on store BYTES only when this also matches (DESIGN §1, property 1).
    pub fn store_write_schedule(&self) -> u64 {
        self.engine.machine().store.write_schedule()
    }

    /// The event id counter (meta counter; `0` when unset) — same access
    /// shape as `Snapshot::next_job_id`.
    pub fn next_event_id(&self) -> io::Result<u64> {
        self.snapshot()?.next_event_id()
    }

    /// The seed frontier `(seq, frontier_crc)` this store was built at, if it
    /// was seeded (`Seeder::finish`) — `None` for a store opened from an
    /// ordinary log. The seq is pinned at seed time and never advances (the
    /// CRC is only valid for that one seq); callers compare it against
    /// `last_applied` before trusting the CRC. Used by `charpente::repl` to
    /// prove a freshly-seeded node's position (`hello_position`) and to chain
    /// the frontier through a seeded-then-promoted primary (`begin_seeding`).
    pub fn seed_frontier(&self) -> io::Result<Option<(u64, u32)>> {
        self.snapshot()?.seed_frontier()
    }

    /// Jobs materialized by transactions since the last drain — the
    /// kernel's incremental feed for its due-heap. Recovery replay does not
    /// appear here; the dispatcher rebuilds from a Pending scan at open.
    pub fn drain_enqueued(&mut self) -> Vec<Enqueued> {
        std::mem::take(&mut self.engine.machine_mut().enqueued)
    }

    /// Durably persists the store, bounding recovery replay at this seq,
    /// then deletes WAL segments below the checkpoint (respecting the
    /// retention pin and `DbConfig::retain_segments`).
    pub fn checkpoint(&mut self) -> io::Result<()> {
        let store = &self.engine.machine().store;
        store.checkpoint()?;
        let applied = store.applied_seq()?;
        // Horizon breadcrumb (Design A): written strictly AFTER the store's
        // own checkpoint above persisted `applied`, so the breadcrumb is
        // always a lower bound on the true durable horizon. A fresh store
        // that has never applied anything (`applied = None`) has nothing to
        // record — the breadcrumb, like the store, simply stays absent.
        // Failure here has the SAME semantics as any other IO failure in
        // this function: it bubbles up via `?`, no new poisoning invented.
        if let Some(applied) = applied {
            write_horizon_breadcrumb(self.engine.wal().disk(), &self.cfg.store_path, applied)?;
        }
        let keep_from = applied.map_or(0, |s| s + 1);
        // Event retention GC runs ONLY here, at the cadence-driven
        // checkpoint — never inside `transact`/`Store::apply`, because GC is
        // not a log record. That is the determinism argument: a primary and
        // every follower replay the identical log and checkpoint on the
        // identical applied-records cadence (`DbConfig::checkpoint_every`),
        // so they compute the identical floor and delete the identical
        // EventRows at identical seq boundaries — fingerprint-at-equal-seq
        // equality holds (proven by `charpente/tests/replication.rs`'s
        // fingerprint oracle, which walks every registered table including
        // `charpente.events`). The has-work gate below is part of the same
        // argument (identical rows ⇒ identical gate on every node) — and it
        // keeps a checkpoint with nothing to delete from committing a write
        // transaction at all, so event-free databases checkpoint exactly as
        // they did before events existed.
        let snap = store.snapshot()?;
        let floor = snap
            .next_event_id()?
            .saturating_sub(self.cfg.event_retention);
        let has_work = floor > 0 && snap.first_event_id()?.is_some_and(|first| first < floor);
        drop(snap);
        if has_work {
            store.gc_events(floor)?;
        }
        self.records_since_checkpoint = 0;
        let pins = &self.retention_pins;
        self.engine.wal_mut().gc_over(
            |bases| pins.iter().map(|p| p(bases)).fold(keep_from, u64::min),
            self.cfg.retain_segments,
        )
    }

    /// The spec §2 "the store checkpoints at open" step (persist-store-at-
    /// open-after-replay), deliberately NARROWER than `Db::checkpoint`: it
    /// advances the store's durable `applied_seq` and nothing else — no
    /// event-retention GC, no WAL segment GC, `records_since_checkpoint`
    /// untouched. Retention/segment GC must stay EXCLUSIVELY on the cadence-
    /// driven (`checkpoint_every`) schedule the realtime tail oracle is
    /// validated against; running GC at this extra, open-triggered site
    /// perturbs the deterministic GC schedule (a full checkpoint here deleted
    /// events out from under an in-flight subscriber — realtime seed
    /// 0xa2f2fa03568749d4 — and diverged primary/follower event floors at
    /// equal seq).
    fn persist_store_at_open(&self) -> io::Result<()> {
        self.engine.machine().store.checkpoint()
    }

    /// The smallest retained `EventRow` id — `next_event_id` when the table
    /// holds nothing (either no emit has ever happened, or `checkpoint`'s GC
    /// has deleted every row up to the tail). Never exceeds `next_event_id`:
    /// GC only ever deletes ids strictly below it. Subscribers compare their
    /// cursor against this to detect they have fallen off retention. Read
    /// from the oldest row's key, never its bytes (`first_event_id`), so a
    /// corrupt row at the floor fails only a tail that reaches it.
    pub fn event_floor(&self) -> io::Result<u64> {
        let snap = self.snapshot()?;
        match snap.first_event_id()? {
            Some(first) => {
                // Negative space: every stored event id was minted below the
                // counter, and GC never touches the counter — so the floor
                // can never reach, let alone exceed, next_event_id.
                let next = snap.next_event_id()?;
                assert!(
                    first < next,
                    "event_floor: smallest retained event id {first} is not below \
                     next_event_id {next} — an event exists that the counter never minted"
                );
                Ok(first)
            }
            None => snap.next_event_id(),
        }
    }

    /// Registers a floor `checkpoint`'s GC will never delete past — e.g. a
    /// replication cursor, or the archive's un-uploaded segment (archive
    /// spec §5). **Pins accumulate; the effective floor is the min over all
    /// of them.** A pin that is not holding returns `u64::MAX`.
    ///
    /// Renamed from `pin_retention`, which overrode: two subsystems now hold
    /// floors independently, and an override would have let whichever
    /// registered last silently delete the other's records.
    pub fn add_retention_pin(&mut self, pin: Box<dyn Fn() -> u64 + Send>) {
        self.add_retention_pin_over(Box::new(move |_: &[u64]| pin()));
    }

    /// `add_retention_pin`, for a pin that has a limit. Every `checkpoint`
    /// gives it the first seq of each segment of the log, oldest first, and the
    /// open one is the last. So it can see how much it holds, and let go of it
    /// even if whoever registered it does nothing any more.
    #[doc(hidden)]
    pub fn add_retention_pin_over(&mut self, pin: RetentionPin) {
        self.retention_pins.push(pin);
    }

    /// The effective retention floor: the min over registered pins, or
    /// `u64::MAX` when none holds. A pin with a limit answers as if it were
    /// within it.
    pub fn retention_floor(&self) -> u64 {
        self.retention_pins
            .iter()
            .map(|p| p(&[]))
            .min()
            .unwrap_or(u64::MAX)
    }

    /// Marks this node a read-only follower: every further effectful
    /// `transact` returns `TxError::NotPrimary { primary }` naming where
    /// writes go instead (DESIGN §5). Reads and effect-free transactions are
    /// unaffected; `apply_shipped` is a separate path this never gates.
    pub fn forbid_writes(&mut self, primary: String) {
        self.gate = WriteGate::NotPrimary(primary);
    }

    /// Restores commits — the primary role, or a promoted follower's first
    /// act, or a witness-verifying node once every witness has answered.
    pub fn allow_writes(&mut self) {
        self.gate = WriteGate::Allowed;
    }

    /// Marks this node write-gated-pending-verification (M2 sub-project 0b):
    /// a durable primary that just restarted with a non-empty witness set,
    /// unsure whether one of its followers was promoted while it was down.
    /// Every further effectful `transact` returns `TxError::Verifying {
    /// unreached }` naming the witness set passed here — never a primary
    /// address, since this node may still be the legitimate one. Reads and
    /// effect-free transactions are unaffected, same as `forbid_writes`. The
    /// caller (Task 5's boot probe) resolves the gate by calling
    /// `allow_writes` once every witness answers "not a primary", or
    /// `forbid_writes` if one answers "primary"; it calls this exactly once,
    /// so the rendered list does not shrink as individual witnesses answer.
    pub fn verify_writes(&mut self, unreached: Vec<String>) {
        assert!(
            !unreached.is_empty(),
            "Db::verify_writes called with an empty witness list — call allow_writes instead; \
             an empty list has nothing left to verify"
        );
        assert!(
            !matches!(self.gate, WriteGate::NotPrimary(_)),
            "Db::verify_writes called while forbid_writes was already in effect — this would \
             replace an honest \"go to X\" 421 with an \"I might still be the primary\" 503; \
             call forbid_writes (or allow_writes) instead of layering verify_writes on top of \
             NotPrimary. Verifying -> Verifying stays legal, so re-gating with a smaller list \
             is supported — though the shipped replication caller gates exactly once."
        );
        self.gate = WriteGate::Verifying(unreached);
    }

    pub fn writes_allowed(&self) -> bool {
        matches!(self.gate, WriteGate::Allowed)
    }

    /// True while the witness boot gate is unresolved (M2 sub-project 0b):
    /// this node believes it is the primary but has not confirmed that none
    /// of the followers it shipped to was promoted while it was down.
    ///
    /// Distinct from `!writes_allowed()`, which is also true on an ordinary
    /// follower. Callers need the distinction when the question is "may I act
    /// on a timeline I have not confirmed I own" rather than "may I write" —
    /// `decide_hello` refuses to seed a newcomer in this state.
    pub fn verifying(&self) -> bool {
        matches!(self.gate, WriteGate::Verifying(_))
    }

    /// Registers each mounted job type's payload shape, declared tenancy and
    /// outbound host (`(name, fingerprint, scoped_by, outbound)`, where
    /// `scoped_by` is `JobDef`'s scope name paired with its `scope_type`,
    /// `None` for a `global` job, and `outbound` is the host its
    /// `JobDef.outbound` calls, `None` for a pure job) so
    /// `pending_job_shape_refusal` can name a Pending row this binary would
    /// decode under a foreign shape or dispatch into the wrong tenancy, and
    /// `Group::stage` can refuse an enqueue that disagrees with a mounted name
    /// on shape, on tenant presence, on scope type, or on whether it is
    /// outbound. `App::mount_jobs` calls it with the `JobDef`s it mounts.
    /// Re-registering the same declaration is a no-op.
    pub fn register_job_shapes(
        &mut self,
        shapes: &[(&'static str, u64, DeclaredTenancy, Option<&'static str>)],
    ) {
        let registry = &mut self.engine.machine_mut().schema.job_shapes;
        for &(name, fingerprint, scoped_by, outbound) in shapes {
            let Some((prev_fingerprint, prev_scoped_by, prev_outbound)) =
                registry.insert(name, (fingerprint, scoped_by, outbound))
            else {
                continue;
            };
            assert!(
                (prev_fingerprint, prev_scoped_by, prev_outbound)
                    == (fingerprint, scoped_by, outbound),
                "job \"{name}\" registered with two declarations (shape {prev_fingerprint:#x}, \
                 {}, {}; then shape {fingerprint:#x}, {}, {}{}) — a job name has one shape, one \
                 tenancy and one outbound declaration, and `App::mount_jobs` refuses a \
                 duplicate name, so a second `register_job_shapes` call named it again; \
                 register each job name once",
                declared_tenancy(prev_scoped_by.map(|(scope, _)| scope)),
                declared_outbound(prev_outbound),
                declared_tenancy(scoped_by.map(|(scope, _)| scope)),
                declared_outbound(outbound),
                if prev_scoped_by != scoped_by
                    && prev_scoped_by.map(|(scope, _)| scope) == scoped_by.map(|(scope, _)| scope)
                {
                    ", a different scope type of the same name"
                } else {
                    ""
                }
            );
        }
    }

    /// The check that runs wherever dispatch could start (payload-shapes spec
    /// §4, amendment A1): at kernel start on a writable node, whenever the
    /// kernel's write gate opens (a witness gate opening, a completed
    /// switchover), and before a promote flips the role. `Some(refusal)`
    /// names every Pending job of a registered type whose recorded shape is
    /// not the one this binary compiled — a row with no recorded shape
    /// included — one line per job type; then every Pending job of the
    /// compiled shape whose tenant presence disagrees with the declaration
    /// this binary mounts (job-tenancy final review M4), one line per job
    /// type, since the dispatcher would open no tenant for a scoped job or
    /// one for a global job. Done and Dead rows are never decoded again and
    /// are ignored; a Pending row of an UNREGISTERED name keeps its own path
    /// (dispatch's "not registered" dead-letter).
    pub fn pending_job_shape_refusal(&self) -> io::Result<Option<String>> {
        const LISTED_IDS: usize = 5;
        let registry = &self.engine.machine().schema.job_shapes;
        if registry.is_empty() {
            return Ok(None);
        }
        let listed = |ids: &[u64]| {
            let mut listed: Vec<String> = ids.iter().take(LISTED_IDS).map(u64::to_string).collect();
            if ids.len() > LISTED_IDS {
                listed.push("…".to_string());
            }
            listed.join(", ")
        };
        let mut foreign: BTreeMap<&'static str, (Vec<u64>, BTreeSet<Option<u64>>)> =
            BTreeMap::new();
        let mut mistenanted: BTreeMap<&'static str, Vec<u64>> = BTreeMap::new();
        for job in self.snapshot()?.scan::<JobRow>()? {
            if job.status != crate::job::JobStatus::Pending {
                continue;
            }
            let Some((&name, &(compiled, scoped_by, _))) =
                registry.get_key_value(job.name.as_str())
            else {
                continue;
            };
            if job.shape != Some(compiled) {
                let (ids, recorded) = foreign.entry(name).or_default();
                ids.push(job.id.raw());
                recorded.insert(job.shape);
            } else if job.scope.is_some() != scoped_by.is_some() {
                // Presence is all a row can disagree on: it records a tenant
                // id and never its scope type, which only `Group::stage`
                // sees (job-tenancy final review N1).
                mistenanted.entry(name).or_default().push(job.id.raw());
            }
        }
        if foreign.is_empty() && mistenanted.is_empty() {
            return Ok(None);
        }
        let mut lines: Vec<String> = foreign
            .into_iter()
            .map(|(name, (ids, recorded))| {
                let recorded: Vec<String> = recorded
                    .into_iter()
                    .map(|shape| match shape {
                        Some(shape) => format!("{shape:#x}"),
                        None => "none — enqueued before job shapes were tagged".to_string(),
                    })
                    .collect();
                format!(
                    "{} Pending \"{name}\" job(s) (ids {}) were enqueued under a different shape \
                     of {name} (recorded {}; this binary {:#x}) — this binary will not decode \
                     them; run the binary that enqueued them until they are Done or Dead, then \
                     deploy this one, or restore whichever of {name}'s fields, its \
                     `global`/`scoped_by` declaration, its `outbound` declaration or its tenant \
                     type's `NAME` changed, and give the new shape its own #[job] type under a \
                     new name (GUIDE §6)",
                    ids.len(),
                    listed(&ids),
                    recorded.join(", "),
                    registry[name].0
                )
            })
            .collect();
        lines.extend(mistenanted.into_iter().map(|(name, ids)| {
            let scoped_by = registry[name].1.map(|(scope, _)| scope);
            format!(
                "{} Pending \"{name}\" job(s) (ids {}) carry {}, but this binary declares {name} \
                 {} — the enqueue family writes a tenant exactly for a `scoped_by` job, so \
                 something that contradicts {name}'s #[job] wrote these rows: a hand-written \
                 `impl Job` or `JobDef`, or a raw store write; this binary will not dispatch \
                 them; mount {name} as its #[job] declares it, or restore the store from a \
                 replica or backup taken before these rows were written. \
                 {RESTORE_IS_A_RESEED} (GUIDE §6)",
                ids.len(),
                listed(&ids),
                if scoped_by.is_some() {
                    "no tenant"
                } else {
                    "a tenant"
                },
                declared_tenancy(scoped_by)
            )
        }));
        Ok(Some(lines.join("\n")))
    }

    /// Applies frames shipped from the primary: the follower's only write
    /// path (DESIGN §5). Runs the checkpoint cadence like transact — a
    /// follower checkpoints and GCs its own log on the same schedule.
    pub fn apply_shipped(&mut self, frames: &[(u64, Vec<u8>)]) -> io::Result<()> {
        if frames.is_empty() {
            return Ok(());
        }
        self.engine.submit_batch(frames)?;
        self.records_since_checkpoint += frames.len() as u64;
        if self.cfg.checkpoint_every > 0
            && self.records_since_checkpoint >= self.cfg.checkpoint_every
        {
            self.checkpoint()?;
        }
        Ok(())
    }

    /// The disk this database is on and its store file's path there, for the
    /// one file another crate keeps beside the store: the archive's receipt
    /// (`charpente::archive`), which has to share the fate of the log it is
    /// about.
    #[doc(hidden)]
    pub fn beside_the_store(&self) -> (&dyn Disk, &str) {
        (self.engine.wal().disk(), &self.cfg.store_path)
    }

    /// Verified read-back of committed records for the shipper; `up_to` is
    /// capped at `last_applied`, so the unsynced tail never travels.
    pub fn read_log(&self, from_seq: u64, max_bytes: usize) -> io::Result<Vec<(u64, Vec<u8>)>> {
        let Some(last) = self.engine.last_applied() else {
            return Ok(Vec::new());
        };
        if from_seq > last {
            return Ok(Vec::new());
        }
        self.engine.wal().read_from(from_seq, last, max_bytes)
    }

    /// `read_log` through `up_to` at most, going on from where this reader's
    /// last call stopped (`Wal::read_on`) instead of walking the segment
    /// again from its start: what a reader that comes back every second
    /// needs, on the thread that also serves requests. It returns no frames
    /// once it has walked `max_walk` bytes on the way to `from_seq`, and the
    /// next call goes on from there.
    #[doc(hidden)]
    pub fn read_log_on(
        &self,
        from_seq: u64,
        up_to: u64,
        max_bytes: usize,
        max_walk: u64,
        at: &mut Option<LogPosition>,
    ) -> io::Result<Vec<(u64, Vec<u8>)>> {
        match self.engine.last_applied().map(|last| last.min(up_to)) {
            Some(end) if from_seq <= end => self
                .engine
                .wal()
                .read_on(from_seq, end, max_bytes, max_walk, at),
            _ => Ok(Vec::new()),
        }
    }

    pub fn last_applied(&self) -> Option<u64> {
        self.engine.last_applied()
    }

    /// The last sequence number recovery left applied when this handle
    /// opened, `None` for an empty log; it never changes for the handle's
    /// life. Recovery refuses a bad frame at or below the store's horizon and
    /// cuts at one above it, never leaving a hole, so every record of the
    /// pre-crash timeline at or below this value survived and every one above
    /// it was cut. Sequence numbers are reused after a cut (the new timeline's
    /// next record takes the first cut number), so a number names a pre-crash
    /// record only as read against this value at this open.
    pub fn recovered_through(&self) -> Option<u64> {
        self.recovered_through
    }

    /// The lowest seq the local WAL still retains (`0` until `checkpoint`'s GC
    /// has advanced it). The primary-side session engine (`charpente::repl`)
    /// uses it to decide a `Hello`'s position: an empty (None-position)
    /// follower whose next needed seq is below this base is snapshot-seeded
    /// (and one above it can be too, `log_may_hold_older_rows`),
    /// while a POSITIONED follower below it is refused (diverged behind — the
    /// primary GC'd the frame at that seq and cannot prove a prefix; DESIGN §5,
    /// Design B).
    pub fn log_base(&self) -> u64 {
        self.engine.wal().base_seq()
    }

    /// Whether the log may hold rows of an older version than this build's. A
    /// version never goes down, so it holds none while every table is at
    /// version 1 and none waits for its migration. A table that began at a
    /// later version counts too. Only a build that still has the step can
    /// replay such rows, and while the table waits, a follower that is killed
    /// with them in its log is stopped by the upgrade barrier.
    pub fn log_may_hold_older_rows(&self) -> bool {
        let machine = self.engine.machine();
        !machine.behind.is_empty() || machine.versions.values().any(|(version, _)| *version > 1)
    }

    /// The sealed WAL segments, oldest first — the archive shipper's second
    /// read-surface entry (DESIGN.md:268, M2 object-storage-archive T5,
    /// ruling 30). **The active tail is excluded**: it is still being
    /// appended to and must never be archived. A segment is sealed exactly
    /// when a later (higher base_seq) segment exists on disk — `Disk::list`
    /// is always sorted (DESIGN §1) and segment names are 20-digit
    /// zero-padded, so lexicographic order is numeric order (`Wal::gc`
    /// already depends on this), which makes the last name in the listing
    /// always the tail.
    pub fn sealed_segments(&self) -> io::Result<Vec<SealedSegment>> {
        let wal = self.engine.wal();
        let prefix = format!("{}/", self.cfg.wal.dir);
        let names = wal.disk().list(&prefix)?;
        let mut bases = Vec::with_capacity(names.len());
        for name in &names {
            bases.push(parse_segment_name(&self.cfg.wal.dir, name)?);
        }
        // `Disk::list` is contractually sorted (DESIGN §1), which is the
        // only reason the loop below can treat "next name in the listing" as
        // "next segment in the chain". The `checked_sub` panic just below
        // covers only the single unsorted shape `[…, 0]` (an unsorted
        // listing whose last name parses to base_seq 0); any other unsorted
        // shape (e.g. `[5, 3]`) would silently compute an inverted
        // `layout_end < base_seq` for that pair, caught only much later by
        // `Manifest::encode`'s own contiguity assert. Naming the contract
        // here closes that gap at its source.
        assert!(
            bases.windows(2).all(|w| w[0] < w[1]),
            "sealed_segments: Disk::list(\"{prefix}\") returned a segment listing that is not \
             strictly increasing ({bases:?}) — Disk::list is contractually sorted (DESIGN §1) \
             and segment bases are contractually strictly increasing from 0; this is a WAL \
             invariant violation, not a caller error"
        );
        let mut out = Vec::with_capacity(bases.len().saturating_sub(1));
        for i in 0..bases.len().saturating_sub(1) {
            let next_base = bases[i + 1];
            // `layout_end` is INCLUSIVE (`next_base - 1`), matching
            // `SegmentRef`'s inclusive-both-ends convention — `Wal::
            // read_from`'s internal `seg_end` is EXCLUSIVE (log.rs:334-337).
            // Checked arithmetic: two segments can never legitimately share
            // a base_seq (each holds at least one record), so `next_base`
            // is never 0 here; a 0 would mean the WAL's own segment-naming
            // invariant already broke, which is a bug worth a clear panic
            // rather than a silently wrapped `layout_end`. Since the
            // sortedness assert above, this panic is provably UNREACHABLE
            // (`bases[i + 1] == 0` would need `i + 1 == 0`) — it is kept as
            // defence in depth downstream of that assert, not as live
            // behaviour, so do not read it as the guard against unsorted
            // listings. That guard is the assert.
            let layout_end = next_base.checked_sub(1).unwrap_or_else(|| {
                panic!(
                    "sealed_segments: segment {} is immediately followed by a segment based at \
                     0 — segment bases must be strictly increasing from 0; this is a WAL \
                     invariant violation, not a caller error",
                    bases[i]
                )
            });
            out.push(SealedSegment {
                base_seq: bases[i],
                layout_end,
            });
        }
        Ok(out)
    }

    /// The registered table names, in schema-registry (sorted) order —
    /// including the platform-owned `JobRow`. The seed producer
    /// (`charpente::repl`) walks these to stream every table's rows to a
    /// fresh follower (DESIGN §5); a live `Db` never hands its `Schema` back,
    /// so this is the only reach to that walk order.
    pub fn table_names(&self) -> Vec<&'static str> {
        self.engine.machine().schema.table_names()
    }

    /// Whether `table` is tenant-scoped (`Row::Scope != Unscoped`) — the
    /// registry's own word, for callers outside this crate that need it to
    /// pick a physical shape or a wire shape (`scan_raw`/`scan_raw_from`'s
    /// `scoped` parameter; the archive's export walk; seeding).
    pub fn table_scoped(&self, table: &str) -> io::Result<bool> {
        Ok(self
            .engine
            .machine()
            .schema
            .ops(table, "Db::table_scoped")?
            .scoped)
    }

    /// Every registered table in schema (sorted-name) order — the describe
    /// walk (spec §1). Like `table_names`, this is a read of registry state
    /// only; it never touches rows.
    pub fn describe_tables(&self) -> Vec<TableDescription> {
        let schema = &self.engine.machine().schema;
        schema
            .tables
            .iter()
            .map(|(&name, ops)| {
                let mut migrations: Vec<(u32, u32)> = schema
                    .migrations_for(name)
                    .iter()
                    .map(|s| (s.from_version, s.to_version))
                    .collect();
                // Contract determinism beats registration order: ascending
                // by from_version regardless of the order `.migration()`
                // calls registered them in.
                migrations.sort_by_key(|&(from, _)| from);
                TableDescription {
                    name,
                    version: ops.version,
                    fingerprint: ops.fingerprint,
                    index_names: ops.index_names.clone(),
                    migrations,
                    scoped: ops.scoped,
                }
            })
            .collect()
    }

    /// One aggregate over every versioned table's `(name, version,
    /// fingerprint)`, sorted by name (BTreeMap order). `FINGERPRINT: None`
    /// tables are excluded — platform tables are covered by PROTO_VERSION,
    /// and a hand-written app `Row` impl opts out of the digest exactly as
    /// it opts out of the gate (spec §4 scope note).
    pub fn schema_digest(&self) -> u64 {
        schema_digest_of(&self.engine.machine().schema)
    }

    /// True once the engine, its WAL, or the store handle is poisoned — every
    /// further transact fails. Callers (the kernel loop) stop and restart to
    /// recover.
    pub fn poisoned(&self) -> bool {
        self.engine.poisoned() || self.store_failed()
    }

    /// True once the store handle is dead (see `Store::failed`). Distinct from
    /// engine/WAL poison, and the distinction is load-bearing for the operator:
    /// engine poison means durability became UNKNOWABLE, while a store latch
    /// leaves the WAL intact and authoritative. Both remedies are a process
    /// restart; only one of them implies possible state loss.
    pub fn store_failed(&self) -> bool {
        self.engine.machine().store.failed()
    }

    /// A table whose rows are still at another version than this binary's, if
    /// there is one: reads of it would decode them as what they are not.
    /// `migrate_schema` brings it up to date, and on a follower the primary's
    /// records do. It reads nothing from disk.
    pub fn behind(&self) -> Option<&'static str> {
        self.engine.machine().behind.first().copied()
    }

    /// The pure post-replay gate walk: returns the first named refusal, or
    /// the tables that `migrate_schema` still has to bring to this version.
    /// If not `gated`, the refused ones are among those (`Seeder::finish`).
    fn check_schema_gate(&self, gated: bool) -> io::Result<BTreeSet<&'static str>> {
        let mut behind = BTreeSet::new();
        let snap = self.snapshot()?;
        let schema = &self.engine.machine().schema;
        let saw_below = &self.engine.machine().saw_below;
        for table in schema.table_names() {
            let Some((version, Some(fingerprint))) = schema.table_meta(table) else {
                continue;
            };
            let persisted: Option<crate::migration::SchemaVersion> =
                snap.get(crate::migration::schema_version_id(table))?;
            let rows_exist = !snap
                .scan_raw_from(
                    table,
                    schema.ops(table, "Db::check_schema_gate")?.scoped,
                    None,
                    1,
                )?
                .is_empty();
            match gate_status(
                table,
                (version, fingerprint),
                persisted.as_ref(),
                rows_exist,
            ) {
                GateStatus::Refuse(_) if !gated => {
                    behind.insert(table);
                }
                GateStatus::Refuse(msg) => return Err(io::Error::other(Refusal(msg))),
                // The upgrade barrier fires POST-replay for a full rebuild,
                // discriminated by saw_below (spec §2). A table that needs
                // migration (Migrate) AND replayed below-version records during
                // this recovery is a genuine unrecovered foreign tail → barrier
                // (fail-closed, preserving migration_gate.rs's barrier test) —
                // UNLESS it is a resumable in-flight migration TO the compiled
                // target (its below-watermark rows were decode-free-replayed to
                // their new bytes; migrate_schema finishes the rest) → admit. A
                // table that needs migration but replayed NO below-version
                // records is the clean upgrade path (checkpointed store) →
                // migrate_schema handles it. Finding-1's completed case reached
                // compiled and never lands here (it is Current, not Migrate).
                GateStatus::Migrate { .. } if saw_below.contains(table) => {
                    let in_flight_to_compiled = persisted
                        .as_ref()
                        .and_then(|r| r.migrating_to)
                        .is_some_and(|to| to == version);
                    if !in_flight_to_compiled {
                        let persisted_version = persisted.as_ref().map_or(1, |r| r.version);
                        return Err(io::Error::other(Refusal(upgrade_barrier_msg(
                            table,
                            persisted_version,
                            version,
                        ))));
                    }
                    behind.insert(table);
                }
                GateStatus::Migrate { .. } => {
                    behind.insert(table);
                }
                GateStatus::Current | GateStatus::Adopt => {}
            }
        }
        Ok(behind)
    }

    /// Builds the indexes that don't match their rows (`Unindexed`), except
    /// those of the tables in `behind`: their rows don't decode yet, and the
    /// end of their migration does it.
    fn build_indexes(&mut self, behind: &BTreeSet<&'static str>) -> io::Result<()> {
        let machine = self.engine.machine_mut();
        let mut todo = machine.unindexed.tables.clone();
        todo.retain(|table, _| !behind.contains(table));
        for (table, indexes) in todo {
            for index in indexes {
                machine.build_index(table, index)?;
            }
        }
        Ok(())
    }

    /// Rebuilds the adopted-set (T6's first-write adoption) from the store.
    /// Called at open and again by migrate_schema (a promoted follower's
    /// rows arrived by shipping after its open).
    fn reload_adopted(&mut self) -> io::Result<()> {
        let rows: Vec<crate::migration::SchemaVersion> = self.snapshot()?.scan()?;
        self.adopted = rows.into_iter().map(|r| r.table).collect();
        Ok(())
    }

    /// The writable-node half of the schema gate (spec §2/§3): brings every
    /// table that is behind to this binary's version, or writes nothing
    /// (`plan_migration`). Call sites: the kernel, before it serves on a
    /// writable node and when the write gate opens, and `do_promote` (a
    /// promoted follower resumes any in-flight watermark). Followers never
    /// call this. They receive the migration through log shipping (spec §4).
    /// So code that opens a node's directory before the node starts doesn't
    /// call it either: it can't know the role, and on a follower that is
    /// behind it forks the log.
    pub fn migrate_schema(&mut self) -> io::Result<()> {
        let plan = self.plan_migration()?;
        self.run_migration(plan)
    }

    /// Everything that can refuse a migration, before it writes its first
    /// record: each behind table's gate and chain, and then each row it is
    /// due for, which goes through the steps in memory. A migration that
    /// stopped at a row half way would leave a directory that the build
    /// before it refuses too. Reads like the migration itself, one batch at
    /// a time.
    pub fn plan_migration(&self) -> io::Result<MigrationPlan> {
        let refuse = |why| io::Error::other(Refusal(why));
        let schema = &self.engine.machine().schema;
        let snap = self.snapshot()?;
        let mut tables = Vec::new();
        for table in schema.table_names() {
            let Some((to, Some(fingerprint))) = schema.table_meta(table) else {
                continue;
            };
            let scoped = schema.ops(table, "Db::plan_migration")?.scoped;
            let persisted: Option<crate::migration::SchemaVersion> =
                snap.get(crate::migration::schema_version_id(table))?;
            let rows_exist = !snap.scan_raw_from(table, scoped, None, 1)?.is_empty();
            let from = match gate_status(table, (to, fingerprint), persisted.as_ref(), rows_exist) {
                GateStatus::Current | GateStatus::Adopt => continue,
                // Unpinned: `Db::open`'s own post-replay walk (`check_schema_gate`)
                // calls `gate_status` over the same schema and the same just-replayed
                // state and already returns this same `Refuse` first, so a caller
                // never reaches a writable `Db` (and this method) with one still
                // outstanding. Kept as a fail-closed backstop, not a reachable path.
                GateStatus::Refuse(msg) => return Err(refuse(msg)),
                GateStatus::Migrate { from } => from,
            };
            let steps = chain(schema, table, from, persisted.as_ref()).map_err(refuse)?;
            // `migrate_table` closes out on its first empty batch, and a batch
            // of 0 rows is always empty, so a size of 0 would bump the version
            // over rows it never rewrote.
            if self.cfg.migration_batch_size == 0 {
                return Err(refuse(format!(
                    "table \"{table}\" is due to migrate from persisted version {from} to \
                     compiled version {to}, but DbConfig::migration_batch_size is \
                     0: a batch of 0 commits no rows, and the migration would then mark the \
                     table migrated with rows still at version {from} — set \
                     migration_batch_size to at least 1 (the default is {})",
                    DbConfig::default().migration_batch_size
                )));
            }
            tables.push((
                TablePlan {
                    table,
                    scoped,
                    from,
                    to,
                    fingerprint,
                    steps,
                },
                persisted.and_then(|row| row.migrating_through),
            ));
        }
        for (plan, watermark) in &tables {
            self.try_rows(&snap, plan, *watermark)?;
        }
        Ok(MigrationPlan {
            tables: tables.into_iter().map(|(plan, _)| plan).collect(),
            made_at: self.last_applied(),
        })
    }

    /// Runs `plan`'s steps over every row past `watermark` and keeps nothing.
    /// It goes on past a row that is refused, so that one start names more
    /// than one of them.
    fn try_rows(
        &self,
        snap: &Snapshot,
        plan: &TablePlan,
        watermark: Option<(u64, u64)>,
    ) -> io::Result<()> {
        const LISTED: usize = 5;
        let batch_size = self.cfg.migration_batch_size as usize;
        let (mut refused, mut rows) = (0u64, Vec::new());
        let room = plan.room();
        let mut misplaced = false;
        let mut through = watermark;
        loop {
            let batch = snap.scan_raw_within(
                plan.table,
                plan.scoped,
                through,
                batch_size,
                MIGRATION_READ_BYTES,
            )?;
            let Some(&(scope, id, _)) = batch.last() else {
                break;
            };
            through = Some((scope, id));
            for (scope, id, row) in batch {
                let why = match plan.migrate(id, row) {
                    Ok(row) if plan.cost(row.len()) <= room => None,
                    Ok(row) => Some(format!(
                        "it grows to {} bytes, and a log record has room for {}",
                        row.len(),
                        room - plan.cost(0)
                    )),
                    Err(why) => {
                        misplaced |=
                            matches!(why, crate::migration::MigrationError::Misplaced { .. });
                        Some(why.to_string())
                    }
                };
                if let Some(why) = why {
                    refused += 1;
                    if rows.len() < LISTED {
                        rows.push(format!("{}: {why}", plan.row(scope, id)));
                    }
                }
            }
        }
        if refused == 0 {
            return Ok(());
        }
        let TablePlan {
            table, from, to, ..
        } = plan;
        let mut way_out = match watermark {
            None => "No row was changed, so a build that could open this directory before still \
                     can. "
                .to_string(),
            Some((scope, id)) => format!(
                "No row was changed now, but an earlier start has migrated the rows through {}, \
                 so only a build with this version {to} can go on. ",
                plan.row(scope, id)
            ),
        };
        if misplaced {
            way_out += &self.misplaced_way_out(watermark.is_some());
        } else if watermark.is_none() {
            way_out += "Fix: make the table's TableMigration take these rows, or change them \
                        with the build that wrote them, and start again";
        } else {
            way_out += &format!(
                "Fix: make the table's TableMigration take these rows, change nothing else about \
                 version {to}, and start again"
            );
        }
        // A row that the step gives another id says what to do about it.
        if !misplaced && rows.iter().any(|row| row.contains("Fix: ")) {
            way_out += ". Where a row's text names a fix of its own, use that one";
        }
        if refused > rows.len() as u64 {
            rows.push("…".to_string());
        }
        Err(io::Error::other(Refusal(format!(
            "table \"{table}\" can't be migrated from version {from} to version {to}: its \
             migration refuses {refused} of its rows ({}). {way_out} (GUIDE §12)",
            rows.join("; ")
        ))))
    }

    /// The writing half of `migrate_schema`.
    pub fn run_migration(&mut self, plan: MigrationPlan) -> io::Result<()> {
        assert!(
            self.writes_allowed(),
            "run_migration on a write-forbidden node — this is the WRITE gate, not a role \
             check (M2 sub-project 0b task 5): a durable primary that restarted with recorded \
             witnesses is write-stopped until every witness answers, so a node can be \
             `Role::Primary` and still forbid this. Call it only where writes are already \
             allowed — the kernel and `do_promote` both guard on \
             `writes_allowed()`; a direct caller must do the same, or wait for the gate to open"
        );
        assert_eq!(
            plan.made_at,
            self.last_applied(),
            "run_migration: a record was written after Db::plan_migration tried the rows, so \
             there may be one that it hasn't seen — plan and run with nothing between them"
        );
        self.reload_adopted()?;
        for table in &plan.tables {
            self.migrate_table(table)?;
        }
        // Every table is at this binary's version now.
        self.build_indexes(&BTreeSet::new())
    }

    /// Spec §3's loop. Every batch commits its `MigratePut`s AND the
    /// watermark advance in ONE transaction — a crash between them is
    /// impossible; resumption is re-entry. The close-out transaction is the
    /// version bump whose apply rebuilds the table's indexes (T4).
    ///
    /// LOAD-BEARING ordering (T4 review): the close-out is its OWN
    /// transaction, strictly after every rewrite batch. It must never share
    /// a record with a `MigratePut`: the close-out's apply rebuilds the
    /// table's indexes in pass 1, presuming every migrated row is already
    /// durably applied — a `MigratePut` in the same record only lands in
    /// pass 2, so the rebuild would run over pre-migration bytes and corrupt
    /// the indexes. The empty-batch branch below preserves this (the
    /// close-out fires only once `scan_raw_from` past the watermark is
    /// empty), and `TableMachine::apply` debug-asserts it at the rebuild.
    fn migrate_table(&mut self, plan: &TablePlan) -> io::Result<()> {
        let &TablePlan {
            table,
            scoped,
            to,
            fingerprint,
            ..
        } = plan;
        let vid = crate::migration::schema_version_id(table);
        let batch_size = self.cfg.migration_batch_size as usize;
        loop {
            let snap = self.snapshot()?;
            let watermark: Option<(u64, u64)> = snap
                .get::<crate::migration::SchemaVersion>(vid)?
                .and_then(|v| v.migrating_through);
            let batch =
                snap.scan_raw_within(table, scoped, watermark, batch_size, MIGRATION_READ_BYTES)?;
            drop(snap);
            if batch.is_empty() {
                self.transact(|tx| -> Result<(), io::Error> {
                    tx.put_schema_version(&crate::migration::SchemaVersion {
                        id: vid,
                        table: table.to_string(),
                        version: to,
                        fingerprint,
                        migrating_through: None,
                        migrating_to: None,
                    });
                    Ok(())
                })
                .map_err(tx_err_to_io)?;
                return Ok(());
            }
            let mut room = plan.room();
            let mut migrated: Vec<(u64, u64, Vec<u8>)> = Vec::with_capacity(batch.len());
            for (scope, id, bytes) in batch {
                // `plan_migration` has just seen the steps take this row.
                let bytes = plan.migrate(id, bytes).map_err(|e| {
                    io::Error::other(Refusal(format!(
                        "migrating table \"{table}\" {} to version {to}: {e}. The check before \
                         the first write took this row, so the table's TableMigration gives two \
                         answers for one row: it reads something besides the row, such as the \
                         clock, the environment or a counter. Rows before this one may be at \
                         version {to} already, and then the previous build can't open this \
                         directory. Fix: make migrate() depend on nothing but its argument, \
                         keep version {to} as it is, and start again; the migration goes on \
                         where it stopped (GUIDE §12)",
                        plan.row(scope, id)
                    )))
                })?;
                // Rows that grew fill the record before the batch ends. This
                // one is the next batch's first.
                let cost = plan.cost(bytes.len());
                if cost > room && !migrated.is_empty() {
                    break;
                }
                room = room.saturating_sub(cost);
                migrated.push((scope, id, bytes));
            }
            let new_watermark = migrated.last().map(|(scope, id, _)| (*scope, *id));
            self.transact(|tx| -> Result<(), io::Error> {
                for (scope, id, bytes) in migrated {
                    tx.migrate_put(table, scoped.then_some(scope), id, bytes);
                }
                tx.put_schema_version(&plan.progress(new_watermark));
                Ok(())
            })
            .map_err(tx_err_to_io)?;
        }
    }

    /// What to do about `MigrationError::Misplaced`. A whole log is the repair,
    /// because a replay files each of its rows under its own id. If an older
    /// charpente has migrated the rows since, that start is refused as well.
    /// Where it was stopped in the middle (`half_done`), only it can go on.
    fn misplaced_way_out(&self, half_done: bool) -> String {
        let fix = if half_done {
            "Fix: let this version of your app finish the migration on the charpente that began \
             it, and then"
                .to_string()
        } else if self.log_base() == 0 {
            format!(
                "This log goes back to record 0, so it can still put every row right, unless a \
                 charpente before 0.9.0 has migrated this table once already. Fix: stop the node, \
                 copy its data directory, delete {} in the copy and start this build on it, twice \
                 if the first start is refused for unrecovered writes. If it serves, go on with \
                 the copy. If it is refused too, or a migration of yours gave rows new ids,",
                self.cfg.store_path
            )
        } else {
            "This log can't put the rows right, for it no longer goes back to record 0. Fix:"
                .to_string()
        };
        format!(
            "A charpente before 0.9.0 could misplace rows, and most likely did. {fix} see \
             \"Misplaced rows\" in CHANGELOG.md under 0.9.0. If that version's RowShape is \
             written by hand, check first that it has the fields the table had then, in the same \
             order"
        )
    }

    /// Deconstructs a live `Db` into a `Seeder` over the same disk — the seed
    /// path's producer side (DESIGN §5): an app rebuilding a follower's state
    /// in-process from its own primary's snapshot. The recovered schema
    /// already carries `JobRow`/`EventRow`/`SchemaVersion`/`IntentRow`
    /// (`Db::open` adds all four on the way in); `Schema::remove` strips them
    /// back off so `Seeder::new` doesn't double-register any.
    pub fn into_seeder(self) -> io::Result<Seeder> {
        let schema = self.seed_schema();
        let (wal, machine) = self.engine.into_parts();
        let disk = wal.into_disk();
        drop(machine.store); // Seeder::new discards the store file itself; nothing to save
        Seeder::new(disk, self.cfg, schema)
    }

    /// This `Db`'s schema as a `Seeder` wants it: the caller's registrations,
    /// with the four the platform adds at `open` (`JobRow`, `EventRow`,
    /// `SchemaVersion`, `IntentRow`) stripped, because `Seeder::new` re-adds
    /// all four itself and `Schema::table` asserts on a duplicate.
    ///
    /// Public because a `Seeder` is not always built from the `Db` that owns
    /// the schema: `charpente restore` rebuilds a directory from an archive,
    /// and the only place the app's typed table ops exist is a `Db` the app
    /// itself built. Without this the CLI cannot name the app's tables at
    /// all, and `Seeder::rows` refuses every one of them by name.
    pub fn seed_schema(&self) -> Schema {
        let mut schema = self.engine.machine().schema.clone();
        schema.remove(JobRow::TABLE);
        schema.remove(EventRow::TABLE);
        schema.remove(crate::migration::SchemaVersion::TABLE);
        schema.remove(IntentRow::TABLE);
        schema
    }
}

// -------------------------------------------------------------- group

/// The batch bound. A `const`, never a `DbConfig` field: spec §3 makes this
/// internal mechanism like `REPL_TICK_NANOS`, and a configurable throughput
/// knob next to `docs/BENCH.md` is the one thing not to ship. It exists
/// only to bound buffered memory — greedy drain is already self-limiting by
/// arrival rate.
///
/// SETTLED at Task 6 (the decision this doc used to defer): a kernel drain
/// loop bounds on **requests polled**, not on staged records. Records are
/// the smaller quantity — a handler returning `Err` or writing nothing
/// stages none — so a record-bounded loop is *unbounded* in exactly the
/// adversarial case the cap exists for, while the batch still holds one
/// `Request` (up to the 1 MiB body cap) and one `Reply` per drained item.
/// Bounding on requests caps both at once: `records ≤ requests ≤ MAX_BATCH`.
/// `pub` so `charpente`'s kernel shares this one constant rather than
/// duplicating the literal, which is how two copies of a limit drift.
pub const MAX_BATCH: usize = 64;

/// A batch of transactions sharing one commit (spec §1): one store
/// snapshot, one accumulated overlay, one durable sync for however many
/// `stage` calls land before `commit`. `Db::transact` is the group-of-one
/// case — `begin_group` + one `stage` + `commit` — so the single-request
/// path and a batched path execute the identical instruction sequence.
pub struct Group<'a> {
    snapshot: Snapshot,
    overlay: GroupOverlay,
    records: Vec<Vec<u8>>,
    staged_adoptions: BTreeSet<String>,
    /// Where `stage` draws an outbound enqueue's idempotency key; `None` for
    /// `Db::begin_group`, whose `stage` panics on one by name (a contract
    /// violation: the caller must use a minting group).
    mint: Option<&'a dyn Entropy>,
    /// Handed to every `Tx` this group stages; see `Tx::now`.
    now: Option<WallTime>,
    db: &'a mut Db,
}

/// `Group` is reachable from any app crate — `charpente::core::db::Db::
/// begin_group` and `Group::stage` are both `pub`, with nothing narrower
/// than the crate's own `pub mod db` between them and app code (review
/// Important 2). Staging a write and dropping the group without `commit`
/// would silently lose it — the exact bug class the `Tx::over` rationale
/// above names, one level up. `commit` always empties `records` via
/// `mem::take` before anything fallible, so this stays silent on every real
/// commit — `Ok` or `Err` — and fires only when `commit` was never called.
/// `panicking()`-guarded: a handler panicking mid-`stage` (spec §4 row 2)
/// already leaves records staged and unwinds through this destructor —
/// without the guard, that ordinary case would double-panic and abort the
/// process instead of letting the kernel's caught unwind turn it into one
/// request's 500.
impl Drop for Group<'_> {
    fn drop(&mut self) {
        if !self.records.is_empty() && !std::thread::panicking() {
            panic!(
                "contract: Group dropped with {} staged record(s) never committed — every \
                 write staged into a group is lost unless Group::commit runs (even on an Err \
                 path, which still empties them) before the group goes out of scope; call \
                 Group::commit before dropping it",
                self.records.len()
            );
        }
    }
}

impl<'a> Group<'a> {
    /// Gives every transaction this group stages its step's time (`tx.now()`).
    pub fn set_now(&mut self, now: WallTime) {
        assert!(
            self.records.is_empty() && self.now.is_none(),
            "contract: Group::set_now is called once, before the group's first stage — every \
             transaction in a group reads the same time"
        );
        self.now = Some(now);
    }

    /// Runs `f` against the group's snapshot plus every write staged into
    /// the group so far — read-your-own-writes across the whole batch, not
    /// just within one transaction (spec §2). On `Ok` with at least one
    /// effect, the transaction's overlay merges into the group's and its
    /// record queues for `commit`; on `Err`, or on no effects, nothing about
    /// the group changes at all — the transaction's own overlay (`tx`,
    /// local to this call) is simply dropped. That is what makes a
    /// panicking or rejected handler structurally unable to corrupt the
    /// batch: the group is never touched until `f` has already returned
    /// `Ok`.
    ///
    /// Before the record exists it also refuses, as `TxError::Io`, what apply
    /// would refuse only after the WAL sync: an enqueue of a mounted job name
    /// under another shape or tenancy, or whose `Job::OUTBOUND` contradicts the
    /// mounted declaration (`JobShapeRefusal`), and a write the
    /// `Schema` disagrees with about its table (`TableWriteRefusal`): a name
    /// it does not register, the other scope shape, or a put or delete
    /// through a Rust type that is not the registered one.
    ///
    /// An outbound enqueue (`Job::OUTBOUND`) draws its 16-byte idempotency
    /// key from the group's `Entropy` here, after those refusals; a group
    /// from `Db::begin_group`, which has none, panics on one by name.
    pub fn stage<T, E>(
        &mut self,
        f: impl FnOnce(&mut Tx) -> Result<T, E>,
    ) -> Result<T, TxError<E>> {
        // Structural memory bound (spec §3; hard rule 4 — stays on in
        // release): without this, MAX_BATCH/is_full() are advisory only and
        // spec §3's "bounded by MAX_BATCH times the 1 MiB body cap" claim is
        // not true of the code. Checked BEFORE running `f`, so a group at
        // the cap refuses a further stage before doing any work at all.
        assert!(
            self.records.len() < MAX_BATCH,
            "contract: a group holds at most {MAX_BATCH} staged records — call Group::commit \
             and begin a new group before staging another"
        );
        // Two immutable reborrows of `self` (`snapshot`, `overlay`), scoped
        // so they end here — before anything below needs `self` mutably.
        // `Tx::over` is the canonical constructor (its own doc names
        // `transact`/`Group::stage` as the only two callers); the group
        // level is patched on right after, same-module field access.
        let (out, mut effects) = {
            let mut tx = Tx::over(&self.snapshot, &self.db.engine.machine().schema);
            tx.group = Some(&self.overlay);
            tx.now = self.now;
            let out = f(&mut tx).map_err(TxError::App)?;
            (out, tx.effects)
        };
        if effects.is_empty() {
            return Ok(out);
        }
        match &self.db.gate {
            WriteGate::Allowed => {}
            WriteGate::NotPrimary(primary) => {
                return Err(TxError::NotPrimary {
                    primary: primary.clone(),
                });
            }
            WriteGate::Verifying(unreached) => {
                return Err(TxError::Verifying {
                    unreached: unreached.clone(),
                });
            }
        }
        // Every table a transaction writes is registered, and every put and
        // delete goes through the `Row` type the `Schema` registered for its
        // name, compared by `TypeId`. Apply treats every write to a table as
        // its registered type's. One it cannot read as that (an unregistered
        // name, the other scope shape at `resolve_effect_scope`, a row that
        // does not decode) it refuses after the WAL sync, where the refusal is
        // durable and poisons every restart. One it can read lands as that,
        // with no error: a row whose bytes happen to decode, or a delete,
        // through another type (under another `scoped_by`, in the registered
        // scope type's tenant of the same id), or an unscoped write beside a
        // scoped one to a scoped table (in tenant 0, since the record carries
        // one tag per table). Refused here, before a record exists, each costs
        // only this transaction. The scope shape is checked
        // before the type because its text says more. `TypeId` sorts last in
        // `written_as`, so it orders only entries whose texts are identical:
        // which text a job's `last_error` records never depends on a value the
        // compiler may change between builds.
        let schema = &self.db.engine.machine().schema;
        for &(table, writer, scoped, row_type) in &effects.written_as {
            let refusal = match schema.tables.get(table) {
                None => format!(
                    "table \"{table}\" is not registered in the Schema, but this transaction \
                     wrote it through `{writer}` — every table a transaction writes must be \
                     registered, or apply cannot decode its rows; the transaction was refused \
                     and nothing was written, so a retry cannot succeed — register it with \
                     .table::<{writer}>() in the Schema passed to Db::open or App::open"
                ),
                Some(ops) if scoped != ops.scoped => {
                    let (registered, written) = if ops.scoped {
                        ("tenant-scoped (Row::Scope != Unscoped)", "unscoped")
                    } else {
                        ("unscoped (Row::Scope = Unscoped)", "tenant-scoped")
                    };
                    format!(
                        "table \"{table}\" is registered {registered} as `{}`, but this \
                         transaction wrote it {written} through `{writer}` — two Row types \
                         declare TABLE = \"{table}\", and a table keeps one scope shape for its \
                         whole life; the transaction was refused and nothing was written, so a \
                         retry cannot succeed — write `{}` instead, or give `{writer}` a table \
                         name of its own (a #[table] type's table name is its struct name)",
                        ops.row_name, ops.row_name
                    )
                }
                Some(ops) if row_type != ops.row_type => format!(
                    "table \"{table}\" is registered as `{}`, but this transaction wrote it \
                     through `{writer}` — two Row types declare TABLE = \"{table}\", and apply \
                     treats every write to a table as its registered type's, so this one would \
                     have been refused after the WAL sync or applied as a `{}` write; the \
                     transaction was refused and nothing was written, so a retry cannot succeed \
                     — write `{}` instead, or give `{writer}` a table name of its own (a \
                     #[table] type's table name is its struct name)",
                    ops.row_name, ops.row_name, ops.row_name
                ),
                Some(_) => continue,
            };
            return Err(TxError::Io(io::Error::other(TableWriteRefusal(Refusal(
                refusal,
            )))));
        }
        // The migration's own writes are `migrate_puts`, which aren't here.
        let machine = self.db.engine.machine();
        for &(table, ..) in &effects.written_as {
            if machine.behind.contains(table) {
                let (from, to) = machine.behind_by(table);
                return Err(TxError::Io(io::Error::other(TableBehindRefusal(Refusal(
                    format!(
                        "table \"{table}\" is still at version {} and this binary writes version \
                         {}: the migration has not run yet, and a row of the new version among \
                         the old ones could be read by neither build. The transaction was \
                         refused and nothing was written. Fix: start the app's node, which \
                         migrates before it serves, and write then (GUIDE §12)",
                        from, to,
                    ),
                )))));
            }
        }
        // Negative space: `Tx::settle_job`'s `JobRow` is the one overlay write
        // `written_as` does not record, and `Db::open` registers it on every
        // path, so no table reaches the record unchecked. The excuse is only as
        // good as that registration, so it is asserted beside it.
        assert!(
            effects.overlay.keys().all(|table| {
                (*table == JobRow::TABLE && schema.tables.contains_key(table))
                    || effects
                        .written_as
                        .iter()
                        .any(|&(written, ..)| written == *table)
            }),
            "Group::stage: a transaction wrote a table TxEffects::written_as did not record, or \
             wrote the job queue under a Schema that does not register JobRow, so the check \
             above never saw it — every overlay writer but Tx::settle_job records its Row type \
             there, and Tx::settle_job's JobRow is one Db::open registers on every path"
        );
        // A mounted job name has one shape, one tenancy and one outbound
        // declaration (the last checked at the end of this loop). `NAME` is the
        // bare type identifier, so a second `#[job]` type of the same name
        // enqueues under a shape no dispatch of this binary can decode;
        // refusing it here, before a record exists, is what makes dispatch's
        // shape assert an invariant (payload-shapes spec §4). A hand-written
        // `impl Job` can also copy a mounted job's `NAME` and `FINGERPRINT`
        // under the other tenancy, and a hand-written `JobDef` can mount one
        // under the wrong one, so tenant presence is refused here too — the
        // half of dispatch's tenancy assert that the write seal and the
        // startup refusal do not cover (job-tenancy final review M4). And the
        // scope TYPE: the record keeps a tenant id and not its type, and the
        // dispatcher opens that id as the type the mounted job declares, so
        // a stand-in enqueued in another scope type's tenant (an `impl Job`
        // copying `NAME` and `FINGERPRINT`, or a `#[job]` whose `scoped_by`
        // names another tenant type with the same `NAME`, which the
        // fingerprint cannot tell apart) would run in the same id of the declared type, not in the
        // tenant it was enqueued in. This is the only place both types are
        // known (job-tenancy final review N1). A hand-built `JobDef` whose
        // `scope_type` is not its `#[job]`'s trips the same check on the honest
        // enqueue, so the refusal names that cause too (final re-review NB1).
        let job_shapes = &self.db.engine.machine().schema.job_shapes;
        for Enqueue {
            job: name,
            shape,
            scope,
            outbound,
            ..
        } in &effects.enqueues
        {
            let Some(&(mounted, scoped_by, mounted_host)) = job_shapes.get(*name) else {
                continue;
            };
            if mounted != *shape {
                return Err(TxError::Io(io::Error::other(JobShapeRefusal(Refusal(
                    format!(
                        "job \"{name}\" was enqueued under a different shape of {name} than this \
                     binary mounts (enqueued {shape:#x}; this binary {mounted:#x}) — two #[job] \
                     types share the name {name}; the transaction was refused and nothing was \
                     written, so a retry cannot succeed — enqueue the mounted type, or give the \
                     other type its own name (GUIDE §6)"
                    ),
                )))));
            }
            if scope.is_some() != scoped_by.is_some() {
                return Err(TxError::Io(io::Error::other(JobShapeRefusal(Refusal(
                    format!(
                        "job \"{name}\" was enqueued with {}, but this binary mounts {name} as {} \
                         under the same shape ({shape:#x}) — a hand-written `impl Job` or \
                         `JobDef` contradicts {name}'s #[job]; the transaction was refused and \
                         nothing was written, so a retry cannot succeed — enqueue the mounted \
                         type, give the other type its own name, or mount {name} as its #[job] \
                         declares it (GUIDE §6)",
                        if scope.is_some() {
                            "a tenant"
                        } else {
                            "no tenant"
                        },
                        declared_tenancy(scoped_by.map(|(scope, _)| scope))
                    ),
                )))));
            }
            if let (Some(tenant), Some((declared, declared_type))) = (scope, scoped_by)
                && tenant.scope_type != declared_type
            {
                // Each side is named by its tenant type's `NAME`
                // (tenancy-completion spec §4). A final `::` component read two
                // types spelled alike as one, and a generic as `B>`. The two
                // NAMEs are equal when the mounted `JobDef` names one type and
                // carries another's `scope_type`. That is why the text says
                // "with another scope type", and why it lists that cause.
                let enqueued = tenant.scope_name;
                return Err(TxError::Io(io::Error::other(JobShapeRefusal(Refusal(
                    format!(
                        "job \"{name}\" was enqueued in a `{enqueued}` tenant, but this binary \
                         mounts {name} as `scoped_by = {declared}` with another scope type under \
                         the same shape ({shape:#x}) — a job row records its tenant's id and not \
                         its type, so tenant {} would be read as the mounted declaration's type, \
                         not the one it was enqueued in; either a type standing in for {name}'s \
                         #[job] was enqueued (a hand-written `impl Job`, or a #[job] whose \
                         `scoped_by` names another tenant type with the same `NAME`), or a \
                         hand-written `JobDef` mounts {name} under a `scope_type` its #[job] does \
                         not declare; \
                         the transaction was refused and nothing was written, so a retry cannot \
                         succeed — enqueue the mounted {name} from a `{declared}` scope, give the \
                         other type its own name, or mount {name} as its #[job] declares it \
                         (GUIDE §6)",
                        tenant.id
                    ),
                )))));
            }
            // `#[job]` emits `OUTBOUND` and `JobDef.outbound` from one
            // declaration, and the outbound fold puts outbound-ness in the
            // fingerprint, so only a hand-written `impl Job` or `JobDef` gets
            // here. Refused before the key is minted below: dispatch routes a
            // row by its minted key, and a row of the other kind would stop the
            // kernel at every restart (dispatch's misroute guards, which stay
            // as the backstop for rows already on disk; final review M1).
            if *outbound != mounted_host.is_some() {
                return Err(TxError::Io(io::Error::other(JobShapeRefusal(Refusal(
                    format!(
                        "job \"{name}\" was enqueued with `OUTBOUND = {outbound}`, but this binary \
                         mounts {name} as {} under the same shape ({shape:#x}) — dispatch routes \
                         a row by whether its enqueue minted an idempotency key, which only an \
                         `OUTBOUND = true` enqueue does, so this row would reach a glue the \
                         mounted {name} does not have; a hand-written `impl Job` or `JobDef` \
                         contradicts {name}'s #[job]; the transaction was refused and nothing \
                         was written, so a retry cannot succeed — enqueue the mounted type, give \
                         the other type its own name, or mount {name} as its #[job] declares it \
                         (GUIDE §6)",
                        declared_outbound(mounted_host)
                    ),
                )))));
            }
        }
        // First-write adoption, group-aware (spec §T4 note): two staged
        // transactions writing the same versioned table's first row must
        // not each emit a SchemaVersion row, so this consults
        // `self.db.adopted` (settled by a prior `commit`) UNION
        // `self.staged_adoptions` (settled by an earlier `stage` in THIS
        // group, not yet committed). `commit` folds `staged_adoptions` into
        // `db.adopted` once the whole batch is durable.
        let adoption_tables: Vec<&'static str> = effects
            .overlay
            .keys()
            .copied()
            .filter(|t| {
                *t != crate::migration::SchemaVersion::TABLE
                    && !self.db.adopted.contains(*t)
                    && !self.staged_adoptions.contains(*t)
                    && self
                        .db
                        .engine
                        .machine()
                        .schema
                        .table_meta(t)
                        .is_some_and(|(_, fp)| fp.is_some())
            })
            .collect();
        for table in &adoption_tables {
            let (version, fingerprint) = self
                .db
                .engine
                .machine()
                .schema
                .table_meta(table)
                .expect("filtered on table_meta above");
            let vid = crate::migration::schema_version_id(table);
            // Skip if this very transaction already writes the table's
            // schema row (the executor's watermark/close-out puts).
            let already = effects
                .overlay
                .get(crate::migration::SchemaVersion::TABLE)
                .is_some_and(|m| m.contains_key(&(UNSCOPED, vid.raw())));
            if already {
                continue;
            }
            let row = crate::migration::SchemaVersion {
                id: vid,
                table: (*table).to_string(),
                version,
                fingerprint: fingerprint.expect("filtered on Some above"),
                migrating_through: None,
                migrating_to: None,
            };
            let mut bytes = Vec::new();
            row.encode_row(&mut bytes);
            effects
                .overlay
                .entry(crate::migration::SchemaVersion::TABLE)
                .or_default()
                .insert((UNSCOPED, vid.raw()), Some(bytes));
        }
        // Outbound-effects spec §6: minted at staging, and only for an
        // outbound enqueue, so a group that stages none draws nothing (§4
        // invariant 6) and every existing universe keeps its entropy stream.
        // A re-issue arrives with its key (`Tx::reissue_at`), which is copied,
        // so it draws nothing and a group that cannot mint stages it (§5 D).
        for enqueue in effects
            .enqueues
            .iter_mut()
            .filter(|e| e.outbound && e.okey.is_none())
        {
            let mint = self.mint.unwrap_or_else(|| {
                panic!(
                    "contract: job \"{}\" is outbound, so its enqueue needs an idempotency key \
                     drawn from the node's Entropy, and this group has none — Db::transact and \
                     Db::begin_group cannot mint; enqueue it from a route, a job or cron (the \
                     App's groups mint), or in a test through App::transact_for_tests",
                    enqueue.job
                )
            });
            let mut okey = [0u8; 16];
            mint.fill(&mut okey);
            enqueue.okey = Some(okey);
        }
        let record = encode_record(&effects);
        assert!(
            record.len() <= MAX_RECORD_BYTES,
            "transaction effects are {} bytes but one log record holds at most \
             {MAX_RECORD_BYTES} — split the work into smaller transactions",
            record.len()
        );
        for (table, entries) in effects.overlay {
            let group_table = self.overlay.entry(table).or_default();
            for (key, entry) in entries {
                group_table.insert(key, entry);
            }
        }
        self.records.push(record);
        for table in adoption_tables {
            self.staged_adoptions.insert(table.to_string());
        }
        Ok(out)
    }

    /// The log sequence number the group's first staged record takes when it
    /// commits: one past the engine's last applied number, `0` on an empty
    /// log. Record `k` of the group takes `first_seq() + k`.
    pub fn first_seq(&self) -> u64 {
        self.db.engine.last_applied().map_or(0, |s| s + 1)
    }

    /// Records staged into this group and awaiting `commit`.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// True while `len() == 0` — nothing staged yet, or every staged
    /// transaction so far returned `Err`/had no effects.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Appends every staged record, syncs ONCE for the whole batch, then
    /// applies each in seq order (spec §1) — apply stays strictly after
    /// sync, so nothing here is acknowledged before it is durable. An empty
    /// group (every staged transaction rejected, or nothing staged at all)
    /// commits nothing and costs no disk op. Checkpoint cadence counts the
    /// WHOLE batch here, once, never per-record inside `stage` (spec §3).
    ///
    /// `records`/`staged_adoptions` are taken via `mem::take` rather than
    /// destructured, and the db is reached through `self.db` throughout:
    /// `Group`'s `Drop` guard (above) makes `let Group { db, records, .. } =
    /// self;` a compile error (E0509, cannot move out of a type
    /// implementing `Drop`). Taking `records` unconditionally, before
    /// anything fallible, has a bonus: by the time this returns — `Ok` or
    /// `Err` — `self.records` is already empty, so the Drop guard stays
    /// silent by construction rather than by a flag this function has to
    /// keep true.
    pub fn commit(mut self) -> Result<(), CommitFailure> {
        let records = std::mem::take(&mut self.records);
        let staged_adoptions = std::mem::take(&mut self.staged_adoptions);
        if records.is_empty() {
            return Ok(());
        }
        let n = records.len();
        // `submit_all` takes `&[&[u8]]`, not `&[Vec<u8>]` (engine.rs T2):
        // the single-commit hot path pays no extra heap copy, so the borrow
        // is reconstructed here rather than the signature loosened — this
        // collects N pointers, not N payloads.
        let refs: Vec<&[u8]> = records.iter().map(|r| r.as_slice()).collect();
        self.db
            .engine
            .submit_all(&refs)
            .map_err(|f| CommitFailure {
                applied: f.applied,
                error: f.error,
            })?;
        for table in staged_adoptions {
            self.db.adopted.insert(table);
        }
        self.db.records_since_checkpoint += n as u64;
        if self.db.cfg.checkpoint_every > 0
            && self.db.records_since_checkpoint >= self.db.cfg.checkpoint_every
        {
            // An fsync failure here poisons like any other (fsyncgate). All
            // N records already reached the store at this point (the
            // `submit_all` call above already returned `Ok`), so `applied`
            // is the whole batch — this is a durability-bookkeeping failure
            // after the fact, not a partial-apply one.
            self.db
                .checkpoint()
                .map_err(|error| CommitFailure { applied: n, error })?;
        }
        Ok(())
    }
}

/// `Group::commit`'s failure (spec §4's only new contract, group-commit T4
/// fix round Important 1): `applied` is how many of the staged records
/// already reached the store — durably written and applied — before this
/// returned. Records `0..applied` already got their 200s and must not be
/// retried or re-reported; `applied` and the tail are durable but
/// unacknowledged (they will apply on restart, so their 500 is a false
/// negative, not a rejection — GUIDE names this contract, T11). `applied`
/// is `0` for an append or sync failure, since nothing in the batch reached
/// the store at all. A bare `TxError<Infallible>` could not carry this
/// boundary, which is why `commit` does not return one.
#[derive(Debug)]
pub struct CommitFailure {
    pub applied: usize,
    pub error: io::Error,
}

impl CommitFailure {
    /// Whether this failure leaves a batch participant unable to trust its
    /// own answer. `records_before` is how many records the group already
    /// held when that participant ran; `staged` is whether it then added one.
    ///
    /// The one rule, so the single-transaction path (`Db::transact`), the
    /// `App` one-request path and the kernel's batched tail cannot answer the
    /// same question differently. They did diverge (group-commit T6, the maintainer
    /// ruling 2026-08-12): the batched path honoured `applied` while the
    /// others discarded it, so a batch of one answered 200 where an unbatched
    /// request answered 500 — spec §7's identity holding on the disk trace
    /// and breaking on the response.
    ///
    /// **It keys on what the participant SAW, not on what it wrote** (T6
    /// review C-1, maintainer ruling 2026-08-12). The earlier form asked only
    /// "which record did you stage", on the premise that a request staging
    /// nothing had nothing for a commit to make uncertain. That premise is
    /// false: `Group::stage` points every participant's `tx` at the group
    /// overlay, so a READ running after a sibling's write returns that
    /// sibling's uncommitted effects. If the commit then failed, the writer
    /// got its 500 and the reader was acked 200 carrying state no durable
    /// copy ever held. Reproduced, not theorised.
    ///
    /// So a participant is invalidated when any record it observed — or its
    /// own, if it staged one — failed to apply:
    /// - staged: its record index IS `records_before`, so `>= applied`;
    /// - read-only: it observed `0..records_before-1`, so `> applied`.
    ///
    /// Under an append/sync failure (`applied == 0`) that invalidates
    /// everything behind the first staged record, satisfying spec §4's table,
    /// while a request that ran AHEAD of every write keeps its honest answer:
    /// it only ever saw committed state. Under the checkpoint arm
    /// (`applied == n`) it invalidates nobody — those records are durable and
    /// the failure is bookkeeping after the fact. Telling such a request "may
    /// or may not have committed" is the half of M2 sub-project 0a's gap that
    /// its own fix left open.
    pub fn invalidates(&self, records_before: usize, staged: bool) -> bool {
        if staged {
            records_before >= self.applied
        } else {
            records_before > self.applied
        }
    }
}

// ---------------------------------------------------------------- seed

/// Builds a node's state from a primary's logical snapshot stream: rows in,
/// then `finish` pins the metadata, checkpoints, and lays an empty WAL
/// segment at `applied_seq + 1` — exactly the base = horizon + 1 boundary
/// `Db::open` accepts (DESIGN §5). Everything previously in this data dir
/// is discarded at construction: seeding replaces the timeline.
pub struct Seeder {
    disk: Box<dyn Disk>,
    cfg: DbConfig,
    schema: Schema,        // the caller's schema, passed to Db::open at finish
    import_schema: Schema, // schema + the four platform tables, used to decode/import rows
    store: Store,
    /// Whether `older_rows` was called.
    older: bool,
}

impl Seeder {
    /// `schema` must NOT include `JobRow`/`EventRow`/`SchemaVersion`/
    /// `IntentRow` — `Seeder` registers all four itself (mirroring
    /// `Db::open`), so a schema already carrying any (e.g. one recovered from
    /// a live `Db` via `into_seeder`) would double-register. Discards any
    /// store file, horizon breadcrumb, and `wal/` segments already at `disk`,
    /// dir-barriered — seeding always replaces a timeline, never merges into
    /// one. The breadcrumb must go too: left behind, a stale breadcrumb from
    /// a higher-numbered prior timeline sharing this disk (e.g. a demoted
    /// primary re-seeded in place) would survive into the freshly seeded
    /// timeline and over-claim protection for seqs it never acknowledged.
    pub fn new(disk: Box<dyn Disk>, cfg: DbConfig, schema: Schema) -> io::Result<Seeder> {
        match disk.remove(&cfg.store_path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        disk.sync_dir(&cfg.store_path)?;
        remove_horizon_breadcrumb(&*disk, &cfg.store_path)?;
        let wal_prefix = format!("{}/", cfg.wal.dir);
        for name in disk.list(&wal_prefix)? {
            disk.remove(&name)?;
        }
        disk.sync_dir(&wal_prefix)?;
        let store = Store::open(&*disk, &cfg.store_path)?;
        let import_schema = with_platform_tables(schema.clone());
        Ok(Seeder {
            disk,
            cfg,
            schema,
            import_schema,
            store,
            older: false,
        })
    }

    /// Whether `table` is tenant-scoped, per the schema this `Seeder` will
    /// import through — the archive restore path's shape discriminator for
    /// a snapshot batch object, decided the same way `Db::table_scoped`
    /// decides it for export, before any row is read.
    pub fn table_scoped(&self, table: &str) -> io::Result<bool> {
        Ok(self
            .import_schema
            .ops(table, "Seeder::table_scoped")?
            .scoped)
    }

    /// One table's worth of exported rows, applied through the schema's
    /// typed ops — indexes rebuilt exactly as the live apply path maintains
    /// them. Each row goes under the key it came with, and not under the id in
    /// its bytes: a charpente before 0.9.0 could leave two copies of a row in a
    /// store, under two keys, and keyed by the id one would replace the other
    /// unseen. The scope travels too: every row's own, as
    /// `scan_raw`/`scan_raw_from` read it back off the store, threads
    /// straight through to the typed put — `Writer::put`'s own
    /// `row_is_scoped::<R>()` assert (not this method) is the negative-space
    /// check that a mismatched scope/table pairing cannot silently apply.
    pub fn rows(&mut self, table: &str, rows: &[(u64, u64, Vec<u8>)]) -> io::Result<()> {
        self.store.import(|w| {
            for (scope, id, bytes) in rows {
                let ops = self.import_schema.ops(table, "Seeder::rows")?;
                (ops.apply_put)(w, *scope, Some(*id), bytes)?;
            }
            Ok(())
        })
    }

    /// `rows`, for a table whose rows are at an older version than this
    /// schema's (`BackupCheck::is_older`). They are stored undecoded and
    /// unindexed, as replay stores such a record: the migration, in the log
    /// after the snapshot or at the next start, rewrites and indexes them.
    pub fn older_rows(&mut self, table: &str, rows: &[(u64, u64, Vec<u8>)]) -> io::Result<()> {
        self.older = true;
        let scoped = self.table_scoped(table)?;
        self.store.import(|w| {
            for (scope, id, bytes) in rows {
                w.put_raw(table, scoped.then_some(*scope), *id, bytes)?;
            }
            Ok(())
        })
    }

    /// Pins the metadata, checkpoints, and lays the empty seed segment at
    /// `applied_seq + 1`, then hands the result through the normal
    /// `Db::open` — the same path every other startup goes through, so
    /// nothing about a seeded node's open is special. `frontier_crc` is the
    /// primary's CRC of the record at `applied_seq` (`Msg::SnapshotStart`):
    /// persisted so a follower that reboots before shipping any frame can
    /// still prove its frontier (`Db::seed_frontier`).
    pub fn finish(
        self,
        applied_seq: u64,
        next_job_id: u64,
        next_event_id: u64,
        frontier_crc: u32,
    ) -> io::Result<Db> {
        let Seeder {
            disk,
            cfg,
            schema,
            import_schema,
            store,
            older,
        } = self;
        // `rows` wrote every row's index entries, into a store that had none,
        // and `older_rows` none. `save` leaves out those of rows that aren't at
        // this binary's version and shape: the gate hasn't been asked yet.
        let mut unindexed = Unindexed {
            tables: BTreeMap::new(),
            saved: false,
        };
        let mut versions = recorded_versions(&store, &import_schema)?;
        for (&table, ops) in &import_schema.tables {
            // Rows without a record are at version 1, as in `gate_status`.
            if let Some(own) = ops.fingerprint
                && !versions.contains_key(table)
                && store.len(table)? > 0
            {
                versions.insert(table.to_string(), (1, own));
            }
        }
        store.import(|w| {
            unindexed.save(&import_schema, &versions, w)?;
            w.set_indexed_seq(applied_seq)
        })?;
        store.set_import_meta(applied_seq, next_job_id, next_event_id, frontier_crc)?;
        store.checkpoint()?;
        // Horizon breadcrumb (Design A), after the store checkpoint above
        // persists — same ordering rule as `Db::checkpoint`. `Seeder::new`
        // already cleared any stale breadcrumb, so this always lands in the
        // otherwise-empty slot 0; a crash before this line leaves the
        // breadcrumb absent (safe — the store's own `applied_seq`, once
        // reopened via `Db::open` below, supplies the same witness anyway).
        write_horizon_breadcrumb(&*disk, &cfg.store_path, applied_seq)?;
        drop(store); // graceful close before Db::open reopens the same file
        let name = segment_name(&cfg.wal.dir, applied_seq + 1);
        disk.open(&name)?;
        disk.sync_dir(&format!("{}/", cfg.wal.dir))?;
        // With older rows this is a state in the middle of a history, and the
        // log to come may finish a migration that the gate would refuse here.
        // `BackupCheck::finish` has judged where that history ends.
        Db::open_gated(disk, cfg, schema, !older)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the check before a migration calls room is all of the record that the batch's
    /// watermark leaves, for a table with tenants and for one without.
    #[test]
    fn a_migrations_rows_fill_a_record_to_its_last_byte() {
        for scoped in [false, true] {
            let plan = TablePlan {
                table: "Invoice",
                scoped,
                from: 1,
                to: 2,
                fingerprint: 7,
                steps: Vec::new(),
            };
            let mut effects = TxEffects::default();
            let mut watermark = Vec::new();
            plan.progress(Some((9, 1))).encode_row(&mut watermark);
            let table = crate::migration::SchemaVersion::TABLE;
            let versions = effects.overlay.entry(table).or_default();
            versions.insert((UNSCOPED, 1), Some(watermark));
            let small = vec![7; 100];
            let large = vec![7; plan.room() - plan.cost(100) - plan.cost(0)];
            for (id, row) in [(0, small), (1, large)] {
                let scope = scoped.then_some(9);
                effects.migrate_puts.push((plan.table, scope, id, row));
            }
            assert_eq!(encode_record(&effects).len(), MAX_RECORD_BYTES, "{scoped}");
        }
    }

    // ------------------------------------------- the Dead record (0.5.0 §5 C)

    /// Two hand-written jobs for `DeadRecord::into_typed`: `DeadPong` has
    /// `DeadPing`'s shape under another name.
    struct DeadPing;
    struct DeadPong;

    impl Codec for DeadPing {
        fn encode(&self, _out: &mut Vec<u8>) {}
        fn decode(_input: &mut &[u8]) -> io::Result<DeadPing> {
            Ok(DeadPing)
        }
    }

    impl Codec for DeadPong {
        fn encode(&self, _out: &mut Vec<u8>) {}
        fn decode(_input: &mut &[u8]) -> io::Result<DeadPong> {
            Ok(DeadPong)
        }
    }

    impl Job for DeadPing {
        const NAME: &'static str = "Ping";
        const FINGERPRINT: u64 = 0xD0_0D;
        type Scope = crate::table::Unscoped;
    }

    impl Job for DeadPong {
        const NAME: &'static str = "Pong";
        const FINGERPRINT: u64 = 0xD0_0D;
        type Scope = crate::table::Unscoped;
    }

    /// The row the dispatcher hands `from_row`: the attempt counted and its
    /// error written, still Pending until the Dead mark settles it.
    fn failed_ping() -> JobRow {
        JobRow {
            id: Id::from_raw(9),
            name: "Ping".into(),
            payload: vec![],
            key: None,
            status: crate::job::JobStatus::Pending,
            attempts: 3,
            due_at: WallTime::UNIX_EPOCH,
            last_error: Some("the remote refused".into()),
            shape: Some(0xD0_0D),
            scope: None,
            outbound_key: Some([7; 16]),
        }
    }

    #[test]
    fn a_dead_record_reads_the_failure_its_row_records() {
        let admission = TenantAdmission(std::marker::PhantomData);
        let mut row = failed_ping();
        let dead = crate::job::DeadRecord::from_row(&row, &admission).into_typed::<DeadPing>();
        assert_eq!(dead.attempts(), 3);
        assert_eq!(dead.last_error(), "the remote refused");
        assert_eq!(
            dead.key(),
            Some(crate::io::IdempotencyKey::from_bytes([7; 16]))
        );
        row.outbound_key = None;
        let pure = crate::job::DeadRecord::from_row(&row, &admission).into_typed::<DeadPing>();
        assert_eq!(pure.key(), None, "a pure job's row carries no key");
    }

    #[test]
    #[should_panic(
        expected = "contract: a Dead record of job \"Ping\" was opened as job \"Pong\" — a \
                    Dead<J> carries the job it was made from; the glue #[job] generates opens it \
                    as its own type"
    )]
    fn a_dead_record_opens_only_as_the_job_it_was_made_from() {
        let admission = TenantAdmission(std::marker::PhantomData);
        let _ =
            crate::job::DeadRecord::from_row(&failed_ping(), &admission).into_typed::<DeadPong>();
    }

    /// Same name, another shape: the name alone does not open it.
    #[test]
    #[should_panic(expected = "contract: a Dead record of job \"Ping\" was opened as job \"Ping\"")]
    fn a_dead_record_does_not_open_as_another_shape_of_its_name() {
        let admission = TenantAdmission(std::marker::PhantomData);
        let mut row = failed_ping();
        row.shape = Some(0xD0_0E);
        let _ = crate::job::DeadRecord::from_row(&row, &admission).into_typed::<DeadPing>();
    }

    #[test]
    #[should_panic(
        expected = "dispatcher invariant: job 9 (\"Ping\") has no last_error, but a Dead record \
                    is made from the failure that kills its job"
    )]
    fn a_dead_record_is_made_from_a_recorded_failure() {
        let admission = TenantAdmission(std::marker::PhantomData);
        let mut row = failed_ping();
        row.last_error = None;
        let _ = crate::job::DeadRecord::from_row(&row, &admission);
    }

    #[test]
    #[should_panic(
        expected = "dispatcher invariant: job 9 (\"Ping\") has 0 attempts, but a Dead record is \
                    made from a failed attempt"
    )]
    fn a_dead_record_is_made_from_a_counted_attempt() {
        let admission = TenantAdmission(std::marker::PhantomData);
        let mut row = failed_ping();
        row.attempts = 0;
        let _ = crate::job::DeadRecord::from_row(&row, &admission);
    }

    /// Plan amendment A4, proved before `#[job]` calls `scoped_fingerprint`.
    /// Continuing a field fold over `#scoped_by\0` + NAME + `\0` reproduces
    /// the one-pass hash the macro computes today over the path's rendering,
    /// wherever NAME is that one identifier. The literals are today's:
    /// `0xaac8_d6b2_01d1_f744` is `kernel.rs`'s `scoped_jobs::File`
    /// (`{ n: u64 }`, `scoped_by = Desk`), which that suite pins through the
    /// macro, and `0xdeec_7a41_f1a3_46af` is a `{ n: u64 }` job
    /// `scoped_by = Org` (job-tenancy final re-review, P1's `Report`).
    #[test]
    fn a_scoped_fingerprint_continues_the_field_fold_through_the_tenant_name() {
        let fold = crate::migration::fnv1a_hash(b"n\0u64\0");
        assert_eq!(fold, 0x2515_f249_2b16_f628);
        assert_eq!(scoped_fingerprint(fold, "Desk"), 0xaac8_d6b2_01d1_f744);
        assert_eq!(scoped_fingerprint(fold, "Org"), 0xdeec_7a41_f1a3_46af);
        assert_eq!(
            scoped_fingerprint(fold, "Org"),
            crate::migration::fnv1a_hash(b"n\0u64\0#scoped_by\0Org\0")
        );
        assert_ne!(
            scoped_fingerprint(fold, "Org"),
            scoped_fingerprint(fold, "Team")
        );
        const IN_A_CONST: u64 = scoped_fingerprint(0x2515_f249_2b16_f628, "Desk");
        assert_eq!(IN_A_CONST, 0xaac8_d6b2_01d1_f744);
    }

    /// Outbound-effects Task 5 hoisted `scoped_fingerprint`'s FNV mixer into
    /// `fnv_continue`. The literal was computed by the pre-hoist code, so a
    /// hoist that changed one byte of the fold is a red test.
    #[test]
    fn scoped_fingerprint_is_unchanged_by_the_fnv_hoist() {
        assert_eq!(scoped_fingerprint(0x1234, "Org"), 0xc329_3676_be67_d773);
    }

    /// R8: an outbound job's fingerprint is its pure fold continued over
    /// `#outbound\0` — one FNV-1a pass over the concatenation, as for
    /// `scoped_fingerprint`.
    #[test]
    fn an_outbound_fingerprint_continues_the_fold_over_its_suffix() {
        let fold = crate::migration::fnv1a_hash(b"n\0u64\0");
        assert_eq!(
            outbound_fingerprint(fold),
            crate::migration::fnv1a_hash(b"n\0u64\0#outbound\0")
        );
        assert_ne!(outbound_fingerprint(fold), fold);
    }

    /// An `io::Error` carrying a refusal prints, under `Debug`, exactly what
    /// one carrying the bare text does — `main`'s `Error: …` line for a
    /// binary that returns one (GUIDE §10's `run_backup`) shows the text, not
    /// the wrapper type the kernel's stop line tells refusals apart with.
    #[test]
    fn a_refusal_debugs_as_its_bare_text() {
        let text = "the refusal names \"its\" own fix";
        let bare = format!("{:?}", io::Error::other(text.to_string()));
        assert_eq!(
            format!("{:?}", io::Error::other(Refusal(text.to_string()))),
            bare
        );
        assert_eq!(
            format!(
                "{:?}",
                io::Error::other(JobShapeRefusal(Refusal(text.to_string())))
            ),
            bare
        );
    }

    /// The text `refuse` panics with for `table`, or `None` when it admits
    /// the table. The refusals are `const fn`s whose `panic!` is a build
    /// error in an app; called here at run time, the same `panic!` unwinds
    /// with the same text.
    fn refusal_text(refuse: fn(&str), table: &str) -> Option<String> {
        std::panic::catch_unwind(|| refuse(table))
            .err()
            .map(|payload| match payload.downcast::<&'static str>() {
                Ok(text) => (*text).to_string(),
                Err(payload) => *payload
                    .downcast::<String>()
                    .expect("a refusal panics with its text"),
            })
    }

    /// Spec §3: each platform table's write refusal names that table and its
    /// one write path, and a name that is not a platform table's, however
    /// close, is admitted. Literals spelled apart from the source's
    /// continuation lines, so a reflowed literal that changed a word is red.
    #[test]
    fn each_platform_table_name_is_refused_by_its_own_text() {
        assert_eq!(
            refusal_text(refuse_platform_table, "charpente.jobs").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.jobs\", the platform's job queue — job rows \
                 are the platform's: only the enqueue family writes one, because the \
                 dispatcher runs a job in the tenant its row names; give this table a name of \
                 its own, and run a job by enqueueing it (`tx.enqueue`, `ScopedTx::enqueue`, \
                 or `tx.enqueue_in` from a `cross_tenant` route or job)"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_table, "charpente.events").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.events\", the platform's event log — event \
                 rows are the platform's: only an emit writes one, because every \
                 subscription's feed is read from them; give this table a name of its own, \
                 and publish an event by emitting it (`tx.emit`, or `emit` on the `ScopedTx` \
                 of the tenant it belongs to)"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_table, "charpente.schema_versions").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.schema_versions\", the platform's migration \
                 record — schema-version rows are the platform's: only a table's first write \
                 and `Db::migrate_schema` write one, because the migration gate trusts them \
                 for each table's version and a migration's resume point; give this table a \
                 name of its own, and change a table's version by declaring it \
                 (`#[table(version = N)]` with its `TableMigration`), which the kernel \
                 migrates at startup"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_table, "charpente.intents").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.intents\", the platform's record of answered \
                 writes — intent rows are the platform's, and app code cannot write them: only \
                 the request path writes one, in the transaction of the write it records, \
                 because a re-sent request is answered from it; give this table a name of its \
                 own, and keep what a handler records in a table of the app's own"
            )
        );
        for table in [
            "Invoice",
            "charpente",
            "charpente.job",
            "charpente.jobs2",
            "charpente.event",
            "charpente.intent",
            "Charpente.Jobs",
            "",
        ] {
            assert_eq!(
                refusal_text(refuse_platform_table, table),
                None,
                "{table:?} is not a platform table's name, so an app may use it"
            );
        }
    }

    /// Amendment A13: a `Row` that borrows a platform table's name is refused
    /// for a read as for a write, and each table's text names that table and
    /// the operator's path. Literals spelled apart from the source's.
    #[test]
    fn each_platform_table_name_is_refused_for_a_read_by_its_own_text() {
        assert_eq!(
            refusal_text(refuse_platform_read, "charpente.jobs").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.jobs\", the platform's job queue — a \
                 transaction does not read the platform's tables, because the queue holds \
                 every tenant's job payloads and the tenant each one runs in; give this table \
                 a name of its own, and read the queue through `db.snapshot()` from code that \
                 holds the `Db`"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_read, "charpente.events").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.events\", the platform's event log — a \
                 transaction does not read the platform's tables, because the log holds every \
                 tenant's events; give this table a name of its own, and read the log through \
                 `db.snapshot()` from code that holds the `Db`, or subscribe to its events"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_read, "charpente.schema_versions").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.schema_versions\", the platform's migration \
                 record — a transaction does not read the platform's tables, because the \
                 record is the migration gate's own state; give this table a name of its own, \
                 and read the record through `db.snapshot()` from code that holds the `Db`"
            )
        );
        assert_eq!(
            refusal_text(refuse_platform_read, "charpente.intents").as_deref(),
            Some(
                "this Row's TABLE is \"charpente.intents\", the platform's record of answered \
                 writes — intent rows are the platform's, and app code cannot read them: the \
                 record holds every principal's stored replies; give this table a name of its \
                 own, and read the record through `db.snapshot()` from code that holds the `Db`"
            )
        );
        for table in [
            "Invoice",
            "charpente.jobs2",
            "charpente.event",
            "charpente.intents2",
            "Charpente.Events",
            "",
        ] {
            assert_eq!(
                refusal_text(refuse_platform_read, table),
                None,
                "{table:?} is not a platform table's name, so an app may read it"
            );
        }
    }

    fn shape_refusal(check: impl FnOnce() + std::panic::UnwindSafe) -> Option<String> {
        std::panic::catch_unwind(check).err().map(|payload| {
            match payload.downcast::<&'static str>() {
                Ok(text) => (*text).to_string(),
                Err(payload) => *payload
                    .downcast::<String>()
                    .expect("a refusal panics with its text"),
            }
        })
    }

    /// Tenancy-completion spec §6 (Task 11 fix round 1): a scoped event's
    /// shape is its payload fold mixed with its declared tenant's `NAME`, and
    /// a global event's is the fold alone. Each operand moves alone: the
    /// declared tenant passes, and another tenant's `NAME`, a fingerprint
    /// copied unmixed, or another payload fold is refused. Literals spelled
    /// apart from the source's.
    #[test]
    fn an_events_shape_is_its_payload_fold_mixed_with_its_declared_tenant() {
        const SCOPED: &str = "contract: a scoped event's recorded shape is its payload's field \
            fold mixed with its declared tenant's NAME — `FINGERPRINT == \
            scoped_fingerprint(PAYLOAD_FINGERPRINT, <S as Tenant>::NAME)` for an event scoped \
            by `S` — and this event's is not; the likely causes are a hand-written `impl Event` \
            that states `FINGERPRINT` but not `PAYLOAD_FINGERPRINT`, which then defaults to \
            `FINGERPRINT` (a scoped event states both), or one whose `FINGERPRINT` was copied \
            from another event type, or whose `type Scope` names another tenant than the one \
            its `FINGERPRINT` mixes, either of which would let its rows read as another tenant \
            type's event; fix: derive it with `#[event(scoped_by = S)]`, or set \
            `PAYLOAD_FINGERPRINT` to its fields' fold and `FINGERPRINT` to \
            `charpente::core::db::scoped_fingerprint(Self::PAYLOAD_FINGERPRINT, <S as \
            Tenant>::NAME)` (docs/GUIDE.md §11, \"An event's tenancy\")";
        const GLOBAL: &str = "contract: a global event's recorded shape is its payload's field \
            fold alone — `FINGERPRINT == PAYLOAD_FINGERPRINT` for an event whose `type Scope` \
            is `Unscoped` — and this event's two differ, so its rows would read as another \
            event type's; the likely cause is a hand-written `impl Event` whose `FINGERPRINT` \
            was copied from a scoped event, or whose `type Scope` was changed to `Unscoped` and \
            its `FINGERPRINT` was not; fix: derive it with `#[event(global)]`, or set \
            `FINGERPRINT` to its fields' fold and drop `PAYLOAD_FINGERPRINT`, which defaults to \
            it (docs/GUIDE.md §11, \"An event's tenancy\")";
        let fold = 0x7E57_0E0E;
        let org = scoped_fingerprint(fold, "Org");
        assert_eq!(
            shape_refusal(|| refuse_scoped_event_shape(org, fold, "Org")),
            None,
            "an event scoped by Org, at an Org site"
        );
        for (fingerprint, payload, tenant, why) in [
            (org, fold, "Team", "Org's fingerprint at a Team site"),
            (
                org,
                org,
                "Org",
                "a fingerprint copied with no payload fold of its own",
            ),
            (org, fold ^ 1, "Org", "another payload fold"),
            (fold, fold, "Org", "an unmixed fingerprint at a scoped site"),
        ] {
            assert_eq!(
                shape_refusal(|| refuse_scoped_event_shape(fingerprint, payload, tenant))
                    .as_deref(),
                Some(SCOPED),
                "{why}"
            );
        }
        assert_eq!(
            shape_refusal(|| refuse_global_event_shape(fold, fold)),
            None,
            "a global event: its payload fold is its fingerprint"
        );
        assert_eq!(
            shape_refusal(|| refuse_global_event_shape(org, fold)).as_deref(),
            Some(GLOBAL),
            "a scoped event's two fingerprints under a global declaration"
        );
    }

    /// A hand-written `Row` that states a `SCOPE_NAME` under a scope marker.
    /// `App::open` reads `Schema::table_tenants` into the tenant census, so
    /// it would claim a tenant type that no scoped row of the app has.
    struct Bogus {
        id: Id<Bogus>,
    }

    impl Row for Bogus {
        type Scope = crate::table::Unscoped;
        const TABLE: &'static str = "bogus";
        const INDEXES: &'static [IndexDef<Bogus>] = &[];
        const SCOPE_NAME: Option<&'static str> = Some("Org");
        fn id(&self) -> Id<Bogus> {
            self.id
        }
        fn encode_row(&self, _out: &mut Vec<u8>) {}
        fn decode_row(_bytes: &[u8]) -> io::Result<Bogus> {
            Ok(Bogus {
                id: Id::from_raw(0),
            })
        }
    }

    /// Final review triage T3 (hard rule 4): `SCOPE_NAME` is a scoped row's
    /// tenant type's `NAME`, so a row with a scope marker that states one is
    /// refused at registration, before it can put a tenant into the census.
    #[test]
    #[should_panic(
        expected = "Schema: table \"bogus\" states SCOPE_NAME = Some(\"Org\"), but its \
                    Row::Scope is charpente_core::table::Unscoped, which is not a tenant type \
                    — SCOPE_NAME is the Tenant::NAME of a tenant-scoped row's scope type, and \
                    App::open adds it to the app's tenant census; fix: derive the row with \
                    #[table(scoped_by = S)], or leave SCOPE_NAME at its default, None"
    )]
    fn a_scope_name_on_a_row_with_no_tenant_is_refused_at_registration() {
        let _ = Schema::new().table::<Bogus>();
    }

    fn effects_fixture() -> TxEffects {
        let mut effects = TxEffects::default();
        let invoices = effects.overlay.entry("invoice").or_default();
        invoices.insert((UNSCOPED, 10), Some(vec![1, 2, 3]));
        invoices.insert((UNSCOPED, 11), None);
        effects
            .overlay
            .entry("org")
            .or_default()
            .insert((UNSCOPED, 1), Some(vec![9]));
        effects.enqueues.push(Enqueue {
            job: "send_receipt",
            payload: vec![10, 0],
            key: None,
            shape: 0x5E4D,
            scope: None,
            outbound: false,
            okey: None,
            due: None,
        });
        effects.emits.push(Emit {
            event: "invoice_finalized",
            payload: vec![7],
            key: None,
            shape: 0xE7E7,
            scope: None,
        });
        effects
    }

    #[test]
    fn record_roundtrip_is_canonical() {
        let encoded = encode_record(&effects_fixture());
        assert_eq!(
            decode_record(&encoded).unwrap(),
            vec![
                Effect::Put {
                    table: "invoice".into(),
                    scope: None,
                    row: vec![1, 2, 3]
                },
                Effect::Delete {
                    table: "invoice".into(),
                    scope: None,
                    id: 11
                },
                Effect::Put {
                    table: "org".into(),
                    scope: None,
                    row: vec![9]
                },
                Effect::Enqueue {
                    job: "send_receipt".into(),
                    payload: vec![10, 0],
                    key: None,
                    shape: Some(0x5E4D),
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
                Effect::Emit {
                    event: "invoice_finalized".into(),
                    payload: vec![7],
                    key: None,
                    shape: Some(0xE7E7),
                    scope: None,
                },
            ]
        );
    }

    /// Task 6b: an unscoped table's Put/Delete tags (`0x00`/`0x01`) must stay
    /// byte-identical to what this repo committed before the scoped tags
    /// (`0x05`/`0x06`) existed — every pinned simulation seed depends on it.
    /// Pinned against the literal COMMITTED bytes (captured from `HEAD`
    /// before this task touched `encode_record`), not a fresh encode of the
    /// same value on both sides of the comparison, which would pass even if
    /// both moved together.
    #[test]
    fn unscoped_put_and_delete_bytes_are_pinned_to_the_committed_v0_shape() {
        let mut put_effects = TxEffects::default();
        put_effects
            .overlay
            .entry("invoice")
            .or_default()
            .insert((UNSCOPED, 10), Some(vec![1, 2, 3]));
        assert_eq!(
            encode_record(&put_effects),
            vec![
                1, 0, 0, 0, 0, 7, 0, 0, 0, 105, 110, 118, 111, 105, 99, 101, 3, 0, 0, 0, 1, 2, 3
            ],
            "an unscoped Put's encoded bytes must not move"
        );

        let mut delete_effects = TxEffects::default();
        delete_effects
            .overlay
            .entry("invoice")
            .or_default()
            .insert((UNSCOPED, 11), None);
        assert_eq!(
            encode_record(&delete_effects),
            vec![
                1, 0, 0, 0, 1, 7, 0, 0, 0, 105, 110, 118, 111, 105, 99, 101, 11, 0, 0, 0, 0, 0, 0,
                0
            ],
            "an unscoped Delete's encoded bytes must not move"
        );
    }

    #[test]
    fn keyed_emit_roundtrips() {
        let mut effects = TxEffects::default();
        effects.emits.push(Emit {
            event: "invoice_finalized",
            payload: vec![1],
            key: Some("org-7".to_string()),
            shape: 0xE7E7,
            scope: None,
        });
        effects.emits.push(Emit {
            event: "ping",
            payload: vec![2],
            key: None,
            shape: 0x9196,
            scope: None,
        });
        let decoded = decode_record(&encode_record(&effects)).unwrap();
        assert_eq!(
            decoded,
            vec![
                Effect::Emit {
                    event: "invoice_finalized".into(),
                    payload: vec![1],
                    key: Some("org-7".into()),
                    shape: Some(0xE7E7),
                    scope: None,
                },
                Effect::Emit {
                    event: "ping".into(),
                    payload: vec![2],
                    key: None,
                    shape: Some(0x9196),
                    scope: None,
                },
            ]
        );
    }

    #[test]
    fn keyed_enqueue_roundtrips() {
        let mut effects = TxEffects::default();
        effects.enqueues.push(Enqueue {
            job: "send_receipt",
            payload: vec![1],
            key: Some("receipt:10".to_string()),
            shape: 0x5E4D,
            scope: None,
            outbound: false,
            okey: None,
            due: None,
        });
        effects.enqueues.push(Enqueue {
            job: "ping",
            payload: vec![2],
            key: None,
            shape: 0x9196,
            scope: None,
            outbound: false,
            okey: None,
            due: None,
        });
        let decoded = decode_record(&encode_record(&effects)).unwrap();
        assert_eq!(
            decoded,
            vec![
                Effect::Enqueue {
                    job: "send_receipt".into(),
                    payload: vec![1],
                    key: Some("receipt:10".into()),
                    shape: Some(0x5E4D),
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
                Effect::Enqueue {
                    job: "ping".into(),
                    payload: vec![2],
                    key: None,
                    shape: Some(0x9196),
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
            ]
        );
    }

    /// A record written before payload shapes (tags `0x02`/`0x03`) still
    /// decodes, its shape unknown (payload-shapes spec §2). Literal bytes, not
    /// a fresh encode: no binary writes these tags any more, so encoding on
    /// both sides would prove nothing.
    #[test]
    fn a_pre_shape_enqueue_and_emit_decode_with_no_shape() {
        let bytes = vec![
            2, 0, 0, 0, // two effects
            // enqueue "ping" [7], no key
            2, 4, 0, 0, 0, b'p', b'i', b'n', b'g', 1, 0, 0, 0, 7, 0,
            // emit "pong" [9], no key
            3, 4, 0, 0, 0, b'p', b'o', b'n', b'g', 1, 0, 0, 0, 9, 0,
        ];
        assert_eq!(
            decode_record(&bytes).unwrap(),
            vec![
                Effect::Enqueue {
                    job: "ping".into(),
                    payload: vec![7],
                    key: None,
                    shape: None,
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
                Effect::Emit {
                    event: "pong".into(),
                    payload: vec![9],
                    key: None,
                    shape: None,
                    scope: None,
                },
            ]
        );
    }

    /// The shaped tags, pinned as literal bytes: `0x08`/`0x09`, then the
    /// shape as eight little-endian bytes after the key.
    #[test]
    fn shaped_enqueue_and_emit_bytes_are_pinned() {
        let mut effects = TxEffects::default();
        effects.enqueues.push(Enqueue {
            job: "ping",
            payload: vec![7],
            key: None,
            shape: 0x0102_0304_0506_0708,
            scope: None,
            outbound: false,
            okey: None,
            due: None,
        });
        effects.emits.push(Emit {
            event: "pong",
            payload: vec![9],
            key: None,
            shape: 0x1112_1314_1516_1718,
            scope: None,
        });
        assert_eq!(
            encode_record(&effects),
            vec![
                2, 0, 0, 0, // two effects
                8, 4, 0, 0, 0, b'p', b'i', b'n', b'g', 1, 0, 0, 0, 7, 0, // shaped enqueue
                8, 7, 6, 5, 4, 3, 2, 1, // its shape
                9, 4, 0, 0, 0, b'p', b'o', b'n', b'g', 1, 0, 0, 0, 9, 0, // shaped emit
                0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // its shape
            ]
        );
        assert_eq!(
            decode_record(&encode_record(&effects)).unwrap(),
            vec![
                Effect::Enqueue {
                    job: "ping".into(),
                    payload: vec![7],
                    key: None,
                    shape: Some(0x0102_0304_0506_0708),
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
                Effect::Emit {
                    event: "pong".into(),
                    payload: vec![9],
                    key: None,
                    shape: Some(0x1112_1314_1516_1718),
                    scope: None,
                },
            ]
        );
    }

    /// Job-tenancy spec §6 and Review Focus 2: the scoped enqueue, pinned as
    /// literal bytes. It is the `0x08` layout under tag `0x0a`, plus the
    /// tenant as eight little-endian bytes, at tenant 0, because presence
    /// and not value selects the tag. An unscoped enqueue in the same record
    /// is still `0x08`, byte for byte, with nothing after its shape.
    #[test]
    fn scoped_enqueue_bytes_are_pinned_with_tenant_zero() {
        let mut effects = TxEffects::default();
        effects.enqueues.push(Enqueue {
            job: "ping",
            payload: vec![7],
            key: None,
            shape: 0x0102_0304_0506_0708,
            // The scope type is in memory only: the bytes below carry the
            // tenant id and nothing about its type (final review N1).
            scope: Some(EnqueuedTenant {
                id: 0,
                scope_type: TypeId::of::<u8>(),
                scope_name: "u8",
            }),
            outbound: false,
            okey: None,
            due: None,
        });
        effects.enqueues.push(Enqueue {
            job: "ping",
            payload: vec![9],
            key: None,
            shape: 0x0102_0304_0506_0708,
            scope: None,
            outbound: false,
            okey: None,
            due: None,
        });
        assert_eq!(
            encode_record(&effects),
            vec![
                2, 0, 0, 0, // two effects
                10, 4, 0, 0, 0, b'p', b'i', b'n', b'g', 1, 0, 0, 0, 7, 0, // scoped enqueue
                8, 7, 6, 5, 4, 3, 2, 1, // its shape
                0, 0, 0, 0, 0, 0, 0, 0, // its tenant: 0, a real tenant
                8, 4, 0, 0, 0, b'p', b'i', b'n', b'g', 1, 0, 0, 0, 9, 0, // unscoped enqueue
                8, 7, 6, 5, 4, 3, 2, 1, // its shape, and nothing after it
            ]
        );
        assert_eq!(
            decode_record(&encode_record(&effects)).unwrap(),
            vec![
                Effect::Enqueue {
                    job: "ping".into(),
                    payload: vec![7],
                    key: None,
                    shape: Some(0x0102_0304_0506_0708),
                    scope: Some(0),
                    outbound_key: None,
                    due_at: None,
                },
                Effect::Enqueue {
                    job: "ping".into(),
                    payload: vec![9],
                    key: None,
                    shape: Some(0x0102_0304_0506_0708),
                    scope: None,
                    outbound_key: None,
                    due_at: None,
                },
            ]
        );
    }

    /// Tenancy-completion spec §6, the `0x0a` precedent: the scoped emit,
    /// pinned as literal bytes. It is the `0x09` layout under tag `0x0b`,
    /// plus the tenant as eight little-endian bytes, at tenant 0, because
    /// presence and not value selects the tag. A keyed scoped emit carries
    /// the app's key where `0x09` carries it and the tenant after the shape,
    /// apart from the key. A global emit in the same record is still `0x09`,
    /// byte for byte, with nothing after its shape.
    #[test]
    fn scoped_emit_bytes_are_pinned_with_tenant_zero() {
        let mut effects = TxEffects::default();
        effects.emits.push(Emit {
            event: "pong",
            payload: vec![9],
            key: None,
            shape: 0x1112_1314_1516_1718,
            scope: Some(0),
        });
        effects.emits.push(Emit {
            event: "pong",
            payload: vec![8],
            key: Some("r".to_string()),
            shape: 0x1112_1314_1516_1718,
            scope: Some(0x0102),
        });
        effects.emits.push(Emit {
            event: "pong",
            payload: vec![7],
            key: None,
            shape: 0x1112_1314_1516_1718,
            scope: None,
        });
        assert_eq!(
            encode_record(&effects),
            vec![
                3, 0, 0, 0, // three effects
                11, 4, 0, 0, 0, b'p', b'o', b'n', b'g', 1, 0, 0, 0, 9, 0, // scoped, no key
                0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // its shape
                0, 0, 0, 0, 0, 0, 0, 0, // its tenant: 0, a real tenant
                11, 4, 0, 0, 0, b'p', b'o', b'n', b'g', 1, 0, 0, 0, 8, // scoped, keyed
                1, 1, 0, 0, 0, b'r', // the app's key "r", where 0x09 carries a key
                0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // its shape
                0x02, 0x01, 0, 0, 0, 0, 0, 0, // its tenant, apart from the key
                9, 4, 0, 0, 0, b'p', b'o', b'n', b'g', 1, 0, 0, 0, 7, 0, // global emit
                0x18, 0x17, 0x16, 0x15, 0x14, 0x13, 0x12, 0x11, // its shape, nothing after
            ]
        );
        assert_eq!(
            decode_record(&encode_record(&effects)).unwrap(),
            vec![
                Effect::Emit {
                    event: "pong".into(),
                    payload: vec![9],
                    key: None,
                    shape: Some(0x1112_1314_1516_1718),
                    scope: Some(0),
                },
                Effect::Emit {
                    event: "pong".into(),
                    payload: vec![8],
                    key: Some("r".into()),
                    shape: Some(0x1112_1314_1516_1718),
                    scope: Some(0x0102),
                },
                Effect::Emit {
                    event: "pong".into(),
                    payload: vec![7],
                    key: None,
                    shape: Some(0x1112_1314_1516_1718),
                    scope: None,
                },
            ]
        );
    }

    #[test]
    fn migrate_put_roundtrips_through_the_record_format() {
        let mut effects = TxEffects::default();
        effects
            .migrate_puts
            .push(("Widget", None, 7, vec![1, 2, 3]));
        let decoded = decode_record(&encode_record(&effects)).unwrap();
        assert_eq!(
            decoded,
            vec![Effect::MigratePut {
                table: "Widget".to_string(),
                scope: None,
                id: 7,
                row: vec![1, 2, 3],
            }]
        );
    }

    /// Task 6c, brief Step 4: the unscoped `MigratePut` record must not move
    /// byte-for-byte — pinned against COMMITTED LITERAL bytes (this array),
    /// not a fresh `encode_record` output, which would agree with itself no
    /// matter what the encoder does. Same frozen shape
    /// `charpente-core/tests/migrate_apply.rs`'s `migrate_put_record` helper
    /// hand-encodes and drives through `Db::apply_shipped`: `[n=1: u32
    /// le][tag=4][table: u32 len + bytes][id: u64 le][row: u32 len +
    /// bytes]`.
    #[test]
    fn tag_4_migrate_put_wire_bytes_are_unchanged_by_task_6c() {
        let mut effects = TxEffects::default();
        effects
            .migrate_puts
            .push(("Widget", None, 7, vec![1, 2, 3]));
        let encoded = encode_record(&effects);
        let expected: &[u8] = &[
            1, 0, 0, 0, // n = 1
            4, // tag
            6, 0, 0, 0, b'W', b'i', b'd', b'g', b'e', b't', // table
            7, 0, 0, 0, 0, 0, 0, 0, // id = 7
            3, 0, 0, 0, 1, 2, 3, // row
        ];
        assert_eq!(encoded, expected);
    }

    /// Task 6c: the NEW scoped `MigratePut` tag, `0x07` — a new tag rather
    /// than a widened `0x04` (6b's precedent), so an older binary refuses it
    /// by name. Layout: `[table][scope: u64 le][id: u64 le][row]`.
    #[test]
    fn tag_7_scoped_migrate_put_roundtrips_and_has_the_documented_wire_shape() {
        let mut effects = TxEffects::default();
        effects
            .migrate_puts
            .push(("Ticket", Some(9), 7, vec![1, 2, 3]));
        let encoded = encode_record(&effects);
        let expected: &[u8] = &[
            1, 0, 0, 0, // n = 1
            7, // tag
            6, 0, 0, 0, b'T', b'i', b'c', b'k', b'e', b't', // table
            9, 0, 0, 0, 0, 0, 0, 0, // scope = 9
            7, 0, 0, 0, 0, 0, 0, 0, // id = 7
            3, 0, 0, 0, 1, 2, 3, // row
        ];
        assert_eq!(encoded, expected);
        assert_eq!(
            decode_record(&encoded).unwrap(),
            vec![Effect::MigratePut {
                table: "Ticket".to_string(),
                scope: Some(9),
                id: 7,
                row: vec![1, 2, 3],
            }]
        );
    }

    /// Task 6b: a table `Tx::put`/`Tx::delete` marked in `scoped_tables`
    /// encodes `0x05`/`0x06` and carries the overlay's own scope, including
    /// scope 0 (R35 — tenant 0 is a legal tenant, so a scoped table's
    /// records use the scoped tags even at scope 0, never the unscoped
    /// `0x00`/`0x01` shape `record_roundtrip_is_canonical` pins).
    #[test]
    fn a_scoped_tables_put_and_delete_carry_the_scope_field() {
        let mut effects = TxEffects::default();
        effects.scoped_tables.insert("ticket");
        effects
            .overlay
            .entry("ticket")
            .or_default()
            .insert((0, 5), Some(vec![9, 9]));
        effects
            .overlay
            .entry("ticket")
            .or_default()
            .insert((7, 6), None);
        let decoded = decode_record(&encode_record(&effects)).unwrap();
        assert_eq!(
            decoded,
            vec![
                Effect::Put {
                    table: "ticket".into(),
                    scope: Some(0),
                    row: vec![9, 9],
                },
                Effect::Delete {
                    table: "ticket".into(),
                    scope: Some(7),
                    id: 6,
                },
            ]
        );
    }

    #[test]
    fn resolve_effect_scope_accepts_matching_tag_and_table() {
        assert_eq!(
            resolve_effect_scope("t", false, None, "Put").unwrap(),
            crate::table::UNSCOPED
        );
        assert_eq!(resolve_effect_scope("t", true, Some(3), "Put").unwrap(), 3);
        assert_eq!(resolve_effect_scope("t", true, Some(0), "Put").unwrap(), 0);
    }

    #[test]
    fn resolve_effect_scope_refuses_a_scoped_table_with_an_unscoped_tag() {
        let err = resolve_effect_scope("ticket", true, None, "Put").unwrap_err();
        assert!(
            err.to_string()
                .contains("table \"ticket\" is tenant-scoped (Row::Scope != Unscoped)"),
            "{err}"
        );
        assert!(err.to_string().contains("carries no scope"), "{err}");
        assert!(
            err.to_string().contains(
                "restore from a replica or backup, or replay under the schema that \
                            wrote it"
            ),
            "{err}"
        );
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(Refusal::of(&err).is_some(), "{err}");
    }

    #[test]
    fn resolve_effect_scope_refuses_an_unscoped_table_with_a_scoped_tag() {
        let err = resolve_effect_scope("widget", false, Some(3), "Delete").unwrap_err();
        assert!(
            err.to_string()
                .contains("table \"widget\" is not tenant-scoped (Row::Scope = Unscoped)"),
            "{err}"
        );
        assert!(err.to_string().contains("carries scope 3"), "{err}");
        assert!(
            err.to_string().contains(
                "restore from a replica or backup, or replay under the schema that \
                            wrote it"
            ),
            "{err}"
        );
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
        assert!(Refusal::of(&err).is_some(), "{err}");
    }

    /// `0x0f`, the next free tag: `0x0e` is the timed enqueue.
    #[test]
    fn decode_refuses_unknown_tags() {
        let mut out = Vec::new();
        1u32.encode(&mut out);
        out.push(15);
        let err = decode_record(&out).unwrap_err();
        assert!(err.to_string().contains("unknown effect tag 15"), "{err}");
    }

    fn timed(scope: Option<u64>, okey: Option<[u8; 16]>, due: u64) -> Enqueue {
        Enqueue {
            job: "Nudge",
            payload: vec![0xAB],
            key: Some("k".into()),
            shape: 0x1122_3344_5566_7788,
            scope: scope.map(|id| EnqueuedTenant {
                id,
                scope_type: TypeId::of::<()>(),
                scope_name: "Org",
            }),
            outbound: okey.is_some(),
            okey,
            due: Some(WallTime::from_nanos(due)),
        }
    }

    /// `0x0e [flags][job][payload][key][shape][scope?][okey?][due_at]`, byte-pinned
    /// for all four flag combinations, and the round trip decodes `due_at`.
    #[test]
    fn timed_enqueues_record_tag_0x0e_with_their_flags_and_due_time() {
        let cases = [
            (None, None, 0x00u8),
            (Some(9u64), None, 0x01),
            (None, Some([7u8; 16]), 0x02),
            (Some(9), Some([7; 16]), 0x03),
        ];
        for (scope, okey, flags) in cases {
            let mut effects = TxEffects::default();
            effects
                .enqueues
                .push(timed(scope, okey, 0x0102_0304_0506_0708));
            let mut expected = Vec::new();
            1u32.encode(&mut expected);
            expected.push(0x0e);
            expected.push(flags);
            encode_bytes(b"Nudge", &mut expected);
            encode_bytes(&[0xAB], &mut expected);
            Some("k".to_string()).encode(&mut expected);
            0x1122_3344_5566_7788u64.encode(&mut expected);
            if let Some(scope) = scope {
                scope.encode(&mut expected);
            }
            if let Some(okey) = okey {
                expected.extend_from_slice(&okey);
            }
            expected.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
            let bytes = encode_record(&effects);
            // After the u32 count and the tag: one byte per (scope, okey)
            // combination, each its own match arm in encode_record.
            assert_eq!(
                bytes[5], flags,
                "the 0x0e flags byte for {scope:?}, {okey:?}"
            );
            assert_eq!(bytes, expected, "flags {flags:#04x}");
            match &decode_record(&bytes).unwrap()[..] {
                [
                    Effect::Enqueue {
                        scope: s,
                        outbound_key,
                        due_at,
                        ..
                    },
                ] => {
                    assert_eq!((*s, *outbound_key), (scope, okey), "flags {flags:#04x}");
                    assert_eq!(*due_at, Some(WallTime::from_nanos(0x0102_0304_0506_0708)));
                }
                other => panic!("expected one enqueue, got {} effects", other.len()),
            }
        }
    }

    /// A due time of `None` keeps today's tags and bytes: one of each of
    /// `0x08`, `0x0a`, `0x0c` and `0x0d`, pinned as 0.4.0 wrote them.
    #[test]
    fn an_enqueue_without_a_due_time_is_byte_identical_to_0_4_0() {
        for (scope, okey, tag) in [
            (None, None, 0x08u8),
            (Some(9u64), None, 0x0a),
            (None, Some([7u8; 16]), 0x0c),
            (Some(9), Some([7; 16]), 0x0d),
        ] {
            let mut enqueue = timed(scope, okey, 0);
            enqueue.due = None;
            let mut effects = TxEffects::default();
            effects.enqueues.push(enqueue);
            let mut expected = Vec::new();
            1u32.encode(&mut expected);
            expected.push(tag);
            encode_bytes(b"Nudge", &mut expected);
            encode_bytes(&[0xAB], &mut expected);
            Some("k".to_string()).encode(&mut expected);
            0x1122_3344_5566_7788u64.encode(&mut expected);
            if let Some(scope) = scope {
                scope.encode(&mut expected);
            }
            if let Some(okey) = okey {
                expected.extend_from_slice(&okey);
            }
            assert_eq!(encode_record(&effects), expected, "tag {tag:#04x}");
            match &decode_record(&expected).unwrap()[..] {
                [Effect::Enqueue { due_at, .. }] => assert_eq!(*due_at, None),
                _ => panic!("expected one enqueue"),
            }
        }
    }

    #[test]
    fn a_timed_enqueue_with_unknown_flag_bits_is_refused_by_name() {
        let mut out = Vec::new();
        1u32.encode(&mut out);
        out.push(0x0e);
        out.push(0x04);
        let err = decode_record(&out).unwrap_err();
        assert!(
            err.to_string().contains(
                "record decode: a timed enqueue (0x0e) carries flag bits 0x04 this binary does \
                 not know \u{2014} this log was written by a newer record format"
            ),
            "{err}"
        );
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    }

    #[test]
    fn a_torn_timed_enqueue_is_a_named_decode_error() {
        let mut effects = TxEffects::default();
        effects.enqueues.push(timed(None, None, 5));
        let mut bytes = encode_record(&effects);
        bytes.truncate(bytes.len() - 3);
        let err = decode_record(&bytes).unwrap_err();
        assert!(
            err.to_string()
                .contains("record decode: a timed enqueue (0x0e) ends before its 8-byte due time"),
            "{err}"
        );
        assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{err}");
    }

    /// Outbound-effects spec §6: `0x0c` is `0x08` plus the 16 key bytes, and
    /// `0x0d` is `0x0a` plus them. Byte-pinned, so a reordered field is a red test.
    #[test]
    fn outbound_enqueues_record_tags_0x0c_and_0x0d_with_their_key() {
        let mut effects = TxEffects::default();
        effects.enqueues.push(Enqueue {
            job: "Charge",
            payload: vec![0xAB],
            key: None,
            shape: 0x1122_3344_5566_7788,
            scope: None,
            outbound: true,
            okey: Some([7; 16]),
            due: None,
        });
        effects.enqueues.push(Enqueue {
            job: "Charge",
            payload: vec![],
            key: Some("k".into()),
            shape: 1,
            scope: Some(EnqueuedTenant {
                id: 9,
                scope_type: TypeId::of::<()>(),
                scope_name: "Org",
            }),
            outbound: true,
            okey: Some([0xEE; 16]),
            due: None,
        });
        let bytes = encode_record(&effects);
        let mut expected = Vec::new();
        2u32.encode(&mut expected);
        expected.push(0x0c);
        encode_bytes(b"Charge", &mut expected);
        encode_bytes(&[0xAB], &mut expected);
        Option::<String>::None.encode(&mut expected);
        0x1122_3344_5566_7788u64.encode(&mut expected);
        expected.extend_from_slice(&[7; 16]);
        expected.push(0x0d);
        encode_bytes(b"Charge", &mut expected);
        encode_bytes(&[], &mut expected);
        Some("k".to_string()).encode(&mut expected);
        1u64.encode(&mut expected);
        9u64.encode(&mut expected);
        expected.extend_from_slice(&[0xEE; 16]);
        assert_eq!(bytes, expected);

        let decoded = decode_record(&bytes).unwrap();
        let keys: Vec<_> = decoded
            .iter()
            .map(|e| match e {
                Effect::Enqueue {
                    scope,
                    outbound_key,
                    ..
                } => (*scope, *outbound_key),
                _ => panic!("only enqueues were encoded"),
            })
            .collect();
        assert_eq!(
            keys,
            vec![(None, Some([7; 16])), (Some(9), Some([0xEE; 16]))]
        );
    }

    #[test]
    fn a_truncated_outbound_key_is_refused_by_name() {
        for (tag, scope) in [(0x0c, None), (0x0d, Some(9u64))] {
            let mut out = Vec::new();
            1u32.encode(&mut out);
            out.push(tag);
            encode_bytes(b"Charge", &mut out);
            encode_bytes(&[], &mut out);
            Option::<String>::None.encode(&mut out);
            1u64.encode(&mut out);
            if let Some(scope) = scope {
                scope.encode(&mut out);
            }
            out.extend_from_slice(&[1; 15]);
            let err = decode_record(&out).unwrap_err();
            assert_eq!(
                err.to_string(),
                format!(
                    "record decode: an outbound enqueue (0x0c/0x0d) ends before its 16-byte \
                     idempotency key; restore from a replica or backup. {RESTORE_IS_A_RESEED}"
                ),
                "tag {tag:#04x}"
            );
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "tag {tag:#04x}");
        }
    }

    #[test]
    fn decode_refuses_trailing_bytes() {
        let mut encoded = encode_record(&effects_fixture());
        encoded.push(0xAA);
        let err = decode_record(&encoded).unwrap_err();
        assert!(err.to_string().contains("trailing bytes"), "{err}");
    }

    #[test]
    fn empty_effects_know_they_are_empty() {
        assert!(TxEffects::default().is_empty());
        assert!(!effects_fixture().is_empty());
    }

    mod schema_migrations {
        use super::super::*;
        use crate::migration::{MigrationError, TableMigration};
        use crate::table::{Codec, IndexDef, RowShape};

        struct WidgetV1 {
            id: u64,
            count: u32,
        }
        impl RowShape for WidgetV1 {
            const VERSION: u32 = 1;
            fn row_id(&self) -> u64 {
                self.id
            }
            fn encode_row(&self, out: &mut Vec<u8>) {
                self.id.encode(out);
                self.count.encode(out);
            }
            fn decode_row(bytes: &[u8]) -> io::Result<WidgetV1> {
                let input = &mut &bytes[..];
                Ok(WidgetV1 {
                    id: u64::decode(input)?,
                    count: u32::decode(input)?,
                })
            }
        }
        struct Widget {
            id: Id<Widget>,
            count: u32,
        }
        impl RowShape for Widget {
            const VERSION: u32 = 2;
            fn row_id(&self) -> u64 {
                self.id.raw()
            }
            fn encode_row(&self, out: &mut Vec<u8>) {
                self.id.encode(out);
                self.count.encode(out);
            }
            fn decode_row(bytes: &[u8]) -> io::Result<Widget> {
                let input = &mut &bytes[..];
                Ok(Widget {
                    id: Id::decode(input)?,
                    count: u32::decode(input)?,
                })
            }
        }
        impl Row for Widget {
            type Scope = crate::table::Unscoped;
            const TABLE: &'static str = "Widget";
            const INDEXES: &'static [IndexDef<Widget>] = &[];
            const VERSION: u32 = 2;
            const FINGERPRINT: Option<u64> = Some(0xabc);
            fn id(&self) -> Id<Widget> {
                self.id
            }
            fn encode_row(&self, out: &mut Vec<u8>) {
                self.id.encode(out);
                self.count.encode(out);
            }
            fn decode_row(bytes: &[u8]) -> io::Result<Widget> {
                let input = &mut &bytes[..];
                Ok(Widget {
                    id: Id::decode(input)?,
                    count: u32::decode(input)?,
                })
            }
        }
        impl TableMigration for Widget {
            type Prev = WidgetV1;
            fn migrate(prev: WidgetV1) -> Result<Widget, MigrationError> {
                Ok(Widget {
                    id: Id::from_raw(prev.id),
                    count: prev.count,
                })
            }
        }

        #[test]
        #[should_panic(expected = "never .table()'d")]
        fn migration_for_an_unregistered_table_panics_by_name() {
            let _ = Schema::new().migration::<Widget>("Widget");
        }

        #[test]
        fn registered_step_survives_schema_storage_and_applies() {
            let schema = Schema::new()
                .table::<Widget>()
                .migration::<Widget>("Widget");
            let steps = schema.migrations_for("Widget");
            assert_eq!((steps[0].from_version, steps[0].to_version), (1, 2));
            let mut old = Vec::new();
            WidgetV1 { id: 6, count: 3 }.encode_row(&mut old);
            assert_eq!((steps[0].row_id)(&old).unwrap(), 6);
            let new = (steps[0].apply)(6, &old).unwrap();
            assert_eq!(<Widget as Row>::decode_row(&new).unwrap().count, 3);
        }

        #[test]
        fn table_meta_reads_version_and_fingerprint() {
            let schema = Schema::new().table::<Widget>();
            assert_eq!(schema.table_meta("Widget"), Some((2, Some(0xabc))));
            assert_eq!(schema.table_meta("Nope"), None);
        }

        #[test]
        fn schema_digest_of_is_equal_for_equal_schemas() {
            let a = Schema::new().table::<Widget>();
            let b = Schema::new().table::<Widget>();
            assert_eq!(schema_digest_of(&a), schema_digest_of(&b));
        }

        #[test]
        fn schema_digest_of_differs_when_a_fingerprint_drifts() {
            struct WidgetV2Drifted {
                id: Id<WidgetV2Drifted>,
                count: u32,
            }
            impl RowShape for WidgetV2Drifted {
                const VERSION: u32 = 2;
                fn row_id(&self) -> u64 {
                    self.id.raw()
                }
                fn encode_row(&self, out: &mut Vec<u8>) {
                    self.id.encode(out);
                    self.count.encode(out);
                }
                fn decode_row(bytes: &[u8]) -> io::Result<WidgetV2Drifted> {
                    let input = &mut &bytes[..];
                    Ok(WidgetV2Drifted {
                        id: Id::decode(input)?,
                        count: u32::decode(input)?,
                    })
                }
            }
            impl Row for WidgetV2Drifted {
                type Scope = crate::table::Unscoped;
                const TABLE: &'static str = "Widget";
                const INDEXES: &'static [IndexDef<WidgetV2Drifted>] = &[];
                const VERSION: u32 = 2;
                const FINGERPRINT: Option<u64> = Some(0xdef);
                fn id(&self) -> Id<WidgetV2Drifted> {
                    self.id
                }
                fn encode_row(&self, out: &mut Vec<u8>) {
                    self.id.encode(out);
                    self.count.encode(out);
                }
                fn decode_row(bytes: &[u8]) -> io::Result<WidgetV2Drifted> {
                    let input = &mut &bytes[..];
                    Ok(WidgetV2Drifted {
                        id: Id::decode(input)?,
                        count: u32::decode(input)?,
                    })
                }
            }
            let compiled = Schema::new().table::<Widget>();
            let drifted = Schema::new().table::<WidgetV2Drifted>();
            assert_ne!(schema_digest_of(&compiled), schema_digest_of(&drifted));
        }
    }
}
