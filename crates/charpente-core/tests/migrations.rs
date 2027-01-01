//! Migration flagship properties (spec docs/superpowers/specs/
//! 2026-07-16-migrations-design.md §6, migrations T9): crash-at-any-point
//! resumability against the uninterrupted twin, the RED-provable drift
//! meta-test (hard rule 3), multi-step chain determinism, in-flight-target
//! refusal + rejection-mid-chain, index-rebuild idempotency, and replay
//! determinism. No row here starts with its id, so a replay that guesses where
//! it is files rows under wrong keys. Fixtures duplicate migration_gate.rs's
//! WidgetV1/WidgetDrifted/Widget2 (integration test binaries do not share code
//! in this repo — materialize.rs vs engine.rs precedent) plus a new Widget3
//! step.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use charpente_core::db::{
    Db, DbConfig, Refusal, Schema, Seeder, TableBehindRefusal, Tenant, Tx, TxError,
};
use charpente_core::migration::{MigrationError, SchemaVersion, TableMigration, schema_version_id};
use charpente_core::table::{Codec, Id, IndexDef, Row, RowShape, UNSCOPED, Unscoped, View};
use charpente_sim::checks::Losses;
use charpente_sim::{FaultConfig, Sim, run_universes_swarm_with};

struct WidgetV1 {
    id: Id<WidgetV1>,
    count: u32,
}
impl Row for WidgetV1 {
    type Scope = Unscoped;
    const TABLE: &'static str = "Widget";
    const INDEXES: &'static [IndexDef<WidgetV1>] = &[];
    const VERSION: u32 = 1;
    const FINGERPRINT: Option<u64> = Some(0x1111);
    fn id(&self) -> Id<WidgetV1> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<WidgetV1> {
        let input = &mut &bytes[..];
        Ok(WidgetV1 {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
        })
    }
}
impl RowShape for WidgetV1 {
    const VERSION: u32 = 1;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<WidgetV1> {
        <WidgetV1 as Row>::decode_row(bytes)
    }
}

struct WidgetDrifted {
    id: Id<WidgetDrifted>,
    count: u32,
    extra: bool,
}
impl Row for WidgetDrifted {
    type Scope = Unscoped;
    const TABLE: &'static str = "Widget";
    const INDEXES: &'static [IndexDef<WidgetDrifted>] = &[];
    const VERSION: u32 = 1;
    const FINGERPRINT: Option<u64> = Some(0x2222);
    fn id(&self) -> Id<WidgetDrifted> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
        self.extra.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<WidgetDrifted> {
        let input = &mut &bytes[..];
        Ok(WidgetDrifted {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
            extra: bool::decode(input)?,
        })
    }
}

struct Widget2 {
    id: Id<Widget2>,
    count: u32,
    label: String,
}
impl Row for Widget2 {
    type Scope = Unscoped;
    const TABLE: &'static str = "Widget";
    const INDEXES: &'static [IndexDef<Widget2>] = &[];
    const VERSION: u32 = 2;
    const FINGERPRINT: Option<u64> = Some(0x4444);
    fn id(&self) -> Id<Widget2> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
        self.label.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Widget2> {
        let input = &mut &bytes[..];
        Ok(Widget2 {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
            label: String::decode(input)?,
        })
    }
}
impl RowShape for Widget2 {
    const VERSION: u32 = 2;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Widget2> {
        <Widget2 as Row>::decode_row(bytes)
    }
}
impl TableMigration for Widget2 {
    type Prev = WidgetV1;
    fn migrate(prev: WidgetV1) -> Result<Widget2, MigrationError> {
        Ok(Widget2 {
            id: Id::from_raw(prev.id.raw()),
            count: prev.count,
            label: "migrated".to_string(),
        })
    }
}

struct Widget3 {
    id: Id<Widget3>,
    count: u32,
    label: String,
    tag: u8,
}
impl Row for Widget3 {
    type Scope = Unscoped;
    const TABLE: &'static str = "Widget";
    const INDEXES: &'static [IndexDef<Widget3>] = &[];
    const VERSION: u32 = 3;
    const FINGERPRINT: Option<u64> = Some(0x5555);
    fn id(&self) -> Id<Widget3> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
        self.label.encode(out);
        self.tag.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Widget3> {
        let input = &mut &bytes[..];
        Ok(Widget3 {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
            label: String::decode(input)?,
            tag: u8::decode(input)?,
        })
    }
}
impl RowShape for Widget3 {
    const VERSION: u32 = 3;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Widget3> {
        <Widget3 as Row>::decode_row(bytes)
    }
}
impl TableMigration for Widget3 {
    type Prev = Widget2;
    fn migrate(prev: Widget2) -> Result<Widget3, MigrationError> {
        Ok(Widget3 {
            id: Id::from_raw(prev.id.raw()),
            count: prev.count,
            label: prev.label,
            tag: 9,
        })
    }
}

/// Rounds a seeding helper gets before it stops: each round is one boot and
/// one write, and a round that meets fault fallout restarts and goes again.
const SEED_ROUNDS: u32 = 64;
const _: () = assert!(SEED_ROUNDS == 64);
/// Rounds an open-and-migrate helper gets, the barrier remedy's included.
const MIGRATE_ROUNDS: u32 = 128;
const _: () = assert!(MIGRATE_ROUNDS == 128);

fn cfg() -> DbConfig {
    DbConfig {
        store_path: "t.redb".into(),
        ..DbConfig::default()
    }
}

