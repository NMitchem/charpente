//! The archive behind a serving app: it ships the unsealed tail, at the pace the kernel allows,
//! while requests are answered (docs/design/2026-12-22-archive-while-serving.md).
//!
//! What each test compares against is the workload's own list of commits, never the archive's
//! account of itself: `Rec { id: i, value: i }` is the `i`-th commit, so the state at any seq is
//! known without reading the bucket.

#[path = "schema_upgrade.rs"]
mod schema_upgrade;

use super::*;
use std::collections::BTreeMap;
use std::time::Duration;

use charpente::archive::manifest::FORMAT_WITHOUT_CHECKSUM;
use charpente::kernel::SimSource;
use charpente_core::io::{Clock, File};
use charpente_sim::SimClock;

const SECOND: u64 = 1_000_000_000;

/// How one store operation goes wrong.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    /// It is not applied, and the caller is told so.
    Refused,
    /// It is applied, and the caller is told it failed.
    LostAck,
    /// The process dies before it is applied. Nothing is answered again until `revive`.
    DiesBefore,
    /// The process dies after it is applied.
    DiesAfter,
}

/// Store faults drawn per operation, from a stream of the universe's own.
struct Rates {
    state: u64,
    refused: u64,
    lost_ack: u64,
}

#[derive(Default)]
struct BucketState {
    objects: BTreeMap<String, Vec<u8>>,
    in_flight: Option<ObjectOp>,
    /// Operations started so far. `fault` names one of them, counted from 1.
    ops: usize,
    fault: Option<(usize, Fault)>,
    /// Which operations were PUTs, by the same count.
    put_ops: Vec<usize>,
    dead: bool,
    rates: Option<Rates>,
    /// How long a PUT takes, and the clock that says so.
    put_latency: Option<(SimClock, Duration)>,
    ready_at: u64,
    /// Every operation fails until this instant.
    down_until: Option<(SimClock, u64)>,
    refuse_deletes: bool,
    puts: Vec<String>,
    deletes: Vec<String>,
    /// The power goes at a manifest PUT: the test cuts the disk when `power_out` says so.
    power: Option<PowerCut>,
    power_out: Option<PowerCut>,
    /// What the bucket really holds while its mount is away and `objects` is the bare directory
    /// underneath.
    unmounted: Option<BTreeMap<String, Vec<u8>>>,
}

/// The machine loses power at the `skip`-th manifest PUT from here: before it reaches the store,
/// or once it is applied and before the answer.
#[derive(Clone, Copy)]
struct PowerCut {
    skip: u64,
    after: bool,
}

/// A bucket the test keeps while the kernel owns its `Box<dyn ObjectStore>`, and that outlives
/// the process writing to it.
#[derive(Clone, Default)]
struct Bucket(Arc<Mutex<BucketState>>);

impl Bucket {
    fn state(&self) -> std::sync::MutexGuard<'_, BucketState> {
        self.0.lock().expect("a test panicked holding the bucket")
    }

    fn with_fault(op: usize, fault: Fault) -> Bucket {
        let bucket = Bucket::default();
        bucket.state().fault = Some((op, fault));
        bucket
    }

    fn contents(&self) -> BTreeMap<String, Vec<u8>> {
        self.state().objects.clone()
    }

    fn holding(objects: BTreeMap<String, Vec<u8>>) -> Bucket {
        let bucket = Bucket::default();
        bucket.state().objects = objects;
        bucket
    }

    /// A healthy store over the same objects, as the next process finds it.
    fn revive(&self) -> Bucket {
        Bucket::holding(self.contents())
    }

    fn boxed(&self) -> Box<dyn ObjectStore> {
        Box::new(self.clone())
    }

    fn unmount(&self) {
        let mut s = self.state();
        s.unmounted = Some(std::mem::take(&mut s.objects));
    }

    /// What was written to the bare directory is hidden under the mount again.
    fn remount(&self) {
        let mut s = self.state();
        s.objects = s.unmounted.take().expect("it was mounted");
    }
}

impl ObjectStore for Bucket {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        let mut s = self.state();
        assert!(
            s.in_flight.is_none(),
            "a second operation while one is in flight"
        );
        s.ops += 1;
        match &op {
            ObjectOp::Put { key, .. } => {
                let op = s.ops;
                s.put_ops.push(op);
                s.puts.push(key.clone());
            }
            ObjectOp::Delete { key } => s.deletes.push(key.clone()),
            _ => {}
        }
        if let (ObjectOp::Put { .. }, Some((clock, latency))) = (&op, &s.put_latency) {
            s.ready_at = clock.now().as_nanos() + latency.as_nanos() as u64;
        }
        s.in_flight = Some(op);
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        let mut s = self.state();
        if s.dead {
            return None;
        }
        let op = s.in_flight.take()?;
        if let (ObjectOp::Put { .. }, Some((clock, _))) = (&op, &s.put_latency)
            && clock.now().as_nanos() < s.ready_at
        {
            s.in_flight = Some(op);
            return None;
        }
        let failed = |what: &str| Some(Err(io::Error::other(format!("injected store {what}"))));
        if let Some((clock, until)) = &s.down_until
            && clock.now().as_nanos() < *until
        {
            return failed("outage");
        }
        if s.refuse_deletes && matches!(op, ObjectOp::Delete { .. }) {
            return failed("delete refusal");
        }
        let mut fault = s.fault.filter(|(at, _)| *at == s.ops).map(|(_, f)| f);
        if let Some(r) = &mut s.rates {
            // xorshift64: a stream of this bucket's own, so its draws move nothing else.
            r.state ^= r.state << 13;
            r.state ^= r.state >> 7;
            r.state ^= r.state << 17;
            let roll = r.state % 1_000;
            if roll < r.refused {
                fault = Some(Fault::Refused);
            } else if roll < r.refused + r.lost_ack {
                fault = Some(Fault::LostAck);
            }
        }
        if fault == Some(Fault::DiesBefore) {
            s.dead = true;
            return None;
        }
        let mut cut = None;
        if matches!(&op, ObjectOp::Put { key, .. } if *key == manifest_key(PREFIX))
            && let Some(p) = &mut s.power
        {
            if p.skip == 0 {
                cut = s.power.take();
                s.power_out = cut;
                s.dead = true;
            } else {
                p.skip -= 1;
            }
        }
        if cut.is_some_and(|p| !p.after) {
            return None;
        }
        if fault == Some(Fault::Refused) {
            return failed("refusal");
        }
        let done = match op {
            ObjectOp::Put { key, data } => {
                s.objects.insert(key, data);
                Ok(ObjectDone::Put)
            }
            ObjectOp::Delete { key } => {
                s.objects.remove(&key);
                Ok(ObjectDone::Delete)
            }
            ObjectOp::Get { key } => match s.objects.get(&key) {
                Some(v) => Ok(ObjectDone::Get(v.clone())),
                None => Err(io::Error::new(io::ErrorKind::NotFound, key)),
            },
            ObjectOp::List { .. } => panic!("the archive never lists the bucket"),
        };
        if cut.is_some() {
            return None;
        }
        match fault {
            Some(Fault::DiesAfter) => {
                s.dead = true;
                None
            }
            Some(Fault::LostAck) => failed("lost ack"),
            _ => Some(done),
        }
    }
}

/// 2 KiB segments, so a few dozen commits seal one.
fn small_db(sim: &Sim) -> Db {
    small_db_on(Box::new(sim.disk()))
}

fn small_db_on(disk: Box<dyn Disk>) -> Db {
    let mut cfg = DbConfig::default();
    cfg.wal.segment_bytes = 2 << 10;
    // The log keeps everything, so a test decides what a node's history is by what it wrote.
    cfg.checkpoint_every = 0;
    Db::open(disk, cfg, restore_schema()).unwrap()
}

/// Commits `n` more records, and returns how many segments that sealed.
fn seals(db: &mut Db, n: u64) -> usize {
    let before = sealed_segment_count(db);
    let next = db.last_applied().unwrap() + 1;
    write_records_at(db, next, n);
    sealed_segment_count(db) - before
}

fn world() -> Sim {
    Sim::with_faults(0x5e27_1a6c_0000_0001, FaultConfig::none())
}

fn cadence(snapshot_every: u64) -> ArchiveConfig {
    archive_config(snapshot_every, 8 << 20)
}

/// Gives the archive permission and steps it until it holds everything `db` has applied, or the
/// bucket's process is dead. Errors are the store's, and the archive retries them.
fn settle(arc: &mut Archive, db: &Db, bucket: &Bucket) {
    for _ in 0..20_000 {
        if bucket.state().dead || (arc.idle() && arc.archived_through() == db.last_applied()) {
            return;
        }
        arc.catch_up();
        let _ = arc.step(db, bucket);
    }
    panic!(
        "the archive holds {:?} of {:?} after 20,000 steps (stopped: {}, gapped: {})",
        arc.archived_through(),
        db.last_applied(),
        arc.stopped(),
        arc.gapped()
    );
}

/// The manifest a healthy reader finds.
fn manifest(bucket: &Bucket) -> Option<Manifest> {
    let bytes = bucket.contents().get(&manifest_key(PREFIX))?.clone();
    Some(Manifest::decode(&bytes).unwrap())
}

/// Restores into an empty directory.
fn restored(bucket: &Bucket) -> (RestoreReport, Vec<TableRows>) {
    let dst = fresh_sim();
    let report = run_restore(&bucket.revive(), &dst, restore_opts()).unwrap();
    let db = Db::open(Box::new(dst.disk()), restore_cfg(), restore_schema()).unwrap();
    assert_eq!(db.last_applied(), Some(report.applied_seq));
    (report, logical_rows(&db))
}

#[track_caller]
fn assert_restores_everything(bucket: &Bucket, db: &Db) {
    let (report, rows) = restored(bucket);
    assert_eq!(Some(report.applied_seq), db.last_applied());
    assert_eq!(rows, logical_rows(db));
}

// ------------------------------------------------------------------ the tail

#[test]
fn one_commit_on_a_quiet_app_restores() {
    let mut db = small_db(&world());
    let bucket = Bucket::default();
    // The cadence is far away: the first snapshot must not wait for it.
    let mut arc = Archive::open(cadence(100_000), &mut db).unwrap();
    write_records_at(&mut db, 0, 1);
    settle(&mut arc, &db, &bucket);
    assert_restores_everything(&bucket, &db);

    write_records_at(&mut db, 1, 1);
    settle(&mut arc, &db, &bucket);
    assert_eq!(sealed_segment_count(&db), 0, "nothing here has sealed");
    let m = manifest(&bucket).unwrap();
    let spans: Vec<_> = m.segments.iter().map(|s| (s.base_seq, s.end_seq)).collect();
    // From the record after the snapshot, not from the start of the log's open segment.
    assert_eq!((m.applied_seq, spans), (0, vec![(1, 1)]));
    assert_restores_everything(&bucket, &db);
}

/// Without the kernel's permission the archive ships what it always did: sealed segments.
#[test]
fn the_tail_ships_only_when_asked() {
    let mut db = small_db(&world());
    let bucket = Bucket::default();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    write_records_at(&mut db, 0, 1);
    step_until_idle(&mut arc, &db, &bucket);
    write_records_at(&mut db, 1, 1);
    step_until_idle(&mut arc, &db, &bucket);
    assert_eq!(arc.archived_through(), Some(0));
    assert!(manifest(&bucket).unwrap().segments.is_empty());
}

/// A span is chosen while its records are in the open segment. More commits then seal that
/// segment before the span has been read.
#[test]
fn a_segment_that_seals_in_the_middle_of_a_span_leaves_no_hole() {
    let mut db = small_db(&world());
    let bucket = Bucket::default();
    // One record per read, so a span takes many steps.
    let mut arc = Archive::open(archive_config(0, 1), &mut db).unwrap();
    write_records_at(&mut db, 0, 1);
    settle(&mut arc, &db, &bucket);
    write_records_at(&mut db, 1, 10);
    arc.catch_up();
    for _ in 0..4 {
        arc.step(&db, &bucket).unwrap();
    }
    assert!(
        !arc.idle(),
        "the span was finished before the segment sealed"
    );
    write_records_at(&mut db, 11, 100);
    assert!(
        sealed_segment_count(&db) >= 2,
        "nothing sealed under the span"
    );
    settle(&mut arc, &db, &bucket);

    let m = manifest(&bucket).unwrap();
    let first = db.sealed_segments().unwrap()[0];
    let spans: Vec<_> = m.segments.iter().map(|s| (s.base_seq, s.end_seq)).collect();
    assert_eq!(
        spans[..2],
        [(1, 10), (11, first.layout_end)],
        "the sealed segment's remainder follows the span that began inside it: {spans:?}"
    );
    assert_restores_everything(&bucket, &db);
}

/// The log keeps the segment a span ended inside, and no more than that.
#[test]
fn the_pin_follows_the_tail_and_the_log_is_still_reclaimed() {
    let sim = world();
    let mut cfg = DbConfig::default();
    cfg.wal.segment_bytes = 2 << 10;
    let mut db = Db::open(Box::new(sim.disk()), cfg, restore_schema()).unwrap();
    let bucket = Bucket::default();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    for i in 0..40 {
        write_records_at(&mut db, i * 10, 10);
        settle(&mut arc, &db, &bucket);
        // Until the first span ships, a chain would start at the base of the segment the
        // snapshot was taken in.
        let needed = if i == 0 { 0 } else { (i + 1) * 10 };
        assert_eq!(arc.pin_floor(), needed);
    }
    db.checkpoint().unwrap();
    assert!(
        db.log_base() > 200,
        "the archive froze the log at {}",
        db.log_base()
    );
    assert_restores_everything(&bucket, &db);
}

/// The bound counts the sealed segment the next span starts inside, which begins below it.
#[test]
fn an_outage_after_a_tail_span_gaps_at_the_bound() {
    let mut db = small_db(&world());
    let bucket = Bucket::default();
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    write_records_at(&mut db, 0, 1);
    settle(&mut arc, &db, &bucket);
    write_records_at(&mut db, 1, 1);
    settle(&mut arc, &db, &bucket);

    let mut at = 2;
    while sealed_segment_count(&db) < 2 {
        write_records_at(&mut db, at, 1);
        at += 1;
    }
    // It has shipped nothing since seq 1: two sealed segments behind, the first of which it is
    // part-way through.
    arc.step(&db, &bucket).unwrap();
    assert!(!arc.gapped(), "two behind is inside a bound of two");
    while sealed_segment_count(&db) < 3 {
        write_records_at(&mut db, at, 1);
        at += 1;
    }
    let mut notice = None;
    for _ in 0..8 {
        if let Err(e) = arc.step(&db, &bucket) {
            notice = Some(e.to_string());
            break;
        }
    }
    let notice = notice.expect("three sealed segments behind a bound of two, and no gap");
    assert!(notice.contains("pin_segments = 2"), "{notice}");
}

/// A store that takes an operation and never answers: a hung mount, or a connection nobody
/// closes. The operation can't be abandoned, and the log must not wait for it, or the disk fills
/// and the app stops.
#[test]
fn a_store_that_never_answers_does_not_hold_the_log() {
    for hang_at in 1..=12 {
        let mut db = small_db(&world());
        let bucket = Bucket::default();
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        let mut at = 0;
        for _ in 0..1_000 {
            if bucket.state().ops == hang_at {
                break;
            }
            if arc.idle() {
                write_records_at(&mut db, at, 1);
                at += 1;
                arc.catch_up();
            }
            arc.step(&db, &bucket).unwrap();
        }
        assert!(
            bucket.state().in_flight.is_some(),
            "operation {hang_at} never started"
        );

        // Before the first upload no generation has begun, so there is no chain to break.
        let begun = !bucket.state().puts.is_empty();
        bucket.state().dead = true;
        for _ in 0..400 {
            write_records_at(&mut db, at, 1);
            at += 1;
            arc.step(&db, &bucket).unwrap();
        }
        db.checkpoint().unwrap();
        assert!(
            db.log_base() > 200,
            "operation {hang_at} hangs, and the log is held from seq {} with {at} committed",
            db.log_base()
        );

        // It answers after all. What the log gave up is in no chain, so this is a gap, said once.
        bucket.state().dead = false;
        let mut notices = Vec::new();
        for _ in 0..2_000 {
            arc.catch_up();
            if let Err(e) = arc.step(&db, &bucket) {
                notices.push(e.to_string());
            }
        }
        assert_eq!(
            notices.len(),
            usize::from(begun),
            "operation {hang_at}: {notices:?}"
        );
        assert!(
            notices.iter().all(|n| n.contains("pin_segments = 2")),
            "{notices:?}"
        );
        assert_restores_everything(&bucket, &db);
    }
}

/// An archive with its first snapshot's first object on the way to `bucket`, which then goes
/// silent: at that PUT, or once it has refused it and is asked again.
fn hung_in_a_snapshot(db: &mut Db, bucket: &Bucket, refused_first: bool) -> Archive {
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), db).unwrap();
    write_records_at(db, 0, 1);
    while bucket.state().puts.is_empty() {
        arc.catch_up();
        arc.step(db, bucket).unwrap();
    }
    assert!(bucket.state().puts[0].contains("/snapshot/"));
    if refused_first {
        let mut s = bucket.state();
        s.fault = Some((s.ops, Fault::Refused));
        drop(s);
        arc.step(db, bucket).unwrap_err();
        arc.step(db, bucket).unwrap();
    }
    assert!(bucket.state().in_flight.is_some());
    arc
}

/// A snapshot is paged out of one read transaction, and the store file can't reuse a page that
/// transaction may still read. While the store hangs in the middle of one, that is every page the
/// app writes.
#[test]
fn a_hang_during_a_snapshot_does_not_make_the_store_file_grow() {
    for refused_first in [false, true] {
        let sim = world();
        let mut db = small_db(&sim);
        let bucket = Bucket::default();
        let mut arc = hung_in_a_snapshot(&mut db, &bucket, refused_first);
        bucket.state().dead = true;
        let mut sizes = Vec::new();
        for i in 1..=4_000 {
            // One row, over and over, so nothing but the transaction makes the file grow.
            db.transact(|tx| -> Result<(), std::convert::Infallible> {
                tx.put(&Rec {
                    id: Id::from_raw(0),
                    value: i,
                });
                Ok(())
            })
            .unwrap();
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
            if i % 20 == 0 {
                db.checkpoint().unwrap();
            }
            if i % 1_000 == 0 {
                sizes.push(sim.disk().open("tables.redb").unwrap().len().unwrap());
            }
        }
        // The first thousand include what was written until the archive gave the snapshot up.
        assert!(
            sizes[3] < 2 * sizes[0],
            "refused first: {refused_first}. After each 1,000 commits: {sizes:?} bytes"
        );
        // It answers after all, and the backup is taken from the start.
        bucket.state().dead = false;
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
    }
}

