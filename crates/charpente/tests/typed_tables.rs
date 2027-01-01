//! Typed tables (PLAN.md M0 step 3): the `#[table]` macro, the store's
//! durability model (Durability::None + checkpoint, WAL replay in between),
//! MVCC snapshots, and secondary indexes — first as surgical unit tests, then
//! as a full log+tables integration property under the fault matrix. This is
//! also redb's audition: its own crash recovery runs under our torn-write
//! injection here.

use std::collections::BTreeMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use charpente::{Db, DbConfig, Schema, table};
use charpente_core::db::Refusal;
use charpente_core::engine::{Engine, StateMachine};
use charpente_core::io::{Disk, Entropy, File};
use charpente_core::job::JobRow;
use charpente_core::log::WalConfig;
use charpente_core::table::{Codec, Id, Snapshot, Store, StoreRejected, UNSCOPED, View};
use charpente_sim::checks::is_fault_fallout;
use charpente_sim::{FaultConfig, Sim, run_universes_swarm};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

#[table(global)]
struct Invoice {
    id: Id<Invoice>,
    #[index]
    org: Id<Org>,
    amount_cents: i64,
    memo: Option<String>,
    paid: bool,
}

fn invoice(id: u64, org: u64, amount_cents: i64) -> Invoice {
    Invoice {
        id: Id::from_raw(id),
        org: Id::from_raw(org),
        amount_cents,
        memo: if id.is_multiple_of(2) {
            Some(format!("memo-{id}"))
        } else {
            None
        },
        paid: id.is_multiple_of(3),
    }
}

fn quiet_store() -> (Sim, Store) {
    let sim = Sim::with_faults(0x7AB1E, FaultConfig::none());
    let store = Store::open(&sim.disk(), "tables.redb").unwrap();
    (sim, store)
}

// -------------------------------------------------------- op-counting disk
//
// Modelled on `OpCounts`/`CountingDisk` in
// `crates/charpente/tests/group_commit.rs:84-155` — same shape (write-shaped
// ops and syncs as two counters), local here too rather than shared, since no
// crate exports this pattern.

#[derive(Clone, Default)]
struct OpCounts {
    writes: Arc<AtomicU64>,
    syncs: Arc<AtomicU64>,
}

impl OpCounts {
    /// Total disk-touching calls (write-shaped ops plus syncs) — what
    /// distinguishes "no transaction was opened" from "a transaction was
    /// opened and committed but changed nothing user-visible".
    fn total(&self) -> u64 {
        self.writes.load(Ordering::SeqCst) + self.syncs.load(Ordering::SeqCst)
    }
}

struct CountingDisk {
    inner: charpente_sim::SimDisk,
    counts: OpCounts,
}

impl Disk for CountingDisk {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        let file = self.inner.open(path)?;
        Ok(Box::new(CountingFile {
            inner: file,
            counts: self.counts.clone(),
        }))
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

struct CountingFile {
    inner: Box<dyn File>,
    counts: OpCounts,
}

impl File for CountingFile {
    fn len(&self) -> io::Result<u64> {
        self.inner.len()
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.inner.read_at(offset, out)
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.counts.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.write_at(offset, data)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.counts.writes.fetch_add(1, Ordering::SeqCst);
        self.inner.set_len(len)
    }

    fn sync(&self) -> io::Result<()> {
        self.counts.syncs.fetch_add(1, Ordering::SeqCst);
        self.inner.sync()
    }
}

fn counting_store() -> (Sim, Store, OpCounts) {
    let sim = Sim::with_faults(0x7AB1E, FaultConfig::none());
    let counts = OpCounts::default();
    let disk = CountingDisk {
        inner: sim.disk(),
        counts: counts.clone(),
    };
    let store = Store::open(&disk, "tables.redb").unwrap();
    (sim, store, counts)
}

#[test]
fn typed_roundtrip_and_scan() {
    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| {
            w.put(
                UNSCOPED,
                &Org {
                    id: Id::from_raw(1),
                    name: "acme".into(),
                },
            )?;
            w.put(UNSCOPED, &invoice(10, 1, 5000))?;
            w.put(UNSCOPED, &invoice(11, 1, 200))
        })
        .unwrap();

    let snap = store.snapshot().unwrap();
    let got = snap
        .get::<Invoice>(Id::from_raw(10))
        .unwrap()
        .expect("row exists");
    assert_eq!(got.amount_cents, 5000);
    assert_eq!(got.memo.as_deref(), Some("memo-10"));
    assert!(snap.get::<Invoice>(Id::from_raw(99)).unwrap().is_none());

    let all = snap.scan::<Invoice>().unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0].id, Id::from_raw(10), "scan is in id order");
    assert_eq!(snap.scan::<Org>().unwrap().len(), 1);
}

#[test]
fn secondary_index_follows_updates_and_deletes() {
    let (_sim, store) = quiet_store();
    let (acme, globex) = (Id::<Org>::from_raw(1), Id::<Org>::from_raw(2));
    store
        .apply(0, |w| {
            w.put(UNSCOPED, &invoice(10, 1, 100))?;
            w.put(UNSCOPED, &invoice(11, 1, 200))?;
            w.put(UNSCOPED, &invoice(12, 2, 300))
        })
        .unwrap();

    let snap = store.snapshot().unwrap();
    let acme_invoices = Invoice::by_org(&snap, &acme).unwrap();
    assert_eq!(
        acme_invoices.iter().map(|i| i.id.raw()).collect::<Vec<_>>(),
        vec![10, 11]
    );
    assert_eq!(Invoice::by_org(&snap, &globex).unwrap().len(), 1);

    // Move invoice 11 to globex: the acme entry must disappear.
    store
        .apply(1, |w| w.put(UNSCOPED, &invoice(11, 2, 200)))
        .unwrap();
    // Delete invoice 12: its globex entry must disappear.
    store
        .apply(2, |w| w.delete::<Invoice>(UNSCOPED, Id::from_raw(12)))
        .unwrap();

    let snap = store.snapshot().unwrap();
    assert_eq!(
        Invoice::by_org(&snap, &acme)
            .unwrap()
            .iter()
            .map(|i| i.id.raw())
            .collect::<Vec<_>>(),
        vec![10]
    );
    assert_eq!(
        Invoice::by_org(&snap, &globex)
            .unwrap()
            .iter()
            .map(|i| i.id.raw())
            .collect::<Vec<_>>(),
        vec![11]
    );
}

#[test]
fn snapshots_are_mvcc() {
    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| w.put(UNSCOPED, &invoice(1, 1, 100)))
        .unwrap();

    let before = store.snapshot().unwrap();
    store
        .apply(1, |w| w.put(UNSCOPED, &invoice(2, 1, 200)))
        .unwrap();

    assert_eq!(
        before.scan::<Invoice>().unwrap().len(),
        1,
        "old snapshot must not see the new row"
    );
    assert_eq!(
        store.snapshot().unwrap().scan::<Invoice>().unwrap().len(),
        2
    );
}

#[test]
fn applied_seq_tracks_and_must_be_gapless() {
    let (_sim, store) = quiet_store();
    assert_eq!(store.applied_seq().unwrap(), None);
    store
        .apply(0, |w| w.put(UNSCOPED, &invoice(1, 1, 1)))
        .unwrap();
    store
        .apply(1, |w| w.put(UNSCOPED, &invoice(2, 1, 2)))
        .unwrap();
    assert_eq!(store.applied_seq().unwrap(), Some(1));
}

#[test]
#[should_panic(expected = "must be gapless")]
fn applying_out_of_order_is_a_contract_violation() {
    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| w.put(UNSCOPED, &invoice(1, 1, 1)))
        .unwrap();
    let _ = store.apply(5, |w| w.put(UNSCOPED, &invoice(2, 1, 2)));
}

/// The durability model itself: un-checkpointed applies vanish in a crash
/// (by design — the WAL replays them); checkpointed state survives. The
/// crash must land while the database is OPEN: redb's `Database::drop` is a
/// graceful close that durably flushes non-durable commits (discovered when
/// this test originally dropped the store first and seq 2 survived).
#[test]
fn crash_reverts_to_the_last_checkpoint() {
    let sim = Sim::with_faults(0xC4A5, FaultConfig::none());
    let store = Store::open(&sim.disk(), "tables.redb").unwrap();
    store
        .apply(0, |w| w.put(UNSCOPED, &invoice(1, 1, 100)))
        .unwrap();
    store
        .apply(1, |w| w.put(UNSCOPED, &invoice(2, 1, 200)))
        .unwrap();
    store.checkpoint().unwrap();
    store
        .apply(2, |w| w.put(UNSCOPED, &invoice(3, 1, 300)))
        .unwrap(); // never checkpointed

    sim.restart(); // crash with the database open — no graceful close
    drop(store); // its close attempts hit dead handles, harmlessly

    let store = Store::open(&sim.disk(), "tables.redb").unwrap();
    assert_eq!(
        store.applied_seq().unwrap(),
        Some(1),
        "state reverts to the checkpoint"
    );
    let rows = store.snapshot().unwrap().scan::<Invoice>().unwrap();
    assert_eq!(
        rows.len(),
        2,
        "the un-checkpointed apply is gone — the WAL's job to replay"
    );
}

// ---------------------------------------------------- integration property

/// Log records for the property test: a put or delete of a `Kv` row.
#[table(global)]
struct Kv {
    id: Id<Kv>,
    #[index]
    bucket: u8,
    data: Vec<u8>,
}

enum Op {
    Put(Kv),
    Delete(u64),
}