fn seed_v1(sim: &Sim, rows: u64) {
    let mut db = Db::open(
        Box::new(sim.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    db.transact(|tx| -> Result<(), ()> {
        for i in 0..rows {
            tx.put(&WidgetV1 {
                id: Id::from_raw(i),
                count: i as u32,
            });
        }
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap(); // clean shutdown: the tail is drained
}

/// `seed_v1` with faults mapped to `Err`, wrapped in the same
/// fault-classified restart loop as the main workload: a faulted universe
/// can fail the SEED too. `Ok(Some(ack))`: the seed completed, and its one
/// record is acked in `losses` as `ack`, every row of the seed being that
/// record's. `Ok(None)` means the round budget exhausted
/// without ever hitting a non-fallout error — every round was fault-fallout
/// — so there is no store to migrate and the caller gives the universe up
/// (S3b item 4: it used to pass as inconclusive): the same harsh-config
/// non-convergence class as `open_and_migrate_with_remedy`'s `Ok(None)`
/// (e.g. a config with only `write_error` active and no crash axes at all
/// can still, for an unlucky seed, fail every write attempt across the
/// whole budget). It also means a durable refusal ended the loop, and the
/// universe is already given up under that name. `killed`: the build stops
/// before the store has the seed on disk, so the next one replays it.
fn seed_v1_result(
    sim: &Sim,
    losses: &mut Losses,
    rows: u64,
    killed: bool,
) -> Result<Option<usize>, String> {
    for _round in 0..SEED_ROUNDS {
        let attempt: io::Result<(Db, u64)> = (|| {
            let mut db = Db::open(
                Box::new(sim.disk()),
                cfg(),
                Schema::new().table::<WidgetV1>(),
            )?;
            db.transact(|tx| -> Result<(), ()> {
                for i in 0..rows {
                    tx.put(&WidgetV1 {
                        id: Id::from_raw(i),
                        count: i as u32,
                    });
                }
                Ok(())
            })
            .map_err(|e| match e {
                TxError::Io(e) => e,
                other => io::Error::other(format!("unexpected tx error while seeding: {other:?}")),
            })?;
            let seq = db
                .last_applied()
                .expect("the seed's transact committed one record");
            if !killed {
                db.checkpoint()?;
            }
            Ok((db, seq))
        })();
        match attempt {
            Ok((db, seq)) => {
                let label = format!("the seed: {rows} WidgetV1 rows in one transact");
                let ack = losses.acked(&db, seq, label);
                if killed {
                    sim.restart();
                }
                return Ok(Some(ack));
            }
            Err(e) => {
                let msg = e.to_string();
                if charpente_sim::checks::durable_refusal(sim, &msg)? {
                    return Ok(None);
                }
                if !charpente_sim::checks::is_fault_fallout(&msg) {
                    return Err(format!("non-injected failure while seeding: {msg}"));
                }
                sim.restart();
            }
        }
    }
    Ok(None)
}

/// Opens under the `Widget2` schema and runs `migrate_schema`, retrying
/// through the fault matrix; on the upgrade-barrier refusal — a full
/// rebuild-from-WAL replaying a table that never started migrating, the one
/// barrier case the migrations T9 interlude fix (commit f1b711e) keeps
/// fail-closed — models the operator remedy: boot the v1 binary once (open +
/// drop; replay-then-checkpoint-at-open clears the tail), then resume
/// retrying the real open+migrate. Remedy rounds share the SAME bounded
/// round budget as ordinary retries. `Ok(None)` means the budget exhausted
/// without ever hitting a non-fallout, non-barrier error — every round was
/// fallout or a legitimately-remedied barrier, so there is no migrated store
/// to compare and the caller gives the universe up (harsh-config
/// non-convergence; S3b item 4: it used to pass as inconclusive), never
/// fails it. It also means a durable refusal ended the loop, which no
/// restart clears, and the universe is already given up under its name
/// (`checks::durable_refusal`). Every open that succeeds, the remedy's
/// included, is judged by `losses.opened` before it migrates anything: a
/// store rebuilt from a log whose horizon reset can cut the seed at any of
/// them (Finding 3, below), and `Err` there is the run's failure.
fn open_and_migrate_with_remedy(
    sim: &Sim,
    losses: &mut Losses,
    db_cfg: DbConfig,
) -> Result<Option<Db>, String> {
    let mut remedy_pending = false;
    for _round in 0..MIGRATE_ROUNDS {
        if remedy_pending {
            match Db::open(
                Box::new(sim.disk()),
                cfg(),
                Schema::new().table::<WidgetV1>(),
            ) {
                Ok(remedy_db) => {
                    losses.opened(&remedy_db)?;
                    drop(remedy_db);
                    remedy_pending = false;
                }
                Err(e) => {
                    let msg = e.to_string();
                    // No restart clears a durable refusal (S5 re-review R-M2),
                    // and only a fired durable-corruption fault excuses one
                    // (S3b item 0), so it is judged before the fallout check.
                    if charpente_sim::checks::durable_refusal(sim, &msg)? {
                        return Ok(None);
                    }
                    if !charpente_sim::checks::is_fault_fallout(&msg) {
                        return Err(format!("non-injected failure during barrier remedy: {msg}"));
                    }
                    sim.restart();
                }
            }
            continue;
        }
        let schema = Schema::new()
            .table::<Widget2>()
            .migration::<Widget2>("Widget");
        let migrated = match Db::open(Box::new(sim.disk()), db_cfg.clone(), schema) {
            Ok(mut d) => {
                losses.opened(&d)?;
                d.migrate_schema().map(|()| d)
            }
            Err(e) => Err(e),
        };
        match migrated {
            Ok(d) => return Ok(Some(d)),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("unrecovered writes from the previous binary") {
                    sim.cover("migrations:barrier-remedied");
                    remedy_pending = true;
                    continue;
                }
                if charpente_sim::checks::durable_refusal(sim, &msg)? {
                    return Ok(None);
                }
                if !charpente_sim::checks::is_fault_fallout(&msg) {
                    return Err(format!("non-injected failure: {msg}"));
                }
                sim.restart();
            }
        }
    }
    Ok(None)
}

// ------------------------------------------------------------ Step 1

fn migrated_twin(rows: u64) -> Vec<(u64, u32, String)> {
    // The uninterrupted twin: same seed data, faultless universe, one
    // clean migration — the oracle every faulted universe must equal.
    let sim = Sim::with_faults(0x2EB7_1000, FaultConfig::none());
    seed_v1(&sim, rows);
    let schema = Schema::new()
        .table::<Widget2>()
        .migration::<Widget2>("Widget");
    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 3,
            ..cfg()
        },
        schema,
    )
    .unwrap();
    db.migrate_schema().unwrap();
    let mut rows: Vec<Widget2> = db.snapshot().unwrap().scan().unwrap();
    rows.sort_by_key(|r| r.id.raw());
    rows.into_iter()
        .map(|r| (r.id.raw(), r.count, r.label))
        .collect()
}

/// The verdict on a faulted universe whose `what` ("migrated store") is not
/// its uninterrupted twin: `got` against `twin`, whose row `i` the seed wrote
/// in the record acked as `ack_of(i)`. A row in `got` that `twin` does not
/// hold, byte for byte, is wrong data, which nothing excuses. A seed record's
/// rows are absent all together or not at all, since a record commits whole,
/// and absent only where recovery cut that record's commit
/// (`Losses::excuse_absence`, asked once per record whose rows are all
/// missing): then the absence is on the run's record, `excused` is marked,
/// and `got` must be exactly the twin rows of every record not excused, in
/// twin order, so a row read twice fails too. Anything else fails.
fn judge_divergence<T: PartialEq + std::fmt::Debug>(
    sim: &Sim,
    losses: &Losses,
    got: &[T],
    twin: &[T],
    ack_of: impl Fn(usize) -> usize,
    excused: &'static str,
    what: &str,
) -> Result<(), String> {
    let diverged =
        || format!("faulted universe's {what} diverged from the uninterrupted twin: got {got:?}");
    if got.iter().any(|row| !twin.contains(row)) {
        return Err(diverged());
    }
    let mut records: BTreeMap<usize, Vec<&T>> = BTreeMap::new();
    for (i, row) in twin.iter().enumerate() {
        records.entry(ack_of(i)).or_default().push(row);
    }
    let mut cut = BTreeSet::new();
    for (ack, rows) in records {
        let kept = rows.iter().filter(|row| got.contains(row)).count();
        if kept == rows.len() {
            continue;
        }
        if kept > 0 {
            return Err(format!(
                "{}: it kept {kept} of the {} rows the seed record acked as {ack} wrote, and a \
                 record commits whole",
                diverged(),
                rows.len()
            ));
        }
        if !losses.excuse_absence(
            ack,
            format!("the {what}'s {} row(s) from this record", rows.len()),
        ) {
            return Err(diverged());
        }
        sim.cover(excused);
        cut.insert(ack);
    }
    let kept: Vec<&T> = (0..twin.len())
        .filter(|&i| !cut.contains(&ack_of(i)))
        .map(|i| &twin[i])
        .collect();
    if got.iter().collect::<Vec<&T>>() != kept {
        return Err(diverged());
    }
    Ok(())
}

/// A seed record whose commit recovery cut where durable corruption fired
/// excuses its rows' absence, on the run's record, and the comparison is a
/// verdict; a record that kept part of its rows, a row the twin does not hold,
/// and the same loss where no corruption fired, each fail. No swarm universe
/// reaches this arm (0 of 6,144 over 24 bases for both properties, with
/// corruption firing in every batch, sweep 2026-10-01; 0 at both pinned bases
/// after the excuse was keyed by commit), so it is held on a constructed
/// state: the seed acked on one store, an open of an empty store standing for
/// the open that cut it, and `fault:bit_flip` marked by hand, which is what
/// the ledger's gate reads.
#[test]
fn a_seed_record_cut_where_corruption_fired_excuses_its_rows_and_nothing_else() {
    let twin = vec![
        (0u64, 0u32, "migrated".to_string()),
        (1, 1, "migrated".to_string()),
    ];
    // Seeds two rows in one record on `sim`'s store and acks it, then judges an
    // open of an empty store: the open after a cut of everything.
    let seed_then_cut = |sim: &Sim| -> (Losses, usize, Result<(), String>) {
        let mut losses = Losses::new(sim);
        let mut db = Db::open(
            Box::new(sim.disk()),
            cfg(),
            Schema::new().table::<WidgetV1>(),
        )
        .unwrap();
        db.transact(|tx| -> Result<(), ()> {
            for i in 0..2 {
                tx.put(&WidgetV1 {
                    id: Id::from_raw(i),
                    count: i as u32,
                });
            }
            Ok(())
        })
        .unwrap();
        let ack = losses.acked(&db, db.last_applied().unwrap(), "the seed");
        // The power cycle whose open the empty store stands for: an open
        // with no restart since the ack cannot have cut it, and
        // `Losses::opened` refuses one that reads it as cut.
        sim.restart();
        let empty = Sim::with_faults(0x2EB7_0903, FaultConfig::none());
        let cut = Db::open(
            Box::new(empty.disk()),
            cfg(),
            Schema::new().table::<WidgetV1>(),
        )
        .unwrap();
        assert_eq!(cut.recovered_through(), None);
        let judged = losses.opened(&cut);
        (losses, ack, judged)
    };
    let judge = |sim: &Sim, losses: &Losses, ack: usize, got: &[(u64, u32, String)]| {
        judge_divergence(
            sim,
            losses,
            got,
            &twin,
            |_| ack,
            "migrations:corruption-excused",
            "migrated store",
        )
    };

    let sim = Sim::with_faults(0x2EB7_0901, FaultConfig::none());
    sim.cover("fault:bit_flip");
    let (losses, ack, judged) = seed_then_cut(&sim);
    assert_eq!(
        judged,
        Ok(()),
        "the cut is excusable where corruption fired"
    );
    // A row the twin does not hold, and a record that kept part of its rows,
    // fail whatever was cut, and ask nothing.
    let foreign = judge(&sim, &losses, ack, &[(1, 99, "wrong".to_string())])
        .expect_err("wrong data is never excused");
    assert!(
        foreign.contains("diverged from the uninterrupted twin"),
        "{foreign}"
    );
    let partial = judge(&sim, &losses, ack, &twin[..1]).expect_err("a record commits whole");
    assert!(
        partial.contains(
            "it kept 1 of the 2 rows the seed record acked as 0 wrote, and a record \
             commits whole"
        ),
        "{partial}"
    );
    assert!(
        sim.excused().is_empty(),
        "neither asked: {:?}",
        sim.excused()
    );
    // The whole record gone: excused, recorded, and a verdict.
    assert_eq!(
        judge(&sim, &losses, ack, &[]),
        Ok(()),
        "an excused loss is a verdict"
    );
    let excused = sim.excused();
    assert_eq!(excused.len(), 1, "{excused:?}");
    assert_eq!(
        (
            excused[0].ack,
            excused[0].label.as_str(),
            excused[0].missing.as_str()
        ),
        (
            ack,
            "the seed",
            "the migrated store's 2 row(s) from this record"
        )
    );
    assert_eq!(
        sim.coverage().get("migrations:corruption-excused"),
        Some(&1)
    );
    assert_eq!(sim.gave_up(), None);

    // The same loss where no corruption fired: the open fails the run, and
    // the comparison excuses nothing.
    let clean = Sim::with_faults(0x2EB7_0902, FaultConfig::none());
    let (losses, ack, judged) = seed_then_cut(&clean);
    let finding = judged.expect_err("a cut where no corruption fired is a finding");
    assert!(
        finding.starts_with(
            "Losses::opened: an acked commit was lost where no durable corruption fired"
        ),
        "{finding}"
    );
    let err = judge(&clean, &losses, ack, &[]).expect_err("nothing excuses it");
    assert!(
        err.contains("diverged from the uninterrupted twin"),
        "{err}"
    );
    assert!(clean.excused().is_empty());
    assert_eq!(clean.gave_up(), None);

    // The scoped shape, one row per record: the open kept record 0 and cut
    // record 1, so only row 1's absence is excused, each asked of its own ack.
    let scoped = Sim::with_faults(0x2EB7_0904, FaultConfig::none());
    scoped.cover("fault:misdirected_write");
    let mut losses = Losses::new(&scoped);
    let mut db = Db::open(
        Box::new(scoped.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    let mut acks = Vec::new();
    for i in 0..2 {
        db.transact(|tx| -> Result<(), ()> {
            tx.put(&WidgetV1 {
                id: Id::from_raw(i),
                count: i as u32,
            });
            Ok(())
        })
        .unwrap();
        acks.push(losses.acked(&db, db.last_applied().unwrap(), format!("row {i}")));
    }
    // The power cycle whose open `reopened` stands for (see `seed_then_cut`).
    scoped.restart();
    let kept_one = Sim::with_faults(0x2EB7_0905, FaultConfig::none());
    let mut first = Db::open(
        Box::new(kept_one.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    first
        .transact(|tx| -> Result<(), ()> {
            tx.put(&WidgetV1 {
                id: Id::from_raw(0),
                count: 0,
            });
            Ok(())
        })
        .unwrap();
    drop(first);
    let reopened = Db::open(
        Box::new(kept_one.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    assert_eq!(reopened.recovered_through(), Some(0));
    assert_eq!(losses.opened(&reopened), Ok(()));
    let per_row = |got: &[(u64, u32, String)]| {
        judge_divergence(
            &scoped,
            &losses,
            got,
            &twin,
            |i| acks[i],
            "migrations:scoped-corruption-excused",
            "migrated scoped store",
        )
    };
    let err = per_row(&[]).expect_err("record 0 survived, so its row's absence is not excused");
    assert!(
        err.contains("diverged from the uninterrupted twin"),
        "{err}"
    );
    assert_eq!(per_row(&twin[..1]), Ok(()));
    let excused: Vec<(usize, String)> = scoped
        .excused()
        .into_iter()
        .map(|e| (e.ack, e.label))
        .collect();
    assert_eq!(
        excused,
        vec![(1, "row 1".to_string())],
        "row 1 excused, row 0 never"
    );

    // Every row a twin row and every record whole, yet not the twin: a row
    // read twice, with nothing cut. Nothing explains it, so it fails.
    let quiet = Sim::with_faults(0x2EB7_0906, FaultConfig::none());
    let mut losses = Losses::new(&quiet);
    let mut db = Db::open(
        Box::new(quiet.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&WidgetV1 {
            id: Id::from_raw(0),
            count: 0,
        });
        Ok(())
    })
    .unwrap();
    let ack = losses.acked(&db, db.last_applied().unwrap(), "the seed");
    let doubled = [twin[0].clone(), twin[0].clone(), twin[1].clone()];
    let err = judge(&quiet, &losses, ack, &doubled).expect_err("a row read twice is no twin");
    assert!(
        err.contains("diverged from the uninterrupted twin"),
        "{err}"
    );
    assert!(quiet.excused().is_empty(), "{:?}", quiet.excused());
}

/// A durable refusal while seeding the v1 store gives the universe up at once,
/// by name (S3b item 0). Seed `0x666269ea79118eb9`, universe 10 at the batch's
/// base, meets one there. `seed_v1_result` used to send it through
/// `is_fault_fallout`, which excused it by its text alone, so it spent all 64
/// rounds on bytes no restart clears and the universe passed as
/// `migrations:inconclusive`, having adjudicated nothing.
#[test]
fn a_durable_refusal_while_seeding_gives_up_at_once_by_name() {
    const SEED: u64 = 0x6662_69ea_7911_8eb9;
    let mut state = SEED;
    let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
    let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
    charpente_sim::sample_extended_fields(SEED, &mut cfg);
    let mut sim = Sim::with_faults(SEED, cfg);
    let twin = migrated_twin(20);
    if let Err(e) = migration_universe(&mut sim, &twin, false) {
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

/// A migration universe whose round budget runs out before its comparison
/// gives up by name, and never passes (S3b item 4). Until then each passed as
/// `migrations:inconclusive` or `migrations:scoped-inconclusive` having
/// compared nothing: the four arms S3 counted as verdicts, and the
/// budget-exhausted path S5's round 9 found still passing. One seed per arm,
/// each the first such universe at its base:
/// - plain, seeding: `0xafacf79599dcb367` (base `0x2EB72000`, universe 4);
/// - plain, open-and-migrate: `0x94bcdae88fea9141` (same base, universe 115);
/// - scoped, seeding: `0x1ee4034fda27b296` (base `0x2EB75000`, universe 57);
/// - scoped, open-and-migrate: `0x063a7755a85be5b3` (base `0x5E1F0013`,
///   universe 84; the scoped batch's own base has none).
#[test]
fn a_migration_universe_whose_budget_runs_out_gives_up_by_name() {
    let twin = migrated_twin(20);
    let scopes = [1u64, 2, 3];
    let scoped_twin = migrated_scoped_twin(4, &scopes);
    for (seed, scoped, reason, key) in [
        (
            0xafac_f795_99dc_b367_u64,
            false,
            SEED_NEVER_COMPLETED,
            "migrations:inconclusive",
        ),
        (
            0x94bc_dae8_8fea_9141,
            false,
            MIGRATE_NEVER_COMPLETED,
            "migrations:inconclusive",
        ),
        (
            0x1ee4_034f_da27_b296,
            true,
            SEED_NEVER_COMPLETED,
            "migrations:scoped-inconclusive",
        ),
        (
            0x063a_7755_a85b_e5b3,
            true,
            MIGRATE_NEVER_COMPLETED,
            "migrations:scoped-inconclusive",
        ),
    ] {
        let mut state = seed;
        let cfg_seed = charpente_sim::rng::splitmix64(&mut state);
        let mut cfg = FaultConfig::swarm(&mut charpente_sim::rng::Rng::new(cfg_seed));
        charpente_sim::sample_extended_fields(seed, &mut cfg);
        let mut sim = Sim::with_faults(seed, cfg);
        let result = if scoped {
            scoped_migration_universe(&mut sim, 4, &scopes, &scoped_twin)
        } else {
            migration_universe(&mut sim, &twin, false)
        };
        result.unwrap_or_else(|e| panic!("seed {seed:#x}: an exhausted budget is no failure: {e}"));
        assert_eq!(
            sim.gave_up(),
            Some(reason),
            "seed {seed:#x}: a universe that compared nothing gives up, by this name"
        );
        assert_eq!(sim.coverage().get(key), Some(&1), "seed {seed:#x}");
    }
}

/// The give-up caps and reach floors of the two migration properties, exact
/// at their pinned bases (S3b review round 2, 2026-10-02). S3b item 4 made a
/// universe whose seeding or open-and-migrate budget ran out give up instead
/// of passing as inconclusive: plain 0 -> 12, scoped 0 -> 1. A give-up is
/// never failed, so without a cap a batch that drifted to giving up
/// everything would stay green (GUIDE §8). Each floors the key marked when
/// the migration completed, right before its rows are compared with the
/// twin: 116 and 127.
const PLAIN_GAVE_UP_CEILING: u64 = 12;
const PLAIN_COMPLETED_FLOOR: u64 = 116;
/// Every universe of the killed build that reaches version 2 meets the barrier,
/// which is how a replay of version 1's rows ends.
const KILLED_REPLAYED_FLOOR: u64 = 127;
const KILLED_GAVE_UP_CEILING: u64 = 1;
const SCOPED_GAVE_UP_CEILING: u64 = 1;
const SCOPED_COMPLETED_FLOOR: u64 = 127;

// Finding 3 (migrations T9 interlude addendum — dossier
// .superpowers/sdd/migrations-t9-interlude.md): seed 0x6b436e3ea995cb6f.
// Mechanism, verified: a `Store::open` failure triggers discard-and-rebuild (then
// any failure; since 2026-10-01 only redb rejecting the store's bytes, DESIGN §4),
// which resets that attempt's recovery horizon to `None`/0; a real
// `fault:bit_flip` had earlier corrupted the seed record's (first) frame,
// which is now "above" the recomputed horizon and gets silently torn-tail-
// cut instead of hitting the corrupt-at-or-below-horizon hard error —
// cutting the first frame cuts everything. Pre-existing (log.rs is untouched
// by f1b711e; the decode-free replay path never runs here — the log is cut
// empty before replay reaches it). The silent-loss window itself is
// ledgered as a production follow-up outside this sub-project; here it is
// excused exactly like every other single-node durable-corruption loss: the
// open that cut the seed is judged (`losses.opened`, at every open, the
// remedy's included), and the seed's rows are excused only whole and only
// where its commit was cut (`judge_divergence` above), never masking wrong
// data.
#[test]
fn migration_survives_the_fault_matrix_and_equals_the_uninterrupted_twin() {
    let twin = migrated_twin(20);
    run_universes_swarm_with!(
        0x2EB7_2000,
        128,
        |_seed: u64, _cfg: &mut FaultConfig| {},
        |sim: &mut Sim| migration_universe(sim, &twin, false),
        require: ["migrations:resumed-to-completion"],
        floor: [("migrations:resumed-to-completion", PLAIN_COMPLETED_FLOOR)],
        ceiling: [("run:skipped", PLAIN_GAVE_UP_CEILING)]
    );
}

/// The same after the build of version 1 was killed with its rows in the log
/// alone. Version 2 replays them without decoding them as its own, so this is
/// where a row filed under another row's key shows.
#[test]
fn a_new_version_keeps_every_row_it_replays_from_a_killed_build() {
    let twin = migrated_twin(20);
    run_universes_swarm_with!(
        0x2EB7_6000,
        128,
        |_seed: u64, _cfg: &mut FaultConfig| {},
        |sim: &mut Sim| migration_universe(sim, &twin, true),
        require: ["migrations:resumed-to-completion"],
        floor: [("migrations:barrier-remedied", KILLED_REPLAYED_FLOOR)],
        ceiling: [("run:skipped", KILLED_GAVE_UP_CEILING)]
    );
}

/// The give-ups of a migration universe that never reached its comparison
/// (S3b item 4). Every seeding or open-and-migrate round met fault fallout
/// (the barrier remedy counts as a round), so no store was compared.
const SEED_NEVER_COMPLETED: &str = "seeding the v1 store never completed: every one of 64 rounds met fault fallout, so there was no store \
     to migrate";
const MIGRATE_NEVER_COMPLETED: &str = "open-and-migrate never completed: every one of 128 rounds met fault fallout or the upgrade barrier, so \
     there was no migrated store to compare";

/// One universe of the two properties above: seed the v1 store, open and migrate it
/// under the fault matrix, and compare the migrated store with `twin`.
fn migration_universe(
    sim: &mut Sim,
    twin: &[(u64, u32, String)],
    killed: bool,
) -> Result<(), String> {
    let mut losses = Losses::new(sim);
    let Some(seed) = seed_v1_result(sim, &mut losses, 20, killed)? else {
        sim.cover("migrations:inconclusive");
        sim.give_up(SEED_NEVER_COMPLETED, "");
        return Ok(());
    };
    let db_cfg = DbConfig {
        migration_batch_size: 3,
        ..cfg()
    };
    let Some(db) = open_and_migrate_with_remedy(sim, &mut losses, db_cfg)? else {
        // Harsh-config non-convergence: every round was fault-fallout or a
        // legitimately-remedied barrier, and the budget ran out before a
        // clean open+migrate. Nothing was compared, so nothing passes.
        sim.cover("migrations:inconclusive");
        sim.give_up(MIGRATE_NEVER_COMPLETED, "");
        return Ok(());
    };
    sim.cover("migrations:resumed-to-completion");
    let mut rows: Vec<Widget2> = db
        .snapshot()
        .map_err(|e| e.to_string())?
        .scan()
        .map_err(|e| e.to_string())?;
    rows.sort_by_key(|r| r.id.raw());
    let got: Vec<(u64, u32, String)> = rows
        .into_iter()
        .map(|r| (r.id.raw(), r.count, r.label))
        .collect();
    if got != twin {
        // The seed is one record, so only the whole seed can be excused.
        return judge_divergence(
            sim,
            &losses,
            &got,
            twin,
            |_| seed,
            "migrations:corruption-excused",
            "migrated store",
        );
    }
    Ok(())
}

// ------------------------------------------------------------ Step 2

#[test]
fn the_real_gate_refuses_drift_the_naive_gate_would_misdecode() {
    use charpente_core::db::{GateStatus, gate_status};

    let sim = Sim::with_faults(0x2EB7_0010, FaultConfig::none());
    seed_v1(&sim, 3);
    // Read the REAL persisted row back from the REAL store.
    let db = Db::open(
        Box::new(sim.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap();
    let persisted: SchemaVersion = db
        .snapshot()
        .unwrap()
        .get(schema_version_id("Widget"))
        .unwrap()
        .unwrap();
    let raw = db
        .snapshot()
        .unwrap()
        .scan_raw_from("Widget", false, None, 1)
        .unwrap();
    drop(db);

    // The real gate, fed the real row + WidgetDrifted's compiled meta:
    // refuses by name.
    let real = gate_status("Widget", (1, 0x2222), Some(&persisted), true);
    assert!(matches!(real, GateStatus::Refuse(_)), "{real:?}");

    // The naive gate — same signature, fingerprint check deleted (the
    // exact bug the negative-space check exists to prevent):
    fn naive_gate_status(
        _table: &str,
        compiled: (u32, u64),
        persisted: Option<&SchemaVersion>,
        _rows_exist: bool,
    ) -> GateStatus {
        match persisted {
            Some(row) if row.version == compiled.0 => GateStatus::Current,
            _ => GateStatus::Adopt,
        }
    }
    let naive = naive_gate_status("Widget", (1, 0x2222), Some(&persisted), true);
    assert_eq!(
        naive,
        GateStatus::Current,
        "the victim must wrongly proceed"
    );

    // And proceeding is not hypothetical damage: the drifted compiled
    // type MISDECODES the real stored bytes the naive gate just admitted.
    let (_, _, bytes) = &raw[0];
    assert!(
        <WidgetDrifted as Row>::decode_row(bytes).is_err(),
        "WidgetV1 bytes must not decode under WidgetDrifted — if they ever do, this \
         meta-test's damage half needs a same-length-retype fixture instead"
    );
}

// ------------------------------------------------------------ Step 3

#[test]
fn multi_step_chain_reaches_the_same_state_in_one_hop_or_two() {
    let rows = 6;

    // Path A: v1 -> v3 directly, both steps registered on one schema, one
    // migrate_schema call.
    let sim_a = Sim::with_faults(0x2EB7_0011, FaultConfig::none());
    seed_v1(&sim_a, rows);
    let schema_a = Schema::new()
        .table::<Widget3>()
        .migration::<Widget2>("Widget")
        .migration::<Widget3>("Widget");
    let mut db_a = Db::open(Box::new(sim_a.disk()), cfg(), schema_a).unwrap();
    db_a.migrate_schema().unwrap();
    let mut rows_a: Vec<Widget3> = db_a.snapshot().unwrap().scan().unwrap();
    rows_a.sort_by_key(|r| r.id.raw());
    let got_a: Vec<(u64, u32, String, u8)> = rows_a
        .into_iter()
        .map(|r| (r.id.raw(), r.count, r.label, r.tag))
        .collect();

    // Path B: v1 -> v2 (migrate, checkpoint, drop) -> v3 (reopen, migrate).
    let sim_b = Sim::with_faults(0x2EB7_0012, FaultConfig::none());
    seed_v1(&sim_b, rows);
    {
        let schema_b1 = Schema::new()
            .table::<Widget2>()
            .migration::<Widget2>("Widget");
        let mut db_b = Db::open(Box::new(sim_b.disk()), cfg(), schema_b1).unwrap();
        db_b.migrate_schema().unwrap();
        db_b.checkpoint().unwrap();
    }
    let schema_b2 = Schema::new()
        .table::<Widget3>()
        .migration::<Widget2>("Widget")
        .migration::<Widget3>("Widget");
    let mut db_b = Db::open(Box::new(sim_b.disk()), cfg(), schema_b2).unwrap();
    db_b.migrate_schema().unwrap();
    let mut rows_b: Vec<Widget3> = db_b.snapshot().unwrap().scan().unwrap();
    rows_b.sort_by_key(|r| r.id.raw());
    let got_b: Vec<(u64, u32, String, u8)> = rows_b
        .into_iter()
        .map(|r| (r.id.raw(), r.count, r.label, r.tag))
        .collect();

    assert_eq!(
        got_a, got_b,
        "v1->v3 in one hop must equal v1->v2->v3 in two"
    );
}

// ------------------------------------------------------------ Step 4

#[test]
fn in_flight_target_refusal_and_rejection_mid_chain_are_pinned_verbatim() {
    thread_local! {
        static REFUSING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    struct Widget2Rejecting {
        id: Id<Widget2Rejecting>,
        count: u32,
    }
    impl Row for Widget2Rejecting {
        type Scope = Unscoped;
        const TABLE: &'static str = "Widget";
        const INDEXES: &'static [IndexDef<Widget2Rejecting>] = &[];
        const VERSION: u32 = 2;
        const FINGERPRINT: Option<u64> = Some(0x6666);
        fn id(&self) -> Id<Widget2Rejecting> {
            self.id
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.count.encode(out);
            self.id.encode(out);
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Widget2Rejecting> {
            let input = &mut &bytes[..];
            Ok(Widget2Rejecting {
                count: u32::decode(input)?,
                id: Id::decode(input)?,
            })
        }
    }
    impl RowShape for Widget2Rejecting {
        const VERSION: u32 = 2;
        fn fingerprint(_: &str) -> Option<u64> {
            <Self as Row>::FINGERPRINT
        }

        fn row_id(&self) -> u64 {
            self.id.raw()
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            Row::encode_row(self, out)
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Widget2Rejecting> {
            <Widget2Rejecting as Row>::decode_row(bytes)
        }
    }
    impl TableMigration for Widget2Rejecting {
        type Prev = WidgetV1;
        fn migrate(prev: WidgetV1) -> Result<Widget2Rejecting, MigrationError> {
            if prev.count == 3 && REFUSING.get() {
                return Err(MigrationError::Reject(format!(
                    "row {} has count 3, which this migration deliberately refuses",
                    prev.id.raw()
                )));
            }
            Ok(Widget2Rejecting {
                id: Id::from_raw(prev.id.raw()),
                count: prev.count,
            })
        }
    }

    // A v2 fixture with the SAME version but a DIFFERENT fingerprint from
    // Widget2Rejecting — used for the third refusal below. A "same
    // fingerprint, non-rejecting" fixture cannot exist: the fingerprint
    // pins shape, and in real macro-driven code identical shape IS
    // identical fingerprint, so there is nothing distinct to construct.
    struct Widget2OtherFingerprint {
        id: Id<Widget2OtherFingerprint>,
        count: u32,
    }
    impl Row for Widget2OtherFingerprint {
        type Scope = Unscoped;
        const TABLE: &'static str = "Widget";
        const INDEXES: &'static [IndexDef<Widget2OtherFingerprint>] = &[];
        const VERSION: u32 = 2;
        const FINGERPRINT: Option<u64> = Some(0x7777);
        fn id(&self) -> Id<Widget2OtherFingerprint> {
            self.id
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.count.encode(out);
            self.id.encode(out);
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Widget2OtherFingerprint> {
            let input = &mut &bytes[..];
            Ok(Widget2OtherFingerprint {
                count: u32::decode(input)?,
                id: Id::decode(input)?,
            })
        }
    }
    impl RowShape for Widget2OtherFingerprint {
        const VERSION: u32 = 2;
        fn fingerprint(_: &str) -> Option<u64> {
            <Self as Row>::FINGERPRINT
        }

        fn row_id(&self) -> u64 {
            self.id.raw()
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            Row::encode_row(self, out)
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Widget2OtherFingerprint> {
            <Widget2OtherFingerprint as Row>::decode_row(bytes)
        }
    }
    impl TableMigration for Widget2OtherFingerprint {
        type Prev = WidgetV1;
        fn migrate(prev: WidgetV1) -> Result<Widget2OtherFingerprint, MigrationError> {
            Ok(Widget2OtherFingerprint {
                id: Id::from_raw(prev.id.raw()),
                count: prev.count,
            })
        }
    }

    let sim = Sim::with_faults(0x2EB7_0013, FaultConfig::none());
    seed_v1(&sim, 5); // ids 0..5, counts 0..5 — row 3 has count 3
    let rejecting_schema = || {
        Schema::new()
            .table::<Widget2Rejecting>()
            .migration::<Widget2Rejecting>("Widget")
    };
    let batched_cfg = DbConfig {
        migration_batch_size: 2,
        ..cfg()
    };

    // The check before the first write takes every row. Then batch 1 (ids 0,1) commits, and
    // batch 2 (ids 2,3) is refused at row 3 (count 3).
    let mut db = Db::open(
        Box::new(sim.disk()),
        batched_cfg.clone(),
        rejecting_schema(),
    )
    .unwrap();
    let plan = db.plan_migration().unwrap();
    REFUSING.set(true);
    let err = db.run_migration(plan).unwrap_err();
    assert_eq!(
        err.to_string(),
        "migrating table \"Widget\" row 3 to version 2: row 3 has count 3, which this migration \
         deliberately refuses. The check before the first write took this row, so the table's \
         TableMigration gives two answers for one row: it reads something besides the row, such \
         as the clock, the environment or a counter. Rows before this one may be at version 2 \
         already, and then the previous build can't open this directory. Fix: make migrate() \
         depend on nothing but its argument, keep version 2 as it is, and start again; the \
         migration goes on where it stopped (GUIDE §12)"
    );
    assert!(Refusal::of(&err).is_some(), "a refusal, not an IO failure");
    drop(db);

    // Reopen with the v1 schema: the in-flight-target refusal fires
    // verbatim (migrating_to = Some(2), compiled 1).
    let err = Db::open(
        Box::new(sim.disk()),
        cfg(),
        Schema::new().table::<WidgetV1>(),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "table \"Widget\" has an interrupted migration to version 2 in flight (resumable \
         watermark at scope 0 row id 1) but this binary is compiled for version 1 — rows on either \
         side of the watermark are at different versions and no single chain start covers \
         both; finish the interrupted migration with the binary that started it, or restore"
    );

    // Reopen with the SAME rejecting v2 schema and migrate again: resumption
    // is honest. The very same row is refused, by the check this time, which
    // says that an earlier start has changed rows.
    let mut db = Db::open(
        Box::new(sim.disk()),
        batched_cfg.clone(),
        rejecting_schema(),
    )
    .unwrap();
    let err = db.migrate_schema().unwrap_err();
    assert_eq!(
        err.to_string(),
        "table \"Widget\" can't be migrated from version 1 to version 2: its migration refuses 1 \
         of its rows (row 3: row 3 has count 3, which this migration deliberately refuses). No \
         row was changed now, but an earlier start has migrated the rows through row 1, so only \
         a build with this version 2 can go on. Fix: make the table's TableMigration take these \
         rows, change nothing else about version 2, and start again (GUIDE §12)"
    );
    drop(db);

    // Reopen with a v2 fixture of a DIFFERENT fingerprint: refuses by name —
    // the in-flight-target-fingerprint refusal (migrations T9 interlude,
    // commit f1b711e). Resuming under a different target shape would leave
    // rows below the watermark at the original target's bytes and rows
    // above at this binary's — a silently mixed-shape table — so `Db::open`
    // itself refuses; it never gets a chance to silently resume.
    let err = Db::open(
        Box::new(sim.disk()),
        batched_cfg,
        Schema::new()
            .table::<Widget2OtherFingerprint>()
            .migration::<Widget2OtherFingerprint>("Widget"),
    )
    .unwrap_err();
    assert_eq!(
        err.to_string(),
        "table \"Widget\" has an interrupted migration to version 2 in flight (resumable \
         watermark at scope 0 row id 1) begun by a binary whose target shape (fingerprint 0x6666) \
         differs from this binary's (fingerprint 0x7777) — resuming would mix two shapes in \
         one table; finish the interrupted migration with the binary that started it, or \
         restore"
    );
}

/// `migration_batch_size: 0` over a table with rows. The executor's first
/// batch is empty whatever the table holds, and an empty batch is its
/// close-out signal, so before this refusal it bumped the persisted version
/// over rows still at version 1: `migrate_schema` returned `Ok`, and every
/// later read of the table failed to decode, durably. The refusal comes
/// before anything is written, so the version stays at 1 and a batch size of
/// at least 1 migrates every row.
#[test]
fn a_zero_migration_batch_size_is_refused_by_name_before_the_version_moves() {
    let sim = Sim::with_faults(0x2EB7_0016, FaultConfig::none());
    seed_v1(&sim, 5);
    let schema = || {
        Schema::new()
            .table::<Widget2>()
            .migration::<Widget2>("Widget")
    };
    // (version, migrating_through, migrating_to)
    let persisted = |db: &Db| {
        let sv: Option<SchemaVersion> = db
            .snapshot()
            .unwrap()
            .get(schema_version_id("Widget"))
            .unwrap();
        sv.map(|v| (v.version, v.migrating_through, v.migrating_to))
    };

    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 0,
            ..cfg()
        },
        schema(),
    )
    .unwrap();
    let err = match db.migrate_schema() {
        Err(err) => err,
        Ok(()) => panic!(
            "migrate_schema returned Ok with migration_batch_size 0: the persisted version is \
             now {:?}, and scan::<Widget2>() gives {:?}",
            persisted(&db),
            db.snapshot()
                .unwrap()
                .scan::<Widget2>()
                .map(|rows| rows.len())
        ),
    };
    assert_eq!(
        err.to_string(),
        "table \"Widget\" is due to migrate from persisted version 1 to compiled version 2, \
         but DbConfig::migration_batch_size is 0: a batch of 0 commits no rows, and the \
         migration would then mark the table migrated with rows still at version 1 — set \
         migration_batch_size to at least 1 (the default is 1000)"
    );
    assert!(Refusal::of(&err).is_some(), "a refusal, not an IO failure");
    assert_eq!(
        persisted(&db),
        Some((1, None, None)),
        "the version did not move"
    );
    drop(db);

    let mut db = Db::open(Box::new(sim.disk()), cfg(), schema()).unwrap();
    db.migrate_schema().unwrap();
    assert_eq!(persisted(&db), Some((2, None, None)));
    let mut rows: Vec<Widget2> = db.snapshot().unwrap().scan().unwrap();
    rows.sort_by_key(|r| r.id.raw());
    assert_eq!(
        rows.into_iter()
            .map(|r| (r.id.raw(), r.count, r.label))
            .collect::<Vec<_>>(),
        (0..5)
            .map(|i| (i, i as u32, "migrated".to_string()))
            .collect::<Vec<_>>()
    );
    drop(db);

    // Refused only when a migration is due: with nothing behind, a size of 0
    // has nothing to do and `migrate_schema` is the no-op it always was.
    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 0,
            ..cfg()
        },
        schema(),
    )
    .unwrap();
    db.migrate_schema().unwrap();
    assert_eq!(persisted(&db), Some((2, None, None)));
}

// ------------------------------------------------------------ Step 5

#[test]
fn migrated_index_rebuilds_and_survives_a_replayed_close_out() {
    struct WidgetIndexedV1 {
        id: Id<WidgetIndexedV1>,
        count: u32,
    }
    impl Row for WidgetIndexedV1 {
        type Scope = Unscoped;
        const TABLE: &'static str = "Widget";
        const INDEXES: &'static [IndexDef<WidgetIndexedV1>] = &[IndexDef {
            name: "by_count",
            key: |r, out| r.count.encode(out),
        }];
        const VERSION: u32 = 1;
        const FINGERPRINT: Option<u64> = Some(0x9111);
        fn id(&self) -> Id<WidgetIndexedV1> {
            self.id
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.count.encode(out);
            self.id.encode(out);
        }
        fn decode_row(bytes: &[u8]) -> io::Result<WidgetIndexedV1> {
            let input = &mut &bytes[..];
            Ok(WidgetIndexedV1 {
                count: u32::decode(input)?,
                id: Id::decode(input)?,
            })
        }
    }
    impl RowShape for WidgetIndexedV1 {
        const VERSION: u32 = 1;
        fn fingerprint(_: &str) -> Option<u64> {
            <Self as Row>::FINGERPRINT
        }

        fn row_id(&self) -> u64 {
            self.id.raw()
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            Row::encode_row(self, out)
        }
        fn decode_row(bytes: &[u8]) -> io::Result<WidgetIndexedV1> {
            <WidgetIndexedV1 as Row>::decode_row(bytes)
        }
    }

    struct WidgetIndexedV2 {
        id: Id<WidgetIndexedV2>,
        count: u32,
        label: String,
    }
    impl Row for WidgetIndexedV2 {
        type Scope = Unscoped;
        const TABLE: &'static str = "Widget";
        const INDEXES: &'static [IndexDef<WidgetIndexedV2>] = &[IndexDef {
            name: "by_count",
            key: |r, out| r.count.encode(out),
        }];
        const VERSION: u32 = 2;
        const FINGERPRINT: Option<u64> = Some(0x9222);
        fn id(&self) -> Id<WidgetIndexedV2> {
            self.id
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.count.encode(out);
            self.id.encode(out);
            self.label.encode(out);
        }
        fn decode_row(bytes: &[u8]) -> io::Result<WidgetIndexedV2> {
            let input = &mut &bytes[..];
            Ok(WidgetIndexedV2 {
                count: u32::decode(input)?,
                id: Id::decode(input)?,
                label: String::decode(input)?,
            })
        }
    }
    impl RowShape for WidgetIndexedV2 {
        const VERSION: u32 = 2;
        fn fingerprint(_: &str) -> Option<u64> {
            <Self as Row>::FINGERPRINT
        }

        fn row_id(&self) -> u64 {
            self.id.raw()
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            Row::encode_row(self, out)
        }
        fn decode_row(bytes: &[u8]) -> io::Result<WidgetIndexedV2> {
            <WidgetIndexedV2 as Row>::decode_row(bytes)
        }
    }
    impl TableMigration for WidgetIndexedV2 {
        type Prev = WidgetIndexedV1;
        fn migrate(prev: WidgetIndexedV1) -> Result<WidgetIndexedV2, MigrationError> {
            Ok(WidgetIndexedV2 {
                id: Id::from_raw(prev.id.raw()),
                count: prev.count,
                label: "migrated".to_string(),
            })
        }
    }

    fn by_count(db: &Db, key: u32) -> Vec<(u64, u32, String)> {
        let mut rows: Vec<WidgetIndexedV2> =
            db.snapshot().unwrap().scan_by("by_count", &key).unwrap();
        rows.sort_by_key(|r| r.id.raw());
        rows.into_iter()
            .map(|r| (r.id.raw(), r.count, r.label))
            .collect()
    }

    let sim = Sim::with_faults(0x2EB7_0014, FaultConfig::none());
    {
        let mut db = Db::open(
            Box::new(sim.disk()),
            cfg(),
            Schema::new().table::<WidgetIndexedV1>(),
        )
        .unwrap();
        db.transact(|tx| -> Result<(), ()> {
            for i in 0..8u64 {
                tx.put(&WidgetIndexedV1 {
                    id: Id::from_raw(i),
                    count: i as u32,
                });
            }
            Ok(())
        })
        .unwrap();
        db.checkpoint().unwrap();
    }

    let schema = || {
        Schema::new()
            .table::<WidgetIndexedV2>()
            .migration::<WidgetIndexedV2>("Widget")
    };
    let mut db = Db::open(Box::new(sim.disk()), cfg(), schema()).unwrap();
    db.migrate_schema().unwrap();

    // The index was rebuilt from migrated rows: exactly one row per count
    // key, carrying the migrated label.
    let before: Vec<Vec<(u64, u32, String)>> = (0..8u32).map(|k| by_count(&db, k)).collect();
    for (k, got) in before.iter().enumerate() {
        assert_eq!(got, &vec![(k as u64, k as u32, "migrated".to_string())]);
    }

    // Idempotency: crash right after migrate_schema returns — the close-out
    // record is durable in the WAL, but the store's checkpoint is behind it
    // (the canonical no-checkpoint/crash/replay idiom).
    sim.restart();
    drop(db);
    let mut db2 = Db::open(Box::new(sim.disk()), cfg(), schema()).unwrap();
    db2.migrate_schema().unwrap(); // no-op: replay already landed the close-out
    let after: Vec<Vec<(u64, u32, String)>> = (0..8u32).map(|k| by_count(&db2, k)).collect();
    assert_eq!(
        before, after,
        "the replayed close-out's index rebuild must be idempotent"
    );
}

// ------------------------------------------------------------ Step 6

#[test]
fn migration_workload_replays_identically() {
    // `replays_identically` builds its worlds via `Sim::new` — `FaultConfig::
    // default()`, not a quiet world — so the workload needs the same
    // fault-classified restart-and-remedy idiom as Step 1's flagship; the
    // seed is fixed, so both runs draw the identical fault schedule and
    // retry/remedy pattern.
    charpente_sim::checks::replays_identically(0x2EB7_0015, |sim: &mut Sim| {
        let mut losses = Losses::new(sim);
        if seed_v1_result(sim, &mut losses, 6, false)?.is_none() {
            return Err("64 restart rounds without a successful seed".to_string());
        }
        let Some(db) = open_and_migrate_with_remedy(sim, &mut losses, cfg())? else {
            return Err("128 rounds without a successful open+migrate".to_string());
        };
        let mut rows: Vec<Widget2> = db
            .snapshot()
            .map_err(|e| e.to_string())?
            .scan()
            .map_err(|e| e.to_string())?;
        rows.sort_by_key(|r| r.id.raw());
        Ok::<Vec<(u64, u32, String)>, String>(
            rows.into_iter()
                .map(|r| (r.id.raw(), r.count, r.label))
                .collect(),
        )
    })
    .unwrap();
}

// ------------------------------------------------------- Fix round 1 (I-2)
//
// A scoped table's migration, under the SAME fault matrix as
// `migration_survives_the_fault_matrix_and_equals_the_uninterrupted_twin`
// above, so `SchemaVersion.migrating_through`'s composite `(scope, id)`
// watermark is exercised under crashes, not just a clean single-shot run.
// Seeded through `Db::apply_shipped` with hand-encoded scoped Put records
// (tag 0x05), never a raw `Store::apply` — `apply_shipped` is WAL-backed,
// so a fault mid-seed recovers by WAL replay on retry exactly like every
// other seed step in this file; a raw `Store::apply` would not have that
// recovery path (there is no WAL record to replay).

struct MigOrg;

struct ScopedWidgetV1 {
    id: Id<ScopedWidgetV1>,
    count: u32,
}
impl Row for ScopedWidgetV1 {
    type Scope = MigOrg;
    const TABLE: &'static str = "ScopedWidget";
    const INDEXES: &'static [IndexDef<ScopedWidgetV1>] = &[];
    const VERSION: u32 = 1;
    const FINGERPRINT: Option<u64> = Some(0x8181);
    fn id(&self) -> Id<ScopedWidgetV1> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<ScopedWidgetV1> {
        let input = &mut &bytes[..];
        Ok(ScopedWidgetV1 {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
        })
    }
}
impl RowShape for ScopedWidgetV1 {
    const VERSION: u32 = 1;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<ScopedWidgetV1> {
        <ScopedWidgetV1 as Row>::decode_row(bytes)
    }
}

struct ScopedWidgetV2 {
    id: Id<ScopedWidgetV2>,
    count: u32,
    label: String,
}
impl Row for ScopedWidgetV2 {
    type Scope = MigOrg;
    const TABLE: &'static str = "ScopedWidget";
    const INDEXES: &'static [IndexDef<ScopedWidgetV2>] = &[IndexDef {
        name: "by_count",
        key: |r, out| r.count.encode(out),
    }];
    const VERSION: u32 = 2;
    const FINGERPRINT: Option<u64> = Some(0x8282);
    fn id(&self) -> Id<ScopedWidgetV2> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.count.encode(out);
        self.id.encode(out);
        self.label.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<ScopedWidgetV2> {
        let input = &mut &bytes[..];
        Ok(ScopedWidgetV2 {
            count: u32::decode(input)?,
            id: Id::decode(input)?,
            label: String::decode(input)?,
        })
    }
}
impl RowShape for ScopedWidgetV2 {
    const VERSION: u32 = 2;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<ScopedWidgetV2> {
        <ScopedWidgetV2 as Row>::decode_row(bytes)
    }
}
impl TableMigration for ScopedWidgetV2 {
    type Prev = ScopedWidgetV1;
    fn migrate(prev: ScopedWidgetV1) -> Result<ScopedWidgetV2, MigrationError> {
        Ok(ScopedWidgetV2 {
            id: Id::from_raw(prev.id.raw()),
            count: prev.count,
            label: "migrated".to_string(),
        })
    }
}

fn scoped_len_prefixed(bytes: &[u8], out: &mut Vec<u8>) {
    (bytes.len() as u32).encode(out);
    out.extend_from_slice(bytes);
}

/// A hand-encoded one-effect `0x05` (scoped Put) record for `ScopedWidgetV1`.
fn scoped_widget_v1_put_record(scope: u64, id: u64, count: u32) -> Vec<u8> {
    let mut row_bytes = Vec::new();
    Row::encode_row(
        &ScopedWidgetV1 {
            id: Id::from_raw(id),
            count,
        },
        &mut row_bytes,
    );
    let mut record = Vec::new();
    1u32.encode(&mut record);
    record.push(5);
    scoped_len_prefixed(ScopedWidgetV1::TABLE.as_bytes(), &mut record);
    scope.encode(&mut record);
    scoped_len_prefixed(&row_bytes, &mut record);
    record
}

/// A hand-encoded unscoped (`0x00`) Put record for `SchemaVersion`, the
/// first-write adoption row `Tx::put` would normally add automatically —
/// required because a versioned table's records are refused with "no
/// adoption row on record" otherwise, and the raw `apply_shipped` records
/// below bypass `Tx`'s bookkeeping entirely.
fn scoped_widget_adoption_record(version: u32, fingerprint: u64) -> Vec<u8> {
    let row = SchemaVersion {
        id: schema_version_id("ScopedWidget"),
        table: "ScopedWidget".to_string(),
        version,
        fingerprint,
        migrating_through: None,
        migrating_to: None,
    };
    let mut row_bytes = Vec::new();
    Row::encode_row(&row, &mut row_bytes);
    let mut record = Vec::new();
    1u32.encode(&mut record);
    record.push(0);
    scoped_len_prefixed(SchemaVersion::TABLE.as_bytes(), &mut record);
    scoped_len_prefixed(&row_bytes, &mut record);
    record
}

fn scoped_seed_records(rows_per_scope: u64, scopes: &[u64]) -> Vec<(u64, Vec<u8>)> {
    let mut records = vec![(0u64, scoped_widget_adoption_record(1, 0x8181))];
    let mut seq = 1u64;
    for &scope in scopes {
        for i in 0..rows_per_scope {
            records.push((seq, scoped_widget_v1_put_record(scope, i, i as u32)));
            seq += 1;
        }
    }
    records
}

fn seed_scoped_v1(sim: &Sim, rows_per_scope: u64, scopes: &[u64]) {
    let mut db = Db::open(
        Box::new(sim.disk()),
        cfg(),
        Schema::new().table::<ScopedWidgetV1>(),
    )
    .unwrap();
    db.apply_shipped(&scoped_seed_records(rows_per_scope, scopes))
        .unwrap();
    db.checkpoint().unwrap();
}

/// `seed_scoped_v1` retried through the fault matrix, same shape as
/// `seed_v1_result` — except `apply_shipped` streams records and can
/// commit a PREFIX of them before a fault interrupts a later one (it is
/// not one atomic unit the way `Db::transact` is), so a retry resends only
/// the records past `db.last_applied()`, never restarting the whole batch
/// at seq 0 (which the log correctly refuses as out of order). Each record
/// carries its sequence number, so `Ok(Some(acks))` holds the ack of the
/// record at sequence number `k` as `acks[k]`: the adoption row's at 0,
/// then each row's (`scoped_seed_records`' order).
fn seed_scoped_v1_result(
    sim: &Sim,
    losses: &mut Losses,
    rows_per_scope: u64,
    scopes: &[u64],
) -> Result<Option<Vec<usize>>, String> {
    let all_records = scoped_seed_records(rows_per_scope, scopes);
    for _round in 0..SEED_ROUNDS {
        let attempt: io::Result<Db> = (|| {
            let mut db = Db::open(
                Box::new(sim.disk()),
                cfg(),
                Schema::new().table::<ScopedWidgetV1>(),
            )?;
            let next = db.last_applied().map_or(0, |l| l + 1);
            let remaining: Vec<(u64, Vec<u8>)> = all_records
                .iter()
                .filter(|(seq, _)| *seq >= next)
                .cloned()
                .collect();
            db.apply_shipped(&remaining)?;
            db.checkpoint()?;
            Ok(db)
        })();
        match attempt {
            Ok(db) => {
                let acks = all_records
                    .iter()
                    .map(|&(seq, _)| {
                        let label = match seq {
                            0 => "the ScopedWidget adoption row".to_string(),
                            seq => format!("the seed's record {seq}: one ScopedWidgetV1 row"),
                        };
                        losses.acked(&db, seq, label)
                    })
                    .collect();
                return Ok(Some(acks));
            }
            Err(e) => {
                let msg = e.to_string();
                if charpente_sim::checks::durable_refusal(sim, &msg)? {
                    return Ok(None);
                }
                if !charpente_sim::checks::is_fault_fallout(&msg) {
                    return Err(format!("non-injected failure while seeding: {msg}"));
                }
                sim.restart();
            }
        }
    }
    Ok(None)
}

/// `open_and_migrate_with_remedy`, scoped: same barrier-remedy shape.
fn open_and_migrate_scoped_with_remedy(
    sim: &Sim,
    losses: &mut Losses,
    db_cfg: DbConfig,
) -> Result<Option<Db>, String> {
    let mut remedy_pending = false;
    for _round in 0..MIGRATE_ROUNDS {
        if remedy_pending {
            match Db::open(
                Box::new(sim.disk()),
                cfg(),
                Schema::new().table::<ScopedWidgetV1>(),
            ) {
                Ok(remedy_db) => {
                    losses.opened(&remedy_db)?;
                    drop(remedy_db);
                    remedy_pending = false;
                }
                Err(e) => {
                    let msg = e.to_string();
                    // No restart clears a durable refusal (S5 re-review R-M2),
                    // and only a fired durable-corruption fault excuses one
                    // (S3b item 0), so it is judged before the fallout check.
                    if charpente_sim::checks::durable_refusal(sim, &msg)? {
                        return Ok(None);
                    }
                    if !charpente_sim::checks::is_fault_fallout(&msg) {
                        return Err(format!("non-injected failure during barrier remedy: {msg}"));
                    }
                    sim.restart();
                }
            }
            continue;
        }
        let schema = Schema::new()
            .table::<ScopedWidgetV2>()
            .migration::<ScopedWidgetV2>("ScopedWidget");
        let migrated = match Db::open(Box::new(sim.disk()), db_cfg.clone(), schema) {
            Ok(mut d) => {
                losses.opened(&d)?;
                d.migrate_schema().map(|()| d)
            }
            Err(e) => Err(e),
        };
        match migrated {
            Ok(d) => return Ok(Some(d)),
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("unrecovered writes from the previous binary") {
                    sim.cover("migrations:scoped-barrier-remedied");
                    remedy_pending = true;
                    continue;
                }
                if charpente_sim::checks::durable_refusal(sim, &msg)? {
                    return Ok(None);
                }
                if !charpente_sim::checks::is_fault_fallout(&msg) {
                    return Err(format!("non-injected failure: {msg}"));
                }
                sim.restart();
            }
        }
    }
    Ok(None)
}

fn migrated_scoped_twin(rows_per_scope: u64, scopes: &[u64]) -> Vec<(u64, u64, u32, String)> {
    let sim = Sim::with_faults(0x2EB7_4000, FaultConfig::none());
    seed_scoped_v1(&sim, rows_per_scope, scopes);
    let schema = Schema::new()
        .table::<ScopedWidgetV2>()
        .migration::<ScopedWidgetV2>("ScopedWidget");
    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 3,
            ..cfg()
        },
        schema,
    )
    .unwrap();
    db.migrate_schema().unwrap();
    let mut rows = db
        .snapshot()
        .unwrap()
        .scan_raw(ScopedWidgetV2::TABLE, true)
        .unwrap();
    rows.sort();
    rows.into_iter()
        .map(|(scope, id, bytes)| {
            let r = <ScopedWidgetV2 as Row>::decode_row(&bytes).unwrap();
            (scope, id, r.count, r.label)
        })
        .collect()
}

/// Fix round 1, ruling R40 (Important 2): the composite watermark, exercised
/// under the fault matrix — a scoped table with rows at THREE scopes (same
/// ids repeated per scope, so a bare-id watermark would be indistinguishable
/// from correct even if it silently collapsed tenants), a batch size smaller
/// than the row count so more than one batch and one crash point falls
/// inside the table, and the terminating property this same round's fix
/// makes true again (`db8f825`'s regression made it non-terminating for any
/// scope >= 1 row).
#[test]
fn migration_survives_the_fault_matrix_for_a_scoped_table_and_equals_the_uninterrupted_twin() {
    let scopes = [1u64, 2, 3];
    let rows_per_scope = 4u64;
    let twin = migrated_scoped_twin(rows_per_scope, &scopes);
    run_universes_swarm_with!(
        0x2EB7_5000,
        128,
        |_seed: u64, _cfg: &mut FaultConfig| {},
        |sim: &mut Sim| scoped_migration_universe(sim, rows_per_scope, &scopes, &twin),
        require: ["migrations:scoped-resumed-to-completion"],
        floor: [(
            "migrations:scoped-resumed-to-completion",
            SCOPED_COMPLETED_FLOOR
        )],
        ceiling: [("run:skipped", SCOPED_GAVE_UP_CEILING)]
    );
}

/// One universe of the scoped property above.
fn scoped_migration_universe(
    sim: &mut Sim,
    rows_per_scope: u64,
    scopes: &[u64],
    twin: &[(u64, u64, u32, String)],
) -> Result<(), String> {
    let mut losses = Losses::new(sim);
    let Some(acks) = seed_scoped_v1_result(sim, &mut losses, rows_per_scope, scopes)? else {
        sim.cover("migrations:scoped-inconclusive");
        sim.give_up(SEED_NEVER_COMPLETED, "");
        return Ok(());
    };
    let db_cfg = DbConfig {
        migration_batch_size: 3,
        ..cfg()
    };
    let Some(db) = open_and_migrate_scoped_with_remedy(sim, &mut losses, db_cfg)? else {
        sim.cover("migrations:scoped-inconclusive");
        sim.give_up(MIGRATE_NEVER_COMPLETED, "");
        return Ok(());
    };
    sim.cover("migrations:scoped-resumed-to-completion");
    let mut rows = db
        .snapshot()
        .map_err(|e| e.to_string())?
        .scan_raw(ScopedWidgetV2::TABLE, true)
        .map_err(|e| e.to_string())?;
    rows.sort();
    let got: Vec<(u64, u64, u32, String)> = rows
        .into_iter()
        .map(|(scope, id, bytes)| {
            let r = <ScopedWidgetV2 as Row>::decode_row(&bytes).map_err(|e| e.to_string())?;
            Ok::<_, String>((scope, id, r.count, r.label))
        })
        .collect::<Result<_, String>>()?;
    if got != twin {
        // Each row is its own record, at sequence number 1 + its index in
        // `twin` (sorted by scope, then id: `scoped_seed_records`' order
        // while the scopes ascend).
        assert!(
            scopes.windows(2).all(|w| w[0] < w[1]) && twin.len() + 1 == acks.len(),
            "twin row i must be the seed's record 1 + i"
        );
        return judge_divergence(
            sim,
            &losses,
            &got,
            twin,
            |i| acks[1 + i],
            "migrations:scoped-corruption-excused",
            "migrated scoped store",
        );
    }
    Ok(())
}

/// Fix round 2, I-2 owed (termination was pinned; exactly-once was not):
/// counts `MigratePut` effects (tag `0x04` unscoped, `0x07` scoped) for
/// `table` across every record in `frames`. Every effect in every record is
/// decoded, not skipped by width guess — a tag this test does not expect at
/// all is a hard `panic`, so a mis-aligned read surfaces as a loud failure
/// rather than a silent under/overcount from misreading a field boundary.
fn count_migrate_puts(frames: &[(u64, Vec<u8>)], table: &str) -> usize {
    let mut count = 0usize;
    for (_seq, payload) in frames {
        let input = &mut &payload[..];
        let n = u32::decode(input).unwrap();
        for _ in 0..n {
            let tag = u8::decode(input).unwrap();
            match tag {
                0x00 => {
                    let _table = String::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                }
                0x01 => {
                    let _table = String::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                }
                0x02 | 0x03 => {
                    let _name = String::decode(input).unwrap();
                    let _payload = Vec::<u8>::decode(input).unwrap();
                    let _key = Option::<String>::decode(input).unwrap();
                }
                0x08 | 0x09 => {
                    let _name = String::decode(input).unwrap();
                    let _payload = Vec::<u8>::decode(input).unwrap();
                    let _key = Option::<String>::decode(input).unwrap();
                    let _shape = u64::decode(input).unwrap();
                }
                0x04 => {
                    let t = String::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                    if t == table {
                        count += 1;
                    }
                }
                0x05 => {
                    let _table = String::decode(input).unwrap();
                    let _scope = u64::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                }
                0x06 => {
                    let _table = String::decode(input).unwrap();
                    let _scope = u64::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                }
                0x07 => {
                    let t = String::decode(input).unwrap();
                    let _scope = u64::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                    if t == table {
                        count += 1;
                    }
                }
                other => panic!("count_migrate_puts: unknown effect tag {other} in record"),
            }
        }
        assert!(
            input.is_empty(),
            "count_migrate_puts: {} bytes left over after decoding {n} effects — a tag's \
             field layout above disagrees with db.rs's actual wire format",
            input.len()
        );
    }
    count
}

/// Fix round 2, I-2 owed: scopes 0, 1 AND 2 (R35 — tenant 0 is a tenant, so
/// it must be present in the fixture, not implied by its absence), ids 0..4
/// overlapping across every scope (id 0 exists at scope 0, at scope 1, AND
/// at scope 2), `migration_batch_size` well below the 12-row total. After
/// `migrate_schema` returns, the log holds exactly one `MigratePut` per row
/// — not fewer (a row silently skipped) and not more (re-migration
/// re-applying the step chain over a row already at the target version).
#[test]
fn migration_commits_exactly_one_migrate_put_per_row_across_overlapping_scopes() {
    let sim = Sim::with_faults(0x2EB7_6000, FaultConfig::none());
    seed_scoped_v1(&sim, 4, &[0, 1, 2]);
    let schema = Schema::new()
        .table::<ScopedWidgetV2>()
        .migration::<ScopedWidgetV2>("ScopedWidget");
    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 5,
            ..cfg()
        },
        schema,
    )
    .unwrap();
    let before = db.last_applied().map_or(0, |s| s + 1);
    db.migrate_schema().unwrap();

    let frames = db.read_log(before, usize::MAX).unwrap();
    let count = count_migrate_puts(&frames, "ScopedWidget");
    assert_eq!(
        count,
        12,
        "12 rows (4 ids x 3 scopes, including scope 0) must each get exactly one MigratePut; \
         got {count} across {} migration-only records",
        frames.len()
    );

    let rows = db
        .snapshot()
        .unwrap()
        .scan_raw(ScopedWidgetV2::TABLE, true)
        .unwrap();
    assert_eq!(
        rows.len(),
        12,
        "every row must have reached the target shape"
    );
    for (_scope, _id, bytes) in &rows {
        let r = <ScopedWidgetV2 as Row>::decode_row(bytes).unwrap();
        assert_eq!(r.label, "migrated");
    }
}