/// A trickle of commits makes one object each. The generation rolls before a restore has to
/// read many more objects than the snapshot has, with no cadence configured.
#[test]
fn a_long_chain_rolls_the_generation() {
    let mut db = small_db(&world());
    let bucket = Bucket::default();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    let mut longest = 0;
    for i in 0..1_100 {
        write_records_at(&mut db, i, 1);
        settle(&mut arc, &db, &bucket);
        longest = longest.max(manifest(&bucket).unwrap().segments.len());
    }
    let m = manifest(&bucket).unwrap();
    assert_eq!(m.generation, 1, "{} spans in the chain", m.segments.len());
    assert!(
        (1_000..1_100).contains(&longest),
        "rolled at {longest} spans"
    );
    assert_restores_everything(&bucket, &db);
}

/// Counts `File::read_at` calls on the log.
struct ReadCountingDisk {
    inner: SimDisk,
    reads: Arc<AtomicU64>,
}

struct ReadCountingFile {
    inner: Box<dyn File>,
    reads: Arc<AtomicU64>,
}

impl Disk for ReadCountingDisk {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        let inner = self.inner.open(path)?;
        if !path.starts_with("wal/") {
            return Ok(inner);
        }
        let reads = Arc::clone(&self.reads);
        Ok(Box::new(ReadCountingFile { inner, reads }))
    }
    fn remove(&self, path: &str) -> io::Result<()> {
        self.inner.remove(path)
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn sync_dir(&self, prefix: &str) -> io::Result<()> {
        self.inner.sync_dir(prefix)
    }
}

impl File for ReadCountingFile {
    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        self.inner.read_at(offset, out)
    }
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.inner.write_at(offset, data)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.inner.sync()
    }
}

/// Frames have no index, so finding one means walking its segment from the start. Once a second,
/// on the thread that answers requests, that walk would be up to 64 MiB.
#[test]
fn a_tail_span_reads_only_its_own_records() {
    let sim = world();
    let reads = Arc::new(AtomicU64::new(0));
    let disk = ReadCountingDisk {
        inner: sim.disk(),
        reads: Arc::clone(&reads),
    };
    let cfg = DbConfig {
        checkpoint_every: 0,
        ..DbConfig::default()
    };
    let mut db = Db::open(Box::new(disk), cfg, restore_schema()).unwrap();
    let bucket = Bucket::default();
    let mut arc = Archive::open(cadence(500), &mut db).unwrap();
    write_records_at(&mut db, 0, 2_000);
    settle(&mut arc, &db, &bucket);
    let mut most = 0;
    // Past the cadence twice, so rolling a generation is held to it as well.
    for i in 0..1_200 {
        write_records_at(&mut db, 2_000 + i, 1);
        let before = reads.load(Ordering::Relaxed);
        settle(&mut arc, &db, &bucket);
        most = most.max(reads.load(Ordering::Relaxed) - before);
    }
    assert_eq!(sealed_segment_count(&db), 0, "one open segment, or no walk");
    assert!(manifest(&bucket).unwrap().generation >= 2);
    // Two reads a frame: its header and its payload.
    assert!(most <= 4, "one new record cost {most} reads of the log");
    assert_restores_everything(&bucket, &db);
}

/// A restart has no place in the log to go on from, so it does walk the open segment, to the
/// bucket's newest record and then to the first one it lacks. It does it in bites: no one step
/// of the kernel reads the whole segment while requests wait.
#[test]
fn a_restart_walks_a_long_segment_in_bites() {
    const RECORDS: u64 = 10_000;
    let sim = world();
    let reads = Arc::new(AtomicU64::new(0));
    let open = || {
        let disk = ReadCountingDisk {
            inner: sim.disk(),
            reads: Arc::clone(&reads),
        };
        let cfg = DbConfig {
            checkpoint_every: 0,
            ..DbConfig::default()
        };
        Db::open(Box::new(disk), cfg, restore_schema()).unwrap()
    };
    let mut db = open();
    let bucket = Bucket::default();
    // The smallest budget there is, so the walk's floor is what bounds a step.
    let mut arc = Archive::open(archive_config(0, 1), &mut db).unwrap();
    write_records_at(&mut db, 0, RECORDS);
    settle(&mut arc, &db, &bucket);
    write_records_at(&mut db, RECORDS, 1);
    settle(&mut arc, &db, &bucket);
    drop((arc, db));

    sim.restart_process();
    let mut db = open();
    write_records_at(&mut db, RECORDS + 1, 3);
    let mut arc = Archive::open(archive_config(0, 1), &mut db).unwrap();
    let mut most = 0;
    let from = reads.load(Ordering::Relaxed);
    for _ in 0..20_000 {
        if arc.idle() && arc.archived_through() == db.last_applied() {
            break;
        }
        let before = reads.load(Ordering::Relaxed);
        arc.catch_up();
        arc.step(&db, &bucket).unwrap();
        most = most.max(reads.load(Ordering::Relaxed) - before);
    }
    let all = reads.load(Ordering::Relaxed) - from;
    // Two reads a frame. Once over the segment and no more: a bite goes on where the last ended.
    assert!(
        (2 * RECORDS..3 * RECORDS).contains(&all),
        "the walk took {all} reads"
    );
    assert!(most < RECORDS, "one step took {most} of {all} reads");
    assert_restores_everything(&bucket, &db);
}

// --------------------------------------------------- every crash and every fault

/// One node's life against `bucket`: quiet commits, bursts that seal segments, and a cadence
/// that rolls the generation twice. Returns what the archive last said it held.
fn life(db: &mut Db, bucket: &Bucket) -> Option<u64> {
    let mut arc = Archive::open(cadence(60), db).unwrap();
    let mut at = 0;
    let mut held = None;
    for n in [1, 1, 30, 2, 45, 60, 1, 1, 20] {
        write_records_at(db, at, n);
        at += n;
        settle(&mut arc, db, bucket);
        held = held.max(arc.archived_through());
        if bucket.state().dead {
            break;
        }
    }
    held
}

#[test]
fn a_fault_at_any_store_operation_loses_nothing() {
    let clean = Bucket::default();
    life(&mut small_db(&world()), &clean);
    let ops = clean.state().ops;
    let kinds = |needle: &str| clean.state().puts.iter().any(|k| k.contains(needle));
    assert!(
        kinds("/segments/") && kinds("/snapshot/meta") && !clean.state().deletes.is_empty(),
        "the script never reached a segment, a snapshot or a delete: {:?}",
        clean.state().puts
    );
    assert!(manifest(&clean).unwrap().generation >= 2);

    for op in 1..=ops {
        for fault in [
            Fault::Refused,
            Fault::LostAck,
            Fault::DiesBefore,
            Fault::DiesAfter,
        ] {
            let at = format!("{fault:?} at operation {op} of {ops}");
            let mut db = small_db(&world());
            let bucket = Bucket::with_fault(op, fault);
            let held = life(&mut db, &bucket);

            // A PUT that failed is repeated under the same key, whether or not it had arrived. A
            // guard: that was so before a key had a checksum in it, too.
            if clean.state().put_ops.contains(&op) && !bucket.state().dead {
                assert!(bucket.contents() == clean.contents(), "{at}");
            }

            // The machine is lost here. The bucket gives back everything the archive said it
            // held, and exactly the state at the seq it gives back.
            if manifest(&bucket).is_some() {
                let (report, rows) = restored(&bucket);
                assert!(
                    Some(report.applied_seq) >= held,
                    "{at}: held {held:?}, restored {}",
                    report.applied_seq
                );
                assert_eq!(rows, source_at(&db, report.applied_seq), "{at}");
            } else {
                assert_eq!(held, None, "{at}");
            }

            // Or it isn't: the process restarts on the same directory and goes on.
            let bucket = bucket.revive();
            let mut arc = Archive::open(cadence(60), &mut db).unwrap();
            let next = db.last_applied().unwrap() + 1;
            write_records_at(&mut db, next, 3);
            settle(&mut arc, &db, &bucket);
            assert!(!arc.stopped(), "{at}");
            assert_restores_everything(&bucket, &db);
        }
    }
}

// ----------------------------------------------------------------- two histories

/// A node that committed `records` records and archived them, the first in a snapshot and the rest
/// in tail spans of 7, and then went away. Everything here is deterministic, so the directory
/// `node(22)` leaves is the one `node(29)` had one manifest before its last.
fn node(records: u64) -> (Sim, Bucket) {
    node_committing(records, write_records_at)
}

fn node_committing(records: u64, commit: fn(&mut Db, u64, u64)) -> (Sim, Bucket) {
    let sim = world();
    let mut db = small_db(&sim);
    let bucket = Bucket::default();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    let mut at = 0;
    while at < records {
        let n = if at == 0 { 1 } else { 7.min(records - at) };
        commit(&mut db, at, n);
        settle(&mut arc, &db, &bucket);
        at += n;
    }
    assert_eq!(archived_frontier(&bucket), records - 1);
    (sim, bucket)
}

/// A bucket holding a node's first `records` commits. The directory that wrote it is gone.
fn bucket_of(records: u64) -> Bucket {
    node(records).1
}

/// The same directory after the process that had it open is gone.
fn reopen(sim: &Sim) -> Db {
    sim.restart_process();
    small_db(sim)
}

/// Commits that differ from `write_records_at`'s at the same seqs.
fn write_other_records(db: &mut Db, from: u64, n: u64) {
    for i in from..from + n {
        db.transact(|tx| -> Result<(), std::convert::Infallible> {
            tx.put(&Rec {
                id: Id::from_raw(i),
                value: i + 1_000,
            });
            Ok(())
        })
        .unwrap();
    }
}

/// Opens an archive on `db` over `bucket`, lets the node commit past the bucket's end, and
/// returns the refusal. The bucket must not have changed by one byte.
#[track_caller]
fn refusal(db: &mut Db, bucket: &Bucket) -> String {
    let before = bucket.contents();
    let mut arc = Archive::open(cadence(5), db).unwrap();
    let mut notice = None;
    for i in 0..400 {
        if i % 4 == 0 {
            let next = db.last_applied().map_or(0, |l| l + 1);
            write_other_records(db, next, 1);
        }
        arc.catch_up();
        if let Err(e) = arc.step(db, bucket) {
            assert!(notice.is_none(), "a second error after {notice:?}: {e}");
            notice = Some(e.to_string());
        }
    }
    assert!(
        arc.stopped(),
        "the archive went on, and holds {:?}",
        arc.archived_through()
    );
    assert!(
        bucket.contents() == before,
        "the bucket changed: {:?} written, {:?} deleted",
        bucket.state().puts,
        bucket.state().deletes
    );
    assert_eq!(
        db.retention_floor(),
        u64::MAX,
        "a stopped archive holds no log"
    );
    notice.expect("stopped without a word")
}

/// The archive's record, in the data directory, of what it has written.
const RECEIPT: &str = "tables.redb.archive";

/// One of its two halves, with the checksum it ends in.
const RECEIPT_HALF: usize = 76;

fn receipt_turn(half: &[u8]) -> u64 {
    u64::from_le_bytes(half[3..11].try_into().unwrap())
}

/// Puts one directory's receipt in another: what a disk that lost part of the log leaves, or
/// somebody who copied an older log over a newer one.
fn give_receipt(from: &Sim, to: &Sim) {
    let theirs = from.disk().open(RECEIPT).unwrap();
    let mut bytes = vec![0; theirs.len().unwrap() as usize];
    theirs.read_at(0, &mut bytes).unwrap();
    let ours = to.disk().open(RECEIPT).unwrap();
    ours.write_at(0, &bytes).unwrap();
    ours.sync().unwrap();
    to.disk().sync_dir(RECEIPT).unwrap();
}

#[test]
fn a_log_that_lost_its_tail_stops_the_archive_and_the_bucket_is_untouched() {
    let (owner, bucket) = node(30);
    for kept in [0, 1, 2, 15, 29] {
        let sim = world();
        let mut db = small_db(&sim);
        write_records_at(&mut db, 0, kept);
        give_receipt(&owner, &sim);
        let text = refusal(&mut db, &bucket.revive());
        for needle in ["seq 29", PREFIX, "restore", "prefix"] {
            assert!(text.contains(needle), "no {needle:?} in: {text}");
        }
        let ended = match kept {
            0 => "empty".to_string(),
            _ => format!("ended at seq {}", kept - 1),
        };
        assert!(
            text.contains(&ended),
            "it must name where this log ended: {text}"
        );
    }
}

/// The disaster itself: the machine is gone, and the app starts on an empty directory with the
/// same flags before anyone has run `restore`.
#[test]
fn an_empty_directory_never_replaces_the_only_backup() {
    let bucket = bucket_of(30);
    let mut db = small_db(&world());
    let text = refusal(&mut db, &bucket);
    for needle in ["no receipt", RECEIPT, "not been restored", "restore --from"] {
        assert!(text.contains(needle), "no {needle:?} in: {text}");
    }
    let (report, rows) = restored(&bucket);
    assert_eq!(report.applied_seq, 29);
    let mut original = small_db(&world());
    write_records_at(&mut original, 0, 30);
    assert_eq!(rows, logical_rows(&original));
}

#[test]
fn a_log_that_ran_on_without_its_archive_stops_it() {
    // Past the bucket's end, so only the checksum of the record there tells the two apart. A
    // bucket with a chain, and one with nothing but a snapshot.
    for (records, same) in [(30, 15), (1, 0)] {
        let (owner, bucket) = node(records);
        let sim = world();
        let mut db = small_db(&sim);
        write_records_at(&mut db, 0, same);
        write_other_records(&mut db, same, 30);
        give_receipt(&owner, &sim);
        let text = refusal(&mut db, &bucket);
        let differs = format!("different record at seq {}", records - 1);
        assert!(text.contains(&differs), "{text}");
    }
}

/// The store is unreachable at the start, so the node commits past the bucket's end before the
/// archive can look at it, and its record there happens to be identical. Where the log ended
/// when the archive opened still tells them apart.
#[test]
fn a_cut_log_that_caught_up_before_the_bucket_answered_is_still_refused() {
    let (owner, bucket) = node(30);
    let before = bucket.contents();
    let sim = world();
    let mut db = small_db(&sim);
    write_records_at(&mut db, 0, 15);
    give_receipt(&owner, &sim);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    write_other_records(&mut db, 15, 14);
    write_records_at(&mut db, 29, 5);
    for _ in 0..200 {
        arc.catch_up();
        let _ = arc.step(&db, &bucket);
    }
    assert!(arc.stopped() && bucket.contents() == before);
}

/// The store stays away until the log has dropped the seq as well. Nothing about that comparison
/// needs the store, so it is made first, while the log can still answer.
#[test]
fn a_log_that_ran_on_is_refused_however_late_the_bucket_answers() {
    let (owner, bucket) = node(30);
    let before = bucket.contents();
    let sim = world();
    let mut db = small_db(&sim);
    write_records_at(&mut db, 0, 15);
    write_other_records(&mut db, 15, 30);
    give_receipt(&owner, &sim);
    bucket.state().down_until = Some((sim.clock(), u64::MAX));
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    let mut step = |db: &Db| {
        arc.catch_up();
        let _ = arc.step(db, &bucket);
        arc.stopped()
    };
    while db.log_base() <= 29 {
        let next = db.last_applied().unwrap() + 1;
        assert!(next < 5_000, "the log is held at {}", db.log_base());
        write_other_records(&mut db, next, 10);
        for _ in 0..10 {
            step(&db);
        }
        db.checkpoint().unwrap();
    }
    bucket.state().down_until = None;
    let stopped = (0..400).any(|_| step(&db));
    assert!(stopped && bucket.contents() == before);
}

#[test]
fn a_restart_on_the_same_history_continues_the_generation() {
    // Exactly what the bucket holds, and a log that is ahead of it.
    for extra in [0, 25] {
        let (sim, bucket) = node(30);
        let before = manifest(&bucket).unwrap();
        let mut db = reopen(&sim);
        write_records_at(&mut db, 30, extra);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        write_records_at(&mut db, 30 + extra, 4);
        settle(&mut arc, &db, &bucket);
        let after = manifest(&bucket).unwrap();
        assert_eq!(after.generation, before.generation);
        assert_eq!(after.segments[..before.segments.len()], before.segments[..]);
        assert_restores_everything(&bucket, &db);
    }
}

/// `restore`, start the node there, and keep the prefix: the bucket goes on as one history.
#[test]
fn a_restored_node_continues_the_archive_it_came_from() {
    for records in [1, 30] {
        let bucket = bucket_of(records);
        let sim = fresh_sim();
        run_restore(&bucket, &sim, restore_opts()).unwrap();
        for round in 0..2 {
            let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
            let mut arc = Archive::open(cadence(0), &mut db).unwrap();
            write_records_at(&mut db, records + round * 5, 5);
            settle(&mut arc, &db, &bucket);
            assert_eq!(manifest(&bucket).unwrap().generation, 0, "round {round}");
            assert_restores_everything(&bucket, &db);
        }
    }
}

/// What the refusal tells the operator to do, done: restore, start there, keep the prefix. A guard:
/// it passes without any of the ownership checks, and fails when one of them is too strict.
#[test]
fn after_a_stop_a_restored_directory_carries_on_with_the_same_prefix() {
    let bucket = bucket_of(30);
    let mut cut = small_db(&world());
    write_records_at(&mut cut, 0, 15);
    refusal(&mut cut, &bucket);
    drop(cut);

    let sim = fresh_sim();
    run_restore(&bucket, &sim, restore_opts()).unwrap();
    let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
    assert_eq!(db.last_applied(), Some(29));
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    write_records_at(&mut db, 30, 5);
    settle(&mut arc, &db, &bucket);
    assert!(!arc.stopped());
    assert_eq!(manifest(&bucket).unwrap().generation, 0);
    assert_restores_everything(&bucket, &db);
}

// ------------------------------------------------------- whose backup is it

/// Runs an archive on `db` for `steps` steps with a commit now and then, whatever it answers.
fn run_on(db: &mut Db, bucket: &Bucket, steps: usize) -> Archive {
    // Whatever the last process was waiting for went with it.
    bucket.state().in_flight = None;
    let mut arc = Archive::open(cadence(5), db).unwrap();
    for i in 0..steps {
        if i % 4 == 0 {
            let next = db.last_applied().map_or(0, |l| l + 1);
            write_other_records(db, next, 1);
        }
        arc.catch_up();
        let _ = arc.step(db, bucket);
    }
    arc
}