impl Op {
    fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        match self {
            Op::Put(row) => {
                out.push(0);
                charpente_core::table::Row::encode_row(row, &mut out);
            }
            Op::Delete(id) => {
                out.push(1);
                id.encode(&mut out);
            }
        }
        out
    }

    fn decode(payload: &[u8]) -> Op {
        match payload[0] {
            0 => Op::Put(
                <Kv as charpente_core::table::Row>::decode_row(&payload[1..]).expect("valid op"),
            ),
            1 => Op::Delete(u64::decode(&mut &payload[1..]).expect("valid op")),
            other => panic!("unknown op tag {other}"),
        }
    }

    fn apply_to_model(&self, model: &mut BTreeMap<u64, (u8, Vec<u8>)>) {
        match self {
            Op::Put(row) => {
                model.insert(row.id.raw(), (row.bucket, row.data.clone()));
            }
            Op::Delete(id) => {
                model.remove(id);
            }
        }
    }
}

/// Replays every recorded op into an in-memory model — the oracle the store
/// is compared against.
#[derive(Default)]
struct OpLog {
    ops: Vec<Vec<u8>>,
}

impl StateMachine for OpLog {
    fn apply(&mut self, seq: u64, payload: &[u8]) -> io::Result<()> {
        assert_eq!(seq, self.ops.len() as u64);
        self.ops.push(payload.to_vec());
        Ok(())
    }
}

fn model_of(ops: &[Vec<u8>]) -> BTreeMap<u64, (u8, Vec<u8>)> {
    let mut model = BTreeMap::new();
    for payload in ops {
        Op::decode(payload).apply_to_model(&mut model);
    }
    model
}

fn store_matches_model(
    snap: &Snapshot,
    model: &BTreeMap<u64, (u8, Vec<u8>)>,
) -> Result<(), String> {
    let rows = snap.scan::<Kv>().map_err(|e| format!("scan failed: {e}"))?;
    if rows.len() != model.len() {
        return Err(format!(
            "store has {} rows, model has {}",
            rows.len(),
            model.len()
        ));
    }
    for row in &rows {
        match model.get(&row.id.raw()) {
            Some((bucket, data)) if *bucket == row.bucket && *data == row.data => {}
            Some(_) => return Err(format!("row {} differs from the model", row.id.raw())),
            None => return Err(format!("store invented row {}", row.id.raw())),
        }
    }
    // Index consistency: every bucket lookup agrees with the model.
    for bucket in 0..4u8 {
        let by_index =
            Kv::by_bucket(snap, &bucket).map_err(|e| format!("index scan failed: {e}"))?;
        let expected: Vec<u64> = model
            .iter()
            .filter(|(_, (b, _))| *b == bucket)
            .map(|(id, _)| *id)
            .collect();
        let got: Vec<u64> = by_index.iter().map(|r| r.id.raw()).collect();
        if got != expected {
            return Err(format!(
                "index bucket {bucket}: {got:?} != model {expected:?}"
            ));
        }
    }
    Ok(())
}

/// Whether durable corruption (`bit_flip` or `misdirected_write`) fired
/// anywhere in this universe, read off its coverage keys: the universe-wide
/// question `checks` no longer answers. This suite judges the engine with no
/// `Db`, so it keeps the question, though its records' sequence numbers are
/// in hand; PLAN.md's trigger-gated row "Commit-keyed excuses for the
/// platform's own event, engine-level and anti-vacuity suites" records that
/// upgrade.
fn corruption_fired(sim: &Sim) -> bool {
    let coverage = sim.coverage();
    ["fault:bit_flip", "fault:misdirected_write"]
        .iter()
        .any(|key| coverage.get(*key).copied().unwrap_or(0) > 0)
}

/// What one recovery of the store and the log came to.
enum Recovered {
    /// Recovered and checked against the model: the round may write.
    Checked(Engine<OpLog>, Store),
    /// An injected fault cut it short; the caller restarts.
    Fallout,
    /// The universe gave up; the caller ends it.
    GaveUp,
}

