//! What this data directory has written to its bucket: the archive's receipt.
//!
//! A bucket can't say whose it is. A replacement machine on an empty
//! directory, a directory rolled back to last week and a second copy of the
//! same backup all run with the same prefix and the same writer, and an
//! archive that took any of them for the owner would delete the only backup.
//! So the archive writes down, beside the store, which manifests this
//! directory has put in the bucket, and goes on only from one of those. With
//! no receipt, any manifest in the bucket stops it.
//!
//! **Written before the PUT it announces.** The receipt names two manifests:
//! the one the bucket held at the last look, and the one about to replace it.
//! Whatever a crash or a lost acknowledgement leaves in the bucket is then one
//! of the two. A name is the manifest's own CRC, and the manifest carries a
//! checksum of every object it names (`Manifest::checksum`), so it stands for
//! the content and not only for the spans.
//!
//! **It judges the log too.** Each name comes with the checksum of the newest
//! record its manifest holds. A log that has lost that record, or has another
//! one there, is not the log this directory archived. And one that has dropped
//! it can't be told from such a log, so it counts as one. That is why the pin
//! keeps that record in the log (`Archive::keep_comparable`), and why the
//! receipt names a later one when the pin can't.
//!
//! `Disk` has no rename, so the file is two copies written in turn, as the
//! horizon breadcrumb is (`charpente-core/src/db.rs`), and a torn write leaves
//! the other one. They sit in different pages, so one bad page can't take
//! both. Nothing here runs in an app that doesn't archive.

use std::io;

use charpente_core::crc::crc32;
use charpente_core::db::Db;
use charpente_core::io::Disk;

use super::manifest::Manifest;
use super::{NEW_PREFIX, end_of, frontier_crc};

/// Which layout a copy has. Count it up with every change after a release, and
/// go on reading the ones before.
///
/// The first `HEAD_BYTES` keep their place in every version: this byte, the
/// copy's length with its checksum, the turn and the prefix. So does the
/// checksum over all of it, at the end. That is enough to tell a newer
/// release's receipt from a damaged one, and whose it is.
const VERSION: u8 = 1;
const HEAD_BYTES: usize = 15;
const COPY_BYTES: usize = 76;
/// How far apart the two copies are, and as long as any version may get.
const COPY_STRIDE: u64 = 4096;

pub(super) fn path(store_path: &str) -> String {
    format!("{store_path}.archive")
}

/// One manifest this directory has put in the bucket, or is about to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Named {
    crc: u32,
    /// The newest seq the manifest's generation holds.
    pub(super) end: u64,
    /// `frame_crc` of the record at `end`.
    pub(super) end_crc: u32,
}

