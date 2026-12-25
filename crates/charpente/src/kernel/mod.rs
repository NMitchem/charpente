//! The deterministic kernel (DESIGN §1, spec 2026-07-02-queue-cron-design.md):
//! the event loop multiplexing HTTP requests, due jobs, and cron ticks — all
//! inside the simulation boundary.

pub(crate) mod clock;
pub(crate) mod cron;
mod dispatch;
mod outbound;
mod tail;

pub use clock::Now;
pub use cron::{CronRow, CronScheduler};
pub use dispatch::{
    CallGlue, DeadGlue, DeadStance, Dispatcher, JobDef, JobEntry, JobError, JobOutcome, JobScope,
    OutboundDef, SettleGlue,
};
pub use tail::{
    ERROR_FRAME, EventFrame, EventSink, RESHAPED_FRAME, SimSink, SimSinkHandle, SinkStatus,
    TAIL_BATCH_EVENTS,
};

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use charpente_core::db::{Db, MAX_BATCH, Refusal};
use charpente_core::event::EventRow;
use charpente_core::intent::{INTENT_RETENTION, IntentRow};
use charpente_core::io::{Clock, Instant, ObjectStore, Outbound, OutboundWake, WallTime};
use charpente_core::table::{Id, View};

use crate::archive::Archive;
use crate::http::{App, Handled, Request, Response, Subscription, io_failure_response};
use crate::kernel::clock::{WallHold, recorded_wall_floor};
use crate::kernel::dispatch::flatten;
use crate::kernel::tail::Tail;
use crate::repl::{REPL_TICK_NANOS, Repl};

/// The least time between the starts of two tail spans: how far behind the
/// archive of a healthy store runs, against how many objects it writes.
const ARCHIVE_TAIL_NANOS: u64 = 1_000_000_000;

/// How long the archive arm waits before it polls a store operation again.
const ARCHIVE_POLL_NANOS: u64 = 5_000_000;

/// How long the archive arm waits after a failed operation. The retry copies
/// up to a whole segment on this thread, so a store that is down must not be
/// retried at request speed.
const ARCHIVE_RETRY_NANOS: u64 = 1_000_000_000;

/// How old the oldest unarchived write gets before the operator is told.
const ARCHIVE_BEHIND_NANOS: u64 = 60_000_000_000;

/// How often the operator is told again while there is no current backup. The
/// app goes on serving, so nothing else shows it.
const ARCHIVE_REMIND_NANOS: u64 = 600_000_000_000;

/// The least time from an intent sweep that leaves records behind to the
/// next (retry-safe-writes spec §4.4). The next is due when the oldest
/// record left ages out, but no sooner than this: under steady writes a
/// record ages out every few milliseconds, and a sweep each time would
/// commit a log record for every one or two deletes. So a record can
/// outlive its `INTENT_RETENTION` by up to this much, measured on this
/// node's clock.
pub const INTENT_SWEEP_INTERVAL: Duration = Duration::from_secs(3_600);

/// The most intent records one sweep deletes, in one transaction. A sweep
/// that deletes this many is due again at once, so a backlog drains in
/// steps of bounded size rather than one step of the whole table.
pub const INTENT_SWEEP_BATCH: usize = 4096;

/// Delivers a response back to whoever is waiting on a request — a channel
/// reply in production, a recorded `(status, body)` in the sim. `stream` is
/// the SSE upgrade: instead of ending the exchange, it hands back a sink the
/// kernel pushes frames into for the rest of the connection (T5's Tail arm
/// is the first caller; today nothing calls it — `App::handle`'s plain path
/// never produces a subscription, only `handle_or_subscribe` does).
pub trait Respond: Send {
    /// One-shot: this response ends the exchange.
    fn send(self: Box<Self>, response: Response);
    /// The SSE upgrade: deliver the stream-opening response, return the sink
    /// the kernel pushes frames into for the rest of the connection.
    fn stream(self: Box<Self>, response: Response) -> Box<dyn EventSink>;
    /// Called before `send`/`stream` with the log sequence number of the record
    /// this request staged, only when it staged one and its answer stands
    /// after the commit. Optional: the sim records it, `serve` ignores it.
    fn committed(&mut self, _seq: u64) {}
}

pub type Reply = Box<dyn Respond>;

/// What woke `Kernel::run` out of a park.
pub enum Wake {
    /// A request arrived — the next `poll()` returns it.
    Ready,
    /// The requested deadline passed with nothing new.
    Deadline,
    /// The source is exhausted; the loop must return.
    Shutdown,
}

/// The result of one `Kernel::step`. `Worked` serviced exactly one ready
/// source; `Idle` found nothing ready and reports the earliest deadline to
/// park on — `step` itself never blocks, so a driver (`run`, or a custom loop)
/// parks on `Idle`. Extracting the loop body this way lets replication drive
/// the same decision code without owning the park (T8).
pub enum Step {
    Worked,
    Idle { deadline: Option<Instant> },
}

/// Where the kernel's requests come from: hyper's channel in production, a
/// scripted timeline in the sim. `RequestSource` is the one seam DESIGN §1's
/// same-shape rule allows — `Kernel::run` is otherwise identical code.
pub trait RequestSource {
    /// Non-blocking. A returned request must eventually get its `Reply`
    /// called.
    fn poll(&mut self) -> Option<(Request, Reply)>;

    /// Parks until a request arrives (`Ready`), the deadline passes
    /// (`Deadline`), or the source is exhausted (`Shutdown`). Must not drop
    /// requests: one observed during the park surfaces from the next
    /// `poll()`.
    fn wait_until(&mut self, deadline: Option<Instant>) -> Wake;
}

/// Counters the kernel loop maintains for observability and tests — a single
/// snapshot, cheap to copy out at any point.
#[derive(Default, Clone, Copy, Debug)]
pub struct KernelStats {
    pub requests: u64,
    pub jobs_done: u64,
    pub jobs_retried: u64,
    pub jobs_dead: u64,
    pub cron_ticks: u64,
    pub cron_catchups: u64,
    /// `Archive::step` calls the arm has made — including the ones that
    /// returned `Err`, since a retry is still a step the loop spent.
    pub archive_steps: u64,
    /// Outbound calls started: an `Outbound::start` the kernel issued.
    pub outbound_started: u64,
    /// Outbound replies whose `settle` committed with the Done mark.
    pub outbound_settled: u64,
    /// Outbound failure records staged: a failed or refused `call`, a
    /// transport failure, a timeout, a failed `settle`.
    pub outbound_failed: u64,
    /// Outbound calls whose deadline passed before a completion arrived.
    pub outbound_timed_out: u64,
    /// Completions discarded: for a token not in flight (spec §4 invariant
    /// 4), or buffered when the node stopped being writable.
    pub outbound_late: u64,
}

#[derive(Clone, Copy)]
enum Ready {
    Request,
    Job,
    Cron,
    Repl,
    Tail,
    Archive,
    Outbound,
    IntentSweep,
}

/// The deterministic kernel: one `App`, one due-heap, one cron schedule, one
/// clock, run by `run` against whatever `RequestSource` is handed in — hyper
/// in production, `SimSource` under the simulator. It keeps its `App` for
/// life; `Kernel::app` reads the end state and says how to go on after `run`.
pub struct Kernel {
    app: App,
    dispatcher: Dispatcher,
    cron: CronScheduler,
    clock: Box<dyn Clock>,
    /// Every wall time the kernel hands out passes through this hold, so it
    /// never decreases within the process (0.3.0 spec §5 B).
    hold: WallHold,
    pending: Option<(Request, Reply)>,
    stats: KernelStats,
    /// The replication engine when this kernel runs replicated (`None` for a
    /// plain single node — the ready set then never gates and never ticks).
    repl: Option<Repl>,
    /// Whether the last iteration saw this node accepting writes. Every way
    /// a node becomes writable mid-run — a promote, a switchover hand-off
    /// (both inside `Repl::step`), or the witness boot gate resolving —
    /// rebuilds the due-heap and cron from the replicated store and runs the
    /// schema gate, because those are exactly the pieces of startup a
    /// non-writable node had to skip.
    ///
    /// Keyed on the write gate rather than the ROLE (M2 sub-project 0b): a
    /// witness-gated node is a `Role::Primary` the whole time, so a
    /// role-keyed edge never fires for it. `writes_allowed()` is a strict
    /// refinement of `Repl::is_primary()` — it agrees in every state that
    /// existed before, and additionally covers `Verifying`.
    was_writable: bool,
    /// Live SSE subscriptions (realtime T5). A tail joins the ready set only
    /// while it is behind (`next_id < next_event_id`); dead tails (below
    /// retention, or a sink that reported `Full`/`Closed`) are removed right
    /// after the arm services them.
    tails: Vec<Tail>,
    /// Round-robin start index into `tails` for the next `Ready::Tail`
    /// service — bounds one slow tail from starving the others.
    tail_cursor: usize,
    /// The archive and the store it ships to, together or not at all
    /// (`None` for a node that does not archive — the ready set then never
    /// gates on one).
    ///
    /// ONE `Option` over the PAIR rather than two independent `Option`s.
    /// `Archive::step(&mut self, db, store)` takes the store on every call
    /// and the `Archive` never holds it (ruling 32), so the kernel has to
    /// keep it; and an archive without a store — or a store without an
    /// archive — is not a state this arm could act on. Pairing them makes
    /// that unrepresentable instead of merely unhandled, which is hard rule
    /// 4's negative space applied to a type.
    archive: Option<(Archive, Box<dyn ObjectStore>)>,
    /// THE DATA WATERMARK. `Some(L)` means the last archive step found
    /// nothing it could do against a `Db` whose `last_applied` was `L`, so
    /// the arm must not be scheduled again until that number differs;
    /// `None` means the last step left work pending and the arm is due
    /// immediately. See the ready-set build for why `Archive::idle()` alone
    /// cannot be this.
    ///
    /// Answers exactly one question — CAN NEW WORK EXIST — and is written
    /// only by a step that left the archive idle.
    archive_idle_at: Option<Option<u64>>,
    /// When the arm may next step the archive, whatever the watermark says:
    /// set after a step that found its store operation still running, or
    /// that failed. It is a time and never the watermark, because a failed
    /// archive with no new commits has a whole backlog to retry, and nothing
    /// but the kernel's own deadline wakes a quiet app to do it.
    archive_wait_until: Option<u64>,
    /// When the next tail span may start (`Archive::catch_up`).
    archive_tail_at: u64,
    /// An applied seq the archive did not hold yet, and when the arm first
    /// saw that. Moves on once the archive holds it, so its age is how old
    /// the oldest unarchived write is, to within the arm's own pace.
    archive_unshipped: Option<(u64, u64)>,
    /// The store's last error since `archive_unshipped` was set.
    archive_last_error: Option<String>,
    /// Which of the two lag lines was printed last; `None` before either.
    archive_said_behind: Option<bool>,
    /// Whether the last line said that the bucket's manifest is missing.
    archive_said_missing: bool,
    /// `gapped()`/`stopped()` as of the last archive step, so the arm can
    /// raise spec §7's two operator notices on the EDGE rather than once per
    /// retry.
    archive_gapped: bool,
    /// When the archive stopped for good, and the notice it stopped with.
    archive_stop: Option<(u64, String)>,
    /// When a stopped or `behind` archive is next reported again.
    archive_remind_at: u64,
    /// The last notice the archive raised, left for a driver that would
    /// rather route it than read stderr (`Repl::take_witness_notice`'s
    /// precedent).
    archive_notice: Option<String>,
    /// The outbound HTTP handle (outbound-effects spec §3, §4): `None` for a
    /// kernel built without one, which `build` refuses whenever the app mounts
    /// an outbound job. Touched only while something is in flight, or to
    /// start a call a committed batch decided (invariant 6).
    outbound: Option<Box<dyn Outbound>>,
    /// The wall time of this node's latest open (retry-safe-writes spec
    /// §4.4): the reading `build` took, then the one taken wherever the write
    /// gate opens (`after_repl_step`: a promotion, a hand-off, the witness
    /// gate). An intent record lives `INTENT_RETENTION` past the later of its
    /// commit and this, since clients have just regained a primary.
    opened_at: WallTime,
    /// When the intent sweep is next due: a full `INTENT_RETENTION` after an
    /// open (`Kernel::opened`), then as the `Ready::IntentSweep` arm sets it
    /// after each sweep. `None` until the node is first open for writes.
    next_intent_sweep: Option<WallTime>,
    /// The last record (id and `committed_at`) the latest intent sweep
    /// deleted, while that sweep was a full batch and so due again at once;
    /// `None` otherwise. The next sweep must not find that same record older
    /// than its bound again, or the deletes did not land and the sweep would
    /// run at one instant forever. A re-sent intent re-committed under the
    /// same id carries a newer `committed_at` and is another record.
    full_sweep_through: Option<(Id<IntentRow>, WallTime)>,
}

