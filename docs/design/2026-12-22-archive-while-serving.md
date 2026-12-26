# Back up while serving: design

Status: proposed 2026-12-22, accepted 2026-12-26 (DECISIONS §17), with one question still
open ("Open: what a stop should do to the app"). It builds on the
archive that shipped in M2 (GUIDE §15, DESIGN §5) and changes when that archive ships, not
what a bucket looks like.

## The promise

**Start your app with `--archive-to`, and if its machine is lost, `restore` on another
machine brings back every write the archive had received.**

On a healthy store that is everything except about the last second, plus the time one
upload takes. The archive is never part of a write: a request is answered when the local
log is durable, exactly as before, so a slow or dead store never delays or refuses one.

## What a user types

```bash
./myapp --archive-to /mnt/backup/myapp --archive-prefix node-a          # serve, and back up
./myapp restore --from /mnt/backup/myapp --prefix node-a --to ./data    # on the new machine
```

An app that calls `serve` itself, or has its own `ObjectStore`, types this instead:

```rust
serve_archiving(addr, app, OutboundOptions::default(), Box::new(store), cfg)?.wait()
```

That function and the two flags are the whole new public surface. `serve`, `serve_with` and
`launch`'s signature don't change. `serve::archive` keeps its signature and gets the same
behaviour, because it is the same kernel arm with no HTTP edge.

## What stops this from working today

1. No `serve` entry point takes an archive and HTTP.
2. Only sealed WAL segments ship. A segment seals at 64 MiB, so a quiet app can go for days
   with nothing after its snapshot in the bucket.
3. With `snapshot_every: 100_000` (GUIDE's example) nothing at all is uploaded until the
   100,000th record.
4. `FsObjectStore` does its write and its fsyncs inside `poll`, on the kernel thread. Behind
   HTTP, every upload would stall every request.
5. A kernel that serves HTTP parks until the next request or job. After one failed upload on
   a quiet app nothing wakes it to retry. (`serve::archive` hides this: its source wakes
   every 5 ms.)
6. While an upload is pending the archive arm is always ready, so a store that takes time
   would spin the kernel at 100% CPU.
7. A failing store prints nothing until the log is `pin_segments` sealed segments behind. A
   quiet app never gets there, so its backup can be dead for months in silence.
8. After a restart, nothing checks that the bucket's history is this node's history. See
   "Two histories" below. This one can destroy a backup.

## How it works

**Ship the tail.** When no sealed segment is waiting, the archive ships the records from
the next one it needs through `Db::last_applied` as an ordinary `SegmentRef`. A chain is
already defined as contiguous seq spans, and `restore` already verifies each object against
the span the manifest claims for it, so a tail span is nothing new to a bucket. `last_applied`
only moves after the log's fsync, so nothing ships that the node could lose to a crash.

Three places assumed that spans start on segment boundaries, and change: the search for the
next sealed segment (now "the one that contains `next_needed`"), the count of segments
behind the pin bound, and the retention pin (held at `next_needed`; `Wal::gc` drops only
whole segments, so the segment around it stays).

After a snapshot at seq F, the first tail span starts at F+1. It doesn't repeat the part of
the open segment that the snapshot already covers, which could be 64 MiB on every roll.

**Pace.** At most one tail span is started per second. The first write after a quiet spell
ships at once. The archive still reads no clock: the kernel decides when a second has
passed, from the same `Clock` the simulator drives, and gives the archive permission
(`Archive::catch_up`). A sealed segment needs no permission, as before.

**What a span costs the kernel.** Log frames have no index: `Db::read_log` finds a record in
the middle of a segment by walking every frame before it, checksums included. Done once a
second, that would be up to 64 MiB of reads on the thread that answers requests, growing until
the segment seals. So the archive remembers where its last read stopped (`Wal::read_on`) and
each span reads only its own records. After a restart there is no such place, so the archive does
walk the open segment once, at most `read_budget_bytes` of it per kernel step (64 KiB at least).
`read_log` itself is unchanged, so replication reads exactly as it did.

**First snapshot.** The same permission opens a generation's snapshot without waiting for
`snapshot_every`, so a new app is in the bucket from its first commit.
`snapshot_every` then means only "roll after this many records".

**Bounded chains.** One span a second is 86,400 objects a day. `restore` reads each one twice,
and every manifest PUT rewrites the whole list. So a generation also rolls when its chain holds
more objects than its snapshot plus 1,024. A restore therefore reads at most twice the
snapshot's objects plus 1,024, which for a small database is mostly the 1,024 (docs/BENCH.md
has a snapshot of about 100 objects whose restore takes 2,354 GETs, each object of the log read
twice). Snapshots at most about double the number of uploads. This applies at `snapshot_every:
0` too, which is what `launch` uses: the roll then follows the size of the database, and nobody
has to pick a number.