/// Every `SchemaVersion` Put in `frames`, as `(tag, table, row bytes)`. It
/// walks every effect of a migration record: an unscoped (`0x00`) or scoped
/// (`0x05`) Put, or a `MigratePut` (`0x04` unscoped, `0x07` scoped). A
/// migration record carries nothing else, so any other tag is a loud panic
/// rather than a misread field boundary (`count_migrate_puts`' rule).
fn schema_version_puts(frames: &[(u64, Vec<u8>)]) -> Vec<(u8, String, Vec<u8>)> {
    let mut puts = Vec::new();
    for (seq, payload) in frames {
        let input = &mut &payload[..];
        let n = u32::decode(input).unwrap();
        for _ in 0..n {
            let tag = u8::decode(input).unwrap();
            match tag {
                0x00 | 0x05 => {
                    let table = String::decode(input).unwrap();
                    if tag == 0x05 {
                        let _scope = u64::decode(input).unwrap();
                    }
                    let row = Vec::<u8>::decode(input).unwrap();
                    if table == SchemaVersion::TABLE {
                        puts.push((tag, table, row));
                    }
                }
                0x04 => {
                    let _table = String::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                }
                0x07 => {
                    let _table = String::decode(input).unwrap();
                    let _scope = u64::decode(input).unwrap();
                    let _id = u64::decode(input).unwrap();
                    let _row = Vec::<u8>::decode(input).unwrap();
                }
                other => panic!(
                    "schema_version_puts: record {seq} carries effect tag {other:#04x}, which a \
                     migration record never does"
                ),
            }
        }
        assert!(
            input.is_empty(),
            "schema_version_puts: record {seq} has {} bytes left after its {n} effects — a \
             tag's field layout above disagrees with db.rs's wire format",
            input.len()
        );
    }
    puts
}

