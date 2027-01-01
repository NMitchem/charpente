//! Index entries that don't match the rows. An index comes and goes without a new version of its
//! table, and a build that can't decode a row stores it without entries. Neither says anything at
//! the time, so whatever has happened to a data directory, the next start must make every index
//! agree with its table before anything reads it.
use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::marker::PhantomData;
use std::rc::Rc;
use std::{fmt, io};

use charpente_core::db::{Db, DbConfig, Refusal, Schema, Seeder, Tenant, Tx};
use charpente_core::intent::{IntentReply, IntentRow};
use charpente_core::io::{Disk, File, WallTime};
use charpente_core::migration::{MigrationError, SchemaVersion, TableMigration, schema_version_id};
use charpente_core::table::{Codec, Id, IndexDef, Row, RowShape, UNSCOPED, Unscoped, View};
use charpente_sim::{FaultConfig, Sim};
use redb::{ReadableTable, ReadableTableMetadata, StorageBackend, TableDefinition};

thread_local! {
    /// How many keys `Counted`'s indexes have written, and `Flag`'s.
    static KEYS: [Cell<u32>; 3] = const { [Cell::new(0), Cell::new(0), Cell::new(0)] };
    /// Whether a `Counted` fails to decode.
    static UNREADABLE: Cell<bool> = const { Cell::new(false) };
    /// The disk dies while an index writes this key, counted from here.
    static DIES_AT: RefCell<Option<(u32, Rc<Sim>)>> = const { RefCell::new(None) };
}

fn key(index: usize, value: u32, out: &mut Vec<u8>) {
    KEYS.with(|keys| keys[index].set(keys[index].get() + 1));
    DIES_AT.with_borrow_mut(|at| {
        let now = |(left, _): &mut (u32, _)| {
            *left -= 1;
            *left == 0
        };
        if at.as_mut().is_some_and(now) {
            at.take().unwrap().1.crash_disk_after(0);
        }
    });
    value.encode(out);
}

/// The keys written by each index since the last call.
fn keys() -> [u32; 3] {
    KEYS.with(|keys| [0, 1, 2].map(|i| keys[i].take()))
}

/// The three tables that every commit writes the same rows to.
trait Table: 'static {
    type Scope: 'static;
    const NAME: &'static str;
    const VERSIONED: bool = true;
}

struct Widget;

impl Table for Widget {
    type Scope = Unscoped;
    const NAME: &'static str = "Widget";
}

/// A table whose rows belong to a tenant.
struct Room;

impl Table for Room {
    type Scope = Org;
    const NAME: &'static str = "Room";
}

/// A table without a fingerprint, which has no versions.
struct Tag;

impl Table for Tag {
    type Scope = Unscoped;
    const NAME: &'static str = "Tag";
    const VERSIONED: bool = false;
}

struct Org;

const ORG: u64 = 4;

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = ();
    type Error = io::Error;
    fn authorize(_: &Tx<'_>, _: &(), _: Id<Org>) -> io::Result<()> {
        Ok(())
    }
}

/// A row of `T` at version `V`, in a build that has the first `I` of its indexes. What it stores
/// says which version wrote it.
struct Counted<const V: u32, const I: usize, T> {
    id: Id<Self>,
    count: u32,
    of: PhantomData<T>,
}

fn row<const V: u32, const I: usize, T>(id: u64, count: u32) -> Counted<V, I, T> {
    Counted {
        id: Id::from_raw(id),
        count,
        of: PhantomData,
    }
}

impl<const V: u32, const I: usize, T: Table> Counted<V, I, T> {
    const ALL: &'static [IndexDef<Self>] = &[
        IndexDef {
            name: "by_count",
            key: |r, out| key(0, r.count, out),
        },
        IndexDef {
            name: "by_half",
            key: |r, out| key(1, r.count / 2, out),
        },
    ];
}

impl<const V: u32, const I: usize, T: Table> Row for Counted<V, I, T> {
    type Scope = T::Scope;
    const TABLE: &'static str = T::NAME;
    const INDEXES: &'static [IndexDef<Self>] = Self::ALL.split_at(I).0;
    const VERSION: u32 = if T::VERSIONED { V } else { 1 };
    const FINGERPRINT: Option<u64> = if T::VERSIONED {
        Some(0x7000 + V as u64)
    } else {
        None
    };
    fn id(&self) -> Id<Self> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        <Self as Row>::VERSION.encode(out);
        self.count.encode(out);
        self.id.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        let input = &mut &bytes[..];
        let stored = u32::decode(input)?;
        if stored != <Self as Row>::VERSION || UNREADABLE.get() {
            return Err(io::Error::other(format!(
                "a version {stored} row read as version {V}"
            )));
        }
        let count = u32::decode(input)?;
        Ok(row(Id::<Self>::decode(input)?.raw(), count))
    }
}

impl<const V: u32, const I: usize, T: Table> RowShape for Counted<V, I, T> {
    const VERSION: u32 = V;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        self.id.raw()
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        <Self as Row>::decode_row(bytes)
    }
}

impl<const I: usize, T: Table> TableMigration for Counted<2, I, T> {
    type Prev = Counted<1, I, T>;
    fn migrate(prev: Self::Prev) -> Result<Self, MigrationError> {
        Ok(row(prev.id.raw(), prev.count))
    }
}

impl<const I: usize, T: Table> TableMigration for Counted<3, I, T> {
    type Prev = Counted<2, I, T>;
    fn migrate(prev: Self::Prev) -> Result<Self, MigrationError> {
        Ok(row(prev.id.raw(), prev.count))
    }
}

/// Another table. A build with another `F` is refused because of it: its fields have changed and
/// its version hasn't.
struct Flag<const F: u64, const I: usize>(Id<Self>);

impl<const F: u64, const I: usize> Flag<F, I> {
    const ALL: &'static [IndexDef<Self>] = &[IndexDef {
        name: "by_id",
        key: |r, out| key(2, r.0.raw() as u32, out),
    }];
}

