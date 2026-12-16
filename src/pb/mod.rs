//! Reader and step cache for Antigravity `.pb` trajectory files.
//!
//! Decrypts `.pb` files with the local `agy` key or falls back to plaintext decoding.
//! Caches parsed step summaries under `<temp_dir>/agy-ccline/<user_hash>/pb/`.
mod key;

use crate::db;
use aes::cipher::{BlockEncrypt, KeyInit};
use aes::Aes256Enc;
use serde_json::{json, Map, Value};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::thread;
use std::time::{Duration, UNIX_EPOCH};

/// Decodes validated `.pb` session steps and passes each step to `fold`.
///
/// Checks the parsed step cache first. On a miss, decrypts with the local `agy` key or falls back to plaintext.
/// Returns `Ok(None)` if the file disappears before opening, and returns [`db::ContextBreakdown`] only when `read_breakdown` is true.
pub(crate) fn fold_session_steps(
    path: &Path,
    metadata: &fs::Metadata,
    home: &Path,
    safe_session_key: &str,
    read_breakdown: bool,
    mut fold: impl FnMut(db::Step),
) -> io::Result<Option<Option<db::ContextBreakdown>>> {
    let paths = crate::user_cache_dir(Some(home), Some("pb")).and_then(|pb_dir| {
        Some((
            pb_dir.parent()?.to_path_buf(),
            pb_dir.join(format!("{safe_session_key}.json")),
        ))
    });
    if let Some((_, cache_path)) = &paths {
        if let Some((steps, breakdown)) = read_pb_cache(cache_path, path, metadata) {
            for step in steps {
                fold(step);
            }
            return Ok(Some(if read_breakdown { breakdown } else { None }));
        }
    }
    let user_root = paths.as_ref().map(|(user_root, _)| user_root.as_path());
    let Some((steps, breakdown)) = decode_file(path, metadata, home, user_root)? else {
        return Ok(None);
    };
    if let Some((_, cache_path)) = &paths {
        write_pb_cache(cache_path, path, metadata, &steps, breakdown.as_ref());
    }
    for step in steps {
        fold(step);
    }
    Ok(Some(if read_breakdown { breakdown } else { None }))
}

fn decode_file(
    path: &Path,
    metadata: &fs::Metadata,
    home: &Path,
    user_root: Option<&Path>,
) -> io::Result<Option<(Vec<db::Step>, Option<db::ContextBreakdown>)>> {
    let file_len = metadata.len();
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) if crate::is_transient_io(&error) => {
            // Windows sharing violations on a freshly renamed file clear within milliseconds.
            if cfg!(windows) && error.raw_os_error() == Some(32) {
                thread::sleep(Duration::from_millis(2));
            }
            match File::open(path) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            }
        }
        Err(error) => return Err(error),
    };
    // Encrypted .pb layout is AES-256-GCM: 12-byte nonce || ciphertext || 16-byte tag (min 28 bytes).
    if file_len >= 28 {
        if let Some((mut key, mut can_retry)) = key::resolve_key(home, user_root, true)? {
            loop {
                let valid_empty = file_len != 28 || verify_empty_tag(&mut file, &key)?;
                if valid_empty {
                    match with_reader(&mut file, file_len, Some(&key), |read, len| {
                        decode_trajectory(read, len)
                    }) {
                        Ok(decoded) => return Ok(Some(decoded)),
                        Err(error) if crate::is_transient_io(&error) => return Err(error),
                        Err(_) => {}
                    }
                }
                if !can_retry {
                    break;
                }
                // The cached key can lag an agy upgrade. Re-extract once without the cache.
                can_retry = false;
                if let Some((fresh, _)) = key::resolve_key(home, user_root, false)? {
                    if fresh != key {
                        key = fresh;
                        continue;
                    }
                }
                break;
            }
        }
    }
    // Fall back to plaintext decoding when no key works.
    with_reader(&mut file, file_len, None, |read, len| {
        decode_trajectory(read, len)
    })
    .map(Some)
}

