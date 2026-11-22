use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, Result};
use serde_json::{json, Map, Value};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// Hold timing and output metrics for the latest completed planner turn with valid timestamps.
// Later malformed rows keep the prior turn. Require duration_ms greater than ttft_ms.
// When output_tokens is positive and tps is finite, store tps.
#[derive(Clone, Copy, PartialEq)]
struct TurnMetrics {
    ttft_ms: u64,
    tps: Option<f64>,
    duration_ms: u64,
    output_tokens: u64,
    ended_at: i64,
}

// Hold cumulative request, token, and miss totals, turn comparison state, and the latest valid TurnMetrics.
// Store uncached input tokens in uncached_input and cached tokens in cached_input.
#[derive(Clone, Copy, PartialEq, Default)]
struct SessionMetrics {
    requests: u64,
    uncached_input: u64,
    cached_input: u64,
    total_output: u64,
    misses: u64,
    prev_turn: Option<(u64, u64)>,
    last_miss: Option<(i64, u64, bool)>,
    turn: Option<TurnMetrics>,
}

// Store the saved session cursor, metrics, replay anchor, live TTFT, and bridge state.
// Before an open or null-metadata planner row, pair replay_base with replay_idx.
#[derive(Clone, PartialEq, Default)]
struct SessionState {
    fingerprint: Option<[u64; 4]>,
    last_idx: i64,
    metrics: SessionMetrics,
    // While a planner is open or its metadata is unavailable, replay the suffix from this snapshot.
    replay_base: Option<SessionMetrics>,
    replay_idx: Option<i64>,
    in_flight_ttft: Option<u64>,
    bridge_context: Option<[u64; 3]>,
    model: Option<String>,
    bridge_updated_at: i64,
}

// Hold decoded timestamps and token usage counters from one CortexStepMetadata blob.
#[derive(Default)]
struct StepMetadata {
    // Store created, viewable, and finished timestamps in milliseconds.
    timestamps_ms: [Option<i64>; 3],
    // Store input, output, cached, thinking, and response token counts.
    usage: [u64; 5],
}