/// Opens the store (rebuilding one redb rejects), recovers the log, holds the
/// WAL invariants, replays the gap and checks the store against the model of
/// everything acknowledged, which it re-reads from the recovered log. A
/// non-injected error fails the universe.
fn recover_and_check(
    sim: &Sim,
    wal_cfg: &WalConfig,
    submitted: &mut Vec<Vec<u8>>,
    acked: &mut usize,
    rejected: &mut Vec<String>,
) -> Result<Recovered, String> {
    // The store's own `applied_seq` is the durable horizon (segment-mgmt
    // T4/T5, mirroring `Db::open`'s production use): opened before
    // recovery so a corrupt frame at-or-below it is a named hard error
    // rather than a silent, torn-tail-style cut. Without this, once
    // `bit_flip`/`misdirected_write` can corrupt already-durable WAL
    // bytes, `Engine::recover(..., None)` could quietly hand back fewer
    // than `acked` ops — indistinguishable from a real durability bug.
    let (engine, store) = match (|| {
        let disk = sim.disk();
        let store = match Store::open(&disk, "tables.redb") {
            Ok(store) => store,
            // `Db::open`'s discard branch, mirrored by the same typed test:
            // `StoreRejected` is redb's verdict on the store's durable bytes
            // (not a redb file, corrupted, or a format needing an upgrade), as
            // when a crash tears the store's creation (seed 0x1f733f8d9eebf822
            // there, 0x5fc2c8c0905ed653 here). Any other error is not the
            // log's materialization gone bad: an injected fault is fallout and
            // the round restarts below, and anything else fails the universe.
            Err(e) if StoreRejected::of(&e).is_some() => {
                rejected.push(e.to_string());
                // `Db::open` refuses to rebuild once the log is compacted past
                // seq 0. This workload never GCs its WAL, so the log always
                // reaches seq 0 and the rebuild loses nothing.
                let names = disk.list("wal/")?;
                assert!(
                    names
                        .first()
                        .is_none_or(|n| n == "wal/00000000000000000000.log"),
                    "tables_workload never GCs its WAL, yet its first segment is {names:?}"
                );
                match disk.remove("tables.redb") {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
                // Barriered before the rebuild, as there: a removal a later
                // crash resurrects must not shadow the rebuilt store.
                disk.sync_dir("tables.redb")?;
                let store = Store::open(&disk, "tables.redb")?;
                sim.cover("tables:store-rebuilt");
                store
            }
            Err(e) => return Err(e),
        };
        // `None` for a rebuilt store, as in `Db::open`: recovery replays the
        // whole log into it.
        let horizon = store.applied_seq()?;
        let engine = Engine::recover(
            Box::new(sim.disk()),
            wal_cfg.clone(),
            OpLog::default(),
            horizon,
        )?;
        io::Result::Ok((engine, store))
    })() {
        Ok(pair) => pair,
        Err(e) => {
            let text = e.to_string();
            // No restart clears a durable refusal, so neither a round's
            // recovery nor the final one tries again (S5 re-review R-M2); and
            // only a fired durable-corruption fault excuses one, so it is
            // judged before the fallout check (S3b item 0).
            if charpente_sim::checks::durable_refusal(sim, &text)? {
                return Ok(Recovered::GaveUp);
            }
            if !is_fault_fallout(&text) {
                return Err(format!(
                    "store open or WAL recovery failed non-injected: {e}"
                ));
            }
            return Ok(Recovered::Fallout);
        }
    };

    // WAL invariants, as ever.
    let recovered = engine.machine().ops.clone();
    if recovered.len() < *acked {
        // Excused ONLY when the harness actually injected durable
        // corruption in this universe: bit_flip/misdirected_write on a
        // WAL file above the checkpoint horizon is silently cut at
        // recovery, by the WAL convention (`corruption_fired`); the strong
        // oracle stands in every universe where corruption did not fire.
        // Excused is a give-up, never a pass: nothing past the loss is
        // adjudicated.
        if corruption_fired(sim) {
            sim.give_up(
                "durable corruption cut acknowledged records at a round's recovery, so \
                 durability was not adjudicated and the rounds after it never ran",
                format!("acked {acked}, recovered {}", recovered.len()),
            );
            return Ok(Recovered::GaveUp);
        }
        return Err(format!(
            "durability violated: acked {acked}, recovered {}",
            recovered.len()
        ));
    }
    if recovered[..] != submitted[..recovered.len().min(submitted.len())]
        || recovered.len() > submitted.len()
    {
        return Err("recovered ops are not a prefix of submitted ops".to_string());
    }
    *submitted = recovered.clone();
    *acked = submitted.len();

    // The store must sit at some prefix of the recovered log…
    let applied = match store.applied_seq() {
        Ok(applied) => applied,
        Err(e) => {
            if !is_fault_fallout(&e.to_string()) {
                return Err(format!("store applied_seq read failed non-injected: {e}"));
            }
            return Ok(Recovered::Fallout);
        }
    };
    let next_to_apply = applied.map_or(0, |s| s + 1) as usize;
    if next_to_apply > recovered.len() {
        return Err(format!(
            "store applied_seq {applied:?} is ahead of the recovered log ({} records) — it must never outrun durable truth",
            recovered.len()
        ));
    }

    // …and replaying the gap must reproduce the model exactly.
    let mut alive = true;
    for (i, payload) in recovered[next_to_apply..].iter().enumerate() {
        let seq = (next_to_apply + i) as u64;
        let op = Op::decode(payload);
        if let Err(e) = store.apply(seq, |w| match &op {
            Op::Put(row) => w.put(UNSCOPED, row),
            Op::Delete(id) => w.delete::<Kv>(UNSCOPED, Id::from_raw(*id)),
        }) {
            if !is_fault_fallout(&e.to_string()) {
                return Err(format!(
                    "replaying seq {seq} into the store failed non-injected: {e}"
                ));
            }
            alive = false;
            break;
        }
    }
    if !alive {
        return Ok(Recovered::Fallout);
    }
    match store.snapshot() {
        Ok(snap) => {
            // The scan/index calls inside `store_matches_model` are disk
            // reads too — an injected `read_error` can trip one even
            // though the snapshot itself opened fine, so its own result
            // needs the same classify-and-reopen treatment as every
            // other fallible step here (not the bare `?` this used to
            // be), or a transient read fault reads as a real mismatch.
            if let Err(msg) = store_matches_model(&snap, &model_of(&submitted[..*acked])) {
                if !is_fault_fallout(&msg) {
                    return Err(msg);
                }
                return Ok(Recovered::Fallout);
            }
        }
        Err(e) => {
            if !is_fault_fallout(&e.to_string()) {
                return Err(format!("store snapshot failed non-injected: {e}"));
            }
            return Ok(Recovered::Fallout);
        }
    }
    // The reach key: a check over at least one logged record, the only kind
    // that could have failed (S5 re-review R-M5).
    if *acked > 0 {
        sim.cover("tables:checked");
    }
    Ok(Recovered::Checked(engine, store))
}

/// How many recoveries the final check gets before the universe gives up.
/// Every attempt either checks or dies to injected fault fallout, so a larger
/// budget costs time only in universes that would otherwise conclude nothing.
/// Over four bases 16 left 157 give-ups, 32 left 155 and 64 rescued none more,
/// for 4.62 s of CPU against 4.37 s without a final check, +5.7% (2026-10-01).
const FINAL_ATTEMPTS: u32 = 32;
const _: () = assert!(FINAL_ATTEMPTS == 32);

fn tables_workload(sim: &mut Sim) -> Result<(), String> {
    tables_workload_traced(sim).map(|_| ())
}

/// The full step-4-preview loop: WAL is the truth, the store materializes it,
/// crash anywhere, recovery replays the gap. redb runs over the fault-
/// injecting disk throughout. Returns the text of every store open that
/// redb rejected (`StoreRejected`), each of which sent the round down the rebuild.
fn tables_workload_traced(sim: &mut Sim) -> Result<Vec<String>, String> {
    let entropy = sim.entropy();
    let mut rejected: Vec<String> = Vec::new();
    let wal_cfg = WalConfig {
        dir: "wal".to_string(),
        segment_bytes: 4096,
    };
    let mut submitted: Vec<Vec<u8>> = Vec::new();
    let mut acked = 0usize;

    // Every error a round meets is classified, the rule every other swarm
    // workload applies: text carrying an injected fault is fallout and the
    // round restarts; anything else fails the universe with its text, since a
    // bare `Err(_) => restart` would pass a platform error as a fault.
    for _round in 0..3 {
        // Sized to redb 4.3.0's disk-op volume per round: DESIGN §1, "countdowns".
        sim.crash_disk_after(35 + entropy.next_u64() % 279);
        let (mut engine, store) =
            match recover_and_check(sim, &wal_cfg, &mut submitted, &mut acked, &mut rejected)? {
                Recovered::Checked(engine, store) => (engine, store),
                Recovered::Fallout => {
                    sim.restart();
                    continue;
                }
                Recovered::GaveUp => return Ok(rejected),
            };

        // New traffic: submit to the log, then apply to the store.
        for _ in 0..1 + entropy.next_u64() % 8 {
            let op = if entropy.next_u64().is_multiple_of(4) && !model_of(&submitted).is_empty() {
                let keys: Vec<u64> = model_of(&submitted).keys().copied().collect();
                Op::Delete(keys[(entropy.next_u64() as usize) % keys.len()])
            } else {
                let mut data = vec![0u8; 32 + (entropy.next_u64() % 400) as usize];
                entropy.fill(&mut data);
                Op::Put(Kv {
                    id: Id::from_raw(entropy.next_u64() % 64),
                    bucket: (entropy.next_u64() % 4) as u8,
                    data,
                })
            };
            let payload = op.encode();
            submitted.push(payload.clone());
            let seq = match engine.submit(&payload) {
                Ok(seq) => seq,
                Err(e) => {
                    if !is_fault_fallout(&e.to_string()) {
                        return Err(format!("WAL submit failed non-injected: {e}"));
                    }
                    break;
                }
            };
            acked += 1;
            if let Err(e) = store.apply(seq, |w| match &op {
                Op::Put(row) => w.put(UNSCOPED, row),
                Op::Delete(id) => w.delete::<Kv>(UNSCOPED, Id::from_raw(*id)),
            }) {
                if !is_fault_fallout(&e.to_string()) {
                    return Err(format!(
                        "applying seq {seq} to the store failed non-injected: {e}"
                    ));
                }
                break;
            }
            if entropy.next_u64().is_multiple_of(5)
                && let Err(e) = store.checkpoint()
            {
                if !is_fault_fallout(&e.to_string()) {
                    return Err(format!("store checkpoint failed non-injected: {e}"));
                }
                break;
            }
        }
        sim.restart();
    }

    // The final check, the shape every other swarm property has: the last
    // round's records get the oracle too, and the verdict is this check. It
    // counts only over at least one logged record: a check of a store against
    // an empty model can fail only if the store invents rows, which is not a
    // verdict on anything this universe wrote.
    for _attempt in 0..FINAL_ATTEMPTS {
        match recover_and_check(sim, &wal_cfg, &mut submitted, &mut acked, &mut rejected)? {
            Recovered::Checked(..) => {
                if acked == 0 {
                    sim.give_up(
                        "no record was ever logged, so the final check compared the store with an \
                         empty model and could not have failed",
                        "",
                    );
                }
                return Ok(rejected);
            }
            Recovered::Fallout => sim.restart(),
            Recovered::GaveUp => return Ok(rejected),
        }
    }
    sim.give_up(
        "the final check never ran: every one of 32 attempts hit injected faults, so the last round's \
         records were never checked",
        "",
    );
    Ok(rejected)
}

/// The give-up cap. This base is ambient, so the count moves batch to batch,
/// and the cap is a margin, not a measurement: over 10 fresh batches it gave up
/// 30-49 times, mean 39.3, and the cap is twice that maximum, about 10
/// standard deviations above the mean. Set on the honest counts (2026-10-01,
/// review I1): it was 74 while round 0's check of an empty model, which
/// cannot fail, still counted as a verdict. Re-measured 2026-10-01 for S5 with
/// D1: 10 fresh batches gave up 28-50 times, mean 39.2, sd 6.9, so the cap is
/// 100, 8.8 standard deviations above the mean. GUIDE §8's Poisson cap on
/// those batches (x = 392 over N = 2,560, n = 256, lambda = 42.6) is 69, under
/// 100 (2026-10-02).
const TABLES_GAVE_UP_CEILING: u64 = 100;

/// The reach floor, a margin like the cap (GUIDE §8): recoveries that checked
/// the store against at least one logged record (`tables:checked`). 10 fresh
/// batches covered it 435-478 times, mean 456.5, sd 13.3, and the floor is the
/// mean less 4 standard deviations (2026-10-01, S5 re-review R-M5). Without
/// one, a change that cost this property its checks would pass with the cap
/// still met.
const TABLES_CHECKED_FLOOR: u64 = 403;

/// A durable refusal at a recovery ends it at once, by name (S5 re-review
/// R-M2). Seed `0x83cefcf9b9ca9abd`, at the batch's base, meets one there. No restart
/// clears it, and the loop used to spend its whole budget on it, then give
/// up as though every attempt had hit an injected fault ("the final check never ran").
#[test]
fn a_durable_refusal_at_a_recovery_ends_it_at_once_by_name() {
    const SEED: u64 = 0x83ce_fcf9_b9ca_9abd;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    if let Err(e) = tables_workload(&mut sim) {
        panic!("seed {SEED:#x}: {e}");
    }
    assert_eq!(
        sim.coverage().get("boot:durable-refusal"),
        Some(&1),
        "seed {SEED:#x}: {:?}",
        sim.coverage()
    );
    let reason = sim
        .gave_up()
        .unwrap_or_else(|| panic!("seed {SEED:#x}: a durable refusal must give up, not pass"));
    assert!(
        reason.starts_with(
            "the boot was refused: injected corruption reached durable data at or below the \
             store's horizon"
        ),
        "seed {SEED:#x} must give up for the refusal, at once: {reason}"
    );
}

#[test]
fn tables_and_log_survive_the_fault_matrix() {
    run_universes_swarm!(
        256,
        tables_workload,
        require: [
            "fault:write_error",
            "fault:sync_error",
            "fault:crash",
            "crash:applied",
            "crash:torn",
            "crash:dropped",
            "restart",
            // 10 to 24 per batch over 10 fresh batches with the final check
            // (2026-10-01), mean 15.3 and variance 14.9, so as a Poisson count
            // a batch with none is about a 1-in-4-million event (e^-15.3), not
            // a flake.
            "tables:store-rebuilt",
        ],
        floor: [("tables:checked", TABLES_CHECKED_FLOOR)],
        ceiling: [("run:skipped", TABLES_GAVE_UP_CEILING)]
    );
}

/// Seed `0x5fc2c8c0905ed653`, found 2026-09-30 when S3 classified this
/// workload's round errors. A crash dropped the header write of round 0's
/// store creation, leaving `tables.redb` with an all-zero head that redb
/// rejects on every later open ("Not a redb database: magic number mismatch").
/// A bare `Err(_) => restart` had hidden it, and classifying alone failed the
/// universe as a platform error. `Db::open` discards and rebuilds exactly this
/// store, and so does the workload now. In this universe rounds 1 and 2 each
/// meet the torn store and each rebuild's fresh creation is cut by an injected
/// fault; the final check then opens a fresh store over a log that never
/// recorded anything, so the universe ends at the named give-up, never at a
/// failure and never at a verdict.
#[test]
fn a_store_whose_creation_tore_is_discarded_for_a_rebuild_not_failed() {
    const SEED: u64 = 0x5fc2_c8c0_905e_d653;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    let rejected = tables_workload_traced(&mut sim)
        .expect("a store whose creation tore is rebuilt from the log, not a platform failure");
    assert!(
        !rejected.is_empty()
            && rejected
                .iter()
                .all(|t| t.contains("Not a redb database: magic number mismatch")),
        "this universe's reason is redb rejecting a torn creation's header: {rejected:?}"
    );
    let reason = sim
        .gave_up()
        .expect("nothing was ever logged here, so no check could have failed");
    assert!(
        reason.contains("no record was ever logged"),
        "and it ends at that give-up: {reason}"
    );
}

/// Seed `0x5a4f575f09260fd5` (base `0x5300_0009`): no round's traffic ever
/// reached the log, so every check this universe made compared a store with an
/// empty model, which can fail only if the store invents rows. Until
/// 2026-10-01 round 0's check alone made it a verdict (review I1); it gives up.
#[test]
fn a_universe_that_never_logged_a_record_gives_up_rather_than_passing() {
    const SEED: u64 = 0x5a4f_575f_0926_0fd5;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    let rejected = tables_workload_traced(&mut sim).expect("an empty log is not a failure");
    assert!(rejected.is_empty(), "no torn store here: {rejected:?}");
    let reason = sim
        .gave_up()
        .expect("a universe that never logged a record checked nothing and must give up");
    assert!(
        reason.contains("no record was ever logged"),
        "and it must be THIS give-up: {reason}"
    );
}

/// Seed `0xc7886d7a51eefcef` (base `0x5300_0009`): round 0's store creation
/// tore the same way, and here round 1's rebuild completes. The rebuilt store
/// is checked, takes round 1's traffic, survives the restart that ends the
/// round, and round 2 checks it again, so the universe reaches a verdict.
#[test]
fn a_store_whose_creation_tore_is_rebuilt_and_reaches_a_verdict() {
    const SEED: u64 = 0xc788_6d7a_51ee_fcef;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    let rejected = tables_workload_traced(&mut sim)
        .expect("a store whose creation tore is rebuilt from the log, not a platform failure");
    assert!(
        !rejected.is_empty()
            && rejected
                .iter()
                .all(|t| t.contains("Not a redb database: magic number mismatch")),
        "this universe's reason is redb rejecting a torn creation's header: {rejected:?}"
    );
    assert_eq!(
        sim.coverage().get("tables:store-rebuilt"),
        Some(&1),
        "the rebuild must complete"
    );
    assert_eq!(
        sim.gave_up(),
        None,
        "and the rebuilt store must be checked against the model"
    );
}

/// The rebuild's other trigger, met deterministically: redb's `Corrupted`,
/// here for a transaction slot claiming a file format version newer than its
/// own. The store is discarded and rebuilt, and the universe reaches a verdict.
/// The log is empty, as it is whenever a torn creation is rebuilt in the
/// swarm: the creation tears before round 0 acknowledges anything.
#[test]
fn a_store_redb_finds_corrupted_is_rebuilt_and_checked() {
    let mut sim = Sim::with_faults(0x7AB1_0903, FaultConfig::none());
    drop(Store::open(&sim.disk(), "tables.redb").unwrap());
    let file = sim.disk().open("tables.redb").unwrap();
    // Transaction slot 0 starts at byte 64 of redb's header, and its first
    // byte is the file format version.
    let mut version = [0u8; 1];
    file.read_at(64, &mut version).unwrap();
    assert_eq!(version, [3], "redb 4.3.0 writes file format version 3");
    file.write_at(64, &[4]).unwrap();
    file.sync().unwrap();
    drop(file);

    let rejected =
        tables_workload_traced(&mut sim).expect("a store redb finds corrupted is rebuilt");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(
        rejected[0].contains("DB corrupted: Expected file format version <= 3, found 4"),
        "{rejected:?}"
    );
    assert_eq!(
        sim.coverage().get("tables:store-rebuilt"),
        Some(&1),
        "the rebuild must complete"
    );
    assert_eq!(
        sim.gave_up(),
        None,
        "and the rebuilt store must be checked against the model"
    );
}

/// The rebuild's third trigger, as in `Db::open`: redb's `UpgradeRequired`,
/// here for a store whose first transaction slot claims file format version 1,
/// which redb checks before the slot's checksum. No charpente release wrote
/// that format, so on a store this node created it is damage; either way
/// this workload's log always reaches seq 0, so the rebuild loses nothing,
/// and the universe reaches a verdict. (Until follow-up 21 gave the verdict a
/// type, this pinned the opposite: a failure, because the text test knew only
/// the magic mismatch and `Corrupted`.)
#[test]
fn a_store_in_an_older_redb_format_is_rebuilt_and_checked() {
    let mut sim = Sim::with_faults(0x7AB1_0902, FaultConfig::none());
    drop(Store::open(&sim.disk(), "tables.redb").unwrap());
    let file = sim.disk().open("tables.redb").unwrap();
    // Transaction slot 0 starts at byte 64 of redb's header, and its first
    // byte is the file format version.
    let mut version = [0u8; 1];
    file.read_at(64, &mut version).unwrap();
    assert_eq!(version, [3], "redb 4.3.0 writes file format version 3");
    file.write_at(64, &[1]).unwrap();
    file.sync().unwrap();
    drop(file);

    let rejected =
        tables_workload_traced(&mut sim).expect("a store in an older redb format is rebuilt");
    assert_eq!(rejected.len(), 1, "{rejected:?}");
    assert!(
        rejected[0].contains(
            "Manual upgrade required. Expected file format version 3, but file is version 1"
        ),
        "{rejected:?}"
    );
    assert_eq!(
        sim.coverage().get("tables:store-rebuilt"),
        Some(&1),
        "the rebuild must complete"
    );
    assert_eq!(
        sim.gave_up(),
        None,
        "and the rebuilt store must be checked against the model"
    );
}

/// A universe whose final check never ran adjudicated nothing about its last
/// round, so it gives up rather than passing (LEDGER 2026-09-30, follow-up 9).
/// Every disk op faults here, so no recovery ever succeeds.
#[test]
fn a_universe_whose_final_check_never_runs_gives_up_rather_than_passing() {
    // Control: the same seed with no faults reaches a verdict.
    let mut control = Sim::with_faults(0x7AB1_0901, FaultConfig::none());
    assert_eq!(tables_workload(&mut control), Ok(()));
    assert_eq!(
        control.gave_up(),
        None,
        "a fault-free universe reaches a verdict"
    );

    let mut sim = Sim::with_faults(
        0x7AB1_0901,
        FaultConfig {
            read_error: 1.0,
            write_error: 1.0,
            sync_error: 1.0,
            ..FaultConfig::none()
        },
    );
    assert_eq!(tables_workload(&mut sim), Ok(()));
    let reason = sim
        .gave_up()
        .expect("a universe whose final check never ran must give up, not pass");
    assert!(
        reason.contains("the final check never ran"),
        "and it must be THIS give-up: {reason}"
    );
}

/// Acknowledged records cut by durable corruption are the sanctioned
/// single-node loss, so the durability oracle cannot run past them: the
/// universe gives up rather than passing (LEDGER 2026-09-30, follow-up 9's
/// rule for every arm that ends a universe without a verdict). Seed
/// `0x36c4cd84afbdd3bc` (base `0x5E1F_0002`) meets it.
#[test]
fn acked_records_cut_by_durable_corruption_give_up_rather_than_pass() {
    const SEED: u64 = 0x36c4_cd84_afbd_d3bc;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);

    assert_eq!(tables_workload(&mut sim), Ok(()));
    assert!(corruption_fired(&sim));
    let reason = sim
        .gave_up()
        .expect("acked records lost to durable corruption must give up, not pass");
    assert!(
        reason.contains("durable corruption cut acknowledged records"),
        "and it must be THIS give-up: {reason}"
    );
}

