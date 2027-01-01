//! Production IO: the one sanctioned boundary where ambient nondeterminism
//! enters the process (DESIGN.md §1). Everything the deny-list forbids
//! elsewhere is legal in this module and nowhere else — hence the module-wide
//! allow. Unix-only for now; Windows arrives when someone needs it.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use charpente_core::io::{
    Clock, Conn, Disk, Entropy, File, Instant, Listener, Net, ObjectDone, ObjectOp, ObjectStore,
    WallTime,
};

// ---------------------------------------------------------------- Clock

/// Monotonic time anchored at construction (normally: process start), and the
/// system's UTC time. A clone shares the origin.
#[derive(Clone)]
pub struct ProdClock {
    origin: std::time::Instant,
}

impl ProdClock {
    #[allow(clippy::new_without_default)]
    pub fn new() -> ProdClock {
        ProdClock {
            origin: std::time::Instant::now(),
        }
    }
}

impl Clock for ProdClock {
    fn now(&self) -> Instant {
        let nanos = u64::try_from(self.origin.elapsed().as_nanos())
            .expect("process uptime exceeds u64 nanos");
        Instant::from_nanos(nanos)
    }

    fn wall(&self) -> WallTime {
        let since = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("the system clock is before 1970-01-01 — set it before starting charpente");
        WallTime::from_nanos(u64::try_from(since.as_nanos()).expect("wall time exceeds u64 nanos"))
    }

    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

// ---------------------------------------------------------------- Entropy

/// OS entropy from /dev/urandom, opened once.
pub struct ProdEntropy {
    urandom: std::fs::File,
}

impl ProdEntropy {
    pub fn new() -> io::Result<ProdEntropy> {
        Ok(ProdEntropy {
            urandom: std::fs::File::open("/dev/urandom")?,
        })
    }
}

impl Entropy for ProdEntropy {
    fn fill(&self, buf: &mut [u8]) {
        (&self.urandom)
            .read_exact(buf)
            .expect("/dev/urandom read failed — the OS entropy source is broken");
    }
}

// ---------------------------------------------------------------- the filesystem seam

/// The filesystem calls `ProdDisk` and `FsObjectStore` make, one call per
/// method: production's are `std::fs`'s (`StdFs`), and a test swaps in a
/// model of what a power loss keeps (`CrashFs`, in this module's tests).
/// Every durability decision — which file and which directory is fsynced,
/// and in what order — is made above this line, so the model tests the code
/// production runs. A file is synced through the handle that wrote it: on
/// Linux a writeback error is reported to the descriptors open when it
/// happened, so a sync through a fresh descriptor could succeed over bytes
/// that were lost.
///
/// Why not `Disk`, for `FsObjectStore`: `Disk` has no rename, so a PUT
/// through it could not be atomic; its `open` creates, so a GET through it
/// would; and its names are a flat namespace whose `sync_dir` makes
/// everything under a prefix durable, so the simulator cannot express a
/// directory whose own entry was never synced — the shape both users of this
/// seam must defend against (DESIGN §1).
///
/// **What the model does not show.** It is the POSIX minimum, at its two
/// ends. At a power loss every unsynced byte is lost, and of the unsynced
/// changes to directories either all are lost or, where a test asks for it,
/// none: never torn, never a subset surviving, never reordered. So it finds
/// a missing or misplaced sync, and a name that is on the disk before its
/// bytes, not a bug that needs one unsynced change to survive without
/// another; the simulator's crash collapse explores those, for the core. And its
/// kernel is honest: a failed sync leaves the state pending and a later sync
/// makes it durable, so Linux marking pages clean after an fsync error
/// (DESIGN §2's EIO residual) is not modelled — the same limit as `SimDisk`.
///
/// `Sync` and the unwind-safety traits, not just `Send`: `ProdDisk` is public
/// and holds one, and it was `Send + Sync + UnwindSafe + RefUnwindSafe` when
/// it held only its root. The assertion after `ProdDisk` keeps it so.
trait Fs: Send + Sync + std::panic::UnwindSafe + std::panic::RefUnwindSafe {
    /// `mkdir(2)`: one level, whose parent must exist.
    fn create_dir(&self, dir: &Path) -> io::Result<()>;
    /// `Path::is_dir`: `false` on any error.
    fn is_dir(&self, path: &Path) -> bool;
    /// Opens `path` for reading and writing, creating it empty if absent.
    fn open_rw(&self, path: &Path) -> io::Result<Box<dyn File>>;
    /// Creates or truncates `path` for writing.
    fn create(&self, path: &Path) -> io::Result<Box<dyn File>>;
    /// Opens `path` for reading.
    fn open(&self, path: &Path) -> io::Result<Box<dyn File>>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// fsync of the directory itself, which makes its entries durable.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
    /// `(path, is a directory)` for every entry, in no particular order.
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<(PathBuf, bool)>>;
    fn remove_file(&self, path: &Path) -> io::Result<()>;
    /// `rmdir(2)`: the directory must be empty.
    fn remove_dir(&self, dir: &Path) -> io::Result<()>;
}

struct StdFs;

impl Fs for StdFs {
    fn create_dir(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir(dir)
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn open_rw(&self, path: &Path) -> io::Result<Box<dyn File>> {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)?;
        Ok(Box::new(ProdFile { file }))
    }

    fn create(&self, path: &Path) -> io::Result<Box<dyn File>> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        Ok(Box::new(ProdFile { file }))
    }

    fn open(&self, path: &Path) -> io::Result<Box<dyn File>> {
        let file = std::fs::File::open(path)?;
        Ok(Box::new(ProdFile { file }))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        // Same fsync-vs-F_FULLFSYNC caveat as ProdFile::sync — revisit both
        // together.
        std::fs::File::open(dir)?.sync_all()
    }

    fn read_dir(&self, dir: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
        let mut entries = Vec::new();
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            // ext4 has it at a volume's root, where only root can list it.
            if entry.file_name() == "lost+found" {
                continue;
            }
            entries.push((entry.path(), entry.file_type()?.is_dir()));
        }
        Ok(entries)
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        std::fs::remove_file(path)
    }

    fn remove_dir(&self, dir: &Path) -> io::Result<()> {
        std::fs::remove_dir(dir)
    }
}

/// Creates `root` when it is absent — and nothing above it. The highest
/// directory charpente syncs is the root's parent (`ProdDisk::new` at every
/// start, a store's first PUT), so a directory created above that would hold
/// an entry nothing ever syncs, and existing is not being durable: the boot
/// that created it may have died before anything synced it. So a root
/// whose parent is missing is refused by name, and the durability boundary
/// is the parent the operator made. `what` names the root ("data
/// directory", "bucket root"); `acked` names what rests on it. Answers
/// whether it made one.
fn create_root(fs: &dyn Fs, root: &Path, what: &str, acked: &str) -> io::Result<bool> {
    refuse_empty(root, what)?;
    match fs.create_dir(root) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let parent = parent_dir(root).expect(
                "only `/` and the empty path have no parent: `/` always exists, and the empty \
                 path was refused above",
            );
            Err(missing_parent(root, &parent, what, acked))
        }
        Err(_) if fs.is_dir(root) => Ok(false),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!(
                "the {what} \"{}\" cannot be created: {e} — check that path, and that its parent \
                 is a directory you can write",
                root.display()
            ),
        )),
    }
}

/// The empty path names no directory: `mkdir("")` is ENOENT and it has no
/// parent, so it is refused by name before anything reads it as one.
fn refuse_empty(root: &Path, what: &str) -> io::Result<()> {
    if root.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "the {what} path is empty — name the directory to use (a relative path is taken \
                 from the working directory)"
            ),
        ));
    }
    Ok(())
}

/// The refusal of a root whose parent is not an existing directory, worded
/// for a reader as well as a writer (`restore --from` reads a bucket). The
/// fix names provisioning, not a bare `mkdir -p`: a parent created and never
/// synced is the very entry charpente cannot vouch for (DESIGN §1).
fn missing_parent(root: &Path, parent: &Path, what: &str, acked: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!(
            "the {what} \"{}\" has no parent directory: \"{}\" is not an existing directory, and \
             charpente never creates a directory above the {what} — {acked} rests on every \
             directory entry above it, and charpente vouches only for the entries it creates and \
             fsyncs. Create \"{}\" when you provision the machine and make it durable before the \
             node starts (for example, run `sync` after creating it), or point at a {what} whose \
             parent exists",
            root.display(),
            parent.display(),
            parent.display()
        ),
    )
}

/// `std::fs::create_dir_all` bounded by `root`: creates `dir` and whatever
/// is missing between it and `root`, never `root` itself (its creator's
/// job, `create_root`) or anything above it. Answers whether it made any.
fn create_under(fs: &dyn Fs, root: &Path, dir: &Path) -> io::Result<bool> {
    assert!(
        dir.starts_with(root),
        "create_under: \"{}\" is not under the root \"{}\" — every path here comes from a \
         resolve that joins onto the root",
        dir.display(),
        root.display()
    );
    if dir == root {
        return Ok(false);
    }
    match fs.create_dir(dir) {
        Ok(()) => return Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(_) if fs.is_dir(dir) => return Ok(false),
        Err(e) => return Err(e),
    }
    let parent = dir
        .parent()
        .expect("a directory strictly under the root has a parent");
    create_under(fs, root, parent)?;
    match fs.create_dir(dir) {
        Ok(()) => Ok(true),
        Err(_) if fs.is_dir(dir) => Ok(true),
        Err(e) => Err(e),
    }
}

/// The directory holding `dir`'s own entry; `.` for a one-component
/// relative path, `None` for `/`.
fn parent_dir(dir: &Path) -> Option<PathBuf> {
    match dir.parent()? {
        p if p.as_os_str().is_empty() => Some(PathBuf::from(".")),
        p => Some(p.to_path_buf()),
    }
}

/// The directory holding `root`'s own entry: its parent, the highest
/// directory charpente creates an entry in, since it never creates above
/// the root (`create_root`). `ProdDisk::new` syncs it at every start; an
/// object's chain ends there (`FsObjectStore::sync_names`).
fn chain_end(root: &Path) -> PathBuf {
    parent_dir(root).unwrap_or_else(|| root.to_path_buf())
}

/// Whether a bucket root and a data directory are on one filesystem, by the
/// device numbers of the two directories. A bucket root that isn't there yet
/// is made in its parent, so that one counts.
///
/// `true` is sure: two filesystems mounted at once never share a number.
/// `false` isn't, for two filesystems can be on one disk (partitions, the
/// volumes of an APFS container, btrfs subvolumes, ZFS datasets), and a
/// directory that can't be asked is `false` too.
pub(crate) fn on_one_filesystem(bucket_root: &Path, data_dir: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |dir: &Path| std::fs::metadata(dir).ok().map(|m| m.dev());
    // The link itself, if it is one: a link to a disk that isn't mounted is
    // there, and no PUT makes a bucket in its place.
    let bucket = match std::fs::symlink_metadata(bucket_root) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => device(&chain_end(bucket_root)),
        _ => device(bucket_root),
    };
    bucket.is_some() && bucket == device(data_dir)
}

/// Fsyncs `dir` and every directory above it, up to and including `top`:
/// each holds the entry of the one below it, so a name under `dir` is
/// reachable after a power loss only once all of them are durable. The
/// whole chain on every call, never only what this process created: a
/// directory that a process which then died created, or that a call which
/// then failed created, exists without being durable, and nothing the next
/// process can see tells it from one that is. Existing is not being durable.
/// `owed` finishes the error's sentence: what waits on the chain, by whose
/// contract.
fn sync_up(fs: &dyn Fs, dir: &Path, top: &Path, owed: &str) -> io::Result<()> {
    let mut at = dir.to_path_buf();
    loop {
        sync_dir_named(fs, &at, owed)?;
        if at == top {
            return Ok(());
        }
        at = parent_dir(&at).filter(|p| *p != at).unwrap_or_else(|| {
            panic!(
                "sync_up: \"{}\" is not below \"{}\" — a sync chain climbs from a \
                 directory to one above it, and every chain here starts at or under the \
                 directory it stops at",
                dir.display(),
                top.display()
            )
        });
    }
}

fn sync_dir_named(fs: &dyn Fs, dir: &Path, owed: &str) -> io::Result<()> {
    fs.sync_dir(dir).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "could not fsync directory \"{}\" ({e}) — {owed}; check that directory's \
                 permissions and the disk under it",
                dir.display()
            ),
        )
    })
}

/// A file's fsync, failing with an error that says it was one: a bare EIO,
/// or EINVAL from a filesystem without fsync, out of a GET does not tell an
/// operator that a read runs a sync at all (hard rule 5).
fn sync_file_named(file: &dyn File, path: &Path, owed: &str) -> io::Result<()> {
    file.sync().map_err(|e| {
        io::Error::new(
            e.kind(),
            format!(
                "could not fsync object file \"{}\" ({e}) — {owed}; check the disk under the \
                 bucket, and that its filesystem supports fsync",
                path.display()
            ),
        )
    })
}

/// Removes `dir`, durably, when it is an empty directory or holds only the
/// lock file a `ProdDisk` left there, and answers whether it did: `restore`
/// takes back a destination it created when a refusal leaves it empty. The
/// emptiness is checked twice, here and by `rmdir` itself, and the lock is held
/// for it, so this never takes the lock file away from a process that has come
/// to use the directory. Durably, because `ProdDisk::new` fsynced the
/// directory's entry into its parent when it created it, and an unsynced
/// removal would let a power loss bring back a directory the operator never had.
pub(crate) fn remove_empty_dir(dir: &Path) -> io::Result<bool> {
    let _hold = Hold::take(dir)?;
    let lock = dir.join(LOCK_FILE);
    if StdFs.read_dir(dir)?.iter().any(|(path, _)| *path != lock) {
        return Ok(false);
    }
    StdFs.remove_file(&lock)?;
    remove_empty(&StdFs, dir)
}

fn remove_empty(fs: &dyn Fs, dir: &Path) -> io::Result<bool> {
    if !fs.read_dir(dir)?.is_empty() {
        return Ok(false);
    }
    fs.remove_dir(dir)?;
    sync_dir_named(fs, &chain_end(dir), REMOVED_OWED)?;
    Ok(true)
}

/// Why `remove_empty_dir` fsyncs the parent, for the error that names it.
const REMOVED_OWED: &str = "a removed directory stays removed across a power loss only once the \
                            directory that held it has been fsynced";

// ---------------------------------------------------------------- one process per data directory

/// The file in a data directory that the process using it holds locked
/// (`flock(2)`). Not the directory itself: on NFS an exclusive lock needs a
/// file that is open for writing. It stays when the process ends, unlocked, and
/// only `remove_empty_dir` removes one: a lock is on the file and not on its
/// name, so whoever finds the name gone makes a second one.
const LOCK_FILE: &str = "charpente.lock";

/// What the name of a file begins with that a release after this one leaves in
/// its data directory. The rest is the number of its format, and no release
/// that writes such a file has a number this one could read.
const FORMAT_FILE: &str = "charpente.format.";

/// Before anything reads the store or the log: this release would take a log
/// frame that it doesn't know for a torn tail and cut the log there.
fn refuse_a_newer_release(fs: &dyn Fs, root: &Path) -> io::Result<()> {
    let mut names: Vec<String> = fs
        .read_dir(root)
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "cannot list the data directory \"{}\" ({e}). Fix: make it readable for this \
                     user",
                    root.display()
                ),
            )
        })?
        .into_iter()
        .filter_map(|(path, _)| Some(path.file_name()?.to_string_lossy().into_owned()))
        .filter(|name| name.starts_with(FORMAT_FILE))
        .collect();
    names.sort(); // one text, whatever order the filesystem has
    if names.is_empty() {
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        format!(
            "the data directory \"{}\" was written by a newer release than this one, charpente \
             {}: it holds {}. Don't remove that: this release would then start, and could cut off \
             the end of the log. Nothing was changed. Fix: start the release that wrote it. To go \
             back to this one, use the copy you made before the upgrade, in a directory of its \
             own. For a restore, name another directory",
            root.display(),
            env!("CARGO_PKG_VERSION"),
            names.join(" and ")
        ),
    ))
}

/// This process's hold on one data directory. Every `ProdDisk` on it has one,
/// and every file one opened: a replicated node has two disks on its directory,
/// and redb writes the store a last time when it is dropped, after the log and
/// its disk.
struct Hold {
    /// The lock file's device and inode, which two paths to one directory share.
    at: (u64, u64),
}

/// The locks this process holds, and how many `Hold`s are on each. `flock`
/// takes a second open of one file for a stranger, in one process too.
static HELD: Mutex<BTreeMap<(u64, u64), (std::fs::File, usize)>> = Mutex::new(BTreeMap::new());