impl<const F: u64, const I: usize> Row for Flag<F, I> {
    type Scope = Unscoped;
    const TABLE: &'static str = "Flag";
    const INDEXES: &'static [IndexDef<Self>] = Self::ALL.split_at(I).0;
    const VERSION: u32 = 1;
    const FINGERPRINT: Option<u64> = Some(F);
    fn id(&self) -> Id<Self> {
        self.0
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        Id::decode(&mut &bytes[..]).map(Flag)
    }
}

/// Version `V` of `T` by someone who changed a field and forgot the version. The bytes of any
/// version decode as one, and its index gets another count out of them. It writes back the bytes
/// it read, as two fields that have changed places do: a restore puts every row through its type.
struct Misread<const V: u32, T> {
    id: Id<Self>,
    stored: u32,
    count: u32,
    of: PhantomData<T>,
}

impl<const V: u32, T: Table> Row for Misread<V, T> {
    type Scope = T::Scope;
    const TABLE: &'static str = T::NAME;
    const INDEXES: &'static [IndexDef<Self>] = &[IndexDef {
        name: "by_count",
        key: |r, out| key(0, r.count + 1, out),
    }];
    const VERSION: u32 = V;
    const FINGERPRINT: Option<u64> = Some(0x7F00 + V as u64);
    fn id(&self) -> Id<Self> {
        self.id
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        self.id.encode(out);
        self.stored.encode(out);
        self.count.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        let input = &mut &bytes[..];
        Ok(Misread {
            id: Id::decode(input)?,
            stored: u32::decode(input)?,
            count: u32::decode(input)?,
            of: PhantomData,
        })
    }
}

fn versioned<const V: u32, const I: usize, T: Table>(schema: Schema) -> Schema {
    let mut schema = schema.table::<Counted<V, I, T>>();
    if V >= 2 {
        schema = schema.migration::<Counted<2, I, T>>(T::NAME);
    }
    if V >= 3 {
        schema = schema.migration::<Counted<3, I, T>>(T::NAME);
    }
    schema
}

/// Every index is built two entries at a time.
fn tables<const V: u32, const I: usize>() -> Schema {
    let schema = Schema::new().index_chunk(2);
    versioned::<V, I, Room>(versioned::<V, I, Widget>(schema)).table::<Counted<V, I, Tag>>()
}

/// A build of the app: `V` is the version of its tables and `I` how many indexes each has.
fn app<const V: u32, const I: usize>() -> Schema {
    tables::<V, I>().table::<Flag<1, 1>>()
}

/// A build that is refused, for a reason that has nothing to do with the three tables.
fn drifted<const I: usize>() -> Schema {
    tables::<1, I>().table::<Flag<2, 1>>()
}

/// A build that misreads the rows of the two tables that have versions.
fn misreading<const V: u32>() -> Schema {
    Schema::new()
        .index_chunk(2)
        .table::<Misread<V, Widget>>()
        .table::<Misread<V, Room>>()
        .table::<Counted<V, 1, Tag>>()
        .table::<Flag<1, 1>>()
}

fn cfg() -> DbConfig {
    DbConfig {
        store_path: "t.redb".into(),
        // A migration takes a commit for each row, so a kill can come between two.
        migration_batch_size: 1,
        ..DbConfig::default()
    }
}

fn world(seed: u64) -> Sim {
    Sim::with_faults(seed, FaultConfig::none())
}

fn open(sim: &Sim, build: Schema) -> io::Result<Db> {
    Db::open(Box::new(sim.disk()), cfg(), build)
}

/// Gives a new data directory a row in "Flag", which is what a `drifted` build is refused for, and
/// one in the one table of charpente's own that has an index here. With both, a list that names
/// nothing is never complete.
fn found(sim: &Sim) {
    let mut db = open(sim, app::<1, 0>()).unwrap();
    let intent = IntentRow {
        id: Id::from_raw(0),
        intent: "i-0".into(),
        principal: None,
        route: "POST /widgets".into(),
        fingerprint: [0; 32],
        committed_at: WallTime::from_nanos(1),
        status: 200,
        reply: IntentReply::Credential,
    };
    let mut group = db.begin_group().unwrap();
    let access = group.intent_access();
    group
        .stage(|tx| -> Result<(), io::Error> {
            tx.put(&Flag::<1, 1>(Id::from_raw(0)));
            tx.put_intent(&intent, &access);
            Ok(())
        })
        .unwrap();
    group.commit().unwrap();
    stop(db);
}

fn founded(seed: u64) -> Sim {
    let sim = world(seed);
    found(&sim);
    sim
}

/// Starts version `V` as an app does, and returns it with every index in order.
fn start<const V: u32, const I: usize>(sim: &Sim) -> Db {
    let mut db = open(sim, app::<V, I>()).unwrap();
    db.migrate_schema().unwrap();
    rows::<V, I>(&db);
    db
}

/// (id, count) of every row, after comparing what a lookup finds through each index with them.
#[track_caller]
fn compared<const V: u32, const I: usize, T>(
    all: io::Result<Vec<Counted<V, I, T>>>,
    look_up: impl Fn(&str, u32) -> io::Result<Vec<Counted<V, I, T>>>,
) -> Vec<(u64, u32)> {
    let pairs = |rows: io::Result<Vec<Counted<V, I, T>>>| -> Vec<(u64, u32)> {
        let rows = rows.unwrap();
        rows.iter().map(|r| (r.id.raw(), r.count)).collect()
    };
    let all = pairs(all);
    for (index, of) in [("by_count", 1), ("by_half", 2)].into_iter().take(I) {
        for key in 0..10 {
            let mut there = all.clone();
            there.retain(|(_, count)| count / of == key);
            assert_eq!(pairs(look_up(index, key)), there, "{index} {key}");
        }
    }
    all
}

