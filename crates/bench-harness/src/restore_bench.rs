//! `bench restore`: how long a person waits once a machine is lost, from an empty data directory
//! to the first answered request. docs/BENCH.md, "Restoring from an archive", says what the
//! numbers do and don't show.
//!
//! For each case it fills a database, archives it into a directory beside it with the settings of
//! `--archive-to`, reads that archive into memory, and then restores it into an empty directory
//! again and again. Each time `bench-app` is started on the result and asked for the row that was
//! written last.
//!
//! Edge tooling outside the deterministic core (DESIGN §1).
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use charpente::archive::restore::{RestoreOpts, restore};
use charpente::archive::{Archive, ArchiveConfig};
use charpente::core::db::MAX_BATCH;
use charpente::core::io::{Disk, Entropy, ObjectDone, ObjectOp, ObjectStore};
use charpente::http::{ApiError, App, AppConfig};
use charpente::prod::{FsObjectStore, ProdDisk};
use charpente::wire::WireU64;
use charpente::{Db, DbConfig, Id, Schema, Tx, View, route, routes, table};

use crate::client::Conn;
use crate::compile_accounting::Invalid;
use crate::measure::{Heartbeat, load_average};
use crate::restore_accounting::{Get, Run, Summary, refusal, split, summarize};
use crate::wire::{free_addr, spawn_target};

const PREFIX: &str = "bench";

/// How many objects the log since a snapshot may fill beyond the snapshot's own number, before
/// the archive takes the next snapshot: `CHAIN_OBJECTS_PAST_SNAPSHOT`, which charpente doesn't
/// export. `measure` fails if the log it makes with this isn't the longest.
pub const DEFAULT_CHAIN: u64 = 1_024;

/// A row of about 230 bytes.
#[table(global)]
pub struct Plain {
    pub id: Id<Plain>,
    pub a: u64,
    pub b: u64,
    pub c: u64,
    pub body: String,
}

/// The same row with three indexes.
#[table(global)]
pub struct Indexed {
    pub id: Id<Indexed>,
    #[index]
    pub a: u64,
    #[index]
    pub b: u64,
    #[index]
    pub c: u64,
    pub body: String,
}

/// The row's `a`, or 0 without the row.
#[route(GET "/restored/:id", public)]
pub fn restored(tx: &mut Tx, id: Id<Plain>) -> Result<WireU64, ApiError> {
    let indexed = Id::<Indexed>::from_raw(id.raw());
    Ok(WireU64(match tx.get(id)? {
        Some(row) => row.a,
        None => tx.get(indexed)?.map_or(0, |row| row.a),
    }))
}

fn schema() -> Schema {
    Schema::new().table::<Plain>().table::<Indexed>()
}

/// What `bench-app --restored` serves.
pub fn build(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>) -> io::Result<App> {
    Ok(App::open(disk, schema(), entropy, AppConfig::default())?.mount(routes![restored]))
}

pub struct Case {
    pub name: &'static str,
    pub rows: u64,
    pub indexed: bool,
    /// How many objects the log since the snapshot fills beyond the snapshot's own number. 0 is
    /// no log at all.
    pub chain: u64,
    /// How many writes each of those objects holds. Each write is a commit that replaces a row.
    pub writes: u64,
}

/// The most telling first, because a run that is cut off keeps the cases it has finished.
pub const CASES: &[Case] = &[
    Case {
        name: "1M rows",
        rows: 1_000_000,
        indexed: false,
        chain: 0,
        writes: 0,
    },
    // The archive ships about once a second, so this is an app that takes 1,000 writes a second.
    Case {
        name: "100k rows, longest log",
        rows: 100_000,
        indexed: false,
        chain: DEFAULT_CHAIN,
        writes: 1_000,
    },
    Case {
        name: "1M rows, 3 indexes",
        rows: 1_000_000,
        indexed: true,
        chain: 0,
        writes: 0,
    },
    Case {
        name: "100k rows",
        rows: 100_000,
        indexed: false,
        chain: 0,
        writes: 0,
    },
];

impl Case {
    /// The row that a write goes to: first each row once, then any of them.
    fn id(&self, write: u64) -> u64 {
        if write < self.rows {
            write
        } else {
            mix(write, 15) % self.rows
        }
    }

    fn put(&self, tx: &mut Tx, write: u64) {
        let [a, b, c] = [0, 1, 2].map(|n| mix(write, n));
        let body = (3..15).map(|n| format!("{:016x}", mix(write, n))).collect();
        let id = self.id(write);
        if self.indexed {
            let id = Id::from_raw(id);
            tx.put(&Indexed { id, a, b, c, body });
        } else {
            let id = Id::from_raw(id);
            tx.put(&Plain { id, a, b, c, body });
        }
    }
}

