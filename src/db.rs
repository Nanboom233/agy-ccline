//! Reads session planner rows and checkpoints from SQLite databases without writes.
//!
//! Provides read-only and conditional immutable-mode access to `steps` tables, decodes
//! protobuf metadata for token usage and timestamps, and classifies `SQLITE_BUSY` errors
//! so callers can keep existing bridge state.
use rusqlite::{Connection, ErrorCode, OpenFlags, Result};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

#[derive(Default)]
pub(crate) struct StepMetadata {
    /// Created, viewable, and finished times in Unix milliseconds.
    pub(crate) timestamps_ms: [Option<i64>; 3],
    /// Input, output, cached, thinking, and response token counts.
    pub(crate) usage: [u64; 5],
}

pub(crate) struct Step {
    /// `true` for planner rows, `false` for checkpoints.
    pub(crate) planner: bool,
    /// Planner status is `3` or `8`. Checkpoints use `0`.
    pub(crate) status: i64,
    pub(crate) metadata: Option<StepMetadata>,
}

/// Returns metadata for a regular file, `None` when absent, or `InvalidPath` for non-regular entries.
fn inspect_file(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(rusqlite::Error::InvalidPath(path.to_path_buf())),
    }
}

/// Builds a `?immutable=1` SQLite file URI, normalizing Windows paths and encoding literal Unix backslashes as `%5C`.
fn build_immutable_sqlite_uri(path: &Path) -> Option<String> {
    let absolute = std::path::absolute(path).ok()?;
    let raw = absolute.to_str()?;
    #[cfg(windows)]
    let normalized = if raw.starts_with(r"\\?\UNC\") || raw.starts_with("//?/UNC/") {
        format!("//{}", raw[8..].replace('\\', "/"))
    } else if raw.starts_with(r"\\?\") || raw.starts_with("//?/") {
        raw[4..].replace('\\', "/")
    } else {
        raw.replace('\\', "/")
    };
    #[cfg(not(windows))]
    let normalized = raw;
    let mut encoded = String::with_capacity(normalized.len());
    for byte in normalized.bytes() {
        if byte.is_ascii_alphanumeric() || b"/:._~-".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write;
            write!(&mut encoded, "%{byte:02X}").ok()?;
        }
    }
    let prefix = match normalized.as_bytes() {
        [b'/', b'/', ..] => "file://",
        [b'/', ..] => "file:",
        _ => "file:///",
    };
    Some(format!("{prefix}{encoded}?immutable=1"))
}