/// The rows, which are the same in all three tables, through every index of each.
#[track_caller]
fn rows<const V: u32, const I: usize>(db: &Db) -> Vec<(u64, u32)> {
    let snap = db.snapshot().unwrap();
    let widgets = compared::<V, I, Widget>(snap.scan(), |index, key| snap.scan_by(index, &key));
    let tags = compared::<V, I, Tag>(snap.scan(), |index, key| snap.scan_by(index, &key));
    let rooms = compared::<V, I, Room>(snap.scan_scoped(ORG), |index, key| {
        snap.scan_by_scoped(ORG, index, &key)
    });
    assert_eq!((&tags, &rooms), (&widgets, &widgets));
    widgets
}

/// One commit: these rows are written, and `gone` are deleted.
fn commit<const V: u32, const I: usize>(db: &mut Db, puts: &[(u64, u32)], gone: &[u64]) {
    db.transact(|tx| -> Result<(), io::Error> {
        for &(id, count) in puts {
            tx.put(&row::<V, I, Widget>(id, count));
            tx.put(&row::<V, I, Tag>(id, count));
        }
        for &id in gone {
            tx.delete::<Counted<V, I, Widget>>(Id::from_raw(id));
            tx.delete::<Counted<V, I, Tag>>(Id::from_raw(id));
        }
        let mut org = tx.open_scope(Id::<Org>::from_raw(ORG), &())?;
        for &(id, count) in puts {
            org.put(&row::<V, I, Room>(id, count));
        }
        for &id in gone {
            org.delete::<Counted<V, I, Room>>(Id::from_raw(id));
        }
        Ok(())
    })
    .unwrap();
}

/// A clean stop: the next start has nothing to replay.
fn stop(mut db: Db) {
    db.checkpoint().unwrap();
}

/// The power goes: what came after the last checkpoint is only in the log.
fn kill(sim: &Sim, db: Db) {
    sim.restart();
    drop(db);
}

/// Runs a version 1 build that puts these rows, deletes `gone` and stops.
fn run<const I: usize>(sim: &Sim, puts: &[(u64, u32)], gone: &[u64]) {
    let mut db = start::<1, I>(sim);
    commit::<1, I>(&mut db, puts, gone);
    stop(db);
}

fn encoded(row: &impl Row) -> Vec<u8> {
    let mut bytes = Vec::new();
    row.encode_row(&mut bytes);
    bytes
}

/// A new directory with what version 1 had, put there by `build` as a restore does it. If it isn't
/// `recorded`, nothing says which version the rows are, as in data from before that was kept.
fn seeded(seed: u64, build: Schema, recorded: bool) -> (Sim, io::Result<Db>) {
    let sim = world(seed);
    let mut seeder = Seeder::new(Box::new(sim.disk()), cfg(), build).unwrap();
    for (table, scope) in [("Widget", UNSCOPED), ("Tag", UNSCOPED), ("Room", ORG)] {
        let rows = [(1, 5), (2, 6)]
            .map(|(id, count)| (scope, id, encoded(&row::<1, 2, Widget>(id, count))));
        seeder.rows(table, &rows).unwrap();
        if recorded && table != Tag::NAME {
            let version = SchemaVersion {
                id: schema_version_id(table),
                table: table.into(),
                version: 1,
                fingerprint: 0x7001,
                migrating_through: None,
                migrating_to: None,
            };
            let rows = [(UNSCOPED, version.id.raw(), encoded(&version))];
            seeder.rows(SchemaVersion::TABLE, &rows).unwrap();
        }
    }
    let db = seeder.finish(7, 0, 0, 0);
    (sim, db)
}

/// Whether a start has written nothing to the store.
fn wrote_nothing(db: &Db) -> bool {
    let fresh = open(&world(0), app::<1, 0>()).unwrap();
    db.store_write_schedule() == fresh.store_write_schedule()
}

// ----------------------------------------------- a release that keeps no list

struct Raw(Box<dyn File>);

impl fmt::Debug for Raw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Raw")
    }
}

impl StorageBackend for Raw {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.0.read_at(offset, out)
    }
    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }
    fn sync_data(&self) -> io::Result<()> {
        self.0.sync()
    }
    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.0.write_at(offset, data)
    }
}

const META: TableDefinition<&str, u64> = TableDefinition::new("charpente.meta");

/// What the store says of its indexes, replaced with `new` if there is one.
fn list(sim: &Sim, new: Option<&[(String, u64)]>) -> Vec<(String, u64)> {
    let file = Raw(sim.disk().open("t.redb").unwrap());
    let store = redb::Builder::new().create_with_backend(file).unwrap();
    let txn = store.begin_write().unwrap();
    let mut meta = txn.open_table(META).unwrap();
    let mut old: Vec<_> = meta
        .iter()
        .unwrap()
        .map(|entry| entry.map(|(k, v)| (k.value().to_string(), v.value())))
        .collect::<Result<_, _>>()
        .unwrap();
    old.retain(|(key, _)| key.starts_with("indexed"));
    if let Some(new) = new {
        for (key, _) in &old {
            meta.remove(key.as_str()).unwrap();
        }
        for (key, value) in new {
            meta.insert(key.as_str(), value).unwrap();
        }
    }
    drop(meta);
    txn.commit().unwrap();
    old
}

/// Runs a build of the app on charpente 0.8.0. That release knows nothing of the list, so what the
/// list says afterwards is what it said before.
fn on_0_8_0(sim: &Sim, run: impl FnOnce()) {
    let before = list(sim, None);
    run();
    list(sim, Some(&before));
}

// ------------------------------------------------------- an index on its own

#[test]
fn an_index_added_to_a_table_finds_the_rows_that_were_there() {
    let sim = founded(0x2EB7_0034);
    run::<0>(&sim, &[(1, 5), (2, 6)], &[]);
    let mut db = start::<1, 1>(&sim);
    commit::<1, 1>(&mut db, &[(3, 5)], &[]);
    assert_eq!(rows::<1, 1>(&db), [(1, 5), (2, 6), (3, 5)]);
}