/// A well spread number for the `n`th value of a write (splitmix64), so that index entries land
/// all over their index and the content of every row can be worked out again.
pub(crate) fn mix(write: u64, n: u64) -> u64 {
    let mut z = (write * 16 + n + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What `--archive-to` runs with.
pub(crate) fn archive_config() -> ArchiveConfig {
    ArchiveConfig {
        prefix: PREFIX.to_string(),
        writer: PREFIX.to_string(),
        snapshot_every: 0,
        pin_segments: 8,
        read_budget_bytes: 8 << 20,
    }
}

/// The database that is lost, and its archive.
struct Source<'a> {
    case: &'a Case,
    db: Db,
    archive: Archive,
    bucket: PathBuf,
    store: FsObjectStore,
    written: u64,
}

impl Source<'_> {
    fn new<'a>(dir: &Path, case: &'a Case) -> io::Result<Source<'a>> {
        let disk = Box::new(ProdDisk::new(dir.join("data"))?);
        let mut db = Db::open(disk, DbConfig::default(), schema())?;
        write(&mut db, case, 0, case.rows)?;
        let bucket = dir.join("bucket");
        let mut source = Source {
            case,
            archive: Archive::open(archive_config(), &mut db)?,
            db,
            store: FsObjectStore::new(&bucket)?,
            bucket,
            written: case.rows,
        };
        source.ship()?;
        if case.chain > 0 {
            // One round can fill two objects, where a log segment ends in it, so this stops at
            // the longest log or one object before it.
            let longest = source.objects(0, "snapshot")?.0 + case.chain;
            while source.objects(0, "segments")?.0 + 1 < longest {
                source.round()?;
                source.expect_rolled(false)?;
            }
        }
        Ok(source)
    }

    /// Archives everything that is committed.
    fn ship(&mut self) -> io::Result<()> {
        while !(self.archive.idle() && self.archive.archived_through() == self.db.last_applied()) {
            if self.archive.stopped() {
                return Err(io::Error::other("the archive stopped"));
            }
            self.archive.catch_up();
            self.archive.step(&self.db, &self.store)?;
        }
        Ok(())
    }

    fn round(&mut self) -> io::Result<()> {
        write(&mut self.db, self.case, self.written, self.case.writes)?;
        self.written += self.case.writes;
        self.ship()
    }

    /// How many objects of one kind a generation has in the bucket, and their bytes.
    fn objects(&self, generation: u64, kind: &str) -> io::Result<(u64, u64)> {
        let dir = format!("{PREFIX}/{generation:020}/{kind}");
        files(&self.bucket.join(dir))
    }

    fn expect_rolled(&self, expected: bool) -> io::Result<()> {
        if (self.objects(1, "snapshot")?.0 > 0) == expected {
            return Ok(());
        }
        Err(io::Error::other(format!(
            "contract: `{}` measures the longest log the archive keeps by default, and the archive \
             took its next snapshot {} that. Fix: set restore_bench::DEFAULT_CHAIN to charpente's \
             CHAIN_OBJECTS_PAST_SNAPSHOT",
            self.case.name,
            if expected { "later than" } else { "before" },
        )))
    }
}

/// Commits `n` writes from the `from`th on, each a transaction of its own, in groups that share a
/// sync.
fn write(db: &mut Db, case: &Case, from: u64, n: u64) -> io::Result<()> {
    let writes: Vec<u64> = (from..from + n).collect();
    for batch in writes.chunks(MAX_BATCH) {
        let mut group = db.begin_group()?;
        for write in batch {
            group
                .stage(|tx| {
                    case.put(tx, *write);
                    Ok::<(), Infallible>(())
                })
                .map_err(|e| io::Error::other(format!("write {write}: {e:?}")))?;
        }
        group.commit().map_err(|failed| failed.error)?;
    }
    Ok(())
}

/// How many files there are under `dir`, and their bytes. None if there is no `dir`.
fn files(dir: &Path) -> io::Result<(u64, u64)> {
    let mut total = (0, 0);
    if !dir.exists() {
        return Ok(total);
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let (n, bytes) = if entry.file_type()?.is_dir() {
            files(&entry.path())?
        } else {
            (1, entry.metadata()?.len())
        };
        total = (total.0 + n, total.1 + bytes);
    }
    Ok(total)
}

/// Every object under `dir`, by its key.
fn read_into(bucket: &mut BTreeMap<String, Vec<u8>>, dir: &Path, prefix: &str) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let key = format!("{prefix}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            read_into(bucket, &entry.path(), &format!("{key}/"))?;
        } else {
            bucket.insert(key, std::fs::read(entry.path())?);
        }
    }
    Ok(())
}

/// The bucket, from memory, with the time and the size of every GET. On the disk it would share
/// that disk with the directory being restored, and `FsObjectStore` syncs what it reads, so a GET
/// would wait for whatever that disk has still to write.
struct TimedStore<'a> {
    bucket: &'a BTreeMap<String, Vec<u8>>,
    began: Instant,
    gets: RefCell<Vec<Get>>,
}