/// Builds a `Kernel` from its parts (outbound-effects spec §4): a node that
/// replicates, archives and calls out at once would otherwise need a
/// five-argument constructor.
pub struct KernelBuilder {
    app: App,
    clock: Box<dyn Clock>,
    repl: Option<Repl>,
    archive: Option<(Archive, Box<dyn ObjectStore>)>,
    outbound: Option<Box<dyn Outbound>>,
}

impl KernelBuilder {
    /// Runs the `Repl` engine as a ready source (`Kernel::with_replication`).
    pub fn replication(mut self, repl: Repl) -> KernelBuilder {
        self.repl = Some(repl);
        self
    }
    /// Ships to `store` through `archive` (`Kernel::with_archive`).
    pub fn archive(mut self, archive: Archive, store: Box<dyn ObjectStore>) -> KernelBuilder {
        self.archive = Some((archive, store));
        self
    }
    /// Starts the app's outbound calls through `outbound` (`Kernel::with_outbound`).
    pub fn outbound(mut self, outbound: Box<dyn Outbound>) -> KernelBuilder {
        self.outbound = Some(outbound);
        self
    }
    /// The kernel, or the refusals `Kernel::new` documents.
    pub fn build(self) -> io::Result<Kernel> {
        Kernel::build(self.app, self.clock, self.repl, self.archive, self.outbound)
    }
}

impl Kernel {
    /// A kernel built from parts: `.replication`, `.archive`, `.outbound`,
    /// then `.build()`.
    pub fn builder(app: App, clock: Box<dyn Clock>) -> KernelBuilder {
        KernelBuilder {
            app,
            clock,
            repl: None,
            archive: None,
            outbound: None,
        }
    }

    /// A kernel whose app mounts outbound jobs (spec §4). Build the handle
    /// first — `sim.outbound(&app.outbound_hosts())` borrows the app this moves.
    pub fn with_outbound(
        app: App,
        clock: Box<dyn Clock>,
        outbound: Box<dyn Outbound>,
    ) -> io::Result<Kernel> {
        Kernel::builder(app, clock).outbound(outbound).build()
    }

    /// Consumes the mounted App: upserts cron rows, rebuilds the due-heap
    /// from Pending rows. `now` for the cron phase comes from `clock`. The
    /// single-node constructor — no replication. On a writable node it first
    /// refuses — an `io::Error` carrying a `Refusal` — while any Pending job
    /// of a mounted type was enqueued under another shape
    /// (`Db::pending_job_shape_refusal`). Every node, follower included,
    /// also refuses while its wall clock is more than `CLOCK_TOLERANCE`
    /// behind the latest time its data directory recorded (GUIDE §7 "Clock
    /// errors"). Every constructor also refuses, by
    /// name, an app that mounts an outbound job when no `Outbound` was given,
    /// and a `Host` set that does not match the hosts its jobs call (R9).
    pub fn new(app: App, clock: Box<dyn Clock>) -> io::Result<Kernel> {
        Kernel::builder(app, clock).build()
    }

    /// The replicated constructor: same setup, plus a `Repl` whose role gates
    /// the ready set (a follower serves reads and ships, never runs jobs/cron)
    /// and whose park tick (`REPL_TICK_NANOS`) bounds every idle wait so
    /// in-flight replication IO is polled promptly.
    pub fn with_replication(app: App, clock: Box<dyn Clock>, repl: Repl) -> io::Result<Kernel> {
        Kernel::builder(app, clock).replication(repl).build()
    }

    /// The archiving constructor (archive spec §4): same setup, plus the
    /// `Archive` and the `ObjectStore` it ships to. FOUR arguments, not
    /// three, because `Archive::step` takes the store on every call and the
    /// `Archive` never holds it — see the `archive` field.
    ///
    /// `Archive::open` registers the retention pin, so it must already have
    /// run against this `App`'s `Db` before the `App` is consumed here.
    pub fn with_archive(
        app: App,
        clock: Box<dyn Clock>,
        archive: Archive,
        store: Box<dyn ObjectStore>,
    ) -> io::Result<Kernel> {
        Kernel::builder(app, clock).archive(archive, store).build()
    }

    fn build(
        mut app: App,
        clock: Box<dyn Clock>,
        repl: Option<Repl>,
        archive: Option<(Archive, Box<dyn ObjectStore>)>,
        outbound: Option<Box<dyn Outbound>>,
    ) -> io::Result<Kernel> {
        let defs = app.take_job_defs();
        let (hosts, max_in_flight) = app.take_outbound();
        let callers: Vec<(&'static str, &'static str)> = defs
            .iter()
            .filter_map(|d| d.outbound.as_ref().map(|o| (d.name, o.host)))
            .collect();
        if let Some(&(job, host)) = callers.first()
            && outbound.is_none()
        {
            return Err(io::Error::other(Refusal(format!(
                "kernel: job {job} calls {host}, but this kernel has no Outbound — serve() \
                 supplies the production client; a sim test passes one: let outbound = \
                 sim.outbound(&app.outbound_hosts())?; Kernel::with_outbound(app, clock, \
                 Box::new(outbound))"
            ))));
        }
        crate::outbound::check_host_sets(&callers, &hosts)
            .map_err(|m| io::Error::other(Refusal(m)))?;
        let mut dispatcher = Dispatcher::new(defs).with_outbound(hosts, max_in_flight);
        let mut cron = CronScheduler::new(app.take_cron_entries());
        let was_writable = app.db_mut().writes_allowed();
        // Every node checks its wall clock at open against the latest time
        // its data directory recorded: a follower judges session expiry on
        // reads with its own clock, and a witness-gated primary is opening,
        // not being promoted.
        let mut hold = WallHold::new();
        let floor = recorded_wall_floor(&app.db().snapshot()?)?;
        let wall = hold.start(&*clock, floor, "open", "open")?;
        // `cron.upsert` writes the schedule rows — skip it whenever the write
        // gate is shut (its transaction would be refused, and on a follower
        // the rows arrive by replication anyway); `after_repl_step` re-runs it
        // the moment the gate opens. `dispatcher.rebuild` is a read, always
        // safe.
        //
        // The guard is the WRITE GATE, not the role: a witness-verifying node
        // is a `Role::Primary`, so a role guard here would let the upsert
        // transact, hit `TxError::Verifying`, and `?`-propagate out of the
        // CONSTRUCTOR — a node that never enters `run` and cannot serve one
        // read, silently implementing strict-refuse instead of spec §2's
        // ruled "serve reads, withhold writes".
        if was_writable {
            refuse_foreign_pending_jobs(app.db())?;
            cron.upsert(app.db_mut(), wall)?;
        }
        dispatcher.rebuild(&app.db_mut().snapshot()?)?;
        // The rebuild scan above is the authoritative snapshot of everything
        // enqueued before construction; ids still sitting in the drain buffer
        // from pre-construction transacts are already in the heap — draining
        // them later would resurrect already-serviced jobs as duplicate heap
        // entries (found by the 120-ticks test, seed 0x650).
        let _ = app.db_mut().drain_enqueued();
        let mut kernel = Kernel {
            app,
            dispatcher,
            cron,
            clock,
            hold,
            pending: None,
            stats: KernelStats::default(),
            repl,
            was_writable,
            tails: Vec::new(),
            tail_cursor: 0,
            archive,
            // `None`, not `Some(db.last_applied())`: the archive has never
            // been stepped, so it has never had a chance to find nothing to
            // do, and its opening manifest GET is real work.
            archive_idle_at: None,
            archive_wait_until: None,
            archive_tail_at: 0,
            archive_unshipped: None,
            archive_last_error: None,
            archive_said_behind: None,
            archive_said_missing: false,
            archive_gapped: false,
            archive_stop: None,
            archive_remind_at: 0,
            archive_notice: None,
            outbound,
            opened_at: wall,
            next_intent_sweep: None,
            full_sweep_through: None,
        };
        // A node that opens shut sweeps nothing; its gate opening is its
        // open (`after_repl_step`).
        if was_writable {
            kernel.opened(wall);
        }
        Ok(kernel)
    }

    /// Records an open at `wall` (retry-safe-writes spec §4.4): `build`'s
    /// reading on a node that opens writable, or the reading where the write
    /// gate opens. The intent sweep is first due a full `INTENT_RETENTION`
    /// later, so a record committed before the open, however long before,
    /// still answers a client that re-sends to the node it has just regained.
    fn opened(&mut self, wall: WallTime) {
        self.opened_at = wall;
        self.next_intent_sweep = Some(self.opened_at + INTENT_RETENTION);
        // A full batch before the gate shut is a retention behind the next
        // sweep, which may find its last id recorded again since, older than
        // its bound by then.
        self.full_sweep_through = None;
    }

    /// The event loop (DESIGN §1 same-shape rule): identical code under
    /// `serve()` and under the sim; only the `RequestSource` impl differs.
    /// Returns `Ok(())` on source `Shutdown`; `Err` on a platform IO failure
    /// or a named `Refusal` (`Refusal::of`) — the jobs refusal at a write-gate
    /// opening, a witness or migration refusal, a cron enqueue refused by
    /// name, a wall clock that went backwards past `CLOCK_TOLERANCE`, or a
    /// hand-off's target too far behind its data. Thin wrapper over `step`:
    /// it owns the park, `step` owns the decision.
    ///
    /// After `Ok(())` the same kernel can `run` again against another
    /// source, and a job enqueued through its App in between is picked up
    /// when that `run` starts. After `Err` it has stopped and is never run
    /// again: restart, rebuild the app and build a new kernel (`Kernel::app`).
    pub fn run(&mut self, source: &mut dyn RequestSource) -> io::Result<()> {
        // A job enqueued through the App outside a step (between two runs, or
        // between `build` and the first) sits in the drain buffer, which only
        // the end of a step that did work feeds to the heap: a run with no
        // request and no due schedule would leave it Pending with no error.
        // Nothing drained here is in the heap already, since `build` discarded
        // the buffer after rebuilding the heap from the store, and every
        // working step drains it. Fed only while writable, as `step` feeds it.
        let enqueued = self.app.db_mut().drain_enqueued();
        if self.app.db().writes_allowed() {
            self.dispatcher.note_enqueued(enqueued);
        }
        // The role-aware schema gate (spec §2): single-node and primary
        // kernels migrate before serving anything; followers skip (their
        // migration arrives by shipping) and run it at promote instead.
        if self.app.db_mut().writes_allowed() {
            self.app.db_mut().migrate_schema()?;
        }
        loop {
            match self.step(source)? {
                Step::Worked => {}
                Step::Idle { deadline } => {
                    if let Wake::Shutdown = source.wait_until(deadline) {
                        // Clean shutdown (spec §2's other half): checkpoint
                        // so the next open finds a compacted store rather
                        // than replaying the WAL tail — skipped when
                        // poisoned, since checkpointing a poisoned engine
                        // would mask the poison.
                        if !self.app.db_mut().poisoned() {
                            self.app.db_mut().checkpoint()?;
                        }
                        return Ok(());
                    }
                }
            }
        }
    }