#[test]
fn tables_replay_identically_for_the_same_seed() {
    let trace = |seed: u64| {
        let mut sim = Sim::new(seed);
        let result = tables_workload(&mut sim);
        assert_eq!(result, Ok(()), "seed {seed:#x}");
        (sim.durable_fingerprint(), sim.now())
    };
    for seed in [0x7, 0xBEEF_CAFE, 0x0F1E_2D3C_4B5A_6978] {
        assert_eq!(trace(seed), trace(seed));
    }
}

#[test]
fn jobs_materialize_with_counter_ids_in_order() {
    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| {
            w.materialize_job(
                "send_receipt",
                b"invoice-10",
                None,
                None,
                None,
                None,
                charpente_core::io::WallTime::UNIX_EPOCH,
            )?;
            w.materialize_job(
                "audit",
                b"",
                Some("k:1"),
                None,
                None,
                None,
                charpente_core::io::WallTime::UNIX_EPOCH,
            )?;
            Ok(())
        })
        .unwrap();
    store
        .apply(1, |w| {
            w.materialize_job(
                "audit",
                b"x",
                None,
                None,
                None,
                None,
                charpente_core::io::WallTime::UNIX_EPOCH,
            )
            .map(|_| ())
        })
        .unwrap();

    let jobs = store.snapshot().unwrap().scan::<JobRow>().unwrap();
    assert_eq!(
        jobs.iter()
            .map(|j| (
                j.id.raw(),
                j.name.as_str(),
                j.payload.as_slice(),
                j.key.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![
            (0, "send_receipt", b"invoice-10".as_slice(), None),
            (1, "audit", b"".as_slice(), Some("k:1")),
            (2, "audit", b"x".as_slice(), None),
        ]
    );
}

// -------------------------------------------------------- version + fingerprint

#[charpente::row_shape(version = 1)]
struct GizmoV1 {
    id: u64,
    count: u32,
}

#[charpente::table(version = 2, global)]
struct Gizmo {
    id: charpente::core::table::Id<Gizmo>,
    count: u32,
    label: String,
}

impl charpente::core::migration::TableMigration for Gizmo {
    type Prev = GizmoV1;
    fn migrate(prev: GizmoV1) -> Result<Gizmo, charpente::core::migration::MigrationError> {
        Ok(Gizmo {
            id: charpente::core::table::Id::from_raw(prev.id),
            count: prev.count,
            label: String::new(),
        })
    }
}

#[test]
fn versioned_table_carries_version_and_fingerprint() {
    use charpente::core::table::Row;
    assert_eq!(Gizmo::VERSION, 2);
    assert!(Gizmo::FINGERPRINT.is_some());
}

#[test]
fn bare_table_stays_version_one_and_now_fingerprinted() {
    use charpente::core::table::Row;
    assert_eq!(Org::VERSION, 1);
    assert!(Org::FINGERPRINT.is_some());
}

#[charpente::table(global)]
struct Canon {
    id: charpente::core::table::Id<Canon>,
    bytes: Vec<u8>,
    spelled: std::string::String,
}

/// A fingerprint is a function of a field's type tokens as written, rendered
/// by charpente itself with one space between tokens, and never of the
/// compiler's printer, whose spacing rustc does not keep stable. So the
/// expected value is recomputed here from spelled-out canonical text: a
/// toolchain that printed `Vec<u8>` where another printed `Vec < u8 >`, or
/// `std::string` where another printed `std :: string`, cannot move it.
///
/// This golden pins `::`-qualified paths and bare generics; nested generics
/// and `(`…`)`/`[`…`]` groups are pinned instead by
/// `compute_hashes_the_rendered_tokens_not_a_printer` in
/// `crates/charpente-macros/src/fingerprint.rs`.
#[test]
fn a_fingerprint_hashes_charpentes_own_token_rendering_not_the_compilers() {
    use charpente::core::table::Row;
    let canonical = "id\0charpente : : core : : table : : Id < Canon >\0\
                     bytes\0Vec < u8 >\0\
                     spelled\0std : : string : : String\0";
    assert_eq!(
        Canon::FINGERPRINT,
        Some(charpente::core::migration::fnv1a_hash(canonical.as_bytes())),
        "the fingerprint must be FNV-1a over `name\\0<tokens joined by one space>\\0` per field"
    );
}

// -------------------------------------------------------- scoped_by (Task 3, tenant scoping)

#[charpente::table(scoped_by = Org)]
struct ScopedWidget {
    id: charpente::core::table::Id<ScopedWidget>,
    org: charpente::core::table::Id<Org>,
}

/// `#[table(scoped_by = Org)]` requires this — the app's own membership
/// check (crates/charpente/src/tenant.rs). Trivially `Ok(())`: this file
/// exercises the type-level wiring only; the refusing case lives in
/// `charpente/tests/tenant.rs`.
impl charpente::Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = charpente::auth::Principal;
    type Error = charpente::http::ApiError;

    fn authorize(
        _tx: &charpente::Tx,
        _who: &charpente::auth::Principal,
        _scope: charpente::core::table::Id<Org>,
    ) -> Result<(), charpente::http::ApiError> {
        Ok(())
    }
}