**The upload thread.** `serve_archiving` and `serve::archive` run the store on a thread of
its own and hand the kernel a small `ObjectStore` that sends an operation and collects its
result. The trait doesn't change. A blocking `ObjectStore` is now a correct one, which also
makes an S3 implementation easier to write.

**Waking up.** The archive arm gets a time before which it isn't ready, and the kernel
parks no later than that:

| after a step that | the arm waits |
|---|---|
| found its operation still running | 5 ms, the tick replication and outbound use |
| failed, with the same operation to retry | 1 s |
| found nothing to do while writes are still unshipped | until the pace allows a tail span |
| failed to delete an old object | not at all, since deletes are never retried |

This replaces the old rule, where a retry waited for any other kernel iteration. That rule
retried a dead store at request speed, and copied up to 64 MiB on the kernel thread each
time.

## Two histories

Changed twice on 2026-12-23, and once on 2026-12-25 (below, "A log that can't be compared").
The first version compared the bucket's newest record with the log, and took a log that no
longer held it for one that had merely been off for long. A review found that this deletes the
backup one restart later: the archive stops on an empty directory, the app serves on, its log
outgrows the bucket's last seq, checkpoints drop it, and the next start finds nothing to
compare and opens a new generation over the old one. The second version added the receipt and
kept the comparison for directories without one. A second review found that most of its rules
were about that case, so they went, and with them the case: no receipt means stop.

**What goes wrong if this is wrong.** A new generation supersedes the old one, and once its
manifest lands the archive deletes the old one's objects. Take the ordinary disaster: the
machine dies, a new one boots, and a supervisor starts the app on an empty directory with the
same flags before anyone has run `restore`. The empty database snapshots in under a second, and
the only copy of the real one is deleted.

**The receipt.** The archive writes down, in the data directory, which manifests this directory
has put in the bucket (`archive/receipt.rs`): the one that was there at the last look and the one
about to replace it, before each manifest PUT. It goes on only from one of those. With each it
keeps the checksum of the newest record the manifest holds.

| | |
|---|---|
| lost acknowledgement, or a crash on either side of the PUT | the bucket holds one of the two |
| archive off for a while | the bucket still holds the last one, and the log still holds its newest record |
| archive off until the log has dropped that record | nothing shows whose log it is: stops at every start |
| empty or rolled-back directory | it names none, or an older one: stops at every start |
| two copies restored from one backup | both name the same manifest; the first to write changes it, and the other stops |
| a second node on the prefix | the same |
| stopped, repaired and restarted | the log keeps the record for up to 2 × (`pin_segments` + 1) segments: goes on until then |
| a receipt from a newer release | it can't be read here: stops, and is left as it is |
| interrupted restore | `restore` removes the old receipt first and writes the new one last |
| re-seeded from a replication peer | the receipt records the store's seed frontier, and one from another timeline counts as none |