    /// One iteration of the loop: build the ready set, service exactly one
    /// ready source (the same-shape decision, DESIGN §1), and return `Worked`;
    /// or, when nothing is ready, return `Idle { deadline }` without parking.
    /// The replication kernel arm and the park tick land here in T8.
    ///
    /// A job enqueued through the App between steps
    /// (`app_mut_for_tests().transact_for_tests(…)`) reaches the due-heap only
    /// when the next `run` starts or at the end of the next step that does
    /// work. A step that finds nothing else ready goes `Idle` and leaves it
    /// out, deadline included, so a test that steps an idle kernel by hand
    /// never sees the job run until it calls `run`.
    pub fn step(&mut self, source: &mut dyn RequestSource) -> io::Result<Step> {
        if self.pending.is_none() {
            self.pending = source.poll();
        }
        let now = Now {
            mono: self.clock.now(),
            wall: self.hold.read(&*self.clock)?,
        };
        let mono = now.mono.as_nanos();
        // Non-destructive IO movement, the peer of `source.poll()` (DESIGN §1):
        // accept conns, drain readable messages, note timers — no `Db` access.
        if let Some(repl) = &mut self.repl {
            repl.pump_io(mono);
        }
        // A follower (or a draining primary, or a primary still verifying its
        // witnesses) serves reads and ships, but never runs jobs or cron:
        // those transactions would hit `TxError::NotPrimary`/`Verifying`
        // (DESIGN §5). The guard is the write gate, not the role — see
        // `was_writable`.
        let writable = self.app.db().writes_allowed();
        // Spec §4 invariant 3, level-triggered so every way a gate closes is
        // covered: a node that is not writable holds nothing in flight. The
        // jobs stay Pending in the store; their late completions are
        // discarded by rule. The drop takes the completion buffer too, which
        // can outlive the table's last flight (a drain stopped at
        // `MAX_BATCH`), so the outbound arm never runs behind a shut gate.
        if !writable {
            let (dropped, discarded) = self.dispatcher.drop_in_flight();
            self.stats.outbound_late += discarded;
            if !dropped.is_empty() {
                let outbound = self
                    .outbound
                    .as_ref()
                    .expect("calls in flight imply an Outbound");
                for token in dropped {
                    outbound.cancel(token);
                }
            }
        }
        // `poll` consumes (the archive arm's constraint), so completions are
        // drained into the dispatcher before the ready set is built — and
        // only while something is in flight, so a kernel with nothing in
        // flight calls no `Outbound` method (invariant 6).
        if self.dispatcher.in_flight_len() > 0 {
            let outbound = self
                .outbound
                .as_ref()
                .expect("calls in flight imply an Outbound");
            while let Some(completion) = outbound.poll() {
                self.dispatcher.push_completion(completion);
            }
        }
        let mut ready = Vec::with_capacity(8);
        if self.pending.is_some() {
            ready.push(Ready::Request);
        }
        if writable && self.dispatcher.has_due(now.wall) {
            ready.push(Ready::Job);
        }
        if writable && self.cron.has_due(now.wall) {
            ready.push(Ready::Cron);
        }
        if self
            .repl
            .as_ref()
            .is_some_and(|r| r.has_work(self.app.db(), mono))
        {
            ready.push(Ready::Repl);
        }
        // THE ARCHIVE ARM'S READY PREDICATE (archive spec §4; ruling 57),
        // `archive_due`. None of its clauses is optional — each rules out a
        // different way of getting this wrong, and three of the four were
        // reached for first and are WRONG:
        //
        // The store cannot be asked. `ObjectStore` is exactly `start` and
        // `poll`, and `poll` CONSUMES the completion ("the two are
        // deliberately indistinguishable", io.rs) — there is no
        // non-destructive readiness peek anywhere on it or on `Archive`.
        //
        // `archive.is_some()` alone spins the core. `step` would return
        // `Worked` every iteration, `Step::Idle` would never be reached, and
        // `wait_until` would never be called: 100% CPU on a caught-up
        // archive in production, and virtual time that never advances under
        // the sim. A `has_work`-shaped predicate is a CORRECTNESS
        // requirement here, exactly as it is for `Repl`.
        //
        // `!archive.idle()` parks a live archive forever. `idle` answers
        // true in FIVE states (see `Archive::idle`) and four of them still
        // have un-archived data behind the `true`; worse, `idle` is a
        // SNAPSHOT that only updates when you step, so "skip while idle"
        // is self-sealing — a write-gated archive "resumes by itself when
        // the gate opens" only if something keeps stepping it, and the step
        // is what the predicate is refusing.
        //
        // What works is `idle` PAIRED WITH THE WATERMARK IT WAS TAKEN AT.
        // `archive_idle_at` is `Some(L)` when the last step found nothing to
        // do against a `Db` whose `last_applied` was `L`, and comparing it
        // to a freshly read `last_applied` asks "has the world moved since
        // the archive last looked", which is never stale. That is sound
        // because every source of new archive work requires `last_applied`
        // to advance: the snapshot cadence (`cadence_due`) and
        // `open_snapshot` are both functions of it, the "waiting" arm clears
        // only when it reaches `layout_end`, and a new segment seals only
        // during a WAL append, which advances it in the same call.
        // `Wal::gc` only ever removes segments, which never creates work.
        //
        // `last_applied()` is a plain field read (engine.rs), which is what
        // makes it admissible here. `sealed_segments()` is a `Disk::list`
        // and must never appear in a per-iteration predicate (F2).
        //
        // `stopped()` is the ONE state that must be skipped outright: a
        // stopped archive answers `idle() == true` and `Ok(())` forever, so
        // without this clause the kernel drives a dead archive for the life
        // of the process and reports it as the healthy steady state.
        //
        // `verifying()` is re-read every iteration rather than remembered,
        // which is what makes the gate OPENING re-arm the arm with no step
        // in between (spec §4 rule 1).
        //
        // `archive_wait_until` is the SEPARATE question, and keeping it
        // separate is the point: a failed or pending operation leaves the
        // archive in a non-`Idle` state, so without a wait the arm would be
        // ready forever, and spin. The wait must not be ended by the DATA
        // watermark: an archive that hit one PUT error on an app that then
        // stopped committing would never ship again, silently, with a
        // backlog it could still see. So it ends by TIME, and the idle
        // branch below parks no later than that.
        //
        // The watermark alone is not enough either: records in the open
        // segment ship at the kernel's pace, so an archive that found
        // nothing to do is due again when the next tail span is.
        if self.archive_due(mono) {
            ready.push(Ready::Archive);
        }
        self.remind_of_stopped_archive(mono);
        // The Tail source only ever joins via data state, never a timer: a
        // tail becomes eligible the instant some commit moves
        // `next_event_id` past it, and the guard here skips the read
        // entirely when there are no tails at all, so a kernel that never
        // sees a subscribe does zero extra IO and existing pinned seeds
        // replay unchanged (kernel.rs's `loop_replays_identically_...`).
        if !self.tails.is_empty() {
            let next_event_id = self.app.db().next_event_id()?;
            if self.tails.iter().any(|t| t.next_id < next_event_id) {
                ready.push(Ready::Tail);
            }
        }
        // The seventh source (spec §4), appended last so every existing
        // source keeps its index: never ready for an app with nothing in
        // flight, so it moves no existing universe's draw.
        if self.dispatcher.outbound_ready(mono) {
            ready.push(Ready::Outbound);
        }
        // The eighth source (retry-safe-writes spec §4.4), appended last for
        // the outbound source's reason. It is first due a full
        // `INTENT_RETENTION` after an open, so a kernel life shorter than
        // that never sees it ready, and its universes draw as they did.
        // Kernel-run rather than an app job, because its bound needs the
        // open reading only the kernel holds.
        if writable && self.next_intent_sweep.is_some_and(|due| now.wall >= due) {
            ready.push(Ready::IntentSweep);
        }
        if ready.is_empty() {
            // Gate the job/cron/sweep deadlines on `writable` too: a node with
            // a due-but-gated job must not busy-spin on a deadline already in
            // the past — the park tick (below) is what wakes it to re-check.
            // Job, cron and sweep due times are wall times; each becomes a
            // monotonic deadline afresh every step (`Now::deadline`).
            let mut deadline = [
                writable
                    .then(|| self.dispatcher.next_deadline())
                    .flatten()
                    .map(|due| now.deadline(due)),
                writable
                    .then(|| self.cron.next_deadline())
                    .flatten()
                    .map(|due| now.deadline(due)),
                writable
                    .then_some(self.next_intent_sweep)
                    .flatten()
                    .map(|due| now.deadline(due)),
                self.repl
                    .as_ref()
                    .and_then(|r| r.next_deadline(mono))
                    .map(Instant::from_nanos),
                self.dispatcher
                    .next_outbound_deadline()
                    .map(Instant::from_nanos),
                self.archive_deadline(mono).map(Instant::from_nanos),
            ]
            .into_iter()
            .flatten()
            .min();
            // The outbound park (plan amendment A2): replies arrive from
            // outside the kernel, so while anything is in flight it parks no
            // longer than the next completion the impl can name — or than the
            // replication tick (DESIGN.md:326-328) when it cannot.
            if self.dispatcher.in_flight_len() > 0 {
                let outbound = self
                    .outbound
                    .as_ref()
                    .expect("calls in flight imply an Outbound");
                let wake = match outbound.next_wake() {
                    OutboundWake::At(at) => Some(at),
                    OutboundWake::Never => None,
                    OutboundWake::Unknown => Some(Instant::from_nanos(mono + REPL_TICK_NANOS)),
                };
                if let Some(w) = wake {
                    deadline = Some(deadline.map_or(w, |d| d.min(w)));
                }
            }
            // The replication park tick (spec §3's accepted wart): a
            // repl-configured node never parks past one tick, so in-flight sim
            // messages and prod TCP are both polled within `REPL_TICK_NANOS`.
            if self.repl.is_some() {
                let tick = Instant::from_nanos(mono + REPL_TICK_NANOS);
                deadline = Some(deadline.map_or(tick, |d| d.min(tick)));
            }
            // Negative space (hard rule 4). A wake at or before `now` parks
            // for nothing: `SimSource::wait_until` returns without moving
            // virtual time and `ProdSource`'s returns at once, so `run` would
            // spin here forever. Whatever names a passed deadline must
            // already have been in the ready set above.
            assert!(
                deadline.is_none_or(|d| d.as_nanos() > mono),
                "kernel invariant: Kernel::step went Idle with a wake at {deadline:?}, not after \
                 now ({mono}; wall {:?}), so Kernel::run would spin without advancing time. The \
                 component that named it holds a deadline at or before now: job {:?} (writable \
                 {writable}; a wall time), cron {:?} (a wall time), intent sweep {:?} (a wall \
                 time), repl {:?}, outbound timeout \
                 {:?}, archive {:?}, outbound wake {:?} with {} in flight. Fix the pair that disagrees so a \
                 component is ready whenever its own deadline has passed, or names only the \
                 future: job \
                 Dispatcher::has_due/next_deadline (kernel/dispatch.rs), cron \
                 CronScheduler::has_due/next_deadline (kernel/cron.rs), intent sweep \
                 Kernel::step's Ready::IntentSweep push and next_intent_sweep (kernel/mod.rs), \
                 repl Repl::has_work/next_deadline \
                 (repl/mod.rs), outbound timeout Dispatcher::outbound_ready/\
                 next_outbound_deadline (kernel/dispatch.rs), archive \
                 Kernel::archive_due/archive_deadline (kernel/mod.rs), outbound wake the Outbound \
                 impl's poll/next_wake",
                now.wall,
                self.dispatcher.next_deadline(),
                self.cron.next_deadline(),
                self.next_intent_sweep,
                self.repl.as_ref().and_then(|r| r.next_deadline(mono)),
                self.dispatcher.next_outbound_deadline(),
                self.archive_deadline(mono),
                (self.dispatcher.in_flight_len() > 0)
                    .then(|| self.outbound.as_ref().map(|o| o.next_wake())),
                self.dispatcher.in_flight_len(),
            );
            return Ok(Step::Idle { deadline });
        }
        // The same-shape decision site (DESIGN §1): one entropy draw
        // picks among ready sources, only when contended — an idle
        // iteration (exactly one ready source) must not consume entropy.
        let choice = if ready.len() == 1 {
            ready[0]
        } else {
            ready[(self.app.entropy().next_u64() % ready.len() as u64) as usize]
        };
        match choice {
            Ready::Request => {
                // Drain into ONE group, commit once, then reply (spec §1).
                //
                // Bounded by requests POLLED, not by records staged: a
                // handler that returns `Err` or writes nothing stages no
                // record, so a record-bounded loop would keep draining while
                // `poll()` returns `Some` — holding one `Request` (up to the
                // 1 MiB body cap) and one `Reply` per item. Counting
                // requests bounds both. Do not "simplify" this to a
                // staged-record check; that restores the unbounded case.
                // Every request in this batch is handed the BATCH's `now`,
                // not its own arrival time, so sessions minted in one batch
                // share an `expires_at` and lazy expiry is evaluated at one
                // instant for all of them. Harmless at the TTL scale this
                // runs at (seconds to days), but it is a real change from
                // one-clock-read-per-request and is deliberate, not an
                // oversight.
                // A snapshot failure here is ONE request's 500, not the
                // kernel's death (T6 review I-3). Before this task the same
                // failure reached `handle_or_subscribe`, which absorbed it
                // into the named 500 and let the poison check below decide
                // whether to stop — a non-poisoning `Store::snapshot` error
                // was survivable and the node kept serving. A bare `?` here
                // would kill the node before `self.pending` is even taken,
                // leaving that request unanswered and escaping `run` with a
                // raw `io::Error` that names neither contract nor fix.
                let (mut group, staged) = match self.app.begin_group(now.wall) {
                    Ok(pair) => pair,
                    Err(e) => {
                        let (_, reply) = self.pending.take().expect("checked above");
                        reply.send(io_failure_response(&e));
                        self.stats.requests += 1;
                        return Ok(Step::Worked);
                    }
                };
                // Nothing commits between here and `group.commit`, so record k
                // of this group takes `first + k`.
                let first = group.first_seq();
                let mut handled = Vec::with_capacity(4);
                let mut replies = Vec::with_capacity(4);
                // What each request SAW and whether it wrote: `(records the
                // group already held, staged)`. NOT the request's position —
                // `CommitFailure::applied` counts RECORDS and the two are
                // not 1:1, since a read-only request or one whose handler
                // returned `Err` stages none.
                //
                // A read's `records_before` is load-bearing, not bookkeeping:
                // `Group::stage` points every `tx` at the group overlay, so a
                // read running after a sibling's write returns that sibling's
                // UNCOMMITTED effects and is invalidated with it (T6 review
                // C-1). Only a request that ran ahead of every staged record
                // saw purely committed state.
                let mut saw = Vec::with_capacity(4);
                let mut next = Some(self.pending.take().expect("checked above"));
                while let Some((request, reply)) = next.take() {
                    let before = group.len();
                    let outcome = staged.stage_or_subscribe(&mut group, request, now.wall);
                    // A subscribe ENDS the batch. Its cursor is resolved
                    // after the commit (`validate_subscribe` needs `&Db`,
                    // which the open group holds), so any sibling staged
                    // BEHIND it would have its events committed before that
                    // resolution — and the tail would start past them,
                    // silently missing events it must receive. That is a
                    // gap, exactly what realtime's membership oracle
                    // forbids. Ending the batch here reproduces the
                    // unbatched order the cursor's meaning assumes: whatever
                    // committed before this request is behind the cursor,
                    // whatever comes after is delivered.
                    let ends_batch = matches!(outcome, Handled::Subscribe(_));
                    handled.push(outcome);
                    assert!(
                        group.len() <= before + 1,
                        "a request staged more than one record: the kernel names a request's \
                         record by its position in the group, which needs one record per request"
                    );
                    saw.push((before, group.len() > before));
                    replies.push(reply);
                    if !ends_batch && handled.len() < MAX_BATCH {
                        next = source.poll();
                    }
                }
                let drained = handled.len();
                // Nothing has been acked yet — the replies are still held.
                // `commit` is the only point after which any of them may be
                // sent, which is ack-after-durable stated structurally.
                // `applied` inside is COUNTED by the engine, never re-derived
                // from `last_applied()` before-vs-after.
                let records = group.len();
                let failure = group.commit().err();
                // `applied` is every record on success and after a checkpoint
                // failure, and the prefix a partial apply kept.
                let applied = failure.as_ref().map_or(records, |f| f.applied);
                if applied > 0 {
                    assert_eq!(
                        self.app.db().last_applied(),
                        Some(first + applied as u64 - 1),
                        "the records a commit applied are not first_seq..first_seq + applied: \
                         `Respond::committed` would name the wrong record"
                    );
                }
                for ((outcome, mut reply), (before, staged)) in
                    handled.into_iter().zip(replies).zip(saw)
                {
                    // A request keeps its response unless a record it saw —
                    // or its own — is the one left uncertain: the
                    // `CommitFailure::invalidates` rule `Db::transact` and
                    // `App::handle_or_subscribe` apply to their batch of one,
                    // so no path answers a request differently. The 500 means
                    // "unknown", never "rejected": per spec §4 the record may
                    // still be durable and apply on restart. What this arm
                    // does NOT share is `Db::transact`'s other half, "only
                    // swallow a failure something else reports": a checkpoint
                    // failure that keeps every answer and poisons nothing (the
                    // horizon breadcrumb's sync) is reported by no one until
                    // the next job or cron commit stops the kernel, at most a
                    // day on a node that serves only requests. Stopping here
                    // moved pinned realtime universes and coverage floors
                    // (0.3.0 final review, M1), so it waits for its PLAN v1.x
                    // row's trigger.
                    if let Some(failure) = &failure
                        && failure.invalidates(before, staged)
                    {
                        reply.send(io_failure_response(&failure.error));
                        continue;
                    }
                    if staged {
                        reply.committed(first + before as u64);
                    }
                    match outcome {
                        Handled::Response(response) => reply.send(response),
                        Handled::Subscribe(sub) => match validate_subscribe(self.app.db(), &sub) {
                            Ok(next_id) => {
                                let sink = reply.stream(Response::sse_headers());
                                self.tails.push(Tail { sub, sink, next_id });
                            }
                            Err(response) => reply.send(response),
                        },
                    }
                }
                self.stats.requests += drained as u64;
                // Spec 2026-07-05 (request-arm ruling): a request-path Io
                // is absorbed into a 500 for the client, but a poisoned
                // engine serves no one — stop; restart-and-recover is the
                // only exit from poison. Non-poisoning faults continue.
                if self.app.db_mut().poisoned() {
                    // Check the store cause FIRST: a latched store can also
                    // poison the engine (its apply fails too), and the store
                    // latch is the root cause — reporting apply-poison there
                    // would tell the operator durability is unknowable when
                    // the WAL is in fact intact.
                    let store = self.app.db_mut().store_failed();
                    // The parenthetical MUST keep redb's own remedy prose
                    // ("close and re-open the database") verbatim: that is the
                    // needle `checks::classify` matches to call a latch fault
                    // fallout rather than an unexplained bug (checks.rs:72),
                    // and spec §8 makes touching that matcher a non-goal. A
                    // paraphrase here reads fine and silently fails every sim
                    // universe whose injected fault latches the store.
                    return Err(io::Error::other(if store {
                        "kernel stopped: the store handle is dead after a disk IO failure \
                         (redb refuses every further operation until you close and re-open \
                         the database) — durable state is intact and the WAL is \
                         authoritative; restart the process to recover"
                    } else {
                        "kernel stopped: the engine is poisoned (a request-path IO failure \
                         made durability unknowable) — the request received its 500; \
                         restart the process to recover from the WAL"
                    }));
                }
            }
            Ready::Job => {
                // Drain into ONE group, commit once (spec §1) — the same
                // shape as the request arm, adapted for the one thing that
                // differs: `run_due_into` is fallible PER ITEM (a platform
                // read fault mid-handler, which `ReadFaults` in
                // tests/kernel.rs drives under the fault matrix), where the
                // request arm's `stage_or_subscribe` never returns a bare
                // `Result`. A `?` straight through this loop would return
                // from `step` with `group` still alive and non-empty —
                // `Group::Drop` panics on exactly that, and the panic names
                // none of `checks::classify`'s needles, so every injected
                // fault in a multi-job batch would report as a real bug
                // (group-commit T7, C-1). Fixed by commit-then-bubble: drain
                // in an inner closure, commit UNCONDITIONALLY once it
                // returns — whether or not it errored — and combine the two
                // results, the commit's own failure winning (it is the one
                // that says whether anything reached the store). The Cron
                // arm below has the identical shape for the identical
                // reason.
                //
                // Bounded by JOBS RUN, not by records staged: a job
                // contributes at most one record but calls `stage` up to
                // THREE times (its own attempt; then, on an App rejection,
                // the failure record, which carries an `on_dead` hook's
                // writes when the job goes Dead; then, when that hook fails,
                // the Dead mark alone — see `Dispatcher::run_due_into`'s
                // doc). Every stage but a job's last nets zero records, so
                // counting jobs run still bounds records at MAX_BATCH (each
                // job nets ≤ 1 record), the same guarantee the request arm's
                // poll-count bound gives by a different argument — this is
                // NOT a repeat of that reasoning and is written down so the
                // next reader does not assume it is.
                let mut group = self.app.begin_job_group(now.wall)?;
                let mut drained = 0usize;
                let drain = (|| -> io::Result<()> {
                    while self.dispatcher.has_due(now.wall) && drained < MAX_BATCH {
                        let outbound = self.dispatcher.next_due_is_outbound();
                        match self.dispatcher.run_due_into(&mut group, now)? {
                            // Stats increment as jobs are STAGED, before the
                            // batch commits (accepted, T7 pre-flight §3): if
                            // the commit below then fails, these counters
                            // claim N done against 0 (or an uncertain number)
                            // durable — and the DUE-HEAP is left stale the
                            // same way, and it is the more consequential of
                            // the two: a job this loop's
                            // `run_due_into` removed as Done never comes
                            // back, and a `Retried` job's speculative NEW
                            // `due_at` stays in the heap too. Both are safe
                            // only because this arm returns `Err` on ANY
                            // commit failure below (deliberately NOT the
                            // wrapper's finer `invalidates` policy — see the
                            // comment on that `match` for why), so the
                            // kernel stops right after, and a restart rebuilds
                            // the heap from the store (the only truth) at
                            // `Kernel::build`. `KernelStats`/`Kernel::stats()`
                            // and `Kernel::step()` are both `pub`, so nothing
                            // in the type system stops an external caller
                            // from reading these counters after a `step()`
                            // error (unlike, say, a private field) — so this
                            // is not "nothing reads it", it is "nothing reads
                            // it before a restart resets it", which is what
                            // stopping the kernel guarantees.
                            JobOutcome::Done { .. } => self.stats.jobs_done += 1,
                            // An outbound job's failure here is its `call`'s:
                            // `Err`, a panic, a refused read or a refused call.
                            JobOutcome::Retried { .. } => {
                                self.stats.jobs_retried += 1;
                                self.stats.outbound_failed += u64::from(outbound);
                            }
                            JobOutcome::Dead { .. } => {
                                self.stats.jobs_dead += 1;
                                self.stats.outbound_failed += u64::from(outbound);
                            }
                            // Counted when `start_calls` issues it, after the
                            // commit; its outcome comes from the outbound arm.
                            JobOutcome::Calling { .. } => {}
                        }
                        drained += 1;
                    }
                    Ok(())
                })();
                match (drain, group.commit()) {
                    // R6 (invariant 5): a call starts only after the group
                    // whose overlay its `call` read has committed.
                    (Ok(()), Ok(())) => self.start_calls(),
                    // Deliberately does NOT apply
                    // `CommitFailure::invalidates` the way `Db::transact` and
                    // the one-job/one-schedule wrappers now do (dispatch.rs's
                    // `run_due`, cron.rs's `tick`). ANY commit failure here
                    // stops the kernel outright — consistent with M2
                    // sub-project 0a's "stop on the latch" ruling, and it
                    // strictly reduces the window the wrappers' finer answer
                    // exists to narrow (a checkpoint-arm failure here would
                    // otherwise leave `self.stats`/the due-heap stale, per
                    // the comment above, until the very next commit failed
                    // anyway). Reviewed and accepted, not an oversight; the
                    // Cron arm below answers the identical way for the
                    // identical reason. Every failure abandons the batch's
                    // starts, so none is issued for a group that did not
                    // commit (R6): its jobs go back to the outbound set.
                    // `(Err, Ok)` abandons the starts of a group that DID
                    // commit, which is conservative: the kernel stops here,
                    // and those Pending jobs are called after the restart
                    // with the same key.
                    (Ok(()), Err(failure)) => {
                        self.dispatcher.abandon_starts();
                        return Err(failure.error);
                    }
                    (Err(e), Ok(())) => {
                        self.dispatcher.abandon_starts();
                        return Err(e);
                    }
                    (Err(_), Err(failure)) => {
                        self.dispatcher.abandon_starts();
                        return Err(failure.error);
                    }
                }
            }
            Ready::Cron => {
                // Identical shape to the Job arm above, for the identical
                // reason (`CronScheduler::tick_into`'s `io::Result` is the
                // same fallible-per-item hazard C-1 names). Ruled (the maintainer,
                // 2026-08-12): drain it for uniformity, not throughput — the
                // EXPECTED WIN HERE IS ZERO. `tick_into` services one entry
                // per call and pushes its `next_due` past `now`, so the max
                // cron batch is `entries.len()`, ~2 in practice (the app's
                // own schedule plus the platform's built-in daily session
                // sweep), and the two phases drift apart at nanosecond
                // resolution and essentially never co-occur. Leaving one arm
                // on `db.transact` while the other two stage is the
                // asymmetry someone "cleans up" later not knowing it was
                // deliberate — do not measure this arm and report a
                // disappointing number as a regression.
                let mut group = self.app.begin_job_group(now.wall)?;
                let mut drained = 0usize;
                let drain = (|| -> io::Result<()> {
                    while self.cron.has_due(now.wall) && drained < MAX_BATCH {
                        let (_, catchup) = self.cron.tick_into(&mut group, now.wall)?;
                        self.stats.cron_ticks += 1;
                        if catchup {
                            self.stats.cron_catchups += 1;
                        }
                        drained += 1;
                    }
                    Ok(())
                })();
                match (drain, group.commit()) {
                    (Ok(()), Ok(())) => {}
                    // Same deliberate divergence from
                    // `CommitFailure::invalidates` as the Job arm above, for
                    // the identical reason — see that arm's comment. ANY
                    // commit failure here stops the kernel.
                    (Ok(()), Err(failure)) => return Err(failure.error),
                    (Err(e), Ok(())) => return Err(e),
                    (Err(_), Err(failure)) => return Err(failure.error),
                }
            }
            Ready::Repl => {
                let repl = self.repl.as_mut().expect("Repl arm only pushed when Some");
                // An error bubbles like the job arm's, stopping the kernel
                // either way — but the two kinds name different fixes
                // (`kernel_stop_line`, serve.rs): a platform IO failure MAY
                // clear on a restart, while a `Refusal` (an unmarked
                // `Msg::Refuse`, a mismatched shape, a listen-less hand-off
                // target) does not, and its own text says what does (DESIGN
                // §5).
                repl.step(self.app.db_mut(), &*self.clock)?;
                if repl.db_needs_reseed() {
                    // `run_seed` consumes and returns the `Db` (it cannot
                    // replace one it only borrows); the swap is adjacent so
                    // `db()`/`db_mut()` never observe the empty slot.
                    let db = self.app.take_db();
                    let db = repl.run_seed(db, &*self.clock)?;
                    self.app.put_db(db);
                }
                self.after_repl_step()?;
            }
            Ready::Tail => {
                let next_event_id = self.app.db().next_event_id()?;
                let n = self.tails.len();
                let idx = (0..n)
                    .map(|i| (self.tail_cursor + i) % n)
                    .find(|&i| self.tails[i].next_id < next_event_id)
                    .expect("Ready::Tail only pushed when some tail is behind");
                let survives = tail::deliver_unit(&mut self.tails[idx], self.app.db())?;
                self.tail_cursor = (idx + 1) % n;
                if !survives {
                    self.tails.swap_remove(idx);
                }
            }
            Ready::Archive => {
                let (archive, store) = self
                    .archive
                    .as_mut()
                    .expect("Archive arm only pushed when Some");
                // Negative space (hard rule 4). `Archive::step` returns
                // EARLY and idle in both of these states, so a step taken in
                // either would record a "nothing to do" watermark against a
                // `Db` that has work behind the gate — after which
                // `archive_idle_at` never differs again and the gate
                // opening is never observed. Measured: removing the
                // `verifying()` clause from the ready predicate makes a
                // resolved verification a PERMANENT archive outage, and the
                // symptom appears nowhere near the cause.
                assert!(
                    !archive.stopped() && !self.app.db().verifying(),
                    "Archive arm reached with a stopped ({}) or write-gated ({}) archive — \
                     the ready predicate must exclude both, because `Archive::step` returns \
                     early and idle in each and would poison the arm's re-arm watermark",
                    archive.stopped(),
                    self.app.db().verifying()
                );
                // ONE `step` per iteration, never a loop to completion.
                // `Archive::step`'s own `read_budget_bytes` exists precisely
                // so no single call reads a whole 64 MiB segment, and that
                // bound is worth nothing if the arm drains the archive here.
                let last = self.app.db().last_applied();
                if mono >= self.archive_tail_at && archive.archived_through() != last {
                    archive.catch_up();
                }
                let could_catch_up = archive.may_catch_up();
                let was_in_flight = archive.op_in_flight();
                let superseded = archive.superseded_generation();
                let outcome = archive.step(self.app.db(), &**store);
                let (idle, gapped, stopped) = (archive.idle(), archive.gapped(), archive.stopped());
                self.stats.archive_steps += 1;
                // The pieces of predicate state, written apart because they
                // answer different questions (see their docs). All taken
                // AFTER the step, against the `Db` it actually saw.
                self.archive_idle_at = idle.then_some(last);
                // `idle`: it could do nothing with the permission just now,
                // so asking again at once would spin.
                if could_catch_up && (idle || !archive.may_catch_up()) {
                    self.archive_tail_at = mono.saturating_add(ARCHIVE_TAIL_NANOS);
                }
                // A roll has landed. The next manifest deletes what it
                // replaced, unless another machine's lands before that.
                if archive.superseded_generation() > superseded {
                    self.archive_tail_at = mono.saturating_add(ARCHIVE_TAIL_NANOS);
                }
                // One operation per step, so one in flight on both sides is
                // the same one, and the poll between them found it running.
                self.archive_wait_until = if outcome.is_err() && !archive.gave_up_an_object() {
                    Some(mono.saturating_add(ARCHIVE_RETRY_NANOS))
                } else if was_in_flight && archive.op_in_flight() {
                    Some(mono.saturating_add(ARCHIVE_POLL_NANOS))
                } else {
                    None
                };
                // Spec §7's last row and §8's first invariant: an archive
                // failure is NOT a database failure. A `?` here would kill a
                // serving node over a transient PUT, which is precisely the
                // power spec §5 says a derived artifact must not have over
                // the thing it derives from. So the arm absorbs every error
                // — and the archive itself retries the same key with the
                // same bytes, so absorbing loses nothing.
                //
                // The two conditions spec §7 says DO produce an operator
                // notice — a gap, and a permanent ownership refusal — are
                // raised on the false->true EDGE of `gapped()`/`stopped()`,
                // which is exact: both flags are set by the very step that
                // returns the notice as its `Err`. Edge-triggering is what
                // makes it "one notice" in the two cases that matter: the
                // gap churn described in `yield_or_bound` (measured at 750
                // notices over 3,000 steps) collapses to one, and a
                // within-bound retry storm produces none at all, which is
                // what §7's first row asks for. What a store that stays
                // broken does produce is the `behind` line below, and a
                // stopped archive is reported again by the clock
                // (`remind_of_stopped_archive`), never by a step.
                let through = archive.archived_through();
                if let Err(e) = &outcome {
                    self.archive_last_error = Some(e.to_string());
                }
                if stopped
                    && self.archive_stop.is_none()
                    && let Err(e) = &outcome
                {
                    self.on_archive_stop(mono, e.to_string())?;
                } else if let Err(e) = outcome
                    && gapped
                    && !self.archive_gapped
                {
                    // Written from inside the loop for the reason
                    // `Repl::emit_witness_notice` gives for the same choice:
                    // it is produced mid-run and no driver polls the kernel
                    // while it is looping, so an operator would otherwise
                    // have nothing to read. The string is also left on
                    // `archive_notice` for a driver that would rather route
                    // it.
                    eprintln!("charpente archive: {e}");
                    self.archive_notice = Some(e.to_string());
                } else if !stopped {
                    self.note_archive_lag(mono, last, through);
                }
                self.archive_gapped = gapped;
            }
            Ready::Outbound => {
                assert!(
                    writable,
                    "kernel invariant: the outbound arm ran on a node that is not writable — the \
                     top of step drops the in-flight table whenever the gate is shut (spec §4 \
                     invariant 3)"
                );
                // One group, commit once, commit-then-bubble: the job arm's
                // shape, for the job arm's reason (C-1).
                let mut group = self.app.begin_job_group(now.wall)?;
                let mut drained = 0usize;
                let late_at_start = self.stats.outbound_late;
                let mut cancels = Vec::new();
                let drain = (|| -> io::Result<()> {
                    while drained < MAX_BATCH {
                        let outcome =
                            if let Some((token, result)) = self.dispatcher.pop_completion() {
                                match self
                                    .dispatcher
                                    .settle_into(&mut group, now.wall, token, result)?
                                {
                                    Some(outcome) => outcome,
                                    None => {
                                        self.stats.outbound_late += 1;
                                        continue;
                                    }
                                }
                            } else if let Some((token, outcome)) =
                                self.dispatcher.expire_into(&mut group, now)?
                            {
                                cancels.push(token);
                                self.stats.outbound_timed_out += 1;
                                outcome
                            } else {
                                break;
                            };
                        // Counted as staged, like the job arm's: a failed
                        // commit below stops the kernel before anything
                        // reads them.
                        match outcome {
                            JobOutcome::Done { .. } => {
                                self.stats.outbound_settled += 1;
                                self.stats.jobs_done += 1;
                            }
                            JobOutcome::Retried { .. } => {
                                self.stats.outbound_failed += 1;
                                self.stats.jobs_retried += 1;
                            }
                            JobOutcome::Dead { .. } => {
                                self.stats.outbound_failed += 1;
                                self.stats.jobs_dead += 1;
                            }
                            JobOutcome::Calling { .. } => {
                                unreachable!("the outbound arm settles; it never decides a call")
                            }
                        }
                        drained += 1;
                    }
                    Ok(())
                })();
                let commit = group.commit();
                // A cancel is not an effect: it only tells the edge to stop
                // waiting, so it is issued whatever the commit did.
                if !cancels.is_empty() {
                    let outbound = self
                        .outbound
                        .as_ref()
                        .expect("in flight implies an Outbound");
                    for token in cancels {
                        outbound.cancel(token);
                    }
                }
                match (drain, commit) {
                    (Ok(()), Ok(())) => {}
                    (Ok(()), Err(failure)) => return Err(failure.error),
                    (Err(e), Ok(())) => return Err(e),
                    (Err(_), Err(failure)) => return Err(failure.error),
                }
                // Negative space (hard rule 4). The arm ran because
                // `outbound_ready` said a completion or a passed deadline was
                // waiting. A drain that takes neither returns `Worked` and
                // leaves the arm exactly as ready, so `run` would never park.
                assert!(
                    drained > 0 || self.stats.outbound_late > late_at_start,
                    "kernel invariant: the outbound arm was ready but serviced nothing (no \
                     completion settled or discarded late, no call expired), so Kernel::step \
                     would return Worked forever and Kernel::run would never park. After the \
                     drain: ready {}, {} in flight, earliest timeout {:?}, now {mono}. Fix \
                     Dispatcher::outbound_ready (kernel/dispatch.rs) and the arm's drain \
                     (pop_completion, expire_into) so whatever makes the arm ready is what the \
                     drain takes",
                    self.dispatcher.outbound_ready(mono),
                    self.dispatcher.in_flight_len(),
                    self.dispatcher.next_outbound_deadline(),
                );
            }
            Ready::IntentSweep => {
                // Negative space (hard rule 4): the sweep deletes nothing
                // until the node has been open a full retention, so its bound
                // is never before the open, and a record committed before the
                // open lives a full retention past it (spec §4.4).
                assert!(
                    writable && now.wall >= self.opened_at + INTENT_RETENTION,
                    "kernel invariant: the intent sweep ran at {} on a node that opened at {} \
                     (writable {writable}), before it had been open for INTENT_RETENTION \
                     ({INTENT_RETENTION:?}) — it would delete a record a client that has just \
                     regained this node can still re-send. Kernel::opened schedules the first \
                     sweep a full retention after each open, and Kernel::step pushes \
                     Ready::IntentSweep only while writable",
                    now.wall,
                    self.opened_at,
                );
                let before = now.wall.saturating_sub(INTENT_RETENTION);
                // One group, commit once, commit-then-bubble: the cron arm's
                // shape, for its reason (C-1).
                let mut group = self.app.begin_job_group(now.wall)?;
                let access = group.intent_access();
                let sweep = group
                    .stage(|tx| -> io::Result<_> {
                        let older =
                            tx.intents_committed_before(before, INTENT_SWEEP_BATCH, &access)?;
                        for &(id, _) in &older {
                            tx.delete_intent(id, &access);
                        }
                        // Read after the deletes, which this transaction's
                        // overlay hides: the oldest record left.
                        let earliest = if older.len() < INTENT_SWEEP_BATCH {
                            tx.earliest_intent_committed_at(&access)?
                        } else {
                            None
                        };
                        Ok((older, earliest))
                    })
                    .map_err(flatten);
                let records = |n: usize| if n == 1 { "record" } else { "records" };
                match (sweep, group.commit()) {
                    (Ok((older, earliest)), Ok(())) => {
                        // Negative space (hard rule 4): the sweep before this
                        // one was a full batch, committed, and due again at
                        // once. Its deletes landed only if none of its records
                        // is still older than the bound: one found again means
                        // this sweep re-deletes the same batch at this instant,
                        // forever.
                        if let Some(through) = self.full_sweep_through.take() {
                            assert!(
                                !older.contains(&through),
                                "kernel invariant: an intent sweep at {} found record {} \
                                 (committed at {}) older than its bound {before} again, though the full batch the sweep \
                                 before it committed had deleted it — those deletes did not \
                                 land, so the sweep would run again at this instant forever. \
                                 Fix how a delete of `charpente.intents` applies (Writer::delete, \
                                 which removes the row and its committed_at index entry) or how \
                                 Tx::intents_committed_before reads the index",
                                now.wall,
                                through.0.raw(),
                                through.1,
                            );
                        }
                        let swept = older.len();
                        if swept == INTENT_SWEEP_BATCH {
                            // A full batch may have left older records
                            // behind, so the sweep is due again at once.
                            self.full_sweep_through = older.last().copied();
                            self.next_intent_sweep = Some(now.wall);
                        } else {
                            let next = match earliest {
                                // Any record committed from here on has a
                                // `committed_at` of at least now, so none can
                                // age out sooner than a retention from now.
                                None => now.wall + INTENT_RETENTION,
                                // Due when the oldest record left ages out:
                                // the bound is strict, so that is the
                                // nanosecond after its retention ends. But no
                                // sooner than an interval from now, so deletes
                                // stay batched.
                                Some(earliest) => {
                                    // Negative space (hard rule 4): a sweep
                                    // short of a full batch deleted every
                                    // record older than its bound, so none it
                                    // left is older. With the open assertion
                                    // above, that puts `earliest` at or after
                                    // the open, so the open needs no term of
                                    // its own here.
                                    assert!(
                                        earliest >= before,
                                        "kernel invariant: an intent sweep at {} found {swept} \
                                         {} older than its bound {before}, fewer than a full \
                                         batch ({INTENT_SWEEP_BATCH}), and deleted them, yet the \
                                         oldest record it left was committed at {earliest}, \
                                         before that bound — either \
                                         Tx::intents_committed_before and \
                                         Tx::earliest_intent_committed_at disagree on which \
                                         records the transaction holds, or the arm's delete loop \
                                         missed an id the read returned",
                                        now.wall,
                                        records(swept),
                                    );
                                    // A record a node commits has its step's
                                    // wall time, so no node commits one this
                                    // close to the end of time.
                                    let ages_out = earliest
                                        .as_nanos()
                                        .checked_add(INTENT_RETENTION.as_nanos() as u64 + 1)
                                        .ok_or_else(|| {
                                            io::Error::new(
                                                io::ErrorKind::InvalidData,
                                                Refusal(format!(
                                                    "refusing to schedule the intent sweep: \
                                                     `charpente.intents` holds a record \
                                                     committed at {earliest} ({} ns), which no \
                                                     node's clock reads, so its retention ends \
                                                     past the last time this node can count \
                                                     to. The request path stamps a record with \
                                                     its step's wall time, so this one was \
                                                     written some other way, or the store is \
                                                     corrupt: restore this node from a replica \
                                                     or backup",
                                                    earliest.as_nanos()
                                                )),
                                            )
                                        })?;
                                    WallTime::from_nanos(ages_out)
                                        .max(now.wall + INTENT_SWEEP_INTERVAL)
                                }
                            };
                            // Negative space (hard rule 4): a sweep that
                            // leaves nothing older behind must not be due
                            // again at this instant, or it would run again,
                            // delete nothing, and Kernel::step would return
                            // Worked forever without time passing.
                            assert!(
                                next > now.wall,
                                "kernel invariant: an intent sweep at {} found {swept} {} \
                                 older than its bound, fewer than a full batch \
                                 ({INTENT_SWEEP_BATCH}), and set the next one due at {next}, \
                                 not after now — it would run again at once and find nothing \
                                 to delete, forever. The oldest record left ages out the \
                                 nanosecond after its committed_at + INTENT_RETENTION, since the \
                                 bound is strict, and the next sweep is at least \
                                 INTENT_SWEEP_INTERVAL away",
                                now.wall,
                                records(swept),
                            );
                            self.next_intent_sweep = Some(next);
                        }
                    }
                    // Any commit failure stops the kernel, as the cron arm's
                    // does, for the same reason.
                    (Ok(_), Err(failure)) => return Err(failure.error),
                    (Err(e), Ok(())) => return Err(e),
                    (Err(_), Err(failure)) => return Err(failure.error),
                }
            }
        }
        // Any serviced source may have enqueued (handlers can enqueue too), so
        // this runs after every branch above. A follower's shipped applies also
        // fill the buffer, but a follower never runs jobs — drain it either way
        // to keep it bounded and feed the heap only while writable (becoming
        // writable rebuilds the heap from the store in `after_repl_step`).
        let enqueued = self.app.db_mut().drain_enqueued();
        if writable {
            self.dispatcher.note_enqueued(enqueued);
        }
        Ok(Step::Worked)
    }

