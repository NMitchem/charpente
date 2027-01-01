# Building an app on charpente

Look up a signature first in `examples/api.rs`, which ships in the `charpente` crate
(`crates/charpente/examples/api.rs` in a checkout): one compiled page that uses every
attribute, transaction method, `App` and kernel call, and sim helper with its types, while
this guide teaches how each one is used.

*(This file is compile-gated: every `rust` code block below is extracted
and built by `crates/guide-examples` — `cargo build -p guide-examples` fails
if a block stops compiling. A `text` block preceded by the line
`<!-- pinned -->` is gated too: `crates/guide-examples/tests/doc_truth.rs`
proves every fragment of 16+ characters outside a `<placeholder>` still
appears in a source or test file under `crates/` or `examples/`, so a quoted
error message cannot silently drift from what the code emits.
Sections 1–4 cover the persistence layer:
project setup, tables, the database, and transactions. Sections 5–7 cover
the deterministic kernel: HTTP, jobs, and cron. Section 8 covers sim
testing — writing `tests/sim.rs`, running `charpente test --sim`,
replaying a failure's seed, and `charpente verdict`, the one run a change
is accepted on. Section 9 is an error index: look up the
message you're staring at. Section 10 covers replication; section 11
covers realtime SSE subscriptions; section 12 covers migrations —
evolving a `#[table]` row's shape safely; section 13 covers `describe` —
the machine-readable contract of a mounted app; section 14 covers the
generated TypeScript client — deriving `Wire`, 64-bit integers, and
`gen-client`/`check-client`; section 15 covers the archive — configuring
one, the notices it raises, and restoring a data directory from a
bucket; section 16 covers tenant scoping — `scoped_by`, opening a scope,
and the cross-tenant capability.)*

## 1. Project setup

Install the CLI once. The crate is `charpente-cli`; the binary it installs is `charpente`:

```text
cargo install charpente-cli
```

Then scaffold an app and run its gates:

```text
charpente new myapp
cd myapp
cargo clippy --all-targets -- -D warnings   # hard rule 1, in your app
charpente test --sim                        # seeded fault-injection runs
charpente test --mutants --file src/lib.rs --test-package myapp   # every mutant your properties miss
```

`charpente new` writes seven files and does nothing else — no `git init`, no build, no
prompts. It refuses a name cargo would reject, a Rust keyword or a reserved crate or
build-directory name, and an existing path, each by name.

| File | What it is |
|---|---|
| `Cargo.toml` | the manifest below, byte for byte |
| `clippy.toml` | the fence: the standard-library calls a transaction must never make |
| `.gitignore` | `/target` and `/data` |
| `src/lib.rs` | one table, one route, one job, one event, and `build_app` |
| `src/main.rs` | `charpente::launch(...)` — one line (§13) |
| `tests/sim.rs` | four properties in the give-up idiom (§8), each excusing an acked note's missing effect only where the platform says recovery cut its commit (`excuse_absence`), their inputs drawn with `sim.input()` and the recovery judged in a fault-free tail |
| `verdict.toml` | the two holes `charpente verdict` may leave in the scaffold, each argued: `src/main.rs`, which no sim check runs, and `build_app`, whose one mutant cannot compile (§8) |

### `Cargo.toml`

A charpente app is a Rust crate that links against the `charpente` platform
crate and compiles into one binary. Deployment is one binary and one data
directory — no database server, queue service, or config store to
provision. Two dependencies: `charpente`, and `serde` for the request and
response types you define — `charpente` re-exports serde, but
`#[derive(Deserialize)]` looks the crate up by name in your own dependency
list (§5). This is the file `charpente new myapp` writes; a test holds the
two together:

```toml
[package]
name = "myapp"
version = "0.1.0"
edition = "2024"
rust-version = "1.99"

[dependencies]
charpente = "0.9"
serde = { version = "1", features = ["derive"] }

[dev-dependencies]
charpente-sim = "0.9"

[[test]]
name = "sim"
harness = false

[lints.clippy]
disallowed_methods = "deny"
disallowed_types = "deny"

# redb, charpente's table store, takes most of a simulated run's time, so it is
# optimised in dev builds too.
[profile.dev.package.redb]
opt-level = 3

# redb reads extra pages as it opens a store only with these on, and a simulated
# read can fail. On in both builds, so a seed replays the same run in each.
[profile.release.package.redb]
debug-assertions = true
```

`rust-version` is the oldest toolchain the app builds with. Cargo checks it
before compiling anything, and an older `rustc` is refused by name, with the
version the package requires and the one it found.

`charpente-sim` is dev-only: it drives your app's tables, routes, jobs, and
time through a deterministic simulator with seeded fault injection, and
never links into the shipped binary. The `[[test]] name = "sim", harness =
false` block is required for `charpente test --sim` (§8): it tells Cargo to
build a `tests/sim.rs` binary without the default libtest harness, so the
sim runner supplies its own `main` instead.

The two `[profile]` tables are about `redb`, the table store under every
`charpente` app. Cargo takes profiles only from the manifest at the root of the
build, never from a dependency, so charpente cannot set them for you. The first
takes away most of the time a sim run needs and changes nothing about what the
run does. The second is what makes a seed one run: at open, `redb` checks its
pages only when `debug-assertions` are on, each page that check reads from the
disk is an operation the simulator draws a delay and a possible error for, and
one draw more moves every later one. Without the table, a rare seed is one run
under `charpente test --sim` and another in a `--release` build of the same
test, so a failure can be missing where you go to replay it.

**An app made before `charpente new` wrote these tables needs both added by
hand.** Upgrading charpente does not add them, and nothing warns that they are
missing. An app that is a member of a workspace needs them in the workspace
root's `Cargo.toml`: Cargo ignores a member's profiles, with a warning.

charpente requires one exact version of `redb`, the one its own suites run on, so
every app has that store engine and no other. If your app uses `redb` 4.x for
something of its own, it has to use the same version, or Cargo finds no solution.

charpente 0.8.2 and older asked for `redb = "4.3.0"`, which Cargo reads as "4.3.0 or any newer
4.x". charpente's own tests ran on 4.3.0, and an app made since 2026-10-13 got 4.4.0, 4.5.0 or
4.6.0, whichever was the newest then. From 0.9.0 on such an app goes back to 4.3.0, and a data
directory that the newer one wrote opens as it is: the file format is the same, and both versions
read the same rows from 65,600 crash states of each other's stores. Nothing is known to have gone
wrong with the newer ones. Three things differ on 4.3.0:

- a seed replays another run than it did, since the two write their file in different steps;
- its page cache grows by about 3 bytes for each commit until it is full, 4 MB after 1.28 million
  commits. redb fixed that in 4.4.0;
- if its file is damaged in a certain way, it can open it as an empty or an older one and say
  nothing. redb fixed that in 4.6.0. In the eight cases we made, charpente filled such a store from
  its log, or refused the start by name if the log no longer went back far enough.

### The fence

`clippy.toml` names the standard-library calls a transaction must never
make, each with what to use instead: the clocks and timed waits
(`SystemTime::now`, `Instant::now`, `thread::sleep`), threads, the filesystem
(the `std::fs` functions, and the `Path` methods that look at the disk, such as
`exists`), the network and name lookups, the environment, the arguments and the
working directory (`std::env`), stdin, other processes, `process::exit`, the
panic hook, and `HashMap` for its hash seed. It also names charpente's own
production edge: `ProdDisk` and the rest of `charpente::prod`, and the functions
of `charpente::serve`, and `charpente_sim::harness::main`, which only
`sim_tests!` calls. `charpente::launch` is not among them. The
`[lints.clippy]` lines above turn each into an error, so a handler that reaches
for the wall clock is refused at `cargo clippy` by name:

```text
error: use of a disallowed method `std::time::SystemTime::now`
  --> src/lib.rs:51:17
   |
   = note: ambient wall clock — use the Clock trait (DESIGN.md §1)
```

The Clock trait is `charpente::core::io::Clock`, beside `Entropy`, `Disk` and
`Net` in the same module. A handler or a job never needs it, since it reads the
time with `tx.now()` (§7). A sim workload that calls `sim.clock().wall()` does,
because `wall` is the trait's method: `use charpente::core::io::Clock;`.
DESIGN.md ships with charpente's repository, not with the crate, so where a
fence reason says "DESIGN.md §1", this section and §4's "What a transaction
cannot do" are the shipped equivalent.

It is the platform's own fence (its CLAUDE.md hard rule 1) minus the entries
that guard platform internals, and a test keeps it a subset. Where a real
edge needs ambient IO — the production `Disk` your `main` mounts, or a port it
reads from the environment — the sanctioned form is
`#[allow(clippy::disallowed_methods)]` on that one statement, or on that one
function, with a rationale comment, never at file level. The examples in this
guide carry it where they mount the edge themselves. The scaffold's one-line
`main.rs` needs none, and its `verdict.toml` already argues that file to
`charpente verdict` (§8), so settings read there make no new hole.

### The data directory

`charpente::prod::ProdDisk` is the production mount for the `Disk` trait —
the sanctioned place ambient filesystem calls happen. Every table's backing
file and the write-ahead log's segments live under one root directory, as
flat relative names (`tables.redb`; WAL segments are named by their
zero-padded 20-digit base sequence, so the first is
`wal/00000000000000000000.log`); subdirectories are created on demand.
**The data directory's parent must exist, and the node must be able to read
it.** `ProdDisk::new` creates the data directory itself when it is absent, and
never a directory above it: `./data` works on a fresh checkout, while
`/srv/app/node` with no `/srv/app` is refused at startup by name (`charpente
failed to start: the data directory "/srv/app/node" has no parent directory:
"/srv/app" is not an existing directory, ...`). Create the parent when you
provision the machine, and make it durable before the node starts — a bare
`mkdir -p` leaves the new entries in the page cache, so follow it with `sync`.
The reason is durability: an acknowledged write rests on every directory entry
above it. Every directory barrier fsyncs the whole chain from the directory it
names up to the data directory; `ProdDisk::new` fsyncs the data directory's
parent, which holds the data directory's own entry, at every start, before
anything is acknowledged; and the parent's own entry is yours. That start sync
also means a parent the node cannot read stops the start there, under the same
line, rather than inside your app's first barrier. An empty path is
refused by name too. `restore --to` follows the same rule.

**One process has a data directory at a time.** Two would each append to the log
from where they found it, over what the other one has acknowledged since.
`ProdDisk::new` locks the file `charpente.lock` in the directory, before it reads
or writes anything else there, and refuses a directory that another process has:

<!-- pinned -->
```text
the data directory "<path>" is in use by another process, and two would each lose writes that the other acknowledged. Fix: stop that process and start again. On this machine `lsof "<path>/charpente.lock"` names it; a directory on a network filesystem can also be in use on another one
```

`launch` prints that after `charpente failed to start: ` and exits 1. It doesn't
wait, so have a deploy stop the old process before it starts the new one. Where
the old one is stopped only once the new one is healthy, as in a Kubernetes
rolling update with one replica, neither gives way and the old one serves on:
use the `Recreate` strategy there. The lock goes with its process, `kill -9` included: no stale one is ever left, and
the file may stay. Don't delete it under a running node, which lets a second one
in. Beside a live node you can run `describe`, `charpente promote` and
`charpente switchover`. A second node is refused, and so are `restore` into that
directory and a program of yours that opens it with `ProdDisk`.

**A directory that a newer release wrote is refused** before anything in it is read.
Later releases will leave a file in it whose name begins with `charpente.format.`, and
`ProdDisk::new` refuses a directory that has one:

<!-- pinned -->
```text
the data directory "<path>" was written by a newer release than this one, charpente <version>: it holds <files>. Don't remove that: this release would then start, and could cut off the end of the log. Nothing was changed. Fix: start the release that wrote it. To go back to this one, use the copy you made before the upgrade, in a directory of its own. For a restore, name another directory
```

So copy the directory before you upgrade, with the node stopped. What was written after
the copy is not in it. Don't copy it back over the upgraded directory: that leaves the
newer release's files among the old ones. And never delete the `charpente.format.` file to
get a start through. It is all that keeps an older release from cutting a log it can't read.

The data directory has to be on a filesystem with file locks (`flock`), and is
refused by name on one without. Over NFS on Linux the lock keeps another machine
out too, unless the mount keeps locks to itself (`nolock`, `local_lock`). On a
folder that Docker Desktop shares from the host (a bind mount; seen with 4.90.0
on a Mac), another container or the host doesn't see the lock: both start, and
acknowledged writes are lost. Use a named volume there. Within
one process the rule is yours to keep: open one `App` or `Db` on a directory.

```rust
use charpente::prod::ProdDisk;

/// Opens the app's one data directory, creating it if it doesn't exist yet
/// (its parent must).
#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn open_data_dir(path: &str) -> std::io::Result<ProdDisk> {
    ProdDisk::new(path)
}
```

Paths handed to a `Disk` must be relative flat names — never absolute, never
containing a `.` or `..` segment, never empty. Violating this is a contract
panic ("Disk paths are relative flat names like \"wal/000001.log\" — got
\"...\""), not a recoverable error.

## 2. Tables

A table is a plain struct annotated `#[table]`. The macro generates the
`Row` implementation (the byte encoding, the table's name, its index list)
plus one lookup function per `#[index]` field.

### The `#[table]` contract

- It declares its tenancy: `#[table(scoped_by = Org)]` if every row belongs
  to one tenant (§16), or `#[table(global)]` if its rows belong to none. A
  bare `#[table]` is a compile error naming both — the platform never guesses
  which a table is, and the built-in tables (`Session`, `ApiKey`, …) are
  `global` like any other.
- The struct must be a non-generic, braced struct with named fields — a
  table is one concrete row shape.
- It must have an `id` field of type `Id<Self>` — a typed primary key.
  `Id<Invoice>` is not `Id<Org>`, and neither is a bare `u64`. By
  convention (every example here follows it) `id` is declared first, but
  the macro only checks that the field exists and that its type is
  `Id<Self>` (the rejection list below), never its position.
- Every other field's type must implement `Codec` — charpente's own
  deterministic, versionless (v0) encoding, not serde. `Codec` is
  implemented for `u8`/`u16`/`u32`/`u64`/`i8`/`i16`/`i32`/`i64`, `bool`,
  `String`, `Vec<u8>`, `Option<T> where T: Codec`, `Id<T>` for any `T`, and
  `WallTime` (`charpente::core::io::WallTime`, stored as its `u64`
  nanoseconds). `WallTime` is not `Wire`, so a body, response or event field
  carries one as `WireU64(t.as_nanos())`, and `WallTime::from_nanos(w.0)`
  reads it back.
  A field type that isn't `Codec` fails as an ordinary trait-bound error at
  the macro's generated encode/decode code, not a custom message.
- Fields encode and decode **in declaration order** — reordering fields
  changes the byte layout of every row already durable on disk.

```rust
use charpente::{Id, View, table};

struct Org; // referenced only through its typed id below

#[table(global)]
struct Invoice {
    id: Id<Invoice>,
    #[index]
    org: Id<Org>,
    amount_cents: i64,
    memo: Option<String>,
    paid: bool,
}

/// `#[index]` on a field generates an exact-match lookup named
/// `by_<field>`. It takes any `View` — a `Snapshot` outside a transaction,
/// or a `Tx` inside one — and returns every row with that key, in id order.
fn invoices_for_org(view: &impl View, org: Id<Org>) -> std::io::Result<Vec<Invoice>> {
    Invoice::by_org(view, &org)
}
```

`global` here because this section is about `#[index]`, not tenancy; a real invoice table
belongs to its tenant and would say `#[table(scoped_by = Org)]` (§16) — which also retires
the `org` column, because the scope is the key prefix.

A table can carry any number of `#[index]` fields; each gets its own
function with this exact shape:

```rust,ignore
fn by_<field>(view: &impl View, key: &<FieldType>) -> std::io::Result<Vec<Self>>
```

### `#[index]` works on any `Codec` field, including a hand-rolled enum

`#[index]`'s only requirement is the same one every table field already
has: the field type implements `Codec`. The generated index-key function
is nothing but `Codec::encode`, and the lookup it feeds
(`View::scan_by`) is bounded on `key: &impl Codec` — there is no separate
`Eq`/`Hash`/`Ord`/serde bound. A hand-rolled `Codec` enum — a status
field, say — can carry `#[index]` exactly like an `Id<T>` or a `String`
field can:

```rust
use charpente::core::table::Codec;
use charpente::{Id, View, table};
use std::io;

enum InvoiceState {
    Draft,
    Final,
    Paid,
}

impl Codec for InvoiceState {
    fn encode(&self, out: &mut Vec<u8>) {
        let tag: u8 = match self {
            InvoiceState::Draft => 0,
            InvoiceState::Final => 1,
            InvoiceState::Paid => 2,
        };
        tag.encode(out);
    }

    fn decode(input: &mut &[u8]) -> io::Result<Self> {
        match u8::decode(input)? {
            0 => Ok(InvoiceState::Draft),
            1 => Ok(InvoiceState::Final),
            2 => Ok(InvoiceState::Paid),
            other => Err(io::Error::other(format!(
                "invalid InvoiceState tag {other} — schema drift or corruption"
            ))),
        }
    }
}

#[table(global)]
struct Invoice {
    id: Id<Invoice>,
    #[index]
    state: InvoiceState,
}

/// Generated by `#[index]` on `state`, same shape as any other indexed
/// field: an exact-match lookup, in id order.
fn final_invoices(view: &impl View) -> std::io::Result<Vec<Invoice>> {
    Invoice::by_state(view, &InvoiceState::Final)
}
```

When a query doesn't fit an exact-match index — a range or "greater
than" scan, which `#[index]` doesn't support in v0 — the fallback is
`tx.scan::<Invoice>()` filtered in Rust: correct, just not indexed. Reach
for that before assuming a `Codec` field can't be indexed at all.

### Adding and removing an index

An index isn't part of a table's shape, so it needs no new version (§12). Put `#[index]` on a
field and the next start builds the index from the rows that are there, before anything is
served. Take it away and charpente stops keeping its entries. Put it back and it is built again.

A build reads the whole table once for each index it builds. The time grows with the rows and with
the number of indexes, and nothing is served until it is done. For a large table, time it first on
a copy of the data directory, taken while the app is stopped, and check that your deploy waits that
long. Reading a large table fills the store's page cache (redb's, whose default limit of 1 GiB
charpente leaves as it is), and a build holds up to a million index entries besides. On disk, a new
index takes room beside the table, and one that is built again needs room for a second copy while
the old one is still there. A line on stderr before and after each index names it, its table and
the number of rows. Only an index that was finished survives a kill: the next start keeps those,
and begins the one it was building again. A table that is migrated in the same start (§12) is the
exception: all its indexes are built in one transaction at the end of the migration, with one line
for each and no count, and after a kill they begin again. The store lists the indexes that match
their rows, and an ordinary start builds nothing. A start that is refused because a table has
another shape than the build can take that table's indexes off the list, and the next start of a
build that can read the rows builds them again.

On a replicated pair (§10), start both nodes at once when a deploy only adds an index. Each builds
its own before it answers the other, and a restarted primary takes no writes until its followers
answer, so one after the other they are down for both builds. A new version of a table still needs
the primary first (§12).

A build has to decode every row of the table. If one doesn't decode, the start is refused with the
names of the table and the row, and no row has changed. That happens when a type inside the row
changed without a new version of the table (§12). Change the type back, or start the build that
wrote the row. If the table has rows of both shapes by now, write the type's `Codec` by hand so
that it reads both, and give the table a new version, so that all its indexes are built again.
Those that the table already had hold the old shape's keys, and a lookup would miss them.

That list knows an index by its name. **If you write a `Row` by hand and change what an
`IndexDef`'s `key` writes, change its `name` too**, or lookups go on using the old entries. With
`#[table]` the name is the field's. A new type for the field is a new version of the table, and so
is a `Codec` you change by hand (§12), and a migration builds the table's indexes again.

**The store can't see a change inside a field's type** (§12). If you deploy one without a new
version of the table, its indexes may no longer match the rows, and no start repairs them until the
table gets one. It can't see any change to a hand-written `Row` either, so give its indexes new
names when its fields change.

### Generating ids for rows created inside a transaction

Every example above takes a row's `id` from somewhere outside the
transaction — a `:param` in the route path, or a value the caller
supplied. That works when a row has a natural external identity, but
breaks down for a row created *inside* a transaction with nothing to
source an id from — a child row for each entry of a request body's
`Vec<...>`, say.

There is no platform id-generation primitive for `#[table]` rows in v0
(the platform's own internal job-id counter is not exposed to app code).
The pattern: a singleton counter row per id space, read, incremented, and
written back inside the same transaction that needs a fresh id. This is
safe without a lock or an atomic op because transactions are serialized
through one writer (§4) — two transactions racing to claim an id can
never both observe the same counter value, since the second one only
starts after the first has already committed its increment (or aborted
without writing anything at all).

```rust
use charpente::{Id, Tx, View, table};
use std::io;

#[table(global)]
struct IdCounter {
    id: Id<IdCounter>,
    next: u64,
}

/// One counter row per id space you need (line items, reminders, …),
/// keyed by an arbitrary `seq` value you pick per space.
fn next_id<T>(tx: &mut Tx, seq: u64) -> io::Result<Id<T>> {
    let counter_id = Id::<IdCounter>::from_raw(seq);
    let mut counter = tx.get(counter_id)?.unwrap_or(IdCounter {
        id: counter_id,
        next: 0,
    });
    let value = counter.next;
    counter.next += 1;
    tx.put(&counter);
    Ok(Id::from_raw(value))
}
```

Bit-packing an id out of a caller-supplied parent id (e.g. `(invoice_id
<< 20) | index`) is tempting but unsafe in general: a caller-supplied id
is an arbitrary `u64`, and shifting an arbitrary `u64` left can silently
wrap and collide with another parent's children. The counter-row pattern
above has no such ceiling.

### What the macro rejects

Every rejection happens at compile time, and the message names the contract
and the fix. The first rejection is the one every table meets once — a
declaration with no tenancy stance:

<!-- pinned -->
```text
`<table>` declares no tenancy — a table says which. Add one of these to its `#[table(…)]`, keeping any arguments it already has: `scoped_by = Org` if every row belongs to one tenant (the key becomes `(scope, id)` and a bare `Tx` cannot read it), or `global` if its rows belong to no tenant. Neither is the default.
`global` and `scoped_by = <scope>` on one table — a table is one or the other; drop one
`global` given twice — write it once
```

`<table>` is the struct's name. The other six rejections are about the
struct's shape:

```rust,ignore
// no `id` field at all
#[table(global)]
struct Ping { hits: u64 }
// "missing `id: Id<Ping>` field — every #[table] row needs a typed primary
//  key (add `id: Id<Ping>`)"

// `id` isn't `Id<Self>`
#[table(global)]
struct Ping { id: u64, hits: u64 }
// "the `id` field of a #[table] must be `Id<Ping>` — a typed id, never a
//  bare integer"

// `#[index]` on the primary key
#[table(global)]
struct Ping { #[index] id: Id<Ping>, hits: u64 }
// "`id` is the primary key — it is already the fastest lookup; remove
//  #[index]"

// not a braced struct with named fields (tuple structs and unit structs
// both hit this)
#[table(global)]
struct Ping(u64);
// "#[table] needs named fields — `Ping` must be a braced struct with an
//  `id: Id<Ping>` field"

// enums and unions cannot be rows
#[table(global)]
enum Ping { A, B }
// "#[table] applies to structs — enums and unions cannot be rows"

// generic structs — a table is one concrete row shape
#[table(global)]
struct Ping<T> { id: Id<Ping<T>>, data: T }
// "#[table] structs cannot be generic — a table is one concrete row shape;
//  make `Ping` non-generic"
```

A row that fails to decode at runtime (schema drift, corruption, a
reordered field) fails with, for example, `"row decode: 3 trailing bytes
after a Ping row — schema drift or corruption"`.

## 3. The database

`Db` composes the write-ahead log with the typed table store behind one
writer:

```rust,ignore
pub fn open(disk: Box<dyn Disk>, cfg: DbConfig, schema: Schema) -> std::io::Result<Db>
```

`Schema` is a builder that registers every `#[table]` type your app writes.
Replay works from raw log bytes and needs each type's codec to reconstruct
rows and maintain indexes:

```rust
use charpente::prod::ProdDisk;
use charpente::{Db, DbConfig, Id, Schema, table};

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn open(data_dir: &str) -> std::io::Result<Db> {
    let disk = ProdDisk::new(data_dir)?;
    let schema = Schema::new().table::<Counter>();
    Db::open(Box::new(disk), DbConfig::default(), schema)
}
```

Registering the same table type twice is a contract panic ("Schema: table
\"Counter\" registered twice — register each #[table] type once").
`Db::open` registers four tables of its own before yours — the job queue
`charpente.jobs`, the event log `charpente.events`, the migration record
`charpente.schema_versions` and the intents record `charpente.intents` — so
registering any of them yourself hits the same panic. They are the platform's: no app
code reads or writes one (§6, "Job rows are the platform's"; §16, "Where the guarantee
stops"), and code that holds the `Db` reads them through `db.snapshot()`.

`DbConfig` names the WAL's directory and segment rotation size, and the
table store's file name:

```rust
use charpente::DbConfig;
use charpente::core::log::WalConfig;

fn config() -> DbConfig {
    DbConfig {
        wal: WalConfig {
            dir: "wal".to_string(),
            segment_bytes: 64 << 20, // 64 MiB
        },
        store_path: "tables.redb".to_string(),
        retain_segments: 2,
        checkpoint_every: 4096,
        event_retention: 65_536,
        migration_batch_size: 1000,
    }
}
```

`DbConfig::default()` already sets exactly these values — most apps never
construct one by hand. `retain_segments` and `checkpoint_every` govern
`Db::checkpoint`'s log GC, covered next. `event_retention` bounds the
built-in `charpente.events` table the same way: each checkpoint deletes all
but the newest `event_retention` event rows (`Db::event_floor()` reports the
smallest id still retained). `migration_batch_size` caps how many rows one
schema-migration transaction rewrites at a time. A batch of large rows closes
earlier, so that it always fits in one WAL record. It must be at least 1: a batch
of 0 rewrites nothing, so `migrate_schema` refuses by name, before writing
anything, when a table is due to migrate and the size is 0.

### Recovery, behaviorally

`Db::open` opens the table store first; if redb rejects the store file's
bytes (a crash mid-creation can leave bytes redb refuses to read), it's
discarded and rebuilt — the store is a materialization of the log, never a
second source of truth. Only that verdict costs the store: `Store::open`
reports it as `table::StoreRejected` (corrupted, a file format that needs a
manual upgrade, or not a redb file), and any other open failure — an IO
error from the disk — is returned by `Db::open` with the site and the fix
named and the store left as it was, so retrying the open is the fix. The one
exception says so in its text: a store file cut shorter than redb's header,
which no crash leaves and no retry fixes. Its fix depends on the log beside
it, and the text names the right one: while the log still reaches seq 0,
remove the file and the next boot rebuilds it; once the log is compacted,
restore the node from a replica or backup (DESIGN §4). On a replicated node
that restore is a re-seed, and every text that names it says so in the same
breath: clear the data directory and restart the node configured as a follower
of the current primary, never with a primary config (§10). A rebuild only works
while the log still holds everything back
to seq 0, though: `Db::checkpoint(&mut self)` durably persists the store,
then deletes WAL segments below the checkpoint (`DbConfig::retain_segments`
floors how much it keeps; `checkpoint_every` auto-fires the cadence every N
committed records, `0` to disable it and checkpoint only by hand). Once the
log has been compacted this way, a rejected store is unrecoverable
locally — `Db::open` returns a named error instead of a silent (wrong)
rebuild, naming the fix: restore from a replica/backup, or widen
`retain_segments` (for a store whose bytes name an older redb file format, it
says that no charpente release wrote one, so the version byte is damage, and
names redb 2.6's `Database::upgrade()` for a format-2 file something else
wrote). A store whose records stop short of the log's base is refused the same
way, by name, whatever the horizon breadcrumb beside it says: a store file that
is missing, or holds no records, beside a compacted log, or an older copy put
back without its log. And if there is no log at all beside a store that redb
rejects, that holds no records or that is missing, the breadcrumb
(`tables.redb.horizon`) is the last thing that says there were any. Such a
directory is refused too, and nothing in it is deleted:

<!-- pinned -->
```text
Nothing in this directory can give back the acknowledged records from seq 0 to seq <n>, and a start would serve an empty node.
```

A damaged store file leaves it, and so does a `restore` that was cut short: run
that one again, into the same directory. To empty a node on purpose, empty the
whole directory, not only the store and the log. Removing or replacing the store
is never a fix once the log is compacted. For a follower the text names the re-seed instead, with the
config it must restart under (§10). `Db::open` then recovers the write-ahead log and replays
every durable record after the store's last checkpoint back into it, so a
reopened `Db` reflects every transaction that ever committed, even one the
store hadn't caught up to when the process died. Recovery can itself fail
under an IO fault; `Db::open` is idempotent, so the caller's answer to a
failed open is simply to retry it. Outside a transaction, `Db::snapshot() ->
io::Result<Snapshot>` gives the same read surface (a `View`) for read-only
queries — inside a transaction, reads additionally see the transaction's
own writes, covered next.

## 4. Transactions

Every state change goes through one transaction:

```rust,ignore
pub fn transact<T, E>(
    &mut self,
    f: impl FnOnce(&mut Tx) -> Result<T, E>,
) -> Result<T, TxError<E>>
```

`f` runs synchronously against a `Tx`: reads see this transaction's own
writes first, then any writes already staged in the same commit batch —
`transact` runs a batch of exactly one, so that level is always empty here —
then the store snapshot the batch began from. `Tx` implements `View` (`get`,
`scan`, `scan_by`), so `Invoice::by_org` from §2 works on a `Tx` exactly as
it does on a `Snapshot`, for every table of the app's own. An index read
(`by_<field>`, `scan_by`) sees the transaction's own writes like any other
read: a row put under the key is in it, and a row deleted, or put again under
another key, is not. The platform's own
tables are read through a `Snapshot` alone (§16, "Where the guarantee stops").
On `Ok`, every buffered write, enqueue, and emit
commits as ONE durable log record — all or nothing — and only then applies
to the store. On `Err(TxError::App(_))`, nothing happened at all: no log
position consumed, nothing written. On `Err(TxError::Io(_))` the outcome is
unknown — the record may already be durable (below).

```rust
use charpente::core::table::{Codec, Unscoped};
use charpente::{Db, Id, Job, Tx, TxError, View, event, table};
use std::io;

#[table(global)]
struct Invoice {
    id: Id<Invoice>,
    amount_cents: i64,
    paid: bool,
}

struct SendReceipt {
    invoice: u64,
}

impl Codec for SendReceipt {
    fn encode(&self, out: &mut Vec<u8>) {
        self.invoice.encode(out);
    }
    fn decode(input: &mut &[u8]) -> io::Result<SendReceipt> {
        Ok(SendReceipt {
            invoice: u64::decode(input)?,
        })
    }
}

impl Job for SendReceipt {
    const NAME: &'static str = "send_receipt";
    // The payload's shape, recorded beside every enqueue; a Pending job is
    // only ever decoded by a binary whose FINGERPRINT matches (§6). `#[job]`
    // computes it from the fields; by hand, change it whenever the fields
    // change.
    const FINGERPRINT: u64 = 0x5E4D_0001;
    // A global job: it belongs to no tenant (§6, §16).
    type Scope = Unscoped;
    // `RETRY` defaults to `RetryPolicy::DEFAULT` — retry/backoff and cron
    // are covered in a later section.
}

#[event(global)]
struct InvoiceFinalized {
    invoice: Id<Invoice>,
}

/// The row update, the receipt job, and the realtime event all commit in
/// the one transaction — or none of them do.
fn finalize(db: &mut Db, id: u64) -> Result<(), TxError<io::Error>> {
    db.transact(|tx: &mut Tx| {
        let mut inv = tx
            .get::<Invoice>(Id::from_raw(id))?
            .ok_or_else(|| io::Error::other("invoice not found"))?;
        if inv.paid {
            return Err(io::Error::other("invoice already paid"));
        }
        inv.paid = true;
        tx.put(&inv);
        tx.enqueue(SendReceipt { invoice: id });
        tx.emit(InvoiceFinalized {
            invoice: Id::from_raw(id),
        });
        Ok(())
    })
}
```

`Job` needs `Codec`, a `NAME` and a `FINGERPRINT`, implemented by hand today
(v0); `#[job]` derives the rest of a job's registration for you (a later
section). Write a hand-written struct `Codec` as `SendReceipt`'s is: its
fields' own codecs in declaration order, decoded in that same order, which is
the layout `#[table]`, `#[job]` and `#[event]` derive (§2), so reordering a
field changes the bytes. `#[event]` derives everything an event needs in one step: `Codec`
(the log format), `Event` (`NAME` is the snake_case of the type name — §11 has
the exact splitting rule — and `FINGERPRINT` is the payload's structural
fingerprint, recorded beside every emit, §11 "Changing an event"), `Serialize`
(the wire format `#[route(SSE …)]` subscribers receive, §11), `Wire` (that wire
format's schema, so the contract can name it), and an `EventEntry` impl so
`events![...]` can register it (§11).
Because the payload IS what a subscriber receives, it obeys the wire rules a
route's types obey — which is why `InvoiceFinalized.invoice` above is
`Id<Invoice>` and not the bare `u64` the `SendReceipt` *job* beside it carries:
a job payload never leaves the process, an event payload is a JSON document
someone parses. `tx.put` and `tx.delete` cannot fail — they only
buffer a write into the transaction's overlay; `tx.get`/`scan`/`scan_by`
return `io::Result` because they read through the snapshot. A transaction
that never calls `put`/`delete`/`enqueue`/`emit` writes nothing and consumes
no log position — read-only queries are free.

Enqueuing also takes the app's own key for the job: `tx.enqueue_keyed(key,
job)` carries it on the job's row, and the platform never dedupes on it. It is
not the idempotency key an outbound job's call carries — the platform mints
that one (see Outbound jobs below). An empty key is a contract panic
("contract: an `enqueue_keyed` app key names the job's external identity — it
cannot be empty"). One more hard limit: all of a
transaction's buffered effects together must fit in one 16 MiB log record —
a transaction that doesn't panics with "transaction effects are N bytes but
one log record holds at most 16777216 — split the work into smaller
transactions".

### `TxError`'s four variants

`TxError<E>` has four variants, and this block matches the real type — a
variant rename or addition breaks the guide's compile gate:

```rust
use charpente::TxError;

/// The four arms differ in what they promise: `App` means nothing was
/// written; `Io` means the outcome is unknown (details below); `NotPrimary`
/// means this node is a read-only follower and nothing was even attempted;
/// `Verifying` means this node cannot yet tell whether it is allowed to
/// write, and nothing was attempted either.
fn describe<E: std::fmt::Display>(err: &TxError<E>) -> String {
    match err {
        TxError::App(e) => format!("rejected by the app — nothing was written: {e}"),
        TxError::Io(e) => format!("platform IO failure — outcome unknown: {e}"),
        TxError::NotPrimary { primary } => {
            format!("read-only follower — writes go to {primary} instead")
        }
        TxError::Verifying { unreached } => {
            format!("still verifying witnesses {unreached:?} — writes are on hold")
        }
    }
}
```

The distinction is load-bearing. `App(E)` is whatever `f` returned as
`Err` — your own rejection, or an IO failure hit while *reading* inside the
transaction (both surface through the closure's own `Result<T, E>`); either
way, **nothing was written**. `Io` is a platform failure outside `f`'s own
logic: opening the read snapshot before `f` runs, or appending/syncing the
committed record's log entry after `f` returned `Ok`. That second case is
genuinely ambiguous — the record may already be durable and will reappear
after the next recovery even though the caller was told the commit failed —
so treat `TxError::Io` as "unknown," never as "definitely didn't happen."
The exceptions are an `Io` carrying one of `Group::stage`'s three refusals,
each read with its own `of`. A `JobShapeRefusal`
(`charpente::core::db::JobShapeRefusal::of`) is an enqueue that disagrees with a
job name this binary mounts on its shape, its tenancy or whether it is outbound
(§6, "Changing a job's fields" and "Outbound jobs"). A
`TableWriteRefusal` (`charpente::core::db::TableWriteRefusal::of`) is a write
the `Schema` disagrees with about its table: a table it does not register
(add `.table::<T>()`), a scoped `Row` whose `TABLE` is an unscoped table's or
the reverse, or a put or delete through any Rust type other than the one
registered under that name. A `#[table]` type's table name is its struct
name, so two `#[table] struct Invoice` in different modules collide this way
even when their fields, and so their fingerprints, are the same. The text
names the type that wrote and the registered one: write the registered type,
or give the other one another name. A `TableBehindRefusal`
(`charpente::core::db::TableBehindRefusal::of`) is a write to a table that still
waits for its migration, and only code that writes before the node runs can meet
it (§12, "Writing rows before the node starts"). A read of such a table is refused
with the same type, by the read itself (§12, "Reading a table that waits for its
migration"). Each refusal comes before
anything was written, and a retry of the first two cannot succeed. The HTTP layer
answers either of them with a 500 carrying the refusal's own text, and in a job handler
either is an attempt, retried and then dead-lettered. The broader
`Refusal::of` is not that predicate: it also matches a refusal apply raises
after the log sync (a replicated record decoded under a mismatched shape),
whose record may already be durable. A read through a type other than the
registered one, a `Tx` or `ScopedTx` read or an `across_tenants` scan, is
refused too, by the read itself, as a `TableReadRefusal`
(`charpente::core::db::TableReadRefusal::of`). It names the table, the type
that read and the registered one, offers the same two fixes, and returns no
row. It reaches your code through the read's `io::Result`, so a route that
returns it with `?` answers a 500 carrying its text, and in a job handler it
is an attempt.
`NotPrimary { primary }` fires only when `f` had at least one effect to
write and this node has been marked a read-only follower
(`Db::forbid_writes`, DESIGN §5) — reads and effect-free transactions never
see it; the HTTP layer maps it to 421, naming `primary`.

`Verifying { unreached }` (M2 sub-project 0b) also fires only when `f` had
at least one effect to write — reads and effect-free transactions never see
it either. It means this node was a durable primary before it restarted and
has not yet confirmed that none of its followers (its "witnesses") were
promoted while it was down (`Db::verify_writes`). Unlike `NotPrimary`, there
is no primary address to name: this node does not know whether one exists
elsewhere, and it may still be the legitimate primary itself. `unreached` is
the witness set this node is verifying, fixed at the moment the gate closed;
the HTTP layer maps it to 503, naming them. It does not shrink as individual
witnesses answer — the stderr notice described in §10 is where the live
per-witness detail lives. The state is transient — writes resume automatically
(`Db::allow_writes`) the moment every witness confirms it was never
promoted, with no caller action needed.

### What a transaction cannot do

`f` only ever receives `&mut Tx` — no `Disk`, `Clock`, `Entropy`, or `Net`
handle reaches inside it. There is no way to await a network call from
inside a transaction: `f`'s signature is a plain, synchronous `FnOnce(&mut
Tx) -> Result<T, E>`, not `async`, so writing `.await` inside it is a
compile error, not a runtime one:

```rust,ignore
db.transact(|tx| {
    tx.put(&row);
    fetch_from_the_network().await?; // error[E0728]: `await` is only
                                      // allowed inside `async` functions
                                      // and blocks
    Ok::<_, std::io::Error>(())
})
```

Nothing in the type system stops you from calling an ambient clock or
randomness function (`std::time::SystemTime::now()`, OS randomness, …)
inside `f` — charpente's own crates ban these mechanically with a clippy
`disallowed-methods`/`disallowed-types` deny-list (`clippy.toml`) enforced
in CI, not by review; adopt the same deny-list in your own app for the same
guarantee.

## 5. HTTP

`App` owns the `Db` plus a router, and the kernel loop runs it:
`charpente::serve` decodes real hyper traffic and feeds the kernel ("Starting
the server", below), and in sim a `SimSource` feeds the same kernel (§8,
"Driving the whole app in a sim"). The kernel opens each request's transaction
at its step's time, so a route's `tx.now()` reads that time. Outside the
kernel, `App::handle(request: Request) -> Response` runs one request, for a
test, in a transaction with no time, and `App::handle_at(request, now)` gives
it one (§7). A `Response`'s fields are public: `status: u16`, `headers:
BTreeMap<String, String>` and `body: Vec<u8>`. Every request that reaches a
matched route, and is not refused first for its body's size or its intent id
(below), runs inside exactly one
transaction: routing runs first (an unmatched request never opens one),
then the session lookup and your handler run inside the transaction §4
covers, the one the kernel opens for the request.

### The `#[route]` argument convention

`#[route(METHOD "/path/:param", ...)]` goes on a free function (`METHOD` is
one of `GET`, `POST`, `PUT`, `PATCH`, `DELETE`, `SSE`; exactly one of `, auth`,
`, public` or `, public(Org)` follows the path — a route says which callers
reach it, and `public(Org)` adds that every caller may act inside the `Org`
tenant it opens (see "A route's stance" below); a route that says none is a
compile error naming all three; `auth` is covered under Sessions below). The
macro checks the
function's argument list against the path and emits the glue that extracts,
decodes, and dispatches to it. The handler can live in any module of the crate,
with any visibility of its own (private, `pub(super)`, `pub(in path)` or
wider), and `routes![handlers::x]` mounts it from wherever its module can be
named, the root included:

- The first argument must be named exactly `tx`, typed `&mut Tx`.
- Then one argument per `:param` in the path, **in path order**, each named
  exactly like its param (`:id` needs an argument named `id`). Its type
  must implement **both** `FromParam` (parses the path segment; a bad one
  fails as a named 400, not a panic) **and** `Wire` (§13 — the client needs
  a schema for it too). `String`, and `Id<T>` for a `#[table]` type `T`,
  satisfy both: `Id<T>` crosses the wire only because its schema names
  `T`'s table, so an `Id` of a plain struct is a compile error naming the
  fix. Any other id is carried as a `WireU64` in a body or response field,
  and as a `String` in a path param, because `WireU64` is not `FromParam`.
  `u64` implements `FromParam` but not `Wire` — a bare `u64` path param is
  a compile error whose note names all three fixes: `Id<T>` for a row id,
  `WireU64` in a body or response field, and `String` in a path param.
- Then one argument per request header the route declares with
  `headers(arg = "Name", …)` among its flags, **in declaration order**, each
  named as its binding (`headers(sig = "X-Signature")` needs an argument
  named `sig`). It is a `String` when a request must carry the header (one
  that arrives without it is a named 400 before the handler runs) or an
  `Option<String>` when it may omit it; any other type is a compile error
  saying to take a `String` and parse it in the handler. The declared name
  matches the header in any case. A credential header (`Authorization`,
  `Proxy-Authorization`, `Cookie`) is refused at compile time: the caller is
  read through `ctx.principal()`.
- Then at most one body argument: a JSON value, of any type that is both an
  owned deserializable AND `Wire` (`serde::de::DeserializeOwned + Wire` —
  the glue's actual bound; a type borrowing from the input won't compile,
  and neither will one missing `#[derive(Wire)]`), or `RawBody`, the bytes
  as received, under the same body cap. `RawBody` has `bytes()`,
  `into_bytes()` and `json::<T>()`, which decodes them with the same named
  400s a JSON body argument gets.
- Then, optionally, a trailing argument named exactly `ctx`, typed `&Ctx`
  (session access — see Sessions below). `Ctx` borrows from the request's
  group (`Ctx<'g>`), and `&Ctx` elides that, so a handler never names it. A
  helper that returns something borrowed out of a `Ctx` must say which
  borrow: `fn subject_of<'c>(ctx: &'c Ctx) -> Option<&'c str>`. Left elided,
  it is `error[E0106]: missing lifetime specifier`.

The handler returns `Result<T, ApiError>` where `T: serde::Serialize + Wire`,
or `Result<T, Conflict<C>>` when it can refuse with a typed 409 (below),
where `C` has `T`'s bounds. Both type arguments are written out. The
`Result<_, _>` shape itself is enforced too, and named (a bare return value is
a compile error naming the fix, `-> Result<YourResponseType, ApiError>`); on
`Ok`, the glue emits `Response::json(<status>, &value)`, where `<status>` is
200 unless the route declares `status = 201` or `status = 202` (below).

```rust
use charpente::core::table::Id;
use charpente::http::{ApiError, App, AppConfig, Ctx};
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, View, Wire, route, routes, table};
use serde::Deserialize;

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
}

// A route's request body must be `Wire` too (§13) — `#[derive(Wire)]` sits
// alongside `Deserialize`, one for the schema, one for the actual parse.
#[derive(Wire, Deserialize)]
struct NoteBody {
    text: String,
}

// tx, then :id (named `id`, path order), then the JSON body, then `ctx`. A
// path param is a wire position too, so it is `Id<Note>`, not a bare `u64`.
#[route(POST "/notes/:id", public)]
fn create_note(tx: &mut Tx, id: Id<Note>, body: NoteBody, ctx: &Ctx) -> Result<Id<Note>, ApiError> {
    let _ = ctx; // available; this route just doesn't need a session
    tx.put(&Note {
        id,
        text: body.text,
    });
    Ok(id)
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, id: Id<Note>) -> Result<String, ApiError> {
    Ok(tx.get(id)?.ok_or(ApiError::NotFound)?.text)
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new().table::<Note>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount(routes![create_note, get_note]))
}
```

`routes![...]` accepts path-qualified handlers too, not just bare
identifiers in scope — `routes![handlers::create_note]` works exactly like
`routes![create_note]` after `use handlers::create_note;`.

`Request`'s shape (what a handler ultimately runs against, one layer down):
`method: Method`, `path: String`, `query: BTreeMap<String, String>`,
`headers: BTreeMap<String, String>` (keys lowercased), `body: Vec<u8>`. It
is `Clone`. `query` is parsed from the URL's `?...` suffix at construction; a
plain `#[route]` handler still has no argument-convention access to it (only
`#[route(SSE ...)]`'s platform-extracted resume cursor reads it today).

### Answering 201 or 202, and refusing with a typed conflict

A route answers 200 when its handler returns `Ok`. A POST, PUT, PATCH or
DELETE route that creates something or accepts work for later says so with the
`status` flag, `status = 201` or `status = 202`, and its `Ok` value is then
answered with that status and the same JSON body. `status = 200` is accepted
and means what writing nothing means. A GET or SSE route answers 200 only: a
read creates and accepts nothing, so `status = 201` on one is refused. Any
other value is refused too, 204 included, because a route's answer carries its
value as JSON.

A handler that can refuse with a typed 409 returns `Result<T, Conflict<C>>`.
`Conflict::Refused(c)` is the route's own refusal, answered 409 with the body
`{"conflict": <c as JSON>}`. `Conflict::Api(e)` is every other refusal the
handler has, answered as `e` is answered anywhere else. `From<ApiError>` and
`From<io::Error>` are implemented, so `?` on a read or on a helper that
returns `ApiError` works exactly as it does under `Result<T, ApiError>`.
`C` is `Serialize + Wire`, like `T`. A `String` is allowed, for a route that
wants a 409 carrying a sentence. `describe` lists `C` as the route's
`conflict` (§13) and the generated client types it (§14).

A refusal is an abort. The transaction the request staged is discarded exactly
as an `ApiError` discards it, so a handler that wrote a row and then refused
leaves no row, and no intent record is written for it either. A copy re-sent
under the same `Idempotency-Key` therefore runs the handler again, against
whatever state it finds, and may be answered differently from the first copy
whose reply was lost. A 201 or 202 is recorded with its status. A copy
answered from the record gets that status back with `Idempotent-Replayed:
true`, including after a deploy that changed the route's declared status.
The platform's own refusals keep their status and their `{"error": ...}` body:
409 for a slot another request's id holds, 409 for a reply that carried a
credential or was over the cap, and 422 for a key reused with another body.
A client tells the app's 409 from those by the `conflict` key.

A hand-built `Route` states its `status` and `conflict` itself, and the kernel
holds each fresh answer to them before anything commits: an `Ok` with another
status, or a conflict from a route that declares none, is answered 500 naming
the route, and nothing the request staged is written. Mounting a `Route` whose
`status` is outside 200 to 202 panics, and so does mounting a stream route
whose `status` is not 200 or that declares a `conflict`, since a stream answers
neither. A `#[route]` cannot trip any of these.

A note edit that is refused while the note is locked, with the conflict naming
who holds the lock:

```rust
use charpente::core::table::Id;
use charpente::http::{ApiError, Conflict};
use charpente::{Tx, View, Wire, route, table};
use serde::{Deserialize, Serialize};

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
    locked_by: String, // empty when nobody holds the lock
}

#[derive(Wire, Deserialize)]
struct EditBody {
    text: String,
}

#[derive(Wire, Serialize)]
struct Locked {
    by: String,
}

#[route(PATCH "/notes/:id", public)]
fn edit_note(tx: &mut Tx, id: Id<Note>, body: EditBody) -> Result<String, Conflict<Locked>> {
    let mut note = tx.get(id)?.ok_or(ApiError::NotFound)?;
    if !note.locked_by.is_empty() {
        return Err(Conflict::Refused(Locked { by: note.locked_by }));
    }
    note.text = body.text;
    tx.put(&note);
    Ok(note.text)
}

#[route(POST "/notes/:id", public, status = 201)]
fn create_note(tx: &mut Tx, id: Id<Note>, body: EditBody) -> Result<String, ApiError> {
    tx.put(&Note { id, text: body.text.clone(), locked_by: String::new() });
    Ok(body.text)
}
```

A locked note answers `409` with `{"conflict":{"by":"ada"}}` and keeps its text.
A missing note answers `404` with `{"error":"not found"}`, through `?` and
`Conflict::Api`. A create answers `201` with the text as JSON.

### Returning rows from a route: storage shape vs. wire shape

A handler's return type only needs `T: serde::Serialize + Wire` (above) —
nothing requires `T` to be a `#[table]` row, and `#[table]` does not derive
`Serialize` or `Wire` for you: a row's storage shape (`Id<T>`'s own `Codec`, §2) and
its wire shape are separate concerns on purpose, kept apart even though
`Id<T>` also implements `Serialize`/`Deserialize` — as a decimal string,
never a JSON number, because `u64` values above 2^53 lose precision
silently in JavaScript clients.

The fix is the one every other example in this guide already uses without
saying so: convert to a plain response type first. `Id<T>` belongs directly
in that view type — there's no need to unwrap it to a bare `u64` with
`.raw()` to make it serializable.

```rust
use charpente::http::{ApiError, App, AppConfig};
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Id, Schema, Tx, View, Wire, route, routes, table};
use serde::Serialize;

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
}

/// The wire shape: `Id<Note>` crosses as a decimal string, so it appears
/// directly here — no `.raw()` unwrap, no separate id type. `#[derive(Wire)]`
/// is what lets this type appear in a route's response schema (§13).
#[derive(Wire, Serialize)]
struct NoteView {
    id: Id<Note>,
    text: String,
}

impl From<Note> for NoteView {
    fn from(row: Note) -> Self {
        NoteView {
            id: row.id,
            text: row.text,
        }
    }
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, id: Id<Note>) -> Result<NoteView, ApiError> {
    Ok(tx.get(id)?.ok_or(ApiError::NotFound)?.into())
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new().table::<Note>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount(routes![get_note]))
}
```

Storage rows and wire responses are different concerns regardless of the
serde question — this DTO conversion is good hygiene even for a `Codec`
field type that happens to also implement `Serialize`.

### Mounting routes, and the conflict panic

`App::open(...)` returns the platform-registered `App`; `.mount(routes![...])`
adds a batch of routes, checking every new route against every route already
mounted. Two routes with the **same method and the same shape** — the same
sequence of literal-vs-`:param` segments, so both could match one real path
— panic at mount time, not at request time:

```rust
use charpente::http::{ApiError, App};
use charpente::{Id, Tx, route, routes, table};

#[table(global)]
struct Note {
    id: Id<Note>,
}

// A path param is a wire position too — `Id<Note>`, not a bare `u64`.
#[route(GET "/notes/:id", public)]
fn by_id(tx: &mut Tx, id: Id<Note>) -> Result<Id<Note>, ApiError> {
    let _ = tx;
    Ok(id)
}

#[route(GET "/notes/:key", public)]
fn by_key(tx: &mut Tx, key: String) -> Result<String, ApiError> {
    let _ = tx;
    Ok(key)
}

// `/notes/:id` and `/notes/:key` are the same shape under the same method —
// both could match `GET /notes/42` — so mounting both panics with:
// "route conflict: GET /notes/:key (fn by_key) collides with GET
//  /notes/:id (fn by_id) — two routes with the same method and shape can
//  both match one path; change one pattern"
fn mount_conflicting(app: App) -> App {
    app.mount(routes![by_id, by_key])
}
```

A literal segment beats a `:param` at the same position instead of
conflicting — `/notes/all` and `/notes/:id` can coexist, and a request for
`/notes/all` always prefers the literal route.

### Auth: sessions, API keys, and the resolution ladder

`App::open` registers two platform tables of its own alongside yours —
`Session` (`id: Id<Session>`, `#[index] token_hash: String`, `subject:
String`, `expires_at: WallTime`) and `ApiKey` (`id: Id<ApiKey>`, `#[index]
key_hash: String`, `subject: String`, `created_at: WallTime`) — both inside the
commit point, so a login or a minted key is a durable, replicated
transaction like any other. **Only the hash is ever stored:**
`token_hash`/`key_hash` are lowercase-hex SHA-256 of the raw credential, which
`charpente::auth::hash_token(raw: &str) -> String` computes; the
raw string exists only in the response that mints it and never reaches disk
(a sim property scans every durable file in the run and proves it).

Every request gets a `Ctx`, built inside the same transaction as your
handler, carrying:

- `ctx.principal() -> Option<&Principal>` — the authenticated identity, if
  any. `principal.subject()` is the subject the credential was minted for,
  and `principal.via()` names which rung authenticated it
  (`Via::Session(id)`, `Via::ApiKey(id)`, or `Via::Oidc`; `charpente::auth::Via`, whose
  `id` is the matched row's `Id<Session>` or `Id<ApiKey>`). Read the subject
  from here on any `auth` route, whatever the credential kind. A `Principal`
  is read-only to your code: its fields are private, so the only principals
  are the ones the ladder produced. It is not `Clone` either, so the only one
  your code holds is the `&Principal` this request's `Ctx` lends, which ends
  with the request: no principal can be parked in a `static` for a later
  request to hand `tx.open_scope`. So `Tenant::authorize` can trust the one
  it is handed: the ladder produced it, for the request that is asking.
- `ctx.session() -> Option<&Session>` — a compatibility accessor: the
  `Session` row, but only when the principal authenticated `via` a session
  (bearer or cookie); `None` for an API-key or OIDC principal.
- `ctx.create_session(tx, subject) -> String` — inserts a `Session` row and
  returns its raw token (a login). `expires_at` is this request's wall-clock
  `now` plus `AppConfig::session_ttl` (default 30 days).
- `ctx.create_api_key(tx, subject) -> String` — inserts an `ApiKey` row and
  returns the raw key: `"ck_"` + 64 hex chars (the prefix makes a leaked key
  grep-able for scanners). Revoke a key by deleting its row —
  `tx.delete::<ApiKey>(id)`, an ordinary write — after checking that the row's
  `subject` is the caller's: an id names a key, it does not show the caller holds
  it (`revoke_key` below). Revoking a key ends that key alone: a session or key
  minted by a request that presented it stays live.
- `ctx.revoke(tx)` — deletes the current session (logout); a no-op without
  one.

One credential mint per request, of either kind. The raw token/key is 32
entropy bytes drawn once *before* the transaction starts, so
`create_session` and `create_api_key` share a single mint budget — calling
either a second time in one request panics: "Ctx::create_session/create_api_key
called twice in one request — one credential mint per request".

A `Session`'s or `ApiKey`'s `id` is the first 64 bits of that same draw: the
raw token's first 16 hex characters (after `ck_` for a key). The ladder finds a
row by the hash of the whole raw token, and the other 192 bits stay secret, so
showing a holder the id of their own credential (to revoke it, say) is fine.
Show it to no one else: each id is a quarter of a credential.

**The resolution ladder.** Before your handler runs, the platform turns the
request's credential into a `Principal`, in this order:

1. `Authorization: Bearer <t>` where `<t>` contains exactly two `.` — judged
   as a JWT and OIDC-verified (below). With no verifier mounted, a JWT-shaped
   bearer is an unrecognized credential, never a fall-through to the hash
   path.
2. Any other bearer — SHA-256'd and matched against the `ApiKey` index, then
   the `Session` index (a session past its `expires_at` is treated as
   absent).
3. A `charpente_session=<t>` cookie — the same hash path as 2. Only a
   `Bearer` header is ever OIDC-verified; a cookie value that happens to
   contain two dots still goes down the hash path.
4. Nothing presented — `principal` is `None`.

`#[route(METHOD "/path", auth)]` rejects the request before your handler runs
when the principal is `None`. With `public`, the route always runs and
`ctx.principal()` is whatever the ladder resolved (possibly `None`) — though a
handler that then opens a tenant scope with no principal gets a 401 of its
own, unless the route declared `public(Org)` (below) — but a
*presented* credential is still resolved and rejected even on a public
route, so a garbage bearer never reaches a handler.

The 401s are named and fixed — copy these verbatim if you assert against
them:

<!-- pinned -->
```text
authentication required — send "Authorization: Bearer <token>" or the charpente_session cookie
unrecognized credential — it may have been revoked; obtain a new one
session expired — log in again
```

The first fires when an `auth` route saw no credential; the second for a
bearer/cookie that matched no live row (garbage, revoked, or a JWT-shaped
bearer with no OIDC configured); the third for a session past its TTL. Expiry
is judged on wall time: `expires_at` is a `WallTime` (UTC nanoseconds since the
Unix epoch, `charpente::core::io::WallTime`), and under the kernel each
request's `now` is the node's `Clock::wall` reading, held so that it never runs
backwards (§7, "Clock errors"). So a TTL means the same thing after a restart or
a failover as before it, within one bound for each backward step of the clock
(steps add up, §7): a session that expired just before a
restart or a failover can resolve again for at most `CLOCK_TOLERANCE` (60 s)
plus the time since the data directory last recorded a time, and never when the
clocks are right. Expiry is *lazy*: a row is invisible the moment `now` passes
`expires_at` — a built-in daily cron sweeps the dead rows for hygiene, but
resolution never waits on it.

`App::handle` is the one seam outside the kernel's clock: it judges at
`WallTime::UNIX_EPOCH`, so a session it mints expires `session_ttl` after 1970
and reads as expired the moment a kernel presents it. When a kernel will present
the credential, mint it through the kernel, or call `app.handle_at(request,
clock.wall())` with the node's clock. `App::handle` carries no transaction time,
so a route's `tx.now()` there panics by name (§7); `handle_at` carries one.

```rust
use charpente::auth::{ApiKey, Via};
use charpente::http::{ApiError, App, AppConfig, Ctx};
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Id, Schema, Tx, View, route, routes};

// A login trades a credential the ladder has already verified, an API key or
// an OIDC token (below), for a session in the same subject. It refuses a
// session: a session that could buy a session would renew itself past its TTL
// and outlive its holder's logout. A session bought with a key still outlives a
// revoke of that key (above). charpente has no password check, so never mint
// for a subject a request body names: that lets anyone log in as anyone. The
// first credential comes from something the app trusts, such as an IdP or a
// signup route that mints a key for a subject it has just created.
#[route(POST "/login", auth)]
fn login(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let principal = ctx.principal().expect("auth route");
    if matches!(principal.via(), Via::Session(_)) {
        return Err(ApiError::BadRequest(
            "log in with an API key or an OIDC token, not a session".to_string(),
        ));
    }
    let subject = principal.subject().to_string();
    Ok(ctx.create_session(tx, subject))
}

#[route(GET "/me", auth)]
fn whoami(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let _ = tx;
    Ok(ctx
        .principal()
        .expect("auth routes always have a principal")
        .subject()
        .to_string())
}

#[route(POST "/logout", auth)]
fn logout(tx: &mut Tx, ctx: &Ctx) -> Result<&'static str, ApiError> {
    ctx.revoke(tx);
    Ok("bye")
}

// Mint an API key for the caller's own subject; revoke by deleting the row.
#[route(POST "/keys", auth)]
fn mint_key(tx: &mut Tx, ctx: &Ctx) -> Result<String, ApiError> {
    let subject = ctx.principal().expect("auth route").subject().to_string();
    Ok(ctx.create_api_key(tx, subject))
}

// `ApiKey` is a global table, so any id reaches any subject's key. Revoke only
// the caller's own, and answer another subject's key as absent.
#[route(DELETE "/keys/:id", auth)]
fn revoke_key(tx: &mut Tx, id: Id<ApiKey>, ctx: &Ctx) -> Result<&'static str, ApiError> {
    let caller = ctx.principal().expect("auth route").subject();
    match tx.get(id)? {
        Some(key) if key.subject == caller => {
            tx.delete::<ApiKey>(id);
            Ok("revoked")
        }
        _ => Err(ApiError::NotFound),
    }
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new(), // Session and ApiKey are registered by App::open itself
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount(routes![login, whoami, logout, mint_key, revoke_key]))
}
```

### OIDC (static JWKS)

`App::with_oidc` mounts a verifier for RS256-signed JWTs against a static
JWKS — pure signature-and-claims checking on the kernel thread, no network
fetch (dynamic JWKS is a later milestone). Configure it with the IdP's
issuer, your audience, and the JWKS document verbatim:

```rust
use charpente::auth::OidcConfig;
use charpente::http::App;

fn mount_oidc(app: App) -> App {
    app.with_oidc(OidcConfig {
        issuer: "https://idp.example.com".to_string(),
        audience: "my-charpente-api".to_string(),
        // The IdP's JWKS document, verbatim — one or more RSA keys.
        jwks_json: r#"{"keys":[{"kty":"RSA","kid":"k1","n":"0vx7...","e":"AQAB"}]}"#.to_string(),
    })
}
```

The JWKS is parsed once, at mount — a malformed document or an unusable key
panics *then*, naming the offending key and the fix, never at request time
(`<kid>` is the key's `kid`, or its position when absent):

```text
OidcConfig::jwks_json is not valid JSON: <detail> — pass the IdP's JWKS document verbatim (a {"keys": [...]} object)
OidcConfig::jwks_json has no keys — the "keys" array is empty; add at least one RSA key
OIDC JWKS key <kid> has kty "EC" — only "RSA" is supported in v1; remove non-RSA keys from the JWKS
OIDC JWKS key <kid> has alg "RS384" — only "RS256" is supported; fix or remove the key's "alg" field
OIDC JWKS key <kid> is invalid: modulus "n" is not valid base64url: <detail>
```

A verified token yields a `Principal` whose `via()` is `Via::Oidc` and whose
`subject()` is the token's `sub` claim — ephemeral, no row, nothing to revoke
but a short `exp`. `exp`/`nbf` (Unix seconds) are checked against the node's
wall clock with a 60-second skew tolerance (`CLOCK_TOLERANCE`). Each failed
check is its own named 401 (the
`iss`/`aud` ones name presented-vs-configured; `<presented>`/`<configured>`
are the actual values):

<!-- pinned -->
```text
malformed OIDC token — expected "header.payload.signature" (three dot-separated segments); got 2 segment(s)
unsupported OIDC token alg "HS256" — only "RS256" is verified; mint the token with an RS256-signed key
OIDC token signature does not verify against any configured JWKS key — the token was not issued by a trusted key; obtain a new one
OIDC token expired — its "exp" claim is in the past; obtain a new one
OIDC token is not yet valid — its "nbf" claim is in the future; wait or mint a fresh token
OIDC token has issuer "<presented>" but this server is configured for issuer "<configured>" — mint the token against the configured issuer or fix OidcConfig::issuer
OIDC token has audience "<presented>" but this server is configured for audience "<configured>" — mint the token for the configured audience or fix OidcConfig::audience
```

The replication port has its own peer-authentication secret, unrelated to
this request-side auth — see §10.

### A route's stance, and who reaches a tenant

Every route declares one of three stances after its path, and the stance decides what
`tx.scope::<Org>(org, ctx)?` (§16) does for each caller:

| Stance | Who reaches the handler | What the scope line does |
|---|---|---|
| `auth` | a caller with a credential | runs `Org::authorize` once, about that principal |
| `public` | every caller | with a credential, the same; with none, the 401 below |
| `public(Org)` | every caller | admits every caller into the `Org` tenant it names; no `authorize` runs |

The scope line applies three rules, in order:

1. If the route declared `public(S)` for this very `S`, the scope is admitted by that
   declaration. No `authorize` runs, whoever the caller is. A credentialed caller whose
   membership check would refuse is admitted too: the route said every caller may act
   here.
2. Otherwise, with a principal present, `S::authorize` runs once, about that principal,
   and its `Err` is the handler's `Err`.
3. Otherwise the caller has no credential, and the request is answered 401, by name.
   Nothing below the scope line runs.

An `auth` request never reaches rule 3, because the `auth` gate refused the anonymous caller
before your handler ran. So your `authorize` is only ever asked about a real principal. A
`public(Org)` route that opens a *different* scope type gets rules 2 and 3 for it, and the
401 names `public(Org)` as the route's stance.

The rule-3 401, for a `POST /orgs/:org/incidents` declared plain `public`:

<!-- pinned -->
```text
authentication required — `POST /orgs/:org/incidents` is declared `public` and opened the tenant scope `Org` for a caller with no credential; only a route declared `public(Org)` admits one. Send "Authorization: Bearer <token>" or the charpente_session cookie, or, if every caller may act inside this tenant here, declare `public(Org)` in place of `public` in this route's `#[route(…)]` attribute, keeping its other flags. A tenant type is named here by its NAME; name the type in the attribute: `Org` is the tenant type `<path>`
```

The site is the word the route was declared with (`SSE` for a stream) and its pattern;
the scope is its tenant type's `NAME` (§16). Both fixes are there: the caller's (send a credential)
and the author's (declare the tenant public, if that really is the policy). The author's
names the change to make where the stance is written and restates no attribute, so a route's
other flags, `cross_tenant` or `emits(…)`, stay as they are. A `NAME` need not be how your
source spells the type (`billing::Org` and `crm::Org` take two), so the text ends with each
named type's `std::any::type_name` (`<path>` above), which says which type to write in the
attribute. On a route declared `public(BillingOrg)` that opened `CrmOrg`, it names both. §16's
"Who reaches a tenant" shows the three side by side.

### `ApiError` and status mapping

A handler rejects with `ApiError`; `From<io::Error> for ApiError` converts
to `Internal`, or to `Unavailable` in one case (below), so `?` works on `tx` reads exactly like it does inside a
plain transaction (§4). Every response body is a JSON envelope
`{"error": "<message>"}` except a success (200, 201 or 202), which is the
handler's own returned value, and a typed conflict, which is
`{"conflict": <value>}` (see "Answering 201 or 202, and refusing with a typed
conflict" above):

- `BadRequest(String)` → 400. What `FromParam`/JSON-body decoding produce
  (below), or your own rejection.
- The 401 family → 401. Auth rejections, produced before your handler runs
  (the resolution ladder, above): `Unauthorized` (no credential),
  `UnrecognizedCredential`, `SessionExpired`, and `Oidc(..)` (one per failed
  OIDC check); and, at the scope line inside it, `AnonymousScope(..)`, a
  scope line reached with no credential on a route that did not declare that
  tenant public (above). Their exact, named texts are in the auth and stance
  sections above — you rarely construct these yourself; the `auth` gate, the
  ladder and `tx.scope` emit them.
- 409 is not an `ApiError`. A route that returns `Conflict<C>` answers it with
  `Conflict::Refused(c)` as `{"conflict": <c>}`, and the platform answers 409
  with `{"error": ...}` for a request-id slot shared with another request and
  for a reply that carried a credential or was too large (§5, "Retry-safe
  writes"). The `conflict` key tells them apart.
- `NotFound` → 404. Fixed message `"not found"` — the same text an
  unmatched path gets from the router directly.
- `Internal(String)` → 500. Carries `e.to_string()` when it arrived via
  `?`, or your own message.
- `Unavailable(String)` → 503. The same request can be answered later. `?` makes
  it of a read that was refused because the table still waits for its migration
  on this node (§12, "Reading a table that waits for its migration"), and a
  handler can return it with its own message.

There is no 403. To refuse a caller the ladder did authenticate (an `authorize`
that says no, a row the caller does not own), pick one of the variants above:
this guide's membership checks answer `BadRequest` naming the tenant, and
`revoke_key` above answers `NotFound`, which does not say whether the row exists.

Two more statuses never go through `ApiError` at all: an unmatched path is
404 ("not found") and a matched path with the wrong method is 405 ("method
not allowed for this path") — both produced by the router before a
transaction ever opens, so nothing was attempted, let alone written.

A path param that doesn't parse is a named 400 — e.g. a non-numeric `:id`
against a `u64` argument: `"path parameter :id must be an unsigned integer
— got \"abc\""`. A missing or malformed JSON body is a named 400 too, e.g.
`"this route requires a JSON body of type NoteBody"` (empty body) or
`"invalid JSON body for NoteBody: <serde_json's own message>"`.

### The 1 MiB body cap

`AppConfig::body_cap` (default `1 << 20` — 1,048,576 bytes, 1 MiB) fences
the request body — and, transitively, `Db::transact`'s 16 MiB record-size
assert (§4) from ever seeing raw network input. It is enforced in two
places:

- In production, `charpente::serve` enforces it at the wire — a
  length-limited body read rejects an oversized body *before* the request
  is even routed, so it applies uniformly to every path, matched or not.
  With a 64-byte cap and a 65-byte body, the wire's 413 reads exactly:
  `"request body exceeds the 64-byte cap — raise AppConfig.body_cap or
  send less"`.
- Inside the kernel (the dispatch every request takes: the kernel loop's,
  fed by `serve` after decoding or by a `SimSource` in sim, and
  `App::handle`'s in a test), the same cap is checked again, but only
  **after** routing succeeds: an oversized body sent to an unmatched
  path 404s, not 413, since the router runs first. With the same 64/65
  numbers, this 413 reads: `"request body is 65 bytes but the cap is 64 —
  raise AppConfig.body_cap or send less"`.

An app exercised without `serve` (in sim, through the kernel, or in a test
through `App::handle`) only ever sees the second message — the wire check is
production-only edge behavior.

```rust
use charpente::http::AppConfig;

fn small_cap_config() -> AppConfig {
    AppConfig {
        body_cap: 4096,
        ..AppConfig::default()
    }
}
```

### Ack-after-durable

A success (200, 201 or 202) is emitted only once the handler's transaction
has returned `Ok` — which, per §4, only happens after that transaction's one
log record has synced to disk. There is no path that returns a success before
durability.

The other statuses fall out of §4's `TxError` split precisely:
`ApiError`-mapped statuses (400/401/404, and a handler-level 500 from
`Internal`/`?`) and a typed conflict's 409 (`Conflict::Refused`, "Answering
201 or 202, and refusing with a typed conflict") are `TxError::App(e)` — the
transaction aborted, **nothing was written**, so there is nothing ambiguous
about them. The remaining case, `TxError::Io` — a platform failure appending
or syncing the record itself, outside the handler's own logic — is genuinely
unknown: the record may already be durable. It surfaces as its own 500, with
a message that says so instead of guessing: `"internal storage failure — the request may
or may not have committed; retry after the server recovers: {e}"`.

**Since group commit, one request's failure can be another request's 500 —
and a 500 can name a write that committed.** The kernel commits everything
it drained in one loop iteration under a single fsync, up to 64 requests.
An append or sync failure still commits no record in the batch — but "acks
nothing" would overstate it, and the fourth bullet below is the reason: a
request that ran ahead of every staged record observed only committed state,
so it is not invalidated and keeps its 200. What such a failure invalidates is
every request from the first staged record onward. The case with no analogue in
a one-at-a-time kernel is a failure to
*apply* a record after the batch has already synced: at that point every
record in the batch is on disk and none of them is in the store, because the
store takes a whole batch in one transaction — an apply failure anywhere rolls
every record in it back rather than leaving a prefix behind. So the platform
answers 500 to every request that staged a record in that batch, and to every
request that *read* one of those records through the batch's shared view. A
request that ran ahead of every staged record still keeps its 200: it only ever
observed committed state. Read it as the
rule above says: **a 500 never promises rejection, only the absence of
confirmation.** What that means in practice:

- **The write may be committed.** After an apply failure every record in the
  batch is durable and applies when the process restarts. The client was told
  "unknown"; the durable answer turns out to be "yes". Plan for it — this is
  a named contract, not an edge case you are expected to discover.
- **The reverse remains impossible.** No 200 is ever emitted for something
  that is not durable. Every reply in a batch is held until the commit
  returns, so the ack still follows the sync.
- **The node stops.** An apply failure means machine state no longer matches
  the log, so the engine poisons and the kernel stops rather than serving on
  (§9's "Poisoned-engine errors"). The fix is a restart, which replays the
  WAL and is idempotent.
- **A request that ran ahead of the failure keeps its answer.** The rule is
  what a request *saw*, not where it sat in the batch: a read that only ever
  observed committed state is not invalidated by a later sibling's failure.

Operationally this is the same epistemic class as any `TxError::Io`, so
handle it the same way: a blind retry is safe where the write carries an
intent id, which the platform answers once ("Retry-safe writes", next), or
where the operation is idempotent in your own schema. Nothing else dedupes,
and §6 is explicit that an `enqueue_keyed` key is carried, not indexed. A sim's
fault-free tail re-sends such a request too, under the intent id its first
copy carried, so it is answered once (§8, "A fault-free tail for an end-of-run
check"). After the
restart, the honest way to learn what happened is to read the state back
rather than infer it from the status code.

### Retry-safe writes

A client that loses a write's reply cannot tell whether the write landed, so
it sends the write again. charpente answers that copy from a record instead
of running the write twice. The contract: a request to a write route (`POST`,
`PUT`, `PATCH` or `DELETE`, never `SSE`) that carries an `Idempotency-Key`
header applies at most once under that key, and every later copy gets the
first copy's reply back. The lookup runs after the auth ladder, so a copy
whose credential no longer resolves (a revoked or expired session, a deleted
API key) gets the ladder's 401, not the replay. Over the wire, a write must
carry the header: `charpente::serve` refuses one without it (below), so every
real client is under the contract. `charpente_sim::drive` stamps one on each
write it sends, and its re-send carries the same one (§8). In a test or a
hand driver, `Request::intent(id)` sets the header:

```rust
use charpente::http::{Method, Request};

fn place_order(order: u64, attempt: &str) -> Request {
    Request::new(Method::Post, format!("/orders/{order}"))
        .json(&"two widgets")
        .intent(attempt)
}
```

The id is 1 to 255 visible ASCII characters (bytes 0x21 to 0x7e). The lookup
and the record both happen inside the request's own transaction (§4), after
the auth ladder runs:

- The record lives in `charpente.intents`, a platform table no handler reads
  or writes (§3). Its key covers the authenticated subject (none when no
  credential resolves; a credential sent to a `public` route still resolves),
  the route's method and pattern, and the id, so two callers or two routes
  that pick the same id are two intents.
- With no record under that key, your handler runs. If it returns `Ok` and
  its transaction changed something, its reply is recorded in the same
  transaction, so the record commits with the write or not at all.
- With a record of the same request, your handler does not run. The answer is
  the first reply's status, headers and body, plus the header
  `idempotent-replayed: true`. "The same request" means the same method,
  path, query and body; the record stores a SHA-256 of them, not the body.
  Headers are not part of it. A copy answered from the record runs no
  handler and reads none of the route's declared headers, so none of the
  handler's own checks runs again, a signature's included: the copy applies
  nothing, and its reply is the first copy's.

A write that changed nothing records nothing. The request path asks
`tx.has_effects()` after your handler returns and records only when it is
true, so a handler that only read runs again on every copy, costs no log
record, and still answers on a follower. A handler that returns `Err` records
nothing either, because its whole transaction is dropped, so its copy runs
again too.

A follower answers a copy whose record it holds from that record, as the
primary would: the replayed success, or the 409 or 422 the record decides,
rather than its 421 (§10). Answering from the record writes nothing, so it
needs no primary. A write whose record the follower does not hold, because it
is new or the follower has not yet applied it, reaches the handler and gets
the 421.

A write that reaches the server without the header is refused with the 400
below, and nothing runs. The refusal comes before the auth ladder and before
the request draws anything, so on a follower it also comes before the 421
(§10). Only `charpente::serve`'s edge marks a request as from the network. A
request handed to the kernel in process (`App::handle`, or a `SimSource` in a
sim, §8) without the header runs as it always has. GET and SSE routes never
read it, so a GET handler that writes is outside this contract and runs again
on every copy.

**A webhook names its sender's header.** A sender that retries its own
deliveries never sends `Idempotency-Key`. When it puts its event id in a header
of its own, the route names that header with `intent = header("…")`, and reads
the id from there instead:

```rust
use charpente::http::ApiError;
use charpente::{Id, Tx, route, table};

#[table(global)]
pub struct Delivery {
    pub id: Id<Delivery>,
    pub status: String,
}

// The provider re-sends a delivery until it sees a 200, under the same
// `X-Event-Id` each time.
#[route(POST "/hooks/deliveries/:id", public, intent = header("X-Event-Id"))]
fn delivery_settled(tx: &mut Tx, id: Id<Delivery>, status: String) -> Result<(), ApiError> {
    tx.put(&Delivery { id, status });
    Ok(())
}
```

This example is an unauthenticated `public` write that checks no signature, so
it is not a verified webhook: do not copy it as one. "Reading a header and the
raw body", below, works one that checks its sender's signature before it
writes.

`intent` does not help a sender whose event id is in the body. Stripe is one:
its docs dedupe on the event id in the body, name no id header, and say one
change can arrive as two events with different ids, which are two intents here.
Over the network a write route needs an intent header, so `charpente::serve`
refuses every delivery from such a sender with the 400 below until its route
names, with `intent = header("…")`, a header the sender does send. That
header's value is then the intent id: each distinct value is its own intent,
and a value reused with a different body is answered 422.
Such a route keeps its own table of the deliveries it has handled, keyed as the
sender's docs say, and checks it in the same transaction as the effect, so the
row and the effect commit together or not at all.

Everything in this section holds with `X-Event-Id` in `Idempotency-Key`'s
place: a delivery re-sent under one event id is answered once, a delivery
with none is refused with the 400 naming `X-Event-Id`, and the route ignores
`Idempotency-Key`. The name must be one a request can carry (letters, digits
and ``!#$%&'*+-.^_`|~``), and only a write route takes the word ("What
`#[route]` rejects", below). A sim workload sets that header itself, since
`Drive` stamps only `Idempotency-Key` (§8).

The answers that are not a replay, where `<method> <pattern>` is the route's
and `<header>` is `Idempotency-Key`, or the header the route names:

<!-- pinned -->
```text
`<method> <pattern>` needs an <header> header, 1 to 255 visible ASCII characters: charpente answers a re-sent write once (GUIDE §5). The generated client sends one; a webhook route names its sender's id header with `intent = header(...)`.
<header> `<id>` was already used for a different request to `<method> <pattern>`: send this request under a new <header>.
this request already committed under <header> `<id>`, and its reply carried a credential, which charpente shows once: send a new request under a new <header> to get a new one.
this request already committed under <header> `<id>`, and its reply was <n> bytes, over the 65536 charpente keeps: read the result with a GET.
<header> `<id>` shares a record slot with another request's id: send this request under a new <header>.
```

- **400**: the id is empty, over 255 bytes, or holds a space, a control
  character or a non-ASCII byte, or the request came over the wire with no
  id at all. The server's edge drops a header value holding a non-ASCII byte,
  so such an id arrives as missing, and one text covers every case. (Any other
  control byte or DEL never reaches charpente: the HTTP parser admits only a
  tab, a space, `0x21`..`0x7e` and `0x80`..`0xff` in a header value, so
  hyper answers its own bare 400 first.) It is
  refused before the request draws anything, and nothing runs.
- **422**: the id was already used for a different request. The client
  reused an id, and is told so rather than handed another request's reply.
- **409, a credential**: the first copy minted a session or an API key
  (`ctx.create_session` or `ctx.create_api_key`, above). The raw token exists
  only in that first reply (DESIGN §8), so the record keeps the status and
  not the body.
- **409, too large**: the first reply was over 64 KiB, headers and body
  together, which is how `<n>` counts it too. The record keeps the status and
  the size. Read the result back with a GET.
- **409, a shared slot**: the record's key is 8 bytes of a hash, and another
  request's id landed in this one's slot. It is rare, and it is refused by name
  rather than answered with the other request's reply.

**How long a record lasts.** A record lives `INTENT_RETENTION` (24 hours,
`charpente::core::intent`) past the later of its commit and the node's latest
open. An open is a process start, or any way a node becomes writable while it
runs: a promotion, a switchover's hand-off, or the witness gate opening (§10).
Counting from the open means a client that re-sends after an outage of any
length is answered from the record for a full day after it regains a primary.
The kernel deletes older records itself, in a sweep that is first due a full
retention after the open. Each sweep deletes at most 4096 records
(`charpente::kernel::INTENT_SWEEP_BATCH`), and runs again at once after a full
batch. It reads the record oldest first, through an index on `committed_at`,
and stops at the first record it keeps, so a sweep costs the records it deletes
and not the size of the record. Otherwise it is next due when the oldest record
left ages out, but no sooner than an hour after this sweep
(`INTENT_SWEEP_INTERVAL`), so deletes stay batched under steady writes and a
record can outlive its retention by up to an hour on this node's clock. A
record carried over from an old primary whose clock ran ahead can outlive it by
that skew as well. A sweep that leaves the record empty is next due a full
retention later, so an idle node sweeps once a day. The lookup itself ignores
age: a record the sweep has not reached still answers. A re-send that arrives after its record
was swept is a new request. It runs again, and its write applies a second
time, so a client that may re-send later than that needs the write to be
idempotent in your own schema (above).

A kept reply stays on disk, in the record, at least that long. A node keeps
about a day of write replies, each up to 64 KiB, so size its disk for a day of
your writes' replies. And since a reply is kept, a route that returns a secret
it keeps only hashed must mint it through `ctx.create_session` or
`ctx.create_api_key`. Those two mints are what tell
the request path to withhold the reply, and a secret minted any other way
would sit in the record raw.

A copy staged in the same batch as its first copy (group commit, above) reads
the first copy's record through the batch's shared view and is answered from
it. If that batch's commit then fails, both copies get the 500: the copy's
answer came from a record that no durable copy holds.

### Reading a header and the raw body

A route reads a request header only when it declares it, and it can take the
body as the bytes received instead of a decoded value. A sender that signs its
requests needs both: the signature arrives in a header, and it was computed
over the exact bytes of the body, which a decoded value no longer holds.

The declaration is one flag on the `#[route(…)]` line, `headers(arg = "Name",
…)`, which binds each header to an argument. Those arguments come after the
:params, in declaration order, each named as its binding (the argument
convention, above), so the route line stays the whole list of what the route
reads. The name matches the header in any case. The value reaches the handler
as the HTTP parser hands it over: the spaces and tabs at either end are gone, so
a value of only spaces arrives as `""`, and nothing else changes, case
included. The kernel trims the same bytes, so a value a test or a sim sets
reads as it would over the wire. A header a request repeats is the exception,
below. A header argument has one of two types:

- `String` when a request must carry the header. A request without it is
  answered 400 before the handler runs, inside the request's transaction, so
  nothing is written or recorded. A copy of a write that already committed is
  the exception: it is answered from the record ("Retry-safe writes", above),
  which runs no handler and reads no declared header, so it gets the first
  copy's reply whether it carries the header or not. (When the declared header
  is the route's own intent header, a request without it is no copy: it carries
  no intent id, so over the network it gets the intent 400 ("Retry-safe
  writes", above), and in process it runs as a first send, records nothing and
  meets this rule.)
- `Option<String>` when a request may omit it. A missing header is `None`.

Any other type is a compile error saying to take a `String` and parse it in
the handler.

A body argument of type `charpente::http::RawBody` takes the bytes as
received, under the same body cap as a JSON body ("The 1 MiB body cap",
above). It has three methods. `bytes()` borrows them, `into_bytes()` hands
them over as a `Vec<u8>`, and `json::<T>()` decodes them with the same named
400s a JSON body argument gets, so a handler that verifies and then decodes
keeps the platform's error text and needs no `serde_json` of its own. A route
takes a JSON body or a `RawBody`, never both.

The 400 for a required header a request lacks, in the usual `{"error": …}`
body, where `<method> <pattern>` is the route's, `<name>` is the header as
declared and `<arg>` is its argument:

<!-- pinned -->
```text
`<method> <pattern>` needs the <name> header, read into its handler's `<arg>` argument: a value holding a non-ASCII byte is dropped and arrives as missing, and a route that serves requests without it declares `<arg>` as `Option<String>`.
```

A value counts when every byte is a tab, a space or a visible ASCII character
(0x21 to 0x7e). Any other byte is one of two kinds, and the kernel treats each
as production does:

- A non-ASCII byte (0x80 and up). `charpente::serve` drops such a value at the
  edge, as it does an intent id's (the 400 under "Retry-safe writes", above),
  and the kernel drops it from a declared header too. A value a test or a sim
  workload sets with one reads as missing: a `String` argument gets the 400
  above and an `Option<String>` gets `None`.
- A control character other than a tab (a byte below 0x20, or DEL). No request
  carrying one reaches charpente in production, because the HTTP parser
  refuses it with its own bare 400 first. The kernel refuses such a value by
  name, whatever the argument's type, so a sim cannot run a request production
  could not, and nothing runs:

<!-- pinned -->
```text
the <name> header sent to `<method> <pattern>` holds a control character other than a tab, which no HTTP request can carry: the server's HTTP parser refuses such a request before it reaches charpente, so the kernel refuses it too and nothing runs. Send the value without the control character.
```

**A header sent on more than one line.** `charpente::serve` joins the lines of a
repeated header in the order they arrived, with `, `, so a handler declared on
`X-Trace` reads `a, b` after two lines `a` and `b`. `Cookie` is the one
exception: its lines join with `; `, so a cookie split across lines still
finds `charpente_session`. A line holding a non-ASCII byte is dropped before
joining, and its sibling lines stay. The join happens at the server's edge
only: `Request::header` in a test or a sim sets the whole value, replacing any
earlier one, so a workload that wants a joined value sets it joined.

Two consequences. A write with two lines of its intent header
(`Idempotency-Key`, or the header a webhook route names with `intent =
header(…)`) carries `a, b`, which is not a valid intent id, so it gets the 400
under "Retry-safe writes" rather than running under one of them. And a request with more than one
`Authorization` line is refused before it reaches the kernel, where the last
line used to be the credential. Every line counts, one the server cannot read
included. The 400, in the usual `{"error": …}` body,
where `<n>` is the number of lines:

<!-- pinned -->
```text
a request carries at most one Authorization header — this one carried <n>; send one credential
```

In a test or a sim workload, `Request::header(name, value)` sets a header and
`Request::raw(bytes)` sets the body to the bytes given (§8). `Drive` stamps
only `Idempotency-Key`, so a workload sets a route's declared headers itself,
as the sender would.

**A signed webhook.** The sender in this example signs
`"{event_id}.{timestamp}.{body}"` with HMAC-SHA256, under a secret it shares
with you: its event id, the timestamp and the body's exact bytes, joined by
dots. It puts the event id in `X-Event-Id`, the timestamp (whole seconds since
the Unix epoch) in `X-Timestamp` and the MAC in hex in `X-Signature`. It
re-sends a delivery under the same event id until it sees a 2xx, and signs
each attempt afresh with the time it sends it. The route refuses a delivery
that carries a credential, checks the timestamp, verifies the signature, and
only then decodes the body and writes:

```rust
use charpente::http::{ApiError, Ctx, RawBody};
use charpente::{Id, Tx, route, table};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;

// A `const` only until deploy configuration can reach a handler (below).
const SECRET: &[u8] = b"the secret the sender gave you";

#[table(global)]
pub struct Parcel {
    pub id: Id<Parcel>,
    pub status: String,
}

// The sender's JSON body.
#[derive(Deserialize)]
struct ParcelUpdate {
    parcel: u64,
    status: String,
}

#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"),
        headers(event_id = "X-Event-Id", sig = "X-Signature", sent_at = "X-Timestamp"))]
fn delivery(
    tx: &mut Tx,
    event_id: String,
    sig: String,
    sent_at: String,
    body: RawBody,
    ctx: &Ctx,
) -> Result<(), ApiError> {
    let refuse = |why: &str| ApiError::BadRequest(why.to_string());
    if ctx.principal().is_some() {
        return Err(refuse("a sender's delivery carries no charpente credential: send it without one"));
    }
    let sent: u64 = sent_at
        .parse()
        .map_err(|_| refuse("X-Timestamp is not whole seconds"))?;
    let now = tx.now().as_nanos() / 1_000_000_000;
    if now.abs_diff(sent) > 300 {
        return Err(refuse("X-Timestamp is more than 300 s from now"));
    }
    let tag = from_hex(&sig).ok_or_else(|| refuse("X-Signature is not hex"))?;
    let mut mac = Hmac::<Sha256>::new_from_slice(SECRET).expect("HMAC takes a key of any length");
    mac.update(event_id.as_bytes());
    mac.update(b".");
    mac.update(sent_at.as_bytes());
    mac.update(b".");
    mac.update(body.bytes());
    mac.verify_slice(&tag).map_err(|_| refuse("bad signature"))?;

    let event = body.json::<ParcelUpdate>()?;
    tx.put(&Parcel {
        id: Id::from_raw(event.parcel),
        status: event.status,
    });
    Ok(())
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| char::from(c).to_digit(16);
    let mut bytes = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks(2) {
        bytes.push((digit(pair[0])? * 16 + digit(pair[1])?) as u8);
    }
    Some(bytes)
}
```

- The route reads `X-Event-Id` as a declared header as well as naming it as
  its intent header, because the event id is in the signed text. A delivery
  someone captured cannot run under another `X-Event-Id`, and under its own it
  is answered from its record while the record lasts ("How long a record
  lasts", above), applying nothing.
- The record of answered writes is keyed by the caller as well as the id
  ("Retry-safe writes", above), and a credential sent to a `public` route
  still resolves. A captured delivery re-sent under the replayer's own
  `Authorization` header or session cookie would miss the first copy's record
  and apply again. The refusal comes first, so every copy that runs applies
  no credential and lands in the one slot the record keeps for the sender.
- The timestamp check uses `tx.now()`, the step's time (§7), and refuses a
  delivery whose timestamp is more than 300 s from it, so that capture is
  refused once its record is gone as well. A sender that signs each attempt
  afresh keeps its own late retries inside the window.
- `verify_slice` compares in constant time, so how long a refusal takes says
  nothing about how much of a forged MAC was right. Compare a MAC with it,
  never with `==`.
- A forged delivery returns `Err`, so its transaction is dropped: nothing is
  written, and nothing is recorded under its event id. A forgery cannot claim
  that id ahead of the real delivery, which runs when it arrives.
- Headers are not in the record's "same request" hash, so a redelivery the
  sender re-signed with a new timestamp is still the same request. It is
  answered from the first copy's record, and, as "Retry-safe writes" says, is
  not verified again.

`SECRET` is a `const` only because there is no sanctioned way yet for deploy
configuration to reach a handler (PLAN.md's after-launch row "A worked
first-credential example, and a sanctioned way for deploy-time configuration
to reach a handler"), and a real secret belongs outside the source. The
example needs two crates an app adds to its `[dependencies]`, `hmac = "0.12"`
and `sha2 = "0.10"`; charpente re-exports neither, and the hex decode is a
short loop rather than a third crate.

### Starting the server

`charpente::serve::serve(addr: &str, app: App) -> io::Result<Server>` spawns
the kernel (requests, due jobs, and cron ticks — §6 and §7 ride the same
loop) on one thread and the hyper listener on another, then returns as soon
as both are up — it does not block. `Server::wait` blocks until the kernel
stops and returns the exit code the process should end with. A kernel that
stopped — on a platform IO failure or a named refusal, each printed on
stderr with its fix — must end the process, or a supervisor sees a live
process answering every request 500 and never restarts it.

```rust
use charpente::core::table::Id;
use charpente::http::{ApiError, App, AppConfig};
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, View, Wire, route, routes, table};
use serde::Deserialize;

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
}

#[derive(Wire, Deserialize)]
struct NoteBody {
    text: String,
}

#[route(POST "/notes/:id", public)]
fn create_note(tx: &mut Tx, id: Id<Note>, body: NoteBody) -> Result<Id<Note>, ApiError> {
    tx.put(&Note {
        id,
        text: body.text,
    });
    Ok(id)
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, id: Id<Note>) -> Result<String, ApiError> {
    Ok(tx.get(id)?.ok_or(ApiError::NotFound)?.text)
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn main() -> std::io::Result<()> {
    let app = App::open(
        Box::new(ProdDisk::new("./data")?),
        Schema::new().table::<Note>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount(routes![create_note, get_note]);

    let server = charpente::serve::serve("0.0.0.0:8080", app)?;
    // `serve` returned once the listener was up; `wait` blocks until the
    // kernel stops. Exiting with its code is what lets a supervisor see a
    // stopped kernel and restart it (no graceful shutdown in v0).
    std::process::exit(server.wait());
}
```

Every write over the wire carries an intent id ("Retry-safe writes", above),
so a bare `curl -X POST` is refused with the 400 and nothing runs. Send the
header, and the same id again on a retry of that write:

```text
$ curl -X POST localhost:8080/notes/1 -d '{"text":"hi"}'
{"error":"`POST /notes/:id` needs an Idempotency-Key header, 1 to 255 visible ASCII characters: charpente answers a re-sent write once (GUIDE §5). The generated client sends one; a webhook route names its sender's id header with `intent = header(...)`."}
$ curl -X POST localhost:8080/notes/1 -H 'Idempotency-Key: note-1-first' -d '{"text":"hi"}'
"1"
```

An app whose jobs call outside services (§6) gets its HTTP client from the
server. `serve(addr, app)` is `serve_with(addr, app,
OutboundOptions::default())`, and `serve_with(addr: &str, app: App, outbound:
OutboundOptions) -> io::Result<Server>` takes the operator's settings:
`OutboundOptions { bases, cas }` (both `Vec`s, `Default` empty). `bases`
holds `(host, base)` pairs that move where a declared host is reached
(`--outbound-base`), and `cas` holds paths of PEM CA certificates to trust
beside the built-in roots (`--outbound-ca`). `launch` (§13) fills both from
its flags.

```rust
use charpente::http::App;
use charpente::serve::{OutboundOptions, Server, serve_with};

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn serve_against_a_local_fake(app: App) -> std::io::Result<Server> {
    serve_with(
        "127.0.0.1:8080",
        app,
        OutboundOptions {
            bases: vec![("pay.test".into(), "https://127.0.0.1:8443".into())],
            cas: vec!["./tls/ca.pem".into()],
        },
    )
}
```

The client is built before the listener is bound, reading each credential
variable once, so a setup refusal (an unset credential, a bad base or CA
file) returns an `Err` holding a `Refusal`, with nothing running. An app
whose jobs call nothing gets no client and no thread for one, but its
settings are still checked: any base is refused, since it names a host no job
calls, and each CA file is read, so a bad one refuses the start.
`serve_replicated`, `backup` and `archive` build the client the same way,
with no operator settings, so they reach only hosts whose certificates chain
to a public CA, at their real addresses.

On the command line of an app built on `charpente::launch` (§13), the two
settings are the serve form's flags, each repeatable for a different `HOST` or
`PATH`:

- `--outbound-base HOST=URL` reaches the declared host `HOST` at `URL`
  instead of `https://HOST:443`. `URL` is a scheme, an IP address or
  `localhost`, and an optional port (`https://127.0.0.1:8443`,
  `https://[::1]:8443`), with no path. Only the address moves: TLS still
  verifies `HOST`, and the request's `host` header still names it, so a
  stand-in remote must present a certificate for `HOST` that a trusted CA
  issued. That is why a DNS name is refused as a base: it would read as
  moving the name, which never moves. Plain `http://` is accepted only for a
  loopback address. A `HOST` no mounted job calls is refused, naming the
  hosts the app does call, or saying it calls none.
- `--outbound-ca PATH` trusts the PEM CA certificates in `PATH`, for every
  host, beside Mozilla's roots. A file that cannot be read or holds no
  certificate refuses the start, even for an app that calls no host.

A flag that is unknown, has no value, names a `HOST` or a `PATH` a second
time, or (for `--outbound-base`) is not `HOST=URL` exits 2 with `launch`'s
usage before the data directory is touched; anything `serve_with` refuses
prints `charpente refused to start: <the refusal>` and exits 1 (§13).

### What `#[route]` rejects

Every rejection is a compile error naming the contract and the fix. The
first is the one every route meets once:

<!-- pinned -->
```text
`<handler>` declares neither `auth` nor `public` — a route says which callers reach it. Add one of these to the flags of its `#[route(<method> "<path>", …)]`, keeping any it already has: `auth` to require a principal (`ctx.principal()` is `Some`), `public` to serve anonymous callers, or `public(Org)` to also let every caller act inside the `Org` tenant it opens. None is the default.
`auth` and `public` on one route — a route is one or the other; drop one
`public` given twice — write it once
```

`intent = header(...)` ("Retry-safe writes", above) is refused when it is
written any other way, when its name is not a header name, when it names a
credential header (`Authorization`, `Proxy-Authorization` or `Cookie`, in any
case: the id is stored raw in the record of answered writes, and a credential
never reaches disk), on a route that reads, and when it is given twice:

<!-- pinned -->
```text
`intent` takes the header a sender's id arrives in: `intent = header("X-Event-Id")`
`intent = header("<name>")` names no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~
`intent = header("<name>")` names a credential header: charpente stores a write's intent id raw in its record of answered writes, and a credential must never reach disk (DESIGN §8) — a webhook names its sender's event-id header, such as `intent = header("X-Event-Id")`, never a credential header
`intent` is for a write route (POST, PUT, PATCH or DELETE); a GET route carries no intent
`intent` given twice — write it once
```

`headers(arg = "Name", …)` (the argument convention, above) is refused when
it is written any other way, when it binds no header, when a name is not a
header name, when it names a credential header (`Authorization`,
`Proxy-Authorization` or `Cookie`, in any case: charpente reads a credential
only through the auth ladder, which keeps its hash), when it names one header
twice (names compare in any case), when it binds `tx`, `cap` or `ctx`, when
it is given twice, and on an SSE route. A declared header whose argument, in
its position after the :params, is named other than its binding is refused
too. The route's own intent header and `Content-Type` may be bound like any
other:

<!-- pinned -->
```text
`headers` binds each header a route reads to an argument: `headers(sig = "X-Signature")`
`headers()` names no header — bind one, such as `headers(sig = "X-Signature")`, or drop it
`headers(<arg> = "<name>")` names no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~
`headers(<arg> = "<name>")` names a credential header: charpente reads credentials in one place, the auth ladder, and never keeps one raw (DESIGN §8) — declare the route `auth` and read the caller through `ctx.principal()`
`headers(…)` names `<name>` twice — one header binds one argument
`headers(<arg> = …)` binds a name the argument convention already uses (`tx`, `cap`, `ctx`) — bind the header to another name
`headers` given twice — write it once
`headers(…)` is for a GET, POST, PUT, PATCH or DELETE route; an SSE route reads no declared header
`<handler>` declares the header `<name>` as `<arg>`, so this argument must be named `<arg>` — got `<got>`
```

`status = …` ("Answering 201 or 202, and refusing with a typed conflict",
above) is refused when it is given twice, when its value is not an integer
literal, when the integer is not 200, 201 or 202 (204 included), and when it
is 201 or 202 on a GET or SSE route (`status = 200` is accepted on any route).
A `Conflict` written with no type or with two is refused, an SSE route may
not declare one (its return type is fixed), and an error type that is
neither `ApiError` nor `Conflict<C>` is refused, which includes an alias or a
renamed import of either and an app's own error type.
The glue also pins the type it found to the platform's own, so an app type
that happens to be named `ApiError` fails to compile with rustc's own E0308,
`expected charpente::http::ApiError, found ApiError`, rather than passing. One
named `Conflict` fails the same way, and rustc's notes name the crate each
`Conflict` is defined in:

<!-- pinned -->
```text
`status` given twice — write it once
`status` takes the success status a route answers: `status = 201` (or 200, 202)
`status = <value>`: a #[route] answers 200, 201 or 202 on success, with its value as JSON — write one of those, or drop `status` for 200
`status = <value>` on <route>: a read creates and accepts nothing, so it answers 200 — drop `status`
`Conflict` takes the type of the route's conflict body: `Conflict<YourConflict>`
`<handler>` returns Result<_, <type>>: a #[route] handler's error type is `ApiError`, or `Conflict<C>` when it can refuse with a typed 409 — write `-> Result<YourResponseType, ApiError>` or `-> Result<YourResponseType, Conflict<YourConflict>>`; an alias or a renamed import of either is refused too, so write the name out
an SSE route returns Result<Subscription, ApiError>, and `<handler>`'s return type is not written that way — #[route] reads it as written, before type aliases resolve, so an alias of `ApiError` or of the whole `Result` is refused too; write `-> Result<Subscription, ApiError>`
```

In the status refusal that names a read, `<route>` is `a GET route` or `an SSE
route`.

The rest are about the handler's shape:

```rust,ignore
// first argument isn't named `tx`
#[route(GET "/ping", public)]
fn ping(ctx: &Ctx) -> Result<&'static str, ApiError> {
    Ok("pong")
}
// "a #[route] handler's first argument must be `tx: &mut Tx` — `ping` is
//  missing it"

// argument count doesn't match the :param count
#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx) -> Result<String, ApiError> {
    Ok(String::new())
}
// "`get_note` takes 0 argument(s) after `tx` (excluding `ctx`) but the path
//  \"/notes/:id\" has 1 :param(s) — write one argument per :param (same
//  name, path order) plus at most one JSON body argument"

// on a route that declares headers, the count includes them
#[route(POST "/hooks/:id", public, headers(sig = "X-Signature", trace = "X-Trace"))]
fn delivery(tx: &mut Tx, id: String, sig: String) -> Result<(), ApiError> {
    Ok(())
}
// "`delivery` takes 2 argument(s) after `tx` (excluding `ctx`) but the path
//  \"/hooks/:id\" has 1 :param(s) and `headers(…)` binds 2 — write one
//  argument per :param (same name, path order), then one per bound header
//  (its name, declaration order), plus at most one body argument (JSON or
//  `RawBody`)"

// argument name doesn't match the :param name
#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, key: u64) -> Result<String, ApiError> {
    Ok(String::new())
}
// "this argument must be named `id` to match :id in \"/notes/:id\" — got
//  `key`"

// route path isn't a string literal, or doesn't start with '/', or names
// an unknown method — each fails at the same macro-argument-parsing step
// with its own named message (e.g. "route path must start with '/' — got
// \"notes\"", "unknown method PUSH — one of GET, POST, PUT, PATCH, DELETE, SSE").
```

## 6. Jobs

Jobs ride the same kernel loop as HTTP requests (§5's `charpente::serve`
starts it): mounting a job or a schedule needs no separate worker process
or entry point.

### `#[job]` and its retry policy

`#[job]` derives a job payload's `Codec`, its `NAME`, its `FINGERPRINT`,
and the `JobEntry` glue `jobs![...]` collects — the same shape `#[table]`
derives for rows (§2), minus the primary key. `Job::FINGERPRINT` is a
structural fingerprint of the payload's fields (§12's helper), recorded
beside every enqueue; a Pending job is decoded only by a binary whose
`FINGERPRINT` matches (see "Changing a job's fields" below).

A job says which tenancy it has, and neither is the default: `#[job(global)]`
belongs to no tenant, and `#[job(scoped_by = Org)]` acts inside one (below, and
§16). A bare `#[job]` is a compile error naming both. A job also says what its
Dead means, `on_dead` or `retain_dead`, and neither of those is the default either
("What a job's Dead means" below): `#[job(global, retain_dead)]` is the shortest
job there is. Every form takes
`RetryPolicy::DEFAULT` (5 attempts, 30s base backoff), and adding `retry(max =
<int>, backoff = "<n><unit>")` overrides either or both. `backoff` is a bare
number plus a unit, one of `ms`, `s`, `m`, `h`. The words `global` or
`scoped_by`, `on_dead` or `retain_dead`, `cross_tenant` (§16), `retry(...)`, and
`outbound = "<host>"` with its optional `timeout = "<n><unit>"` ("Outbound jobs"
below) may come in any order, each at most once.

```rust
use charpente::core::job::RetryPolicy;
use charpente::kernel::JobError;
use charpente::{Job, Tx, job};

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct Basic {}

impl Basic {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Ok(())
    }
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead, retry(max = 3, backoff = "10s"))]
struct Custom {}

impl Custom {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Ok(())
    }
}

fn retry_policies() -> (RetryPolicy, RetryPolicy) {
    (Basic::RETRY, Custom::RETRY) // (5, 30s), (3, 10s)
}
```

### The handler signature

`#[job]` does not derive a handler — you write one yourself, an inherent
method with exactly this shape: `fn run(self, tx: &mut Tx) -> Result<(),
JobError>`. That is a `global` job's. A `scoped_by = Org` job's `run` takes
`tx: &mut ScopedTx<'_, '_, Org>` instead (next subsection), and `cross_tenant`
adds `cap: &CrossTenant` after `tx` in either form. An outbound job writes `call`
and `settle` in place of `run` ("Outbound jobs" below). It runs as its own
transaction, so it reads and writes through
`tx` exactly like a route handler or the closure in §4's `db.transact`.
`JobError: From<io::Error>` (mapping to `JobError::Io`), so `?` works on
`tx` reads the same way it does with `ApiError`:

```rust
use charpente::core::table::Id;
use charpente::kernel::JobError;
use charpente::{Tx, View, job, table};

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct CountUp {
    slot: u64,
}

impl CountUp {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let hits = tx.get(Id::<Counter>::from_raw(self.slot))?.map_or(0, |c| c.hits);
        tx.put(&Counter {
            id: Id::from_raw(self.slot),
            hits: hits + 1,
        });
        Ok(())
    }
}
```

### Due at a time

A job normally runs as soon as the dispatcher reaches it. To hold it until a wall time, enqueue it with one:

```rust,ignore
tx.enqueue_at(WallTime::from_nanos(deadline), Remind { invoice });  // at a time
tx.enqueue_after(Duration::from_secs(7 * 24 * 3600), Remind { invoice });  // a delay after tx.now()
```

`enqueue_after` is `tx.now()` plus the delay, so it refuses by name, as `tx.now()` does, in a transaction that has no time (a bare `Db::transact`, or a route under `App::handle`). The sum saturates at the far future instead of overflowing: `Duration::MAX` is a job that stays Pending. A time already past is due at once. A tenant-scoped job takes the same two methods on its `ScopedTx`. There is no keyed and no cross-tenant timed variant yet. The due time travels in the log record (tag `0x0e`), so a replica or a replay holds the same time; a job enqueued without one is recorded exactly as before.

### A job inside a tenant: `scoped_by`

A job that acts inside one tenant says so, and then it runs in the tenant it was
enqueued from. It is enqueued from inside that tenant's scope: `tx.enqueue` on the
`ScopedTx` a handler's `tx.scope::<Org>(org, ctx)?` returns. The enqueue records the
tenant beside the job, and when the job runs, its `run` receives that tenant's
`ScopedTx`. No `authorize` runs for it: a job has no principal, and its authority is
its enqueuer's, who was inside the tenant already — and nobody else's, since no app code
can write the row that carries it, and an enqueue inside a tenant of another scope type is
refused (both below). Its retries run in the same tenant,
and a follow-up it enqueues through its own `ScopedTx` inherits the tenant too.

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, Ctx};
use charpente::kernel::JobError;
use charpente::{Id, Scoped, ScopedTx, Tenant, Tx, View, job, route, table};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("org:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not a member of org {}",
                scope.raw()
            )))
        }
    }
}

#[table(scoped_by = Org)]
struct Invoice {
    id: Id<Invoice>,
    receipts: u32,
}

#[table(global)]
struct Mailer {
    id: Id<Mailer>,
    sent: u64,
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(scoped_by = Org, retain_dead)]
struct SendReceipt {
    invoice: u64,
}

impl SendReceipt {
    fn run(self, tx: &mut ScopedTx<'_, '_, Org>) -> Result<(), JobError> {
        // Inside the org it was enqueued in, exactly as the handler was.
        if let Some(mut inv) = tx.get(Id::<Invoice>::from_raw(self.invoice))? {
            inv.receipts += 1;
            tx.put(&inv);
        }
        // A global table, through the deref: `run` holds `&mut ScopedTx`,
        // so it is `**tx` here where a handler writes `*tx`.
        let sent = (**tx).get(Id::<Mailer>::from_raw(0))?.map_or(0, |m| m.sent);
        (**tx).put(&Mailer {
            id: Id::from_raw(0),
            sent: sent + 1,
        });
        Ok(())
    }
}

#[route(POST "/orgs/:org/invoices/:id/receipt", auth)]
fn send_receipt(tx: &mut Tx, org: Id<Org>, id: Id<Invoice>, ctx: &Ctx) -> Result<(), ApiError> {
    let mut tx = tx.scope::<Org>(org, ctx)?;
    tx.get(id)?.ok_or(ApiError::NotFound)?;
    tx.enqueue(SendReceipt { invoice: id.raw() }); // runs in this org
    Ok(())
}
```

`ScopedTx::enqueue` takes a job scoped by that same type, so a job scoped by another type
is a type error (E0271: rustc cannot resolve the job's `Scope` to `Org`, and points at the
`Team` its `#[job]` names). So is a `global` job: it is enqueued inside a scope through
the explicit deref, `(*tx).enqueue(job)` in a handler and `(**tx).enqueue(job)` in a
scoped job's `run`. A scoped job on a bare `Tx`, where no tenant is named, is refused with
the note shown in "What `#[job]` rejects". Cron takes `global` jobs only (§7), because a
tick has no tenant. A sweep that must act in every tenant fans out instead (§7).

**Job rows are the platform's.** The tenant a job runs in is the one its row carries, and
the dispatcher opens it without asking anyone, so no app code writes a job row. The
queue holds every tenant's payloads, so no app code reads one either: `tx.get`, `tx.scan`,
`tx.put` and `tx.delete` of a `JobRow` do not compile, and §8's oracles read the queue
through `db.snapshot()` (the read's text is in §16, "Where the guarantee stops"). Only the
enqueue family creates a job row, and only the dispatcher settles one. There is no
app-side cancel either: a job runs until it is Done or Dead. The platform's three other
tables are sealed the same way, against reads and writes. The event log (`EventRow`, §11) is what
every subscription's feed is read from, so only an emit writes an event row. The
migration record (`SchemaVersion`, §12) is what the migration gate trusts for each table's
version, so only a table's first write and `Db::migrate_schema` write one. The intents
record (`IntentRow`) is what the request path answers a re-sent write from without running
it, so only the request path writes one. rustc prints this for a write of any of the four,
with your row type in place of `<row>`, and one note per table, since one bound refuses
all four:

<!-- pinned -->
```text
`<row>` rows are the platform's, and app code cannot write them
job rows are the platform's: only the enqueue family writes one, so a job runs in the tenant its enqueuer opened or its fan-out named, and no app code cancels one — to run a job, enqueue it:
    tx.enqueue(job);
for a `global` job; for a `scoped_by` job, inside the tenant it acts in:
    let mut tx = tx.scope::<Org>(scope, ctx)?;
    tx.enqueue(job);
or from a `cross_tenant` route or job, naming the tenant:
    tx.enqueue_in::<Org>(scope, job, cap);
event rows are the platform's: only an emit writes one, because every subscription's feed is read from them — to publish an event, emit it with `tx.emit(event)`, or, inside a tenant, with `emit` on the `ScopedTx` of the tenant it belongs to
schema-version rows are the platform's: only a table's first write and `Db::migrate_schema` write one, because the migration gate trusts them for each table's version and a migration's resume point — to change a table's version, declare it with `#[table(version = N)]` and its `TableMigration`, and the kernel migrates at startup
intent rows are the platform's: only the request path writes one, in the transaction of the write it records, because a re-sent request is answered from it without running — charpente records each write route's reply itself, so there is nothing to write; a handler that remembers an id of its own keeps it in a table of the app's own
```

The seal is on the table's name as well as its type, because apply routes a write by
table name. A hand-written `Row` whose `TABLE` is one of the four names fails to build
at each write the binary can reach, and rustc names the call site and the table. It is a
post-monomorphization error, so `cargo build` and `cargo test` report it, and `cargo
check` does not:

<!-- pinned -->
```text
this Row's TABLE is "charpente.jobs", the platform's job queue — job rows are the platform's: only the enqueue family writes one, because the dispatcher runs a job in the tenant its row names; give this table a name of its own, and run a job by enqueueing it (`tx.enqueue`, `ScopedTx::enqueue`, or `tx.enqueue_in` from a `cross_tenant` route or job)
this Row's TABLE is "charpente.events", the platform's event log — event rows are the platform's: only an emit writes one, because every subscription's feed is read from them; give this table a name of its own, and publish an event by emitting it (`tx.emit`, or `emit` on the `ScopedTx` of the tenant it belongs to)
this Row's TABLE is "charpente.schema_versions", the platform's migration record — schema-version rows are the platform's: only a table's first write and `Db::migrate_schema` write one, because the migration gate trusts them for each table's version and a migration's resume point; give this table a name of its own, and change a table's version by declaring it (`#[table(version = N)]` with its `TableMigration`), which the kernel migrates at startup
this Row's TABLE is "charpente.intents", the platform's record of answered writes — intent rows are the platform's, and app code cannot write them: only the request path writes one, in the transaction of the write it records, because a re-sent request is answered from it; give this table a name of its own, and keep what a handler records in a table of the app's own
```

### Registering jobs: `jobs![...]` and `mount_jobs`

Like `routes![...]`, `jobs![...]` collects descriptors explicitly — a job
type only dispatches once it's in this list, passed to
`App::mount_jobs(...)`:

```rust
use charpente::core::table::Id;
use charpente::http::{App, AppConfig};
use charpente::kernel::JobError;
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, View, job, jobs, table};

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead, retry(max = 3, backoff = "10s"))]
struct CountUp {
    slot: u64,
}

impl CountUp {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let hits = tx.get(Id::<Counter>::from_raw(self.slot))?.map_or(0, |c| c.hits);
        tx.put(&Counter {
            id: Id::from_raw(self.slot),
            hits: hits + 1,
        });
        Ok(())
    }
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new().table::<Counter>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount_jobs(jobs![CountUp]))
}
```

Mounting the same job type twice — in one `mount_jobs` call, or across
several — panics at mount time: `"job \"CountUp\" registered twice — each
#[job] type is mounted once"`.

Like `routes![...]`, `jobs![...]` accepts path-qualified job types too —
`jobs![jobs::CountUp]` works exactly like `jobs![CountUp]` after
`use jobs::CountUp;`.

### Enqueueing: `enqueue` vs `enqueue_keyed`

From inside any transaction — a route handler, a job handler, a cron tick
— `tx.enqueue(job)` writes the job into that same committing log record;
`Db::transact`'s apply step materializes it as a row in the platform's
`charpente.jobs` table. `tx.enqueue_keyed(key, job)` does the same, plus
carries a key: the app's own identity for the job. It is not the idempotency
key an outbound call sends: the platform mints that one itself, for every
outbound job, keyed or not ("Outbound jobs" below). On a bare `Tx` these take
`global` jobs. A `scoped_by` job is enqueued the same two ways on its tenant's
`ScopedTx` (above). Inside the deterministic boundary
the key means nothing in v0 — it is carried, never indexed or deduped on,
because exactly-once state effects here are structural (below), not
key-based. An empty key is a contract panic: ``"contract: an `enqueue_keyed`
app key names the job's external identity — it cannot be empty"``.

```rust
use charpente::core::table::Id;
use charpente::http::ApiError;
use charpente::kernel::JobError;
use charpente::{Tx, View, job, route, table};

#[table(global)]
struct Invoice {
    id: Id<Invoice>,
    finalized: bool,
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct SendReminder {
    invoice: u64,
}

impl SendReminder {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Ok(())
    }
}

#[route(POST "/invoices/:id/remind", public)]
fn remind(tx: &mut Tx, id: Id<Invoice>) -> Result<(), ApiError> {
    let mut inv = tx.get(id)?.ok_or(ApiError::NotFound)?;
    inv.finalized = true;
    tx.put(&inv);
    // `SendReminder.invoice` stays a bare `u64`: a job payload is never
    // itself a wire type (it never crosses HTTP), so it has no `Wire`
    // requirement — only `#[route]` params/bodies/responses/errors do.
    tx.enqueue_keyed(
        format!("reminder:{}", id.raw()),
        SendReminder { invoice: id.raw() },
    );
    Ok(())
}
```

### Retry, dead-letter, and exactly-once effects

The dispatcher runs the earliest-due job inline, on the kernel thread, as
its own transaction. On `Ok`, the handler's own effects (puts, deletes,
enqueues, emits) and the row's Done-mark commit **as one record** — there
is no window where the effects are durable but the Done-mark isn't, or
vice versa: exactly-once state effects, structurally.

On `Err(JobError::App(msg))` — your handler's own rejection, a panic inside
it (absorbed as `"handler panicked: <payload>"`), or a payload that does not
decode under its own recorded shape (`"job decode for <Name>: <e> — its
recorded shape is this binary's, so either …"`: corrupt bytes, or a change
inside a type one of its fields holds, §12; a Pending job of another shape is
refused before dispatch can start, and this binary refuses to enqueue one —
see "Changing a job's fields") — that attempt's own effects never committed, and a *second*
transaction records the failure: `attempts` increments, `last_error` gets
the message, and:

- if `attempts < retry.max`: stays Pending, `due_at` (a `WallTime`, so a
  restart keeps the wait) moves to the wall-clock `now + backoff *
  2^(attempts - 1)` (nanoseconds; doubles every attempt, saturating rather
  than overflowing at absurd attempt counts) — the policy's configured base
  `backoff` is attempt 1's wait.
- if `attempts >= retry.max`: status becomes Dead. Dead rows are retained,
  with `last_error` as the record of what killed them. What else happens is
  the job's Dead stance (next subsection).

On `Err(JobError::Io(e))` — a platform fault the handler's own reads
surfaced, or one from the transaction machinery itself — none of this
happens: it is **not an attempt**, a `TableReadRefusal` excepted: it is
the handler's own deterministic bug, an attempt (§4). Otherwise the row
stays Pending, untouched, and
the error bubbles up (restart-and-recover, same as a request-path `Io`
failure in §5) instead of silently burning retry budget on a healthy job
that just hit a bad disk. `JobError::Io`'s own `Display` names this:
`"platform IO failure during the handler (not an attempt): <e>"`.

One more failure mode: if a `JobRow`'s `name` isn't in the `jobs![...]` list
`App::mount_jobs` was given — a job enqueued by a since-removed or renamed
type — it fails the same way as a handler rejection, with: `"job
\"<name>\" is not registered — add it to the jobs![…] list passed to
App::mount_jobs (or this log outlived a renamed job type)"`.

### What a job's Dead means: `on_dead` or `retain_dead`

Every `#[job]` says what its Dead means, and neither answer is the default: a job
that names neither is a compile error naming both (§9). `retain_dead` is the
behaviour above and nothing more: the Dead row stays, with its `last_error`, and
nothing runs. A `retain_dead` job says in one line, as a comment on the job, why
its Dead row is enough, so a reviewer can check the claim:
`// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it`,
or `// retain_dead: the next tick enqueues the next one`. A job whose expected
failures (an `Err(JobError::App)`, an outage) leave someone waiting or a promise
unkept has no such line to write. `on_dead` is for a job whose retries running
out must make something happen (telling the user, releasing a hold, recording the failure where the app
reads it). It declares a hook you write, which `#[job]` no more derives than it
derives `run`:

```rust,ignore
fn on_dead(self, tx: &mut Tx, dead: Dead<Self>) -> Result<(), JobError>
```

The hook takes what `run` takes. A `scoped_by = Org` job's takes
`tx: &mut ScopedTx<'_, '_, Org>`, in the tenant the job was enqueued in, and
`cross_tenant` adds `cap: &CrossTenant` after `tx`. An outbound job writes the same
hook beside `call` and `settle`. The hook's writes commit with the Dead mark, as
one record. A signature other than these is a type error, as `run`'s is (§9).

`Dead<J>` (`charpente::Dead`) is what the failure left:

- `dead.attempts()`: the attempts the job made, the last one included.
- `dead.last_error()`: the error the last attempt ended with.
- `dead.key()`: for an outbound job, the `IdempotencyKey` every one of its calls
  was sent under, so the app can record it; `None` for a pure job, exactly.

It is neither `Clone` nor `Codec`. The dispatcher makes one from the row going
Dead, and no handler or job can make one; operator code holding a `Group` can,
by `settle_job`'s standing ("Re-issuing a dead job", below). Like the
`CrossTenant` token (§16), it borrows the dispatcher's group:
its full type is `Dead<'_, J>`, which `Dead<Self>` elides as `&mut Tx` does, so a
hook cannot move it into a `static` or a `thread_local!` that outlives the hook.
That is a borrow error at compile time.

```rust
use charpente::core::table::Id;
use charpente::kernel::JobError;
use charpente::{Dead, Tx, job, table};

#[table(global)]
struct ExportFailure {
    id: Id<ExportFailure>,
    attempts: u32,
    error: String,
}

#[job(global, on_dead, retry(max = 3, backoff = "10s"))]
struct Export {
    batch: u64,
}

impl Export {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Err(JobError::app("the export target refused the batch"))
    }

    fn on_dead(self, tx: &mut Tx, dead: Dead<Self>) -> Result<(), JobError> {
        tx.put(&ExportFailure {
            id: Id::from_raw(self.batch),
            attempts: dead.attempts(),
            error: dead.last_error().to_string(),
        });
        Ok(())
    }
}
```

The stance lives on the job's `JobDef` and in `describe` (`"dead": "on_dead"` or
`"retain_dead"`, §13), never in its `FINGERPRINT`: changing a job's stance changes
no stored shape, so its Pending rows keep running under the new one.

**When the hook runs.** The dispatcher runs it in the transaction that marks the
job Dead, so the hook's puts, deletes, enqueues and emits commit with the Dead mark
as one record, or not at all. Whichever failure kills the job runs it: a pure job's
last `Err(JobError::App)`, panic or refused transaction, and an outbound job's
refused or failed `call`, timeout, transport failure or failed `settle` ("When a
call fails" below). An outbound enqueue inside the hook mints its key there, as one
inside `run` does. A row whose name is not in `jobs![...]` has no hook to run, so
it goes Dead unhooked, with the "not registered" text above.

**When the hook fails.** A hook failure is what counts as an attempt in `run`: the
hook's `Err(JobError::App)`, its panic (absorbed as `on_dead panicked: <payload>`),
or a transaction the `Schema` refuses (a read or a write of a table it does not
register under that type, or an enqueue of a mounted job under another shape).
Everything the hook wrote is discarded, and the Dead mark commits alone, with both
errors in its `last_error`:

<!-- pinned -->
```text
charpente: on_dead failed: <hook error> — the job's own last error: <job error>
job error: charpente: on_dead failed: <the rest of the app's text>
```

A `last_error` begins `charpente: on_dead failed: ` only when a hook failed, so a
check can trust the prefix. An app's own error text that begins that way is stored
behind `job error: `, the second line above, on a retry and on a Dead mark alike.
Only the prefix is a contract: the text after it is for people to read, and since
neither error in it is escaped, code must not split it to get the job's error
back. `charpente_sim::checks::dead_hooks_succeeded` reads the prefix and fails a
sim run in which any hook failed (§8, "The checkers").

A hook's `Err(JobError::Io)` is a platform fault, as it is from `run` (a refused read
excepted), so it is not an attempt. Nothing commits, neither the Dead mark nor the
attempt that led to it. The error stops the kernel. After the restart the job runs
again, and when that attempt fails too, the hook runs again with it.

`Dispatcher::run_due`, the one-job wrapper a test drives the dispatcher with,
stages into a `Db::begin_group` group, which cannot mint, so a hook's fresh outbound
enqueue there panics with the minting text "Outbound jobs" below describes (a
re-issue's key is copied from its Dead record, not drawn, so it stages). The
kernel's own groups mint.

**Re-issuing a dead job.** A hook that wants the job's effect to happen again
consumes its `Dead` to resend the dead job's own request:

```rust,ignore
tx.reissue_at(at: WallTime, dead)           // due at `at`
tx.reissue_after(delay: Duration, dead)     // `tx.now()` plus `delay`, saturating
```

The new job is Pending, due at that time, with the dead job's name, payload bytes
and shape, and its `enqueue_keyed` app key (never deduped on), in the dead job's
tenant. An outbound job's re-issue carries the key
every call of the dead job was sent under, copied from the Dead record and drawn
from no entropy, so a remote that honours keys sees one effect. A pure job's
re-issue carries no key, since it never had one. It takes no payload and no key
value: a different request is a new job with a new key (§6, "Outbound jobs"), and
one `Dead` makes one re-issue. A re-issued job that dies again hands its own
`Dead`, and a hook that re-issues again keeps one key and one request down the
chain. Operator code holding a `Group` can build a record, by `settle_job`'s
standing; no handler or job can. A scoped job re-issues from its own hook, whose `ScopedTx` is its tenant:
a record that names a tenant this transaction did not open panics with
`contract: a re-issue of scoped job "<name>" must stay in tenant <id>, the one its
Dead record names`. The record is the timed enqueue (tag `0x0e`) with its key
supplied, so a follower and a promoted node hold the same row.
`charpente_sim::checks::keys_are_per_effect` holds the rule in a sim run (§8, "The
checkers"). `Drive::recover`'s tail waits for an outbound job's re-issue however
late it is due, because it is the dead job's effect still owed (§8, "The tail
settles outbound work"): a re-issue an hour on costs a sim run one wake-up.

```rust
use charpente::kernel::JobError;
use charpente::{Dead, Tx, job};
use std::time::Duration;

#[job(global, on_dead, retry(max = 3, backoff = "10s"))]
struct Resend {
    batch: u64,
}

impl Resend {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Err(JobError::app("the target refused the batch"))
    }

    fn on_dead(self, tx: &mut Tx, dead: Dead<Self>) -> Result<(), JobError> {
        tx.reissue_after(Duration::from_secs(3600), dead);
        Ok(())
    }
}
```

### Outbound jobs: calling the world after commit

A job that calls an outside service over HTTP declares the host it calls with
`outbound = "<host>"`, and writes two methods in place of `run`. `call` reads what
it needs and builds the request. The kernel sends it outside any transaction, since
no transaction waits on the network, and hands the reply to `settle`, which commits
the reply's consequences in the transaction that marks the job Done.
Enqueue one the way you enqueue any job, from a route, a job or a cron tick:
`enqueue`, `enqueue_keyed`, `enqueue_in` and cron take outbound jobs unchanged.

```rust
use charpente::kernel::JobError;
use charpente::outbound::{Call, IdempotencyKey, Reply};
use charpente::{Tx, job};

// retain_dead: nothing in this app waits on the charge, so its row and last error are the record
#[job(
    global,
    retain_dead,
    outbound = "pay.test",
    retry(max = 3, backoff = "1s"),
    timeout = "2s"
)]
struct Charge {
    cents: u64,
}

impl Charge {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(
            Call::post("/charges")
                .header("idempotency-key", key.as_str())
                .form(&[("amount", self.cents.to_string())]),
        ))
    }

    fn settle(self, _tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        match reply.status() {
            200 => Ok(()),
            s => Err(JobError::app(format!("pay.test answered {s}"))),
        }
    }
}

// retain_dead: call sends nothing, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead, outbound = "mail.test")]
struct Mail {}

impl Mail {
    fn call(&self, _tx: &Tx, _key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(None)
    }

    fn settle(self, _tx: &mut Tx, _reply: Reply) -> Result<(), JobError> {
        Ok(())
    }
}

// One `Host` per host a mounted job calls, in any order.
use charpente::core::db::Schema;
use charpente::core::io::{Disk, Entropy};
use charpente::http::{App, AppConfig};
use charpente::jobs;
use charpente::outbound::Host;

fn build_app(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>) -> std::io::Result<App> {
    Ok(App::open(disk, Schema::new(), entropy, AppConfig::default())?
        .mount_jobs(jobs![Charge, Mail])
        .outbound(Host::new("pay.test").bearer_env("PAY_KEY").max_reply_bytes(1 << 20))
        .outbound(Host::new("mail.test").header_env("X-Postmark-Server-Token", "POSTMARK_TOKEN"))
        .outbound_max_in_flight(64))
}
```

The two methods have exactly these shapes. A `global` job's:

```text
fn call(&self, tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError>
fn settle(self, tx: &mut Tx, reply: Reply) -> Result<(), JobError>
```

A `scoped_by = Org` job's take its tenant's `ScopedTx`, as its `run` would:

```text
fn call(&self, tx: &ScopedTx<'_, '_, Org>, key: &IdempotencyKey) -> Result<Option<Call>, JobError>
fn settle(self, tx: &mut ScopedTx<'_, '_, Org>, reply: Reply) -> Result<(), JobError>
```

`call` takes a shared `&Tx`, so it reads and cannot write: a `tx.put` inside it is
a compile error, and so is a scoped job's `call` or `settle` taking a bare `Tx`
(§9 lists both). Whatever the call's outcome should change, `settle` writes. When
there is nothing to call any more (the order was cancelled after the enqueue, say),
`call` returns `Ok(None)`, and the job is done without a call.

`key` is the job's idempotency key. The platform mints it when the job is
enqueued, 16 bytes from the node's entropy rendered as 32 lowercase hex
characters, and it stays the same across every retry and every re-dispatch after
a crash or a failover. charpente sends it nowhere by itself: `call` places it
where the remote reads one, the `idempotency-key` header above or a field of the
body, so a remote that honours it applies a repeated request once. It is not
`enqueue_keyed`'s app key.

The minted key belongs to one job and covers that job's retries and
re-dispatches. A redrive from the job's own `on_dead` hook, `tx.reissue_at` or
`tx.reissue_after` ("Re-issuing a dead job" above), resends the same request under
the same key: it copies the dead job's name, payload bytes and key, and never draws
one, so a remote that honours keys applies the effect once even if a failover
leaves one timeline re-dispatching the original while another calls the re-issue.
Any other re-issue, an effect the app enqueues again from a route, a cron tick or
another job, is a new job with a new key. So its `call` must send an id of the
effect itself, a field of the payload, or a remote that honours keys applies the
effect twice.

Because the key is drawn as the enqueue is staged, an outbound job is enqueued
only in a transaction the platform opens: a route's, a job's or a cron tick's.
`Db::transact` and `Db::begin_group` (§4) cannot mint, and a fresh outbound enqueue
inside either panics with a contract message (§9); a re-issue's key is copied from
its Dead record, not drawn, so it stages there. Code that opens its own group
stages through `Db::begin_group_minting` instead, and a test seeds an outbound job
through `App::transact_for_tests`, which the message names.

The request is built on the declared host, which is never runtime data:
`Call::get`, `post`, `put`, `patch` and `delete` take a path that begins with `/`.
`.header(name, value)` sends the name lowercase. `.json(&value)` and
`.form(&[(name, value)])` set the body and its `content-type`, and `.body(bytes)`
sets a raw body with none. A call carries one `content-type`, so setting another
(through `json`, `form` or `header`) replaces the earlier one. `settle` receives
the reply of any status, a 3xx included, since a redirect is never followed:
`reply.status()`, `reply.header(name)` (the first of that name, case-insensitively),
`reply.body()`, and `reply.json::<T>()`, which is a `JobError::App` when the body is
not `T`'s JSON.

The host is a bare DNS name like `api.stripe.com`. A scheme, port, path or
userinfo in it is a compile error, because where the host resolves is the
operator's to say. `timeout` bounds the wait for the remote's reply, with
`backoff`'s syntax; it defaults to 30 s, and it is refused on a job without
`outbound`. `cross_tenant` beside `outbound` is refused: an outbound call runs in
the one tenant its job was enqueued in. An outbound job's `impl` that has `run`
instead of `call` and `settle` fails to compile too. §9 lists each refusal's
text.

Outbound-ness is part of a job's shape: an outbound job's `FINGERPRINT` continues
its fingerprint as a pure job (`charpente::core::db::outbound_fingerprint`), so
adding `outbound` to a job, or removing it, is a shape change. It is refused while
Pending jobs of the old shape exist, and the ways through are the two "Changing a
job's fields" below describes: drain first, or a new type. The host is not part of
the shape, so changing the host is not refused.

`#[job]` writes a job's `OUTBOUND` constant and its mounted `JobDef.outbound` from
the one declaration, so the two agree. A hand-written `impl Job` or a hand-built
`JobDef` can make them disagree under the same shape, and dispatch routes a row by
whether its enqueue minted a key, so that row would reach a glue the mounted job does
not have. From `App::mount_jobs` on, such an enqueue refuses its whole transaction
before any key is drawn, and is answered the way the shape refusal in "Changing a
job's fields" below is. `<value>` is `true` or `false`, and `<declaration>` is
`a pure job` or `` `outbound = "<host>"` ``:

<!-- pinned -->
```text
job "<job>" was enqueued with `OUTBOUND = <value>`, but this binary mounts <job> as <declaration> under the same shape (<shape>) — dispatch routes a row by whether its enqueue minted an idempotency key, which only an `OUTBOUND = true` enqueue does, so this row would reach a glue the mounted <job> does not have; a hand-written `impl Job` or `JobDef` contradicts <job>'s #[job]; the transaction was refused and nothing was written, so a retry cannot succeed — enqueue the mounted type, give the other type its own name, or mount <job> as its #[job] declares it (GUIDE §6)
```

A row that already disagrees, enqueued by a binary that did not mount the name,
stops the kernel at dispatch with a `contract:` panic that names the job and the
fix, rather than spending its retries on a glue that cannot run.

### Declaring the hosts

An outbound job names its host; the `App` says how to reach it. Declare one
`Host` per host that a mounted job calls, as `build_app` at the end of the `Charge`
block above does.

The builders are `bearer_env(var)`, `header_env(name, var)`, `basic_env(user_var,
pass_var)`, `max_request_bytes(n)` and `max_reply_bytes(n)`. A credential is the
NAME of an environment variable. `serve` reads each value once, when it starts
(as `serve_with`, `serve_replicated`, `backup` and `archive` do, §5), and the
value never enters the log, the sim, an error text or `describe`, which lists
variable and header names only. A variable that is unset, empty, holds a
control character or is not UTF-8 refuses the start before the listener is
bound (a `basic_env` pair included, though base64 would carry a control
character: one there is a pasted newline, not a credential). The one
exception is a `basic_env` password, which may be empty, since APIs that take
the key as the username (Stripe's `-u sk_…:`) send `user:`:

<!-- pinned -->
```text
outbound: <var> is unset — host <host> needs it for job <job>
outbound: <var> is set but empty — host <host> needs it for job <job>
outbound: <var> holds a control character (a trailing newline, say) or is not UTF-8 — host <host> needs it for job <job>; set it to the credential alone
```

`<job>` is the first mounted job that calls `<host>`. The caps default to
1 MiB and 4 MiB, and neither passes `MAX_CAP_BYTES` (8 MiB).

Each host is reached at `https://<host>:443` over HTTP/1.1, its certificate
verified against Mozilla's root store (`webpki-roots`, so the answer does not
vary with the machine's OS). An operator moves the address with
`--outbound-base` and adds a CA with `--outbound-ca` (§5); neither changes the
name that TLS verifies. No redirect is followed, so a 3xx is a reply that
`settle` reads. The client neither retries nor times out on its own: both are
the kernel's, through `retry` and `timeout`.

The two sets must match both ways, checked when the kernel is built, so mount
order is free. A called host with no entry is refused with
`kernel: job <job> calls <host>, which has no Host entry — add
app.outbound(Host::new("<host>")) with the credentials it needs (GUIDE §6)`,
and an entry no mounted job calls with `kernel:
app.outbound(Host::new("<host>")) declares a host no mounted job calls —
remove it, or mount the job that calls it`. Declaring one host twice panics
at `app.outbound`. `app.outbound_hosts()` returns the hosts the mounted jobs
call, sorted: the list `sim.outbound` takes.

`app.outbound_max_in_flight(n)` sets how many calls a node keeps in flight at
once (default 64, `charpente::outbound::DEFAULT_MAX_IN_FLIGHT`). A due
outbound job waits while the table is full, and a pure job never waits behind
it.

### When a call fails

The kernel starts a call only after the transaction that ran `call` has
committed, so a call never goes out on state that did not become durable,
including a write by another job in the same batch that `call` read. It waits
for the reply outside any transaction, for at most `timeout`, and hands the
reply to `settle`. An attempt below counts against `retry` the way a failed
`run` does: `attempts` increments, `last_error` names the failure, and the job
waits out its backoff or goes Dead, running its `on_dead` hook if it declares one
("What a job's Dead means" above). Every retry carries the job's key unchanged.

| What happens | An attempt? | Result |
|---|---|---|
| `call` returns `Ok(None)` | — | Done; no call |
| `call` returns `Err(JobError::App)` or panics (`call panicked: …`) | yes | failure record; no call |
| `call` builds a request its `Host` entry refuses | yes | failure record naming the rule; no call |
| `call` returns `Err(JobError::Io)` | no | bubbles: restart-and-recover |
| a transport failure: refused, TLS, DNS, a reset, a reply over the cap | yes | failure record |
| `timeout` passes with no reply | yes | the call is cancelled; failure record |
| a reply for a call that already timed out or was dropped | — | discarded, counted in `outbound_late` |
| `settle` returns `Ok` | — | its writes and the Done mark commit as one record |
| `settle` returns `Err(JobError::App)` or panics (`settle panicked: …`) | yes | its writes discarded; failure record |
| `settle` returns `Err(JobError::Io)` | no | bubbles; still Pending, called again after the restart |
| the process crashes with calls in flight | no | the Pending jobs are called again on restart |
| the node stops being writable (a switchover, a demotion) | no | its calls in flight are dropped; the next writable node calls again |
| the node is restored from its archive | no | Pending rows keep their key, so a re-call is the same request |

An attempt that may have reached the remote says so. Only a refused connection
certainly did not, so it is the one text that says the call never arrived:

<!-- pinned -->
```text
outbound <host>: <error> — the call did not reach the remote
outbound <host>: <error> — the remote may have applied this call; the retry carries the same idempotency key
outbound <host>: timed out after <timeout> — the remote may have applied this call; the retry carries the same idempotency key
outbound <host>: the reply exceeded the <cap>-byte reply cap — the remote answered, so it applied this call; raise the cap with Host::max_reply_bytes (the retry carries the same idempotency key)
```

The first line is a call whose connection never opened, so no byte of it was
sent: a refused connection, a failed DNS lookup or a failed TLS handshake. Its
`<error>` names which: `connection refused` in the sim, and in production
`could not connect: ` and the client's cause chain (`client error (Connect):
tcp connect error: Connection refused (os error 61)`, say), or `the outbound
runtime thread is gone` for a call the client's dead thread never took. The second is
every other transport failure's. `<timeout>` is the
job's `timeout` as Rust prints a `Duration` (`2s`, `1.5s`), and `<cap>` is the
host's reply cap in bytes.

**Dead means no reply was settled.** It does not mean nothing happened at the
remote: a call whose reply was lost, or that timed out, may have been applied
there. The Dead job's `last_error` says which of the texts above ended it.

**A remote that ignores the key is called again, and may bill again.** A retry
after a lost reply or a timeout sends the same request with the same key. A
remote with Stripe's semantics applies it once. Many remotes do not dedupe at
all, LLM APIs among them, so a lost reply there means a second completion is
requested and paid for. `settle` still commits at most once, so the app's state
stays exactly-once, but the remote's bill does not.

**A crash-looping process calls again on every restart.** A crash is not an
attempt, as `JobError::Io` is not, so it spends nothing from `retry`. A job
whose dispatch keeps killing the process is called again each time it comes
back, without end.

**Deploying a changed `call` under a key in flight.** A call in flight when the
process stops is called again by whichever binary comes up next. If that
binary's `call` builds different parameters, the remote receives the old key
with new parameters. Stripe-style APIs refuse that (the sim's `Idempotent`
model answers 409, §8), and `settle` receives the refusal as an ordinary reply.
Change what `call` sends the way "Changing a job's fields" below changes a
job's shape: drain the type's Pending jobs on the old binary first, or send the
new request from a new job type.

**In a sim test.** A kernel over an app that mounts an outbound job needs an
`Outbound`, and every constructor refuses to build without one:

<!-- pinned -->
```text
kernel: job <job> calls <host>, but this kernel has no Outbound — serve() supplies the production client; a sim test passes one: let outbound = sim.outbound(&app.outbound_hosts())?; Kernel::with_outbound(app, clock, Box::new(outbound))
```

Register a model for each host with `sim.remote` (§8), then build the handle
from the app before the kernel takes it:

```rust
use charpente::http::App;
use charpente::kernel::{Kernel, SimSource};
use charpente_sim::Sim;

fn run_with_outbound(sim: &Sim, app: App, horizon_nanos: u64) -> std::io::Result<Kernel> {
    let outbound = sim.outbound(&app.outbound_hosts())?;
    let mut kernel = Kernel::with_outbound(app, Box::new(sim.clock()), Box::new(outbound))?;
    kernel.run(&mut SimSource::new(Box::new(sim.clock()), horizon_nanos))?;
    Ok(kernel)
}
```

A node that also replicates or archives is built with `Kernel::builder(app,
clock)`, then any of `.replication(repl)`, `.archive(archive, store)` and
`.outbound(outbound)`, then `.build()`. `kernel.stats()` counts the arm's work
in `outbound_started` (calls started), `outbound_settled` (replies whose
`settle` committed), `outbound_failed` (every failure record: a failed or
refused `call`, a transport failure, a timeout, a failed `settle`),
`outbound_timed_out` and `outbound_late` (replies discarded, including any
still buffered when the node stopped being writable).

### Changing a job's fields

Every enqueue records the payload's shape — `Job::FINGERPRINT`, the structural
fingerprint `#[job]` computes from the fields (§12) — and a Pending job is only ever
decoded by a binary that compiled that same shape. A node about to become able to
dispatch refuses while any Pending job of a type it mounts was enqueued under another
shape. It checks at startup and at every moment its write gate opens (a witness gate
opening, a completed switchover), and `promote` checks before it changes anything:

<!-- pinned -->
```text
<n> Pending "<job>" job(s) (ids <ids>) were enqueued under a different shape of <job> (recorded <recorded>; this binary <fingerprint>) — this binary will not decode them; run the binary that enqueued them until they are Done or Dead, then deploy this one, or restore whichever of <job>'s fields, its `global`/`scoped_by` declaration, its `outbound` declaration or its tenant type's `NAME` changed, and give the new shape its own #[job] type under a new name (GUIDE §6)
```

A job's tenancy is part of its shape. A `scoped_by` job's fingerprint continues its
fields' fold over its tenant type's `NAME` (§16), so moving a job between `global` and
`scoped_by`, or to a tenant type with another `NAME`, is refused the same way. A deploy
therefore never hands a row enqueued with no tenant to a scoped `run`, one enqueued in a
tenant to a global one, or one enqueued in a tenant of one `NAME` to a job of another.
Respelling the `scoped_by` path is not a shape change while it names a type of the same
`NAME`: see below, after the scope-type refusal, for what that leaves unchecked.

At most five ids are listed, then `…`. A job enqueued before shapes were recorded reads
`recorded none — enqueued before job shapes were tagged`, and it is refused the same way:
nothing decodes bytes it cannot prove are its own shape.

- At startup, or when the write gate opens, the refusal stops the kernel, and a stopped
  kernel ends the process (§5).
- At `promote`, it answers `CtrlErr` prefixed `cannot promote:`, and the node stays a
  follower.
- A switchover is never refused partway. Once the old primary hands off it never resumes
  on its own (DESIGN §5 calls the hand-off its point of no return), so a refusal there
  would leave neither node writable. The switchover completes. The new primary's kernel
  then stops at the moment it becomes writable, with the refusal above, and its fix works
  from there: run the binary that enqueued the jobs on that node, now the primary, until
  they are Done or Dead. The old primary follows it throughout.

Done and Dead rows are never decoded again and never refuse anything. A Pending row of a
job type this binary does not mount keeps the "not registered" path above.

This binary never writes a foreign-shape row itself. `NAME` is the type's bare identifier,
so two `#[job]` types can share one: a route that still enqueues `v1::SendReceipt` in a
binary that mounts `v2::SendReceipt`, say. From `App::mount_jobs` on — whether or not a
kernel exists yet — an enqueue under another shape of a mounted name refuses its whole
transaction before anything is written:

<!-- pinned -->
```text
job "<job>" was enqueued under a different shape of <job> than this binary mounts (enqueued <shape>; this binary <fingerprint>) — two #[job] types share the name <job>; the transaction was refused and nothing was written, so a retry cannot succeed — enqueue the mounted type, or give the other type its own name (GUIDE §6)
```

A route answers it with a 500 carrying that text, never the retryable storage-failure 500
(§5). Inside a job handler it is an attempt, like a panic: the job retries and then
dead-letters, with the text as its `last_error`. In a cron schedule's enqueue it stops the
kernel. An enqueue of a job type this binary does not mount at all is not refused here: it
commits and takes the "not registered" path.

Tenancy has a twin of both refusals. `#[job]` fingerprints `scoped_by`, but a
hand-written `impl Job` can copy a mounted job's `NAME` and `FINGERPRINT` under the other
tenancy, and a hand-written `JobDef` can mount a job under the wrong one. Either would
hand the dispatcher a row with a tenant for a `global` job, or with none for a `scoped_by`
one. So an enqueue whose tenant presence disagrees with the mounted declaration refuses
its transaction the same way, and a Pending row that already disagrees is refused
wherever the shape refusal runs. `<presence>` is `a tenant` or `no tenant`, and
`<declaration>` is `` `global` `` or `` `scoped_by = Org` ``:

<!-- pinned -->
```text
job "<job>" was enqueued with <presence>, but this binary mounts <job> as <declaration> under the same shape (<shape>) — a hand-written `impl Job` or `JobDef` contradicts <job>'s #[job]; the transaction was refused and nothing was written, so a retry cannot succeed — enqueue the mounted type, give the other type its own name, or mount <job> as its #[job] declares it (GUIDE §6)
<n> Pending "<job>" job(s) (ids <ids>) carry <presence>, but this binary declares <job> <declaration> — the enqueue family writes a tenant exactly for a `scoped_by` job, so something that contradicts <job>'s #[job] wrote these rows: a hand-written `impl Job` or `JobDef`, or a raw store write; this binary will not dispatch them; mount <job> as its #[job] declares it, or restore the store from a replica or backup taken before these rows were written. For a follower, or a primary once a follower is promoted in its place, that is a re-seed: stop the node, delete its data dir, and restart it configured as a follower of the current primary so it snapshot-seeds from it, never with a primary config: the durable role file that outranks config is deleted with the data dir, so a cleared node started as a primary comes up as a second writable primary (GUIDE §6)
```

Presence is not the whole of a tenant. A row records the tenant's id and not the scope type
it is an id of, and the dispatcher opens that id as the type the mounted job declares. The
fingerprint tells two scope types apart only by their `NAME`s. A `#[job(scoped_by = Desk)]`
in a module that says `use super::Board as Desk;` fingerprints with `Board`'s `NAME`, so it
is refused as another shape. But a `#[job]` whose `scoped_by` names another tenant type
with the same `NAME` fingerprints alike, and a hand-written `impl Job` can copy both
constants under any `type Scope`. Enqueued inside a tenant of that other type, either would
run the mounted job in the same id of the type it declares, a tenant nothing opened or
named for it. So an
enqueue whose job's scope type is not the one the mounted job declares refuses its
transaction the same way. `<scope>` is the enqueuing job's tenant type's `NAME` and `<declared>` the
mounted one's (§16); `<id>` is the tenant id. The two NAMEs can be equal. A hand-built `JobDef` that
names one type and carries another's `scope_type` is refused here on the honest enqueue, which is why
the text says "with another scope type" and lists that cause:

<!-- pinned -->
```text
job "<job>" was enqueued in a `<scope>` tenant, but this binary mounts <job> as `scoped_by = <declared>` with another scope type under the same shape (<shape>) — a job row records its tenant's id and not its type, so tenant <id> would be read as the mounted declaration's type, not the one it was enqueued in; either a type standing in for <job>'s #[job] was enqueued (a hand-written `impl Job`, or a #[job] whose `scoped_by` names another tenant type with the same `NAME`), or a hand-written `JobDef` mounts <job> under a `scope_type` its #[job] does not declare; the transaction was refused and nothing was written, so a retry cannot succeed — enqueue the mounted <job> from a `<declared>` scope, give the other type its own name, or mount <job> as its #[job] declares it (GUIDE §6)
```

One door is left inside a binary, and it is a hand-built `JobDef`. Its fields are public,
so `JobDef { glue: <another job's glue>, ..<File as JobEntry>::def() }` mounts a glue that
opens a different scope type than `scope_type` names, and so does a `JobDef` whose
`scoped_by` and `scope_type` both name a type its glue does not open. `Group::stage` holds
the enqueuer to `scope_type`, and a scoped job's glue opens its row's tenant through
`JobScope::open`, which asserts that the type it opens is `scope_type`. The assert runs
inside the attempt, so the job retries and then dead-letters, and nothing runs in either
tenant. Its `last_error`, for `File`'s `JobDef` carrying a `Board` job's glue, is below.
`<path>` is `Board`'s `std::any::type_name`, printed beside its `NAME` so that a glue whose
type shares the declared `NAME` still reads as two types:

<!-- pinned -->
```text
handler panicked: contract: the glue mounted for job "File" opened its tenant 31 as `Board` (the tenant type `<path>`), but that `JobDef` declares `scoped_by = Desk` with a `scope_type` that is not `<path>` — a hand-built `JobDef` whose `glue` or `scope_type` disagrees with its #[job] (a glue taken from another job, or another type's `TypeId`); this attempt wrote nothing, and every retry fails the same way — mount File through `jobs![…]`, which builds its `JobDef` from its #[job] (GUIDE §6)
```

A `JobDef` whose glue and `scope_type` name the same other type passes the assert. Nothing
can tell it apart, and it does not cross a tenant: `Group::stage` held the enqueuer to
that same type, so the job runs in the tenant it was enqueued in, only with another job's
code. `jobs![…]` builds every `JobDef` from its `#[job]`, and it is the way to mount one.

This one has no startup twin, because a row carries no type to compare, only the `NAME`
its fingerprint mixes. The check runs where both types are known, at the enqueue, in a
binary that mounts the job. At startup the dispatching binary compares a Pending row's
shape, so a row whose job named a tenant type of another `NAME` is refused there by the
foreign-shape refusal above. That covers the refactor that turns a job module's `use
billing::Org;` into `use crm::Org;`, whenever the two types' NAMEs differ. What a later
binary that mounts the name dispatches unchecked, in the scope type it declares, is a row
whose shape matches:

- a row a hand-written `impl Job` enqueued from a binary that did not mount the job name,
  copying the job's `NAME` and `FINGERPRINT` under another `type Scope`;
- a row enqueued under a tenant type with the same `NAME` as the mounted one. A `NAME` is
  the tenant's identity, so this is the same tenant by declaration: giving a type another
  type's `NAME` declares it that tenant, and one app cannot mount both (§16).

Where the recorded shape matches the mounted one, neither is refused, at startup or at
dispatch. So before a deploy that mounts a scoped job the running binary does not mount,
drain that job: run the binary that enqueued its Pending rows until every one is Done or
Dead, the first way through a shape change below.

There are two ways through a shape change:

- **Drain first.** Run the binary that enqueued them — the old one after an upgrade, the
  newer one after a rollback — until every Pending job of the type is Done or Dead (each
  reaches one within its retry policy), then deploy. In a replicated pair, drain on the
  primary before a switchover onto a follower running another shape, or that follower
  stops as described above.
- **A new type.** Leave the old type's fields alone, put the new fields in a new `#[job]`
  type under a new name, mount both, and switch enqueues to the new one. The name is not
  optional: `NAME` is the type's own identifier, and `mount_jobs` panics on two jobs of
  one name. The old type keeps dispatching its rows, because their shape is still its
  own; remove it once none are Pending.

What the fingerprint cannot see, a change inside a type a field holds, is in §12.

### What `#[job]` rejects

Every rejection is a compile error naming the contract and the fix. The first is the
one every job meets once, and the next three are its neighbours:

<!-- pinned -->
```text
`<job>` declares no tenancy — a job says which. Add one of these to its `#[job(…)]`, keeping any arguments it already has: `scoped_by = Org` if it acts inside one tenant (it is enqueued from inside that tenant's scope, and its `run` receives that tenant's `ScopedTx`), or `global` if it belongs to no tenant (the only kind cron can schedule). Neither is the default.
`global` and `scoped_by = <scope>` on one job — a job is one or the other; drop one
`global` given twice — write it once
`scoped_by` given twice — write it once
```

The second every job meets once too, right after the first: a job that names its
tenancy and not what its Dead means ("What a job's Dead means" above). Its
neighbours refuse both stances at once and either one twice:

<!-- pinned -->
```text
`<job>` declares no Dead stance — a job says what its Dead means. Add one of these to its `#[job(…)]`, keeping any arguments it already has: `on_dead` if the app must act when the job's retries run out (the job then has `fn on_dead(self, tx: &mut Tx, dead: Dead<Self>) -> Result<(), JobError>`, whose writes commit with the Dead mark), or `retain_dead` if the Dead row, kept with its last error, is all that should happen. Neither is the default.
`on_dead` and `retain_dead` are two answers to one question — keep the one this job means
`on_dead` given twice — write it once
`retain_dead` given twice — write it once
```

A `scoped_by` job enqueued where no tenant is named — `tx.enqueue` on a bare `Tx`, or
`App::schedule` — is an unsatisfied bound, and rustc prints this note with your job and
scope in place of `<job>` and `<scope>` (§16 shows it rendered):

<!-- pinned -->
```text
`<job>` is a tenant-scoped job (`#[job(scoped_by = <scope>)]`) and a bare `Tx` names no tenant to run it in
enqueue it from inside the tenant it acts in, and it runs in that tenant:
    let mut tx = tx.scope::<<scope>>(scope, ctx)?;
    tx.enqueue(job);
or fan it out from a `cross_tenant` route or job, naming the tenant:
    tx.enqueue_in::<<scope>>(scope, job, cap);
cron (`App::schedule`) enqueues on a bare `Tx`, so it schedules `global` jobs only
```

The rest are about the attribute's syntax and the struct's shape:

```rust,ignore
// a word the attribute does not recognise
#[job(bogus)]
struct Foo {}
// "a job declares `global` or `scoped_by = <Type>` and one of `on_dead` /
//  `retain_dead`, and may add `cross_tenant`, `retry(max = <int>, backoff =
//  \"<n><unit>\")` (unit is one of ms, s, m, h), and `outbound = \"<host>\"`
//  with an optional `timeout = \"<n><unit>\"`, in any order — e.g.
//  `#[job(scoped_by = Org, retain_dead, retry(max = 3, backoff = \"10s\"))]`,
//  `#[job(global, cross_tenant, on_dead)]` or `#[job(scoped_by = Org, on_dead,
//  outbound = \"api.stripe.com\", timeout = \"30s\")]`"

// backoff with no unit suffix
#[job(global, retain_dead, retry(max = 3, backoff = "10"))]
struct Bar {}
// "backoff \"10\" has no unit — a job declares `global` or `scoped_by =
//  <Type>` and one of `on_dead` / `retain_dead`, and may add `cross_tenant`,
//  `retry(max = <int>, backoff = \"<n><unit>\")` (unit is one of ms, s, m, h),
//  and `outbound = \"<host>\"` with an optional `timeout = \"<n><unit>\"`, in
//  any order — e.g. `#[job(scoped_by = Org, retain_dead, retry(max = 3,
//  backoff = \"10s\"))]`, `#[job(global, cross_tenant, on_dead)]` or
//  `#[job(scoped_by = Org, on_dead, outbound = \"api.stripe.com\", timeout =
//  \"30s\")]`"

// enums and unions cannot be job payloads
#[job(global, retain_dead)]
enum Baz {
    A,
}
// "#[job] applies to structs — enums and unions cannot be job payloads"
```

## 7. Cron

Cron rides the same kernel loop as HTTP requests and jobs (§5, §6) — a
schedule is a row, and a due tick is one transaction that advances the
schedule and enqueues a job through the exact same path `tx.enqueue` uses:
a recurring enqueuer, inheriting retry and observability for free.

A tick has no tenant, so `App::schedule` takes `global` jobs only; a `scoped_by` job there
is the §6 compile error. A sweep that must act in every tenant is a `global, cross_tenant`
job: it reads every tenant through the `CrossTenant` it declared, and fans a `scoped_by`
job out into each tenant it names with `tx.enqueue_in(org, job, cap)`. Each fanned-out job
then runs in its own tenant, exactly as if enqueued from inside it.

### Registering a schedule: `App::schedule`

`App::schedule(name: &'static str, every: Duration, make: impl Fn() -> J +
Send + 'static) -> App` registers one schedule; `make` builds the job
enqueued on each tick.

```rust
use charpente::core::table::Id;
use charpente::http::{App, AppConfig};
use charpente::kernel::JobError;
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, View, job, jobs, table};
use std::time::Duration;

#[table(global)]
struct DigestState {
    id: Id<DigestState>,
    sent: u64,
}

// retain_dead: a missed digest is not owed; the next tick enqueues the next one
#[job(global, retain_dead)]
struct SendDigest {}

impl SendDigest {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let sent = tx.get(Id::<DigestState>::from_raw(0))?.map_or(0, |s| s.sent);
        tx.put(&DigestState {
            id: Id::from_raw(0),
            sent: sent + 1,
        });
        Ok(())
    }
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new().table::<DigestState>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount_jobs(jobs![SendDigest])
    .schedule("monthly-digest", Duration::from_secs(30 * 24 * 3600), || {
        SendDigest {}
    }))
}
```

Scheduling the same name twice panics at mount time, same shape as routes
and jobs:

```rust
use charpente::http::{App, AppConfig};
use charpente::kernel::JobError;
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, job};
use std::time::Duration;

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct Tick {}

impl Tick {
    fn run(self, _tx: &mut Tx) -> Result<(), JobError> {
        Ok(())
    }
}

// "cron schedule \"nightly\" scheduled twice — schedule each name once"
#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .schedule("nightly", Duration::from_secs(3600), || Tick {})
    .schedule("nightly", Duration::from_secs(7200), || Tick {}))
}
```

A zero interval panics the same way, at kernel startup, with `"cron schedule
\"<name>\": interval is zero — a schedule needs an interval of at least 1ns; pick
the period it should run at"`.

An interval that overflows u64 nanoseconds (~584 years — not a realistic
schedule, but checked) panics too, with `"cron schedule \"<name>\":
interval <duration> exceeds u64 nanos (~584 years) — pick a smaller
interval"` — but unlike the duplicate-name panic, not synchronously at the
`.schedule(...)` call: `App::schedule` stores the `Duration` unconverted,
and the conversion only happens at kernel startup. For a `serve()`-based
app that startup runs on the spawned kernel thread, so `serve` has already
returned `Ok` when the panic takes the kernel down.

A sweep that acts in every tenant, as the introduction describes: the schedule enqueues a
`global, cross_tenant` job, and that job fans a `scoped_by` job out into each tenant it
names.

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, App, AppConfig};
use charpente::kernel::JobError;
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{CrossTenant, Id, Schema, ScopedTx, Tenant, Tx, job, jobs, table};
use std::time::Duration;

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, _who: &Principal, _scope: Id<Org>) -> Result<(), ApiError> {
        // Never asked by the sweep: a job has no principal.
        Err(ApiError::Unauthorized)
    }
}

#[table(scoped_by = Org)]
struct Window {
    id: Id<Window>,
    applied: bool,
}

/// Acts inside one org, the one the sweep named when it fanned this out.
// retain_dead: the hourly sweep fans it out again while its window is unapplied
#[job(scoped_by = Org, retain_dead)]
struct ApplyWindow {
    window: u64,
}

impl ApplyWindow {
    fn run(self, tx: &mut ScopedTx<'_, '_, Org>) -> Result<(), JobError> {
        if let Some(mut w) = tx.get(Id::<Window>::from_raw(self.window))? {
            w.applied = true;
            tx.put(&w);
        }
        Ok(())
    }
}

/// Reads every org's windows and fans one `ApplyWindow` into each window's org.
// retain_dead: the next hourly tick sweeps again
#[job(global, retain_dead, cross_tenant)]
struct MaintenanceSweep {}

impl MaintenanceSweep {
    fn run(self, tx: &mut Tx, cap: &CrossTenant) -> Result<(), JobError> {
        let windows = tx.across_tenants::<Org>(cap).scan::<Window>()?;
        for (org, window) in windows {
            if !window.applied {
                tx.enqueue_in(org, ApplyWindow { window: window.id.raw() }, cap);
            }
        }
        Ok(())
    }
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new().table::<Window>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount_jobs(jobs![ApplyWindow, MaintenanceSweep])
    .schedule("maintenance-sweep", Duration::from_secs(3600), || {
        MaintenanceSweep {}
    }))
}
```

### Ticks are transactions

Nothing about a tick is special: `CronRow` (`id`, `#[index] name`,
`interval_nanos`, `next_due: WallTime`) is a platform-registered row like
`Session`, and a due tick opens a transaction that reads that row, advances
`next_due` to the schedule's next grid slot, and calls your `make()` job's `tx.enqueue` —
all committed together. A schedule's phase survives process restarts and
failovers: `next_due` is wall time, judged against the node's `Clock::wall`,
and the row is upserted (not reset) at startup — `App::open` only registers
the table; the upsert itself happens when the kernel starts. `interval_nanos`
is the interval the row's `next_due` was set with: a deploy that changes a
schedule's interval leaves the row as it is, and the next tick writes both.

### Catch-up fires once, never backfills

If the process is down across more than one whole interval — say an
hourly schedule misses five hours of ticks — the next tick still only
enqueues **one** job, and `next_due` jumps to the next grid slot after `now`: a single
step past the present, not five queued catch-up runs for the five missed
hours. Backfill is a deliberate non-goal.

One rule covers on-time, late and caught-up ticks: `next_due` becomes the next
slot on the schedule's grid, `next_due + interval * ((now - next_due) /
interval + 1)`. A tick at 125 s on a 10 s schedule due at 100 s lands on 130 s,
not 135 s, so lateness never drifts the phase.

### Clock errors

The wall time the kernel hands out (each request's `now`, a tick's, a retry's
`due_at`) never runs backwards within a node. When the system clock steps back,
the reading holds at the latest value already used, for as far back as
`CLOCK_TOLERANCE` (60 s, `charpente::core::io::CLOCK_TOLERANCE`, the skew OIDC
already allows). A clock that falls further behind stops the node by name, and a
stopped kernel ends the process:

<!-- pinned -->
```text
clock went backwards: this node's wall clock reads <wall>, <gap> behind <held>, the latest time it already used — more than the 60s charpente tolerates (CLOCK_TOLERANCE). The node stopped rather than extend sessions or delay schedules by that much. Fix the system clock (check NTP) and restart; if the clock is right, the earlier reading came from a clock that ran ahead, and the node runs again after <held minus 60s>.
```

The hold is bounded in time as well as in distance. A clock that has read at or
behind the held value for more than the tolerance of elapsed time (the process's
monotonic clock, counted from when the held value last rose) also stops the
node. That is how a stuck clock shows, since its reading never falls behind the
hold, and it also ends a step back the clock is slow to recover from:

<!-- pinned -->
```text
clock stalled: this node's wall clock has not advanced past <held>, the latest time it already used, for <elapsed> of elapsed time — more than the 60s charpente tolerates (CLOCK_TOLERANCE). The node stopped rather than hold sessions open and schedules still. Fix the system clock (check NTP) and restart.
```

So each hold episode, a step back or a freeze, extends sessions and delays ticks
by at most the tolerance before the node stops by name, and a clock that stops
advancing stops the node at the first read more than 60 s after it first read the value it is stuck at.
Two clock errors pass every check. A
clock that runs slow never reads behind the hold. Steps within the tolerance add
up: a clock that steps back 50 s, catches up to the time it held, and steps back
50 s again runs 100 s behind true time, since neither step exceeds the
tolerance and neither hold lasts longer than it. The node's own time stays
consistent through both, but it drifts against every clock it is compared with:
the identity provider's, which stamps an OIDC token's `exp` and `nbf`, and
another node's, which minted the sessions a follower or a promoted node judges.
Keep NTP on. It is what keeps a clock from wandering; the checks bound what one
bad step or a stopped clock can do.

A restart starts the hold over, so the same check runs whenever a node opens,
whatever its role (a follower judges session expiry on reads with its own clock,
and a primary held write-gated by its witnesses is opening too), and at a
promote. The node recovers the latest wall time its data directory recorded from
times it already stores: the newest API key's `created_at`, and each schedule's
`next_due - interval_nanos`, which is the time of its last tick or, before any,
of the open that created it. It refuses while its clock is more than the
tolerance behind that time, and otherwise starts its hold there:

<!-- pinned -->
```text
refusing to <verb>: this node's wall clock reads <wall>, <gap> behind <floor>, the latest time this data directory recorded — more than the 60s charpente tolerates (CLOCK_TOLERANCE). Fix the system clock (check NTP); if the clock is right, the recorded time came from a clock that ran ahead, and the node will <then> after <floor minus 60s>.
```

`<verb>` is `open` or `promote`, and `<then>` is what the node does once its
clock reaches the instant the text names. At open the refusal stops the kernel,
and `<then>` is `open`. A refused promote answers `CtrlErr` with the text before
the durable role flip, so the node stays a follower, and `<then>` is `promote`:
promote it again after that instant. A switchover's target cannot refuse the
hand-off (§10: once sent, there is no abort), so the switchover completes and
the target's kernel stops with `promote` as `<verb>` and `open` as `<then>`. Its
role flipped with the hand-off, so the restart that follows opens it as a
primary: until its clock reaches the same instant, that open refuses with `open`
in both places. No flag skips either check.

The recorded time is a lower bound, as recent as the last key minted or a
schedule's last tick or creation (the built-in session sweep ticks daily). A clock behind true time by
less than the time since then, plus the tolerance, opens unnoticed, and that is
also how long a session that expired just before a restart or a failover can
resolve again.

### Virtual time in tests

Because the simulator's clock is virtual, a schedule's real-world interval
costs nothing extra to exercise exhaustively: driving a monthly cron
schedule through ten simulated years (121 ticks) runs in well under a
second of wall-clock time. Nothing about cron's tick behavior depends on
wall-clock speed — §8 shows the machinery (a scripted kernel under virtual
time, in "Driving the whole app in a sim") and `charpente test --sim`, the
runner.

### `tx.now()`: the step's time inside a transaction

A route, a job, and a job a schedule enqueued can read the time of the step they run in:
`tx.now()` returns a `WallTime`, the reading the kernel held at the start of
that step (§7, "Clock errors"), the same value for every transaction the step
serves. The log records no time for it; a seed's replay reproduces the same
reading. `tx.now()` is reachable through a tenant-scoped transaction too, and
on a follower's read route it is the follower's own held reading.

The bound on how late a timed job runs comes from the node's clock check. A
node whose clock is behind by less than the time since the store's newest recorded time (an API key's
creation, or a schedule's last tick) plus `CLOCK_TOLERANCE` opens unnoticed.
For an app with no keys and no schedule of its own, that leaves the daily
session sweep: about 24 h plus 60 s. So a timed obligation built on `tx.now()`
can run late by up to that much, and never early in the node's own frame. A
frequent schedule tightens the bound: the store then holds a recent time, and
a clock behind it by more than the tolerance is refused at open.

`Db::transact` and `Db::begin_group` carry no time, and `tx.now()` in them
panics by name. `App::handle` carries no transaction time either, so a route's
`tx.now()` there panics by name, and `App::handle_at(request, now)` carries
one. A test gives a transaction one with `Db::transact_at(now, f)`,
`Group::set_now(now)` on a group from `Db::begin_group`, or
`App::transact_for_tests_at(now, f)`; `App::begin_group` takes the time as its
argument.

### Time-relative state: `tx.now()` and timed jobs

A transaction receives only `&mut Tx`; no `Clock` reaches inside it, because a
wall-clock read there is the ambient nondeterminism the platform exists to
remove. "Overdue" and every other time-relative rule is expressed with the two
things the platform does give you: `tx.now()` for a comparison, and a timed
enqueue (§6, "Due at a time") for an obligation that has to happen later.

**A hold that expires seven days after it is placed.** Enqueue the expiry
when the hold is placed, and let the job do the work when it is due:

```rust
use charpente::core::table::Id;
use charpente::http::ApiError;
use charpente::kernel::JobError;
use charpente::{Tx, View, job, route, table};
use std::time::Duration;

#[table(global)]
struct Hold {
    id: Id<Hold>,
    released: bool,
}

// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct Expire {
    hold: u64,
}

impl Expire {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let id = Id::<Hold>::from_raw(self.hold);
        if let Some(mut hold) = tx.get(id)? {
            hold.released = true;
            tx.put(&hold);
        }
        Ok(())
    }
}

#[route(POST "/holds/:id", public)]
fn place_hold(tx: &mut Tx, id: Id<Hold>) -> Result<(), ApiError> {
    tx.put(&Hold { id, released: false });
    tx.enqueue_after(Duration::from_secs(7 * 24 * 3600), Expire { hold: id.raw() });
    Ok(())
}
```

The hold and its expiry commit in one transaction, so there is never a hold
without its expiry or an expiry without its hold. The job runs once the
dispatcher reaches seven days after the step that placed the hold, and a
kernel that was down at that moment runs it once on restart.

**Cancelling is declining.** There is no cancel API for a timed job, and none
is needed. A booking's reminder is an outbound job (§6), and its `call` reads
committed state when the job is due: it returns `Ok(None)` when the booking was
cancelled in the meantime, and a job whose `call` declines is Done, so nothing
retries it and nothing is sent:

```rust
use charpente::core::table::Id;
use charpente::kernel::JobError;
use charpente::outbound::{Call, IdempotencyKey, Reply};
use charpente::{Tx, View, job, table};

#[table(global)]
struct Booking {
    id: Id<Booking>,
    cancelled: bool,
}

// retain_dead: a reminder lost to an outage owes the booking nothing, and the row records it
#[job(global, retain_dead, outbound = "mail.example")]
struct Remind {
    booking: u64,
}

impl Remind {
    fn call(&self, tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        let Some(booking) = tx.get(Id::<Booking>::from_raw(self.booking))? else {
            return Ok(None);
        };
        if booking.cancelled {
            return Ok(None);
        }
        Ok(Some(
            Call::post("/remind").header("idempotency-key", key.as_str()),
        ))
    }

    fn settle(self, _tx: &mut Tx, _reply: Reply) -> Result<(), JobError> {
        Ok(())
    }
}
```

A pure job declines the same way by doing nothing: `Expire` above leaves a
hold alone that was already released. §6 covers `call` returning `Ok(None)`.

**Lateness.** A timed job runs at its due time or later, never early in the
node's own frame. How late is the bound `tx.now()` states above: a node whose
clock was behind at open can hold a job back by up to the time since the
store's newest recorded time plus `CLOCK_TOLERANCE`, and a job due while the
node was down runs once at recovery rather than once per missed moment.

**Recurring work.** `App::schedule`'s `make` closure takes no tick time. The
job it builds reads `tx.now()` when it runs, like any other job, so a nightly
sweep that needs "everything older than 30 days" computes the cutoff from
`tx.now()` and queries for it. An obligation tied to one row is a timed
enqueue, not a sweep. Cron's catch-up rule (above) still applies: a
tick after downtime runs the job once, never once per missed interval.

An app that needs a real-world timestamp on a row (an audit log callers expect
in UTC, say) stores `tx.now().as_nanos()` in it; a seed's replay reproduces the
same reading.

### Putting it together

Routes, sessions, jobs, and a cron schedule all mount onto the same `App`;
one call to `charpente::serve::serve` starts all of it:

```rust
use charpente::core::table::Id;
use charpente::http::{ApiError, App, AppConfig, Ctx};
use charpente::kernel::JobError;
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::{Schema, Tx, View, Wire, job, jobs, route, routes, table};
use serde::Deserialize;
use std::time::Duration;

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
}

#[table(global)]
struct DigestState {
    id: Id<DigestState>,
    sent: u64,
}

#[derive(Wire, Deserialize)]
struct NoteBody {
    text: String,
}

// retain_dead: a missed digest is not owed; the next tick enqueues the next one
#[job(global, retain_dead)]
struct SendDigest {}

impl SendDigest {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let sent = tx.get(Id::<DigestState>::from_raw(0))?.map_or(0, |s| s.sent);
        tx.put(&DigestState {
            id: Id::from_raw(0),
            sent: sent + 1,
        });
        Ok(())
    }
}

#[route(POST "/notes/:id", public)]
fn create_note(tx: &mut Tx, id: Id<Note>, body: NoteBody, ctx: &Ctx) -> Result<Id<Note>, ApiError> {
    let _ = ctx;
    tx.put(&Note {
        id,
        text: body.text,
    });
    Ok(id)
}

#[route(GET "/notes/:id", public)]
fn get_note(tx: &mut Tx, id: Id<Note>) -> Result<String, ApiError> {
    Ok(tx.get(id)?.ok_or(ApiError::NotFound)?.text)
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn main() -> std::io::Result<()> {
    let app = App::open(
        Box::new(ProdDisk::new("./data")?),
        Schema::new().table::<Note>().table::<DigestState>(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount(routes![create_note, get_note])
    .mount_jobs(jobs![SendDigest])
    .schedule("monthly-digest", Duration::from_secs(30 * 24 * 3600), || {
        SendDigest {}
    });

    std::process::exit(charpente::serve::serve("0.0.0.0:8080", app)?.wait());
}
```

A pure background worker — jobs and cron, no routes of its own — mounts
zero routes and still calls `serve`: v0's only entry point binds an HTTP
listener alongside the job/cron loop (unrouted requests just 404). There
is no separate headless-worker entry point yet.

## 8. Sim testing

Everything in §1–§7 routes ambient IO through `Disk`, `Entropy`, and
`Clock` instead of touching the OS directly — that is the whole reason
`charpente-sim` can exist. `charpente_sim::Sim` implements all three traits
against one seed: a `u64` that determines virtual time, every entropy draw,
and a fault matrix (write errors, sync errors, crashes between any two disk
operations, torn writes). The whole app is what the simulator drives:
requests, jobs and cron through the same kernel loop (§5–§7) production
runs — see "Driving the whole app in a
sim" below. Your handlers run completely unmodified; nothing about your app
becomes "testable" specially, because it was already built on the traits.
The product's core promise: the same seed always produces the same
run, so a failure a workload returns is not just a bug report — it is
a one-command reproduction, forever.

### `tests/sim.rs`

§1 already set up the pieces: `charpente-sim` as a `dev-dependency`, and a
`[[test]] name = "sim", harness = false` target. `harness = false` matters
here — it tells Cargo not to link the default libtest harness into that
binary, so `charpente_sim::sim_tests! { ... }` can supply its own `main`
instead, one that knows how to run many seeded runs and report on
them, rather than running a fixed list of `#[test]` functions once each.
A package has one `sim_tests!`, in `tests/sim.rs`, and a process runs one
batch: a check that starts another ends the process with exit 2. Work on the
`Sim` you are given, too. A run whose check put another in its place fails,
since what it drew and excused went with the first.

A workload is a plain function, `fn(&mut Sim) -> Result<(), String>`: `Ok(())`
means the run passed; `Err(message)` means it didn't, and so does a
panic (both turn into the same kind of failure record). There is a third
ending — see "Giving up" below: a run the injected faults stopped before
your property could be adjudicated at all. Say so with `sim.give_up(reason, detail)`;
it is neither a pass nor a failure, and the report counts it separately.
`sim_tests!` lists
the workloads to run by name, each optionally followed by `require [...]` —
sometimes-coverage keys (`Sim::cover(&self, what: &'static str)`, so a key is a
literal or a `const`, not a `format!`ed `String`; plus the sim's own auto-covered
`fault:*`/`crash:*`/`restart` keys) that must be hit at least once across
that test's runs in a batch run, or the batch fails even if every
run individually passed. Every run counts toward it, passed, skipped and
failed alike: a run that reached the state and then failed tested it. A
`require`d key that never fires is telling
you something real: either the workload never drives the system into that
state, or the run count is too low to make it likely.

```rust
use charpente::{Db, DbConfig, Id, Schema, TxError, View, table};
use charpente_sim::Sim;
use charpente_sim::checks::{Losses, boot_through_fallout, is_fault_fallout, replays_identically};

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

// This is the shape of `tests/sim.rs`'s top level — the macro generates the
// binary's `fn main`, wiring these two workloads (and their `require` keys,
// if any) into the harness's arg parsing and reporting.
charpente_sim::sim_tests! {
    counter_roundtrip require ["restart"],
    counter_replays,
}

/// `sim_tests!` workloads return `Result<(), String>` — this one delegates
/// to a helper that returns the interesting value instead, so the
/// determinism checker below can reuse the exact same logic.
fn counter_roundtrip(sim: &mut Sim) -> Result<(), String> {
    counter_roundtrip_result(sim).map(|_| ())
}

/// `replays_identically` is the determinism oracle: it runs `workload` twice
/// on two fresh `Sim`s seeded identically and demands both the return value
/// and the durable end-state match byte-for-byte. The helper's give-ups land
/// on those two worlds, which the harness never reads, so this check always
/// reaches a verdict.
fn counter_replays(sim: &mut Sim) -> Result<(), String> {
    replays_identically(sim.seed(), counter_roundtrip_result)
}

/// Puts a row, restarts the simulated disk (crashes and reopens), and reads
/// it back. Returns `None` — not a failure — when there is nothing to
/// assert: an injected fault kept the write from its ack, or either
/// `Db::open` never booted through fault fallout (the harness's own fault
/// paths, not this workload's contract, are under test elsewhere). Each of
/// those gives the run up, since a pass needs a verdict ("Giving up" below).
/// One more `None` is a verdict: the row is absent where recovery cut its
/// commit, the one absence the platform excuses (`Losses`, under "Giving
/// up"), and the excuse is on the run's record. Only a `TxError::Io` can be
/// fallout: the closure's own `App` error, or a
/// follower's refusal, is this workload's bug. `is_fault_fallout` recognizes the
/// sim's own injected-fault wording, the WAL/engine poison wording, and
/// redb's "close and re-open the database" latch; `boot_through_fallout`
/// boots again on those, and excuses a refusal for durable corruption only
/// where the harness injected some. Anything else is treated as a real bug
/// and fails the run.
fn counter_roundtrip_result(sim: &mut Sim) -> Result<Option<u64>, String> {
    let schema = || Schema::new().table::<Counter>();
    let open = || Db::open(Box::new(sim.disk()), DbConfig::default(), schema());
    let Some(mut db) = boot_through_fallout(sim, 8, is_fault_fallout, open)
        .map_err(|e| e.to_string())?
    else {
        sim.give_up("Db::open before the crash never booted in 8 boots", "");
        return Ok(None);
    };
    let mut losses = Losses::new(sim);
    let ack = match db.transact(|tx| {
        tx.put(&Counter {
            id: Id::from_raw(1),
            hits: 1,
        });
        Ok::<_, std::io::Error>(())
    }) {
        // The ack names the record the write committed: its number is
        // `last_applied` right after a transaction that wrote one record.
        Ok(()) => {
            let seq = db.last_applied().expect("a committed write has a record");
            Some(losses.acked(&db, seq, "put Counter 1"))
        }
        Err(TxError::Io(e)) if is_fault_fallout(&e.to_string()) => None,
        Err(e) => return Err(format!("{e:?}")),
    };

    sim.restart(); // power-cycles the simulated disk: unsynced writes tear or vanish
    drop(db); // the old handle is dead after restart — reopen, per its own contract

    let open = || Db::open(Box::new(sim.disk()), DbConfig::default(), schema());
    let Some(db) = boot_through_fallout(sim, 8, is_fault_fallout, open)
        .map_err(|e| e.to_string())?
    else {
        sim.give_up("Db::open after the crash never booted in 8 boots", "");
        return Ok(None);
    };
    // The first open after the power cycle says what recovery cut. `Err` is
    // an acked commit cut where no durable corruption fired: a finding.
    losses.opened(&db)?;
    let Some(ack) = ack else {
        sim.give_up("the write was never acked, so durability has nothing to prove", "");
        return Ok(None);
    };
    let snap = db.snapshot().map_err(|e| e.to_string())?;
    match snap.get::<Counter>(Id::from_raw(1)).map_err(|e| e.to_string())? {
        Some(row) => Ok(Some(row.hits)),
        // Recovery cut this write's commit, where durable corruption fired:
        // the absence is excused and the run passes.
        None if losses.excuse_absence(ack, "Counter 1") => Ok(None),
        None => Err("acked Counter row lost across a crash".to_string()),
    }
}
```

### Examples to copy

Four compiled examples ship in the `charpente` crate. `examples/api.rs` is
the API page this guide opens with, read and never run: its `main` is empty.
The other three are each a small batch that prints the report "Reading a
batch" describes and exits with its code. Each is a whole `tests/sim.rs`:
`sim_tests!` supplies `main`, and the file declares its own tables, routes
and jobs.

- **In your app**, copy one of the three to `tests/sim.rs` and run
  `charpente test --sim`. It needs only the manifest `charpente new` writes.
- **In a charpente checkout**, run `cargo run -p charpente --example <name>`.
  Cargo refuses `-p charpente` anywhere else. The batch's last line names
  `charpente test --sim --master-seed 0x…`; for an example, pass the same flags
  after `--` instead: `cargo run -p charpente --example <name> -- --master-seed
  0x…` reruns that batch byte for byte.

| Example | File, in the `charpente` crate | It shows |
|---|---|---|
| `drawn_inputs` | `examples/drawn_inputs.rs` | bids drawn with `sim.input()` (`between`, `pick`, `shuffle`, `text`), a check that holds for any of them and merges the tail's re-sent answers into its judgement, a claim the faulted phase answered excused only by the cut commit it rests on (a bid that wrote nothing rests on an earlier bid's; one the tail answered ran after the cut and is never excused), and a `require` on a key the check marks when it judged something |
| `modelled_remote` | `examples/modelled_remote.rs` | an outbound job against a `Remote` with its own `Rng`, a calm switch flipped between the faulted phase and the tail, a workload that places one order twice under two keys, and a route that answers an order already stored as placed |
| `restart_under_faults` | `examples/restart_under_faults.rs` | the recovery drive's four steps over a power cycle, a claim about the faulted phase's acks only, an acked entry's absence excused per request (`excuse_absence`), and a `require ["restart"]` |

All three drive the app with `charpente_sim::drive` ("A fault-free tail for an
end-of-run check" below). In all three a skipped run gives a constant `reason`
and puts the run's own text in the `detail`. The files are in the registry copy of the crate, under
`crates/charpente/examples/` in a checkout, and this guide is the
`charpente::guide` page on docs.rs.

### Drawing inputs

`sim.input()` is for the inputs a property must hold for: a name, an amount, an
order of operations. Each draw comes from a stream of its own, so drawing moves
no fault, and the harness records each draw's choice in a sequence it can replay
and shrink. The choice is the one the draw used: the stream's raw value reduced
into the draw's range, which is the smallest raw value that draws the same
value. So a choice and its value are one to one, and two equal values drawn
with the same bounds are equal choices.

```text
let i = sim.input();
let qty = i.between("qty", 1, 500);        // inclusive; shrinks toward 1
let kind = i.pick("kind", &["a", "b"]);    // shrinks toward the first item
i.shuffle("order", &mut ops);              // shrinks toward the given order
let note = i.text("note", &["x", "y"], 1, 4);
```

It is the workload's own script only: a modelled remote keeps its own `Rng`. A
drawn input tests how the app handles what its model stand-in returns, never
the real model's behaviour. `between` panics when `lo > hi`, and `pick` on an
empty slice. `text` panics when `min_words > max_words`, and on an empty
`words` when `max_words` is above 0; with a `max_words` of 0 it draws `""`.
Each message names the call and the draw, and says which argument to change.

When a check fails, its first failure is shrunk to smaller draws that still
fail it, and the failure block lists them by name on its `inputs:` line
("Shrinking a failure" below).

A loop's length decides how well it shrinks. When the length is a drawn count
(`let n = i.between("notes", 1, 4);` and then `n` items, the shape of the
scaffold's `tests/sim.rs` and `drawn_inputs.rs`), deleting one item leaves the
count stale: the loop reads the next item's draws in its place, the draws after
the loop shift, and the run usually passes, while lowering the count alone
drops the last item instead. So the shrink can keep items a smaller count would
drop. The failure still replays and is still the failure it was, but the shrunk
run may not be minimal. When the items after the first matter to a failure (a
later item, or a draw after the loop, depends on them), draw a "one more?"
choice before each item instead, so that deleting an item deletes exactly its
draws:

```text
let mut qtys = Vec::new();
while qtys.len() < 6 && *i.pick("more", &[false, true]) {  // shrinks toward stopping
    qtys.push(i.between("qty", 1, 500));
}
```

A batch counts, on each check's line, how many distinct inputs its tested runs
drew: two runs that drew the same values, under the same names and in the same
order, count once.
It is a count, never a threshold. A check whose workload draws nothing is named
above the check lines, because every one of its runs tested the same scripted
case, whatever the faults did ("Reading a batch" below).

### Giving up: a skipped run

Sooner or later a workload hits a run where the faults are severe enough
that it cannot test its claim at all: the database never opened, the write was
never acknowledged, or every recovery attempt was exhausted. That is not a pass —
nothing was proven — and it is not a failure either; the harness did exactly
what it was told.

Say so:

```rust
use charpente::{Db, DbConfig, Id, Schema, TxError, View, table};
use charpente_sim::Sim;
use charpente_sim::checks::{Losses, boot_through_fallout, is_fault_fallout};

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

fn counter_survives(sim: &mut Sim) -> Result<(), String> {
    let schema = || Schema::new().table::<Counter>();
    // A boot that meets an injected fault restarts and boots again, as a
    // supervised process would: `Db::open`'s contract for an IO failure.
    let open = || Db::open(Box::new(sim.disk()), DbConfig::default(), schema());
    let Some(mut db) = boot_through_fallout(sim, 8, is_fault_fallout, open)
        .map_err(|e| e.to_string())?
    else {
        // Nothing to adjudicate: the disk never let the claim become testable.
        sim.give_up("Db::open never booted in 8 boots", "");
        return Ok(());
    };
    let mut losses = Losses::new(sim);
    let put = db.transact(|tx| {
        tx.put(&Counter {
            id: Id::from_raw(1),
            hits: 1,
        });
        Ok::<_, std::io::Error>(())
    });
    let ack = match put {
        // The ack names the record the write committed: a transaction that
        // wrote one record leaves its sequence number in `last_applied`.
        Ok(()) => {
            let seq = db.last_applied().expect("a committed write has a record");
            losses.acked(&db, seq, "put Counter 1")
        }
        // An injected fault kept the write from its ack: no claim to check.
        // Any other error is the platform's, and fails, as the opens do.
        Err(TxError::Io(e)) if is_fault_fallout(&e.to_string()) => {
            sim.give_up("the write was never acknowledged, so there is no claim to check", e);
            return Ok(());
        }
        Err(e) => return Err(format!("{e:?}")),
    };

    sim.restart(); // a crash: unsynced writes tear or vanish
    drop(db); // the old handle is dead after restart
    let open = || Db::open(Box::new(sim.disk()), DbConfig::default(), schema());
    let Some(db) = boot_through_fallout(sim, 8, is_fault_fallout, open)
        .map_err(|e| e.to_string())?
    else {
        sim.give_up("the reopen never booted in 8 boots", "");
        return Ok(());
    };
    // Before anything is acked through this Db, judge what this open's
    // recovery cut. `Err` is an acked commit cut where no durable corruption
    // fired: a finding.
    losses.opened(&db)?;
    match db.snapshot().and_then(|snap| snap.get::<Counter>(Id::from_raw(1))) {
        Ok(Some(_)) => Ok(()),
        // The one absence the platform excuses: recovery cut this write's
        // commit, in a run where durable corruption fired. The run passes,
        // and `sim.excused()` lists the excuse.
        Ok(None) if losses.excuse_absence(ack, "Counter 1") => Ok(()),
        Ok(None) => Err("acked Counter row lost across a crash".to_string()),
        Err(e) if is_fault_fallout(&e.to_string()) => {
            sim.give_up("the read-back hit fault fallout", e);
            Ok(())
        }
        Err(e) => Err(e.to_string()),
    }
}
```

A row that durable corruption cut is not a give-up: the check reached its
verdict. Recovery cuts an acked commit only where corruption fired, and the
platform knows which commits it cut, so the check asks `losses.excuse_absence`
about that one write (`Losses`, under "The checkers" below). A yes passes the
run with the excuse on its record (`sim.excused()`). A row that is present
with the wrong value has no cut commit to cite, so nothing excuses it.

- `sim.give_up(reason, detail)` records the give-up **on the run**, not in
  the value you return. That is deliberate: a `Result` can be mapped back to
  `Ok(())` by a wrapper before the runner ever sees it, and for a long time
  that is exactly what happened — a property could report green having
  concluded nothing over most of its runs.
- **The reason is fixed text; the detail is this run's own.** `reason` is a
  `&'static str` that names the *kind* of give-up and embeds nothing that
  varies between runs: no error text, count or seq. A batch groups each
  check's skipped runs by reason and counts each group, so a reason with a seq
  in it makes every run its own group and the counts say nothing. What varies
  goes in `detail` (anything `Display`, such as the fallout error `e`): that one
  run's own text, which a batch does not print and `--seed` prints under the
  skipped check as `detail:`. A batch gives each reason the seed of its first
  run, `(first: --seed 0x…)`, so `charpente test --sim --filter <check> --seed
  0x…` replays that run and prints its detail, then a `fired:` line: what
  fired in that run, rendered as a failure block's `fired:` line is (less its
  own `run:skipped`), the line to reason from about why it gave up. A
  constant such as a retry count is fixed text, so it belongs in the reason
  (`"Db::open never booted in 8 boots"`), not the detail. A give-up with
  nothing to add passes `""`, and an empty detail is none.
  `sim.gave_up()` reads the reason and `sim.gave_up_detail()` the detail;
  `Outcome::GaveUp` carries both.
- First call wins, reason and detail together; later ones are consequences of
  the first.
- **Give up and stop.** The record is sticky and nothing enforces terminality,
  so if you give up inside a retry arm and the loop then goes on to adjudicate,
  the run is still reported as skipped and that verdict is thrown away.
  `give_up` and the `return`/`break` belong on the same arm. This bites hardest
  in a multi-round checker on your own `sim` (`acked_implies_durable`).
- A workload that gives up and then returns `Err` is still a **failure**.
  Failures outrank give-ups.
- It also marks the coverage key `run:skipped` — once per run, not
  once per call — so a give-up *rate* is counted like any other sometimes-key,
  and it cross-checks the reported count exactly. A run that gives up and
  then returns `Err` is counted as failed, so `charpente test --sim` counts
  every key it reached, toward `require` and in the JSON's `coverage`, except
  its `run:skipped`. `ceiling:
  [("run:skipped", N)]` on `run_universes_swarm!`/`run_universes_swarm_with!`
  caps it: the batch fails when more than N runs gave up, naming the key,
  the count and the cap. Twenty of the platform's own swarm properties carry
  one:
  - kernel's exactly-once and job-tenancy properties;
  - the flagship properties of tenant, transactions, http, group_commit and
    typed_tables, and archive's two convergence properties;
  - realtime's flagship, scoped settled-client and tenant-feed properties,
    migrations' two, and the WAL suite's fault-matrix, bit-flip, misdirected-write, read-error,
    dir-entry and gc properties.

  The rest carry none yet, so a drift in their give-up rates is visible only in
  the split: realtime's mixed-shapes and follower properties, replication's,
  auth's, kernel's job-shape property, transactions' crashed-reseed property,
  and engine's. A give-up is
  reported and never failed, so without a cap a property can drift toward
  adjudicating nothing with every batch green; a floor on the key would bound
  give-ups from below, which guards nothing. An app's `sim_tests!` takes no
  `ceiling:`. Its property `require`s instead the key its verdict marks, past
  every give-up arm. That fails a batch in which no run reached a verdict,
  but not one whose rate merely drifted.
- A cap bounds what a property fails to conclude, not how much it checks, so
  pair it with a `floor: [("key", N)]` on the key that counts its checks
  (written before `ceiling:`, on either macro). A change that skips a round's
  work without giving up meets every cap. At a pinned base the floor is the
  exact count; at an ambient one it is a margin, the mean over ten or more
  fresh batches less four standard deviations (§8).
- If your workload already funnels give-ups through a wrapper (the
  `Err("universe-inconclusive: …")` idiom the platform's own suites use), put
  the `sim.give_up(INCONCLUSIVE, e)` call there, beside the `sim.cover(...)` mark. Keep
  both: the coverage keys are a floorable distribution over *causes*, and the
  outcome is the scalar the runner reports. Neither replaces the other.

Every batch states, check by check, how many runs tested the check and, when any
were skipped, how many and why. A check with nothing skipped shows no skipped
count and is left out of the reasons block, and a batch that skipped nothing
prints no reasons block at all. A check with a failed run gives its skipped runs
one line instead of their reasons, since its failure block is the thing to read:
`<check> — <n> runs; it failed, so only --format json lists their reasons`. This
is a pinned batch of `crates/sim-fixture`,
`charpente test --sim --runs 64 --master-seed 0x5eed --filter counter_roundtrip`:

<!-- pinned -->
```text
skipped runs hit an injected fault before reaching the check, so they prove nothing either way:
  counter_roundtrip
    10  Db::open after the crash never booted in 8 boots (first: --seed 0x553274161bbf8475)
     2  the write was never acked, so durability has nothing to prove (first: --seed 0x70d29b6c7d22528d)

these checks draw no inputs, so every run tested the same case — draw them with sim.input() (GUIDE §8):
  counter_roundtrip

check counter_roundtrip ... ok  (52 tested, 12 skipped)

sim result: ok. 1 passed; 0 failed. Runs tested: 52 of 64.
rerun exactly this batch: charpente test --sim --master-seed 0x5eed --runs 64 --filter counter_roundtrip
```

A check in which every run was skipped is `untested`, never `ok`, because a
property that adjudicated nothing is vacuous no matter how green it looks, and
an untested check fails the batch. The batch exits 1, the same as for a failed
run, including when `--filter` narrowed it to that one check. Its result line
says `FAILED`, or `nothing tested` when no check was tested at all. A line
after the skipped runs' reasons names the fixes: raise `--runs`, change the
setup until runs reach the check, or delete the check. A run count small enough
for every run of a check to be skipped, `--runs 1` while iterating for one,
fails the same way. A `--seed` replay of a skipped run is not a batch: it
prints the run's reason and detail, and exits 0. This is the harness's own
fixture pair, a check that passes and one that always gives up, over six runs:

```text
skipped runs hit an injected fault before reaching the check, so they prove nothing either way:
  always_gives_up — never tested: every run was skipped
    6  the fixture always gives up (first: --seed 0x3071c63893f2dcbd)
a check that tested nothing proves nothing, so the batch fails: the reasons above say where its runs stopped. Raise --runs, change the setup until runs reach the check (charpente_sim::drive runs the faulted phase, the recovery and the re-sends), or delete the check.

these checks draw no inputs, so every run tested the same case — draw them with sim.input() (GUIDE §8):
  always_passes

check always_passes ..... ok  (6 tested)
check always_gives_up ... untested  (0 tested, 6 skipped)

sim result: FAILED. 1 passed; 0 failed; 1 untested. Runs tested per check, in the order above: 6, 0 of 6.
rerun exactly this batch: charpente test --sim --master-seed 0x1234 --runs 6
```

"Reading a batch" below describes each line.

**Where the split is visible, and where it is not.** `charpente test --sim`
always prints it: the sim binary is `harness = false`, so nothing captures its
output. The platform's own internal suites print a line of their own —

```text
charpente-sim [replication]: 38 of 128 universes reached a verdict, 90 gave up
```

— but that one goes to stderr from inside a libtest `#[test]`, so **a passing
`cargo test` swallows it.** Add `-- --nocapture` to see it (a failing test
shows it either way). So do not expect a CI run to surface give-ups; go
looking for them. The one exception is a test in which every universe gave up,
which fails, as an untested check fails a batch:

```text
charpente-sim [wal]: every universe gave up, so this test adjudicated nothing over 64 universes and fails. Raise its universe count, or change the workload until universes reach a verdict.
```

A `CHARPENTE_SEED` replay of one universe that gave up still passes, as a
`--seed` replay of a skipped run exits 0.

Read that example line the right way round: **38** of those 128 runs
adjudicated the property and **90** did not. It is a real measurement from
`wal_corruption_on_the_primary_no_longer_loses_acked_records_with_a_follower`,
and it means 70% of that property's runs prove nothing — which was
invisible before the split was printed, and is the entire reason it is.

### A fault-free tail for an end-of-run check

A recovery under faults is four steps, and `charpente_sim::drive` runs them.
The app supplies how it builds itself on the run's sim and what to send;
"Driving the whole app in a sim" below has a compiled workload built on it.

```text
let drive = Drive::new(sim, build_app); // build_app: Fn(&Sim) -> io::Result<App>
let phase = drive.faulted_phase(&requests, Duration::from_secs(2))?; // steps 1 and 2
calm.store(true, Ordering::Relaxed); // a remote model's own switch stays yours
let Some(recovered) = drive.recover(&phase, Duration::from_secs(60))? else {
    return Ok(()); // given up by name
}; // steps 3 and 4
let snap = recovered.kernel.app().db().snapshot().map_err(|e| e.to_string())?;
```

1. **Boot through fallout.** `faulted_phase` boots the app with
   `boot_through_fallout` (below), up to eight boots, restarting between
   them as a supervisor would. A first boot that never gets past fault
   fallout is no give-up: the phase is empty, and `recover` sends
   everything. In every step, fault fallout means `is_fault_fallout(t) ||
   clock_fallout(sim, t)`.
2. **A faulted phase.** The requests, each an offset from the instant the app
   booted and in arrival order, run through one kernel under the run's faults
   until nothing is left inside the horizon. An offset past the horizon
   panics before anything runs, since the phase would never send that
   request, naming the last offset, the horizon and the fix: raise the
   horizon past the last request, or space the requests closer. An offset
   equal to the horizon is sent. The kernel gets the sim's
   outbound handle exactly when the app declares hosts. Fault fallout ends
   the phase: it is the crash under test, never a give-up and never a skip,
   and the answers already recorded stand. `phase.answers[i]` is request
   `i`'s `(status, body)`, or `None` when it went unanswered;
   `phase.status(i)` is its status. Before the boot, `faulted_phase` gives
   each write (any method but GET) that carries no `Idempotency-Key` one of
   its own, 16 bytes in hex from a stream keyed to the run's seed, so no
   fault, input or entropy draw moves. `phase.requests` holds the stamped
   copies.
3. **A tail free of per-call faults; a drawn provider outage runs to its
   end.** `recover` power-cycles (`sim.restart()`), quiesces the disk and
   clock faults, and the outbound faults when the app declares hosts. A drawn
   `outbound_outage` is not a roll. It opens at its drawn call, which can be
   one the tail makes, and refuses its host until its own end. `recover`
   waits out a clock refusal, boots, and runs the kernel to `tail` past the
   instant it booted, so due jobs, retries and cron drain, then on until the
   app's outbound work settles (below). A remote model's own switches, such
   as `modelled_remote`'s `calm`, stay in your code: flip them between the two
   calls.
4. **Re-send what went unanswered.** The requests whose answer is `None`,
   or a 5xx whose body is fault fallout, are sent again at the tail's start,
   in their order in the list, each the stamped copy with the
   `Idempotency-Key` the phase sent it under. A re-sent write whose first copy
   committed is answered from the record of its first reply, and the route
   does not run again (§5, "Retry-safe writes"), or with §5's 409 when that
   reply minted a credential or was over 64 KiB. A
   4xx, or a handler's own 5xx, is the app's answer and is not re-sent.
   Fallout is read from the body's text (`is_fault_fallout`), so a handler's
   own 5xx whose message reads as fallout ("injected", say) is re-sent too.
   The re-sent answers come back in `recovered.resent`, apart from the
   phase's, because a request that went unanswered may or may not have
   landed. So a claim about acked requests reads `phase.succeeded(i)`
   (answered 2xx, so a route that declares `status = 201` is acked too), and
   a check that wants the two merged merges them itself, reading the tail's
   answer with `recovered.succeeded(i)` (`examples/drawn_inputs.rs`). A
   re-sent request lands after everything the faulted phase ran, not at its
   offset, so work its offset came before may already have run by then: a
   cancel drawn ahead of a reminder's due time that went unanswered can land
   after the reminder was sent. A check that
   judges when a request took effect treats a re-sent one (a `Some` in
   `recovered.resent`) as landing after the phase, since `Recovered` gives no
   instant for the tail's start.

**The tail settles outbound work.** After the run to `tail`, `recover` reads
the store and the wall time the kernel judges due times by: the greater of the
clock's reading and the kernel's held wall, which the kernel's open seeds from
the store's recorded time, so it can sit up to the 60 s clock tolerance above
the clock. It stops when every Pending outbound row is not yet due: no attempt
made, and a due time after that wall time, as a delayed job (§6) is. A re-issue
(§6, "Re-issuing a dead job") is the dead job's effect still owed, while a
delayed job is new work, so the tail waits for a re-issue however late it is
due, and a check that the effect happened holds whether the hook re-issues at
once or an hour on. Any other Pending outbound row extends the tail: the kernel
runs again, as far as the most, over those rows, of the row's wait (to its due
time; none once it is due) or the open outage's remaining length, whichever is
longer, plus its job's declared timeout plus 1 s, and the store is read again.
Idle virtual time costs a wake-up, so a retry's wait costs at most one
extension and so does an open outage, however long. One that opens during an
extension costs a second, since the first was sized without it. Through a 4 h
outage a `retry(max = 12)` job takes two extensions, not 17 hours of work, and
no app sizes `tail` to its retry policy. An `on_dead` hook that enqueues a
fresh job on every Dead, or re-issues at once, makes a chain that ends when the
outage ends: through a 4 h outage two such chains on the default policy take
one extension, and one on `crates/outbound-fixture`'s `ChargeOrder` policy
(eight attempts in 63.5 s) takes two. A hook that re-issues an hour on takes
one extension more, to the first link due after the outage ends. The extensions
stop at `charpente_sim::drive::TAIL_SETTLE_CAP`, 256, with work still Pending,
and the run fails by name (below). No extension runs past the year 2262: a
retry whose doubling backoff grew past it stays Pending, and once one extension
has run to that limit the run fails at once, by its own text naming the job's
due time (below), rather than at the end of the u64 nanosecond range, where the
kernel stops on its daily sweep's overflow. An app with no host has no outbound
row, so it is never extended. `recovered.extensions` counts the extensions, and
`recovered.wall` is the wall time the tail stopped at.

**The platform's rules, checked after the tail.** Once the tail settles,
`recover` reads one snapshot of the tail's store and runs three of "The
checkers" (below) on it, in this order: `keys_are_per_effect`,
`dead_hooks_succeeded` and `durable_jobs_or_give_up`, which runs
`calls_have_durable_jobs`. The first that fails is `recover`'s `Err`, in the
check's own words, which name the rule, so a `Drive` workload calls none of
them and cannot skip one. One failure is not the app's to fix: a call that
reached a remote with no durable job behind it, in a run where durable
corruption fired, since a bit flip can cut an enqueue whose call was already
made. A failure outranks a give-up, so `recover` runs `dead_hooks_succeeded`
first and fails the run if a hook failed. Otherwise `durable_jobs_or_give_up`
gives the run up, with the check's text as the give-up's detail, and `recover`
returns `Ok(None)`, under this reason:

<!-- pinned -->
```text
injected corruption cut an enqueue after its call reached the remote
```

**An acked request's absence.** A bit flip or a misdirected write can cut a
commit the faulted phase acked, so a check that finds an acked request's
effect missing (a row, a job, an event) asks about that one request:
`recovered.excuse_absence(i, missing) -> bool`, where `missing` is your words
for what is missing. `faulted_phase` acks each request it answered with a
success (2xx) whose own record committed, under `"<METHOD> <path>"`, and
`recover` judges those acks at the first open after its power cycle
(`Losses`, "The checkers" below). The answer is `true` exactly when recovery
cut the record request `i`'s phase answer stands for, in a run where durable
corruption fired. That record is the request's own, or, for a success
replayed from its intent record, its first copy's in the phase: the earliest
earlier request identical to it in method, path, query, headers and body
that committed. A copy that differs in any header, a credential included,
is never its first copy, even when the server answered from the same record
(two keys of one subject, a trace id, a timestamped signature): the drive
cannot see that two headers name one intent record, so such a replay maps to
no first copy and its absence is never excused, a false red and never a false
excuse. It is `false` for a
request the phase left unanswered or answered with a fallout 5xx or the app's
own refusal, for one that committed nothing (a GET, a write that wrote
nothing), and for one whose record survived. A `false` records nothing, and
the absence is the check's to fail:

```text
let snap = recovered.kernel.app().db().snapshot().map_err(|e| e.to_string())?;
for i in (0..requests.len()).filter(|&i| phase.succeeded(i)) {
    match snap.get(note_id(i)).map_err(|e| e.to_string())? {
        Some(note) if note.body == body(i) => {}
        Some(note) => return Err(format!("note {i} holds {:?}", note.body)), // never excused
        None if recovered.excuse_absence(i, format!("note {i}")) => {}
        None => return Err(format!("acked note {i} is missing")),
    }
}
```

- **The gate.** Only durable corruption may cut an acked commit. A cut where
  neither `bit_flip` nor `misdirected_write` fired is the workload's mistake
  or the platform's, so `recover` fails the run with `Losses::opened`'s text
  ("The checkers", below), at the open that saw it. It is never fault fallout,
  never a give-up and never a failed boot.
- **An absence, never a wrong value.** A yes excuses the effect being missing
  and never requires it: the tail can re-send an unanswered copy under the
  same intent id, which runs fresh once the cut took the intent record, and
  writes the effect again. A value that is present but wrong has no cut
  commit to cite, so nothing excuses it: judge the value whenever the row is
  there.
- **Every yes is on the run's record.** Each `true` records an `Excused` on
  the run (`sim.excused()`): `ack` is `i`, `label` the request's `"<METHOD>
  <path>"`, `seq` the record's log sequence number and `missing` your words,
  and marks `excuse:absence`. There is no readable set of lost requests: a
  check asks about one request at a time.
- **Coverage.** A success replayed from an intent record whose first copy the
  phase did not commit stands for no record and marks `drive:unmapped-replay`,
  once per such answer. Its absence is never excused.
- **The first open decides.** The tail's own records take the cut numbers,
  so a judgement made later would read a cut request as kept. `recover`
  judges at the first App a boot builds after the power cycle, before the
  kernel commits anything; a later open (after a boot refused for the clock)
  can recover more, when the build commits at open, and is not judged. A
  build that commits and then returns an error never hands the drive that
  open's App, so the first open the drive sees is the next one: seed rows in
  the build only once nothing after them can fail.
- **What it cannot close.** The platform cannot check that the missing effect
  belonged to the request you cite: it knows which commits were cut, not
  which rows each wrote, so every excuse stays on the record for a reader to
  judge. And a re-sent request whose first copy committed in an earlier
  process has no record in this phase to stand for, so its absence is never
  excusable.

**Coverage for a Dead path.** Last, `recover` calls `mark_dead_coverage`
("The checkers"), which marks `dead:<job>` once per Dead row, whatever the
job's stance: `dead:SendReceipt` for a `SendReceipt` job. A run that `recover`
fails or gives up returns before it and marks none. Require it to hold
that the job's Dead path ran, as `crates/outbound-fixture`'s sim does:
`orders_charge_once require ["outbound:checked", "outbound-fixture:re-called",
"dead:SendReceipt"]`. A batch in which no run takes the job to Dead fails on
the key, naming it, so a Dead path that the sim never exercised cannot read
as tested. The tail extends only for outbound work, so a pure `on_dead` job
whose retries outlast `tail` is bounded by `tail` as before: size `tail` to
its policy before you require its `dead:` key. An outbound job reaches Dead
under the outage axis, which `charpente test --sim` draws in a quarter of runs
("The outside world: remote models", below). The outage opens at one of the
app's own calls, so it meets a job called at once and one due days out alike,
and you write nothing to place it.

The key's rate falls with the number of hosts the app declares, because the
outage picks one of them, and with the length of the retry policy, because the
outage must outlast it. For an app that makes one call to each host in a run:

| Hosts | The job gives up within 30 minutes (the default policy does) | It gives up within 4 hours (`retry(max = 8, backoff = "30s")` does) |
|---|---|---|
| 1 | 8.0% of runs. A 256-run batch misses it 5 times in 10 billion | 4.0%. 3 times in 100,000 |
| 2 | 4.0%. 3 times in 100,000 | 2.0%. 6 times in 1,000 |
| 3 | 2.7%. Once in 1,000 | 1.3%. 3 times in 100 |

A job whose policy runs past 4 hours never reaches Dead this way. An app with
several hosts, or a patient policy, has two ways to make the key safe to
require. Make more calls to each host in a run: with four calls a rate above is
1.2 times as high, and with 64 it is 1.6 times. Or raise `--runs`: twice the
runs square the chance of a miss. A plain `cargo test` and `charpente verdict`
run 256, so there only the first helps. `crates/outbound-fixture`, which makes
about six calls to its one host, measured `dead:SendReceipt` in 394 of 4096
runs. Measure a required key's rate before you rely on it, and write the rate
beside the `require`, as the fixture does.

To require that some run lost an applied call's reply to an outage, name
`fault:outbound_outage_landed`.

**A re-sent write is answered once.** A request that went unanswered may
have landed, so `Drive`'s re-send is the second delivery a production
client's retry makes, and it carries the `Idempotency-Key` its first copy
carried, as that retry would. charpente answers it from the record of the
first reply (§5, "Retry-safe writes"), so a route needs no guard against
`Drive`'s re-sends. The record keeps only the status of a reply that minted
a credential or was over 64 KiB, so a re-send of such a write that landed
gets §5's 409 instead: a workload that logs in through a route under `Drive`
can see it on a re-sent login. Three cases are still the workload's or the
route's:
- **A hand-built re-send** (a `SimSource` you push to, or `App::handle`) is
  recognised only when it carries the first copy's id: build both copies with
  `Request::intent` and one id. A copy with no id runs again here, in
  process. Over the wire, `charpente::serve` refuses a write with no id
  (§5).
- **A route that reads its id from its sender's header** (a webhook's
  `intent = header(...)`, §5) ignores `Idempotency-Key`, which is all `Drive`
  stamps, so the workload sets that header on each request, as the sender
  would.
- **Two ids are two intents,** even with the same body. A route whose rows
  are written once answers a second request for a stored row with what the
  first did and changes nothing, and refuses one with other content with a
  4xx that names the conflict and the fix: the scaffold's `add_note` answers
  a note already stored with the same body and refuses another body, and
  `modelled_remote`'s `place_order` answers an order already stored. Judge the
  answers, not only the end state: a guard whose `==` is turned into `!=`
  refuses the repeat and answers the conflict as added, and leaves the store
  as it was, so the scaffold's three end-state checks pass it. Its fourth,
  `a_resent_note_changes_nothing_and_a_conflict_is_refused`, posts one note
  twice with one body and once with another, each POST under its own key, and
  judges each answer in its own timeline: a repeat answered 200 and a
  conflict answered 400 commit nothing, so they rest on the first POST's
  write, and a crash can cut that write after they were answered. The phase's
  answers are judged against the first body answered, the note against that
  body unless `excuse_absence` says recovery cut its commit, and the tail's
  answers against the note as they found it. A state transition (a pickup, a
  cancel) can be keyed by the row it moves: under `POST /holds/:id/pickup` a
  retry of a pickup that landed carries its first copy's key and is answered
  from the record, and a fresh pickup of a hold already picked up carries a
  new key and reaches the route, which refuses a hold that is no longer
  waiting.

A route that fails a case its check sends is an app defect, and the check
goes red with a seed. Fix the route: dropping below the helper hides the
defect.

**Seed fixtures in the build closure, not in the phase.** A `Drive` phase is a
fixed request list, so a key one request mints cannot feed a later one, and
every setup request sent ahead of a claim's own writes pushes them later into
the faulted phase, where fewer get acked and more runs give up: so write the
fixtures (an `ApiKey` row in §5's storage form, whose raw key the requests
present, and the rows a claim only reads) in the closure `Drive::new` takes,
through `App::transact_for_tests`, each only when it is absent, since the
closure runs on every boot. The row's `key_hash` is
`charpente::auth::hash_token(raw)`. Its `created_at` is recorded time (§7,
"Clock errors"): a node will not open while its clock is more than 60 s behind
the newest key's `created_at`, and otherwise hands out no time before it, so
seed it no later than the sim's start. `WallTime::UNIX_EPOCH` is always safe:
the epoch is below every clock reading, so the seeded key is never ahead of
the node.

`recover` gives `Ok(None)` when the run gave up by name, on a boot refused for
durable corruption, or on a call that reached a remote with no durable job
where durable corruption fired and no `on_dead` hook failed ("The platform's
rules, checked after the tail", above), and on nothing else. Return `Ok(())`
then. Its errors fail the run:

- `Losses::opened: an acked commit was lost where no durable corruption
  fired: ack <i> ("<METHOD> <path>") …`: the first open after the power cycle
  cut an acked request's record where no durable corruption fired ("An acked
  request's absence", above).
- `the fault-free tail could not boot`: every boot met fault fallout, and
  nothing gave the run up.
- `the boot was refused for the clock a third time, after two waits past the
  instant each refusal named. …, so this is a platform clock defect, not the
  app's: report it with this run's seed. The third refusal: the fault-free tail
  could not boot: <refusal>`, from `wait_out_clock_refusal`. One wait always
  suffices, so a refusal that outlasts two is a charpente defect, and the run
  fails on it rather than hiding it as a skip.
- `the fault-free tail could not boot: <error>`: a boot, or the kernel's
  build, failed with an error of its own.
- `the fault-free tail's kernel stopped: <error>`, in the kernel's words.
- `the app calls <host>, but the workload registered no model for it — call
  sim.remote("<host>", …) before Drive::faulted_phase`, from either call.
- The cap: the tail ran 256 extensions, and an outbound job is still Pending
  and due. The text names the first such job by id:

<!-- pinned -->
```text
Drive::recover: the tail ran 256 extensions past its horizon and outbound job <id> ("<name>") is still Pending at attempt <a> — an outbound job settles, retries to Dead, or waits for a later due time; this one did none of them within the cap of 256, so fix the model of the host it calls, or give the job, and the chain its on_dead hook makes, a retry policy that ends
```

A drawn outage costs one extension however long it lasts, or two when it opens
during one, so the outage is never what reaches the cap. A job still retrying
after 256 extensions has a remote that never answers it in time and a policy
that has not run out (a model that never answers, or a `max` in the thousands),
or an `on_dead` hook that starts a new link on every Dead against such a
remote, so the chain never ends. Fix the model, or give the job, and the chain
its hook makes, a policy that ends. A named job at attempt 0 was due and never
dispatched, so it is a row the kernel lost, not the app's: report it with the
run's seed.

- The limit: an extension has run to the year 2262, its reach meeting or
  passing the limit, and an outbound job is still Pending and due. The text
  names the job due last and its due time, and comes before the cap:

<!-- pinned -->
```text
Drive::recover: outbound job <id> ("<name>") is still Pending at attempt <a>, due <due>, and the tail ran <n> extension<s>, the last to the year 2262, past which it does not run — a due time that far out means the job's retry backoff grew past the year 2262, so no run reaches its next attempt; give the job a retry policy that ends, a retry(max = …) small enough that it reaches Dead
```

- A failing platform check, in its own words: `keys_are_per_effect: …`,
  `dead_hooks_succeeded: …` or `calls_have_durable_jobs: …` ("The checkers",
  below). A failed hook fails the run even where a call with no durable job
  would have given it up: a failure outranks a give-up.

`recover` panics on two contracts: a phase whose requests are not the ones
`faulted_phase` returned on the same drive (its answers may be edited), since
the acks are by request, and an open after the power cycle that recovered
less than the first, which only a platform that lost a durable record does.

**When to drop below the helper.** `Drive` is one faulted phase and one tail.
A workload with more than that builds it from the pieces this section and
"Driving the whole app in a sim" describe: `boot_through_fallout`,
`Kernel::new` or `Kernel::with_outbound` over a `SimSource`, the quiesce calls
below and `wait_out_clock_refusal`. Examples are several faulted rounds, a
supervisor loop inside the phase, a script that reads one phase's answers to
build the next, several nodes, a check between the phase and the tail, and a
check that reads the frames an SSE subscriber received (`source.sinks()`):
`Drive` hands back neither phase's source, so it exposes no frames. §11's
"Testing a tail in sim" builds its source by hand to read them. A re-send
that reaches a route twice, a GET that writes (§5) or a write sent without its
route's declared id header, is not a reason to drop below the helper: fix the
route or the workload (above). Keep each step's rule as `Drive` has it:
- use the fallout filter in every step;
- treat a crash in the faulted phase as the crash under test, not a skip;
- quiesce before the tail boots, and wait out a clock refusal;
- give up only on a durable refusal, or through `durable_jobs_or_give_up`,
  and call that only once `dead_hooks_succeeded` has passed, since a failure
  outranks a give-up;
- give each write an intent id (`Request::intent`) before the phase sends
  it, and re-send in the tail what went unanswered as that same copy;
- ack each request answered with a success whose own record committed in a
  `Losses` (its slot in `SimSource::commits()`, on the kernel's `Db` before
  the kernel drops), judge every open after an ack with `losses.opened`, in
  open order, before anything is acked through that `Db` (a process restart's
  open, such as a `boot_through_fallout` retry's, can cut an acked commit as a
  power cycle's can), reopen only after a restart (`sim.restart_process()`
  after the drop models an exit), and excuse an absence only through
  `losses.excuse_absence`, never by reading whether a fault fired;
- read a slot `(None, true)` in `SimSource::commits()` as a success answered
  from its intent record, which committed nothing of its own: its effect is
  its first copy's, so map it to that copy's ack, as `Drive` does, or treat it
  as unacked (a false red at worst), and never ack it anew;
- after the tail, run `keys_are_per_effect`, `dead_hooks_succeeded` and
  `durable_jobs_or_give_up` on the last kernel's store, then
  `outbound_settles_by_horizon` (which `Drive`'s settle loop makes unfailable
  and a hand loop does not), then `mark_dead_coverage`.

A check that runs at the end of a run — a checkpoint, a graceful close, a
byte comparison of two nodes' files — does IO, and the run's
`FaultConfig` still applies to it. "No fault has fired so far" is a fact about
the past: the check's own fsync can still draw an injected failure. Call
`sim.quiesce_disk_faults()` first. For the rest of the run, on every disk,
it disarms any pending crash countdown, and no injected read, write, sync or
directory-barrier error, misdirected write or restart bit flip fires after it.
Each skipped roll draws nothing, so a run that never calls it
replays exactly as before. After it, an error in the check is a real failure,
not fallout to classify. Network and object-store faults are untouched, and a
restart still power-cycles: unsynced writes and directory entries collapse under
the crash model as usual (`crash_apply`, `crash_torn`, `dir_entry_loss`).

An outbound workload's tail needs the outbound half as well: the tail is free
of per-call faults, and a drawn provider outage runs to its end.
`sim.quiesce_outbound_faults()` ends the five outbound fault axes for the rest
of the run: no call started after it is refused, lost, throttled or slowed, or
loses its reply by chance. A drawn `outbound_outage` is not a roll. It opens at
its drawn call, which can come after the quiesce, and refuses its host's calls
until its own end. Each skipped roll draws nothing, so a run that never calls
it replays exactly as before. Latency stays, since it is not a fault, and a
request already in flight keeps the fate it drew. Call both, then run until the
outbound work settles. Outside an outage's window every call reaches its remote
and its reply comes back, so an outbound job that is due settles or retries to
Dead, and inside one its calls are refused until its retries run out or the
window ends. One reply can still be lost after the quiesce: the call an outage
opens on reaches its remote half the time, and then no reply comes back
(`fault:outbound_outage_landed`). So a check that excuses a duplicate where
`fault:outbound_lost_reply` fired must excuse it there too, and a hand-sized
tail allows one deadline more than the retries alone need. `Drive::recover`
runs on until then, at most 256 extensions past `tail` ("The tail settles
outbound work", above). A hand driver runs its tail past the last backoff and
deadline of every job, and of every chain its `on_dead` hooks make, or loops as
`recover` does. Then `outbound_settles_by_horizon(snap, at)` (below) checks
that every outbound job due at `at`, the wall time the tail ended at, is Done
or Dead, and `mark_dead_coverage` marks the Dead rows' `dead:<job>` keys. A
hand driver reads `at` with `sim.clock().wall()` after its last run, and calls
`mark_dead_coverage(sim, kernel.app())` itself. Read from the clock, `at` can
sit below the wall the kernel holds, by up to the 60 s clock tolerance, when
the tail opened over a store whose recorded time was ahead of the clock (after
a clock refusal was waited out) and virtual time did not pass it, so a lost row
due in that gap passes. `Drive::recover` judges at the greater of the two.

A realtime workload's settle phase has the same need for a different fault. The
subscriber-stall rate is the one fault axis the sim does not inject itself: a
workload reads `sim.subscriber_stall()` and drives its own sink's stall closure
at that rate. `sim.quiesce_subscriber_stalls()` makes that accessor read 0.0 for
the rest of the run, so a stall closure built after it never refuses a send
and draws nothing. Call it before a phase whose verdict rests on a delivery
completing. A stall there is a fault the property excuses, so a stall that drops
the only clean attempt's tail leaves the run with no verdict at all.

A tail that opens a kernel needs the clock half too.
`sim.quiesce_clock_faults()` ends the clock faults ("Wall time and its faults",
below) for the rest of the run, on every clock. No reading steps back and
no power cycle jumps a clock forward after it, so each clock's offset stays
where the run left it, skew included. Each skipped roll draws nothing, so a
run that never calls it replays exactly as before. It does not undo the
past: a step back in an earlier phase can leave the clock more than the
tolerance behind the latest time the store recorded, and then the tail's open is
refused (§7). With the offset frozen, the clock reaches the instant the refusal
names as virtual time passes. `clock_reopens_after(text)` (below) reads that
instant. Sleep a little past it (`sim.clock().sleep(…)`), restart the process (a
refused node exits, and its supervisor starts it again), and boot again. One
wait is enough, since nothing moves the clock or the recorded time in between.
Bound the loop anyway, and fail the run by name once the bound is spent: no
injected fault explains a refusal one wait did not clear, so it is a platform
defect, and a skip would hide it. `wait_out_clock_refusal(sim, boot)` (below)
is that loop, and `Drive::recover` runs it around the tail's boot.

### Restarting the process, not the machine

`sim.restart()` is a power cycle: every unsynced write survives, tears or
vanishes before anything reopens. Most restarts in production are not that. A
supervisor restarting a crashed, killed or exited process finds the OS page
cache intact: every write the dead process made is still readable, synced or
not. `sim.restart_process()` models that. Every open file handle dies, exactly
as after `restart`, and nothing else happens. Unsynced writes and directory
entries stay pending and readable, and the next `restart()` still collapses
them.

The difference matters because readable is not durable. A node that reads back
what a dead process wrote and persists anything derived from it, before making
it durable, has built on data the next power loss can take away. A store
outran its own log exactly that way: recovery replayed a WAL frame whose fsync
had failed, the store checkpointed past it, and a power cycle dropped the frame.
Charpente now syncs what it reads back at boot before it acts on it. A property
that only ever power-cycles cannot reach that shape. One that mixes the two can.

The sim's kernel is an honest one: a failed sync leaves its writes pending, and
the next sync writes them. On Linux a failed fsync can instead mark the pages
clean, so the bytes stay readable and never reach the disk. No restart mode
models that, and no later sync can repair it.

Call `restart_process()` before you drop the old process's `Db` to model a kill:
its open files are dead, so nothing it flushes through them on the way out
reaches the disk. Only file handles are gated. A destructor that opens a file
afresh through a `Disk` it still holds would reach the disk; charpente's own
close goes through its open files. Call it after the drop to model an exit.

`sim.unsynced_files()` lists the files that hold writes no sync has taken yet.
Read it right after `restart_process()` to prove the restart left the next
process something unsynced to read back. A property that marks "read back an
unsynced write" from that list cannot be satisfied by a restart that quietly
flushed.

`restart_process()` draws from no random stream and clears no crash countdown,
so the sim gained it without re-keying anyone's runs. Calling it does
change everything your workload does afterwards, as any restart would. It marks
`restart:process`, never `restart`. A crashed disk is power loss, and
`restart_process()` refuses it by name: call `restart()` there. It covers the
global disk; hosts have no process restart.

### Wall time and its faults

A workload reads two times. `sim.now()` is virtual time, the one dimension every
host shares; `SimSource` horizons and `push_at` times are on it. A clock's
`wall()` (`sim.clock()`, or a host's `host.clock()`) is the wall time a node
sees: `sim.true_wall()` (virtual time plus 2026-01-01T00:00:00Z) plus that
clock's offset. `wall` is a method of the `charpente::core::io::Clock` trait, so
a workload that reads it has `use charpente::core::io::Clock;`.
`charpente test --sim` puts three faults on the offset, each on in a quarter of
runs, from its own stream:

| Axis (`FaultConfig` field) | What it does | Coverage key |
|---|---|---|
| `clock_skew` | the run's largest skew, up to 120 s: each clock draws its own skew once, uniform within ±`clock_skew`, and reads that far ahead (+) or behind (-) of true time | `clock:skewed`, once per clock, at its first read |
| `clock_step_back` | per wall read, the chance the clock steps back by up to 120 s, and stays there | `clock:stepped-back` per step, and `clock:stepped-back:within-tolerance` or `clock:stepped-back:beyond-tolerance` by its size against `CLOCK_TOLERANCE` |
| `clock_downtime` | per power cycle (`sim.restart()`, `host.restart()`), the chance the clock jumps forward by up to three days, as if the machine had been off; virtual time stays put, and `restart_process()` is not downtime | `clock:downtime`, per jump, at the first reading that shows it |

Each clock's skew, step-backs and jumps are its own, so two hosts' clocks
disagree from their first read. The faults compound. A clock's offset is its
skew plus every step back and jump it has taken so far, and nothing pulls it
back toward true time, just as a clock with no NTP keeps its error, so the
offset wanders further as a run goes on. `sim.clock().offset()` (or
`host.clock().offset()`) reports it at any moment and draws nothing.
The sizes span both sides of `CLOCK_TOLERANCE` (60 s), so a run sees what a node
does with a bad clock (§5, §7): it holds its wall reading at the latest time it
used for a step back within the tolerance, stops by name for one beyond it
(`clock went backwards: …`) or for a hold that lasts longer than the tolerance
(`clock stalled: …`), and refuses to open while its clock is more than the
tolerance behind the latest time its data directory recorded (`refusing to
open: this node's wall clock …`). `clock_refused` names the stops and the
refusal (below). They are fallout only where a clock fault acted:
`clock_fallout(sim, text)` excuses one once a clock in this run has read with
its own skew, stepped back, or shown a jump, and `is_fault_fallout` alone never
does. A node whose clock is right is refused only by a bug, and the platform's
suites run with the clock axes off, so a refusal there fails. An app workload's
filter is `|t| is_fault_fallout(t) || clock_fallout(sim, t)`. The fault-free
tail above quiesces the clock and then waits out a refusal.

A property that judges expiry and lateness judges two things. Against each
node's own clock readings it holds the node to what it promises (below), which
is exact. Against `sim.true_wall()` it states what that promise means in true
time, written through each clock's offset, since a skewed clock is the thing
under test and a bound that assumes the node's reading is true time fails on
correct code. The platform's own suites (`run_universes_swarm!`, `Sim::new`,
`FaultConfig::default()` and `none()`) leave the three axes off; a platform
property turns them on in `run_universes_swarm_with!`'s `adjust`, which is
handed the run's seed with its config (`|seed, cfg| …`), so any value it
draws comes from a stream keyed by that seed.

`tests/clock.rs` in the `charpente` crate (`crates/charpente/tests/clock.rs` in
a checkout) is the worked example. It runs four platform properties with all
three axes on (sessions, a one-second schedule, retries, and the stops and
refusals themselves, on one node and on a follower promoted on its own host's
clock) and a victim clock that fails two of them by name. It shows how to write
the bounds.

Write a bound through each clock's offset, the reading minus `sim.true_wall()`
at that instant, never through `clock_skew`. A step back within the tolerance
is held and then caught up, so step-backs add up, and a clock can run any
distance behind true time without a check firing. A bound on `expires_at` that
allows only the skew fails on correct code.

What a node does guarantee is relative to its own clock. The time it hands out
is never behind its clock's reading, and never more than `CLOCK_TOLERANCE`
ahead of it: the hold takes the larger, the stop fires past the tolerance, and
the open refuses past it. Nor does it stay ahead for longer than the tolerance
at a stretch, since the stall stop ends the hold. That gives these bounds:
- A session resolves only while the clock judging it reads before its
  `expires_at`. In true time, it resolves no later than its TTL plus the
  tolerance after it was minted, plus however far the judging clock has fallen
  behind the minting one.
- A schedule never sits idle once its slot has come on the node's clock.
- Two ticks are never further apart in true time than one interval plus the
  tolerance, plus the clock's own loss and the time the node was busy.

The file records every wall read the kernel makes (a `Clock` wrapper around
`sim.clock()`) and steps the kernel by hand. That ties each response, tick and
retry to the reading it was decided at.

### The checkers

`charpente_sim::checks` ships functions of three kinds and one type: reusable oracles;
typed event reads (`events`, `events_scoped`); and idioms, one for a boot
(`boot_through_fallout`) and two for a tail that waits out a clock refusal
(`clock_reopens_after`, `wait_out_clock_refusal`). The type, `Losses`, says which acked
writes recovery cut. Each is listed below. Reach for these before hand-rolling the same
logic a fourth time.

**Reading fault state marks the run.** `sim.coverage()`, `dir_entry_loss_fired`, and
`SimHost`'s `durable_corruption_fired()`, `durable_corruption_count()`,
`dir_entry_loss_fired()` and `dir_entry_loss_count()` each say whether or how often a
fault fired, and each marks the run it reads in,
whatever key it looks at and however it is called (through an alias too). So does
`sim.cover` with a `fault:` key, since the platform's corruption gate reads
`fault:bit_flip` and `fault:misdirected_write` and a check that marks one by hand forges
the gate's answer; the simulator's own fault marks mark nothing. The batch
counts those runs per check as `read_fault_state` ("`charpente test --sim`" below),
and `charpente verdict` names every check that read as a `faultread` hole ("Accepting
a change" below): a check that can see whether a fault fired can excuse anything
with it, so the record shows it, as it shows a fence `allow`. The platform's own
answers mark nothing: `clock_fallout`, `wait_out_clock_refusal`, `durable_refusal`,
`boot_through_fallout`, `Losses`, `durable_jobs_or_give_up` and `Drive` ask through
readers of the simulator's own, and the harness reads `require:` after the run. So a
requirement that a fault fired goes in `require:` (or, in a `run_universes!` suite,
`floor:` and `ceiling:`), and an acked write's missing effect is
`excuse_absence`'s to excuse. `SimHost`'s readers stay for routing a durable refusal
across nodes and wipes, which has no recovered-through for an excuse to key on, since
`Losses` is single-node: a check that uses one argues it with a `[[fault_read]]` entry.
Marking cannot close every channel, so these are listed rather than hidden: a clock's
`offset()` against `sim.true_wall()`, which a clock property needs; `sim.disk_crashed()`,
which reflects only crashes the workload injected; `sim.subscriber_stall()`, the
configured rate; a `FaultConfig` rebuilt from `sim.seed()`, which says what could fire,
not what fired; and any read on a `Sim` the check builds itself, which never reaches the
run. Three more ask the platform instead of the world. A platform answer asked about text
the check made up is an unmarked, unrecorded yes or no on the run's faults:
`clock_fallout(sim, "clock went backwards: x")` says whether a clock fault acted.
`Db::recovered_through()` at the first open, set against a write's own sequence number
(its `SimSource::commits()` slot, or a tally a build closure keeps), computes which acked
writes recovery cut, and records no excuse. And `excuse_absence` asked about an effect
that is present, or about every request, records each yes as an excuse, and the yeses
together say that durable corruption fired.

The functions and the type:

- `is_fault_fallout(text: &str) -> bool` — classifies an error's *text*:
  is this the harness's own injected fault (or its consequences) rather
  than a bug your workload should fail on? It recognizes the sim's
  injected-fault wording (including the `read_error` axis), the WAL/engine
  poison wording, and redb's "close and re-open the database" latch. Used
  inside a workload to turn "the disk broke, as instructed" into "no answer
  this round" rather than a hard failure — never to swallow anything else.
  (`misdirected_write` is not in that list and cannot be: it returns `Ok`, so
  it has no wording — what you eventually see is the corrupt frame it left
  behind.) **It never excuses the WAL's durable-horizon refusal**, the boot
  refused because an already-acknowledged frame failed its check at or below
  the store's horizon. That refusal is fallout where `bit_flip` or
  `misdirected_write` fired, and a durability bug in the platform everywhere
  else (a real one showed itself only as this refusal in 8 of 21 failing
  bases), and text cannot say which. So it is `false` here, and an open site
  asks `durable_refusal` (below) first, or, for one node of several,
  `SimHost::durable_corruption_fired()`, which marks the run, so the check is
  a `faultread` hole to argue with a `[[fault_read]]` entry (above).
  `boot_through_fallout` does the single-node ask for you. **Nor does it
  excuse the kernel's clock stops or open/promote refusal**, for the same
  reason: a clock fault or a platform bug produces it, and
  `clock_fallout` (below) tells them apart.
- `classify(text: &str) -> FaultReason` — the families, typed:
  `Injected`, `Poisoned`, `RedbLatch`, `DurableHorizon`, `ClockRefused`, or
  `Unrelated` (`is_fault_fallout` is `Injected | Poisoned | RedbLatch`). Use it when your
  workload wants to accept some families and fail on others — e.g. "an
  injected fault is fallout this round, but a poisoned engine is a finding" —
  or to name the family in a coverage key. `DurableHorizon` and
  `ClockRefused` are names, never excuses on their own. Matching on a variant instead of on substrings keeps
  the prose coupling in one place: if a platform error string is ever
  reworded, `classify` is the single site that must change, and it fails by
  name instead of leaking a wrong classification into whichever oracle saw
  the text first.
- `clock_refused(text: &str) -> bool` — true for the kernel's clock stops
  (`clock went backwards: …`, `clock stalled: …`) and for its refusal to open or promote a node
  whose wall clock is more than `CLOCK_TOLERANCE` behind the latest time its
  data directory recorded (`refusing to open: this node's wall clock …`,
  `refusing to promote: this node's wall clock …`). A name only: the clock
  axes produce both ("Wall time and its faults", above), and so does a
  platform bug that refuses a node whose clock is right.
- `clock_fallout(sim: &Sim, text: &str) -> bool` — the excuse for those:
  true when `clock_refused(text)` holds and a clock fault acted in this run (a
  clock read with its own skew, stepped back, or showed a downtime jump: its
  `clock:*` coverage key fired). Where no clock fault acted, nothing excuses
  the stops or the refusal. An app workload that runs a kernel filters fallout
  with `|t| is_fault_fallout(t) || clock_fallout(sim, t)`; a workload that
  never builds a kernel cannot see either text.
- `clock_reopens_after(text: &str) -> Option<WallTime>` — the instant a clock
  stop or refusal names as the one after which the node runs again (its final
  "after <instant>", to the millisecond), or `None` for any other text. A
  fault-free tail sleeps a little past it after `sim.quiesce_clock_faults()`,
  restarts the process and boots again ("A fault-free tail", above). The stall
  stop names no instant, so it is `None`: its clock stopped advancing, and no
  wait fixes that. A quiesced clock still advances, so a tail's kernel never
  stalls, and one that does is reported rather than waited out.
- `wait_out_clock_refusal(sim: &Sim, boot: impl FnMut() -> Result<Option<T>, String>) -> Result<Option<T>, String>`
  — that wait, as a loop. It calls `boot` (your boot and kernel, returning
  `Ok(Some(_))` once booted, `Ok(None)` when it gave the run up, and the error's
  text otherwise) and returns what it returns, unless the error is a clock stop
  or refusal that `clock_fallout` excuses and that names an instant. Then it
  sleeps one second past that instant, restarts the process, and calls `boot`
  again, twice at most: a third refusal is an `Err` that fails the run, `the
  boot was refused for the clock a third time, … a platform clock defect, not
  the app's: report it with this run's seed. The third refusal: <refusal>`,
  and never a give-up. Any other error, the stall stop included, comes back
  unchanged. Call it after `sim.quiesce_clock_faults()`; `Drive::recover`
  runs it around the tail's boot, so only a workload below the helper calls
  it.
- `replays_identically(seed: u64, workload: impl Fn(&mut Sim) -> Result<T, String>) -> Result<(), String>`
  — the determinism oracle. Runs `workload` twice, each on its own fresh
  `Sim::new(seed)`, and fails if the returned value or the durable
  end-state (`Sim::durable_fingerprint`) diverge. It always constructs
  plain `Sim::new` worlds — never a *swarm* `FaultConfig` (swarm testing:
  the harness samples each run's fault rates and latency ranges from
  its own seed, so a batch explores many fault mixes instead of every
  run sharing one fixed matrix) — so it re-runs the workload's logic
  under default fault rates rather than replaying the exact fault schedule
  of the swarm run that called it. **It takes a seed because it needs two
  worlds identical at time zero**, which a sim that has already run cannot give
  it — the opposite of the checker below, and the rule is: a checker that needs
  a FRESH world takes a seed, one that continues THIS world takes `&mut Sim`.
- `acked_implies_durable<A>(sim: &mut Sim, rounds: u32, drive: impl FnMut(&mut Sim, &mut Losses) -> Result<Vec<A>, String>, verify: impl FnMut(&mut Sim, &mut Losses, &[A]) -> Result<(), String>) -> Result<(), String>`
  — the ack-durability property, generically: `rounds` times, `drive` does
  one round of work and returns the writes it promised are durable, as your
  own `A` (classifying its own faults with `is_fault_fallout`, same as above),
  the sim restarts, and `verify` checks every write acked *so far* survived.
  A failure names the round it broke on. A run where no round acked anything
  gives the run up by name, with the round count as its detail, since no
  `verify` could have failed. One `Losses` (below) serves the whole run, and
  both closures get it, since a write is judged 1 to `rounds` power cycles
  after its ack: `drive` acks each write in it with the handle the write
  committed on and keeps the index in its `A`; both pass every `Db` they open
  to `losses.opened` before acking through it or reading from it, since any
  open can be the first after a restart (the checker's power cycle, or a boot
  retry's); and `verify` excuses a missing write only through
  `losses.excuse_absence`. A workload with no `Db` acks nothing in it, so
  nothing of its is excused. **Pass it your own `sim`, not `sim.seed()`** —
  it restarts the world you give it, so `require: ["restart"]` over it fires,
  the `Losses` it hands you reads the same world your workload ran in, and
  your run's fault config actually applies. Until 2026-09-05 it took a seed and built its
  own `Sim::new` world, which silently did none of those three things; if you
  have code calling it with `sim.seed()`, that code was running outside its
  declared fault matrix and crediting coverage nowhere.
- `Losses` — which acked writes recovery cut: the one rule for excusing an
  acked write's absence. Recovery refuses a bad
  frame at or below the store's horizon and cuts the log at one above it,
  never leaving a hole, so a write acked with sequence number `s` was cut
  exactly when `s` is above `Db::recovered_through()` at the first open after
  a restart, a power cycle's or a process restart's. `counter_survives` under
  "Giving up" uses it,
  `Drive` runs its phase through one ("An acked request's absence", above),
  and `acked_implies_durable` hands one to both of its closures (above).
  It is single-node: the gate asks whether durable corruption fired anywhere
  in the run, so a workload of several nodes must not use it to excuse one
  node's loss by a fault on another. In order:
  - `Losses::new(sim)`, once per run.
  - `losses.acked(&db, seq, label) -> usize`, for each write whose success
    answer you received. `db` is the handle the write committed on, and `seq`
    is the number the write's own record took: `db.last_applied()` right
    after a `transact` that wrote one record, or a request's slot in
    `SimSource::commits()`. A write that committed nothing has none and is not
    acked. `label` names the write in the run's record. It returns the ack's
    index. It panics on a `seq` past `db.last_applied()`: no write committed a
    number past the log's end, and an ack of one would let a check excuse the
    absence of a write that never was.
  - `losses.opened(&db)`, with every `Db` opened after an ack, in open order,
    before anything is acked through that `Db` (writes through it before the
    call are fine: `recovered_through` is fixed at open). Every pending ack above
    that open's `recovered_through()` was cut and leaves the pending set, so a
    number the next timeline reuses is never matched to it, and an ack at or
    below stays pending for the next open. Judge each open as it happens: judged later,
    the new timeline's own records reuse the cut numbers and a cut write reads
    as kept. Its `Err` (below) is a cut where no durable corruption fired.
    Nothing else may cut an acked commit, so the error is a finding, never
    fallout: return it as the run's error. It marks nothing cut: those acks
    leave the pending set refused, so nothing is ever excused for them, even
    where corruption fires later. It panics when an ack made since the last
    restart (a power cycle or a process restart) would read as cut: the `Db`
    was opened before that ack (a handle kept across rounds, or the first open
    judged after acks made through it), and judging it would excuse an
    absence nothing caused, or it was reopened with no restart since, which
    can cut legitimately (a store whose close failed) and which the panic
    cannot tell from a stale handle. Open a `Db` after an ack only after a
    restart; the panic cannot see a handle kept across one.
  - `losses.excuse_absence(ack, missing) -> bool`, when a check finds an acked
    write's effect (a row, a job, an event) missing. It is `true` exactly when
    an open cut that ack, never for one `opened` refused, and then it records
    an `Excused` on the run
    (`sim.excused()`: the ack's index, its label, its sequence number and
    `missing`, your words for what is missing) and marks `excuse:absence`.
    The absence is excused and the check goes on to its verdict. On `false`
    it records nothing, and the absence is the check's to fail. It licenses an
    absence and never requires one, since a re-sent copy can bring the effect
    back, and it excuses no value that is present but wrong, which has no cut
    commit to cite. There is no readable set of cut writes: a check asks
    about one ack at a time. It panics on an index `acked` never returned.
- `boot_through_fallout(sim: &Sim, tries: u32, is_fallout: impl Fn(&str) -> bool, boot: impl FnMut() -> Result<T, E>) -> Result<Option<T>, E>`
  — boots the way a supervised process does: `boot`, and on an error your
  `is_fallout` accepts, boot again, `tries` boots in all. Each retry marks
  `boot:retried`, a retry that boots marks `boot:booted-after-retry` (require
  that one: it proves the retries do more than run), and running out marks
  `boot:exhausted`. A retry after an injected IO error restarts the process
  first (`sim.restart_process()`, so the page cache survives); a retry after a
  crash power-cycles first (`sim.restart()`, when `Sim::disk_crashed` says the
  disk is gone). `Ok(Some(t))` is the first clean boot and `Err(e)` the first
  error that is not fallout, unchanged. A durable-horizon refusal is judged
  before your `is_fallout` sees it, so no classifier of yours can excuse one
  where no durable corruption fired. `Ok(None)` means every boot met
  fallout, and what it means is yours to say: a workload whose only node
  never came up gives up by name (`counter_survives` above), and a round
  restarts and moves on. The one `None` the helper names itself is a boot
  refused for durable corruption at or below the store's horizon
  (`durable_refusal`, next): no restart clears bytes on the disk, so it stops
  at once, marks `boot:durable-refusal` and gives the run up under that
  name. Where no durable corruption fired, the same refusal is a finding and
  comes back as `Err(e)`, unchanged. Use it at every boot, a round
  loop's included: an injected fault inside the table store's open is
  returned by `Db::open` as the error it is, and the next boot opens the same
  file, so a phase that gives up or skips on its first faulted boot throws
  away work a restart would have recovered. A round loop's next round does
  boot again, but the round it skipped is work the property never checks.
- `durable_refusal(sim: &Sim, text: &str) -> Result<bool, String>` — the
  same rule for a loop that boots on its own, such as a final verification's
  reopen loop: call it on each failed boot's error before the fallout check,
  since `is_fault_fallout` turns the refusal down. `Ok(false)`: not
  a durable refusal, carry on. `Ok(true)`: a refusal in a run where
  durable corruption fired, already given up under its own name and marked
  `boot:durable-refusal`, so end the loop. `Err(..)`: a refusal where none
  fired, which nothing excuses, so fail with the text it names. A loop that
  retries a durable refusal spends its whole budget on bytes no restart
  clears, then gives up claiming the attempts all hit injected faults. No
  `checks` function says whether durable corruption fired in the run: the
  platform asks that itself, here, in `Losses::opened` and in
  `durable_jobs_or_give_up`. (`checks::durable_corruption_fired` answered it
  for a check until 0.8.0, and a check that excused with it excused any
  shortfall in the run, wrong data included.) For one node of several,
  `SimHost::durable_corruption_fired()` asks it of that host's disk, and
  `SimHost::durable_corruption_count()` and `dir_entry_loss_count()` count.
  They route a durable refusal across nodes and wipes, which has no
  recovered-through for an excuse to key on: a refusal on one node is routed
  by corruption that fired on that node, never by a fault on another, and a
  workload that wipes a host's data (a re-seed) reads the counts at the wipe
  and routes a later refusal only when a count has grown since then: the
  wipe deleted every byte an earlier fault touched. Each marks the run, so a
  check that routes with one is a `faultread` hole, argued with a
  `[[fault_read]]` entry ("Accepting a change" below).
- `dir_entry_loss_fired(sim: &Sim) -> bool` — the same fire-time-marked
  discipline for the `dir_entry_loss` axis (a pending directory create
  vanished, or a pending removal resurrected). A workload that routes
  `Db::open`'s "a segment is missing … refusing to guess" to a restore path
  must do so *only* when this returns true: the platform never leaves a
  durable directory gap on its own, so a gap in a run where the axis
  never fired is a real regression and must fail loud. In a multi-node
  workload, ask `SimHost::dir_entry_loss_fired()` instead: it answers for one
  host's disk, so one node's gap is never excused by entry loss on another.
  Both mark the run (above), so a check that routes with one is a `faultread`
  hole.
- `calls_have_durable_jobs(sim: &Sim, snap: &Snapshot) -> Result<(), String>` —
  every call that reached a remote (`sim.outbound_deliveries()`) carries the
  key of a job in `snap`, the recovered store, so no call fired for an enqueue
  that never became durable. It attributes a call by `OutboundCall::key`,
  never by where the app put the key in the request. One sim box has one loss
  window, media corruption: a bit flip can cut an acknowledged enqueue whose
  call was already made, and then this check fails. Such a failure gives the
  run up where durable corruption fired, never passes it: no request's commit
  names the enqueue a call came from, so no excuse can be keyed to one write,
  and the give-up is the run's. `durable_jobs_or_give_up` (next) runs it and
  gives that run up; `Drive::recover` and a hand driver call that.
- `durable_jobs_or_give_up(sim: &Sim, snap: &Snapshot) -> Result<bool, String>`
  — `calls_have_durable_jobs` with the one give-up it allows. `Ok(false)`
  when every call carries a durable job's key. `Ok(true)` when one does not
  and durable corruption fired in the run: it gives the run up under
  `injected corruption cut an enqueue after its call reached the remote`
  (pinned above), with the check's text as the detail, and the caller
  returns `Ok(())`. `Err` with the check's text when one does not and nothing
  fired that could cut an enqueue. A failure outranks a give-up, so call it
  only once `dead_hooks_succeeded` has passed, as `Drive::recover` does. The
  excuse is the run's, not one request's: no request's commit names the
  enqueue a call came from. Single-node, as `Losses` is.
- `keys_are_per_effect(snap: &Snapshot) -> Result<(), String>` — a key carries
  exactly one request. Every row that holds one has the same name and the same
  payload bytes, and at most one of them is not Dead: only a re-issue from
  `on_dead` copies a key, together with its request, and the row it copies is Dead
  by then. It fails wherever a key carries two requests, or two jobs that are not
  Dead, which would send the effect twice. The error names both jobs and the key, and what differs.
  `Drive::recover` runs it after the tail; a hand driver calls it.
- `outbound_settles_by_horizon(snap: &Snapshot, at: WallTime) -> Result<(), String>`
  — every outbound job due at `at` is Done or Dead. It is for a hand driver:
  `Drive::recover` returns only once no outbound row it would judge is left
  at `recovered.wall` (the greater of the clock's reading and the kernel's
  held wall), so after `recover` it cannot fail. `at` is the wall time the
  tail ended at, `sim.clock().wall()` read after the hand driver's last run.
  A Pending row with no attempt made and a due time after `at` is not judged,
  since it is not yet due: a delayed job (§6) or a re-issue scheduled later.
  Every other Pending outbound row fails it, the first by id, as lost by the
  kernel: one due and never attempted, or a retry the tail did not run past.
  Call it only after the tail: `sim.quiesce_disk_faults()`,
  `sim.quiesce_outbound_faults()`, and a run until the outbound work settles
  ("A fault-free tail", above).
- `mark_dead_coverage(sim: &Sim, app: &App) -> Result<(), String>` — marks
  `dead:<job>` once per Dead row in `app`'s store, whatever the job's stance,
  so a sim can `require:` that a job's Dead path ran. `Drive::recover` calls
  it last. A hand driver calls it once, after the tail, on its last kernel's
  App (`kernel.app()`): the key is the job's `JobDef::dead_coverage`, which
  the App keeps after the kernel takes its job definitions. It reads the
  store and draws nothing, so a run in which nothing goes Dead marks nothing
  and replays as before. A Dead row of a job the App does not mount has no
  key and marks nothing. Its `Err` is a failed read of the store.
- `dead_hooks_succeeded(snap: &Snapshot) -> Result<(), String>` — no `on_dead`
  hook failed (§6, "When the hook fails"). A failed hook's Dead mark commits
  alone, with a `last_error` that begins `charpente: on_dead failed: `, so what
  the hook was to do (tell someone, re-issue the effect) never happened. The
  check reads that prefix from every Dead row in `snap` and fails on the first,
  by id. The prefix is in the row, so it survives the drive's kernel swap and
  every restart, as a counter in memory would not, and an app's own text that
  begins with it is stored behind `job error: `, so app text neither trips the
  check nor hides a failure from it. `Drive::recover` runs it after the tail; a
  hand driver calls it, on the recovered store at the end of a run, beside the
  other end-state checks. A hook's `Err(JobError::App)`, panic or refused
  transaction is the app's own deterministic bug, so a run in which
  one happened fails, and never gives up. A hook's other `Err(JobError::Io)` is
  not a failure: nothing commits, the job runs again, and no prefix is written.
  A scaffold job with no hook passes it trivially. Its failure names the job
  and quotes what follows the prefix, the hook's error and then the job's
  (below).
- `events::<E: Event>(snap: &Snapshot) -> Result<Vec<E>, String>` and
  `events_scoped::<E: Event>(snap: &Snapshot, tenant: u64) -> Result<Vec<E>, String>
  where E::Scope: Tenant` — the durable event log read as your own event
  types, in log order: every row named `E::NAME` (for `events_scoped`, only
  those emitted in that tenant's scope, `tenant` being the raw id), decoded.
  `events_scoped` takes only a `#[event(scoped_by = ..)]` type; a global one
  does not compile there. They read every page of the log (`EVENTS_PAGE`
  rows a call), so a long run is read whole. A row is decoded only under the
  shape it was written with: a different fingerprint, a payload that does not
  decode, or bytes left over after it is an `Err` naming the event, the row
  id and the fix (read it with the type that wrote it), never a skipped row.
  Use them instead of scanning `EventRow` and decoding by hand.

```rust,ignore
pub fn classify(text: &str) -> FaultReason   // Injected | Poisoned | RedbLatch
                                             // | DurableHorizon | ClockRefused
                                             // | Unrelated

pub fn is_fault_fallout(text: &str) -> bool

pub fn clock_refused(text: &str) -> bool

pub fn clock_fallout(sim: &Sim, text: &str) -> bool

pub fn clock_reopens_after(text: &str) -> Option<WallTime>

pub fn wait_out_clock_refusal<T>(
    sim: &Sim,
    boot: impl FnMut() -> Result<Option<T>, String>,
) -> Result<Option<T>, String>

pub fn dir_entry_loss_fired(sim: &Sim) -> bool

pub fn boot_through_fallout<T, E: std::fmt::Display>(
    sim: &Sim,
    tries: u32,
    is_fallout: impl Fn(&str) -> bool,
    boot: impl FnMut() -> Result<T, E>,
) -> Result<Option<T>, E>

pub fn durable_refusal(sim: &Sim, text: &str) -> Result<bool, String>

pub struct Losses { /* private */ }

impl Losses {
    pub fn new(sim: &Sim) -> Losses;
    pub fn acked(&mut self, db: &Db, seq: u64, label: impl std::fmt::Display) -> usize;
    pub fn opened(&mut self, db: &Db) -> Result<(), String>;
    pub fn excuse_absence(&self, ack: usize, missing: impl std::fmt::Display) -> bool;
}

pub fn replays_identically<T: PartialEq + std::fmt::Debug>(
    seed: u64,
    workload: impl Fn(&mut Sim) -> Result<T, String>,
) -> Result<(), String>

pub fn acked_implies_durable<A>(
    sim: &mut Sim,
    rounds: u32,
    drive: impl FnMut(&mut Sim, &mut Losses) -> Result<Vec<A>, String>,
    verify: impl FnMut(&mut Sim, &mut Losses, &[A]) -> Result<(), String>,
) -> Result<(), String>

pub fn calls_have_durable_jobs(sim: &Sim, snap: &Snapshot) -> Result<(), String>

pub fn durable_jobs_or_give_up(sim: &Sim, snap: &Snapshot) -> Result<bool, String>

pub fn keys_are_per_effect(snap: &Snapshot) -> Result<(), String>

pub fn outbound_settles_by_horizon(snap: &Snapshot, at: WallTime) -> Result<(), String>

pub fn mark_dead_coverage(sim: &Sim, app: &App) -> Result<(), String>

pub fn dead_hooks_succeeded(snap: &Snapshot) -> Result<(), String>

pub fn events<E: Event>(snap: &Snapshot) -> Result<Vec<E>, String>

pub fn events_scoped<E: Event>(snap: &Snapshot, tenant: u64) -> Result<Vec<E>, String>
where
    E::Scope: Tenant;
```

`Losses::opened` fails with this, where `<through>` is the open's
`recovered_through()`, or `nothing (the log it recovered was empty)`:

<!-- pinned -->
```text
Losses::opened: an acked commit was lost where no durable corruption fired: ack <i> ("<label>") was acknowledged at log sequence <seq>, but this open recovered through <through>, so recovery cut it, and neither bit_flip nor misdirected_write fired in this run, the only faults that may cut an acked commit. Either the workload acked a record that was not durable, or the platform lost one. Ack the sequence number a write's own record took, once its answer is a success: `db.last_applied()` right after a `transact` that wrote one record, or the request's `SimSource::commits()` slot. If the acks are right, the platform lost a durable commit: report it with this run's seed.
```

`keys_are_per_effect` fails with one of:

<!-- pinned -->
```text
keys_are_per_effect: jobs <a> and <b> carry the same idempotency key <key> but not the same request (their <name|payload> differs) — a key carries exactly one request; only a re-issue from on_dead copies a key, and it copies the request with it
keys_are_per_effect: jobs <a> and <b> carry the same idempotency key <key> and neither is Dead — a key is copied only by a re-issue of a Dead job, so two live jobs under one key would send the effect twice
```

`outbound_settles_by_horizon` fails with:

<!-- pinned -->
```text
outbound_settles_by_horizon: job <id> ("<name>") is still Pending at <at> after the tail, at attempt <a>, due <due> — an outbound job that is due settles or retries to Dead; one that does neither was lost by the kernel
```

`<at>` and `<due>` are RFC 3339 times. A due time of `1970-01-01T00:00:00.000Z`
is a job enqueued to run at once.

`dead_hooks_succeeded` fails with:

<!-- pinned -->
```text
dead_hooks_succeeded: job <id> ("<name>") is Dead and its on_dead hook failed: <hook error> — the job's own last error: <job error> — the Dead mark committed alone, so what the hook was to do (tell someone, re-issue the effect) did not happen; fix the hook and replay this seed
```

A worked `acked_implies_durable` example: one row per round, acked with the
number its record took, every open judged in the run's `Losses`, and a
missing row excused only where recovery cut its commit.

```rust
use std::collections::BTreeSet;

use charpente::{Db, DbConfig, Id, Schema, TxError, View, table};
use charpente_sim::Sim;
use charpente_sim::checks::{Losses, acked_implies_durable, boot_through_fallout, is_fault_fallout};

#[table(global)]
struct Tally {
    id: Id<Tally>,
    round: u64,
}

/// What a round promised: its row's id, and the ack's index in the `Losses`.
type Ack = (u64, usize);

/// Boots as a supervised process does; `None` when every boot met fallout.
fn open(sim: &Sim) -> Result<Option<Db>, String> {
    let schema = || Schema::new().table::<Tally>();
    boot_through_fallout(sim, 8, is_fault_fallout, || {
        Db::open(Box::new(sim.disk()), DbConfig::default(), schema())
    })
    .map_err(|e| e.to_string())
}

/// Returns a fresh `drive` closure: each call puts that round's row and acks
/// it once the write commits, never before.
fn drive() -> impl FnMut(&mut Sim, &mut Losses) -> Result<Vec<Ack>, String> {
    let mut round: u64 = 0;
    move |sim: &mut Sim, losses: &mut Losses| {
        // The checker runs every round, a given-up run's too: stop with it.
        if sim.gave_up().is_some() {
            return Ok(vec![]);
        }
        round += 1;
        let Some(mut db) = open(sim)? else {
            return Ok(vec![]); // no boot, no promise this round
        };
        // A boot retry may have restarted: judge the open before acking.
        losses.opened(&db)?;
        let put = db.transact(|tx| {
            tx.put(&Tally {
                id: Id::from_raw(round),
                round,
            });
            Ok::<_, std::io::Error>(())
        });
        match put {
            Ok(()) => {
                let seq = db.last_applied().expect("a committed write has a record");
                Ok(vec![(round, losses.acked(&db, seq, format!("put Tally {round}")))])
            }
            Err(TxError::Io(e)) if is_fault_fallout(&e.to_string()) => Ok(vec![]),
            Err(e) => Err(format!("{e:?}")),
        }
    }
}

/// Returns a fresh `verify` closure, which keeps the acks it has excused: no
/// round puts a row again, so a row cut once is missing at every later check.
fn verify() -> impl FnMut(&mut Sim, &mut Losses, &[Ack]) -> Result<(), String> {
    let mut excused = BTreeSet::new();
    move |sim: &mut Sim, losses: &mut Losses, acked: &[Ack]| {
        if sim.gave_up().is_some() {
            return Ok(());
        }
        let Some(db) = open(sim)? else {
            sim.give_up("a check's reopen never booted in 8 boots", "");
            return Ok(());
        };
        // The first open after the checker's power cycle says what recovery
        // cut; `Err` is a cut where no durable corruption fired, a finding.
        losses.opened(&db)?;
        for &(round, ack) in acked {
            if excused.contains(&ack) {
                continue;
            }
            match db.snapshot().and_then(|snap| snap.get::<Tally>(Id::from_raw(round))) {
                Ok(Some(_)) => {}
                Ok(None) if losses.excuse_absence(ack, format!("Tally {round}")) => {
                    excused.insert(ack);
                }
                Ok(None) => return Err(format!("acked Tally {round} lost across a restart")),
                Err(e) if is_fault_fallout(&e.to_string()) => {
                    sim.give_up("a check's read hit fault fallout", e);
                    return Ok(());
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    }
}

fn tallies_survive_restarts(sim: &mut Sim) -> Result<(), String> {
    // `sim`, not `sim.seed()`: the checker restarts the world you hand it, so
    // the `restart` coverage lands where the harness reads it and your
    // run's fault config is the one the property runs under.
    acked_implies_durable(sim, 5, drive(), verify())
}
```

A row cut in round 1 is missing at every later check too. `verify` asks about
each ack once and passes over the ones it has excused, so each cut row is one
excuse on the run's record, and the batch's `excused:` line counts rows, not
checks.

### Driving the whole app in a sim

The workloads above drive `Db` directly. The full app — routes, jobs, and
cron multiplexed on one loop — is just as drivable, because the loop itself
(`charpente::kernel::Kernel`) sits inside the deterministic boundary:
`charpente::serve` (§5) runs it against hyper's channel in production; a
sim test runs the identical loop code against a scripted timeline.
`charpente_sim::drive` runs that loop through the four steps of "A fault-free
tail for an end-of-run check" above, and the example below is built on it.
Its tail re-sends what went unanswered, each write under the
`Idempotency-Key` the faulted phase stamped it with, so a re-sent hit whose
first copy committed is answered from its record and lands once (that
section, "A re-sent write is answered once"). `hit` below has no guard: each
of its three requests is an intent of its own, and both of its invariants are
stated over jobs.

**Requests** are built with the public builder: `Request::new(Method::Post,
"/hit")`, then `.header(key, value)` (keys are lowercased for you) and
`.json(&value)` for a JSON body, or `.raw(bytes)` for a body sent as the bytes
given (as a route that takes `RawBody` reads it). An authenticated request carries its
session token (§5) the same way production traffic does:
`.header("authorization", format!("Bearer {token}"))`. `Drive::faulted_phase`
takes each with the offset it arrives at, counted from the instant the app
booted, and stamps each write that carries no `Idempotency-Key` with one of
its own; `.intent(id)` sets it by hand. A route that reads its id from its
sender's header (§5, `intent = header(...)`) gets nothing from the stamp, so
the workload sets that header itself, as the sender would. A workload sets a
route's declared headers (`headers(…)`, §5) itself too, as it sets an
`intent = header(...)` one. `Drive`'s tail re-sends a request byte for byte,
headers included, and signs nothing again, so a route that checks a timestamp window
against `tx.now()` judges a tail re-send by its first send's timestamp: a
workload whose route checks one keeps its tail inside that window, or re-sends
the request itself, re-signed.

**The end state.** `recovered.kernel` is the tail's kernel, which keeps its
`App`. `kernel.app().db().snapshot()` reads the durable end-state, and
`kernel.stats()` snapshots the loop's counters for the tail's run
(`requests`, `jobs_done`, `jobs_retried`, `jobs_dead`, `cron_ticks`,
`cron_catchups`, and §6's outbound counters). A tenant's
rows read through `snap.scan_scoped::<R>(tenant)`
and `snap.get_scoped(tenant, id)`, where `tenant` is its raw id (§16). The job
queue reads through `snap.scan::<JobRow>()`; `charpente::core::job::JobRow`'s
fields are all `pub`: `id: Id<JobRow>`, `name: String`, `payload: Vec<u8>`,
`key: Option<String>`, `status: JobStatus` (`Pending`, `Done` or `Dead`),
`attempts: u32`, `due_at: WallTime` (`charpente::core::io::WallTime`;
`WallTime::UNIX_EPOCH` means due now), `last_error: Option<String>`, `shape:
Option<u64>`, `scope: Option<u64>` (the tenant's raw id; `None` for a global
job) and `outbound_key: Option<[u8; 16]>` (`Some` on an outbound job: the
bytes of the key its calls carry, as a `Delivered`'s `key.as_bytes()`
returns them, below).

One mindset note before the example: under `charpente test --sim`, every
run gets its own swarm-sampled fault matrix, so exact-trace assertions
("exactly 3 requests, exactly 5 jobs done") will fail whenever a fault
fires. Assert *invariants* — claims that hold under any fault schedule.
`Drive` classifies the kernel's own failures. After the tail, the disk's
faults are off, so an error in the end-state check is a real failure. A
workload below the helper classifies its own with `is_fault_fallout`, like
the `Db`-level workload above, plus `clock_fallout(sim, text)` for a clock
stop or refusal, which `is_fault_fallout` alone never excuses ("Wall time and
its faults"). (For an exact-trace test, build your own
fault-free world inside the workload: `Sim::with_faults(seed,
FaultConfig::none())`.)

```rust
use charpente::core::job::{JobRow, JobStatus};
use charpente::core::table::{Codec, Id};
use charpente::http::{ApiError, App, AppConfig, Method, Request};
use charpente::kernel::JobError;
use charpente::wire::WireU64;
use charpente::{Schema, Tx, View, Wire, job, jobs, route, routes, table};
use charpente_sim::Sim;
use charpente_sim::drive::{Drive, Recovered};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

#[table(global)]
struct Counter {
    id: Id<Counter>,
    hits: u64,
}

// A job payload never crosses HTTP, so it has no `Wire` requirement — this
// stays a bare `u64`.
// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead)]
struct CountUp {
    slot: u64,
}

impl CountUp {
    fn run(self, tx: &mut Tx) -> Result<(), JobError> {
        let hits = tx.get(Id::<Counter>::from_raw(self.slot))?.map_or(0, |c| c.hits);
        tx.put(&Counter {
            id: Id::from_raw(self.slot),
            hits: hits + 1,
        });
        Ok(())
    }
}

// A route body IS a wire type, so `slot` is `WireU64` here even though the
// job payload above carries the same value as a bare `u64`.
#[derive(Wire, Serialize, Deserialize)]
struct HitBody {
    slot: WireU64,
}

// No guard: the tail re-sends a hit under the key its first copy carried, and
// charpente answers one that landed from its record, so a hit lands once
// (GUIDE §8, "A re-sent write is answered once"). The invariants are over jobs.
#[route(POST "/hit", public)]
fn hit(tx: &mut Tx, body: HitBody) -> Result<WireU64, ApiError> {
    tx.enqueue(CountUp { slot: body.slot.0 });
    Ok(body.slot)
}

fn build_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Counter>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![hit])
    .mount_jobs(jobs![CountUp])
    .schedule("hourly-count", Duration::from_secs(3600), || CountUp {
        slot: 777,
    }))
}

/// The end-state oracle, run after the run. Two invariants that hold
/// under ANY fault schedule:
///
/// - Ack-after-durable, app-level: every 200 from `/hit` committed its
///   enqueue in the same log record, so each acked request has its CountUp
///   job, under its own slot (request `i` posts slot `i`). It is judged
///   request by request, not by count: a request with no 200 may have
///   landed anyway (§4), and the tail sends it again, so its job proves
///   nothing about an acked one's. A missing job is excused only where
///   recovery cut that request's commit (`excuse_absence`, "A fault-free
///   tail for an end-of-run check").
/// - Exactly-once (§6), checked from the outside: per slot, counter hits
///   ≡ Done job rows — a handler's effects and its Done-mark commit as one
///   record, so no fault schedule can split them.
fn check_invariants(recovered: &Recovered, acked: &[usize]) -> Result<(), String> {
    let snap = recovered
        .kernel
        .app()
        .db()
        .snapshot()
        .map_err(|e| e.to_string())?;
    let mut request_slots = BTreeSet::new();
    let mut done: BTreeMap<u64, u64> = BTreeMap::new();
    for job in snap.scan::<JobRow>().map_err(|e| e.to_string())? {
        if job.name != "CountUp" {
            continue;
        }
        let slot = u64::decode(&mut &job.payload[..]).map_err(|e| e.to_string())?;
        if slot < 3 {
            request_slots.insert(slot); // enqueued by a request, not by cron's slot 777
        }
        if job.status == JobStatus::Done {
            *done.entry(slot).or_insert(0) += 1;
        }
    }
    for &i in acked {
        if !request_slots.contains(&(i as u64))
            && !recovered.excuse_absence(i, format!("the CountUp job for slot {i}"))
        {
            return Err(format!(
                "ack-durability violated: POST /hit for slot {i} was acked with 200 but slot {i} \
                 has no durable CountUp job — the enqueue did not commit with the request"
            ));
        }
    }
    for counter in snap.scan::<Counter>().map_err(|e| e.to_string())? {
        let done_count = done.get(&counter.id.raw()).copied().unwrap_or(0);
        if counter.hits != done_count {
            return Err(format!(
                "exactly-once violated at slot {}: {} hits vs {done_count} Done jobs",
                counter.id.raw(),
                counter.hits
            ));
        }
    }
    Ok(())
}

/// One whole-app run: three requests arrive over three virtual seconds
/// under the run's faults, each enqueueing a job; the fault-free tail runs
/// two hours, so the hourly schedule ticks twice and every job drains; then
/// the durable end-state is checked.
fn whole_app(sim: &mut Sim) -> Result<(), String> {
    let requests: Vec<(Duration, Request)> = (0..3u64)
        .map(|slot| {
            (
                Duration::from_secs(slot),
                Request::new(Method::Post, "/hit").json(&HitBody { slot: WireU64(slot) }),
            )
        })
        .collect();
    let drive = Drive::new(sim, build_app);
    // Steps 1 and 2: fault fallout ends the phase, never the run, and a first
    // boot lost to it leaves the phase empty.
    let phase = drive.faulted_phase(&requests, Duration::from_secs(10))?;
    if phase.answers.iter().any(Option::is_some) {
        sim.cover("kernel:served"); // pair with `require ["kernel:served"]`
    }
    // Steps 3 and 4: a power cycle, then a fault-free tail that re-sends what
    // went unanswered and runs two hours past its boot.
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(2 * 3600 + 1))? else {
        return Ok(()); // given up by name, on a durable refusal
    };
    // Only the phase's 2xx answers are acks a client saw before the crash, each
    // asked about by its index; the tail's answers to what it re-sent are
    // `recovered.resent`.
    let acked: Vec<usize> = (0..requests.len())
        .filter(|&i| phase.succeeded(i))
        .collect();
    check_invariants(&recovered, &acked)
}
```

Register it like any workload — add `whole_app require ["kernel:served"]`
to the `sim_tests! { ... }` list.

**Below the helper.** These are the pieces `Drive` is built from, for a
workload that needs more than one faulted phase and one tail ("When to drop
below the helper" above):

- **`SimSource`** is the scripted request source.
  `SimSource::new(Box::new(sim.clock()), horizon_nanos)` bounds the
  run at a virtual-time horizon; `push_at(at_nanos, request)`
  schedules arrivals (in arrival order — pushing out of order is an
  assert). Both times are absolute virtual nanoseconds on the run's
  clock, not offsets: a source built mid-run adds
  `sim.now().as_nanos()`. `responses()` hands back a shared handle to the recorded
  `(status, body)` pairs, filled in as the kernel replies: one entry per
  request the kernel served (an SSE upgrade's opening response included), in
  arrival order. A request it never served, past the horizon or after `run`
  stopped on a poisoned engine, records nothing, so the entries are a prefix
  of the script and entry `i` answers the `i`-th push. `answers()` hands back
  the same replies by slot, one per `push_at` in push order: slot `i` is the
  `i`-th push's own `(status, body)`, and `None` until that request is
  answered, so a run that stopped says which requests it never reached.
  `commits()` is the same slot for slot: `(Option<u64>, bool)`, the
  sequence number the request's own log record took (`None` for a read, a
  refused write, or a request a failed commit invalidated), and whether its
  answer carried `idempotent-replayed` (one replayed from its intent record,
  which has no record of its own; the record's 409s for a credential or a
  size mismatch carry no header and read false). A reply learns that number through `Respond::committed`, which
  `serve`'s reply ignores; implementing it is optional and the sim uses it.
  `SimSource` stamps nothing: a write you push carries the intent id you gave
  it (`Request::intent`), and a copy you push again is answered from the
  record only under the first copy's id. A write you push with no id runs,
  as any in-process request does; over the wire, `charpente::serve` refuses
  one with no id (§5).
- **`Kernel::new(app, Box::new(sim.clock()))`** consumes the mounted `App`
  (upserting cron rows and rebuilding the job due-heap — §6, §7);
  `kernel.run(&mut source)` then serves scripted requests at their virtual
  arrival times, runs due jobs, and ticks cron, exactly as in production —
  and since sleeping through an empty stretch just advances the virtual
  clock, a two-hour run finishes in milliseconds. `run` returns
  `Ok(())` once nothing is left inside the horizon, `Err` if the engine
  poisoned mid-run (§9), or on a clock stop ("Wall time and its faults"). The kernel
  keeps its `App` for life: building it moved the app's job definitions,
  outbound hosts and cron entries into the kernel, so there is no second
  kernel on the same `App`. To go on, `run` the same kernel again against
  another `SimSource`, or restart (`sim.restart_process()`, or
  `sim.restart()` for a power cycle), rebuild the app and build a new
  kernel; the next paragraph says when each fits. A job
  enqueued between two runs of one kernel, through
  `kernel.app_mut_for_tests().transact_for_tests(|tx| …)`, is picked up when
  the next `run` starts. An app that mounts an outbound job builds its kernel with
  `Kernel::with_outbound` instead (§6, "When a call fails").

Nothing limits a run to one script: `run` returns once nothing is left
inside the horizon, and the same kernel can
be `run` again against a second `SimSource` — script a login phase, read
the token out of its recorded responses, then script the authenticated
phase with `.header("authorization", format!("Bearer {token}"))`. A kernel
whose `run` returned `Err` has stopped and is never `run` again: restart
(`sim.restart_process()`, or `sim.restart()` for a power cycle), rebuild the
app and open a new `Kernel`, as production restarts a stopped process.

### The outside world: remote models

Outbound HTTP goes through the `Outbound` IO trait, to hosts the app
declares. In a sim, each declared host is a model you register: a `Remote`
that lives inside the run, runs on its seed, and answers each request
when the request reaches it. The wire between the kernel and the model
belongs to the sim, and the outbound fault axes act on that wire.

Register one model per declared host, then build the outbound handle:

- `sim.remote(host, model)` makes `model` the outside world behind `host`.
  One model per host: registering a host twice is a contract panic,
  `contract: sim.remote("<host>", …) registered twice`.
- `sim.outbound(hosts)` builds one process's handle, a
  `charpente_sim::outbound::SimOutbound`. `hosts` is the app's declared host
  list, passed as plain data. A host with no model is refused by name before
  anything runs:

<!-- pinned -->
```text
sim: a mounted job calls <host>, which has no model — add sim.remote("<host>", …) before sim.outbound(…)
```

The same text is a panic when a handle starts a call to a host that has no
model, such as one the list given to `sim.outbound` left out.

A model implements `charpente_sim::outbound::Remote`, whose one method is
`fn handle(&mut self, call: &OutboundCall, rng: &mut Rng) -> OutboundReply`,
with `OutboundCall` and `OutboundReply` from `charpente::core::io` and `Rng`
from `charpente_sim::rng`. `call` is the request as the kernel built it:
`host: &'static str`, `method: HttpMethod`, `path: String` (path and query),
`headers: Vec<(String, String)>`, `body: Vec<u8>` and `key: IdempotencyKey`.
`OutboundReply` has no constructor: build it as a struct literal of its three
`pub` fields, `status: u16`, `headers: Vec<(String, String)>` and `body:
Vec<u8>` (the example below). `handle` runs when the request reaches the
remote, at its drawn delivery time, not when the kernel starts the call.
`rng` is the model's own seeded stream, keyed by the host's name, so a
model's variance (a payment that is sometimes declined, an LLM that sometimes
answers ambiguously) replays with the seed and moves no other draw. It offers `next_u64()`, `fill(&mut [u8])`,
`chance(p)` (true with probability `p`, which must lie in [0, 1]), `below(n)`
(uniform in `0..n`) and `between(lo, hi)` (uniform in `lo..=hi`). A model is
`Send + 'static`. It runs under the sim's world lock, so it must never call
back into the `Sim`.

There are three ways to get a model. Each is a named choice, and none is a
default:

- `charpente_sim::outbound::from_fn(f)` wraps a closure,
  `FnMut(&OutboundCall) -> OutboundReply`. The closure gets no `rng`, so
  write a `Remote` impl when the model needs variance.
- `Recorder::new()` answers 200 with an empty body and keeps every call it
  was handed, in delivery order. `calls()` reads them. It models
  fire-and-forget email.
- `Idempotent::header(name, model)` wraps an inner model in Stripe's
  idempotency semantics, keyed by the value of the header `name` (matched
  case-insensitively). `Idempotent::by(extract, model)` takes the key from
  any part of the request, through `extract: fn(&OutboundCall) ->
  Option<String>`. A repeated key with the same method, path and body gets
  the first reply again, and the inner model does not run. A repeated key
  with a different method, path or body gets a 409. A request with no key is
  applied every time, as Stripe does. `applied()` counts applications per
  key. A repeated key replays, so every count is 1, and the map says which
  keys reached the inner model: a retry that sent a fresh key shows up as a
  second entry, never as a 2. `inner()` reads the wrapped model. The key is
  what the app put in the request, never `OutboundCall::key`: a real remote
  never sees that field.

A workload reads model state with `sim.with_remote::<M, _>(host, |m| …)`. The
closure borrows the model as its concrete type `M`, since a reference cannot
outlive the world lock. The closure runs under that lock, as a model does, so
it must not call the `Sim` either: return what you need and act on it after.
Naming a host with no model, or the wrong type, is a contract panic, and the
wrong-type text names both the type asked for and the one registered. A
wrapped model is read as its wrapper: `|m: &Idempotent<StripeModel>|`, then
`m.inner()`.

The closure gets `&M`, never `&mut M`, so nothing reaches a model through
`with_remote`. A model the workload must change mid-run, such as one
calmed for the fault-free tail, shares state with it from registration: the
workload keeps a clone of an `Arc<AtomicBool>` and flips it between kernel
runs. The model reads it when a request reaches it, so a request already on
the wire meets the new state. This model does that, and draws its variance
from `rng`:

```rust
use charpente::core::io::{OutboundCall, OutboundReply};
use charpente_sim::Sim;
use charpente_sim::outbound::Remote;
use charpente_sim::rng::Rng;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// An LLM that labels a message, and answers "unsure" one call in ten until
/// the workload calms it.
struct Classifier {
    calm: Arc<AtomicBool>,
}

impl Remote for Classifier {
    fn handle(&mut self, call: &OutboundCall, rng: &mut Rng) -> OutboundReply {
        let label = if !self.calm.load(Ordering::Relaxed) && rng.chance(0.1) {
            "unsure"
        } else if call.body.windows(6).any(|w| w == b"urgent") {
            "urgent"
        } else {
            "routine"
        };
        OutboundReply {
            status: 200,
            headers: vec![("content-type".to_string(), "application/json".to_string())],
            body: format!(r#"{{"label":"{label}"}}"#).into_bytes(),
        }
    }
}

/// Registers the model and hands back its switch. Before the fault-free tail
/// the workload calls `calm.store(true, Ordering::Relaxed)`.
fn register(sim: &Sim) -> Arc<AtomicBool> {
    let calm = Arc::new(AtomicBool::new(false));
    sim.remote("llm.example", Classifier { calm: Arc::clone(&calm) });
    calm
}
```

`sim.outbound_deliveries()` returns every request that has reached a
remote, as `charpente_sim::outbound::Delivered { host: String, key:
IdempotencyKey, at: u64, handle: u64 }`.
`key` is the job's `OutboundCall::key`, which attributes a delivered call to
its job. `at` is the virtual arrival time in nanoseconds, and `handle` says
which `SimOutbound`, and so which process, sent it. Like `with_remote`, it
first runs every delivery due by now, so what it shows is current with the
clock.

A request in flight at a crash still arrives; only its reply is lost. Models
belong to the run, not to the box, so `sim.restart()` leaves them and
every request already on the wire alone. The restarted process builds a new
handle with `sim.outbound(…)`. A reply goes only to the handle that started
its call, so a pre-restart reply has nowhere to land, even when the new
process reuses the old token. A cancelled call (`Outbound::cancel`) behaves
the same way: its request still reaches the remote at its delivery time, and
its completion is never handed back.

Every call rolls each fault axis once, from that axis's own keyed stream,
whatever the other axes decide, and draws both of its latencies the same
way. So turning one axis on or off moves no other axis's draw. It can still
change what happens downstream: a call it refuses never reaches the model,
so the model's own `rng` sees one call fewer. Delivery and reply times are
drawn when the call starts. The call's fate is chosen from its rolls in a
fixed precedence: refused, else lost, else throttled, else delivered. A
delivered call may also be slow, and may lose its reply. Coverage counts
only what applies, so a refused call that also rolled a lost reply counts as
refused:

| Axis (`FaultConfig` field) | The remote sees | The kernel sees | Coverage key |
|---|---|---|---|
| `outbound_refused` | nothing | an immediate transport error, `ConnectionRefused` | `fault:outbound_refused` |
| `outbound_lost_request` | nothing | silence, then its deadline | `fault:outbound_lost_request` |
| `outbound_lost_reply` | the call, applied | silence, then its deadline: the ambiguous case | `fault:outbound_lost_reply` |
| `outbound_throttle` | nothing (overloaded) | a 429 or 503 | `fault:outbound_throttle` |
| `outbound_latency` `(min, max)` and `outbound_slow` | the call, late | a reply late, or past the deadline (the LLM tail) | `fault:outbound_slow`; latency has none |
| `outbound_outage` `Option<Outage>`, the opening call when it `lands` | the call, applied | silence, then its deadline | `fault:outbound_outage_landed` |
| `outbound_outage`, the opening call when it does not land, and every later call to the host for `length` | nothing | `ConnectionRefused`, through the tail's quiesce | `fault:outbound_outage` |

`outbound_outage` is a provider that goes away. `Outage { call, lands, length }`
opens at one host's `call`-th call of the run, counted from 1 across every
process and retry, and refuses every later call that starts within `length` of
it. Where `lands` is set the opening call reaches the remote and only its reply
is lost, so its job is refused from then on with its effect already applied.
That is the case the key rule is for (§6, "Re-issuing a dead job"). The outage
is not a roll: it draws nothing per call, and `quiesce_outbound_faults` neither
ends it nor keeps it from opening, so it can open in the tail, days into the
run, and `Drive::recover`'s tail runs on until the jobs it refuses settle or go
Dead. That is how a job reaches Dead in a sim, and `mark_dead_coverage` marks
`dead:<job>` for each one it reaches. The host is the one the universe's
first outbound call picks, from the hosts the app declares (the list given to
`sim.outbound`) in name order. The outage takes `outbound_refused`'s place in
the precedence, and outranks every other axis. `None` is off, a length of zero
is refused by name, and an app with no hosts makes no call, so the axis is
inert there.

`outbound_latency` is a one-way range, drawn once for the request and once
for the reply, and a throttle answers after twice the request's draw.
`outbound_slow` adds think time between the request's arrival and the
reply's departure, uniform in [10·max, 100·max], or in [1 s, 100 s] when max
is zero. Every
completion handed back to the kernel also marks `outbound:completed`.
Duplicates are not an axis. In HTTP a duplicate is a retry after a lost
reply, and the sim produces those. Whether a duplicate applies twice is the
model's semantics, which is what `Idempotent` is for.

`FaultConfig::default()`, which `Sim::new` uses, turns the five outbound
faults off and sets latency to 1–50 ms. `FaultConfig::none()` makes every
call instantaneous. A swarm run samples all six fields in
`sample_extended_fields`, each from its own stream, so the existing axes'
sampled values are unchanged:

| Field | Swarm sample |
|---|---|
| `outbound_refused` | on with chance 0.25, at a rate from 0 to 0.049 in steps of 0.001 |
| `outbound_lost_request` | on with chance 0.25, at 0 to 0.029 |
| `outbound_lost_reply` | on with chance 0.25, at 0 to 0.029 |
| `outbound_throttle` | on with chance 0.25, at 0 to 0.099 |
| `outbound_slow` | on with chance 0.25, at 0 to 0.049 |
| `outbound_latency` | `(0, max)`, with max one of 0, 10 ms, 200 ms or 2 s, each with chance 0.25 |

`outbound_outage` is not in a swarm sample. `charpente test --sim` draws it
from its own stream (`outbound_outage`) after the clock axes, and a
`run_universes_swarm!` suite never turns it on:

| Field | App-harness sample |
|---|---|
| `outbound_outage` | on with chance 0.25. Half of them open at the host's first call, and the rest at a call drawn up to a reach of 1, 2, 4, … or 64, each equally likely. The opening call lands with chance 0.5. The length is one of 60 s, 300 s, 1800 s or 4 h. The default policy (5 attempts, a 30 s doubling backoff, a 30 s timeout) survives the first two and is exhausted by the last two |

An app that makes this many calls to the picked host meets a drawn outage in
this share of runs:

| Calls in the run | 1 | 2 | 4 | 8 | 16 | 32 | 64 |
|---|---|---|---|---|---|---|---|
| Met | 64.2% | 71.2% | 78.1% | 84.8% | 91.1% | 96.4% | 100% |

An app that makes more than 64 calls to a host on its first day meets no outage
on its second. "Coverage for a Dead path" (above) turns these shares into the
rate of a required `dead:<job>`.

### Calling the outside world in a sim

An app with an outbound job is driven the way "Driving the whole app in a sim"
drives any app, with one addition: a model behind each declared host,
registered with `sim.remote` before `Drive::faulted_phase`. `Drive` builds each
kernel with `Kernel::with_outbound` over the sim's handle exactly when the app
declares hosts, and quiesces the outbound faults in the tail. Below the
helper, build the handle before the kernel, since
`sim.outbound(&app.outbound_hosts())` borrows the app that
`Kernel::with_outbound` takes. The workload below takes two orders under the
run's faults, then runs the fault-free tail ("A fault-free tail" above) and
judges its own property. `recover` has already judged the outbound rules on
the tail's store: a key per request and a durable job behind every call, and,
through its settle loop, every due job settled:

```rust
use charpente::core::job::JobRow;
use charpente::core::table::Id;
use charpente::http::{ApiError, App, AppConfig, Method, Request};
use charpente::kernel::JobError;
use charpente::outbound::{Call, Host, IdempotencyKey, Reply};
use charpente::wire::WireU64;
use charpente::{Schema, Tx, View, Wire, job, jobs, route, routes, table};
use charpente_sim::Sim;
use charpente_sim::drive::Drive;
use charpente_sim::outbound::{Idempotent, Recorder};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[table(global)]
struct Receipt {
    id: Id<Receipt>,
    sent: bool,
}

// retain_dead: an unsent receipt leaves no Receipt row, and the Dead row says why
#[job(
    global,
    retain_dead,
    outbound = "mail.example",
    retry(max = 3, backoff = "1s"),
    timeout = "5s"
)]
struct SendReceipt {
    order: u64,
}

impl SendReceipt {
    fn call(&self, _tx: &Tx, key: &IdempotencyKey) -> Result<Option<Call>, JobError> {
        Ok(Some(
            Call::post("/send")
                .header("idempotency-key", key.as_str())
                .form(&[("order", self.order.to_string())]),
        ))
    }

    fn settle(self, tx: &mut Tx, reply: Reply) -> Result<(), JobError> {
        match reply.status() {
            200 => {
                tx.put(&Receipt {
                    id: Id::from_raw(self.order),
                    sent: true,
                });
                Ok(())
            }
            s => Err(JobError::app(format!("mail.example answered {s}"))),
        }
    }
}

#[derive(Wire, Serialize, Deserialize)]
struct OrderBody {
    order: WireU64,
}

#[route(POST "/order", public)]
fn order(tx: &mut Tx, body: OrderBody) -> Result<WireU64, ApiError> {
    let id: Id<Receipt> = Id::from_raw(body.order.0);
    // The tail's re-send carries the Idempotency-Key its first copy carried,
    // and charpente answers one that landed from its record, so it never
    // reaches here. The guard is for a second POST of a stored order under a
    // new key: it is answered as placed, with no second receipt. The request
    // is the order's id alone, so a repeat is always the same request.
    if tx.get(id)?.is_some() {
        return Ok(body.order);
    }
    tx.put(&Receipt { id, sent: false });
    tx.enqueue(SendReceipt {
        order: body.order.0,
    });
    Ok(body.order)
}

fn build_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new().table::<Receipt>(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![order])
    .mount_jobs(jobs![SendReceipt])
    .outbound(Host::new("mail.example")))
}

fn receipts_settle_under_faults(sim: &mut Sim) -> Result<(), String> {
    sim.remote(
        "mail.example",
        Idempotent::header("idempotency-key", Recorder::new()),
    );
    let requests: Vec<(Duration, Request)> = (0..2u64)
        .map(|order| {
            (
                Duration::from_secs(order),
                Request::new(Method::Post, "/order").json(&OrderBody {
                    order: WireU64(order),
                }),
            )
        })
        .collect();
    let drive = Drive::new(sim, build_app);
    let phase = drive.faulted_phase(&requests, Duration::from_secs(30))?;
    // The tail's power cycle may find a call in flight; the job is still
    // Pending, and its next call carries the same key. 600 s is past every
    // backoff and deadline, with room to spare; `recover` would run on past
    // it for a receipt still due there.
    let Some(recovered) = drive.recover(&phase, Duration::from_secs(600))? else {
        return Ok(());
    };

    let snap = recovered
        .kernel
        .app()
        .db()
        .snapshot()
        .map_err(|e| e.to_string())?;
    let jobs = snap.scan::<JobRow>().map_err(|e| e.to_string())?;
    if jobs.iter().any(|j| j.outbound_key.is_some()) {
        sim.cover("outbound:checked"); // no order committed, nothing checked
    }
    Ok(())
}
```

Register it as `receipts_settle_under_faults require ["outbound:checked"]`. A
run in which no order committed has nothing to check, which is why the
coverage key is marked only where an outbound job
exists. `Drive::recover` marks `dead:SendReceipt` for each receipt it took
to Dead, so `require ["outbound:checked", "dead:SendReceipt"]` also holds
that the receipt's Dead path ran under the batch's outages. The tail places
again what the phase left unanswered, so such a run
is rare. `Drive`'s faulted phase is one kernel: under a swarm's `sync_error`,
a kernel can poison early and `run` stops, leaving the rest of the phase's
script for the tail. A workload that wants more of its work done under
faults drops below the helper and runs the phase as a supervisor loop: restart
the process (`sim.restart_process()`, or `sim.restart()` once
`sim.disk_crashed()`), boot through `boot_through_fallout`, build a fresh
handle and kernel, and re-send in a new `SimSource` every request the last one
left unanswered, each the same copy under the intent id it was first sent with
(`Request::intent`, "A re-sent write is answered once" above), until the
phase's time is up. Read that from the last
source's `answers()`, slot by slot, by the rule `Drive` applies: a `None`
slot, or a 5xx whose body is fault fallout
(`is_fault_fallout(t) || clock_fallout(sim, t)`). A 4xx, or a handler's own
5xx, is the app's answer and is not re-sent, so counting `responses()` to find
where the script stopped is not enough.

**Why the key matters.** The platform mints the key and keeps it across every
retry, but only the app puts it in the request, and only the remote can act on
it. `tests/outbound.rs` in the `charpente` crate runs a workload like this one
as a swarm property: six payment jobs against
`Idempotent::header("idempotency-key", Recorder::new())`, three faulted rounds
with crashes, then the fault-free tail. Beside the three checkers it asserts
that the remote applied no charge twice, and that every recorded payment is one
the remote applied. Those two checks judge something only where a charge was
called again, so the property floors how many runs re-called a key, and how
many re-called it from a second process, rather than how many merely ran. Two
planted bugs show what the checks are for, each pinned to the seed that caught
it, and on both seeds the honest job passes with a verdict. `PayKeyless` leaves
the key header out of its call, so any re-call reaches the remote as a new
request. At seed `0xc064fe5aa31086a7` the first process's call to `/pay/2` was
applied, an injected fault ended the process before the reply settled, and the
next process called again: `double charge: pay.test applied /pay/2 2 times`. The
honest job goes through the same crash, and its second delivery is deduped. A
lost reply does the same thing inside one process: with every reply lost, the
keyless job's three attempts are three charges, where the keyed job's are one.
`PayTrusting` takes a 503 for a success, so a throttled call records a payment
the remote never made: seed `0xce5842050b68d0cb` fails with `phantom charge: job
2 recorded a payment, but pay.test never applied /pay/2`.

### `charpente test --sim`

Run it from the app crate's own directory (or pass `--dir`):

```bash
charpente test --sim [--runs N] [--seed 0x…] [--master-seed 0x…] \
    [--filter S] [--jobs N] [--format human|json] [--inputs HEX] \
    [--faults-off AXIS,…] [--dir PATH]
```

- `--runs N` — how many runs, each on a fresh seed, **per selected check**
  (default 256; must be at least 1 — a green batch of zero runs proves
  nothing). `--universes` is gone; it is an unknown flag.
- `--seed 0x…` — bypass the batch entirely and run every selected test
  once, on this exact literal seed. Coverage `require`ments are skipped (one
  run can't be expected to hit everything a batch would). This is the
  replay flag: it is exactly what a failure's own `repro:` line uses. A
  replay is one run, so it shrinks nothing.
  It prints each check as `ok`, `FAILED` or `skipped`; under a skipped check,
  `skipped:` is the reason, `detail:` the run's own detail and `fired:` what
  fired in the run, and the `sim result:` line ends with the seed.
- `--inputs HEX` — with `--seed`, replay these input choices instead of the
  ones the seed draws: each `sim.input()` draw reads the next, and every draw
  past the end reads 0. A choice above its draw's range draws what it reduces
  to, and the run records it reduced. `HEX` is each choice as an unsigned
  LEB128 number, the bytes in lowercase hex, which is what a shrunk failure's
  `repro:` line prints. Anything else (an empty value, a character that is not
  lowercase hex, an odd length, a number cut off or past 64 bits) is a usage
  error naming the flag, so an unset `--inputs "$HEX"` never replays all zeros.
- `--faults-off AXIS,…` — with `--seed`, turn these `FaultConfig` axes off
  (any field but `corruption_scope`, which scopes two axes rather than being
  one). The axes are `write_error`, `sync_error`, `crash_apply`, `crash_torn`,
  `dir_entry_loss`, `bit_flip`, `misdirected_write`, `read_error`,
  `object_put_error`, `object_get_error`, `object_lost_ack`,
  `object_delete_error`, `conn_drop`, `net_spike`, `subscriber_stall`,
  `outbound_refused`, `outbound_lost_request`, `outbound_lost_reply`,
  `outbound_throttle`, `outbound_slow`, `outbound_latency`, `disk_latency`,
  `net_latency`, `clock_skew`, `clock_step_back`, `clock_downtime` and
  `outbound_outage`. The
  seed's config is sampled first and these are turned off after, so every
  other field is the seed's own. A name that is not an axis is a usage error
  that lists them.
- `--master-seed 0x…` — pick where the batch's seed chain starts, instead
  of fresh OS entropy, for a byte-identical repeat of an entire batch
  (every check's every run). Cannot be combined with `--seed`. The batch's
  last line is this flag with the batch's `--runs` and `--filter`. Without
  the flag, `CHARPENTE_SIM_MASTER_SEED=0x…` in the environment picks it
  instead ("Finding a one-sided property" below); the flag wins.
- `--filter S` — run only the check named `S` when there is one, and
  otherwise every check whose name contains `S`. A failure's `repro:` line
  names its check, so it replays that check alone even when another check's
  name contains it (`charge` and `charge_twice`). Filtering happens
  **before** any seed is drawn, so a filtered batch consumes a different (but
  still fully reproducible) prefix of the seed chain than an unfiltered one
  — this is why every individual failure's repro line carries its own
  run's seed rather than relying on the batch's master seed.
- `--jobs N` — how many runs to run in parallel (default: the host's
  available parallelism). Every run's seed is pre-derived on the main
  thread, in registry order, before any work is handed out, so `--jobs 1`
  and `--jobs 8` run the identical seed sequence and produce byte-identical
  reports — worker scheduling is unobservable.
- `--format human|json` — human is the default; `json` emits one object with
  every fact the human report prints, keys in this order: `master_seed`,
  `runs`, `passed`, `failed` and `skipped` (run totals over every check),
  `coverage`, `missing_coverage` (`{check, key}` pairs), `checks`,
  `failures`, `result` and `exit`. `result` is the human result line's word
  (`ok`, `FAILED` or `nothing tested`) and `exit` the code the run exits with,
  so a record read later still says whether the batch failed, an untested
  check included. A quick pass (`CHARPENTE_SIM_FIRST_RUNS`, "Finding a
  one-sided property" below) ends on one more key, `quick_pass`, as
  `{first_runs, full_runs}`, since its `result` and `exit` judged failed runs
  only; its `runs` is the runs it ran of each check. Under `--seed`, `seed`
  stands where `master_seed` does, since the replayed seed fed back as
  `--master-seed` would run another batch. It is
  followed by `inputs`, the choices `--inputs` gave in that flag's encoding,
  when the replay was given them, and `faults_off`, the axes `--faults-off`
  turned off in field order, when it was given those. Each of `checks`, in
  registry order, is `{check, status, passed, failed, skipped, distinct_inputs,
  drew_inputs, skipped_reasons, excused, read_fault_state}`: `status` is `ok`, `FAILED` or `untested`
  (under `--seed` too, where the human line says `skipped`), and
  `skipped_reasons` lists every reason, uncapped, as `{reason,
  count, first_seed, seeds}` by count descending then reason, `first_seed` being the
  seed of the reason's first run in run order and `seeds` every skipped run's
  seed, ascending by run (`first_seed` is its first), plus `detail` under `--seed`,
  the one run's own text. `excused` lists every excused absence of the
  check's runs, in run order (the same for any `--jobs`), as `{seed, ack,
  label, seq, missing}`, `[]` when none. `read_fault_state` counts the check's
  runs, failed and skipped ones too, that read fault state themselves ("The
  checkers" above: `sim.coverage()` and the fault-fired readers), 0 when none.
  A batch also writes this JSON to
  `<dir>/<package>.json` when `CHARPENTE_SIM_REPORT_DIR=<dir>` is set (set by
  `charpente verdict`); stdout is unchanged, a `--seed` replay writes nothing,
  and a write that fails exits 2, as it does where a report already is. Each of
  `failures` lists every failing run, in seed order, as `{check, seed, config, fired, outage, message, inputs, faults_off,
  first_message, not_shrunk, replays, repro}`, with `config` carrying every
  fault axis and `outage` the provider outage that opened in the run, as
  `{host, at_ns, refused}` (the opening call's virtual time and the calls
  refused after it), or `null`. A
  check's first failure is the one a batch shrinks: its `inputs` are
  `{name, value}` pairs of the shrunk run, `message` is the shrunk run's,
  `first_message` appears only when the shrunk run's message differs from the
  first failure's, if only in a number,
  `replays` counts the candidates tried and `repro` replays the shrunk run.
  With shrinking off (under `charpente test --mutants`, "The timeout follows
  the scope too" below) it is its own run instead, with `not_shrunk` saying
  why and `replays` 0; no other failure carries `not_shrunk`. Every other
  failure is its own unshrunk run: its own drawn `inputs`, `faults_off` `[]`,
  `replays` 0, no `first_message`, and a `repro` that is its seed alone.
  Seeds are hex strings. The two report different totals: the human result
  line's passed and failed count checks, and the JSON's top-level `passed`,
  `failed` and `skipped` count runs, each the sum of that field over
  `checks[]`.
- `--dir PATH` — the app crate directory to build and run sim tests from
  (default: `.`). This flag is consumed by the CLI itself; every other flag
  passes straight through to the sim binary the CLI builds and execs.

Exit codes: **0** no run of any selected check failed, every `require`d
coverage key was hit, and every selected check was tested by at least one run
(skipped runs are reported, not failed — see "Giving up" above; a green batch
says how many runs tested each check); **1** at least one run failed, a
coverage requirement went unmet, or a check tested nothing because every one of
its runs was skipped (its result line then says `FAILED`, or `nothing tested`
when no check was tested) — the batch itself completed, but something in it
was red or proved nothing. A `--seed` replay replays one run per check, not a
batch, so a skipped run there exits 0, and a quick pass judges failed runs
only, so it exits 1 for a failed run and for nothing else; **2** the batch
never got that far — a build failure, no
`tests/sim.rs` target found, an unrecognized flag, `--inputs` or
`--faults-off` without `--seed` or with a value they cannot read, a filter
matching no tests, or the sim binary failing to launch or exiting by signal. Exit code
2 means "rerun once this is fixed," not "here is a reproducible bug."

### Reading a batch

A batch prints, on stderr before any run starts, the line that names its master
seed, so a batch you kill still shows the seed that reruns it:

```text
running 4 sim checks, 256 runs each, under random injected faults (master seed 0x0000000000000001)
```

Its report, on stdout, has the shape of `cargo test`'s ("Giving up" above
shows two). Like `cargo test`'s, it closes with a line per check directly
above the result, so the last lines of the output carry every check's status
and counts beside the verdict. In order:

- **One failure block per failing check**: its first failure in seed order,
  shrunk ("Reading a failure" and "Shrinking a failure" below). The check's
  other failing runs print no block; its line counts them, and `--format json`
  lists each one.
- **A line per unmet requirement**: `sim coverage requirement failed in
  <check>: "<key>" never occurred in <n> runs`, with what to do about it. The
  `<n>` is every run of the check, and every one of them counts, failed and
  skipped runs included, so the key truly never fired.
- **The skipped runs' reasons**, under each check that skipped any, most
  frequent first and then in byte order, each with its count and the seed of
  its first run in run order, the same for any `--jobs`: `(first: --seed
  0x…)`. With `--filter <check>`, that seed replays a run that skipped for that
  reason and prints its detail. A check that
  tested nothing is headed `— never tested: every run was skipped`. A check
  with a failed run lists no reasons: its one line counts its skipped runs and
  says `--format json` lists their reasons, because its failure block above
  is what to read. A check
  lists at most eight reasons and counts the rest on one line; `\n`, `\r` and
  `\t` in a reason print as those two-character escapes, so every reason stays
  on one line. When a check tested nothing, one line follows the reasons,
  `a check that tested nothing proves nothing, so the batch fails: …`, which
  names the fixes ("Giving up" above shows it).
- **The checks that draw no inputs**, named, when any check with a tested run
  drew none: each of their runs tested the same scripted case.
- **A line per check**, in registry order: `check <name> ... <status>
  (<counts>)`. A run that passed or failed *tested* the check; a run that gave
  up was *skipped*. The status is `FAILED` when a run failed or a `require`d
  key never occurred, `untested` when no run tested the check, and `ok`
  otherwise. The counts are how many runs tested it (`52 tested`), how many
  distinct inputs those runs drew when it draws any (`203 tested over 181
  distinct inputs`, "Drawing inputs" above), how many failed when any did
  (`64 tested: 16 failed`), how many were skipped when any were (`52 tested,
  12 skipped`), and the keys that never occurred (`required "restart" never
  occurred`).
- **The excused absences**, on a line under each check that excused any:
  `  excused: <n> absence(s) of acked writes whose commits recovery cut, in <m>
  run(s) (first: --seed 0x…)`. Each is a `charpente_sim::Excused` that a check
  recorded through `Losses::excuse_absence` or `Recovered::excuse_absence`
  ("A fault-free tail for an end-of-run check" above), in a run that passed, failed or gave
  up. The platform cannot check which request a missing effect belonged to,
  so it lists every one for a reader to judge. A `--seed` replay prints each
  as `  excused: ack <i> <label> (seq <s>): <missing>` under its check line.
- **The result**: `sim result: ok` when every check line reads `ok`, `FAILED`
  when one reads `FAILED` or when one reads `untested` and another `ok`, and
  `nothing tested` when every one reads `untested`. A batch that reads `FAILED`
  or `nothing tested` exits 1. A quick pass ("Finding a one-sided property"
  below) judges failed runs only, so there an `untested` line beside an `ok`
  one reads `ok`, and only `FAILED` exits 1. The word is followed by how many
  checks passed, failed and (if any) were untested, and then how many runs
  tested each check, in the order of the check lines above it, an untested
  check as 0:
  `Runs tested per check, in the order above: 209, 251, 214 of 256.`, or
  `Runs tested: 251 of 256.` when the batch ran one check. There is no total
  across checks, because a total lets a check tested in 3 of its runs hide
  behind two tested in 250 of theirs.
- **The rerun command**: `rerun exactly this batch: charpente test --sim
  --master-seed 0x…`, with `--runs` when the batch ran another count than 256
  and `--filter` when it had one. Pasted, it prints this report again, byte
  for byte, for any `--jobs`. A batch run under `CHARPENTE_SIM_NO_SHRINK`
  ("Finding a one-sided property" below) did not shrink, and its line starts
  `CHARPENTE_SIM_NO_SHRINK=1 charpente test --sim`, so the pasted command
  does not shrink either. A quick pass's line carries
  `CHARPENTE_SIM_FIRST_RUNS=N` the same way, and its quick-pass line follows
  it.

There is no line for the faults that fired. To confirm that a fault a property
depends on actually happened, `require` its coverage key (`sim_tests! {
orders_charge_once require ["fault:outbound_refused"] }`): an unmet requirement
fails the check, and its line names the key. That makes "the refused reply was
exercised" a claim the batch checks rather than a number someone has to read.

The human report is for reading, not parsing: read `--format json` in a
program.

### Reading a failure, replaying its seed

A human-format failure looks like this (a pinned test in `charpente-sim`'s
harness holds its shape, these lines in this order):

```text
sim failure in receipts_exactly_once: exactly-once violated: hits 2, done 1 for key 3
  seed:   0x8bee1752811ae873
  fired:  fault:dir-entry: 3, restart: 7
  inputs: key=3, order=[1, 0]
  shrunk: 3 inputs to 2, 2 faults off, in 87 replays
  before shrinking: exactly-once violated: key 812 was acked and never done
  repro:  charpente test --sim --filter receipts_exactly_once --seed 0x8bee1752811ae873 --inputs 03c801 --faults-off bit_flip,read_error
```

This is a check's first failure in the batch, shrunk ("Shrinking a failure"
below): every line but `before shrinking:` describes the smallest run the harness found
that still fails the check, and `repro:` replays exactly that run. Each line,
in order:

- The first line is that run's own `Err` message (or an absorbed panic
  payload) — the actual claim that failed.
- `seed` is the one `u64` that determined this entire run: virtual
  time, every entropy draw, the fault matrix's decisions and, unless the
  repro passes `--inputs`, every `sim.input()` draw.
- `fired` is what ACTUALLY happened: the run's coverage map, every
  fault and event that really occurred, with counts. This is the line to
  reason from. A high probability whose key is absent here never fired, and
  an explanation resting on it is wrong. `fired: nothing` is a real and
  valuable answer — it means no injected fault was involved and the failure
  is a plain bug. (This line exists because it once did not: a durability
  finding was attributed to `dir_entry_loss: 0.477` by three separate
  readers, none of whom could have known whether that axis fired, because
  the failure path discarded coverage entirely — docs/LEDGER.md 2026-09-07.)
- `outage`, which this run did not have, comes after `fired:` when a provider
  outage opened in the run (below).
- `inputs` is every `sim.input()` draw the run made, by name, in draw order
  ("Drawing inputs" above). A run that drew nothing has no `inputs:` line.
- `shrunk` says what shrinking changed, and then how many runs it replayed
  (`in 87 replays`, `in 1 replay`). First the inputs. When the shrunk run
  drew another number of them than the first failure, it gives both counts,
  as the `inputs:` line lists them (`3 inputs to 2`); the shrunk run can draw
  more than the first, since a fault turned off can let a loop run longer.
  When it drew as many, it names each input whose value changed, from the
  first failure's value to the shrunk run's (`orders 71 to 48`), or counts
  them (`3 inputs changed`) when more than two changed or the names at the
  same places differ. Then how many fault axes it turned off
  (`2 faults off`), which `repro:`'s `--faults-off` names. Either part is left
  out when nothing in it changed, and a shrink that changed neither, lowering
  only choices that drew the same inputs, says
  `the same inputs from smaller choices`.
  `shrunk: nothing smaller fails, in N replays` means no smaller run failed
  the check, so the block is the first failure's own and its repro is the seed
  alone.
- `before shrinking` is the first failure's message, printed only when the
  shrunk run failed the check with another failure: the two messages still
  differ once every run of digits in each reads as one `#`. A shrink that only
  lowered an id, a count or a key found the failure the batch first found, so
  the line is left out; `--format json`'s `first_message` keeps the first
  message whenever the two differ at all. Here the first failure was a receipt
  never done and the shrunk one a receipt hit twice and done once, so it
  prints (a slipped shrink, below).
- `repro` is not advice, it **is** the reproduction: paste that exact line
  and the same run happens again, byte for byte. `--seed` replays a literal
  seed; `--inputs` appears only when the shrunk run's choices are not the
  ones the seed draws, and `--faults-off` only when it turned axes off (both
  above). There is no separate "figure out how to reproduce this" step —
  the failure message already did that work. Replaying it prints the same
  block without `shrunk:` and `before shrinking:`, since a replay is one run and shrinks
  nothing.

A run in which a provider outage opened ("The outside world: remote models",
above) says which call it opened on, when, what became of that call and how many
it refused after it. `fired:` counts refusals, and a count does not say which
call is in doubt. The line has two forms:

<!-- pinned -->
```text
  outage: <host>'s call <n>, <t> s into the run, reached it and its reply was lost; it then refused <k> calls in <length> s. That call may have been applied: send its work again only under the same key (GUIDE §8, "Reading a failure")
  outage: <host> refused its call <n>, <t> s into the run, and <k> more calls in <length> s. A job can run out of attempts in an outage: do what it still owes in on_dead (GUIDE §8, "Reading a failure")
```

In the first, the remote handled that call and the app does not know it. A job
refused from then on goes Dead with its effect done. So "charged twice" means
the work went out again under another key: re-issue it from `on_dead` under the
dead job's (`tx.reissue_after`, §6 "Re-issuing a dead job"), or send an id of
the effect itself, such as the invoice's, as the key. And a hook that reads Dead
as "never charged" tells a charged customer the wrong thing. In the second, no
call that the outage refused was applied. If the check says that something never
happened, the job may have died owing it: `on_dead` is where the app settles
that, or puts on record that nothing is owed.

The check's other failures in the batch print no block: its check line counts
them (`64 tested: 16 failed`), and `--format json` lists each one, unshrunk,
with a repro that is its seed alone.

The same discipline extends outward: `run_universes!`/`run_universes_swarm!`
(the frozen internal-suite macros the platform's own tests use) and
`charpente test --sim` share one seed→behavior mapping, except that only
`charpente test --sim` samples the clock axes. So `CHARPENTE_SEED=0x… cargo
test -p <pkg> --test <file>` and `charpente test --sim --seed 0x…` are the
same idea at two different layers, each replaying its own layer's run: a
failure's seed is always enough, on its own, to see the exact same run
again.

### Shrinking a failure

A failing run usually carries more than its bug: inputs that play no part, and
fault axes that were on but did nothing to it. So the harness replays the first
failure of each check with smaller choices and fewer faults, and keeps each
smaller run that still fails the same check. The last one it keeps is the run
the block shows. The rule is the same for every check.

It shrinks the recorded choice sequence, not the values (Hypothesis's approach):
each choice is the one its draw used, so a smaller choice is a smaller, simpler
value (`lo`, the first item, the identity order), and a draw past the end of
the choices reads 0. Its passes run in rounds, repeated until a whole round
keeps nothing:

1. delete chunks of the choices, 8, 4, 2 and then 1 long, from the end toward
   the start, and then whole items, last first. An item is the choices from
   one draw to the next draw of the same name, when that is two or more
   choices: an item drawn as a template, an acquirer and a target comes out
   in one step, where a cut that is not a whole item shifts every later draw
   and the run usually passes. So give the draws that make up an item the
   same names each time, as a loop does, and end the loop on a drawn "more"
   rather than a drawn count ("Drawing inputs" above);
2. set each choice to 0;
3. search each choice down toward 0 (galloping up from 1, then bisecting), so a
   small value that fails is found even when the values between it and the
   recorded choice pass;
4. turn off each fault axis that is on, one at a time, in `FaultConfig` field
   order. An axis is on when it could fire: a clock axis whose chance is 0 is
   off whatever its size, so `--faults-off` never lists it;
5. lower equal choices together: for each nonzero value two or more choices
   hold, set all of them to 0 and then search them down toward 0 as one value,
   so a failure that needs the same entity drawn twice (the same lab, the same
   product) reaches the lowest one, where lowering either draw alone makes the
   two differ and passes. Then, only in a round where everything before kept
   nothing, an axis turned off counting as a keep, each pair of those choices
   the same way, for a value that also sits where the failure does not need
   it. A whole group costs one candidate and a search, as cheap as passes 2
   and 3, so whole groups are tried in every round, right after pass 4. The
   pairs wait because k equal choices make k(k-1)/2 of them, enough to spend
   the whole budget: run while the other passes can still shrink the run,
   they could leave on fault axes the failure does not need, or inputs larger
   than it needs. Waiting costs a whole round of the other passes first, so
   among many choices the budget can run out before a needed pair is tried;
   the shrunk run then still fails the check and replays, with more draws
   than it needs.

A round that keeps nothing ends the shrink on a local minimum: no step of these
passes shrinks the run and still fails. They do not search every smaller run,
so a smaller one that fails the check can still exist. A shrink that spends its
budget (below) ends where the budget ran out, which can be short of a local
minimum.

A provider outage is turned off whole or left as it was drawn. It opens at the
host's nth call, so it moves with every input and every fault that changes how
many calls come before it. A failure that needs an outage at call 40 shrinks to
a run that still makes 40 calls, and an axis that only caused retries can stay
on. Half of the drawn outages open at call 1 and keep nothing extra. The
block's `outage:` line says which call it was.

A candidate is kept when the same check fails, with any message. One that
passes or gives up is not kept, so a clock axis whose removal turns the failure
into a clock-excused skip stays on. A smaller input can move where faults land,
and a fault turned off can change how many inputs a run draws (a retry loop that
no longer retries). Neither breaks anything, because the harness judges a
candidate only by replaying it, exactly as the printed repro does.

Shrinking runs on the first failure of each check in seed order, never in
completion order, and each shrink depends only on its check, seed and first
failure. Its budget is 500 replays, counted rather than timed, so the block is
identical for any `--jobs` and on any machine. A shrink that spends the budget
stops with the smallest run found so far. Those replays run one after another,
so a check's shrink can take several times as long as the batch that found it;
under `charpente test --mutants` the harness does not shrink at all ("The
timeout follows the scope too", below). A workload that panics prints the
panic's message on stderr each time a shrink replay panics; the report itself is
on stdout, written once every shrink has finished.

**A slipped shrink.** Any failure of the same check counts, so the shrunk run
can fail it for another reason than the first did. The headline is then the
shrunk run's own message, `before shrinking:` keeps the original, and `repro:` replays the
shrunk run. A message that changed only in its numbers is not another reason,
so it prints no `before shrinking:`. The original is the seed alone: drop
`--inputs` and `--faults-off` from the repro. When the two messages name different bugs, fix the one the
repro shows, then rerun the batch.

### Re-basing a pinned property: `CHARPENTE_BASE_SEED`

Some properties fix their base seed (`run_universes_swarm_with!(BASE, N, …)`)
so their `floor:` rates have a stable denominator. That is right for a rate and
wrong for a correctness claim: a fixed base means the property only ever
examines the same N runs, while a green run reads as though it examined
the space.

`CHARPENTE_BASE_SEED=0x… cargo test -p <pkg> --test <file>` re-bases every
pinned property in that binary, so the claim "this property holds" can actually
be tested rather than assumed:

```text
charpente-sim [realtime]: re-basing 0x000000002eb20001 -> 0x00000000a11ce001 under
  CHARPENTE_BASE_SEED — coverage requirements, floors and ceilings skipped (they
  are rates measured at the pinned base)
```

Like `CHARPENTE_SEED`, it takes hex with or without `0x`, and `_` separators
are ignored, so a base copied from the source as written (`0x2EB2_5A10`) works
as is; a value that is not hex panics naming the variable it was read from.

Floors, ceilings and `require:` keys are skipped under the override, for the
reason the floor's own panic text gives: they are rates measured AT a base, so
evaluating them somewhere else compares against a denominator that was never
taken there.
What the mode tests is the property's own assertions, which are untouched.

**A correctness oracle should pass at every base.** If it passes at its pinned
base and fails at others, it is not flaky — it is failing, and the pinned base
is hiding it. Two realtime properties were found exactly that way
(docs/LEDGER.md 2026-09-07).

One caveat worth knowing before you chase a floor panic: an IO call consumes RNG
draws, so changing *where* an IO operation happens inside code a property never
names reshuffles every run at a pinned base. Floors move for that reason far
more often than they move because an oracle decayed.

So a floor that falls after such a change is re-measured, not defended and not
quietly lowered. Run the property before and after the change at the same ten or
more fresh bases (`CHARPENTE_BASE_SEED`) and compare the key's mean. It has
decayed if the after-mean sits more than one Welch standard error below the
before-mean, where that error is `sqrt(sd_before²/n_before + sd_after²/n_after)`
over the per-base counts. Within one standard error, the floor is re-set to its
new exact count at its pinned base, with both distributions recorded; beyond
it, the fall is the finding. A base where either binary fails on an unrelated,
named bug is left out of both sides, and the record says which. One standard
error is deliberately strict: pure noise crosses it roughly a sixth to a quarter
of the time, which errs toward stopping to look.

A cap that rises after such a change asks a different question, because a
give-up is not a lost verdict when the same run used to pass having
checked nothing. So judge the rise by the verdicts the property reached, over
the same ten or more fresh bases: count its passes that covered its reach key
(the key its `floor:` counts), and beside them its vacuous passes (runs
that passed without covering that key). A cap may rise only if the passes
covering the reach key did not fall by more than one Welch standard error.
Then the new give-ups replaced vacuous passes, not verdicts, and the cap is
re-set by its own convention, with both distributions recorded. If those
passes fell by more than one standard error, the rise is the finding. Neither
the reach key's own count nor the vacuous passes can decide it alone: 20 more
give-ups beside 1 fewer vacuous pass means 19 passes that checked something
became give-ups. A pinned cap can read the same
number on both binaries while the rate behind it moved, so the test runs
whenever the change could have moved it, not only when the pinned count did.
That is also why every capped property floors its reach key: without one, the
next change that costs it reach passes with every cap still met.

At a pinned base both bounds are exact counts. At an ambient base, where the
counts move batch to batch, both are margins over ten or more fresh batches.

An ambient give-up cap is the larger of two numbers:
- twice the largest fresh-batch count;
- the smallest k with P(Poisson(lambda) > k) < 1e-4, where
  lambda = n x U(x) / N. Here n is the runs in one batch, N the runs
  over all the fresh batches, and x the give-ups among them. U(x) is the exact
  one-sided 95% Poisson upper bound for x: 2.996 for x = 0, 4.744 for 1, and
  6.296 for 2.

The second number matters where give-ups are rare. When no batch gave up,
twice the largest count is 0, which one legitimately exhausted run fails.
When one batch gave up once, it is 2, which a healthy batch fails about once
in eighty. Where counts are large the first number is the larger, and the
second only confirms it.

Two worked examples for the WAL fault matrix, whose 10 fresh batches of
n = 512 make N = 5,120:
- **x = 0**, as measured. lambda = 512 x 2.996 / 5,120 = 0.30. P(> 3) is
  2.6e-4 and P(> 4) is 1.6e-5, so k = 4, and the cap is max(0, 4) = 4.
- **x = 1**, as ten bases including 0x9E7C000A would have read: one batch gave
  up once. lambda = 512 x 4.744 / 5,120 = 0.47. P(> 4) is 1.4e-4 and P(> 5) is
  1.1e-5, so k = 5, and the cap is max(2, 5) = 5, not 2.

An ambient reach floor is the mean less four standard deviations. That flakes
about once in thirty thousand batches if the counts are near normal, and fails
any batch that falls further. So an ambient floor catches a collapse, not a
drift. Kernel exactly-once's `job:done` spreads by about 4% of its mean (sd
19.1 on 485.2), so its floor sits about 16% below the mean. A fall half that size trips about one batch in
forty, which a change can pass by luck. The before-and-after comparison above
is the instrument that sees a move that small, so it runs whenever a change
could move an ambient floor's rate, as it does for a cap, and not only when a
batch goes red.

The directory barrier used to be the worst offender, because `sync_dir` is the
call a *durability* fix is most likely to add — one such fix moved floors in
three separate files in a single day. It now draws from its own fault stream, so
adding or relocating a barrier perturbs nothing else. A file sync with nothing
to flush is the other exception: it cannot fail and draws no fault, so syncing a
file that is already durable moves no roll. That is the shape most durability
fixes take after a power cycle. It still counts as a disk operation, so it
ticks an armed crash countdown and advances virtual time. No other IO call has
either treatment, so the caveat above still holds for the rest of them.

### Finding a one-sided property: `charpente test --mutants`

A green suite tells you your properties passed. It does not tell you they would
have **failed** if the code stopped working. A property that asserts something
true whether or not your job ran is *one-sided*: it costs time, reports success,
and is not evidence about anything.

This is not hypothetical. A helpdesk app built on charpente shipped five such
properties — deleting its entire SLA sweep loop left the suite green.

The instrument answers one question: **if this code did nothing, would anything
go red?** It runs your suite repeatedly against deliberately broken copies of
your source (patched in a scratch directory — nothing about the mutation touches
your tree or ships), and a mutant that survives is a gap in your oracles.

It asks that question only where cargo-mutants can build a broken copy. The
tool replaces a function's whole body with a value of its return type; swaps
operators (`<` for `<=`, `+` for `-`, `&&` for `||`); deletes a match arm when
a `_` arm would catch what it matched, and replaces a match guard with `true`
or `false`; deletes a unary `!` or `-`; and deletes a field from a struct
literal that fills the rest with `..Default::default()`. It never deletes a
statement. A body replacement needs a value of the return type that the tool can
build: `()`, `Ok(())`, `0`, `true`, a `Default::default()`. So a function that
returns a type with no `Default`, a `std::cmp::Reverse`, or an id type gets no
body replacement that compiles (the one the tool writes reads `unviable`,
below), and a handler whose whole effect is its writes keeps them in every
mutant. Some functions get no mutant at all: a method named `new` that returns
`Self`, a function with an empty body, and anything inside a macro such as
`assert!`. Such a function is absent from the run's record, so the verb can
neither measure it nor name it as untested; a constructor whose validation is
an `assert!` is invisible to the instrument. Check those writes and that
validation in a property, and delete them by hand to watch a check go red.

```
charpente test --mutants --file src/jobs.rs --test-package myapp
```

`--test-package` names your app's package, so your own tests judge the mutants
(outside charpente's own repository it is required, as `--file` is: when
either is missing, the verb exits 2 before running anything, naming the
missing flags and your package; "Scope is part of the claim", below). This
repository runs the verb through `scripts/mutants.sh`, its own wrapper for its
own crates, which does not ship.

A mutant reported **MISSED** is the finding. Worked example, from this repo's own
fixture app — one job whose whole effect is a counter bump, and two properties
that drive it identically and differ only in what they assert:

```
$ charpente test --mutants --file crates/sim-fixture/src/lib.rs \
    --re 'BumpCounter::run.*Ok' --test-package sim-fixture \
    --property counter_bump_job_leaves_the_row_readable
…
mutants: each mutant's verdict, and the pass that decided it:
  MISSED   crates/sim-fixture/src/lib.rs:40:9: replace BumpCounter::run -> Result<(), JobError> with Ok(()) (pass 2)
mutants: 1 total — 0 caught, 1 missed, 0 unviable, 0 timed out
  1 MISSED, judged by "counter_bump_job_leaves_the_row_readable" ALONE: that property
  runs, reaches a verdict, and does not notice this change — it is ONE-SIDED with
  respect to the mutated code, and would pass just the same if the code were deleted.
  Fix: assert the EFFECT the mutated code produces (a value that differs when it does
  not run), not merely that the surrounding state is still readable. The surviving
  diff is in the run directory.
  two passes on master seed 0x151da62aeec8e187: pass 1 judged every mutant on the first 32 runs of each sim check, failed runs only unless that is the check's full count, and pass 2 judged the 1 it did not catch at the full count
rerun exactly this mutation run: charpente test --mutants --file crates/sim-fixture/src/lib.rs --re 'BumpCounter::run.*Ok' --test-package sim-fixture --property counter_bump_job_leaves_the_row_readable --master-seed 0x151da62aeec8e187
```

cargo-mutants' own lines pass through above the report (cut here at `…`), one
pass's after another, with the verb's lines saying which pass they belong to.
The report is the verb's: each mutant with its verdict and the pass that
decided it, the summary, a MISSED or TIMED OUT paragraph, the functions no
viable mutant measured (below), the passes and the master seed, and the
command that reruns the run (two passes and the seed, below). When it derives
`--timeout` it prints its timing line first (below). The verb holds the output
of its own `cargo test` runs and prints it only when a run is red, so before
each one it prints a line naming it,
``mutants: running `cargo test …` <what for>; its output shows only if it fails``.
The run directory is cargo-mutants' own per-mutant record, at
`target/charpente-mutants/mutants.out/` under the directory the verb ran in
(`--dir`, default `.`): `outcomes.json`; `caught.txt`, `missed.txt`,
`timeout.txt` and `unviable.txt`, one mutant per line; and `diff/`, one patch
per mutant named by its file, line and column, where a MISSED mutant's
surviving diff is. The previous record moves to `mutants.out.old`, so after a
pass 2 `mutants.out` holds pass 2's record, with the mutants pass 1 caught or
found unviable listed in `previously_caught.txt`, and `mutants.out.old` holds
pass 1's. Both sit under `target/`, which the scaffold's `.gitignore` leaves
out of the repository.

The verb builds where nothing else does, whatever `CARGO_TARGET_DIR` or a cargo
config's `build.target-dir` or `build.build-dir` says: each mutant in its copy's
own `target/`, and the unmutated tests it runs itself in
`<cargo's target directory>/charpente-mutants/build/<key>`, the key taken from
the workspace root's path. In a directory that copies or checkouts share, one's
tests can run another's build ("Accepting a change: charpente verdict", below,
says why). So a checkout's first run compiles its dependencies once more.

Every mutant must also prove its build. cargo-mutants' log of a mutant has a
line from cargo for each crate, `Compiling` or `Fresh`, and the mutated crate's
must be `Compiling`. A `Fresh` build is one that cargo found: it may be another
mutant's or another checkout's, and a mutant judged on it can read as caught. So
one such mutant, or one whose log does not say, ends the run with exit 2, naming
the mutant, its log and what to look for, and gives no verdict on any mutant.
The same goes for each pass's unmutated baseline. It is the whole run because,
where jobs share a directory, one can also overwrite another's build after it
was compiled and before its tests start, which no log shows. A mutant in a crate
that no test package builds has no build to mix up, and the report names the
crate, since no test runs a mutant there. If your `.cargo/mutants.toml` sets
`test_tool = "nextest"`, cargo's lines name only what it compiled, so such a
mutant ends the run as well. The error names the three ways out: leave the
crate's files out of `--file`, name a `--test-package` that depends on it, or
take that line out of `.cargo/mutants.toml`.

The same mutant, judged by the honest sibling, is **CAUGHT**:

```
$ charpente test --mutants … --property counter_bump_job_changes_the_row --master-seed 0x151da62aeec8e187
…
mutants: pass 1 caught every viable mutant, so pass 2 has none to judge
mutants: each mutant's verdict, and the pass that decided it:
  caught   crates/sim-fixture/src/lib.rs:40:9: replace BumpCounter::run -> Result<(), JobError> with Ok(()) (pass 1)
mutants: 1 total — 1 caught, 0 missed, 0 unviable, 0 timed out
  two passes on master seed 0x151da62aeec8e187: pass 1 judged every mutant on the first 32 runs of each sim check, failed runs only unless that is the check's full count, and it caught every viable one, so pass 2 had none to judge
rerun exactly this mutation run: charpente test --mutants --file crates/sim-fixture/src/lib.rs --re 'BumpCounter::run.*Ok' --test-package sim-fixture --property counter_bump_job_changes_the_row --master-seed 0x151da62aeec8e187
```

Both properties ran 256 runs and reached ~147 verdicts each, so neither
result is an artifact of a property that never executed. The only difference is
the assertion: one checks the row is still *readable*, the other checks it now
reads `hits = 2`.

**Scope is part of the claim, and this is the part that misleads.** A mutant is
reported CAUGHT if *any* test in scope fails, so one honest sibling hides every
one-sided property beside it. `--property NAME` judges the mutants by a single
property — that is how you ask whether *that* property earns its place.
Similarly `--test-package` decides which packages' suites are allowed to run;
without this, inside charpente's own repository, the verb judges every mutant
with `charpente-core` and `charpente-sim`'s tests — the default target set's
oracles — so a `--file` in any other crate must name its own package here, or
its mutants are judged by suites that never exercise them and all report
MISSED.

**Two results that are not findings.** `unviable` means the mutant did not
compile. Sometimes your types rejected a plausible bug, which is the
compile-time contract doing its job; often the tool could not build a value of
the return type (`Default::default()` for a type with no `Default`), and then
nothing was tested. A function whose every mutant was unviable is **untested**:
the run says nothing about it either way. The verb names each one below its
summary, grouped by file, and like an untested sim check it does not fail the
run on its own:

```text
mutants: 82 total — 59 caught, 0 missed, 23 unviable, 0 timed out
  12 functions had no viable mutant, so this run says nothing about them (untested):
    src/lib.rs
      Prices::lowest
      submit_report
    src/merge.rs
      latest
      lowest
  To measure one, give its return type a value cargo-mutants can build, such as a derived Default, or check its effect in a property (GUIDE §8 "Finding a one-sided property").
```

(The list is cut here; the run named all twelve.) To measure such a function,
give its return type a value the tool can build, such as a derived `Default` or
a plain tuple, or check its effect in a property. A property alone does not
make the verb measure the function, so the next run names it again: what
proves the property is the hand deletion above, deleting the effect and
watching a check go red. `timed out` means the run did
**not resolve**: it is not a catch, and the verb will not let it read as one.

The timeout follows the scope too. cargo-mutants times its own baseline over
one package, the mutated file's, while every mutant runs all the packages in
`--test-package`. So whenever those differ (two or more test packages, or one
that is not the `--file`s' package) and no `--timeout` is given, the verb first
times one `cargo test` over the test set, passes five times that as the
timeout, and prints both numbers:

```text
mutants: `cargo test` over charpente-core, charpente-sim took 8.6 s of wall time; that is what each mutant runs, and cargo-mutants' own baseline times only the mutated file's package, so the verb is passing --timeout 44 (5x)
```

Under `--property` each mutant runs that one sim property, less than the set
that was timed, so the line says the time is an upper bound on a mutant's run
instead. In a run of two passes (below) each pass gets its own timeout, timed
under that pass's variables: pass 1's line starts `mutants: pass 1: ` and times
the set at pass 1's run count, and pass 2's starts `mutants: pass 2: ` and is
the full-count run the verb makes before either pass, which runs what each
pass-2 mutant runs, `--property` included. An explicit `--timeout SECS` skips
the timing runs and is passed to every pass as given; the full-count run still
happens, since it judges the baseline.

A caught mutant is a red batch, and a red batch normally shrinks each failing
check's first failure, up to 500 replays one after another ("Shrinking a
failure" above). That can cost several times the green baseline, more than any
timeout derived from it. So the verb sets `CHARPENTE_SIM_NO_SHRINK=1` on
cargo-mutants and on its own `cargo test` runs, and every test binary they run
inherits it. `sim_tests!` reads it once at startup; set to any non-empty value, it turns
shrinking off, and a failing check prints its first failure as it ran:

```text
  shrunk: skipped, because CHARPENTE_SIM_NO_SHRINK is set (charpente test --mutants sets it: a mutant needs only red or green); this is the first failure as it ran
```

Its `repro:` replays that run, `--format json` gives it `"replays":0` and
`"not_shrunk":"CHARPENTE_SIM_NO_SHRINK is set"`, and every run and verdict is
the one a plain batch reaches. The batch's rerun line starts
`CHARPENTE_SIM_NO_SHRINK=1 charpente test --sim …`, so pasted from a mutant's
log it prints that report again. A caught mutant then costs at most about its green
baseline: no shrink is added, so cargo-mutants' own five-times timeout holds for an app
(`--file src/… --test-package <app>`), and so does the verb's derived one. It
is an environment variable rather than a harness flag because a test set can
mix your sim with libtest binaries, which refuse a flag they do not know. A
test of yours that spawns a sim inherits it under `--mutants` too, with the
three variables below; "Two passes" says which to remove.

One failed run catches a mutant, and the runs left can only repeat it. So the
verb also sets `CHARPENTE_SIM_STOP_AT_FAILURE=1` on cargo-mutants, and on
none of its own `cargo test` runs: the unmutated app runs every run whatever
fails. Set to any non-empty value, it stops a batch at its first failed run.
The batch takes each check's first run in turn, then each check's second, and
"first" is in that order whatever `--jobs` is: every run before the failed one
is run to its end, and none after it is waited for. It exits 1 and prints that
run's failure block, where it stopped, and the command that runs the whole
batch. It prints no line per check and no counts, since a check with runs left
was not judged:

<!-- pinned -->
```text
sim result: FAILED, stopped at the batch's first failed run, run <n> of <runs> of <check>, because CHARPENTE_SIM_STOP_AT_FAILURE is set (charpente test --mutants sets it: one failed run catches a mutant). No later run is reported.
run the whole batch: <command>
```

A batch with no failed run is the whole batch, `require` and untested checks
judged as ever. So is one whose record is read, `--format json` or
`CHARPENTE_SIM_REPORT_DIR` (below): it never stops early.

**This changes what the verb reports for one kind of mutant**, one that makes a
run fail and a later run hang. Up to 0.8.0 each pass ran its whole batch, so
the hang made it `TIMEOUT` and the verb exited 1. Now it is caught, and a run
with nothing else uncaught exits 0: a check did fail on it, and the printed
seed replays that failure. A mutant that hangs a run before any run fails is
still `TIMEOUT`, and a timeout is still not a catch.

`sim_tests!` reads two more variables at startup, for the same reason, and
exits 2 naming the variable when it cannot read one. Each is unset when
empty, and a `--seed` replay ignores both, and the one above: it runs its one
seed.
`CHARPENTE_SIM_MASTER_SEED=0x…` is the batch's master seed when
`--master-seed` is not given (the flag wins), so every test binary a run
starts judges the same runs. `CHARPENTE_SIM_FIRST_RUNS=N`, a number of 1 or
more, makes the batch a quick pass when N is below `--runs`; at or above it,
every seed runs, and the batch is a full one, judged as one, with no
quick-pass line. A quick pass derives every check's seeds for the
full `--runs` count, as a full batch does, and runs only the first N of each,
so its runs are a prefix of the full batch's for every check; `--runs N`
would give every check after the first other seeds. A quick pass judges
failed runs only: it exits 1 when a run failed and 0 otherwise, since a
`require` and a check that tested nothing depend on how many runs there were.
It shrinks as a batch does unless `CHARPENTE_SIM_NO_SHRINK` is set too. Its
rerun line starts `CHARPENTE_SIM_FIRST_RUNS=N`, and its last line says what
it left to the full count:

<!-- pinned -->
```text
quick pass: the first <n> of each check's <runs> runs, failed runs judged only — coverage and untested checks are judged at the full count
```

**Two passes over an app, on one master seed.** The verb uses both
variables. When a `--test-package` has a `sim_tests!` harness (a `[[test]]`
named `sim` with `harness = false`, as `charpente new` writes it), the run is
two passes. Pass 1 judges every mutant with `CHARPENTE_SIM_FIRST_RUNS=32`
(`--first-runs N` sets another count), so only a failed run counts, and a
mutant that one of those runs notices is judged on them alone. Pass 2 judges
at the full count only the mutants pass 1 missed or timed out: cargo-mutants'
`--iterate` skips the ones pass 1's record lists as caught or unviable. A
quick pass's runs are a prefix of the full count's for every check, so a run
that fails in pass 1 fails at the full count too, and every mutant pass 1 did
not catch gets the full count in pass 2. Each mutant's verdict is therefore
the one a single full pass gives. A pass 2 that does not add up
with pass 1, because it judged another set of mutants than pass 1 left or
called one that pass 1 built unviable, makes the verb exit 2 rather than mix
two runs' verdicts: rerun with the same `--master-seed`. Before either pass
the verb runs `cargo test` over the test set once at the full count (with
`--property`'s filter when it is given). That run is the baseline pass 2
judges against. An unmet `require` or a check that tested nothing makes it
red, and the verb exits 2 before any mutant runs, even when pass 1 leaves pass
2 nothing to judge. A test package with no `sim_tests!` harness, such as
charpente's own `run_universes!` suites, which write their run counts in
source, runs in full in both passes, and the report names it. When no test
package has the harness, the run is one full pass.

Each pass starts with cargo-mutants' own run of the unmutated tests, in the
scratch copy it mutates, and a red one makes the verb exit 2. Pass 2's is not a
repeat of pass 1's: a mutant can leave a file or a port behind, and a service
your tests need can stop. From then on every test fails whatever is mutated, and
without that run every mutant pass 2 judges would read as caught.

Every process the verb starts gets the run's master seed as
`CHARPENTE_SIM_MASTER_SEED`: `--master-seed 0x…` if you give one, else one it
draws and prints first. Every sim batch in both passes derives its runs from
that seed, and so does the rerun. The report ends on the passes, the seed and the command that
repeats the run. From this repository's exactness test, whose fixture holds one
mutant every run catches, one that only a run past the 32nd catches, and one
that only an unmet `require` catches:

```text
mutants: each mutant's verdict, and the pass that decided it:
  caught   src/lib.rs:11:5: replace mark_every_run with () (pass 1)
  caught   src/lib.rs:16:5: replace mark_in_band with () (pass 2)
  caught   src/lib.rs:21:5: replace mark_covered with () (pass 2)
mutants: 3 total — 3 caught, 0 missed, 0 unviable, 0 timed out
  two passes on master seed 0x3: pass 1 judged every mutant on the first 32 runs of each sim check, failed runs only unless that is the check's full count, and pass 2 judged the 2 it did not catch at the full count
rerun exactly this mutation run: charpente test --mutants --file src/lib.rs --test-package exact --first-runs 32 --master-seed 0x3
```

At `--first-runs 256`, the full count, pass 1 of the same run catches all
three, and each verdict is the same. The report's other closing lines name
the test packages judged at the full count, and end a run of one pass:

<!-- pinned -->
```text
  judged at the full count in both passes, with no sim_tests! harness to take a quick pass: <packages>
  one full pass on master seed <seed>: no test package has a sim_tests! harness to take a quick pass (<packages>)
rerun exactly this mutation run: charpente test --mutants <flags> --master-seed <seed>
```

A value in the rerun line that a shell would split or expand, such as a
`--re` holding `.*`, is single-quoted. A test of yours that spawns a sim and
asserts on its exit code, its output or its shrink inherits all four variables
under `--mutants`. Under pass 1's `CHARPENTE_SIM_FIRST_RUNS` an unmet `require` or
a check that tested nothing exits 0. Remove them from the child's environment
(`Command::env_remove("CHARPENTE_SIM_NO_SHRINK")`, and the same for
`CHARPENTE_SIM_STOP_AT_FAILURE`, `CHARPENTE_SIM_MASTER_SEED` and
`CHARPENTE_SIM_FIRST_RUNS`), as charpente's own CLI tests do. `charpente verdict` (below) also sets `CHARPENTE_SIM_REPORT_DIR`
on its baseline, and a child batch that kept it would write its own report over
the verdict's: remove that one too.

**It is not part of `cargo test`.** Every mutant is a rebuild plus a test run,
so this is an on-demand instrument like the edge harness below, not something
your inner loop pays for. Scope it at a file or a function (`--file`, `--re`)
rather than turning it loose on a whole workspace. One kind of mutant gets past
`--re`: cargo-mutants 27.1.0 deletes each field of a struct literal that ends in
a `..base`, in every file it reads, whatever `--re` says. The report names those
beside the ones you asked for, and they count like any other. If they are all
the run tested, it measured nothing you asked for and exits 2. To ask for one,
give its name or a part of it word for word, such as `--re 'delete field a'`: the
verb can't tell whether a pattern matches it. It needs the pinned tool:
`cargo install cargo-mutants --version 27.1.0 --locked`. The verb checks for it
(`cargo mutants --version`) before its own test runs, so a machine without it
exits 2 with that install line rather than after them.

Four failures of cargo-mutants' unmutated baseline are named instead of left to a
generic "baseline was not green". cargo-mutants builds in a scratch copy of the
workspace under the temp dir, and 27.1.0 rewrites a relative `path` only in
`[dependencies]`, `[replace]` and `[patch]`. So before the install check the verb
reads every workspace member's `[dev-dependencies]`, `[build-dependencies]` and
`[target.*.…-dependencies]` tables, under either spelling cargo reads (the
underscore one, `[dev_dependencies]`, included), and a relative `path` that
points outside the workspace root exits 2 naming the manifest, the table as the
manifest spells it and the dependency; give it an absolute path, or move it
under `[patch.crates-io]`. A baseline whose log says `No space left on device`
names the temp dir and `TMPDIR`: point `TMPDIR` at a disk with room for a full
build of the workspace. And a baseline red because a sim check tested nothing
(an untested check fails the batch, "Giving up" above) names that check: fix
its setup so runs reach it, or scope `--property` to a check that runs. The
verb names it the same way when its own `cargo test` is the baseline that
went red, the timing run or the full-count run before two passes, and prints
that run's output above the error. And a baseline that timed out at the pass's
own `--timeout` names that timeout: cargo-mutants bounds its baseline by it and
runs the baseline over the mutated file's own package, which a timeout the verb
derived from the test set need not cover (a `--file` in one crate judged by
another crate's tests). Pass a larger `--timeout`, or a `--test-package` set
that includes the `--file`'s own package.

### Accepting a change: `charpente verdict`

`charpente test --sim` and `charpente test --mutants` are the inner loop.
`charpente verdict` is the run a change is accepted on, by someone who does not
read the code: one command judges the app whole and writes one record of what
it judged, how, and every place nothing judged. The record is green only when
each of those places is argued.

```text
git add -A && git commit -m "the change"
charpente verdict
```

**Commit the app first.** The record names the source by a hash of the files
`cargo package --list` gives for each package, and cargo lists them through git:
the files a re-checker checks out, without `.git/`, ignored files such as
`./data`, or an earlier record. A package whose `Cargo.toml` git does not track
is refused by name, and so are a missing `Cargo.lock` and one that does not
match the manifests, since every build the verdict runs is `--locked`. A git
that is not on `PATH`, or that refuses a checkout another user owns ("dubious
ownership", common in a container's CI), is named with its own fix and git's
own words.

**What it judges.** The app is the package at `--dir` (default `.`) and every
path dependency of it in the same workspace, so logic moved into a sibling
crate is judged with it. Run from a workspace's root manifest, the verdict
refuses and names the members to pick from. A verdict judges an app, never
charpente, so a package named like one of charpente's own crates that the app
builds from a path, a member or not, is an `unmutated` hole named by its
directory relative to the workspace root (line 0, `<name>, built from a path,
so no oracle of this verdict judges it`), which `[[file]] path = "<dir>"`
argues: this repo's fixtures argue charpente's crates, which charpente's own
suites judge. One that comes from git or another registry is the same hole,
named by its source (line 0, `<name>, not from crates.io (commit <sha>), so no
oracle of this verdict judges it`), which `[[file]] path = "<source>"` argues:
a fork can ship a simulator that injects nothing. So is one that a source
replacement in cargo's config puts in the place of crates.io, such as a
vendored directory. It is named `charpente-0.8.2` by its name and version,
which `[[file]] path` argues. A fork under another package name
(`charpente = { package = "…" }`) is an ordinary dependency here, and no hole
names it. Every other package the app builds from a path must be a member
of its workspace: a sibling outside it, a directory its `exclude` names, or a
`[patch]` that points a registry crate at a checkout would be in no hash,
skipped by the fence's clippy and never mutated, so each is refused by name
before anything is built, with the fix (make it a member, or build against a
published version). Every test of the
judged packages judges: the `sim_tests!` batch, unit tests, goldens. A doc
comment's example does not. A verdict neither compiles nor runs one, since
clippy never reads it, so nothing would show what it does. `cargo test` runs
them as ever, and a mutant that only such an example catches is a survivor here.

**An old `charpente-sim` is refused.** A verdict judges an app built on
`charpente-sim` 0.9 or later. An older one in `Cargo.lock` is refused before
anything is built: move `charpente` and `charpente-sim` to one version together,
or judge the app with the CLI of its own version.

**An edited dependency is refused.** cargo checks a crate's checksum when it
downloads it, and never reads its unpacked copy under `$CARGO_HOME/registry`
again. An edit there, a debugging line that stayed for instance, is built under
an unchanged `Cargo.lock`, and what cargo built stays after the edit is undone.
So the verdict compares every registry crate the app builds with its download,
which the checksum in `Cargo.lock` names, before the first build and after the
last. One that differs ends the run with exit 2, naming the file. The fix is to
delete the two paths it names, and cargo downloads the crate again. Two kinds of
dependency are not compared: one from git, and one from a source replacement,
which leaves no download there. An app with either builds everything again in
each verdict, so that nothing built from an edit outlives it. The verdict needs
`tar` for this.

One verdict at a time runs in a checkout. A second one is refused while the
first runs, because each would clear the other's builds.

The verdict judges what cargo builds with default features, in the dev profile
(what the sim and the tests run) and the release profile (what the binaries
are), for the machine it runs on. Code behind a feature that is off by
default, or behind another target's `cfg`, is in neither build, and nothing
judges it; a `[[bin]]` whose `required-features` names a feature off by
default is in neither, so it is an `unmutated` hole that `[[file]]` argues.
`default` is followed through `[features]`, and an optional dependency is a
feature of its own name, so a bin every one of whose features is on by
default is built, judged and hashed like any other. The run, in order:

1. **Identity.** charpente's version; the toolchain, as `rustc -Vv`'s release
   and commit hash and `cargo -V`, with the host recorded but not compared; and
   hashes of the source, the `Cargo.lock`, the check sources (each judged
   package's `tests/`, every workspace member it has as a dev-dependency, and
   the members those build with) and `verdict.toml`. The source includes what
   a member's build reads beyond its package: the workspace root's
   `Cargo.toml` (its `[profile]`, `[patch]` and `[workspace.lints]`) and every
   `.cargo/config.toml` or `.cargo/config` from `--dir` up to the top of the
   git work tree that holds it, and each file one of those `include`s. When
   the app builds charpente's own crates from a path (this repo's fixtures do),
   their files are hashed too, as `platform`, and each is a hole (above); one
   git does not track is refused naming its own `Cargo.toml`, with the fix
   (point the path at a git checkout of charpente, or build against the
   published one). Every build, test and clippy run
   the verdict makes starts in the workspace root, where it reads the
   toolchain too, so a `rust-toolchain.toml` cannot select one toolchain for
   the record and another for the build.
2. **The fence, forced from outside the app.** clippy runs three times: over
   the judged packages and their tests, in dev and in release, and over the
   release binaries alone, as step 5 builds them. It lints a workspace member
   that only the tests build with as they build it, and not that member's own
   tests, which no step runs. Each run has charpente's deny-list, through
   `CLIPPY_CONF_DIR` at a copy of its own rather than the app's `clippy.toml`,
   and `--force-warn` for `clippy::disallowed_methods`,
   `clippy::disallowed_types` and `unsafe_code`, which no `allow`, `[lints]`
   table or rustflag can lower. So every deny-listed call ("The fence", §1) is
   reported at the line that makes it, whatever the app says, and so is each
   `cfg(clippy)` predicate, since code under `cfg(not(clippy))` is never linted.
   So is each use of `unsafe`, in rustc's words
   (``unsafe code: usage of an `unsafe` block``): a block, an `unsafe extern`
   block, an `unsafe impl`, an attribute such as `no_mangle`, or a
   `global_asm!`, since foreign code and a symbol of the app's own can do what
   the list names without naming it.

   rustc reports no `unsafe` that another crate's macro writes, so the fence
   also reads the text of every file those runs compiled. Each `unsafe`,
   `no_mangle`, `export_name`, `link_section` or `global_asm` on a line where
   rustc reported no use is a hole there: in a macro's template, in what its
   caller hands it, or in code that a `cfg` left out. So is a `.rs` file whose
   tokens it cannot read.

   **What ships must be what was tested.** The tests and the sim are built with
   debug assertions and with the dev-dependencies, and the release binaries with
   neither. Two kinds of hole name code that only one of them holds. One is a
   `cfg(debug_assertions)` of the app's own, as `cfg!(…)` or as an attribute;
   `debug_assert!` is none. The other is a package that the binaries build with
   other features than the tests do, at its `Cargo.toml`, with the features
   named. cargo turns a dev-dependency's features on in every test build, so a
   `features = ["test-util"]` there can leave the code that ships in no test.

   **A test of the source's text judges nothing.** Each mutant changes the
   source, so a test that compares it with a length or a copy fails on every
   one, and the mutation run then reports all caught of tests that assert
   nothing else. Each `include_str!` or `include_bytes!` of a source file the
   mutation run changes is a hole at its line, in a test or in `src/`. So is one
   whose path is not spelled out, as a string or as
   `concat!(env!("CARGO_MANIFEST_DIR"), "/the/file")`. Data that the app embeds
   is none.

   The cargo configs are read by
   allowlist: a config may set `[net]`, `[http]`, `[registries]`,
   `[registry]`, `[term]` and `[cargo-new]`, which say how cargo fetches,
   prints and scaffolds, and every other key a config in the app's git work tree sets is a
   fence hole at that file, named by its dotted path (`build.target-dir`,
   `env.FOO`, `env.BAR.force`, `source.crates-io.replace-with`,
   `target.'cfg(unix)'.runner`, `alias.xtask`, `include`), however harmless,
   since a key the verdict has no reading of could change what is compiled or
   run. A config is the app's by the path cargo reads it at, so a committed
   `.cargo/config.toml` that is a symlink out of the work tree is the app's,
   named and hashed at the link, and a file it `include`s is read beside the
   link, as cargo reads it. A config outside the work tree, above it or in
   `$CARGO_HOME`, belongs to the machine, not the app: its keys outside those tables go to the record's
   `machine` section by name (never a value, so a secret in an `[env]` stays
   out of the record), and the report prints them, but they are never red,
   never refused, and never compared by `--check`. A re-check on a clean
   machine is what catches a machine config that changes results. Each build
   script is listed too, since it can set the compiler's environment, and so is
   each workspace member that is a proc-macro crate, since its code runs inside
   the compiler: either can change a file that another crate is compiled from
   and put it back. A compile error, or a warning under `-D warnings`, fails
   clippy.

   What the fence does not see is under "What a green verdict cannot exclude",
   below.
3. **The sim batch, as the baseline.** One `cargo test --no-fail-fast --tests`
   over the judged packages at the full count, with shrinking off. `--tests` is
   every test but the doc examples. Each `sim_tests!`
   harness writes its batch's JSON ("Reading a batch" above) where the verdict
   reads it, so the batch runs once and its report is the record's sim section.
   That section carries every excused absence (each check's `excused`), and the
   report prints their count beside each check's passed, failed and skipped
   counts: the platform cannot check which request a missing effect belonged
   to, so the record keeps them for a reader to judge. Each check whose
   `read_fault_state` is above 0 is a `faultread` hole (below).
   A package with a harness that writes no report is refused by name, as when a
   check started a second batch. A second harness in a package is a hole where it
   is, and its report never goes over the first's. Refused too
   is a report of a weaker batch than the one the record would name: run on
   another master seed than the drawn one, as a replay, as a quick pass, or at
   fewer runs than the full 256. A machine config's `[env]` reaches the
   harness: `CHARPENTE_SIM_FIRST_RUNS` as it is, since the verdict removes that
   variable, and `CHARPENTE_SIM_MASTER_SEED` with `force = true`, past the seed
   the verdict sets. So the refusal names the variable and where it can be set.
4. **Mutation**, when every test in that baseline passed. The machinery of
   `charpente test --mutants` runs over the files cargo-mutants itself walks
   for the judged packages' lib and bin targets (`cargo mutants --list-files`),
   wherever they live: a lib outside `src/`, a `#[path]` module, even one that
   climbs out of `src/` (spelled as cargo-mutants spells it,
   `src/../gen/x.rs`), each `src/bin/*.rs`. A build script, the files it
   watches and a `#[cfg(test)] mod tests;` file are in no such walk. A walked
   file its package does not ship is left to the fence, and a package with no
   walked file it ships is refused by name. Every file the lib and bin units
   compiled that the walk does not reach is an `unmutated` hole named
   `compiled but cargo-mutants does not mutate it`, whatever its name: code
   `include!`d from `gen/table.in` as much as an `include!`d `.rs` file, and
   data read by `include_str!` or `include_bytes!` too, since no reading of a
   file can tell every `include!` of it. Argue a data file with a `[[file]]`
   entry and its why. cargo-mutants mutates the source it reads, never what a
   macro expands to, so the verdict reads each walked file's macros by their
   structure, never their names. A macro called where an item goes (at
   module level, in an `impl`, a trait or an `extern` block, or in a module
   inside a fn; `thread_local!` among them) is an `unmutated` hole named
   `<path>!`, once per file and path, at its first call's line, since the
   items it expands to are in no listing. Every other call (in a fn body, a
   `const` or `static` initialiser, a type or an attribute's value) is judged
   with the code around it, unless its input, at any depth, begins an item
   with a keyword (`fn`, `impl`, `struct`, `enum`, `trait`, `mod`, `static`,
   `const`, `type`, `union` or `use`): one followed by a name, or by a
   template's `$name`, or `impl` followed by `<`. The items it defines would
   be in no body cargo-mutants mutates: the `define! { impl ... }` in
   `const _: () = { define! { impl ... } };` is a hole. An ident after `'` is
   a lifetime, so `&'static str` is none, and `type="checkbox"` in an HTML
   macro, `fn(u32) -> u32`, `const { 4 }` and `a.union(&b)` begin no item. A
   `macro_rules!` whose transcriber begins an item is one hole at its
   definition, `macro_rules! <name>`, and its calls add none.
   `tracing::info!("{}", a * 10)` and `serde_json::json!({...})` in a fn,
   `pub const VERSION: &str = env!("CARGO_PKG_VERSION");`,
   `const _: () = assert!(N > 0);`, `#![doc = include_str!("../README.md")]`
   and an expression-only local `macro_rules!` are no hole. The rule reads
   the call's input, never what the macro does with it, so a macro from
   another crate that expands input with no keyword (`define_handlers!(Charge)`)
   into fns is judged with its caller, and nothing names those fns. Test code
   is left out, a `#[cfg(test)]` const or static initialiser's macro calls
   among it, an impl's or a trait's const too; cargo-mutants still mutates a
   fn defined in one, so the walk keeps it. `[[untested]] function = "<file>: <name>"` or `[[file]]`
   argues one. The files are read from rustc's own dep-info for those
   units in step 2's clippy run (not cargo's, which `build.dep-info-basedir`
   rewrites and which lists a build script's files too). The mutants are judged by every test of the judged
   packages, with `--no-config`, so an app's `.cargo/mutants.toml` hides
   nothing. The two passes, the derived timeout and the refusals are the ones
   above. `--jobs N` (from the flag alone) and `--timeout SECS` are passed on,
   and each job builds in its own copy's `target/`, whatever a cargo config
   says. Its run directory,
   with each surviving mutant's diff, is
   `<cargo's target directory>/charpente/<package>/mutants/mutants.out/`. Every
   mutant cargo-mutants listed there (`mutants.json`) must have an outcome: a
   worker that died, on a full disk say, leaves the outcomes short while every
   count still adds up, and the verdict refuses that run, naming both counts.
   Every mutant must prove its build, as above, or the run ends with no record.
   Step 3's baseline can't be held to that, since a repeated verdict rightly
   finds it built; the directory of its own (below) is what protects it.
   It needs cargo-mutants 27.1.0, and a machine without it is refused before
   anything is built.
5. **Binaries.** `cargo build --release --locked --bins`, and each binary's
   sha256, so a deploy can be matched to its verdict.
6. **Identity again.** The hashes are taken once more, and a run whose
   source, checks, lock, `verdict.toml` or platform moved while it ran is
   refused, naming the hash and both values: its stages judged different
   bytes, and no record could say which.
7. **Arguments and the result**, below.

**A fixed environment.** Every process the verdict starts (cargo, clippy,
cargo-mutants, git, and the tests they run) gets a cleared environment with
only these passed through: `PATH`, `HOME`, `USER`, `LOGNAME`, `TMPDIR`,
`LANG`, `LC_ALL`, `TERM`, `CARGO_HOME`, `RUSTUP_HOME`, `RUSTUP_TOOLCHAIN`,
the proxy variables (`http_proxy`, `https_proxy`, `no_proxy` and their
upper-case forms), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `SSH_AUTH_SOCK`,
`GIT_SSH_COMMAND`, `GIT_SSH`, `GIT_ASKPASS`, `CARGO_REGISTRY_TOKEN`,
`CARGO_REGISTRIES_*_TOKEN`, `CARGO_NET_*`, `CARGO_HTTP_*` and
`CARGO_TERM_*`; then the verdict sets its own. The three `GIT_` ones say only
how a git dependency is fetched and authenticated, whose commit `Cargo.lock`
pins, and no `[env]` reaches cargo's own fetch; every other `GIT_` variable is
dropped, since the verdict runs git itself. So
`RUSTFLAGS`, `RUSTC_WRAPPER`, `CLIPPY_CONF_DIR`, `CARGO_TARGET_DIR`,
`CARGO_MUTANTS_JOBS`, `CHARPENTE_SEED` and every other variable that would
change what is compiled or run never reach the build. The report says so in
one line, naming the dropped variables that start `CARGO_`, `RUST`, `CLIPPY_`
or `CHARPENTE_`, sorted:

```text
environment: the verdict builds with a fixed environment (GUIDE §8), so these never reached it: CARGO_TARGET_DIR, RUSTFLAGS
```

The record does not carry it. A build that needs a dropped variable (a native
dependency reading `CC`, `PKG_CONFIG_PATH` or `OPENSSL_DIR`, say) fails, and
the refusal names every variable dropped, names only, with the fix: set the one
it needs in the app's `.cargo/config.toml`, where the verdict lists it as a
fence hole to argue. A variable the code, a build script or a test reads goes
in `[env]`. cargo never reads its own settings from `[env]`, so one it reads
itself goes in its config key: `RUSTFLAGS` or `CARGO_ENCODED_RUSTFLAGS` in
`build.rustflags`, `RUSTDOCFLAGS` in `build.rustdocflags`, `RUSTC` in
`build.rustc`, `RUSTC_WRAPPER` in `build.rustc-wrapper`, and
`CARGO_<TABLE>_<KEY>` in the key cargo's config reference gives it:
`target.<triple>` with the triple as rustc spells it, and dashes in a key. When
the build that fails is the
fence's clippy (code only the release profile compiles reads one with `env!`,
say), or a test of the baseline fails (one reads a variable), the verdict is
red rather than refused, and its report carries the same note.

The verdict's own builds (the fence's clippy, the baseline and the release
build) go to `<cargo's target directory>/charpente/<package>/build/<key>`, the
key taken from the workspace root's path, and cargo-mutants builds each mutant
in its copy's own `target/`. Every one of them is told so in both
`CARGO_TARGET_DIR` and `CARGO_BUILD_BUILD_DIR`, since a config's
`build.build-dir` moves the test programs out of the target directory. cargo
names an artifact the same whatever tree it was built from, so in a shared
directory a build another tree left (a mutant's copy, or another checkout of
the app) would look fresh to the real one and a baseline would run it. Nothing
but a verdict of this checkout writes there, so the verdict never runs
`cargo clean`, which in a shared directory deletes other packages' artifacts of
the same name. A checkout's first verdict compiles its dependencies once more.
cargo's target directory is the one the cargo configs name
(`build.target-dir`), else `target/` in the workspace root: an inherited
`CARGO_TARGET_DIR` never reaches it.

**There is no `--master-seed`.** A fresh verdict draws its master seed and
records it, and refuses the flag with the reason. With a seed you chose, a check
that fails a few runs in a batch could be made green by trying seeds, and the
record could not show it. Drawn, each try costs a whole verdict, mutation
included.

**The record.** JSON, written to `--out` (default
`<cargo's target directory>/charpente/verdict.json`, never a member's own
`target/`). The old record is deleted before the run, and the new one is
written to a temp file and renamed into place, so a run that stops leaves no
record to be read as its own. Only a record is deleted: a file at `--out` that
is not a JSON object with a `format` field, such as `verdict.toml`, is refused
by name and kept. Its fields, in order:

- `format`: `1`.
- `identity`: step 1's versions and hashes (`platform` is `null` when no crate
  of charpente's is built from a path: `Cargo.lock` pins one from crates.io by
  its checksum, which the verdict holds its files to, and one from git by its
  commit, and the second is a hole), the
  judged `packages`, the `commit` (`git rev-parse HEAD` of the repo holding the
  `--dir` package, with `+dirty` added when git's own comparison of HEAD with
  the worktree, over the files the hashes read, finds a covered file whose
  content differs, a file deleted, or a covered file HEAD does not have; a
  staged-only or mode-only change is not dirty, and a symlink or an
  `eol=crlf` file reads as clean on a clean tree; a symlink is compared as
  the link and as the file it points to, wherever that is in the repository;
  a covered file git is told to ignore, `assume-unchanged` or
  `skip-worktree`, is compared byte for byte with HEAD's blob, since git's
  own comparison trusts the index for it),
  the `master_seed`, and
  `binaries`, each `{package, name, sha256}`.
- `machine`: each cargo config outside the app's git work tree that sets a key
  outside the allowed tables, `{file, keys}`, the keys by dotted path and
  never a value, sorted by file (step 2).
- `sim`: each judged package's batch, `{package, report}`, with every key and
  value its harness wrote (a JSON reader sees the keys sorted).
- `clippy`: `{passed, command, errors}`, each error `file:line: message`.
- `mutation`: `{ran, total, caught, missed, unviable, timed_out, two_passes,
  mutants}`, each mutant `{name, outcome}`, its `outcome` one of `caught`,
  `missed`, `timeout` and `unviable`, sorted by name. When the baseline was red,
  `ran` is false and the rest is empty.
- `holes`: each `{kind, file, line, name, argued}`, below.
- `arguments`: every `verdict.toml` entry, `{table, key, why}`.
- `wall`: the baseline's wall time and the timeouts the passes ran under (the
  verdict always passes cargo-mutants one: yours, the one derived from the
  test set's wall time, or five times the baseline's, at least 20 s). Two
  runs of one commit on one seed disagree on these fields alone.
- `result`: `{green, reasons}`.

**Holes** are the places nothing judged, each with its file and line, which are
workspace-root-relative, as cargo-mutants spells files; a file outside the root
(a cargo config above it, a platform crate's directory) climbs out of it with
`..`. A `faultread` hole is in no file, so its file is its package's name, at line
0. There are six kinds:

- `survivor`: a mutant no test caught, named as cargo-mutants names it.
- `timedout`: a mutant whose tests timed out. A timeout is not a catch.
- `untested`: a function whose every mutant was unviable, so the run says
  nothing about it.
- `unmutated`: a function cargo-mutants made no mutant of at all, such as a
  method named `new` that returns `Self`, whose validation it never sees, or
  a whole file the lib and bin targets compile that cargo-mutants never walks
  (line 0, `compiled but cargo-mutants does not mutate it`): `include!`d code
  under any name, or a data file an `include_str!` or `include_bytes!` reads,
  which `[[file]]` argues. So is a macro called where an item goes or whose
  input defines items (`<path>!`, at its first line in the file), a `macro_rules!`
  whose template defines items (at its definition), a `[[bin]]` that needs a
  feature off by default (line 0), and a package named like one of
  charpente's crates that doesn't come from crates.io (its directory, or its
  source if it has one, line 0).
- `fence`: one of step 2's findings: a deny-listed call, named by the path
  clippy reports, a use of `unsafe`, named `unsafe code: ` and what it is, a
  `cfg(clippy)` or `cfg(debug_assertions)` predicate, a package whose features
  differ in the release binaries (at its `Cargo.toml`, line 0), a read of the
  source that the mutation run changes, a manifest `check-cfg` list that
  names `clippy` or `debug_assertions`, a cargo config key outside the allowed
  tables (its dotted path, at the config file), a build script or a proc-macro
  crate (at its root file, line 0). An unargued one's reason ends with what to use instead. A file
  rustc compiled that `cargo package` does not ship is one too, since the source
  hash does not cover it. One a build script wrote under its
  `OUT_DIR` is named `$OUT_DIR/<path>`, once for both profiles, with the
  package whose script wrote it, so its argument holds on any machine.
- `faultread`: a sim check that read fault state itself in any of its runs
  (its batch's `read_fault_state`, "The checkers" above), named by the check,
  at its package as the sim section names it, line 0. It is keyed on what the
  runs did, never on a name in the source, so an alias of `sim.coverage` is
  caught as the call is. Close it by moving the read into the check's
  `require` list, or by letting the platform answer it: `excuse_absence` for
  an acked write's absence, `durable_refusal` or `boot_through_fallout` for a
  refused boot, `clock_fallout` for a clock refusal, `durable_jobs_or_give_up`
  for a call that reached a remote with no durable job.

**Arguments.** An app argues the holes it accepts in `verdict.toml`, beside the
`--dir` package's `Cargo.toml`, one entry per hole, each with a `why`:

```toml
[[untested]]
function = "src/billing.rs: Charge::plan"
why = "its return type has no buildable value; the amount it returns is checked by billed_amount_matches_plan"

[[survivor]]
mutant = "src/lib.rs:63:5: replace RxState::as_str -> &'static str with \"\""
why = "the string is only logged; no behaviour reads it"

[[fence]]
at = "src/bin/fake_remote.rs"
why = "a test double run outside the deterministic boundary"

[[file]]
path = "src/main.rs"
why = "starts the server from the environment; no sim check runs a binary"

[[fault_read]]
check = "replicas_converge"
why = "routes a durable refusal per node with SimHost::durable_corruption_fired"
```

`[[untested]]` argues an `untested` or `unmutated` hole, named
`"<file>: <function>"`. `[[survivor]]` argues a `survivor` or `timedout` one by
the mutant's whole name, as the report prints it. `[[fence]]` argues every
fence hole in one file, and `[[file]]` every hole of any kind in one file, for a
binary that only starts the server, a test double, or a data file the lib reads
with `include_str!`, or in one directory named for a platform crate. A
`faultread` hole is in no file, so only `[[fault_read]]` argues it, by the
check's name. The file is hashed into the
identity and every entry is copied into the record, so an argued hole always
shows. An unargued hole's red reason gives the entry that argues it, its
table and key on one line (`[[fence]] at = ".cargo/config.toml"`): put the
key on the line under the table and add a `why`. A `[[fence]]` entry argues
every fence hole in its file, so the one pasted argues the file's others too. An entry that matches no
hole the run found is a red reason by name, so an argument cannot outlive its
hole, and so is an entry whose `why` is blank. It is named only when the stages
that find its kinds of hole completed: clippy passed, for `[[fence]]`; the
mutation run ran, for `[[survivor]]`; both, for `[[untested]]` and `[[file]]`.
Where one did not, a hole it would have found is missing and the entry may be
valid, so it is left alone. A `[[fault_read]]` entry is stale only when no sim
batch has its check: a read behind a guard runs on some seeds and not others,
so an entry whose check read in no run on this verdict's seed argues nothing and
is still no reason. A report whose check carries no `read_fault_state` (a
harness older than the count) is refused by name. Any other table is refused,
naming the five, and
so is a file that does not parse, its fix line saying each entry is a
`[[table]]` line with its key and its `why` on the lines under it.

**Green** means none of these reasons, which the record lists in this order:

<!-- pinned -->
```text
no sim_tests! harness in <packages>: nothing ran the app under faults
sim: <package>: <result>, <n> check(s) not ok (first: <check> <status>)
clippy with charpente's fence forced: <error>
mutation did not run: the sim batch it would judge against is red
mutation did not run: a test of <packages> outside the sim batch failed at the full count, and the mutation run judges against every test of the app
<kind> <file>:<line> <name>: unargued: argue it in verdict.toml with <entry> and a why, or close it
faultread <package>:0 <check>: unargued: argue it in verdict.toml with [[fault_read]] check = "<check>" and a why, or close it: the check reads fault state itself, so move that read into the check's require: list, or let the platform answer it (excuse_absence for an absence of an acked write, durable_refusal or boot_through_fallout for a refused boot, clock_fallout for a clock refusal, durable_jobs_or_give_up for a call that reached a remote with no durable job)
verdict.toml: [[<table>]] "<key>" argues a hole this run did not find: delete the entry
verdict.toml: [[<table>]] "<key>" has no why: say why the hole is acceptable
```

**What a green verdict cannot exclude.** The app runs in the same process as its
judge, so an author who sets out to deceive can find a way that no list names.
The fence is there for shortcuts and accidents, and it makes deceit visible in
the source. Some ways are known, and no hole names them:

- A published crate. Its function can read a clock or start a process, and its
  macro can write `unsafe`. `Cargo.lock` is what shows that the app has it.
- `charpente::launch`, which hands its closure the machine's disk and entropy.
  Every `main.rs` calls it, so it is not on the list.
- What else the release build does differently. An integer overflow panics in
  the tests and wraps in the binary, unless `[profile.release]` sets
  `overflow-checks = true`. A `debug_assert!`'s condition does not run there, and
  `panic = "abort"` has a `cfg` of its own.
- A number made from an address, and a `static` that outlives a sim run.
- A check that returns `Ok(())` where it should fail. The mutation run shows it
  only when no other test catches the mutant.

If you don't trust the author, read what the verdict takes on trust: `tests/`,
`verdict.toml`, each hole's line and the change to `Cargo.lock`. Then write a
check of your own that the author has not seen, and run it. A verdict runs the
app's tests and build scripts with your rights, so do it on a machine that
holds nothing you would mind losing or showing.

**The report and the exits.** The report on stdout names what was judged, each
sim check's line, clippy's result, the mutation totals (or, when it did not
run, which part of the baseline was red: the sim batch or another test), every
hole with its argument or `UNARGUED`, and the result with each reason, and its last line is
the command that re-checks the record (`--check`). A failing check's lines give
its first failure's seed and message, the command that replays that run, and
the command that shrinks it. The baseline does not shrink, since a shrink of up
to 500 replays would inflate the wall time a mutant's timeout is derived from,
so `charpente test --sim --dir <dir> --master-seed <seed>` runs the same
batch again and shrinks each check's first failure ("Shrinking a failure" above). Adding
`--filter` would not: it selects checks before any seed is drawn, so every
check but the first would run other universes (`--filter` above). The verdict exits 0 green and 1 red. It exits 2
when it could not run: a refusal, a build that failed, or any stage that
stopped, and leaves no record. A usage error exits 2 too and touches nothing,
since the `--out` it would delete may be the flag it got wrong. Gate on the exit
code, never on a record being there: a run that fails before it resolves the app
(no `Cargo.toml` at `--dir`, say) does not know where the default `--out` is, so
it cannot remove an earlier record there.

**Re-checking a record.** `charpente verdict --check FILE [--dir PATH]` runs
the verdict again on the master seed the record names, against the code at
`--dir`, and says whether it gets the same record. Anyone with the commit and
the toolchain can do it, which is what makes a green verdict more than the
author's word. It first refuses, exit 2 and before anything is built, a record
that does not parse, one whose `format` is not 1, and an identity that differs:
the record's `charpente`, `rustc_release`, `rustc_commit`, `cargo`, `packages`,
`source`, `lock`, `checks`, `arguments` or `platform` is not this checkout's, each refused
by name with both values and the record's `commit`, since a re-check judges the
same code. (`commit` is where to find the source, and is never compared: the
`source` hash is the comparison.) Then it runs everything a fresh verdict runs
and compares the record file's JSON as written (array order, duplicates and
any key this charpente does not know all count), section by section: the sim batches (each
package's whole report), clippy's result and errors, the mutation counters and
every mutant's outcome, the holes (the sorted list, each hole's argument
included), the `verdict.toml` entries and the result. It never compares `wall`,
`machine`, `identity.host`, `identity.binaries`, `identity.commit` or clippy's `command`,
which holds a path; a binary whose hash differs here is printed as a note. Exit 0
means the same, 1 means it differs, each difference named (`sim: <package>`,
`clippy`, `holes`, `arguments`, `mutation: total is 12 in the record and 9
here`, `mutation: <mutant> caught -> missed`, `result`). To commit a record
inside the package, write `--out` straight to the path it is committed at, or
keep records out of the package: its own path is left out of the source hash,
as the original run left out its `--out`, but a record written elsewhere and
copied over an earlier, committed one can never be re-checked, since the run
that wrote it hashed the older record at that path.
`--check` writes no record, so `--out` is refused with it, and it needs
cargo-mutants like a fresh run. **Too slow** is when the only differences are
mutants the record has `caught` or `missed` that timed out here, with the
counters they move and the survivor or timed-out holes and result reasons that
follow from them: this machine's timeout was too short for it. That is no
difference and no match, so it exits 2, naming each mutant and the rerun with a
`--timeout` of twice the larger of this run's per-mutant timeout and the
record's. Both name one, since a verdict always passes cargo-mutants its
timeout.

### A note on the edge harness (platform dev tooling, not app surface)

The repo also carries `crates/edge-harness`, which drives real built binaries
over real TCP with process- and connection-level faults (`kill -9`,
SIGSTOP/SIGCONT, severed or delayed connections) to prove the wire-level
versions of three guarantees: acked-implies-durable across a kill and a
restart, zero loss over converged writes across `charpente promote`, and exact
`Last-Event-ID` SSE resume. **It is not part of your app's testing story and
there is nothing to adopt** — `charpente test --sim` above is the app-level
interface, and it is where your properties belong. Two things are worth
knowing anyway. First, the boundary: `kill -9` is not power loss (killing a
process does not drop the OS page cache), so that rig proves ack *ordering*
and end-to-end crash recovery through real hyper/TCP, while the simulator
above owns power-loss and torn-write durability — if you are reasoning about
what charpente's durability claims rest on, they rest on the sim. Second, it
makes no seed promise: a scenario's reproduction is a recorded script file, not
a seed, which is exactly why app-level properties belong in sim. Its
process-touching tests are `#[ignore]`d out of the ordinary sweep and run on
demand via `scripts/edge-harness.sh`.

## 9. Error index

A lookup, not a tutorial: find the message you're staring at (or its
stable prefix — noted where the real text carries a runtime value), read
what it means, and what to do. Every message below names its own fix
already (hard rule 5) — this index adds which subsystem produced it, since
that's what a bare string on a terminal doesn't tell you.

### `#[table]` tenancy and shape violations (`charpente-macros/src/lib.rs` and `src/table.rs`, compile time)

Nine ways `#[table]` rejects a struct — §2 pins the first three and walks
through the other six on a `Ping` example:

```text
`<table>` declares no tenancy — a table says which. Add one of these to its `#[table(…)]`, keeping any arguments it already has: `scoped_by = Org` if every row belongs to one tenant (the key becomes `(scope, id)` and a bare `Tx` cannot read it), or `global` if its rows belong to no tenant. Neither is the default.
`global` and `scoped_by = <scope>` on one table — a table is one or the other; drop one
`global` given twice — write it once
missing `id: Id<Ping>` field — every #[table] row needs a typed primary key (add `id: Id<Ping>`)
the `id` field of a #[table] must be `Id<Ping>` — a typed id, never a bare integer
`id` is the primary key — it is already the fastest lookup; remove #[index]
#[table] needs named fields — `Ping` must be a braced struct with an `id: Id<Ping>` field
#[table] applies to structs — enums and unions cannot be rows
#[table] structs cannot be generic — a table is one concrete row shape; make `Ping` non-generic
```

In order: No tenancy declared — add `scoped_by = …` or `global` to the attribute,
keeping its other arguments. Both at
once — drop one. `global` twice — once. No `id` field at all — add one.
`id` present but not `Id<Self>` — type it. `#[index]` on `id` itself —
remove it, `id` is already the primary key. Not a braced struct with named
fields (tuple/unit structs) — rewrite as one. An enum or union — `#[table]`
only applies to structs. A generic struct — a table is one concrete row
shape; monomorphize it yourself before attaching `#[table]`.

One more, at runtime rather than macro-expansion time — corrupted or
schema-drifted bytes on disk fail to decode into a row:

```text
row decode: 3 trailing bytes after a Ping row — schema drift or corruption
```

Meaning: the byte layout on disk doesn't match the struct's current fields
— usually a field was added, removed, or reordered without a migration
(§2: fields encode in declaration order). Fix: don't reorder or remove
fields on a table with durable data; add new fields, or write a v1 schema
(nothing exists for that yet — v0 is one fixed layout per table type).

### `#[route]` argument-convention violations (`charpente-macros/src/route.rs`, compile time)

```text
`<handler>` declares neither `auth` nor `public` — a route says which callers reach it. Add one of these to the flags of its `#[route(<method> "<path>", …)]`, keeping any it already has: `auth` to require a principal (`ctx.principal()` is `Some`), `public` to serve anonymous callers, or `public(Org)` to also let every caller act inside the `Org` tenant it opens. None is the default.
`auth` and `public` on one route — a route is one or the other; drop one
`public` given twice — write it once
a #[route] handler's first argument must be `tx: &mut Tx` — `ping` is missing it
`get_note` takes 0 argument(s) after `tx` (excluding `ctx`) but the path "/notes/:id" has 1 :param(s) — write one argument per :param (same name, path order) plus at most one JSON body argument
this argument must be named `id` to match :id in "/notes/:id" — got `key`
route path must start with '/' — got "notes"
unknown method PUSH — one of GET, POST, PUT, PATCH, DELETE, SSE
the route path must be a string literal — e.g. #[route(GET "/notes/:id", auth)]
`public(...)` names exactly one tenant scope type — write `public(Org)`, or plain `public` if anonymous callers enter no tenant here
emits(...) applies to SSE routes only — a plain route returns one response, not a stream of events; drop emits(...), or change this route's method to `SSE`, keeping its path and flags
emits(...) must name at least one #[event] type — write `emits(NoteAdded, NoteRemoved)`, or drop it
emits takes a parenthesized list of #[event] types — write `emits(NoteAdded, NoteRemoved)`
`auth` given twice — write it once
`cross_tenant` given twice — write it once
`revenue` takes `cap: &CrossTenant`, but its `#[route(GET "/admin/revenue", …)]` does not declare `cross_tenant` — enumerating a scoped table across every tenant (`tx.across_tenants`) and fanning a job out into a tenant the route names (`tx.enqueue_in`) are one declared capability, and `charpente describe` lists every route that declared it. Add `cross_tenant` to that attribute's flags, keeping the others, or drop the `cap` argument and read or enqueue in one tenant through `tx.scope::<Org>(org, ctx)?`
`emits(...)` given twice — a route declares one set, so name every event in one list: `emits(NoteAdded, NoteRemoved)`
`NoteAdded` is named twice in emits(...) — a stream declares each event type once, and a repeat would put the same member in a generated client's union twice; write it once
#[route] handlers are free functions — no `self`
empty :param name in "/notes/:"
write `#[route(METHOD "/path", auth | public | public(<Scope>))]` — e.g. #[route(GET "/notes/:id", auth)]
`intent` takes the header a sender's id arrives in: `intent = header("X-Event-Id")`
`intent = header("X Event Id")` names no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~
`intent = header("Cookie")` names a credential header: charpente stores a write's intent id raw in its record of answered writes, and a credential must never reach disk (DESIGN §8) — a webhook names its sender's event-id header, such as `intent = header("X-Event-Id")`, never a credential header
`intent` is for a write route (POST, PUT, PATCH or DELETE); a GET route carries no intent
`intent` given twice — write it once
`headers` binds each header a route reads to an argument: `headers(sig = "X-Signature")`
`headers()` names no header — bind one, such as `headers(sig = "X-Signature")`, or drop it
`headers(sig = "X Signature")` names no valid header: a header name is letters, digits and !#$%&'*+-.^_`|~
`headers(token = "Authorization")` names a credential header: charpente reads credentials in one place, the auth ladder, and never keeps one raw (DESIGN §8) — declare the route `auth` and read the caller through `ctx.principal()`
`headers(…)` names `x-sig` twice — one header binds one argument
`headers(ctx = …)` binds a name the argument convention already uses (`tx`, `cap`, `ctx`) — bind the header to another name
`headers` given twice — write it once
`headers(…)` is for a GET, POST, PUT, PATCH or DELETE route; an SSE route reads no declared header
`delivery` declares the header `X-Signature` as `sig`, so this argument must be named `sig` — got `signature`
`delivery` takes 2 argument(s) after `tx` (excluding `ctx`) but the path "/hooks/:id" has 1 :param(s) and `headers(…)` binds 2 — write one argument per :param (same name, path order), then one per bound header (its name, declaration order), plus at most one body argument (JSON or `RawBody`)
```

The flag refusal, pinned on its own because every token after the path that is
not a flag meets it:

<!-- pinned -->
```text
a route flag is `auth`, `public`, `public(<Scope>)`, `cross_tenant`, `emits(Ev, …)`, `intent = header("…")`, `headers(arg = "…")` or `status = 201` — write `#[route(GET "/path", auth)]`, `#[route(GET "/path", public)]`, `#[route(GET "/orgs/:org/status", public(Org))]`, `#[route(SSE "/path", emits(NoteAdded, NoteRemoved))]`, `#[route(POST "/hooks/deliveries", public, intent = header("X-Event-Id"))]`, `#[route(POST "/hooks/deliveries", public, headers(sig = "X-Signature"))]`, or `#[route(POST "/notes", auth, status = 201)]`
```

§5's "What `#[route]` rejects" pins the first three and walks through the
next three with full examples. The rest, in order: the path literal
doesn't start with `/`; the method name isn't one of
`GET`/`POST`/`PUT`/`PATCH`/`DELETE`/`SSE`; the path isn't a string literal
at all (e.g. a `const`); a flag after the path is none of `auth`, `public`,
`public(<Scope>)`, `cross_tenant`, `emits(...)`, `intent = header(...)`,
`headers(...)`, `status = 201`;
`public(...)` names no scope
type, or more than one; `emits(...)` is on a route that isn't a
stream (only an SSE route has events to declare — see §11); `emits()` names
nothing at all; `emits` was written without its parentheses; `auth` or
`emits(...)` appears twice on the same route (a flag is a yes/no and a route
declares one set, so a repeat is always a typo or a bad merge); the same
event type appears twice inside one `emits(...)` list; the handler takes
`self` (route handlers are free
functions); a `:` segment has nothing after it; the macro's own
argument list didn't parse as `METHOD "/path"` to begin with; the five
`intent` refusals §5's "What `#[route]` rejects" pins: the word is not written
`intent = header("…")`, its name is not a header name, it names a credential
header, it is on a GET or SSE route, or it is given twice; the nine
`headers(…)` refusals it pins: the clause is not written
`headers(arg = "Name", …)`, it binds nothing, a name is not a header name or
is a credential header, one header is named twice, a binding is `tx`, `cap`
or `ctx`, the clause is given twice, it is on an SSE route, or a declared
header's argument is named other than its binding; and the argument count
on a route that declares headers, which counts them; and the `status` and
`Conflict` refusals §5's "What `#[route]` rejects" pins (a repeated or
non-integer `status`, a value other than 200, 201 or 202, `status = 201` or
`status = 202` on a GET or SSE route, a `Conflict` without exactly one type,
an error type that is neither `ApiError` nor `Conflict<C>`). Every one of
these is a compile error at the `#[route]` call site — fix the signature or
the pattern and it's gone. One more is rustc's own rather than the macro's: a
header argument typed other than `String` or `Option<String>` is an
`error[E0277]` with this message and this label, where `<type>` is the
argument's type:

<!-- pinned -->
```text
a header argument is `String`, or `Option<String>` when a request may omit the header — `<type>` is neither
take a `String` and parse it in the handler
```

### `#[job]` tenancy, Dead-stance, retry-syntax, outbound and shape violations (`charpente-macros/src/job.rs`, compile time)

```text
`NotifySubscribers` declares no tenancy — a job says which. Add one of these to its `#[job(…)]`, keeping any arguments it already has: `scoped_by = Org` if it acts inside one tenant (it is enqueued from inside that tenant's scope, and its `run` receives that tenant's `ScopedTx`), or `global` if it belongs to no tenant (the only kind cron can schedule). Neither is the default.
`NotifySubscribers` declares no Dead stance — a job says what its Dead means. Add one of these to its `#[job(…)]`, keeping any arguments it already has: `on_dead` if the app must act when the job's retries run out (the job then has `fn on_dead(self, tx: &mut Tx, dead: Dead<Self>) -> Result<(), JobError>`, whose writes commit with the Dead mark), or `retain_dead` if the Dead row, kept with its last error, is all that should happen. Neither is the default.
`global` and `scoped_by = Org` on one job — a job is one or the other; drop one
`on_dead` and `retain_dead` are two answers to one question — keep the one this job means
`global` given twice — write it once
`scoped_by` given twice — write it once
`on_dead` given twice — write it once
`retain_dead` given twice — write it once
`cross_tenant` given twice — write it once
`retry(...)` given twice — write it once
`outbound` given twice — write it once
`timeout` given twice — write it once
a job declares `global` or `scoped_by = <Type>` and one of `on_dead` / `retain_dead`, and may add `cross_tenant`, `retry(max = <int>, backoff = "<n><unit>")` (unit is one of ms, s, m, h), and `outbound = "<host>"` with an optional `timeout = "<n><unit>"`, in any order — e.g. `#[job(scoped_by = Org, retain_dead, retry(max = 3, backoff = "10s"))]`, `#[job(global, cross_tenant, on_dead)]` or `#[job(scoped_by = Org, on_dead, outbound = "api.stripe.com", timeout = "30s")]`
backoff "10" has no unit — a job declares `global` or `scoped_by = <Type>` and one of `on_dead` / `retain_dead`, and may add `cross_tenant`, `retry(max = <int>, backoff = "<n><unit>")` (unit is one of ms, s, m, h), and `outbound = "<host>"` with an optional `timeout = "<n><unit>"`, in any order — e.g. `#[job(scoped_by = Org, retain_dead, retry(max = 3, backoff = "10s"))]`, `#[job(global, cross_tenant, on_dead)]` or `#[job(scoped_by = Org, on_dead, outbound = "api.stripe.com", timeout = "30s")]`
unknown retry field `jitter` — a job declares `global` or `scoped_by = <Type>` and one of `on_dead` / `retain_dead`, and may add `cross_tenant`, `retry(max = <int>, backoff = "<n><unit>")` (unit is one of ms, s, m, h), and `outbound = "<host>"` with an optional `timeout = "<n><unit>"`, in any order — e.g. `#[job(scoped_by = Org, retain_dead, retry(max = 3, backoff = "10s"))]`, `#[job(global, cross_tenant, on_dead)]` or `#[job(scoped_by = Org, on_dead, outbound = "api.stripe.com", timeout = "30s")]`
`max` given twice — write it once
`backoff` given twice — write it once
backoff "12xs": "12x" is not a whole number — a job declares `global` or `scoped_by = <Type>` and one of `on_dead` / `retain_dead`, and may add `cross_tenant`, `retry(max = <int>, backoff = "<n><unit>")` (unit is one of ms, s, m, h), and `outbound = "<host>"` with an optional `timeout = "<n><unit>"`, in any order — e.g. `#[job(scoped_by = Org, retain_dead, retry(max = 3, backoff = "10s"))]`, `#[job(global, cross_tenant, on_dead)]` or `#[job(scoped_by = Org, on_dead, outbound = "api.stripe.com", timeout = "30s")]`
backoff "99999999999999h" is longer than u64::MAX nanoseconds (about 584 years), the longest duration the kernel's clock can count — give a shorter backoff
outbound = "https://api.stripe.com": the host carries a scheme — a host is a bare DNS name like "api.stripe.com"; where it resolves is the operator's (--outbound-base, GUIDE §5)
outbound = "api.stripe.com:443": the host carries a port — a host is a bare DNS name like "api.stripe.com"; where it resolves is the operator's (--outbound-base, GUIDE §5)
outbound = "": the host is empty — a host is a bare DNS name like "api.stripe.com"; where it resolves is the operator's (--outbound-base, GUIDE §5)
`timeout` applies only to an outbound job — add `outbound = "<host>"`, or drop `timeout`
timeout "0s" would cancel every call before the remote could answer — give a positive duration
`outbound` with `cross_tenant` is refused in v1 — an outbound call runs in the one tenant its job was enqueued in (outbound-effects spec §15); drop one
#[job] applies to structs — enums and unions cannot be job payloads
#[job] structs cannot be generic — a job is one concrete payload shape; make `Baz` non-generic
#[job] needs named fields — `Baz` must be a braced struct
```

The first two are the ones every job meets: a job declares its tenancy, and a bare
`#[job]` names both answers; then it declares what its Dead means, and a job that names
its tenancy alone hears both of those. The next ten refuse both tenancies or both
stances at once, or a word given twice.
Anything else the attribute does not recognise hits the accepted-forms message, which
lists every word; so does `outbound` written without its `= "<host>"`. Three of the lines
after it are that message with more specific context prepended: a backoff string missing
its unit, an unrecognized field inside `retry(...)`, or a backoff whose number doesn't
parse; between them, `max` or `backoff` written twice inside `retry(...)` is refused like
the words above. The line after those refuses a backoff longer than the kernel's clock
can count, which is `u64` nanoseconds: as a backoff it would panic at dispatch, and as
a timeout it would mean "never". A `timeout` string is refused in the same three ways as a
backoff, with `timeout` in place of `backoff`. The six lines after those refuse §6's
outbound words.
The three `outbound = …` lines are one refusal, a host that is not a bare DNS name, and
the reason after "the host" is one of: is empty, carries a scheme, carries userinfo,
carries a path, is an IPv6 literal, carries a port, has an uppercase letter, holds a
character a DNS name cannot, ends with a dot, has an empty label, has a label starting
or ending with '-', or is an IPv4 literal. `Host::new` refuses a host by the same rule.
Then `timeout` on a job that is not outbound, a zero timeout (the message quotes the
literal as written), and `outbound` beside `cross_tenant`. The last three are the
struct-shape checks `#[table]` makes (§2): only structs, only non-generic, only named
fields. A scoped job enqueued where no tenant is named, or scheduled by cron, is a
trait-bound error rather than a macro one; §6 pins its note.

An outbound job's methods are refused by rustc rather than by the macro, because the
attribute cannot see the job's `impl`. These are the first lines, for a job named
`Charge`:

```text
error[E0599]: expected an `Fn<_>` closure, found `Charge`
error[E0599]: no associated function or constant named `settle` found for struct `Charge` in the current scope
error[E0596]: cannot borrow `*tx` as mutable, as it is behind a `&` reference
error[E0308]: mismatched types
```

The first two come together: an outbound job whose `impl` has `run`, or nothing, where
`call` and `settle` belong. rustc reports each missing method, and words the one for
`call` as a closure error because the prelude's `Fn` trait also has a method named
`call`; its label reads "associated function or constant `call` not found for this
struct". Write both methods with §6's signatures. The third is a write inside `call`,
a `tx.put` say. rustc's help suggests making `call` take `&mut Tx`, and that signature
is refused next, by the fourth: `call` reads, and its writes belong in `settle`. The
fourth, with "expected fn pointer, found fn item", is a method whose signature is not
§6's: a `call` taking `&mut Tx`, or a scoped job's `call` or `settle` taking a bare
`Tx`, which would otherwise read or write in no tenant. Its note prints the expected
signature above yours.

An `on_dead` job's hook is refused by rustc the same way. For a job named `Ping`:

```text
error[E0599]: no associated function or constant named `on_dead` found for struct `Ping` in the current scope
error[E0308]: mismatched types
```

The first is a job that declares `on_dead` and writes no hook: write `fn on_dead` with
§6's signature, or declare `retain_dead` if nothing should happen. The second is a
hook whose signature is not §6's: a scoped job's `on_dead` taking a bare `Tx`, which
would otherwise write in no tenant (labelled "expected fn pointer, found fn item"), or a
`cross_tenant` job's without `cap` ("incorrect number of function parameters"). Its
note prints the expected signature above yours. A hook that moves its `Dead` into a
`static` or a `thread_local!` is `error[E0521]: borrowed data escapes outside of
method`: the `Dead` borrows the dispatcher's group.

Three more, at job-dispatch time rather than macro-expansion time
(`charpente/src/kernel/dispatch.rs` — covered behaviorally in §6's "Retry,
dead-letter, and exactly-once effects"):

```text
job decode for SendReceipt: <the underlying decode error> — its recorded shape is this binary's, so either a type one of its fields holds changed, which the fingerprint cannot see (GUIDE §12), or the stored payload is corrupt; it retries, then dead-letters — if such a type changed, restore that type's old definition and put the new one in a new #[job] type under a new name (GUIDE §6); if the bytes are corrupt and other rows are damaged too, restore this node from its archive (GUIDE §15) or re-seed it from its primary (GUIDE §10)
handler panicked: <the panic payload>
job "SendReceipt" is not registered — add it to the jobs![…] list passed to App::mount_jobs (or this log outlived a renamed job type)
```

The first: a Pending job's stored payload failed to decode although its
recorded shape is this binary's. A change to its own fields cannot cause
that, because it is refused before dispatch can start (see "Changing a
job's fields"), so the cause is one of two, and the text names both: corrupt
bytes, or a change inside a type one of its fields holds, which the
fingerprint cannot see (§12). For a changed type, restore that type's old
definition, so the Pending rows decode again, and put the new definition in
a new `#[job]` type under a new name. It retries and then dead-letters like
any rejection. The second: your `run` method (or
something it called) panicked; charpente absorbs it as an ordinary handler
rejection (an attempt, counted against retry budget) rather than crashing
the kernel thread — fix the panic like any other bug in `run`. The third: a
`JobRow` in the store names a job type that isn't in the `jobs![...]` list
passed to `App::mount_jobs` — usually a job type was renamed or removed
without a matching change to old enqueued rows; add it back to the list, or
accept that those rows are now permanently unreachable.

An `on_dead` hook's failures land in the Dead row's `last_error` the same way
(§6 "What a job's Dead means"): a panic in the hook as `on_dead panicked: <the
panic payload>`, and every hook failure as `charpente: on_dead failed: <hook
error> — the job's own last error: <job error>`, with the Dead mark committed
alone.

One more from the same file, `JobError::Io`'s own `Display` — not a
rejection at all, the opposite: proof nothing was attempted, folded into
the poisoned-engine story below:

<!-- pinned -->
```text
platform IO failure during the handler (not an attempt): <e>
```

### `#[event]` declaration violations (`charpente-macros/src/event.rs`, compile time)

```text
`NoteAdded` declares no tenancy — an event says which, and neither is the default: add `global` or `scoped_by = <Tenant>` to this attribute's arguments, keeping its others. `scoped_by = <Tenant>` if it belongs to one tenant (it is emitted from inside that tenant's scope, and only that tenant's feed receives it); `global` if it belongs to no tenant (it is emitted on a bare `Tx`, and only a global `Subscription::of` feed receives it).
`global` and `scoped_by = Org` on one event — an event is one or the other; drop one
`global` given twice — write it once
`scoped_by` given twice — write it once
an event declares `global` or `scoped_by = <Tenant>` and nothing else (its name derives from the type) — e.g. `#[event(global)]` or `#[event(scoped_by = Org)]`
#[event] applies to structs — enums and unions cannot be events
#[event] structs cannot be generic — an event is one concrete payload shape; make `Baz` non-generic
#[event] needs named fields — `Baz` must be a braced struct
```

The first is the one every event meets: an event declares its tenancy, and a bare
`#[event]` names both answers. The next three refuse both tenancies at once, or a word
given twice. Anything else the attribute does not recognise hits the accepted-forms
message. That includes a job's words (`cross_tenant`, `retry(...)`), a `scoped_by` with
no type, and a name: an event's `NAME` is its type's snake_case, never an argument
(§11). The last three are the struct-shape checks `#[table]` and `#[job]` make. A scoped
event emitted on a bare `Tx`, or named in a global `Subscription`, is a trait-bound error
rather than a macro one; §11 pins its note.

### Router mount conflict (`charpente/src/http/router.rs`, `App::mount` time)

```text
route conflict: GET /notes/:key (fn by_key) collides with GET /notes/:id (fn by_id) — two routes with the same method and shape can both match one path; change one pattern
```

Two mounted routes share a method and a shape — the same sequence of
literal-vs-`:param` segments, so both could match one real incoming path
(§5: a literal segment beats a `:param` at the same position instead of
conflicting, so `/notes/all` and `/notes/:id` are fine together; two
different `:param` names at the same position are not). This panics at
`.mount(...)` time, before the app ever serves a request — fix by changing
one of the two patterns so their shapes differ.

### A route's declared status and conflict (`charpente/src/http/router.rs`, `App::mount` time)

<!-- pinned -->
```text
route `<name>` (`<method> <path>`) declares status <status>: a route answers 200, 201 or 202 on success — set `Route.status` to one of those
route `<name>` (`SSE <path>`) declares status <status>: a stream route answers 200 when its stream opens, and no other success — set `Route.status` to 200
route `<name>` (`SSE <path>`) declares a conflict: a stream route refuses only with `ApiError`, so it never answers a typed 409 — set `Route.conflict` to `None`
```

A hand-built `Route` whose `status` is outside 200 to 202 panics at
`.mount(...)`, before the app serves a request, and so does a hand-built
stream route (`RouteGlue::Sse`) whose `status` is not 200 or that declares a
`conflict`: its glue opens a stream or refuses with an `ApiError`, so it
answers neither, and `describe` would list what the route never sends. A
`#[route]` cannot reach any of the three: the macro refuses any other
`status`, and `status = 201`, `status = 202` or a `Conflict` on an SSE route,
at compile time (§5).

### A route's answer held to its declaration (`charpente/src/http/app.rs`, request time)

<!-- pinned -->
```text
route `<name>` (`<method> <path>`) declares status <declared> but its glue answered <answered> through `Ok`: a `#[route]` glue cannot, so this is a hand-built `Route`; answer <declared>, or refuse through `GlueError`, which commits nothing. Nothing this request staged was written.
route `<name>` (`<method> <path>`) refused with a conflict but declares none: a `#[route]` glue cannot, so this is a hand-built `Route`; set `Route.conflict`, or refuse through `GlueError::Api`. Nothing this request staged was written.
route `<name>` (`<method> <path>`) refused with a conflict answered <answered>, not 409: a `#[route]` glue cannot, so this is a hand-built `Route`; build the answer with `conflict_response`, which answers 409. Nothing this request staged was written.
```

The kernel checks each answer a glue has just produced, before anything
commits, and answers these three as a 500 when the glue is a hand-built
`Route` that breaks its declaration: an `Ok` carrying another status (a 409
included), a conflict from a route whose `conflict` is `None`, and a conflict
answered with a status other than 409. Nothing the request staged is written.
A `#[route]` glue answers only what its route declares, so it never meets
them. A copy answered from its intent record is not checked: it replays the
status its first copy was answered with (§5, "Answering 201 or 202, and
refusing with a typed conflict").

### Duplicate registration (`charpente/src/http/app.rs`, `charpente-core/src/db.rs`, mount time)

```text
job "CountUp" registered twice — each #[job] type is mounted once
cron schedule "nightly" scheduled twice — schedule each name once
Ctx::create_session/create_api_key called twice in one request — one credential mint per request
Schema: table "Counter" registered twice — register each #[table] type once
```

The first two are the same shape as the router conflict above, just for a
different registry: `App::mount_jobs([...])` (§6) and `App::schedule(...)`
(§7) panic the moment a name is reused. The third is the once-per-request
mint budget (§5's auth section): `create_session` and `create_api_key` share
one pre-transaction entropy draw, so a request that mints a second credential
of either kind panics. The fourth (§3) is `Schema::table::<R>()` — called
twice for the same `#[table]` type when building the `Schema` passed to
`Db::open`, including registering `Session`, `ApiKey`, or one of the platform's
tables (`charpente.jobs`, `charpente.events`, `charpente.schema_versions`,
`charpente.intents`) yourself
(`App::open`/`Db::open` already register those). Fix in every case:
register that name/type exactly once, and mint at most one credential per
request.

### A hand-built `JobDef`'s Dead coverage key (`charpente/src/http/app.rs`, mount time)

<!-- pinned -->
```text
contract: job "<job>" was mounted with dead_coverage "<key>" — a JobDef's dead_coverage is "dead:" and its name, the coverage key mark_dead_coverage marks for its Dead rows and a sim's require: names; fix: build it from its #[job]'s def(), or set dead_coverage to "dead:<job>"
```

`#[job]` writes `JobDef::dead_coverage` as `"dead:"` and the job's name, so
only a hand-built `JobDef` can disagree with its own name, and
`App::mount_jobs` refuses it before anything runs. The key is what
`charpente_sim::checks::mark_dead_coverage` marks for each Dead row of the job,
and what a sim's `require:` names for its Dead path (§8, "Coverage for a Dead
path").

### Call-site contract panics (`charpente-core/src/db.rs`, `charpente/src/prod.rs`, `charpente/src/kernel/cron.rs`)

<!-- pinned -->
```text
contract: an `enqueue_keyed` app key names the job's external identity — it cannot be empty
Disk paths are relative flat names like "wal/000001.log" — got "<path>"
cron schedule "<name>": interval <duration> exceeds u64 nanos (~584 years) — pick a smaller interval
contract: job "<job>" is outbound, so its enqueue needs an idempotency key drawn from the node's Entropy, and this group has none — Db::transact and Db::begin_group cannot mint; enqueue it from a route, a job or cron (the App's groups mint), or in a test through App::transact_for_tests
contract: tx.now() reads the transaction's time, and this transaction has none — the kernel gives every route, job, job a schedule enqueued and Dead hook its step's time, but Db::transact, Db::begin_group and App::handle carry none; pass one explicitly with Db::transact_at(now, f), Group::set_now(now) or App::handle_at(request, now), or in a test App::transact_for_tests_at(now, f)
contract: Group::set_now is called once, before the group's first stage — every transaction in a group reads the same time
contract: a re-issue of scoped job "<job>" must stay in tenant <id>, the one its Dead record names — re-issue it from its own on_dead, whose ScopedTx is that tenant
contract: a Dead record of job "<job>" <names|lacks> a tenant, but a scoped job carries its tenant and a global one none — the record is made from the row of this job, so reaching here is a platform bug; make it from the job's own row (`DeadRecord::from_row` inside the dispatcher, or a hand-built row that matches the job's tenancy)
contract: a Dead record of job "<job>" has OUTBOUND = <outbound> but <carries|lacks> a key — the record is made from the row of this job, which carries a key exactly when it is outbound; make it from that job's own row, so a pure job's record has no key and an outbound job's has its minted one
```

The first (§4, §6) is `tx.enqueue_keyed(key, job)` handed an empty `key` —
the key is the job's stable identity to the world outside the log, so an
empty one names nothing; pass a real identity (e.g. `format!("receipt:{id}")`)
or use plain `tx.enqueue` if the job has no external identity to protect.
The second (§1) is any `Disk` operation handed a path that is absolute,
empty, or contains a `.`/`..` segment — usually a hand-built `DbConfig`
`store_path`/`wal.dir`; fix: plain relative flat names only. The third
(§7) is a cron interval that overflows `u64` nanoseconds; note §7's timing
caveat — it fires at kernel startup, not at the `.schedule(...)` call, so
under `serve()` it takes the kernel thread down after `serve` has already
returned `Ok`. The fourth (§6) is an outbound job enqueued inside `Db::transact`
or `Db::begin_group`, which have no entropy to draw its idempotency key from:
enqueue it from a route, a job or a cron tick, stage it through
`Db::begin_group_minting` in code that opens its own group, or seed it in a
test through `App::transact_for_tests`. The fifth (§7) is `tx.now()`, or
`enqueue_after` or `reissue_after`, in a transaction that has no time; fix:
give it a time with one of the calls the text names. The sixth (§7) is
`Group::set_now` called twice or after a stage: call it once, right after
opening the group.
The last three are `tx.reissue_at`/`reissue_after` (§6, "Re-issuing a dead
job"): a scoped job re-issued from a transaction that did not open its tenant
(re-issue it from its own `on_dead`), and a `Dead` whose record disagrees with
its job's tenancy or `OUTBOUND`, which only a record built from a hand-built
`JobRow` can carry (build it from the job's own row).

### Record and body size limits (`charpente-core/src/db.rs`, `charpente-core/src/log.rs`, `charpente/src/http/app.rs`)

```text
transaction effects are 20000000 bytes but one log record holds at most 16777216 — split the work into smaller transactions
contract: WAL records are 1..=16777216 bytes — got 0
request body is 65 bytes but the cap is 64 — raise AppConfig.body_cap or send less
```

The first (§4) is `Db::transact`'s own assert: everything one transaction
buffers — every `put`/`delete`/`enqueue`/`emit` — must fit in one 16 MiB
(`1 << 24` byte) log record, checked right before the record is appended.
Fix: split the transaction into smaller ones. The second is the WAL's own
mirrored contract on `Wal::append` (`charpente-core::log::MAX_RECORD_BYTES`)
— the same ceiling, one layer lower; `Db::transact`'s assert fires first in
practice, since it checks the same limit before ever calling `append`. The
third (§5) is `AppConfig::body_cap` (default 1 MiB) rejecting an oversized
request body — this is what fences the first assert from ever seeing raw
network input; production also enforces the cap at the wire, before routing,
with its own near-identical 413 text (`"request body exceeds the N-byte cap
— raise AppConfig.body_cap or send less"`) — code exercised without `serve`
(the sim's kernel and `App::handle` included) only ever sees the kernel-layer
message quoted above, since the wire check is a `charpente::serve`-only path.

### A write route's intent id (`charpente/src/http/intent.rs`, request time)

The 400 for a malformed `Idempotency-Key` (or the header a webhook route
names with `intent = header(...)`), which is also what a write that reaches
`charpente::serve` with no id gets, the 422 for an id reused on a
different request, and the three 409s (a copy of a committed write whose reply
carried a credential or was over 64 KiB, and an id whose record slot another
request's id holds) are quoted, each with what it means, in §5's "Retry-safe
writes".

### Two `Authorization` lines (`charpente/src/serve.rs`, request time)

<!-- pinned -->
```text
a request carries at most one Authorization header — this one carried 2; send one credential
```

`charpente::serve` answers this 400 before the request reaches the kernel,
when it carries more than one `Authorization` header line. It is §5's "Reading
a header and the raw body", under "A header sent on more than one line".

### A route's declared header (`charpente/src/http/mod.rs`, request time)

<!-- pinned -->
```text
`POST /hooks/deliveries` needs the X-Signature header, read into its handler's `sig` argument: a value holding a non-ASCII byte is dropped and arrives as missing, and a route that serves requests without it declares `sig` as `Option<String>`.
the X-Signature header sent to `POST /hooks/deliveries` holds a control character other than a tab, which no HTTP request can carry: the server's HTTP parser refuses such a request before it reaches charpente, so the kernel refuses it too and nothing runs. Send the value without the control character.
```

The first is a request that lacks a header its route reads into a `String`
argument; a value holding a non-ASCII byte, which the server's edge drops,
counts as missing. The second is a declared header holding a control
character other than a tab, refused for a `String` or an `Option<String>`
argument alike: no such request reaches charpente in production, since the
HTTP parser refuses it first, so the kernel refuses it rather than run it.
Both, with the rule for which values count, are in §5's "Reading a header and
the raw body".

### Schema / replay mismatches (`charpente-core/src/db.rs`)

```text
log record references table "widgets" but the Schema does not include it — register it in the Schema passed to Db::open, or migrate the log
```

The WAL holds a record naming a table that isn't in the `Schema` handed to
this `Db::open` call — almost always a `#[table]` type was removed from
your app (or its registration dropped) while old durable data still
references it by name. Fix: register the table again, at least until that
data is migrated away; §3 covers registration.

`can't be migrated from version <old> to version <new>`, `gives two answers for
one row`, `is not the shape that its rows were written in`, `is still at version
<old> and this binary writes version <new>` and `can't be read on this node yet`
are §12's: "A row the migration refuses", "An old shape that isn't the old one",
"Writing rows before the node starts" and "Reading a table that waits for its
migration".

### Poisoned-engine errors (restart-and-recover)

<!-- pinned -->
```text
WAL poisoned by an earlier IO failure — durability is unknown and fsync cannot honestly be retried; restart and recover
engine poisoned: a durable record failed to apply, so machine state no longer matches the log — restart and recover
internal storage failure — the request may or may not have committed; retry after the server recovers: <e>
```

All three describe the same family: an IO failure landed somewhere the
platform cannot honestly shrug off. The first (`charpente-core/src/log.rs`)
is the WAL itself — any failed append or sync leaves the durability of
everything since the last good sync genuinely unknown ("fsyncgate"), so the
log refuses every further operation rather than guess. The second
(`charpente-core/src/engine.rs`) is the apply loop: a record synced
successfully (so it **is** durable) but the state machine then failed to
apply it, meaning in-memory state has diverged from the log — the only
honest response is to stop, not to keep applying against a machine that no
longer matches its own history. The third (`charpente/src/http/app.rs`,
§5's "Ack-after-durable") is how a poisoned engine surfaces to an HTTP
caller: `TxError::Io` after the handler's own logic already returned `Ok`,
so whether the write landed is genuinely unknown from the caller's side too
— the 500 says so instead of guessing. Since group commit that third message
can also reach requests that wrote nothing at all, and can name a write that
is already durable; §5's "Ack-after-durable" states that contract in full. In every case the fix is the same:
restart the process. Recovery (`Db::open`/`Engine::recover`, §3) replays the
WAL from the last checkpoint and is itself idempotent, so restart-and-retry
is always the correct response to any of these three, never a retry loop
against the same live, poisoned handle. `Db::poisoned()` lets the kernel
loop check this directly — per the step-7 ruling, the request arm now stops
serving once a request's own 500 leaves the engine poisoned, rather than
keep accepting traffic against a dead engine.

The stop names *which* poison, because the two imply opposite things about
your data:

<!-- pinned -->
```text
kernel stopped: the engine is poisoned (a request-path IO failure made durability unknowable) — the request received its 500; restart the process to recover from the WAL
kernel stopped: the store handle is dead after a disk IO failure (redb refuses every further operation until you close and re-open the database) — durable state is intact and the WAL is authoritative; restart the process to recover
```

The second is the **store latch**, and it is worth understanding because the
message is reassuring on purpose. redb keeps its own independent "this handle
is broken" flag: any error from its storage backend sets it, after which every
later redb call fails with "close and re-open the database". The usual
trigger is the store's own checkpoint fsync — store applies commit at
`Durability::None`, so the checkpoint is the only store sync charpente asks for
(redb itself also fsyncs the file after growing it).
charpente observes that same condition at its own disk boundary and folds it
into `Db::poisoned()`, so the kernel stops exactly as it does for engine
poison.

Read the message literally: **committed data is safe.** A store latch is not a
durability failure. The WAL is intact and authoritative, and the write whose
checkpoint failed is already in it: its record reached the store before the
checkpoint ran, so it got its 200, and then the kernel stopped.
What died is the *handle*, and with it the node's ability to checkpoint at all,
which is why serving on would be wrong rather than merely untidy: WAL GC and
the `.horizon` breadcrumb both stall behind a checkpoint that can never
succeed again. The remedy is a process restart, which re-opens the database and
replays from the WAL (§3) — the same restart-and-recover exit as every other
error in this family.

The one thing a restart does not fix is the disk. The latch is a *symptom*:
some IO genuinely failed. Restarting on hardware that is still failing will
latch again, probably quickly. Treat a store-latch stop as a hardware signal
first and a charpente event second.

## 10. Replication

One primary accepts writes; followers replay its log and arrive at identical
state (DESIGN §5 — replication is log-position arithmetic, not a merge). At
equal log position a follower holds the same rows, the same job queue and the
same event stream as the primary, and those *contents* match byte for byte.

What it does not mean is a byte-identical store file, and this one bites
operators. redb lays its pages out according to how records were grouped into
write transactions, and grouping is a scheduling accident: a follower that
falls a little behind and catches up in one wide batch commits in a single
transaction what the primary committed in forty. Two perfectly healthy,
fully caught-up nodes therefore hold `tables.redb` files that differ byte for
byte — and so does one node against its own earlier self, since a restarted
node replaying its log cannot reproduce the grouping its live traffic had.

So **do not build a health check that compares store files, their sizes, or
their checksums across nodes.** It will page you for corruption on a cluster
that is exactly converged. Compare log position instead — that is the number
replication is actually about, and it is what `promote` and `switchover` report
(`last_applied`, below) — and if you want to compare content, compare rows.

Replication is asynchronous: a follower acks a record only after it has synced
it locally, and the primary's own ack to a client can be ahead of any
follower, so a failover can lose the records the primary acked but had not yet
shipped (the bounded-loss window, named in the `promote` reply). There is no
sharding and no multi-master — that stance is fixed.

A record's place in the log is a sequence number. `Group::first_seq()` is the
number the group's first staged record takes at commit (`0` on an empty log), and
record `k` takes `first_seq() + k`. `Db::recovered_through()` is the
`last_applied` recovery left when the handle opened (`None` for an empty log),
fixed for the handle's life: everything at or below it survived, everything
above it was cut, and the cut numbers are reused, so a number names a pre-crash
record only against this value.


### A peer from another release is refused

Every `Hello` carries the wire protocol version (`PROTO_VERSION`, 9 in 0.7). A peer
declaring another one is refused at `Hello`, by name, before a frame ships:

<!-- pinned -->
```text
replication protocol version mismatch: this node speaks protocol version <ours>, but the
peer's Hello declared version <theirs> — charpente does not migrate between releases
(DECISIONS §15), so an older node's data directory is refused too; replace it with a fresh
follower running this release
```

Delete the older node's data directory and start it as a follower of the current primary; it
snapshot-seeds from it.

### Configuring a node

A node's *effective* role lives in a durable role file on its data disk; the
`initial_role` in `ReplConfig` only seeds it on first boot, and a mismatch
between the two is surfaced on stderr (the file wins — config never silently
re-roles a node). `listen` is the node's replication address, a port distinct
from its HTTP port; a node without one cannot be promoted remotely.
`peer_secret` authenticates connections to this port: when `Some`, every
inbound `Hello`/control verb must present the same secret (hashed and
compared constant-time) or it is refused and the connection closed before any
state changes; `None` accepts anything inbound. A node with `peer_secret` set
always attaches it outbound, so a half-configured pair works in exactly one
direction — configure the followers first, then the primary (the reverse
would lock the not-yet-configured followers out). A refused inbound gets one
named message, before any state moves:

<!-- pinned -->
```text
peer secret missing or mismatched — set ReplConfig.peer_secret to match this node (or run the CLI verb with --secret)
```

`Some("")` is not a third option: an empty secret would admit any peer that
presents no proof at all — near-`None` inbound, while you believe auth is on —
which is easy to reach through an empty env var or a shell-quoting slip. It is
refused by name where `ReplConfig` is consumed, before any socket or state
work:

<!-- pinned -->
```text
ReplConfig.peer_secret is Some("") — an empty peer secret authenticates any peer that presents no proof, which is almost never what a configured secret intends; set a real secret, or use None to explicitly accept all peers (DESIGN §8)
```

and `--secret ''` on either CLI verb is the same usage error as omitting the
value (`error: --secret requires a value`, exit 2). If you mean "accept every
peer", write `None` and mean it.

The replication wire is plaintext TCP: `peer_secret` authenticates peers, it
does not encrypt the link (a private network is the deployment assumption;
transport encryption is a later milestone). An eavesdropper on the path can
read both the frames and the secret.

`serve::serve_replicated` is `serve` plus replication: same HTTP edge, but the
kernel also runs the replication engine. A `serve::backup` node runs the engine
with no HTTP edge at all — it only follows and keeps a promotable copy.

```rust
use charpente::http::App;
use charpente::prod::ProdDisk;
use charpente::repl::role::Role;
use charpente::repl::ReplConfig;
use charpente::serve;

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn run_primary(app: App) -> std::io::Result<()> {
    let cfg = ReplConfig {
        listen: Some("0.0.0.0:9090".to_string()),
        initial_role: Role::Primary,
        peer_secret: Some("shared-with-every-follower".to_string()),
        strict_witnesses: false,
    };
    // HTTP on 8080, replication on 9090; exits when the kernel stops.
    std::process::exit(
        serve::serve_replicated("0.0.0.0:8080", app, Box::new(ProdDisk::new("./data")?), cfg)?
            .wait(),
    );
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn run_follower(app: App) -> std::io::Result<()> {
    let cfg = ReplConfig {
        listen: Some("0.0.0.0:9091".to_string()),
        initial_role: Role::Follower {
            primary: "primary-host:9090".to_string(),
        },
        peer_secret: Some("shared-with-every-follower".to_string()),
        strict_witnesses: false,
    };
    // HTTP on 8080, replication on 9091; exits when the kernel stops.
    std::process::exit(
        serve::serve_replicated("0.0.0.0:8080", app, Box::new(ProdDisk::new("./data")?), cfg)?
            .wait(),
    );
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn run_backup(app: App) -> std::io::Result<()> {
    let cfg = ReplConfig {
        listen: Some("0.0.0.0:9092".to_string()),
        initial_role: Role::Backup {
            primary: "primary-host:9090".to_string(),
        },
        peer_secret: Some("shared-with-every-follower".to_string()),
        strict_witnesses: false,
    };
    // A backup blocks on the current thread — no HTTP edge, no requests.
    serve::backup(app, Box::new(ProdDisk::new("./backup-data")?), cfg)
}
```

### What a follower does

A follower that starts with an empty data directory gets the primary's log from its first
record, or a copy of the primary's store and the log after it. It gets the copy when the primary
no longer has the whole log, and when a table is above version 1 or still waits for its
migration: the log then has rows from before a migration, and only a build that still has the
step can read those (§12). A table that waits is copied as it is, and the migration follows.

A follower's kernel serves reads and ships its log, but never runs jobs or cron
(those are the primary's — the same store rows, jobs table and all, replicate to
the follower, so its `charpente.jobs` mirrors the primary's Done marks without
re-running anything). An effectful transaction on a follower — any route that
`put`s, `delete`s, `enqueue`s, or `emit`s — is refused with `TxError::NotPrimary`,
which the HTTP layer maps to **421** naming the primary to retry against:

```text
HTTP/1.1 421 Misdirected Request
this node is a read-only follower — writes go to the primary at
primary-host:9090; retry there (the request was not committed)
```

A read-only transaction (no effects) commits on a follower unchanged, so GET
routes work everywhere, except on a table whose migration the follower hasn't
received yet (§12, "Reading a table that waits for its migration"). So does a copy of a write whose intent record the
follower holds: it is answered from the record and writes nothing (§5,
"Retry-safe writes").

### What a restarting primary does

A node that was a durable primary before it restarted, and has not yet
confirmed that none of the followers it shipped to (its "witnesses") were
promoted while it was down, also refuses writes — but it cannot name a
primary the way a follower does, because it does not know whether one
exists elsewhere; it may still be the legitimate one. An effectful
transaction is refused with `TxError::Verifying`, which the HTTP layer maps
to **503** naming the witness set it is verifying:

```text
HTTP/1.1 503 Service Unavailable
this node is not accepting writes yet: it was a primary before restarting and has
not confirmed that its follower 127.0.0.1:7001 was never promoted — reads are being
served normally, and writes resume automatically once that node answers; if it is
gone for good, see GUIDE §10's witness-set remedy
```

**This is not specific to a failover or an incident.** Every restart of a
primary with a non-empty witness set starts this same window — an ordinary
deploy or bounce with nothing wrong included — because the node cannot tell
"I just restarted" from "I restarted after being promoted away from" until
its witnesses answer. If your deploy process writes immediately after
restarting a node, expect this 503 rather than treat it as a bug: in the
common case a witness is alive and reachable, so the window is a round trip
or two, not a stall.

Same as the 421, this is a read-side no-op: a read-only transaction (no
effects) still commits normally, and the gate never touches reads. One thing
follows from it, though. A node in this state can't migrate yet, so after a
deploy that changed a table, reads of that table answer 503 until the witnesses
have answered (§12, "Reading a table that waits for its migration"). Reads of
every other table go on. The state is transient: writes resume automatically the
moment every witness confirms it was never promoted, with no operator action
needed for a witness that answers.

**Where the witness set comes from, and what the check can prove.** A witness
is a node this primary agreed to *ship* to; the addresses are recorded durably
as each shipping session is established, so a single-node primary and one that
never shipped have an empty set and are untouched by any of this — they resume
writable immediately and silently. On a restart with a non-empty set the node
asks each witness one question, "are you a primary now?", and:

- every witness answers *not a primary* → the gate opens and writes resume;
- a witness answers *as a primary* → it was promoted or handed off to while
  this node was down, so this node **refuses to serve at all** and says so,
  naming both remedies (if the other timeline is the one to keep, re-seed
  this node: clear its data directory and restart it configured as a follower
  of the other node, never with its primary config, which brings the cleared
  node up as a second writable primary; or stop the other node, clear this
  node's witness set, and restart it if these records are). It never demotes
  itself: it cannot know which timeline you want, and the writes it acked are
  not the platform's to discard;
- a witness cannot be reached, or answers something that says nothing about
  its role (a mismatched peer secret, protocol version, or schema digest — or
  bytes this node cannot decode at all, which is what you get when something
  other than a charpente node has taken over the address) →
  by default reads keep flowing, writes keep being refused, and after 30
  seconds (`WITNESS_DEADLINE_NANOS`) the node prints one notice on stderr
  naming what is still unresolved and why. It keeps probing; an unreachable
  witness that comes back resolves the gate on its own. Set
  `ReplConfig::strict_witnesses` to stop instead — see below.

The bound is worth stating plainly: this proves *none of the nodes I shipped
to is a primary now*, not *no other primary exists*. If the follower you
promoted was never in this node's witness set — it was promoted after a
switchover chain, say — this node resumes, and you are back to the hazard the
promote warning below describes.

A gated node is also still a replication peer: withholding writes does not
take it off the wire. It keeps accepting `Hello`s, keeps shipping catch-up to
peers that already hold a prefix of this timeline, and re-seeds a **recorded
witness** that returns with an empty data dir — the fresh-data-dir remedy this
section prescribes below, and precisely what lets the gate resolve. But it
**refuses to seed a brand-new follower** until verification finishes, and a
refused newcomer is not recorded as a witness (the refuse arm never assigns
`listen`, so `record_witnesses` never sees it):

<!-- pinned -->
```text
cannot seed a new follower yet: this node restarted as a primary and is still
verifying its witnesses — it has not confirmed that none of the followers it
had shipped to was promoted while it was down, so seeding would copy a
timeline it does not yet know it owns. This clears on its own once every
witness answers, and an existing follower's catch-up is unaffected meanwhile.
If the witnesses are permanently gone, see GUIDE §10 — note that clearing the
witness file re-opens the dual-primary gap it exists to close.
```

A positioned follower this node had not yet recorded, catching up normally,
can still be newly recorded as a witness while verifying — but it joins
neither the probe set nor the 503's list, both of which were fixed when the
gate closed, so it constrains only the *next* restart, not this one.

Under a witness that is gone for good, this means a brand-new follower cannot
join at all until you intervene — the escape hatch below (editing or deleting
the `witnesses` file, and the gap it re-opens) is the only way forward. This
costs little in practice: a gated node already refuses writes, so the only use
for a newly-seeded follower would be promotion, which is exactly the harm the
gate exists to prevent.

**Stopping instead of serving reads.** `ReplConfig::strict_witnesses` (default
`false`) changes the third outcome only. With it set, a node whose witnesses
are still unreached at the 30-second deadline stops rather than serving reads
it cannot write to. The other two outcomes are unaffected: every witness
answering *not a primary* still opens the gate, and one answering *as a
primary* still refuses regardless of this flag.

Two things about it are easy to get wrong. It is **not** "refuse to start":
whether a witness is unreachable is only established by probing, so a strict
node starts, serves reads for the whole 30-second window, and only then stops.
And **the stop reaches a supervisor on every node shape** (§5): under
`serve::backup` the error returns from the call, and under
`serve::serve_replicated` the kernel's stop ends the process through
`Server::wait` (§5) with status 1 — so a supervisor restarts it, and keeps
restarting it until a witness answers.

**The escape hatch, and its cost.** A follower that is permanently
decommissioned stays in the witness set forever, and a primary whose only
witness is gone for good will not accept writes until you intervene. Retention
is deliberately conservative — a decommissioned node *could* have been promoted
before it was decommissioned — so the exit is manual: stop the node and delete
both `witnesses.0` and `witnesses.1` from its data directory. Do that **only**
when you are certain no follower of this node was ever promoted: an empty
witness set lets it resume as a primary unchecked, which is exactly the gap the
set exists to close.

### Promotion and switchover

Two operator moves change which node is primary, both crash-safe on the durable
role file:

- **`promote`** is the bounded-loss failover: a follower or backup flips to
  primary and starts accepting writes immediately. Records the dead primary
  acked but had not shipped are lost — the reply names the `last_applied` it
  promoted at so the window is explicit.
- **`switchover`** is the zero-loss, planned handoff: the current primary
  write-stops and *drains* to the target follower, and only once the follower
  holds every record does it hand off — no acked record is lost. The follower
  shows it holds them by acking them, or, when it reconnects already caught up,
  by the position its `Hello` carries. If the target cannot catch up before the
  deadline, the switchover aborts and the primary resumes.

**A clock behind the data.** The node that becomes primary checks its wall clock
against the latest time its data directory recorded (§7, "Clock errors"). More
than 60 s behind, a `promote` answers `CtrlErr` with `refusing to promote: …` and
the node stays a follower; a switchover's target completes the hand-off, and its
kernel then stops with the same text. A follower within 60 s of that time
promotes, and the wall time it hands out starts at the recorded time rather than
at its own clock's.

**A migration that hasn't finished.** A follower can hold tables that the primary had not
migrated to the end. A `promote` runs the steps over their rows in memory first. If one is
refused, it answers `cannot promote:` with the text of §12, "A row the migration refuses",
and the node stays a follower. Otherwise the new primary migrates before it answers.

**Calls in flight at a failover.** The kernel's in-flight table of outbound calls lives in
memory and is dropped when the primary stops. The new primary finds each unfinished
outbound job Pending in the replicated log and re-calls it with the same idempotency key,
so a remote that dedupes sees a repeat. A call the old primary made from a record it
acked but never shipped is outside the surviving timeline: the remote saw it, and no
record on the new primary says so. That is `promote`'s loss window extended to external
effects, named and not closed. The key bounds it, since a job the new timeline never saw
cannot collide with a key it mints.

**Once the hand-off is sent, there is no abort.** The deadline aborts a
switchover only while the target is still catching up. After the hand-off is
sent, the target may already be the primary, so the old primary never resumes
writes on its own. A target that loses the hand-off (its connection drops, or it
restarts before applying it) and reconnects at least a heartbeat (1 s) before
the deadline is sent it again: the resend goes out on the old primary's next
step, which the reconnected session's heartbeat brings within a second. If no
confirmation returns before the deadline, the old primary stays
write-stopped and replies with both possible answers to "did the target take
it?":

<!-- pinned -->
```text
switchover to <to>: the hand-off was sent at seq <seq> but no confirmation
returned before the deadline — this node stays write-stopped and will not resume
writes on its own, because <to> may already be the primary. If <to>'s role file
says primary, restart this node to resolve against <to>: it rejoins as <to>'s
follower. If it still says follower, <to> has not taken the hand-off yet and no
node accepts writes: promote it (charpente promote --node <to>) — it confirmed it
holds every record up to seq <seq> and this node has accepted no write since, so
its reply names last_applied Some(<seq>) and nothing is lost — then restart this
node to resolve against <to>. If the promote answers "cannot promote: this node
is already the primary", <to> took a hand-off still in flight at the deadline:
just restart this node
```

Nothing resends the hand-off after this reply. A target that still says
follower is in one of two states:

- **The hand-off is still in flight.** The drain and the hand-off share one
  deadline, so a hand-off sent late in the window may still be on its way. The
  target can take it after the reply and become the primary, which is the first
  case. A promote sent after that answers `cannot promote: this node is already
  the primary`, and the reply's last sentence says what that means: restart the
  old primary.
- **The target was down past the deadline**, or came back within a heartbeat
  of it, too late for the resend. Nothing changes on its own, and
  restarting the old primary alone does not help: it comes back still handing
  off, and resolves only once the target answers as a primary. Promote the
  target, as the reply says.

**After a `promote`, the old primary must be wiped before it is ever started
again.** Its durable role file still says `Primary`, and the durable role always
wins over config, so restarting it as it was configured brings up a *second*
primary again, on a timeline that has already diverged from the one you
promoted.

In the ordinary case the witness gate above catches exactly this — the promoted
node is one the old primary had shipped to, so it is in the witness set, and the
restarted box asks it, hears "I am a primary", and refuses to serve rather than
acking writes nobody will ever see again. **Do not lean on that instead of the
wipe.** The check is bounded by the witness set, so a node promoted after a
switchover chain (one this primary never shipped to) is invisible to it; the
verdict is a refusal to run, not a repair; and any write the resurrected box
acked before you noticed is still destroyed by the only remedy there is. So:
promote the follower, then treat the old box as a *new* node — stop it, clear
its data directory, and restart it **configured as a follower of the new
primary**, so it re-seeds from it. Change its startup config before that
restart: with the role file gone, config alone decides the role, and a cleared
node started with a primary config comes up as a second writable primary that
no witness gate can see, because the witness set goes with the directory too.
A switchover does not have the restart hazard (the handed-off primary demotes
itself durably), but its durable demotion lives in that same role file: wipe a
switchover-demoted primary and restart it with its old primary config, and it
too comes up as a second writable primary. Every re-seed, after a promote or
a switchover, restarts the cleared node configured as a follower of the
current primary (DESIGN §5).

Both travel as control messages over the replication port, issued with the
`charpente` CLI:

```bash
charpente promote --node <addr> [--secret <s>]
charpente switchover --primary <addr> --to <addr> [--secret <s>]
```

`<addr>` is a node's *replication* address (`ReplConfig.listen`), never its
HTTP port. `--secret` is the target node's `peer_secret` proof — required
whenever that node is configured with one; absent, `None` is sent, which a
`peer_secret: None` node accepts and a configured one refuses. Both verbs
connect, send the control message, and poll for a reply up to the same 30s
deadline the primary's own switchover drain is bound by
(`SWITCHOVER_DEADLINE_NANOS`); the node's own words are the product surface,
forwarded verbatim:

- exit 0 — `CtrlOk`, printed to stdout (e.g. `promoted to primary at
  last_applied Some(41) — …`).
- exit 1 — `CtrlErr` or `Refuse`, printed to stderr (a refusal: already
  primary, no matching follower session, switchover deadline exceeded, a
  missing/mismatched `--secret`, a Pending job of a foreign shape (§6), …).
- exit 2 — usage, connect, or timeout failure (bad flags, the node
  unreachable, no reply before the deadline) — never a node-level decision.

When a follower's own local copy is unrecoverable — media corruption below its
checkpoint horizon, or a log directory a crash left gapped — the fix is not a
local repair but a restore: re-seed the damaged node from a healthy replica as
a fresh follower, promoting the replica first if the damaged node was the
primary. Clear the damaged node's data directory and restart it configured as
a follower of the current primary, never with a primary config (the promote
warning above says why), and its snapshot rebuilds the whole state, no log
replay. This is the promise a single node cannot make and a replicated
deployment can: a record one node loses to media corruption survives on
another.

The same deliberate re-seed applies to a follower that comes back holding data
after being offline past the primary's retention window (`retain_segments`):
the primary has GC'd the frames that would prove the follower's records are a
prefix of its timeline, so it refuses to re-seed it automatically — naming
both positions and both remedies — rather than risk silently overwriting a
follower that is actually *ahead* of a primary that forked behind it. If the
follower truly just lagged, stop it, clear its data directory, and restart it
configured as a follower of the primary, never with a primary config;
it re-seeds from a snapshot and converges.
charpente's own replication suite applies that remedy itself in exactly one
case: a follower it rebuilt from the surviving primary, provided the primary has
never recovered. What proves that follower a prefix of the primary's timeline is
this handshake, not the wipe: the rebuild converged only once the primary
accepted the follower's `Hello`. Wherever it cannot prove that, it leaves the
refusal standing, and so should you.

A role file torn by a crash refuses the boot by name, because a torn role cannot
be told from a real one. If the node never finished its first boot, delete the
`role` file and the node re-initializes from config. Otherwise a role flip tore
it — a `promote`, either end of a `switchover`, or an aborted one — and the
node's data is intact: delete the `role` file and restart the node configured
as a follower of the writable primary if another node is serving as one, and
as primary only if none is. Never restart it as primary beside a writable
primary: after a promote nothing stops it becoming a second one, because the
promote cleared the node's witness set before its flip. Restarting it as the role the
flip was writing is not the same rule either: a node whose switchover tore at
its first step, `handing-off`, never handed anything off, and restarted as
`handing-off` it stays write-stopped. A restore from a replica works too, as a
re-seed configured as above.

## 11. Realtime

SSE subscribers tail the log through a materialized `charpente.events` table with
exact resume: a client that reconnects with its last-received id provably misses
nothing (DESIGN §6, PLAN M1's exit criterion). Nothing here needs a message broker
— `tx.emit`/`tx.emit_keyed` write into the same committing log record as everything
else in the transaction, and delivery reads that table the same way the job
dispatcher reads `charpente.jobs`.

### `#[event]`

```rust
use charpente::wire::WireU64;
use charpente::{Event, event};

#[event(global)]
struct HTTPEvent {
    code: u16,
}

#[event(global)]
struct InvoicePDFSent {
    invoice: WireU64,
}

fn names() -> (&'static str, &'static str) {
    (HTTPEvent::NAME, InvoicePDFSent::NAME) // ("http_event", "invoice_pdf_sent")
}
```

An `#[event(...)]` says which tenancy the event has (next subsection), and derives five things a plain struct doesn't have: `Codec` (the log/table
format — the same machinery `#[table]`/`#[job]` use), `impl Event` (`NAME`, the wire
and delivery-filter name), `serde::Serialize` (the JSON a subscriber receives),
`Wire` (that JSON's schema, so `charpente describe` and a generated client can name
the payload type — which is also why a bare `u64`/`i64` field is a compile error
here, exactly as in a route's request or response: use `Id<T>` for a row id, or
`WireU64`/`WireI64`), and an `EventEntry` impl so `events![...]` can collect the type
(next section). It also derives `Event::Scope`, the tenant type the event belongs to (`Unscoped` for a global one), and `Event::FINGERPRINT`, a structural fingerprint of the payload's fields (§12's helper) that a scoped event continues with its tenant's `NAME`, recorded beside every emit; delivery decodes a stored
event only under the shape it was written with (see "Changing an event" below). A
`#[job]` payload has no `Wire` requirement, because it never leaves the process — only
an event's payload is itself a wire document.
`NAME` is the snake_case of the type name, computed at compile time — not a name you
choose, so it can never drift from the type. The splitting rule inserts `_` before an
uppercase letter that follows a lowercase letter or digit, and before the *last*
letter of a run of capitals when that letter is immediately followed by a lowercase
one — so a whole acronym run stays one word except right at its boundary with the
next word: `NoteAdded` → `note_added`; `HTTPEvent` → `http_event` (the run `HTTP`
stays together, splitting only where the trailing `E` turns out to start `Event`);
`InvoicePDFSent` → `invoice_pdf_sent` (`PDF` stays together, `S` starts `Sent`).

### An event's tenancy: `global` or `scoped_by`

An event says which tenancy it has, and neither is the default:
- `#[event(global)]` belongs to no tenant. It is emitted on a bare `Tx` (from inside a scope, through the explicit deref `(*tx).emit(…)`), and only a global `Subscription::of` feed receives it.
- `#[event(scoped_by = Org)]` belongs to one tenant. It is emitted only on that tenant's `ScopedTx`, which records the tenant beside the event, and only that tenant's feed receives it. That feed is built from the same `ScopedTx` the subscriber's scope line returned.

A bare `#[event]` is a compile error naming both. The two sides are checked against each other by type, so no string names a tenant anywhere in the app:

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, Ctx, Cursor, Subscription};
use charpente::wire::WireU64;
use charpente::{Id, Scoped, Subscribe, Tenant, Tx, Wire, event, route, table};
use serde::{Deserialize, Serialize};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("org:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not a member of org {}",
                scope.raw()
            )))
        }
    }
}

#[table(scoped_by = Org)]
struct Invoice {
    id: Id<Invoice>,
    paid: bool,
}

/// Belongs to one org: only that org's feed receives it.
#[event(scoped_by = Org)]
struct InvoicePaid {
    invoice: Id<Invoice>,
}

/// Belongs to no org: every global feed receives it.
#[event(global)]
struct MaintenanceScheduled {
    minutes: WireU64,
}

#[derive(Wire, Serialize, Deserialize)]
struct MaintenanceBody {
    minutes: WireU64,
}

#[route(POST "/orgs/:org/invoices/:id/pay", auth)]
fn pay(tx: &mut Tx, org: Id<Org>, id: Id<Invoice>, ctx: &Ctx) -> Result<(), ApiError> {
    let mut tx = tx.scope::<Org>(org, ctx)?;
    let mut invoice = tx.get(id)?.ok_or(ApiError::NotFound)?;
    invoice.paid = true;
    tx.put(&invoice);
    tx.emit(InvoicePaid { invoice: id }); // recorded with this org
    Ok(())
}

#[route(POST "/maintenance", auth)]
fn schedule_maintenance(tx: &mut Tx, body: MaintenanceBody) -> Result<(), ApiError> {
    tx.emit(MaintenanceScheduled {
        minutes: body.minutes,
    }); // recorded with no org
    Ok(())
}

/// One org's feed. The scope line admits the subscriber, and the feed built
/// from what it returns carries that org: it receives this org's
/// `InvoicePaid` rows and nothing else.
#[route(SSE "/orgs/:org/feed", auth, emits(InvoicePaid))]
fn org_feed(
    tx: &mut Tx,
    org: Id<Org>,
    ctx: &Ctx,
    cursor: Option<Cursor>,
) -> Result<Subscription, ApiError> {
    let tx = tx.scope::<Org>(org, ctx)?;
    Ok(tx.subscription::<InvoicePaid>().cursor(cursor).into())
}

#[route(SSE "/maintenance/feed", public, emits(MaintenanceScheduled))]
fn maintenance_feed(
    tx: &mut Tx,
    ctx: &Ctx,
    cursor: Option<Cursor>,
) -> Result<Subscription, ApiError> {
    let _ = (tx, ctx);
    Ok(Subscription::of::<MaintenanceScheduled>().cursor(cursor))
}
```

Every mismatch is a compile error, never a feed that silently receives nothing:
- A scoped event on a bare `Tx` (`tx.emit`, `tx.emit_keyed`), or in a global feed (`Subscription::of`, `.and`), names no tenant. rustc prints the note below.
- A global event through `ScopedTx::emit` is E0271, "type mismatch resolving `<SystemNotice as Event>::Scope == Org`", with "expected this to be `Org`" pointing at the event's `#[event(global)]`. A global event emitted from inside a scope is written `(*tx).emit(ev)` in a handler, and `(**tx).emit(ev)` in a scoped job's `run`, which holds `&mut ScopedTx`.
- An event scoped by another type, through `ScopedTx::emit`, `tx.subscription::<Ev>()` or its `.and::<Ev2>()`, is the same E0271, its "expected this to be `Org`" pointing at that event's own `#[event(scoped_by = …)]`. So is a global event on a tenant feed.

The tenant rides the record beside the event, apart from any app key. `tx.emit_keyed(key, ev)` inside a scope records both, and `.key(…)` on either kind of feed narrows it further by that app key (a per-user feed, say). A key never names a tenant.

A scoped event's fingerprint continues its fields' fold with its tenant's `Tenant::NAME` (§16). So moving an event between `global` and `scoped_by`, or between two tenant types, is a change of shape, handled like any other ("Changing an event", below). Two same-named events scoped by two tenant types never share a shape, because the tenant census gives every tenant type the app mounts its own `NAME` (§16). So where the two types' raw ids coincide, one's row is never delivered to the other's feed. It meets that feed as a foreign shape, which ends the feed with `charpente.reshaped` rather than decoding. `mount_events` refuses two events with one name, so an app that mounts every event it emits never meets this.

The bound alone would not hold that for a hand-written `impl Event`, which states its own `FINGERPRINT`. One declared `type Scope = Team`, with `NAME` and `FINGERPRINT` copied from `Org`'s event, meets every `Team` bound. Emitted in `Team` 1, or subscribed in `Team` 1's feed, it would write into or read from `Org` 1's feed. So every typed site that names an event type also checks its shape at build time, against the tenancy its own bound names. `Event::PAYLOAD_FINGERPRINT` is the payload's field fold before any tenant is mixed in: `#[event(scoped_by = Org)]` states it, and for a global event it defaults to `FINGERPRINT`, so a hand-written scoped impl states it too, or the default fails the check below. `ScopedTx::emit`/`emit_keyed`, `tx.subscription::<Ev>()` and `TenantFeed::and` require `FINGERPRINT == scoped_fingerprint(PAYLOAD_FINGERPRINT, S::NAME)` for their own `S`. `Tx::emit`/`emit_keyed`, `Subscription::of` and `Subscription::and` require `FINGERPRINT == PAYLOAD_FINGERPRINT`. The check is a `const` block, so a violation fails the build, as rustc's E0080 naming the instantiation (`ScopedTx::<'_, '_, Team>::emit::<Spy>`, say), never a request. Like every post-monomorphization error, `cargo build` and `cargo test` report it and `cargo check` does not. The two texts, scoped and global:

<!-- pinned -->
```text
contract: a scoped event's recorded shape is its payload's field fold mixed with its declared tenant's NAME — `FINGERPRINT == scoped_fingerprint(PAYLOAD_FINGERPRINT, <S as Tenant>::NAME)` for an event scoped by `S` — and this event's is not; the likely causes are a hand-written `impl Event` that states `FINGERPRINT` but not `PAYLOAD_FINGERPRINT`, which then defaults to `FINGERPRINT` (a scoped event states both), or one whose `FINGERPRINT` was copied from another event type, or whose `type Scope` names another tenant than the one its `FINGERPRINT` mixes, either of which would let its rows read as another tenant type's event; fix: derive it with `#[event(scoped_by = S)]`, or set `PAYLOAD_FINGERPRINT` to its fields' fold and `FINGERPRINT` to `charpente::core::db::scoped_fingerprint(Self::PAYLOAD_FINGERPRINT, <S as Tenant>::NAME)` (docs/GUIDE.md §11, "An event's tenancy")
contract: a global event's recorded shape is its payload's field fold alone — `FINGERPRINT == PAYLOAD_FINGERPRINT` for an event whose `type Scope` is `Unscoped` — and this event's two differ, so its rows would read as another event type's; the likely cause is a hand-written `impl Event` whose `FINGERPRINT` was copied from a scoped event, or whose `type Scope` was changed to `Unscoped` and its `FINGERPRINT` was not; fix: derive it with `#[event(global)]`, or set `FINGERPRINT` to its fields' fold and drop `PAYLOAD_FINGERPRINT`, which defaults to it (docs/GUIDE.md §11, "An event's tenancy")
```

A global event's text guards consistency, not a door: `Subscription::admits` already keeps every global feed off every tenant's rows. A hand-written scoped event that passes the check is shaped exactly as `#[event]` would shape it:

```rust,ignore
impl Event for InvoiceVoided {
    const NAME: &'static str = "invoice_voided";
    const PAYLOAD_FINGERPRINT: u64 = 0x5e3a_91c4_07d2_6b18; // its fields' fold (§12's helper); illustrative
    const FINGERPRINT: u64 = scoped_fingerprint(Self::PAYLOAD_FINGERPRINT, <Org as Tenant>::NAME);
    type Scope = Org;
}
```

Two limits stay outside the check, stated rather than engineered around. First, a `PAYLOAD_FINGERPRINT` chosen so that its mix with `Team`'s `NAME` equals `Org`'s fingerprint passes it. FNV-1a is not a cryptographic hash, so such a value can be computed, and computing it is a bypass built on purpose in app code, which no type check refuses: it needs no `Db`, only a hand-written `impl Event` and the arithmetic. Second, the `NAME` the check mixes is only as unique as the tenant census makes it. A tenant type the app reaches only through an event it never mounts is outside the census. So two tenant types under one `NAME`, one of them never mounted, mix alike, and their same-named, same-field events share a shape. Mount every event with `events![…]` (next subsection), and `mount_events` refuses the pair before the app serves.

What `#[event]` rejects, all compile errors naming the contract and the fix. The first is the one every event meets once, and the next three are its neighbours (§9 lists the rest):

<!-- pinned -->
```text
`<event>` declares no tenancy — an event says which, and neither is the default: add `global` or `scoped_by = <Tenant>` to this attribute's arguments, keeping its others. `scoped_by = <Tenant>` if it belongs to one tenant (it is emitted from inside that tenant's scope, and only that tenant's feed receives it); `global` if it belongs to no tenant (it is emitted on a bare `Tx`, and only a global `Subscription::of` feed receives it).
`global` and `scoped_by = <scope>` on one event — an event is one or the other; drop one
`global` given twice — write it once
`scoped_by` given twice — write it once
```

A scoped event where no tenant is named is an unsatisfied bound. rustc prints this note with your event and scope in place of `<event>` and `<scope>` (§16 shows it rendered):

<!-- pinned -->
```text
`<event>` is a tenant-scoped event (`#[event(scoped_by = <scope>)]`), and a bare `Tx` or a global `Subscription` names no tenant
emit it and subscribe to it inside the tenant it belongs to:
    let mut tx = tx.scope::<<scope>>(scope, ctx)?;
    tx.emit(event); // recorded in this tenant
and, in an SSE handler, that tenant's feed (`use charpente::Subscribe;`):
    Ok(tx.subscription::<<event>>().cursor(cursor).into())
a job that emits it takes `scoped_by = <scope>` in place of `global` among its `#[job(…)]` arguments, keeping the others, and emits through the `ScopedTx` its `run` receives
```

### Registering events: `events![...]` and `mount_events`

Like `jobs![...]`, `events![...]` collects descriptors explicitly and
`App::mount_events(...)` registers them — but for a different purpose. This
registry is read by `charpente describe` (and by the client generator
downstream of it), by the mount-time tenant census (a scoped event's tenant type
joins it, §16, "One `NAME`, one tenant type"), and by **nothing on the delivery
path**: emitting and subscribing work exactly the same whether or not an event is
registered, because `Subscription::of::<Ev>()` and `tx.subscription::<Ev>()` capture
their encoders at the subscribe site. What registration buys is that the event, and
its payload type, appear in the contract at all, and that its tenant type is checked
against every other the app names:

```rust
use charpente::http::{App, AppConfig};
use charpente::prod::{ProdDisk, ProdEntropy};
use charpente::wire::WireU64;
use charpente::{Schema, event, events};

#[event(global)]
struct NoteAdded {
    note: WireU64,
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn build_app(data_dir: &str) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(ProdDisk::new(data_dir)?),
        Schema::new(),
        Box::new(ProdEntropy::new()?),
        AppConfig::default(),
    )?
    .mount_events(events![NoteAdded]))
}
```

That app's `Contract.events` carries one entry — `{"name": "note_added",
"payload": "NoteAdded", "scoped_by": null}` — and `NoteAdded`'s own field schema
joins `"types"` beside the route types (§13). `scoped_by` is `null` because `NoteAdded` is `global`. For an
`#[event(scoped_by = Org)]` it names the tenant type by its `Tenant::NAME`
(`"Org"`). An event's tenancy is a declaration on its type, so the contract
states it. An app key is a call-site choice (`tx.emit_keyed`), so the contract
lists no keys.

Mounting the same event type twice — in one `mount_events` call, or across
several — panics at mount time: `"event \"note_added\" registered twice —
each #[event] type is mounted once"`. The name in that message is the event's
`NAME` (snake_case), not the Rust type name.

### Emitting: `tx.emit` and `tx.emit_keyed`

```rust,ignore
impl Tx<'_> {
    pub fn emit<Ev: UnscopedEvent>(&mut self, event: Ev);                            // a global event
    pub fn emit_keyed<Ev: UnscopedEvent>(&mut self, key: impl Into<String>, event: Ev);
}
impl<S> ScopedTx<'_, '_, S> {
    pub fn emit<Ev: Event<Scope = S>>(&mut self, event: Ev);                        // an event scoped by S
    pub fn emit_keyed<Ev: Event<Scope = S>>(&mut self, key: impl Into<String>, event: Ev);
}
```

`UnscopedEvent` is exactly the events declared `global`. It is sealed, so `impl UnscopedEvent for InvoicePaid {}` is itself refused (§16).

Both buffer into the transaction's effects exactly like `enqueue`/`enqueue_keyed` —
nothing is visible to a subscriber until the transaction's one log record commits.
`emit_keyed`'s key is an app filter (a user's subject, a room name — whatever a
`Subscription` should be allowed to narrow on); the platform never parses it, only
exact-matches it at delivery (`Subscription::key`, below). The match rule is exact on
both sides: an *unkeyed* subscription (no `.key(...)`) receives every event of its
types, keyed or not; a *keyed* subscription receives only events whose key is an exact
match — which means a keyed subscription does **not** receive `tx.emit` (unkeyed)
events, since no key equals the absence of one. A key is not a tenant: which tenant an
event belongs to is recorded by the scope it was emitted in (next), never spelled as a
string.

### Emitting inside a tenant, and the tenant feed

Inside a tenant scope you do not choose. `tx.emit` and `tx.emit_keyed` on a `ScopedTx`
— the handle `tx.scope::<Org>(org, ctx)?` returns — record the scope's tenant in the
event's own row, apart from any key, so a transaction that had to be admitted to reach a
tenant's rows cannot hand that tenant's event to anyone outside it:

```rust,ignore
// on ScopedTx<'_, '_, S>:
pub fn emit<Ev: Event<Scope = S>>(&mut self, event: Ev)                                // recorded in this tenant
pub fn emit_keyed<Ev: Event<Scope = S>>(&mut self, key: impl Into<String>, event: Ev)  // the same, plus the app's key
```

A tenant's feed is built from the same scope: `tx.subscription::<Ev>()` on the
`ScopedTx` (the `charpente::Subscribe` trait) returns a `TenantFeed` carrying that
tenant, and `.into()` makes it the handler's `Subscription`:

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, Ctx, Cursor, Subscription};
use charpente::wire::WireU64;
use charpente::{Id, Scoped, Subscribe, Tenant, Tx, Wire, event, route, table};
use serde::{Deserialize, Serialize};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("member:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not a member of org {}",
                scope.raw()
            )))
        }
    }
}

#[event(scoped_by = Org)]
struct NoteAdded {
    n: WireU64,
}

#[derive(Wire, Serialize, Deserialize)]
struct NoteBody {
    n: WireU64,
}

/// Recorded in `org`: the row carries the tenant, apart from any key.
#[route(POST "/orgs/:org/notes", auth)]
fn add_note(tx: &mut Tx, org: Id<Org>, body: NoteBody, ctx: &Ctx) -> Result<(), ApiError> {
    let mut tx = tx.scope::<Org>(org, ctx)?;
    tx.emit(NoteAdded { n: body.n });
    Ok(())
}

/// `org`'s feed: the scope that admitted the subscriber builds it, so it
/// delivers only events recorded in `org`.
#[route(SSE "/orgs/:org/feed", auth, emits(NoteAdded))]
fn feed(
    tx: &mut Tx,
    org: Id<Org>,
    ctx: &Ctx,
    cursor: Option<Cursor>,
) -> Result<Subscription, ApiError> {
    let tx = tx.scope::<Org>(org, ctx)?;
    Ok(tx.subscription::<NoteAdded>().cursor(cursor).into())
}
```

Delivery compares tenancy exactly. A tenant's feed receives only the events recorded in
its own tenant — never another tenant's, never a global one — and a global subscription
(`Subscription::of`) never receives an event recorded in a tenant, tenant 0 included,
whatever key it narrows on. Nothing in the app spells a tenant as a string, on either
side. `.key(...)` still narrows a tenant feed further, by the app's own key.

An emit that genuinely belongs to no tenant is written `(*tx).emit(…)` — the same
explicit deref an unscoped table access takes — and `(**tx).emit(…)` in a scoped job's
`run`, which holds `&mut ScopedTx`. It is recorded with no tenant and reaches global
subscriptions only. A tenant feed carries only the events `TenantFeed::and` added before
`.into()`: `Subscription::and` adds global events, so on a tenant feed it panics rather
than build a subscription that could never deliver what it names:

<!-- pinned -->
```text
Subscription::and: event "<name>" is added to a tenant feed after .into() — Subscription::and adds global events, and a tenant feed receives only its own tenant's events, so this one could never arrive; add the tenant's events with TenantFeed::and before .into(), and serve global events on a subscription of their own
```

A tenant feed matches its tenant by type as well as by id. Its events are declared
`scoped_by` that type (the bound), each one's fingerprint carries the type's `Tenant::NAME`,
and the feed's builders check at build time that it does, so a hand-written impl cannot
copy another type's ("An event's tenancy", above, with its two stated limits). So where
two tenant types' raw ids coincide, one type's events never reach the other's feed.
A same-named event of the other type meets the feed as a foreign shape and ends it with
`charpente.reshaped`, never decoded. `mount_events` refuses two events with one name, so
an app that mounts every event it emits never meets that.

This is the realtime face of tenant scoping, and it is documented here rather than twice:
§16 covers the mechanism it belongs to — declaring `scoped_by`, writing the scope's
`authorize`, and the cross-tenant capability — and points back here for the emit and
subscribe shapes above.

One contract rides along with the `Serialize` derive: every `#[event]` payload must be
plainly JSON. serde_json writes a map key quoted when it serializes as a string, a
number or a bool, and refuses any other key (a `Vec<u8>`, tuple or struct key, say) and
a non-finite float key. It does not refuse a `NaN` or infinite float value — it writes
`null`, so a client receives `null` where a number was. Neither is caught at emit time
(the log stores `Codec` bytes; JSON encoding happens at delivery). An event that fails
to encode fails its own tail and never the node: the stream ends with one terminal
frame, the same frame a stored event whose bytes do not decode gets:

<!-- pinned -->
```text
event: charpente.error
data: {"event":"<event>","id":<id>,"error":"<message>"}
```

The frame has no `id:` line, so the client's `Last-Event-ID` stays before the event
and every reconnect ends at the same row, the way a corrupt table row answers 500 on
every read. The `error` text names the event and the fix: for an encode failure,
`event <name> failed JSON encoding: <serde_json's message> — every #[event] payload
must be plainly JSON (GUIDE §11); fix the emitting code`. A payload that fails to
decode although its recorded shape matches this binary has two possible causes, and
the text names both with their fixes: a change inside a type one of its fields holds,
which the fingerprint cannot see (§12) — restore that type's old definition and put the
new one in a new `#[event]` type under a new name ("Changing an event" below) — or
corrupt bytes — restore the node from its archive (§15) or re-seed it from its primary
(§10). A row whose own envelope is corrupt gets the same frame, with `id` naming the
first event this tail had not yet received and no `event`. The envelope is what holds a
row's name and key, so such a row ends every tail whose scan reaches it, whatever the
tail subscribes to or filters on. The frame also arrives in place of the whole batch the
row was read in (up to 64 rows): the good rows before it in that batch are withheld too,
and every reconnect from the client's cursor withholds them again.

### The SSE route and `Subscription`

`#[route(SSE "/path")]` is a route flavor, not a different mounting mechanism —
`routes![...]` and `App::mount` treat it exactly like `#[route(GET ...)]`. Its
handler signature is fixed, and unlike a plain route neither trailing argument is
optional:

```rust,ignore
fn handler(tx: &mut Tx, [captures,] ctx: &Ctx, cursor: Option<Cursor>)
    -> Result<Subscription, ApiError>
```

`#[route]` reads that return type as written, before type aliases resolve, so spell it out:
`Result<Tail, ApiError>` with `type Tail = Subscription` is refused, and the error names
the spelling that compiles.

```rust
use charpente::event;
use charpente::http::{ApiError, App, AppConfig, Ctx, Cursor, Method, Request, Subscription};
use charpente::kernel::{Kernel, SimSource};
use charpente::wire::WireU64;
use charpente::{Schema, Tx, Wire, route, routes};
use charpente_sim::Sim;
use serde::{Deserialize, Serialize};

// An `#[event]` payload IS a wire type — it is exactly the JSON a
// subscriber receives — so `#[event]` derives `Wire` and `n` needs the same
// `WireU64` a route body would.
#[event(global)]
struct Ping {
    n: WireU64,
}

#[derive(Wire, Serialize, Deserialize)]
struct PingBody {
    n: WireU64,
}

#[route(POST "/ping", public)]
fn send_ping(tx: &mut Tx, body: PingBody) -> Result<(), ApiError> {
    tx.emit(Ping { n: body.n });
    Ok(())
}

/// A real handler would narrow `.key(...)` to the caller's own subject, read
/// off `ctx.session()` exactly like any other route's access control — the
/// platform enforces nothing about the key beyond the exact-match filter. A
/// tenant's feed is built from its scope instead ("Emitting inside a tenant",
/// above).
///
/// `emits(Ping)` declares what this stream carries, for the contract and the
/// generated client — see "Declaring what a stream carries" below.
#[route(SSE "/feed", public, emits(Ping))]
fn feed(tx: &mut Tx, ctx: &Ctx, cursor: Option<Cursor>) -> Result<Subscription, ApiError> {
    let _ = (tx, ctx);
    Ok(Subscription::of::<Ping>().cursor(cursor))
}

fn build_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![feed, send_ping]))
}
```

```rust,ignore
impl Subscription {                             // a global feed
    pub fn of<Ev: UnscopedEvent + serde::Serialize>() -> Subscription;
    pub fn and<Ev: UnscopedEvent + serde::Serialize>(self) -> Subscription; // another global event
    pub fn key(self, key: impl Into<String>) -> Subscription;
    pub fn cursor(self, cursor: Option<Cursor>) -> Subscription;
}

pub trait Subscribe<S> {                        // on ScopedTx<'_, '_, S>: a tenant feed; `use charpente::Subscribe`
    fn subscription<Ev: Event<Scope = S> + serde::Serialize>(&self) -> TenantFeed<S>;
}

impl<S> TenantFeed<S> {                         // charpente::http::TenantFeed
    pub fn and<Ev: Event<Scope = S> + serde::Serialize>(self) -> TenantFeed<S>;
    pub fn key(self, key: impl Into<String>) -> TenantFeed<S>;
    pub fn cursor(self, cursor: Option<Cursor>) -> TenantFeed<S>;
}
// impl<S> From<TenantFeed<S>> for Subscription: a tenant feed ends `.into()`.
```

`Subscription::of::<Ping>()` names the event type as a Rust type, not a string — a typo
is a compile error, never a silently-empty subscription. `.and::<Ev2>()` adds a second
type to the same tail, and panics, naming the event, if one of its `NAME` is already
there (see "Changing an event" below); `.key(...)` narrows delivery to one exact-match
value; `.cursor(...)` takes the resume point the platform already extracted (next) — the
handler can pass it straight through, as `feed` does above, or clamp it to some
app-level boundary. A `Subscription` from `of` is global; one converted from a
`TenantFeed` carries its tenant, which no app code can set or read.

### Declaring what a stream carries

`Subscription::of::<Ping>()` runs inside the handler's body, so nothing outside the
handler can see it — not `App::describe`, and therefore not a generated client, which
would otherwise have to offer "subscribe to anything". A stream route says so on the
attribute instead:

```rust,ignore
#[route(SSE "/feed", public, emits(Ping, Pong))]
```

The names inside `emits(...)` are the `#[event]` TYPES, exactly like `Subscription::of`
— a typo is a compile error, and a type that isn't an `#[event]` fails with an
unsatisfied `Event` bound naming it. The contract records BOTH names each type has, so
`Ping` shows up in `RouteInfo.emits` as
`EmittedEvent { event: "ping", payload: "Ping" }` (`charpente::http::EmittedEvent`)
without you repeating the snake_case rule anywhere. `event` is the `Event::NAME` an SSE
frame's `event:` field carries; `payload` is the `Wire::WIRE_NAME` a generated client's
union member uses. Both are recorded because neither derives from the other —
`#[event]`'s acronym rule maps `HTTPServer` to `http_server`, and nothing inverts that.
Their payload types join `Contract.types` too, so a client can resolve the union even in
an app that never calls `mount_events`.

Three things it deliberately is not:

- **Not a filter.** Delivery still runs off the encoders `Subscription::of::<Ev>()`
  captured. Declaring `emits(Ping)` does not stop a handler subscribing to `Pong`, and
  it does not make the platform drop a `Pong` frame.
- **Not required.** Leave it off and the route's `emits` is `[]` — `stream: true` with
  no binding, exactly as before this existed. Combine it with `auth` in either order —
  `#[route(SSE "/feed", auth, emits(Ping))]` and `#[route(SSE "/feed", emits(Ping), auth)]`
  both parse, and both are pinned by
  `crates/charpente-macros/tests/compile_pass/route_emits_on_sse.rs`.
- **Not the key.** `.key(...)` narrows which *rows* reach the tail, and that value is a
  per-emit call-site choice the contract cannot know. `emits(...)` names event TYPES, so
  a keyed feed declares the same types an unkeyed one does.

Since it is a declaration rather than a rule, it can drift from the handler. That is
handled with an oracle: `App::subscription_event_names(route_name)` runs the route's
subscribe glue and reports the names the returned `Subscription` actually holds, and a
test compares the two. It takes `&mut self`, because reaching a live `Tx` means opening
a transaction group:

```rust,ignore
let mut app = build_app(&sim)?;                 // &mut — the probe runs the handler
let feed = app.describe().routes.iter().find(|r| r.name == "feed").unwrap().emits.clone();
// A `Subscription` holds `Event::NAME`s and nothing else, so the `event` half is
// the half this compares; the `payload` half is pinned by your contract golden.
let declared: Vec<&str> = feed.iter().map(|e| e.event).collect();
let actual = app.subscription_event_names("feed").unwrap();
assert_eq!(declared, actual);
```

Order counts — the declaration's order is the contract's order — so write `emits(...)`
in the same order the handler chains `of`/`and`. The `charpente` crate's `tests/describe.rs`
and `tests/realtime.rs` both carry this check; copy one into your own
app's tests and every stream route you declare stays honest for free.

**One thing to know before you copy it: the probe really runs your handler**, inside a
transaction group it then commits. A read-only subscribe handler stages nothing and this
costs nothing, which covers essentially every handler. But if yours writes on the
subscribe path — minting a stream credential with `ctx.create_session` is the case that
comes up — the probe refuses it with an error naming the route, *after* the write has
committed: a group holding a staged record cannot be dropped uncommitted, so refusing
means telling you, not undoing it. And because the probe feeds a fixed token rather than
drawing entropy (it must not perturb your app's entropy stream), a credential minted
that way is the same one every run. Move the write off the subscribe path, or leave that
route out of the drift test.

The probe presents no credential and does not enforce `auth`, so an `auth` stream route is
probeable, unless its handler opens a tenant scope. Then the scope line refuses the probe
exactly as it refuses any caller without a credential (§5's rule 3), and the probe's error
quotes the 401 a request would get (status and message), which says the route requires a
credential, so the probe cannot run it. Leave that route out of
the drift test too; widening it to `public(Org)` so a test can read it is not the fix.

The probe feeds each `:param` the literal `"0"`, which parses for every `FromParam` the
platform ships (`u64`, `String`, `Id<T>`). A handler that refuses `0`, such as a lookup
that answers 404 for a row that does not exist, comes back as the probe's error naming the
route and quoting the status and message a request would get.

### Cursor semantics

The platform extracts the client's resume cursor *before* the handler runs, so an
unparseable one never reaches app code:

1. The `Last-Event-ID` header, if present — this is what makes a browser's native
   `EventSource` reconnection resume automatically, no client code required.
2. Else the `cursor` query parameter (`?cursor=<id>.<seq>`) — for a first connect
   from a non-browser client, or a manual reconnect.
3. Else `None` — "from now". The tail starts at the node's next event id at the
   moment the node *serves* the subscribe, not the moment the client sent it. An
   event the node committed before that moment is not delivered, and on a
   follower that includes every event it had applied from the primary's log, even
   one that landed while the request was on its way. On a primary, a change that
   arrived ahead of the subscribe is behind the tail and one that arrived behind it
   is delivered, even at the same instant, because a subscribe ends its request
   batch. The stream does not say where that moment fell, so a client that must not
   miss an event resumes with a cursor.

A present-but-unparseable cursor is a 400, and the handler never runs:

<!-- pinned -->
```text
cursor must be "<id>.<seq>" — got "not-a-cursor"; omit it to tail from now
```

The wire form is always `<id>.<seq>`: an event id and its committing record's log
seq, joined by a dot (`Cursor::wire`). The seq half is not decorative — two diverged
timelines (an old primary's unshipped tail vs. a promoted follower's new writes, §10)
can mint the same event id for two *different* events, and a bare id can't tell them
apart. Resume validation at subscribe time checks, in order:

- **Below the retention floor** — the cursor's id predates everything this node
  still retains:

  ```text
  cursor 1.0 is below this node's retention floor 8 — events that old are
  gone; reconnect without a cursor, wait for the stream to open, then read
  current state from the same node, holding every frame that arrives until
  that read is installed and then applying the held frames and every later
  one over it in order, idempotently
  ```

- **Corrupt** — the retained row at that id exists, but its own bytes fail to
  decode: a 500, not a 409, since retrying reads the same corrupt bytes again
  rather than a transient fault:

  ```text
  cursor 8.42 sits on a stored event row that could not be decoded: <the
  underlying decode error> — the stored bytes are corrupt; restore this node
  from its archive (GUIDE §15) or re-seed it from its primary (GUIDE §10)
  ```

- **Diverged** — either the cursor's id is ahead of anything this node has ever
  minted:

  ```text
  cursor 999.1 diverged from this node's timeline (next event id is 10) —
  your history came from another primary; reconnect without a cursor, wait
  for the stream to open, then read current state from the same node,
  holding every frame that arrives until that read is installed and then
  applying the held frames and every later one over it in order,
  idempotently
  ```

  or the retained row at that id carries a different seq than the client
  remembers (the cross-timeline case — the id was reused by a different
  history):

  ```text
  cursor 8.42 diverged from this node's timeline (event 8 here has seq 3,
  not 42) — your history came from another primary; reconnect without a
  cursor, wait for the stream to open, then read current state from the
  same node, holding every frame that arrives until that read is installed
  and then applying the held frames and every later one over it in order,
  idempotently
  ```

- **Another tenancy** — the retained row at that id is an event of another tenancy than
  this subscription's: another tenant's event on a tenant feed, a global event on a
  tenant feed, or a tenant's event on a global subscription. A cursor resumes only the
  feed that delivered it, so this one is refused rather than resumed, and the refusal
  names no tenant and no event (below).

- **Reshaped** — the retained row at that id is an event this subscription carries,
  written under a different shape of it (see "Changing an event" below).

The tenancy refusal, exactly:

<!-- pinned -->
```text
cursor <id>.<seq> sits on an event outside this feed's tenancy — a cursor resumes only the feed that delivered it, and this feed never delivers that event; reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently
```

Four of these five named errors end with the identical fix: reconnect with no
cursor at all, wait for the stream to open, then read current state from the
same node with ordinary reads, holding every frame that arrives until that read
is installed and then applying the held frames and every later one over it in
order, idempotently — a fresh "from now" subscribe never revalidates against
history it doesn't have. The
corrupt-row case does not: reconnecting without a cursor does not un-corrupt
the stored bytes, so its fix is to restore this node from its archive or
re-seed it from its primary instead.

**The order is the fix**, twice over. The first order is the requests'.
Subscribe first and read second, from the node that serves the stream. A change
that lands between the stream opening and the read being served arrives by both
routes, which is why each frame must be safe to apply twice. Read first and
subscribe second, and a change that lands after the read is served and before
the subscribe is served reaches the client by neither route: it is not in what
the read returned, and the tail starts after it.

The second order is the one the client applies their results in. Frames keep
arriving while the read is in flight, on another connection, so the frame of a
change that landed after the read was served can reach the client before the
read does. Install the read when it arrives and it overwrites that change, and
nothing delivers it again. So hold every frame that arrives until the read is
installed, install it, then apply the held frames and every later one over it,
in stream order and idempotently.

`realtime.rs`'s
`the_resync_remedy_subscribe_first_then_read_misses_no_change_in_any_window`
lands one change in each of the five windows around the two requests, on a
follower and on a primary, and every change arrives.
`the_resync_remedy_read_first_then_subscribe_misses_the_changes_between_its_steps`
shows the read-first order missing exactly those two windows.
`the_resync_remedy_ends_at_the_nodes_state_when_frames_wait_for_the_read`
judges the state the client ends in, over every order the read and the frames
can arrive in: holding the frames ends at the node's state, and
`installing_the_read_on_arrival_or_reading_first_ends_short_of_the_nodes_state`
shows installing the read on arrival ending without the last change. The
TypeScript client's `onOpen` (§14) is the moment to read, and it is not
awaited: frames, and even `onEnd`, can reach the caller before that read
returns.

### Delivery: one bounded path, no live/catch-up modes

A validated subscribe joins the kernel's ready set as a `Tail` — data-gated, never a
timer (DESIGN §1): it becomes eligible the instant some commit advances
`charpente.events` past its position. One unit of delivery reads up to
`TAIL_BATCH_EVENTS` (64) rows, filters by the subscription's names, its tenancy and its
key — one predicate, which resume validation also asks before it refuses a reshaped
cursor — JSON-encodes matches, and pushes frames to the connection's sink. Validation's
tenancy refusal, checked before that, compares only the row's recorded tenant with the
subscription's, whatever the row's name and key: a row of another tenancy is one no feed
of this tenancy delivered, so it is refused even where the predicate would skip it for
its name or key. There is no
separate "catch up" mode and no separate "live push" path — a freshly-resumed
subscription with thousands of events queued and a brand-new one sitting at "now"
are served by the exact same code, just starting at different positions.

A tail that falls behind retention *while already subscribed* (a slow consumer a
burst of writes outpaces) gets one terminal SSE frame instead of silently replaying
gone history, then its connection closes — the same three facts as the 409s, shaped
as a frame instead of a rejected request:

```text
id: 1.0
event: charpente.gap
data: {"floor":4,"tail":1,"fix":"reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently"}

```

A tail that reaches an event written under a different shape of its type ends the
same way, with `charpente.reshaped` (see "Changing an event"), and an event that
cannot be rendered ends it with `charpente.error`. None of these frames stops the
node.

A sink that reports itself full or closed — a slow browser tab, a dead TCP
connection — costs its own tail immediately; it never blocks the kernel loop for
anyone else. Nothing is sent in that case (there is no one left to tell); the
client's own reconnect-with-`Last-Event-ID` behavior is the entire recovery story,
which is why every case above ends the same way: reconnect, then re-sync.

### The wire

```text
id: 0.0
event: ping
data: {"n":"1"}

id: 1.1
event: ping
data: {"n":"2"}

```

Each emit above is its own request, hence its own commit — a different `seq` each
time; two events emitted by the *same* transaction share one `seq` (§4's "call
order" note applies to delivery order too). Each frame is `id: <id>.<seq>`,
`event: <name>`, `data: <json>`, then a blank line.
`id` matches `Cursor::wire` exactly, which is what makes a browser's native
`Last-Event-ID` resume work with zero client code — except `charpente.error`, which
carries no `id:` line (above). An idle connection gets a `:hb` comment frame every 15
seconds — pure keepalive, no semantics, never interpreted as an event.

### Changing an event

Every emit records its payload's shape — `Event::FINGERPRINT`, the structural
fingerprint `#[event]` computes from the fields (§12) — and delivery decodes a stored
event only under the shape it was written with. Change an event's fields, and every
retained row of the old shape is one this binary will not decode. There is no per-row
versioned decode and no override.

A live tail that reaches an old-shape row gets one terminal frame instead of a wrong
or crashing decode, and its connection closes — the `charpente.gap` lifecycle. Its
`id:` line is that row's own `<id>.<seq>`:

<!-- pinned -->
```text
event: charpente.reshaped
data: {"event":"<event>","id":<id>,"fix":"reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently"}
```

A client that ignores the frame — a browser's `EventSource` reconnects on its own,
with `Last-Event-ID` set to that id — is refused at subscribe, so it cannot resume
past an event it never received:

<!-- pinned -->
```text
cursor <id>.<seq> sits on an "<event>" event written under a different shape of that event (recorded <recorded>; this binary <fingerprint>) — this binary will not decode it; reconnect without a cursor, wait for the stream to open, then read current state from the same node, holding every frame that arrives until that read is installed and then applying the held frames and every later one over it in order, idempotently
```

`<recorded>` reads `none — written before event shapes were tagged` for a row emitted
before shapes were recorded, and such a row is refused like any other foreign one. A
cursor on a foreign row of an event the subscription does not carry, or one its key
filter excludes, is not refused: the subscription would never deliver that row anyway.
A cursor on a row of another tenancy is refused either way ("Cursor semantics", above):
no feed of this subscription's tenancy ever delivered it. The node keeps serving
throughout, and every other tail is untouched.

**To keep exact resume across a deploy, do not change an existing event's fields.** Add
a new `#[event]` type under a new name, with the new fields, emit it from the new code,
and keep the old type in code — and in any subscription that still needs it — for as
long as its rows are retained (`DbConfig::event_retention`). A new name is not optional:
`NAME` is the type's own snake_case, so putting the new type in a new module with the
*same* type identifier (`mod v2 { struct IncidentOpened { ... } }`) still collides on
`incident_opened`. The pair compiles; `App::mount_events` panics on it, and so does a
subscription carrying both (`.and`, naming the event). A subscription carrying only the
older type treats every row of the newer shape as a foreign one, and ends at the first
with `charpente.reshaped`. Old rows keep decoding under their own type. Changing the
fields in place costs every subscriber positioned before the change one re-sync. What
the fingerprint cannot see, a change inside a type a field holds, is in §12; a stored
row such a change breaks ends its tail with `charpente.error` (above), whose text names
that cause beside corrupt bytes.

### Testing a tail in sim

The whole-app sim driver from §8 covers SSE routes with no extra machinery — a
subscribe is just a `GET` request whose kernel response is an upgrade instead of a
one-shot reply, recorded as a `SimSinkHandle`:

```rust
use charpente::core::event::EventRow;
use charpente::event;
use charpente::http::{ApiError, App, AppConfig, Ctx, Cursor, Method, Request, Subscription};
use charpente::kernel::{Kernel, SimSource};
use charpente::wire::WireU64;
use charpente::{Schema, Tx, View, Wire, route, routes};
use charpente_sim::Sim;
use charpente_sim::checks::{clock_fallout, is_fault_fallout};
use serde::{Deserialize, Serialize};

const SEC: u64 = 1_000_000_000;

// An `#[event]` payload IS a wire type — it is exactly the JSON a
// subscriber receives — so `#[event]` derives `Wire` and `n` needs the same
// `WireU64` a route body would.
#[event(global)]
struct Ping {
    n: WireU64,
}

#[derive(Wire, Serialize, Deserialize)]
struct PingBody {
    n: WireU64,
}

#[route(POST "/ping", public)]
fn send_ping(tx: &mut Tx, body: PingBody) -> Result<(), ApiError> {
    tx.emit(Ping { n: body.n });
    Ok(())
}

#[route(SSE "/feed", public, emits(Ping))]
fn feed(tx: &mut Tx, ctx: &Ctx, cursor: Option<Cursor>) -> Result<Subscription, ApiError> {
    let _ = (tx, ctx);
    Ok(Subscription::of::<Ping>().cursor(cursor))
}

fn build_app(sim: &Sim) -> std::io::Result<App> {
    Ok(App::open(
        Box::new(sim.disk()),
        Schema::new(),
        Box::new(sim.entropy()),
        AppConfig::default(),
    )?
    .mount(routes![feed, send_ping]))
}

/// A client that always resumes with its last-received id.seq sees no gap and
/// no duplicate across a disconnect+reconnect — the property this whole
/// design exists to prove (DESIGN §6, PLAN M1's exit criterion). Fault
/// fallout, a clock stop included, ends the run with nothing judged, so it
/// gives up, with the filter §8's whole-app workload uses. A faulted POST can
/// answer 500 without emitting, so the claim is judged against the durable
/// event log, never against a hand-counted list of ids.
fn tail_resumes_after_reconnect(sim: &mut Sim) -> Result<(), String> {
    let fallout = |text: &str| is_fault_fallout(text) || clock_fallout(sim, text);
    let app = match build_app(sim) {
        Ok(app) => app,
        Err(e) if fallout(&e.to_string()) => {
            sim.give_up("the app never booted", e);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    let mut source = SimSource::new(Box::new(sim.clock()), 10 * SEC);
    source.push_at(0, Request::new(Method::Get, "/feed"));
    for n in 0..3u64 {
        source.push_at(
            (n + 1) * SEC,
            Request::new(Method::Post, "/ping").json(&PingBody { n: WireU64(n) }),
        );
    }
    let sinks = source.sinks();
    let mut kernel = match Kernel::new(app, Box::new(sim.clock())) {
        Ok(kernel) => kernel,
        Err(e) if fallout(&e.to_string()) => {
            sim.give_up("Kernel::new hit fault fallout", e);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    match kernel.run(&mut source) {
        Err(e) if fallout(&e.to_string()) => {
            sim.give_up("the first connection's run hit fault fallout", e);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
        Ok(()) => {}
    }

    // Resume from the second frame the connection actually saw — never from
    // a hand-computed id; the client only ever knows what it received.
    let cursor = {
        let handles = sinks.lock().map_err(|_| "sinks lock poisoned".to_string())?;
        match handles.first().map(|h| h.frames()) {
            Some(frames) if frames.len() >= 2 => Cursor {
                id: frames[1].id,
                seq: frames[1].seq,
            },
            _ => {
                sim.give_up("the first connection saw fewer than two frames", "");
                return Ok(());
            }
        }
    };
    source.push_at(
        4 * SEC,
        Request::new(Method::Get, format!("/feed?cursor={}", cursor.wire())),
    );
    source.push_at(
        5 * SEC,
        Request::new(Method::Post, "/ping").json(&PingBody { n: WireU64(3) }),
    );
    match kernel.run(&mut source) {
        Err(e) if fallout(&e.to_string()) => {
            sim.give_up("the resumed connection's run hit fault fallout", e);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
        Ok(()) => {}
    }

    let handles = sinks.lock().map_err(|_| "sinks lock poisoned".to_string())?;
    let Some(resumed) = handles.get(1) else {
        sim.give_up("the resumed subscribe never upgraded", "");
        return Ok(());
    };
    let got: Vec<u64> = resumed.frames().iter().map(|f| f.id).collect();
    // Every event the log holds after the cursor, in order, exactly once. It
    // is read a page at a time until a short page: one capped `scan_from`
    // would cut a log longer than the page and compare only its prefix.
    let read_log = || -> std::io::Result<Vec<u64>> {
        let snap = kernel.app().db().snapshot()?;
        let mut ids = Vec::new();
        let mut from = cursor.id + 1;
        loop {
            let page: Vec<EventRow> = snap.scan_from(from, 64)?;
            ids.extend(page.iter().map(|row| row.id.raw()));
            match page.last() {
                Some(last) if page.len() == 64 => from = last.id.raw() + 1,
                _ => return Ok(ids),
            }
        }
    };
    let want = match read_log() {
        Ok(ids) => ids,
        Err(e) if fallout(&e.to_string()) => {
            sim.give_up("reading the event log hit fault fallout", e);
            return Ok(());
        }
        Err(e) => return Err(e.to_string()),
    };
    if got != want {
        return Err(format!(
            "the resumed connection received {got:?}, but the log holds {want:?} after the \
             cursor — a gap or a duplicate"
        ));
    }
    Ok(())
}
```

`source.sinks()` hands back every SSE upgrade's handle, in upgrade order;
`handle.frames()` is everything that connection received so far, in delivery order;
`handle.closed()` is true once the kernel has dropped the tail (drop-on-full, or the
terminal gap frame). A stalled consumer is scripted with `source.push_stall(closure)`
(queued FIFO, one entry per upgrade) — a closure returning `true` makes that send
report `Full`, which is how the drop-on-full path above gets exercised without a real
slow client. Register a workload like `tail_resumes_after_reconnect` in `sim_tests!
{ ... }` exactly like any other (§8).

### Follower tails and failover

A follower serves subscribes unchanged — `charpente.events` replicates like any
other table, so its rows are byte-identical to the primary's the instant they're
applied (§10). A failover honors the same bounded-loss window for events that it
does for everything else: `promote` can lose events the old primary acked but
hadn't shipped, named honestly in its reply; a client whose cursor referenced one of
those lost events gets the diverged 409 on reconnect, never wrong events silently
delivered in their place.

## 12. Migrations

A `#[table]` row's shape can change safely — add a field with a default, drop one, or
retype one via an explicit conversion — without a hand-written backfill script and
without risking a silent misdecode of rows already on disk. The mechanism (DESIGN §3;
spec `docs/superpowers/specs/2026-07-16-migrations-design.md`) runs once, eagerly,
before a node serves any traffic; app code never sees a mixed-version table.

### Versioning a table: `#[table(version = N)]`

Every `#[table]` struct has an implicit version, `1`, until you write
`#[table(version = N)]`. Bumping `N` to `2` or higher and recompiling **does not
compile** unless you also keep the old shape in code — under a different name, marked
`#[row_shape(version = N-1)]` (codec only: no table identity, no `#[index]`, never
registered as a table itself) — and `impl TableMigration` describing how to get from
the old shape to the new one. **Copy the old struct as it was, with its fields in the same
order**: the old rows are read by it, and so is the `id` of each one that the log still holds.
One that differs is refused ("An old shape that isn't the old one", below).
`id` can be any of the fields. The macro also computes a structural fingerprint of each
version's field names and types; if the fields change shape without a version bump,
the fingerprint catches it at the next startup — a compile-time check plus a runtime
backstop for the one hole compile-time checking cannot close (nothing forces you to
remember to bump `version`).

**What the fingerprint cannot see.** It hashes each field's name and the *tokens* of
its type, not the type's definition.
The tokens are hashed as written, rendered by charpente itself with one space between
tokens: `Vec<u8>` and `std::vec::Vec<u8>` are different shapes to it, so respelling a
field's type is a shape change, and a compiler upgrade never is.
A `scoped_by` job's fingerprint also carries its tenant type's `NAME` (§16), not its path:
moving a job between `global` and `scoped_by`, or to a tenant type with another `NAME`, is
a shape change, and respelling the path, to the same type or to another with the same
`NAME`, is not (§6).
A change inside a type a field holds — a new variant on an enum, a field added to a
nested struct — leaves the fingerprint unchanged, for tables and for
`#[event]`/`#[job]` payloads alike (§6, §11). Such a
change is exactly as dangerous as a field change: stored bytes either misdecode
silently or fail to decode where they are read. A payload's decode failure under a
matching fingerprint is reported as a `charpente.error` frame (§11) or a retried, then
dead-lettered job (§6), and its text names both possible causes — this one, or corrupt
bytes — because the fingerprint cannot tell them apart. Treat an edit to any type a row
or payload contains as an edit to that row or payload itself. A deep fingerprint is on
PLAN.md's after-launch list with its trigger.

### Worked example: adding a field

Start from an ordinary version-1 table:

```rust
use charpente::{Id, table};

#[table(global)]
struct Widget {
    id: Id<Widget>,
    count: u32,
}
```

To add a `label: String` field: rename the old struct (`WidgetV1`, marked
`#[row_shape]` at its old version), define the new `Widget` at the bumped version, and
write the conversion:

```rust
use charpente::core::migration::{MigrationError, TableMigration};
use charpente::{Db, DbConfig, Id, Schema, prod::ProdDisk, row_shape, table};

/// The superseded shape — kept only so `TableMigration::migrate` can decode
/// bytes an older binary wrote. No `#[index]`, no redb registration.
#[row_shape(version = 1)]
struct WidgetV1 {
    id: Id<WidgetV1>,
    count: u32,
}

/// The current shape. Bumping to `version = 2` without the `TableMigration`
/// impl below is a compile error — the macro emits an assert-impl const.
#[table(version = 2, global)]
struct Widget {
    id: Id<Widget>,
    count: u32,
    label: String,
}

impl TableMigration for Widget {
    type Prev = WidgetV1;
    fn migrate(prev: WidgetV1) -> Result<Widget, MigrationError> {
        Ok(Widget {
            id: Id::from_raw(prev.id.raw()),
            count: prev.count,
            label: String::new(), // the field's required default
        })
    }
}

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn open(data_dir: &str) -> std::io::Result<Db> {
    let disk = ProdDisk::new(data_dir)?;
    let schema = Schema::new()
        .table::<Widget>()
        .migration::<Widget>("Widget"); // registers the 1 -> 2 step
    Db::open(Box::new(disk), DbConfig::default(), schema)
}
```

`Schema::migration::<Step>(table)` registers one step of the chain — the table name
string (`"Widget"`, `Widget::TABLE`) must already be `.table()`-registered under the
same name. A multi-version bump (1 → 2 → 3) registers one step per version pair;
`migrate_schema` walks the chain and refuses by name if a link is missing.

### What happens at next startup

Nothing here is app code — the kernel runs it automatically, before serving any
request, job, or cron tick. `Db::open` itself rewrites no row. Its gate check
reads `charpente.schema_versions`, finds `Widget` at its persisted version 1 with a
registered chain to the compiled version 2, and admits (every open runs this check, on
every node — refusing by name instead is the barrier, below). Then it builds what indexes are
missing on tables already at their compiled version (§2). The rewrite is a separate
step, `migrate_schema`, which the kernel calls when it is built, before it writes or serves
anything, on a single node or a primary. It first runs every step over every row in memory
and keeps nothing, so a start that has to refuse a row does it before the first write
(below). Then it reads the rows in batches (`DbConfig::migration_batch_size`, at least 1,
default 1000), applies `migrate` to each, and commits the rewritten batch plus a resumable
watermark in one transaction. A batch of large rows closes before its record is full
(16 MiB). A crash mid-migration is exactly resumption: the next start picks up from the
watermark and finishes, and no row is rewritten twice, none skipped. Once every row has moved, one
closing transaction bumps `Widget` to `(2, fingerprint(2))` and rebuilds its secondary
indexes. Existing rows come back with `label` populated by whatever `migrate` computed
— here, `""` — with no manual backfill and no window where old- and new-shape rows are
both visible to the app. A table with no rows yet has nothing to migrate: its first
write simply adopts the compiled version directly.

`migrate` therefore runs twice for each row, so it must be a function of its argument and
of nothing else: no clock, no environment, no counter, no output. The first run costs a
second read of the tables that changed, and no more memory than one batch.

### A row the migration refuses

If `migrate` returns an error for a row, or its new form is larger than a log record holds,
the start is refused and **no row was changed**:

<!-- pinned -->
```text
table "<table>" can't be migrated from version <old> to version <new>: its migration refuses <n> of its rows (row <id>: <why>). No row was changed, so a build that could open this directory before still can. Fix: make the table's TableMigration take these rows, or change them with the build that wrote them, and start again (GUIDE §12)
```

It names the first five. So you can start the build you had and go on serving, then fix the
step or the rows. Every table that changed is checked before the first of them is written,
and so is every step of a chain. A missing step is refused the same way.

A migration keeps every row's id. One that changes it is refused here too, and so is a row
whose `id` isn't the key it is stored under:

<!-- pinned -->
```text
read as version <n>, it says it is row <id>. A charpente before 0.9.0 could misplace rows, and most likely did.
```

The rest of the text is the way out, and differs with the state of the directory. If the log
goes back to its first record, and no charpente before 0.9.0 has migrated the table already, the
log can still put every row right, on a copy of the data directory. CHANGELOG.md has that way,
and the one for where the log can't, under 0.9.0, "Misplaced rows". A `#[row_shape]` with its
fields in another order isn't the reason: that was refused before any row was read (the next
section). A hand-written `RowShape` can have them so, and then looks the same here.

**One kind of `migrate` can still stop half way: one that gives two answers for the same
row.** It passes the check and then refuses:

<!-- pinned -->
```text
The check before the first write took this row, so the table's TableMigration gives two answers for one row: it reads something besides the row, such as the clock, the environment or a counter. Rows before this one may be at version <new> already, and then the previous build can't open this directory.
```

The way on is the one it names: make `migrate` depend on its argument alone, keep the
version's number and fields as they are, and start again. It goes on where it stopped. The
same holds for a directory that a build on charpente 0.8 or older left half way, where the
check did not exist yet.

### An old shape that isn't the old one

`#[row_shape]` tells charpente how to read the rows that are already there. If it isn't the
shape they were written in, they can decode all the same: two `u64` fields in the other order
give two wrong values, or another row's id, and no error. So charpente compares it with the
record that the table's first write left, before it reads a row through it, and refuses by name:

<!-- pinned -->
```text
table "<table>" has rows of version <n>, and the #[row_shape(version = <n>)] in this binary is not the shape that its rows were written in (<hash> compiled, <hash> recorded with the rows). It could take one row for another, or read wrong values, and report nothing. No row was changed.
```

The build you had still starts. A start asks this for the rows it is about to migrate, and for
every row of an older version that it finds in the log. So does a follower for the log it is
sent, and `restore` before it touches the destination.

Copy the fields from the `#[table]` of that version: the names, the order, and each type
spelled as it was there. The comparison is of the text, as it is for the table itself. The
struct's own id is the exception: `Id<WidgetV1>` and `u64` both stand for the `Id<Widget>` of
then. If a type has been renamed since, give it its old name where the old shape is, with
`use crate::Cents as Money;` or a `type` alias.

What it can't see:

- a field's type whose own `Codec` or meaning changed under the same name (the next section);
- a shape of a version that no row is at, in the tables or in the log. In 1 → 2 → 3 over rows
  at version 1, the shape of version 2 is only ever read from what your own step 1 → 2 wrote;
- an interrupted migration that a start goes on with. Its record holds the new shape. The start
  that began it has compared the old one, unless that was a build on charpente 0.8 or older;
- a hand-written `RowShape`, which gives no fingerprint unless you write one. It is taken at its
  word, and the rows that only the log holds are keyed by what it says. You need one where the
  rows were written by a hand-written `Row` that stated a fingerprint of its own.

### A `RowShape` written by hand

`#[table]` and `#[row_shape]` write the trait for you. An `impl` of your own has two methods
beside the codec and `VERSION`:

- `fn row_id(&self) -> u64`, which is `self.id.raw()` in a struct with an `id`. It is required:
  a row of an older version in the log is stored under what it says.
- `fn fingerprint(table: &str) -> Option<u64>`, the fingerprint that the table's version record has
  if its rows were written in this shape. The default is `None`, and then nothing is compared.

Code that builds a `charpente::core::migration::MigrationStep` itself, and not with
`Schema::migration`, gives it the same two as `row_id` and `from_fingerprint`. Its `apply` takes
the row's key before the row's bytes, as `migration_step_fn` does. A step refuses a row that is
under another row's key with `MigrationError::Misplaced { version, says }`, so a `match` on that
enum needs an arm for it.

### A type that changed since

If a type inside the row has changed, an enum that gained a variant for example, the old rows
need the type as it was. Keep it under a new name, with the `Codec` it had, and **give it its old
name where the old shape is**, in a module of its own:

```rust,ignore
enum State { Draft, Sent, Final } // today's: `Final` was 1 and is 2
enum StateV1 { Draft, Final }     // what `State` was at version 1 of the table

mod v1 {
    use super::StateV1 as State; // the name it had then
    use charpente::{Id, row_shape};

    #[row_shape(version = 1)]
    pub struct InvoiceV1 {
        pub id: Id<InvoiceV1>,
        pub state: State,
    }
}
```

`type Prev = v1::InvoiceV1;`, and `migrate` turns a `StateV1` into a `State`, variant by variant.

`state: StateV1` in the old shape is refused, because nothing says that this is what was called
`State`. Today's `State` there is accepted and wrong: every old `Final` is read as `Sent`, with no
error.

### Writing rows before the node starts

Code that opens the directory itself (`Db::open`, §3) and writes to a table that waits for
its migration is refused, and nothing is written:

<!-- pinned -->
```text
table "<table>" is still at version <old> and this binary writes version <new>: the migration has not run yet, and a row of the new version among the old ones could be read by neither build.
```

Start the app's node, which migrates before it serves, and write then. Reads of the table in
such code are refused in the same way. Don't call `Db::migrate_schema` there: on the directory
of a follower that is behind, it writes a migration of its own into the log, and the primary's
then no longer matches it. The follower is refused as diverged and has to be seeded again.

### When a migration step can go

The log holds each row as the build of its day wrote it, and only the `#[row_shape]` of that
version says which row it is. So a start, a follower or a `restore` that meets such a row
without the step is refused, and stores nothing under a guessed key:

<!-- pinned -->
```text
the log holds a row that table "<table>" took at version <n>, and this binary registers no
migration from that version, so it can't tell which row it is. Fix: keep that version's
#[row_shape] and Schema::migration::<Step>("<table>") in the build (GUIDE §12)
```

Delete a step once every node has been restarted after the migration, and the archive, if you
have one, has begun a new generation since (§15). A new, empty follower doesn't need the step,
because the primary sends it a copy of its store (§10). If you were early, or a node has lost its
store file and reads the whole log again, put the struct, the `TableMigration` and the
`Schema::migration` line back and start again. Nothing was lost.

### Removing a table

Take its `.table()` line out and deploy. Its rows stay in the store, where nothing reads them.

- **If the start is refused** because "a log record references table" and the schema doesn't
  include it, the log holds writes to the table that the store hadn't taken in yet. Start the
  previous build once, which brings the store up to date, then the new one.
- **A backup may still hold the table**, and a build without it refuses that backup by the
  table's name (§15, "A backup from before a deploy"). Restore with a build that still has the
  table, then start the new one on the restored directory.

### Reading a table that waits for its migration

Two kinds of node serve while a table of theirs is still at the old version: a follower that
hasn't received the migration yet, and a primary that restarted and still asks its followers
whether one of them was promoted (§10), which can't write. An old row can decode as a new
one, with a wrong value and no error, so such a node refuses every read of that table, by
`get`, a scan, an index or a tenant's scope, and of a feed whose handler reads it. The HTTP
layer answers **503** with the text:

<!-- pinned -->
```text
table "<table>" can't be read on this node yet: its rows are waiting for their migration from version <old> to version <new>, which is the one this binary reads.
```

The rest of it says what brings the migration to this node. The reads work again as soon as it
has arrived, and nothing has to be done for it, with one exception: if the node was killed
before that, its next start can be refused for "unrecovered writes" (the barrier, below). That
start has brought the node's store up to date all the same, so start the same build once more.
Reads of every other table are answered all along. In
code it is a `TableBehindRefusal` in the read's `io::Error`, which `?` turns into
`ApiError::Unavailable`. Raw reads (`scan_raw`, `scan_raw_from`, `scan_index_raw`) return the
bytes as they are.

### The upgrade procedure

For a replicated deployment (§10): stop both nodes — mixed-version serving is out of
scope, and `Hello`'s schema digest refuses it anyway — install the new binary on both,
then start the **primary first**. It runs the gate, and migrates before it accepts a write.
Start the followers right after: a primary that has shipped to them waits for their answer
before it migrates, and until then it answers 503 for the tables that changed (above). They
never migrate locally, they receive the
primary's `MigratePut` records through ordinary log shipping and rebuild indexes at the
same log position the primary did. No re-seed is ever required by a migration — the
only re-seed rule is the pre-existing retention-window one (§10, "Promotion and
switchover").

### Across charpente releases: nothing is migrated

`#[table(version = N)]` and `migrate_schema` carry **your** tables across **your** deploys.
charpente's own state is different: it changes in place between minors and is never
converted (DECISIONS §15). The platform tables `Session`, `ApiKey` and `CronRow` are
fingerprinted like yours, so a data directory written by another release lands on this
refusal instead of a misread row:

<!-- pinned -->
```text
this data directory was written by another charpente release: the platform table "<table>"
has a different shape (<stored> stored, <compiled> compiled). charpente does not migrate its
own formats between releases (DECISIONS §15). Start this node from an empty data directory,
or restore an archive written by this release.
```

The fix is the text's: start from an empty data directory and re-create the state from your
own source of truth, or restore an archive this release wrote. The platform's `charpente.jobs`,
`charpente.events`, `charpente.schema_versions` and `charpente.intents` tables are not
fingerprinted (they are hand-written `Row`s), so they have no data-directory detector: a 0.2
directory is refused because `CronRow` (always recorded: the session-sweep cron) changed
shape in the same release. A release that changes one of them must bump `PROTO_VERSION` and `MANIFEST_FORMAT`
and give the directory a detector, by gating the table or changing it with a fingerprinted
platform table. The two other refusals are in §10 and §15.

### The upgrade barrier

A crash *before* a clean shutdown leaves an old binary's writes sitting in the WAL
tail, uncheckpointed. Starting a version-bumped binary against that tail refuses
rather than guess at decoding bytes it cannot prove are its own shape:

<!-- pinned -->
```text
table "Widget" has unrecovered writes from the previous binary (persisted version 1,
this binary is compiled for version 2) — run the previous binary once to a clean
shutdown, then upgrade (spec §2's upgrade barrier)
```

The remedy is exactly what the message says, and nothing more: start the **previous**
binary once, let it recover and shut down cleanly (a clean exit always checkpoints),
then start the new one — it now opens and migrates without complaint. An interrupted
migration is a different case, and self-heals on its own: restarting the *same* binary
just resumes from its watermark, no barrier involved; the barrier fires only for a
tail a differently-versioned binary cannot prove is safe to decode.

### Hand-written `Row` opts out

`Row::FINGERPRINT` defaults to `None`, and a table whose row type is `None`-fingerprinted
is invisible to the gate — writing `Row` by hand instead of using `#[table]` silently
opts that table out of drift protection. Use `#[table]`. `Job::FINGERPRINT` and
`Event::FINGERPRINT` have no such default: a hand-written `impl Job` or `impl Event`
does not compile without one. A hand-written `impl Event` also has
`Event::PAYLOAD_FINGERPRINT`, its fields' fold before any tenant is mixed in, which
defaults to `FINGERPRINT`, and every emit and subscribe site checks at build time that
`FINGERPRINT` is that fold mixed with its declared tenant's `NAME`, or the fold alone for
a global event (§11, "An event's tenancy").

## 13. describe — the machine-readable contract

`charpente describe` renders the full shape of a mounted `App` — every table (with its
version, structural fingerprint, indexes, migration chain, and whether it's tenant-scoped),
every route (method, pattern, name, whether it requires auth, the tenant scope it admits every caller to if it is declared `public(Org)`, by that tenant type's `NAME`, whether it declared `cross_tenant`, whether it's an SSE stream),
every registered event (name, payload type, and the tenant it belongs to if it is `scoped_by` — §11), every job (name, retry policy, the tenant scope it acts in if it is `scoped_by`, by its `NAME`, whether it declared `cross_tenant`, its `outbound` host and `timeout_ms`, or `null` for a pure job, and its Dead stance as `dead`, `"on_dead"` or `"retain_dead"` — §6), every cron entry
(name, interval), every declared `Host` as `outbound_hosts` (the host, the variable NAMES it reads, the header names those fill, and its two caps; never a value — §6), and the app's config — as one JSON (or human-readable) document. It is a pure walk of the app's own registries (DESIGN §7): no
disk writes beyond the ephemeral describe run itself, no socket, no kernel loop. This is
the "what exists" query an agent would otherwise burn context reconstructing by reading
every `#[table]`/`#[route]`/`#[job]` item across the crate by hand.

There are two ways to ask for it: from inside the app binary itself (`charpente::launch`,
below), or from the outside without running the app at all (`charpente describe`, the CLI
verb, further below).

### The one-line main: `charpente::launch`

`charpente::launch(addr, data_dir, build)` replaces a hand-rolled `fn main` that calls
`App::open` and `charpente::serve::serve` directly (§5, §7). It owns argv dispatch: no
verb serves the app exactly as before; `describe [--format json|human]` renders the
contract to stdout and exits, without ever touching `data_dir`. `build` is the same
`fn(Box<dyn Disk>, Box<dyn Entropy>) -> io::Result<App>` shape used everywhere else an
app hands its construction over to the platform (sim tests, the CLI verb below) — the
one function this migration asks you to factor `fn main`'s body into.

```rust
use charpente::core::io::{Disk, Entropy};
use charpente::core::table::Id;
use charpente::http::{ApiError, App, AppConfig};
use charpente::{Schema, Tx, View, Wire, route, routes, table};
use serde::Deserialize;

#[table(global)]
struct Note {
    id: Id<Note>,
    text: String,
}

#[derive(Wire, Deserialize)]
struct NoteBody {
    text: String,
}

#[route(POST "/notes/:id", public)]
fn create_note(tx: &mut Tx, id: Id<Note>, body: NoteBody) -> Result<Id<Note>, ApiError> {
    tx.put(&Note {
        id,
        text: body.text,
    });
    Ok(id)
}

fn build_app(disk: Box<dyn Disk>, entropy: Box<dyn Entropy>) -> std::io::Result<App> {
    Ok(App::open(disk, Schema::new().table::<Note>(), entropy, AppConfig::default())?
        .mount(routes![create_note]))
}

fn main() -> std::io::Result<()> {
    charpente::launch("0.0.0.0:8080", "./data", build_app)
}
```

That's the whole migration: no verb still serves on `"0.0.0.0:8080"` against `./data`
exactly as a hand-rolled `main` would; `myapp describe` and `myapp describe --format json`
are new, for free — and so is `restore` (§15). The serve form takes the operator's outbound
flags (§5), each repeatable for a different host or CA file, which `launch` hands to
`serve_with`: `myapp --outbound-base pay.example=https://127.0.0.1:8443 --outbound-ca
./ca.pem`. It also takes `--archive-to BUCKET --archive-prefix PREFIX`, once and together,
which back the app up while it serves (§15). An unrecognized verb, a bad `--format` value, or
a serve flag that is unknown, missing its value, given or naming a host or CA file a second
time, or not in its form (`HOST=URL`; for a prefix, a name like `node-a` or `myapp/node-a`)
exits 2 with a pinned usage message, before the data directory is touched:

<!-- pinned -->
```text
usage: <app> [describe [--format json|human]]
       <app> restore --from BUCKET --prefix PREFIX [--to DIR] [--force]
       <app> [--archive-to BUCKET --archive-prefix PREFIX]
             [--outbound-base HOST=URL]... [--outbound-ca PATH]...  — no verb serves the app
```

(`launch.rs`'s `the_guide_quotes_the_usage_text_the_binary_actually_prints` `include_str!`s
this file and asserts the block above is the constant verbatim, so the two cannot drift
apart silently again — they did once, when §15 was added.)

A status-1 exit under `launch` (non-replicated — `launch` only ever calls `serve::serve_with`,
or `serve::serve_archiving` for `--archive-to`, never `serve_replicated`, so neither a witness conflict nor a strict-witness deadline can
happen here; those are `charpente::serve_replicated`-only stops) comes from one of three
distinct moments, each with its own line on stderr:

- **Before any kernel exists.** The data directory cannot be opened — another process has it,
  its parent is missing or the node cannot read it (§1), the path is empty, or it is not a
  directory you can create: `charpente failed to start: the data directory "<path>" ...` or
  `charpente failed to start: could not fsync directory "<parent>" ...`, naming the cause and
  the fix. Or opening
  `/dev/urandom` (`ProdEntropy::new`) or `build` (`App::open`) fails — a table-gate barrier
  from a schema this binary cannot open, or an ordinary platform IO failure (the store, the
  log): `charpente refused to start: ...`/`charpente failed to start — fix the store/log and
  restart: ...`. Or the outbound client's setup refuses (§5, §6) — an unset or malformed
  credential variable, a bad `--outbound-base`, an unreadable `--outbound-ca`:
  `charpente refused to start: ...`, the refusal's own text naming the fix. Or the outbound
  client cannot be built for want of resources, its runtime or its thread: `charpente failed
  to start: outbound: the client's runtime could not be built: ...` or `... the client's
  thread could not be spawned: ...`, each ending `— raise the process's thread and file
  limits, then restart`. Or the HTTP bind fails, which `serve_with` attempts after the client
  is built and before it spawns the kernel thread: `charpente failed to start — could not
  bind <addr>: <the OS error> — free that address, or change the one the app passes to
  launch`.
- **The kernel stops on its own account** — a Pending job of a foreign shape (§6), a
  migration step this binary has no registration for, or a platform IO failure — and its
  stop line names which: `charpente kernel refused to start`/`stopped on a
  refusal`/`stopped on a platform IO failure`.
- **The HTTP edge thread ends before the kernel does** (most likely a panic — v0 has no
  admin-triggered shutdown): `charpente kernel stopped: the request channel closed, ...`.

In every case the line names the fix before `launch` exits.

### `charpente describe` — the CLI verb

The CLI verb builds and runs any app crate's binary from the outside — no code changes to
the app required, not even the `launch` migration above (it works against any binary that
calls `charpente::launch`, which is what makes it a description of the app rather than
something the app has to expose over HTTP itself):

<!-- pinned -->
```text
usage: charpente describe [--dir PATH] [--format json|human] [--bin NAME]
       --dir PATH   the app crate directory to build and describe (default: .)
       --bin NAME   which binary to describe when the crate has several (default: the sole binary, else the one named like the package)
```

```bash
charpente describe --dir ./myapp --format json
```

`--dir` defaults to the current directory. `charpente describe` runs `cargo build` in
that directory, picks its one binary target (or the one matching `--bin`, or the one
named like the package when several exist and none is named), and execs it with
`describe --format <F>` — the exact same argv path `charpente::launch` handles above.
Cargo's own errors (a missing `Cargo.toml`, a build failure) are forwarded verbatim,
never wrapped in a framework message.

### The invoicing contract

The full JSON `examples/invoicing` renders — 12 routes across customers, invoices, and
API keys; 2 registered events (`invoice_finalized` and `receipt_sent`, the two payloads
`/events/feed` delivers, in event-name order rather than registration order); 9 named
types reachable from those routes' params, request, and response schemas and from those
two event payloads (`ApiError`, `CreateCustomerBody`, `CreateInvoiceBody`,
`CustomerView`, `InvoiceFinalized`, `InvoiceView`, `LineItemInput`, `LineItemView`,
`ReceiptSent`, alphabetized in `"types"` regardless of registration order — §5's
`register_types` walk). `ApiError`'s own
schema is the fixed `{"error": "<message>"}` envelope every route's error response
actually carries — not a per-variant union of its Rust shape, and not `OidcReject`
(which `ApiError::Oidc` wraps at the Rust level but never puts on the wire, so it does
not appear in `"types"` at all; see "`ApiError` and status mapping" below); 4 jobs (3 of the
app's own plus the platform's built-in session sweep); 2 cron entries (the app's daily
overdue-check plus the platform's built-in session sweep schedule); 14 tables (7 of the
app's own plus 7 platform tables: `Session`, `ApiKey`, `CronRow`, and the four untyped
internal tables backing jobs, events, schema versions and intents). Every `"builtin": true`
entry above is a table, job, or cron entry the platform itself registers, not app
code — this is how an agent tells its own surface apart from the platform's without
memorizing a list:

```json
{
  "charpente_version": "0.9.0",
  "tables": [
    {
      "name": "ApiKey",
      "version": 1,
      "fingerprint": 13155888733427888359,
      "indexes": [
        "key_hash"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "AppClock",
      "version": 1,
      "fingerprint": 1422665991556096363,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "CronRow",
      "version": 1,
      "fingerprint": 6876731707294550864,
      "indexes": [
        "name"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "Customer",
      "version": 1,
      "fingerprint": 12205929389820576530,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "IdCounter",
      "version": 1,
      "fingerprint": 17814272651750401892,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "Invoice",
      "version": 2,
      "fingerprint": 16282652804679416816,
      "indexes": [
        "customer"
      ],
      "migrations": [
        {
          "from": 1,
          "to": 2
        }
      ],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "LineItem",
      "version": 1,
      "fingerprint": 261905951631396626,
      "indexes": [
        "invoice"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "Receipt",
      "version": 1,
      "fingerprint": 18357282543607550790,
      "indexes": [
        "invoice"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "Reminder",
      "version": 1,
      "fingerprint": 13477227825039761833,
      "indexes": [
        "invoice"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": false
    },
    {
      "name": "Session",
      "version": 1,
      "fingerprint": 50804230146766996,
      "indexes": [
        "token_hash"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "charpente.events",
      "version": 1,
      "fingerprint": null,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "charpente.intents",
      "version": 1,
      "fingerprint": null,
      "indexes": [
        "committed_at"
      ],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "charpente.jobs",
      "version": 1,
      "fingerprint": null,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": true
    },
    {
      "name": "charpente.schema_versions",
      "version": 1,
      "fingerprint": null,
      "indexes": [],
      "migrations": [],
      "scoped": false,
      "builtin": true
    }
  ],
  "routes": [
    {
      "method": "POST",
      "pattern": "/login",
      "name": "login",
      "auth": false,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [],
      "headers": [],
      "request": "String",
      "raw_body": false,
      "response": "String",
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "POST",
      "pattern": "/customers/:id",
      "name": "create_customer",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Customer"
          }
        }
      ],
      "headers": [],
      "request": {
        "Ref": "CreateCustomerBody"
      },
      "raw_body": false,
      "response": {
        "Ref": "CustomerView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "GET",
      "pattern": "/customers/:id",
      "name": "get_customer",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": null,
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Customer"
          }
        }
      ],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Ref": "CustomerView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "GET",
      "pattern": "/customers",
      "name": "list_customers",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": null,
      "params": [],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Seq": {
          "Ref": "CustomerView"
        }
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "POST",
      "pattern": "/invoices/:id",
      "name": "create_invoice",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Invoice"
          }
        }
      ],
      "headers": [],
      "request": {
        "Ref": "CreateInvoiceBody"
      },
      "raw_body": false,
      "response": {
        "Ref": "InvoiceView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "GET",
      "pattern": "/invoices/:id",
      "name": "get_invoice",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": null,
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Invoice"
          }
        }
      ],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Ref": "InvoiceView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "GET",
      "pattern": "/invoices",
      "name": "list_invoices",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": null,
      "params": [],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Seq": {
          "Ref": "InvoiceView"
        }
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "POST",
      "pattern": "/invoices/:id/finalize",
      "name": "finalize_invoice",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Invoice"
          }
        }
      ],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Ref": "InvoiceView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "POST",
      "pattern": "/invoices/:id/record-payment",
      "name": "record_payment",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "Invoice"
          }
        }
      ],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": {
        "Ref": "InvoiceView"
      },
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "GET",
      "pattern": "/events/feed",
      "name": "events_feed",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": true,
      "intent": null,
      "params": [],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": "Null",
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "POST",
      "pattern": "/keys",
      "name": "create_key",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": "String",
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    },
    {
      "method": "DELETE",
      "pattern": "/keys/:id",
      "name": "revoke_key",
      "auth": true,
      "public_scope": null,
      "cross_tenant": false,
      "stream": false,
      "intent": "Idempotency-Key",
      "params": [
        {
          "name": "id",
          "schema": {
            "Id": "ApiKey"
          }
        }
      ],
      "headers": [],
      "request": null,
      "raw_body": false,
      "response": "String",
      "error": {
        "Ref": "ApiError"
      },
      "status": 200,
      "conflict": null,
      "emits": []
    }
  ],
  "events": [
    {
      "name": "invoice_finalized",
      "payload": "InvoiceFinalized",
      "scoped_by": null
    },
    {
      "name": "receipt_sent",
      "payload": "ReceiptSent",
      "scoped_by": null
    }
  ],
  "types": [
    {
      "name": "ApiError",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "error",
              "schema": "String",
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "CreateCustomerBody",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "name",
              "schema": "String",
              "optional": false
            },
            {
              "name": "email",
              "schema": "String",
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "CreateInvoiceBody",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "customer",
              "schema": {
                "Id": "Customer"
              },
              "optional": false
            },
            {
              "name": "due_day",
              "schema": {
                "Int64": {
                  "signed": false
                }
              },
              "optional": false
            },
            {
              "name": "line_items",
              "schema": {
                "Seq": {
                  "Ref": "LineItemInput"
                }
              },
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "CustomerView",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "id",
              "schema": {
                "Id": "Customer"
              },
              "optional": false
            },
            {
              "name": "name",
              "schema": "String",
              "optional": false
            },
            {
              "name": "email",
              "schema": "String",
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "InvoiceFinalized",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "invoice",
              "schema": {
                "Id": "Invoice"
              },
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "InvoiceView",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "id",
              "schema": {
                "Id": "Invoice"
              },
              "optional": false
            },
            {
              "name": "customer",
              "schema": {
                "Id": "Customer"
              },
              "optional": false
            },
            {
              "name": "state",
              "schema": "String",
              "optional": false
            },
            {
              "name": "due_day",
              "schema": {
                "Int64": {
                  "signed": false
                }
              },
              "optional": false
            },
            {
              "name": "line_items",
              "schema": {
                "Seq": {
                  "Ref": "LineItemView"
                }
              },
              "optional": false
            },
            {
              "name": "total_cents",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "LineItemInput",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "description",
              "schema": "String",
              "optional": false
            },
            {
              "name": "unit_amount_cents",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            },
            {
              "name": "quantity",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "LineItemView",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "description",
              "schema": "String",
              "optional": false
            },
            {
              "name": "unit_amount_cents",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            },
            {
              "name": "quantity",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            }
          ]
        }
      }
    },
    {
      "name": "ReceiptSent",
      "schema": {
        "Struct": {
          "fields": [
            {
              "name": "invoice",
              "schema": {
                "Id": "Invoice"
              },
              "optional": false
            },
            {
              "name": "amount_cents",
              "schema": {
                "Int64": {
                  "signed": true
                }
              },
              "optional": false
            }
          ]
        }
      }
    }
  ],
  "jobs": [
    {
      "name": "SessionSweep",
      "retry": {
        "max": 5,
        "backoff_nanos": 30000000000
      },
      "scoped_by": null,
      "cross_tenant": false,
      "builtin": true,
      "outbound": null,
      "dead": "retain_dead"
    },
    {
      "name": "SendReceipt",
      "retry": {
        "max": 5,
        "backoff_nanos": 30000000000
      },
      "scoped_by": null,
      "cross_tenant": false,
      "builtin": false,
      "outbound": null,
      "dead": "retain_dead"
    },
    {
      "name": "SendOverdueReminder",
      "retry": {
        "max": 5,
        "backoff_nanos": 30000000000
      },
      "scoped_by": null,
      "cross_tenant": false,
      "builtin": false,
      "outbound": null,
      "dead": "retain_dead"
    },
    {
      "name": "AdvanceDay",
      "retry": {
        "max": 5,
        "backoff_nanos": 30000000000
      },
      "scoped_by": null,
      "cross_tenant": false,
      "builtin": false,
      "outbound": null,
      "dead": "retain_dead"
    }
  ],
  "cron": [
    {
      "name": "charpente.session_sweep",
      "interval_nanos": 86400000000000,
      "builtin": true
    },
    {
      "name": "daily-overdue-check",
      "interval_nanos": 86400000000000,
      "builtin": false
    }
  ],
  "outbound_hosts": [],
  "config": {
    "body_cap": 1048576,
    "session_ttl": 2592000000000000,
    "store_path": "tables.redb",
    "retain_segments": 2,
    "checkpoint_every": 4096,
    "event_retention": 65536,
    "migration_batch_size": 1000,
    "oidc": false
  },
  "telemetry": {}
}
```

(`examples/invoicing/tests/describe_golden.rs` pins this exact document — byte-for-byte,
including field order — and `crates/charpente-cli/tests/describe.rs` cross-checks that
running `charpente describe --dir examples/invoicing --format json` renders the same
bytes. `human` format renders the same information as fixed-width lines instead of JSON,
starting with a `tables:` header, apart from `charpente_version`, the empty `telemetry` and
the `types` catalog: a route's second line names each type as the JSON references it
(`Ref("InvoiceView")`) and leaves its fields to the JSON.)

Each route carries `intent`: the header a write route reads its intent id from
(§5), `"Idempotency-Key"` unless the route declared `intent = header("…")`, and
`null` for a GET and an SSE route, which never read one. The generated client
(§14) reads it to know which header to send. The human format prints it first on the
route's second line, `intent=Idempotency-Key`, or `intent=none`; a route that
names its own header prints that name (`intent=X-Event-Id`).

Each route also carries `headers`: the request headers its handler reads, each
`{"name", "arg", "required"}` in declaration order (§5), where an empty list says the
route reads none. `raw_body` is `true` when the handler takes the body as `RawBody`
bytes, so its `request` is `null`. The human format prints both on the route's second
line, in `RouteInfo`'s field order, a header as `name->arg` with `?` when a request may
omit it:

<!-- pinned -->
```text
  POST /hooks/deliveries name=hook_delivery auth=false public_scope=none cross_tenant=false stream=false
    intent=Idempotency-Key params=[] headers=[X-Signature->sig, X-Trace->trace?] request=None raw_body=true response=String error=Ref("ApiError") status=200 conflict=None emits=[]
```

Every route also carries `status` and `conflict`, placed after `error`. `status` is
the success status the route declares (§5): 200, 201 or 202, and 200 for a stream
route. `conflict` is the schema reference of `C` for a route that returns
`Result<T, Conflict<C>>`, written as every `error` is (`{"Ref": "Locked"}`, or a bare
`"String"` for `Conflict<String>`), and `null` for a route that cannot refuse with a
typed 409. `C` joins `types` as `T` does. `error` stays on every route and is
always `ApiError`, the envelope the wire sends for every other refusal.

### Outbound jobs and hosts in the contract

An outbound job (§6) carries `"outbound": {"host", "timeout_ms"}` on its `jobs[]`
entry, `null` on a pure job. Each `Host` entry the app declares is one element of
the top-level `outbound_hosts`, in declaration order: `env` is the environment
variable NAMES it reads, `injects` the lowercase header names those fill, and the
two caps are in bytes. A value never appears. For an app that mounts one `Charge`
job on `pay.test` and declares `Host::new("pay.test").bearer_env("PAY_KEY")
.max_reply_bytes(1 << 20)`, the job entry is

```json
    {
      "name": "Charge",
      "retry": {
        "max": 3,
        "backoff_nanos": 1000000000
      },
      "scoped_by": null,
      "cross_tenant": false,
      "builtin": false,
      "outbound": {
        "host": "pay.test",
        "timeout_ms": 2000
      },
      "dead": "retain_dead"
    }
```

and the hosts are

```json
  "outbound_hosts": [
    {
      "host": "pay.test",
      "env": [
        "PAY_KEY"
      ],
      "injects": [
        "authorization"
      ],
      "max_request_bytes": 1048576,
      "max_reply_bytes": 1048576
    }
  ],
```

The human format prints the same as these lines (`...` separates the excerpts; a
host with no credentials prints `env=none injects=none`, and a `basic_env` host
joins its two variables with a comma):

```text
  Charge max=3 backoff_nanos=1000000000 scoped_by=none cross_tenant=false builtin=false outbound=pay.test timeout_ms=2000 dead=retain_dead
...
outbound_hosts:
  pay.test env=PAY_KEY injects=authorization max_request_bytes=1048576 max_reply_bytes=1048576
config:
```

`crates/guide-examples/tests/describe_contract.rs` builds that app and requires
each of these three blocks to appear byte-for-byte in its real output.

`describe` lists the declared `Host` entries and does not check the host sets: a
mismatch between the hosts jobs call and the hosts declared is refused when the
kernel is built, not by `describe`. So `outbound_hosts` here is the declared
entries in declaration order, while `App::outbound_hosts()` (§6) is the hosts
mounted jobs call, sorted. The two agree on any app that builds.

### What's not here (yet)

Two honesty notes. First: a `describe` run never touches the app's real data
directory — it builds and opens the app against a fresh, throwaway temp directory the
CLI verb (or `launch`, when invoked with the `describe` verb) creates and removes around
the run, so it is always safe to run against a live server's data dir. Second: everything
in the contract is *declared*, never discovered by walking bodies. That shows up twice
here. `events_feed`'s entry above carries `"stream": true` and an empty `"emits": []`
because this example has not adopted `emits(...)` yet (§11, "Declaring what a stream
carries") — `Subscription::of::<Ev>()` runs inside the handler's body, where no app-wide
walk can see it, so an undeclared feed tells you nothing about which events it delivers
and reading the handler is the only way to find out. Likewise an event never passed to
`mount_events` is absent from `events` entirely: registration is what puts an event in
the contract, and it still emits and delivers either way.

## 14. The TypeScript client

`crates/charpente-tsgen` turns one mounted app's `describe` contract (§13) into a
TypeScript client: branded id types and a declaration for every wire type — an `interface`
for a struct, a `type` union for an enum — a discriminated `Result<T, E>` per route, and
per-event dispatch for every SSE route that declared `emits(...)`. Nothing here is
hand-written per app — the emitter is a pure function of the contract — so getting the
generated client right is entirely a matter of getting the WIRE right.

### Deriving `Wire`

Every type that reaches a route's params, request body, response, or error, and every
`#[event]` payload, must implement `Wire` — the trait describing what a value looks like
once serde has encoded it, not what its Rust shape merely suggests. `#[derive(Wire)]`
reads serde's OWN attributes, so the schema matches what serde actually emits, and it
rejects, by name, any attribute it has no logic for — a schema that silently disagreed
with the wire would be worse than a compile error.

Read faithfully: `rename`, `rename_all` (`camelCase`, `snake_case`, `SCREAMING_SNAKE_CASE`,
`kebab-case`), `skip`/`skip_serializing` (the field never appears in the schema at all, not
merely marked optional), `skip_serializing_if` (marks the field `optional` — see "64-bit
integers" below for what that means at an `Int64` position), and `#[serde(crate = "...")]`
(accepted and ignored: it only redirects serde_derive's own generated paths, and changes no
field, name, or shape).

Rejected, with the fix named in the message: `flatten` (hoists the inner type's fields in a
way the wire IR cannot express); `default` (changes whether a field may be absent — say
`Option<T>` or `skip_serializing_if` instead, so the wire semantics are explicit);
`skip_deserializing` (the field IS still emitted on the wire; only reads are affected);
`untagged` (an untagged value carries no discriminator for the schema to key on); a
struct-level `tag` (tagging is an enum concern, resolved on the enum itself); and the split
`rename(serialize = ..., deserialize = ...)` form (a wire schema is one shape, and
divergent serialize/deserialize names can't be represented).

```rust
use charpente::wire::{WireI64, WireU64};
use charpente::Wire;
use serde::{Deserialize, Serialize};

#[derive(Wire, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LineItemView {
    #[serde(rename = "sku")]
    item_code: String,
    unit_amount_cents: WireI64,
    quantity: WireU64,
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}
```

An enum derives `Wire` too, and describes whichever of serde's *tagged* representations it
actually uses — a unit-only enum as a TypeScript string union, otherwise externally
(serde's default), internally (`tag = "..."`), or adjacently (`tag` + `content`) tagged;
`untagged` is refused for the same reason it is on a struct.

### 64-bit integers: `bigint` on both sides of the wire

A bare `u64`/`i64` at any wire position is a compile error naming the fix — above 2^53 a
JSON number silently loses precision in JavaScript, so `Wire` has no impl for either type
(DESIGN §3). `WireU64`/`WireI64` are the sanctioned carriers: they serialize as decimal
strings, and the generated TypeScript type is `bigint`. Every TypeScript fragment below is
copied verbatim from `ts-fixture/src/generated/client.ts` — the committed output of
`charpente gen-client` against `crates/ts-fixture-app`'s contract — not written from
memory:

```ts
export interface LimitExceeded {
  maxCents: bigint;
}
```

**Outbound (client to server)** needs no schema knowledge: `request()`'s `JSON.stringify`
runs a replacer that converts every `bigint` it meets to its decimal string BEFORE
serialization, unconditionally — dedented here out of the conditional spread it actually
sits inside, `request()`'s own `body` option:

```ts
JSON.stringify(body, (_k, v) =>
  typeof v === "bigint" ? v.toString() : v,
)
```

— which is sound because a type-checked call site can only ever hand this a `bigint`
where the schema put one.

**Inbound (server to client)** needs a schema-directed walk instead, because `JSON.parse`
has already parsed the string into a JavaScript value by the time anything could revive
it. The one primitive every generated walker calls:

```ts
function reviveInt64(v: unknown): bigint {
  return typeof v === "string" ? BigInt(v) : (v as bigint);
}
```

A generated method wraps `this.request(...)` for a route whose response or error
transitively contains an `Int64`, and calls a per-type revive function that converts just
those positions back to `bigint`:

```ts
async getInvoice(id: InvoiceId): Promise<Result<InvoiceView, ApiError>> {
  const __r = await this.request<InvoiceView, ApiError>("GET", `/invoices/${encodeURIComponent(id)}`);
  return __r.ok ? { ok: true, data: reviveInvoiceView(__r.data) } : { ok: false, status: __r.status, error: __r.error };
}
```

The local is `__r` because every argument is a Rust name in camelCase, which never holds
`_`, so no path param or header argument can share its name.

A route whose response and error carry no `Int64` anywhere keeps the plain one-line
`return this.request(...)` — nothing extra is emitted for the common case:

```ts
async createCustomer(id: CustomerId, body: CreateCustomerBody, intent?: string): Promise<Result<CustomerView, ApiError>> {
  return this.request<CustomerView, ApiError>("POST", `/customers/${encodeURIComponent(id)}`, body, ["idempotency-key", intent ?? newIntent()]);
}
```

**Every failure carries its status.** The runtime's `Result` is a union whose failure
arm holds the HTTP status beside the error body, and `ApiBase.request` fills it from the
response:

```ts
export type Result<T, E> =
  | { ok: true; data: T }
  | { ok: false; status: number; error: E };
```

A route that returns `Result<T, Conflict<C>>` (§5) has a failure type that is a union of
the envelope and its typed conflict. The runtime declares the wrapper, and the method's
`Result` names both:

```ts
export interface Conflict<C> {
  conflict: C;
}
```

```ts
async withdrawInvoice(id: InvoiceId, intent?: string): Promise<Result<InvoiceView, ApiError | Conflict<LimitExceeded>>> {
  const __r = await this.request<InvoiceView, ApiError | Conflict<LimitExceeded>>("POST", `/invoices/${encodeURIComponent(id)}/withdraw`, undefined, ["idempotency-key", intent ?? newIntent()]);
  return __r.ok ? { ok: true, data: reviveInvoiceView(__r.data) } : { ok: false, status: __r.status, error: ("conflict" in __r.error ? { conflict: reviveLimitExceeded(__r.error.conflict) } : __r.error) };
}
```

A caller narrows on the `conflict` key, then switches on `C`. The status does not
narrow it, because the platform's own 409s (a request-id slot shared with another
request, a reply that carried a credential) carry `ApiError`. `C` is revived by the
same schema walk as every other position, and only when the body carries `conflict`, so
`LimitExceeded`'s `Int64` arrives as a `bigint`:

```ts
const r = await api.withdrawInvoice(id);
if (!r.ok) {
  if ("conflict" in r.error) {
    r.error.conflict.maxCents; // a bigint
  } else {
    r.error.error; // the envelope's message, whatever the status
  }
}
```

**Every write sends an intent id.** A `POST`, `PUT`, `PATCH` or `DELETE` method takes a trailing
optional `intent?: string` and sends it as the route's id header (`Idempotency-Key`, or the
header a webhook route declares with `intent = header(...)`), minting a fresh `newIntent()`
(16 random bytes as 32 lowercase hex characters) when you pass none. A call that passes
nothing is a new write each time. To retry one write, make the id once and pass it on every
attempt, so the server answers a copy of a write that committed with the first reply
(GUIDE §5):

```ts
import { newIntent } from "./generated/client";

const intent = newIntent();
let result = await api.createCustomer(id, body, intent);
// The reply was lost: send the same write again under the same id.
result = await api.createCustomer(id, body, intent);
```

A GET or a stream sends no id. A path param named `intent` is refused at generation where
the method takes `intent?`, since the two arguments would collide, and one named `new_intent`
where the method calls `newIntent()`, since its argument `newIntent` would shadow that
function.

**Declared headers are arguments, and a raw body is bytes.** A route that reads headers
(§5, "Reading a header and the raw body") gets one argument per declared header, after its
path params and before its body, in declaration order, each named by its Rust argument in
camelCase. A `String` header is `name: string`. An `Option<String>` one is
`name: string | undefined`, not `name?: string`, because a required body may follow it: pass
`undefined` to leave it out. The method sends each header under its lowercased name and
sends nothing for one passed as `undefined`. A route that takes `RawBody` takes
`body: string | Uint8Array<ArrayBuffer>` and hands it to `fetch` as given, with no
`content-type` of the client's own; a declared `Content-Type` argument supplies one. Left
to itself, `fetch` labels a `string` body `text/plain;charset=UTF-8` and a `Uint8Array`
not at all. The type is `Uint8Array<ArrayBuffer>` and not `Uint8Array` because `fetch`
sends a view over a `SharedArrayBuffer` as its comma-joined decimal text (Node v24.13.1),
and tsc 5.9.3 refuses the wider type as a `fetch` body. `Uint8Array.of(…)` and
`new TextEncoder().encode(…)` already return the narrower one. A client with a raw-body
route is tested with TypeScript 5.9.3, and needs a TypeScript whose typed arrays are
generic (`Uint8Array<…>`).

**One writer per header.** A route may declare its own intent header among its headers:
`Idempotency-Key`, or the header its `intent = header("…")` names, matched in any case. That
argument then carries the intent id, and the method takes no `intent?`. A `String` one is
the caller's to pass. An `Option<String>` one left `undefined` gets `newIntent()`, as
`intent?` does. From `ts-fixture/src/generated/client.ts`, a route whose declared header is
also its intent header (`intent = header("X-Signature")`,
`headers(sig = "X-Signature", content_type = "Content-Type")` and a `RawBody`):

```ts
async receiveDelivery(sig: string, contentType: string | undefined, body: string | Uint8Array<ArrayBuffer>): Promise<Result<bigint, ApiError>> {
  const __r = await this.request<bigint, ApiError>("POST", "/deliveries", body, ["x-signature", sig], { "content-type": contentType }, true);
  return __r.ok ? { ok: true, data: reviveInt64(__r.data) } : { ok: false, status: __r.status, error: __r.error };
}
```

and a write that reads its own `Idempotency-Key` as an `Option<String>`:

```ts
async keyedNote(key: string | undefined, body: CreateCustomerBody): Promise<Result<bigint, ApiError>> {
  const __r = await this.request<bigint, ApiError>("POST", "/keyed-notes", body, ["idempotency-key", key ?? newIntent()]);
  return __r.ok ? { ok: true, data: reviveInt64(__r.data) } : { ok: false, status: __r.status, error: __r.error };
}
```

`ApiBase.request` takes the declared headers and the raw flag as two trailing arguments,
after the intent, and sets headers in this order: its own (`content-type: application/json`
for a JSON body, `authorization` for a session token), then the intent header, then the
declared ones, so a declared `Content-Type` replaces the JSON default. A route that declares
no header and takes no `RawBody` generates the method it did before. Generation refuses a
header argument whose camelCase name the method already uses: `body` on a route that takes
a body, `intent` where the method takes `intent?`, and `newIntent` where it calls
`newIntent()` (it takes `intent?`, or its own intent header is an `Option<String>`). It
refuses one whose name is already a path param's or another header's as well, and each
refusal names the route and says to rename the argument. A GET has no body, so it binds a
header as `body` and generates. Generation also refuses a stream route that declares a
header, since a subscribe sends none (`#[route]` refuses `headers(…)` on an SSE route, so
only a hand-built `Route` can).

**Absence is two different shapes, and the emitter answers them differently.** An
`Option<WireI64>` field the server always writes a key for sends an explicit `null` when
absent, and the walker guards it the same way:

```ts
adjustmentCents: (v.adjustmentCents) == null ? null : (reviveInt64(v.adjustmentCents)),
```

A bare `WireI64` behind `#[serde(skip_serializing_if = ...)]` never writes `null` — the key
is OMITTED entirely — so its TypeScript type is `?: bigint`, never `?: bigint | undefined`
(under `exactOptionalPropertyTypes`, which `ts-fixture/tsconfig.json` turns on, those are
different declarations, and only the first is a document the server can actually send), and
the walker omits the key with a conditional spread rather than materializing it as
`undefined`:

```ts
...(v.lateFeeCents === undefined ? {} : { lateFeeCents: reviveInt64(v.lateFeeCents) }),
```

The opposite call goes the opposite way, deliberately, for an INPUT type an app author
builds rather than a wire type the server sends: every OPTIONAL member of `SubscribeOptions`
is `?: T | undefined` (`onEvent` and `onEnd` are required, no `?`), because there absence and
`undefined` mean the same thing (neither is serialized) and `?: T` alone would refuse the
ordinary pass-through
`function tail(api: Api, cursor?: string) { return api.feed({ cursor, … }); }`.

### Ending a stream: `StreamEnd`

`onEnd` is how a subscribed stream tells its caller it stopped, typed as `StreamEnd`,
which carries four kinds:

- `closed` — the ordinary end of the response body.
- `gap` (§11) — the tail fell behind retention; events the server no longer holds
  were skipped.
- `reshaped` (§11, "Changing an event") — the server met a stored event written under
  a different shape of its type and will not decode it.
- `error` (§11) — a stored event does not decode (corrupt bytes, or a change inside a
  type one of its fields holds) or does not encode as JSON. Its `detail` names the
  server-side fix (§11): for a decode failure, restore the changed type and give the new
  shape its own event type, or restore or re-seed the node; for an encode failure, fix
  the emitting code.

None of `gap`, `reshaped` or `error` may be auto-resumed from: subscribe again with no
cursor, and once its `onOpen` fires, read current state from the same node, holding
every frame `onEvent` receives until that read is installed and then applying the held
frames and every later one over it in order, idempotently (§11 says why both orders
matter). `onOpen` is optional and fires once, when the server has accepted the
subscribe and before any frame; a refused subscribe never fires it. It is not awaited,
so a frame, and even `onEnd`, can reach the caller before a read started there returns
(`client-runtime.test.ts`, "frames that beat the re-sync's read must be held and
applied over it"). `onEnd` is deliberately not a
catch-all — `CursorRefused`, `StreamRejected`, and `UndeclaredEvent` are thrown, not
passed to it, so teardown that must run on every exit belongs in `.finally()` on the
promise the generated subscribe method (`feed` in the fixture) returns.

### `#[route]`'s `emits(...)`: per-event dispatch

A stream route that declares `emits(Ping, Pong)` (§11) gets a generated
subscribe method whose runtime dispatch is keyed by a `Map` from the SSE frame's `event:`
name to that event's revive function, or `null` when its payload carries no `Int64`. Again
from `ts-fixture/src/generated/client.ts` (shown here reflowed for width; the generated
file emits the `Map` on one line):

```ts
feed(opts: SubscribeOptions<FeedEvent>): Promise<void> {
  return this.stream<FeedEvent>("/feed", opts, new Map([
    ["invoice_paid", (d: unknown) => reviveInvoicePaid(d as InvoicePaid)],
    ["invoice_voided", null],
  ]));
}
```

A frame whose name is not a key in that map raises `UndeclaredEvent` by name — skew
between this generated file and a server that has since shipped a new event — unless the
caller passed `onUnknown`, which is handed the frame untouched: un-revived, since the
client holds no schema for a payload it wasn't generated for. A route that declared no
`emits(...)` at all passes no map — not an empty one, which the runtime would read as
"refuse every name" — so every frame it sees is accepted and surfaced as the honest
`UnknownEvent` shape instead of a fabricated union:

```ts
rawFeed(opts: SubscribeOptions<UnknownEvent>): Promise<void> {
  return this.stream<UnknownEvent>("/raw-feed", opts);
}
```

### Generating and checking the client

```bash
charpente gen-client --dir ./myapp --out ./myapp-web/src/generated/client.ts
```

builds the app crate, reads its `describe` contract, and writes the client — commit the
result, the same as any other generated, checked-in file a human doesn't hand-edit. CI
runs

```bash
charpente check-client --dir ./myapp --out ./myapp-web/src/generated/client.ts
```

instead: it regenerates the client the same way and compares it against what's committed,
printing the first differing line rather than dumping a generated file into the log.
`check-client` exits (matching `charpente-cli/src/genclient.rs`'s own doc comments):

- **0** — the committed client matches this app's contract exactly.
- **1** — the committed client is stale, or was never generated at all: a Rust wire type
  or route changed without `gen-client` being re-run.
- **2** — a usage error (an unknown or valueless flag), a build or launch fault (the app
  crate would not build, or its binary would not run), or a contract this CLI's own
  version cannot parse.
- **101** — `charpente_tsgen::emit_client` panicked on a contract it refuses to
  represent — a duplicate identifier, a wire type colliding with a runtime declaration, an
  unsubstitutable `:param`, a header argument named like another argument — Rust's own
  default panic exit code, naming the offending Rust
  route or type and the fix (hard rules 4 and 5) rather than a `Result` this CLI would have
  to invent a code for.

`gen-client` shares 0, 2, and 101 with `check-client` — its own 2 additionally covers a
failure to write `--out` — but has no code **1**: there is nothing for it to compare
against, so it has no failure verdict to report. The 1-vs-2 split on `check-client` is the
whole point of running it in CI: 1 says the committed client does not match this app's
contract; 2 says nothing could even be built to compare it against, which is a different
thing to fix.

A type-check alone is half a gate: `tsc --noEmit` proves a call site type-checks against
the generated types, never that a runtime value actually matches its declared type — which
is exactly how an `Int64` shipping as a plain string past a `bigint` declaration got
through a green gate before this sub-project's own executing suite existed. `ts-fixture/`'s
Node-native tests run the generated client against real `serde_json` documents through a
stubbed `fetch`, which is what catches that class of bug; an app adopting this workflow
wants both the type-check and the executing suite, not the type-check alone.

**Transport is SSE only.** The generated `stream()` method is `fetch`-based (not
`EventSource`, which cannot set an `Authorization` header) and no WebSocket client ships
anywhere in this tree — see PLAN.md's M2 list for what a transport swap behind the same
generated API would still owe.

## 15. The archive

The archive ships a bucket copy of the database, one **generation** at a time. A generation
is a full logical snapshot plus the log records that continue it, written under a
key prefix the archive owns; `<prefix>/manifest` is the pointer to the newest one, and
writing that manifest is the commit point. Nothing is readable until a manifest names it,
and nothing is deleted until a manifest has replaced it and one more has followed.

**It holds the newest state and no history.** It protects you from a lost machine and not from a
mistake: a row that a user or a bug deletes is gone from the archive about a second later, and
`restore` can't go back to before that. For that, keep copies of the bucket. An atomic snapshot of
the file system it is on is one, or a copy made while the app is stopped ("Stop the app before you
copy its bucket", below).

Three other things it is not. It is not `serve::backup`, which is a promotable hot standby holding
its own data directory — the archive holds objects, and getting a node back from them means
running `restore`. It is not incremental at the object level: every generation carries a
whole snapshot, so how often a generation rolls is what bounds restore time. And its
decisions are not made on a background thread — hard rule 1 forbids the core spawning one,
and an upload schedule off a thread would not replay. `Archive::step` is a kernel arm doing
one unit of work per call (start one upload, poll one in flight, roll one generation), so
archive work is interleaved with requests, jobs and cron in the one kernel loop. Only the
store's own reads and writes run on a thread, so a slow store holds up no request. One on the app's
own disk does ("What it costs the app", below).

### Turning it on

**An app that calls `charpente::launch` needs no code.** Start it with a directory on another
machine or disk, and a name for this node's archive in it:

```bash
./myapp --archive-to /mnt/backup/myapp --archive-prefix node-a
```

It serves as before and backs itself up as it goes. When its machine is lost:

```bash
./myapp restore --from /mnt/backup/myapp --prefix node-a --to ./data   # on the new machine
./myapp --archive-to /mnt/backup/myapp --archive-prefix node-a
```

brings back every write the archive had received, and carries on with the same archive. Run
`restore` **before** the app: one started on an empty directory serves an empty database, and
its archive stops rather than replace the backup ("A data directory the bucket is ahead of",
below). Keep the prefix only if the old machine is gone for good. If it might come back, give
the new one its own prefix: of two nodes on one prefix only one can go on.

From the first start with `--archive-to` on, always give it. An app that runs without it for
long, 64 to 128 MiB of log with the defaults, needs a new prefix afterwards ("Switching the
archive off", below).

A mount that is missing at start looks like an empty directory. Create the bucket's parent
directory on the mounted disk (`/mnt/backup/myapp` above, with `--archive-to
/mnt/backup/myapp/bucket`), and a start without the mount is refused by name instead of
backing up to the local disk.

**What it costs the app.** Put the bucket on another disk or another machine. On the app's own disk it
is lost together with the app, and its syncs hold up the app's commits. In docs/BENCH.md ("What a
backup costs a running app") the median reply there took 10.6 ms instead of 8.4 while a full copy was
made, and p99 was 26% longer. With a stand-in for a bucket on another machine the median was 6%
longer during the copy, and p99 no longer. Once the copy is there, a steady load costs 3% at the
median on the app's own disk, and nothing measurable with the bucket elsewhere. Your app has other
rows and another disk, so measure it if a few milliseconds matter. A full copy is made at the first commit, or at
the start if the app has data already. Another is made after 17 minutes of steady writing at the
earliest, or once the bucket is back after an outage that left a gap (below).

With the bucket on the data directory's filesystem, `launch` prints this at every start, and starts:

<!-- pinned -->
```text
charpente archive: the bucket "<bucket>" is on the same filesystem as the data
directory "<data directory>". If that is lost, both are, and the app answers more slowly while a full
copy is made. Point --archive-to at another disk or another machine
```

It also prints when the bucket's disk isn't mounted and the directory underneath is on the data
directory's filesystem. No such line doesn't mean two disks: partitions and the volumes of one disk
are filesystems of their own. An app that calls `serve_archiving` itself gets no line.

**What the bucket needs.** Room for two generations, because the old one goes only after the new
one is complete. A generation is a snapshot of every table and the log since. That log is limited
in objects and not in bytes, to 1,024 more than the snapshot has, and an app that writes all the
time fills about one a second. So count on 17 minutes of its writes, and one second more for each
object of the snapshot, which holds up to 1,000 rows of one table. While it writes, the archive
makes about three requests a second (a GET of the manifest, a PUT of the new records, a PUT of the
manifest), or some 260,000 a day, which matters where requests cost money. **Nothing in it is
encrypted**: whoever can read the bucket can read every row.

An app that calls `serve` itself, or has an `ObjectStore` of its own, uses
`serve::serve_archiving(addr, app, outbound, store, cfg)`: `serve_with` (§5) with an archive.

```rust
use charpente::archive::ArchiveConfig;
use charpente::http::App;
use charpente::prod::FsObjectStore;
use charpente::serve::{OutboundOptions, serve_archiving};

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn serve_and_back_up(app: App) -> std::io::Result<()> {
    let cfg = ArchiveConfig {
        prefix: "node-a".to_string(),
        writer: "node-a".to_string(),
        snapshot_every: 0,
        pin_segments: 8,
        read_budget_bytes: 8 << 20,
    };
    let store = Box::new(FsObjectStore::new("/mnt/backup/myapp")?);
    let server = serve_archiving("0.0.0.0:8080", app, OutboundOptions::default(), store, cfg)?;
    std::process::exit(server.wait())
}
```

Those values are what `--archive-to` runs with, `writer` being the prefix.

`serve::archive` is the same archive with no HTTP edge: it runs an archiving node on the
current thread, exactly the shape `serve::backup` has.

```rust
use charpente::archive::ArchiveConfig;
use charpente::http::App;
use charpente::prod::FsObjectStore;
use charpente::serve;

#[allow(clippy::disallowed_methods)] // the app's edge (§1, "The fence")
fn run_archive(app: App) -> std::io::Result<()> {
    let cfg = ArchiveConfig {
        // The key prefix this archive owns inside the bucket.
        prefix: "node-a".to_string(),
        // This node's identity, recorded in every manifest it writes.
        // A stability contract, not a label — see below.
        writer: "node-a".to_string(),
        // Roll a new generation every 100_000 committed records.
        snapshot_every: 100_000,
        // Sealed WAL segments this archive may pin before it yields.
        pin_segments: 8,
        // Payload budget for one segment-shipping step.
        read_budget_bytes: 8 << 20,
    };
    // Blocks: the kernel runs on this thread until it returns.
    serve::archive(app, Box::new(FsObjectStore::new("/mnt/archive")?), cfg)
}
```

`ArchiveConfig` has no `Default`: every field is a deployment decision, and two of them
behave in ways worth reading before you pick a value.

- **`writer` must be unique per node and stable across a redeploy.** Ownership of a prefix
  is decided by string equality on this one field, checked when the archive first reads the
  bucket and again before every manifest swap. Two nodes sharing a `writer` are told apart
  only by their data directories' receipts (below), and the second to write stops; one node
  whose `writer` *changes* refuses permanently
  on a bucket it genuinely owns. So do not derive it from anything a redeploy moves — a bind
  address, a port, a pod name, a container id, an ephemeral IP. A port change would become a
  permanent archive outage.
- **`snapshot_every` counts committed records, never seconds**, and says when a generation
  rolls: this many records after its snapshot, the next one opens with a fresh snapshot. It
  does not delay the first, which is taken at the first commit. `0` means "no cadence
  configured". A generation also rolls, at any setting, once its chain holds more objects than
  its snapshot plus 1,024, so a restore reads at most twice the snapshot's objects plus 1,024.
  For a small database that is mostly the 1,024. Requests are more than objects, because each
  object of the log is read twice, once to check it and once to replay it: 2,354 GETs for the
  longest log over a snapshot of 100,000 rows (docs/BENCH.md). `0` leaves it to that, and is
  the right value unless you want restores to replay fewer records.

`pin_segments` is the archive's retention-pin bound, in sealed WAL segments. While the archive
is behind, it holds the log above the segment it still needs; past this many, it releases and
lets `Wal::gc` proceed. (One segment more stays for the record that the next start compares,
and up to 2 × (`pin_segments` + 1) after a stop you can repair, below. Between two steps of the
archive, a second at most while it is behind, the app may not seal more than that either, or a
crash right then can stop the next start. With the defaults that is over 1.1 GiB of log in a
second, so it only matters if you make the segments much smaller.) That is the direction the
trade always runs — **on an object-store outage the archive yields, never the primary** — and
it is why the number is not a correctness knob: too small costs wasted uploads and gap churn,
too large costs held WAL on disk. Size it for the longer of the two waits it covers: an
object-store outage you want to ride out, and the time one full snapshot takes to upload,
during which nothing else ships at all. `read_budget_bytes` bounds the payload one
segment-shipping step reads (8 MiB against the 64 MiB production segment size is eight steps
per segment), and how much of the log one step walks to find its place after a restart; it
exists so one kernel step is never a 64 MiB read.

Two things to know before you deploy this:

**`FsObjectStore` is the only production `ObjectStore` that ships.** It writes objects as
files under a root directory, atomically (temp file, sync, rename, then sync every directory
from the object's up to the root's parent), and it syncs an object and those directories
before a GET or LIST returns it. A PUT or GET syncs the directories above the object's own only
until the process has done so once. Point the root at a directory whose parent exists and the
node can read: a PUT creates the root but never its parent, so `FsObjectStore::new` refuses
by name, when the store is built, a root whose parent is not an existing directory (and an
empty path) — the `?` above, which stops the node before it starts. Provision the parent as
you would the data directory's (§1), durably. A PUT still refuses the root by name if the
parent is removed while the node runs, and that refusal is retried like
any failed PUT. A real bucket — S3, GCS,
Azure Blob — needs an `ObjectStore` implementation you write against the trait in
`charpente::core::io`; there is no cloud client in the tree. It may block: every archiving
edge runs the store on a thread of its own, and a store that panics ends that thread and the
backup, never the app. Read `FsObjectStore` first:
whole-object PUTs give a caller nothing to barrier, so the trait has no `sync` method, and
every implementation still owes the trait's contract — an object a GET or LIST returns is
durable, and an acknowledged PUT is durable — silently, because nothing in the trait can ask
for it.

**Three more rules bind an `ObjectStore` of your own, and breaking the first two can cost the
backup:**

- **`NotFound` means that the key holds nothing.** A store that isn't sure, after a timeout or
  behind a replica that may lag, returns another error, and the archive tries again. A node that
  has never archived to a prefix takes a missing manifest for a new bucket, and replaces the backup
  it wasn't shown.
- **No cache in front of it.** The archive reads the manifest before it replaces it, to find out
  that another machine has taken over. A cache that remembers a miss, or an old value, hides that.
- **A PUT that failed may still land later**, as a request that timed out can. If your store can
  tell, report a failure only once the PUT can't land any more. "A manifest upload that hangs",
  below, says what a late one does.

**`serve::archive` is not a sidecar.** There is no `Repl` in it, so the node it runs is a
primary in every respect except its edges: it runs the app's jobs and cron while it
archives, and it will accept writes from anything that reaches its `Db`. It is "a primary
whose only edge is the archive", not "an archiver attached to someone else's database". The
deployment you probably want instead — archiving *from* a replication standby, leaving the
primary's loop untouched — is not constructible yet: `Kernel` takes replication and an
archive together only through a private constructor, and every public one passes at least one
of them `None`.

### How current the archive is

What you can lose depends on what you lost:

- **An ordinary crash or a power cut loses no acknowledged write**, on a disk that keeps what
  it has synced. A request is answered when the local log is durable, and the node replays
  that log when it starts again. The archive has no part in it.
- **Losing the machine or its disk loses everything after the last upload that finished.** The
  archive ships the newest records about once a second, and the first write after a quiet
  spell at once, so on a healthy store that is about a second of writes plus one upload. While
  a full snapshot uploads, nothing else does, so it is everything since the snapshot began.
  That happens at the first commit and each time a generation rolls, until the old generation
  is deleted.
- **While the store is down there is no limit.** The archive falls behind for as long as the
  outage lasts, and requests go on being answered.

For example, in two runs of the test that kills a node under load and restores its archive
into an empty directory, 555 of 613 acknowledged orders came back, and 430 of 544. The rest
had been acknowledged after the last upload finished. Those are counts from one test, not a
rate to plan with.

This is a backup and not a second replica. Replication (§10) is asynchronous too: neither
holds an answer until another machine has the write.

stderr says where it stands, prefixed `charpente archive:` like every archive notice:

<!-- pinned -->
```text
Archive: caught up. Prefix "<prefix>" holds every write through seq <seq>,
and restore brings them back.
```

prints when the first backup is complete, and again after every outage. **If you have never
seen it, you have no backup.** When a write has been missing from the archive for a minute,
this prints, and again every 10 minutes until it has caught up:

<!-- pinned -->
```text
Archive: behind for <n> s. Prefix "<prefix>" holds <how far>,
and this node has committed through seq <seq>, so losing this machine now loses the
difference. <cause>. Requests are not affected and the upload is retried; a line follows
when it has caught up. Fix: check that the store is reachable, writable and not full.
```

`<how far>` is `writes through seq N only` or `no writes at all`, and `<cause>` is the store's
last error, or that nothing has failed and the store is slow or not answering.

The upload is retried once a second for as long as it takes. How long a restore takes depends
on your database, your disk and your connection. docs/BENCH.md ("Restoring from an archive")
has figures for four databases on one laptop, how they were measured, and what they can't show.
Rehearse one on a copy of your own bucket before you rely on a number.

### A data directory the bucket is ahead of

The archive keeps a **receipt** in the data directory, `tables.redb.archive`: the last two
manifests this directory put in the bucket, and the checksum of the newest record in each. It
goes on only from one of those, and only if the log still holds the newer one's last record. As
long as the archive runs, the log keeps that record. Only an outage longer than `pin_segments`
can't be waited for: then the log drops it, and the receipt names a later one first. If the
bucket has any other manifest, the log can't show the record, or there is no receipt, the
archive **stops without touching the bucket**:

```text
charpente archive: Archive: the manifest at prefix "node-a" (generation 7, through seq 41203)
is a backup that this data directory has no receipt for. This machine has not been restored
yet, or the directory was moved without its receipt, the file "tables.redb.archive", or that is
damaged or was given up at an earlier stop, or charpente 0.8 or older archived it last, or
another node writes to this prefix as "node-a". The archive has stopped and has left the bucket
as it is: extending that generation would splice two histories, and starting another would
delete it. The database goes on serving with NO backup. Fix: If another node has replaced this
one, shut this one down, and do not restore here: whichever of the two uploads next would stop
the other's backup. Otherwise, to go back to what the archive holds, stop this process, run
`<app> restore --from <bucket> --prefix node-a --to <new directory>` and start the app on that
directory with the same prefix. To keep this directory's records instead, as on the machine
that replaced another, after a time without the archive or after an upgrade from 0.8, restart
with a prefix nothing has used (ArchiveConfig::prefix, or --archive-prefix), which starts a new
backup and leaves the old one alone.
```

**Coming from 0.8, give the node a new prefix.** 0.8 kept no receipt, so on the old prefix the
archive stops with the notice above. It stops with the one about another writer (below) if
`--archive-to` takes the place of an `ArchiveConfig` whose `writer` wasn't the prefix. Either way
the old backup stays as it is: delete it once `caught up` has printed for the new one.

**The app goes on serving with no backup**, its exit code doesn't change, and there is no
health value to poll: stderr is where it shows. So the notice prints again every 10 minutes for
as long as the process runs, starting `Archive: still stopped after <n> min`. Alert on
`still stopped`. An ordinary crash or power cut doesn't cause this on a disk that keeps what
it has synced, because only synced records are shipped. Every cause that does needs a person.

This is most often a replacement machine that started before anyone ran `restore`. The app
serves meanwhile, so stop it soon: whatever it accepts is in neither history.

**A damaged object is not looked for at the start.** The archive reads only the manifest, and
goes on adding to a generation that has lost an object, or that holds a damaged one. `restore`
refuses such a generation, by the object's name, and the next one replaces
it. So rehearse the restore: nothing else reads the whole backup.

What each directory gets:

| the data directory | the archive |
|---|---|
| ran with its archive on until it stopped or died, also during an outage | goes on by itself, however long it was off |
| ran without its archive for a while, and its log still holds the last record the receipt names | goes on by itself |
| ran without its archive until its log had dropped that record | stops, at this start and at every later one, and needs a new prefix: nothing shows any more whether that log lost records first |
| was stopped by a manifest that couldn't be read, or by another `writer`, and that is repaired | goes on, if its log hasn't dropped that record since |
| is empty, or was rolled back, even by one manifest | stops, at this start and at every later one |
| kept its receipt, but its log ends below that record or has another one there | the same |
| was restored from this bucket, by one `restore` | goes on with the same prefix |
| is one of two copies restored from it | the first to upload goes on; the other finds a manifest it didn't write, and stops |
| was half restored when the machine died | stops, because `restore` writes the receipt last |
| has no receipt (last archived by 0.8), or a damaged one | stops, whatever its log holds |
| has a receipt from a newer release | stops, says so, and leaves the receipt as it is, so the newer release can go on |

**Switching the archive off for a while can cost you the prefix.** A checkpoint may drop the
last archived record once the log has two newer segments. With the defaults that is after 64 to
128 MiB of log: 11 to 22 minutes for an app that commits 100 KB a second, and days for a quiet
one. It only counts while the app runs. From then on the old backup stays as it is, and a new
one needs a new prefix. This also applies if the power went during the very first backup. The old
prefix may then hold no complete backup at all.

**A stop that you can repair has a limit as well.** Two stops end with a repair and a restart:
a manifest that couldn't be read, once it is put back, and a node that was given another
`writer`. The restart compares that same record, so the log keeps it until more than 2 ×
(`pin_segments` + 1) segments are sealed from that record on. With the defaults that is a
little over 1.1 GiB of log after the last upload, more than three hours at 100 KB a second. An
archive that was behind when it stopped has used up a part of that, so the notice says how many
segments are left. Then this prints, and only a new prefix helps:

```text
charpente archive: Archive: the log no longer keeps seq 41203, the record that the next start
compares with the receipt "tables.redb.archive". The log has kept it while it grew by more than
18 segments, because the archive has stopped or can't write that file. A restart from here
stops the archive, and leaves the backup at prefix "node-a" as it is. Fix: if the file can't be
written, check the data directory's disk: an archive that still runs then goes on by itself.
Otherwise restart with a prefix nothing has used (ArchiveConfig::prefix, or --archive-prefix).
```

**Never copy files into the directory of a running app, and no log or receipt into another
directory.** The archive compares its log once, when it starts. It would take a log that was
put there later for its own, and replace the backup of the real one. Move whole directories,
with the app stopped, or use `restore`.

**After a downgrade**, a release that can't read the newer one's receipt stops its archive,
says that `a newer version of charpente has written this data directory's receipt`, and changes
nothing. Start the newer release again before the log has dropped that record, or give this one
a new prefix.

The receipt costs one small write and sync per manifest, at most about one a second, one per
log segment during an outage, and an app that doesn't archive has none. Copying a data
directory copies its receipt too, so give a copy that runs beside the original its own prefix.

**Only one machine may use a prefix, so switch the old one off before you restore somewhere
else.** Two on one prefix is a mistake the archive finds but can't prevent, and an old machine
that comes back is the same thing. Each node reads the manifest before it replaces it, and stops
if it isn't its own. Until then it can upload, and that damages nothing: every object's name ends
in a checksum of the generation up to there, so two nodes never write to the same name, except
for the manifest.

**A manifest upload that hangs, as on a hard NFS mount, can still arrive much later** and put
the old machine's back over the live one. Restores from that prefix may then fail, because the
live node has deleted what that manifest names, or they bring back the old machine's records.
Never a mix of both, and a restore that fails for this leaves a database in its destination as it
was. The live node stops at its next upload and says so: restart it with a prefix nothing has
used.

It can also be the live node's own manifest that is late, and it doesn't have to hang for that. It
only has to be slower than the next one of an old machine that is still running and has just
started a new generation. That next one comes a second later at the earliest, or sooner if the
old machine is filling whole log segments, or if its next generation is already due. By then the old machine has deleted what the live
node's manifest names, and restores fail until the live node starts its next generation. Only the
old machine finds out, at its next upload. It stops, and says that another node writes to the
prefix.

**One machine alone can meet this on a store across a network.** An upload that was reported as
failed can still arrive, and put an older manifest of the same machine back. If that is the one
before the last, the archive goes on from it with the next commit. If it is older, the archive
stops at the next commit, with the same notice. Until that commit nothing looks. A restore then
brings back what the older manifest names, or is refused if that generation has been deleted.

Closing these gaps needs a PUT that fails when the object has changed, which `ObjectStore` doesn't
have.

So keep a machine you have replaced switched off, and give each node that still runs a prefix of
its own when you see this notice.

**Stop the app before you copy its bucket.** A running archive replaces the manifest about once a
second and deletes old generations, so a copy made meanwhile can hold a manifest without the
objects it names. `restore` refuses such a copy, and that is a bad time to find out.

### A disk that goes away

A bucket's disk that is unmounted leaves an empty directory under the same path, and an upload
into it succeeds. So the first upload puts a small file in the bucket root,
`charpente-bucket.mark`, and a process that has seen it looks for it before and after every
operation. Without it every operation fails: nothing is written or deleted there, `behind` says
why once a write has waited 60 s, and the archive goes on by itself when the disk is back.

Keep the mark when you copy a bucket or clean one up. If only the mark is lost, uploads stop, and
the notice names the file and says how to put it back: with `touch`, or with a restart if the
running process made it. A bucket from an older release gets its mark at the first upload, and
the archive uploads nothing until it has accepted what the bucket holds.

No key and no archive prefix can have `charpente-bucket.mark` as its first part: `FsObjectStore`
and `launch` refuse it.

It doesn't catch:

- a disk that goes and returns within a single operation;
- a disk that is away for the very first upload to a bucket without a mark. The mark then goes to
  the directory underneath, and the real bucket is refused until a restart;
- a directory underneath that has a mark of its own, from that case or because the app once
  started without the disk;
- a disk mounted below the bucket root, for one prefix;
- a directory of the bucket that somebody removes and makes again while the app runs. The archive
  has synced the old one and takes the new one for it, so a power loss soon after can take what it
  uploads there. Stop the app before you move, copy or restore parts of its bucket;
- an `ObjectStore` of your own that writes to a mounted disk.

The first three need a directory underneath that takes the writes. Keep the bucket one level
below the mount point, as "Turning it on" says, and there is none.

### A bucket whose manifest is missing

An app that starts while its disk is away finds an empty bucket. If its data directory has
archived there before, the archive doesn't take that for a new one: it begins no backup in it,
says `behind` at once and again every 10 minutes, looks for the manifest every second, and goes
on by itself when it is back. It still releases the log past `pin_segments`. A bucket you emptied
on purpose looks the same, so restart with a new prefix.

### The notices an archive raises

An archive failure is never a database failure. The kernel arm absorbs every error `step`
returns — a `?` there would kill a serving node over a transient PUT — and the archive
retries the same key with the same bytes, so absorbing loses nothing. A PUT that fails
inside the pin bound therefore produces **no notice at all**, on purpose: it is the expected
shape of an object store having a bad minute. One that lasts longer than that minute gets the
`behind` line above.

Those two lines, the refusal above, the `no longer keeps seq` line above and the three
conditions below print on stderr, prefixed `charpente archive:`, and so does `launch`'s line about
a bucket on the app's own filesystem. That is the entire operator surface — the kernel owns the
`Archive`, and there is no handle to poll — so this is what to watch. A caller that drives its
own `Kernel` reads the same lines from `Kernel::take_archive_notice`, except `launch`'s and `no
longer keeps seq`: a checkpoint prints that one, also when the archive has stopped, and it goes
to stderr only.

**A gap.** The archive fell more than `pin_segments` behind, released its pin so `Wal::gc`
could proceed, and abandoned the generation it was building. The notice names the bound, how
many sealed segments were un-archived, the prefix and the generation, and both fixes: raise
`pin_segments` if the WAL can afford to hold more, or accept the new generation and the gap
it leaves. It is raised **once, on the edge into the gap**, never once per step, so the churn
a long outage produces collapses to a single line. What a gap costs is continuity: whatever
the log reclaims while the pin is released is in no archived generation at all, and the next
successful contact opens a fresh generation with a full snapshot rather than resuming the old
one. Recoverable, and the archive recovers on its own.

**A foreign manifest, or one that will not decode.** Either way the archive no longer holds the
log for what it hasn't shipped (only the one record a restart compares, for a while, above),
and **stops permanently**, and says so again every 10 minutes like the refusal above —
`stopped()` is terminal, and because the archive is an arm of the same single process,
recovering it costs a *database* restart; there is no in-process re-open. A foreign manifest is
one naming a different `writer`, and the notice gives both identities and both generations. An
unreadable one wraps the decode failure — a CRC mismatch, a truncated object and a malformed
body call for different operator actions, and only the decoder can tell them apart — and
refuses rather than opening a fresh generation over objects it cannot prove are its own. Both
name the manifest key, the prefix and the fix, and both say what is in the bucket conditionally
on which check site raised them: at open this archive has uploaded nothing and the generation
the manifest names is the live, untouched one, while at a swap its own objects are already
there. Don't delete the manifest to get going again: a directory that has archived there before
waits for it to come back. Start with a new prefix. Neither retries — two writers on one prefix
is a configuration fact no amount of retrying reaches, and a silent forever-retry is how an
archive stops shipping without ever saying so.

**Reclamation refusing a retired generation's snapshot.** A superseded generation's
`snapshot/meta` claimed more batch objects than the archive will enumerate out of one
generation. Nothing is lost and nothing stops — the retired chain is still reclaimed, that
generation's snapshot objects stay in the bucket, and the archive advances — but the claim is
evidence about who is writing the prefix, so the notice names the bound, the claim, the key,
the prefix and the generation.

### A bucket from another release is refused

The manifest carries a `format` (`MANIFEST_FORMAT`, 7) that moves when a release changes what
an archive holds. `restore` and an archiving node that adopts a prefix both refuse a manifest
with another format, or with none (a 0.2 bucket), and the archive stops rather than write over
it (the node keeps serving). Format 6, which 0.7 and 0.8 write, is the exception: it lacks only
the two fields below, so `restore` reads it, and a node restored from it goes on with the same
prefix, in a new generation. Any other is refused:

<!-- pinned -->
```text
this archive was written by another charpente release (manifest format <found>, this release
reads <expected>); charpente does not migrate its own formats between releases (DECISIONS §15)
— archive to a fresh bucket prefix from a node running this release
```

New manifest fields go after `format`, so an older binary still reaches this refusal: 0.8
refuses a bucket this release has written to, by this text, in `restore` and in
`serve::archive`. Restore it with the release that wrote it, and give a node that goes back to
0.8 a fresh prefix. `<found>` is `none` when the field is absent. Nothing is converted: point
the archive at a fresh prefix and take a new snapshot.

Format 7 adds the number of objects in the snapshot, which says when a chain has grown long
enough to roll, and ends every object's name in a checksum, which the manifest and the snapshot's
metadata list. In format 6 two nodes on one prefix wrote to the same names and replaced each
other's objects, and `restore` could bring back part of one node and part of the other. Now each
has names of its own, and `restore` refuses an object that doesn't match its name.

In code that reads or writes an archive's objects itself (`charpente::archive`), format 7 is:

- `Manifest` has `checksum` and `snapshot_objects`, `SegmentRef` has `checksum`, and `TableBatches`
  has `checksums`;
- `segment_key`, `snapshot_meta_key` and `snapshot_batch_key` take the object's checksum, and `None`
  gives the name it has in format 6;
- `SnapshotMeta::decode` takes the manifest's format.

### Restoring from an archive

An archive is worth exactly what can be read back from it. `restore` is the reading-back:
it rebuilds a data directory from a bucket an archive wrote, to the newest recoverable
point in it.

Every app binary that calls `charpente::launch` has the verb already:

<!-- pinned -->
```text
usage: <app> restore --from BUCKET --prefix PREFIX [--to DIR] [--force]
       --from BUCKET    the archive's root directory (the bucket an archive wrote)
       --prefix PREFIX  the key prefix that archive owned — ArchiveConfig::prefix, verbatim
       --to DIR         the data directory to rebuild (default: this app's own data directory; its
                        parent must exist)
       --force          discard a destination timeline the archive cannot prove is its own
```

and the CLI runs it against any app crate from the outside, exactly as `charpente
describe` does:

```bash
charpente restore --dir ./myapp --from /mnt/archive --prefix node-a --to ./data
```

`--dir` defaults to the current directory. The CLI runs `cargo build` there, picks the
binary, and execs it with `restore …`. It has to go through the app's own binary rather
than doing the work itself: restoring a table applies its rows through that table's typed
ops, so the restore needs the app's `#[table]` types, and the CLI does not have them.

A successful restore prints what it rebuilt and exits 0:

```text
restored generation 7 into "./data"
  frontier      seq 41203
  segments      12
  pending jobs  4 — these WILL dispatch when this node starts (unless one is of a job type
  this binary mounts, enqueued under another shape, which refuses the start by name — GUIDE
  §6), so restore can re-fire mail and third-party calls that already ran (idempotency keys
  are what make that exactly-once-observable)
```

### A backup from before a deploy

The archive goes on with the same generation across your deploys, so a bucket can hold a
snapshot with a table at version 1 and, after it, the migration to version 2. **Restore with
the binary that last archived there, or a newer one.** Rows older than the binary go in
undecoded, and the migration rewrites them: the one in the bucket, or the one that runs when
the app starts.

A binary that can't read where the backup ends is refused before anything is written, and the
text says which one can:

```text
restore: table "Widget" is at persisted version 2 but this binary is compiled for version 1 —
the binary is older than the data; run a binary built for at least version 2. Fix: run restore
with the binary that last archived to this prefix. Nothing in the destination has been touched
```

A migration that the backup ends in the middle of is finished only by the version that began
it, so there even a newer binary is refused, in the same way.

**Deleting an old migration step** from your source has the same effect as an older binary: a
backup that ends before that step is refused, with the version it needs, and so is one whose
log holds a row from before it (§12). A bucket keeps the old rows until the archive starts a
new generation, so keep the step until then.

**A deploy that drops a table** leaves its rows in the bucket until the next generation, and a
binary without the table has nowhere to put them:

<!-- pinned -->
```text
the backup holds writes to table "<table>", which this binary does not register, so it has
nowhere to put them. Fix: register the table's row type again, as it was, and run restore with
that build. The build without it can start on the restored directory
```

So keep the previous build until the archive has started a new generation.

### Stop the node first

Restore discards the destination's store file and its whole `wal/` directory before it
writes anything. It refuses a directory that another process has (§1), and touches nothing
there. A node built with charpente 0.8 or older takes no lock, so **nothing detects one of
those**: make sure yourself that it is gone.

### Restoring in place needs `--force`, and `--force` destroys records

Read this before you need it.

**Restore replaces a data directory. It never merges into one.** Into an empty or absent
directory that is all there is to it. But the second time you restore into a directory a
node has *run on* — the ordinary shape of "restore, bring it up, something is still wrong,
restore again" — the destination now holds records **above** the archive's frontier, and
those records exist nowhere else. Restore refuses:

```text
error: restore: the destination is ahead of the archive: the two agree through seq 41203,
but the destination's frontier is 41255. Generation 7's frontier is 41203. Discarding it
loses the 52 record(s) above 41203, which exist nowhere else. Refusing rather than
overwriting it — restore never merges timelines, it replaces or refuses (spec §8). Re-run
with --force to discard the destination's timeline and replace it with generation 7.
Nothing in the destination has been touched
```

Exit code 1, and — as the last sentence says — the destination is exactly as it was.

`--force` is the way through, and it is the *normal* way through for an in-place
re-restore, not an exotic flag. It says what it is about to destroy before it acts:

```text
--force: about to discard the destination's timeline. the destination is ahead of the
archive: … Discarding it loses the 52 record(s) above 41203, which exist nowhere else.
This is irreversible and nothing here is archived; it happens before any restore write.
```

The same refusal covers two other cases: a **diverged** destination (the two disagree on
the checksum of a record they both hold — two timelines, not one) and an **unrelated**
one (there is no seq at which they can be compared at all). Neither is proven divergence
and neither is silently overwritten.

### The two things a restored node does that a fresh one does not

**It comes back with its job queue.** `charpente.jobs` is a table, so pending, due and
retrying rows ride the archive like any other state, and a restored node will dispatch
them. That means restore can re-fire emails and third-party calls that already ran before
the loss. This is correct — they are durable transactional state — and idempotency keys
(`enqueue_keyed`, §6) are exactly what make the re-fire exactly-once-*observable*. But it
is a consequence of running the command, which is why the command prints the count.

**A restored outbound job re-fires with its recorded key.** The idempotency key of an
`outbound` job rides in its row, so a Pending one that is restored is called again under
the key it had before the loss. A remote that dedupes sees a repeat, not a new request;
one that ignores keys applies it twice (§6).

**A restore that fails part-way leaves a partial rebuild, not the old directory.** Reading
the bucket, verifying every segment's frames, and judging the destination all happen
before anything is written, and failures in that phase promise an untouched destination —
including the directory itself: if `--to` did not exist, the CLI removes it again rather
than leaving you a directory you never had. Precisely: **the `--to` directory itself, and
only while it is still empty.** A nested `--to a/b/c` leaves `a` and `a/b` behind, because
deleting ancestor directories you may have meant to keep is worse than leaving two empty
ones; and a directory holding a partial restore is never removed, since the failure text
below tells you to re-run against exactly that directory.
Past that point the old timeline is already discarded, and a failure says so:

```text
… The destination has been discarded and now holds a PARTIAL restore: its own timeline was
replaced before this failed, so what is there is neither the database it was nor the one
the archive holds. Do not start a node on it — it will open and serve stale or empty
state. Re-run restore against the same directory once the cause above is fixed; restore
discards and rebuilds from scratch, so a re-run converges rather than resuming
```

Take that sentence literally: a half-restored directory *opens*. Nothing stops a node
starting on one and serving stale reads. The remedy is the re-run, which converges because
restore discards and rebuilds rather than resuming.

### Required: a lifecycle rule on the archive's bucket

**This is a requirement on whoever runs the archive, not a tuning note.** Configure the
archive's bucket with a rule that **aborts incomplete multipart uploads after N days**:

```text
S3:                 lifecycle rule -> AbortIncompleteMultipartUpload, DaysAfterInitiation: N
GCS:                lifecycle rule -> AbortIncompleteMultipartUpload, age N
Azure Blob:         nothing to configure — uncommitted blocks are garbage-collected
                    automatically, seven days after the last write to them
```

Pick N larger than the longest upload the archive will ever make — a full snapshot of your
largest table — and small enough that a few of them are not a bill. Seven days is the
common default and is fine for most deployments. Azure has no N to pick: its seven days
are fixed, which is only a problem if one upload could run longer than that.

**What happens without it.** An upload that dies part-way (the process is killed, the
network drops, the node fails over) can leave the bucket holding parts nothing will ever
finish. Those parts are unbounded and **nothing in charpente can reach them** — not the
archive, which never lists the bucket; not `restore`, which reads only what a manifest
names; and not reclamation, which deletes only what a manifest *did* name. The bucket grows
for as long as the deployment lives.

**One thing the rule does not cover, said plainly.** An archive that abandons a generation
before writing its manifest — a gap past the pin bound, or a permanent ownership refusal —
leaves behind whole, completed objects for a generation nothing will ever name. Those are
not incomplete uploads, so the lifecycle rule above does not reach them, and neither does
anything else: they are orphaned for the same reason, in that no manifest recorded them.
They are bounded by how often those events happen rather than by a mechanism, and both
print an operator notice when they do. If you see those notices repeatedly, the bucket is
accumulating and the cause is worth fixing at the source.

**And a third class, which prints nothing.** When a generation rolls, the archive deletes the
superseded generation's objects one per step, starting with the next manifest it writes. If the
process stops before that, or the drain is interrupted — a gap, a restart, the process dying, or
the retired generation's snapshot metadata failing to read — whatever it had not reached yet
stays in the bucket for good. The next roll reclaims the generation it just
superseded and never returns to an older one. Unlike the two above, **this leaves no operator
notice**: every cause of it is an ordinary event that reports itself already, and the leftover
objects are a silent side effect rather than a failure. In a healthy deployment it is the most
common source of orphans. Nothing in charpente can reach them, for the same reason as the rest:
no manifest names them.

**A fourth is what an unclean stop leaves.** A process that dies after an upload and before the
manifest that names it leaves that object behind: one span, or the part of a snapshot that was
done. The next start used to write over it. Now that names end in a checksum, it writes to the
same name only if it uploads the same records. A machine that comes back after it was replaced
leaves the same, once, and then stops.

**How to tell what is left over.** Objects are named `<prefix>/<generation>/…`. First make sure
that one machine uses the prefix, and that any machine it replaced is off. Then restore to a
scratch directory. If that works, `<app> restore` prints the generation that the manifest names,
and what is under a **lower** number is left over, so you can delete it. If the restore fails, or
two machines may have used the prefix at the same time, delete nothing: a lower number may be the
backup you need. Leave the current number and anything above it alone as well, because an upload
may be running there. What is left over in it can go once the archive has moved on to the next
generation.

**Why no code closes this.** An object left by a failed upload is orphaned *precisely in
that no manifest ever recorded it*. Nothing but a LIST of the prefix could find one, and a
periodic list-and-sweep is deliberately not built: a sweep whose arithmetic is wrong deletes
objects a restore needs, which is a strictly worse failure than a bucket that grows. The
lifecycle rule is the mechanism designed for exactly this, so it is where this belongs.

**What the archive does reclaim, so you do not double up.** When a generation rolls, the
archive deletes the superseded generation's objects **by name**, out of its own manifest and
its own snapshot metadata. That happens when the new manifest is durable and the archive has
found it still in place before writing the one after. So an app that goes quiet right after a
roll keeps both generations in the bucket until its next commit, and for good if it stops before
that. What is left over then is a whole backup: a snapshot of every table and the log after it.
A generation also stays if an older manifest of the archive's own arrives late, as above. If that
one is from before a roll, and the next manifest is another roll, the generation between the two
is never deleted.
Do **not** add an age-based expiry over the generation objects themselves to "help": age has
nothing to do with supersession, and a rule aggressive enough to reclaim a superseded
generation will eventually delete a live one that a restore needs.

## 16. Tenant scoping

Multi-tenancy here is a property of the *types*, not a rule everyone has to
remember. A scoped table's key is the `(scope, id)` composite and every one of
its secondary-index entries carries the same prefix, so a tenant is a key
prefix rather than a `where` clause; and the only way a handler or a job can
reach one of those rows is a handle that the app's own membership check — or a
declaration: the route's own `public(Org)`, or the `cross_tenant` fan-out that
enqueued the job — had to hand back. A job's handle is its enqueuer's because no
app code can write the job row that carries its tenant, and an enqueue inside a tenant of
another scope type is refused (§6). A scoped read attempted on a bare `Tx` is a compile error, not a 500
and not a leak. (What that guarantee does *not* cover — an operator holding the
`Db` — is "Where the guarantee stops" below, and it is a boundary, not an oversight.
The platform's own job queue and event log, which hold every tenant's rows, are inside
it: no app code reads them through a transaction.)

The shape of an app that uses it:

- one **scope type** (`Org`, `Workspace`, `Tenant` — your name), with one
  `impl Tenant` carrying the membership check;
- `#[table(scoped_by = Org)]` on every table that belongs to a tenant,
  `#[table(global)]` on the scope type and every table that belongs to
  none — a bare `#[table]` does not compile;
- exactly one line per handler, `let tx = tx.scope::<Org>(org, ctx)?;`, after
  which everything reads and writes inside that tenant.
- each route that opens a scope says who may: `auth` or `public`, where the
  membership check decides for each principal, or `public(Org)`, where every
  caller may by declaration (§5, "A route's stance").
- `#[job(scoped_by = Org, …)]` on every job that acts inside one tenant, and
  `#[job(global, …)]` on every job that belongs to none, each beside its Dead
  stance, `on_dead` or `retain_dead` (§6). A scoped job's `run`
  receives the `ScopedTx` of the tenant it was enqueued from.
- `#[event(scoped_by = Org)]` on every event that belongs to one tenant, and `#[event(global)]` on every event that belongs to none. A scoped event is emitted on its tenant's `ScopedTx`, and only that tenant's feed, built on the same handle, receives it (§11).

### Declaring a scope and a scoped table

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, Ctx};
use charpente::wire::WireU64;
use charpente::{Id, Scoped, Tenant, Tx, route, table};

/// The scope type. It owes two things: its `NAME` and `authorize`. It is a `#[table]`
/// here only so `Id<Org>` can appear as a route path parameter (`Id<T>`'s wire
/// impl is bounded on `T: Row`); a scope that never crosses the wire can be a
/// bare marker struct instead.
#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    /// Its identity: persisted inside every scoped job's fingerprint and
    /// printed wherever a scope is named. Renaming it is a change of
    /// identity, like renaming a table.
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;

    /// Runs once per credentialed `tx.scope::<Org>(…)` on an `auth` or plain
    /// `public` route — never on one declared `public(Org)` — and it is the
    /// app's own policy: the platform never derives a tenant from a subject,
    /// a header or a row field. It is only ever asked about a real
    /// principal: a caller with no credential gets §5's 401, and a
    /// `public(Org)` route admits without asking.
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("org:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not a member of org {}",
                scope.raw()
            )))
        }
    }
}

#[table(scoped_by = Org)]
struct Memo {
    id: Id<Memo>,
    #[index]
    author: String,
    text: String,
}

#[route(GET "/memos/:org", auth)]
fn count_memos(tx: &mut Tx, org: Id<Org>, ctx: &Ctx) -> Result<WireU64, ApiError> {
    // The one auditable line. `Org::authorize` runs inside it; its `Err` is
    // this handler's `Err`, mapped like any other `ApiError`.
    let tx = tx.scope::<Org>(org, ctx)?;
    Ok(WireU64(tx.scan::<Memo>()?.len() as u64))
}

#[route(GET "/memos/:org/by/:author", auth)]
fn memos_by_author(
    tx: &mut Tx,
    org: Id<Org>,
    author: String,
    ctx: &Ctx,
) -> Result<WireU64, ApiError> {
    let tx = tx.scope::<Org>(org, ctx)?;
    // A scoped table's generated `by_<field>` takes the `ScopedTx`, not a
    // `View` — there is no tenant-free way to ask.
    Ok(WireU64(Memo::by_author(&tx, &author)?.len() as u64))
}
```

Four things that fall out of that, worth stating plainly:

- **`scoped_by` without an `impl Tenant` does not compile**, at the struct.
- **A tenant type names itself.** `const NAME` is its identity, as `TABLE` is a table's. Everything that names a scope prints it: the stage refusal (§6), the 401 (§5), `describe` (§13). The 401 and `JobScope::open`'s assert (§6) print the type's `std::any::type_name` beside it, so a reader can find the type; that text is never compared. A scoped job's and a scoped event's fingerprint mixes it (§6, §11), so moving a job or an event to a tenant type of another `NAME` is a shape change, and renaming a `NAME` is one for every scoped job and event of that type. The convention is the type's own identifier. Two types in one app whose identifiers are alike (`billing::Org` and `crm::Org`) need two NAMEs, and the app refuses to mount them under one (below). A generic tenant impl gives every instantiation one NAME.
- **The scope type is never inspected.** `authorize` is the only hook, and
  what the platform records of a scope is its raw id, beside a scoped job or
  event (below). Nothing parses a key back into a tenant.
- **Ids stay globally unique and app-minted.** The key prefix is what separates
  tenants, not id re-use, so two tenants may hold the same `Id<Memo>` and the
  same `#[index]` value without colliding.

**One `NAME`, one tenant type.** The app refuses to mount two tenant types under one
`NAME`, or a tenant type whose `NAME` is empty, before it serves. It collects every tenant
type it names: its `#[table(scoped_by = …)]` tables at `App::open` (a hand-written scoped
`Row` is collected only if it states `SCOPE_NAME`; by default it carries no `NAME`), its
`public(S)` routes at `mount`, its scoped jobs at `mount_jobs`, and its scoped events at `mount_events`. `<name>` is the shared `NAME`; `<type>` and `<other type>` are
the two types as `std::any::type_name` renders them, the one named first first:

<!-- pinned -->
```text
two tenant types are named "<name>": <type> and <other type> — a tenant's NAME is its identity (it is inside every scoped job's and event's fingerprint), so give each type its own `const NAME` in its `impl Tenant`
tenant type <type> has an empty NAME — give its `impl Tenant` a `const NAME` that names it
two registrations of the tenant type <type> (NAME "<name>") are different types — a hand-built `JobDef` or `EventDef` whose `scope_type` and `scope_type_name` name different types (build it from its `#[job]`'s or `#[event]`'s `def()`, or set both fields from the type its `scoped_by` names), or two versions of one crate in the build (unify them)
```

The usual cause is two types spelled alike in two modules, such as `billing::Org` and
`crm::Org`: both follow the convention, so both claim `"Org"`. The other is a generic tenant
impl mounted at two instantiations, such as `Wrap<Alpha>` and `Wrap<Gamma>`, whose one impl
gives both one `NAME`. The same type named through a table, a route, a job and an event is
one tenant type, and mounts. The third line is the same type under one `NAME` with two `TypeId`s: not two
tenant types, but a hand-built `JobDef` or `EventDef` whose `scope_type` disagrees with its
`scope_type_name`, or two versions of one crate. A hand-built `EventDef` whose `scoped_by`
and `scope_type` disagree, a tenant in one and none in the other, is refused before it
reaches the census:

<!-- pinned -->
```text
contract: event "<name>" was mounted with `scoped_by: <scoped_by>` and `scope_type` <type> — an `EventDef` names its tenant in both, or, for a global event, in neither (`Unscoped`), so this hand-built def would <consequence>; fix: build it from its `#[event]`'s `def()`, or set `scoped_by`, `scope_type` and `scope_type_name` from the one type its `type Scope` names
```

### Who reaches a tenant: membership or declaration

A tenant is entered one of two ways, and never on an anonymous caller's word:

- **By membership.** On an `auth` or `public` route, `tx.scope` runs your `authorize`
  about the caller's principal. A caller with no credential gets the 401 from §5, not a
  call to `authorize` with nobody in it. Nor can a request borrow another's word:
  `Principal` is not `Clone` (§5), so no principal outlives its request, and the only one a
  handler can pass to `tx.open_scope` is its own caller's.
- **By declaration.** `public(Org)` on the route says every caller may act inside the org
  the handler opens. `tx.scope::<Org>` then admits without asking. The operator path in
  "Where the guarantee stops" below is the other declared way in.

```rust
use charpente::auth::Principal;
use charpente::http::{ApiError, Ctx};
use charpente::wire::WireU64;
use charpente::{Id, Scoped, Tenant, Tx, route, table};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("operator:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not an operator of org {}",
                scope.raw()
            )))
        }
    }
}

#[table(scoped_by = Org)]
struct Incident {
    id: Id<Incident>,
    title: String,
}

/// Operators only: `Org::authorize` runs once, about the caller.
#[route(POST "/orgs/:org/incidents/:id", auth)]
fn open_incident(
    tx: &mut Tx,
    org: Id<Org>,
    id: Id<Incident>,
    title: String,
    ctx: &Ctx,
) -> Result<WireU64, ApiError> {
    let mut tx = tx.scope::<Org>(org, ctx)?;
    tx.put(&Incident { id, title });
    Ok(WireU64(id.raw()))
}

/// The public status page: every caller, with a credential or without,
/// reads inside the org it names, and no `authorize` runs.
#[route(GET "/orgs/:org/status", public(Org))]
fn status_page(tx: &mut Tx, org: Id<Org>, ctx: &Ctx) -> Result<WireU64, ApiError> {
    let tx = tx.scope::<Org>(org, ctx)?;
    Ok(WireU64(tx.scan::<Incident>()?.len() as u64))
}
```

Flip `open_incident` to plain `public` and it still refuses every anonymous write: the
scope line is rule 3, whatever `authorize` would have said about nobody.

### What a `ScopedTx` gives you

```rust,ignore
impl<S> ScopedTx<'_, '_, S> {
    pub fn scope(&self) -> Id<S>;
    pub fn get<R: Row<Scope = S>>(&self, id: Id<R>) -> io::Result<Option<R>>;
    pub fn scan<R: Row<Scope = S>>(&self) -> io::Result<Vec<R>>;
    pub fn scan_by<R: Row<Scope = S>>(&self, index_name: &str, key: &impl Codec) -> io::Result<Vec<R>>;
    pub fn scan_from<R: Row<Scope = S>>(&self, from_id: u64, limit: usize) -> io::Result<Vec<R>>;
    pub fn put<R: Row<Scope = S>>(&mut self, row: &R);
    pub fn delete<R: Row<Scope = S>>(&mut self, id: Id<R>);
    pub fn emit<Ev: Event<Scope = S>>(&mut self, event: Ev);                          // records this tenant — §11
    pub fn emit_keyed<Ev: Event<Scope = S>>(&mut self, key: impl Into<String>, event: Ev);
    pub fn enqueue<J: Job<Scope = S>>(&mut self, job: J);                             // runs in this tenant — §6
    pub fn enqueue_at<J: Job<Scope = S>>(&mut self, at: WallTime, job: J);
    pub fn enqueue_after<J: Job<Scope = S>>(&mut self, delay: Duration, job: J);
    pub fn enqueue_keyed<J: Job<Scope = S>>(&mut self, key: impl Into<String>, job: J);
}
// `tx.now()` is `Tx::now`, reached through the deref (below).
```

`use charpente::Subscribe;` adds `tx.subscription::<Ev>()`, the tenant feed (§11).

Every one of those reads and writes is bounded to the tenant the handle names.
The type parameter travels with it: a `ScopedTx<'_, '_, OrgA>` is not a
`ScopedTx<'_, '_, OrgB>`, so a helper written for one scope type cannot be
handed another's transaction.

**Global tables stay reachable.** `ScopedTx` derefs to `Tx`, so a handler that
opened a scope still reads a global table — through an explicit deref, because
Rust does not fall through the deref when an inherent method of the same name
exists but its bound fails:

```rust,ignore
let tx = tx.scope::<Org>(org, ctx)?;
tx.scan::<Memo>()?;          // scoped:   Memo is scoped_by = Org
(*tx).scan::<Region>()?;     // global: Region has no tenant
(*tx).emit(SystemNotice {}); // an #[event(global)]: it belongs to no tenant
```

**One scope per transaction.** Opening a *second, different* tenant on the same
transaction is a contract violation and panics by name — including through the
deref — rather than quietly performing a cross-tenant write:

```text
contract: a transaction opens ONE tenant scope (spec §8) — this one already opened `Org` 1 (myapp::Org) and is now asked for `Org` 2 (myapp::Org); run the second tenant's work in its own transaction
```

(Each tenant prints as its type's `NAME` and its id, then its type as `std::any::type_name` renders it, module path
included.)

Re-opening the *same* scope is a no-op. Cross-tenant *writes* in one
transaction are deliberately not offered; a rollup that must touch two tenants
runs two transactions.

### The compile errors, so you recognize them

Each is rendered below with rustc's own `help:` chains trimmed away, leaving
the message line and the `note:` that carries the fix. Each is pinned
byte-for-byte by the compile-fail matrix in
`crates/charpente-macros/tests/compile_fail/`.

A scoped read on a bare `Tx` — the error the whole feature exists to produce:

```text
error[E0277]: `Invoice` is a tenant-scoped table (`#[table(scoped_by = Org)]`) and a bare `Tx` names no tenant
  --> src/routes.rs:31:18
   |
31 |     Ok(tx.scan::<Invoice>()?)
   |           ----   ^^^^^^^ `Invoice` is scoped by `Org`
   |
   = note: open the tenant scope first — in a handler, `Org`'s own `Tenant::authorize` runs there for a credentialed caller:
               let tx = tx.scope::<Org>(scope, ctx)?;
               tx.scan::<Invoice>()?
           in a job, write `scoped_by = Org` in place of `global` in its `#[job(…)]`, keeping its other arguments, and read through the `ScopedTx` its `run` receives
```

`scoped_by` naming a type with no membership check:

```text
error[E0277]: `Org` is used as a tenant scope but has no `Tenant` impl
 --> src/tables.rs:9:21
  |
9 | #[table(scoped_by = Org)]
  |                     ^^^ no `impl Tenant for Org`
  |
  = note: a tenant scope needs a name and the app's own membership check; add:
          impl Tenant for Org {
              const NAME: &'static str = "Org";
              type Who = Principal;
              type Error = ApiError;
              fn authorize(tx: &Tx, who: &Principal, scope: Id<Self>) -> Result<(), ApiError> { … }
          }
```

A scoped job enqueued on a bare `Tx`:

```text
error[E0277]: `NotifySubscribers` is a tenant-scoped job (`#[job(scoped_by = Org)]`) and a bare `Tx` names no tenant to run it in
  --> src/incidents.rs:49:16
   |
49 |     tx.enqueue(NotifySubscribers { incident: id.raw() });
   |        ------- ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ `NotifySubscribers` is scoped by `Org`
   |
   = note: enqueue it from inside the tenant it acts in, and it runs in that tenant:
               let mut tx = tx.scope::<Org>(scope, ctx)?;
               tx.enqueue(job);
           or fan it out from a `cross_tenant` route or job, naming the tenant:
               tx.enqueue_in::<Org>(scope, job, cap);
           cron (`App::schedule`) enqueues on a bare `Tx`, so it schedules `global` jobs only
```

A scoped event emitted on a bare `Tx`:

```text
error[E0277]: `IncidentOpened` is a tenant-scoped event (`#[event(scoped_by = Org)]`), and a bare `Tx` or a global `Subscription` names no tenant
  --> src/incidents.rs:35:13
   |
35 |     tx.emit(event);
   |        ---- ^^^^^ `IncidentOpened` is scoped by `Org`
   |
   = note: emit it and subscribe to it inside the tenant it belongs to:
               let mut tx = tx.scope::<Org>(scope, ctx)?;
               tx.emit(event); // recorded in this tenant
           and, in an SSE handler, that tenant's feed (`use charpente::Subscribe;`):
               Ok(tx.subscription::<IncidentOpened>().cursor(cursor).into())
           a job that emits it takes `scoped_by = Org` in place of `global` among its `#[job(…)]` arguments, keeping the others, and emits through the `ScopedTx` its `run` receives
```

A read of one of the platform's tables, on a bare `Tx` or through a `ScopedTx`'s deref
("Where the guarantee stops", below):

```text
error[E0277]: `JobRow` is one of the platform's tables, and a transaction does not read it
  --> src/admin.rs:12:26
   |
12 |     let jobs = tx.scan::<JobRow>()?;
   |                   ----   ^^^^^^ `JobRow` is read through `Db::snapshot`, never through a transaction
   |
   = note: the platform's tables — the job queue (`JobRow`), the event log (`EventRow`), the migration record (`SchemaVersion`) and the intents record (`IntentRow`) — are the platform's own state, and the first two hold every tenant's rows, so neither a handler nor a job reads them; code that holds the `Db` reads them through a snapshot:
               db.snapshot()?.scan::<JobRow>()?
   = note: the intents record holds every principal's stored replies, and the request path answers a re-sent write from it before any handler runs
   = note: a route that shows a job's progress or an event's history reads a table of the app's own, written in the same transaction as the enqueue or the emit, or subscribes to the events
```

There is no one-line way out of any of them. The marker the message hangs on
(`NoTenant`) and the trait `View` actually bounds on (`UnscopedRow`) are both
sealed by a supertrait no other crate can name, so `impl UnscopedRow for
Invoice {}` — orphan-legal, and the obvious workaround — is itself a compile
error telling you to open the scope. The job pair, `NoJobTenant` and
`UnscopedJob`, and the event pair, `NoEventTenant` and `UnscopedEvent`, are sealed the
same way. The six scope-taking primitives underneath
(`get_in`, `scan_in`, `scan_by_in`, `scan_from_in`, `put_in`, `delete_in`) are
private to the core, so there is no back door on a bare `Tx` either. Nor is there
one through the job queue: a scoped job runs in the tenant its row carries, and
`tx.put` or `tx.delete` of a `JobRow` does not compile (§6, "Job rows are the
platform's"). So a bare `Tx` cannot move a job into another tenant, forge one
there, or cancel one there. Nor is there one through the event log: `tx.put` or
`tx.delete` of an `EventRow` does not compile either (§6), so its only rows are emits,
each recorded with the tenant it was emitted in, or with none. A tenant feed delivers only rows
recorded in its own tenant (`Subscription::admits`), and a same-named event emitted in
another tenant type at the same raw id carries that type's `NAME` in its fingerprint, so
the feed meets it as a foreign shape and never decodes it. Each emit and feed site checks
that fingerprint at build time against the tenant its bound names, so a hand-written
`impl Event` cannot borrow another type's. So no handler publishes, into a tenant's feed,
an event no emit made in that tenant (§11, "An event's tenancy: `global` or `scoped_by`",
which states the check's two limits: a payload fold computed on purpose to collide, and a
tenant type left out of the census by an event never mounted). Nor does any app code read the job queue, the event log or the migration record
through a transaction, so no handler pages through another tenant's jobs or events:
`ScopeReadableBy`, the marker that read's message hangs on, is sealed like `NoTenant`,
and `ReadableBy`, the trait `View` bounds on, has one blanket impl that an app's own impl
conflicts with.

### Realtime: one mechanism, not two

`tx.emit` on a `ScopedTx` records the scope's tenant in the event's row, apart from any
key, and a tenant feed — `tx.subscription::<Ev>()` on the handle — delivers only rows
recorded in its own tenant. A tenant's feed therefore never receives another tenant's
event or a global one, and a global subscription never receives a tenant's, for the
same reason its queries cannot cross: the app did not have to remember a second rule,
and it never spells a tenant as a string. §11 ("Emitting inside a tenant, and the tenant
feed") carries the code for both sides.

Two tenant types whose raw ids coincide no longer share events: an event names its
tenant type (`#[event(scoped_by = Org)]`), its fingerprint carries that type's
`Tenant::NAME`, and every emit and feed site checks that it does, at build time, against
the tenant its bound names (§11). Two limits are stated there: a hand-written
`PAYLOAD_FINGERPRINT` computed to collide on purpose, a bypass built on purpose in app code,
which no type check refuses, and two tenant types under one `NAME` when one is reached only
through an event the app never mounts. Mounting every event with `events![…]` closes the
second.

The declaration is what makes it one mechanism. An event declared `scoped_by = Org`
compiles only where an `Org` tenant is named: its `emit` on a `ScopedTx<Org>`, and its
feed from the same handle. So a tenant's event cannot be emitted into no tenant, a global
feed cannot name one, and a hand-written event cannot claim another tenant type's shape,
except by that computed collision. §11 shows each refusal.

### A scoped job's Dead hook tells the tenant

A `scoped_by = Org` job's `on_dead` (§6, "What a job's Dead means") receives the
job's tenant's `ScopedTx`, so the hook's writes stay inside the tenant the job was
enqueued in, and commit with the Dead mark as one record. A hook that writes a
scoped row the tenant's own routes read tells that tenant's user, and no other
tenant sees it:

```rust
use charpente::auth::Principal;
use charpente::http::ApiError;
use charpente::kernel::JobError;
use charpente::{Dead, Id, ScopedTx, Tenant, Tx, job, table};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, who: &Principal, scope: Id<Org>) -> Result<(), ApiError> {
        if who.subject() == format!("org:{}", scope.raw()) {
            Ok(())
        } else {
            Err(ApiError::BadRequest(format!(
                "not a member of org {}",
                scope.raw()
            )))
        }
    }
}

#[table(scoped_by = Org)]
struct Notice {
    id: Id<Notice>,
    text: String,
}

#[job(scoped_by = Org, on_dead, retry(max = 3, backoff = "10s"))]
struct Import {
    batch: u64,
}

impl Import {
    fn run(self, _tx: &mut ScopedTx<'_, '_, Org>) -> Result<(), JobError> {
        Err(JobError::app("the import source refused the batch"))
    }

    fn on_dead(
        self,
        tx: &mut ScopedTx<'_, '_, Org>,
        dead: Dead<Self>,
    ) -> Result<(), JobError> {
        tx.put(&Notice {
            id: Id::from_raw(self.batch),
            text: format!(
                "import {} gave up after {} attempts: {}",
                self.batch,
                dead.attempts(),
                dead.last_error()
            ),
        });
        Ok(())
    }
}
```

The tenant's route reads `Notice` through its own `ScopedTx` as any scoped row.
A hook that re-issues (§6, "Re-issuing a dead job") stays in the tenant too: the
re-issued job carries it.

### Reading across every tenant: the `cross_tenant` capability

Naming a tenant is always allowed — a point read already supplies the scope.
*Enumerating without naming one* is a declared capability. A billing rollup or
an admin console says so out loud on the route or job, and the platform hands
it the token:

```rust
use charpente::auth::Principal;
use charpente::http::ApiError;
use charpente::kernel::JobError;
use charpente::wire::WireU64;
use charpente::{CrossTenant, Id, Tenant, Tx, job, route, table};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, _who: &Principal, _scope: Id<Org>) -> Result<(), ApiError> {
        Ok(())
    }
}

#[table(scoped_by = Org)]
struct Ledger {
    id: Id<Ledger>,
    cents: u64,
}

#[route(GET "/admin/revenue", auth, cross_tenant)]
fn admin_revenue(tx: &mut Tx, cap: &CrossTenant) -> Result<WireU64, ApiError> {
    // Rows come back PAIRED WITH THEIR SCOPE.
    let rows: Vec<(Id<Org>, Ledger)> = tx.across_tenants::<Org>(cap).scan::<Ledger>()?;
    Ok(WireU64(rows.iter().map(|(_, l)| l.cents).sum()))
}

/// The job half of the same declaration: `run` takes the token after `tx`.
/// The flag composes with `retry(...)` — they share one attribute.
// retain_dead: run has no App error, so only a bug reaches Dead, and the row reports it
#[job(global, retain_dead, cross_tenant, retry(max = 2, backoff = "5s"))]
struct Rollup {
    day: u64,
}

impl Rollup {
    fn run(self, tx: &mut Tx, cap: &CrossTenant) -> Result<(), JobError> {
        for (org, row) in tx.across_tenants::<Org>(cap).scan::<Ledger>()? {
            let _ = (self.day, org, row.cents);
        }
        Ok(())
    }
}
```

Five properties make this a capability rather than an escape hatch:

- **You cannot take the argument without the declaration.** A handler that
  writes `cap: &CrossTenant` on a route that did not say `cross_tenant` is a
  macro error naming the contract, the site and the fix — it names the route by
  its method and path and tells you to add `cross_tenant` to that attribute,
  keeping its other flags. §9's `#[route]` list quotes it verbatim.

- **You cannot forge the token.** `CrossTenant`'s field is private and its only
  constructor hangs off `Db::begin_group`, which a handler never holds —
  `CrossTenant(())` is `error[E0423]: cannot initialize a tuple struct which
  contains private fields`.
- **You cannot keep the token.** It is tied to the group the request or job
  runs in (`CrossTenant<'g>`) and is not `Clone`. A handler is handed
  `&CrossTenant`; `cap.clone()` only copies that reference (rustc says so:
  "`CrossTenant<'_>` does not implement `Clone`, so `&CrossTenant<'_>` was
  cloned instead"), so there is no token of its own to park. Operator code
  that mints one from `Db::begin_group` cannot park it either: a `static`
  or a `thread_local!` needs `'static`, and the token lives only as long as
  the group's borrow of the `Db` —
  `error[E0521]: borrowed data escapes outside of function` — unless it leaks its
  `Db` (`Box::leak`), which is the operator's standing used on purpose.
- **The result carries the tenant.** `AllTenants::scan` yields
  `Vec<(Id<Org>, Ledger)>`, never `Vec<Ledger>`, so a cross-tenant answer cannot
  be handed to code expecting one tenant's data without a visible `.map`. The
  handle itself is read-only: there is no `put` or `delete` on it. The one thing
  a declared route or job does beyond reading is fan out:
  `tx.enqueue_in::<Org>(org, job, cap)` enqueues a `scoped_by = Org` job into the
  org it names, where it runs as if enqueued from inside (§7). So the capability
  is reads, plus fan-out enqueue, and `describe`'s `cross_tenant=true` inventory
  covers both.
- **It is enumerable.** Because the declaration lives on the route, `charpente
  describe` (§13) lists every endpoint and job that can read across tenants or
  fan out into them —
  an inventory, not a grep someone has to remember to run:

  ```text
  $ charpente describe --format human
  ...
  routes:
    GET /admin/revenue name=admin_revenue auth=true public_scope=none cross_tenant=true stream=false
      intent=none params=[] headers=[] request=... raw_body=false response=... error=... emits=[]
    GET /memos/:org name=count_memos auth=true public_scope=none cross_tenant=false stream=false
      intent=none params=[...] headers=[] request=... raw_body=false response=... error=... emits=[]
  ...
  jobs:
    Rollup max=2 backoff_nanos=5000000000 scoped_by=none cross_tenant=true builtin=false outbound=none dead=retain_dead
  ```

  (Each route prints a second, indented line of type info, and the dump also
  carries `tables:`, `events:` and `cron:` sections — elided here.) The JSON
  form carries the same `"cross_tenant": true` on both `routes` and `jobs`,
  which is what makes "audit the cross-tenant reads" a machine check.
  The same dump carries the other two tenancy declarations beside it: a route's
  `public_scope` names the tenant a `public(Org)` route admits every caller to, and
  `none` otherwise, while a job's `scoped_by` names the tenant it acts in. So "who
  reaches a tenant without a membership check" and "what acts inside one" are
  inventories too, in JSON as the tenant type's `NAME` or `null`.

  The elided `tables:` section carries the matching signal for the table
  itself: `Ledger`'s entry reports `scoped=true` (`Org`'s own entry, and every
  `#[table(global)]`, reports `scoped=false`) — carried from the same
  `#[table(scoped_by = …)]` declaration, so an audit doesn't have to grep for
  it either.

### What happens underneath, and what it means operationally

The scope is part of the row key, so it travels the whole way down: WAL effect
records, replication frames, the archive, `charpente restore`, follower
snapshot seeding, and `migrate_schema`'s resume watermark all carry it. Three
consequences you may meet:

- **A table cannot gain a scope in place.** Adding `scoped_by` to a table that
  already holds unscoped rows is refused rather than silently misread:

  ```text
  table "Memo" is declared scoped_by but its rows are keyed unscoped: a table cannot gain a scope in place; create a new scoped table and copy rows through a job
  ```

- **A table cannot lose a scope in place, either.** Removing `scoped_by` from
  a table that already holds scope-keyed rows is refused the same way, not
  silently read back as a different tenant's `id`:

  ```text
  table "Doc" is declared without scoped_by but its rows are keyed with a tenant scope: a table cannot lose a scope in place; declare it scoped_by, or create a new unscoped table and copy rows through a job
  ```

- **A binary compiled against the wrong shape refuses the record by name.** A
  replica or a restored directory running an older binary that does not know a
  table is scoped stops instead of misreading the key:

  ```text
  record decode: table "Doc" is not tenant-scoped (Row::Scope = Unscoped) but this Put effect carries scope 1 (tag 0x05/0x06) — the record was written for a scoped shape of this table; restore from a replica or backup, or replay under the schema that wrote it. For a follower, or a primary once a follower is promoted in its place, that is a re-seed: stop the node, delete its data dir, and restart it configured as a follower of the current primary so it snapshot-seeds from it, never with a primary config: the durable role file that outranks config is deleted with the data dir, so a cleared node started as a primary comes up as a second writable primary
  ```

  Note that the replication handshake's schema digest covers a table's fields
  and version but **not** its scopedness, so a mixed-version follower is
  admitted at the handshake and stopped at the first scoped record. Upgrade
  followers before the primary starts writing a newly scoped table.

### Where the guarantee stops

**The guarantee is about the typed surface the framework hands your app.** A
route handler receives a `Tx`, and a scoped job the `ScopedTx` of the tenant it
was enqueued in; through a `Tx`, a scoped table is unreachable without
`tx.scope::<Org>(org, ctx)?`. That is the property a
reviewer checks by reading one line per handler, and the compiler enforces it.

It is **not** a sandbox around the process. Your own `main` builds the `App` it
hands to `launch`, so it holds `App::db()` — and a `Db` reaches every tenant:
`Db::snapshot()` exposes scoped and raw reads that take a scope on the caller's
word with no `authorize` on the path (replication seeding, the archive and
`restore` are built on them; operator code and a sim oracle read one tenant's
rows with `get_scoped(scope, id)`, `scan_scoped(scope)`, `scan_from_scoped(scope,
from_id, limit)` and `scan_by_scoped(scope, index, key)`, `scope` being the
tenant's raw id), and `Db::begin_group` can mint the `CrossTenant`
token, for the length of that group's borrow. Whoever holds the `Db` holds the store, with the same standing as
whoever holds the data directory: an operator, not a request.

**It covers the platform's own tables too.** The job queue (`JobRow`) holds every tenant's
job payloads and the tenant each job runs in, the event log (`EventRow`) holds every
tenant's events, the migration record (`SchemaVersion`) is the migration gate's own
state, and the intents record (`IntentRow`) holds every principal's stored replies. No app
code reads or writes one through a transaction, whether a handler's or a job's, on a bare
`Tx` or through a `ScopedTx`'s deref (§6). rustc prints this for a read of any of the
four, with your row type in place of `<row>`:

<!-- pinned -->
```text
`<row>` is one of the platform's tables, and a transaction does not read it
`<row>` is read through `Db::snapshot`, never through a transaction
the platform's tables — the job queue (`JobRow`), the event log (`EventRow`), the migration record (`SchemaVersion`) and the intents record (`IntentRow`) — are the platform's own state, and the first two hold every tenant's rows, so neither a handler nor a job reads them; code that holds the `Db` reads them through a snapshot:
    db.snapshot()?.scan::<<row>>()?
the intents record holds every principal's stored replies, and the request path answers a re-sent write from it before any handler runs
a route that shows a job's progress or an event's history reads a table of the app's own, written in the same transaction as the enqueue or the emit, or subscribes to the events
```

So an admin job list or an activity feed is a table of the app's own, written in the same
transaction as the enqueue or the emit and scoped like any other, or, for a live feed, a
`Subscription` (§11). Operator code reads the platform's tables through `db.snapshot()`, as
§8's oracles do, since whoever holds the `Db` holds every tenant already. The one
transaction that reads a job row is the dispatcher's own: `Tx::get_job` takes the
`TenantAdmission` only a `Group` mints, which no handler or job holds. The intents record's
one door is the same shape: `Tx::get_intent`, `put_intent`, `delete_intent`,
`intents_committed_before` and `earliest_intent_committed_at` take an `IntentAccess`, which
only a `Group` mints.

The read seal is on the table's name as well as its type, as the write seal is. A
hand-written `Row` whose `TABLE` is one of the four names, scoped or not, fails to build at
each read the binary can reach, on a bare `Tx`, a `ScopedTx` or an `across_tenants` scan,
reported by `cargo build` and not `cargo check`:

<!-- pinned -->
```text
this Row's TABLE is "charpente.jobs", the platform's job queue — a transaction does not read the platform's tables, because the queue holds every tenant's job payloads and the tenant each one runs in; give this table a name of its own, and read the queue through `db.snapshot()` from code that holds the `Db`
this Row's TABLE is "charpente.events", the platform's event log — a transaction does not read the platform's tables, because the log holds every tenant's events; give this table a name of its own, and read the log through `db.snapshot()` from code that holds the `Db`, or subscribe to its events
this Row's TABLE is "charpente.schema_versions", the platform's migration record — a transaction does not read the platform's tables, because the record is the migration gate's own state; give this table a name of its own, and read the record through `db.snapshot()` from code that holds the `Db`
this Row's TABLE is "charpente.intents", the platform's record of answered writes — intent rows are the platform's, and app code cannot read them: the record holds every principal's stored replies; give this table a name of its own, and read the record through `db.snapshot()` from code that holds the `Db`
```

**Sessions and API keys are the app's own.** `Session` and `ApiKey` (§5) are ordinary
`#[table(global)]` tables that `App::open` registers for you, and a handler reads and
writes them like any other global table. They carry no tenant data, and revoking a key is
`tx.delete::<ApiKey>(id)`, an ordinary write, by design. Being global, any id reaches any
subject's key, so a revoke checks the row's `subject` against the caller's first (§5's
`revoke_key`).

**Code outside a handler never takes a scope on its own word.** A job declares
`#[job(scoped_by = Org)]` and runs in the tenant its enqueuer opened or its fan-out
named (§6). Nothing else decides which, because no app code can write the job row that
carries that tenant, and an enqueue inside a tenant of another scope type is refused.
**Operator code that must act inside one tenant** — seeding, a test oracle, an admin
step in `main` — does not take a scope on its own word either. It begins a group, mints
a `TenantAdmission` from it, and opens the tenant with `admit_scope`:

```rust
use charpente::auth::Principal;
use charpente::http::ApiError;
use charpente::{Db, Id, Tenant, Tx, TxError, table};

#[table(global)]
struct Org {
    id: Id<Org>,
    name: String,
}

impl Tenant for Org {
    const NAME: &'static str = "Org";
    type Who = Principal;
    type Error = ApiError;
    fn authorize(_tx: &Tx, _who: &Principal, _scope: Id<Org>) -> Result<(), ApiError> {
        // Refuses everyone: the seed below never asks.
        Err(ApiError::Unauthorized)
    }
}

#[table(scoped_by = Org)]
struct Memo {
    id: Id<Memo>,
    text: String,
}

/// Seeds one tenant's first memo. `db.begin_group()` is the operator's
/// handle, and the admission it mints is what `admit_scope` asks for.
fn seed(db: &mut Db, org: Id<Org>) -> std::io::Result<()> {
    let mut group = db.begin_group()?;
    let admission = group.tenant_admission();
    let staged = group.stage(|tx| {
        tx.admit_scope::<Org>(org, &admission).put(&Memo {
            id: Id::from_raw(1),
            text: "welcome".to_string(),
        });
        Ok::<(), std::io::Error>(())
    });
    // `commit` on every path: a group dropped with staged writes panics.
    group.commit().map_err(|failure| failure.error)?;
    match staged {
        Ok(()) => Ok(()),
        Err(TxError::App(e)) | Err(TxError::Io(e)) => Err(e),
        Err(other) => Err(std::io::Error::other(format!("{other:?}"))),
    }
}
```

No `authorize` runs there. The operator has no principal to ask about, and already
holds the store. The admission carries the seal `CrossTenant` carries: its field is
private and `Group::tenant_admission` is its only constructor. So a handler, which holds
a `Tx` and a `Ctx` and never a `Group`, cannot mint one; `TenantAdmission(())` is
`error[E0423]`. Nor can anyone keep one: like `CrossTenant`, a `TenantAdmission`
borrows what its group borrows and is not `Clone`, so it goes out of reach with the group's
borrow of the `Db`, and a `static` or `thread_local!` refuses it — unless operator code
leaks its `Db`, which is the operator's standing used on purpose. The one-scope rule is the same contract whichever way a scope was
entered. Do not build an app-internal helper that takes a raw scope and reads through
`Db::snapshot`: that is the one shape that looks tenant-aware and is not.

### Deliberately not built

Stated so you do not go looking:

- **Nested or hierarchical scopes** (Org → Project → …). One level.
- **Cross-tenant writes in one transaction.** A transaction opens one scope.
- **Platform-derived tenancy.** There is no `Principal → Org` resolver hook;
  the tenant is named by your code at the `tx.scope` line and nowhere else.
- **Retrofitting existing tables.** Every table declares `scoped_by` or
  `global`, but no migration is forced: `global` is what a bare table
  always was, and a table cannot gain a scope in place — see the refusal
  above.
- **Tenant-local ids.** Ids stay globally unique and app-minted.
- **Permissions.** This answers *which tenant*, never *what may this principal
  do*; API-key scopes and permissions are their own future design.