/// The build in between keeps the list. So its list must no longer name the index it hasn't got.
#[test]
fn an_index_removed_and_added_back_has_only_the_rows_there_are() {
    let sim = founded(0x2EB7_0035);
    run::<1>(&sim, &[(1, 5), (2, 6)], &[]);
    run::<0>(&sim, &[(2, 7), (3, 8)], &[1]);
    let db = start::<1, 1>(&sim);
    assert_eq!(rows::<1, 1>(&db), [(2, 7), (3, 8)]);
}

/// A rollback to a build on 0.8.0 without the index: rows change, and the list goes on naming it.
#[test]
fn a_release_that_keeps_no_list_leaves_one_that_nobody_believes() {
    let sim = founded(0x2EB7_0036);
    run::<1>(&sim, &[(1, 5), (2, 6)], &[]);
    on_0_8_0(&sim, || run::<0>(&sim, &[(2, 7), (3, 8)], &[1]));
    let named = list(&sim, None);
    assert!(
        named
            .iter()
            .any(|(key, _)| key == "indexed/Widget.by_count"),
        "{named:?}"
    );
    let db = start::<1, 1>(&sim);
    assert_eq!(rows::<1, 1>(&db), [(2, 7), (3, 8)]);
}

/// Only the index that is new reads the table.
#[test]
fn a_new_index_is_built_and_the_others_are_not() {
    let sim = founded(0x2EB7_0037);
    run::<1>(&sim, &[(1, 5), (2, 6), (3, 7)], &[]);
    keys();
    let db = start::<1, 2>(&sim);
    assert_eq!(keys(), [0, 9, 0], "three rows in each of three tables");
    assert_eq!(rows::<1, 2>(&db).len(), 3);
}

/// What replication does: a follower applies the records it hasn't got.
fn ship(from: &Db, to: &mut Db) {
    let next = to.last_applied().map_or(0, |seq| seq + 1);
    to.apply_shipped(&from.read_log(next, 1 << 20).unwrap())
        .unwrap();
}

/// A follower keeps its rows over the deploy and goes on with what the primary ships.
#[test]
fn a_follower_that_resumes_has_the_index_over_its_old_rows() {
    let (primary, follower) = (founded(0x2EB7_0038), world(0x2EB7_0039));
    let mut p = start::<1, 0>(&primary);
    commit::<1, 0>(&mut p, &[(1, 5), (2, 6)], &[]);
    let mut f = open(&follower, app::<1, 0>()).unwrap();
    ship(&p, &mut f);
    stop(p);
    stop(f);

    let mut p = start::<1, 1>(&primary);
    commit::<1, 1>(&mut p, &[(2, 7), (3, 8)], &[1]);
    let mut f = open(&follower, app::<1, 1>()).unwrap();
    assert_eq!(rows::<1, 1>(&f), [(1, 5), (2, 6)]);
    ship(&p, &mut f);
    assert_eq!(rows::<1, 1>(&f), [(2, 7), (3, 8)]);
    f.migrate_schema().unwrap(); // promoted
    assert_eq!(rows::<1, 1>(&f), [(2, 7), (3, 8)]);
}

/// A follower serves reads, and it doesn't migrate: a new version comes to it through the log. This
/// one was behind when the primary deleted every row, so a build that can't decode them deletes
/// them here, and leaves their index entries. The primary's migration then found no row to
/// rewrite. The record of the new version is all that is left to put the index in order.
#[test]
fn a_follower_that_was_behind_gets_an_emptied_table_with_an_empty_index() {
    let (primary, follower) = (founded(0x2EB7_0048), world(0x2EB7_0049));
    let mut p = start::<1, 1>(&primary);
    commit::<1, 1>(&mut p, &[(1, 5), (2, 6)], &[]);
    let mut f = open(&follower, app::<1, 1>()).unwrap();
    ship(&p, &mut f);
    stop(f);
    commit::<1, 1>(&mut p, &[], &[1, 2]);
    stop(p);

    let mut p = start::<2, 1>(&primary);
    let mut f = open(&follower, app::<2, 1>()).unwrap();
    ship(&p, &mut f);
    assert!(rows::<2, 1>(&f).is_empty());
    commit::<2, 1>(&mut p, &[(3, 5)], &[]);
    ship(&p, &mut f);
    assert_eq!(rows::<2, 1>(&f), [(3, 5)]);
}

// ------------------------------------------------- what a refused start leaves
//
// Version 2 can't index a row of version 1, and closing the store keeps the rows it had replayed.
// So the version 1 that the barrier sends you back to finds nothing left to replay.

/// Version 1 holds row 1 with count 5, checkpointed. It commits these and dies, and `refused`
/// doesn't start.
fn refused_after(
    seed: u64,
    (puts, gone): (&[(u64, u32)], &[u64]),
    refused: Schema,
    why: &str,
) -> Sim {
    let sim = founded(seed);
    run::<1>(&sim, &[(1, 5)], &[]);
    let mut db = start::<1, 1>(&sim);
    commit::<1, 1>(&mut db, puts, gone);
    kill(&sim, db);
    let text = open(&sim, refused).unwrap_err().to_string();
    assert!(text.contains(why), "{text}");
    sim
}

const BARRIER: &str = "run the previous binary once";
const DRIFTED: &str = "'s shape changed but its #[table(version";
const NO_STEP: &str = "registers no migration from that version";

#[test]
fn a_row_added_before_a_refused_start_is_found_through_the_index() {
    let sim = refused_after(0x2EB7_0030, (&[(2, 6)], &[]), app::<2, 1>(), BARRIER);
    assert_eq!(rows::<1, 1>(&start::<1, 1>(&sim)), [(1, 5), (2, 6)]);
}

#[test]
fn a_row_changed_before_a_refused_start_is_found_by_its_new_key_only() {
    let sim = refused_after(0x2EB7_0031, (&[(1, 6)], &[]), app::<2, 1>(), BARRIER);
    assert_eq!(rows::<1, 1>(&start::<1, 1>(&sim)), [(1, 6)]);
}

#[test]
fn a_row_deleted_before_a_refused_start_is_gone_from_the_index() {
    let sim = refused_after(0x2EB7_0032, (&[], &[1]), app::<2, 1>(), BARRIER);
    assert!(rows::<1, 1>(&start::<1, 1>(&sim)).is_empty());
}