/// Commits past `seq` and checkpoints, as an app does by itself every few thousand records, until
/// the log no longer holds `seq`.
fn outgrow(db: &mut Db, seq: u64) {
    while db.log_base() <= seq {
        let next = db.last_applied().map_or(0, |l| l + 1);
        write_other_records(db, next, 40);
        db.checkpoint().unwrap();
        assert!(next < 5_000, "the log is held at {}", db.log_base());
    }
}

/// The whole sequence that loses a backup. A replacement starts on an empty directory and its
/// archive stops. The app goes on serving, its log passes the bucket's last seq, and checkpoints
/// drop the segment that held it, so there is nothing left to compare. Then a supervisor
/// restarts it, twice.
#[test]
fn a_stopped_archive_stays_stopped_after_its_log_has_outgrown_the_backup() {
    for kept in [0, 15] {
        let (owner, bucket) = node(30);
        let before = bucket.contents();
        let sim = world();
        let mut db = small_db(&sim);
        write_records_at(&mut db, 0, kept);
        if kept > 0 {
            // Not another machine but this one, with part of its log gone.
            give_receipt(&owner, &sim);
        }
        let arc = run_on(&mut db, &bucket, 200);
        assert!(arc.stopped(), "kept {kept}: the first run");
        outgrow(&mut db, 29);
        drop((arc, db));

        for restart in 1..=3 {
            let mut db = reopen(&sim);
            assert!(db.log_base() > 29, "the log can still be compared");
            let arc = run_on(&mut db, &bucket, 400);
            assert!(
                arc.stopped() && bucket.contents() == before,
                "kept {kept}, restart {restart}: stopped {}, {:?} deleted",
                arc.stopped(),
                bucket.state().deletes
            );
            drop((arc, db));
        }
        // And the backup is still one.
        assert_eq!(restored(&bucket).0.applied_seq, 29);
    }
}

/// The same, and the store can't be reached for the whole of the first run, so no archive has
/// ever looked at the bucket and stopped.
#[test]
fn a_replacement_that_never_reached_its_bucket_is_still_refused_later() {
    let bucket = bucket_of(30);
    let before = bucket.contents();
    let sim = world();
    let mut db = small_db(&sim);
    bucket.state().down_until = Some((sim.clock(), u64::MAX));
    drop(run_on(&mut db, &bucket, 200));
    outgrow(&mut db, 29);
    drop(db);

    bucket.state().down_until = None;
    let mut db = reopen(&sim);
    let arc = run_on(&mut db, &bucket, 400);
    assert!(arc.stopped() && bucket.contents() == before);
}

/// The smallest rollback there is: the directory is as it was one manifest ago, so everything it
/// knows about the bucket was true then.
#[test]
fn a_directory_rolled_back_by_one_manifest_never_replaces_the_backup() {
    let (sim, stale) = node(22);
    let (_, bucket) = node(29);
    let one_less = manifest(&stale).unwrap().segments;
    let now = manifest(&bucket).unwrap().segments;
    assert_eq!(one_less[..], now[..now.len() - 1]);

    let before = bucket.contents();
    let mut db = reopen(&sim);
    let arc = run_on(&mut db, &bucket, 200);
    assert!(arc.stopped() && bucket.contents() == before);
    outgrow(&mut db, 28);
    drop((arc, db));
    for _ in 0..2 {
        let mut db = reopen(&sim);
        let arc = run_on(&mut db, &bucket, 400);
        assert!(arc.stopped() && bucket.contents() == before);
    }
}

/// A directory whose log lost everything from `kept` on, while its receipt stayed. The app then ran
/// without its archive until a checkpoint had dropped the newest record the receipt names, `past`.
/// `kept` 0 is also another node's directory with this receipt copied in.
fn lost_its_tail_and_ran_on(owner: &Sim, kept: u64, past: u64) -> Sim {
    let sim = world();
    let mut db = small_db(&sim);
    write_records_at(&mut db, 0, kept);
    give_receipt(owner, &sim);
    drop(db);
    let mut db = reopen(&sim);
    outgrow(&mut db, past);
    sim
}

/// The archive is switched on again, and neither the log nor the bucket can show the loss. The
/// bucket holds the only copy of what the log lost.
#[test]
fn a_log_that_can_no_longer_be_compared_never_costs_the_backup() {
    for kept in [0, 15] {
        let (owner, bucket) = node(30);
        let before = bucket.contents();
        let sim = lost_its_tail_and_ran_on(&owner, kept, 29);
        for start in 1..=2 {
            let mut db = reopen(&sim);
            assert!(db.log_base() > 29, "the log can still be compared");
            let arc = run_on(&mut db, &bucket, 400);
            assert!(
                arc.stopped() && bucket.contents() == before,
                "kept {kept}, start {start}: the bucket is at generation {:?}, and {:?} are deleted",
                manifest(&bucket).map(|m| m.generation),
                bucket.state().deletes
            );
        }
        assert_eq!(restored(&bucket).0.applied_seq, 29);
    }
}

/// The same, and the log starts at the very next seq. So the backup looks as if it could simply go
/// on, and would hold the start of one history and the end of another.
#[test]
fn a_log_that_starts_right_after_the_backup_does_not_extend_it() {
    // Where this log starts once it has dropped seq 29. A backup that ends just below that comes
    // from a node that got as far.
    let base = {
        let (owner, _) = node(30);
        reopen(&lost_its_tail_and_ran_on(&owner, 15, 29)).log_base()
    };
    let (owner, bucket) = node(base);
    let before = bucket.contents();
    let sim = lost_its_tail_and_ran_on(&owner, 15, base - 1);
    let mut db = reopen(&sim);
    assert_eq!(db.log_base(), base, "the case is about the next seq");

    // No cadence, so nothing but the archive's own start decides about the generation.
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    for _ in 0..400 {
        arc.catch_up();
        let _ = arc.step(&db, &bucket);
    }
    let (report, rows) = restored(&bucket);
    let mut lost = small_db(&world());
    write_records_at(&mut lost, 0, base);
    assert!(
        rows == logical_rows(&lost),
        "generation {:?} went on through seq {}, over the records of another history",
        manifest(&bucket).map(|m| m.generation),
        report.applied_seq
    );
    assert!(arc.stopped() && bucket.contents() == before);
}

/// Nothing was lost here: the archive was only switched off, until its log had dropped the last
/// record it shares with the backup. But that is all there is to see in the two tests above as
/// well. So it stops too, and says why, and with a new prefix it goes on beside the old backup.
#[test]
fn an_archive_that_was_off_until_its_log_moved_on_needs_a_new_prefix() {
    let (sim, bucket) = node(30);
    let old = bucket.contents();
    let mut db = reopen(&sim);
    outgrow(&mut db, 29);
    let base = db.log_base();
    drop(db);

    for start in 1..=2 {
        let mut db = reopen(&sim);
        let text = refusal(&mut db, &bucket);
        let starts = format!("this log now starts at seq {base}");
        for needle in ["seq 29", &starts, "without the archive", NEW_PREFIX] {
            assert!(
                text.contains(needle),
                "start {start}: no {needle:?} in: {text}"
            );
        }
    }

    let mut db = reopen(&sim);
    let cfg = ArchiveConfig {
        prefix: "node-a-2".to_string(),
        ..cadence(0)
    };
    let mut arc = Archive::open(cfg, &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    let now = bucket.contents();
    assert!(old.iter().all(|(key, bytes)| now.get(key) == Some(bytes)));
    let dst = fresh_sim();
    let opts = RestoreOpts {
        prefix: "node-a-2".to_string(),
        ..restore_opts()
    };
    run_restore(&bucket.revive(), &dst, opts).unwrap();
    let copy = Db::open(Box::new(dst.disk()), restore_cfg(), restore_schema()).unwrap();
    assert_eq!(logical_rows(&copy), logical_rows(&db));
}

/// The power goes at the first manifest, so nobody has heard that there is a backup. The receipt was
/// written first and names it. The next start goes on by itself, whether the manifest arrived or not.
/// After a time without the archive that is long enough, it stops like any other, and leaves what is
/// there alone. If nothing is, that is one new prefix too many, but only the bucket could tell.
#[test]
fn a_first_backup_whose_answer_never_came_counts_like_any_other() {
    for (arrived, off) in [(false, false), (true, false), (false, true), (true, true)] {
        let case = format!("the manifest arrived: {arrived}, then off: {off}");
        let sim = world();
        let bucket = Bucket::default();
        bucket.state().power = Some(PowerCut {
            skip: 0,
            after: arrived,
        });
        let mut db = small_db(&sim);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        write_records_at(&mut db, 0, 1);
        for _ in 0..100 {
            if bucket.state().power_out.is_some() {
                break;
            }
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
        }
        assert!(bucket.state().power_out.is_some(), "{case}: no manifest");
        assert_eq!(arc.archived_through(), None, "{case}");
        sim.crash_disk_now();
        drop((arc, db));
        sim.restart();

        let bucket = bucket.revive();
        assert_eq!(manifest(&bucket).is_some(), arrived, "{case}");
        if !off {
            assert_goes_on(&sim, &bucket, &case);
            continue;
        }
        outgrow(&mut reopen(&sim), 0);
        let text = refusal(&mut reopen(&sim), &bucket);
        assert!(text.contains("without the archive"), "{case}: {text}");
    }
}

/// The other side of the three above. With its archive on, a node's log never drops the record that
/// the next start compares, so no restart needs a person: not after a busy hour, not in the middle
/// of a snapshot, and not after an outage that the log couldn't wait for.
///
/// The app commits and checkpoints all the time, and the process dies every `life` steps. A third of
/// the way in the store goes away, failing or silent, for long enough to break the chain. `late` is a
/// death right after a checkpoint, before the archive has taken another step.
#[test]
fn a_node_that_dies_with_its_archive_on_goes_on_by_itself() {
    let ends = [(false, false), (false, true), (true, false), (true, true)];
    let lives = (5..230).step_by(19);
    for (life, (silent, late)) in lives.flat_map(|n| ends.map(|end| (n, end))) {
        let sim = world();
        let bucket = Bucket::default();
        let cfg = || archive_config_bounded(90, 8 << 20, 2);
        let mut db = small_db(&sim);
        let mut arc = Archive::open(cfg(), &mut db).unwrap();
        let dies_and_starts = |db: Db, arc: Archive, i: u64| {
            drop((arc, db));
            bucket.state().in_flight = None;
            if i.is_multiple_of(2) {
                sim.crash_disk_now();
                sim.restart();
            }
            let mut db = reopen(&sim);
            let arc = Archive::open(cfg(), &mut db).unwrap();
            (db, arc)
        };
        let mut gaps = 0;
        for i in 0..900 {
            match i {
                300 if silent => bucket.state().dead = true,
                300 => bucket.state().down_until = Some((sim.clock(), u64::MAX)),
                600 => {
                    bucket.state().dead = false;
                    bucket.state().down_until = None;
                }
                _ => {}
            }
            let dies = i > 0 && i % life == 0;
            if dies && !late {
                (db, arc) = dies_and_starts(db, arc, i);
            }
            write_records_at(&mut db, i * 2, 2);
            if i % 4 == 0 || (dies && late) {
                db.checkpoint().unwrap();
            }
            if dies && late {
                (db, arc) = dies_and_starts(db, arc, i);
            }
            arc.catch_up();
            let was = arc.gapped();
            let said = arc.step(&db, &bucket);
            gaps += usize::from(arc.gapped() && !was);
            assert!(
                !arc.stopped(),
                "a life of {life} steps, silent {silent}, late {late}: stopped at step {i}: {said:?}"
            );
        }
        // A silent store's gap is only declared once it answers, and a short life sees none.
        assert!(
            gaps > 0 || silent || life < 140,
            "a life of {life} steps, and the outage broke no chain"
        );
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
        db.checkpoint().unwrap();
        let end = db.last_applied().unwrap();
        assert!(
            db.log_base() + 300 > end,
            "the log is held from seq {} with {end} applied",
            db.log_base()
        );
    }
}

/// The moment in which it used to go wrong: whole segments are shipped, a checkpoint drops them, and
/// the process dies before it ships anything else. The last record it shipped is still there.
#[test]
fn a_node_that_dies_right_after_its_log_dropped_shipped_segments_goes_on() {
    for power_loss in [false, true] {
        let sim = world();
        let bucket = Bucket::default();
        let mut db = small_db(&sim);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        write_records_at(&mut db, 0, 1);
        settle(&mut arc, &db, &bucket);
        drop(arc);
        // Without permission for a tail span it ships whole segments, and then waits.
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        write_records_at(&mut db, 1, 200);
        for _ in 0..2_000 {
            arc.step(&db, &bucket).unwrap();
        }
        let archived = arc.archived_through().unwrap();
        write_records_at(&mut db, 201, 200);
        db.checkpoint().unwrap();
        let base = db.log_base();
        assert!(0 < base && base <= archived, "{base}, {archived} archived");
        drop((arc, db));
        if power_loss {
            sim.crash_disk_now();
            sim.restart();
        }
        assert_goes_on(&sim, &bucket, &format!("power loss: {power_loss}"));
        assert_eq!(manifest(&bucket).unwrap().generation, 0, "it began again");
    }
}

/// A snapshot holds what the chain before it never shipped. So the log lets go of that when the
/// snapshot begins and not when it has arrived, and stays comparable all the same.
#[test]
fn a_snapshot_taken_late_frees_the_log_and_leaves_it_comparable() {
    let (sim, bucket) = node(30);
    let mut db = reopen(&sim);
    let mut arc = Archive::open(cadence(60), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    // Half a dozen segments that no chain will ever ship, and the snapshot's first object hangs.
    write_records_at(&mut db, 30, 250);
    bucket.state().dead = true;
    for _ in 0..20 {
        arc.catch_up();
        arc.step(&db, &bucket).unwrap();
    }
    db.checkpoint().unwrap();
    assert!(!arc.gapped() && bucket.state().in_flight.is_some());
    assert!(
        db.log_base() > 150,
        "the log is held from seq {}",
        db.log_base()
    );
    drop((arc, db));

    let bucket = bucket.revive();
    let mut db = reopen(&sim);
    let mut arc = Archive::open(cadence(60), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    assert_restores_everything(&bucket, &db);
}

/// The same at the first backup, before any receipt names a record for the log to keep. The store
/// goes silent at one operation, the log can't wait for it, and the process dies a few steps after
/// the answer. What the receipt then names must still be there.
///
/// A frame is 48 bytes, so a segment of 2 KiB holds 42 records and a burst of 100 seals two or three.
/// With a bound of 2 the log keeps the record for six, so one burst between two steps is never too long,
/// and four of them without an answer are always a gap.
#[test]
fn a_first_backup_that_the_log_outran_leaves_it_comparable() {
    let mut hung = 0;
    let mut gaps = 0;
    for (hang_at, steps) in (1..=8).flat_map(|h| (0..8).map(move |s| (h, s))) {
        let sim = world();
        let bucket = Bucket::default();
        let mut db = small_db(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        write_records_at(&mut db, 0, 1);
        for _ in 0..100 {
            if bucket.state().ops == hang_at {
                break;
            }
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
        }
        if bucket.state().in_flight.is_none() {
            assert!(manifest(&bucket).is_some(), "it never got to {hang_at}");
            continue;
        }
        hung += 1;
        let burst = |db: &mut Db| {
            let sealed = seals(db, 100);
            assert!((2..=3).contains(&sealed), "a burst sealed {sealed}");
            db.checkpoint().unwrap();
        };
        bucket.state().dead = true;
        for _ in 0..4 {
            burst(&mut db);
            arc.step(&db, &bucket).unwrap();
        }
        bucket.state().dead = false;
        for _ in 0..steps {
            arc.catch_up();
            let _ = arc.step(&db, &bucket);
            gaps += usize::from(arc.gapped());
            burst(&mut db);
        }
        drop((arc, db));
        bucket.state().in_flight = None;

        let mut db = reopen(&sim);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        for _ in 0..20 {
            arc.catch_up();
            let said = arc.step(&db, &bucket);
            assert!(
                !arc.stopped(),
                "silent at operation {hang_at}, dead {steps} steps after it answered: {said:?}"
            );
        }
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
    }
    // The look at the bucket, a batch, the meta, the look before the manifest, and the manifest.
    assert!(hung >= 5 * 8, "only {hung} runs had an operation to hang");
    assert!(gaps > 0, "no run got to a gap");
}

/// The bound on the log it holds may cost an archive its chain, but not the comparison: that comes
/// first, however much is committed between two steps. Nor does it cost the next start its own,
/// whichever step this one dies after.
///
/// 42 records to a segment, as above, so a burst of 200 seals four or five. With a bound of 4 the log
/// keeps the record for ten. Two bursts are more than the bound, and the second step declares a gap. A
/// third one makes it 630 records and 14 sealed segments, so that step has to name a later record.
#[test]
fn bursts_between_the_first_steps_leave_the_log_comparable() {
    let mut gaps = 0;
    for steps in 0..6 {
        let (sim, bucket) = node(30);
        let mut db = reopen(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 4), &mut db).unwrap();
        let burst = |db: &mut Db| {
            let sealed = seals(db, 200);
            assert!((4..=5).contains(&sealed), "a burst sealed {sealed}");
            db.checkpoint().unwrap();
        };
        for _ in 0..steps {
            burst(&mut db);
            arc.catch_up();
            let said = arc.step(&db, &bucket);
            assert!(!arc.stopped(), "{steps} steps: {said:?}");
            gaps += usize::from(arc.gapped());
        }
        burst(&mut db);
        drop((arc, db));
        bucket.state().in_flight = None;

        let mut db = reopen(&sim);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
    }
    assert!(gaps > 0, "no run got to a gap");
}

/// The step that declares a gap is the last one before the process dies, and a checkpoint comes in
/// between. More segments lie above the last archived record than the log keeps for it, so that step
/// has to have moved on to a later one.
#[test]
fn a_node_that_dies_right_after_a_gap_goes_on() {
    for power_loss in [false, true] {
        let sim = world();
        let bucket = Bucket::default();
        let mut db = small_db(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        for (from, n) in [(0, 1), (1, 5)] {
            write_records_at(&mut db, from, n);
            settle(&mut arc, &db, &bucket);
        }
        bucket.state().down_until = Some((sim.clock(), u64::MAX));
        // The outage. 42 records to a segment make it seven, and with a bound of 2 the log keeps the
        // record for six.
        let mut sealed = 0;
        while !arc.gapped() {
            assert!(sealed < 20, "no gap after {sealed} segments");
            sealed += seals(&mut db, if sealed == 0 { 300 } else { 1 });
            arc.catch_up();
            let _ = arc.step(&db, &bucket);
        }
        assert!(sealed > 6, "only {sealed} segments lie above the record");
        db.checkpoint().unwrap();
        assert!(db.log_base() > 5, "the log dropped nothing");
        drop((arc, db));
        bucket.state().down_until = None;
        if power_loss {
            sim.crash_disk_now();
            sim.restart();
        }
        assert_goes_on(&sim, &bucket, &format!("power loss: {power_loss}"));
    }
}

/// A gap is declared when more segments than the bound lie above the last record archived, and it is
/// the step that has to name a later one in the receipt. That can fail as well. The log goes on
/// keeping the old record then, for as many segments again, and the notice says both.
///
/// With a bound of 2 that is six in all. The 256 records here fill six segments and begin a seventh:
/// three are sealed at the gap, and three after it.
#[test]
fn a_gap_that_cannot_move_the_receipt_on_still_keeps_the_record() {
    let sim = world();
    let bucket = Bucket::default();
    let (mut db, fault) = db_without_receipt(&sim);
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    for (from, n) in [(0, 1), (1, 5)] {
        write_records_at(&mut db, from, n);
        settle(&mut arc, &db, &bucket);
    }
    assert!(seals(&mut db, 150) > 2, "that is not a gap");
    fault.store(REFUSES, Ordering::Relaxed);
    let said = arc.step(&db, &bucket).unwrap_err().to_string();
    assert!(arc.gapped());
    // The second that the kernel waits after an error, on a busy app.
    let sealed = seals(&mut db, 100);
    assert!((2..=3).contains(&sealed), "sealed {sealed}");
    db.checkpoint().unwrap();
    drop((arc, db));
    assert_goes_on(&sim, &bucket, "died a second after the gap");
    for needle in ["pin_segments = 2", "the receipt can't be written"] {
        assert!(said.contains(needle), "no {needle:?} in: {said}");
    }
}

/// A disk that keeps the log, and from some moment on not the receipt.
struct NoReceiptDisk {
    inner: SimDisk,
    fault: Arc<AtomicU64>,
}

const WRITES: u64 = 0;
const REFUSES: u64 = 1;
/// What was written is on the disk, and its sync fails all the same.
const SYNC_FAILS: u64 = 2;
/// A read fails, with an error that a disk may use for anything it can't do.
const UNSUPPORTED: u64 = 3;
/// The next write lands, and those after it are refused.
const ONE_MORE: u64 = 4;

struct NoReceiptFile {
    inner: Box<dyn File>,
    fault: Arc<AtomicU64>,
}

impl Disk for NoReceiptDisk {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        let inner = self.inner.open(path)?;
        if path != RECEIPT {
            return Ok(inner);
        }
        let fault = Arc::clone(&self.fault);
        Ok(Box::new(NoReceiptFile { inner, fault }))
    }
    fn remove(&self, path: &str) -> io::Result<()> {
        self.inner.remove(path)
    }
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.inner.list(prefix)
    }
    fn sync_dir(&self, prefix: &str) -> io::Result<()> {
        self.inner.sync_dir(prefix)
    }
}

impl File for NoReceiptFile {
    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        if self.fault.load(Ordering::Relaxed) == UNSUPPORTED {
            return Err(io::ErrorKind::Unsupported.into());
        }
        self.inner.read_at(offset, out)
    }
    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        if self.fault.load(Ordering::Relaxed) == REFUSES {
            return Err(io::Error::other("the receipt can't be written"));
        }
        self.inner.write_at(offset, data)?;
        if self.fault.load(Ordering::Relaxed) == ONE_MORE {
            self.fault.store(REFUSES, Ordering::Relaxed);
        }
        Ok(())
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.inner.set_len(len)
    }
    fn sync(&self) -> io::Result<()> {
        self.inner.sync()?;
        if self.fault.load(Ordering::Relaxed) == SYNC_FAILS {
            return Err(io::Error::other("the receipt can't be synced"));
        }
        Ok(())
    }
}

