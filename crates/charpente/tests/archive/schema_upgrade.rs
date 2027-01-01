//! A backup outlives the binary that wrote it: a deploy changes a table's shape while the bucket's
//! snapshot still holds the old one, and `restore` has to read both.

use super::*;
use charpente_core::migration::{MigrationError, SchemaVersion, TableMigration};
use charpente_core::table::{RowShape, UNSCOPED, Unscoped, View};
use std::marker::PhantomData;

/// A row that begins with its shape's version, so that bytes of one version never pass for
/// another, and ends with its id.
struct Item<const V: u32, S> {
    id: u64,
    count: u32,
    /// How the row came to be: the version that wrote it, then each one that migrated it.
    past: String,
    of: PhantomData<S>,
}

trait Tenancy: 'static {
    type Scope: 'static;
    const TABLE: &'static str;
}

impl Tenancy for Unscoped {
    type Scope = Unscoped;
    const TABLE: &'static str = "Item";
}

impl Tenancy for ConvOrg {
    type Scope = ConvOrg;
    const TABLE: &'static str = "OrgItem";
}

/// `Item`, in a version of the app that has given the table tenants.
struct NowScoped;

impl Tenancy for NowScoped {
    type Scope = ConvOrg;
    const TABLE: &'static str = "Item";
}

impl<const V: u32, S: Tenancy> Row for Item<V, S> {
    type Scope = S::Scope;
    const TABLE: &'static str = S::TABLE;
    const INDEXES: &'static [IndexDef<Self>] = &[IndexDef {
        name: "count",
        key: |r, out| r.count.encode(out),
    }];
    const VERSION: u32 = V;
    const FINGERPRINT: Option<u64> = Some(0xF000 + V as u64);
    fn id(&self) -> Id<Self> {
        Id::from_raw(self.id)
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        V.encode(out);
        self.count.encode(out);
        self.past.encode(out);
        self.id.encode(out);
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        let input = &mut &bytes[..];
        let stored = u32::decode(input)?;
        if stored != V {
            return Err(io::Error::other(format!(
                "a version {stored} row read as version {V}"
            )));
        }
        Ok(Item {
            count: u32::decode(input)?,
            past: String::decode(input)?,
            id: u64::decode(input)?,
            of: PhantomData,
        })
    }
}