/// Version 2 is started again instead, and its migration finds no row left to rewrite.
#[test]
fn a_table_emptied_before_a_refused_start_is_migrated_with_an_empty_index() {
    let sim = refused_after(0x2EB7_0033, (&[], &[1]), app::<2, 1>(), BARRIER);
    assert!(rows::<2, 1>(&start::<2, 1>(&sim)).is_empty());
}

/// The refused build has no index on the table it replays, and is refused because of another.
#[test]
fn a_refused_build_without_the_index_leaves_it_to_be_built() {
    let sim = refused_after(0x2EB7_003A, (&[(2, 6)], &[1]), drifted::<0>(), "\"Flag\"");
    assert_eq!(rows::<1, 1>(&start::<1, 1>(&sim)), [(2, 6)]);
}

/// It has the same indexes and can read every row, so they are in order, and nobody has to pay.
#[test]
fn a_refusal_that_is_not_about_the_table_costs_no_build() {
    let sim = refused_after(0x2EB7_003B, (&[(2, 6)], &[1]), drifted::<1>(), "\"Flag\"");
    let db = open(&sim, app::<1, 1>()).unwrap();
    assert!(wrote_nothing(&db));
    assert_eq!(rows::<1, 1>(&db), [(2, 6)]);
}

/// Version 2 migrated the tables and died before a checkpoint, so the log still holds the end of
/// the migration. A build of version 2 with another shape replays it, and is refused. The one that
/// wrote the rows goes on, and must not be told that an index of misread rows is right.
#[test]
fn a_build_refused_for_its_shape_vouches_for_no_index() {
    let sim = founded(0x2EB7_0050);
    run::<1>(&sim, &[(1, 5), (2, 6)], &[]);
    let db = start::<2, 1>(&sim);
    kill(&sim, db);
    let text = open(&sim, misreading::<2>()).unwrap_err().to_string();
    assert!(text.contains(DRIFTED), "{text}");
    assert_eq!(rows::<2, 1>(&start::<2, 1>(&sim)), [(1, 5), (2, 6)]);
}

/// A restore puts an archive's rows in through the types of the build that runs it, and that can
/// be a newer version, which is let in to migrate them, or one that is refused for its shape. The
/// version that wrote the rows is started on the directory after it.
#[test]
fn a_restore_by_a_build_that_misreads_the_rows_vouches_for_no_index() {
    for (build, recorded, let_in) in [
        (misreading::<1>(), true, false),
        (misreading::<2>(), true, true),
        (misreading::<2>(), false, true),
    ] {
        let (sim, db) = seeded(0x2EB7_0051, build, recorded);
        assert_eq!(db.is_ok(), let_in);
        drop(db);
        assert_eq!(rows::<1, 1>(&start::<1, 1>(&sim)), [(1, 5), (2, 6)]);
    }
}

/// The store file is gone and the log holds both migrations. The rows that the first one leaves
/// are older than this build, so only the end of the last one can index them.
#[test]
fn a_log_that_holds_two_migrations_is_replayed() {
    let sim = founded(0x2EB7_003C);
    run::<1>(&sim, &[(1, 5), (2, 6)], &[]);
    let mut db = start::<2, 1>(&sim);
    commit::<2, 1>(&mut db, &[(2, 7), (3, 8)], &[1]);
    stop(db);
    stop(start::<3, 1>(&sim));
    sim.disk().remove("t.redb").unwrap();
    assert_eq!(rows::<3, 1>(&start::<3, 1>(&sim)), [(2, 7), (3, 8)]);
}

// --------------------------------------------------------- what it may cost

/// However a data directory came about, only its first start with a new index builds one.
#[test]
fn a_second_start_builds_nothing() {
    let new = founded(0x2EB7_0040);
    run::<2>(&new, &[(1, 5), (2, 6)], &[]);

    let given_an_index = founded(0x2EB7_0041);
    run::<0>(&given_an_index, &[(1, 5), (2, 6)], &[]);
    let db = start::<1, 2>(&given_an_index);
    assert!(!wrote_nothing(&db));
    drop(db); // what it built is durable already

    let after_0_8_0 = founded(0x2EB7_0042);
    on_0_8_0(&after_0_8_0, || {
        run::<2>(&after_0_8_0, &[(1, 5), (2, 6)], &[])
    });
    let db = start::<1, 2>(&after_0_8_0);
    assert!(!wrote_nothing(&db));
    drop(db);

    let (seeded, db) = seeded(0x2EB7_0043, app::<1, 2>(), true);
    assert!(
        wrote_nothing(&db.unwrap()),
        "it was seeded with the indexes"
    );

    for sim in [new, given_an_index, after_0_8_0, seeded] {
        let db = open(&sim, app::<1, 2>()).unwrap();
        assert!(wrote_nothing(&db));
        assert_eq!(rows::<1, 2>(&db), [(1, 5), (2, 6)]);
    }

    let migrated = founded(0x2EB7_0044);
    run::<2>(&migrated, &[(1, 5), (2, 6)], &[]);
    stop(start::<2, 2>(&migrated));
    let db = open(&migrated, app::<2, 2>()).unwrap();
    assert!(wrote_nothing(&db));
    assert_eq!(rows::<2, 2>(&db), [(1, 5), (2, 6)]);
}