impl ObjectStore for TimedStore<'_> {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        let ObjectOp::Get { key } = op else {
            panic!("a restore only reads its bucket");
        };
        self.gets.borrow_mut().push(Get {
            key,
            bytes: 0,
            start: self.began.elapsed(),
            end: Duration::ZERO,
        });
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        let mut gets = self.gets.borrow_mut();
        let get = gets.last_mut().expect("a GET that ends was started");
        let Some(bytes) = self.bucket.get(&get.key).cloned() else {
            return Some(Err(io::ErrorKind::NotFound.into()));
        };
        get.bytes = bytes.len() as u64;
        get.end = self.began.elapsed();
        Some(Ok(ObjectDone::Get(bytes)))
    }
}

/// Restores into `to`, which doesn't exist yet, starts the app there and asks it for the last row
/// that was written.
fn restore_once(
    bin: &Path,
    source: &Source<'_>,
    bucket: &BTreeMap<String, Vec<u8>>,
    to: &Path,
) -> io::Result<(Run, Vec<Get>)> {
    let last = source.written - 1;
    let path = format!("/restored/{}", source.case.id(last));
    let expected = format!("\"{}\"", mix(last, 0));
    let opts = RestoreOpts {
        prefix: PREFIX.to_string(),
        force: false,
    };

    let began = Instant::now();
    let store = TimedStore {
        bucket,
        began,
        gets: RefCell::default(),
    };
    let disk = Box::new(ProdDisk::new(to)?);
    let config = DbConfig::default();
    let report = restore(&store, disk, config, schema(), opts, &mut |_| {})?;
    let restored = began.elapsed();
    let addr = free_addr();
    let app = spawn_target(bin, &addr, &to.to_string_lossy(), &["--restored"])?;
    let (status, body) = Conn::connect(&addr)?.request("GET", &path, &[], None, b"")?;
    let answered = began.elapsed();
    drop(app);

    let back = Some(report.applied_seq) == source.db.last_applied();
    if !back || status != 200 || body != expected.as_bytes() {
        return Err(io::Error::other(format!(
            "`{}` didn't come back whole: restored through seq {} of {:?}, and GET {path} \
             answered {status} {:?} instead of 200 {expected:?}",
            source.case.name,
            report.applied_seq,
            source.db.last_applied(),
            String::from_utf8_lossy(&body),
        )));
    }
    std::fs::remove_dir_all(to)?;
    let gets = store.gets.into_inner();
    Ok((split(&gets, restored, answered), gets))
}

fn seconds(run: &Run) -> String {
    let s = |part: Duration| format!("{:.3}", part.as_secs_f64());
    format!(
        "{} s (download {}, check {}, rows {}, replay {}, start {})",
        s(run.total()),
        s(run.download),
        s(run.check),
        s(run.rows),
        s(run.replay),
        s(run.start)
    )
}

/// Restores `case` `runs` times under `dir`, and prints what each took. `settle` is called before
/// each, and may say why that run doesn't count. The inner error says why the runs have no
/// publishable summary.
pub fn measure(
    bin: &Path,
    dir: &Path,
    case: &Case,
    runs: usize,
    settle: impl Fn() -> io::Result<Option<Invalid>>,
) -> io::Result<Result<Summary, Invalid>> {
    let dir = dir.join("restore");
    std::fs::create_dir(&dir)?;
    let mut source = Source::new(&dir, case)?;
    let mb = |bytes: u64| bytes as f64 / 1e6;
    let (snapshot, log) = (
        source.objects(0, "snapshot")?,
        source.objects(0, "segments")?,
    );
    println!(
        "{}: snapshot of {} objects, {:.1} MB; log of {} writes in {} objects, {:.1} MB",
        case.name,
        snapshot.0,
        mb(snapshot.1),
        source.written - case.rows,
        log.0,
        mb(log.1)
    );

    let mut bucket = BTreeMap::new();
    read_into(&mut bucket, &source.bucket, "")?;
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get());
    let mut accepted = Vec::new();
    for n in 0..runs {
        let unsettled = settle()?;
        let load = load_average();
        let heartbeat = Heartbeat::start();
        let (run, gets) = restore_once(bin, &source, &bucket, &dir.join(format!("restored-{n}")))?;
        let refused = refusal(heartbeat.finish(), load, cores).or(unsettled);
        println!(
            "  run {n}: {}; {} GETs, {:.1} MB; load before {load:.2?}",
            seconds(&run),
            gets.len(),
            mb(gets.iter().map(|get| get.bytes).sum())
        );
        match refused {
            Some(why) => println!("    REFUSED: {why}"),
            None => accepted.push(run),
        }
    }
    if case.chain == DEFAULT_CHAIN {
        // Two objects at most were left, and one more is over.
        for _ in 0..3 {
            source.round()?;
        }
        source.expect_rolled(true)?;
    }
    std::fs::remove_dir_all(&dir)?;

    let summary = summarize(&accepted);
    match &summary {
        Ok(s) => println!(
            "  SUMMARY {}: n={} median {}; {:.3} to {:.3} s, spread {}%",
            case.name,
            s.n,
            seconds(&s.median),
            s.fastest.as_secs_f64(),
            s.slowest.as_secs_f64(),
            s.spread_percent
        ),
        Err(why) => println!("  SUMMARY {}: REFUSED: {why}", case.name),
    }
    Ok(summary)
}
