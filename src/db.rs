//! Read-only SQLite access and shared protobuf decoders for Antigravity sessions.
//!
//! Reads `steps` and `gen_metadata` rows from `<session_id>.db` without modifying files.
//! Exports low-level protobuf wire helpers reused by `src/pb/mod.rs` for `.pb` session files.
use rusqlite::{Connection, DatabaseName, ErrorCode, OpenFlags, Result};
use std::fs;
use std::io;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Largest `gen_metadata` blob read inline (2 MiB).
///
/// Larger blobs stream through `blob_open` so huge rows do not load into RAM.
const BREAKDOWN_INLINE_LIMIT: i64 = 2_097_152;
/// Largest chat-start metadata payload accepted (1 MiB).
const CHAT_START_LIMIT: usize = 1_048_576;
/// Maximum serialized protobuf byte length allowed for one step's metadata payload (1 MiB).
pub(crate) const STEP_METADATA_LIMIT: usize = 1_048_576;
/// Maximum protobuf field headers scanned per blob to bound malformed-data loops.
const BLOB_HEADER_LIMIT: usize = 16_384;

/// Token usage and category split for one context window.
#[derive(Default)]
pub(crate) struct ContextBreakdown {
    /// Estimated tokens in use.
    pub(crate) estimated_tokens_used: Option<u64>,
    /// Antigravity auto-compact token limit from generator metadata, when positive.
    pub(crate) max_context_tokens: Option<u64>,
    /// `[system_prompt, system_tools, memory_files, mcp_tools, skills, custom_agents, messages]`.
    pub(crate) categories: [u64; 7],
}

/// Timestamps, token usage, and running tool facts decoded from one step.
#[derive(Default)]
pub(crate) struct StepMetadata {
    /// `[created_ms, viewable_ms, finished_ms]` in Unix milliseconds.
    pub(crate) timestamps_ms: [Option<i64>; 3],
    /// `[input, output, cached, thinking, response]` token counts.
    pub(crate) usage: [u64; 5],
    /// Running tool name from step metadata field `4 -> 2`, populated only for [`StepKind::ToolRunning`].
    pub(crate) tool_name: Option<String>,
}

/// Classifies SQLite and protobuf steps for session metrics.
#[derive(Clone, Copy)]
pub(crate) enum StepKind {
    /// Marks a completed planner step.
    Done,
    /// Marks a running planner step.
    Running,
    /// Marks a planner or checkpoint step with a cleared, canceled, or error status.
    Partial,
    /// Marks a completed compaction checkpoint step.
    Checkpoint,
    /// Marks a running tool call step.
    ToolRunning,
}

/// Maps numeric `step_type` and `status` wire values to a [`StepKind`].
///
/// - `step_type = 15` marks planner turns (`3` completed, `8` generating, and `5..=7` cleared,
///   canceled, or failed).
/// - `step_type = 23` marks checkpoints: only `status = 3` completes history compaction and
///   invalidates the cached prompt prefix.
/// - `step_type = 23` with `status = 5..=7` marks cleared anchor snapshots (`5`) or aborted
///   compactions (`6..=7`) that leave history and cache prefixes intact. They map to
///   [`StepKind::Partial`] so `session_used` counts their tokens without resetting cache-miss state
///   or incrementing `expected_rebuilds`.
/// - `status = 2` on any other `step_type` marks a running tool call.
pub(crate) fn classify_step(step_type: u64, status: u64) -> Option<StepKind> {
    match (step_type, status) {
        (15, 3) => Some(StepKind::Done),
        (15, 8) => Some(StepKind::Running),
        (15 | 23, 5..=7) => Some(StepKind::Partial),
        (23, 3) => Some(StepKind::Checkpoint),
        (step_type, 2) if step_type != 15 && step_type != 23 => Some(StepKind::ToolRunning),
        _ => None,
    }
}