/// `SchemaVersion` is the platform's (tenancy-completion spec §3): `Tx::put`
/// refuses it, and `Db::migrate_table` writes its watermark and close-out
/// through the crate-private `Tx::put_schema_version`. That door must write
/// the record `tx.put` wrote before it existed: an unscoped (`0x00`) Put of
/// the row's codec bytes, one per migration batch and one at the close-out.
/// Green before the door existed; it pins that nothing moved.
#[test]
fn migrate_schema_records_each_schema_version_as_an_unscoped_put() {
    let sim = Sim::with_faults(0x2EB7_6001, FaultConfig::none());
    seed_scoped_v1(&sim, 4, &[0, 1, 2]);
    let schema = Schema::new()
        .table::<ScopedWidgetV2>()
        .migration::<ScopedWidgetV2>("ScopedWidget");
    let mut db = Db::open(
        Box::new(sim.disk()),
        DbConfig {
            migration_batch_size: 5,
            ..cfg()
        },
        schema,
    )
    .unwrap();
    let before = db.last_applied().map_or(0, |s| s + 1);
    db.migrate_schema().unwrap();

    // Twelve rows in (scope, id) order, five per batch: each batch's
    // watermark is its last row, then the close-out bumps the version.
    let expected: Vec<(u8, String, Vec<u8>)> = [
        (1, Some((1, 0)), Some(2)),
        (1, Some((2, 1)), Some(2)),
        (1, Some((2, 3)), Some(2)),
        (2, None, None),
    ]
    .into_iter()
    .map(|(version, migrating_through, migrating_to)| {
        let mut bytes = Vec::new();
        Row::encode_row(
            &SchemaVersion {
                id: schema_version_id("ScopedWidget"),
                table: "ScopedWidget".to_string(),
                version,
                fingerprint: 0x8282,
                migrating_through,
                migrating_to,
            },
            &mut bytes,
        );
        (0x00, "charpente.schema_versions".to_string(), bytes)
    })
    .collect();
    let frames = db.read_log(before, usize::MAX).unwrap();
    assert_eq!(
        schema_version_puts(&frames),
        expected,
        "migrate_schema's schema-version writes moved: each must be the unscoped Put `tx.put` \
         wrote, byte for byte"
    );
}

