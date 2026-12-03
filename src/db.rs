//! Read-only SQLite access and protobuf decoding for session steps and context breakdowns.
use rusqlite::blob::Blob;
use rusqlite::{Connection, DatabaseName, ErrorCode, OpenFlags, Result};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

const BREAKDOWN_INLINE_LIMIT: i64 = 2_097_152;
const CHAT_START_LIMIT: usize = 1_048_576;
/// Maximum protobuf field headers scanned per blob.
const BLOB_HEADER_LIMIT: usize = 16_384;

#[derive(Default)]
pub(crate) struct ContextBreakdown {
    pub(crate) estimated_tokens_used: Option<u64>,
    pub(crate) max_context_tokens: Option<u64>,
    /// `[system_prompt, system_tools, memory_files, mcp_tools, skills, custom_agents, messages]`.
    pub(crate) categories: [u64; 7],
}

#[derive(Default)]
pub(crate) struct StepMetadata {
    /// `[created_ms, viewable_ms, finished_ms]` in Unix milliseconds.
    pub(crate) timestamps_ms: [Option<i64>; 3],
    /// `[input, output, cached, thinking, response]` token counts.
    pub(crate) usage: [u64; 5],
}

/// Classifies SQLite step rows for metrics.
#[derive(Clone, Copy)]
pub(crate) enum StepKind {
    /// Completed planner step.
    Done,
    /// Running planner step.
    Running,
    /// Planner step with a cleared, canceled, or error status.
    Partial,
    /// Checkpoint step.
    Checkpoint,
}

/// Decoded SQLite step row.
pub(crate) struct Step {
    pub(crate) kind: StepKind,
    /// `None` when the metadata blob is absent, exceeds 1 MiB, or fails to decode.
    pub(crate) metadata: Option<StepMetadata>,
}

fn inspect_file(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(rusqlite::Error::InvalidPath(path.to_path_buf())),
    }
}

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

fn decode_timestamp(mut bytes: &[u8]) -> Option<i64> {
    let mut seconds = 0;
    let mut nanos = 0;
    while !bytes.is_empty() {
        let (id, wire, value, _) = decode_proto_field(&mut bytes)?;
        match (id, wire) {
            (1, 0) => seconds = value,
            (2, 0) => nanos = value,
            _ => {}
        }
    }
    i64::try_from(seconds)
        .ok()?
        .checked_mul(1000)?
        .checked_add(i64::try_from(nanos).ok()? / 1_000_000)
}

/// Decodes usage tags `2`, `3`, `5`, `9`, and `10` into `[input, output, cached, thinking, response]`.
fn decode_usage(mut bytes: &[u8], usage: &mut [u64; 5]) -> Option<()> {
    while !bytes.is_empty() {
        let (id, wire, value, _) = decode_proto_field(&mut bytes)?;
        let slot = match (id, wire) {
            (2, 0) => 0,
            (3, 0) => 1,
            (5, 0) => 2,
            (9, 0) => 3,
            (10, 0) => 4,
            _ => continue,
        };
        if value > 0 {
            usage[slot] = value;
        }
    }
    Some(())
}

/// Decodes `CortexStepMetadata` timestamps and token usage.
///
/// Wire tags: timestamps `1`, `6`, `7` (`1` seconds, `2` nanoseconds);
/// usage `f9` or fallback `f28.f2` (`2` input, `3` output, `5` cached, `9` thinking, `10` response).
fn decode_step_metadata(mut blob: &[u8]) -> Option<StepMetadata> {
    let mut metadata = StepMetadata::default();
    let mut fallback_usage = [0; 5];
    while !blob.is_empty() {
        let (field_id, wire_type, _, bytes) = decode_proto_field(&mut blob)?;
        match (field_id, wire_type) {
            (1, 2) | (6, 2) | (7, 2) => {
                let index = match field_id {
                    1 => 0,
                    6 => 1,
                    _ => 2,
                };
                if let Some(timestamp) = decode_timestamp(bytes) {
                    metadata.timestamps_ms[index] = Some(timestamp);
                }
            }
            (9, 2) => {
                decode_usage(bytes, &mut metadata.usage)?;
            }
            (28, 2) => {
                let mut container = bytes;
                while !container.is_empty() {
                    let (nested_id, nested_wire, _, nested) = decode_proto_field(&mut container)?;
                    if (nested_id, nested_wire) == (2, 2) {
                        decode_usage(nested, &mut fallback_usage)?;
                    }
                }
            }
            _ => {}
        }
    }
    if metadata.usage == [0; 5] {
        metadata.usage = fallback_usage;
    }
    Some(metadata)
}

