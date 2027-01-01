//! Schema versioning and migration (DESIGN §3; spec docs/superpowers/
//! specs/2026-07-16-migrations-design.md): the `TableMigration` chain,
//! the structural fingerprint, and the `charpente.schema_versions`
//! platform table the `Db::open` gate reads.

use std::io;

use crate::table::{Codec, Id, IndexDef, Row, RowShape};

/// Fixed 64-bit FNV-1a, hand-rolled: `DefaultHasher`'s algorithm is not a
/// cross-toolchain stability guarantee and a silent change would fire
/// false "shape drifted" refusals with zero code changes. The macro crate
/// carries its own copy (proc-macros cannot call this crate's code).
pub fn fnv1a_hash(bytes: &[u8]) -> u64 {
    const OFFSET: u64 = 0xcbf29ce484222325;
    const PRIME: u64 = 0x100000001b3;
    let mut hash = OFFSET;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(PRIME);
    }
    hash
}

/// The fingerprint a `#[table]` named `table` records for a shape, from the
/// pieces of the shape's fold between each mention of its own name. Called by
/// what `#[row_shape]` expands to.
#[doc(hidden)]
pub fn shape_fingerprint(fold: &[&str], table: &str) -> u64 {
    fnv1a_hash(fold.join(table).as_bytes())
}

/// One version step: `Prev` is the immediately-prior version's shape (a
/// `#[row_shape]` struct). For `#[table(version = N)]` with `N >= 2` the
/// macro emits a const assertion requiring this impl — a bump without it
/// does not compile (spec §1).
pub trait TableMigration: RowShape {
    type Prev: RowShape;
    fn migrate(prev: Self::Prev) -> Result<Self, MigrationError>;
}

/// Why a step failed. `Decode`: the bytes did not parse under the OLD
/// version's own codec (corruption — drift is the fingerprint gate's
/// job). `Reject`: the author's fallible conversion refused a value, or the
/// row's id isn't the key it is stored under (`migration_step_fn`).
#[derive(Debug)]
pub enum MigrationError {
    Decode(io::Error),
    Reject(String),
}

impl std::fmt::Display for MigrationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MigrationError::Decode(e) => write!(f, "decode failed under the prior version: {e}"),
            MigrationError::Reject(msg) => write!(f, "{msg}"),
        }
    }
}

/// One type-erased step, registered by `Schema::migration` (T3): bytes
/// encoded under `from_version` in, bytes encoded under `to_version` out.
#[derive(Debug, Clone, Copy)]
pub struct MigrationStep {
    pub from_version: u32,
    pub to_version: u32,
    /// `RowShape::fingerprint` of the shape the step reads.
    pub from_fingerprint: Option<u64>,
    /// The id in a row's bytes at `from_version`.
    pub row_id: fn(&[u8]) -> io::Result<u64>,
    /// Takes the row's id too, the key it is stored under.
    pub apply: fn(u64, &[u8]) -> Result<Vec<u8>, MigrationError>,
}

/// The erased `row_id` for the shape one `TableMigration` impl reads.
pub(crate) fn prev_row_id<Step: TableMigration>(bytes: &[u8]) -> io::Result<u64> {
    Ok(Step::Prev::decode_row(bytes)?.row_id())
}

/// The erased step fn for one `TableMigration` impl. The rewritten row goes
/// back under the key `id` undecoded, so this is where a row that names
/// another one is stopped, before the step and after it.
pub fn migration_step_fn<Step: TableMigration>(
    id: u64,
    bytes: &[u8],
) -> Result<Vec<u8>, MigrationError> {
    let prev = Step::Prev::decode_row(bytes).map_err(MigrationError::Decode)?;
    if prev.row_id() != id {
        return Err(MigrationError::Reject(format!(
            "read as version {}, its bytes are row {}'s. Fix: give that version's \
             #[row_shape] the fields the table had then, in the same order. If it has them, a \
             charpente before 0.9.0 misplaced the row: CHANGELOG.md says under 0.9.0 how to move it",
            Step::Prev::VERSION,
            prev.row_id(),
        )));
    }
    let cur = Step::migrate(prev)?;
    if cur.row_id() != id {
        return Err(MigrationError::Reject(format!(
            "its migration to version {} makes it row {}, and a migration keeps every row's id. \
             Fix: build the new row's id from the old one's, Id::from_raw(prev.id.raw())",
            Step::VERSION,
            cur.row_id(),
        )));
    }
    let mut out = Vec::new();
    cur.encode_row(&mut out);
    Ok(out)
}