// ------------------------------------------- a row that the migration rejects

thread_local! {
    /// The step and the count that `migrate` rejects: `(to_version, count)`.
    static REJECTED: std::cell::Cell<Option<(u32, u64)>> = const { std::cell::Cell::new(None) };
    /// The step to this version gives the `Late` row with this count another id.
    static RENUMBERED: std::cell::Cell<Option<(u32, u64)>> = const { std::cell::Cell::new(None) };
    /// How many more rows a `migrate` that isn't a pure function accepts.
    static PATIENCE: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Two tables, `Early` and `Late`, whose versions differ in width, so that no version's bytes
/// decode as another's.
#[derive(Debug, PartialEq, Clone, Copy)]
struct Item<const LATE: bool, const V: u32> {
    id: Id<Self>,
    count: u64,
}
impl<const LATE: bool, const V: u32> Row for Item<LATE, V> {
    type Scope = Unscoped;
    const TABLE: &'static str = if LATE { "Late" } else { "Early" };
    const INDEXES: &'static [IndexDef<Self>] = &[IndexDef {
        name: "by_count",
        key: |row, out| row.count.encode(out),
    }];
    const VERSION: u32 = V;
    const FINGERPRINT: Option<u64> = Some(0x17E0 + V as u64);
    fn id(&self) -> Id<Self> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.count.to_le_bytes());
        self.id.encode(out);
        out.resize(out.len() + V as usize, 0xEE);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() != 16 + V as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{} bytes are no version {V} row", bytes.len()),
            ));
        }
        let input = &mut &bytes[..];
        Ok(Item {
            count: u64::decode(input)?,
            id: Id::decode(input)?,
        })
    }
}
impl<const LATE: bool, const V: u32> RowShape for Item<LATE, V> {
    const VERSION: u32 = V;
    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        <Self as Row>::decode_row(bytes)
    }
}
impl<const LATE: bool, const V: u32> Item<LATE, V> {
    fn next<const TO: u32>(self) -> Result<Item<LATE, TO>, MigrationError> {
        let spent = PATIENCE.get() == Some(0);
        PATIENCE.set(PATIENCE.get().map(|left| left.saturating_sub(1)));
        if spent || (LATE && REJECTED.get() == Some((TO, self.count))) {
            return Err(MigrationError::Reject(format!(
                "count {} has no place in version {TO}",
                self.count
            )));
        }
        let moved = LATE && RENUMBERED.get() == Some((TO, self.count));
        Ok(Item {
            id: Id::from_raw(self.id.raw() + if moved { 1000 } else { 0 }),
            count: self.count,
        })
    }
}
impl<const LATE: bool> TableMigration for Item<LATE, 2> {
    type Prev = Item<LATE, 1>;
    fn migrate(prev: Self::Prev) -> Result<Self, MigrationError> {
        prev.next()
    }
}
impl<const LATE: bool> TableMigration for Item<LATE, 3> {
    type Prev = Item<LATE, 2>;
    fn migrate(prev: Self::Prev) -> Result<Self, MigrationError> {
        prev.next()
    }
}