/// It is an error with the table's name, and the start after it goes on with that table. The one
/// that was done stays done.
#[test]
fn a_build_that_fails_is_done_by_the_next_start() {
    let sim = world(0x2EB7_0045);
    let mut db = open(&sim, tables::<1, 0>().table::<Flag<1, 0>>()).unwrap();
    db.transact(|tx| -> Result<(), ()> {
        tx.put(&Flag::<1, 0>(Id::from_raw(0)));
        Ok(())
    })
    .unwrap();
    commit::<1, 0>(&mut db, &[(1, 5), (2, 6)], &[]);
    stop(db);
    keys();
    for _ in 0..2 {
        UNREADABLE.set(true);
        let err = open(&sim, app::<1, 1>()).unwrap_err();
        UNREADABLE.set(false);
        assert!(Refusal::of(&err).is_some(), "no restart clears it: {err}");
        let text = err.to_string();
        for needle in ["\"Room\"", "\"by_count\"", "a version 1 row", "GUIDE §12"] {
            assert!(text.contains(needle), "no {needle:?} in: {text}");
        }
    }
    let db = open(&sim, app::<1, 1>()).unwrap();
    assert_eq!(keys(), [6, 0, 1], "\"Flag\" was built once");
    assert_eq!(rows::<1, 1>(&db), [(1, 5), (2, 6)]);
}

/// Each index is a transaction of its own. So a start that is killed has finished some, and the
/// next one builds the others and no more, however large the tables are.
#[test]
fn an_index_that_a_killed_start_has_built_is_not_built_again() {
    let mut seen = BTreeSet::new();
    for ops in 0.. {
        let sim = founded(0x2EB7_0046);
        run::<0>(&sim, &[(1, 5), (2, 6)], &[]);
        sim.crash_disk_after(ops);
        let finished = open(&sim, app::<1, 2>()).is_ok();
        sim.restart();
        let mut listed = list(&sim, None);
        listed.retain(|(key, _)| key.ends_with(".by_count") || key.ends_with(".by_half"));
        let built = listed.len() as u32;
        keys();
        assert_eq!(rows::<1, 2>(&start::<1, 2>(&sim)), [(1, 5), (2, 6)]);
        let keys: u32 = keys().iter().sum();
        assert_eq!(keys, 2 * (6 - built), "killed at disk operation {ops}");
        seen.insert(built);
        if finished {
            break;
        }
    }
    assert!(seen.iter().copied().eq(0..=6), "{seen:?}");
}

const FIVE: [(u64, u32); 5] = [(1, 5), (2, 3), (3, 8), (4, 1), (5, 6)];

/// The power goes while an index writes any of its keys, so also when some of its chunks are in and
/// others aren't. What it had written is gone, and the index isn't on the list.
#[test]
fn a_start_that_is_killed_between_two_chunks_leaves_nothing_of_the_index() {
    let indexes = 2 * 3; // of three tables
    for nth in 1..=5 * indexes {
        let sim = Rc::new(founded(0x2EB7_004A));
        run::<0>(&sim, &FIVE, &[]);
        DIES_AT.set(Some((nth, sim.clone())));
        assert!(open(&sim, app::<1, 2>()).is_err(), "at key {nth}");
        assert!(DIES_AT.take().is_none(), "there was no key {nth}");
        sim.restart();
        let mut listed = list(&sim, None);
        listed.retain(|(key, _)| key.ends_with(".by_count") || key.ends_with(".by_half"));
        let built = (nth - 1) / 5;
        assert_eq!(listed.len() as u32, built, "at key {nth}: {listed:?}");
        keys();
        assert_eq!(rows::<1, 2>(&start::<1, 2>(&sim)), FIVE, "at key {nth}");
        assert_eq!(keys().iter().sum::<u32>(), 5 * (indexes - built));
    }
}

/// What a build would leave that committed its chunks one by one: the first entries of the index,
/// and no word of it on the list. They aren't believed, and the build doesn't go on from them.
#[test]
fn an_index_with_only_some_of_its_entries_is_built_from_the_start() {
    let sim = founded(0x2EB7_004B);
    run::<1>(&sim, &FIVE, &[]);
    let mut listed = list(&sim, None);
    listed.retain(|(key, _)| !key.ends_with(".by_count"));
    list(&sim, Some(&listed));
    let file = Raw(sim.disk().open("t.redb").unwrap());
    let store = redb::Builder::new().create_with_backend(file).unwrap();
    let txn = store.begin_write().unwrap();
    for table in [Widget::NAME, Room::NAME, Tag::NAME] {
        let name = format!("{table}.by_count");
        let index = TableDefinition::<&[u8], ()>::new(&name);
        let mut index = txn.open_table(index).unwrap();
        while index.len().unwrap() > 2 {
            index.pop_last().unwrap();
        }
    }
    txn.commit().unwrap();
    drop(store);
    keys();
    assert_eq!(rows::<1, 1>(&start::<1, 1>(&sim)), FIVE);
    assert_eq!(keys(), [15, 0, 0], "five rows in each of three tables");
}