/// Decodes `ContextWindowMetadata` (`f10`) inside `ChatStartMetadata` (`f9`).
///
/// Wire tags: `1` used tokens, `4` maximum tokens, `3 -> 1 -> (2 category, 4 tokens)`.
/// Categories `0` and `1` map to slot `0`; `2..=7` map to slots `1..=6`.
fn decode_chat_start_metadata(mut blob: &[u8]) -> Option<ContextBreakdown> {
    let mut breakdown = ContextBreakdown::default();
    while !blob.is_empty() {
        let (field_id, wire_type, _, mut context_bytes) = decode_proto_field(&mut blob)?;
        if field_id != 10 || wire_type != 2 {
            continue;
        }
        while !context_bytes.is_empty() {
            let (id, wire, value, mut bytes) = decode_proto_field(&mut context_bytes)?;
            match (id, wire) {
                (1, 0) if value > 0 => breakdown.estimated_tokens_used = Some(value),
                (4, 0) if value > 0 => breakdown.max_context_tokens = Some(value),
                _ => {}
            }
            if id != 3 || wire != 2 {
                continue;
            }
            while !bytes.is_empty() {
                let (entry_id, entry_wire, _, mut entry) = decode_proto_field(&mut bytes)?;
                if entry_id != 1 || entry_wire != 2 {
                    continue;
                }
                let mut category = 0;
                let mut tokens = 0;
                while !entry.is_empty() {
                    let (k, w, v, _) = decode_proto_field(&mut entry)?;
                    match (k, w) {
                        (2, 0) => category = v,
                        (4, 0) => tokens = v,
                        _ => {}
                    }
                }
                let slot = match category {
                    0 | 1 => Some(0),
                    2..=7 => Some(category as usize - 1),
                    _ => None,
                };
                if let Some(slot) = slot {
                    breakdown.categories[slot] = breakdown.categories[slot].saturating_add(tokens);
                }
            }
        }
    }
    (breakdown.estimated_tokens_used.is_some()
        || breakdown.max_context_tokens.is_some()
        || breakdown.categories.iter().any(|&tokens| tokens > 0))
    .then_some(breakdown)
}

fn find_blob_field(
    blob: &Blob<'_>,
    mut offset: usize,
    end: usize,
    target_field: u64,
    remaining_fields: &mut usize,
) -> Option<(usize, usize)> {
    // Two 10-byte varints (tag plus length or value) fit in 24 bytes.
    let mut header = [0u8; 24];
    while offset < end {
        if *remaining_fields == 0 {
            return None;
        }
        *remaining_fields -= 1;

        let window = (end - offset).min(header.len());
        let read = blob.read_at(&mut header[..window], offset).ok()?;
        if read == 0 {
            return None;
        }
        let mut cursor = &header[..read];
        let key = decode_varint(&mut cursor)?;
        let field_id = key >> 3;
        if field_id == 0 {
            return None;
        }
        let wire_type = (key & 7) as u8;
        match wire_type {
            0 => {
                decode_varint(&mut cursor)?;
                offset = offset.checked_add(read - cursor.len())?;
            }
            1 | 5 => {
                let fixed_len = if wire_type == 1 { 8 } else { 4 };
                offset = offset
                    .checked_add(read - cursor.len())?
                    .checked_add(fixed_len)?;
            }
            2 => {
                let payload_len = usize::try_from(decode_varint(&mut cursor)?).ok()?;
                let payload_start = offset.checked_add(read - cursor.len())?;
                let payload_end = payload_start.checked_add(payload_len)?;
                if payload_end > end {
                    return None;
                }
                if field_id == target_field {
                    return Some((payload_start, payload_len));
                }
                offset = payload_end;
            }
            _ => return None,
        }
        if offset > end {
            return None;
        }
    }
    None
}

