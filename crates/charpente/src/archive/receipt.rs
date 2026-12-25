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
use super::{end_of, frontier_crc};

const COPY_BYTES: usize = 73;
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
    /// prefix or another timeline, or that can't be read, says nothing.
    pub(super) fn load(db: &Db, prefix: &str) -> io::Result<Receipt> {
        let (disk, store_path) = db.beside_the_store();
        let found = read_newest(disk, store_path)?;
        let none = Receipt {
            prefix: crc32(prefix.as_bytes()),
            timeline: db.seed_frontier()?,
            landed: false,
            named: [None, None],
            seen: None,
            turn: found.as_ref().map_or(0, |r| r.turn),
            entry_synced: false,
        };
        Ok(found
            .filter(|r| (r.prefix, r.timeline) == (none.prefix, none.timeline))
            .unwrap_or(none))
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

    fn decode(bytes: &[u8; COPY_BYTES]) -> Option<Receipt> {
        let u32_at = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().expect("4"));
        let u64_at = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8"));
        if crc32(&bytes[..COPY_BYTES - 4]) != u32_at(COPY_BYTES - 4) {
            return None;
        }
        let on = |at: u8| bytes[12] & (1 << at) != 0;
        let named = |at: usize, present: u8| {
            on(present).then(|| Named {
                crc: u32_at(at),
                end: u64_at(at + 4),
                end_crc: u32_at(at + 12),
            })
        };
        Some(Receipt {
            prefix: u32_at(8),
            timeline: on(0).then(|| (u64_at(13), u32_at(21))),
            landed: on(1),
            named: [named(25, 2), named(41, 3)],
            seen: on(4).then(|| (u64_at(57), u32_at(65))),
            turn: u64_at(0),
            entry_synced: false,
        })
    }
}

/// The newest whole copy. One that a crash tore is not missed: the PUT it
/// would have announced never started, so the other one names what the bucket
/// holds. One that rotted leaves a receipt that names an older manifest than
/// the bucket's, and the archive stops.
fn read_newest(disk: &dyn Disk, store_path: &str) -> io::Result<Option<Receipt>> {
    let file = disk.open(&path(store_path))?;
    let len = file.len()?;
    let mut newest: Option<Receipt> = None;
    for at in [0, COPY_STRIDE] {
        let mut bytes = [0u8; COPY_BYTES];
        if len >= at + COPY_BYTES as u64 {
            file.read_at(at, &mut bytes)?;
        }
        newest = newest
            .into_iter()
            .chain(Receipt::decode(&bytes))
            .max_by_key(|r| r.turn);
    }
    Ok(newest)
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
    let mut receipt = Receipt::load(db, prefix)?;
    let claimed = Receipt {
        named: [None, Some(Named::of(m, end_crc))],
        seen: None,
        landed: true,
        ..receipt.clone()
    };
    receipt.update(db, claimed)
}