/// Killed at every one of its disk operations: while it replays, between that and the first build,
/// in a build, and in the middle of a migration. What was not yet synced survives, tears or goes.
#[test]
fn a_start_that_is_killed_anywhere_leaves_no_index_that_is_wrong() {
    fn attempt<const V: u32, const I: usize>(sim: &Sim) {
        let _ = open(sim, app::<V, I>()).and_then(|mut db| db.migrate_schema());
    }
    fn before<const I: usize>(sim: &Sim, killed: bool) {
        run::<I>(sim, &[(1, 5), (2, 6)], &[]);
        let mut db = start::<1, I>(sim);
        commit::<1, I>(&mut db, &[(2, 7), (3, 8)], &[1]);
        if killed {
            kill(sim, db);
        } else {
            stop(db);
        }
    }
    /// The way every directory comes to this release. 0.8.0 knows nothing of a list, so there is
    /// one only if this release has run here before.
    fn from_0_8_0(sim: &Sim, stale_list: bool) {
        run::<1>(sim, &[(1, 5), (2, 6)], &[]);
        on_0_8_0(sim, || {
            let mut db = start::<1, 0>(sim);
            commit::<1, 0>(&mut db, &[(2, 7)], &[1]);
            db.checkpoint().unwrap();
            commit::<1, 0>(&mut db, &[(3, 8)], &[]);
            kill(sim, db);
        });
        if !stale_list {
            list(sim, Some(&[]));
        }
    }
    type Step = fn(&Sim);
    let cases: [(&str, Step, Step, Step); 6] = [
        (
            "the first start after 0.8.0",
            |sim| from_0_8_0(sim, false),
            attempt::<1, 2>,
            |sim| assert_eq!(rows::<1, 2>(&start::<1, 2>(sim)), [(2, 7), (3, 8)]),
        ),
        (
            "the first start after 0.8.0, which left an old list",
            |sim| from_0_8_0(sim, true),
            attempt::<1, 2>,
            |sim| assert_eq!(rows::<1, 2>(&start::<1, 2>(sim)), [(2, 7), (3, 8)]),
        ),
        (
            "two new indexes, with records to replay",
            |sim| before::<0>(sim, true),
            attempt::<1, 2>,
            |sim| assert_eq!(rows::<1, 2>(&start::<1, 2>(sim)), [(2, 7), (3, 8)]),
        ),
        (
            "a migration, and an index that is new",
            |sim| before::<1>(sim, false),
            attempt::<2, 2>,
            |sim| assert_eq!(rows::<2, 2>(&start::<2, 2>(sim)), [(2, 7), (3, 8)]),
        ),
        (
            "a version that is refused",
            |sim| before::<1>(sim, true),
            attempt::<2, 1>,
            |sim| assert_eq!(rows::<1, 1>(&start::<1, 1>(sim)), [(2, 7), (3, 8)]),
        ),
        (
            "the version that the refusal sends back to",
            |sim| {
                before::<1>(sim, true);
                attempt::<2, 1>(sim);
            },
            attempt::<1, 1>,
            |sim| assert_eq!(rows::<1, 1>(&start::<1, 1>(sim)), [(2, 7), (3, 8)]),
        ),
    ];
    let faults = FaultConfig {
        crash_apply: 0.4,
        crash_torn: 0.2,
        ..FaultConfig::none()
    };
    for (case, before, killed, after) in cases {
        let mut ops = 0;
        loop {
            println!("{case}, killed at disk operation {ops}");
            let sim = Sim::with_faults(0x2EB7_0800 + ops, faults.clone());
            found(&sim);
            before(&sim);
            sim.crash_disk_after(ops);
            killed(&sim);
            let died = sim.disk_crashed();
            sim.restart();
            after(&sim);
            if !died {
                break;
            }
            ops += 1;
        }
        assert!(ops > 20, "{case}: only {ops} disk operations");
    }
}

/// A later release may write another value beside an index, for whatever it then has to say. Here
/// that index is built, and a build without it takes it off the list like any other.
#[test]
fn a_list_entry_with_another_value_counts_as_none() {
    for goes_away in [false, true] {
        let sim = founded(0x2EB7_0047);
        run::<1>(&sim, &[(1, 5), (2, 6)], &[]);
        let mut listed = list(&sim, None);
        for (key, value) in &mut listed {
            if key.ends_with(".by_count") {
                *value = 2;
            }
        }
        list(&sim, Some(&listed));
        if goes_away {
            run::<0>(&sim, &[(2, 7), (3, 8)], &[1]);
            let listed = list(&sim, None);
            assert!(!listed.iter().any(|(key, _)| key.ends_with(".by_count")));
        }
        keys();
        rows::<1, 1>(&start::<1, 1>(&sim));
        assert_eq!(keys(), [6, 0, 0], "two rows in each of three tables");
    }
}

// ------------------------------------------------------- one run after another

const OLDER: &str = "the binary is older than the data";

/// What a start may be refused for, by what it says.
const REFUSALS: [&str; 6] = [
    BARRIER,
    OLDER,
    "\"Flag\"'s shape changed",
    DRIFTED,
    NO_STEP,
    "the Schema does not include it",
];

thread_local! {
    static REFUSED: RefCell<BTreeSet<&'static str>> = const { RefCell::new(BTreeSet::new()) };
}

/// Opens a build, unless it is refused for one of the `REFUSALS`.
fn opened(sim: &Sim, build: Schema) -> Result<Db, &'static str> {
    open(sim, build).map_err(|e| {
        let text = e.to_string();
        let why = REFUSALS.iter().find(|why| text.contains(**why));
        let why = *why.unwrap_or_else(|| panic!("{text}"));
        REFUSED.with_borrow_mut(|met| met.insert(why));
        why
    })
}

/// Starts a build as an app does, unless it is refused.
fn accepted(sim: &Sim, build: Schema) -> Result<Db, &'static str> {
    let mut db = opened(sim, build)?;
    db.migrate_schema().unwrap();
    Ok(db)
}

type End = fn(&Sim, Db);
const STOP: End = |_, db| stop(db);
const KILL: End = kill;

/// Run `n` of a history, if it is accepted: rows are added, changed and deleted on both sides of a
/// checkpoint.
fn live<const V: u32, const I: usize>(sim: &Sim, n: u64, end: End) {
    let Ok(mut db) = accepted(sim, app::<V, I>()) else {
        return;
    };
    rows::<V, I>(&db);
    let at = |i: u64| (n + i) % 4;
    commit::<V, I>(&mut db, &[(at(0), n as u32), (at(1), 6)], &[]);
    db.checkpoint().unwrap();
    commit::<V, I>(&mut db, &[(at(3), 7 + n as u32)], &[at(1)]);
    rows::<V, I>(&db);
    end(sim, db);
}

/// Every row is deleted.
fn empty<const I: usize>(sim: &Sim, end: End) {
    if let Ok(mut db) = accepted(sim, app::<1, I>()) {
        commit::<1, I>(&mut db, &[], &[0, 1, 2, 3]);
        end(sim, db);
    }
}

/// Starts, and stops with nothing committed.
fn idle<const V: u32, const I: usize>(sim: &Sim) {
    if let Ok(db) = accepted(sim, app::<V, I>()) {
        stop(db);
    }
}

/// Rows of version 1, which version 2 migrates before it dies. The end of the migration is in the
/// log and in no checkpoint.
fn migrated(sim: &Sim, n: u64) {
    live::<1, 1>(sim, n, STOP);
    if let Ok(db) = accepted(sim, app::<2, 1>()) {
        kill(sim, db);
    }
}