fn with_reader<T>(
    file: &mut File,
    file_len: u64,
    key: Option<&[u8; 32]>,
    read: impl FnOnce(&mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>, u64) -> io::Result<T>,
) -> io::Result<T> {
    let (base, len, cipher) = match key {
        None => (0u64, file_len, None),
        Some(key) => {
            if file_len < 28 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "encrypted pb file shorter than 28-byte nonce and tag",
                ));
            }
            let cipher = Aes256Enc::new_from_slice(key).map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid aes-256 key length")
            })?;
            let mut nonce = [0; 12];
            read_file_at(file, 0, &mut nonce)?;
            (12u64, file_len - 28, Some((cipher, nonce)))
        }
    };
    // Serve sub-kilobyte requests from one aligned 1 KiB block. Copy large reads directly.
    let mut file_pos = u64::MAX;
    let mut buffer = [0u8; 1_024];
    let mut buffer_start = 0u64;
    let mut buffer_len = 0usize;
    let mut read_at = |offset: u64, bytes: &mut [u8]| -> io::Result<usize> {
        if bytes.is_empty() || offset >= len {
            return Ok(0);
        }
        let target_len = ((bytes.len() as u64).min(len - offset)) as usize;
        let mut written = 0;
        while written < target_len {
            let position = offset + written as u64;
            let remaining = target_len - written;
            if remaining >= 1_024 {
                read_direct(
                    file,
                    &mut file_pos,
                    base,
                    cipher.as_ref(),
                    position,
                    &mut bytes[written..written + remaining],
                )?;
                written += remaining;
                continue;
            }
            let aligned = position & !1_023u64;
            if position < buffer_start || position >= buffer_start + buffer_len as u64 {
                buffer_start = aligned;
                buffer_len = 0;
                let fill = (len - aligned).min(1_024) as usize;
                read_direct(
                    file,
                    &mut file_pos,
                    base,
                    cipher.as_ref(),
                    aligned,
                    &mut buffer[..fill],
                )?;
                buffer_len = fill;
            }
            let start = (position - buffer_start) as usize;
            if start >= buffer_len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "pb read came up short",
                ));
            }
            let take = remaining.min(buffer_len - start);
            bytes[written..written + take].copy_from_slice(&buffer[start..start + take]);
            written += take;
        }
        Ok(written)
    };
    read(&mut read_at, len)
}

fn decode_trajectory(
    read: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    end: u64,
) -> io::Result<(Vec<db::Step>, Option<db::ContextBreakdown>)> {
    let mut offset = 0u64;
    let mut recognized = false;
    let mut steps = Vec::new();
    let mut last_generator = None;
    let mut meta_spans = Vec::new();
    let mut meta_buf = Vec::new();
    while offset < end {
        let header = db::read_proto_header_at(read, offset, end)?.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "malformed trajectory protobuf header",
            )
        })?;
        // 1 and 6 are identifiers, 2 holds a step, and 3 holds generator metadata.
        let valid_wire = match header.field {
            1 | 2 | 3 | 6 => header.wire == 2,
            _ => true,
        };
        if !valid_wire {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected wire type for trajectory field",
            ));
        }
        if matches!(header.field, 1 | 2 | 3 | 6) {
            recognized = true;
        }
        match header.field {
            1 | 6 => validate_identifier(read, header.payload_start, header.payload_len)?,
            2 => {
                if let Some(step) = read_step(
                    read,
                    header.payload_start,
                    header.next,
                    &mut meta_spans,
                    &mut meta_buf,
                )? {
                    steps.push(step);
                }
            }
            3 => last_generator = Some((header.payload_start, header.payload_len)),
            _ => {}
        }
        offset = header.next;
    }
    if end > 0 && !recognized {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "non-empty trajectory has no recognized fields",
        ));
    }
    let breakdown = if let Some((start, len)) = last_generator {
        let generator_end = start.checked_add(len).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "trajectory generator span overflow",
            )
        })?;
        db::read_context_breakdown_at(read, start, generator_end)?
    } else {
        None
    };
    Ok((steps, breakdown))
}