    /// After a `Repl::step`, catch this node BECOMING WRITABLE — a promote, a
    /// switchover hand-off, or the witness boot gate resolving — refuse by
    /// name while a Pending job of a mounted type carries a foreign shape
    /// (`Kernel::build` checks that only on a writable node) or while this
    /// node's wall clock is more than `CLOCK_TOLERANCE` behind the latest time
    /// its data directory recorded, and otherwise run the four pieces of
    /// startup a non-writable node had to skip:
    ///
    /// - the schema gate (`Kernel::run` guards it on `writes_allowed()` and
    ///   never retries it),
    /// - `cron.upsert` (`Kernel::build` guards it the same way, and a first
    ///   `Ready::Cron` without it panics on the missing row),
    /// - the due-heap rebuild from the replicated store — the store's Pending
    ///   rows are the only truth, and `rebuild` only enqueues Pending ones, so
    ///   a job the old primary already marked Done is never resurrected,
    /// - the open the intent sweep's retention counts from (`Kernel::opened`).
    ///
    /// Keyed on the write gate, not the role: a witness-gated node's role is
    /// `Primary` from open, so the role edge this used to watch never fires
    /// for it and all four would be skipped forever — silently, in the
    /// migration's case. `do_promote` also runs the schema gate itself before
    /// acking the control verb; running it a second time here is a no-op walk
    /// over an already-current schema, and keeping both means neither call
    /// site has to know about the other.
    fn after_repl_step(&mut self) -> io::Result<()> {
        let writable = self.app.db().writes_allowed();
        if writable && !self.was_writable {
            // Every way the write gate opens passes here: a witness gate
            // opening, a promote (already refused in `do_promote`, so this
            // never fires for one), and a switchover's target after
            // `accept_handoff`. The hand-off itself is never refused over job
            // shapes: HandedOff is the primary's point of no return (DESIGN
            // §5), so refusing there would strand the pair write-stopped. The
            // switchover completes, and this node stops here by name instead
            // (payload-shapes amendment A1).
            refuse_foreign_pending_jobs(self.app.db())?;
            self.app.db_mut().migrate_schema()?;
            // Only a hand-off's target can be refused here: a promote was
            // checked in `do_promote` before its durable flip, and a node that
            // opened as a primary was checked at open and has held at or above
            // its floor since, while a follower's floor rose with every record
            // it applied. The hand-off is the primary's point of no return, so
            // its target stops here by name instead. Its role has already
            // flipped, so the restart that follows opens it: the text says it
            // will open, as the open check's own refusal then says too. Read
            // before `upsert` writes this node's schedules.
            let floor = recorded_wall_floor(&self.app.db().snapshot()?)?;
            let wall = self.hold.start(&*self.clock, floor, "promote", "open")?;
            self.cron.upsert(self.app.db_mut(), wall)?;
            let snap = self.app.db_mut().snapshot()?;
            self.dispatcher.rebuild(&snap)?;
            // A gate opening is an open: clients have just regained a
            // primary (retry-safe-writes spec §4.4).
            self.opened(wall);
        }
        self.was_writable = writable;
        Ok(())
    }