/// A build that misreads the rows. If it isn't refused, it stops before it migrates any.
fn misread<const V: u32>(sim: &Sim) {
    if let Ok(db) = opened(sim, misreading::<V>()) {
        stop(db);
    }
}

/// A build without the three tables.
fn without_the_tables(sim: &Sim, n: u64) {
    if let Ok(mut db) = accepted(sim, Schema::new().table::<Flag<1, 1>>()) {
        db.transact(|tx| -> Result<(), ()> {
            tx.put(&Flag::<1, 1>(Id::from_raw(n + 1)));
            Ok(())
        })
        .unwrap();
        stop(db);
    }
}

type Run = (&'static str, fn(&Sim, u64));

/// One kind of run each. The first `USUAL` are the ones that `no_three_…` puts together.
const RUNS: [Run; 31] = [
    ("1 without an index", |s, n| live::<1, 0>(s, n, STOP)),
    ("1 with one", |s, n| live::<1, 1>(s, n, STOP)),
    ("1 with one, killed", |s, n| live::<1, 1>(s, n, KILL)),
    ("1 with two", |s, n| live::<1, 2>(s, n, STOP)),
    ("0.8.0 without an index", |s, n| {
        on_0_8_0(s, || live::<1, 0>(s, n, STOP))
    }),
    ("0.8.0 without an index, killed", |s, n| {
        on_0_8_0(s, || live::<1, 0>(s, n, KILL))
    }),
    ("0.8.0 with one", |s, n| {
        on_0_8_0(s, || live::<1, 1>(s, n, STOP))
    }),
    ("2 with one", |s, n| live::<2, 1>(s, n, STOP)),
    ("drifted, without an index", |s, _| {
        assert!(accepted(s, drifted::<0>()).is_err())
    }),
    ("emptied, killed", |s, _| empty::<1>(s, KILL)),
    ("1 without an index, killed", |s, n| {
        live::<1, 0>(s, n, KILL)
    }),
    ("1 with two, killed", |s, n| live::<1, 2>(s, n, KILL)),
    ("2 without an index", |s, n| live::<2, 0>(s, n, STOP)),
    ("2 without an index, killed", |s, n| {
        live::<2, 0>(s, n, KILL)
    }),
    ("2 with one, killed", |s, n| live::<2, 1>(s, n, KILL)),
    ("2 with two", |s, n| live::<2, 2>(s, n, STOP)),
    ("2 with two, killed", |s, n| live::<2, 2>(s, n, KILL)),
    ("0.8.0 with one, killed", |s, n| {
        on_0_8_0(s, || live::<1, 1>(s, n, KILL))
    }),
    ("0.8.0 with two", |s, n| {
        on_0_8_0(s, || live::<1, 2>(s, n, STOP))
    }),
    ("0.8.0 with two, killed", |s, n| {
        on_0_8_0(s, || live::<1, 2>(s, n, KILL))
    }),
    ("0.8.0 at 2 with one", |s, n| {
        on_0_8_0(s, || live::<2, 1>(s, n, STOP))
    }),
    ("drifted, with one", |s, _| {
        assert!(accepted(s, drifted::<1>()).is_err())
    }),
    ("drifted, with two", |s, _| {
        assert!(accepted(s, drifted::<2>()).is_err())
    }),
    ("emptied", |s, _| empty::<1>(s, STOP)),
    ("the store file is lost", |s, _| {
        let _ = s.disk().remove("t.redb"); // unless the run before lost it
    }),
    ("without the tables", without_the_tables),
    ("0.8.0 with one, which writes nothing", |s, _| {
        on_0_8_0(s, || idle::<1, 1>(s))
    }),
    ("3 with one", |s, n| live::<3, 1>(s, n, STOP)),
    ("1, then 2, killed when it has migrated", migrated),
    ("1 of another shape", |s, _| misread::<1>(s)),
    ("2 of another shape", |s, _| misread::<2>(s)),
];
const USUAL: usize = 10;
const VERSION_3: usize = 27;

/// These runs on a new directory, and then a build with both indexes: of version 1, if that isn't
/// refused, or of version 2 or 3. A version is refused once at most, unless the data is newer.
fn ends_well(history: &[usize]) {
    fn at_last<const V: u32>(sim: &Sim) -> bool {
        let again = |_| accepted(sim, app::<V, 2>());
        match accepted(sim, app::<V, 2>()).or_else(again) {
            Ok(db) => {
                rows::<V, 2>(&db);
                true
            }
            Err(why) => {
                assert_eq!(why, OLDER, "refused a second time");
                false
            }
        }
    }
    for migrates in [false, true] {
        let names: Vec<_> = history.iter().map(|&kind| RUNS[kind].0).collect();
        println!("{names:?}, then a build that migrates: {migrates}");
        let sim = founded(0x2EB7_1000);
        for (n, &kind) in history.iter().enumerate() {
            RUNS[kind].1(&sim, n as u64);
        }
        let started = (!migrates && at_last::<1>(&sim)) || at_last::<2>(&sim) || at_last::<3>(&sim);
        assert!(started, "every version is refused");
    }
}

/// Every pair of the 31 kinds. Each start compares every index with its table.
#[test]
fn no_two_runs_leave_an_index_that_is_wrong() {
    for first in 0..RUNS.len() {
        for second in 0..RUNS.len() {
            ends_well(&[first, second]);
        }
    }
    let met = REFUSED.with_borrow(|met| met.len());
    assert_eq!(met, REFUSALS.len(), "a refusal that no run met");
}

/// It takes three for a list that 0.8.0 left behind to be believed again: one that writes it, one
/// that doesn't keep it, and one that vouches for it. Version 3 is only ever the one in the middle,
/// because it refuses most of the others afterwards.
#[test]
fn no_three_of_the_usual_runs_leave_an_index_that_is_wrong() {
    for first in 0..USUAL {
        for middle in (0..USUAL).chain([VERSION_3]) {
            for last in 0..USUAL {
                ends_well(&[first, middle, last]);
            }
        }
    }
}