/// A database whose disk does with the receipt what the number says.
fn db_without_receipt(sim: &Sim) -> (Db, Arc<AtomicU64>) {
    let fault = Arc::new(AtomicU64::new(WRITES));
    let disk = NoReceiptDisk {
        inner: sim.disk(),
        fault: Arc::clone(&fault),
    };
    (small_db_on(Box::new(disk)), fault)
}

/// The next start goes on from the backup, and completes it.
#[track_caller]
fn assert_goes_on(sim: &Sim, bucket: &Bucket, case: &str) {
    bucket.state().in_flight = None;
    let mut db = reopen(sim);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    for _ in 0..40 {
        arc.catch_up();
        let said = arc.step(&db, bucket);
        assert!(!arc.stopped(), "{case}: stopped: {said:?}");
    }
    settle(&mut arc, &db, bucket);
    assert_restores_everything(bucket, &db);
}

/// The log of a directory restored from a snapshot alone begins right after it. The snapshot's last
/// record is in no log then, and only the store knows its checksum. So the first backup there has to
/// land before anything is committed, and the start after it has to know its log. It is what a small
/// app brings along from 0.8.
#[test]
fn a_restored_snapshot_is_backed_up_before_the_first_commit() {
    for (from_0_8, prefix) in [(false, "fresh"), (true, "fresh"), (true, PREFIX)] {
        let case = format!("from 0.8: {from_0_8}, prefix {prefix}");
        let (_, bucket) = node(1);
        assert!(manifest(&bucket).unwrap().segments.is_empty(), "{case}");
        if from_0_8 {
            as_0_8_0_wrote_it(&bucket, false);
        }
        let sim = fresh_sim();
        run_restore(&bucket, &sim, restore_opts()).unwrap();
        let cfg = || ArchiveConfig {
            prefix: prefix.to_string(),
            ..cadence(0)
        };
        let opts = || RestoreOpts {
            prefix: prefix.to_string(),
            ..restore_opts()
        };
        let open = || Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();

        let mut db = open();
        let mut arc = Archive::open(cfg(), &mut db).unwrap();
        for _ in 0..200 {
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
        }
        let asked = bucket.state().ops;
        assert!(arc.idle(), "{case}: still at it after {asked} operations");
        let landed = bucket.contents()[&manifest_key(prefix)].clone();
        let landed = Manifest::decode(&landed).unwrap();
        assert!(landed.checksum.is_some(), "{case}: 0.8 wrote the last one");
        assert_eq!(landed.applied_seq, 0, "{case}");
        let dst = fresh_sim();
        let report = run_restore(&bucket.revive(), &dst, opts()).unwrap();
        assert_eq!(report.applied_seq, 0, "{case}");
        drop((arc, db));

        sim.restart_process();
        let mut db = open();
        let mut arc = Archive::open(cfg(), &mut db).unwrap();
        write_records_at(&mut db, 1, 5);
        settle(&mut arc, &db, &bucket);
        assert!(!arc.stopped(), "{case}");
        let dst = fresh_sim();
        let report = run_restore(&bucket.revive(), &dst, opts()).unwrap();
        assert_eq!(report.applied_seq, 5, "{case}");
    }
}

