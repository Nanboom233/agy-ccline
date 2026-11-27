use rusqlite::{Connection, ErrorCode, OpenFlags, Result};
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

// Decoded timestamps and usage counters from one planner metadata blob.
#[derive(Default)]
pub(crate) struct StepMetadata {
    // Created, viewable, and finished times in Unix milliseconds.
    pub(crate) timestamps_ms: [Option<i64>; 3],
    // Input, output, cached, thinking, and response token counts.
    pub(crate) usage: [u64; 5],
}

// An ordered planner row or checkpoint, including rows without usable metadata.
pub(crate) struct Step {
    pub(crate) planner: bool,
    // Planner status is 3 or 8. Checkpoints use zero.
    pub(crate) status: i64,
    pub(crate) metadata: Option<StepMetadata>,
}

// One read-only scan and the latest database or WAL modification time in Unix milliseconds.
pub(crate) struct SessionData {
    pub(crate) modified_ms: i64,
    pub(crate) steps: Vec<Step>,
}

// Require metadata.is_file() to reject an existing FIFO or device node before database or WAL access.
fn inspect_file(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(rusqlite::Error::InvalidPath(path.to_path_buf())),
    }
}

// Build an immutable SQLite file URI from a relative or absolute UTF-8 path.
// Normalize Windows paths. Encode literal Unix backslashes as %5C.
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

// Read one unsigned LEB128 value from the byte cursor.
// Reject truncated values and any tenth byte greater than one.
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

// Decode one protobuf field across wire types 0, 1, 2, and 5 without an allocation.
// Reject field zero and truncated data.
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

// The blob uses the CortexStepMetadata message format.
// Read the byte slice directly without a buffer copy.
// Decode timestamp fields 1, 6, and 7 and usage field 9.
// Return None for malformed protobuf data or timestamp overflow.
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
            let timestamp = (values[1] as i64)
                .checked_mul(1000)?
                .checked_add(values[2] as i64 / 1_000_000)?;
            let index = match field_id {
                1 => 0,
                id => id as usize - 5,
            };
            metadata.timestamps_ms[index] = Some(timestamp);
        }
    }
    Some(metadata)
}

// Identify SQLITE_BUSY and SQLITE_LOCKED so callers can preserve the existing bridge.
pub(crate) fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

// Read planner rows and checkpoints in index order, without database writes or lock waits.
// Return None only when both database files are absent.
// Use immutable mode when no WAL exists.
// After a non-busy failure with an empty WAL snapshot, retry immutably only if the WAL opens and still reads empty.
// Get modification times from the same file metadata snapshots.
pub(crate) fn read_session_database(path: &Path, wal_path: &Path) -> Result<Option<SessionData>> {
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
        .try_fold(Duration::ZERO, |latest, metadata| {
            Some(latest.max(metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?))
        })
        .and_then(|time| i64::try_from(time.as_millis()).ok())
        .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read = |immutable| -> Result<Vec<Step>> {
        let connection = if immutable {
            let uri = build_immutable_sqlite_uri(path)
                .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
            Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)?
        } else {
            Connection::open_with_flags(path, flags)?
        };
        connection.busy_timeout(Duration::ZERO)?;
        // Select step_type 15 planners with status 3 or 8 and step_type 23 checkpoints.
        // CASE limits decoded metadata to 1 MiB without dropping NULL or oversized planner rows.
        // Keep these rows so completed turns still clear the latest-miss marker.
        let mut statement = connection.prepare(
            "SELECT idx, step_type, status, CASE WHEN step_type = 15 AND length(metadata) <= 1048576 THEN metadata END FROM steps WHERE ((step_type = 15 AND status IN (3, 8)) OR step_type = 23) ORDER BY idx",
        )?;
        let rows = statement.query_map([], |row| {
            let planner = row.get::<_, i64>(1)? == 15;
            Ok(Step {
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
            })
        })?;
        rows.collect()
    };
    let result = read(wal_metadata.is_none());
    let steps = match result {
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
                Ok(0) => read(true)?,
                _ => return Err(error),
            }
        }
        result => result?,
    };
    Ok(Some(SessionData { modified_ms, steps }))
}