/// Reads `gen_metadata` wire path `1 -> 9` inline (`<= 2 MiB`) or with `blob_open`.
fn read_context_breakdown(connection: &Connection) -> Option<ContextBreakdown> {
    let mut statement = connection
        .prepare(
            "SELECT rowid, length(data), CASE WHEN length(data) <= ?1 THEN data END FROM gen_metadata ORDER BY idx DESC LIMIT 1",
        )
        .ok()?;
    let mut rows = statement.query([BREAKDOWN_INLINE_LIMIT]).ok()?;
    let row = rows.next().ok()??;
    let rowid: i64 = row.get(0).ok()?;
    let data_len: i64 = row.get::<_, Option<i64>>(1).ok()??;
    if data_len <= 0 {
        return None;
    }
    if data_len <= BREAKDOWN_INLINE_LIMIT {
        let mut slice = row.get_ref(2).ok()?.as_blob().ok()?;
        while !slice.is_empty() {
            let (field_id, wire_type, _, mut model_bytes) = decode_proto_field(&mut slice)?;
            if field_id != 1 || wire_type != 2 {
                continue;
            }
            while !model_bytes.is_empty() {
                let (inner_id, inner_wire, _, start_bytes) = decode_proto_field(&mut model_bytes)?;
                if inner_id == 9 && inner_wire == 2 {
                    return decode_chat_start_metadata(start_bytes);
                }
            }
            return None;
        }
        return None;
    }
    drop(rows);
    drop(statement);
    let blob = connection
        .blob_open(DatabaseName::Main, "gen_metadata", "data", rowid, true)
        .ok()?;
    let mut remaining_fields = BLOB_HEADER_LIMIT;
    let (f1_start, f1_len) = find_blob_field(&blob, 0, blob.len(), 1, &mut remaining_fields)?;
    let f1_end = f1_start.checked_add(f1_len)?;
    let (f9_start, f9_len) = find_blob_field(&blob, f1_start, f1_end, 9, &mut remaining_fields)?;
    if f9_len > CHAT_START_LIMIT {
        return None;
    }
    let mut f9_buf = vec![0u8; f9_len];
    blob.read_at_exact(&mut f9_buf, f9_start).ok()?;
    decode_chat_start_metadata(&f9_buf)
}

/// Matches `SQLITE_BUSY` and `SQLITE_LOCKED`.
pub(crate) fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked)
    )
}

/// Streams [`Step`] rows in `idx` order and optionally reads [`ContextBreakdown`].
///
/// Uses `?immutable=1` initially only when no `-wal` file exists, and retries immutably after
/// a non-busy error only when an initially empty `-wal` still reads empty.
pub(crate) fn fold_session_steps<T>(
    path: &Path,
    read_breakdown: bool,
    init: impl Fn(i64) -> T,
    mut fold: impl FnMut(&mut T, Step),
) -> Result<Option<(T, Option<ContextBreakdown>)>> {
    let db_metadata = inspect_file(path)?;
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let wal_metadata = inspect_file(&wal_path)?;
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
    let read = |immutable: bool,
                fold: &mut dyn FnMut(&mut T, Step)|
     -> Result<(T, Option<ContextBreakdown>)> {
        let connection = if immutable {
            let uri = build_immutable_sqlite_uri(path)
                .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
            Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)?
        } else {
            Connection::open_with_flags(path, flags)?
        };
        connection.busy_timeout(Duration::ZERO)?;
        connection
            .query_row("PRAGMA mmap_size = 1073741824", [], |_| Ok(()))
            .ok();
        let mut accumulator = init(modified_ms);
        {
            let mut statement = connection.prepare(
                "SELECT step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END FROM steps WHERE (step_type = 15 AND status IN (3, 5, 6, 7, 8)) OR step_type = 23 ORDER BY idx",
            )?;
            let mut rows = statement.query([])?;
            while let Some(row) = rows.next()? {
                let step_type = row.get::<_, i64>(0)?;
                let status = row.get::<_, i64>(1)?;
                let kind = match (step_type, status) {
                    (15, 3) => StepKind::Done,
                    (15, 8) => StepKind::Running,
                    (15, _) => StepKind::Partial,
                    (23, _) => StepKind::Checkpoint,
                    _ => continue,
                };
                let step = Step {
                    kind,
                    metadata: row
                        .get_ref(2)?
                        .as_blob()
                        .ok()
                        .and_then(decode_step_metadata),
                };
                fold(&mut accumulator, step);
            }
        }
        let breakdown = read_breakdown
            .then(|| read_context_breakdown(&connection))
            .flatten();
        Ok((accumulator, breakdown))
    };

    let result = read(wal_metadata.is_none(), &mut fold);
    let output = match result {
        Err(error)
            if wal_metadata
                .as_ref()
                .is_some_and(|metadata| metadata.len() == 0)
                && !is_sqlite_busy(&error) =>
        {
            let mut wal = fs::File::open(&wal_path)
                .map_err(|_| rusqlite::Error::InvalidPath(wal_path.to_path_buf()))?;
            let mut byte = [0];
            match wal.read(&mut byte) {
                Ok(0) => read(true, &mut fold)?,
                _ => return Err(error),
            }
        }
        result => result?,
    };
    Ok(Some(output))
}