fn read_step(
    read: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    start: u64,
    end: u64,
    meta_spans: &mut Vec<(u64, u64)>,
    meta_buf: &mut Vec<u8>,
) -> io::Result<Option<db::Step>> {
    meta_spans.clear();
    let mut offset = start;
    let mut step_type = 0;
    let mut status = 0;
    while offset < end {
        // 1 is step_type, 4 is status, and 5 is a metadata span.
        let header = db::read_proto_header_at(read, offset, end)?.ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "malformed step protobuf header")
        })?;
        match header.field {
            1 => {
                if header.wire != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "step_type field requires varint wire type",
                    ));
                }
                step_type = header.value;
            }
            4 => {
                if header.wire != 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "step status field requires varint wire type",
                    ));
                }
                status = header.value;
            }
            5 => {
                if header.wire != 2 {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "step metadata field requires bytes wire type",
                    ));
                }
                meta_spans.push((header.payload_start, header.payload_len));
            }
            _ => {}
        }
        offset = header.next;
    }
    let Some(kind) = db::classify_step(step_type, status) else {
        return Ok(None);
    };
    let mut metadata = None;
    let total_len = meta_spans
        .iter()
        .try_fold(0u64, |total, (_, len)| total.checked_add(*len));
    if let Some(total_len) = total_len {
        if !meta_spans.is_empty() && total_len <= db::STEP_METADATA_LIMIT as u64 {
            let mut decoded = db::StepMetadata::default();
            let mut fallback_usage = [0; 5];
            let mut valid = true;
            for &(span_start, span_len) in meta_spans.iter() {
                let span_len = usize::try_from(span_len).map_err(|_| {
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        "step metadata span length overflows usize",
                    )
                })?;
                meta_buf.clear();
                meta_buf.resize(span_len, 0);
                if db::read_exact_at(read, span_start, meta_buf.as_mut_slice())?.is_none() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "truncated step metadata span",
                    ));
                }
                if db::decode_step_metadata_into(
                    &meta_buf[..],
                    &mut decoded,
                    &mut fallback_usage,
                    matches!(kind, db::StepKind::ToolRunning),
                )
                .is_none()
                {
                    valid = false;
                    break;
                }
            }
            if valid {
                if decoded.usage == [0; 5] {
                    decoded.usage = fallback_usage;
                }
                metadata = Some(decoded);
            }
        }
    }
    Ok(Some(db::Step { kind, metadata }))
}

fn validate_identifier(
    read: &mut dyn FnMut(u64, &mut [u8]) -> io::Result<usize>,
    start: u64,
    len: u64,
) -> io::Result<()> {
    if !(1..=256).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pb identifier length outside 1..=256 bytes",
        ));
    }
    let mut buffer = [0u8; 256];
    let bytes = &mut buffer[..len as usize];
    if db::read_exact_at(read, start, bytes)?.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated pb identifier",
        ));
    }
    let valid_utf8 = std::str::from_utf8(bytes).is_ok();
    let printable = bytes
        .iter()
        .all(|byte| (0x20..0x7f).contains(byte) || *byte >= 0x80);
    if !valid_utf8 || !printable {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "pb identifier is not printable utf-8",
        ));
    }
    Ok(())
}

fn read_pb_cache(
    cache_path: &Path,
    path: &Path,
    metadata: &fs::Metadata,
) -> Option<(Vec<db::Step>, Option<db::ContextBreakdown>)> {
    let fingerprint = file_fingerprint(metadata)?;
    let value = read_cache_json(cache_path)?;
    // Schema version 2 separates completed checkpoints (23, 3) from partial checkpoints (23, 5..=7).
    // Reject version 1 headers so the reader decodes the source .pb file with current step kinds.
    if !validate_cache_header(&value, 2, path, fingerprint) {
        return None;
    }
    let step_values = value.get("steps")?.as_array()?;
    let mut steps = Vec::with_capacity(step_values.len());
    for step in step_values {
        steps.push(parse_step_json(step)?);
    }
    let breakdown = parse_breakdown_json(value.get("breakdown")?)?;
    Some((steps, breakdown))
}