/// Decoded session step from SQLite or a `.pb` file.
pub(crate) struct Step {
    /// Classified step kind.
    pub(crate) kind: StepKind,
    /// `None` when the metadata blob is absent, exceeds 1 MiB, or fails to decode.
    pub(crate) metadata: Option<StepMetadata>,
}
fn build_immutable_sqlite_uri(path: &Path) -> Option<String> {
    // Strip Windows verbatim prefixes and percent-encode special bytes so SQLite accepts file:...?immutable=1 URIs.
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

/// Reads one unsigned 64-bit protobuf varint (at most 10 bytes) and advances `cursor`.
pub(crate) fn decode_varint(cursor: &mut &[u8]) -> Option<u64> {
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

/// Decodes one protobuf field from `cursor` without copying into `(field_number, wire_type, varint_value, payload_bytes)`.
pub(crate) fn decode_proto_field<'a>(cursor: &mut &'a [u8]) -> Option<(u64, u8, u64, &'a [u8])> {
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

/// Merges one step-metadata protobuf span (`blob`) into `metadata`.
///
/// Reads `[created, viewable, finished]` timestamps from fields `1`, `6`, and `7`, and primary token usage from field `9`.
/// Writes retry usage from field `28 -> 2` into `fallback_usage` so callers apply it when primary usage is zero.
/// Reads a running tool name from field `4 -> 2` only when `decode_tool_name` is true.
pub(crate) fn decode_step_metadata_into(
    mut blob: &[u8],
    metadata: &mut StepMetadata,
    fallback_usage: &mut [u64; 5],
    decode_tool_name: bool,
) -> Option<()> {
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
            (4, 2) if decode_tool_name => {
                let mut tool = bytes;
                while !tool.is_empty() {
                    let (tool_id, tool_wire, _, name) = decode_proto_field(&mut tool)?;
                    if (tool_id, tool_wire) == (2, 2) {
                        if let Ok(name) = std::str::from_utf8(name) {
                            if !name.is_empty() {
                                metadata.tool_name = Some(name.to_owned());
                            }
                        }
                    }
                }
            }
            (28, 2) => {
                let mut container = bytes;
                while !container.is_empty() {
                    let (nested_id, nested_wire, _, nested) = decode_proto_field(&mut container)?;
                    if (nested_id, nested_wire) == (2, 2) {
                        decode_usage(nested, fallback_usage)?;
                    }
                }
            }
            _ => {}
        }
    }
    Some(())
}

/// Decodes context-window usage from field `10` inside a `ChatStartMetadata` message.
///
/// Reads `estimated_tokens_used` (field `1`), `max_context_tokens` (field `4`), and category entries (`3 -> 1 -> {2, 4}`).
/// Collapses categories `0..=1` into slot `0` and maps `2..=7` into slots `1..=6`.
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

/// One protobuf field header with its payload position and next field offset.
pub(crate) struct ProtoHeader {
    /// Field number (`key >> 3`).
    pub(crate) field: u64,
    /// Wire type (`key & 7`).
    pub(crate) wire: u8,
    /// Varint value for wire type `0`.
    pub(crate) value: u64,
    /// Byte offset of the payload in the `read_at` stream.
    pub(crate) payload_start: u64,
    /// Payload length in bytes (`0` for varint wire type `0`).
    pub(crate) payload_len: u64,
    /// Byte offset of the following field in the `read_at` stream.
    pub(crate) next: u64,
}

/// Reads one protobuf field header at `offset` within `end`.
///
/// Malformed or out-of-bounds headers yield `Ok(None)`.
/// A `read_at` failure yields `Err`.
pub(crate) fn read_proto_header_at(
    read_at: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    offset: u64,
    end: u64,
) -> io::Result<Option<ProtoHeader>> {
    if offset >= end {
        return Ok(None);
    }
    // 24 bytes covers the longest protobuf key varint (10 B) plus length varint (10 B).
    let window = match usize::try_from((end - offset).min(24)) {
        Ok(window) => window,
        Err(_) => return Ok(None),
    };
    let mut header = [0u8; 24];
    let read = read_at(offset, &mut header[..window])?;
    if read == 0 || read > window {
        return Ok(None);
    }
    let parsed = (|| {
        let mut cursor = &header[..read];
        let key = decode_varint(&mut cursor)?;
        let field = key >> 3;
        if field == 0 {
            return None;
        }
        let wire = (key & 7) as u8;
        let (value, payload_len) = match wire {
            0 => (decode_varint(&mut cursor)?, 0),
            1 => (0, 8),
            2 => (0, decode_varint(&mut cursor)?),
            5 => (0, 4),
            _ => return None,
        };
        let header_len = u64::try_from(read - cursor.len()).ok()?;
        let payload_start = offset.checked_add(header_len)?;
        let next = payload_start.checked_add(payload_len)?;
        if next > end {
            return None;
        }
        Some(ProtoHeader {
            field,
            wire,
            value,
            payload_start,
            payload_len,
            next,
        })
    })();
    Ok(parsed)
}

fn find_field_at(
    read_at: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    mut offset: u64,
    end: u64,
    target_field: u64,
    remaining_fields: &mut usize,
) -> io::Result<Option<(u64, u64)>> {
    while offset < end {
        if *remaining_fields == 0 {
            return Ok(None);
        }
        *remaining_fields -= 1;
        let Some(header) = read_proto_header_at(read_at, offset, end)? else {
            return Ok(None);
        };
        if header.field == target_field && header.wire == 2 {
            return Ok(Some((header.payload_start, header.payload_len)));
        }
        offset = header.next;
    }
    Ok(None)
}

/// Fills `dst` from `read_at` starting at `offset`.
///
/// Short reads and offset overflows produce `Ok(None)` instead of an error.
pub(crate) fn read_exact_at(
    read_at: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    mut offset: u64,
    dst: &mut [u8],
) -> io::Result<Option<()>> {
    let mut written = 0;
    while written < dst.len() {
        let read = read_at(offset, &mut dst[written..])?;
        if read == 0 || read > dst.len() - written {
            return Ok(None);
        }
        written += read;
        let Some(next) = offset.checked_add(read as u64) else {
            return Ok(None);
        };
        offset = next;
    }
    Ok(Some(()))
}