fn held() -> MutexGuard<'static, BTreeMap<(u64, u64), (std::fs::File, usize)>> {
    HELD.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Hold {
    /// Refuses at once if another process has the directory, and waits for
    /// nothing: the kernel frees a dead process's lock before its parent learns
    /// of the death, so what is locked here is in use.
    fn take(root: &Path) -> io::Result<Hold> {
        use std::os::unix::fs::MetadataExt;
        let path = root.join(LOCK_FILE);
        let cannot = |e: io::Error| {
            io::Error::new(
                e.kind(),
                format!(
                    "cannot lock \"{}\" ({e}), so charpente can't tell whether another process \
                     uses the data directory, and two would each lose writes that the other \
                     acknowledged. Fix: make that file writable for this user, or put the data \
                     directory on a filesystem with file locks (flock), such as a local disk",
                    path.display()
                ),
            )
        };
        let found = |m: std::fs::Metadata| (m.dev(), m.ino());
        let mut held = held();
        loop {
            if let Ok(at) = std::fs::metadata(&path).map(found)
                && let Some((_, holds)) = held.get_mut(&at)
            {
                *holds += 1;
                return Ok(Hold { at });
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path)
                .map_err(cannot)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(io::Error::new(
                        io::ErrorKind::ResourceBusy,
                        format!(
                            "the data directory \"{}\" is in use by another process, and two would \
                             each lose writes that the other acknowledged. Fix: stop that process \
                             and start again. On this machine `lsof \"{}\"` names it; a directory \
                             on a network filesystem can also be in use on another one",
                            root.display(),
                            path.display()
                        ),
                    ));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(cannot(e)),
            }
            let at = file.metadata().map(found).map_err(cannot)?;
            // `remove_empty_dir` may have taken the file away after this opened it.
            if std::fs::metadata(&path)
                .map(found)
                .is_ok_and(|now| now == at)
            {
                held.insert(at, (file, 1));
                return Ok(Hold { at });
            }
        }
    }
}

impl Clone for Hold {
    fn clone(&self) -> Hold {
        held().get_mut(&self.at).expect("a live hold").1 += 1;
        Hold { at: self.at }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let mut held = held();
        let (_, holds) = held.get_mut(&self.at).expect("a live hold");
        *holds -= 1;
        if *holds == 0 {
            let (file, _) = held.remove(&self.at).expect("found above");
            // Not left to the close: a child process that this one is starting
            // has a copy of the descriptor until it runs its own program.
            let _ = file.unlock();
        }
    }
}

/// A file of a held data directory.
struct HeldFile {
    file: Box<dyn File>,
    _hold: Hold,
}

impl File for HeldFile {
    fn len(&self) -> io::Result<u64> {
        self.file.len()
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.file.read_at(offset, out)
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.file.write_at(offset, data)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }

    fn sync(&self) -> io::Result<()> {
        self.file.sync()
    }
}

// ---------------------------------------------------------------- Disk

/// Why `ProdDisk::new` fsyncs the data directory's parent, for the error
/// that names it.
const START_OWED: &str = "the data directory's own entry lives there, and charpente fsyncs it at \
                          every start, before anything is acknowledged, because no barrier \
                          reaches above the data directory";

/// What an unsynced directory costs a `Disk` name, for the error that names
/// it.
const DISK_OWED: &str = "a name is durable only once the directory holding it and every \
                         directory above it, up to the data directory, have been fsynced \
                         (Disk::sync_dir's contract)";

/// Files under a root directory, the node's data directory. The trait's flat
/// names may contain `/`, which maps to subdirectories created on demand.
///
/// **Directory entries.** A name survives a power loss only once the
/// directory holding it has been fsynced, and that directory's own entry in
/// its parent, and so on up: a power loss that drops `wal`'s entry in the
/// data directory drops every segment under it, synced or not. Each entry
/// has one sync that carries it:
/// - a name under the data directory: the barrier. `sync_dir(prefix)`
///   fsyncs every directory a name starting with `prefix` sits in, then
///   every directory above them up to and including the data directory.
///   The whole chain on every barrier, not only what the barrier's own call
///   created: a boot that created a directory and then failed or died
///   before syncing it leaves one that exists without being durable, and
///   the next boot cannot tell it from one that is. `open` creates
///   directories and syncs nothing, because `Disk`'s contract makes a name
///   durable at the barrier, not at the create.
/// - the data directory's own entry, in its parent: `new`, which fsyncs the
///   parent at every start, whichever boot created the data directory and
///   before anything can be acknowledged. No barrier reaches above the data
///   directory, and none creates it.
/// - the parent's own entry, and everything above it: the operator's.
///
/// **The data directory's parent is the boundary.** `new` creates the data
/// directory when it is absent and nothing above it: a data directory whose
/// parent does not exist is refused by name, with the fix (create the
/// parent when the machine is provisioned and make it durable, or point at
/// a data directory whose parent exists). Every
/// directory the node creates is then at or below the data directory, so
/// every entry it creates is carried by a barrier or by the start sync,
/// whichever boot created it. Fsyncing a directory means opening it, so a
/// parent the node cannot read stops the start there, by name, rather than
/// at the app's first barrier.
///
/// Until 2026-10-01 a barrier fsynced only the one directory holding its
/// prefix, and nothing synced a created directory into its parent. On a
/// fresh node the store's creation syncs the data directory before `wal/`
/// exists, so every write acknowledged before the first checkpoint rested
/// on a `wal` entry the next power loss dropped. `SimDisk` could not show
/// it: its names are flat, so a barrier there makes every name under the
/// prefix durable at any depth, which is the contract as written. Held by
/// the filesystem model in this module's tests (`CrashFs`): one pin per
/// sync, and a power cut after every filesystem call of a fresh node's boot
/// and first writes. Until the same day `new` also created every missing
/// directory above the data directory, whose entries no barrier reached and
/// which a boot that failed before syncing them left for the next boot to
/// trust; it now refuses that path instead.
///
/// **One process.** `new` locks the data directory for this process and refuses
/// one that another process has, before it reads or writes anything in it. The
/// lock goes with the last `ProdDisk` on the directory and the last file one
/// opened, or with the process, however that ends. Two processes would each
/// append to the log from where they found it, over each other's acknowledged
/// writes. That a process opens one directory twice is not refused: a
/// replicated node has to.
pub struct ProdDisk {
    root: PathBuf,
    fs: Box<dyn Fs>,
    /// `None` only over the crash model, in this module's tests.
    hold: Option<Hold>,
}

// `ProdDisk` is public: losing an auto trait is an API change, and the
// compiler only reports it to a caller that happens to need the trait.
const _: fn() = || {
    fn auto_traits<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    auto_traits::<ProdDisk>();
};

impl ProdDisk {
    pub fn new(root: impl Into<PathBuf>) -> io::Result<ProdDisk> {
        let mut disk = ProdDisk::over(root.into(), Box::new(StdFs))?;
        disk.hold = Some(Hold::take(&disk.root)?);
        refuse_a_newer_release(&*disk.fs, &disk.root)?;
        Ok(disk)
    }

    /// `new` over any filesystem: the crash model, in this module's tests.
    fn over(root: PathBuf, fs: Box<dyn Fs>) -> io::Result<ProdDisk> {
        create_root(&*fs, &root, "data directory", "an acknowledged write")?;
        // The data directory's own entry: this sync is the only one that
        // carries it, whichever boot created it (barriers stop at the data
        // directory). A parent the node cannot open fails here, under the
        // start-up line, not inside the app's first barrier.
        sync_dir_named(&*fs, &chain_end(&root), START_OWED)?;
        Ok(ProdDisk {
            root,
            fs,
            hold: None,
        })
    }

    fn resolve(&self, path: &str) -> io::Result<PathBuf> {
        assert!(
            !path.is_empty()
                && !path.starts_with('/')
                && !path
                    .split('/')
                    .any(|c| c == "." || c == ".." || c.is_empty()),
            "Disk paths are relative flat names like \"wal/000001.log\" — got \"{path}\""
        );
        Ok(self.root.join(path))
    }
}

impl Disk for ProdDisk {
    fn open(&self, path: &str) -> io::Result<Box<dyn File>> {
        let full = self.resolve(path)?;
        if let Some(parent) = full.parent() {
            create_under(&*self.fs, &self.root, parent)?; // `sync_dir`'s to make durable
        }
        let file = self.fs.open_rw(&full)?;
        Ok(match self.hold.clone() {
            Some(_hold) => Box::new(HeldFile { file, _hold }),
            None => file,
        })
    }

    fn remove(&self, path: &str) -> io::Result<()> {
        self.fs.remove_file(&self.resolve(path)?)
    }

    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        let mut stack = vec![self.root.clone()];
        while let Some(dir) = stack.pop() {
            for (path, is_dir) in self.fs.read_dir(&dir)? {
                if is_dir {
                    stack.push(path);
                } else {
                    let name = path
                        .strip_prefix(&self.root)
                        .expect("walked entries live under the root")
                        .to_string_lossy()
                        .into_owned();
                    if name.starts_with(prefix) && name != LOCK_FILE {
                        names.push(name);
                    }
                }
            }
        }
        names.sort(); // callers must never see filesystem enumeration order
        Ok(names)
    }

    fn sync_dir(&self, prefix: &str) -> io::Result<()> {
        // Prefixes are flat names ("wal/", or "" for the root). The names
        // starting with one live in the directory holding the prefix's last
        // component and in any directory below it whose own name starts
        // with the prefix; every directory above them holds an entry on
        // their path. All of them, or a name the contract calls durable is
        // not.
        let dir = match prefix.rfind('/') {
            Some(i) => self.root.join(&prefix[..i]),
            None => self.root.clone(),
        };
        create_under(&*self.fs, &self.root, &dir)?;
        let mut below = vec![dir.clone()];
        while let Some(at) = below.pop() {
            for (path, is_dir) in self.fs.read_dir(&at)? {
                let name = path
                    .strip_prefix(&self.root)
                    .expect("walked entries live under the root")
                    .to_string_lossy()
                    .into_owned();
                if is_dir && name.starts_with(prefix) {
                    sync_dir_named(&*self.fs, &path, DISK_OWED)?;
                    below.push(path);
                }
            }
        }
        // Up to the data directory and no further: its own entry, in its
        // parent, is `new`'s to sync, at every start and before anything
        // can be acknowledged.
        sync_up(&*self.fs, &dir, &self.root, DISK_OWED)
    }
}

struct ProdFile {
    file: std::fs::File,
}

impl File for ProdFile {
    fn len(&self) -> io::Result<u64> {
        Ok(self.file.metadata()?.len())
    }

    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        std::os::unix::fs::FileExt::read_exact_at(&self.file, out, offset)
    }

    fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        std::os::unix::fs::FileExt::write_all_at(&self.file, data, offset)
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.file.set_len(len)
    }

    fn sync(&self) -> io::Result<()> {
        // sync_all: on macOS this is F_FULLFSYNC — plain fsync there does not
        // reach the platter and the durability contract would be a lie.
        self.file.sync_all()
    }
}

// ---------------------------------------------------------------- Net

/// TCP with the trait's message framing: every message travels as
/// `[len: u32 le][bytes]`. Sockets are non-blocking to match the poll-shaped
/// trait; send spins briefly on a full kernel buffer.
#[non_exhaustive]
pub struct ProdNet;

impl ProdNet {
    /// The one way to make one outside this crate, so that the fence can name
    /// it: clippy does not report a unit struct written as a value.
    #[allow(clippy::new_without_default)]
    pub fn new() -> ProdNet {
        ProdNet
    }
}

impl Net for ProdNet {
    fn listen(&self, addr: &str) -> io::Result<Box<dyn Listener>> {
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        Ok(Box::new(ProdListener { listener }))
    }

    fn connect(&self, addr: &str) -> io::Result<Box<dyn Conn>> {
        let stream = std::net::TcpStream::connect(addr)?;
        ProdConn::new(stream).map(|c| Box::new(c) as Box<dyn Conn>)
    }
}

struct ProdListener {
    listener: std::net::TcpListener,
}