fn items_v1() -> Schema {
    Schema::new()
        .table::<Item<false, 1>>()
        .table::<Item<true, 1>>()
}

/// Both tables at version 2, and `Late`'s step only if `linked`.
fn items_v2(linked: bool) -> Schema {
    let schema = Schema::new()
        .table::<Item<false, 2>>()
        .table::<Item<true, 2>>()
        .migration::<Item<false, 2>>("Early");
    if linked {
        schema.migration::<Item<true, 2>>("Late")
    } else {
        schema
    }
}

fn items_v3() -> Schema {
    Schema::new()
        .table::<Item<false, 3>>()
        .table::<Item<true, 3>>()
        .migration::<Item<false, 2>>("Early")
        .migration::<Item<false, 3>>("Early")
        .migration::<Item<true, 2>>("Late")
        .migration::<Item<true, 3>>("Late")
}

/// Row `id` of either table has count `id * 10`.
fn put_items(db: &mut Db, rows: u64) -> io::Result<()> {
    db.transact(|tx| -> Result<(), ()> {
        for id in 0..rows {
            let (id, count) = (Id::from_raw(id), id * 10);
            tx.put(&Item::<true, 1> { id, count });
            let id = Id::from_raw(id.raw());
            tx.put(&Item::<false, 1> { id, count });
        }
        Ok(())
    })
    .map_err(|e| match e {
        TxError::Io(e) => e,
        other => io::Error::other(format!("{other:?}")),
    })?;
    db.checkpoint()
}

fn items<const V: u32>(db: &Db) -> io::Result<[Vec<(u64, u64)>; 2]> {
    let snap = db.snapshot()?;
    let early = snap.scan::<Item<false, V>>()?;
    let late = snap.scan::<Item<true, V>>()?;
    for row in &late {
        let found = snap.scan_by::<Item<true, V>>("by_count", &row.count)?;
        assert_eq!(found, [*row], "the index finds the row it is for");
    }
    Ok([
        early.iter().map(|r| (r.id.raw(), r.count)).collect(),
        late.iter().map(|r| (r.id.raw(), r.count)).collect(),
    ])
}

fn every_item(rows: u64) -> [Vec<(u64, u64)>; 2] {
    let all: Vec<(u64, u64)> = (0..rows).map(|id| (id, id * 10)).collect();
    [all.clone(), all]
}

/// A start that is refused over its migration has changed no row, wherever the row is that it was
/// refused for: behind a batch that would already be in, in the second of two tables, or at the
/// second of two steps. So the build it was to replace still opens the directory.
#[test]
fn a_refused_migration_leaves_the_directory_to_the_build_before_it() {
    type Case = (&'static str, fn() -> Schema, Option<(u32, u64)>);
    let cases: [Case; 4] = [
        ("a row in the last batch", || items_v2(true), Some((2, 90))),
        ("the second step", items_v3, Some((3, 90))),
        ("the first step of two", items_v3, Some((2, 90))),
        ("no step for the second table", || items_v2(false), None),
    ];
    for (case, schema, rejected) in cases {
        let sim = Sim::with_faults(0x2EB7_0050, FaultConfig::none());
        let open = |schema| {
            let cfg = DbConfig {
                migration_batch_size: 2,
                ..cfg()
            };
            Db::open(Box::new(sim.disk()), cfg, schema)
        };
        put_items(&mut open(items_v1()).unwrap(), 10).unwrap();
        let mut db = open(schema()).unwrap();
        let before = db.last_applied();
        REJECTED.set(rejected);
        let err = db.migrate_schema().unwrap_err();
        REJECTED.set(None);
        assert!(Refusal::of(&err).is_some(), "{case}: {err}");
        assert_eq!(db.last_applied(), before, "{case}: a record was written");
        drop(db);
        let db = open(items_v1()).unwrap_or_else(|e| {
            panic!("{case}: after \"{err}\", the build before it doesn't start either: {e}")
        });
        assert_eq!(items::<1>(&db).unwrap(), every_item(10), "{case}");
        drop(db);
        let mut db = open(items_v3()).unwrap();
        db.migrate_schema().unwrap();
        assert_eq!(items::<3>(&db).unwrap(), every_item(10), "{case}");
    }
}

/// A row that is stored under another one's key, as releases before 0.9.0 could leave one, and a
/// step that gives a row another id. The start names the key before it has written anything, and
/// the build before it can put the row back.
#[test]
fn a_row_that_is_not_under_its_own_key_is_refused_before_the_first_write() {
    let bytes = |id: u64| {
        let (id, count) = (Id::from_raw(id), id * 10);
        let mut row = Vec::new();
        Row::encode_row(&Item::<true, 1> { id, count }, &mut row);
        row
    };
    let sim = Sim::with_faults(0x2EB7_0054, FaultConfig::none());
    let cfg = DbConfig {
        migration_batch_size: 2,
        ..cfg()
    };
    let open = |schema| Db::open(Box::new(sim.disk()), cfg.clone(), schema).unwrap();
    let rows = |keys: &[u64]| -> Vec<(u64, u64, Vec<u8>)> {
        let row = |(id, &key)| (UNSCOPED, key, bytes(id as u64));
        keys.iter().enumerate().map(row).collect()
    };
    let keys: Vec<u64> = (0..10).collect();
    let mut seeder = Seeder::new(Box::new(sim.disk()), cfg.clone(), items_v3()).unwrap();
    seeder.older_rows("Early", &rows(&keys)).unwrap();
    let misplaced = [&keys[..9], &[500]].concat();
    seeder.older_rows("Late", &rows(&misplaced)).unwrap();
    drop(seeder.finish(0, 0, 0, 0).unwrap());

    let refused = |reason: &str| {
        let mut db = open(items_v3());
        let before = db.last_applied();
        let err = db.migrate_schema().unwrap_err();
        assert!(Refusal::of(&err).is_some(), "{err}");
        assert!(err.to_string().contains(reason), "{err}");
        assert_eq!(db.last_applied(), before, "a record was written: {err}");
        err.to_string()
    };
    let text = refused("refuses 1 of its rows (row 500: read as version 1, it says it is row 9).");
    assert!(
        text.ends_with(
            "No row was changed, so a build that could open this directory before still can. A \
             charpente before 0.9.0 could misplace rows, and most likely did. This log can't put \
             the rows right, for it no longer goes back to record 0. Fix: see \"Misplaced rows\" in \
             CHANGELOG.md under 0.9.0. If that version's RowShape is written by hand, check first \
             that it has the fields the table had then, in the same order (GUIDE §12)"
        ),
        "{text}"
    );

    let mut db = open(items_v1());
    db.transact(|tx| -> Result<(), ()> {
        tx.delete(Id::<Item<true, 1>>::from_raw(500));
        tx.put(&Item::<true, 1> {
            id: Id::from_raw(9),
            count: 90,
        });
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    for step in [2, 3] {
        RENUMBERED.set(Some((step, 90)));
        let text = refused(&format!(
            "row 9: its migration to version {step} makes it row 1009"
        ));
        assert!(
            text.ends_with(
                "Fix: make the table's TableMigration take these rows, or change them with the \
                 build that wrote them, and start again. Where a row's text names a fix of its \
                 own, use that one (GUIDE §12)"
            ),
            "{text}"
        );
        RENUMBERED.set(None);
        assert_eq!(items::<1>(&open(items_v1())).unwrap(), every_item(10));
    }
    let mut db = open(items_v3());
    db.migrate_schema().unwrap();
    assert_eq!(items::<3>(&db).unwrap(), every_item(10));
}

/// The same under faults: whatever a start is killed by, on its way to a row that its migration
/// rejects, the build before it starts afterwards and reads every row. Then the row is accepted,
/// and the migration finishes through the same faults.
///
/// Without the two faults that damage durable bytes, which cost rows whoever reads them
/// (`migration_survives_the_fault_matrix_…` has those).
#[test]
fn a_refused_migration_under_faults_leaves_every_row_to_the_build_before_it() {
    run_universes_swarm_with!(
        0x2EB7_0051,
        256,
        |_seed: u64, cfg: &mut FaultConfig| {
            cfg.bit_flip = 0.0;
            cfg.misdirected_write = 0.0;
        },
        refused_migration_universe,
        require: ["refused:after-a-restart", "refused:read-back", "refused:finished"],
        floor: [("refused:read-back", 210)]
    );
}

fn refused_migration_universe(sim: &mut Sim) -> Result<(), String> {
    /// Opens with `schema` and does `work`, through at most 64 restarts. `Ok(None)`: none of them
    /// got to the end.
    fn through_faults<T>(
        sim: &Sim,
        batch: u64,
        schema: fn() -> Schema,
        mut work: impl FnMut(&mut Db) -> io::Result<T>,
    ) -> Result<Option<T>, String> {
        for _ in 0..64 {
            let cfg = DbConfig {
                migration_batch_size: batch,
                ..cfg()
            };
            let done =
                Db::open(Box::new(sim.disk()), cfg, schema()).and_then(|mut db| work(&mut db));
            match done {
                Ok(done) => return Ok(Some(done)),
                Err(e) if charpente_sim::checks::is_fault_fallout(&e.to_string()) => sim.restart(),
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(None)
    }

    let rows = sim.input().between("rows", 1, 24);
    let batch = sim.input().between("batch", 1, 8);
    let bad = sim.input().between("rejected row", 0, rows - 1) * 10;
    let step = sim.input().between("rejecting step", 2, 3) as u32;
    let give_up = |why| {
        sim.give_up(why, "");
        Ok(())
    };

    let seeded = through_faults(sim, batch, items_v1, |db| put_items(db, rows))?;
    if seeded.is_none() {
        return give_up("the rows were never written: every start met a fault");
    }
    REJECTED.set(Some((step, bad)));
    let restarts = || sim.coverage().get("restart").copied().unwrap_or(0);
    let before = restarts();
    let refusal = through_faults(sim, batch, items_v3, |db| match db.migrate_schema() {
        Err(e) if Refusal::of(&e).is_some() => Ok(e.to_string()),
        Err(e) => Err(e),
        Ok(()) => Err(io::Error::other("the migration took the row it rejects")),
    });
    REJECTED.set(None);
    let Some(refusal) = refusal? else {
        return give_up("no start got as far as the rejected row: every one met a fault");
    };
    if !refusal.contains("No row was changed, so a build that could open") {
        return Err(format!("an earlier start had changed rows: {refusal}"));
    }
    if restarts() > before {
        sim.cover("refused:after-a-restart");
    }
    let Some(read) = through_faults(sim, batch, items_v1, |db| items::<1>(db))? else {
        return give_up("the build before it never started: every start met a fault");
    };
    if read != every_item(rows) {
        return Err(format!(
            "after \"{refusal}\" the build before it reads {read:?}"
        ));
    }
    sim.cover("refused:read-back");
    let migrated = through_faults(sim, batch, items_v3, |db| {
        db.migrate_schema()?;
        items::<3>(db)
    })?;
    match migrated {
        Some(read) if read != every_item(rows) => Err(format!("migrated to {read:?}")),
        Some(_) => {
            sim.cover("refused:finished");
            Ok(())
        }
        None => give_up("the migration never finished: every start met a fault"),
    }
}

/// A `migrate` that answers by something besides its row gets past the check before the first
/// write, and then it can stop half way. The text says so, and a later start that it lets through
/// goes on from there.
#[test]
fn a_migration_that_changes_its_answer_stops_by_name_and_goes_on_at_the_next_start() {
    let sim = Sim::with_faults(0x2EB7_0056, FaultConfig::none());
    let open = || {
        let cfg = DbConfig {
            migration_batch_size: 2,
            ..cfg()
        };
        Db::open(Box::new(sim.disk()), cfg, items_v2(true))
    };
    put_items(
        &mut Db::open(Box::new(sim.disk()), cfg(), items_v1()).unwrap(),
        10,
    )
    .unwrap();
    // It takes the 20 rows of the check, and then 5 more: two batches of `Early`, and one row.
    PATIENCE.set(Some(25));
    let err = open().unwrap().migrate_schema().unwrap_err();
    PATIENCE.set(None);
    let text = err.to_string();
    assert!(
        text.starts_with(
            "migrating table \"Early\" row 5 to version 2: count 50 has no place in version 2. The \
             check before the first write took this row, so the table's TableMigration gives two \
             answers for one row"
        ),
        "{text}"
    );
    let old = Db::open(Box::new(sim.disk()), cfg(), items_v1()).map(|_| ());
    assert!(old.is_err(), "the text says that the build before it can't");

    let mut db = open().unwrap();
    db.migrate_schema().unwrap();
    assert_eq!(items::<2>(&db).unwrap(), every_item(10));
}

// --------------------------------------------------- rows that are large

thread_local! {
    /// How many bytes `Blob`'s migration adds to a row.
    static GROWTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Debug, PartialEq)]
struct Blob<const V: u32> {
    id: Id<Self>,
    body: Vec<u8>,
}
impl<const V: u32> Row for Blob<V> {
    type Scope = Unscoped;
    const TABLE: &'static str = "Blob";
    const INDEXES: &'static [IndexDef<Self>] = &[];
    const VERSION: u32 = V;
    const FINGERPRINT: Option<u64> = Some(0xB10B + V as u64);
    fn id(&self) -> Id<Self> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.body.encode(out);
        self.id.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        let input = &mut &bytes[..];
        Ok(Blob {
            body: Vec::decode(input)?,
            id: Id::decode(input)?,
        })
    }
}
impl<const V: u32> RowShape for Blob<V> {
    const VERSION: u32 = V;
    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        <Self as Row>::decode_row(bytes)
    }
}
impl TableMigration for Blob<2> {
    type Prev = Blob<1>;
    fn migrate(prev: Blob<1>) -> Result<Self, MigrationError> {
        let mut body = prev.body;
        body.resize(body.len() + GROWTH.get(), 9);
        Ok(Blob {
            id: Id::from_raw(prev.id.raw()),
            body,
        })
    }
}

fn blobs_v2() -> Schema {
    Schema::new()
        .table::<Blob<2>>()
        .migration::<Blob<2>>("Blob")
}

/// Opens the directory with `batch` rows to a migration transaction.
fn open_blobs(sim: &Sim, batch: u64, schema: Schema) -> io::Result<Db> {
    let cfg = DbConfig {
        migration_batch_size: batch,
        ..cfg()
    };
    Db::open(Box::new(sim.disk()), cfg, schema)
}

fn put_blob(db: &mut Db, id: u64, len: usize) {
    let id = Id::from_raw(id);
    let body = vec![7; len];
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&Blob::<1> { id, body });
        Ok(())
    })
    .unwrap();
}