// On Windows, read USERPROFILE. On Unix, read HOME. Reject empty values.
fn resolve_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.filter(|value| !value.is_empty()).map(PathBuf::from)
}
// Accept one normal path component without separators or Windows device stems.
// Return the ccline key with at most 80 safe ASCII characters.
fn validate_session_id(session_id: &str) -> Option<String> {
    let component = Path::new(session_id).components().next();
    let normal = matches!(component, Some(Component::Normal(_)));
    (normal && !session_id.contains(['/', '\\', ':', '\0'])).then_some(())?;
    let stem = session_id.split('.').next()?;
    let devices = [
        "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
        "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
    ];
    (!devices.iter().any(|name| stem.eq_ignore_ascii_case(name))).then_some(())?;
    let safe_session_key: String = session_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .take(80)
        .collect();
    (!safe_session_key.is_empty()).then_some(safe_session_key)
}
// Return the modification time in nanoseconds and the file length from one metadata snapshot.
fn file_fingerprint(metadata: &fs::Metadata) -> Option<(u64, u64)> {
    let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some((modified.as_nanos() as u64, metadata.len()))
}
// Verify metadata.is_file() before File::open to reject an existing FIFO or device node.
fn inspect_readable_file(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() && fs::File::open(path).is_ok() => Ok(Some(metadata)),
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

// Validate the saved metrics JSON fields.
// In this schema, total_input excludes total_cache_read.
fn parse_session_metrics(fields: &mut Map<String, Value>) -> Option<SessionMetrics> {
    let turn = match fields.remove("turn")? {
        Value::Null => None,
        mut value => {
            let value = value.as_object_mut()?;
            Some(TurnMetrics {
                ttft_ms: value.get("ttft_ms")?.as_u64()?,
                tps: serde_json::from_value(value.remove("tps")?).ok()?,
                duration_ms: value.get("duration_ms")?.as_u64()?,
                output_tokens: value.get("output_tokens")?.as_u64()?,
                ended_at: value.get("ended_at")?.as_i64()?,
            })
        }
    };
    let valid_turn = turn.is_none_or(|turn| {
        turn.duration_ms > turn.ttft_ms
            && (turn.output_tokens == 0) == turn.tps.is_none()
            && turn.tps.is_none_or(|tps| tps.is_finite() && tps > 0.0)
    });
    let state = SessionMetrics {
        requests: fields.get("requests")?.as_u64()?,
        uncached_input: fields.get("total_input")?.as_u64()?,
        cached_input: fields.get("total_cache_read")?.as_u64()?,
        total_output: fields.get("total_output")?.as_u64()?,
        misses: fields.get("misses")?.as_u64()?,
        prev_turn: serde_json::from_value(fields.remove("prev_turn")?).ok()?,
        last_miss: serde_json::from_value(fields.remove("last_miss")?).ok()?,
        turn,
    };
    let valid_previous = state
        .prev_turn
        .is_none_or(|(total, cached)| total > 0 && cached <= total);
    let valid_totals =
        state.requests == 0 || state.uncached_input.saturating_add(state.cached_input) > 0;
    let valid_counters = state.misses <= state.requests;
    (valid_counters && valid_previous && valid_totals && valid_turn).then_some(state)
}

// Validate the saved state JSON file against the current schema.
// Reject old files without total_output so the next run rebuilds historical output once.
fn parse_session_state(path: &Path, session_id: &str) -> Option<SessionState> {
    let mut value: Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    let fields = value.as_object_mut()?;
    (fields.remove("session")?.as_str() == Some(session_id)).then_some(())?;
    let replay_base = match fields.remove("replay_base")? {
        Value::Null => None,
        mut value => Some(parse_session_metrics(value.as_object_mut()?)?),
    };
    let state = SessionState {
        metrics: parse_session_metrics(fields)?,
        replay_base,
        replay_idx: serde_json::from_value(fields.remove("replay_idx")?).ok()?,
        fingerprint: serde_json::from_value(fields.remove("fingerprint")?).ok()?,
        last_idx: fields.get("last_idx")?.as_i64()?,
        in_flight_ttft: serde_json::from_value(fields.remove("in_flight_ttft")?).ok()?,
        bridge_context: serde_json::from_value(fields.remove("bridge_context")?).ok()?,
        model: serde_json::from_value(fields.remove("model")?).ok()?,
        bridge_updated_at: fields.get("bridge_updated_at")?.as_i64()?,
    };
    let valid_index = state.last_idx >= 0 || state.metrics.requests == 0 || replay_base.is_some();
    (state.last_idx >= -1
        && valid_index
        && state.replay_base.is_some() == state.replay_idx.is_some()
        && state
            .replay_idx
            .is_none_or(|index| index >= -1 && index <= state.last_idx)
        && state.bridge_context.is_none_or(|context| context[1] > 0))
    .then_some(state)
}
// When a state or bridge write needs turn JSON, build the turn object.
fn serialize_turn_metrics(turn: TurnMetrics) -> Value {
    json!({"ttft_ms": turn.ttft_ms, "tps": turn.tps, "duration_ms": turn.duration_ms,
        "output_tokens": turn.output_tokens, "ended_at": turn.ended_at})
}
// Serialize cumulative session metrics with uncached total_input and the three-part last_miss tuple.
fn serialize_session_metrics(state: SessionMetrics) -> Value {
    json!({
        "requests": state.requests, "total_input": state.uncached_input, "total_cache_read": state.cached_input,
        "total_output": state.total_output, "misses": state.misses, "prev_turn": state.prev_turn,
        "last_miss": state.last_miss, "turn": state.turn.map(serialize_turn_metrics)})
}
// Combine serialized session metrics with the session ID, cursor, replay anchor, and bridge fields.
fn serialize_session_state(state: &SessionState, session_id: &str) -> Value {
    let mut value = serialize_session_metrics(state.metrics);
    let runtime = json!({"session": session_id, "fingerprint": state.fingerprint, "last_idx": state.last_idx,
        "replay_base": state.replay_base.map(serialize_session_metrics), "replay_idx": state.replay_idx, "in_flight_ttft": state.in_flight_ttft,
        "bridge_context": state.bridge_context, "model": state.model, "bridge_updated_at": state.bridge_updated_at});
    if let (Value::Object(fields), Value::Object(runtime)) = (&mut value, runtime) {
        fields.extend(runtime);
    }
    value
}

// Require a positive context_window_size. If used_percentage is finite and non-negative, recompute total_input_tokens.
// Return current context tokens, the window size, and fallback session usage.
fn resolve_input_context(input: &mut Value) -> Option<[u64; 3]> {
    let context = input
        .get_mut("context_window")
        .filter(|value| value.is_object())?;
    let window = context["context_window_size"]
        .as_u64()
        .filter(|window| *window > 0)?;
    if let Some(pct) = context["used_percentage"]
        .as_f64()
        .filter(|pct| pct.is_finite() && *pct >= 0.0)
    {
        context["total_input_tokens"] = json!((pct / 100.0 * window as f64).round() as u64);
    }
    let usage = &context["current_usage"];
    let uncached = usage.is_object().then(|| {
        usage["input_tokens"]
            .as_u64()
            .unwrap_or(0)
            .saturating_add(usage["cache_creation_input_tokens"].as_u64().unwrap_or(0))
    });
    let current = context["total_input_tokens"].as_u64().unwrap_or_else(|| {
        uncached
            .unwrap_or(0)
            .saturating_add(usage["cache_read_input_tokens"].as_u64().unwrap_or(0))
    });
    Some([
        current,
        window,
        uncached
            .unwrap_or(current)
            .saturating_add(context["total_output_tokens"].as_u64().unwrap_or(0)),
    ])
}
// Build the ccline bridge context object with window, messages, and used-token categories.
// If used is zero, omit the System tools category.
fn serialize_bridge_context([current, window, used]: [u64; 3]) -> Value {
    let mut categories = vec![
        json!({"name": "Window", "kind": "used", "tokens": window}),
        json!({"name": "Messages", "kind": "used", "tokens": current}),
        json!({"name": "System prompt", "kind": "other", "tokens": window}),
    ];
    if used > 0 {
        categories.push(json!({"name": "System tools", "kind": "other", "tokens": used}));
    }
    json!({"window": window, "used": current, "categories": categories})
}
// Write a sibling temporary file. Before the rename, flush the writer.
// If a step fails, try to remove the temporary file.
fn write_json_atomic(path: &Path, value: &Value) -> Option<()> {
    let temporary_path = path.with_extension(format!("{}.tmp", std::process::id()));
    let result = (|| {
        fs::create_dir_all(path.parent()?).ok()?;
        let mut file = BufWriter::new(fs::File::create(&temporary_path).ok()?);
        serde_json::to_writer(&mut file, value).ok()?;
        file.flush().ok()?;
        fs::rename(&temporary_path, path).ok()
    })();
    if result.is_none() {
        let _ = fs::remove_file(temporary_path);
    }
    result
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
// Decode timestamps 1, 6, and 7 and usage field 9 from CortexStepMetadata.
// Read the byte slice directly without a buffer copy.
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

// Validate prior.last_idx in one snapshot transaction with zero lock wait.
// If last_idx stays valid and replay_base exists, restore replay_base first.
// If last_idx stays valid, scan appended rows. Otherwise, rebuild from the first row.
fn scan_session_database(mut connection: Connection, prior: &SessionState) -> Result<SessionState> {
    connection.busy_timeout(Duration::ZERO)?;
    let transaction = connection.transaction()?;
    let valid_tail = prior.last_idx >= 0 && transaction.query_row(
        "SELECT 1 FROM steps WHERE idx = ?1 AND ((step_type = 15 AND status = 3) OR step_type = 23)",
        [prior.last_idx], |_| Ok(())
    ).optional()?.is_some();
    let mut state = if valid_tail {
        prior.clone()
    } else {
        SessionState {
            last_idx: -1,
            model: prior.model.clone(),
            bridge_updated_at: prior.bridge_updated_at,
            ..SessionState::default()
        }
    };
    if let Some(metrics) = state.replay_base.take() {
        state.metrics = metrics;
        state.last_idx = state.replay_idx.take().unwrap_or(state.last_idx);
    }
    state.in_flight_ttft = None;
    let mut saw_open_planner = false;
    let mut statement = transaction.prepare(
        "SELECT idx, step_type, status, CASE WHEN step_type = 15 AND status IN (2, 3, 8) AND length(metadata) <= 1048576 THEN metadata END FROM steps WHERE idx > ?1 AND ((step_type = 15 AND status IN (2, 3, 8)) OR step_type = 23) ORDER BY idx ASC",
    )?;
    let mut rows = statement.query([state.last_idx])?;
    while let Some(row) = rows.next()? {
        let planner = row.get::<_, i64>(1)? == 15;
        let open_planner = planner && row.get::<_, i64>(2)? != 3;
        let blob = row.get_ref(3)?;
        // Before any open status 2 or 8 or null-blob planner row, save only the prefix so replay never double-counts.
        if planner
            && (open_planner || matches!(blob, rusqlite::types::ValueRef::Null))
            && state.replay_base.is_none()
        {
            state.replay_base = Some(state.metrics);
            state.replay_idx = Some(state.last_idx);
        }
        saw_open_planner |= open_planner;
        if !saw_open_planner {
            state.last_idx = row.get(0)?;
        }
        if !planner {
            // At checkpoints, reset the turn comparison so conversation compaction does not count as a cache miss.
            state.metrics.prev_turn = None;
            state.in_flight_ttft = None;
            continue;
        }
        if !open_planner {
            state.in_flight_ttft = None;
            state.metrics.last_miss = state
                .metrics
                .last_miss
                .map(|(time, lost, _)| (time, lost, false));
        }
        let Some(metadata) = blob.as_blob().ok().and_then(decode_step_metadata) else {
            continue;
        };
        let [input_tokens, output_tokens, cached_tokens, thinking, response] = metadata.usage;
        let [created, viewable, finished] = metadata.timestamps_ms;
        if open_planner {
            if let (Some(created), Some(viewable)) = (created, viewable) {
                state.in_flight_ttft = Some(viewable.abs_diff(created));
            }
            continue;
        }
        let metrics = &mut state.metrics;
        let output_tokens = match output_tokens {
            0 => thinking.saturating_add(response),
            tokens => tokens,
        };
        metrics.total_output = metrics.total_output.saturating_add(output_tokens);
        if let (Some(created), Some(viewable), Some(finished)) = (created, viewable, finished) {
            if created <= viewable && viewable < finished {
                let tps = output_tokens as f64 * 1000.0 / finished.abs_diff(viewable) as f64;
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps: (tps.is_finite() && tps > 0.0).then_some(tps),
                    duration_ms: finished.abs_diff(created),
                    output_tokens,
                    ended_at: finished,
                });
            }
        }
        let total_tokens = input_tokens.saturating_add(cached_tokens);
        if total_tokens == 0 {
            continue;
        }
        metrics.requests = metrics.requests.saturating_add(1);
        metrics.uncached_input = metrics.uncached_input.saturating_add(input_tokens);
        metrics.cached_input = metrics.cached_input.saturating_add(cached_tokens);
        let (previous_total, previous_cached) = metrics.prev_turn.unwrap_or_default();
        let expected_prefix = previous_total.min(total_tokens);
        let lost_tokens = expected_prefix.saturating_sub(cached_tokens);
        // Require at least 64,000 lost prefix tokens so small prefix churn does not count as a miss.
        if previous_cached > 0
            && total_tokens.saturating_mul(2) >= previous_total
            && cached_tokens.saturating_mul(2) < expected_prefix
            && lost_tokens >= 64_000
        {
            metrics.misses = metrics.misses.saturating_add(1);
            if let Some(timestamp_ms) = finished.or(created) {
                metrics.last_miss = Some((timestamp_ms / 1000, lost_tokens, true));
            }
        }
        metrics.prev_turn = Some((total_tokens, cached_tokens));
    }
    Ok(state)
}