impl Listener for ProdListener {
    fn accept(&self) -> io::Result<Option<Box<dyn Conn>>> {
        match self.listener.accept() {
            Ok((stream, _)) => ProdConn::new(stream).map(|c| Some(Box::new(c) as Box<dyn Conn>)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn local_addr(&self) -> String {
        self.listener
            .local_addr()
            .expect("bound listener has an address")
            .to_string()
    }
}

struct ProdConn {
    stream: std::net::TcpStream,
    /// Bytes read off the stream but not yet returned as a whole message.
    inbox: RefCell<Vec<u8>>,
    /// Set once the stream reports EOF.
    peer_closed: std::cell::Cell<bool>,
}

impl ProdConn {
    fn new(stream: std::net::TcpStream) -> io::Result<ProdConn> {
        stream.set_nonblocking(true)?;
        stream.set_nodelay(true)?;
        Ok(ProdConn {
            stream,
            inbox: RefCell::new(Vec::new()),
            peer_closed: std::cell::Cell::new(false),
        })
    }
}

impl Conn for ProdConn {
    fn send(&self, data: &[u8]) -> io::Result<()> {
        let mut frame = Vec::with_capacity(4 + data.len());
        frame.extend_from_slice(
            &(u32::try_from(data.len()).expect("message exceeds u32 length")).to_le_bytes(),
        );
        frame.extend_from_slice(data);
        let mut written = 0;
        while written < frame.len() {
            match (&self.stream).write(&frame[written..]) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => written += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn recv(&self, out: &mut [u8]) -> io::Result<Option<usize>> {
        let mut inbox = self.inbox.borrow_mut();
        // Drain whatever the socket has, without blocking.
        let mut chunk = [0u8; 16 * 1024];
        while !self.peer_closed.get() {
            match (&self.stream).read(&mut chunk) {
                Ok(0) => self.peer_closed.set(true),
                Ok(n) => inbox.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        if inbox.len() < 4 {
            return Ok(if self.peer_closed.get() && inbox.is_empty() {
                Some(0)
            } else {
                None
            });
        }
        let len = u32::from_le_bytes(inbox[0..4].try_into().expect("sliced 4 bytes")) as usize;
        if inbox.len() < 4 + len {
            return Ok(None); // message still in flight
        }
        assert!(
            out.len() >= len,
            "recv buffer ({}) smaller than message ({len}) — size the buffer to the protocol's largest message",
            out.len()
        );
        out[..len].copy_from_slice(&inbox[4..4 + len]);
        inbox.drain(..4 + len);
        Ok(Some(len))
    }

    fn peer_addr(&self) -> String {
        self.stream
            .peer_addr()
            .map_or_else(|_| "<disconnected>".to_string(), |a| a.to_string())
    }
}

// ---------------------------------------------------------- ObjectStore

/// The suffix a PUT writes through before renaming into place. Reserved:
/// a caller key ending in it would be indistinguishable from another key's
/// crash residue, so `start` refuses one rather than letting the two
/// namespaces overlap.
const TMP_SUFFIX: &str = ".tmp";

/// Why a PUT fsyncs its temp file, for the error that names it.
const PUT_FILE_OWED: &str = "an acknowledged PUT must be durable, so its bytes are fsynced \
                             before the rename that names them (ObjectStore's contract)";

/// Why a GET or LIST fsyncs an object file, for the error that names it.
const READ_FILE_OWED: &str = "an object a GET or LIST returns must be durable first, so reading \
                              it runs this fsync (ObjectStore's contract)";

/// The file in the bucket root by which a running store knows its bucket
/// again (`FsObjectStore::same_bucket`). Only its name counts: `touch` makes
/// as good a one.
const BUCKET_MARK: &str = "charpente-bucket.mark";

/// For whoever finds it.
const BUCKET_MARK_TEXT: &[u8] = b"charpente looks for this file before and after every operation, \
so that it never takes the directory an unmounted disk leaves behind for this bucket. Keep it \
with the bucket.\n";

/// Whether this store has seen the bucket's mark, and where it came from.
#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Unseen,
    /// This store made it, at the first PUT to a bucket without one.
    Made,
    Found,
}

/// The shape of an `ObjectStore` key, and so of an archive's prefix: `launch`
/// refuses an operator's by name rather than letting it reach the assert.
pub(crate) fn is_flat_name(key: &str) -> bool {
    !key.split('/')
        .any(|c| c == "." || c == ".." || c.is_empty())
        && key.split('/').next() != Some(BUCKET_MARK)
}

/// What an unsynced directory costs an object, for the error that names it.
const OBJECT_OWED: &str = "an object is durable only once every directory from the bucket \
                           root's parent down to it has been fsynced (ObjectStore's contract)";

/// Objects as files under a root directory — the first non-simulator
/// `ObjectStore`, and the one v1 ships (archive spec §1 ruling 4: no S3
/// client yet). Keys map to paths, `/` to subdirectories, exactly as
/// `ProdDisk` maps its flat names.
///
/// **Completions are immediate**: `start` records the op and does no IO;
/// `poll` does the whole operation and always returns `Some` on its first
/// call. Spec §4b's 10,000-poll bound therefore never counts past 1 against
/// this store. That is a property of THIS impl, not of the trait — a store
/// with real network latency will need the bound to become a deadline.
///
/// **How the contract is honoured, and what it costs here.** The trait owes
/// two things: a PUT is atomic, and an object a GET or LIST returns, like an
/// acknowledged PUT, is durable. A real object store gives the second for
/// free; a filesystem does not, because an object here is a directory entry
/// and directory entries are page cache until fsynced. `rename(2)` is atomic
/// against a process dying, but neither the renamed file's bytes nor any
/// entry on the path to it is durable against a power loss until fsynced.
///
/// So a PUT writes `<key>.tmp`, fsyncs it, renames it onto `<key>` and
/// fsyncs directories. For `p/7/snapshot/T/0`, this is what a power loss
/// takes without each fsync:
///
/// | fsync of | without it, a power loss takes | needed |
/// |---|---|---|
/// | the temp file, before the rename | the object's bytes: the key holds zeros | at every PUT |
/// | `p/7/snapshot/T` | the object's name | at every PUT |
/// | `p/7/snapshot` | the entry `T`, and every object of that table | until it is durable |
/// | `p/7` | the entry `snapshot` | until it is durable |
/// | `p` | the entry `7`, a whole generation | until it is durable |
/// | the bucket root | the entry `p`, and the bucket's mark | until it is durable |
/// | the root's parent | the bucket's own entry | until it is durable |
///
/// Only the first two protect something that this PUT writes. The entries
/// further up are written once, when their directory is made, and a new
/// object doesn't change them. So once this store has fsynced the whole chain
/// (`sync_up`), it remembers its directories (`settled`), and from then on a
/// PUT into one of them fsyncs the object and that directory.
///
/// What it remembers is what it has fsynced itself, never what it finds:
/// another process, or a PUT of its own that then failed, leaves directories
/// that exist and are not durable. Existing is not being durable. It forgets
/// everything when a PUT makes a directory or the mark, because one that was
/// settled may have been removed in between, and when any operation fails,
/// because that one may have made a directory first. A PUT creates the
/// bucket root when it is absent and nothing above it, so every directory it
/// creates is on that chain: a bucket root whose parent does not exist is
/// refused by name when the store is built and again on every PUT, as
/// `ProdDisk` refuses a data directory.
///
/// What it can't notice: somebody else removes a directory while this store
/// runs and makes it again, as a copy, by hand, or through a second store's
/// PUT that then fails, and doesn't fsync it. A power loss soon after can
/// then take it, with what this store has PUT in it since. Charpente never
/// does that alone: it removes no directory of a bucket.
///
/// A GET and a LIST sync before they return (DESIGN §2's "readable is not
/// durable", one layer up): a GET fsyncs the object and its directories as a
/// PUT does, a LIST every directory it walks, every object it lists and the
/// root's parent. Without that, a PUT that failed after its rename — not
/// acknowledged, and so never retried by a process that died — is readable
/// from the page cache by the next process, which can act on an object the
/// next power loss takes away (an archive adopting a manifest the bucket
/// then loses).
///
/// **Which directory it is.** A disk that is unmounted leaves an empty
/// directory under the same path, where a PUT succeeds and a GET finds
/// nothing, and what was written there is hidden once the disk is back. An
/// archive that believed those answers would name objects the bucket doesn't
/// have, or delete the generation its manifest still names. So the first PUT
/// leaves a file in the bucket root (`BUCKET_MARK`), and a store that has
/// seen it looks for it before and after every operation and refuses a root
/// without it, with an error no caller can take for an absent object. It is
/// made at a PUT and never at a read, because an archive PUTs nothing until
/// it has accepted what the bucket holds. A disk that goes and returns within
/// one operation is not noticed.
///
/// The cost is two fsyncs per operation, and one more per directory level
/// where the chain isn't settled. Held by the crash model in this module's
/// tests (`CrashFs`): a power cut after every filesystem call of a workload,
/// a failure of every call in one store's life, and one pin per sync above. A DELETE is not made
/// durable — the trait owes nothing for one, and a power loss may bring a
/// deleted object back.
pub struct FsObjectStore {
    root: PathBuf,
    fs: Box<dyn Fs>,
    /// One operation in flight at a time (the trait's own words). `RefCell`,
    /// not `Mutex`: `ObjectStore` requires only `Send`, and `RefCell<T>` is
    /// `Send` whenever `T` is.
    in_flight: RefCell<Option<ObjectOp>>,
    mark: Cell<Mark>,
    /// Directories whose whole chain of entries, from the root's parent down,
    /// this store has fsynced. A new generation makes directories and so
    /// empties it, which keeps it small.
    settled: RefCell<BTreeSet<PathBuf>>,
}

impl FsObjectStore {
    /// The bucket root. Not created here — a store pointed at an absent
    /// directory answers `NotFound` for a `Get` and an empty `List`, which
    /// is what an empty bucket looks like. A PUT creates the root, and the
    /// directories under it a key needs, but never the root's parent, so a
    /// root whose parent is not an existing directory, or an empty path, is
    /// refused here, by name, and nothing is created. Here and not only at
    /// the first PUT: an archive reads a missing root as a fresh bucket, and
    /// absorbs a refused PUT like any failed one, so a node whose store was
    /// built over a missing parent would run with no backup and no line on
    /// stderr. Every PUT still refuses one, for a parent removed later.
    pub fn new(root: impl Into<PathBuf>) -> io::Result<FsObjectStore> {
        let root = root.into();
        refuse_empty(&root, "bucket root")?;
        if let Some(parent) = parent_dir(&root)
            && !StdFs.is_dir(&parent)
        {
            return Err(missing_parent(
                &root,
                &parent,
                "bucket root",
                "an acknowledged PUT",
            ));
        }
        Ok(FsObjectStore {
            root,
            fs: Box::new(StdFs),
            in_flight: RefCell::new(None),
            mark: Cell::new(Mark::Unseen),
            settled: RefCell::default(),
        })
    }

    /// Over the crash model, and without `new`'s check: a model pin stands
    /// for a parent removed after the store was built.
    #[cfg(test)]
    fn with_fs(root: impl Into<PathBuf>, fs: Box<dyn Fs>) -> FsObjectStore {
        FsObjectStore {
            root: root.into(),
            fs,
            in_flight: RefCell::new(None),
            mark: Cell::new(Mark::Unseen),
            settled: RefCell::default(),
        }
    }

    /// Refuses a root without the mark this store has seen there: it isn't
    /// the bucket, or can't be told from one that isn't.
    fn same_bucket(&self) -> io::Result<()> {
        refuse_empty(&self.root, "bucket root")?;
        let path = self.root.join(BUCKET_MARK);
        match (self.fs.open(&path), self.mark.get()) {
            (Ok(_), Mark::Unseen) => self.mark.set(Mark::Found),
            (Ok(_), _) | (Err(_), Mark::Unseen) => {}
            (Err(e), mark) if e.kind() == io::ErrorKind::NotFound => {
                return Err(self.without_its_mark(&path, mark));
            }
            (Err(e), _) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!(
                        "could not look for the bucket's mark \"{}\": {e}",
                        path.display()
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Never `NotFound`, which says that an object isn't there. And a root
    /// that holds other files may well be the bucket, so that text doesn't
    /// say the disk is gone.
    fn without_its_mark(&self, path: &Path, mark: Mark) -> io::Error {
        let root = self.root.display();
        let path = path.display();
        if self.fs.read_dir(&self.root).map_or(true, |e| e.is_empty()) {
            return io::Error::other(format!(
                "the bucket root \"{root}\" is empty or gone, and this process has used a bucket \
                 there. Check that its disk is mounted. Nothing is written there meanwhile, and \
                 work goes on by itself once the bucket is back. If it is mounted and really is \
                 empty, restart this process"
            ));
        }
        // A mark this process made says where its first PUT went. If the
        // disk was away just then, that PUT is not in this bucket, and
        // going on would leave a hole. A new process starts from what the
        // bucket holds.
        let fix = if mark == Mark::Found {
            format!("put the mark back with `touch \"{path}\"`, and work goes on by itself")
        } else {
            "restart this process, whose next upload makes the mark again".to_string()
        };
        io::Error::other(format!(
            "the file \"{path}\" is gone, by which this process knows its bucket, while \
             \"{root}\" still holds other files. Nothing is written there until it is back. Check \
             that they are this bucket's. If so, {fix}"
        ))
    }

    /// Keys are relative flat names like `"bucket/00…01/segments/00…07.log"`.
    /// Asserted, not error-returned: a malformed key is a caller bug, the
    /// same judgement `ProdDisk::resolve` and `ObjectStore::start`'s
    /// in-flight check already make.
    fn resolve(&self, key: &str) -> PathBuf {
        assert!(
            is_flat_name(key),
            "ObjectStore keys are relative flat names like \"bucket/gen/segments/1.log\" — got \"{key}\""
        );
        assert!(
            !key.ends_with(TMP_SUFFIX),
            "ObjectStore key \"{key}\" ends in \"{TMP_SUFFIX}\", which FsObjectStore reserves \
             for the temp file every atomic PUT renames from — pick another key"
        );
        self.root.join(key)
    }

    fn put(&self, key: &str, data: &[u8]) -> io::Result<()> {
        let path = self.resolve(key);
        let parent = path
            .parent()
            .expect("resolve joins onto the root, so there is always a parent");
        let mut made = create_root(&*self.fs, &self.root, "bucket root", "an acknowledged PUT")?;
        if self.mark.get() == Mark::Unseen {
            // Not synced here: its name is all that counts, and `sync_names`
            // makes that durable before this PUT is acknowledged.
            let mark = self.fs.create(&self.root.join(BUCKET_MARK))?;
            self.mark.set(Mark::Made);
            mark.write_at(0, BUCKET_MARK_TEXT)?;
            made = true;
        }
        made |= create_under(&*self.fs, &self.root, parent)?;
        if made {
            self.settled.borrow_mut().clear();
        }
        let tmp = path.with_file_name(format!(
            "{}{TMP_SUFFIX}",
            path.file_name()
                .expect("resolve rejects empty components")
                .to_string_lossy()
        ));
        let file = self.fs.create(&tmp)?;
        file.write_at(0, data)?;
        // Before the rename: the name must never point at bytes that are not
        // on the platter yet.
        sync_file_named(&*file, &tmp, PUT_FILE_OWED)?;
        drop(file);
        self.fs.rename(&tmp, &path)?;
        // After the rename: the directory entry that makes the object exist
        // is itself a write, and so is every entry on the path down to it.
        self.sync_names(parent)
    }

    /// Makes every name in `dir` durable, and `dir`'s own path down from the
    /// root's parent unless this store has done that already (`settled`).
    fn sync_names(&self, dir: &Path) -> io::Result<()> {
        if self.settled.borrow().contains(dir) {
            return sync_dir_named(&*self.fs, dir, OBJECT_OWED);
        }
        sync_up(&*self.fs, dir, &chain_end(&self.root), OBJECT_OWED)?;
        let chain = dir.ancestors().take_while(|d| d.starts_with(&self.root));
        self.settled.borrow_mut().extend(chain.map(PathBuf::from));
        Ok(())
    }

    fn get(&self, key: &str) -> io::Result<Vec<u8>> {
        let path = self.resolve(key);
        let file = match self.fs.open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    format!("no object at key \"{key}\""),
                ));
            }
            Err(e) => return Err(e),
        };
        // Readable is not durable (DESIGN §2): a PUT that failed after its
        // rename leaves an object only the page cache holds, and the process
        // reading it may not be the one that wrote it. Sync, then read.
        sync_file_named(&*file, &path, READ_FILE_OWED)?;
        let mut bytes = vec![0; usize::try_from(file.len()?).expect("an object fits in memory")];
        file.read_at(0, &mut bytes)?;
        self.sync_names(path.parent().expect("resolve joins onto the root"))?;
        Ok(bytes)
    }

    /// Every key under `prefix`, sorted — never filesystem enumeration
    /// order, the same rule `Disk::list` follows. A missing root is an empty
    /// bucket, not an error. The bucket's mark and temp files a crashed PUT
    /// left behind are not objects and are never listed.
    ///
    /// **Walks the whole bucket; `prefix` is a post-filter on the assembled
    /// key, not a descent.** So one LIST is O(objects in the bucket), in
    /// reads and in fsyncs: every directory it walks and every object it
    /// lists is synced before the list is returned, and the root's parent
    /// too, so each listed key is durable down its whole path. Correct, and
    /// deliberate for v1 — a prefix here is an arbitrary key substring, not
    /// a path component, so descending into `root.join(prefix)` would answer
    /// a different question — and no product path LISTs today (the archive
    /// and restore name every object they read). It is the first thing to
    /// change if a bucket ever holds many generations.
    fn list(&self, prefix: &str) -> io::Result<Vec<String>> {
        let mut keys = Vec::new();
        let mut stack = vec![self.root.clone()];
        let mut walked = false;
        while let Some(dir) = stack.pop() {
            let entries = match self.fs.read_dir(&dir) {
                Ok(e) => e,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            walked = true;
            sync_dir_named(&*self.fs, &dir, OBJECT_OWED)?;
            for (path, is_dir) in entries {
                if is_dir {
                    stack.push(path);
                    continue;
                }
                let key = path
                    .strip_prefix(&self.root)
                    .expect("walked entries live under the root")
                    .to_string_lossy()
                    .into_owned();
                if key == BUCKET_MARK {
                    continue;
                }
                if !key.ends_with(TMP_SUFFIX) && key.starts_with(prefix) {
                    sync_file_named(&*self.fs.open(&path)?, &path, READ_FILE_OWED)?;
                    keys.push(key);
                }
            }
        }
        if walked && let Some(parent) = parent_dir(&self.root) {
            sync_dir_named(&*self.fs, &parent, OBJECT_OWED)?;
        }
        keys.sort();
        Ok(keys)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        match self.fs.remove_file(&self.resolve(key)) {
            // Deleting what is not there is not a failure — the archive's
            // retry paths and `SimObjectStore` both rely on it.
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

impl ObjectStore for FsObjectStore {
    fn start(&self, op: ObjectOp) -> io::Result<()> {
        // Key shape is validated HERE as well as at use: `start` is where
        // the caller's bug is, and a `List` never resolves a path at all.
        match &op {
            ObjectOp::Put { key, .. } | ObjectOp::Get { key } | ObjectOp::Delete { key } => {
                let _ = self.resolve(key);
            }
            ObjectOp::List { .. } => {}
        }
        assert!(
            self.in_flight.borrow().is_none(),
            "ObjectStore::start called with an operation already in flight — \
             poll to completion before starting another (archive spec §1)"
        );
        *self.in_flight.borrow_mut() = Some(op);
        Ok(())
    }

    fn poll(&self) -> Option<io::Result<ObjectDone>> {
        let op = self.in_flight.borrow_mut().take()?;
        let (verb, key) = match &op {
            ObjectOp::Put { key, .. } => ("PUT", key.clone()),
            ObjectOp::Get { key } => ("GET", key.clone()),
            ObjectOp::List { prefix } => ("LIST", prefix.clone()),
            ObjectOp::Delete { key } => ("DELETE", key.clone()),
        };
        let done = self.same_bucket().and_then(|()| {
            let done = match op {
                ObjectOp::Put { key, data } => self.put(&key, &data).map(|()| ObjectDone::Put),
                ObjectOp::Get { key } => self.get(&key).map(ObjectDone::Get),
                ObjectOp::List { prefix } => self.list(&prefix).map(ObjectDone::List),
                ObjectOp::Delete { key } => self.delete(&key).map(|()| ObjectDone::Delete),
            };
            // Before the answer is believed, a failure included: "no such
            // object" from another directory says nothing about this bucket.
            self.same_bucket()?;
            done
        });
        if done.is_err() {
            self.settled.borrow_mut().clear();
        }
        Some(done.map_err(|e| named(&e, verb, &key)))
    }
}

/// Hard rule 5 at the IO boundary: an `EACCES` on its own names neither the
/// operation nor the key an operator has to go and look at. `NotFound` from
/// `get` is already phrased for the caller and passes through unchanged.
fn named(e: &io::Error, op: &str, key: &str) -> io::Error {
    if e.kind() == io::ErrorKind::NotFound && op == "GET" {
        return io::Error::new(e.kind(), e.to_string());
    }
    io::Error::new(e.kind(), format!("object {op} \"{key}\" failed: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prod_clock_wall_reads_unix_epoch_nanos() {
        let want = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos() as u64;
        let got = ProdClock::new().wall().as_nanos();
        assert!(got.abs_diff(want) < 5_000_000_000, "{got} vs {want}");
    }

    fn temp_root(tag: &str) -> PathBuf {
        let mut suffix = [0u8; 8];
        ProdEntropy::new().unwrap().fill(&mut suffix);
        std::env::temp_dir().join(format!(
            "charpente-{tag}-{:016x}",
            u64::from_le_bytes(suffix)
        ))
    }

    #[test]
    fn clock_is_monotonic_and_sleeps() {
        let clock = ProdClock::new();
        let before = clock.now();
        clock.sleep(Duration::from_millis(5));
        let after = clock.now();
        assert!(after > before);
        assert!(after.duration_since(before) >= Duration::from_millis(4));
    }

    #[test]
    fn entropy_is_not_constant() {
        let entropy = ProdEntropy::new().unwrap();
        let mut a = [0u8; 16];
        let mut b = [0u8; 16];
        entropy.fill(&mut a);
        entropy.fill(&mut b);
        assert_ne!(
            a, b,
            "two 16-byte draws colliding means the entropy source is broken"
        );
    }

    #[test]
    fn disk_roundtrip_through_the_trait() {
        let root = temp_root("disk");
        let disk = ProdDisk::new(&root).unwrap();

        let file = disk.open("wal/000001.log").unwrap();
        file.write_at(0, b"hello").unwrap();
        file.write_at(8, b"world").unwrap(); // gap reads as zeros
        file.sync().unwrap();
        assert_eq!(file.len().unwrap(), 13);

        let mut out = [0u8; 13];
        file.read_at(0, &mut out).unwrap();
        assert_eq!(&out, b"hello\0\0\0world");

        file.set_len(5).unwrap();
        assert_eq!(file.len().unwrap(), 5);

        disk.open("wal/000002.log").unwrap();
        disk.open("other.dat").unwrap();
        assert_eq!(
            disk.list("wal/").unwrap(),
            vec!["wal/000001.log", "wal/000002.log"]
        );

        disk.remove("other.dat").unwrap();
        assert!(disk.list("other").unwrap().is_empty());

        std::fs::remove_dir_all(root).unwrap();
    }

    /// The lock on `dir` as another process takes it, or `None` if it can't: `flock` takes a
    /// second open of the file for a stranger, in this process too.
    fn other_process(dir: &Path) -> Option<std::fs::File> {
        use std::os::unix::fs::MetadataExt;
        let path = dir.join(LOCK_FILE);
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        file.try_lock().ok()?;
        let named =
            std::fs::metadata(&path).is_ok_and(|m| m.ino() == file.metadata().unwrap().ino());
        named.then_some(file)
    }

    /// A replicated node has two disks on its directory, and redb writes the store a last time
    /// when it is dropped, which is after the disk. Then it is free at once, also while a child
    /// process that this one is starting still has a copy of the descriptor.
    #[test]
    fn a_data_directory_is_locked_until_its_last_disk_and_its_last_file_are_gone() {
        let root = temp_root("lock-holds");
        let link = temp_root("lock-holds-link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let disk = ProdDisk::new(&root).unwrap();
        let second = ProdDisk::new(&link).unwrap();
        let file = disk.open("tables.redb").unwrap();
        let in_a_child = {
            let at = disk.hold.as_ref().unwrap().at;
            held()[&at].0.try_clone().unwrap()
        };
        assert_eq!(disk.list("").unwrap(), ["tables.redb"], "no lock file");
        drop(disk);
        assert!(other_process(&root).is_none());
        drop(second);
        assert!(other_process(&root).is_none());
        file.write_at(0, b"the last write").unwrap();
        drop(file);
        let other = other_process(&root).expect("nothing holds it");
        drop(in_a_child);

        for path in [&root, &link] {
            let err = ProdDisk::new(path).err().expect("another process has it");
            assert_eq!(err.kind(), io::ErrorKind::ResourceBusy);
            assert_eq!(
                err.to_string(),
                format!(
                    "the data directory \"{0}\" is in use by another process, and two would each \
                     lose writes that the other acknowledged. Fix: stop that process and start \
                     again. On this machine `lsof \"{0}/charpente.lock\"` names it; a directory on \
                     a network filesystem can also be in use on another one",
                    path.display()
                )
            );
        }
        drop(other);
        drop(ProdDisk::new(&root).unwrap());
        std::fs::remove_file(link).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Without the lock nobody knows, so no start. A directory in the file's place, because a
    /// file mode keeps nothing from root.
    #[test]
    fn a_data_directory_that_cannot_be_locked_is_refused_by_name() {
        let root = temp_root("lock-cannot");
        std::fs::create_dir_all(root.join(LOCK_FILE)).unwrap();
        let err = ProdDisk::new(&root).err().expect("no lock").to_string();
        let (head, tail) = err.split_once(" (").unwrap();
        assert_eq!(
            head,
            format!("cannot lock \"{}/charpente.lock\"", root.display())
        );
        assert_eq!(
            tail.split_once("), ").unwrap().1,
            "so charpente can't tell whether another process uses the data directory, and two \
             would each lose writes that the other acknowledged. Fix: make that file writable for \
             this user, or put the data directory on a filesystem with file locks (flock), such \
             as a local disk"
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A data directory is often the root of a mounted volume, and its user often isn't root. What
    /// is in there is listed for root and refused for anybody else, so this is red for both.
    #[test]
    fn a_volumes_lost_and_found_is_not_part_of_the_data_directory() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_root("lost-and-found");
        let found = root.join("lost+found");
        std::fs::create_dir_all(&found).unwrap();
        std::fs::write(found.join("#12"), "what fsck saved").unwrap();
        let mode =
            |mode| std::fs::set_permissions(&found, PermissionsExt::from_mode(mode)).unwrap();
        mode(0);
        let disk = ProdDisk::new(&root).unwrap();
        disk.open("wal/000001.log").unwrap();
        assert_eq!(disk.list("").unwrap(), ["wal/000001.log"]);
        disk.sync_dir("").unwrap();
        mode(0o700);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A later release's log can hold frames that this one would cut off as a torn tail, so it
    /// looks at the name alone, and every byte stays. A name that only looks alike is nobody's.
    #[test]
    fn a_directory_of_a_newer_release_is_refused_before_anything_in_it_is_read() {
        let root = temp_root("newer-release");
        drop(ProdDisk::new(&root).unwrap());
        for (name, bytes) in [
            ("tables.redb", "a store"),
            ("wal/000001.log", "frames of a later release"),
            ("charpente.formats", "an app's own"),
        ] {
            let path = root.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        drop(ProdDisk::new(&root).unwrap());

        for name in ["charpente.format.11", "charpente.format.10"] {
            std::fs::write(root.join(name), "1.0.0").unwrap();
        }
        let files = || {
            let mut all: Vec<_> = ["", "wal"]
                .iter()
                .flat_map(|dir| std::fs::read_dir(root.join(dir)).unwrap())
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.is_file())
                .map(|path| (std::fs::read(&path).unwrap(), path))
                .collect();
            all.sort();
            all
        };
        let before = files();
        assert_eq!(before.len(), 6);
        let err = ProdDisk::new(&root).err().expect("a newer release's");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert_eq!(
            err.to_string(),
            format!(
                "the data directory \"{}\" was written by a newer release than this one, charpente \
                 {}: it holds charpente.format.10 and charpente.format.11. Don't remove that: this \
                 release would then start, and could cut off the end of the log. Nothing was \
                 changed. Fix: start the release that wrote it. To go back to this one, use the \
                 copy you made before the upgrade, in a directory of its own. For a restore, name \
                 another directory",
                root.display(),
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(files(), before);
        assert!(other_process(&root).is_some(), "the refusal keeps no lock");
        std::fs::remove_dir_all(&root).unwrap();

        // No such directory stands for one that can't be listed: a mode keeps nothing from root.
        let err = refuse_a_newer_release(&StdFs, &root)
            .unwrap_err()
            .to_string();
        let (head, tail) = err.split_once(" (").unwrap();
        assert_eq!(
            head,
            format!("cannot list the data directory \"{}\"", root.display())
        );
        assert!(
            tail.ends_with("). Fix: make it readable for this user"),
            "{err}"
        );
    }

    #[test]
    fn a_refused_restores_directory_is_removed_with_its_lock_unless_someone_uses_it() {
        let root = temp_root("lock-undo");
        drop(ProdDisk::new(&root).unwrap());
        let other = other_process(&root).unwrap();
        let err = remove_empty_dir(&root).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::ResourceBusy);
        drop(other);
        std::fs::write(root.join("mine"), "").unwrap();
        assert!(!remove_empty_dir(&root).unwrap());
        assert!(root.join(LOCK_FILE).exists() && root.join("mine").exists());
        std::fs::remove_file(root.join("mine")).unwrap();
        assert!(remove_empty_dir(&root).unwrap());
        assert!(!root.exists());
    }

    /// `remove_empty_dir` in another process takes the lock file away between this one's open and
    /// its lock. A lock on a file that has no name any more keeps nobody out.
    #[test]
    fn a_lock_is_always_on_the_file_that_the_next_process_will_find() {
        use std::os::unix::fs::MetadataExt;
        let root = temp_root("lock-race");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join(LOCK_FILE);
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut taken = 0;
        std::thread::scope(|threads| {
            threads.spawn(|| {
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Some(_file) = other_process(&root) {
                        std::fs::remove_file(&path).unwrap();
                    }
                }
            });
            for _ in 0..20_000 {
                match Hold::take(&root) {
                    Ok(hold) => {
                        taken += 1;
                        let now = std::fs::metadata(&path).map(|m| m.ino()).ok();
                        if now != Some(hold.at.1) {
                            done.store(true, std::sync::atomic::Ordering::Relaxed);
                            panic!("hold {taken} is on a file without a name");
                        }
                    }
                    Err(e) => assert_eq!(e.kind(), io::ErrorKind::ResourceBusy, "{e}"),
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert!(taken > 0);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Polls until `step` yields, panicking past the deadline.
    fn poll_until<T>(what: &str, mut step: impl FnMut() -> Option<T>) -> T {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(value) = step() {
                return value;
            }
            assert!(std::time::Instant::now() < deadline, "{what} timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn net_echo_over_loopback() {
        let net = ProdNet;
        let listener = net.listen("127.0.0.1:0").unwrap();
        let client = net.connect(&listener.local_addr()).unwrap();
        let server = poll_until("accept", || listener.accept().unwrap());

        client.send(b"ping").unwrap();
        let mut buf = [0u8; 64];
        let n = poll_until("server recv", || server.recv(&mut buf).unwrap());
        assert_eq!(&buf[..n], b"ping");

        server.send(b"pong back").unwrap();
        let n = poll_until("client recv", || client.recv(&mut buf).unwrap());
        assert_eq!(&buf[..n], b"pong back");

        // Two messages sent back-to-back arrive as two framed messages.
        client.send(b"one").unwrap();
        client.send(b"two").unwrap();
        let n = poll_until("first framed recv", || server.recv(&mut buf).unwrap());
        assert_eq!(&buf[..n], b"one");
        let n = poll_until("second framed recv", || server.recv(&mut buf).unwrap());
        assert_eq!(&buf[..n], b"two");

        // Close is observable as a zero-length recv.
        drop(client);
        let n = poll_until("close notification", || {
            match server.recv(&mut buf).unwrap() {
                Some(0) => Some(0),
                _ => None,
            }
        });
        assert_eq!(n, 0);
    }

    // ------------------------------------------- FsObjectStore's crash model

    use std::collections::BTreeMap;
    use std::path::Component;
    use std::sync::{Arc, Mutex};

    /// What a power loss keeps, for the calls `ProdDisk` and `FsObjectStore`
    /// make and no others: the POSIX minimum, with nothing a journal's
    /// ordering might add. A file's bytes survive once a sync of that file
    /// returns `Ok`. A directory's entries survive once a sync of that
    /// directory returns `Ok` — each directory on its own, so a new
    /// subdirectory's entry needs its parent synced. A power loss drops
    /// everything else, all of it, every time, and
    /// `power_loss_that_keeps_names` only the bytes (the seam's doc, `Fs`,
    /// says what those two cannot find). A process restart drops nothing, because the
    /// page cache outlives the process: a fresh `ProdDisk` or `FsObjectStore`
    /// over the same `CrashFs` is that restart. A failed sync makes nothing
    /// durable, the worst case fsyncgate allows; a later sync of the same
    /// node succeeds honestly, as the simulator's disk does (DESIGN §1).
    #[derive(Clone)]
    struct CrashFs(Arc<Mutex<Model>>);

    #[derive(Clone)]
    struct Model {
        /// Inode 0 is `/`, which is durable from the start.
        nodes: Vec<Node>,
        /// One-shot: the next sync of each of these paths fails.
        failing_syncs: Vec<PathBuf>,
        /// Calls left before the power goes out; once it reaches 0, every
        /// call fails until `power_loss`.
        calls_left: Option<u64>,
        calls: u64,
        /// This call fails, and the ones after it don't.
        failing_call: Option<u64>,
        /// The path of every sync that made something durable, in order.
        synced: Vec<PathBuf>,
        /// Syncs left before one says that it has made something durable and
        /// hasn't: a sync that a store leaves out.
        syncs_before_a_lie: Option<usize>,
    }

    #[derive(Clone)]
    enum Node {
        File {
            live: Vec<u8>,
            durable: Vec<u8>,
        },
        Dir {
            live: BTreeMap<String, usize>,
            durable: BTreeMap<String, usize>,
        },
    }

    impl Model {
        fn tick(&mut self) -> io::Result<()> {
            self.calls += 1;
            if self.failing_call == Some(self.calls) {
                return Err(io::Error::other("CrashFs: injected failure of one call"));
            }
            match &mut self.calls_left {
                None => Ok(()),
                Some(0) => Err(io::Error::other("CrashFs: the power is out")),
                Some(n) => {
                    *n -= 1;
                    Ok(())
                }
            }
        }

        fn names(path: &Path) -> Vec<String> {
            path.components()
                .filter_map(|c| match c {
                    Component::RootDir => None,
                    Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
                    other => panic!(
                        "CrashFs takes absolute, normalised paths — got {other:?} in {}",
                        path.display()
                    ),
                })
                .collect()
        }

        fn lookup(&self, path: &Path) -> Option<usize> {
            let mut at = 0;
            for name in Self::names(path) {
                match &self.nodes[at] {
                    Node::Dir { live, .. } => at = *live.get(&name)?,
                    Node::File { .. } => return None,
                }
            }
            Some(at)
        }

        fn not_found(path: &Path) -> io::Error {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("CrashFs: nothing at {}", path.display()),
            )
        }

        /// The directory holding `path`, and `path`'s name in it.
        fn parent_of(&self, path: &Path) -> io::Result<(usize, String)> {
            let parent = path.parent().expect("CrashFs: `/` has no parent");
            let name = path
                .file_name()
                .expect("CrashFs: a path below `/` has a name")
                .to_string_lossy()
                .into_owned();
            match self.lookup(parent) {
                Some(dir) if matches!(self.nodes[dir], Node::Dir { .. }) => Ok((dir, name)),
                _ => Err(Self::not_found(parent)),
            }
        }

        fn entries(&mut self, dir: usize) -> &mut BTreeMap<String, usize> {
            match &mut self.nodes[dir] {
                Node::Dir { live, .. } => live,
                Node::File { .. } => panic!("CrashFs: inode {dir} is not a directory"),
            }
        }

        /// A sync of the node at `ino`, reached as `path`.
        fn make_durable(&mut self, ino: usize, path: &Path) -> io::Result<()> {
            if let Some(i) = self.failing_syncs.iter().position(|p| p == path) {
                self.failing_syncs.remove(i);
                return Err(io::Error::other(format!(
                    "CrashFs: injected fsync failure on {}",
                    path.display()
                )));
            }
            let lies = self.syncs_before_a_lie == Some(0);
            self.syncs_before_a_lie = self.syncs_before_a_lie.and_then(|n| n.checked_sub(1));
            match &mut self.nodes[ino] {
                _ if lies => {}
                Node::File { live, durable } => *durable = live.clone(),
                Node::Dir { live, durable } => *durable = live.clone(),
            }
            self.synced.push(path.to_path_buf());
            Ok(())
        }
    }

    impl CrashFs {
        fn new() -> CrashFs {
            CrashFs(Arc::new(Mutex::new(Model {
                nodes: vec![Node::Dir {
                    live: BTreeMap::new(),
                    durable: BTreeMap::new(),
                }],
                failing_syncs: Vec::new(),
                calls_left: None,
                calls: 0,
                failing_call: None,
                synced: Vec::new(),
                syncs_before_a_lie: None,
            })))
        }

        fn model(&self) -> std::sync::MutexGuard<'_, Model> {
            self.0
                .lock()
                .expect("CrashFs lock poisoned by an earlier panic")
        }

        /// Everything a sync never took is gone, and the power is back on.
        /// An injected sync failure must have fired by now: one still armed
        /// means a pin whose failure never happened, which tests nothing,
        /// and left armed it would fail the next boot instead.
        fn power_loss(&self) {
            let mut m = self.model();
            assert!(
                m.failing_syncs.is_empty(),
                "armed sync failures never fired before the power loss: {:?} — a pin whose \
                 injected failure never fires tests nothing; arm a path the run syncs",
                m.failing_syncs
            );
            for node in &mut m.nodes {
                match node {
                    Node::File { live, durable } => *live = durable.clone(),
                    Node::Dir { live, durable } => *live = durable.clone(),
                }
            }
            m.calls_left = None;
        }

        /// A filesystem may write a directory back before anyone syncs it, and the bytes of a
        /// file it names later. Here every directory was, and no file.
        fn power_loss_that_keeps_names(&self) {
            for node in &mut self.model().nodes {
                if let Node::Dir { live, durable } = node {
                    *durable = live.clone();
                }
            }
            self.power_loss();
        }

        fn fail_next_sync(&self, path: &str) {
            self.model().failing_syncs.push(PathBuf::from(path));
        }

        fn power_out_after(&self, calls: u64) {
            self.model().calls_left = Some(calls);
        }

        fn calls(&self) -> u64 {
            self.model().calls
        }

        /// What a power loss right now could leave, each on a machine of its
        /// own: nothing unsynced, or every name. This one runs on.
        fn if_the_power_went_out_now(&self) -> [CrashFs; 2] {
            [CrashFs::power_loss, CrashFs::power_loss_that_keeps_names].map(|loss| {
                let copy = CrashFs(Arc::new(Mutex::new(self.model().clone())));
                copy.model().failing_call = None;
                loss(&copy);
                copy
            })
        }

        /// The syncs since the last time this was asked.
        fn synced(&self) -> Vec<String> {
            let synced = std::mem::take(&mut self.model().synced);
            synced.iter().map(|p| p.display().to_string()).collect()
        }

        /// Somebody else removes the directory with all that is in it, durably.
        fn remove_tree(&self, dir: &str) {
            let mut m = self.model();
            let (parent, name) = m.parent_of(Path::new(dir)).unwrap();
            match &mut m.nodes[parent] {
                Node::Dir { live, durable } => {
                    live.remove(&name).expect("it is there");
                    durable.remove(&name);
                }
                Node::File { .. } => unreachable!("a parent is a directory"),
            }
        }

        /// `open(2)` with `O_CREAT`, and `O_TRUNC` when `truncate`.
        fn open_creating(&self, path: &Path, truncate: bool) -> io::Result<Box<dyn File>> {
            let mut m = self.model();
            m.tick()?;
            let (dir, name) = m.parent_of(path)?;
            let ino = match m.entries(dir).get(&name).copied() {
                Some(ino) => {
                    match &mut m.nodes[ino] {
                        Node::File { live, .. } if truncate => live.clear(),
                        Node::File { .. } => {}
                        Node::Dir { .. } => {
                            return Err(io::Error::other("CrashFs: is a directory"));
                        }
                    }
                    ino
                }
                None => {
                    let ino = m.nodes.len();
                    m.nodes.push(Node::File {
                        live: Vec::new(),
                        durable: Vec::new(),
                    });
                    m.entries(dir).insert(name, ino);
                    ino
                }
            };
            Ok(Box::new(CrashFile {
                fs: self.clone(),
                ino,
                path: path.to_path_buf(),
            }))
        }

        /// Directories that exist durably before the store sees them, as an
        /// operator's would: `dir` and every directory above it.
        fn provisioned(dir: &str) -> CrashFs {
            let fs = CrashFs::new();
            let dir = Path::new(dir);
            for level in dir
                .ancestors()
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .skip(1)
            {
                fs.create_dir(level).unwrap();
            }
            for level in dir.ancestors() {
                fs.sync_dir(level).unwrap();
            }
            fs
        }
    }

    impl Fs for CrashFs {
        fn create_dir(&self, dir: &Path) -> io::Result<()> {
            let mut m = self.model();
            m.tick()?;
            let exists = || {
                io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("CrashFs: {} exists", dir.display()),
                )
            };
            if dir.parent().is_none() {
                return Err(exists()); // `/`
            }
            let (parent, name) = m.parent_of(dir)?;
            if m.entries(parent).contains_key(&name) {
                return Err(exists());
            }
            let ino = m.nodes.len();
            m.nodes.push(Node::Dir {
                live: BTreeMap::new(),
                durable: BTreeMap::new(),
            });
            m.entries(parent).insert(name, ino);
            Ok(())
        }

        /// A stat with the power out answers nothing, so `create_root` and
        /// `create_under` cannot mistake the outage for a directory that
        /// already exists.
        fn is_dir(&self, path: &Path) -> bool {
            let mut m = self.model();
            m.tick().is_ok()
                && m.lookup(path)
                    .is_some_and(|ino| matches!(m.nodes[ino], Node::Dir { .. }))
        }

        fn open_rw(&self, path: &Path) -> io::Result<Box<dyn File>> {
            self.open_creating(path, false)
        }

        fn create(&self, path: &Path) -> io::Result<Box<dyn File>> {
            self.open_creating(path, true)
        }

        fn open(&self, path: &Path) -> io::Result<Box<dyn File>> {
            let mut m = self.model();
            m.tick()?;
            match m.lookup(path) {
                Some(ino) if matches!(m.nodes[ino], Node::File { .. }) => Ok(Box::new(CrashFile {
                    fs: self.clone(),
                    ino,
                    path: path.to_path_buf(),
                })),
                _ => Err(Model::not_found(path)),
            }
        }

        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            let mut m = self.model();
            m.tick()?;
            let (from_dir, from_name) = m.parent_of(from)?;
            let (to_dir, to_name) = m.parent_of(to)?;
            let ino = m
                .entries(from_dir)
                .remove(&from_name)
                .ok_or_else(|| Model::not_found(from))?;
            m.entries(to_dir).insert(to_name, ino);
            Ok(())
        }

        fn sync_dir(&self, dir: &Path) -> io::Result<()> {
            let mut m = self.model();
            m.tick()?;
            match m.lookup(dir) {
                Some(ino) if matches!(m.nodes[ino], Node::Dir { .. }) => m.make_durable(ino, dir),
                _ => Err(Model::not_found(dir)),
            }
        }

        fn read_dir(&self, dir: &Path) -> io::Result<Vec<(PathBuf, bool)>> {
            let mut m = self.model();
            m.tick()?;
            match m.lookup(dir).map(|ino| &m.nodes[ino]) {
                Some(Node::Dir { live, .. }) => Ok(live
                    .iter()
                    .map(|(name, &ino)| (dir.join(name), matches!(m.nodes[ino], Node::Dir { .. })))
                    .collect()),
                _ => Err(Model::not_found(dir)),
            }
        }

        fn remove_file(&self, path: &Path) -> io::Result<()> {
            let mut m = self.model();
            m.tick()?;
            let (dir, name) = m.parent_of(path)?;
            match m.entries(dir).remove(&name) {
                Some(_) => Ok(()),
                None => Err(Model::not_found(path)),
            }
        }

        fn remove_dir(&self, dir: &Path) -> io::Result<()> {
            let mut m = self.model();
            m.tick()?;
            let (parent, name) = m.parent_of(dir)?;
            let ino = m.entries(parent).get(&name).copied();
            match ino.map(|ino| &m.nodes[ino]) {
                Some(Node::Dir { live, .. }) if live.is_empty() => {
                    m.entries(parent).remove(&name);
                    Ok(())
                }
                Some(Node::Dir { .. }) => Err(io::Error::new(
                    io::ErrorKind::DirectoryNotEmpty,
                    format!("CrashFs: {} is not empty", dir.display()),
                )),
                _ => Err(Model::not_found(dir)),
            }
        }
    }

    struct CrashFile {
        fs: CrashFs,
        ino: usize,
        path: PathBuf,
    }

    impl CrashFile {
        /// The file's live bytes, after the call is counted.
        fn live(&self, op: impl FnOnce(&mut Vec<u8>) -> io::Result<()>) -> io::Result<()> {
            let mut m = self.fs.model();
            m.tick()?;
            match &mut m.nodes[self.ino] {
                Node::File { live, .. } => op(live),
                Node::Dir { .. } => unreachable!("CrashFile always names a file"),
            }
        }
    }

    impl File for CrashFile {
        fn len(&self) -> io::Result<u64> {
            let mut len = 0;
            self.live(|live| {
                len = live.len() as u64;
                Ok(())
            })?;
            Ok(len)
        }

        fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
            self.live(|live| {
                let at = offset as usize;
                match live.get(at..at + out.len()) {
                    Some(bytes) => {
                        out.copy_from_slice(bytes);
                        Ok(())
                    }
                    None => Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "CrashFs: a read past the end of the file",
                    )),
                }
            })
        }

        fn write_at(&self, offset: u64, data: &[u8]) -> io::Result<()> {
            self.live(|live| {
                let at = offset as usize;
                if live.len() < at + data.len() {
                    live.resize(at + data.len(), 0);
                }
                live[at..at + data.len()].copy_from_slice(data);
                Ok(())
            })
        }

        fn set_len(&self, len: u64) -> io::Result<()> {
            self.live(|live| {
                live.resize(len as usize, 0);
                Ok(())
            })
        }

        fn sync(&self) -> io::Result<()> {
            let mut m = self.fs.model();
            m.tick()?;
            m.make_durable(self.ino, &self.path)
        }
    }

    const ROOT: &str = "/bucket";

    /// A process restart: a fresh store over the same page cache.
    fn store(fs: &CrashFs) -> FsObjectStore {
        FsObjectStore::with_fs(ROOT, Box::new(fs.clone()))
    }

    fn run(s: &FsObjectStore, op: ObjectOp) -> io::Result<ObjectDone> {
        s.start(op).unwrap();
        s.poll()
            .expect("FsObjectStore completes every op on its first poll")
    }

    fn put(s: &FsObjectStore, key: &str, data: &[u8]) -> io::Result<()> {
        run(
            s,
            ObjectOp::Put {
                key: key.to_string(),
                data: data.to_vec(),
            },
        )
        .map(|done| assert!(matches!(done, ObjectDone::Put), "{done:?}"))
    }

    /// Every object these tests write is text, so a failure prints words.
    fn get(s: &FsObjectStore, key: &str) -> io::Result<String> {
        match run(
            s,
            ObjectOp::Get {
                key: key.to_string(),
            },
        )? {
            ObjectDone::Get(bytes) => Ok(String::from_utf8(bytes).expect("test objects are text")),
            other => panic!("a Get completed as {other:?}"),
        }
    }

    fn list(s: &FsObjectStore, prefix: &str) -> io::Result<Vec<String>> {
        match run(
            s,
            ObjectOp::List {
                prefix: prefix.to_string(),
            },
        )? {
            ObjectDone::List(keys) => Ok(keys),
            other => panic!("a List completed as {other:?}"),
        }
    }

    /// A file whose name is durable and whose bytes are not: what a copy into
    /// the bucket that never fsynced leaves once something synced the
    /// directories above it. `FsObjectStore` never makes one itself (it syncs
    /// a temp file before renaming it into place), but its reads owe the
    /// contract for every object they return, not only for the ones it wrote.
    fn plant_unsynced_bytes(path: &str, data: &[u8]) -> CrashFs {
        let path = Path::new(path);
        let fs = CrashFs::provisioned(path.parent().unwrap().to_str().unwrap());
        fs.create(path).unwrap().write_at(0, data).unwrap();
        fs.sync_dir(path.parent().unwrap()).unwrap();
        fs
    }

    /// (a), a GET. A PUT whose directory fsync failed was not acknowledged,
    /// but its rename had happened, so the page cache holds the new object.
    /// A restarted archiver's opening GET of the manifest reads it back and
    /// acts on it; the next power loss reverts the manifest to the old one.
    /// An object a GET returns must survive the next power loss.
    #[test]
    fn an_object_a_get_returned_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned("/bucket/p");
        let s = store(&fs);
        put(&s, "p/manifest", b"generation 1").unwrap();
        fs.fail_next_sync("/bucket/p");
        let err = put(&s, "p/manifest", b"generation 2").unwrap_err();
        assert!(err.to_string().contains("injected fsync failure"), "{err}");

        let s = store(&fs); // the process restarts
        let seen = get(&s, "p/manifest").unwrap();
        assert_eq!(
            seen, "generation 2",
            "the restarted store reads the unacknowledged PUT back from the page cache — if \
             not, this test no longer reaches the shape it pins"
        );
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "p/manifest").unwrap(),
            seen,
            "an object a GET returned changed at the next power loss — FsObjectStore served a \
             name it never made durable"
        );
    }

    /// (a), a GET whose object sits under a directory a failed PUT created:
    /// the key's own directory was synced, the entry for the new prefix in
    /// the root was not. A GET syncs every directory up to the root.
    #[test]
    fn an_object_a_get_returned_under_a_prefix_a_failed_put_created_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned(ROOT);
        fs.fail_next_sync("/bucket");
        put(&store(&fs), "p/0/segments/a", b"sealed").expect_err(
            "the PUT's sync of the bucket root must fail — if not, this test no longer reaches \
             the shape it pins",
        );
        let seen = get(&store(&fs), "p/0/segments/a").unwrap();
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "p/0/segments/a").unwrap_or_else(|e| panic!(
                "an object a GET returned vanished at the next power loss — a directory above \
                 its key was never made durable: {e}"
            )),
            seen
        );
    }

    /// (a), a GET under a root a failed PUT created: only the root's own
    /// entry, in the root's parent, was never synced.
    #[test]
    fn an_object_a_get_returned_under_a_root_a_failed_put_created_survives_the_next_power_loss() {
        let fs = CrashFs::new();
        fs.fail_next_sync("/");
        put(&store(&fs), "k", b"v").expect_err(
            "the PUT's sync of the root's parent must fail — if not, this test no longer reaches \
             the shape it pins",
        );
        let seen = get(&store(&fs), "k").unwrap();
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "k").unwrap_or_else(|e| panic!(
                "an object a GET returned vanished at the next power loss — the bucket root's own \
                 entry was never made durable: {e}"
            )),
            seen
        );
    }

    /// (a), a LIST: the same shape for a key that did not exist before.
    #[test]
    fn a_key_a_list_returned_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned("/bucket/p/0/segments");
        let s = store(&fs);
        put(&s, "p/0/segments/a", b"a").unwrap();
        fs.fail_next_sync("/bucket/p/0/segments");
        put(&s, "p/0/segments/b", b"b").unwrap_err();

        let s = store(&fs);
        let seen = list(&s, "p/").unwrap();
        assert_eq!(
            seen,
            ["p/0/segments/a", "p/0/segments/b"],
            "the restarted store lists the unacknowledged PUT from the page cache — if not, this \
             test no longer reaches the shape it pins"
        );
        fs.power_loss();
        assert_eq!(
            list(&store(&fs), "p/").unwrap(),
            seen,
            "a key a LIST returned vanished at the next power loss — FsObjectStore listed a name \
             it never made durable"
        );
    }

    /// (a), a LIST under a root that a failed PUT created: the root's own
    /// entry lives in the root's parent, which only that PUT would have
    /// synced.
    #[test]
    fn a_key_a_list_returned_under_a_root_a_failed_put_created_survives_the_next_power_loss() {
        let fs = CrashFs::new();
        fs.fail_next_sync("/bucket");
        put(&store(&fs), "k", b"v").unwrap_err();

        let s = store(&fs);
        let seen = list(&s, "").unwrap();
        assert_eq!(
            seen,
            ["k"],
            "the restarted store lists the unacknowledged PUT from the page cache — if not, this \
             test no longer reaches the shape it pins"
        );
        fs.power_loss();
        assert_eq!(
            list(&store(&fs), "").unwrap(),
            seen,
            "a key a LIST returned vanished at the next power loss — the bucket root's own \
             entry was never made durable"
        );
    }

    /// (a), the bytes behind a name. A GET returns them, so they must be the
    /// bytes the next power loss leaves.
    #[test]
    fn the_bytes_a_get_returned_survive_the_next_power_loss() {
        let fs = plant_unsynced_bytes("/bucket/k", b"copied in");
        let seen = get(&store(&fs), "k").unwrap();
        assert_eq!(seen, "copied in");
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "k").unwrap(),
            seen,
            "the bytes a GET returned changed at the next power loss — FsObjectStore returned \
             bytes it never synced"
        );
    }

    /// The same for a LIST: it returns the name, so the object behind it —
    /// bytes included — is durable before the name is returned.
    #[test]
    fn the_object_behind_a_key_a_list_returned_survives_the_next_power_loss() {
        let fs = plant_unsynced_bytes("/bucket/k", b"copied in");
        assert_eq!(list(&store(&fs), "").unwrap(), ["k"]);
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "k").unwrap(),
            "copied in",
            "the object behind a key a LIST returned changed at the next power loss — \
             FsObjectStore listed an object whose bytes it never synced"
        );
    }