/// A batch closes by bytes as well as by rows, so that a batch of large rows still fits in one
/// log record. Before, it was a panic at every start, with the small rows before it migrated
/// already, so that the older build refused the directory too.
#[test]
fn a_migration_of_large_rows_fits_its_batches_into_log_records() {
    let sim = Sim::with_faults(0x2EB7_0053, FaultConfig::none());
    let mut db = open_blobs(&sim, 20, Schema::new().table::<Blob<1>>()).unwrap();
    let len = |id: u64| if id < 20 { 10 } else { 1_000_000 };
    for id in 0..40 {
        put_blob(&mut db, id, len(id));
    }
    db.checkpoint().unwrap();
    drop(db);

    let mut db = open_blobs(&sim, 20, blobs_v2()).unwrap();
    // Rows that grow: the old ones of a batch fit, and the new ones don't.
    GROWTH.set(1_500_000);
    let migrated = db.migrate_schema();
    GROWTH.set(0);
    migrated.unwrap();
    let rows = db.snapshot().unwrap().scan::<Blob<2>>().unwrap();
    let lens: Vec<usize> = rows.iter().map(|r| r.body.len()).collect();
    let want: Vec<usize> = (0..40).map(|id| len(id) + 1_500_000).collect();
    assert_eq!(lens, want);
}

/// A row whose new form is larger than a log record can't be written by any batch, so the check
/// before the first write refuses it by name. The largest that it takes fills one to the last byte,
/// as it did before there was a check.
#[test]
fn a_row_that_grows_past_a_log_record_is_refused_before_the_first_write() {
    let sim = Sim::with_faults(0x2EB7_0054, FaultConfig::none());
    let mut db = open_blobs(&sim, 1, Schema::new().table::<Blob<1>>()).unwrap();
    for id in 0..2 {
        put_blob(&mut db, id, 10);
    }
    db.checkpoint().unwrap();
    drop(db);

    let try_growth = |growth| {
        let mut db = open_blobs(&sim, 1, blobs_v2()).unwrap();
        let before = db.last_applied();
        GROWTH.set(growth);
        let done = db.migrate_schema();
        GROWTH.set(0);
        done.inspect_err(|_| assert_eq!(db.last_applied(), before, "a record was written"))
    };
    // A record of 1 << 24 bytes, less 88 for its count and the version record, less 21 that
    // every row of this table costs, less the 22 bytes of the row before it grows.
    let largest = (1 << 24) - 131;
    let err = try_growth(largest + 1).unwrap_err();
    assert!(Refusal::of(&err).is_some(), "{err}");
    assert_eq!(
        err.to_string(),
        "table \"Blob\" can't be migrated from version 1 to version 2: its migration refuses 2 of \
         its rows (row 0: it grows to 16777108 bytes, and a log record has room for 16777107; row \
         1: it grows to 16777108 bytes, and a log record has room for 16777107). No row was \
         changed, so a build that could open this directory before still can. Fix: make the \
         table's TableMigration take these rows, or change them with the build that wrote them, \
         and start again (GUIDE §12)"
    );
    open_blobs(&sim, 1, Schema::new().table::<Blob<1>>()).expect("the build before it starts");
    try_growth(largest).expect("the largest row that the check takes fits in a record");
    let db = open_blobs(&sim, 1, blobs_v2()).unwrap();
    let log = db.read_log(0, usize::MAX).unwrap();
    let full = log.iter().filter(|(_, record)| record.len() == 1 << 24);
    assert_eq!(full.count(), 2, "a record for each of the two rows");
}

/// A write into a table that still waits for its migration would leave a row of the new version
/// among the old ones, which neither build can read. So `Group::stage` refuses it, and the
/// migration's own writes are the only ones that such a table takes.
#[test]
fn a_write_into_a_table_that_waits_for_its_migration_is_refused_by_name() {
    let sim = Sim::with_faults(0x2EB7_0055, FaultConfig::none());
    put_items(
        &mut Db::open(Box::new(sim.disk()), cfg(), items_v1()).unwrap(),
        3,
    )
    .unwrap();

    let mut db = Db::open(Box::new(sim.disk()), cfg(), items_v3()).unwrap();
    let before = db.last_applied();
    let row = |id| Item::<true, 3> {
        id: Id::from_raw(id),
        count: id * 10,
    };
    for write in ["put", "delete"] {
        let refused = db.transact(|tx| -> Result<(), ()> {
            match write {
                "put" => tx.put(&row(1)),
                _ => tx.delete(row(1).id),
            }
            Ok(())
        });
        let Err(TxError::Io(e)) = refused else {
            panic!("the {write} was taken: {refused:?}");
        };
        assert!(TableBehindRefusal::of(&e).is_some(), "{write}: {e}");
        assert_eq!(
            e.to_string(),
            "table \"Late\" is still at version 1 and this binary writes version 3: the migration \
             has not run yet, and a row of the new version among the old ones could be read by \
             neither build. The transaction was refused and nothing was written. Fix: start the \
             app's node, which migrates before it serves, and write then (GUIDE §12)",
            "{write}"
        );
    }
    assert_eq!(db.last_applied(), before, "a record was written");

    db.migrate_schema().unwrap();
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&row(3));
        Ok(())
    })
    .expect("a table at this build's version takes the write");
    assert_eq!(items::<3>(&db).unwrap()[1], every_item(4)[1]);
}

impl Tenant for MigOrg {
    const NAME: &'static str = "MigOrg";
    type Who = ();
    type Error = io::Error;
    fn authorize(_: &Tx, _: &(), _: Id<MigOrg>) -> io::Result<()> {
        Ok(())
    }
}

/// Every read that decodes rows or uses an index, of a snapshot and of a transaction, refuses a
/// table that still waits for its migration. An old row can decode as a new one, so there may be
/// no error to go by. The raw reads, which a seed and the archive use, go on.
#[test]
fn every_typed_read_refuses_a_table_that_waits_for_its_migration() {
    let sim = Sim::with_faults(0x2EB7_0057, FaultConfig::none());
    let open = |schema: Schema| Db::open(Box::new(sim.disk()), cfg(), schema).unwrap();
    let mut db = open(items_v1().table::<ScopedWidgetV1>());
    put_items(&mut db, 3).unwrap();
    db.transact(|tx| -> Result<(), io::Error> {
        let row = ScopedWidgetV1 {
            id: Id::from_raw(1),
            count: 1,
        };
        tx.open_scope(Id::<MigOrg>::from_raw(5), &())?.put(&row);
        Ok(())
    })
    .unwrap();
    db.checkpoint().unwrap();
    drop(db);

    type New = Item<true, 3>;
    type Scoped = ScopedWidgetV2;
    let mut db = open(
        items_v3()
            .table::<Scoped>()
            .migration::<Scoped>("ScopedWidget"),
    );
    let reads = |db: &mut Db| -> Vec<(&'static str, io::Result<usize>)> {
        let snap = db.snapshot().unwrap();
        let (id, in_tenant) = (Id::<New>::from_raw(1), Id::<Scoped>::from_raw(1));
        let mut reads = vec![
            ("get", snap.get(id).map(|r| r.iter().count())),
            ("scan", snap.scan::<New>().map(|r| r.len())),
            (
                "scan_by",
                snap.scan_by::<New>("by_count", &10u64).map(|r| r.len()),
            ),
            ("scan_from", snap.scan_from::<New>(1, 1).map(|r| r.len())),
            (
                "get_scoped",
                snap.get_scoped(5, in_tenant).map(|r| r.iter().count()),
            ),
            (
                "scan_scoped",
                snap.scan_scoped::<Scoped>(5).map(|r| r.len()),
            ),
            (
                "scan_by_scoped",
                snap.scan_by_scoped::<Scoped>(5, "by_count", &1u32)
                    .map(|r| r.len()),
            ),
            (
                "scan_from_scoped",
                snap.scan_from_scoped::<Scoped>(5, 1, 1).map(|r| r.len()),
            ),
        ];
        let mut group = db.begin_group().unwrap();
        let every_tenant = group.cross_tenant_cap();
        group
            .stage(|tx| -> Result<(), ()> {
                reads.extend([
                    ("Tx::get", tx.get(id).map(|r| r.iter().count())),
                    ("Tx::scan", tx.scan::<New>().map(|r| r.len())),
                    (
                        "Tx::scan_by",
                        tx.scan_by::<New>("by_count", &10u64).map(|r| r.len()),
                    ),
                    ("Tx::scan_from", tx.scan_from::<New>(1, 1).map(|r| r.len())),
                    (
                        "across_tenants",
                        tx.across_tenants::<MigOrg>(&every_tenant)
                            .scan::<Scoped>()
                            .map(|r| r.len()),
                    ),
                ]);
                let scope = tx.open_scope(Id::<MigOrg>::from_raw(5), &()).unwrap();
                reads.extend([
                    (
                        "ScopedTx::get",
                        scope.get(in_tenant).map(|r| r.iter().count()),
                    ),
                    ("ScopedTx::scan", scope.scan::<Scoped>().map(|r| r.len())),
                ]);
                Ok(())
            })
            .unwrap();
        reads
    };
    for (read, answer) in reads(&mut db) {
        let refused = answer.expect_err(read);
        assert!(
            TableBehindRefusal::of(&refused).is_some(),
            "{read}: {refused}"
        );
    }
    let err = db.snapshot().unwrap().scan::<New>().unwrap_err();
    assert_eq!(
        err.to_string(),
        "table \"Late\" can't be read on this node yet: its rows are waiting for their migration \
         from version 1 to version 3, which is the one this binary reads. Start the app's node, \
         which migrates before it serves, and read then (GUIDE §12, \"Reading a table that waits \
         for its migration\")"
    );
    let raw = db.snapshot().unwrap().scan_raw("Late", false).unwrap();
    assert_eq!(raw.len(), 3);

    db.migrate_schema().unwrap();
    for (read, answer) in reads(&mut db) {
        assert!(answer.expect(read) > 0, "{read}");
    }
}

/// A charpente before 0.9.0 took the key of a row that it replayed undecoded from the row's first
/// 8 bytes. What that leaves behind, and what this one does with it. `RowShape::row_id` is where
/// the difference is, so a `row_id` that answers with the first field writes the very log and store
/// that 0.8.2 did.
mod misplaced_before_0_9 {
    use super::*;
    use charpente_core::db::{BackupCheck, Seeder};
    use charpente_core::io::Disk;
    use std::cell::Cell;

    #[derive(Clone, Copy, PartialEq)]
    enum As {
        ThisRelease,
        Before0_9,
        /// The same, with a migration that refuses the row of 1999 cents.
        Before0_9AndStops,
        /// An app whose migration gives each row another id, which was not refused before 0.9.0.
        Renumbering,
    }

    thread_local! {
        static AS: Cell<As> = const { Cell::new(As::ThisRelease) };
    }

    fn running<T>(how: As, f: impl FnOnce() -> T) -> T {
        AS.set(how);
        let out = f();
        AS.set(As::ThisRelease);
        out
    }

    struct Price<const V: u32> {
        cents: u64,
        id: u64,
        note: String,
    }

