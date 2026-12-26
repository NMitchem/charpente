//! `bench archive`: what `--archive-to` costs an app that serves requests. docs/BENCH.md, "What
//! a backup costs a running app", says what the numbers do and don't show.
//!
//! Every round starts the same `bench-app` three times on a fresh directory: without a backup,
//! with one on the app's own disk, and with one that stands in for another machine's. With
//! `--steady` the third is on the app's own disk too, and syncs as it did until 2026-12-25. The
//! three take turns at going first. Each gets the same requests, and is compared with the run without a
//! backup in its own round.
//!
//! Edge tooling outside the deterministic core (DESIGN §1).
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use charpente::core::io::{Disk, File, ObjectDone, ObjectOp, ObjectStore};
use charpente::http::{ApiError, App, AppConfig};
use charpente::prod::{FsObjectStore, ProdDisk, ProdEntropy};
use charpente::serve::{OutboundOptions, serve, serve_archiving};
use charpente::{Db, DbConfig, Id, Schema, Tx, jobs, route, routes};

use crate::archive_accounting::{Cost, Measure, Reading, Reply, change, reading, slow_moments};
use crate::client::{Conn, fresh_intent};
use crate::compile_accounting::Invalid;
use crate::measure::{Heartbeat, process_cpu};
use crate::restore_bench::{Plain, archive_config, mix};
use crate::wire::{free_addr, spawn_target};
use crate::wire_accounting::SATURATION_FRACTION;
use crate::{Bump, SLOTS, hit};

/// As many as one commit takes, so the app is as fast as it gets (docs/BENCH.md's sweep).
const CONNECTIONS: u32 = 64;

/// The steady load is this part of what the app can take without a backup.
const STEADY_PART: f64 = 5.0;

/// How long an operation of the bucket that stands in for another machine's takes.
const FAR: Duration = Duration::from_millis(30);

/// Of every five rounds, so many may be run again because one of their runs was refused.
const SPARE_ROUNDS: usize = 2;

pub struct Settings {
    pub warmup: Duration,
    pub window: Duration,
    pub rounds: usize,
    /// How many rows the app holds when its first backup is made under load. Each thousand is an
    /// object, and there have to be enough of them for the warmup and the window.
    pub rows: u64,
    /// How long the disk rests between the filling of that app and its first run.
    pub rest: Duration,
}

pub const SETTINGS: Settings = Settings {
    warmup: Duration::from_secs(5),
    window: Duration::from_secs(20),
    rounds: 5,
    rows: 6_000_000,
    rest: Duration::from_secs(60),
};

/// Which cases to run. With a number, at that many requests a second.
#[derive(Debug, Clone, Copy)]
pub enum Part {
    All,
    /// The first backup, on this disk alone: as it is, and as it was with every path synced.
    FirstBackup(f64),
    /// The two steady cases, for the long run.
    Steady(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Backup {
    Off,
    SameDisk,
    Elsewhere,
    EveryPath,
}

const BACKUPS: [Backup; 4] = [
    Backup::Off,
    Backup::SameDisk,
    Backup::Elsewhere,
    Backup::EveryPath,
];

impl Backup {
    fn name(self) -> &'static str {
        match self {
            Backup::Off => "off",
            Backup::SameDisk => "same-disk",
            Backup::Elsewhere => "elsewhere",
            Backup::EveryPath => "every-path",
        }
    }
}

// ------------------------------------------------------------------ in the app's process

static RECEIPTS: AtomicU64 = AtomicU64::new(0);
static RECEIPT_NANOS: AtomicU64 = AtomicU64::new(0);

/// How often the archive has written its receipt, and how many nanoseconds that took in all.
#[route(GET "/__receipts", public)]
pub fn receipts(tx: &mut Tx) -> Result<String, ApiError> {
    let _ = tx;
    let [n, nanos] = [&RECEIPTS, &RECEIPT_NANOS].map(|c| c.load(Ordering::Relaxed));
    Ok(format!("{n} {nanos}"))
}

/// The app's disk, which times the writes and syncs of the archive's receipt. The app answers
/// nobody while they last.
struct TimedReceipts(ProdDisk);

impl Disk for TimedReceipts {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        let file = self.0.open(path)?;
        if path == "tables.redb.archive" {
            return Ok(Box::new(TimedReceipt(file)));
        }
        Ok(file)
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.0.remove(path)
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        self.0.list(prefix)
    }