fn write_pb_cache(
    cache_path: &Path,
    path: &Path,
    metadata: &fs::Metadata,
    steps: &[db::Step],
    breakdown: Option<&db::ContextBreakdown>,
) {
    let Some(fingerprint) = file_fingerprint(metadata) else {
        return;
    };
    // Step cache tuple layout: [4, created_ms, tool_name] for running tools,
    // [0..=3, null] without metadata, or [0..=3, [created, viewable, finished], [5 usage counts]].
    let step_values: Vec<Value> = steps
        .iter()
        .filter_map(|step| {
            let kind = match step.kind {
                db::StepKind::ToolRunning => {
                    let metadata = step.metadata.as_ref()?;
                    let created_ms = metadata.timestamps_ms[0].filter(|&created| created > 0)?;
                    let tool_name = metadata.tool_name.as_deref()?;
                    return Some(json!([4, created_ms, tool_name]));
                }
                db::StepKind::Done => 0,
                db::StepKind::Running => 1,
                db::StepKind::Partial => 2,
                db::StepKind::Checkpoint => 3,
            };
            let Some(metadata) = &step.metadata else {
                return Some(json!([kind, null]));
            };
            let timestamps: Vec<Value> = metadata
                .timestamps_ms
                .iter()
                .map(|value| value.map_or(Value::Null, |value| json!(value)))
                .collect();
            Some(json!([kind, timestamps, metadata.usage]))
        })
        .collect();
    let breakdown = match breakdown {
        Some(breakdown) => json!([
            breakdown.estimated_tokens_used,
            breakdown.max_context_tokens,
            breakdown.categories,
        ]),
        None => Value::Null,
    };
    let mut value = cache_header(2, path, fingerprint);
    value.insert("steps".to_owned(), Value::Array(step_values));
    value.insert("breakdown".to_owned(), breakdown);
    let _ = crate::write_json_atomic(cache_path, &Value::Object(value));
}

fn parse_step_json(value: &Value) -> Option<db::Step> {
    let array = value.as_array()?;
    let kind_id = array.first()?.as_u64()?;
    if kind_id == 4 {
        if array.len() != 3 {
            return None;
        }
        let created_ms = array[1].as_i64().filter(|&created| created > 0)?;
        let tool_name = array[2].as_str().filter(|name| !name.is_empty())?;
        return Some(db::Step {
            kind: db::StepKind::ToolRunning,
            metadata: Some(db::StepMetadata {
                timestamps_ms: [Some(created_ms), None, None],
                usage: [0; 5],
                tool_name: Some(tool_name.to_owned()),
            }),
        });
    }
    if array.len() != 2 && array.len() != 3 {
        return None;
    }
    let kind = match kind_id {
        0 => db::StepKind::Done,
        1 => db::StepKind::Running,
        2 => db::StepKind::Partial,
        3 => db::StepKind::Checkpoint,
        _ => return None,
    };
    if array.len() == 2 {
        if !array[1].is_null() {
            return None;
        }
        return Some(db::Step {
            kind,
            metadata: None,
        });
    }
    let timestamps_value = array[1].as_array()?;
    if timestamps_value.len() != 3 {
        return None;
    }
    let mut timestamps_ms = [None; 3];
    for (slot, value) in timestamps_ms.iter_mut().zip(timestamps_value) {
        *slot = if value.is_null() {
            None
        } else {
            Some(value.as_i64()?)
        };
    }
    let usage = json_u64_array::<5>(&array[2])?;
    Some(db::Step {
        kind,
        metadata: Some(db::StepMetadata {
            timestamps_ms,
            usage,
            tool_name: None,
        }),
    })
}

fn parse_breakdown_json(value: &Value) -> Option<Option<db::ContextBreakdown>> {
    if value.is_null() {
        return Some(None);
    }
    let array = value.as_array()?;
    if array.len() != 3 {
        return None;
    }
    let optional_u64 = |value: &Value| {
        if value.is_null() {
            Some(None)
        } else {
            value.as_u64().map(Some)
        }
    };
    let categories = json_u64_array::<7>(&array[2])?;
    Some(Some(db::ContextBreakdown {
        estimated_tokens_used: optional_u64(&array[0])?,
        max_context_tokens: optional_u64(&array[1])?.filter(|&window| window > 0),
        categories,
    }))
}

/// Records size, modification time, device, and inode for cache validation.
///
/// Non-Unix systems store `0` for device and inode.
pub(super) fn file_fingerprint(metadata: &fs::Metadata) -> Option<[u64; 5]> {
    let duration = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let mtime_secs = duration.as_secs();
    let mtime_nanos = u64::from(duration.subsec_nanos());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some([
            metadata.len(),
            mtime_secs,
            mtime_nanos,
            metadata.dev(),
            metadata.ino(),
        ])
    }
    #[cfg(not(unix))]
    {
        Some([metadata.len(), mtime_secs, mtime_nanos, 0, 0])
    }
}

