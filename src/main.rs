mod db;
mod metrics;

use serde_json::{json, Value};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

// Require a positive context_window_size. Recompute total_input_tokens from a finite, non-negative used_percentage.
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

fn main() {
    let output = (|| -> Option<Vec<u8>> {
        // Step 1: Parse buffered stdin JSON with serde_json::from_slice. Resolve runtime paths and session fields.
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
        let session_metrics = session_id.as_deref().and_then(|session_id| {
            // Step 2: Validate the session ID and build the database, WAL, and bridge paths.
            let safe_session_key = validate_session_id(session_id)?;
            let conversations = home.join(".gemini/antigravity-cli/conversations");
            let db_path = conversations.join(format!("{session_id}.db"));
            let wal_path = conversations.join(format!("{session_id}.db-wal"));
            let bridge_path = ccline
                .join("bridge")
                .join(format!("{safe_session_key}.json"));
            // Step 3: Inspect .db and .db-wal, then read the session database.
            // On SQLITE_BUSY or SQLITE_LOCKED, keep the existing bridge.
            // On other database errors, remove the stale bridge.
            let data = db::read_session_database(&db_path, &wal_path)
                .inspect_err(|error| {
                    if !db::is_sqlite_busy(error) {
                        let _ = fs::remove_file(&bridge_path);
                    }
                })
                .ok()?;
            // Step 4: When both database files are absent, use empty metrics.
            let metrics = data.map_or_else(metrics::SessionMetrics::default, |data| {
                metrics::calculate_session_metrics(data, now_ms)
            });
            // Step 5: Compute bridge context and write changed bridges.
            let bridge_context = input_context.map(|[current, window, fallback]| {
                // When SQLite requests > 0, set used to uncached_input plus total_output. Otherwise, use the input fallback.
                let used = if metrics.requests > 0 {
                    metrics.uncached_input.saturating_add(metrics.total_output)
                } else {
                    fallback
                };
                [current, window, used]
            });
            if bridge_context.is_some() || metrics.turn.is_some() {
                let mut bridge = json!({"v": 1, "session": session_id, "updated_at": now_ms});
                if let Some(turn) = &metrics.turn {
                    let mut value =
                        json!({"model": model_label, "ttft_ms": turn.ttft_ms, "tps": turn.tps});
                    if let Some((duration_ms, output_tokens, ended_at)) = turn.completed {
                        value["duration_ms"] = json!(duration_ms);
                        value["output_tokens"] = json!(output_tokens);
                        value["ended_at"] = json!(ended_at);
                    }
                    bridge["turn"] = value;
                }
                if let Some(context) = bridge_context {
                    bridge["context"] = serialize_bridge_context(context);
                }
                let prior = fs::read(&bridge_path)
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                // When now_ms minus updated_at reaches 1 hour, refresh the bridge inside the 6-hour ccline limit.
                let unchanged = prior.as_ref().is_some_and(|prior| {
                    ["v", "session", "context", "turn"]
                        .into_iter()
                        .all(|key| prior[key] == bridge[key])
                        && prior["updated_at"]
                            .as_i64()
                            .is_some_and(|updated_at| now_ms.saturating_sub(updated_at) < 3_600_000)
                });
                if !unchanged {
                    write_json_atomic(&bridge_path, &bridge);
                }
            } else {
                let _ = fs::remove_file(&bridge_path);
            }
            Some(metrics)
        });
        // Step 6: Map input fields to the ccline payload.
        // Adapt effort, quotas, cost, and the session name for ccline.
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
                    input["rate_limits"][target] = json!({
                        "used_percentage": (1.0 - remaining) * 100.0,
                        "resets_at": (now_ms / 1000).saturating_add(reset)
                    });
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
        // If prompt_cache is absent and requests > 0, add cache totals and miss age.
        // Keep an existing prompt_cache object intact for Claude Code payloads.
        if let Some(state) =
            session_metrics.filter(|state| state.requests > 0 && input["prompt_cache"].is_null())
        {
            let mut cache = json!({
                "caching_observed": true,
                "requests": state.requests,
                "hit_ratio": state.cached_input as f64
                    / (state.uncached_input as f64 + state.cached_input as f64),
                "misses": state.misses
            });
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
        // Step 7: Resolve the ccline executable path.
        // Send JSON to ccline. If ccline exits with status zero, forward stdout.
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
        // Step 8: Spawn ccline and forward rendered lines.
        let mut child = command.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        // A detached Windows update-check child can inherit stdout and hold the pipe open after ccline exits.
        // Read chunks on a separate thread so the main thread can wait for ccline itself.
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            let mut buffer = [0; 8192];
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(count) => {
                        if sender.send(buffer[..count].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });
        let mut stdin = BufWriter::new(child.stdin.take()?);
        serde_json::to_writer(&mut stdin, &input).ok()?;
        stdin.flush().ok()?;
        // After the flush, drop stdin so ccline gets EOF without a deadlock.
        drop(stdin);
        let status = child.wait().ok()?;
        let mut output = Vec::new();
        // Forward queued chunks and stop after 50 ms without a chunk instead of waiting for pipe closure.
        while let Ok(chunk) = receiver.recv_timeout(Duration::from_millis(50)) {
            output.extend(chunk);
        }
        status.success().then_some(output)
    })();
    if let Some(output) = output {
        let _ = std::io::stdout().write_all(&output);
    }
}