    fn sync_dir(&self, prefix: &str) -> io::Result<()> {
        self.0.sync_dir(prefix)
    }
}

struct TimedReceipt(Box<dyn File>);

impl TimedReceipt {
    fn timed(&self, op: impl FnOnce(&dyn File) -> io::Result<()>) -> io::Result<()> {
        let start = Instant::now();
        let done = op(&*self.0);
        RECEIPT_NANOS.fetch_add(start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        done
    }
}

impl File for TimedReceipt {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.0.read_at(offset, out)
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.timed(|file| file.write_at(offset, data))
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.0.set_len(len)
    }

    fn sync(&self) -> io::Result<()> {
        RECEIPTS.fetch_add(1, Ordering::Relaxed);
        self.timed(|file| file.sync())
    }
}

/// A bucket on another machine, as far as this one can tell: each operation takes `FAR`, and
/// none touches the disk. The archive runs it on a thread of its own, as it does every store.
#[derive(Default)]
struct Elsewhere {
    objects: RefCell<BTreeMap<String, Vec<u8>>>,
    done: RefCell<Option<io::Result<ObjectDone>>>,
}

impl ObjectStore for Elsewhere {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        std::thread::sleep(FAR);
        let mut objects = self.objects.borrow_mut();
        let done = match op {
            ObjectOp::Put { key, data } => {
                objects.insert(key, data);
                Ok(ObjectDone::Put)
            }
            ObjectOp::Get { key } => match objects.get(&key) {
                Some(data) => Ok(ObjectDone::Get(data.clone())),
                None => Err(io::ErrorKind::NotFound.into()),
            },
            ObjectOp::List { prefix } => {
                let keys = objects.keys().filter(|key| key.starts_with(&prefix));
                Ok(ObjectDone::List(keys.cloned().collect()))
            }
            ObjectOp::Delete { key } => {
                objects.remove(&key);
                Ok(ObjectDone::Delete)
            }
        };
        self.done.replace(Some(done));
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        self.done.take()
    }
}

/// The bucket on the app's own disk as it was until 2026-12-25, with every directory above an
/// object synced each time. A store remembers which it has synced, so here each operation gets a
/// store of its own.
struct EveryPath(String, RefCell<Option<FsObjectStore>>);

impl ObjectStore for EveryPath {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        let store = FsObjectStore::new(&self.0)?;
        store.start(op)?;
        self.1.replace(Some(store));
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        self.1.take()?.poll()
    }
}

fn schema() -> Schema {
    crate::schema().table::<Plain>()
}

/// `bench-app --archive HOW`: the canonical transaction, with the backup that `HOW` names.
pub fn run_app(addr: &str, dir: &str, how: &str) -> io::Result<i32> {
    let disk = Box::new(TimedReceipts(ProdDisk::new(dir)?));
    let entropy = Box::new(ProdEntropy::new()?);
    let app = App::open(disk, schema(), entropy, AppConfig::default())?
        .mount(routes![hit, receipts])
        .mount_jobs(jobs![Bump]);
    let store: Box<dyn ObjectStore> = match how {
        "off" => return Ok(serve(addr, app)?.wait()),
        "same-disk" => Box::new(FsObjectStore::new(format!("{dir}.bucket"))?),
        "every-path" => Box::new(EveryPath(format!("{dir}.bucket"), RefCell::default())),
        "elsewhere" => Box::new(Elsewhere::default()),
        other => {
            let known = BACKUPS.map(Backup::name);
            return Err(io::Error::other(format!(
                "--archive takes one of {known:?}, not {other:?}"
            )));
        }
    };
    let outbound = OutboundOptions::default();
    Ok(serve_archiving(addr, app, outbound, store, archive_config())?.wait())
}

// ------------------------------------------------------------------ in the instrument's

/// What the app is asked to do, and in which state.
struct Case<'a> {
    name: &'a str,
    /// Requests a second, on a schedule that doesn't wait for replies. `None` is one request
    /// after the other on every connection.
    pace: Option<f64>,
    /// A data directory to start from. Its first backup must outlast the window. Without one, the
    /// first backup must be complete before the window.
    filled: Option<&'a Path>,
    /// Without a backup, and the two that are compared with it.
    backups: [Backup; 3],
}