    /// Issues the starts the job batch that just committed decided (R6).
    fn start_calls(&mut self) {
        let starts = self.dispatcher.take_starts();
        if starts.is_empty() {
            return;
        }
        let outbound = self
            .outbound
            .as_ref()
            .expect("Kernel::build refuses an outbound job without an Outbound");
        for (token, call) in starts {
            self.stats.outbound_started += 1;
            // An `Err` from `start` is a completion, not a kernel failure (io.rs).
            if let Err(e) = outbound.start(token, call) {
                self.dispatcher.push_completion((token, Err(e)));
            }
        }
    }

    pub fn stats(&self) -> KernelStats {
        self.stats
    }

    /// The latest wall time this kernel handed out, read without the clock:
    /// its hold, which never decreases, is seeded at open from the store's
    /// recorded time, and so can sit above the clock's reading by up to the
    /// clock tolerance. Every due time is judged against it, so the sim's
    /// tail judges "due" at the greater of this and the clock
    /// (`charpente_sim::drive`).
    #[doc(hidden)]
    pub fn wall_for_sim(&self) -> WallTime {
        self.hold
            .held()
            .expect("invariant: a built kernel's wall hold took a reading at its open")
    }

    /// Whether the archive arm has something to do now (`step`'s ready set).
    fn archive_due(&self, mono: u64) -> bool {
        let Some((archive, _)) = &self.archive else {
            return false;
        };
        let last = self.app.db().last_applied();
        !archive.stopped()
            && !self.app.db().verifying()
            && self.archive_wait_until.is_none_or(|at| mono >= at)
            && (self.archive_idle_at != Some(last)
                || (archive.archived_through() != last && mono >= self.archive_tail_at))
    }