/// Platform-owned. Hand-written `Row` impl (core cannot use `#[table]` —
/// macros depend on core; `JobRow`/`EventRow` pattern). Its own
/// `FINGERPRINT` stays the default `None` — this table is not subject to
/// the gate it implements.
#[derive(Debug, Clone, PartialEq)]
pub struct SchemaVersion {
    pub id: Id<SchemaVersion>,
    pub table: String,
    pub version: u32,
    pub fingerprint: u64,
    /// `None` idle; `Some((scope, id))` mid-migration — the resumable
    /// composite watermark (spec §3). `scope` is `crate::table::UNSCOPED`
    /// for an unscoped table. Always `Some` exactly when `migrating_to` is
    /// (`encode_row` asserts it) — a torn pair never reaches the wire.
    pub migrating_through: Option<(u64, u64)>,
    /// `None` idle; `Some(target_version)` mid-migration. Recorded so an
    /// interrupted migration resumed by a binary compiled for a DIFFERENT
    /// target is a named refusal, not a mixed-version rewrite (spec §2).
    pub migrating_to: Option<u32>,
}

// `PlatformOwned`, not `Unscoped`: keyed as an unscoped table, but no app
// code reads or writes one through a transaction — `View`'s reads on a `Tx`
// and `Tx::put`/`Tx::delete` refuse it at compile time, since the migration
// gate trusts these rows for each table's version and a migration's resume
// point. First-write adoption (`Group::stage`) and the migration executor
// (`Tx::put_schema_version`) write them, and a `Snapshot` reads them
// (tenancy-completion spec §3).
impl Row for SchemaVersion {
    type Scope = crate::table::PlatformOwned;
    const TABLE: &'static str = "charpente.schema_versions";
    const INDEXES: &'static [IndexDef<SchemaVersion>] = &[];

    fn id(&self) -> Id<SchemaVersion> {
        self.id
    }

    fn encode_row(&self, out: &mut Vec<u8>) {
        assert_eq!(
            self.migrating_through.is_some(),
            self.migrating_to.is_some(),
            "SchemaVersion for table \"{}\": migrating_through and migrating_to must be Some \
             together or None together, never a torn pair",
            self.table
        );
        self.id.encode(out);
        self.table.encode(out);
        self.version.encode(out);
        self.fingerprint.encode(out);
        match self.migrating_through {
            None => out.push(0),
            Some((scope, id)) => {
                out.push(1);
                scope.encode(out);
                id.encode(out);
            }
        }
        self.migrating_to.encode(out);
    }

    fn decode_row(bytes: &[u8]) -> io::Result<SchemaVersion> {
        let input = &mut &bytes[..];
        let id = Id::decode(input)?;
        let table = String::decode(input)?;
        let version = u32::decode(input)?;
        let fingerprint = u64::decode(input)?;
        if input.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "row decode: unexpected end of input reading a SchemaVersion row's \
                 migrating_through tag",
            ));
        }
        let migrating_through_tag = input[0];
        *input = &input[1..];
        let migrating_through = match migrating_through_tag {
            0 => None,
            1 => {
                // Before scoped tables, this field was a bare `id: u64` (8
                // bytes); it is now `(scope, id)` (16 bytes). `migrating_to`
                // (the only field after this one) is 1 byte idle or 5 bytes
                // in-flight, so the four combinations (old+idle, old+in-
                // flight, new+idle, new+in-flight) leave exactly 9, 13, 17
                // or 21 bytes remaining here — four distinct counts, so the
                // remaining length alone tells old from new; nothing is
                // guessed or speculatively decoded.
                match input.len() {
                    9 | 13 => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!(
                                "schema version row for table \"{table}\" was written \
                                 mid-migration by a binary before scoped tables; finish or \
                                 restart that migration under the binary that started it"
                            ),
                        ));
                    }
                    _ => {
                        let scope = u64::decode(input)?;
                        let id = u64::decode(input)?;
                        Some((scope, id))
                    }
                }
            }
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("row decode: option tag was {other}, must be 0 or 1"),
                ));
            }
        };
        let migrating_to = Option::<u32>::decode(input)?;
        if migrating_through.is_some() != migrating_to.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "schema version row for table \"{table}\" carries migrating_through and \
                     migrating_to as a torn pair (one Some, one None) — corruption, not a \
                     shape this binary ever wrote"
                ),
            ));
        }
        if !input.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "row decode: {} trailing bytes after a SchemaVersion row — schema drift or \
                     corruption",
                    input.len()
                ),
            ));
        }
        Ok(SchemaVersion {
            id,
            table,
            version,
            fingerprint,
            migrating_through,
            migrating_to,
        })
    }
}