/// Reads a [`ContextBreakdown`] from field `1` (chat model) -> field `9` (`ChatStartMetadata`) within `[start, end)`.
pub(crate) fn read_context_breakdown_at(
    read_at: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    start: u64,
    end: u64,
) -> io::Result<Option<ContextBreakdown>> {
    let mut remaining_fields = BLOB_HEADER_LIMIT;
    let Some((f1_start, f1_len)) = find_field_at(read_at, start, end, 1, &mut remaining_fields)?
    else {
        return Ok(None);
    };
    let Some(f1_end) = f1_start.checked_add(f1_len) else {
        return Ok(None);
    };
    let Some((f9_start, f9_len)) =
        find_field_at(read_at, f1_start, f1_end, 9, &mut remaining_fields)?
    else {
        return Ok(None);
    };
    if f9_len > CHAT_START_LIMIT as u64 {
        return Ok(None);
    }
    let Some(len) = usize::try_from(f9_len).ok() else {
        return Ok(None);
    };
    let mut f9_buf = vec![0u8; len];
    if read_exact_at(read_at, f9_start, &mut f9_buf)?.is_none() {
        return Ok(None);
    }
    Ok(decode_chat_start_metadata(&f9_buf))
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
        let slice = row.get_ref(2).ok()?.as_blob().ok()?;
        let len = u64::try_from(slice.len()).ok()?;
        let mut read_at = |offset: u64, bytes: &mut [u8]| -> io::Result<usize> {
            let start = usize::try_from(offset).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "gen_metadata blob offset overflows usize",
                )
            })?;
            let end = start.checked_add(bytes.len()).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "gen_metadata blob range overflow",
                )
            })?;
            let part = slice.get(start..end).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "gen_metadata blob range exceeds payload",
                )
            })?;
            bytes.copy_from_slice(part);
            Ok(part.len())
        };
        return read_context_breakdown_at(&mut read_at, 0, len)
            .ok()
            .flatten();
    }
    // Drop active query borrows on the connection before opening a raw BLOB handle.
    drop(rows);
    drop(statement);
    let blob = connection
        .blob_open(DatabaseName::Main, "gen_metadata", "data", rowid, true)
        .ok()?;
    let blob_len = u64::try_from(blob.len()).ok()?;
    let mut read_at = |offset: u64, bytes: &mut [u8]| -> io::Result<usize> {
        let offset = usize::try_from(offset).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "gen_metadata blob offset overflows usize",
            )
        })?;
        blob.read_at(bytes, offset)
            .map_err(|error| io::Error::other(error.to_string()))
    };
    read_context_breakdown_at(&mut read_at, 0, blob_len)
        .ok()
        .flatten()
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
/// Opens with `?immutable=1` only when no `-wal` file exists so read-only runs skip `-shm` creation.
/// Retries immutably after a non-busy error only if an empty `-wal` still reads zero bytes.
pub(crate) fn fold_session_steps<T>(
    path: &Path,
    wal_metadata: Option<fs::Metadata>,
    read_breakdown: bool,
    init: impl Fn() -> T,
    mut fold: impl FnMut(&mut T, Step),
) -> Result<(T, Option<ContextBreakdown>)> {
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);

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
        let mut accumulator = init();
        {
            let mut statement = connection.prepare(
                "SELECT step_type, status, CASE WHEN length(metadata) <= ?1 THEN metadata END FROM steps WHERE (step_type = 15 AND status IN (3, 5, 6, 7, 8)) OR (step_type = 23 AND status IN (3, 5, 6, 7)) OR (step_type NOT IN (15, 23) AND status = 2) ORDER BY idx",
            )?;
            let mut rows = statement.query([STEP_METADATA_LIMIT as i64])?;
            while let Some(row) = rows.next()? {
                let step_type = row.get::<_, i64>(0)?;
                let status = row.get::<_, i64>(1)?;
                let Some(kind) = classify_step(step_type as u64, status as u64) else {
                    continue;
                };
                let step = Step {
                    kind,
                    metadata: row.get_ref(2)?.as_blob().ok().and_then(|bytes| {
                        let mut metadata = StepMetadata::default();
                        let mut fallback_usage = [0; 5];
                        decode_step_metadata_into(
                            bytes,
                            &mut metadata,
                            &mut fallback_usage,
                            matches!(kind, StepKind::ToolRunning),
                        )?;
                        if metadata.usage == [0; 5] {
                            metadata.usage = fallback_usage;
                        }
                        Some(metadata)
                    }),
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
    match result {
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
                Ok(0) => read(true, &mut fold),
                _ => Err(error),
            }
        }
        result => result,
    }
}