/// Oracle for the macro's `Scope` emission (Task 2 review finding): Task 2's
/// only coverage was a hand-written `Row` impl (`JobRow`), so the macro
/// could emit `type Scope = ();` today and every test would still pass.
/// This pins BOTH branches against real `#[table]`-generated types — an
/// ordinary table stays `Unscoped`, a `scoped_by = Org` one gets `Org` —
/// and `scope_is`'s bound only type-checks if `Scope` is EXACTLY `S`, so it
/// fails to compile, not silently passes, if the macro emits anything else.
#[test]
fn table_macro_emits_the_declared_scope_type() {
    use charpente::core::table::{Row, Unscoped};
    fn scope_is<R: Row<Scope = S>, S>() {}
    scope_is::<Org, Unscoped>();
    scope_is::<Invoice, Unscoped>();
    scope_is::<ScopedWidget, Org>();
}

/// A tenant type whose `NAME` is not its identifier. A macro that emitted the
/// path's last segment instead of the NAME would read `Org` below.
mod renamed {
    pub struct Org;

    impl charpente::Tenant for Org {
        const NAME: &'static str = "Workspace";
        type Who = charpente::auth::Principal;
        type Error = charpente::http::ApiError;

        fn authorize(
            _tx: &charpente::Tx,
            _who: &charpente::auth::Principal,
            _scope: charpente::core::table::Id<Org>,
        ) -> Result<(), charpente::http::ApiError> {
            Ok(())
        }
    }
}

#[charpente::table(scoped_by = renamed::Org)]
struct RenamedWidget {
    id: charpente::core::table::Id<RenamedWidget>,
}

/// Tenancy-completion spec §4, plan amendment A2: `#[table(scoped_by = S)]`
/// carries `S`'s `Tenant::NAME` as `Row::SCOPE_NAME`. A table with no tenant
/// carries the trait's default, `None`, and so do the platform's hand-written
/// rows.
#[test]
fn table_macro_emits_its_tenants_name() {
    use charpente::core::table::Row;
    assert_eq!(<ScopedWidget as Row>::SCOPE_NAME, Some("Org"));
    assert_eq!(<RenamedWidget as Row>::SCOPE_NAME, Some("Workspace"));
    assert_eq!(<Invoice as Row>::SCOPE_NAME, None);
    assert_eq!(<JobRow as Row>::SCOPE_NAME, None);
}

/// Task 4 (tenant scoping): the composite-key wiring through the REAL
/// `#[table(scoped_by = …)]` macro output, not just a hand-written stand-in
/// (`charpente-core/tests/engine.rs` has one of those too, since `core`
/// cannot depend on `charpente` to use the macro itself). Same shape as that
/// test: a scoped put/delete must not error, and the resulting physical
/// table diverges from the bare-`u64`-keyed shape `scan_raw` tries FIRST —
/// through Task 6, that meant a `[u8;16]` key-type mismatch; Task 6c teaches
/// `scan_raw` the same composite-key fallback `scan_raw_from` already had,
/// so this now proves the divergence by the SUCCESSFUL read carrying the
/// real `(scope, id)` rather than by the mismatch, and that the row is gone
/// (not merely unscanned) once deleted.
#[test]
fn scoped_by_macro_output_stores_under_the_composite_key() {
    use charpente::core::table::Row;

    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| {
            w.put(
                7,
                &ScopedWidget {
                    id: Id::from_raw(1),
                    org: Id::from_raw(9),
                },
            )
        })
        .expect("a scoped put through the macro-generated Row impl must not error");

    let snap = store.snapshot().unwrap();
    let rows = snap
        .scan_raw(ScopedWidget::TABLE, true)
        .expect("scan_raw must learn the [u8;16] key shape rather than erroring");
    let scopes_and_ids: Vec<(u64, u64)> = rows.iter().map(|(s, id, _)| (*s, *id)).collect();
    assert_eq!(
        scopes_and_ids,
        vec![(7, 1)],
        "scan_raw must recover the real (scope, id) from the composite key the macro-generated \
         Row produces, not UNSCOPED"
    );

    store
        .apply(1, |w| w.delete::<ScopedWidget>(7, Id::from_raw(1)))
        .expect("a scoped delete through the macro-generated Row impl must not error");
    let snap = store.snapshot().unwrap();
    let rows = snap.scan_raw(ScopedWidget::TABLE, true).unwrap();
    assert!(
        rows.is_empty(),
        "the deleted row must not survive the scan: {rows:?}"
    );
}

#[test]
fn row_shape_roundtrips_under_its_own_codec() {
    use charpente::core::table::RowShape;
    let mut bytes = Vec::new();
    GizmoV1 { id: 4, count: 9 }.encode_row(&mut bytes);
    let back = GizmoV1::decode_row(&bytes).unwrap();
    assert_eq!((back.id, back.count), (4, 9));
}

/// A table's `id` can be any of its fields.
#[charpente::row_shape(version = 1)]
struct PriceV1 {
    cents: u64,
    id: Id<PriceV1>,
}

/// The table in the build before the one that changed it.
mod price_before {
    use super::*;

    #[table(global)]
    pub struct Price {
        pub cents: u64,
        pub id: Id<Price>,
    }
}

#[table(version = 2, global)]
struct Price {
    cents: u64,
    id: Id<Price>,
    note: String,
}

impl charpente::core::migration::TableMigration for Price {
    type Prev = PriceV1;
    fn migrate(prev: PriceV1) -> Result<Price, charpente::core::migration::MigrationError> {
        Ok(Price {
            cents: prev.cents,
            id: Id::from_raw(prev.id.raw()),
            note: String::new(),
        })
    }
}