/// The limit on what the log keeps for the next start's comparison is tested here and in the four
/// tests with `gap`, `first_receipt` and `repaired` in their names. **The convergence tests say nothing
/// about it.** Nothing in their universes calls `checkpoint`, and the 4,096 commits after which one
/// happens by itself are never reached (815 was the most in 2,000 of them), so their logs are never cut.
///
/// The log keeps the record that the receipt names until the receipt names a later one. With a
/// receipt that can't be written that would be for ever, and a full disk stops the app. So it is held
/// for 2 × (`pin_segments` + 1) segments, counted from its own, and then let go. Once the receipt can
/// be written again, the archive goes on by itself, and so does the next start.
#[test]
fn a_receipt_that_cannot_be_written_does_not_hold_the_log() {
    for broken in [REFUSES, SYNC_FAILS] {
        let sim = world();
        let bucket = Bucket::default();
        let (mut db, fault) = db_without_receipt(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        for (from, n) in [(0, 1), (1, 5)] {
            write_records_at(&mut db, from, n);
            settle(&mut arc, &db, &bucket);
        }
        fault.store(broken, Ordering::Relaxed);
        let mut longest = 0;
        for i in 0..1_000 {
            write_records_at(&mut db, 6 + i, 1);
            if i % 40 == 0 {
                db.checkpoint().unwrap();
            }
            arc.catch_up();
            let _ = arc.step(&db, &bucket);
            longest = longest.max(sealed_segment_count(&db));
        }
        assert!(!arc.stopped());
        // Six for the record, and the one that is too many: 40 records, from one checkpoint to the next,
        // never seal two. Without a limit it would be 23.
        assert!(
            longest <= 7,
            "fault {broken}: {longest} sealed segments with a bound of 2"
        );
        assert_eq!(restored(&bucket).0.applied_seq, 5, "nothing was announced");

        fault.store(WRITES, Ordering::Relaxed);
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
        db.checkpoint().unwrap();
        drop((arc, db));
        assert_goes_on(&sim, &bucket, &format!("fault {broken}, mended"));
    }
}

/// Before the first backup there is nothing to compare, so nothing is kept for it. The store hangs
/// until the bound lets the log go, answers, and the receipt is written, but its sync fails. It can
/// be on the disk all the same, and then the next start compares the record it names.
#[test]
fn a_first_receipt_whose_sync_fails_still_finds_its_record() {
    for power_loss in [false, true] {
        let sim = world();
        let bucket = Bucket::default();
        let (mut db, fault) = db_without_receipt(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        write_records_at(&mut db, 0, 1);
        // The look before the manifest: a GET, once the snapshot is up.
        let looks = |b: &Bucket| {
            let s = b.state();
            !s.puts.is_empty() && matches!(s.in_flight, Some(ObjectOp::Get { .. }))
        };
        for _ in 0..100 {
            if looks(&bucket) {
                break;
            }
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
        }
        assert!(looks(&bucket), "it never got to the manifest");
        bucket.state().dead = true;
        let mut at = 1;
        while sealed_segment_count(&db) < 3 {
            write_records_at(&mut db, at, 1);
            at += 1;
            arc.step(&db, &bucket).unwrap();
        }
        bucket.state().dead = false;
        fault.store(SYNC_FAILS, Ordering::Relaxed);
        let refused = arc.step(&db, &bucket).unwrap_err().to_string();
        assert!(refused.contains("can't be synced"), "{refused}");
        assert!(manifest(&bucket).is_none() && has_receipt(&sim));
        // The gap, which holds nothing. Then the log drops what it may, and the process dies.
        arc.step(&db, &bucket).unwrap_err();
        assert!(arc.gapped());
        db.checkpoint().unwrap();
        drop((arc, db));
        if power_loss {
            sim.disk().sync_dir(RECEIPT).unwrap();
            sim.crash_disk_now();
            sim.restart();
        }
        assert_goes_on(&sim, &bucket, &format!("power loss: {power_loss}"));
    }
}

/// Two stops can be repaired: a manifest that doesn't decode, and this node under another name. What
/// it takes is a restart, and that needs the record it compares. A stopped archive takes no more
/// steps, so the log itself has to keep that record, and to stop keeping it before the disk fills.
#[test]
fn a_stop_can_be_repaired_until_the_log_has_grown_past_the_bound() {
    for (renamed, late) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("renamed {renamed}, late {late}");
        let (sim, bucket) = node(30);
        let good = bucket.contents();
        if !renamed {
            let mut s = bucket.state();
            s.objects.get_mut(&manifest_key(PREFIX)).unwrap()[0] ^= 0xff;
        }
        let mut db = reopen(&sim);
        let mut cfg = archive_config_bounded(0, 8 << 20, 2);
        if renamed {
            cfg.writer = "node-renamed".to_string();
        }
        let mut arc = Archive::open(cfg.clone(), &mut db).unwrap();
        let mut notices = Vec::new();
        // Two newer segments are enough for a log to let go of a record that nothing holds. In time is
        // up to six, counted from the record's own, with a bound of 2.
        let mut ends = std::collections::BTreeSet::new();
        for i in 0..1_000 {
            if !late && ends.len() == 6 {
                break;
            }
            write_records_at(&mut db, 30 + i, 1);
            if i % 10 == 9 {
                db.checkpoint().unwrap();
            }
            arc.catch_up();
            if let Err(e) = arc.step(&db, &bucket) {
                notices.push(e.to_string());
            }
            let sealed = db.sealed_segments().unwrap();
            ends.extend(sealed.last().map(|s| s.layout_end));
            assert!(sealed.len() <= 7, "{case}: held after a stop: {sealed:?}");
        }
        db.checkpoint().unwrap();
        assert!(arc.stopped() && notices.len() == 1, "{case}: {notices:?}");
        let until = "only until the log has grown by 6 more segments";
        assert!(notices[0].contains(until), "{case}: {}", notices[0]);
        assert_eq!(db.log_base() > 29, late, "{case}: {}", db.log_base());
        drop((arc, db));
        if !late {
            // Started again before it is repaired, with nothing left of the limit.
            let mut db = reopen(&sim);
            let mut arc = Archive::open(cfg, &mut db).unwrap();
            let said = (0..20).find_map(|_| arc.step(&db, &bucket).err());
            let said = said.expect("it went on").to_string();
            assert!(said.contains("only if you restart at once"), "{said}");
        }

        bucket.state().objects = good.clone();
        if !late {
            assert_goes_on(&sim, &bucket, &case);
            assert_eq!(manifest(&bucket).unwrap().generation, 0, "{case}");
            continue;
        }
        let arc = run_on(&mut reopen(&sim), &bucket, 400);
        assert!(arc.stopped() && bucket.contents() == good, "{case}");
    }
}

/// A stopped archive, and an app that is started again and again, each time for less than the limit. The
/// log lets go of the record all the same, because it counts from the record and not from the start.
#[test]
fn short_lives_after_a_stop_do_not_keep_the_log_forever() {
    let (sim, bucket) = node(30);
    {
        let mut s = bucket.state();
        s.objects.get_mut(&manifest_key(PREFIX)).unwrap()[0] ^= 0xff;
    }
    let mut longest = 0;
    for _ in 0..20 {
        let mut db = reopen(&sim);
        let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
        for _ in 0..10 {
            let _ = arc.step(&db, &bucket);
        }
        assert!(arc.stopped());
        // One segment or two, and 42 records to each.
        seals(&mut db, 60);
        longest = longest.max(sealed_segment_count(&db));
        db.checkpoint().unwrap();
        bucket.state().in_flight = None;
    }
    // Six for the record, and one or two more until the checkpoint that finds them too many. Fewer would
    // mean that the record was never kept.
    assert!(
        (7..=8).contains(&longest),
        "{longest} sealed segments with a bound of 2"
    );
}

/// Overwrites the older half of the receipt as a later release would lay it out: the version, the
/// length, the turn and the prefix where they are now, a rest that nobody here can read, and the
/// checksum at the end. `whole` is false for one that a crash tore.
fn a_later_release_wrote(sim: &Sim, whole: bool) {
    let file = sim.disk().open(RECEIPT).unwrap();
    let halves = [0, 1].map(|slot| {
        let mut half = [0u8; RECEIPT_HALF];
        file.read_at(slot * 4096, &mut half).unwrap();
        (receipt_turn(&half), half)
    });
    let older = if halves[0].0 < halves[1].0 { 0 } else { 1 };
    let (turn, newest) = halves[1 - older];
    let mut later = vec![newest[0] + 1];
    later.extend_from_slice(&200u16.to_le_bytes());
    later.extend_from_slice(&(turn + 1).to_le_bytes());
    later.extend_from_slice(&newest[11..15]);
    later.resize(196, 0xab);
    later.extend_from_slice(&crc32(&later).to_le_bytes());
    if !whole {
        later[100] ^= 1;
    }
    file.write_at(older as u64 * 4096, &later).unwrap();
    file.sync().unwrap();
}

/// A later release has written the receipt, and this one is started again. It can't tell what the
/// directory has archived, and says so in words of its own, because nothing here is damaged. The
/// receipt stays, so the later release can go on. So does the way out: a new prefix.
#[test]
fn a_receipt_from_a_later_release_stops_the_archive_and_is_left_as_it_is() {
    let (sim, bucket) = node(30);
    a_later_release_wrote(&sim, true);
    let receipt = files(&sim).remove(RECEIPT);
    for _ in 0..2 {
        let text = refusal(&mut reopen(&sim), &bucket);
        for needle in ["a newer version", RECEIPT, "NO backup", NEW_PREFIX] {
            assert!(text.contains(needle), "no {needle:?} in: {text}");
        }
        assert!(!text.contains("damaged"), "{text}");
        assert!(files(&sim).remove(RECEIPT) == receipt, "it was changed");
    }

    let mut db = reopen(&sim);
    let cfg = ArchiveConfig {
        prefix: "node-a-2".to_string(),
        ..cadence(0)
    };
    let mut arc = Archive::open(cfg, &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    assert!(!arc.stopped() && arc.archived_through() == db.last_applied());
}

/// The store is silent when the first backup asks for the manifest the last time, and the log drops
/// the snapshot's last record meanwhile. Then the answer comes. The receipt must not name that record,
/// not even for the moment until it could name a later one, because the process can die right there.
#[test]
fn a_first_receipt_never_names_a_record_that_the_log_has_dropped() {
    let (sim, bucket) = (world(), Bucket::default());
    let (mut db, fault) = db_without_receipt(&sim);
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    write_records_at(&mut db, 0, 1);
    let asks_last =
        |s: &BucketState| matches!(s.in_flight, Some(ObjectOp::Get { .. })) && s.puts.len() >= 2;
    for _ in 0..100 {
        if asks_last(&bucket.state()) {
            break;
        }
        arc.catch_up();
        arc.step(&db, &bucket).unwrap();
    }
    assert!(asks_last(&bucket.state()), "it never asked");
    bucket.state().dead = true;
    for _ in 0..4 {
        seals(&mut db, 100);
        db.checkpoint().unwrap();
        arc.step(&db, &bucket).unwrap();
    }
    assert!(db.log_base() > 0, "the log dropped nothing");
    bucket.state().dead = false;
    fault.store(ONE_MORE, Ordering::Relaxed);
    let _ = arc.step(&db, &bucket);
    assert!(bucket.state().in_flight.is_none(), "it wasn't answered");
    drop((arc, db));
    assert_goes_on(&sim, &bucket, "died as the answer came");
}

/// The receipt can't be read for so long that the archive lets go of the log. Then it can, and the log
/// still has the record. The app writes a checkpoint and dies before the archive takes another step.
/// So the step that finds the record must also keep one.
#[test]
fn a_check_that_passes_late_keeps_a_record_in_the_same_step() {
    let (sim, bucket) = node(30);
    sim.restart_process();
    let (mut db, fault) = db_without_receipt(&sim);
    fault.store(UNSUPPORTED, Ordering::Relaxed);
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    assert!(seals(&mut db, 200) > 3);
    for _ in 0..3 {
        assert!(arc.step(&db, &bucket).is_err() && !arc.stopped());
    }
    assert!(arc.gapped(), "it still holds the log");
    fault.store(WRITES, Ordering::Relaxed);
    arc.step(&db, &bucket).unwrap();
    db.checkpoint().unwrap();
    assert!(db.log_base() > 29, "the checkpoint dropped nothing");
    drop((arc, db));
    assert_goes_on(&sim, &bucket, "died right after the check");
}

/// Only the receipt itself says that a later release wrote it. A disk that can't read it for a while,
/// and answers with the error that also means "not supported", is asked again.
#[test]
fn a_receipt_that_cannot_be_read_for_a_while_is_no_stop() {
    let (sim, bucket) = node(30);
    sim.restart_process();
    let (mut db, fault) = db_without_receipt(&sim);
    fault.store(UNSUPPORTED, Ordering::Relaxed);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    for _ in 0..20 {
        assert!(arc.step(&db, &bucket).is_err() && !arc.stopped());
    }
    fault.store(WRITES, Ordering::Relaxed);
    write_records_at(&mut db, 30, 5);
    settle(&mut arc, &db, &bucket);
    assert_eq!(manifest(&bucket).unwrap().generation, 0);
    assert_restores_everything(&bucket, &db);
}

/// The later release died in its first write, so its half is torn. It writes the receipt before the
/// manifest, so the bucket still holds what the other half names.
#[test]
fn half_a_receipt_from_a_later_release_does_not_hide_the_whole_one() {
    let (sim, bucket) = node(30);
    a_later_release_wrote(&sim, false);
    assert_goes_on(&sim, &bucket, "the later release's half is torn");
    assert_eq!(manifest(&bucket).unwrap().generation, 0);
}

/// Two copies restored from one backup, both started with the prefix it came from. They commit at
/// the same seqs, so their manifests name the same spans.
///
/// Every interleaving of the two is tried. When the first has uploaded anything before the second
/// begins, the second must stop with the first's backup whole. When they upload at the same
/// moment, the last manifest says whose the backup is. It is always one's or the other's, and
/// always restores: at every moment, all that the manifest names is there. Also when the first
/// one's commits start a new generation, while the second goes on in the one that both were
/// restored from.
///
/// That is as long as neither one's manifest hangs until the other has looked again.
/// `a_manifest_that_arrives_late_is_never_half_a_backup` is about one that does.
#[test]
fn of_two_restored_copies_one_goes_on_and_restore_never_mixes_them() {
    let leads = (0..24).chain([200]);
    for (lead, rolls) in leads.flat_map(|lead| [(lead, false), (lead, true)]) {
        let case = format!("lead {lead}, the first one rolls: {rolls}");
        let bucket = bucket_of(30);
        let mut nodes = Vec::new();
        for copy in 0..2 {
            let sim = Sim::with_faults(0x5e27_c0b0 + copy, FaultConfig::none());
            run_restore(&bucket, &sim, restore_opts()).unwrap();
            let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
            // A store handle each, as two processes have. They share the objects.
            // The backup has 30 records and its snapshot was taken at the first.
            let mut arc = Archive::open(cadence(if rolls { 31 } else { 0 }), &mut db).unwrap();
            let turns = Turns::over(&bucket);
            // Both have looked at the bucket and found nothing to do before either commits.
            for _ in 0..20 {
                arc.catch_up();
                arc.step(&db, &turns).unwrap();
            }
            nodes.push((db, arc, turns));
        }
        let (mut first_is_alone, mut rolled) = (false, false);
        for round in 0..600 {
            for (copy, (db, arc, turns)) in nodes.iter_mut().enumerate() {
                if copy == 1 && round < lead {
                    continue;
                }
                if round % 40 == if copy == 1 { lead % 40 } else { 0 } {
                    let next = db.last_applied().unwrap() + 1;
                    match copy {
                        0 if rolls && round == 0 => write_records_at(db, next, 2),
                        0 => write_records_at(db, next, 1),
                        _ => write_other_records(db, next, 1),
                    }
                }
                arc.catch_up();
                let _ = arc.step(db, turns);
            }
            let m = manifest(&bucket).unwrap();
            rolled |= m.generation > 0;
            let there = bucket.contents();
            for key in expected_keys(&bucket, &m) {
                assert!(there.contains_key(&key), "{case}, round {round}: no {key}");
            }
            if round + 1 == lead {
                first_is_alone = nodes[0].1.archived_through() > Some(29);
            }
        }
        let stopped: Vec<bool> = nodes.iter().map(|(_, arc, _)| arc.stopped()).collect();
        assert!(
            stopped.contains(&true),
            "{case}: both copies think the backup is theirs"
        );
        let dst = fresh_sim();
        let report = run_restore(&bucket.revive(), &dst, restore_opts())
            .unwrap_or_else(|e| panic!("{case}: {e}"));
        let db = Db::open(Box::new(dst.disk()), restore_cfg(), restore_schema()).unwrap();
        let rows = logical_rows(&db);
        assert!(
            nodes
                .iter()
                .any(|(db, ..)| source_at(db, report.applied_seq) == rows),
            "{case}: restore brought back neither copy's records"
        );
        if first_is_alone {
            assert_eq!(stopped, [false, true], "{case}");
            assert_restores_everything(&bucket, &nodes[0].0);
        }
        assert_eq!(rolled, rolls, "{case}");
    }
}

/// The directory a `restore` of `bucket` leaves, and an archive on it that keeps the prefix.
fn restored_node(bucket: &Bucket, snapshot_every: u64) -> (Db, Archive) {
    let sim = fresh_sim();
    run_restore(bucket, &sim, restore_opts()).unwrap();
    let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
    let arc = Archive::open(cadence(snapshot_every), &mut db).unwrap();
    (db, arc)
}

/// Every file of a data directory.
fn files(sim: &Sim) -> BTreeMap<String, Vec<u8>> {
    let disk = sim.disk();
    let names = disk.list("").unwrap();
    names
        .into_iter()
        .map(|name| {
            let file = disk.open(&name).unwrap();
            let mut bytes = vec![0; file.len().unwrap() as usize];
            file.read_at(0, &mut bytes).unwrap();
            (name, bytes)
        })
        .collect()
}

/// Whether every object of `before` is in the bucket as it was. Others may have come.
fn untouched(bucket: &Bucket, before: &BTreeMap<String, Vec<u8>>) -> bool {
    let now = bucket.contents();
    before
        .iter()
        .all(|(key, bytes)| now.get(key) == Some(bytes))
}

/// A machine everybody took for dead comes back. Its backup was restored elsewhere and goes on
/// from there, while this process slept through all of it: it has uploaded before, and what it
/// knows about the bucket was true then.
#[test]
fn a_machine_that_comes_back_leaves_the_live_backup_alone() {
    // Its next upload is a tail span, or the snapshot of a new generation.
    for snapshot_every in [0, 31] {
        let bucket = Bucket::default();
        let mut old = small_db(&world());
        let mut stale = Archive::open(cadence(snapshot_every), &mut old).unwrap();
        for (from, n) in [(0, 1), (1, 29)] {
            write_records_at(&mut old, from, n);
            settle(&mut stale, &old, &bucket);
        }

        let (mut db, mut live) = restored_node(&bucket, snapshot_every);
        write_records_at(&mut db, 30, 5);
        settle(&mut live, &db, &bucket);
        let rolled = u64::from(snapshot_every > 0);
        assert_eq!(manifest(&bucket).unwrap().generation, rolled);
        let before = bucket.contents();

        write_other_records(&mut old, 30, 5);
        let mut notice = String::new();
        for _ in 0..200 {
            stale.catch_up();
            if let Err(e) = stale.step(&old, &bucket) {
                notice = e.to_string();
            }
        }
        assert!(stale.stopped());
        // Its operator reads this first. A restore here, on the same prefix, would stop the backup
        // of the machine that is in production.
        let first = notice.find("If another node has replaced this one, shut this one down");
        let then = notice.find("restore --from");
        assert!(first.is_some() && first < then, "{notice}");
        assert!(
            untouched(&bucket, &before),
            "cadence {snapshot_every}: the old machine changed the live backup: {:?}",
            bucket.state().puts
        );
        assert_restores_everything(&bucket, &db);
    }
}

/// It can fall silent in the middle of a snapshot too. Its replacement starts the same generation,
/// because both go on from the one before it, so every object it has left has the number of one of
/// the live backup's.
#[test]
fn a_machine_that_wakes_in_the_middle_of_a_snapshot_replaces_nothing() {
    // Three batches of rows, all of them written by one commit.
    fn fill(db: &mut Db, value: u64) {
        db.transact(|tx| -> Result<(), std::convert::Infallible> {
            for id in 0..2_500 {
                tx.put(&Rec {
                    id: Id::from_raw(id),
                    value,
                });
            }
            Ok(())
        })
        .unwrap();
    }
    let mut most_left = 0;
    for steps in 1.. {
        let bucket = Bucket::default();
        let disk = Box::new(world().disk());
        let mut old = Db::open(disk, restore_cfg(), restore_schema()).unwrap();
        let mut stale = Archive::open(cadence(1), &mut old).unwrap();
        fill(&mut old, 1);
        settle(&mut stale, &old, &bucket);
        fill(&mut old, 2);
        for _ in 0..steps {
            stale.catch_up();
            stale.step(&old, &bucket).unwrap();
        }
        let written = bucket.contents();
        if has_meta(&written.into_keys().collect::<Vec<_>>(), 1) {
            break; // What comes next is the manifest, which has one key for both.
        }
        // What it had sent off arrives when it wakes up.
        let on_its_way = bucket.state().in_flight.take();

        let (mut db, mut live) = restored_node(&bucket, 1);
        fill(&mut db, 3);
        settle(&mut live, &db, &bucket);
        assert_eq!(manifest(&bucket).unwrap().generation, 1);
        let before = bucket.contents();

        bucket.state().in_flight = on_its_way;
        let mut notice = String::new();
        for _ in 0..200 {
            stale.catch_up();
            if let Err(e) = stale.step(&old, &bucket) {
                notice = e.to_string();
            }
        }
        assert!(stale.stopped());
        assert!(notice.contains("had uploaded objects"), "{notice}");
        assert!(untouched(&bucket, &before), "asleep after {steps} steps");
        assert_restores_everything(&bucket, &db);
        most_left = most_left.max(bucket.contents().len() - before.len());
    }
    assert!(most_left > 3, "it uploaded {most_left} objects of its own");
}

/// Steps the archive until its next manifest is on its way to the bucket, and holds it up there.
fn hold_a_manifest(arc: &mut Archive, db: &Db, bucket: &Bucket) -> Option<ObjectOp> {
    let to_manifest =
        |op: &ObjectOp| matches!(op, ObjectOp::Put { key, .. } if *key == manifest_key(PREFIX));
    while !bucket.state().in_flight.as_ref().is_some_and(to_manifest) {
        arc.catch_up();
        arc.step(db, bucket).unwrap();
    }
    bucket.state().in_flight.take()
}

/// The old machine replaces its generation while its replacement goes on in the one before, and
/// both have a manifest on its way. The old machine's lands first.
struct Race {
    bucket: Bucket,
    old: Db,
    stale: Archive,
    db: Db,
    live: Archive,
    /// The replacement's manifest. It names the objects of the generation that the old machine
    /// has replaced.
    second: Option<ObjectOp>,
}

impl Race {
    fn new() -> Race {
        let bucket = Bucket::default();
        let mut old = small_db(&world());
        let mut stale = Archive::open(cadence(1), &mut old).unwrap();
        write_records_at(&mut old, 0, 1);
        settle(&mut stale, &old, &bucket);
        write_records_at(&mut old, 1, 1);
        let first = hold_a_manifest(&mut stale, &old, &bucket);
        let (mut db, mut live) = restored_node(&bucket, 0);
        write_other_records(&mut db, 1, 1);
        let second = hold_a_manifest(&mut live, &db, &bucket);
        bucket.state().in_flight = first;
        stale.step(&old, &bucket).unwrap();
        assert_eq!(manifest(&bucket).unwrap().generation, 1);
        Race {
            bucket,
            old,
            stale,
            db,
            live,
            second,
        }
    }

    /// The replacement's manifest lands, whatever the old machine is waiting for.
    fn land_the_second(&mut self) {
        let second = self.second.take();
        let waiting = std::mem::replace(&mut self.bucket.state().in_flight, second);
        self.live.step(&self.db, &self.bucket).unwrap();
        assert_eq!(manifest(&self.bucket).unwrap().generation, 0);
        self.bucket.state().in_flight = waiting;
    }

    /// The old machine goes on for as long as it finds something to do.
    fn run_the_old_one(&mut self) {
        for _ in 0..200 {
            self.stale.catch_up();
            let _ = self.stale.step(&self.old, &self.bucket);
        }
    }
}

/// The old machine has been told that its manifest arrived, and the replacement's lands on top of
/// it. The old machine must not delete what that one names, however many steps it takes before it
/// lands, and must stop once it looks again.
#[test]
fn a_replaced_generation_is_not_deleted_under_another_machines_manifest() {
    for steps_between in 0..40 {
        let case = format!("{steps_between} steps between the two");
        let mut race = Race::new();
        for _ in 0..steps_between {
            race.stale.step(&race.old, &race.bucket).unwrap();
        }
        race.land_the_second();
        race.run_the_old_one();
        assert!(!race.stale.stopped(), "{case}: it had nothing to upload");
        write_other_records(&mut race.db, 2, 3);
        settle(&mut race.live, &race.db, &race.bucket);
        assert_restores_everything(&race.bucket, &race.db);

        write_records_at(&mut race.old, 2, 1);
        race.run_the_old_one();
        assert!(race.stale.stopped() && !race.live.stopped(), "{case}");
        assert_restores_everything(&race.bucket, &race.db);
    }
}

/// The old machine commits again before the replacement's manifest has landed. If that lands before
/// the old machine looks, it is the backup. If it lands between the look and the old machine's
/// next manifest, that one is. If it is slower than both, it names a generation that the old
/// machine has deleted, and a restore says so before it touches anything. Never a mix.
#[test]
fn a_manifest_slower_than_the_other_machines_next_one_is_refused_by_restore() {
    let mut outcomes = Vec::new();
    for steps in 0..80 {
        let mut race = Race::new();
        write_records_at(&mut race.old, 2, 1);
        for _ in 0..steps {
            race.stale.catch_up();
            race.stale.step(&race.old, &race.bucket).unwrap();
        }
        let slower_than_both = manifest(&race.bucket).unwrap().generation == 2;
        race.land_the_second();
        race.run_the_old_one();
        let outcome = if race.stale.stopped() {
            assert_restores_everything(&race.bucket, &race.db);
            "the replacement's"
        } else if manifest(&race.bucket).unwrap().generation == 2 {
            assert_restores_everything(&race.bucket, &race.old);
            write_other_records(&mut race.db, 2, 1);
            for _ in 0..200 {
                race.live.catch_up();
                let _ = race.live.step(&race.db, &race.bucket);
            }
            assert!(race.live.stopped());
            assert_restores_everything(&race.bucket, &race.old);
            "the old machine's"
        } else {
            let dst = fresh_sim();
            let text = run_restore(&race.bucket.revive(), &dst, restore_opts())
                .unwrap_err()
                .to_string();
            let untouched = "Nothing in the destination has been touched";
            assert!(text.contains(untouched), "{text}");
            "none"
        };
        assert_eq!(outcome == "none", slower_than_both, "{steps} steps");
        outcomes.push(outcome);
    }
    outcomes.dedup();
    assert_eq!(
        outcomes,
        ["the replacement's", "the old machine's", "none"],
        "by when the replacement's manifest lands"
    );
}

/// Five commits, each in a manifest of its own, and in a generation of its own if `snapshot_every`
/// is 1. Then the manifest from `back` before the last arrives once more.
fn with_an_older_manifest(snapshot_every: u64, back: usize) -> (Sim, Db, Archive, Bucket) {
    let (sim, bucket) = (world(), Bucket::default());
    let mut db = small_db(&sim);
    let mut arc = Archive::open(cadence(snapshot_every), &mut db).unwrap();
    let mut manifests = Vec::new();
    for n in 0..5 {
        write_records_at(&mut db, n, 1);
        settle(&mut arc, &db, &bucket);
        manifests.push(bucket.contents()[&manifest_key(PREFIX)].clone());
    }
    let late = manifests[4 - back].clone();
    bucket.state().objects.insert(manifest_key(PREFIX), late);
    (sim, db, arc, bucket)
}

const CADENCE_AND_BACK: [(u64, usize); 6] = [(0, 1), (0, 2), (0, 3), (1, 1), (1, 2), (1, 3)];

/// The archive stops, changes nothing, and says what may have happened.
#[track_caller]
fn assert_stops_on_it(arc: &mut Archive, db: &Db, bucket: &Bucket) {
    let before = bucket.contents();
    let mut notice = String::new();
    for _ in 0..200 {
        arc.catch_up();
        if let Err(e) = arc.step(db, bucket) {
            notice = e.to_string();
        }
    }
    assert!(arc.stopped());
    for needle in ["its own that had failed arrived after all", NEW_PREFIX] {
        assert!(notice.contains(needle), "no {needle:?} in: {notice}");
    }
    let mut after = bucket.contents();
    after.retain(|key, _| before.contains_key(key)); // what it uploaded before it looked
    assert!(after == before, "an object is gone or has changed");
}

/// A store across a network can report an upload as failed and carry it out much later. So the
/// manifest that comes back may be this machine's own, from 1 to 3 manifests ago. The one before
/// the last is still on its receipt, and it goes on from there. An older one stops it, because
/// nothing tells it from the manifest of a machine with an old copy of this directory. With no
/// commit there is no look, so until the next one nobody finds out.
#[test]
fn an_older_manifest_of_its_own_that_arrives_late_never_passes_for_the_backup() {
    for (snapshot_every, back) in CADENCE_AND_BACK {
        let case = format!("cadence {snapshot_every}, {back} manifests ago");
        println!("{case}");
        let (_sim, mut db, mut arc, bucket) = with_an_older_manifest(snapshot_every, back);
        let ops = bucket.state().ops;
        for _ in 0..200 {
            arc.catch_up();
            arc.step(&db, &bucket).unwrap();
        }
        assert_eq!(bucket.state().ops, ops, "{case}: an idle archive looked");
        // Its generation is gone if two have followed it.
        match run_restore(&bucket.revive(), &fresh_sim(), restore_opts()) {
            Ok(report) => {
                assert!(snapshot_every == 0 || back == 1, "{case}");
                assert_eq!(report.applied_seq, 4 - back as u64, "{case}");
            }
            Err(e) => {
                assert!(snapshot_every == 1 && back > 1, "{case}: {e}");
                let untouched = "Nothing in the destination has been touched";
                assert!(e.to_string().contains(untouched), "{case}: {e}");
            }
        }

        write_records_at(&mut db, 5, 1);
        if back > 1 {
            assert_stops_on_it(&mut arc, &db, &bucket);
            continue;
        }
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
        if snapshot_every == 1 {
            // Generation 3 was found, and the next manifest opened 5. So 4 is on none that a
            // later look can find, and stays.
            write_records_at(&mut db, 6, 1);
            settle(&mut arc, &db, &bucket);
            let there = bucket.contents();
            let left = |generation: u64| {
                let of = format!("{PREFIX}/{generation:020}/");
                there.keys().any(|key| key.starts_with(&of))
            };
            assert_eq!([3, 4, 5, 6].map(left), [false, true, true, true]);
        }
    }
}

/// The process starts again while the older manifest is in place, and nothing has been committed
/// since. It looks at once. The receipt is in the data directory, so it knows as much as before.
#[test]
fn a_restart_finds_an_older_manifest_of_its_own_and_goes_on_or_stops() {
    for (snapshot_every, back) in CADENCE_AND_BACK {
        println!("cadence {snapshot_every}, {back} manifests ago");
        let (sim, db, arc, bucket) = with_an_older_manifest(snapshot_every, back);
        drop((arc, db));
        let mut db = reopen(&sim);
        let mut arc = Archive::open(cadence(snapshot_every), &mut db).unwrap();
        if back > 1 {
            assert_stops_on_it(&mut arc, &db, &bucket);
            continue;
        }
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
        write_records_at(&mut db, 5, 1);
        settle(&mut arc, &db, &bucket);
        assert_restores_everything(&bucket, &db);
    }
}

/// The one upload that can still do harm is a manifest that hangs on its way and arrives when the
/// replacement has gone on. The backup is the old machine's again, whole. Or, if the replacement
/// has deleted what it names, there is none, and a restore must say so before it touches anything.
#[test]
fn a_manifest_that_arrives_late_is_never_half_a_backup() {
    for snapshot_every in [0, 1] {
        let bucket = Bucket::default();
        let mut old = small_db(&world());
        let mut stale = Archive::open(cadence(0), &mut old).unwrap();
        write_records_at(&mut old, 0, 1);
        settle(&mut stale, &old, &bucket);
        write_records_at(&mut old, 1, 1);
        let hung = hold_a_manifest(&mut stale, &old, &bucket);
        let (mut db, mut live) = restored_node(&bucket, snapshot_every);
        for n in 1..4 {
            write_other_records(&mut db, n, 1);
            settle(&mut live, &db, &bucket);
        }
        bucket.state().in_flight = hung;
        bucket.poll().unwrap().unwrap();

        let dst = fresh_sim();
        let mut kept = Db::open(Box::new(dst.disk()), restore_cfg(), restore_schema()).unwrap();
        write_records_at(&mut kept, 0, 5);
        drop(kept);
        let before = files(&dst);
        let opts = RestoreOpts {
            force: true,
            ..restore_opts()
        };
        let restored = run_restore(&bucket.revive(), &dst, opts);
        if snapshot_every == 0 {
            assert_eq!(restored.unwrap().applied_seq, 1);
            let db = Db::open(Box::new(dst.disk()), restore_cfg(), restore_schema()).unwrap();
            assert_eq!(logical_rows(&db), source_at(&old, 1));
        } else {
            let text = restored.unwrap_err().to_string();
            assert!(
                text.contains("Nothing in the destination has been touched"),
                "{text}"
            );
            assert!(files(&dst) == before, "the directory changed: {text}");
        }

        // The machine in production finds out with its next commit.
        write_other_records(&mut db, 4, 1);
        let mut notice = String::new();
        for _ in 0..200 {
            live.catch_up();
            if let Err(e) = live.step(&db, &bucket) {
                notice = e.to_string();
            }
        }
        assert!(live.stopped());
        for needle in [
            "a restore from this prefix may now fail",
            "the machine that replaced another",
            NEW_PREFIX,
        ] {
            assert!(notice.contains(needle), "no {needle:?} in: {notice}");
        }
    }
}

/// A machine that comes back, and whose last upload before it fell silent had failed. It repeats
/// that one when it wakes up, whichever object it was, unless it was the manifest.
#[test]
fn a_failed_upload_is_not_repeated_over_the_live_backup() {
    let mut kinds = Vec::new();
    for failing in 1..100 {
        let bucket = Bucket::default();
        let mut old = small_db(&world());
        let mut stale = Archive::open(cadence(31), &mut old).unwrap();
        for (from, n) in [(0, 1), (1, 29)] {
            write_records_at(&mut old, from, n);
            settle(&mut stale, &old, &bucket);
        }
        // One tail span, and then the snapshot of a new generation.
        let puts = bucket.state().puts.len();
        let mut woken = None;
        for i in 0..400 {
            if i % 40 == 0 && i < 80 {
                let next = old.last_applied().unwrap() + 1;
                write_other_records(&mut old, next, 1);
            }
            stale.catch_up();
            let started = bucket.state().puts.len() - puts;
            if started == failing && bucket.state().in_flight.is_some() {
                let mut s = bucket.state();
                s.fault = Some((s.ops, Fault::Refused));
                woken = s.puts.last().cloned();
            }
            let failed = stale.step(&old, &bucket).is_err();
            assert_eq!(failed, woken.is_some());
            if failed {
                break;
            }
        }
        let Some(key) = woken else {
            break;
        };
        kinds.push(key.clone());

        // The replacement's next upload has the same number.
        let (mut db, mut live) = restored_node(&bucket, 31);
        let next = db.last_applied().unwrap() + 1;
        write_records_at(&mut db, next, 1);
        settle(&mut live, &db, &bucket);
        let before = bucket.contents();
        for _ in 0..200 {
            stale.catch_up();
            let _ = stale.step(&old, &bucket);
        }
        assert!(
            stale.stopped() && untouched(&bucket, &before),
            "the PUT of {key} was repeated over the live backup: {:?}",
            bucket.state().puts
        );
        assert_restores_everything(&bucket, &db);
    }
    for kind in [
        "/segments/",
        "/snapshot/Rec/",
        "/snapshot/meta",
        "/manifest",
    ] {
        assert!(
            kinds.iter().any(|k| k.contains(kind)),
            "no {kind} among {kinds:?}"
        );
    }
}

/// One process's handle on a bucket another process is using too.
struct Turns {
    bucket: Bucket,
    in_flight: RefCell<Option<ObjectOp>>,
}

impl Turns {
    fn over(bucket: &Bucket) -> Turns {
        Turns {
            bucket: bucket.clone(),
            in_flight: RefCell::new(None),
        }
    }
}

impl ObjectStore for Turns {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        assert!(self.in_flight.borrow().is_none());
        *self.in_flight.borrow_mut() = Some(op);
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        let op = self.in_flight.borrow_mut().take()?;
        self.bucket.start(op).unwrap();
        self.bucket.poll()
    }
}

/// Rewrites the bucket as 0.8.0 wrote it: format 6, and no checksum in any key or document.
/// `closed` is what it wrote after a gap.
fn as_0_8_0_wrote_it(bucket: &Bucket, closed: bool) {
    let m = manifest(bucket).unwrap();
    let mut state = bucket.state();
    let objects = &mut state.objects;
    let mut take = |key: String| objects.remove(&key).unwrap_or_else(|| panic!("no {key}"));
    let mut old = Vec::new();
    let g = m.generation;
    let meta = take(snapshot_meta_key(PREFIX, g, m.checksum));
    let mut meta = SnapshotMeta::decode(&meta, m.format).unwrap();
    for t in &mut meta.tables {
        for n in 0..t.batches {
            let key = snapshot_batch_key(PREFIX, g, &t.name, n, None);
            old.push((key, take(batch_key(g, t, n))));
        }
        t.checksums.clear();
    }
    old.push((snapshot_meta_key(PREFIX, g, None), meta.encode()));
    let mut segments = m.segments.clone();
    for s in &mut segments {
        let key = segment_key(PREFIX, g, s.base_seq, None);
        old.push((key, take(segment_key(PREFIX, g, s.base_seq, s.checksum))));
        s.checksum = None;
    }
    let old_manifest = Manifest {
        format: FORMAT_WITHOUT_CHECKSUM,
        checksum: None,
        snapshot_objects: 0,
        segments,
        closed,
        ..m
    };
    old.push((manifest_key(PREFIX), old_manifest.encode()));
    objects.extend(old);
}

fn forget_the_receipt(sim: &Sim) {
    let _ = sim.disk().remove(RECEIPT);
    sim.disk().sync_dir(RECEIPT).unwrap();
}

/// A bucket and a directory from before there were receipts. Nothing can prove that they belong
/// together, so the archive stops with the bucket as it is, and says what to do. Then both of the
/// ways on that it names are taken.
#[test]
fn a_bucket_from_0_8_0_stops_the_archive_until_somebody_chooses() {
    for closed in [false, true] {
        let (sim, bucket) = node(30);
        as_0_8_0_wrote_it(&bucket, closed);
        forget_the_receipt(&sim);
        let mut db = reopen(&sim);
        let text = refusal(&mut db, &bucket);
        for needle in [
            "0.8",
            "seq 29",
            "restore --from",
            "a prefix nothing has used",
        ] {
            assert!(text.contains(needle), "no {needle:?} in: {text}");
        }

        // This directory's records, under a new prefix.
        let fresh = ArchiveConfig {
            prefix: "fresh".to_string(),
            ..cadence(0)
        };
        let mut arc = Archive::open(fresh, &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        assert!(!arc.stopped());

        // Or the bucket's, in a new directory, under the old one.
        let sim = fresh_sim();
        run_restore(&bucket, &sim, restore_opts()).unwrap();
        let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
        assert_eq!(db.last_applied(), Some(29));
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        // It has no checksum to carry on, so it is replaced and not extended, and then deleted
        // with the commit after.
        for (from, n) in [(30, 5), (35, 1)] {
            write_records_at(&mut db, from, n);
            settle(&mut arc, &db, &bucket);
        }
        assert_eq!(manifest(&bucket).unwrap().generation, 1);
        let old = format!("{PREFIX}/{:020}/", 0);
        let left: Vec<_> = bucket.contents().into_keys().collect();
        assert!(!left.iter().any(|k| k.starts_with(&old)), "{left:?}");
        assert_restores_everything(&bucket, &db);
    }
}

/// The bucket holds 12 records, and the app starts on an empty directory. In the same situation 0.8.1
/// takes the backup for its own and loses it, without a word. With `snapshot_every: 10` it replaces
/// and deletes it at the 22nd commit. With 0 it adds its first full segment to it, and a restore then
/// succeeds with rows of both databases. Here the archive stops, says why and leaves the bucket as it
/// is.
#[test]
fn an_empty_directory_neither_replaces_nor_extends_a_backup_whatever_wrote_it() {
    for snapshot_every in [0, 10] {
        for from_0_8 in [false, true] {
            let case = format!("snapshot_every {snapshot_every}, from 0.8: {from_0_8}");
            let (owner, bucket) = node(12);
            if from_0_8 {
                as_0_8_0_wrote_it(&bucket, false);
            }
            let before = bucket.contents();

            let mut db = small_db(&world());
            let mut arc = Archive::open(cadence(snapshot_every), &mut db).unwrap();
            let mut notices = Vec::new();
            for commit in 0..200 {
                write_other_records(&mut db, commit, 1);
                for _ in 0..20 {
                    arc.catch_up();
                    if let Err(e) = arc.step(&db, &bucket) {
                        notices.push(e.to_string());
                    }
                }
            }
            println!("## {case}: {notices:?}");
            assert!(sealed_segment_count(&db) > 1, "{case}: too few commits");
            assert!(arc.stopped() && bucket.contents() == before, "{case}");
            assert_eq!(notices.len(), 1, "{case}: {notices:?}");
            assert_restores_everything(&bucket, &reopen(&owner));
        }
    }
}

/// The value `Archive::reclaim_bound_notice` prints, restated here so that
/// moving the constant without re-reading the notice fails a test rather
/// than passing one: `MANIFEST_MAX_BYTES` (16 MiB) / 16 bytes per
/// `SegmentRef`. The archive's copy is private, and duplicating the NUMBER
/// is the point — a test that recomputed it from the same expression could
/// not notice the expression changing.
const RECLAIM_BOUND_IN_NOTICE: &str = "1048576";
/// 0.8's meta has a count of each table's batches and nothing to hold it against. The archive that
/// replaces its generation deletes one object a step, and deleting one that isn't there succeeds,
/// so it must not believe a count that no generation can have.
#[test]
fn a_0_8_0_meta_that_claims_more_batches_than_it_can_have_is_not_enumerated() {
    let (_, bucket) = node(30);
    as_0_8_0_wrote_it(&bucket, false);
    let (mut db, mut arc) = restored_node(&bucket, 0);
    let meta_key = snapshot_meta_key(PREFIX, 0, None);
    let meta = bucket.contents().remove(&meta_key).unwrap();
    let mut meta = SnapshotMeta::decode(&meta, FORMAT_WITHOUT_CHECKSUM).unwrap();
    // The two add up to 0 if the sum wraps.
    meta.tables[0].batches = u64::MAX;
    meta.tables[1].batches = 1;
    bucket
        .state()
        .objects
        .insert(meta_key.clone(), meta.encode());

    let mut errors = Vec::new();
    for from in [30, 35] {
        write_records_at(&mut db, from, 5);
        for _ in 0..2_000 {
            arc.catch_up();
            if let Err(e) = arc.step(&db, &bucket) {
                errors.push(e.to_string());
            }
        }
    }
    assert!(arc.idle() && !arc.stopped(), "{errors:?}");
    assert_eq!(manifest(&bucket).unwrap().generation, 1);
    let [notice] = &errors[..] else {
        panic!("{errors:?}");
    };
    for needle in [
        RECLAIM_BOUND_IN_NOTICE,
        PREFIX,
        meta_key.as_str(),
        "ArchiveConfig::writer",
    ] {
        assert!(
            notice.contains(needle),
            "the notice must name {needle:?}: {notice}"
        );
    }

    // The `\<newline>` idiom every sibling notice in `archive/mod.rs` uses
    // collapses to a single space; a literal written without it keeps the
    // next line's indentation INSIDE the message. `cargo fmt` cannot see
    // into a string literal and the needles above match either way, so this
    // is the only thing standing between an operator and a notice with
    // fourteen spaces in the middle of a sentence (hard rule 5).
    assert!(
        !notice.contains("  "),
        "the notice carries a run of spaces from an un-continued string literal: {notice}"
    );

    // Its chain is named by the manifest, and is gone. The snapshot is left.
    let old = format!("{PREFIX}/{:020}/", 0);
    let mut left: Vec<_> = bucket.contents().into_keys().collect();
    left.retain(|k| k.starts_with(&old));
    assert!(
        left.contains(&meta_key) && !left.iter().any(|k| k.contains("/segments/")),
        "{left:?}"
    );
    assert_restores_everything(&bucket, &db);
}

/// Flips a byte in each of the receipt's copies that `which` names, newest first.
fn damage_the_receipt(sim: &Sim, which: &[usize]) {
    let file = sim.disk().open(RECEIPT).unwrap();
    let turn = |slot: u64| {
        let mut half = [0u8; RECEIPT_HALF];
        file.read_at(slot * 4096, &mut half).unwrap();
        receipt_turn(&half)
    };
    let newest = if turn(1) > turn(0) { 1 } else { 0 };
    for &w in which {
        let at = [newest, 1 - newest][w] * 4096 + 20;
        let mut b = [0u8; 1];
        file.read_at(at, &mut b).unwrap();
        file.write_at(at, &[b[0] ^ 0x40]).unwrap();
    }
    file.sync().unwrap();
}

/// A damaged receipt proves nothing, so the archive does what it does with none.
#[test]
fn a_damaged_receipt_counts_as_none() {
    for which in [&[0][..], &[0, 1], &[1]] {
        let (sim, bucket) = node(30);
        damage_the_receipt(&sim, which);
        let mut db = reopen(&sim);
        if which.contains(&0) {
            let text = refusal(&mut db, &bucket);
            // The older copy names manifests from before the one in the bucket.
            let needles = match which {
                [0] => ["last wrote", "the newer half of its receipt is damaged"],
                _ => ["has no receipt for", "or that is damaged"],
            };
            for needle in needles {
                assert!(text.contains(needle), "no {needle:?} in: {text}");
            }
            continue;
        }
        // The newer copy is whole, and names the manifest in the bucket.
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        write_records_at(&mut db, 30, 5);
        settle(&mut arc, &db, &bucket);
        assert_eq!(manifest(&bucket).unwrap().generation, 0);
        assert_restores_everything(&bucket, &db);
    }
}

/// What an earlier start found is in both of the receipt's copies. Losing one of them never brings
/// back what the other said before.
#[test]
fn a_damaged_receipt_never_takes_a_stop_back() {
    for which in [0, 1] {
        let (owner, bucket) = node(30);
        let before = bucket.contents();
        let sim = world();
        let mut db = small_db(&sim);
        write_records_at(&mut db, 0, 15);
        give_receipt(&owner, &sim);
        let arc = run_on(&mut db, &bucket, 200);
        assert!(arc.stopped());
        outgrow(&mut db, 29);
        drop((arc, db));

        damage_the_receipt(&sim, &[which]);
        let mut db = reopen(&sim);
        let arc = run_on(&mut db, &bucket, 400);
        assert!(
            arc.stopped() && bucket.contents() == before,
            "copy {which} damaged: {:?} deleted",
            bucket.state().deletes
        );
    }
}

/// A node that is seeded again from a replication peer keeps this file and not its log, so what
/// the receipt says is about records that are gone.
#[test]
fn a_receipt_from_before_the_log_was_replaced_counts_as_none() {
    let (owner, bucket) = node(30);
    let sim = fresh_sim();
    run_restore(&bucket, &sim, restore_opts()).unwrap();
    forget_the_receipt(&sim);
    give_receipt(&owner, &sim);
    let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema()).unwrap();
    refusal(&mut db, &bucket);
}

/// Whether the directory has a receipt that can be read: a whole copy, and not only the file.
fn has_receipt(sim: &Sim) -> bool {
    let file = sim.disk().open(RECEIPT).unwrap();
    (0..2).any(|slot| {
        let mut half = [0u8; RECEIPT_HALF];
        let read = file.read_at(slot * 4096, &mut half);
        let (body, crc) = half.split_at(RECEIPT_HALF - 4);
        read.is_ok() && crc32(body).to_le_bytes() == crc
    })
}

/// Copies of a node's backup, each with one object that is another node's with the same number: what
/// somebody leaves who puts two backups together by hand. Every object is whole.
fn mixes(records: u64) -> [Bucket; 2] {
    let ours = bucket_of(records).contents();
    let theirs = node_committing(records, write_other_records).1.contents();
    let number = |key: &str| key.rsplit_once('-').map(|(number, _)| number.to_string());
    let theirs: BTreeMap<_, _> = theirs
        .into_iter()
        .filter_map(|(key, bytes)| Some((number(&key)?, bytes)))
        .collect();
    let mut differ = ours.iter().filter_map(|(key, bytes)| {
        let other = theirs.get(&number(key)?)?;
        let data = !key.contains("/snapshot/meta") && !key.ends_with("/manifest");
        (data && other != bytes).then_some((key, other))
    });
    let first = differ.next().expect("the two nodes wrote the same");
    [first, differ.next_back().unwrap_or(first)].map(|(key, other)| {
        let mut mixed = ours.clone();
        mixed.insert(key.clone(), other.clone());
        Bucket::holding(mixed)
    })
}

/// Restores `bucket`, which holds seqs up to `end`, once for every disk operation that takes, and
/// cuts each restore off there. Then someone starts the app on what is left. Returns how many
/// restores were cut, and how many of those after the receipt.
fn cut_every_restore(bucket: &Bucket, end: u64) -> (usize, usize) {
    let before = bucket.contents();
    let refused = run_restore(bucket, &fresh_sim(), restore_opts()).is_err();
    let (mut cuts, mut after_the_receipt) = (0, 0);
    for op in 0..5_000 {
        let mut sim = fresh_sim();
        sim.crash_disk_after(op);
        let mut done = run_restore(bucket, &sim, restore_opts()).is_ok();
        let cut = sim.disk_crashed();
        if cut {
            sim.restart();
        } else {
            // Past the last operation: once more, with no crash waiting for what follows.
            sim = fresh_sim();
            done = run_restore(bucket, &sim, restore_opts()).is_ok();
        }
        let receipt = has_receipt(&sim);
        assert!(cut || done == receipt, "a receipt is what success means");
        cuts += usize::from(cut);
        after_the_receipt += usize::from(cut && receipt);
        // Small segments, so the log can outgrow the backup below. A directory that doesn't open
        // archives nothing.
        let mut cfg = DbConfig::default();
        cfg.wal.segment_bytes = 2 << 10;
        cfg.checkpoint_every = 0;
        let open = || Db::open(Box::new(sim.disk()), cfg.clone(), restore_schema());
        if let Ok(mut db) = open() {
            // Every record can be there without the receipt, and that is still no owner.
            let complete = db.last_applied() == Some(end);
            assert!(complete || !receipt, "cut at {op}: a receipt too early");
            assert!(
                !(complete && refused),
                "cut at {op}: restore refuses this backup, and the directory looks whole"
            );
            let arc = run_on(&mut db, bucket, 200);
            assert_eq!(arc.stopped(), !receipt, "cut at {op}");
            if !receipt {
                outgrow(&mut db, end);
                drop((arc, db));
                sim.restart_process();
                let mut db = open().unwrap();
                let arc = run_on(&mut db, bucket, 200);
                assert!(
                    arc.stopped() && bucket.contents() == before,
                    "cut at {op}: the second start"
                );
            }
        } else {
            assert!(!receipt, "cut at {op}: a receipt, and it doesn't open");
        }
        let mut s = bucket.state();
        s.objects = before.clone();
        s.in_flight = None;
        if !cut {
            return (cuts, after_the_receipt);
        }
    }
    panic!("a restore of more than 5,000 disk operations");
}

/// What a restore of `bucket` into `left` leaves when it is cut off at its `op`th disk operation,
/// or `None` if it takes fewer.
fn cut_restore(
    bucket: &Bucket,
    left: &BTreeMap<String, Vec<u8>>,
    op: u64,
) -> Option<BTreeMap<String, Vec<u8>>> {
    let sim = holding(left);
    sim.crash_disk_after(op);
    let _ = run_restore(bucket, &sim, restore_opts());
    sim.disk_crashed().then(|| {
        sim.restart();
        files(&sim)
    })
}

/// A machine whose disk holds `files`.
fn holding(files: &BTreeMap<String, Vec<u8>>) -> Sim {
    let sim = fresh_sim();
    for (name, bytes) in files {
        let file = sim.disk().open(name).unwrap();
        file.write_at(0, bytes).unwrap();
        file.sync().unwrap();
        sim.disk().sync_dir(name).unwrap();
    }
    sim
}

/// A restore into an empty directory can be cut off anywhere, and the app starts on what is left.
/// Cut off a second restore over that, and it starts or is refused by name. If the second one had
/// removed the store of a first one that had no log yet, only the horizon breadcrumb is left, and
/// that directory used to start as an empty node. Either refusal's way out is the restore, run
/// again there without `--force`, and it brings every record back.
#[test]
fn a_restore_cut_off_over_one_that_was_cut_off_starts_or_names_its_way_out() {
    let bucket = bucket_of(30);
    let start = |sim: &Sim| Db::open(Box::new(sim.disk()), restore_cfg(), restore_schema());
    let cuts = |left: &BTreeMap<String, Vec<u8>>| -> std::collections::BTreeSet<_> {
        (0..)
            .map_while(|op| cut_restore(&bucket, left, op))
            .collect()
    };
    let once = cuts(&BTreeMap::new());
    assert!(once.len() > 10, "{} states", once.len());
    let mut twice = std::collections::BTreeSet::new();
    for left in &once {
        if let Err(e) = start(&holding(left)) {
            panic!("a restore that was cut off once doesn't start: {e}");
        }
        twice.extend(cuts(left));
    }
    let (mut no_log, mut compacted_log) = (0, 0);
    for left in &twice {
        let sim = holding(left);
        let Err(e) = start(&sim) else { continue };
        let (names, e): (Vec<_>, _) = (left.keys().collect(), e.to_string());
        if names.iter().any(|name| name.starts_with("wal/")) {
            assert!(
                e.contains("restore this node from a replica or backup"),
                "{names:?}: {e}"
            );
            compacted_log += 1;
        } else {
            assert_eq!(names, ["tables.redb.horizon"]);
            assert!(
                e.contains("Fix: run that restore again, into this directory"),
                "{e}"
            );
            no_log += 1;
        }
        let report = run_restore(&bucket, &sim, restore_opts()).unwrap();
        assert_eq!(report.applied_seq, 29);
        assert_eq!(start(&sim).unwrap().last_applied(), Some(29));
    }
    // 1 and 13, of the 47 directories that two cuts leave.
    assert!(no_log > 0 && compacted_log > 0);
}

/// Whatever a restore leaves never passes for the directory that owns the backup, unless the cut
/// came after the receipt. That is the last thing a restore writes, and only closing the database
/// follows it, so the directory is whole and the backup is its own to replace.
#[test]
fn an_interrupted_restore_never_looks_like_an_owner() {
    let (cuts, after_the_receipt) = cut_every_restore(&bucket_of(30), 29);
    assert!(
        cuts > 10 && (1..cuts / 2).contains(&after_the_receipt),
        "{cuts} cuts, {after_the_receipt} of them after the receipt"
    );
}

/// The same for a backup with another one's object in it. `restore` refuses it, and what it
/// leaves must not look whole, whether it was cut off or got as far as the refusal. In a chain the
/// object is found before anything is written, and in a snapshot while it is imported.
#[test]
fn a_refused_restore_never_looks_whole() {
    // A generation that is only a snapshot, and one with a chain.
    let mut found_in_a_chain = 0;
    for records in [1, 30] {
        for bucket in mixes(records) {
            let sim = fresh_sim();
            let refusal = run_restore(&bucket, &sim, restore_opts()).unwrap_err();
            let refusal = refusal.to_string();
            assert!(refusal.contains("checksum"), "{refusal}");
            let (cuts, after_the_receipt) = cut_every_restore(&bucket, records - 1);
            assert_eq!(after_the_receipt, 0, "{cuts} cuts");
            if refusal.contains("Nothing in the destination has been touched") {
                assert!(files(&sim).is_empty(), "{:?}", files(&sim).keys());
                found_in_a_chain += 1;
            } else {
                assert!(cuts > 10, "{cuts} cuts: {refusal}");
            }
        }
    }
    assert_eq!(found_in_a_chain, 1);
}

// ------------------------------------------------------------- behind the kernel

struct Serving {
    sim: Sim,
    kernel: Kernel,
    bucket: Bucket,
    notices: Vec<String>,
}

impl Serving {
    fn new(seed: u64, bucket: Bucket, snapshot_every: u64) -> Serving {
        let (sim, mut app) = kernel_app(seed);
        let arc = Archive::open(cadence(snapshot_every), app.db_for_tests()).unwrap();
        let kernel = Kernel::with_archive(app, Box::new(sim.clock()), arc, bucket.boxed()).unwrap();
        Serving {
            sim,
            kernel,
            bucket,
            notices: Vec::new(),
        }
    }

    /// A `POST /rec` at each virtual time.
    fn source(&self, at: impl IntoIterator<Item = u64>, horizon: u64) -> SimSource {
        let mut source = SimSource::new(Box::new(self.sim.clock()), horizon);
        for (n, at) in at.into_iter().enumerate() {
            let body = RecBody {
                n: WireU64(n as u64),
            };
            source.push_at(at, Request::new(Method::Post, "/rec").json(&body));
        }
        source
    }

    /// `Kernel::run`, with a bound: a loop that spins without letting time pass fails here
    /// instead of hanging.
    fn run(&mut self, source: &mut SimSource) {
        for _ in 0..200_000 {
            let step = self.kernel.step(source).expect("the kernel must not stop");
            self.notices.extend(self.kernel.take_archive_notice());
            if let Step::Idle { deadline } = step
                && let Wake::Shutdown = source.wait_until(deadline)
            {
                return;
            }
        }
        panic!(
            "200,000 kernel steps and virtual time is only {} ns: the loop is spinning",
            self.sim.now().as_nanos()
        );
    }

    fn archive(&self) -> &Archive {
        self.kernel.archive_for_tests().unwrap()
    }

    #[track_caller]
    fn assert_all_archived(&self) {
        let db = self.kernel.app().db();
        assert_eq!(self.archive().archived_through(), db.last_applied());
        let dst = fresh_sim();
        let report = restore(
            &self.bucket.revive(),
            Box::new(dst.disk()),
            restore_cfg(),
            db.seed_schema(),
            restore_opts(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(Some(report.applied_seq), db.last_applied());
        let copy = Db::open(Box::new(dst.disk()), restore_cfg(), db.seed_schema()).unwrap();
        assert_eq!(logical_rows(&copy), logical_rows(db));
    }
}

#[test]
fn one_request_to_a_quiet_app_is_archived_with_nothing_else_to_wake_it() {
    let mut s = Serving::new(0x5e27_0001, Bucket::default(), 100_000);
    let mut source = s.source([SECOND, 2 * SECOND + 1], 60 * SECOND);
    s.run(&mut source);
    assert_eq!(s.kernel.stats().requests, 2);
    s.assert_all_archived();
    assert!(
        s.sim.now().as_nanos() < 5 * SECOND,
        "a caught-up archive must let the kernel park for good; it was still waking at {} ns",
        s.sim.now().as_nanos()
    );
    assert_eq!(s.notices.len(), 1, "{:?}", s.notices);
    assert!(s.notices[0].contains("caught up"), "{}", s.notices[0]);
}

#[test]
fn requests_are_answered_while_a_put_is_pending_and_the_kernel_does_not_spin() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_0002, bucket.clone(), 0);
    bucket.state().put_latency = Some((s.sim.clock(), Duration::from_secs(10)));
    let mut source = s.source((0..50).map(|i| i * SECOND / 10), 6 * SECOND);
    s.run(&mut source);
    assert_eq!(bucket.state().puts.len(), 1, "one PUT, and it is pending");
    assert!(bucket.contents().is_empty(), "the PUT landed too early");
    let answered: Vec<_> = source.answers().lock().unwrap().clone();
    assert!(
        answered.iter().all(|a| matches!(a, Some((200, _)))),
        "a request waited for the store: {answered:?}"
    );
    let steps = s.kernel.stats().archive_steps;
    assert!(steps < 1_300, "{steps} archive steps in 6 s at 5 ms a poll");

    // And the uploads do finish.
    s.run(&mut SimSource::new(Box::new(s.sim.clock()), 600 * SECOND));
    s.assert_all_archived();
}

#[test]
fn a_busy_app_ships_at_most_one_span_a_second() {
    let mut s = Serving::new(0x5e27_0003, Bucket::default(), 0);
    let mut source = s.source((0..400).map(|i| i * SECOND / 20), 60 * SECOND);
    s.run(&mut source);
    let state = s.bucket.state();
    let spans = state
        .puts
        .iter()
        .filter(|k| k.contains("/segments/"))
        .count();
    drop(state);
    assert!(
        (15..=22).contains(&spans),
        "{spans} spans in 20 s of commits, one every 50 ms"
    );
    s.assert_all_archived();
}

/// Nothing wakes a quiet kernel but its own deadlines, so the retry has to be one.
#[test]
fn a_failed_upload_on_a_quiet_app_is_retried_at_a_steady_pace() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_0004, bucket.clone(), 0);
    bucket.state().down_until = Some((s.sim.clock(), 30 * SECOND));
    let mut source = s.source([0], 50 * SECOND);
    s.run(&mut source);
    s.assert_all_archived();
    assert!(
        s.kernel.stats().archive_steps < 200,
        "{} steps for a 30 s outage: the retry isn't paced",
        s.kernel.stats().archive_steps
    );
    // Under a minute of trouble is not news.
    assert_eq!(s.notices.len(), 1, "{:?}", s.notices);
}