thread_local! {
    /// Whether a replay files an undecoded row under its first 8 bytes, as charpente did before
    /// 0.9.0: here, version 1 and the count.
    static BEFORE_0_9: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

impl<const V: u32, S: Tenancy> RowShape for Item<V, S> {
    const VERSION: u32 = V;
    fn fingerprint(_: &str) -> Option<u64> {
        <Self as Row>::FINGERPRINT
    }

    fn row_id(&self) -> u64 {
        if BEFORE_0_9.get() {
            1 | u64::from(self.count) << 32
        } else {
            self.id
        }
    }
    fn encode_row(&self, out: &mut Vec<u8>) {
        Row::encode_row(self, out)
    }
    fn decode_row(bytes: &[u8]) -> io::Result<Self> {
        <Self as Row>::decode_row(bytes)
    }
}

fn migrated<const FROM: u32, const TO: u32, S>(prev: Item<FROM, S>) -> Item<TO, S> {
    Item {
        id: prev.id,
        count: prev.count,
        past: format!("{}>{TO}", prev.past),
        of: PhantomData,
    }
}

impl<S: Tenancy> TableMigration for Item<2, S> {
    type Prev = Item<1, S>;
    fn migrate(prev: Item<1, S>) -> Result<Self, MigrationError> {
        Ok(migrated(prev))
    }
}

impl<S: Tenancy> TableMigration for Item<3, S> {
    type Prev = Item<2, S>;
    fn migrate(prev: Item<2, S>) -> Result<Self, MigrationError> {
        Ok(migrated(prev))
    }
}

fn with_table<const V: u32, S: Tenancy>(schema: Schema) -> Schema {
    let mut schema = schema.table::<Item<V, S>>();
    if V >= 2 {
        schema = schema.migration::<Item<2, S>>(S::TABLE);
    }
    if V >= 3 {
        schema = schema.migration::<Item<3, S>>(S::TABLE);
    }
    schema
}

fn schema(version: u32) -> Schema {
    fn at<const V: u32>() -> Schema {
        with_table::<V, ConvOrg>(with_table::<V, Unscoped>(Schema::new()))
    }
    match version {
        1 => at::<1>(),
        2 => at::<2>(),
        3 => at::<3>(),
        _ => unreachable!("no such binary"),
    }
}

/// Every row by tenant and id: its count, and the version that wrote it.
type Model = BTreeMap<(u64, u64), (u32, u32)>;

fn open(sim: &Sim, version: u32) -> Db {
    let mut cfg = restore_cfg();
    // A migration takes several commits, so a backup can end between two of them.
    cfg.migration_batch_size = 2;
    Db::open(Box::new(sim.disk()), cfg, schema(version)).unwrap()
}

fn row<const V: u32, S>(id: u64, count: u32) -> Item<V, S> {
    Item {
        id,
        count,
        past: V.to_string(),
        of: PhantomData,
    }
}

/// One commit of the app's version `V`: a write in each table, and now and then a delete.
fn commit<const V: u32>(db: &mut Db, model: &mut Model, n: u32) {
    let (id, gone) = (u64::from(n % 4), u64::from((n + 3) % 4));
    let tenant = CONV_TENANTS[(n / 3 % 2) as usize];
    let delete = n % 5 == 4;
    db.transact(|tx| -> Result<(), std::convert::Infallible> {
        tx.put(&row::<V, Unscoped>(id, n));
        if delete {
            tx.delete(Id::<Item<V, Unscoped>>::from_raw(gone));
        }
        let mut org = tx.open_scope(Id::<ConvOrg>::from_raw(tenant), "operator")?;
        org.put(&row::<V, ConvOrg>(id, n));
        if delete {
            org.delete(Id::<Item<V, ConvOrg>>::from_raw(gone));
        }
        Ok(())
    })
    .unwrap();
    for scope in [UNSCOPED, tenant] {
        model.insert((scope, id), (n, V));
        if delete {
            model.remove(&(scope, gone));
        }
    }
}

/// Every row of `db`, read back as version `V`, and found through its index too.
fn rows<const V: u32>(db: &Db) -> BTreeMap<(u64, u64), (u32, String)> {
    let snap = db.snapshot().unwrap();
    let mut out = BTreeMap::new();
    for (scope, _, bytes) in snap.scan_raw_from("Item", false, None, 1_000).unwrap() {
        let row = <Item<V, Unscoped> as Row>::decode_row(&bytes).unwrap();
        out.insert((scope, row.id), (row.count, row.past));
    }
    for (scope, _, bytes) in snap.scan_raw_from("OrgItem", true, None, 1_000).unwrap() {
        let row = <Item<V, ConvOrg> as Row>::decode_row(&bytes).unwrap();
        out.insert((scope, row.id), (row.count, row.past));
    }
    let mut found = BTreeMap::new();
    for count in 0..10u32 {
        for row in snap.scan_by::<Item<V, Unscoped>>("count", &count).unwrap() {
            found.insert((UNSCOPED, row.id), (row.count, row.past));
        }
        for tenant in CONV_TENANTS {
            for row in snap
                .scan_by_scoped::<Item<V, ConvOrg>>(tenant, "count", &count)
                .unwrap()
            {
                found.insert((tenant, row.id), (row.count, row.past));
            }
        }
    }
    assert_eq!(found, out, "the index and the table disagree");
    out
}

fn restore_as(
    bucket: &Bucket,
    dst: &Sim,
    schema: Schema,
    force: bool,
) -> io::Result<RestoreReport> {
    let opts = RestoreOpts {
        prefix: PREFIX.to_string(),
        force,
    };
    let disk = Box::new(dst.disk());
    restore(
        &bucket.revive(),
        disk,
        restore_cfg(),
        schema,
        opts,
        &mut |_| {},
    )
}

/// Starts version `then` on a directory, and compares what it holds with `model`.
fn assert_holds(dst: &Sim, then: u32, model: &Model, case: &str) {
    let mut db = open(dst, then);
    db.migrate_schema().unwrap();
    let got = match then {
        1 => rows::<1>(&db),
        2 => rows::<2>(&db),
        _ => rows::<3>(&db),
    };
    let want: BTreeMap<_, _> = model
        .iter()
        .map(|(&at, &(count, wrote))| {
            let later = (wrote + 1..=then).map(|v| format!(">{v}"));
            (at, (count, wrote.to_string() + &later.collect::<String>()))
        })
        .collect();
    assert_eq!(got, want, "{case}");
}

/// Restores with version `by` of the app, and starts version `then` on the result.
fn assert_restores(bucket: &Bucket, by: u32, then: u32, seq: u64, model: &Model) {
    let case = format!("restored through {seq} by version {by}, started by version {then}");
    let dst = fresh_sim();
    let report =
        restore_as(bucket, &dst, schema(by), false).unwrap_or_else(|e| panic!("{case}: {e}"));
    assert_eq!(report.applied_seq, seq, "{case}");
    assert_holds(&dst, then, model, &case);
}

/// `restore --force` into `dst` is refused, says every one of `needles`, and leaves the directory
/// as it was.
#[track_caller]
fn assert_refused(bucket: &Bucket, schema: Schema, dst: &Sim, needles: &[&str]) {
    let before = files(dst);
    let text = restore_as(bucket, dst, schema, true)
        .unwrap_err()
        .to_string();
    for needle in needles
        .iter()
        .chain(&["Nothing in the destination has been touched"])
    {
        assert!(text.contains(needle), "no {needle:?} in: {text}");
    }
    assert!(files(dst) == before, "the directory changed: {text}");
}

/// The deploy as it happens: the archive goes on with the generation it finds, so the bucket holds
/// a snapshot at version 1 and a chain that migrates it.
#[test]
fn a_backup_survives_a_deploy_that_changes_a_table() {
    let sim = fresh_sim();
    let bucket = Bucket::default();
    let mut model = Model::new();
    let mut db = open(&sim, 1);
    for n in 0..4 {
        commit::<1>(&mut db, &mut model, n);
    }
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    commit::<1>(&mut db, &mut model, 4);
    settle(&mut arc, &db, &bucket);
    db.checkpoint().unwrap();
    drop((arc, db));

    let mut db = open(&sim, 2);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    db.migrate_schema().unwrap();
    for n in 5..8 {
        commit::<2>(&mut db, &mut model, n);
    }
    settle(&mut arc, &db, &bucket);
    let m = manifest(&bucket).unwrap();
    assert_eq!(
        (m.generation, m.applied_seq),
        (0, 3),
        "a snapshot from version 1"
    );
    assert_restores(&bucket, 2, 2, db.last_applied().unwrap(), &model);
}

/// A charpente before 0.9.0 misplaced the rows that it replayed undecoded, and then archived its
/// migration of them. This one can't replay that, and says so while the destination is still whole.
/// The rows are in the chain, or in the snapshot too.
#[test]
fn a_backup_of_a_migration_over_misplaced_rows_is_refused_before_the_destination_is_lost() {
    for before in [0, 2] {
        let (sim, bucket, mut model) = (fresh_sim(), Bucket::default(), Model::new());
        let mut db = open(&sim, 1);
        for n in 0..before {
            commit::<1>(&mut db, &mut model, n);
        }
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        for n in before..3 {
            commit::<1>(&mut db, &mut model, n);
        }
        settle(&mut arc, &db, &bucket);
        sim.restart(); // before any checkpoint, so the start replays all of it
        drop((arc, db));

        BEFORE_0_9.set(true);
        let refused = Db::open(Box::new(sim.disk()), restore_cfg(), schema(2)).unwrap_err();
        assert!(refused.to_string().contains("unrecovered writes"));
        let mut db = open(&sim, 2);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        db.migrate_schema().unwrap();
        settle(&mut arc, &db, &bucket);
        drop((arc, db));
        BEFORE_0_9.set(false);

        let in_use = fresh_sim();
        let mut db = open(&in_use, 2);
        commit::<2>(&mut db, &mut Model::new(), 7);
        db.checkpoint().unwrap();
        drop(db);
        for dst in [in_use, fresh_sim()] {
            let needles = [
                "the backup's migration of table \"Item\" left out row 0",
                "start this release on it and archive to a new prefix",
            ];
            assert_refused(&bucket, schema(2), &dst, &needles);
        }
    }
}

/// A bucket as an app on 0.8 leaves it, with the machine gone before or after the deploy has reached
/// it. In the same situation the new version on 0.8.1 fails at the first old row, after it has
/// discarded the destination, with an error that reads like a damaged backup ("schema drift or
/// corruption"). The bucket is whole: this release restores it, also when it is installed only after
/// the loss.
#[test]
fn a_bucket_from_0_8_restores_after_a_deploy_that_changed_a_table() {
    for deployed in [false, true] {
        let (sim, bucket, mut model) = (fresh_sim(), Bucket::default(), Model::new());
        let mut db = open(&sim, 1);
        for n in 0..4 {
            commit::<1>(&mut db, &mut model, n);
        }
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        if deployed {
            db.checkpoint().unwrap();
            drop((arc, db));
            db = open(&sim, 2);
            arc = Archive::open(cadence(0), &mut db).unwrap();
            db.migrate_schema().unwrap();
            for n in 4..8 {
                commit::<2>(&mut db, &mut model, n);
            }
            settle(&mut arc, &db, &bucket);
        }
        as_0_8_0_wrote_it(&bucket, false);
        let m = manifest(&bucket).unwrap();
        assert_eq!((m.format, m.applied_seq), (FORMAT_WITHOUT_CHECKSUM, 3));
        assert_eq!(m.segments.is_empty(), !deployed);
        assert_restores(&bucket, 2, 2, db.last_applied().unwrap(), &model);
    }
}

type Log = Vec<(u64, Vec<u8>)>;

/// The log of an app that is deployed twice, each time with both tables changed, and after each of
/// its records the version that wrote it and what the tables hold.
fn two_deploys() -> (Sim, Log, Vec<(u32, Model)>) {
    let sim = fresh_sim();
    let (mut model, mut after) = (Model::new(), Vec::new());
    let mut db = open(&sim, 1);
    for (version, commits) in [(1, 0..5), (2, 5..7), (3, 7..10)] {
        if version > 1 {
            db.checkpoint().unwrap();
            drop(db);
            db = open(&sim, version);
            db.migrate_schema().unwrap();
            after.resize(
                db.last_applied().unwrap() as usize + 1,
                (version, model.clone()),
            );
        }
        for n in commits {
            match version {
                1 => commit::<1>(&mut db, &mut model, n),
                2 => commit::<2>(&mut db, &mut model, n),
                _ => commit::<3>(&mut db, &mut model, n),
            }
            after.push((version, model.clone()));
        }
    }
    let frames = db.read_log(0, 1 << 20).unwrap();
    assert_eq!(frames.len(), after.len());
    drop(db);
    (sim, frames, after)
}

/// The snapshot at every record, and the chain ending at every record after it: before, between
/// and in the middle of the migrations. Each version of the app either restores the backup, or
/// refuses it before it touches anything. What it restored starts on every version that could have
/// restored it, also an older one: a restore migrates nothing.
#[test]
fn any_version_that_can_read_a_backup_restores_it_and_any_other_refuses_first() {
    let (_, frames, after) = two_deploys();
    let kept = fresh_sim();
    commit::<1>(&mut open(&kept, 1), &mut Model::new(), 0);
    let (mut restores, mut refusals, mut mid_migration) = (0, 0, 0);
    for snapshot_at in 0..frames.len() as u64 {
        let (sim, bucket) = (fresh_sim(), Bucket::default());
        let mut running = 1;
        let mut db = open(&sim, running);
        let mut arc = None;
        for (frame, (version, model)) in frames.iter().zip(&after) {
            if *version != running {
                db.checkpoint().unwrap();
                drop(db);
                running = *version;
                db = open(&sim, running);
                arc = arc.map(|_| Archive::open(cadence(0), &mut db).unwrap());
            }
            db.apply_shipped(std::slice::from_ref(frame)).unwrap();
            if frame.0 < snapshot_at {
                continue;
            }
            let arc = arc.get_or_insert_with(|| Archive::open(cadence(0), &mut db).unwrap());
            settle(arc, &db, &bucket);
            let m = manifest(&bucket).unwrap();
            assert_eq!((m.generation, m.applied_seq), (0, snapshot_at));

            let tables: Vec<SchemaVersion> = db.snapshot().unwrap().scan().unwrap();
            let half_way = tables.iter().find_map(|t| t.migrating_to);
            mid_migration += u32::from(half_way.is_some());
            let needs = half_way.unwrap_or(tables.iter().map(|t| t.version).max().unwrap());
            for by in 1..=3 {
                if by < needs || half_way.is_some_and(|to| to != by) {
                    let version = format!("version {needs}");
                    assert_refused(&bucket, schema(by), &kept, &[&version, "last archived"]);
                    refusals += 1;
                    continue;
                }
                for then in needs..=if half_way.is_some() { by } else { 3 } {
                    assert_restores(&bucket, by, then, frame.0, model);
                    restores += 1;
                }
            }
        }
    }
    assert!(
        restores > 300 && refusals > 100 && mid_migration > 50,
        "{restores} restores, {refusals} refusals, {mid_migration} backups end mid-migration"
    );
}

/// The backup is one snapshot from version 1, with no record after it. A newer version restores its
/// rows undecoded and so without index entries, and version 1 can start on the result. Nothing in
/// the directory may say that its indexes are whole.
#[test]
fn an_older_versions_snapshot_restored_by_a_newer_one_is_found_through_every_index() {
    let (sim, bucket) = (fresh_sim(), Bucket::default());
    let mut model = Model::new();
    let mut db = open(&sim, 1);
    for n in 0..5 {
        commit::<1>(&mut db, &mut model, n);
    }
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    assert!(manifest(&bucket).unwrap().segments.is_empty());
    for by in 1..=3 {
        for then in 1..=3 {
            assert_restores(&bucket, by, then, db.last_applied().unwrap(), &model);
        }
    }
}

/// A directory with a database in it, and an empty one.
fn directories() -> [Sim; 2] {
    let kept = fresh_sim();
    commit::<1>(&mut open(&kept, 1), &mut Model::new(), 0);
    [kept, fresh_sim()]
}

/// Backups by version 1 of the app: the first has the tables' rows in its snapshot, the second
/// has only their writes in its chain.
fn version_1_backups() -> [Bucket; 2] {
    [true, false].map(|in_snapshot| {
        let (sim, bucket) = (fresh_sim(), Bucket::default());
        let mut db = open(&sim, 1);
        db.transact(|tx| -> Result<(), std::convert::Infallible> {
            tx.emit(Ping { n: WireU64(0) });
            Ok(())
        })
        .unwrap();
        if in_snapshot {
            commit::<1>(&mut db, &mut Model::new(), 0);
        }
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        if !in_snapshot {
            commit::<1>(&mut db, &mut Model::new(), 0);
            settle(&mut arc, &db, &bucket);
        }
        bucket
    })
}

/// A deploy that drops a table leaves its rows in the bucket. The binary without the table can't
/// place them, and must say so while the directory is still good.
#[test]
fn a_backup_with_a_table_this_binary_dropped_is_refused_by_name() {
    let without = || with_table::<1, Unscoped>(Schema::new());
    for bucket in version_1_backups() {
        for dst in directories() {
            assert_refused(&bucket, without(), &dst, &["\"OrgItem\"", "register"]);
        }
        // The way out that it names: restore with the table, then start without it.
        let dst = fresh_sim();
        restore_as(&bucket, &dst, schema(1), false).unwrap();
        Db::open(Box::new(dst.disk()), restore_cfg(), without()).unwrap();
    }
}

/// The snapshot's own rows are looked at beforehand only where there is a directory to lose.
#[test]
fn a_backup_from_before_a_table_had_tenants_is_refused_by_name() {
    let [kept, _] = directories();
    for bucket in version_1_backups() {
        let now_scoped = with_table::<1, ConvOrg>(with_table::<1, NowScoped>(Schema::new()));
        assert_refused(&bucket, now_scoped, &kept, &["\"Item\" is tenant-scoped"]);
    }
}

/// Version 3 of the app once every deployed copy is at version 2, and the step from 1 is deleted from
/// its source. It can't take in a backup that ends before that step, or whose log has a row from
/// before it: only the step says which row that is. One whose own log takes the step is fine.
#[test]
fn a_backup_from_before_the_oldest_migration_is_refused_by_name() {
    let without_the_first_step = || {
        Schema::new()
            .table::<Item<3, Unscoped>>()
            .migration::<Item<3, Unscoped>>("Item")
            .table::<Item<3, ConvOrg>>()
            .migration::<Item<3, ConvOrg>>("OrgItem")
    };
    const NO_STEP: [&str; 2] = ["registers no migration from that version", "Fix: keep that"];
    let needles = [
        ["no registered migration from version 1", "last archived"],
        NO_STEP,
    ];
    for (bucket, needles) in version_1_backups().into_iter().zip(needles) {
        for dst in directories() {
            assert_refused(&bucket, without_the_first_step(), &dst, &needles);
        }
    }

    let (sim, bucket, mut model) = (fresh_sim(), Bucket::default(), Model::new());
    let mut db = open(&sim, 1);
    commit::<1>(&mut db, &mut model, 0);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    db.checkpoint().unwrap();
    drop((arc, db));
    let mut db = open(&sim, 2);
    db.migrate_schema().unwrap();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    let dst = fresh_sim();
    restore_as(&bucket, &dst, without_the_first_step(), false).unwrap();
    assert_holds(&dst, 3, &model, "the log has the first step");

    let (sim, bucket, mut model) = (fresh_sim(), Bucket::default(), Model::new());
    let mut db = open(&sim, 1);
    for n in 0..2 {
        commit::<1>(&mut db, &mut model, n);
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
    }
    db.checkpoint().unwrap();
    drop(db);
    let mut db = open(&sim, 2);
    db.migrate_schema().unwrap();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    for dst in directories() {
        assert_refused(&bucket, without_the_first_step(), &dst, &NO_STEP);
    }
    assert_restores(&bucket, 3, 3, db.last_applied().unwrap(), &model);
}

/// `Package` at version 1, and two versions 2 of it: one whose old shape is version 1's, and one
/// whose old shape has the two sizes in the other order.
mod packages {
    use super::{MigrationError, TableMigration};
    use charpente::{Id, row_shape, table};

    #[table(global)]
    pub struct Package {
        pub id: Id<Package>,
        pub width: u64,
        pub height: u64,
    }

    macro_rules! now {
        ($module:ident, $first:ident, $second:ident) => {
            pub mod $module {
                use super::*;
                #[row_shape(version = 1)]
                pub struct PackageV1 {
                    pub id: Id<PackageV1>,
                    pub $first: u64,
                    pub $second: u64,
                }
                #[table(version = 2, global)]
                pub struct Package {
                    pub id: Id<Package>,
                    pub area: u64,
                    pub width: u64,
                }
                impl TableMigration for Package {
                    type Prev = PackageV1;
                    fn migrate(prev: PackageV1) -> Result<Package, MigrationError> {
                        Ok(Package {
                            id: Id::from_raw(prev.id.raw()),
                            area: prev.width * prev.height,
                            width: prev.width,
                        })
                    }
                }
                pub fn schema() -> charpente::Schema {
                    charpente::Schema::new()
                        .table::<Package>()
                        .migration::<Package>("Package")
                }
            }
        };
    }
    now!(right, width, height);
    now!(swapped, height, width);
}

/// A restore asks what a start asks, and before it has replaced anything.
#[test]
fn a_backup_that_an_old_shape_does_not_fit_is_refused_by_name() {
    for in_snapshot in [true, false] {
        let (sim, bucket) = (fresh_sim(), Bucket::default());
        let schema = Schema::new().table::<packages::Package>();
        let mut db = Db::open(Box::new(sim.disk()), restore_cfg(), schema).unwrap();
        let write = |db: &mut Db| {
            db.transact(|tx| -> Result<(), ()> {
                tx.put(&packages::Package {
                    id: Id::from_raw(1),
                    width: 2,
                    height: 30,
                });
                Ok(())
            })
            .unwrap();
        };
        if in_snapshot {
            write(&mut db);
        }
        let mut arc = Archive::open(cadence(0), &mut db).unwrap();
        settle(&mut arc, &db, &bucket);
        if !in_snapshot {
            write(&mut db);
            settle(&mut arc, &db, &bucket);
        }
        for dst in directories() {
            let needles = [
                "\"Package\" has rows of version 1",
                "is not the shape that its rows were written in",
                "Fix: give the #[row_shape] the fields",
            ];
            assert_refused(&bucket, packages::swapped::schema(), &dst, &needles);
        }
        let dst = fresh_sim();
        let schema = packages::right::schema();
        restore_as(&bucket, &dst, schema.clone(), false).unwrap();
        let mut db = Db::open(Box::new(dst.disk()), restore_cfg(), schema).unwrap();
        db.migrate_schema().unwrap();
        let rows = db
            .snapshot()
            .unwrap()
            .scan::<packages::right::Package>()
            .unwrap();
        assert_eq!((rows[0].width, rows[0].area), (2, 60));
    }
}

/// Rows from before charpente recorded versions are at version 1, as they are when an app starts.
#[test]
fn rows_without_a_version_record_count_as_version_1() {
    let (sim, bucket) = (fresh_sim(), Bucket::default());
    let mut seeder = Seeder::new(Box::new(sim.disk()), restore_cfg(), schema(1)).unwrap();
    let mut bytes = Vec::new();
    Row::encode_row(&row::<1, Unscoped>(5, 7), &mut bytes);
    seeder.rows("Item", &[(UNSCOPED, 5, bytes)]).unwrap();
    let mut db = seeder.finish(0, 0, 0, 0).unwrap();
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    for version in 1..=3 {
        let model = Model::from([((UNSCOPED, 5), (7, 1))]);
        assert_restores(&bucket, version, version, 0, &model);
    }
}

/// The receipt is the last thing a restore writes. So a directory that has one starts on the
/// version that restored it, also where the backup ends before that version's migration and a
/// start would refuse to replay the older records.
#[test]
fn a_restore_cut_off_after_its_receipt_leaves_a_directory_that_starts() {
    let (sim, bucket) = (fresh_sim(), Bucket::default());
    let mut model = Model::new();
    let mut db = open(&sim, 1);
    commit::<1>(&mut db, &mut model, 0);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    settle(&mut arc, &db, &bucket);
    commit::<1>(&mut db, &mut model, 1);
    settle(&mut arc, &db, &bucket);
    let mut after_the_receipt = 0;
    for op in 0..5_000 {
        let dst = fresh_sim();
        dst.crash_disk_after(op);
        let done = restore_as(&bucket, &dst, schema(2), false).is_ok();
        if !dst.disk_crashed() {
            assert!(done && after_the_receipt > 0);
            return;
        }
        dst.restart();
        if has_receipt(&dst) {
            after_the_receipt += 1;
            assert_holds(&dst, 2, &model, &format!("cut at {op}"));
        }
    }
    panic!("a restore of more than 5,000 disk operations");
}

/// The other side of that: a newer version restores and is killed before it has written the
/// receipt. What it leaves is not the backup, and its archive must not take it for that: whichever
/// version of the app starts there, the archive stops with the bucket as it was. The same restore,
/// run again, completes. Once the snapshot is in, the directory holds the backup's records through
/// some seq and nothing else. Before that it has no last seq, and can open with a part of the rows,
/// as the guide says.
#[test]
fn a_restore_killed_before_its_receipt_is_never_taken_for_the_backup() {
    let (sim, bucket) = (fresh_sim(), Bucket::default());
    // What the first `n` commits hold.
    let mut models = vec![Model::new()];
    let mut db = open(&sim, 1);
    let mut arc = Archive::open(cadence(0), &mut db).unwrap();
    for n in 0..3 {
        let mut model = models[n as usize].clone();
        commit::<1>(&mut db, &mut model, n);
        models.push(model);
        settle(&mut arc, &db, &bucket);
    }
    let before = bucket.contents();
    for then in [1, 2] {
        // Directories that were past the snapshot's import, and those that could be started.
        let (mut finished, mut started) = (0, 0);
        for op in 0.. {
            assert!(op < 5_000, "a restore of more than 5,000 disk operations");
            let dst = fresh_sim();
            dst.crash_disk_after(op);
            let _ = restore_as(&bucket, &dst, schema(2), false);
            if !dst.disk_crashed() {
                break;
            }
            dst.restart();
            if has_receipt(&dst) {
                continue;
            }
            let case = format!("cut at {op}, started by version {then}");
            let opened = Db::open(Box::new(dst.disk()), restore_cfg(), schema(then));
            let applied = opened.ok().map(|db| db.last_applied());
            if let Some(Some(seq)) = applied {
                finished += 1;
                assert_holds(&dst, then, &models[seq as usize + 1], &case);
            }
            if applied.is_some() {
                started += 1;
                let mut db = open(&dst, then);
                let mut arc = Archive::open(cadence(0), &mut db).unwrap();
                for _ in 0..40 {
                    arc.catch_up();
                    let _ = arc.step(&db, &bucket);
                }
                assert!(arc.stopped() && bucket.contents() == before, "{case}");
            }
            dst.restart_process();
            restore_as(&bucket, &dst, schema(2), true).unwrap_or_else(|e| panic!("{case}: {e}"));
            assert_holds(&dst, then, &models[3], &case);
        }
        assert!(
            finished > 0 && started > finished,
            "version {then}: {started} started, {finished} of them past the import"
        );
    }
}

/// The same replay without a bucket: a node whose store file is lost, or damaged so that it is
/// thrown away, rebuilds it from the log.
#[test]
fn a_lost_store_is_rebuilt_from_a_log_with_two_deploys_in_it() {
    let (sim, _, after) = two_deploys();
    sim.disk().remove(&restore_cfg().store_path).unwrap();
    assert_holds(&sim, 3, &after.last().unwrap().1, "rebuilt from the log");
}

/// `version` of the app is deployed over what another one left when it died, and refuses to start
/// before that one has run once more.
fn assert_told_to_go_back(sim: &Sim, version: u32) {
    let refused = Db::open(Box::new(sim.disk()), restore_cfg(), schema(version));
    let text = refused.unwrap_err().to_string();
    assert!(text.contains("run the previous binary once"), "{text}");
}

/// Dies with everything since the last checkpoint only in the log.
fn die(sim: &Sim, db: Db) {
    sim.crash_disk_now();
    drop(db);
    sim.restart();
}

/// The refused start has applied the log's end to the store, as a newer version does: without the
/// index entries. The older one must not go on from there as it is.
#[test]
fn the_version_that_a_refused_start_sends_back_to_finds_its_rows_through_the_index() {
    let sim = fresh_sim();
    let mut model = Model::new();
    let mut db = open(&sim, 1);
    for n in 0..4 {
        commit::<1>(&mut db, &mut model, n);
    }
    db.checkpoint().unwrap();
    // A row is new, one has changed and one is gone since the store was last whole.
    for n in 4..6 {
        commit::<1>(&mut db, &mut model, n);
    }
    die(&sim, db);
    assert_told_to_go_back(&sim, 2);
    assert_holds(&sim, 1, &model, "version 1 again");
    assert_holds(&sim, 2, &model, "then version 2");
}

/// Version 2 dies in its first run, and version 3 is deployed over what it left.
#[test]
fn a_crash_between_two_deploys_names_its_way_out() {
    let sim = fresh_sim();
    let mut model = Model::new();
    let mut db = open(&sim, 1);
    commit::<1>(&mut db, &mut model, 0);
    db.checkpoint().unwrap();
    drop(db);
    let mut db = open(&sim, 2);
    db.migrate_schema().unwrap();
    commit::<2>(&mut db, &mut model, 1);
    die(&sim, db);
    assert_told_to_go_back(&sim, 3);
    assert_holds(&sim, 2, &model, "version 2 again");
    assert_holds(&sim, 3, &model, "then version 3");
}