/// Reads one unsigned LEB128 varint, rejecting truncation and tenth bytes above `1`.
fn decode_varint(cursor: &mut &[u8]) -> Option<u64> {
    let mut value = 0;
    for shift in (0..70).step_by(7) {
        let (&byte, rest) = cursor.split_first()?;
        *cursor = rest;
        value |= u64::from(byte & 0x7f).checked_mul(1 << shift)?;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Decodes one protobuf field for wire types `0`, `1`, `2`, and `5`, borrowing wire-type `2` slices from `cursor`.
fn decode_proto_field<'a>(cursor: &mut &'a [u8]) -> Option<(u64, u8, u64, &'a [u8])> {
    let key = decode_varint(cursor)?;
    (key >> 3 != 0).then_some(())?;
    let wire_type = (key & 7) as u8;
    let mut number = 0;
    let mut bytes = &[][..];
    match wire_type {
        0 => number = decode_varint(cursor)?,
        1 | 5 => *cursor = cursor.get(if wire_type == 1 { 8 } else { 4 }..)?,
        2 => {
            let length = usize::try_from(decode_varint(cursor)?).ok()?;
            bytes = cursor.get(..length)?;
            *cursor = cursor.get(length..)?;
        }
        _ => return None,
    }
    Some((key >> 3, wire_type, number, bytes))
}

/// Decodes `CortexStepMetadata` timestamp fields `1`, `6`, `7` and usage field `9` without copying `blob`.
fn decode_step_metadata(mut blob: &[u8]) -> Option<StepMetadata> {
    let mut metadata = StepMetadata::default();
    while !blob.is_empty() {
        let (field_id, wire_type, _, mut bytes) = decode_proto_field(&mut blob)?;
        if wire_type != 2 || ![1, 6, 7, 9].contains(&field_id) {
            continue;
        }
        let mut values = [0; 11];
        while !bytes.is_empty() {
            let (field_id, wire_type, value, _) = decode_proto_field(&mut bytes)?;
            if wire_type == 0 {
                if let Some(slot) = values.get_mut(field_id as usize) {
                    *slot = value;
                }
            }
        }
        if field_id == 9 {
            metadata.usage = [values[2], values[3], values[5], values[9], values[10]];
        } else {
            let timestamp = i64::try_from(values[1])
                .ok()?
                .checked_mul(1000)?
                .checked_add(i64::try_from(values[2]).ok()? / 1_000_000)?;
            let index = match field_id {
                1 => 0,
                id => id as usize - 5,
            };
            metadata.timestamps_ms[index] = Some(timestamp);
        }
    }
    Some(metadata)
}

/// Checks whether `error` is `SQLITE_BUSY` or `SQLITE_LOCKED`.
pub(crate) fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// Streams planner rows and checkpoints in `idx` order into a caller accumulator.
///
/// The initial read uses immutable mode only when no WAL file exists. When a non-busy read
/// fails against a zero-byte WAL snapshot, retries immutably only after confirming the WAL
/// still reads empty, calling `init` fresh so retries never leak partial state. Returns
/// `Ok(None)` when both database and WAL files are absent.
pub(crate) fn fold_session_steps<T>(
    path: &Path,
    wal_path: &Path,
    init: impl Fn(i64) -> T,
    mut fold: impl FnMut(&mut T, Step),
) -> Result<Option<T>> {
    let db_metadata = inspect_file(path)?;
    let wal_metadata = inspect_file(wal_path)?;
    if db_metadata.is_none() && wal_metadata.is_none() {
        return Ok(None);
    }
    let db_metadata =
        db_metadata.ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    let modified_ms = [&db_metadata]
        .into_iter()
        .chain(wal_metadata.as_ref())
        .filter_map(|metadata| metadata.modified().ok())
        .filter_map(|time| time.duration_since(UNIX_EPOCH).ok())
        .max()
        .and_then(|time| i64::try_from(time.as_millis()).ok())
        .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;

    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read = |immutable: bool, fold: &mut dyn FnMut(&mut T, Step)| -> Result<T> {
        let connection = if immutable {
            let uri = build_immutable_sqlite_uri(path)
                .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
            Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)?
        } else {
            Connection::open_with_flags(path, flags)?
        };
        connection.busy_timeout(Duration::ZERO)?;
        // Memory-map up to 1 GiB to avoid per-page pread syscalls. SQLite clamps the
        // value on unsupported systems and never fails here, but stay tolerant anyway.
        connection
            .query_row("PRAGMA mmap_size = 1073741824", [], |_| Ok(()))
            .ok();
        // Select step_type 15 planners with status 3 or 8 and step_type 23 checkpoints.
        // CASE limits decoded metadata to 1 MiB without dropping NULL or oversized planner rows.
        // Keep these rows so completed turns still clear the latest-miss marker.
        // UNION ALL uses index merge order instead of a temporary B-tree sort.
        let mut statement = connection.prepare(
            "SELECT idx, step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END FROM steps WHERE step_type = 15 AND status IN (3, 8) UNION ALL SELECT idx, step_type, status, NULL FROM steps WHERE step_type = 23 ORDER BY idx",
        )?;
        let mut rows = statement.query([])?;
        let mut accumulator = init(modified_ms);
        while let Some(row) = rows.next()? {
            let planner = row.get::<_, i64>(1)? == 15;
            let step = Step {
                planner,
                status: if planner { row.get(2)? } else { 0 },
                metadata: if planner {
                    row.get_ref(3)?
                        .as_blob()
                        .ok()
                        .and_then(decode_step_metadata)
                } else {
                    None
                },
            };
            fold(&mut accumulator, step);
        }
        Ok(accumulator)
    };

    let result = read(wal_metadata.is_none(), &mut fold);
    let accumulator = match result {
        Err(error)
            if wal_metadata
                .as_ref()
                .is_some_and(|metadata| metadata.len() == 0)
                && !is_sqlite_busy(&error) =>
        {
            // An immutable retry must not hide a WAL that became nonempty or unreadable.
            // The initial inspect_file snapshot requires metadata.is_file() before this .db-wal File::open.
            let mut wal = fs::File::open(wal_path)
                .map_err(|_| rusqlite::Error::InvalidPath(wal_path.to_path_buf()))?;
            let mut byte = [0];
            match wal.read(&mut byte) {
                Ok(0) => read(true, &mut fold)?,
                _ => return Err(error),
            }
        }
        result => result?,
    };
    Ok(Some(accumulator))
}