/// A new version starts on a log that the build before it was killed on, and then goes on, or is
/// taken back first. Replay can't decode that build's rows as its own and has to find the key of
/// each. It used to take a row's first 8 bytes, here the price, and one row was left of the three.
#[test]
fn a_new_version_keeps_every_row_of_a_table_whose_id_is_not_its_first_field() {
    let open = |sim: &Sim, schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema);
    let old = || Schema::new().table::<price_before::Price>();
    let new = || Schema::new().table::<Price>().migration::<Price>("Price");
    for taken_back in [false, true] {
        let sim = Sim::with_faults(0x1D_1A57, FaultConfig::none());
        let mut db = open(&sim, old()).unwrap();
        for id in 1..=4 {
            let price = price_before::Price {
                cents: 500,
                id: Id::from_raw(id),
            };
            db.transact(|tx| -> Result<(), ()> {
                tx.put(&price);
                Ok(())
            })
            .unwrap();
        }
        let gone = Id::<price_before::Price>::from_raw(4);
        db.transact(|tx| -> Result<(), ()> {
            tx.delete(gone);
            Ok(())
        })
        .unwrap();
        sim.restart(); // a `kill -9` before the next checkpoint
        drop(db);

        let refused = open(&sim, new()).unwrap_err().to_string();
        assert!(refused.contains("unrecovered writes"), "{refused}");
        if taken_back {
            let snap = open(&sim, old()).unwrap().snapshot().unwrap();
            let rows = snap.scan::<price_before::Price>().unwrap();
            let rows: Vec<_> = rows.iter().map(|p| (p.id.raw(), p.cents)).collect();
            assert_eq!(rows, [(1, 500), (2, 500), (3, 500)]);
        }
        let mut db = open(&sim, new()).unwrap();
        db.migrate_schema().unwrap();
        let snap = db.snapshot().unwrap();
        let rows = snap.scan::<Price>().unwrap();
        let rows: Vec<_> = rows.iter().map(|p| (p.id.raw(), p.cents)).collect();
        assert_eq!(rows, [(1, 500), (2, 500), (3, 500)]);
        for id in 1..=3 {
            let price = snap.get(Id::<Price>::from_raw(id)).unwrap();
            assert_eq!(price.map(|p| p.id.raw()), Some(id));
        }
    }
}

/// A batch is one commit point (MANIFESTO §5): a failure anywhere in it must
/// leave the store exactly where it started, not partway through.
#[test]
fn apply_batch_rolls_back_every_record_when_one_fails() {
    let (_sim, store) = quiet_store();
    store
        .apply(0, |w| w.put(UNSCOPED, &invoice(1, 1, 100)))
        .unwrap();

    let records: Vec<(u64, &[u8])> = vec![(1, b"a"), (2, b"b"), (3, b"c")];
    let err = store
        .apply_batch(&records, |w, seq, _payload| {
            if seq == 3 {
                return Err(io::Error::other("the third record refuses"));
            }
            w.put(UNSCOPED, &invoice(seq + 10, 1, 500))
        })
        .expect_err("the third record's failure must fail the whole batch");
    assert_eq!(err.to_string(), "the third record refuses");

    assert_eq!(
        store.applied_seq().unwrap(),
        Some(0),
        "a failed batch must not move applied_seq — the store is a materialization \
         of the log, and a partly-applied batch corresponds to no single commit point"
    );
    let snap = store.snapshot().unwrap();
    assert_eq!(
        snap.scan::<Invoice>().unwrap().len(),
        1,
        "records 1 and 2 succeeded inside the txn but must roll back with record 3"
    );
}

/// The happy path: every record lands and applied_seq ends at the last seq.
#[test]
fn apply_batch_commits_every_record_and_ends_at_the_last_seq() {
    let (_sim, store) = quiet_store();

    let records: Vec<(u64, &[u8])> = vec![(0, b"a"), (1, b"b"), (2, b"c")];
    store
        .apply_batch(&records, |w, seq, _payload| {
            w.put(UNSCOPED, &invoice(seq + 1, 1, 100))
        })
        .expect("all three records apply");

    assert_eq!(store.applied_seq().unwrap(), Some(2));
    assert_eq!(
        store.snapshot().unwrap().scan::<Invoice>().unwrap().len(),
        3
    );
}

/// Gapless is preserved, not traded away: it used to cost a read txn per
/// record, and now costs one read txn plus a running counter. Both shapes of
/// violation must still fire — a wrong first seq, and a gap mid-batch.
#[test]
#[should_panic(expected = "apply must be gapless")]
fn apply_batch_rejects_a_wrong_first_seq() {
    let (_sim, store) = quiet_store();
    let records: Vec<(u64, &[u8])> = vec![(7, b"a")];
    let _ = store.apply_batch(&records, |w, _seq, _p| w.put(UNSCOPED, &invoice(1, 1, 1)));
}

#[test]
#[should_panic(expected = "apply must be gapless")]
fn apply_batch_rejects_a_gap_in_the_middle_of_a_batch() {
    let (_sim, store) = quiet_store();
    let records: Vec<(u64, &[u8])> = vec![(0, b"a"), (1, b"b"), (3, b"c")];
    let _ = store.apply_batch(&records, |w, seq, _p| {
        w.put(UNSCOPED, &invoice(seq + 1, 1, 1))
    });
}

/// Spec §3's new invariant, from the reader's side: a read taken through the
/// Writer inside a batch sees the batch's OWN writes, because it reads through
/// the batch's transaction. This is why in-closure reads are correct by
/// construction and need no assertion — and this test is what makes that
/// claim falsifiable rather than asserted in a comment.
#[test]
fn a_read_through_the_writer_inside_a_batch_sees_the_batch_so_far() {
    let (_sim, store) = quiet_store();
    let records: Vec<(u64, &[u8])> = vec![(0, b"a"), (1, b"b")];
    let mut seen = Vec::new();
    store
        .apply_batch(&records, |w, seq, _payload| {
            seen.push(w.applied_seq()?);
            w.put(UNSCOPED, &invoice(seq + 1, 1, 100))
        })
        .expect("both records apply");

    assert_eq!(
        seen,
        vec![None, Some(0)],
        "the second record must observe the first record's applied_seq bump — a \
         fresh read txn opened mid-batch would have shown None twice"
    );
}

/// An empty batch must cost nothing: no read txn, no write txn, no commit.
/// `applied_seq() == None` alone would be vacuous here — a write transaction
/// opened and committed with an empty loop body also leaves `applied_seq` at
/// `None`, so that assertion cannot tell "never touched disk" from "touched
/// disk and did nothing". Counting disk ops is what makes the "cost nothing"
/// claim in this comment falsifiable rather than merely stated.
#[test]
fn apply_batch_of_nothing_is_a_no_op() {
    let (_sim, store, counts) = counting_store();
    let before = counts.total();
    store
        .apply_batch(&[], |w, _s, _p| w.put(UNSCOPED, &invoice(1, 1, 1)))
        .expect("an empty batch is a no-op");
    let after = counts.total();
    assert_eq!(store.applied_seq().unwrap(), None);
    assert_eq!(
        after, before,
        "an empty batch must not touch disk at all — no read txn to check applied_seq, \
         no write txn, no commit"
    );
}

// ---------------------------------------------------- an index comes later

/// One table in two builds of an app: the second has put `#[index]` on a field.
mod before {
    use super::*;

    #[table(global)]
    pub struct Note {
        pub id: Id<Note>,
        pub author: u64,
    }
}

mod after {
    use super::*;

    #[table(global)]
    pub struct Note {
        pub id: Id<Note>,
        #[index]
        pub author: u64,
    }
}

/// `#[index]` on a field that has been there all along changes neither the table's version nor
/// its fingerprint, so nothing asks for a migration.
#[test]
fn an_index_added_to_a_field_finds_the_rows_that_were_there() {
    let sim = Sim::with_faults(0x1DE_0001, FaultConfig::none());
    let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema).unwrap();
    let mut db = open(Schema::new().table::<before::Note>());
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&before::Note {
            id: Id::from_raw(1),
            author: 7,
        });
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap();
    drop(db);
    let db = open(Schema::new().table::<after::Note>());
    let notes = after::Note::by_author(&db.snapshot().unwrap(), &7).unwrap();
    assert_eq!(notes.iter().map(|n| n.id.raw()).collect::<Vec<_>>(), [1]);
}

// ---------------------------------------- an old shape that isn't the old one

/// GUIDE §12's worked example, word for word: the old shape is another struct, so it spells
/// `Id<WidgetV1>` where the table that wrote the rows had `Id<Widget>`.
mod the_guides_example {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    pub mod before {
        use charpente::{Id, table};
        #[table(global)]
        pub struct Widget {
            pub id: Id<Widget>,
            pub count: u32,
        }
    }

    #[row_shape(version = 1)]
    pub struct WidgetV1 {
        pub id: Id<WidgetV1>,
        pub count: u32,
    }

    #[table(version = 2, global)]
    pub struct Widget {
        pub id: Id<Widget>,
        pub count: u32,
        pub label: String,
    }

    impl TableMigration for Widget {
        type Prev = WidgetV1;
        fn migrate(prev: WidgetV1) -> Result<Widget, MigrationError> {
            Ok(Widget {
                id: Id::from_raw(prev.id.raw()),
                count: prev.count,
                label: String::new(),
            })
        }
    }
}

#[test]
fn the_guides_migration_is_taken() {
    use the_guides_example::{Widget, before};
    let sim = Sim::with_faults(0x2EB7_0080, FaultConfig::none());
    let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema).unwrap();
    let mut db = open(Schema::new().table::<before::Widget>());
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&before::Widget {
            id: Id::from_raw(1),
            count: 7,
        });
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap();
    drop(db);
    let mut db = open(
        Schema::new()
            .table::<Widget>()
            .migration::<Widget>("Widget"),
    );
    db.migrate_schema().unwrap();
    let rows = db.snapshot().unwrap().scan::<Widget>().unwrap();
    assert_eq!((rows[0].count, rows[0].label.as_str()), (7, ""));
}