    /// When `archive_due` next turns true with nothing else happening, for
    /// an arm that is not due now, or a stopped archive is next reported.
    /// `None` when only a commit can do it.
    fn archive_deadline(&self, mono: u64) -> Option<u64> {
        let (archive, _) = self.archive.as_ref()?;
        if archive.stopped() {
            return self.archive_stop.as_ref().map(|_| self.archive_remind_at);
        }
        if self.app.db().verifying() {
            return None;
        }
        if let Some(at) = self.archive_wait_until.filter(|at| mono < *at) {
            return Some(at);
        }
        (archive.archived_through() != self.app.db().last_applied()).then_some(self.archive_tail_at)
    }

    /// THE ONE PLACE that decides what a stopped archive does to the app.
    /// Every stop comes through here, once, with its notice: another
    /// writer's manifest, an unreadable one, and a bucket that isn't this
    /// directory's past.
    ///
    /// Today the app serves on without a backup and says so, because an
    /// archive failure has never been a database failure. Returning
    /// `Err(io::Error::other(notice))` here instead ends the kernel, and
    /// with it the process, which is what refusing to serve would be. Which
    /// of the two it should be is the maintainer's to decide (DECISIONS §17,
    /// and "Open: what a stop should do to the app" in the design).
    fn on_archive_stop(&mut self, mono: u64, notice: String) -> io::Result<()> {
        eprintln!("charpente archive: {notice}");
        self.archive_stop = Some((mono, notice.clone()));
        self.archive_remind_at = mono.saturating_add(ARCHIVE_REMIND_NANOS);
        self.archive_notice = Some(notice);
        Ok(())
    }