#[test]
fn an_archive_that_stays_behind_says_so_once_and_says_when_it_caught_up() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_0005, bucket.clone(), 0);
    let mut source = s.source([0], 10 * SECOND);
    s.run(&mut source);
    let held = s.archive().archived_through().unwrap();
    s.notices.clear();

    let from = s.sim.now().as_nanos();
    bucket.state().down_until = Some((s.sim.clock(), from + 300 * SECOND));
    let mut source = s.source((1..200).map(|i| from + i * SECOND), from + 400 * SECOND);
    s.run(&mut source);
    s.assert_all_archived();
    assert_eq!(s.notices.len(), 2, "{:?}", s.notices);
    let last = s.kernel.app().db().last_applied().unwrap();
    for needle in [
        "behind",
        &format!("seq {held}"),
        "injected store outage",
        PREFIX,
    ] {
        assert!(
            s.notices[0].contains(needle),
            "no {needle:?} in: {}",
            s.notices[0]
        );
    }
    assert!(
        s.notices[1].contains("caught up") && s.notices[1].contains(&format!("seq {last}")),
        "{}",
        s.notices[1]
    );
}

/// The app goes on serving without a backup, so one line at the start is too easy to miss. The
/// app is quiet after its first request: only the reminder wakes it.
#[test]
fn a_stopped_archive_is_still_reported_an_hour_later() {
    let bucket = bucket_of(30);
    let before = bucket.contents();
    let mut s = Serving::new(0x5e27_0008, bucket.clone(), 0);
    let mut source = s.source([0], 3_700 * SECOND);
    s.run(&mut source);
    assert!(s.archive().stopped());
    assert!(bucket.contents() == before, "the bucket changed");
    // The stop itself, then one every 10 minutes.
    assert_eq!(s.notices.len(), 7, "{:?}", s.notices);
    let last = s.notices.last().unwrap();
    for needle in [
        "still stopped after 60 min",
        "NO backup",
        "restore --from",
        PREFIX,
    ] {
        assert!(last.contains(needle), "no {needle:?} in: {last}");
    }
}

