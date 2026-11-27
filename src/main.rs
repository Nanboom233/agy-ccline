//! Enriches Claude Code statusline payloads and runs target statusline commands.
//!
//! Validates `agy-ccline -- <target> [args...]`, reads `.git` and session SQLite state
//! synchronously, maintains the `ccline` bridge file, resolves cached PR metadata without
//! blocking, and forwards enriched JSON to the target's `stdin`.
mod db;
mod git;
mod metrics;

use serde_json::{json, Map, Value};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn resolve_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE");
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME");
    home.filter(|value| !value.is_empty()).map(PathBuf::from)
}

/// Validates a session identifier as a safe `ccline` bridge key (max 80 ASCII `[A-Za-z0-9_-]`).
///
/// Rejects path separators, null bytes, and Windows reserved device names on both the raw
/// stem and the filtered bridge key.
fn validate_session_id(session_id: &str) -> Option<String> {
    let component = Path::new(session_id).components().next();
    let normal = matches!(component, Some(Component::Normal(_)));
    (normal && !session_id.contains(['/', '\\', ':', '\0'])).then_some(())?;
    let is_device = |name: &str| {
        const DEVICES: [&str; 22] = [
            "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
            "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
        ];
        DEVICES
            .iter()
            .any(|device| name.eq_ignore_ascii_case(device))
    };
    let stem = session_id.split('.').next()?;
    if is_device(stem) {
        return None;
    }
    let safe_session_key: String = session_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .take(80)
        .collect();
    (!safe_session_key.is_empty() && !is_device(&safe_session_key)).then_some(safe_session_key)
}