/// Validates `v == version`, full `path`, and `[size, mtime_secs, mtime_nanos, dev, ino]` in `fp`.
pub(super) fn validate_cache_header(
    value: &Value,
    version: u64,
    path: &Path,
    fingerprint: [u64; 5],
) -> bool {
    value.get("v").and_then(Value::as_u64) == Some(version)
        && value
            .get("path")
            .and_then(Value::as_str)
            .is_some_and(|text| text.as_bytes() == path.as_os_str().as_encoded_bytes())
        && value.get("fp").and_then(json_u64_array::<5>) == Some(fingerprint)
}

/// Builds a JSON cache header with `v` set to `version`, `path`, and `fp` metadata values.
pub(super) fn cache_header(version: u64, path: &Path, fingerprint: [u64; 5]) -> Map<String, Value> {
    let mut value = Map::new();
    value.insert("v".to_owned(), json!(version));
    value.insert("path".to_owned(), json!(path.to_string_lossy()));
    value.insert("fp".to_owned(), json!(fingerprint));
    value
}

/// Parses a JSON cache file when `path` is a regular file with valid JSON.
pub(super) fn read_cache_json(path: &Path) -> Option<Value> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Reads exactly `bytes.len()` bytes at `offset`.
pub(super) fn read_file_at(file: &mut File, offset: u64, bytes: &mut [u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(bytes)
}

fn json_u64_array<const N: usize>(value: &Value) -> Option<[u64; N]> {
    let array = value.as_array()?;
    if array.len() != N {
        return None;
    }
    let mut output = [0; N];
    for (slot, value) in output.iter_mut().zip(array) {
        *slot = value.as_u64()?;
    }
    Some(output)
}

fn read_direct(
    file: &mut File,
    file_pos: &mut u64,
    base: u64,
    cipher: Option<&(Aes256Enc, [u8; 12])>,
    offset: u64,
    bytes: &mut [u8],
) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let target = base.checked_add(offset).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "pb read base offset overflow")
    })?;
    if *file_pos != target {
        file.seek(SeekFrom::Start(target))?;
    }
    *file_pos = u64::MAX;
    file.read_exact(bytes)?;
    *file_pos = target
        .checked_add(bytes.len() as u64)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "pb read position overflow"))?;
    if let Some((cipher, nonce)) = cipher {
        decrypt_ctr(cipher, nonce, offset, bytes)?;
    }
    Ok(())
}

fn decrypt_ctr(
    cipher: &Aes256Enc,
    nonce: &[u8; 12],
    offset: u64,
    bytes: &mut [u8],
) -> io::Result<()> {
    let mut written = 0;
    while written < bytes.len() {
        let position = offset.checked_add(written as u64).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "aes-ctr stream position overflow",
            )
        })?;
        // AES-GCM reserves counter 1 (J_0) for tag masking and encrypts payload bytes from counter 2.
        let block_index = u32::try_from(position / 16).map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                "aes-ctr block index overflows u32",
            )
        })?;
        let counter = 2u32.checked_add(block_index).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "aes-ctr block counter overflow")
        })?;
        let mut block = aes::Block::default();
        block[..12].copy_from_slice(nonce);
        block[12..].copy_from_slice(&counter.to_be_bytes());
        cipher.encrypt_block(&mut block);
        let shift = (position % 16) as usize;
        let take = (16 - shift).min(bytes.len() - written);
        for index in 0..take {
            bytes[written + index] ^= block[shift + index];
        }
        written += take;
    }
    Ok(())
}

fn verify_empty_tag(file: &mut File, key: &[u8; 32]) -> io::Result<bool> {
    let mut header = [0; 28];
    read_file_at(file, 0, &mut header)?;
    let cipher = Aes256Enc::new_from_slice(key)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid aes-256 key length"))?;
    // A 0-byte AES-GCM payload has zero GHASH, so its tag equals AES(key, nonce || 1) (J_0).
    let mut block = aes::Block::default();
    block[..12].copy_from_slice(&header[..12]);
    block[12..].copy_from_slice(&1u32.to_be_bytes());
    cipher.encrypt_block(&mut block);
    let mut difference = 0u8;
    for index in 0..16 {
        difference |= block[index] ^ header[12 + index];
    }
    Ok(difference == 0)
}