#[test]
fn an_archive_that_is_still_behind_an_hour_later_still_says_so() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_0009, bucket.clone(), 0);
    let mut source = s.source([0], 10 * SECOND);
    s.run(&mut source);
    s.notices.clear();

    let from = s.sim.now().as_nanos();
    bucket.state().down_until = Some((s.sim.clock(), from + 4_000 * SECOND));
    let mut source = s.source([from + SECOND], from + 3_650 * SECOND);
    s.run(&mut source);
    // After a minute, then every 10.
    assert_eq!(s.notices.len(), 6, "{:?}", s.notices);
    assert!(
        s.notices.iter().all(|n| n.contains("behind for")),
        "{:?}",
        s.notices
    );
}

/// The bucket's mount goes away and leaves an empty directory under the same path. Nothing the
/// archive writes there may be taken for the backup, the operator hears at once, and it goes on
/// by itself when the mount is back.
#[test]
fn a_mount_that_disappears_and_comes_back_costs_nothing() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_000a, bucket.clone(), 0);
    let mut source = s.source((0..5).map(|i| i * SECOND), 10 * SECOND);
    s.run(&mut source);
    s.notices.clear();
    let before = manifest(&bucket).unwrap();

    bucket.unmount();
    let from = s.sim.now().as_nanos();
    let mut source = s.source([from], from + 5 * SECOND);
    s.run(&mut source);
    assert_eq!(s.notices.len(), 1, "{:?}", s.notices);
    for needle in ["behind", "missing", PREFIX, "a prefix nothing has used"] {
        assert!(
            s.notices[0].contains(needle),
            "no {needle:?} in: {}",
            s.notices[0]
        );
    }
    let mut source = s.source([], from + 3_605 * SECOND);
    s.run(&mut source);
    assert_eq!(s.notices.len(), 7, "every 10 minutes: {:?}", s.notices);
    assert!(
        manifest(&bucket).is_none(),
        "it began a backup under the mount"
    );

    bucket.remount();
    s.notices.clear();
    let mut source = s.source([], from + 3_620 * SECOND);
    s.run(&mut source);
    s.assert_all_archived();
    assert_eq!(manifest(&bucket).unwrap().generation, before.generation);
    assert!(
        s.notices.len() == 1 && s.notices[0].contains("caught up"),
        "{:?}",
        s.notices
    );
}