/// Recomputes `total_input_tokens` from a finite, non-negative `used_percentage` and
/// returns `[current, window, fallback_usage]` when `context_window_size > 0`.
fn resolve_input_context(object: &mut Map<String, Value>) -> Option<[u64; 3]> {
    let context = object
        .get_mut("context_window")
        .filter(|value| value.is_object())?;
    let window = context["context_window_size"]
        .as_u64()
        .filter(|window| *window > 0)?;
    if let Some(tokens) = context["used_percentage"]
        .as_f64()
        .filter(|pct| pct.is_finite() && *pct >= 0.0)
        .map(|pct| (pct / 100.0 * window as f64).round())
        .filter(|scaled| scaled.is_finite() && *scaled < u64::MAX as f64)
    {
        context["total_input_tokens"] = json!(tokens as u64);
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

/// Builds the `ccline` bridge context object, omitting `System tools` when `used` is zero.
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

/// Writes JSON atomically through an exclusively created sibling temporary file.
///
/// Uses `create_new` (mode `0o600` on Unix) so pre-existing paths or symlinks fail without
/// truncation or removal, and removes the temporary file only when a post-create step fails.
pub(crate) fn write_json_atomic(path: &Path, value: &Value) -> Option<()> {
    let temporary_path = path.with_extension(format!("{}.tmp", std::process::id()));
    let open_temp = || {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(&temporary_path)
    };
    let file = match open_temp() {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            fs::create_dir_all(path.parent()?).ok()?;
            open_temp().ok()?
        }
        Err(_) => return None,
    };
    let result = (|| {
        let mut writer = BufWriter::new(file);
        serde_json::to_writer(&mut writer, value).ok()?;
        writer.flush().ok()?;
        drop(writer);
        fs::rename(&temporary_path, path).ok()
    })();
    if result.is_none() {
        let _ = fs::remove_file(&temporary_path);
    }
    result
}

fn expand_home(target: OsString, home: Option<&Path>) -> OsString {
    let Some(home) = home else { return target };
    match Path::new(&target).strip_prefix("~") {
        Ok(rest) => home.join(rest).into_os_string(),
        Err(_) => target,
    }
}

fn main() {
    // Worker dispatch runs before any user-facing validation.
    if std::env::var_os("AGY_CCLINE_PR_WORKER").as_deref() == Some(OsStr::new("1")) {
        git::run_pr_worker_from_args(std::env::args_os());
        return;
    }
    let args: Vec<OsString> = std::env::args_os().collect();
    if args.get(1).is_some_and(|arg| arg != OsStr::new("--")) {
        println!("agy-ccline: expected '--' before target; use agy-ccline -- <target> [args...]");
        return;
    }
    if args.get(2).is_none_or(|arg| arg.is_empty()) {
        println!("agy-ccline: missing target command; use agy-ccline -- <target> [args...]");
        return;
    }
    let home = resolve_home_dir();
    let target = expand_home(args[2].clone(), home.as_deref());
    let mut raw_input = Vec::new();
    if std::io::stdin().lock().read_to_end(&mut raw_input).is_err() {
        return;
    }
    let Ok(mut input) = serde_json::from_slice::<Value>(&raw_input) else {
        return;
    };
    let Some(object) = input.as_object_mut() else {
        return;
    };
    let session_id = object
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let terminal_width = object
        .get("terminal_width")
        .and_then(Value::as_u64)
        .filter(|width| *width > 0);
    let model_label = object
        .get("model")
        .and_then(|model| {
            model
                .get("display_name")
                .and_then(Value::as_str)
                .or_else(|| model.get("id").and_then(Value::as_str))
        })
        .map(str::to_owned);
    let input_context = resolve_input_context(object);
    let start_dir = object
        .get("workspace")
        .and_then(|workspace| workspace.get("current_dir"))
        .and_then(Value::as_str)
        .filter(|dir| !dir.is_empty())
        .or_else(|| {
            object
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|dir| !dir.is_empty())
        })
        .map(PathBuf::from);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0);
    let now_secs = (now_ms / 1000) as u64;

    // Database, home, and bridge errors never block the child spawn.
    let session_metrics = (|| {
        let session_id = session_id.as_deref()?;
        let safe_session_key = validate_session_id(session_id)?;
        let home = home.as_deref()?;
        let ccline = home.join(".claude").join("ccline");
        let conversations = home.join(".gemini/antigravity-cli/conversations");
        let db_path = conversations.join(format!("{session_id}.db"));
        let wal_path = conversations.join(format!("{session_id}.db-wal"));
        let bridge_path = ccline
            .join("bridge")
            .join(format!("{safe_session_key}.json"));
        let folded = db::fold_session_steps(
            &db_path,
            &wal_path,
            |modified_ms| metrics::MetricsAccumulator::new(modified_ms, now_ms),
            |accumulator, step| accumulator.fold(step),
        )
        .inspect_err(|error| {
            if !db::is_sqlite_busy(error) {
                let _ = fs::remove_file(&bridge_path);
            }
        })
        .ok()?;
        let metrics = folded
            .map(metrics::MetricsAccumulator::finish)
            .unwrap_or_default();
        let bridge_context = input_context.map(|[current, window, fallback]| {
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
            // Refresh the bridge when `updated_at` is one hour stale, inside the six-hour `ccline` limit.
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
    })();

    object.insert("version".to_owned(), json!("2.1.295"));
    {
        // Trim a matching trailing `(<effort>)` from `display_name` so renderers do not
        // duplicate `effort.level`.
        if object.get("effort").is_none_or(Value::is_null) {
            let effort = if let Some(Value::Object(model)) = object.get_mut("model") {
                let effort = model
                    .get("effort")
                    .and_then(Value::as_str)
                    .filter(|effort| !effort.is_empty())
                    .map(str::to_owned);
                if let Some(effort) = &effort {
                    if let Some(shortened) = model
                        .get("display_name")
                        .and_then(Value::as_str)
                        .and_then(|display| display.trim_end().strip_suffix(')'))
                        .and_then(|text| text.rsplit_once('('))
                        .filter(|(_, inner)| inner.eq_ignore_ascii_case(effort))
                        .map(|(prefix, _)| prefix.trim_end())
                        .filter(|shortened| !shortened.is_empty())
                        .map(str::to_owned)
                    {
                        model.insert("display_name".to_owned(), json!(shortened));
                    }
                }
                effort
            } else {
                None
            };
            if let Some(effort) = effort {
                object.insert("effort".to_owned(), json!({"level": effort}));
            }
        }
        let needs_name = object
            .get("session_name")
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if needs_name {
            let title = object
                .get("conversation_title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
                .map(str::to_owned);
            if let Some(title) = title {
                object.insert("session_name".to_owned(), json!(title));
            }
        }
        if object.get("rate_limits").is_none_or(Value::is_null) {
            let model_bytes = model_label.as_deref().unwrap_or("").as_bytes();
            let prefer_gemini = model_bytes
                .windows(6)
                .any(|part| part.eq_ignore_ascii_case(b"gemini"));
            let mut limits = Map::new();
            if let Some(quota) = object.get("quota").filter(|quota| quota.is_object()) {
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
                        ((0.0..=1.0).contains(&remaining) && reset > 0)
                            .then_some((remaining, reset))
                    });
                    if let Some((remaining, reset)) = valid_window {
                        limits.insert(
                            target.to_owned(),
                            json!({
                                "used_percentage": (1.0 - remaining) * 100.0,
                                "resets_at": now_secs.saturating_add(reset as u64)
                            }),
                        );
                    }
                }
            }
            if !limits.is_empty() {
                object.insert("rate_limits".to_owned(), Value::Object(limits));
            }
        }
        match object.get_mut("cost") {
            Some(Value::Object(cost)) => {
                if cost.get("total_cost_usd").is_none_or(Value::is_null) {
                    if let Some(usd) = cost.get("total_usd").and_then(Value::as_f64) {
                        cost.insert("total_cost_usd".to_owned(), json!(usd));
                    }
                }
                if cost.get("total_api_duration_ms").is_none_or(Value::is_null) {
                    if let Some(metrics) = session_metrics
                        .as_ref()
                        .filter(|metrics| metrics.total_api_duration_ms > 0)
                    {
                        cost.insert(
                            "total_api_duration_ms".to_owned(),
                            json!(metrics.total_api_duration_ms),
                        );
                    }
                }
            }
            Some(Value::Null) | None => {
                if let Some(metrics) = session_metrics
                    .as_ref()
                    .filter(|metrics| metrics.total_api_duration_ms > 0)
                {
                    object.insert(
                        "cost".to_owned(),
                        json!({"total_api_duration_ms": metrics.total_api_duration_ms}),
                    );
                }
            }
            Some(_) => {}
        }
        if object.get("prompt_cache").is_none_or(Value::is_null) {
            if let Some(state) = session_metrics.as_ref().filter(|state| state.requests > 0) {
                let mut cache = json!({
                    "caching_observed": true,
                    "requests": state.requests,
                    "hit_ratio": state.cached_input as f64
                        / (state.uncached_input as f64 + state.cached_input as f64),
                    "misses": state.misses,
                    "expected_rebuilds": state.expected_rebuilds,
                    "last_miss_at": state.last_miss.map(|(seconds, _, _)| seconds),
                });
                if let Some((miss_seconds, lost_tokens, latest)) = state.last_miss {
                    if let Ok(miss_secs) = u64::try_from(miss_seconds) {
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
                        let elapsed = now_secs.saturating_sub(miss_secs);
                        let age = match elapsed {
                            ..60 if latest => "just".to_owned(),
                            ..60 => format!("{}s ago", elapsed.max(1)),
                            60..3600 => format!("{}m ago", elapsed / 60),
                            3600..86400 => format!("{}h ago", elapsed / 3600),
                            _ => format!("{}d ago", elapsed / 86400),
                        };
                        cache["last_miss_cause"] =
                            json!({"causes": [format!("{age} missed {tokens}")]});
                    }
                }
                object.insert("prompt_cache".to_owned(), cache);
            }
        }
    }

    let git_meta = start_dir
        .as_deref()
        .and_then(|dir| git::read_workspace_metadata(dir).map(|meta| (dir, meta)));
    if let Some((dir, meta)) = &git_meta {
        if meta.worktree.is_some() || meta.repo.is_some() {
            let value = match object.entry("workspace".to_owned()) {
                serde_json::map::Entry::Vacant(slot) => {
                    slot.insert(json!({"current_dir": dir.to_string_lossy()}))
                }
                serde_json::map::Entry::Occupied(mut slot) => {
                    if slot.get().is_null() {
                        slot.insert(json!({"current_dir": dir.to_string_lossy()}));
                    }
                    slot.into_mut()
                }
            };
            if let Some(workspace) = value.as_object_mut() {
                if let Some(worktree) = &meta.worktree {
                    if workspace.get("git_worktree").is_none_or(Value::is_null) {
                        workspace.insert("git_worktree".to_owned(), json!(worktree.name));
                    }
                }
                if let Some((host, owner, name)) = &meta.repo {
                    if workspace.get("repo").is_none_or(Value::is_null) {
                        workspace.insert(
                            "repo".to_owned(),
                            json!({"host": host, "owner": owner, "name": name}),
                        );
                    }
                }
            }
        }
        if object.get("worktree").is_none_or(Value::is_null) {
            if let Some(worktree) = &meta.worktree {
                let mut map = Map::new();
                map.insert("name".to_owned(), json!(worktree.name));
                map.insert("path".to_owned(), json!(worktree.path.to_string_lossy()));
                if let Some(branch) = worktree.branch.as_deref().filter(|b| !b.is_empty()) {
                    map.insert("branch".to_owned(), json!(branch));
                }
                if let Some(cwd) = worktree.original_cwd.as_deref() {
                    map.insert("original_cwd".to_owned(), json!(cwd.to_string_lossy()));
                }
                if let Some(branch) = worktree
                    .original_branch
                    .as_deref()
                    .filter(|b| !b.is_empty())
                {
                    map.insert("original_branch".to_owned(), json!(branch));
                }
                object.insert("worktree".to_owned(), Value::Object(map));
            }
        }
        if object.get("pr").is_none_or(Value::is_null) {
            if let Some(pr_value) = git::resolve_pr(meta, home.as_deref(), now_secs) {
                object.insert("pr".to_owned(), pr_value);
            }
        }
    }

    let mut command = Command::new(&target);
    command
        .args(&args[3..])
        .env_remove("AGY_CCLINE_PR_WORKER")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(width) = terminal_width {
        command.env("COLUMNS", width.to_string());
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            let target_label: String = Path::new(&target)
                .file_name()
                .unwrap_or(target.as_os_str())
                .to_string_lossy()
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect();
            println!("agy-ccline: failed to start {target_label}");
            return;
        }
    };
    let Some(mut stdout) = child.stdout.take() else {
        return;
    };
    // A detached child can inherit `stdout` and hold the pipe open after the target exits.
    // Read chunks on a separate thread so the main thread can wait for the target itself.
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
    let Some(stdin) = child.stdin.take() else {
        return;
    };
    let mut stdin = BufWriter::new(stdin);
    // A target that exits 0 without reading `stdin` (for example a static script) closes
    // the pipe early. `BrokenPipe` is not a failure. Always drop `stdin` for EOF and reap
    // the child so its `stdout` forwards on exit 0.
    if serde_json::to_writer(&mut stdin, &input).is_ok() {
        let _ = stdin.flush();
    }
    drop(stdin);
    let Ok(status) = child.wait() else {
        return;
    };
    if !status.success() {
        return;
    }
    // One total 50 ms deadline covers the whole drain. A continuous trickle cannot
    // extend it, and a detached grandchild never stalls the exit.
    let deadline = std::time::Instant::now() + Duration::from_millis(50);
    let mut output = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match receiver.recv_timeout(remaining) {
            Ok(chunk) => output.extend(chunk),
            Err(_) => break,
        }
    }
    let _ = std::io::stdout().write_all(&output);
}