struct Run {
    replies: Vec<Reply>,
    reading: Reading,
    /// Receipts a second, and how long one takes.
    receipts: (f64, Duration),
    /// How many files the bucket on this disk holds when the window closes.
    copied: usize,
    refused: Option<String>,
}

/// Sends requests until `until` and times those due from `from` on.
///
/// With a pace, a request that is due while its connection still waits for a reply counts from
/// when it was due, so a stall is charged to every request it holds up. A client that merely woke
/// up late counts from when it sent.
fn client(
    addr: &str,
    first: Instant,
    every: Option<Duration>,
    [from, until]: [Instant; 2],
) -> io::Result<Vec<Reply>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut conn = Conn::connect(addr)?;
    let mut replies = Vec::new();
    let mut due = first;
    loop {
        let now = Instant::now();
        let start = match every {
            Some(_) if now < due => {
                std::thread::sleep(due - now);
                Instant::now()
            }
            Some(_) => due,
            None => now,
        };
        if start >= until {
            return Ok(replies);
        }
        let path = format!("/hit/{}", NEXT.fetch_add(1, Ordering::Relaxed) % SLOTS);
        let (status, body) = conn.request("POST", &path, &[], Some(&fresh_intent()), b"")?;
        let took = start.elapsed();
        if status != 200 {
            return Err(io::Error::other(format!(
                "POST {path} answered {status}: {}",
                String::from_utf8_lossy(&body)
            )));
        }
        if start >= from {
            let due = start - from;
            replies.push(Reply { due, took });
        }
        due += every.unwrap_or_default();
    }
}

fn receipts_so_far(addr: &str) -> io::Result<(u64, u64)> {
    let (status, body) = Conn::connect(addr)?.request("GET", "/__receipts", &[], None, b"")?;
    let text = String::from_utf8_lossy(&body);
    let numbers = text.trim_matches('"').split_once(' ');
    numbers
        .and_then(|(n, nanos)| Some((n.parse().ok()?, nanos.parse().ok()?)))
        .ok_or_else(|| io::Error::other(format!("GET /__receipts answered {status}: {text}")))
}

/// Whether the backup is in the state that the case is about.
fn wrong_state(case: &Case, backup: Backup, opened: &str, closed: &str) -> Option<String> {
    let complete = |said: &str| said.contains("Archive: caught up.");
    let other = closed
        .lines()
        .find(|line| line.starts_with("charpente archive:") && !complete(line));
    if let Some(line) = other {
        return Some(format!("the app said: {line}"));
    }
    match (backup, case.filled) {
        (Backup::Off, _) => None,
        (_, None) if !complete(opened) => Some("no backup was complete when it began".to_string()),
        (_, Some(_)) if complete(closed) => Some("the first backup ended within it".to_string()),
        _ => None,
    }
}

fn files_under(dir: &Path) -> io::Result<usize> {
    let mut files = 0;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        files += match entry.file_type()?.is_dir() {
            true => files_under(&entry.path())?,
            false => 1,
        };
    }
    Ok(files)
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::create_dir(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let to = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &to)?;
        } else {
            std::fs::copy(entry.path(), to)?;
        }
    }
    Ok(())
}