/// The machine starts before its mount is there, and writes enough while it is away that the log
/// can't wait.
#[test]
fn a_mount_that_is_missing_at_the_start_never_begins_a_second_backup() {
    let (sim, bucket) = node(30);
    bucket.unmount();
    let mut db = reopen(&sim);
    let mut arc = Archive::open(archive_config_bounded(0, 8 << 20, 2), &mut db).unwrap();
    let mut errors = Vec::new();
    for i in 0..600 {
        write_records_at(&mut db, 30 + i, 1);
        arc.catch_up();
        if let Err(e) = arc.step(&db, &bucket) {
            errors.push(e.to_string());
        }
    }
    db.checkpoint().unwrap();
    assert!(
        errors[0].contains("missing") && errors[0].contains("a prefix nothing has used"),
        "{}",
        errors[0]
    );
    assert!(bucket.contents().is_empty(), "{:?}", bucket.state().puts);
    assert!(db.log_base() > 300, "the log is held at {}", db.log_base());

    bucket.remount();
    settle(&mut arc, &db, &bucket);
    assert!(!arc.stopped());
    assert_restores_everything(&bucket, &db);
}

/// The data directory's disk fails while the archive deletes a generation it has replaced. That is
/// not a delete the bucket refused, which it gives up on and goes past at once: nothing moves
/// until the disk is back, so the kernel has to wait between two tries.
#[test]
fn a_dead_disk_during_the_deletes_does_not_make_the_kernel_spin() {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_000c, bucket.clone(), 5);
    let mut source = s.source((0..20).map(|i| i * SECOND), 40 * SECOND);
    while bucket.state().deletes.is_empty() {
        if let Step::Idle { deadline } = s.kernel.step(&mut source).unwrap() {
            assert!(!matches!(source.wait_until(deadline), Wake::Shutdown));
        }
    }
    s.sim.crash_disk_now();
    let from = (s.sim.now().as_nanos(), s.kernel.stats().archive_steps);
    let mut quiet = s.source([], from.0 + 20 * SECOND);
    s.run(&mut quiet);
    let steps = s.kernel.stats().archive_steps - from.1;
    assert!(steps < 100, "{steps} steps in 20 s");
}

/// The generation that a roll replaced is deleted with the next manifest, if the archive finds its
/// own in place first. Another machine's may be on its way, so the next span must not come at
/// once, however long the snapshot took. A generation that is already due doesn't wait, so the
/// cadence leaves room for the snapshot and the second after it. With several of them, the roll
/// comes at different times after a span.
#[test]
fn the_first_span_after_a_roll_waits_a_second_from_when_the_roll_landed() {
    for snapshot_every in [26, 28, 30] {
        a_second_after_the_roll(snapshot_every, Duration::from_millis(400), true);
        a_second_after_the_roll(snapshot_every, Duration::from_millis(50), false);
    }
}

fn a_second_after_the_roll(snapshot_every: u64, put_latency: Duration, slower_than_the_pace: bool) {
    let bucket = Bucket::default();
    let mut s = Serving::new(0x5e27_000d, bucket.clone(), snapshot_every);
    bucket.state().put_latency = Some((s.sim.clock(), put_latency));
    let mut source = s.source((0..300).map(|i| i * SECOND / 5), 60 * SECOND);
    let mut until = |done: &dyn Fn() -> bool| {
        while !done() {
            if let Step::Idle { deadline } = s.kernel.step(&mut source).unwrap() {
                assert!(!matches!(source.wait_until(deadline), Wake::Shutdown));
            }
        }
        s.sim.now().as_nanos()
    };
    let puts = |generation: u64| {
        let of = format!("/{generation:020}/");
        bucket
            .state()
            .puts
            .iter()
            .filter(|k| k.contains(&of))
            .count()
    };
    let started = until(&|| puts(1) > 0);
    let landed = until(&|| manifest(&bucket).is_some_and(|m| m.generation == 1));
    assert_eq!(landed - started > SECOND, slower_than_the_pace);
    let snapshot = puts(1);
    let next = until(&|| puts(1) > snapshot || puts(2) > 0);
    assert_eq!(puts(2), 0, "a generation that was due came first");
    let gap = next - landed;
    assert!(
        gap >= SECOND,
        "{gap} ns later, at {put_latency:?} a PUT and a snapshot every {snapshot_every}"
    );
}

/// Deletes are never retried, so a bucket that refuses them must not slow the uploads.
#[test]
fn refused_deletes_do_not_hold_up_the_archive() {
    let bucket = Bucket::default();
    bucket.state().refuse_deletes = true;
    let mut s = Serving::new(0x5e27_0006, bucket.clone(), 10);
    let mut source = s.source((0..100).map(|i| i * SECOND / 10), 12 * SECOND);
    s.run(&mut source);
    assert!(
        bucket.state().deletes.len() > 30,
        "too few deletes to matter"
    );
    s.assert_all_archived();
}

/// The fence for every app that doesn't archive: no store, so no deadline of its own. The
/// app-level half of the proof compares whole simulation batches with `main`'s.
#[test]
fn a_kernel_without_an_archive_parks_as_it_did() {
    let (sim, app) = kernel_app(0x5e27_0007);
    let mut kernel = Kernel::new(app, Box::new(sim.clock())).unwrap();
    let mut source = SimSource::new(Box::new(sim.clock()), SECOND);
    source.push_at(
        0,
        Request::new(Method::Post, "/rec").json(&RecBody { n: WireU64(1) }),
    );
    let mut deadlines = Vec::new();
    for _ in 0..10 {
        if let Step::Idle { deadline } = kernel.step(&mut source).unwrap() {
            deadlines.push(deadline.map(|d| d.as_nanos()));
        }
    }
    assert_eq!(kernel.stats().archive_steps, 0);
    let sweep = charpente_core::intent::INTENT_RETENTION.as_nanos() as u64;
    assert!(
        !deadlines.is_empty() && deadlines.iter().all(|d| d.is_none_or(|d| d >= sweep)),
        "something new wakes a kernel with nothing to do: {deadlines:?}"
    );
}

// ------------------------------------------------------------------ the property

const SERVING_BASE: u64 = 0x5E27_A2C1_0001;

/// One node over several lives: requests at random times, injected disk and store faults, a
/// power loss or a kill at a random point, and a restart. Then the machine is gone.
///
/// The model is what the clients were told: `acked` maps each answered write to the seq its
/// commit took (`SimSource::commits`). `held` is the most the archive ever said it had.
fn serving_universe(sim: &mut Sim) -> Result<(), String> {
    let entropy = sim.entropy();
    let below = |n: u64| entropy.next_u64() % n;
    let bucket = Bucket::default();
    bucket.state().rates = Some(Rates {
        state: entropy.next_u64() | 1,
        refused: [0, 0, 50, 200][below(4) as usize],
        lost_ack: [0, 0, 50, 200][below(4) as usize],
    });
    let snapshot_every = [0, 15, 60][below(3) as usize];
    // Often enough that a life without the archive can drop what the bucket ends with.
    let checkpoint_every = [4_096, 25][below(2) as usize];
    let mut acked: BTreeMap<u64, u64> = BTreeMap::new();
    let mut held: Option<u64> = None;
    // A life without the archive has dropped the last record the bucket holds, or one that an
    // archive announced and then died, so the next life may stop. Then the bucket stays as it was
    // at that moment.
    let mut outgrown = false;
    let mut left_alone: Option<BTreeMap<String, Vec<u8>>> = None;
    let mut sent = 0u64;

    let lives = 2 + below(3);
    for life in 0..lives {
        // Switched off for one life, and never the last.
        let archived = life == 0 || life + 1 == lives || below(4) != 0;
        let mut booted = None;
        for _ in 0..8 {
            match boot_serving(
                sim,
                &bucket,
                archived.then_some(snapshot_every),
                checkpoint_every,
            ) {
                Ok(kernel) => {
                    booted = Some(kernel);
                    break;
                }
                Err(e) if is_fault_fallout(&e.to_string()) => sim.restart(),
                Err(e) => return Err(format!("life {life}: boot failed: {e}")),
            }
        }
        let Some(mut kernel) = booted else {
            sim.give_up("boot", "eight boots met injected faults");
            return Ok(());
        };
        if below(3) == 0 {
            sim.crash_disk_after(20 + below(400));
        }
        {
            let mut s = bucket.state();
            s.dead = false;
            s.power_out = None;
            s.power = (below(2) == 0).then(|| PowerCut {
                skip: below(4),
                after: below(2) == 0,
            });
        }
        let from = sim.now().as_nanos();
        let mut source = SimSource::new(Box::new(sim.clock()), from + 40 * SECOND);
        let first = sent;
        let mut at = from;
        // Four times as busy with the archive off, so that the log can pass what the bucket holds.
        let busy = if archived { 1 } else { 4 };
        for _ in 0..(5 + below(60)) * busy {
            at += below(SECOND / 2 / busy);
            let body = RecBody { n: WireU64(sent) };
            source.push_at(at, Request::new(Method::Post, "/rec").json(&body));
            sent += 1;
        }
        // A kill at a random step, or a life that runs until its work is done.
        let kill_at = if below(2) == 0 { below(600) } else { u64::MAX };
        let mut steps = 0;
        let end = loop {
            if steps == kill_at {
                break "killed";
            }
            steps += 1;
            if steps > 500_000 {
                return Err(format!("life {life}: the kernel spins at {:?}", sim.now()));
            }
            let step = match kernel.step(&mut source) {
                Ok(step) => step,
                Err(e) if is_fault_fallout(&e.to_string()) => break "fallout",
                Err(e) => return Err(format!("life {life}: the kernel stopped: {e}")),
            };
            let cut = bucket.state().power_out;
            if let Some(p) = cut {
                // Before the kernel does anything more: this is one moment.
                if !sim.disk_crashed() {
                    sim.crash_disk_now();
                }
                sim.cover(if p.after {
                    "serving:power_cut_after_the_manifest"
                } else {
                    "serving:power_cut_before_the_manifest"
                });
                break "power cut";
            }
            let through = match kernel.archive_for_tests() {
                Some(archive) if archive.stopped() && outgrown => {
                    left_alone.get_or_insert_with(|| bucket.contents());
                    held
                }
                Some(archive) if archive.stopped() => {
                    return Err(format!(
                        "life {life}: the archive refused its own history: {:?}",
                        kernel.take_archive_notice()
                    ));
                }
                Some(archive) => {
                    // This start has compared the log, so the time off is no excuse for a later one.
                    outgrown &= archive.archived_through().is_none();
                    archive.archived_through()
                }
                None => None,
            };
            if through < held && through.is_some() {
                return Err(format!(
                    "life {life}: the archive held {held:?} and now says {through:?}"
                ));
            }
            held = held.max(through);
            if let Step::Idle { deadline } = step
                && let Wake::Shutdown = source.wait_until(deadline)
            {
                break "done";
            }
        };
        let commits = source.commits().lock().unwrap().clone();
        let answers = source.answers().lock().unwrap().clone();
        for (i, (answer, (seq, _))) in answers.iter().zip(&commits).enumerate() {
            if matches!(answer, Some((200, _))) {
                let seq = seq.ok_or(format!("write {i} was answered without a commit"))?;
                acked.insert(first + i as u64, seq);
            }
        }
        if let Some(before) = &left_alone {
            if bucket.contents() != *before {
                return Err(format!("life {life}: a stopped archive changed the bucket"));
            }
            sim.cover("serving:left_a_backup_alone");
        }
        if end == "done" && kernel.app().db().last_applied() == held {
            sim.cover("serving:caught_up");
        } else if held.is_some() {
            sim.cover("serving:died_behind");
        }
        let knew = kernel.app().db().log_base();
        // A kill leaves the page cache and a power loss doesn't.
        if !sim.disk_crashed() && below(2) == 0 {
            sim.restart_process();
            drop(kernel);
        } else {
            drop(kernel);
            sim.restart();
        }
        if !archived {
            // What the bucket holds, and not what an archive has heard of: the power can go before
            // the answer. With no manifest there, a receipt may still name any record, but only once
            // a whole snapshot has been sent. Before that there is no receipt, and no excuse to stop.
            let ends =
                manifest(&bucket).map(|m| m.segments.last().map_or(m.applied_seq, |s| s.end_seq));
            let sent_whole = bucket
                .state()
                .puts
                .iter()
                .any(|k| k.contains("/snapshot/meta"));
            let base = log_base_on_disk(sim);
            if base > knew {
                sim.cover("serving:collection_cut_short_while_off");
            }
            if ends.is_some_and(|end| end < base) {
                sim.cover("serving:outgrew_the_backup_while_off");
            }
            outgrown |= ends.map_or(sent_whole && base > 0, |end| end < base);
        }
        // The dead process's operation is gone with it.
        bucket.state().in_flight = None;
    }

    // The machine is gone.
    let healthy = bucket.revive();
    let Some(m) = manifest(&healthy) else {
        return match held {
            None => Ok(()),
            Some(h) => Err(format!(
                "the archive held seq {h} and the bucket has no manifest"
            )),
        };
    };
    let dst = Sim::with_faults(sim.seed() ^ 0xd57, FaultConfig::none());
    let report = restore(
        &healthy,
        Box::new(dst.disk()),
        restore_cfg(),
        serving_schema(sim)?,
        restore_opts(),
        &mut |_| {},
    )
    .map_err(|e| format!("restore failed: {e}"))?;
    if Some(report.applied_seq) < held {
        return Err(format!(
            "the archive held seq {held:?} and restore brought back {}",
            report.applied_seq
        ));
    }
    let db = Db::open(Box::new(dst.disk()), restore_cfg(), serving_schema(sim)?)
        .map_err(|e| format!("the restored directory doesn't open: {e}"))?;
    let rows: BTreeMap<u64, u64> = conv_rec_rows(&db)
        .map_err(|_| "the restored rows don't read back".to_string())?
        .into_iter()
        .collect();
    for (&id, &seq) in &acked {
        let present = rows.get(&id) == Some(&id);
        if present != (seq <= report.applied_seq) {
            return Err(format!(
                "write {id} was acknowledged at seq {seq}; restored through {}, it is {}",
                report.applied_seq,
                if present { "there" } else { "missing" }
            ));
        }
    }
    if let Some((id, value)) = rows.iter().find(|(id, v)| **id >= sent || id != v) {
        return Err(format!("row {id} = {value} is no write anyone sent"));
    }
    sim.cover("serving:restored");
    if m.segments.len() > 3 {
        sim.cover("serving:restored_a_chain");
    }
    if m.generation > 0 {
        sim.cover("serving:restored_a_later_generation");
    }
    Ok(())
}

/// The first seq of the log that the next start will find. Not `Db::log_base` of the process that
/// died: a collection removes a segment before it counts it as gone, so one that a fault cut short
/// dropped a record that the process still thought it had.
fn log_base_on_disk(sim: &Sim) -> u64 {
    let names = sim.disk().list("wal/").unwrap_or_else(|_| {
        // The power cut that was still to come, which a killed process leaves armed.
        sim.restart();
        sim.disk().list("wal/").expect("the disk is back")
    });
    let first = names.first().expect("a log has a segment");
    let seq = first.trim_start_matches("wal/").trim_end_matches(".log");
    seq.parse().expect("a segment is named after its first seq")
}

fn serving_app(sim: &Sim, checkpoint_every: u64) -> io::Result<App> {
    let mut cfg = AppConfig::default();
    cfg.db.wal.segment_bytes = 2 << 10;
    cfg.db.checkpoint_every = checkpoint_every;
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Rec>(),
        Box::new(sim.entropy()),
        cfg,
    )?
    .mount(routes![put_rec]))
}

/// `None` boots the app without its archive.
fn boot_serving(
    sim: &Sim,
    bucket: &Bucket,
    snapshot_every: Option<u64>,
    checkpoint_every: u64,
) -> io::Result<Kernel> {
    let mut app = serving_app(sim, checkpoint_every)?;
    let Some(snapshot_every) = snapshot_every else {
        return Kernel::new(app, Box::new(sim.clock()));
    };
    let arc = Archive::open(cadence(snapshot_every), app.db_for_tests())?;
    Kernel::with_archive(app, Box::new(sim.clock()), arc, bucket.boxed())
}

/// The app's whole schema, read off an app on a disk of its own.
fn serving_schema(sim: &Sim) -> Result<Schema, String> {
    let scratch = Sim::with_faults(sim.seed() ^ 0x5c4, FaultConfig::none());
    let app = serving_app(&scratch, 4_096).map_err(|e| e.to_string())?;
    Ok(app.db().seed_schema())
}

fn serving_faults(_seed: u64, cfg: &mut FaultConfig) {
    no_media_corruption_on_either_side(cfg);
    // The archive reads no wall clock. One that jumps only makes a boot refuse, which `clock.rs`
    // owns.
    cfg.clock_skew = 0;
    cfg.clock_step_back.0 = 0.0;
    cfg.clock_downtime.0 = 0.0;
}

#[test]
fn what_the_archive_received_is_what_restore_brings_back() {
    run_universes_swarm_with!(
        SERVING_BASE,
        256,
        serving_faults,
        serving_universe,
        require: [
            "serving:restored",
            "serving:restored_a_chain",
            "serving:restored_a_later_generation",
            "serving:caught_up",
            "serving:died_behind",
            "serving:power_cut_before_the_manifest",
            "serving:power_cut_after_the_manifest",
            "serving:outgrew_the_backup_while_off",
            "serving:left_a_backup_alone",
            "fault:crash",
            "restart",
            "restart:process",
        ]
    );
}

/// Two nights of `sim-nightly`, 2026-12-27 and 2026-12-29. With the archive off, the log dropped
/// the record that the receipt names, and a fault ended that collection before the process had
/// counted it. The stop that follows is the one GUIDE §15 promises, and the model called it a bug.
#[test]
fn a_collection_cut_short_while_the_archive_is_off_still_excuses_the_stop() {
    for seed in [0x2a6c_4145_2df0_6fe2, 0x265f_2daf_328a_12a9] {
        let mut state = seed;
        let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
        let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
        charpente_sim::sample_extended_fields(seed, &mut cfg);
        serving_faults(seed, &mut cfg);
        let mut sim = Sim::with_faults(seed, cfg);
        assert_eq!(serving_universe(&mut sim), Ok(()), "seed {seed:#x}");
        // A change to the fault streams gives these seeds another story. Then find new ones.
        for key in [
            "serving:collection_cut_short_while_off",
            "serving:left_a_backup_alone",
        ] {
            assert!(
                sim.coverage().contains_key(key),
                "seed {seed:#x} no longer reaches {key}"
            );
        }
    }
}