mod boxes {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    pub mod before {
        use charpente::{Id, table};
        #[table(global)]
        pub struct Package {
            pub id: Id<Package>,
            pub width: u64,
            pub height: u64,
        }
    }

    /// Declares one old shape of `Package` and the step from it, in a module of its own.
    macro_rules! after {
        ($module:ident, $old:ident { $($field:ident: $ty:ty),* }, $prev:ident => $width:expr, $height:expr) => {
            pub mod $module {
                use super::*;
                #[row_shape(version = 1)]
                pub struct $old { pub id: Id<$old>, $(pub $field: $ty),* }
                #[table(version = 2, global)]
                pub struct Package { pub id: Id<Package>, pub width: u64, pub height: u64, pub depth: u64 }
                impl TableMigration for Package {
                    type Prev = $old;
                    fn migrate($prev: $old) -> Result<Package, MigrationError> {
                        Ok(Package { id: Id::from_raw($prev.id.raw()), width: $width, height: $height, depth: 1 })
                    }
                }
            }
        };
    }
    after!(right, PackageV1 { width: u64, height: u64 }, prev => prev.width, prev.height);
    after!(swapped, PackageV1 { height: u64, width: u64 }, prev => prev.width, prev.height);
    after!(renamed, PackageV1 { depth: u64, height: u64 }, prev => prev.depth, prev.height);
    after!(retyped, PackageV1 { width: i64, height: u64 }, prev => prev.width as u64, prev.height);
    after!(short, PackageV1 { width: u64 }, prev => prev.width, 0);
}

/// A `#[row_shape]` that isn't the shape the rows were written in can decode them all the same,
/// and then the migration stores wrong values and reports nothing. The table's version record
/// holds the fingerprint of the shape they were written in, so the start refuses it.
#[test]
fn an_old_shape_that_the_rows_were_not_written_in_is_refused_by_name() {
    use boxes::{before, renamed, retyped, right, short, swapped};
    macro_rules! start {
        ($after:ident) => {{
            let sim = Sim::with_faults(0x2EB7_0081, FaultConfig::none());
            let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema);
            let mut db = open(Schema::new().table::<before::Package>()).unwrap();
            db.transact(|tx| -> Result<(), ()> {
                tx.put(&before::Package {
                    id: Id::from_raw(1),
                    width: 2,
                    height: 30,
                });
                Ok(())
            })
            .unwrap();
            db.checkpoint().unwrap();
            drop(db);
            let schema = Schema::new()
                .table::<$after::Package>()
                .migration::<$after::Package>("Package");
            let mut db = open(schema).unwrap();
            let answer = db.migrate_schema().map(|()| {
                let rows = db.snapshot().unwrap().scan::<$after::Package>().unwrap();
                (rows[0].width, rows[0].height)
            });
            drop(db);
            if answer.is_err() {
                open(Schema::new().table::<before::Package>()).expect("the build before it starts");
            }
            answer
        }};
    }
    assert_eq!(start!(right).unwrap(), (2, 30));
    for (wrong, answer) in [
        ("swapped", start!(swapped)),
        ("renamed", start!(renamed)),
        ("retyped", start!(retyped)),
        ("short", start!(short)),
    ] {
        let err = answer.expect_err(wrong);
        assert!(Refusal::of(&err).is_some(), "{wrong}: {err}");
        let text = err.to_string();
        let (before, rest) = text.split_once(" (0x").expect("the shape compiled");
        let (_, after) = rest
            .split_once(" recorded with the rows). ")
            .expect("and the one recorded");
        assert_eq!(
            before,
            "table \"Package\" has rows of version 1, and the #[row_shape(version = 1)] in this \
             binary is not the shape that its rows were written in",
            "{wrong}"
        );
        assert_eq!(
            after,
            "It could take one row for another, or read wrong values, and report nothing. No row \
             was changed. Fix: give the #[row_shape] the fields that the #[table] had at version 1, \
             with the same names, in the same order, and with every type spelled as it was there, \
             and start again. If one of those types has changed since, don't put today's there: it \
             passes this check and can read wrong values. Keep the old one, and give it its old \
             name beside the shape, in a module of its own, as in `use super::StateV1 as State;` \
             (GUIDE §12, \"A type that changed since\")",
            "{wrong}"
        );
    }
}

/// `Doc` at versions 1, 2 and 3. `later` has an old shape of version 2 that is a step itself, and
/// `mislaid` has the fields of version 1 in another order.
mod docs {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    thread_local! {
        /// How many more rows the step from version 1 takes.
        pub static TAKES: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
    }

    pub mod first {
        use charpente::{Id, table};
        #[table(global)]
        pub struct Doc {
            pub id: Id<Doc>,
            pub parent: Option<Id<Doc>>,
            pub a: u64,
            pub b: u64,
        }
    }

    macro_rules! later {
        ($module:ident, $($field:ident),*) => {
            pub mod $module {
                use super::*;
                #[row_shape(version = 1)]
                pub struct DocV1 { pub id: Id<DocV1>, pub parent: Option<Id<DocV1>>, $(pub $field: u64),* }
                #[row_shape(version = 2)]
                pub struct DocV2 { pub id: Id<DocV2>, pub a: u64, pub b: u64 }
                impl TableMigration for DocV2 {
                    type Prev = DocV1;
                    fn migrate(prev: DocV1) -> Result<DocV2, MigrationError> {
                        if TAKES.get() == 0 {
                            return Err(MigrationError::Reject("no more".to_string()));
                        }
                        TAKES.set(TAKES.get() - 1);
                        Ok(DocV2 { id: Id::from_raw(prev.id.raw()), a: prev.a, b: prev.b })
                    }
                }
                #[table(version = 3, global)]
                pub struct Doc { pub id: Id<Doc>, pub sum: u64 }
                impl TableMigration for Doc {
                    type Prev = DocV2;
                    fn migrate(prev: DocV2) -> Result<Doc, MigrationError> {
                        Ok(Doc { id: Id::from_raw(prev.id.raw()), sum: prev.a * 10 + prev.b })
                    }
                }
                pub fn schema() -> charpente::Schema {
                    charpente::Schema::new().table::<Doc>().migration::<DocV2>("Doc").migration::<Doc>("Doc")
                }
            }
        };
    }
    later!(later, a, b);
    later!(mislaid, b, a);

    /// The build between them.
    pub mod second {
        use super::*;
        #[table(version = 2, global)]
        pub struct Doc {
            pub id: Id<Doc>,
            pub a: u64,
            pub b: u64,
        }
        impl TableMigration for Doc {
            type Prev = later::DocV1;
            fn migrate(prev: later::DocV1) -> Result<Doc, MigrationError> {
                Ok(Doc {
                    id: Id::from_raw(prev.id.raw()),
                    a: prev.a,
                    b: prev.b,
                })
            }
        }
    }
}

/// What the check can't know must not stop a start: the record of an interrupted migration holds
/// the shape that it goes to, and of a chain only the first step reads stored rows.
#[test]
fn an_old_shape_is_compared_only_with_rows_that_it_will_read() {
    use docs::{TAKES, first, later, mislaid, second};
    let sim = Sim::with_faults(0x2EB7_0082, FaultConfig::none());
    let cfg = DbConfig {
        migration_batch_size: 1,
        ..DbConfig::default()
    };
    let open = |sim: &Sim, schema| Db::open(Box::new(sim.disk()), cfg.clone(), schema).unwrap();
    let write = |sim: &Sim| {
        let mut db = open(sim, Schema::new().table::<first::Doc>());
        db.transact(|tx| -> Result<(), ()> {
            for id in 1..=2 {
                tx.put(&first::Doc {
                    id: Id::from_raw(id),
                    parent: Some(Id::from_raw(1)),
                    a: id,
                    b: 5,
                });
            }
            Ok(())
        })
        .unwrap();
        db.checkpoint().unwrap();
    };
    let sums = |db: &Db| -> Vec<u64> {
        let rows = db.snapshot().unwrap().scan::<later::Doc>().unwrap();
        rows.iter().map(|doc| doc.sum).collect()
    };

    // Version 1's rows are read by the chain's first step, so its shape has to be theirs.
    write(&sim);
    let mut db = open(&sim, mislaid::schema());
    let err = db.migrate_schema().unwrap_err().to_string();
    assert!(
        err.contains("the #[row_shape(version = 1)] in this binary"),
        "{err}"
    );
    drop(db);

    // Interrupted between the two rows, and finished by the next start.
    let mut db = open(&sim, later::schema());
    TAKES.set(3);
    let stopped = db.migrate_schema().unwrap_err().to_string();
    TAKES.set(u32::MAX);
    assert!(stopped.contains("row 2 to version 3: no more"), "{stopped}");
    drop(db);
    let mut db = open(&sim, later::schema());
    db.migrate_schema().unwrap();
    assert_eq!(sums(&db), [15, 25]);

    // Rows at version 2 are never read by the step from version 1, whatever its shape says.
    let sim = Sim::with_faults(0x2EB7_0083, FaultConfig::none());
    write(&sim);
    let schema = Schema::new()
        .table::<second::Doc>()
        .migration::<second::Doc>("Doc");
    open(&sim, schema).migrate_schema().unwrap();
    let mut db = open(&sim, mislaid::schema());
    db.migrate_schema().unwrap();
    drop(db);
    assert_eq!(sums(&open(&sim, later::schema())), [15, 25]);
}

/// `Cents` was called `Money` when the rows were written. The comparison is of the text, so the
/// old shape has to call it that, and an alias beside it is enough: no name is frozen for good.
mod prices {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    pub type Cents = u64;