/// `settle` is called when everything is ready, and may say why the run doesn't count.
fn run_once(
    bin: &Path,
    dir: &Path,
    case: &Case,
    backup: Backup,
    settings: &Settings,
    settle: &impl Fn() -> io::Result<Option<Invalid>>,
) -> io::Result<Run> {
    std::fs::create_dir(dir)?;
    let data = dir.join("app");
    if let Some(filled) = case.filled {
        copy_dir(filled, &data)?;
    }
    let unsettled = settle()?;
    let addr = free_addr();
    let app = data.to_string_lossy();
    let node = spawn_target(bin, &addr, &app, &["--archive", backup.name()])?;
    let said = || std::fs::read_to_string(format!("{app}.child.err"));

    let start = Instant::now();
    let from = start + settings.warmup;
    let until = from + settings.window;
    let every = case
        .pace
        .map(|pace| Duration::from_secs_f64(f64::from(CONNECTIONS) / pace));
    let clients: Vec<_> = (0..CONNECTIONS)
        .map(|n| {
            let addr = addr.clone();
            let first = start + every.unwrap_or_default() * n / CONNECTIONS;
            std::thread::spawn(move || client(&addr, first, every, [from, until]))
        })
        .collect();

    std::thread::sleep(from - Instant::now());
    let (heartbeat, cpu) = (Heartbeat::start(), process_cpu());
    let (opened, before) = (said()?, receipts_so_far(&addr)?);
    std::thread::sleep(until.saturating_duration_since(Instant::now()));
    let (closed, after) = (said()?, receipts_so_far(&addr)?);
    let busy = (process_cpu() - cpu).as_secs_f64() / settings.window.as_secs_f64();
    let suspension = heartbeat.finish();
    let copied = match backup {
        Backup::SameDisk | Backup::EveryPath => files_under(&dir.join("app.bucket"))?,
        Backup::Off | Backup::Elsewhere => 0,
    };

    let mut replies = Vec::new();
    let mut failed = Ok(());
    for client in clients {
        match client.join().expect("a client doesn't panic") {
            Ok(more) => replies.extend(more),
            Err(e) => failed = Err(e),
        }
    }
    drop(node);
    failed?;
    std::fs::remove_dir_all(dir)?;

    let refused = suspension
        .map(Invalid::Suspended)
        .or(unsettled)
        .map(|why| why.to_string())
        .or_else(|| wrong_state(case, backup, &opened, &closed))
        .or_else(|| {
            (busy > SATURATION_FRACTION).then(|| format!("the client was busy {busy:.2} of it"))
        });
    let n = after.0 - before.0;
    Ok(Run {
        reading: reading(&replies, settings.window),
        replies,
        receipts: (
            n as f64 / settings.window.as_secs_f64(),
            Duration::from_nanos((after.1 - before.1) / n.max(1)),
        ),
        copied,
        refused,
    })
}

fn show(r: &Reading) -> String {
    let ms = |d: Duration| d.as_secs_f64() * 1e3;
    format!(
        "{:.0} requests/s; p50 {:.2}, p99 {:.2}, p99.9 {:.2}, slowest {:.2} ms",
        r.per_second,
        ms(r.p50),
        ms(r.p99),
        ms(r.p999),
        ms(r.slowest)
    )
}

/// The median of each value. For the table; a change is judged pair by pair.
fn medians(readings: &[Reading]) -> Reading {
    fn mid<T: PartialOrd>(readings: &[Reading], of: fn(&Reading) -> T) -> T {
        let mut all: Vec<T> = readings.iter().map(of).collect();
        all.sort_by(|a, b| a.partial_cmp(b).expect("a reading is a number"));
        all.swap_remove(all.len() / 2)
    }
    Reading {
        per_second: mid(readings, |r| r.per_second),
        p50: mid(readings, |r| r.p50),
        p99: mid(readings, |r| r.p99),
        p999: mid(readings, |r| r.p999),
        slowest: mid(readings, |r| r.slowest),
    }
}