**No receipt, and a manifest in the bucket,** always stops the archive. That covers an empty
directory, one last archived by 0.8, a damaged receipt, and a restore that didn't finish, whatever
has happened to the log since. The cost is that a node coming from 0.8 needs a new prefix, which
DECISIONS §15 allows, and the notice says so.

**A log that lost its end** can keep its receipt: a disk that lost records, or an older log
copied over a newer one. So the archive first looks at its own log. If it ended below the last
record the receipt names, or holds another record there, the archive stops, and the receipt
gives its names up, so that a later start can't talk itself out of it. This comes before the
first look at the bucket, which may not answer until the log has dropped that record.

**A log that can't be compared** any more, because it has dropped that record, stops the
archive too. Until 2026-12-25 it went on, on the receipt's word that the bucket's manifest was
this directory's. A review found the order in which that deletes a backup:

1. The log loses its end, and the receipt stays.
2. The app runs once without its archive, commits past the last record the bucket holds, and a
   checkpoint drops that record.
3. The archive is on again. The receipt names the bucket's manifest, and there is nothing to
   compare. So it opens a new generation and deletes the old one, the only copy of what the log
   lost. If the log starts at the very next seq, it even extends the old one, and a restore
   brings back the start of one history and the end of another.

From step 3 on, this log and one that was only left alone look the same. So what can't be
compared is never extended and never replaced. That alone would stop healthy archives as well,
because the pin used to hold only what still had to be shipped: once a segment had been
shipped, a checkpoint could drop it, and the last record in it is the one to compare. An
ordinary restart of a busy app, a crash during a snapshot and an outage longer than
`pin_segments` all end there. So there is a second half: **while its archive runs, a log never
drops the record it is judged by.** The pin holds that record as well, which costs one more
segment. When the log has to go on without the archive, in an outage, the receipt first moves
on to a later record of the same log, once per segment. The same when a snapshot begins while
the archive is behind. It moves on in the step that lets go of the log, so what the app seals
until the next step, a second later at most, has to stay within the limit below. The process
that writes it down has compared the log at its start, so a log that holds the later record
also held the earlier one.

**The limit.** Two things keep the receipt from moving on: it can't be written, or the archive
has stopped. Then the log would be held at that record until the disk is full and the app
stops. So once more than 2 × (`pin_segments` + 1) segments are sealed from that record on, the
pin lets go of it and says so. Twice, because at a gap `pin_segments` + 1 lie above it already,
and as many are left for the time after. Counted from the record and not from the moment the
archive let go of the log, because the record and the segments are on disk: a count in memory
begins again with every restart, and an app that restarts often enough would keep its whole
log. The notices of the stops say how many segments are left. The next start then stops, which
is the safe side. While the process runs, nothing is lost: once the receipt can be written
again, it names a later record. A stopped archive takes no more steps, so the limit can't be
checked in one. It sits in the pin, which every checkpoint asks, and which is given the
segments the checkpoint has listed anyway.

**Stops that end with a repair** keep the record under the same limit: a manifest that doesn't
decode, one from another release, and another `writer`. Without that, the restart after the
repair would have nothing to compare as soon as the log had two newer segments. The stop over a
manifest that isn't this directory's keeps nothing, because no restart ends it.

**The first receipt.** Before the first backup nothing is kept, because there is nothing to
compare. If the receipt's first write reaches the disk and only its sync fails, the file names
a record that this process doesn't hold for it. So that record is pinned before the write.
Later writes don't need it: the record before stays pinned until the new receipt is durable,
and lies below.

**A record that is in no log.** A restore from a snapshot alone starts the log right after the
snapshot's last record, and the store keeps that record's checksum (`Db::seed_frontier`).
Whether a record can be compared is therefore asked of both. Asking only whether the log begins
above it made the first backup of such a node wait for ever, which a review found before this
was released.

**The receipt has a version.** Every copy begins with it, its length, its turn and its prefix,
and ends with a checksum over all of that, and these places are fixed for good. So a release
that meets a newer one's receipt knows that it isn't damaged, says so, and writes nothing. If
the newest whole copy is one it can read, that one counts: a torn copy of a newer release has
announced a PUT that never began.