    pub mod before {
        use charpente::{Id, table};
        pub type Money = u64;
        #[table(global)]
        pub struct Price {
            pub id: Id<Price>,
            pub amount: Money,
        }
    }

    macro_rules! after {
        ($module:ident, $ty:ident, $($alias:item)?) => {
            pub mod $module {
                use super::*;
                mod old {
                    use super::*;
                    $($alias)?
                    #[row_shape(version = 1)]
                    pub struct PriceV1 { pub id: Id<PriceV1>, pub amount: $ty }
                }
                #[table(version = 2, global)]
                pub struct Price { pub id: Id<Price>, pub amount: Cents, pub paid: bool }
                impl TableMigration for Price {
                    type Prev = old::PriceV1;
                    fn migrate(prev: old::PriceV1) -> Result<Price, MigrationError> {
                        Ok(Price { id: Id::from_raw(prev.id.raw()), amount: prev.amount, paid: false })
                    }
                }
            }
        };
    }
    after!(renamed, Cents,);
    after!(aliased, Money, use super::Cents as Money;);
}

#[test]
fn a_type_that_was_renamed_since_keeps_its_old_name_beside_the_old_shape() {
    use prices::{aliased, before, renamed};
    let sim = Sim::with_faults(0x2EB7_0084, FaultConfig::none());
    let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema).unwrap();
    let mut db = open(Schema::new().table::<before::Price>());
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&before::Price {
            id: Id::from_raw(1),
            amount: 700,
        });
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    let schema = Schema::new()
        .table::<renamed::Price>()
        .migration::<renamed::Price>("Price");
    let err = open(schema).migrate_schema().unwrap_err().to_string();
    assert!(
        err.contains("with every type spelled as it was there"),
        "{err}"
    );

    let schema = Schema::new()
        .table::<aliased::Price>()
        .migration::<aliased::Price>("Price");
    let mut db = open(schema);
    db.migrate_schema().unwrap();
    let rows = db.snapshot().unwrap().scan::<aliased::Price>().unwrap();
    assert_eq!((rows[0].amount, rows[0].paid), (700, false));
}

/// `State` gained a variant in the middle, and the old one is kept as `StateV1`.
mod invoices {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::core::table::Codec;
    use charpente::{Id, row_shape, table};
    use std::io;

    macro_rules! state {
        ($name:ident { $($variant:ident = $tag:literal),* }) => {
            #[derive(Debug, Clone, Copy, PartialEq)]
            pub enum $name { $($variant = $tag),* }
            impl Codec for $name {
                fn encode(&self, out: &mut Vec<u8>) {
                    (*self as u8).encode(out);
                }
                fn decode(input: &mut &[u8]) -> io::Result<Self> {
                    match u8::decode(input)? {
                        $($tag => Ok($name::$variant),)*
                        tag => Err(io::Error::other(format!("no state {tag}"))),
                    }
                }
            }
        };
    }
    state!(StateV1 { Draft = 0, Final = 1, Paid = 2 });
    state!(State { Draft = 0, Sent = 1, Final = 2, Paid = 3 });

    pub mod before {
        pub use super::StateV1 as State;
        use charpente::{Id, table};
        #[table(global)]
        pub struct Invoice {
            pub id: Id<Invoice>,
            pub state: State,
        }
    }

    fn carried(old: StateV1) -> State {
        match old {
            StateV1::Draft => State::Draft,
            StateV1::Final => State::Final,
            StateV1::Paid => State::Paid,
        }
    }

    macro_rules! after {
        ($module:ident, $ty:ident, $prev:ident => $state:expr $(, $import:item)?) => {
            pub mod $module {
                use super::*;
                mod old {
                    use super::*;
                    $($import)?
                    #[row_shape(version = 1)]
                    pub struct InvoiceV1 { pub id: Id<InvoiceV1>, pub state: $ty }
                }
                #[table(version = 2, global)]
                pub struct Invoice { pub id: Id<Invoice>, pub state: State }
                impl TableMigration for Invoice {
                    type Prev = old::InvoiceV1;
                    fn migrate($prev: old::InvoiceV1) -> Result<Invoice, MigrationError> {
                        Ok(Invoice { id: Id::from_raw($prev.id.raw()), state: $state })
                    }
                }
            }
        };
    }
    after!(kept, StateV1, prev => carried(prev.state));
    after!(aliased, State, prev => carried(prev.state), use super::StateV1 as State;);
    after!(todays, State, prev => prev.state);
}

/// An old shape that names the kept enum is refused, and rightly: nothing says that `StateV1` is
/// what was called `State`. Following "every type spelled as it was there" alone leads to today's
/// `State`, which passes and falsifies two of three rows, so the refusal says what to do instead.
#[test]
fn a_type_that_changed_since_is_kept_under_its_old_name_beside_the_old_shape() {
    use invoices::{State, aliased, before, kept, todays};
    macro_rules! start {
        ($after:ident) => {{
            let sim = Sim::with_faults(0x2EB7_0086, FaultConfig::none());
            let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema);
            let mut db = open(Schema::new().table::<before::Invoice>()).unwrap();
            db.transact(|tx| -> Result<(), ()> {
                use before::State::{Draft, Final, Paid};
                for (id, state) in [(1, Draft), (2, Final), (3, Paid)] {
                    tx.put(&before::Invoice {
                        id: Id::from_raw(id),
                        state,
                    });
                }
                Ok(())
            })
            .unwrap();
            db.checkpoint().unwrap();
            drop(db);
            let schema = Schema::new()
                .table::<$after::Invoice>()
                .migration::<$after::Invoice>("Invoice");
            let mut db = open(schema).unwrap();
            db.migrate_schema().map(|()| {
                let rows = db.snapshot().unwrap().scan::<$after::Invoice>().unwrap();
                rows.iter().map(|row| row.state).collect::<Vec<_>>()
            })
        }};
    }
    let text = start!(kept).unwrap_err().to_string();
    assert!(
        text.contains("Keep the old one, and give it its old name beside the shape"),
        "{text}"
    );
    assert_eq!(
        start!(aliased).unwrap(),
        [State::Draft, State::Final, State::Paid]
    );
    assert_eq!(
        start!(todays).unwrap(),
        [State::Draft, State::Sent, State::Final],
        "what the refusal warns of"
    );
}

/// Two fields of eight bytes, one of them the id, and an old shape that has them in the other
/// order. `plain` has the right one, and says `u64` for its id.
mod labels {
    use charpente::core::migration::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    pub mod before {
        use charpente::{Id, table};
        #[table(global)]
        pub struct Label {
            pub cents: u64,
            pub id: Id<Label>,
        }
    }

    macro_rules! after {
        ($module:ident, { $($fields:tt)* }, $prev:ident => $id:expr) => {
            pub mod $module {
                use super::*;
                #[row_shape(version = 1)]
                pub struct LabelV1 { $($fields)* }
                #[table(version = 2, global)]
                pub struct Label { pub id: Id<Label>, pub cents: u64, pub text: String }
                impl TableMigration for Label {
                    type Prev = LabelV1;
                    fn migrate($prev: LabelV1) -> Result<Label, MigrationError> {
                        Ok(Label { id: Id::from_raw($id), cents: $prev.cents, text: String::new() })
                    }
                }
                pub fn schema() -> charpente::Schema {
                    charpente::Schema::new().table::<Label>().migration::<Label>("Label")
                }
            }
        };
    }
    after!(swapped, { pub id: Id<LabelV1>, pub cents: u64 }, prev => prev.id.raw());
    after!(plain, { pub cents: u64, pub id: u64 }, prev => prev.id);
}

/// A start replays the rows that the build before it was killed on, and reads the key of each
/// through the old shape. It files them before any migration looks at them, and the next start
/// finds them where they are. So an old shape that isn't theirs is refused there already: this
/// one reads the price as the key, and would leave one row of three.
#[test]
fn an_old_shape_that_is_not_the_rows_own_files_none_of_them() {
    use labels::{before, plain, swapped};
    let sim = Sim::with_faults(0x2EB7_0085, FaultConfig::none());
    let open = |schema| Db::open(Box::new(sim.disk()), DbConfig::default(), schema);
    let old = || Schema::new().table::<before::Label>();
    let mut db = open(old()).unwrap();
    for id in 1..=3 {
        db.transact(|tx| -> Result<(), ()> {
            tx.put(&before::Label {
                cents: 500,
                id: Id::from_raw(id),
            });
            Ok(())
        })
        .unwrap();
    }
    sim.restart(); // a `kill -9` before the next checkpoint
    drop(db);

    let refused = open(swapped::schema()).unwrap_err();
    assert!(Refusal::of(&refused).is_some(), "{refused}");
    let refused = refused.to_string();

    let snap = open(old()).unwrap().snapshot().unwrap();
    let rows = snap.scan::<before::Label>().unwrap();
    let rows: Vec<_> = rows.iter().map(|l| (l.id.raw(), l.cents)).collect();
    assert_eq!(rows, [(1, 500), (2, 500), (3, 500)], "after: {refused}");
    assert!(
        refused.contains("is not the shape that its rows were written in"),
        "{refused}"
    );
    drop(snap);

    // `id: u64` reads the same bytes as `id: Id<Label>`, and `#[row_shape]` takes either.
    let mut db = open(plain::schema()).unwrap();
    db.migrate_schema().unwrap();
    let rows = db.snapshot().unwrap().scan::<plain::Label>().unwrap();
    let rows: Vec<_> = rows.iter().map(|l| (l.id.raw(), l.cents)).collect();
    assert_eq!(rows, [(1, 500), (2, 500), (3, 500)]);
}