/// Runs the case until enough rounds count, and prints what each showed and what the backup
/// costs. Returns the requests a second without one, or `None` if too few rounds counted.
fn measure(
    bin: &Path,
    dir: &Path,
    case: &Case,
    settings: &Settings,
    sync: Duration,
    settle: &impl Fn() -> io::Result<Option<Invalid>>,
) -> io::Result<Option<f64>> {
    println!("{}", case.name);
    let mut rounds: Vec<[Reading; 3]> = Vec::new();
    for n in 0..settings.rounds + (settings.rounds * SPARE_ROUNDS).div_ceil(5) {
        if rounds.len() == settings.rounds {
            break;
        }
        let mut order = case.backups;
        order.rotate_left(n % 3);
        let mut runs = Vec::new();
        for backup in order {
            let run = run_once(bin, &dir.join("run"), case, backup, settings, settle)?;
            println!(
                "  round {n} {:10}: {}; {:.2} receipts/s, {:.2?} each; {} files in the bucket",
                backup.name(),
                show(&run.reading),
                run.receipts.0,
                run.receipts.1,
                run.copied
            );
            if let Some(why) = &run.refused {
                println!("    REFUSED: {why}");
            }
            runs.push((backup, run));
        }
        let of = |backup| &runs.iter().find(|(b, _)| *b == backup).expect("ran").1;
        let without = of(Backup::Off).reading;
        let slow = case.backups.map(|b| {
            let moments = slow_moments(&of(b).replies, without.p999, settings.window);
            format!("{moments:.2} {}", b.name())
        });
        println!(
            "  round {n}: moments a second with replies over {:.2?}: {}",
            without.p999,
            slow.join(", ")
        );
        if runs.iter().all(|(_, run)| run.refused.is_none()) {
            rounds.push(case.backups.map(|b| of(b).reading));
        }
    }
    if rounds.len() < settings.rounds {
        println!(
            "  SUMMARY {}: REFUSED: {} rounds count",
            case.name,
            rounds.len()
        );
        return Ok(None);
    }

    let column = |at: usize| rounds.iter().map(|round| round[at]).collect::<Vec<_>>();
    let without = medians(&column(0));
    println!("  SUMMARY {}: off: {}", case.name, show(&without));
    for at in [1, 2] {
        let name = case.backups[at].name();
        println!(
            "  SUMMARY {}: {name}: {}",
            case.name,
            show(&medians(&column(at)))
        );
        let pairs: Vec<_> = rounds.iter().map(|round| (round[0], round[at])).collect();
        let mut worst = Cost::None;
        for measure in Measure::ALL {
            let c = change(measure, &pairs, sync);
            println!(
                "    {measure:?}: worse by {:.2} ({:.2} to {:.2}), in {} of {}: {:?}",
                c.median,
                c.least,
                c.most,
                c.pairs,
                pairs.len(),
                c.cost
            );
            worst = worst.max(c.cost);
        }
        println!("    in all: {worst:?}");
    }
    Ok(Some(without.per_second))
}

/// Fills a data directory with `rows` rows of about 230 bytes.
fn fill(dir: &Path, rows: u64) -> io::Result<()> {
    let disk = Box::new(ProdDisk::new(dir)?);
    let mut db = Db::open(disk, DbConfig::default(), schema())?;
    for from in (0..rows).step_by(1_000) {
        db.transact(|tx| {
            for n in from..rows.min(from + 1_000) {
                let [a, b, c] = [0, 1, 2].map(|of| mix(n, of));
                let body = (3..15).map(|of| format!("{:016x}", mix(n, of))).collect();
                let id = Id::from_raw(n);
                tx.put(&Plain { id, a, b, c, body });
            }
            Ok::<(), Infallible>(())
        })
        .map_err(|e| io::Error::other(format!("row {from}: {e:?}")))?;
    }
    db.checkpoint()
}

/// The cases of `part` under `dir`, and why any of them has no figure. `sync` is what a small write
/// takes on this disk while it is quiet.
pub fn run(
    bin: &Path,
    dir: &Path,
    settings: &Settings,
    part: Part,
    sync: Duration,
    settle: impl Fn() -> io::Result<Option<Invalid>>,
) -> io::Result<Vec<String>> {
    let mut refused = Vec::new();
    let mut run = |case: Case| -> io::Result<Option<f64>> {
        let got = measure(bin, dir, &case, settings, sync, &settle)?;
        if got.is_none() {
            refused.push(format!("INVALID: {}: too few rounds count", case.name));
        }
        Ok(got)
    };
    let usual = [Backup::Off, Backup::SameDisk, Backup::Elsewhere];
    let pace = match part {
        Part::FirstBackup(pace) | Part::Steady(pace) => pace,
        Part::All => {
            let most = run(Case {
                name: "as many requests as it takes",
                pace: None,
                filled: None,
                backups: usual,
            })?;
            let Some(most) = most else {
                return Ok(refused);
            };
            println!("steady is {} requests/s", most / STEADY_PART);
            (most / STEADY_PART).round()
        }
    };
    let backups = match part {
        Part::FirstBackup(_) => [Backup::Off, Backup::SameDisk, Backup::EveryPath],
        Part::All | Part::Steady(_) => {
            run(Case {
                name: "steady",
                pace: Some(pace),
                filled: None,
                backups: usual,
            })?;
            usual
        }
    };
    let filled = dir.join("filled");
    fill(&filled, settings.rows)?;
    std::thread::sleep(settings.rest);
    run(Case {
        name: "steady, during the first backup",
        pace: Some(pace),
        filled: Some(&filled),
        backups,
    })?;
    std::fs::remove_dir_all(&filled)?;
    Ok(refused)
}