What it costs: an app that ran without its archive until the log had dropped that record needs
a new prefix. With the defaults that takes a checkpoint (4,096 records) and two newer log
segments, which is 64 to 128 MiB of log.

*Two other ways were considered.*

- **Comparing at every start, also without the archive,** and giving the receipt up for good
  when the log ends too low. That sees the loss at step 2, the one start that can prove it. But
  it only helps if that start is there to see it, and these are not: a start with 0.8, which
  knows no receipt; one that can't read it; and a directory that never lost anything because it
  is another node's, with this receipt copied in, as somebody might do who reads "has no
  receipt" in the notice. Each ends in step 3, so the stop is needed anyway. With it, this
  check would add one case: the app runs on without its archive after the loss, and commits, at
  exactly the seq that is compared, a record that is the same byte for byte. The same
  coincidence can also hide the loss from a start with the archive on, if the app commits past
  that seq and the process dies before the receipt has been given up. It is left out, and named
  here, because it takes a disk that lost synced records, one of these two orders right after
  it, and that coincidence.
- **A new generation that keeps the old one.** `restore` finds a backup through the one
  manifest under its prefix. Once that is overwritten, nothing names the old generation's
  objects, and they are as lost as deleted ones. Keeping it would take a second manifest key
  and a way to restore from it. A new prefix is that already.

**What stays open: a log copied into the directory of a running app.** The log is compared once
per start, so that one would be taken for the one that was, and the receipt would move on to
one of its records. Comparing before every write of the receipt would find only some of these.
GUIDE §15 forbids it.

**Why not one fixed identity** in the directory and in the manifest. It settles an empty
directory. But a directory that was rolled back or copied keeps its identity, so it doesn't settle
the two cases where a machine is restored from a disk image.

**The checksum in every name.** Two nodes on one prefix derive the same generation numbers and
the same seqs, so with those alone in a key, each could replace the other's object with a whole
one of its own. Every key but the manifest's therefore ends in a checksum of the generation up to
and including that object, folded from the checksums that batches, metadata and log frames already
have. From the first record that differs, all keys do (or collide with a chance of one in four
billion). The manifest lists the spans' checksums and the metadata's, and the metadata lists the
batches'. So `restore` can name every object, and refuse one that doesn't match its name.

- A repeated PUT has the same bytes, and so the same key.
- An archive deletes only what the manifest and the metadata it replaces have named, and those are
  this directory's own. So it never deletes an object another node wrote. A node restored from
  that manifest does go on naming them, which is why the deletes wait (below).
- The cost is what an unclean stop leaves: one span or part of a snapshot, which the next start
  used to write over. It stays, because finding it takes a LIST, and a sweep by LIST could delete
  another node's.

**A missing manifest** where the receipt says there was one is treated as an outage. Nothing is
decided from its absence, and the archive goes on when it is back. Whatever it had uploaded for
the manifest it couldn't write is uploaded again, because it went to wherever the manifest isn't.

**The check** costs one GET per process start, of the manifest, which also gives the object count
the chain bound needs, and one read of the local log. Damaged objects are not looked for: two more
GETs would find damage in two objects and in no other, and `restore` checks them all.

**Before every manifest PUT** the archive reads the manifest again, and also before it repeats one
that failed. A process can sleep through anything. Its machine is taken for dead, the backup is
restored elsewhere and goes on from there, and then the old one wakes up with a commit to ship. It
uploads that under a name of its own, finds the other's manifest, and stops. For a while it read
the manifest before every upload, so as not to replace an object. With the checksum in every name
that only saved the upload, so it went.