    /// (b). An acknowledged PUT under a prefix that did not exist — a new
    /// generation's first object — survives a power loss: every directory the
    /// PUT created has its entry synced into its parent.
    #[test]
    fn an_acked_put_under_a_new_prefix_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned(ROOT);
        put(&store(&fs), "p/0/segments/a", b"sealed").unwrap();
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "p/0/segments/a").unwrap_or_else(|e| panic!(
                "an acknowledged PUT under a new prefix was lost at the next power loss — a \
                 directory it created was never synced into its parent: {e}"
            )),
            "sealed"
        );
    }

    /// (b), and why it is not enough to sync only the directories a PUT
    /// creates: a PUT that created them and failed before syncing them, then
    /// a retry that finds them already there. Existing is not being durable.
    #[test]
    fn an_acked_retry_under_a_prefix_a_failed_put_created_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned(ROOT);
        fs.fail_next_sync("/bucket");
        put(&store(&fs), "p/0/segments/a", b"sealed").expect_err(
            "the first PUT's sync of the bucket root must fail — if not, this test no longer \
             reaches the shape it pins",
        );
        put(&store(&fs), "p/0/segments/a", b"sealed").unwrap(); // a restarted process retries
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "p/0/segments/a").unwrap_or_else(|e| panic!(
                "an acknowledged retry was lost at the next power loss — it trusted directories \
                 an earlier, failed PUT created and never synced: {e}"
            )),
            "sealed"
        );
    }

    /// (b), the root: a PUT creates the bucket root when it is absent, and
    /// the root's own entry lives in the root's parent.
    #[test]
    fn an_acked_put_that_created_the_bucket_root_survives_the_next_power_loss() {
        let fs = CrashFs::new();
        put(&store(&fs), "k", b"v").unwrap();
        fs.power_loss();
        assert_eq!(
            get(&store(&fs), "k").unwrap_or_else(|e| panic!(
                "an acknowledged PUT that created the bucket root was lost at the next power loss \
                 — the root's own entry was never synced into its parent: {e}"
            )),
            "v"
        );
    }

    /// The bucket root's parent must exist: a PUT creates the bucket root
    /// and nothing above it, and refuses by name rather than create a
    /// directory whose entry no PUT's chain reaches. `new` refuses first;
    /// this is every PUT's own refusal, for a parent removed after that.
    #[test]
    fn a_put_under_a_bucket_root_whose_parent_is_missing_is_refused_by_name_and_nothing_is_created()
    {
        let fs = CrashFs::new();
        let s = FsObjectStore::with_fs("/backups/bucket", Box::new(fs.clone()));
        let err = put(&s, "k", b"v").expect_err("a PUT created /backups to hold the bucket root");
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        assert_eq!(
            err.to_string(),
            "object PUT \"k\" failed: the bucket root \"/backups/bucket\" has no parent \
             directory: \"/backups\" is not an existing directory, and charpente never \
             creates a directory above the bucket root — an acknowledged PUT rests on every \
             directory entry above it, and charpente vouches only for the entries it creates \
             and fsyncs. Create \"/backups\" when you provision the machine and make it \
             durable before the node starts (for example, run `sync` after creating it), or \
             point at a bucket root whose parent exists"
        );
        assert!(
            !fs.is_dir(Path::new("/backups")),
            "the refusal created /backups"
        );
    }

    /// The class property, by sweep: the power goes out after every possible
    /// number of filesystem calls in a fixed workload — a PUT that creates the
    /// root, PUTs under new prefixes, an overwrite — and after it, every
    /// acknowledged PUT holds its bytes, and a key whose PUT was cut holds its
    /// previous value or its new one, never anything else (the atomic PUT).
    /// So too when the names survive that power loss and only bytes are lost,
    /// which is what the sync before the rename is for. Nothing is listed that
    /// a GET cannot read.
    #[test]
    fn every_power_cut_keeps_acked_puts_and_leaves_cut_ones_atomic() {
        let workload = [
            ("p/manifest", "m1"),
            ("p/0/segments/a", "seg-a"),
            ("p/manifest", "m2"),
            ("p/1/snapshot/meta", "meta"),
        ];
        let total = {
            let fs = CrashFs::new();
            let s = store(&fs);
            for (key, data) in workload {
                put(&s, key, data.as_bytes()).unwrap();
            }
            fs.calls()
        };
        assert!(
            total > 20,
            "the workload makes only {total} filesystem calls — the sweep has nothing to cut"
        );
        for (cut, names_survive) in (0..=total).flat_map(|cut| [(cut, false), (cut, true)]) {
            let fs = CrashFs::new();
            fs.power_out_after(cut);
            let s = store(&fs);
            // key -> (last acknowledged value, value of a PUT the cut interrupted)
            let mut expect: BTreeMap<&str, (Option<&str>, Option<&str>)> = BTreeMap::new();
            for (key, data) in workload {
                let entry = expect.entry(key).or_default();
                match put(&s, key, data.as_bytes()) {
                    Ok(()) => *entry = (Some(data), None),
                    Err(_) => {
                        entry.1 = Some(data);
                        break;
                    }
                }
            }
            if names_survive {
                fs.power_loss_that_keeps_names();
            } else {
                fs.power_loss();
            }
            let s = store(&fs);
            for (key, (acked, cut_off)) in &expect {
                let found = match get(&s, key) {
                    Ok(bytes) => Some(bytes),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => None,
                    Err(e) => panic!("cut {cut}: GET \"{key}\" failed: {e}"),
                };
                let allowed: Vec<Option<&str>> = [Some(*acked), cut_off.map(Some)]
                    .into_iter()
                    .flatten()
                    .collect();
                assert!(
                    allowed.contains(&found.as_deref()),
                    "cut after {cut} of {total} filesystem calls, unsynced names survive: \
                     {names_survive}: \"{key}\" holds {found:?} — allowed {allowed:?} (an \
                     acknowledged PUT must survive, and a cut one is atomic)"
                );
            }
            for key in list(&s, "").unwrap() {
                get(&s, &key).unwrap_or_else(|e| {
                    panic!("cut {cut}: LIST named \"{key}\", which GET cannot read: {e}")
                });
            }
        }
    }

    /// Two syncs an operation, in a directory whose path this store has made
    /// durable: the object, and the directory that names it. The whole path
    /// where it hasn't, whoever made the directories.
    #[test]
    fn a_store_syncs_a_path_once_and_then_only_the_object_and_its_directory() {
        let fs = CrashFs::provisioned(ROOT);
        put(&store(&fs), "p/0/old", b"by another process").unwrap();
        let s = store(&fs);
        fs.synced();

        assert_eq!(get(&s, "p/0/old").unwrap(), "by another process");
        let path = [
            "/bucket/p/0/old",
            "/bucket/p/0",
            "/bucket/p",
            "/bucket",
            "/",
        ];
        assert_eq!(fs.synced(), path);
        put(&s, "p/0/a", b"a").unwrap();
        assert_eq!(fs.synced(), ["/bucket/p/0/a.tmp", "/bucket/p/0"]);
        put(&s, "p/manifest", b"m").unwrap();
        assert_eq!(fs.synced(), ["/bucket/p/manifest.tmp", "/bucket/p"]);
        get(&s, "p/manifest").unwrap();
        assert_eq!(fs.synced(), ["/bucket/p/manifest", "/bucket/p"]);

        put(&s, "p/1/a", b"a").unwrap();
        let path = [
            "/bucket/p/1/a.tmp",
            "/bucket/p/1",
            "/bucket/p",
            "/bucket",
            "/",
        ];
        assert_eq!(fs.synced(), path);
        put(&s, "p/1/b", b"b").unwrap();
        assert_eq!(fs.synced(), ["/bucket/p/1/b.tmp", "/bucket/p/1"]);
    }

    /// The table on `FsObjectStore`, row by row, for a key as deep as a snapshot's. The seven syncs
    /// of a first PUT are each left out once, and each time the next power loss takes the object. The
    /// next PUT into the same directory makes two syncs, and the object needs both. It can't make up
    /// for one that the first PUT left out higher up, so the store has to be sure of those.
    #[test]
    fn each_sync_that_a_put_makes_keeps_the_object_and_the_next_put_needs_only_two() {
        const FIRST: &str = "p/7/snapshot/T/0";
        const NEXT: &str = "p/7/snapshot/T/1";
        // Which of the two a power loss leaves whole, after `keys` were PUT and sync `left_out` lied.
        let left = |keys: &[&'static str], left_out: Option<usize>| {
            let fs = CrashFs::new();
            fs.model().syncs_before_a_lie = left_out;
            let s = store(&fs);
            for key in keys {
                put(&s, key, key.as_bytes()).unwrap();
            }
            let synced = fs.synced();
            fs.power_loss();
            let whole = |key: &str| get(&store(&fs), key).is_ok_and(|found| found == key);
            (synced, [whole(FIRST), whole(NEXT)])
        };

        let table = [
            "/bucket/p/7/snapshot/T/0.tmp",
            "/bucket/p/7/snapshot/T",
            "/bucket/p/7/snapshot",
            "/bucket/p/7",
            "/bucket/p",
            "/bucket",
            "/",
        ];
        let next = ["/bucket/p/7/snapshot/T/1.tmp", "/bucket/p/7/snapshot/T"];
        assert_eq!(
            left(&[FIRST], None),
            (table.map(String::from).to_vec(), [true, false])
        );
        let both = [&table[..], &next].concat();
        let (synced, whole) = left(&[FIRST, NEXT], None);
        assert_eq!(
            (synced, whole),
            (
                both.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
                [true, true]
            )
        );

        for (n, sync) in table.iter().enumerate() {
            let (_, whole) = left(&[FIRST], Some(n));
            assert_eq!(whole, [false, false], "without the sync of {sync}");
        }
        for (n, sync) in table.iter().enumerate().skip(2) {
            let (_, whole) = left(&[FIRST, NEXT], Some(n));
            assert_eq!(whole, [false, false], "without the first sync of {sync}");
        }
        for (n, sync) in next.iter().enumerate() {
            let (_, whole) = left(&[FIRST, NEXT], Some(table.len() + n));
            assert_eq!(
                whole,
                [true, false],
                "without the second PUT's sync of {sync}"
            );
        }
    }

    /// What one store remembers never costs an object it acknowledged. In the
    /// life below it reads a bucket that has no mark yet, makes the mark and
    /// directories, and finds directories gone that it had settled. Every
    /// filesystem call of that life fails once, with a caller that repeats
    /// the operation and with one that goes on to the next, and the power
    /// goes out after every operation.
    #[test]
    fn what_one_store_acknowledged_survives_whichever_call_failed_before() {
        enum Op {
            Get(&'static str),
            Put(&'static str),
            Gone(&'static str),
        }
        use Op::{Get, Gone, Put};
        static LIFE: [Op; 12] = [
            Get("p/manifest"),
            Put("p/manifest"),
            Put("p/0/segments/a"),
            Put("p/0/segments/b"),
            Put("p/manifest"),
            Gone("p/0"),
            Put("p/0/segments/c"),
            Put("p/0/meta"),
            Gone("p"),
            Put("p/1/segments/d"),
            Put("p/1/meta"),
            Put("p/manifest"),
        ];
        // The first `ops` operations, with a failure of call `fails`. Returns how many calls it made.
        let live = |ops: usize, fails: u64, repeats: bool| {
            let fs = CrashFs::provisioned(ROOT);
            put(&store(&fs), "p/manifest", b"from before").unwrap();
            fs.remove_file(&mark_path()).unwrap();
            fs.sync_dir(Path::new(ROOT)).unwrap();
            let before = fs.calls();
            fs.model().failing_call = Some(before + fails);
            let s = store(&fs);
            let mut acked: BTreeMap<&str, usize> = BTreeMap::new();
            let mut marked = false;
            for (n, op) in LIFE.iter().enumerate().take(ops) {
                match op {
                    Get(key) => drop(get(&s, key)),
                    Put(key) => {
                        let put = || put(&s, key, n.to_string().as_bytes());
                        if put().is_ok() || (repeats && put().is_ok()) {
                            acked.insert(key, n);
                            marked = true;
                        } else {
                            // It may have landed all the same.
                            acked.remove(key);
                        }
                    }
                    Gone(dir) => {
                        if fs.is_dir(&Path::new(ROOT).join(dir)) {
                            fs.remove_tree(&format!("{ROOT}/{dir}"));
                        }
                        acked.retain(|key, _| !key.starts_with(&format!("{dir}/")));
                    }
                }
            }
            let calls = fs.calls() - before;
            fs.model().failing_call = None;
            fs.power_loss();
            let how = format!("{ops} operations, call {fails} failed, repeats: {repeats}");
            for (key, n) in acked {
                match get(&store(&fs), key) {
                    Ok(found) => assert_eq!(found, n.to_string(), "{how}: {key}"),
                    Err(e) => panic!("{how}: the acknowledged {key} is gone: {e}"),
                }
            }
            assert!(!marked || fs.open(&mark_path()).is_ok(), "{how}: no mark");
            calls
        };
        for ops in 1..=LIFE.len() {
            for fails in 0..=live(ops, 0, true) {
                live(ops, fails, true);
                live(ops, fails, false);
            }
        }
    }

    // ---------------------------------------------------- ProdDisk's crash model

    use crate::kernel::cron::CronRow;
    use charpente_core::db::{Db, DbConfig, Schema};
    use charpente_core::table::{Id, View};

    const NODE: &str = "/srv/node";

    /// One boot of a node over the page cache `fs` holds: its data directory,
    /// then `Db::open` — every filesystem call a fresh node makes before it
    /// can acknowledge a write.
    fn boot(fs: &CrashFs) -> io::Result<Db> {
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone()))?;
        // Any `#[table]` will do; cron's is the platform's own global one.
        Db::open(
            Box::new(disk),
            DbConfig::default(),
            Schema::new().table::<CronRow>(),
        )
    }

    /// `transact` returns `Ok` once the write's WAL frame is fsynced: an ack.
    fn write(db: &mut Db, id: u64, name: &str) -> Result<(), String> {
        db.transact(|tx| {
            tx.put(&CronRow {
                id: Id::from_raw(id),
                name: name.to_string(),
                interval_nanos: 1,
                next_due: WallTime::from_nanos(1),
            });
            Ok::<(), io::Error>(())
        })
        .map_err(|e| format!("{e:?}"))
    }

    /// The power goes out under a running node: nothing it does from here
    /// reaches the disk, including what a clean shutdown would have written
    /// (redb commits the store durably when its `Database` drops).
    fn power_cut(fs: &CrashFs, db: Db) {
        fs.power_out_after(0);
        drop(db);
    }

    /// The rows a node finds when it boots after the next power loss.
    fn rows_after_power_loss(fs: &CrashFs) -> Vec<String> {
        fs.power_loss();
        let db = boot(fs).expect("a node boots after a power loss");
        db.snapshot()
            .unwrap()
            .scan::<CronRow>()
            .unwrap()
            .into_iter()
            .map(|row| row.name)
            .collect()
    }

    /// The fresh node. `Db::open` syncs the data directory when it creates
    /// the store, before the log's `wal/` exists; the log's own barrier then
    /// covers the names inside `wal/` and not `wal/`'s entry in the data
    /// directory. Every write acknowledged before the first checkpoint
    /// rewrote that directory rests on an entry the next power loss drops.
    #[test]
    fn an_acked_write_on_a_fresh_node_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned(NODE); // the operator's, already durable
        let mut db = boot(&fs).unwrap();
        write(&mut db, 0, "first").unwrap();
        power_cut(&fs, db);
        assert_eq!(
            rows_after_power_loss(&fs),
            ["first"],
            "a write acknowledged on a fresh node was lost at the next power loss"
        );
    }

    /// The data directory's own entry, in its parent: only `new`'s start
    /// sync carries it, since no barrier climbs above the data directory.
    #[test]
    fn an_acked_write_on_a_node_that_created_its_data_directory_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned("/srv");
        let mut db = boot(&fs).unwrap();
        write(&mut db, 0, "first").unwrap();
        power_cut(&fs, db);
        assert_eq!(rows_after_power_loss(&fs), ["first"]);
    }

    /// An empty path names no directory: refused by name, never a panic
    /// (`Path::new("").parent()` is `None`, and `mkdir("")` is ENOENT).
    #[test]
    fn an_empty_data_directory_path_is_refused_by_name() {
        let Err(err) = ProdDisk::new("") else {
            panic!("ProdDisk::new accepted an empty path")
        };
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
        assert_eq!(
            err.to_string(),
            "the data directory path is empty — name the directory to use (a relative path is \
             taken from the working directory)"
        );
    }

    /// A GET, a LIST and a PUT each fsync an object file, and a failed one
    /// says it was an fsync, which file, and why a read runs one — a bare
    /// "Input/output error" from a GET leaves an operator nothing to go on
    /// (hard rule 5).
    #[test]
    fn a_failed_object_fsync_names_the_sync_the_object_and_the_fix() {
        let fs = CrashFs::provisioned(ROOT);
        let s = store(&fs);
        put(&s, "k", b"v").unwrap();
        fs.fail_next_sync("/bucket/k");
        assert_eq!(
            get(&s, "k").unwrap_err().to_string(),
            "object GET \"k\" failed: could not fsync object file \"/bucket/k\" (CrashFs: \
             injected fsync failure on /bucket/k) — an object a GET or LIST returns must be \
             durable first, so reading it runs this fsync (ObjectStore's contract); check the \
             disk under the bucket, and that its filesystem supports fsync"
        );
        fs.fail_next_sync("/bucket/k");
        assert_eq!(
            list(&s, "").unwrap_err().to_string(),
            "object LIST \"\" failed: could not fsync object file \"/bucket/k\" (CrashFs: \
             injected fsync failure on /bucket/k) — an object a GET or LIST returns must be \
             durable first, so reading it runs this fsync (ObjectStore's contract); check the \
             disk under the bucket, and that its filesystem supports fsync"
        );
        fs.fail_next_sync("/bucket/k.tmp");
        assert_eq!(
            put(&s, "k", b"w").unwrap_err().to_string(),
            "object PUT \"k\" failed: could not fsync object file \"/bucket/k.tmp\" (CrashFs: \
             injected fsync failure on /bucket/k.tmp) — an acknowledged PUT must be durable, \
             so its bytes are fsynced before the rename that names them (ObjectStore's \
             contract); check the disk under the bucket, and that its filesystem supports \
             fsync"
        );
    }

    /// The model's own negative space: a pin that arms a failure which
    /// never fires is testing nothing, so a power loss with one still armed
    /// fails the test rather than disarming it silently.
    #[test]
    #[should_panic(expected = "armed sync failures never fired before the power loss")]
    fn a_power_loss_with_an_armed_failure_that_never_fired_fails_the_test() {
        let fs = CrashFs::provisioned("/srv");
        fs.fail_next_sync("/never/synced");
        fs.power_loss();
    }

    /// A PUT refuses an empty bucket root by name, before it touches the
    /// filesystem: `new` refuses one first, but a PUT is polled on the
    /// kernel's thread, where a panic would take the node down with it.
    #[test]
    fn a_put_under_an_empty_bucket_root_is_refused_by_name() {
        let fs = CrashFs::new();
        let s = FsObjectStore::with_fs("", Box::new(fs.clone()));
        let err = put(&s, "k", b"v").expect_err("a PUT under an empty bucket root succeeded");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
        assert_eq!(
            err.to_string(),
            "object PUT \"k\" failed: the bucket root path is empty — name the directory to \
             use (a relative path is taken from the working directory)"
        );
        assert_eq!(fs.calls(), 0, "the refusal touched the filesystem");
    }

    /// A one-component relative root's parent is the working directory,
    /// `.`, and not the empty path, which no fsync can open: without that,
    /// `--data-dir data` fails every barrier. A real filesystem, because the
    /// crash model takes absolute paths only.
    #[test]
    fn a_one_component_relative_root_syncs_through_the_working_directory() {
        let mut suffix = [0u8; 8];
        ProdEntropy::new().unwrap().fill(&mut suffix);
        let tag = format!("{:016x}", u64::from_le_bytes(suffix));
        let data = format!("charpente-reldata-{tag}");
        let bucket = format!("charpente-relbucket-{tag}");
        let disk = ProdDisk::new(&data).and_then(|d| d.sync_dir("wal/"));
        let object = FsObjectStore::new(&bucket).and_then(|s| {
            s.put("k", b"v")?;
            s.get("k")
        });
        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&bucket);
        assert_eq!(disk.map_err(|e| e.to_string()), Ok(()));
        assert_eq!(object.map_err(|e| e.to_string()), Ok(b"v".to_vec()));
    }

    /// The data directory's parent must exist: `ProdDisk::new` creates the
    /// data directory and nothing above it, and refuses by name rather than
    /// create a directory whose entry no barrier's chain reaches.
    #[test]
    fn a_data_directory_whose_parent_is_missing_is_refused_by_name_and_nothing_is_created() {
        let fs = CrashFs::provisioned("/");
        let Err(err) = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())) else {
            panic!("ProdDisk::new created /srv to hold the data directory /srv/node")
        };
        assert_eq!(err.kind(), io::ErrorKind::NotFound, "{err}");
        assert_eq!(
            err.to_string(),
            "the data directory \"/srv/node\" has no parent directory: \"/srv\" is not an \
             existing directory, and charpente never creates a directory above the data \
             directory — an acknowledged write rests on every directory entry above it, and \
             charpente vouches only for the entries it creates and fsyncs. Create \"/srv\" \
             when you provision the machine and make it durable before the node starts (for \
             example, run `sync` after creating it), or point at a data directory whose \
             parent exists"
        );
        assert!(!fs.is_dir(Path::new("/srv")), "the refusal created /srv");
    }

    /// Why `new` syncs the data directory's parent at EVERY start, not only
    /// the start that created it: the boot that created the data directory
    /// failed to make its entry durable, and the next boot finds the
    /// directory there and creates nothing. Only a start sync that re-syncs
    /// what already exists keeps that boot's acknowledged writes. One armed
    /// failure: the first boot meets the parent in `ProdDisk::new`, before
    /// `Db::open` runs at all, so no store rebuild retries it.
    #[test]
    fn an_acked_write_after_a_boot_whose_directory_sync_failed_survives_the_next_power_loss() {
        let fs = CrashFs::provisioned("/srv");
        fs.fail_next_sync("/srv");
        let Err(err) = boot(&fs) else {
            panic!(
                "the first boot syncs the directory holding the data directory, and that sync \
                 fails"
            )
        };
        assert!(err.to_string().contains("injected fsync failure"), "{err}");
        assert!(
            err.to_string()
                .contains("could not fsync directory \"/srv\""),
            "{err}"
        );
        assert!(err.to_string().contains("at every start"), "{err}");

        let mut db = boot(&fs).expect("the next boot finds the data directory in the page cache");
        write(&mut db, 0, "first").unwrap();
        power_cut(&fs, db);
        assert_eq!(rows_after_power_loss(&fs), ["first"]);
    }

    /// `Disk::sync_dir`'s contract is every name starting with the prefix,
    /// and a flat name can sit in a directory below the one holding the
    /// prefix's last component. No platform name does today; `SimDisk` keeps
    /// one durable all the same, so `ProdDisk` must.
    #[test]
    fn a_barrier_keeps_every_name_under_its_prefix_however_deep() {
        let fs = CrashFs::provisioned(NODE);
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("archive/0/segment").unwrap();
        file.write_at(0, b"bytes").unwrap();
        file.sync().unwrap();
        disk.sync_dir("archive/").unwrap();
        drop((file, disk));
        fs.power_loss();
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        assert_eq!(disk.list("").unwrap(), ["archive/0/segment"]);
    }

    /// Why a barrier syncs its whole chain inside the data directory, not
    /// only the directories its own instance created: a boot whose `wal/`
    /// barrier failed at the data directory leaves `wal/` existing but not
    /// durable, and the next boot, with no power loss between, finds it
    /// there and creates nothing. Only a barrier that re-syncs what already
    /// exists keeps that boot's names.
    #[test]
    fn a_barrier_after_a_boot_whose_barrier_failed_resyncs_what_that_boot_created() {
        let fs = CrashFs::provisioned(NODE);
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("wal/0").unwrap();
        file.sync().unwrap();
        fs.fail_next_sync(NODE);
        disk.sync_dir("wal/")
            .expect_err("the first boot's barrier fails at the data directory");
        drop((file, disk));

        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("wal/0").unwrap();
        file.write_at(0, b"frame").unwrap();
        file.sync().unwrap();
        disk.sync_dir("wal/").unwrap();
        drop((file, disk));
        fs.power_loss();
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        assert_eq!(
            disk.list("").unwrap(),
            ["wal/0"],
            "a name the second boot's barrier kept was lost: its directory, created by the \
             boot whose barrier failed, was never re-synced into the data directory"
        );
    }

    /// A barrier on a name directly in the data directory syncs the data
    /// directory itself. One pin covers every such name — `role`, the
    /// witness slots (`witnesses.<n>`), `tables.redb` and its `.horizon`
    /// breadcrumb: none holds a `/`, so each maps to the same directory and
    /// the same one-sync chain here. That each caller barriers its name is
    /// the core's contract, held by the simulator's directory-entry loss
    /// (DESIGN §2) and the role and witness pins.
    #[test]
    fn a_barrier_on_a_name_in_the_data_directory_keeps_it() {
        let fs = CrashFs::provisioned(NODE);
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("role").unwrap();
        file.write_at(0, b"primary").unwrap();
        file.sync().unwrap();
        disk.sync_dir("role").unwrap();
        drop((file, disk));
        fs.power_loss();
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        assert_eq!(disk.list("").unwrap(), ["role"]);
    }

    /// A barrier that cannot fsync a directory on its chain says which one,
    /// what waits on it and by whose contract, and makes nothing durable:
    /// the name it was asked to keep is lost at the next power loss.
    #[test]
    fn a_failed_barrier_names_the_directory_and_the_contract() {
        let fs = CrashFs::provisioned(NODE);
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("wal/0").unwrap();
        file.sync().unwrap();
        fs.fail_next_sync(NODE);
        let err = disk.sync_dir("wal/").unwrap_err().to_string();
        assert!(
            err.starts_with(
                "could not fsync directory \"/srv/node\" (CrashFs: injected fsync \
                             failure on /srv/node) — a name is durable only once the directory \
                             holding it and every directory above it, up to the data \
                             directory, have been fsynced (Disk::sync_dir's contract); check \
                             that directory's permissions and the disk under it"
            ),
            "{err}"
        );
        drop((file, disk));
        fs.power_loss();
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        assert_eq!(disk.list("").unwrap(), Vec::<String>::new());
    }

    /// A destination `restore` created and then took back on a refusal
    /// stays gone across a power loss: `ProdDisk::new` made its creation
    /// durable (the start sync), so the removal must be durable too, or the
    /// power loss brings back a directory the operator never had. One that
    /// holds anything is never removed.
    #[test]
    fn a_removed_empty_data_directory_stays_removed_across_a_power_loss() {
        let fs = CrashFs::provisioned("/srv");
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fs.clone())).unwrap();
        let file = disk.open("held").unwrap();
        drop((file, disk));
        assert!(
            !remove_empty(&fs, Path::new(NODE)).unwrap(),
            "removed a directory holding a file"
        );
        assert!(fs.is_dir(Path::new(NODE)));
        fs.remove_file(Path::new("/srv/node/held")).unwrap();
        assert!(remove_empty(&fs, Path::new(NODE)).unwrap());
        fs.power_loss();
        assert!(
            !fs.is_dir(Path::new(NODE)),
            "a data directory removed after a refused restore came back at the power loss"
        );
    }

    /// A power cut after every filesystem call a fresh node makes, from
    /// creating its data directory through three acknowledged writes, and
    /// after the last. After each: the node boots, holds every write it
    /// acknowledged, and holds a cut write at most whole.
    #[test]
    fn every_power_cut_on_a_fresh_node_keeps_its_acked_writes() {
        let workload = ["first", "second", "third"];
        let total = {
            let fs = CrashFs::provisioned("/srv");
            let mut db = boot(&fs).unwrap();
            for (id, name) in workload.iter().enumerate() {
                write(&mut db, id as u64, name).unwrap();
            }
            fs.calls()
        };
        for cut in 0..=total {
            let fs = CrashFs::provisioned("/srv");
            fs.power_out_after(cut);
            let mut acked = Vec::new();
            let mut cut_off = None;
            if let Ok(mut db) = boot(&fs) {
                for (id, name) in workload.iter().enumerate() {
                    match write(&mut db, id as u64, name) {
                        Ok(()) => acked.push(*name),
                        Err(_) => {
                            cut_off = Some(*name);
                            break;
                        }
                    }
                }
                power_cut(&fs, db);
            }
            let found = rows_after_power_loss(&fs);
            let allowed_extra: Vec<&str> = cut_off.into_iter().collect();
            assert!(
                found.len() >= acked.len()
                    && found[..acked.len()] == acked[..]
                    && found[acked.len()..]
                        .iter()
                        .all(|n| allowed_extra.contains(&n.as_str())),
                "cut after {cut} of {total} filesystem calls: the node holds {found:?} — it \
                 acknowledged {acked:?}, and the write the cut interrupted was {cut_off:?}"
            );
        }
    }

    // ------------------------------------------------- a bucket whose disk goes away

    use crate::archive::manifest::{
        Manifest, SnapshotMeta, manifest_key, segment_key, snapshot_batch_key, snapshot_meta_key,
    };
    use crate::archive::restore::{RestoreOpts, restore};
    use crate::archive::{Archive, ArchiveConfig};
    use std::cell::Cell;
    use std::collections::BTreeSet;
    use std::ops::Range;

    /// The file by which a running store knows its bucket again. Spelled out, because an operator
    /// and every later release go by this name.
    const MARK: &str = "charpente-bucket.mark";
    const ARCHIVE: &str = "node-a";

    fn mark_path() -> PathBuf {
        Path::new(ROOT).join(MARK)
    }

    /// `FsObjectStore` over a disk that is mounted at the bucket root itself, and is away for the
    /// operations in `away`, counted from 1. What is written meanwhile goes to the directory
    /// underneath and is hidden again when the disk is back.
    struct OnAMount {
        fs: CrashFs,
        store: FsObjectStore,
        ops: Cell<usize>,
        away: Range<usize>,
        mounted: Cell<bool>,
    }

    impl OnAMount {
        fn new(fs: &CrashFs, away: Range<usize>) -> OnAMount {
            fs.create_dir(Path::new("/underneath")).unwrap();
            OnAMount {
                fs: fs.clone(),
                store: store(fs),
                ops: Cell::new(0),
                away,
                mounted: Cell::new(true),
            }
        }

        fn mount(&self, there: bool) {
            if self.mounted.replace(there) == there {
                return;
            }
            let (leaves, comes) = if there {
                ("/underneath", "/disk")
            } else {
                ("/disk", "/underneath")
            };
            self.fs.rename(Path::new(ROOT), Path::new(leaves)).unwrap();
            self.fs.rename(Path::new(comes), Path::new(ROOT)).unwrap();
        }

        fn backup_is_whole(&self) -> Result<Manifest, String> {
            let root = if self.mounted.get() { ROOT } else { "/disk" };
            let disk = FsObjectStore::with_fs(root, Box::new(self.fs.clone()));
            Ok(whole_backup(&disk)?.0)
        }
    }

    /// The manifest on the disk and the keys it names, if every one of them is on the disk, which
    /// is what a restore after losing the machine right now would need.
    fn whole_backup(disk: &FsObjectStore) -> Result<(Manifest, Vec<String>), String> {
        let text = |e: io::Error| e.to_string();
        let m = Manifest::decode(&read(disk, &manifest_key(ARCHIVE)).map_err(text)?);
        let m = m.map_err(text)?;
        let meta_key = snapshot_meta_key(ARCHIVE, m.generation, m.checksum);
        let meta = read(disk, &meta_key).map_err(text)?;
        let meta = SnapshotMeta::decode(&meta, m.format).map_err(text)?;
        let there: BTreeSet<String> = list(disk, "").map_err(text)?.into_iter().collect();
        let generation = m.generation;
        let batches = meta.tables.iter().flat_map(move |t| {
            (0u64..).zip(&t.checksums).map(move |(n, sum)| {
                snapshot_batch_key(ARCHIVE, generation, &t.name, n, Some(*sum))
            })
        });
        let segments = m.segments.iter();
        let segments = segments.map(|s| segment_key(ARCHIVE, generation, s.base_seq, s.checksum));
        let named: Vec<String> = batches.chain(segments).chain([meta_key]).collect();
        match named.iter().find(|key| !there.contains(*key)) {
            Some(key) => Err(format!("the manifest names \"{key}\", which is gone")),
            None => Ok((m, named)),
        }
    }

    fn read(s: &FsObjectStore, key: &str) -> io::Result<Vec<u8>> {
        match run(s, ObjectOp::Get { key: key.into() })? {
            ObjectDone::Get(bytes) => Ok(bytes),
            other => panic!("a Get completed as {other:?}"),
        }
    }

    /// The rows that `restore` brings back from the bucket into an empty data directory.
    fn restored(bucket: &CrashFs) -> Result<Vec<String>, String> {
        let fresh = CrashFs::provisioned(NODE);
        let disk = ProdDisk::over(PathBuf::from(NODE), Box::new(fresh.clone()));
        let opts = RestoreOpts {
            prefix: ARCHIVE.to_string(),
            force: false,
        };
        restore(
            &store(bucket),
            Box::new(disk.unwrap()),
            DbConfig::default(),
            Schema::new().table::<CronRow>(),
            opts,
            &mut |_| {},
        )
        .map_err(|e| e.to_string())?;
        Ok(names(&boot(&fresh).unwrap()))
    }

    impl ObjectStore for OnAMount {
        fn start(&self, op: ObjectOp) -> io::Result<()> {
            self.ops.set(self.ops.get() + 1);
            self.mount(!self.away.contains(&self.ops.get()));
            self.store.start(op)
        }

        fn poll(&self) -> Option<io::Result<ObjectDone>> {
            self.store.poll()
        }
    }

    fn archive_of(db: &mut Db, snapshot_every: u64) -> Archive {
        let cfg = ArchiveConfig {
            prefix: ARCHIVE.to_string(),
            writer: ARCHIVE.to_string(),
            snapshot_every,
            pin_segments: 64,
            read_budget_bytes: 8 << 20,
        };
        Archive::open(cfg, db).unwrap()
    }

    /// Steps `arc` until the bucket holds everything `db` has applied, calling `after` each time.
    /// The archive's errors are the store's, and it retries them.
    fn settle(
        arc: &mut Archive,
        db: &Db,
        store: &dyn ObjectStore,
        mut after: impl FnMut(),
    ) -> Result<(), String> {
        for _ in 0..2_000 {
            if arc.idle() && arc.archived_through() == db.last_applied() {
                return Ok(());
            }
            arc.catch_up();
            let _ = arc.step(db, store);
            after();
        }
        Err(format!(
            "the archive holds {:?} of {:?} after 2,000 steps (stopped: {})",
            arc.archived_through(),
            db.last_applied(),
            arc.stopped()
        ))
    }

    fn names(db: &Db) -> Vec<String> {
        let rows = db.snapshot().unwrap().scan::<CronRow>().unwrap();
        rows.into_iter().map(|row| row.name).collect()
    }

    /// A node that has archived three records and gone away: its data directory and its bucket.
    fn archived_node() -> (CrashFs, CrashFs) {
        let (data, bucket) = (CrashFs::provisioned(NODE), CrashFs::provisioned(ROOT));
        let mut db = boot(&data).unwrap();
        let mut arc = archive_of(&mut db, 0);
        let s = store(&bucket);
        for id in 0..3 {
            write(&mut db, id, &format!("row {id}")).unwrap();
            settle(&mut arc, &db, &s, || {}).unwrap();
        }
        (data, bucket)
    }

    /// One life of a node that has archived before. It rolls to a new generation, ships one more
    /// record and deletes the old one, with the bucket's disk away for the operations in `away`.
    /// Returns how many operations it took, and the first thing that went wrong.
    fn a_life_with_the_disk_away(away: Range<usize>) -> (usize, Result<(), String>) {
        let (data, bucket) = archived_node();
        let mut db = boot(&data).unwrap();
        let s = OnAMount::new(&bucket, away);
        let mut arc = archive_of(&mut db, 4);
        let before = s.backup_is_whole().unwrap().generation;
        let mut whole = Ok(());
        let mut lived = Ok(());
        // The snapshot was taken at the first record, so the fifth is the one that rolls.
        for ids in [3..5, 5..6] {
            for id in ids {
                write(&mut db, id, &format!("row {id}")).unwrap();
            }
            lived = lived.and_then(|()| {
                settle(&mut arc, &db, &s, || {
                    if whole.is_ok() {
                        whole = s.backup_is_whole().map(drop);
                    }
                })
            });
        }
        let ops = s.ops.get();
        s.mount(true);
        let done = whole.and(lived).and_then(|()| {
            let m = s.backup_is_whole()?;
            if m.generation == before || m.segments.is_empty() {
                return Err(format!(
                    "nothing rolled, or no span was shipped after it: {m:?}"
                ));
            }
            let (have, want) = (restored(&bucket)?, names(&db));
            if have == want {
                Ok(())
            } else {
                Err(format!("restored {have:?} of {want:?}"))
            }
        });
        (ops, done)
    }

    /// A bucket's disk drops and returns while the archive runs, and the directory underneath takes
    /// writes meanwhile. Wherever in a node's life it drops, and wherever it returns, the backup on
    /// the disk stays whole after every step, and the archive carries on by itself.
    ///
    /// Without a guard three places cost the backup: a snapshot object or a log span written
    /// underneath and then named by a manifest on the disk, and a manifest written underneath while
    /// the deletes that follow it reach the disk.
    #[test]
    fn a_disk_that_drops_and_returns_never_costs_the_backup() {
        let (ops, undisturbed) = a_life_with_the_disk_away(0..0);
        assert_eq!(undisturbed, Ok(()));
        assert!(
            ops > 12,
            "only {ops} operations: the sweep has nothing to cut"
        );
        let mut lost = Vec::new();
        for from in 1..=ops {
            for to in from + 1..=ops + 1 {
                if let (_, Err(why)) = a_life_with_the_disk_away(from..to) {
                    lost.push(format!("away for operations {from} to {}: {why}", to - 1));
                }
            }
        }
        assert!(
            lost.is_empty(),
            "{} outages of a life of {ops} operations went wrong:\n{}",
            lost.len(),
            lost.join("\n")
        );
    }

    /// `FsObjectStore` on a bucket whose machine can lose its power, while the app and so what the
    /// store remembers live on. The power is back before the next operation. After every operation it
    /// is judged what a power loss right then could leave.
    struct Judged {
        fs: CrashFs,
        store: FsObjectStore,
        /// Every object's bytes as they were sent, by key.
        sent: RefCell<BTreeMap<String, Vec<u8>>>,
        /// The manifests that may be in the bucket: the last one that was acknowledged, and those
        /// that failed since, which may have landed.
        manifests: RefCell<Vec<Vec<u8>>>,
        /// Whether the operation in flight is a PUT of the manifest.
        manifest_put: Cell<bool>,
        wrong: RefCell<Option<String>>,
    }

    impl Judged {
        fn judge(&self) -> Result<(), String> {
            for left in self.fs.if_the_power_went_out_now() {
                let left = store(&left);
                let (_, named) = whole_backup(&left)?;
                let manifest = read(&left, &manifest_key(ARCHIVE)).map_err(|e| e.to_string())?;
                if !self.manifests.borrow().contains(&manifest) {
                    return Err("an acknowledged manifest is gone".to_string());
                }
                let sent = self.sent.borrow();
                for key in named {
                    let found = read(&left, &key).map_err(|e| e.to_string())?;
                    if sent.get(&key).is_some_and(|bytes| *bytes != found) {
                        return Err(format!("\"{key}\" has {} of its bytes", found.len()));
                    }
                }
            }
            Ok(())
        }
    }

    impl ObjectStore for Judged {
        fn start(&self, op: ObjectOp) -> io::Result<()> {
            self.manifest_put.set(false);
            match &op {
                ObjectOp::Put { key, data } if *key == manifest_key(ARCHIVE) => {
                    self.manifest_put.set(true);
                    self.manifests.borrow_mut().push(data.clone());
                }
                ObjectOp::Put { key, data } => {
                    self.sent.borrow_mut().insert(key.clone(), data.clone());
                }
                _ => {}
            }
            self.store.start(op)
        }

        fn poll(&self) -> Option<io::Result<ObjectDone>> {
            let done = self.store.poll()?;
            if self.fs.model().calls_left == Some(0) {
                self.fs.power_loss();
            }
            if self.manifest_put.get() && done.is_ok() {
                let mut manifests = self.manifests.borrow_mut();
                let older = manifests.len() - 1;
                manifests.drain(..older);
            }
            if self.wrong.borrow().is_none() {
                *self.wrong.borrow_mut() = self.judge().err();
            }
            Some(done)
        }
    }

    enum Trouble {
        None,
        PowerCut(u64),
        FailedCall(u64),
    }

    /// A life like `a_life_with_the_disk_away`'s, with trouble at one call to the bucket's filesystem.
    /// Returns how many calls it made, and the first thing that went wrong.
    fn a_life_with(trouble: Trouble) -> (u64, Result<(), String>) {
        let (data, bucket) = archived_node();
        let mut db = boot(&data).unwrap();
        let s = Judged {
            fs: bucket.clone(),
            store: store(&bucket),
            sent: RefCell::default(),
            manifests: RefCell::new(vec![read(&store(&bucket), &manifest_key(ARCHIVE)).unwrap()]),
            manifest_put: Cell::new(false),
            wrong: RefCell::default(),
        };
        let mut arc = archive_of(&mut db, 4);
        let generation = whole_backup(&store(&bucket)).unwrap().0.generation;
        bucket.power_loss(); // nothing above may have made anything durable for the store
        let before = bucket.calls();
        match trouble {
            Trouble::None => {}
            Trouble::PowerCut(n) => bucket.power_out_after(n),
            Trouble::FailedCall(n) => bucket.model().failing_call = Some(before + n),
        }
        let mut lived = Ok(());
        // Five rows roll the generation, and so do four more. Each time a span follows.
        for ids in [3..5, 5..6, 6..9, 9..10] {
            for id in ids {
                write(&mut db, id, &format!("row {id}")).unwrap();
            }
            lived = lived.and_then(|()| settle(&mut arc, &db, &s, || {}));
        }
        let calls = bucket.calls() - before;
        let done = s
            .wrong
            .take()
            .map_or(Ok(()), Err)
            .and(lived)
            .and_then(|()| {
                let [left, _] = bucket.if_the_power_went_out_now();
                let (m, _) = whole_backup(&store(&left))?;
                if m.generation < generation + 2 || m.segments.is_empty() {
                    return Err(format!(
                        "it rolled less than twice, or shipped no span after that: {m:?}"
                    ));
                }
                let (have, want) = (restored(&left)?, names(&db));
                if have == want {
                    Ok(())
                } else {
                    Err(format!("restored {have:?} of {want:?}"))
                }
            });
        (calls, done)
    }

    /// The machine with the bucket loses its power after any one of the calls that the archive makes
    /// to its filesystem, or that call fails, and the store goes on with what it remembers. At every
    /// moment a power loss would leave a whole backup with everything that was acknowledged, and the
    /// archive carries on by itself.
    #[test]
    fn whichever_call_the_power_goes_out_at_the_backup_is_whole_and_goes_on() {
        let (calls, undisturbed) = a_life_with(Trouble::None);
        assert_eq!(undisturbed, Ok(()));
        assert!(
            calls > 200,
            "only {calls} calls: the sweep has nothing to cut"
        );
        let mut lost = Vec::new();
        for n in 1..=calls {
            if let (_, Err(why)) = a_life_with(Trouble::PowerCut(n)) {
                lost.push(format!("the power went out after call {n}: {why}"));
            }
            if let (_, Err(why)) = a_life_with(Trouble::FailedCall(n)) {
                lost.push(format!("call {n} failed: {why}"));
            }
        }
        assert!(
            lost.is_empty(),
            "{} of {} lives of {calls} calls went wrong:\n{}",
            lost.len(),
            2 * calls,
            lost.join("\n")
        );
    }

    /// On a real filesystem, with the directory moved away and an empty one in its place, and then
    /// with none, as when the bucket sits one level below the mount point. Every operation is
    /// refused, and not as an object that doesn't exist, which the archive would act on.
    #[test]
    fn a_bucket_that_is_away_is_refused_and_nothing_is_written_in_its_place() {
        let (root, disk) = (temp_root("mount"), temp_root("mount-disk"));
        let s = FsObjectStore::new(&root).unwrap();
        put(&s, "p/manifest", b"one").unwrap();
        std::fs::rename(&root, &disk).unwrap();
        std::fs::create_dir(&root).unwrap();
        let key = || "p/manifest".to_string();
        let every_op = || {
            [
                ObjectOp::Put {
                    key: key(),
                    data: b"two".to_vec(),
                },
                ObjectOp::Get { key: key() },
                ObjectOp::List { prefix: "".into() },
                ObjectOp::Delete { key: key() },
            ]
        };
        for op in every_op() {
            let err = run(&s, op).unwrap_err();
            assert_ne!(err.kind(), io::ErrorKind::NotFound, "{err}");
            for needle in [root.to_str().unwrap(), "empty or gone", "mounted"] {
                assert!(err.to_string().contains(needle), "no {needle:?} in: {err}");
            }
        }
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        std::fs::remove_dir(&root).unwrap();
        for op in every_op() {
            let err = run(&s, op).unwrap_err();
            assert_ne!(err.kind(), io::ErrorKind::NotFound, "{err}");
        }
        assert!(!root.exists(), "a PUT made a second bucket");

        std::fs::rename(&disk, &root).unwrap();
        assert_eq!(get(&s, "p/manifest").unwrap(), "one");
        put(&s, "p/manifest", b"two").unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `/dev` is a filesystem of its own on macOS and Linux. Everything that isn't sure is `false`.
    #[test]
    fn one_filesystem_is_named_only_when_the_device_numbers_say_so() {
        let dir = temp_root("one-filesystem");
        let data = dir.join("data");
        std::fs::create_dir_all(&data).unwrap();
        let bucket = dir.join("bucket");
        assert!(on_one_filesystem(&bucket, &data), "it is made in {dir:?}");
        std::fs::create_dir(&bucket).unwrap();
        assert!(on_one_filesystem(&bucket, &data));

        let link = |name: &str, to: &str| {
            let link = dir.join(name);
            std::os::unix::fs::symlink(to, &link).unwrap();
            link
        };
        for elsewhere in [
            PathBuf::from("/dev"),
            PathBuf::from("/dev/bucket"),
            link("to-a-disk", "/dev"),
            link("to-a-disk-that-is-away", "/no/such/disk"),
            dir.join("no/parent"),
            PathBuf::new(),
        ] {
            assert!(!on_one_filesystem(&elsewhere, &data), "{elsewhere:?}");
        }
        assert!(!on_one_filesystem(&bucket, &dir.join("no-data")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A clean-up took the mark and left the bucket. The refusal must not blame the mount, and has
    /// to say how the mark is put back. A process that found the mark there can take it back at
    /// once. One that made it can't be sure that its first uploads went to this bucket, so it has
    /// to start over, and its first upload makes the mark again.
    #[test]
    fn a_bucket_that_lost_only_its_mark_says_so_and_how_to_put_it_back() {
        let fs = CrashFs::provisioned(ROOT);
        let made_it = store(&fs);
        put(&made_it, "k", b"v").unwrap();
        let found_it = store(&fs);
        assert_eq!(get(&found_it, "k").unwrap(), "v");
        fs.remove_file(&mark_path()).unwrap();

        let touch = format!("touch \"{}\"", mark_path().display());
        for (s, says, never) in [
            (&found_it, touch.as_str(), "restart"),
            (&made_it, "restart", "touch"),
        ] {
            let err = put(s, "k", b"w").unwrap_err().to_string();
            for needle in [MARK, "still holds other files", says] {
                assert!(err.contains(needle), "no {needle:?} in: {err}");
            }
            for wrong in [never, "mounted"] {
                assert!(!err.contains(wrong), "{wrong:?} in: {err}");
            }
        }
        assert_eq!(get(&store(&fs), "k").unwrap(), "v", "a refused PUT landed");

        fs.create(&mark_path()).unwrap(); // what `touch` leaves
        put(&found_it, "k", b"w").unwrap();
        fs.remove_file(&mark_path()).unwrap();
        put(&store(&fs), "k", b"x").unwrap(); // a restart
        assert!(fs.open(&mark_path()).is_ok(), "it was not put back");
    }

    /// A bucket from an earlier release has no mark. The first upload makes one, so a bucket that
    /// the archive refuses never gets one.
    #[test]
    fn a_bucket_without_a_mark_gets_one_only_from_an_archive_that_accepts_it() {
        let (data, bucket) = archived_node();
        bucket.remove_file(&mark_path()).unwrap();
        let s = store(&bucket);

        let replacement = CrashFs::provisioned(NODE);
        let mut db = boot(&replacement).unwrap();
        let mut arc = archive_of(&mut db, 0);
        let _ = settle(&mut arc, &db, &s, || {});
        write(&mut db, 0, "somebody else's").unwrap();
        settle(&mut arc, &db, &s, || {}).unwrap_err();
        assert!(arc.stopped());
        assert!(bucket.open(&mark_path()).is_err(), "it marked the bucket");

        let mut db = boot(&data).unwrap();
        let mut arc = archive_of(&mut db, 0);
        write(&mut db, 3, "row 3").unwrap();
        settle(&mut arc, &db, &store(&bucket), || {}).unwrap();
        assert!(bucket.open(&mark_path()).is_ok(), "it made no mark");
    }

    #[test]
    fn the_mark_is_never_an_object() {
        let fs = CrashFs::provisioned(ROOT);
        put(&store(&fs), "k", b"v").unwrap();
        assert!(fs.open(&mark_path()).is_ok());
        assert_eq!(list(&store(&fs), "").unwrap(), ["k"]);
        assert!(list(&store(&fs), "charpente").unwrap().is_empty());
        // Neither a key nor an archive's prefix can take its name.
        assert!(!is_flat_name(MARK));
        assert!(!is_flat_name(&format!("{MARK}/manifest")));
        assert!(is_flat_name(&format!("p/{MARK}")));
    }
}