    /// Says again that the archive has stopped. It takes no more steps, so
    /// without this one line at the start would be the only sign that the
    /// app is running without a backup.
    fn remind_of_stopped_archive(&mut self, mono: u64) {
        let Some((at, notice)) = &self.archive_stop else {
            return;
        };
        if mono < self.archive_remind_at {
            return;
        }
        let line = format!(
            "Archive: still stopped after {} min, and nothing written since is backed up. {notice}",
            (mono - at) / 60_000_000_000
        );
        self.archive_remind_at = mono.saturating_add(ARCHIVE_REMIND_NANOS);
        eprintln!("charpente archive: {line}");
        self.archive_notice = Some(line);
    }

    /// The two lines that say whether the backup is current: `behind` when a
    /// write has waited 60 s, again every 10 minutes, and `caught up` once one got
    /// there sooner or none is left, the first time and after every
    /// `behind`. A manifest that is missing is `behind` from the first look,
    /// whatever has or hasn't been written since. A backup that works in
    /// silence looks the same as one that never started.
    fn note_archive_lag(&mut self, mono: u64, last: Option<u64>, through: Option<u64>) {
        let (Some(last), Some((archive, _))) = (last, &self.archive) else {
            return;
        };
        let (seq, since) = *self.archive_unshipped.get_or_insert((last, mono));
        let prefix = archive.prefix();
        let missing = archive.manifest_missing();
        let first_look = missing.is_some() && !self.archive_said_missing;
        self.archive_said_missing &= missing.is_some();
        let line = match through {
            Some(held) if held >= seq && missing.is_none() => {
                self.archive_unshipped = (held < last).then_some((last, mono));
                // The upload an outage held back has landed, and every
                // write since is still missing: not caught up yet.
                if held < last && mono - since >= ARCHIVE_BEHIND_NANOS {
                    return;
                }
                self.archive_last_error = None;
                if self.archive_said_behind == Some(false) {
                    return;
                }
                self.archive_said_behind = Some(false);
                format!(
                    "Archive: caught up. Prefix \"{prefix}\" holds every write through seq \
                     {held}, and restore brings them back."
                )
            }
            _ => {
                let due = missing.is_some() || mono - since >= ARCHIVE_BEHIND_NANOS;
                let said = self.archive_said_behind == Some(true) && mono < self.archive_remind_at;
                if !first_look && (!due || said) {
                    return;
                }
                self.archive_said_behind = Some(true);
                self.archive_said_missing = missing.is_some();
                self.archive_remind_at = mono.saturating_add(ARCHIVE_REMIND_NANOS);
                let held = through.map_or("no writes at all".to_string(), |held| {
                    format!("writes through seq {held} only")
                });
                let cause = match &self.archive_last_error {
                    Some(e) => format!("The store's last error: {e}"),
                    None => "No operation has failed, so the store is slow or has stopped \
                             answering"
                        .to_string(),
                };
                if let Some(notice) = missing {
                    format!(
                        "Archive: behind, and nothing written since is backed up. {notice}. \
                         Requests are not affected."
                    )
                } else {
                    format!(
                        "Archive: behind for {} s. Prefix \"{prefix}\" holds {held}, and this node \
                     has committed through seq {last}, so losing this machine now loses the \
                     difference. {cause}. Requests are not affected and the upload is retried; a \
                     line follows when it has caught up. Fix: check that the store is reachable, \
                     writable and not full.",
                        (mono - since) / 1_000_000_000
                    )
                }
            }
        };
        eprintln!("charpente archive: {line}");
        self.archive_notice = Some(line);
    }

    /// How many outbound calls are in flight.
    #[doc(hidden)]
    pub fn outbound_in_flight_for_tests(&self) -> usize {
        self.dispatcher.in_flight_len()
    }

    /// The last notice the archive arm raised, taken: a gap, a permanent
    /// refusal, or one of the two lag lines (`behind`, once the oldest
    /// unarchived write is 60 s old, and `caught up`). Each is printed to
    /// stderr as well. `None` forever on a kernel with no archive, and
    /// `None` between notices. Mirrors `Repl::take_witness_notice`.
    pub fn take_archive_notice(&mut self) -> Option<String> {
        self.archive_notice.take()
    }

    /// Borrows the mounted App, the way a test reads the end state:
    /// `kernel.app().db().snapshot()`. The kernel keeps its App for life,
    /// because building it moved the App's job definitions, outbound hosts
    /// and cron entries into the kernel, and a second kernel on what is left
    /// would run no jobs and no cron. To go on after `run` returns, there
    /// are two shapes: `run` this same kernel again against another
    /// `SimSource`; or restart (`sim.restart_process()`, or `sim.restart()`
    /// for a power cycle), rebuild the app and build a new kernel, as a
    /// supervisor restarts a stopped process. A kernel whose `run` returned
    /// `Err` has stopped, and only the second shape goes on from it. In the
    /// first shape, a job enqueued between runs (through `app_mut_for_tests().transact_for_tests(…)`)
    /// is picked up when the next `run` starts.
    pub fn app(&self) -> &App {
        &self.app
    }

    /// Tests that drive the write gate or write records mid-run need the
    /// `Db` mutably; `app()` is the read-only form.
    #[doc(hidden)]
    pub fn app_mut_for_tests(&mut self) -> &mut App {
        &mut self.app
    }

    /// Lets a test ask the archive itself (`gapped()`, `stopped()`,
    /// `pin_floor()`) without consuming the kernel.
    #[doc(hidden)]
    pub fn archive_for_tests(&self) -> Option<&Archive> {
        self.archive.as_ref().map(|(a, _)| a)
    }

    /// True for a live primary — `false` on a follower or a draining primary.
    /// Mirrors `Repl::is_primary`; a non-replicated kernel is always primary.
    pub fn is_primary(&self) -> bool {
        self.repl.as_ref().is_none_or(Repl::is_primary)
    }
}