**Deletes wait for one more manifest.** The old machine rolls its generation while its replacement
goes on in the one before, and both manifests are on their way. The old machine's lands, then the
replacement's on top of it, and the old machine has been told that its own arrived. If it deleted
the generation it replaced now, it would delete what the live backup is made of. So it keeps that
manifest, and deletes what it names only after its next look has found its own still in the
bucket. A look right after the roll would be a moment too early for a manifest already on its
way. The price is a second generation in the bucket until the next commit, and for good if the
process stops in between.

**What is left.** One key is the same for both nodes, the manifest's. When one has looked and the
other's manifest lands before its own, the last one wins. One of them stops at its next look, and
the bucket holds the other's backup, whole. The worst case is a manifest PUT that hangs, on a hard
NFS mount for example, and arrives after the replacement has moved on. The live node stops at its
next upload, and says that restores may now fail: the manifest can name a generation it has
deleted. `restore` finds that out before it touches the destination.

The replacement's own manifest can be late as well. It only has to be slower than the old machine's
next manifest after a roll. Then the old machine has deleted what it names, only the old machine
finds out, and restores fail until the replacement's next generation. The kernel starts its second
between two tail spans anew when a roll lands, so that the next manifest doesn't follow at once
after a snapshot that took longer than that. A sealed segment doesn't wait for it, and neither does
a generation that is already due.

One machine alone can meet its own older manifest, if the store reports an upload as failed and
carries it out later (`ObjectStore`). The one before the last is still on the receipt, and the
archive goes on from it. If its next manifest is a roll, a generation that came between the two
stays in the bucket. An older one looks the same as the manifest of a machine with an old copy
of the directory, so the archive stops. An idle archive doesn't look, and finds out with the next
commit.

Closing all of these needs a PUT that fails when the object has changed, which `ObjectStore`
doesn't have. That is the follow-up.

**A disk that drops and returns.** An unmounted disk leaves a directory that takes writes, and
hides them once it is back. That can cost the backup in three places:

| away for | what follows |
|---|---|
| part of a snapshot upload | the new manifest names objects the bucket doesn't have, and the old generation is deleted |
| the manifest PUT, and back before the deletes end | the old generation is deleted while the bucket's manifest still names it |
| one span's PUT, and back before the manifest check | the manifest names a segment the bucket doesn't have |

All three are the store answering for a different directory, so `FsObjectStore` settles it. The
first PUT leaves a mark in the bucket root, and a store that has seen it refuses a root without it,
before and after every operation. The refusal is never "no such object", so the archive retries it
like any outage. It is a file and not an empty directory, because copy tools drop those. A mark
that disappears by itself would stop a healthy backup, so the refusal tells that case from an
empty root and says how to put it back. A process that made the mark itself has to restart: if the
disk was away for that first PUT, going on would leave a hole.

A LIST of the new generation before its manifest was the other candidate. It covers only the first
row, `List` carries no sizes, and on a filesystem it walks and syncs every directory in the bucket,
including the empty ones that deletes leave behind. What the mark doesn't catch is listed in GUIDE
§15, and most of it goes away with the bucket one level below the mount point.

## Open: what a stop should do to the app

With the maintainer, and not built. Today the app serves on, and stderr repeats the notice.

**Known from the data directory alone**, before the store is asked anything: a log that ends
below what the receipt says was archived, holds a different record there, or no longer holds
that record.

**Known from the bucket's first answer**, one GET of the manifest, before anything is written:

- another writer's manifest, one that doesn't decode, or one from another release;
- a manifest the receipt doesn't name: an empty or rolled-back directory, one from 0.8, or another
  node's.

**Only while running**, at the manifest read before each new manifest: another node has written to the
prefix, or the manifest no longer decodes or is from another release.

The choice has one place in the code, `Kernel::on_archive_stop`. Returning an error there ends
the process. A refusal before the first request also needs `serve_archiving` to wait for the
bucket's first answer.

So an app could refuse to start on everything in the first two, which include every case
where it would write to the wrong history. But the first answer comes from the store. If the
store is down at the start, the app either waits for it, and can't start while its backup is
unreachable, or serves and finds out later, as now. What is found while running can't be a refusal to
start whatever is decided.