/// Deterministic id for a table's row — lookup is a direct `get`, no
/// index (spec §1's deliberate simplification of the original sketch).
pub fn schema_version_id(table: &str) -> Id<SchemaVersion> {
    Id::from_raw(fnv1a_hash(table.as_bytes()))
}

/// The same-version acceptance predicate the gate calls. `None` persisted
/// means the bootstrap-baseline case — nothing on disk to compare.
pub fn fingerprint_matches(persisted: Option<u64>, compiled: u64) -> bool {
    persisted.is_none_or(|p| p == compiled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_is_deterministic_and_distinguishes_inputs() {
        assert_eq!(fnv1a_hash(b"abc"), fnv1a_hash(b"abc"));
        assert_ne!(fnv1a_hash(b"abc"), fnv1a_hash(b"abd"));
        assert_ne!(fnv1a_hash(b""), fnv1a_hash(b"\0"));
    }

    #[test]
    fn schema_version_id_is_stable_per_table_name() {
        assert_eq!(schema_version_id("Invoice"), schema_version_id("Invoice"));
        assert_ne!(schema_version_id("Invoice"), schema_version_id("Org"));
    }

    #[test]
    fn schema_version_row_roundtrips_including_in_flight_fields() {
        let row = SchemaVersion {
            id: schema_version_id("Invoice"),
            table: "Invoice".to_string(),
            version: 1,
            fingerprint: 0xdead_beef,
            migrating_through: Some((7, 41)),
            migrating_to: Some(3),
        };
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        assert_eq!(SchemaVersion::decode_row(&bytes).unwrap(), row);
    }

    /// Idle rows ([0]) are byte-identical in both the pre-scoped-tables and
    /// the composite-watermark shape — no format change touches a table that
    /// was never mid-migration.
    #[test]
    fn schema_version_idle_row_bytes_are_unchanged_by_the_composite_watermark() {
        let row = SchemaVersion {
            id: schema_version_id("Invoice"),
            table: "Invoice".to_string(),
            version: 1,
            fingerprint: 0xdead_beef,
            migrating_through: None,
            migrating_to: None,
        };
        let mut bytes = Vec::new();
        row.encode_row(&mut bytes);
        // id (Invoice's schema_version_id, 8 bytes) + "Invoice" (4-byte len
        // + 7 bytes) + version (4) + fingerprint (8) + migrating_through
        // tag (1, = 0) + migrating_to tag (1, = 0).
        assert_eq!(bytes[bytes.len() - 2..], [0, 0]);
        assert_eq!(SchemaVersion::decode_row(&bytes).unwrap(), row);
    }

    /// A mid-migration row written by a binary before scoped tables (a bare
    /// `id: u64` watermark) is refused by name, not misdecoded as a composite
    /// `(scope, id)` — the length-based discriminator in `decode_row`. Literal
    /// bytes, not a round trip through the current encoder (which can no
    /// longer produce this shape).
    #[test]
    fn an_old_shape_mid_migration_row_is_refused_by_name() {
        let mut bytes = Vec::new();
        schema_version_id("Invoice").encode(&mut bytes);
        "Invoice".to_string().encode(&mut bytes);
        1u32.encode(&mut bytes); // version
        0xdead_beefu64.encode(&mut bytes); // fingerprint
        bytes.push(1); // migrating_through tag: Some
        41u64.encode(&mut bytes); // the OLD shape: a bare id, no scope
        Some(3u32).encode(&mut bytes); // migrating_to
        let err = SchemaVersion::decode_row(&bytes).unwrap_err();
        assert!(
            err.to_string()
                .contains("written mid-migration by a binary before scoped tables"),
            "{err}"
        );
        assert!(err.to_string().contains("Invoice"), "{err}");
    }

    #[test]
    fn fingerprint_matches_refuses_only_a_real_mismatch() {
        assert!(fingerprint_matches(Some(0x1111), 0x1111));
        assert!(!fingerprint_matches(Some(0x1111), 0x2222));
        assert!(fingerprint_matches(None, 0x1111));
    }

    // Hand-written two-version toy chain — exactly what #[row_shape]/
    // #[table] generate, written by hand (core cannot use its own macros).
    struct WidgetV1 {
        count: u32,
        id: u64,
    }
    impl RowShape for WidgetV1 {
        const VERSION: u32 = 1;
        fn row_id(&self) -> u64 {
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
                id: u64::decode(input)?,
            })
        }
    }
    struct Widget {
        count: u32,
        id: u64,
        label: String,
    }
    impl RowShape for Widget {
        const VERSION: u32 = 2;
        fn row_id(&self) -> u64 {
            self.id
        }
        fn encode_row(&self, out: &mut Vec<u8>) {
            self.count.encode(out);
            self.id.encode(out);
            self.label.encode(out);
        }
        fn decode_row(bytes: &[u8]) -> io::Result<Widget> {
            let input = &mut &bytes[..];
            Ok(Widget {
                count: u32::decode(input)?,
                id: u64::decode(input)?,
                label: String::decode(input)?,
            })
        }
    }
    impl TableMigration for Widget {
        type Prev = WidgetV1;
        fn migrate(prev: WidgetV1) -> Result<Widget, MigrationError> {
            Ok(Widget {
                id: if prev.count == 13 { 13 } else { prev.id },
                count: prev.count,
                label: "unlabeled".to_string(),
            })
        }
    }

    fn v1(count: u32, id: u64) -> Vec<u8> {
        let mut bytes = Vec::new();
        WidgetV1 { count, id }.encode_row(&mut bytes);
        bytes
    }

    #[test]
    fn migration_step_fn_decodes_migrates_reencodes() {
        let old = v1(7, 4);
        assert_eq!(prev_row_id::<Widget>(&old).unwrap(), 4);
        let widget = Widget::decode_row(&migration_step_fn::<Widget>(4, &old).unwrap()).unwrap();
        assert_eq!(
            (widget.count, widget.id, widget.label.as_str()),
            (7, 4, "unlabeled")
        );
    }

    #[test]
    fn migration_step_fn_surfaces_decode_failure() {
        let err = migration_step_fn::<Widget>(4, &[]).unwrap_err();
        assert!(matches!(err, MigrationError::Decode(_)), "{err:?}");
    }

    /// The rewritten row goes back under the key it had, undecoded.
    #[test]
    fn a_row_whose_id_is_not_its_key_is_refused_before_the_step_and_after_it() {
        let why = |id, row: &[u8]| {
            migration_step_fn::<Widget>(id, row)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            why(4, &v1(7, 500)),
            "read as version 1, its bytes are row 500's. Fix: give that version's #[row_shape] \
             the fields the table had then, in the same order. If it has them, a charpente \
             before 0.9.0 misplaced the row: CHANGELOG.md says under 0.9.0 how to move it"
        );
        assert_eq!(
            why(4, &v1(13, 4)),
            "its migration to version 2 makes it row 13, and a migration keeps every row's id. \
             Fix: build the new row's id from the old one's, Id::from_raw(prev.id.raw())"
        );
    }
}