/// Registration-time validation for an SSE subscribe (T5, DESIGN §6), reading
/// off the `Db` snapshot: a present cursor must sit at or above this node's
/// retention floor (checked first — a cursor that old is simply gone, no
/// finer diagnosis is possible); if it clears that bar, the retained row at
/// its id must carry its exact seq (checked second — a cursor ahead of
/// everything this node has ever minted, and a cursor whose id landed on a
/// different event than the one the client saw, are both a diverged
/// timeline, distinguished only by the message's `{detail}`); the retained
/// row must be of the subscription's own tenancy (checked third — a cursor
/// resumes only the feed that delivered it, amendment A16); and if the row is
/// one this subscription would deliver (`Subscription::admits`), it must not
/// be one this binary refuses to decode (checked fourth — payload-shapes spec
/// §3). A retained row at the cursor whose own bytes do not decode is
/// answered 500 by name. No cursor at all always succeeds, positioned to tail
/// from now. Returns the tail's starting `next_id` on success.
fn validate_subscribe(db: &Db, sub: &Subscription) -> Result<u64, Response> {
    let next_event_id = db.next_event_id().map_err(io_500)?;
    let Some(cursor) = sub.cursor else {
        return Ok(next_event_id);
    };
    let floor = db.event_floor().map_err(io_500)?;
    if cursor.id < floor {
        return Err(Response::error(
            409,
            &format!(
                "cursor {} is below this node's retention floor {floor} — events that old are \
                 gone; reconnect without a cursor, wait for the stream to open, then read current \
                 state from the same node, holding every frame that arrives until that read is \
                 installed and then applying the held frames and every later one over it in order, \
                 idempotently",
                cursor.wire()
            ),
        ));
    }
    let snap = db.snapshot().map_err(io_500)?;
    // A row whose own bytes do not decode reads the same on every retry, so
    // it is named rather than answered with `io_500`'s "retry". The envelope
    // holds no app-defined type: corrupt bytes are its only cause.
    let rows: Vec<EventRow> = snap.scan_from(cursor.id, 1).map_err(|e| {
        if e.kind() != io::ErrorKind::InvalidData {
            return io_500(e);
        }
        Response::error(
            500,
            &format!(
                "cursor {} sits on a stored event row that could not be decoded: {e} — the \
                 stored bytes are corrupt; restore this node from its archive (GUIDE §15) or \
                 re-seed it from its primary (GUIDE §10)",
                cursor.wire()
            ),
        )
    })?;
    match rows.first() {
        Some(row) if row.id.raw() == cursor.id => {
            if row.seq != cursor.seq {
                return Err(Response::error(
                    409,
                    &format!(
                        "cursor {} diverged from this node's timeline (event {} here has seq {}, \
                         not {}) — your history came from another primary; reconnect without a \
                         cursor, wait for the stream to open, then read current state from the \
                         same node, holding every frame that arrives until that read is installed \
                         and then applying the held frames and every later one over it in order, \
                         idempotently",
                        cursor.wire(),
                        cursor.id,
                        row.seq,
                        cursor.seq
                    ),
                ));
            }
            // A cursor names a row of the feed that delivered it. A row of
            // another tenancy — another tenant's event, a global event on a
            // tenant feed, a tenant's event on a global subscription — is one
            // this feed never delivers, so resuming from it would resume a
            // feed this subscriber never had. Refused by name, naming no
            // tenant and no event (amendment A16). A row of the feed's own
            // tenancy that it does not admit, another name or another key, is
            // not refused: it is never delivered either way (payload-shapes
            // spec §3). `holds_tenancy` is the rule `admits` delivers by.
            if !sub.holds_tenancy(row.scope) {
                return Err(Response::error(
                    409,
                    &format!(
                        "cursor {} sits on an event outside this feed's tenancy — a cursor \
                         resumes only the feed that delivered it, and this feed never delivers \
                         that event; reconnect without a cursor, wait for the stream to open, \
                         then read current state from the same node, holding every frame that \
                         arrives until that read is installed and then applying the held frames \
                         and every later one over it in order, idempotently",
                        cursor.wire()
                    ),
                ));
            }
            // The row the client last saw is one this binary refuses to
            // decode. Resuming past it would skip the very event the
            // `charpente.reshaped` frame named — the frame carries this id, so
            // a client that ignored it reconnects exactly here.
            if sub.admits(&row.name, row.key.as_deref(), row.scope)
                && let Some(entry) = sub.entries.iter().find(|e| e.name == row.name)
                && row.shape != Some(entry.fingerprint)
            {
                let recorded = match row.shape {
                    Some(shape) => format!("{shape:#x}"),
                    None => "none — written before event shapes were tagged".to_string(),
                };
                return Err(Response::error(
                    409,
                    &format!(
                        "cursor {} sits on an \"{}\" event written under a different shape of that \
                         event (recorded {recorded}; this binary {:#x}) — this binary will not \
                         decode it; reconnect without a cursor, wait for the stream to open, then \
                         read current state from the same node, holding every frame that arrives \
                         until that read is installed and then applying the held frames and every \
                         later one over it in order, idempotently",
                        cursor.wire(),
                        entry.name,
                        entry.fingerprint
                    ),
                ));
            }
            Ok(cursor.id + 1)
        }
        _ => Err(Response::error(
            409,
            &format!(
                "cursor {} diverged from this node's timeline (next event id is {next_event_id}) — \
                 your history came from another primary; reconnect without a cursor, wait for the \
                 stream to open, then read current state from the same node, holding every frame \
                 that arrives until that read is installed and then applying the held frames and \
                 every later one over it in order, idempotently",
                cursor.wire()
            ),
        )),
    }
}

/// Spec §4: dispatch may not start over a Pending job of a foreign shape.
fn refuse_foreign_pending_jobs(db: &Db) -> io::Result<()> {
    match db.pending_job_shape_refusal()? {
        Some(refusal) => Err(io::Error::other(Refusal(refusal))),
        None => Ok(()),
    }
}

fn io_500(e: io::Error) -> Response {
    Response::error(
        500,
        &format!("internal storage failure validating the subscribe cursor — retry: {e}"),
    )
}

/// `(status, body)` pairs `SimSource` records — named so its `Arc<Mutex<_>>`
/// doesn't trip clippy's type-complexity lint at every use site.
pub type RecordedResponses = Arc<Mutex<Vec<(u16, Vec<u8>)>>>;

/// One slot per `SimSource::push_at`, in push order: `None` until that
/// request is answered, then its own `(status, body)`.
pub type Answers = Arc<Mutex<Vec<Option<(u16, Vec<u8>)>>>>;

/// One slot per `push_at`, slot for slot with `Answers`: the sequence number
/// the request's own record took, and whether its answer came from its intent
/// record (the response carries `idempotent-replayed`). A replayed answer has
/// no record of its own: `(None, true)`.
pub type Commits = Arc<Mutex<Vec<(Option<u64>, bool)>>>;

/// `SimSinkHandle`s `SimSource` hands back, one per SSE upgrade it has
/// produced, in upgrade order — the realtime counterpart to
/// `RecordedResponses`.
pub type SinkHandles = Arc<Mutex<Vec<SimSinkHandle>>>;

/// One workload-supplied `SimSink` stall closure, queued for the next SSE
/// upgrade `SimSource` produces.
type StallQueue = Arc<Mutex<VecDeque<Box<dyn FnMut() -> bool + Send>>>>;

/// Deterministic scripted source for sim tests: requests arrive at virtual
/// times; replies record `(status, body)`; the horizon bounds the universe.
pub struct SimSource {
    clock: Box<dyn Clock>,
    script: VecDeque<(u64, Request)>,
    responses: RecordedResponses,
    answers: Answers,
    commits: Commits,
    next_slot: usize,
    horizon: u64,
    stalls: StallQueue,
    sinks: SinkHandles,
}

impl SimSource {
    pub fn new(clock: Box<dyn Clock>, horizon_nanos: u64) -> SimSource {
        SimSource {
            clock,
            script: VecDeque::new(),
            responses: Arc::new(Mutex::new(Vec::new())),
            answers: Arc::new(Mutex::new(Vec::new())),
            commits: Arc::new(Mutex::new(Vec::new())),
            next_slot: 0,
            horizon: horizon_nanos,
            stalls: Arc::new(Mutex::new(VecDeque::new())),
            sinks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Requests must be pushed in arrival order (asserted).
    pub fn push_at(&mut self, at_nanos: u64, request: Request) {
        assert!(
            self.script.back().is_none_or(|&(t, _)| t <= at_nanos),
            "SimSource script must be pushed in arrival order"
        );
        self.script.push_back((at_nanos, request));
        self.answers
            .lock()
            .expect("answers lock poisoned by an earlier panic")
            .push(None);
        self.commits
            .lock()
            .expect("commits lock poisoned by an earlier panic")
            .push((None, false));
    }

    /// Per-request commit records, slot for slot with `answers()`.
    pub fn commits(&self) -> Commits {
        self.commits.clone()
    }

    /// Per-request answers: slot `i` is the `i`th `push_at`'s own reply, or
    /// `None` while that request is unanswered (the kernel stopped first).
    /// `responses()` is the same replies in answer order, without the slots.
    pub fn answers(&self) -> Answers {
        self.answers.clone()
    }

    pub fn responses(&self) -> RecordedResponses {
        self.responses.clone()
    }

    /// Queues a `SimSink` stall behavior for this source's next SSE upgrade
    /// (FIFO — one entry per `Respond::stream` call, in the order those
    /// upgrades happen; a request that never reaches an SSE route leaves the
    /// queue untouched). An upgrade with nothing queued gets a sink that
    /// never stalls. This is the seam onto a subscribe's delivery: a
    /// workload queues a stall, scripts the SSE request that will consume
    /// it, then reads the matching `SimSinkHandle` back from `sinks()` once
    /// the kernel has run.
    pub fn push_stall(&mut self, stall: Box<dyn FnMut() -> bool + Send>) {
        self.stalls
            .lock()
            .expect("stall queue lock poisoned by an earlier panic")
            .push_back(stall);
    }

    /// `SimSinkHandle`s for every SSE upgrade this source has produced so
    /// far, in upgrade order.
    pub fn sinks(&self) -> SinkHandles {
        self.sinks.clone()
    }
}

impl RequestSource for SimSource {
    fn poll(&mut self) -> Option<(Request, Reply)> {
        let now = self.clock.now().as_nanos();
        if self.script.front().is_some_and(|&(at, _)| at <= now) {
            let (_, request) = self.script.pop_front().expect("checked");
            let slot = self.next_slot;
            self.next_slot += 1;
            let reply: Reply = Box::new(SimReply {
                slot,
                answers: self.answers.clone(),
                commits: self.commits.clone(),
                sink: self.responses.clone(),
                stalls: self.stalls.clone(),
                sinks: self.sinks.clone(),
            });
            return Some((request, reply));
        }
        None
    }

    fn wait_until(&mut self, deadline: Option<Instant>) -> Wake {
        let now = self.clock.now().as_nanos();
        let arrival = self.script.front().map(|&(at, _)| at);
        let target = [arrival, deadline.map(Instant::as_nanos)]
            .into_iter()
            .flatten()
            .min();
        match target {
            Some(t) if t <= self.horizon => {
                if t > now {
                    self.clock.sleep(std::time::Duration::from_nanos(t - now));
                }
                if arrival == Some(t) {
                    Wake::Ready
                } else {
                    Wake::Deadline
                }
            }
            _ => Wake::Shutdown, // nothing left inside this universe's horizon
        }
    }
}

/// `SimSource`'s `Respond`: `send` is the existing recorded-response
/// behavior; `stream` records the SSE upgrade's opening response the same
/// way, then hands back a real `SimSink` — stallable per a workload-queued
/// closure (`SimSource::push_stall`), defaulting to one that never stalls —
/// and stashes the matching `SimSinkHandle` for `SimSource::sinks()`.
struct SimReply {
    slot: usize,
    answers: Answers,
    commits: Commits,
    sink: RecordedResponses,
    stalls: StallQueue,
    sinks: SinkHandles,
}

impl SimReply {
    fn answer(&self, response: &Response) {
        let mut slots = self
            .answers
            .lock()
            .expect("answers lock poisoned by an earlier panic");
        assert!(
            slots[self.slot].is_none(),
            "SimSource slot {} answered twice",
            self.slot
        );
        slots[self.slot] = Some((response.status, response.body.clone()));
        if response.headers.contains_key("idempotent-replayed") {
            self.commits
                .lock()
                .expect("commits lock poisoned by an earlier panic")[self.slot]
                .1 = true;
        }
    }
}

impl Respond for SimReply {
    fn committed(&mut self, seq: u64) {
        let mut slots = self
            .commits
            .lock()
            .expect("commits lock poisoned by an earlier panic");
        assert!(
            slots[self.slot].0.is_none(),
            "request slot {} was told its commit twice",
            self.slot
        );
        slots[self.slot].0 = Some(seq);
    }

    fn send(self: Box<Self>, response: Response) {
        self.answer(&response);
        self.sink
            .lock()
            .expect("responses lock poisoned by an earlier panic")
            .push((response.status, response.body));
    }

    fn stream(self: Box<Self>, response: Response) -> Box<dyn EventSink> {
        self.answer(&response);
        self.sink
            .lock()
            .expect("responses lock poisoned by an earlier panic")
            .push((response.status, response.body));
        let stall = self
            .stalls
            .lock()
            .expect("stall queue lock poisoned by an earlier panic")
            .pop_front()
            .unwrap_or_else(|| Box::new(|| false) as Box<dyn FnMut() -> bool + Send>);
        let (sink, handle) = SimSink::new(stall);
        self.sinks
            .lock()
            .expect("sink handle list lock poisoned by an earlier panic")
            .push(handle);
        Box::new(sink)
    }
}