**Seeing it without reading stderr:**

- *From outside, with no change here.* Every span swaps `<prefix>/manifest`, so its age is the
  backup's age as long as something commits. A quiet app writes nothing, so have a cron commit
  a row every minute and alert when the manifest is older than ten. That catches a stop, an
  outage, a store that panicked and an app that is down, and it doesn't trust the process it
  watches. It doesn't catch the stop of the second of two nodes on one prefix.
- *A value on `Server`*, such as `archive_status()`: stopped and why, or the seq held and how
  old the oldest missing write is. Small, but new public API, and an app under `launch` never
  sees its `Server`, so it would need a route or a command as well.
- *The exit code.* Ending the process on a stop is what a supervisor sees without any setup.
  It turns a backup problem into an outage, and a restart loop if nobody comes.

## How far behind, and how to see it

| situation | what a lost machine costs |
|---|---|
| healthy store | up to 1 s of writes, plus the upload under way, plus their own |
| a generation is rolling | also the time the full snapshot takes to upload and the old one to delete; nothing else ships meanwhile |
| store slow | the same formula with a larger upload time; spans grow, so it doesn't fall steadily further behind unless writes outrun the bandwidth |
| store down or full | everything since it went down |

An operator sees this on stderr, where the archive's other notices already go:

- `caught up`: once at the start and after every `behind`, with the seq the archive holds.
  This is how you know that backups are running at all.
- `behind`: when writes have been missing from the archive for more than 60 s, and again every
  10 minutes until it has caught up, with
  both seqs and the store's last error.
- The gap and stop notices that exist today.

`Kernel::take_archive_notice` returns the same lines to code. There is no lag endpoint or
metric: that would be new HTTP surface, and nothing has asked for one yet.

## Every crash point

The manifest PUT is the archive's only commit point. "Old" is the generation the manifest
named before the step.

| the process dies | the bucket then restores to | after the restart |
|---|---|---|
| before anything was uploaded | nothing (no manifest), or old | the first snapshot is taken again |
| during a snapshot's uploads | old | old is continued; the half-written generation's number is used again, for objects with names of their own, so what was uploaded stays (GUIDE §15) |
| after the snapshot, before its manifest | old | the same |
| after that manifest, before old is deleted (from the manifest after it on) | new | new is continued; old's leftovers stay (already documented in GUIDE §15) |
| while a span is read or uploaded | everything through the last span in the manifest | the next span starts at the same seq. If it holds more, it has another name, and the unnamed object stays |
| after a span landed, before its manifest | the same | the same |
| during the manifest PUT | one side or the other, since a PUT is atomic | whichever landed is continued |
| after the manifest | everything through the new span | it is continued |
| during the check at the start | unchanged | the check runs again |

If the machine is lost for good instead, the middle column is what you get back.

## What the store can do

- **Slow.** Requests are served as usual, because the upload is on its own thread. There is
  one operation at a time, and the next span carries whatever built up.
- **Full, down, or refusing with an error.** The same bytes go to the same key once a
  second. After 60 s there is one `behind` line. The log is held for up to `pin_segments`
  sealed segments, then released with the existing gap notice, and the next contact takes a
  new full snapshot. The app never stops. A full store needs room for a second snapshot
  before the first can be deleted.
- **Succeeds but reports failure.** The retry writes the same bytes to the same key.
- **Hangs forever.** The upload thread hangs, the app doesn't, and `behind` is printed. Only
  a restart frees the thread. The log is released past `pin_segments` here too, although the
  operation can't be abandoned, so a hung store can't fill the disk. A snapshot under way is given
  up at the same point, because its read transaction would keep the store file from reusing a
  page. If the store does answer later, the gap is declared then, and a new full snapshot
  follows.
- **Panics.** The thread ends with the panic's own message, and every later operation fails
  by name, so `behind` is printed.