impl Named {
    pub(super) fn of(m: &Manifest, end_crc: u32) -> Named {
        let bytes = m.encode();
        // The CRC the bytes END with. Over all of them it would be the same
        // number for every manifest.
        let crc = bytes[bytes.len() - 4..].try_into().expect("4 bytes");
        Named {
            crc: u32::from_le_bytes(crc),
            end: end_of(m),
            end_crc,
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Receipt {
    /// Which archive this is about: the CRC of its prefix.
    prefix: u32,
    /// `Db::seed_frontier`, which tells the timelines a directory can hold
    /// apart: a node re-seeded from a peer keeps this file and not its log.
    timeline: Option<(u64, u32)>,
    /// A manifest has been in the bucket. If there is none now, it is
    /// missing, and not yet to come.
    pub(super) landed: bool,
    /// The older one first. Both `None` is a directory that has archived
    /// nothing here, or one that `disown` was called on.
    named: [Option<Named>; 2],
    /// A later record of this log than the newest manifest holds, and its
    /// `frame_crc`: what the log is judged by once it has let that one go.
    seen: Option<(u64, u32)>,
    /// Which write of the file this is. Odd and even ones take turns.
    turn: u64,
    /// This process has made the file's directory entry durable.
    entry_synced: bool,
}

impl Receipt {
    /// This directory's receipt for `prefix`. One that is about another
    /// prefix or another timeline, or that is damaged, says nothing.
    ///
    /// The inner error is the notice about one that a newer release has written.
    /// It stops the archive for good, so it is kept apart from every error that
    /// the disk can return, whatever its kind.
    pub(super) fn load(db: &Db, prefix: &str) -> io::Result<Result<Receipt, io::Error>> {
        let (disk, store_path) = db.beside_the_store();
        let found = read_newest(disk, store_path)?;
        let none = Receipt {
            prefix: crc32(prefix.as_bytes()),
            timeline: db.seed_frontier()?,
            landed: false,
            named: [None, None],
            seen: None,
            turn: found.as_ref().map_or(0, |c| c.turn),
            entry_synced: false,
        };
        let Some(found) = found.filter(|c| c.prefix == none.prefix) else {
            return Ok(Ok(none));
        };
        if found.version > VERSION {
            let notice = newer_release_notice(&path(store_path), found.version, prefix);
            return Ok(Err(notice));
        }
        Ok(Ok(found
            .receipt
            .filter(|r| r.timeline == none.timeline)
            .unwrap_or(none)))
    }

    /// The entry that names `m`, if there is one.
    pub(super) fn find(&self, m: &Manifest) -> Option<Named> {
        let m = Named::of(m, 0);
        let same = |n: &&Named| (n.crc, n.end) == (m.crc, m.end);
        self.named.iter().flatten().find(same).copied()
    }

    /// The manifest it named last, which holds the most.
    pub(super) fn newest(&self) -> Option<Named> {
        self.named[1]
    }

    /// The seq and `frame_crc` of the record that tells whether a log is the
    /// one that was archived. `None` where nothing has been.
    pub(super) fn judged_by(&self) -> Option<(u64, u32)> {
        self.seen.or(self.named[1].map(|n| (n.end, n.end_crc)))
    }

    /// Announces that `next` is about to replace `current`. Must return `Ok`
    /// before the PUT starts. Costs nothing when a retry announces the same.
    ///
    /// `next` can end below the record the log is judged by, as when a broken
    /// generation is closed. The log may hold nothing that old by now, so it
    /// goes on being judged by the later one.
    pub(super) fn swap(&mut self, db: &Db, current: Option<Named>, next: Named) -> io::Result<()> {
        let named = [current, Some(next)];
        let landed = self.landed || current.is_some();
        let seen = self.judged_by().filter(|(seq, _)| *seq > next.end);
        if (self.named, self.landed, self.seen) == (named, landed, seen) {
            return Ok(());
        }
        let swapped = Receipt {
            named,
            seen,
            landed,
            ..self.clone()
        };
        self.update(db, swapped)
    }

    pub(super) fn note_landed(&mut self, db: &Db) -> io::Result<()> {
        if self.landed {
            return Ok(());
        }
        let landed = Receipt {
            landed: true,
            ..self.clone()
        };
        self.update(db, landed)
    }

    /// From now on the log is judged by its record at `seq`. Only for a log
    /// that has been judged by this receipt already and holds that record.
    pub(super) fn note_seen(&mut self, db: &Db, seq: u64, crc: u32) -> io::Result<()> {
        let seen = Receipt {
            seen: Some((seq, crc)),
            ..self.clone()
        };
        self.update(db, seen)
    }

    /// Records for good that this log is not the one that was archived. It
    /// goes on growing, so in a while nothing else would say so. In both
    /// copies: the older one still has the names, and would be believed if
    /// the newer one were damaged.
    pub(super) fn disown(&mut self, db: &Db) -> io::Result<()> {
        let nothing = Receipt {
            named: [None, None],
            seen: None,
            landed: true,
            ..self.clone()
        };
        self.update(db, nothing.clone())?;
        self.update(db, nothing)
    }

    /// Writes `next` over the copy that isn't the newest, and makes it
    /// durable. After an error the newest one is still whole, and the next
    /// call tries again.
    fn update(&mut self, db: &Db, next: Receipt) -> io::Result<()> {
        let mut next = Receipt {
            turn: self.turn + 1,
            entry_synced: self.entry_synced,
            ..next
        };
        let (disk, store_path) = db.beside_the_store();
        let path = path(store_path);
        let file = disk.open(&path)?;
        file.write_at(next.turn % 2 * COPY_STRIDE, &next.encode())?;
        file.sync()?;
        if !next.entry_synced {
            disk.sync_dir(&path)?;
            next.entry_synced = true;
        }
        *self = next;
        Ok(())
    }

    fn encode(&self) -> [u8; COPY_BYTES] {
        let bit = |on: bool, at: u8| u8::from(on) << at;
        let [a, b] = self.named;
        let flags = bit(self.timeline.is_some(), 0)
            | bit(self.landed, 1)
            | bit(a.is_some(), 2)
            | bit(b.is_some(), 3)
            | bit(self.seen.is_some(), 4);
        let (seed_seq, seed_crc) = self.timeline.unwrap_or_default();
        let mut out = Vec::with_capacity(COPY_BYTES);
        out.push(VERSION);
        out.extend_from_slice(&(COPY_BYTES as u16).to_le_bytes());
        out.extend_from_slice(&self.turn.to_le_bytes());
        out.extend_from_slice(&self.prefix.to_le_bytes());
        out.push(flags);
        out.extend_from_slice(&seed_seq.to_le_bytes());
        out.extend_from_slice(&seed_crc.to_le_bytes());
        for n in [a, b] {
            out.extend_from_slice(&n.map_or(0, |n| n.crc).to_le_bytes());
            out.extend_from_slice(&n.map_or(0, |n| n.end).to_le_bytes());
            out.extend_from_slice(&n.map_or(0, |n| n.end_crc).to_le_bytes());
        }
        let (seen_seq, seen_crc) = self.seen.unwrap_or_default();
        out.extend_from_slice(&seen_seq.to_le_bytes());
        out.extend_from_slice(&seen_crc.to_le_bytes());
        out.extend_from_slice(&crc32(&out).to_le_bytes());
        out.try_into().expect("the fields add up to COPY_BYTES")
    }

    /// Of a whole copy at `VERSION`.
    fn decode(bytes: &[u8; COPY_BYTES]) -> Receipt {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
        let on = |at: u8| bytes[HEAD_BYTES] & (1 << at) != 0;
        let named = |at: usize, present: u8| {
            on(present).then(|| Named {
                crc: u32_at(at),
                end: u64_at(at + 4),
                end_crc: u32_at(at + 12),
            })
        };
        Receipt {
            prefix: u32_at(11),
            timeline: on(0).then(|| (u64_at(16), u32_at(24))),
            landed: on(1),
            named: [named(28, 2), named(44, 3)],
            seen: on(4).then(|| (u64_at(60), u32_at(68))),
            turn: u64_at(3),
            entry_synced: false,
        }
    }
}

/// A whole copy of any version.
struct AnyCopy {
    version: u8,
    turn: u64,
    prefix: u32,
    /// What it says, if this release can read it.
    receipt: Option<Receipt>,
}

impl AnyCopy {
    /// `None` for a damaged one, a torn one, and where none was written.
    fn read(bytes: &[u8]) -> Option<AnyCopy> {
        let head = bytes.get(..HEAD_BYTES)?;
        let len = u16::from_le_bytes(head[1..3].try_into().expect("2"));
        let copy = bytes.get(..usize::from(len))?;
        let (body, crc) = copy.split_last_chunk::<4>()?;
        if body.len() < HEAD_BYTES || crc32(body).to_le_bytes() != *crc {
            return None;
        }
        let known: Option<&[u8; COPY_BYTES]> = copy.try_into().ok().filter(|_| head[0] == VERSION);
        Some(AnyCopy {
            version: head[0],
            turn: u64::from_le_bytes(head[3..11].try_into().expect("8")),
            prefix: u32::from_le_bytes(head[11..15].try_into().expect("4")),
            receipt: known.map(Receipt::decode),
        })
    }
}

/// The newest whole copy. One that a crash tore is not missed: the PUT it
/// would have announced never started, so the other one names what the bucket
/// holds. That is so whichever release tore it. One that rotted leaves a
/// receipt that names an older manifest than the bucket's, and the archive
/// stops.
fn read_newest(disk: &dyn Disk, store_path: &str) -> io::Result<Option<AnyCopy>> {
    let file = disk.open(&path(store_path))?;
    let len = file.len()?;
    let mut newest: Option<AnyCopy> = None;
    for at in [0, COPY_STRIDE] {
        let there = len.saturating_sub(at).min(COPY_STRIDE);
        if there < HEAD_BYTES as u64 {
            continue;
        }
        let mut bytes = vec![0; there as usize];
        file.read_at(at, &mut bytes)?;
        newest = newest
            .into_iter()
            .chain(AnyCopy::read(&bytes))
            .max_by_key(|c| c.turn);
    }
    Ok(newest)
}

/// Not "damaged", and nothing is written: the newer release can still go on.
fn newer_release_notice(file: &str, version: u8, prefix: &str) -> io::Error {
    io::Error::other(format!(
        "Archive: a newer version of charpente has written this data directory's receipt, \
         \"{file}\" (receipt version {version}, this release reads up to {VERSION}). So this \
         release can't tell what the directory has archived to prefix \"{prefix}\". The archive \
         has stopped, and has left the receipt and the bucket as they are. The database goes on \
         serving with NO backup. Fix: start the newer version again, and soon: once the log has \
         dropped the last record that was archived, that one stops as well. To stay with this \
         release, {NEW_PREFIX}, which starts a new backup and leaves the old one alone."
    ))
}

/// Removes the receipt of a directory that is about to be replaced, before
/// anything else in it changes.
pub(super) fn remove(disk: &dyn Disk, store_path: &str) -> io::Result<()> {
    let path = path(store_path);
    match disk.remove(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    disk.sync_dir(&path)
}

/// Writes the receipt of a directory that holds exactly what `m` names. The
/// LAST act of a restore: until it returns, the directory owns nothing.
pub(super) fn claim(db: &Db, prefix: &str, m: &Manifest) -> io::Result<()> {
    let end_crc = frontier_crc(db, end_of(m), u64::MAX, &mut None)?
        .expect("a walk with no bound ends at the record or with an error");
    let mut receipt = Receipt::load(db, prefix)??;
    let claimed = Receipt {
        named: [None, Some(Named::of(m, end_crc))],
        seen: None,
        landed: true,
        ..receipt.clone()
    };
    receipt.update(db, claimed)
}