    impl<const V: u32> Row for Price<V> {
        type Scope = Unscoped;
        const TABLE: &'static str = "Price";
        const INDEXES: &'static [IndexDef<Self>] = &[IndexDef {
            name: "cents",
            key: |row, out| row.cents.encode(out),
        }];
        const VERSION: u32 = V;
        const FINGERPRINT: Option<u64> = Some(0x9000 + V as u64);
        fn id(&self) -> Id<Self> {
            Id::from_raw(self.id)
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.cents.encode(out);
            self.id.encode(out);
            if V > 1 {
                self.note.encode(out);
            }
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Self> {
            let input = &mut &bytes[..];
            Ok(Price {
                cents: u64::decode(input)?,
                id: u64::decode(input)?,
                note: if V > 1 {
                    String::decode(input)?
                } else {
                    String::new()
                },
            })
        }
    }

    impl<const V: u32> RowShape for Price<V> {
        const VERSION: u32 = V;
        fn row_id(&self) -> u64 {
            match AS.get() {
                As::ThisRelease => self.id,
                As::Before0_9 | As::Before0_9AndStops => self.cents,
                As::Renumbering => self.id - if V > 1 { 100 } else { 0 },
            }
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            Row::encode_row(self, out)
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Self> {
            <Self as Row>::decode_row(bytes)
        }
    }

    impl TableMigration for Price<2> {
        type Prev = Price<1>;
        fn migrate(old: Price<1>) -> Result<Self, MigrationError> {
            if AS.get() == As::Before0_9AndStops && old.cents == 1999 {
                return Err(MigrationError::Reject("too dear".to_string()));
            }
            let moved = if AS.get() == As::Renumbering { 100 } else { 0 };
            Ok(Price {
                cents: old.cents,
                id: old.id + moved,
                note: "migrated".to_string(),
            })
        }
    }

    impl TableMigration for Price<3> {
        type Prev = Price<2>;
        fn migrate(old: Price<2>) -> Result<Self, MigrationError> {
            Ok(Price {
                cents: old.cents,
                id: old.id,
                note: old.note,
            })
        }
    }

    fn schema(version: u32) -> Schema {
        match version {
            1 => Schema::new().table::<Price<1>>(),
            2 => Schema::new()
                .table::<Price<2>>()
                .migration::<Price<2>>("Price"),
            _ => Schema::new()
                .table::<Price<3>>()
                .migration::<Price<2>>("Price")
                .migration::<Price<3>>("Price"),
        }
    }

    fn open(sim: &Sim, version: u32) -> io::Result<Db> {
        Db::open(Box::new(sim.disk()), cfg(), schema(version))
    }

    /// `kill -9`: what was synced stays.
    fn kill(sim: &Sim, db: Db) {
        sim.restart();
        drop(db);
    }

    #[derive(Clone, Copy)]
    enum Write {
        Put(u64, u64),
        Drop(u64),
    }
    use Write::{Drop as Gone, Put};

    fn commit<const V: u32>(db: &mut Db, write: Write) {
        db.transact(|tx| -> Result<(), ()> {
            match write {
                Put(id, cents) => tx.put(&Price::<V> {
                    cents,
                    id,
                    note: String::new(),
                }),
                Gone(id) => tx.delete(Id::<Price<V>>::from_raw(id)),
            }
            Ok(())
        })
        .unwrap();
    }

    /// `(key, id, cents)` of every copy of a row in the store.
    fn stored<const V: u32>(db: &Db) -> Vec<(u64, u64, u64)> {
        let raw = db.snapshot().unwrap().scan_raw("Price", false).unwrap();
        raw.iter()
            .map(|(_, key, bytes)| {
                let row = <Price<V> as Row>::decode_row(bytes).unwrap();
                (*key, row.id, row.cents)
            })
            .collect()
    }

    /// The store of an app at version 1 that is killed, and that is then started at version 2 by a
    /// charpente before 0.9.0: refused the first time, and the rows are misplaced. The second start
    /// migrates them where they are, if `migrated`.
    fn damaged(tail: &[Write], migrated: bool) -> Sim {
        let sim = Sim::with_faults(0x2EB7_0090, FaultConfig::none());
        running(As::Before0_9, || {
            let mut db = open(&sim, 1).unwrap();
            for write in tail {
                commit::<1>(&mut db, *write);
            }
            kill(&sim, db);
            let refused = open(&sim, 2).unwrap_err().to_string();
            assert!(refused.contains("unrecovered writes"), "{refused}");
            if migrated {
                let mut db = open(&sim, 2).unwrap();
                db.migrate_schema().unwrap();
                db.checkpoint().unwrap();
            }
        });
        sim
    }

    /// A tail, and the prices that it acknowledged.
    type History = (&'static str, Vec<Write>, Vec<(u64, u64)>);

    fn histories() -> [History; 7] {
        [
            (
                "written once",
                vec![Put(1, 500), Put(2, 1999), Put(3, 77)],
                vec![(1, 500), (2, 1999), (3, 77)],
            ),
            ("changed", vec![Put(1, 700), Put(1, 500)], vec![(1, 500)]),
            (
                "deleted",
                vec![Put(1, 500), Put(2, 1999), Gone(1)],
                vec![(2, 1999)],
            ),
            ("all deleted", vec![Put(1, 500), Gone(1)], vec![]),
            // Row 5 is stored over row 1, under 1, and nothing is under another key.
            (
                "after the last one",
                vec![Put(1, 1), Put(5, 1)],
                vec![(1, 1), (5, 1)],
            ),
            (
                "one price",
                vec![Put(1, 500), Put(2, 500)],
                vec![(1, 500), (2, 500)],
            ),
            // Row 1 is stored under 2, and then row 2 itself: no row is under a wrong key any more.
            (
                "without a trace",
                vec![Put(1, 2), Put(2, 2)],
                vec![(1, 2), (2, 2)],
            ),
        ]
    }

    /// What the check before the first write says of `rows`.
    fn misplaced(refused: usize, rows: &str) -> String {
        format!(
            "table \"Price\" can't be migrated from version 1 to version 2: its migration refuses \
             {refused} of its rows ({rows}). No row was changed, so a build that could open this \
             directory before still can. A charpente before 0.9.0 could misplace rows, and most \
             likely did. "
        )
    }
    const BY_HAND: &str = "see \"Misplaced rows\" in CHANGELOG.md under 0.9.0. If that version's \
        RowShape is written by hand, check first that it has the fields the table had then, in the \
        same order (GUIDE §12)";

    /// As long as nothing has migrated the misplaced rows, the log has them all under their ids.
    #[test]
    fn misplaced_rows_that_no_migration_has_touched_are_put_right_by_the_log() {
        for (name, tail, truth) in histories() {
            let sim = damaged(&tail, false);
            if name == "written once" {
                let mut db = open(&sim, 2).unwrap();
                let refused = db.migrate_schema().unwrap_err();
                assert!(Refusal::of(&refused).is_some(), "{refused}");
                assert_eq!(
                    refused.to_string(),
                    format!(
                        "{}This log goes back to record 0, so it can still put every row right, \
                         unless a charpente before 0.9.0 has migrated this table once already. \
                         Fix: stop the node, copy its data directory, delete t.redb in the copy \
                         and start this build on it, twice if the first start is refused for \
                         unrecovered writes. If it serves, go on with the copy. If it is refused \
                         too, or a migration of yours gave rows new ids, {BY_HAND}",
                        misplaced(
                            3,
                            "row 77: read as version 1, it says it is row 3; \
                             row 500: read as version 1, it says it is row 1; \
                             row 1999: read as version 1, it says it is row 2"
                        )
                    )
                );
            }
            sim.disk().remove(&cfg().store_path).unwrap();
            let refused = open(&sim, 2).unwrap_err().to_string();
            assert!(refused.contains("unrecovered writes"), "{name}: {refused}");
            let mut db = open(&sim, 2).unwrap();
            db.migrate_schema().unwrap();
            let want: Vec<_> = truth.iter().map(|&(id, cents)| (id, id, cents)).collect();
            assert_eq!(stored::<2>(&db), want, "{name}");
        }
    }

    /// The same refusal where the log can't help any more.
    #[test]
    fn a_misplaced_row_over_a_compacted_log_is_refused_without_that_repair() {
        let sim = damaged(&[Put(1, 500), Put(3, 77)], false);
        let mut small = cfg();
        small.retain_segments = 0;
        small.wal.segment_bytes = 1;
        let mut db = Db::open(Box::new(sim.disk()), small, schema(1)).unwrap();
        while db.log_base() == 0 {
            commit::<1>(&mut db, Put(9, 9));
            db.checkpoint().unwrap();
        }
        drop(db);
        let refused = open(&sim, 2).unwrap().migrate_schema().unwrap_err();
        assert_eq!(
            refused.to_string(),
            format!(
                "{}This log can't put the rows right, for it no longer goes back to record 0. Fix: \
                 {BY_HAND}",
                misplaced(
                    2,
                    "row 77: read as version 1, it says it is row 3; \
                     row 500: read as version 1, it says it is row 1"
                )
            )
        );
    }

    /// Stopped in the middle of its migration, a charpente before 0.9.0 leaves a directory that only
    /// it can go on with: this one refuses the next misplaced row, the version before refuses the
    /// directory, and the log has the half that was migrated.
    #[test]
    fn a_half_done_migration_of_misplaced_rows_goes_back_to_the_release_that_began_it() {
        let sim = damaged(&[Put(1, 500), Put(2, 1999), Put(3, 77)], false);
        let batches_of_one = DbConfig {
            migration_batch_size: 1,
            ..cfg()
        };
        running(As::Before0_9, || {
            let mut db = Db::open(Box::new(sim.disk()), batches_of_one, schema(2)).unwrap();
            let plan = db.plan_migration().unwrap();
            AS.set(As::Before0_9AndStops);
            db.run_migration(plan).unwrap_err();
            db.checkpoint().unwrap();
        });
        let refused = open(&sim, 2).unwrap().migrate_schema().unwrap_err();
        assert!(Refusal::of(&refused).is_some(), "{refused}");
        assert_eq!(
            refused.to_string(),
            format!(
                "table \"Price\" can't be migrated from version 1 to version 2: its migration \
                 refuses 1 of its rows (row 1999: read as version 1, it says it is row 2). No row \
                 was changed now, but an earlier start has migrated the rows through row 500, so \
                 only a build with this version 2 can go on. A charpente before 0.9.0 could \
                 misplace rows, and most likely did. Fix: let this version of your app finish the \
                 migration on the charpente that began it, and then {BY_HAND}"
            )
        );
        assert!(open(&sim, 1).is_err(), "the version before it can't go on");
        running(As::Before0_9, || {
            let mut db = open(&sim, 2).unwrap();
            db.migrate_schema().unwrap();
            db.checkpoint().unwrap();
        });
        let db = open(&sim, 2).unwrap();
        assert_eq!(
            stored::<2>(&db),
            [(77, 3, 77), (500, 1, 500), (1999, 2, 1999)]
        );
    }

    /// Once a charpente before 0.9.0 has migrated misplaced rows, its log rewrites rows under keys
    /// that a replay doesn't have, and leaves out the ones that it does. That replay used to end in
    /// a store with rows of two versions. It is refused, and so is a backup that holds such a log,
    /// before anything is written. The store that went with the log is as good as it was.
    #[test]
    fn a_log_that_migrated_misplaced_rows_is_refused_by_name() {
        for (name, tail, _) in histories() {
            let sim = damaged(&tail, true);
            let db = open(&sim, 2).unwrap();
            let served = stored::<2>(&db);
            let log = db.read_log(0, usize::MAX).unwrap();
            drop(db);

            let path = cfg().store_path;
            let store = {
                let file = sim.disk().open(&path).unwrap();
                let mut bytes = vec![0; file.len().unwrap() as usize];
                file.read_at(0, &mut bytes).unwrap();
                bytes
            };
            sim.disk().remove(&path).unwrap();
            let found = match name {
                "all deleted" => "rewrote row 500, which isn't there",
                "deleted" => "left out row 2",
                "after the last one" => "left out row 5",
                _ => "left out row 1",
            };
            let refused = open(&sim, 2).unwrap_err();
            assert!(Refusal::of(&refused).is_some(), "{refused}");
            let again = open(&sim, 2).unwrap_err().to_string();
            assert_eq!(again, refused.to_string(), "{name}: the second start");
            assert_eq!(
                refused.to_string(),
                format!(
                    "the log's migration of table \"Price\" {found}. Most likely a charpente \
                     before 0.9.0 wrote it over rows that it had misplaced, and then this release \
                     can't build the store from the log. Fix: put back the store file that you took \
                     away. On a follower, clear the data directory and start it again: its primary \
                     sends it a copy. If the file is lost, the charpente that wrote the log can \
                     sometimes still build it. \"Misplaced rows\" in CHANGELOG.md, under 0.9.0, \
                     says when and how"
                ),
                "{name}"
            );

            let mut check = BackupCheck::new(schema(2));
            let refused = log
                .iter()
                .try_for_each(|(_, record)| check.record(record))
                .unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!(
                    "the backup's migration of table \"Price\" {found}. Most likely a charpente \
                     before 0.9.0 wrote it over rows that it had misplaced, and then this release \
                     can't restore the backup. Fix: if the node that wrote it is still there, start \
                     this release on it and archive to a new prefix. Otherwise use an older backup \
                     (CHANGELOG.md, 0.9.0)"
                ),
                "{name}"
            );

            let file = sim.disk().open(&path).unwrap();
            file.set_len(0).unwrap();
            file.write_at(0, &store).unwrap();
            drop(file);
            assert_eq!(stored::<2>(&open(&sim, 2).unwrap()), served, "{name}");
        }
    }

    /// Nothing is misplaced in an app whose migration changed the ids. Its log still builds its
    /// store, and its backup is taken.
    #[test]
    fn a_log_whose_migration_changed_the_ids_is_replayed_as_it_was() {
        let sim = Sim::with_faults(0x2EB7_0091, FaultConfig::none());
        running(As::Renumbering, || {
            let mut db = open(&sim, 1).unwrap();
            commit::<1>(&mut db, Put(1, 500));
            commit::<1>(&mut db, Put(101, 1999)); // row 1's next id
            db.checkpoint().unwrap();
            drop(db);
            open(&sim, 2).unwrap().migrate_schema().unwrap();
        });
        sim.disk().remove(&cfg().store_path).unwrap();
        let db = open(&sim, 2).unwrap();
        assert_eq!(stored::<2>(&db), [(1, 101, 500), (101, 201, 1999)]);
        let mut check = BackupCheck::new(schema(2));
        for (_, record) in db.read_log(0, usize::MAX).unwrap() {
            check.record(&record).unwrap();
        }
        check.finish().unwrap();
    }

    #[test]
    fn a_log_may_hold_older_rows_from_a_tables_second_version_on() {
        let sim = Sim::with_faults(0x2EB7_0093, FaultConfig::none());
        let mut db = open(&sim, 1).unwrap();
        commit::<1>(&mut db, Put(1, 500));
        assert!(!db.log_may_hold_older_rows());
        for version in [2, 3] {
            db.checkpoint().unwrap();
            drop(db);
            db = open(&sim, version).unwrap();
            assert!(db.log_may_hold_older_rows(), "{version}: it waits");
            db.migrate_schema().unwrap();
            assert!(db.log_may_hold_older_rows(), "{version}");
        }
    }

    /// A follower that is seeded, and a directory that is restored, hold what their source did, and
    /// so can be repaired as it can. Keyed by the ids inside, two copies of a row became one.
    #[test]
    fn a_copy_of_a_store_keeps_every_row_under_its_key() {
        let sim = damaged(&[Put(1, 700), Put(1, 500), Put(2, 1999)], true);
        let mut db = open(&sim, 2).unwrap();
        commit::<2>(&mut db, Put(1, 900));
        let served = stored::<2>(&db);
        assert_eq!(
            served,
            [(1, 1, 900), (500, 1, 500), (700, 1, 700), (1999, 2, 1999)]
        );
        let snap = db.snapshot().unwrap();
        let copy = Sim::with_faults(0x2EB7_0092, FaultConfig::none());
        let mut seeder = Seeder::new(Box::new(copy.disk()), cfg(), schema(2)).unwrap();
        for table in ["Price", SchemaVersion::TABLE] {
            seeder
                .rows(table, &snap.scan_raw(table, false).unwrap())
                .unwrap();
        }
        let at = db.last_applied().unwrap();
        let db = seeder.finish(at, 1, 1, 0).unwrap();
        assert_eq!(stored::<2>(&db), served);
        for cents in [500u64, 700, 900, 1999] {
            let found = db.snapshot().unwrap();
            let found: Vec<Price<2>> = found.scan_by("cents", &cents).unwrap();
            assert_eq!(found.len(), 1, "by {cents} cents");
            assert_eq!(found[0].cents, cents);
        }
    }
}