- **Refuses deletes.** Backups go on and the bucket grows, as today.
- **Finishes a dead process's PUT late.** `FsObjectStore` can't, since the process does the
  rename itself. A network store could, in principle. An object that lands late replaces nothing,
  because only the same bytes have the same key. A late manifest is "What is left", above.
- **Holds a damaged object.** The archive doesn't notice. `restore` names it and refuses that
  generation, and the next one replaces it.

## What doesn't change

- **An app that doesn't archive.** All new code runs only when the kernel holds an archive.
  No disk operation, entropy draw, clock read or deadline is added without one. The proof is
  in "How it is proven".
- **Existing buckets.** A bucket written by 0.7 or 0.8 (manifest format 6) is restored, and
  a node restored from one goes on in a new generation. This version writes format 7, which
  has a checksum in every object's key, and in the two documents that list the keys. So
  0.8 refuses it by name, in `restore` and in `serve::archive`, and going back to 0.8 needs a
  fresh prefix.

## What I chose not to do

- **Wait for the archive before answering.** Every write would then cost an upload and fail
  when the store does. This is a backup, not a second replica.
- **Merge small spans into larger objects.** It would keep chains short without extra
  snapshots, but a merged object needs a key that no live object has, which means a new
  bucket format. The chain bound gets most of the benefit in a few lines.
- **Ship the tail during a snapshot upload.** It would remove the largest lag in the table
  above. It needs two generations in progress at once, which is a different state machine.
- **Refuse to serve on a directory the archive is ahead of.** It would catch the empty
  directory before any write lands on it, but an archive failure has never stopped the
  database, and it would make start-up depend on the store. The maintainer may want this
  for `launch`; it is a small change on top.
- **Fence off a node that isn't dead.** If the old machine comes back while its replacement
  archives to the same prefix, the second to write finds the other's manifest and stops, but
  nothing decides beforehand which of them that is. GUIDE says to give the replacement a new
  prefix unless the old machine is gone for good.
- **Settings for the pace, the retry or the 60 s.** They are constants until someone needs
  another value.
- **Restoring with a binary that dropped a table.** Its rows are in the bucket until the next
  generation, and `restore` refuses them by name before it writes anything. Keeping them
  undecoded, as the live store file does, would need a schema entry without a row type.
- **An S3 client, point-in-time restore, and archiving from a replication standby.** All as
  out of scope as before.

## How it is proven

Tests come first, in this order:

1. One commit on a quiet app is in the bucket and restores.
2. The bucket is cut at every single store operation of a run, and every cut restores to a
   prefix of the acknowledged writes; the same run resumes after a crash at every
   operation, and with every operation failing once.
3. A log cut below the archive, a log that diverged from it, an empty directory, one rolled
   back by a single manifest, and a machine that comes back after its backup moved on: the
   archive stops, and not one object in the bucket has changed. It still does after checkpoints
   have dropped everything it could compare, and after another restart. The same if the app ran
   without its archive until then. And a node that dies with its archive on, at any step of an
   ordinary run or of an outage, goes on by itself.
4. A segment that seals in the middle of a shipped span: the chain stays contiguous and
   every record is there.
5. In virtual time, requests are answered while a PUT is pending, the kernel doesn't spin
   while it is, and a failed upload on a quiet app is retried with nothing else to wake it.
6. A seeded property over disk faults, store faults, crashes and restarts, with power cuts
   between the receipt and its manifest and between the manifest and its acknowledgement, and
   lives with the archive switched off: what the archive reported as received is what `restore`
   brings back, and it never stops on its own history, unless such a life has dropped the
   record to compare. Then the bucket stays as it was.
7. Over real TCP, a stock binary is killed with SIGKILL under load, and restored into a
   clean directory.

For the app that doesn't archive: the four app simulation batches in this workspace run on
one master seed from `main` and from this branch, and their JSON reports, with every
coverage count, must be byte-identical. The existing pinned seeds must pass unedited.