// If SQLite reports a busy or locked error, return true. Otherwise, return false.
// Non-busy database errors invalidate saved session telemetry.
fn is_sqlite_busy(error: &rusqlite::Error) -> bool {
    let code = error.sqlite_error_code();
    code == Some(ErrorCode::DatabaseBusy) || code == Some(ErrorCode::DatabaseLocked)
}

// When the inspected wal_len snapshot is None, open the database in immutable mode.
// If a normal read returns a non-busy error and wal_len is Some(0), retry in immutable mode.
fn open_session_database(
    path: &Path,
    wal_len: Option<u64>,
    prior: &SessionState,
) -> Result<SessionState> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let read_immutable = || {
        let uri = build_immutable_sqlite_uri(path)
            .ok_or_else(|| rusqlite::Error::InvalidPath(path.to_path_buf()))?;
        let connection = Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)?;
        scan_session_database(connection, prior)
    };
    if wal_len.is_none() {
        return read_immutable();
    }
    let result = Connection::open_with_flags(path, flags)
        .and_then(|connection| scan_session_database(connection, prior));
    match result {
        Err(error) if wal_len == Some(0) && !is_sqlite_busy(&error) => read_immutable(),
        result => result,
    }
}

fn main() {
    let output = (|| -> Option<Vec<u8>> {
        // Step 1: Parse buffered stdin JSON via serde_json::from_slice. Resolve runtime paths and session fields.
        let mut raw_input = Vec::new();
        std::io::stdin().lock().read_to_end(&mut raw_input).ok()?;
        let mut input: Value = serde_json::from_slice(&raw_input).ok()?;
        let session_id = input["session_id"].as_str().map(str::to_owned);
        let terminal_width = input["terminal_width"].as_u64().filter(|width| *width > 0);
        let model_label = input["model"]["display_name"]
            .as_str()
            .or_else(|| input["model"]["id"].as_str())
            .map(str::to_owned);
        let input_obj = input.as_object_mut()?;
        input_obj.remove("version");
        input_obj.remove("subagents");
        let quota = input_obj.remove("quota");
        let input_context = resolve_input_context(&mut input);
        let home = resolve_home_dir()?;
        let ccline = home.join(".claude").join("ccline");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        let now_ms = now.as_millis() as i64;
        let session_state = session_id.as_deref().and_then(|session_id| {
            // Step 2: Validate the session ID. Build the database, state, and bridge paths.
            let safe_session_key = validate_session_id(session_id)?;
            let conversations = home.join(".gemini/antigravity-cli/conversations");
            let db_path = conversations.join(format!("{session_id}.db"));
            let wal_path = conversations.join(format!("{session_id}.db-wal"));
            let filename = format!("{safe_session_key}.json");
            let state_path = ccline.join("state/agy").join(&filename);
            let bridge_path = ccline.join("bridge").join(&filename);
            // Step 3: Before database access or fingerprint reuse, inspect the database and WAL files.
            let saved_state = parse_session_state(&state_path, session_id);
            let db_metadata = inspect_readable_file(&db_path);
            // Verify metadata.is_file() before File::open on .db-wal to reject an existing FIFO or device node.
            let wal_metadata = inspect_readable_file(&wal_path);
            let missing = matches!((&db_metadata, &wal_metadata), (Ok(None), Ok(None)));
            let fingerprint = (|| {
                let (db_time, db_len) = file_fingerprint(db_metadata.as_ref().ok()?.as_ref()?)?;
                let (wal_time, wal_len) = match wal_metadata.as_ref().ok()? {
                    Some(metadata) => file_fingerprint(metadata)?,
                    None => (0, 0),
                };
                Some([db_time, db_len, wal_time, wal_len])
            })();
            // Step 4: When both database files are absent, return an empty state.
            // When the fingerprint matches, reuse the saved state. Otherwise, query SQLite.
            let initial_state = SessionState {
                last_idx: -1,
                ..Default::default()
            };
            let prior_state = saved_state.as_ref().unwrap_or(&initial_state);
            let result = (|| {
                if missing {
                    return Ok(initial_state.clone());
                }
                db_metadata?.ok_or_else(|| rusqlite::Error::InvalidPath(db_path.clone()))?;
                let wal_metadata = wal_metadata?;
                if fingerprint.is_some() && prior_state.fingerprint == fingerprint {
                    return Ok(prior_state.clone());
                }
                open_session_database(
                    &db_path,
                    wal_metadata.as_ref().map(fs::Metadata::len),
                    prior_state,
                )
            })();
            // Step 5: On busy errors, keep existing files. On other database errors, remove stale files.
            let mut state = result
                .inspect_err(|error| {
                    if !is_sqlite_busy(error) {
                        let _ = fs::remove_file(&state_path);
                        let _ = fs::remove_file(&bridge_path);
                    }
                })
                .ok()?;
            // Step 6: Compute bridge context. Write changed bridge and state files.
            state.fingerprint = fingerprint;
            let bridge_context = input_context.map(|[current, window, fallback]| {
                let metrics = &state.metrics;
                // When SQLite requests > 0, set used to uncached_input plus total_output. Otherwise, use the input fallback.
                let used = if metrics.requests > 0 {
                    metrics.uncached_input.saturating_add(metrics.total_output)
                } else {
                    fallback
                };
                [current, window, used]
            });
            let bridge_changed = state.bridge_context != bridge_context
                || state.metrics.turn != prior_state.metrics.turn
                || state.in_flight_ttft != prior_state.in_flight_ttft;
            state.bridge_context = bridge_context;
            let model_changed = state.model != model_label;
            if model_changed {
                state.model = model_label.clone();
            }
            if bridge_context.is_some()
                || state.metrics.turn.is_some()
                || state.in_flight_ttft.is_some()
            {
                // When now_ms minus bridge_updated_at reaches 1 hour, refresh the bridge inside the 6-hour ccline limit.
                if model_changed
                    || bridge_changed
                    || bridge_path.metadata().is_err()
                    || now_ms.saturating_sub(state.bridge_updated_at) >= 3_600_000
                {
                    let turn = state
                        .in_flight_ttft
                        .map(|ttft_ms| json!({"ttft_ms": ttft_ms}))
                        .or_else(|| state.metrics.turn.map(serialize_turn_metrics));
                    let mut bridge = json!({"v": 1, "session": session_id, "updated_at": now_ms});
                    if let Some(mut turn) = turn {
                        turn["model"] = json!(model_label);
                        bridge["turn"] = turn;
                    }
                    if let Some(context) = bridge_context {
                        bridge["context"] = serialize_bridge_context(context);
                    }
                    state.bridge_updated_at =
                        write_json_atomic(&bridge_path, &bridge).map_or(0, |_| now_ms);
                }
            } else {
                let _ = fs::remove_file(&bridge_path);
            }
            if missing {
                let _ = fs::remove_file(&state_path);
            } else if saved_state.as_ref() != Some(&state) {
                write_json_atomic(&state_path, &serialize_session_state(&state, session_id));
            }
            Some(state)
        });
        // Step 7: Adapt effort, quotas, cost, and the session name for ccline.
        let model_bytes = model_label.as_deref().unwrap_or("").as_bytes();
        let effort = input["model"]["effort"].as_str();
        if let Some(effort) =
            effort.filter(|effort| !effort.is_empty() && input["effort"].is_null())
        {
            let suffix = format!("({effort})");
            let already_labeled = model_bytes
                .windows(suffix.len())
                .any(|part| part.eq_ignore_ascii_case(suffix.as_bytes()));
            if !already_labeled {
                input["effort"] = json!({"level": effort});
            }
        }
        if let Some(quota) = quota.as_ref().filter(|_| input["rate_limits"].is_null()) {
            let prefer_gemini = model_bytes
                .windows(6)
                .any(|part| part.eq_ignore_ascii_case(b"gemini"));
            for (target, gemini_key, third_party_key) in [
                ("five_hour", "gemini-5h", "3p-5h"),
                ("seven_day", "gemini-weekly", "3p-weekly"),
            ] {
                let mut keys = [gemini_key, third_party_key];
                if !prefer_gemini {
                    keys.reverse();
                }
                let valid_window = keys.into_iter().find_map(|key| {
                    let window = quota.get(key)?;
                    let remaining = window["remaining_fraction"].as_f64()?;
                    let reset = window["reset_in_seconds"].as_i64()?;
                    ((0.0..=1.0).contains(&remaining) && reset > 0).then_some((remaining, reset))
                });
                if let Some((remaining, reset)) = valid_window {
                    input["rate_limits"][target] = json!({"used_percentage": (1.0 - remaining) * 100.0,
                        "resets_at": (now_ms / 1000).saturating_add(reset)});
                }
            }
        }
        if input["cost"]["total_cost_usd"].is_null() {
            if let Some(usd) = input["cost"]["total_usd"].as_f64() {
                input["cost"]["total_cost_usd"] = json!(usd);
            }
        }
        if input["session_name"].as_str().is_none_or(str::is_empty) {
            if let Some(title) = input["conversation_title"]
                .as_str()
                .filter(|title| !title.is_empty())
            {
                input["session_name"] = json!(title);
            }
        }
        // Step 8: When prompt_cache is absent and requests > 0, add observed cache totals and miss age.
        // Keep an existing prompt_cache object intact for Claude Code payloads.
        if let Some(state) = session_state
            .map(|state| state.metrics)
            .filter(|state| state.requests > 0 && input["prompt_cache"].is_null())
        {
            let mut cache = json!({"caching_observed": true, "requests": state.requests,
                    "hit_ratio": state.cached_input as f64 / (state.uncached_input as f64 + state.cached_input as f64), "misses": state.misses});
            if let Some((miss_seconds, lost_tokens, latest)) = state.last_miss {
                let tokens = if (99_950..999_500).contains(&lost_tokens) {
                    format!("{}k", (lost_tokens as f64 / 1000.0).round() as u64)
                } else {
                    let (divisor, suffix) = match lost_tokens {
                        ..99_950 => (100.0, "k"),
                        _ => (100_000.0, "M"),
                    };
                    let tenths = (lost_tokens as f64 / divisor).round() as u64;
                    if tenths.is_multiple_of(10) {
                        format!("{}{suffix}", tenths / 10)
                    } else {
                        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
                    }
                };
                let elapsed = (now_ms / 1000).saturating_sub(miss_seconds);
                let age = match elapsed {
                    ..60 if latest => "just".to_owned(),
                    ..60 => format!("{}s ago", elapsed.max(1)),
                    60..3600 => format!("{}m ago", elapsed / 60),
                    3600..86400 => format!("{}h ago", elapsed / 3600),
                    _ => format!("{}d ago", elapsed / 86400),
                };
                cache["last_miss_cause"] = json!({"causes": [format!("{age} missed {tokens}")]});
            }
            input["prompt_cache"] = cache;
        }
        // Step 9: Send JSON to ccline. If ccline exits with status zero, forward stdout.
        let executable = match cfg!(windows) {
            true => "ccline.exe",
            false => "ccline",
        };
        let mut command = Command::new(ccline.join(executable));
        // Discard child stderr so failed ccline runs do not leak noise to agy.
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(width) = terminal_width {
            command.env("COLUMNS", width.to_string());
        }
        let mut child = command.spawn().ok()?;
        let mut stdin = BufWriter::new(child.stdin.take()?);
        serde_json::to_writer(&mut stdin, &input).ok()?;
        stdin.flush().ok()?;
        // After the flush, drop stdin so ccline gets EOF without a deadlock.
        drop(stdin);
        let output = child.wait_with_output().ok()?;
        output.status.success().then_some(output.stdout)
    })();
    if let Some(output) = output {
        let _ = std::io::stdout().write_all(&output);
    }
}
