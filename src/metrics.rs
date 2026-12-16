//! Session store selection, metrics folding, statusline enrichment, and `ccline` bridge sync.
//!
//! Selects the newest `.pb` or `.db` session store and aggregates turn, token, and cache metrics.
//! Updates `<ccline_home>/bridge/` and fills Claude Code statusline fields for the wrapped command.
use crate::db;
use crate::db::{Step, StepKind};
use crate::pb;
use crate::{absent, is_transient_io, non_empty_env, non_empty_str, write_json_atomic};
use serde_json::{json, Map, Value};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Session facts that `main` passes to the virtual transcript hook.
pub(crate) struct SessionOutcome {
    /// Accumulated session metrics.
    pub(crate) session_metrics: Option<SessionMetrics>,
    /// Prior-turn `[input, output, cache creation, cache read]` tokens.
    pub(crate) prior_usage: Option<[u64; 4]>,
    /// Latest-turn `[input, output, cache creation, cache read]` tokens.
    pub(crate) latest_usage: Option<[u64; 4]>,
    /// Prior-turn cost in USD.
    pub(crate) prior_cost_usd: Option<f64>,
    /// Latest-turn cost in USD.
    pub(crate) latest_cost_usd: Option<f64>,
}

/// Latency, throughput, and completion facts for the latest measured turn.
pub(crate) struct TurnMetrics {
    /// Time from step creation to first viewable output in milliseconds.
    pub(crate) ttft_ms: u64,
    /// Output tokens per second when a reliable measurement exists.
    pub(crate) tps: Option<f64>,
    /// `(duration_ms, output_tokens, ended_at_ms)` for a completed turn.
    pub(crate) completed: Option<(u64, u64, i64)>,
}

/// Cumulative token, cache, cost input, and timing facts for one session.
#[derive(Default)]
pub(crate) struct SessionMetrics {
    /// Count of valid completed planner requests.
    pub(crate) requests: u64,
    /// Cumulative uncached input tokens.
    pub(crate) uncached_input: u64,
    /// Cumulative cached input tokens.
    pub(crate) cached_input: u64,
    /// Cumulative input plus effective output tokens across completed and partial steps.
    pub(crate) session_used: u64,
    /// Count of detected cache misses.
    pub(crate) misses: u64,
    /// `(miss_unix_sec, lost_prefix_tokens, caused_by_latest_completed)`.
    pub(crate) last_miss: Option<(i64, u64, bool)>,
    /// Latest measured turn facts.
    pub(crate) turn: Option<TurnMetrics>,
    /// Cumulative effective output tokens across valid completed steps.
    pub(crate) total_output: u64,
    /// `[input, effective output, cached]` tokens from the latest valid completed step.
    pub(crate) latest_usage: Option<[u64; 3]>,
    /// `[first_ms, last_ms]` across valid completed steps.
    ///
    /// Uses finished timestamps when positive and falls back to created timestamps.
    pub(crate) step_time_bounds: Option<[i64; 2]>,
    /// Total created-to-finished milliseconds across completed planner rows before token filtering.
    pub(crate) total_api_duration_ms: u64,
    /// Count of expected cache rebuilds after checkpoint boundaries.
    pub(crate) expected_rebuilds: u64,
    /// True after a compaction checkpoint until the next completed planner turn arrives.
    pub(crate) pending_rebuild: bool,
    /// Whether a completed or partial step reported thinking tokens.
    pub(crate) thinking_observed: bool,
    /// `(tool_name, created_ms)` for each running tool step.
    pub(crate) running_tools: Vec<(String, i64)>,
}

/// Maximum UTF-8 bytes kept for one `subagents[].role` or bridge agent description.
///
/// Bounds oversized `agy` subagent prompts so forwarded stdin stays under `ccline`'s 1 MiB limit.
const MAX_SUBAGENT_ROLE_BYTES: usize = 256;

fn truncate_utf8_line(text: &str) -> &str {
    let line = text
        .split(['\r', '\n'])
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if line.len() <= MAX_SUBAGENT_ROLE_BYTES {
        return line;
    }
    let mut end = MAX_SUBAGENT_ROLE_BYTES;
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    &line[..end]
}

/// Bounds `subagents[].role` entries above 256 bytes and extracts active bridge agents.
///
/// Keeps short `role` strings and completed entries intact, removes whitespace-only oversized `role` keys,
/// and collects `pending`, `running`, and `waiting` entries with non-empty names.
fn normalize_subagents_and_collect_bridge_agents(object: &mut Map<String, Value>) -> Vec<Value> {
    let Some(entries) = object.get_mut("subagents").and_then(Value::as_array_mut) else {
        return Vec::new();
    };
    let mut agents = Vec::new();
    for (index, entry) in entries.iter_mut().enumerate() {
        let Some(entry) = entry.as_object_mut() else {
            continue;
        };
        let active = {
            let status = entry.get("status").and_then(Value::as_str);
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty());
            name.is_some() && matches!(status, Some("pending" | "running" | "waiting"))
        };
        let mut description = None;
        if let Some(role) = entry.get("role").and_then(Value::as_str) {
            if role.len() > MAX_SUBAGENT_ROLE_BYTES {
                let trimmed = truncate_utf8_line(role).to_owned();
                if trimmed.is_empty() {
                    entry.remove("role");
                } else {
                    if active {
                        description = Some(trimmed.clone());
                    }
                    entry.insert("role".to_owned(), Value::String(trimmed));
                }
            } else if active {
                let trimmed = truncate_utf8_line(role);
                if !trimmed.is_empty() {
                    description = Some(trimmed.to_owned());
                }
            }
        }
        if !active {
            continue;
        }
        let Some(name) = entry.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some(status) = entry.get("status").and_then(Value::as_str) else {
            continue;
        };
        let mut agent = Map::new();
        agent.insert("id".to_owned(), json!(format!("agy-subagent-{index}")));
        agent.insert("type".to_owned(), json!(name));
        agent.insert("status".to_owned(), json!(status));
        if let Some(description) = description {
            agent.insert("description".to_owned(), json!(description));
        }
        agents.push(Value::Object(agent));
    }
    agents
}

/// Checks whether `raw_version` parses as `major.minor.patch >= 1.5.30` before any `-` or `+` suffix.
///
/// Versions before `1.5.30` compute `used_percentage` over `context_window_size` while
/// `total_input_tokens` can lag.
/// Versions at or above `1.5.30` keep raw capacity in `context_window_size` and compute
/// `used_percentage` against the active auto-compact limit.
fn is_agy_1_5_30_or_newer(raw_version: Option<&str>) -> bool {
    raw_version
        .and_then(|v| v.split(['-', '+']).next())
        .and_then(|core| {
            let mut parts = core.split('.');
            let ver = (
                parts.next()?.parse::<u64>().ok()?,
                parts.next()?.parse::<u64>().ok()?,
                parts.next()?.parse::<u64>().ok()?,
            );
            parts.next().is_none().then_some(ver)
        })
        .is_some_and(|ver| ver >= (1, 5, 30))
}

/// Enriches statusline JSON from the newest session store, updates bridge state, and returns hook data.
pub(crate) fn enrich_session(
    object: &mut Map<String, Value>,
    home: Option<&Path>,
    session_id: Option<&str>,
    model_id: Option<&str>,
    model_display: Option<&str>,
    now_ms: i64,
) -> SessionOutcome {
    let modern_agy = is_agy_1_5_30_or_newer(object.get("version").and_then(Value::as_str));
    let bridge_agents = normalize_subagents_and_collect_bridge_agents(object);
    let has_context_window = object.get("context_window").is_some_and(Value::is_object);
    let model_label = model_display.or(model_id);
    let (session_metrics, breakdown, bridge_path) =
        load_session_metrics(home, session_id, now_ms, has_context_window);
    let [current_opt, window_opt, threshold, fallback_used] = reconcile_context_window(
        object,
        modern_agy,
        session_metrics.as_ref(),
        breakdown.as_ref().and_then(|b| b.max_context_tokens),
    );
    if let (Some(bridge_path), Some(session_id)) = (bridge_path.as_deref(), session_id) {
        let bridge_context =
            serialize_bridge_context(current_opt, window_opt, threshold, breakdown.as_ref());
        sync_bridge(
            bridge_path,
            session_id,
            model_label,
            now_ms,
            session_metrics.as_ref(),
            bridge_context,
            &bridge_agents,
        );
    }
    enrich_session_fields(
        object,
        session_metrics.as_ref(),
        fallback_used,
        model_label,
        now_ms,
    );
    let usage_cost = fill_cost(
        object,
        session_metrics.as_ref(),
        current_opt,
        model_id,
        model_display,
    );
    SessionOutcome {
        session_metrics,
        prior_usage: usage_cost.prior_usage,
        latest_usage: usage_cost.latest_usage,
        prior_cost_usd: usage_cost.prior_cost_usd,
        latest_cost_usd: usage_cost.latest_cost_usd,
    }
}

/// Loads folded session metrics, the context breakdown, and the writable bridge path.
///
/// Returns `None` for the bridge path after store errors so callers skip bridge writes.
fn load_session_metrics(
    home: Option<&Path>,
    session_id: Option<&str>,
    now_ms: i64,
    has_context_window: bool,
) -> (
    Option<SessionMetrics>,
    Option<db::ContextBreakdown>,
    Option<PathBuf>,
) {
    let Some(session_id) = session_id else {
        return (None, None, None);
    };
    let Some(safe_session_key) = validate_session_id(session_id) else {
        return (None, None, None);
    };
    let Some(home) = home else {
        return (None, None, None);
    };
    // Write bridge files only under CCLINE_HOME (never CLAUDE_CONFIG_DIR) and only when that directory exists.
    let ccline_home = non_empty_env("CCLINE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".claude").join("ccline"));
    let bridge_path = ccline_home.is_dir().then(|| {
        ccline_home
            .join("bridge")
            .join(format!("{safe_session_key}.json"))
    });
    let conversations = home.join(".gemini/antigravity-cli/conversations");
    let db_path = conversations.join(format!("{session_id}.db"));
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    let pb_path = conversations.join(format!("{session_id}.pb"));
    // Keep existing bridge files on transient I/O or SQLite busy errors. Delete them on permanent failures.
    let fail_store = |permanent: bool| {
        if permanent {
            if let Some(path) = bridge_path.as_deref() {
                let _ = fs::remove_file(path);
            }
        }
        (None, None, None)
    };
    let prepared = (|| {
        let db_meta = inspect_regular_file(&db_path)?;
        let wal_meta = inspect_regular_file(&wal_path)?;
        let pb_meta = inspect_regular_file(&pb_path)?;
        let db_time = latest_modified(&[db_meta.as_ref(), wal_meta.as_ref()])?;
        let pb_time = pb_meta.as_ref().map(fs::Metadata::modified).transpose()?;
        Ok::<_, io::Error>((wal_meta, pb_meta, db_time, pb_time))
    })();
    let (wal_meta, pb_meta, db_time, pb_time) = match prepared {
        Ok(values) => values,
        Err(error) => return fail_store(!is_transient_io(&error)),
    };
    // Prefer .pb over .db only when .pb is strictly newer than both .db and .db-wal.
    let selected_pb = match (pb_time, pb_meta) {
        (Some(pb_time), Some(pb_meta)) if db_time.is_none_or(|db| pb_time > db) => {
            Some((pb_time, pb_meta))
        }
        _ => None,
    };
    let Some(store_time) = selected_pb
        .as_ref()
        .map(|(pb_time, _)| *pb_time)
        .or(db_time)
    else {
        return (None, None, bridge_path);
    };
    let Ok(modified_ms) = system_time_ms(store_time) else {
        return fail_store(true);
    };
    // Read gen_metadata without ccline whenever session context needs the context breakdown.
    let read_breakdown = bridge_path.is_some() || has_context_window;
    if let Some((_, pb_meta)) = selected_pb {
        let mut accumulator = MetricsAccumulator::new(modified_ms, now_ms);
        match pb::fold_session_steps(
            &pb_path,
            &pb_meta,
            home,
            &safe_session_key,
            read_breakdown,
            |step| accumulator.fold(step),
        ) {
            Ok(Some(pb_breakdown)) => (Some(accumulator.metrics), pb_breakdown, bridge_path),
            Ok(None) => (None, None, bridge_path),
            Err(error) => fail_store(!is_transient_io(&error)),
        }
    } else {
        match db::fold_session_steps(
            &db_path,
            wal_meta,
            read_breakdown,
            || MetricsAccumulator::new(modified_ms, now_ms),
            |accumulator, step| accumulator.fold(step),
        ) {
            Ok((accumulator, db_breakdown)) => {
                (Some(accumulator.metrics), db_breakdown, bridge_path)
            }
            Err(error) => fail_store(!db::is_sqlite_busy(&error)),
        }
    }
}

/// Writes or removes the session bridge file when the store state permits publication.
fn sync_bridge(
    bridge_path: &Path,
    session_id: &str,
    model_label: Option<&str>,
    now_ms: i64,
    state: Option<&SessionMetrics>,
    bridge_context: Option<Value>,
    bridge_agents: &[Value],
) {
    let bridge_tools: Vec<Value> = state
        .map(|metrics| {
            metrics
                .running_tools
                .iter()
                .map(|(name, since)| json!({"name": name, "since": since}))
                .collect()
        })
        .unwrap_or_default();
    let turn = state.and_then(|metrics| metrics.turn.as_ref());
    if bridge_context.is_some()
        || turn.is_some()
        || !bridge_tools.is_empty()
        || !bridge_agents.is_empty()
    {
        let mut bridge = json!({"v": 1, "session": session_id, "updated_at": now_ms});
        if let Some(turn) = turn {
            let mut value = json!({
                "model": model_label,
                "ttft_ms": turn.ttft_ms,
                "tps": turn.tps,
            });
            if let Some((duration_ms, output_tokens, ended_at)) = turn.completed {
                value["duration_ms"] = json!(duration_ms);
                value["output_tokens"] = json!(output_tokens);
                value["ended_at"] = json!(ended_at);
            }
            bridge["turn"] = value;
        }
        if let Some(context) = bridge_context {
            bridge["context"] = context;
        }
        if !bridge_tools.is_empty() {
            bridge["tools"] = Value::Array(bridge_tools);
        }
        if !bridge_agents.is_empty() {
            bridge["agents"] = Value::Array(bridge_agents.to_vec());
        }
        let prior = fs::read(bridge_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
        // Skip unchanged bridge writes across v, session, context, turn, tools, and agents. Refresh them hourly.
        let unchanged = prior.as_ref().is_some_and(|prior| {
            ["v", "session", "context", "turn", "tools", "agents"]
                .into_iter()
                .all(|key| prior[key] == bridge[key])
                && prior["updated_at"]
                    .as_i64()
                    .is_some_and(|updated_at| now_ms.saturating_sub(updated_at) < 3_600_000)
        });
        if !unchanged {
            write_json_atomic(bridge_path, &bridge);
        }
    } else {
        let _ = fs::remove_file(bridge_path);
    }
}

fn enrich_session_fields(
    object: &mut Map<String, Value>,
    state: Option<&SessionMetrics>,
    fallback_used: Option<u64>,
    model_label: Option<&str>,
    now_ms: i64,
) {
    // Advertise the Claude Code protocol version expected by ccline.
    object.insert("version".to_owned(), json!("2.1.336"));
    let now_secs = (now_ms / 1000) as u64;
    let needs_name = object
        .get("session_name")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty);
    if needs_name {
        if let Some(title) = non_empty_str(object.get("conversation_title")) {
            object.insert("session_name".to_owned(), json!(title));
        }
    }
    // Synthesize thinking.enabled only when absent. Preserve explicit upstream values such as false.
    if absent(object, "thinking") {
        let effort = non_empty_str(object.get("effort").and_then(|effort| effort.get("level")));
        let observed = state.is_some_and(|metrics| metrics.thinking_observed);
        if effort.is_some() || observed {
            object.insert("thinking".to_owned(), json!({"enabled": true}));
        }
    }
    // Prefer gemini-* buckets for Gemini models and 3p-* otherwise, then fall back to the alternate bucket.
    // Skip disabled buckets and require finite remaining_fraction in 0.0..=1.0.
    // Treat an omitted remaining_fraction as 0.0 only when remaining_amount is absent and reset_in_seconds > 0.
    if absent(object, "rate_limits") {
        let model_bytes = model_label.unwrap_or("").as_bytes();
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
                    let window = quota.get(key)?.as_object()?;
                    if window.get("disabled").and_then(Value::as_bool) == Some(true) {
                        return None;
                    }
                    let remaining = match window.get("remaining_fraction") {
                        Some(value) => value
                            .as_f64()
                            .filter(|fraction| (0.0..=1.0).contains(fraction))?,
                        None if !window.contains_key("remaining_amount") => 0.0,
                        None => return None,
                    };
                    let reset = window
                        .get("reset_in_seconds")
                        .and_then(Value::as_i64)
                        .filter(|&seconds| seconds > 0)?;
                    Some((remaining, reset))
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
    if absent(object, "prompt_cache") {
        if let Some(state) = state.filter(|state| state.requests > 0) {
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
                    let tokens = format_tokens(lost_tokens);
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
            // Emit null right after a compaction checkpoint until the next completed turn sets a cached prefix.
            let recache = (!state.pending_rebuild)
                .then(|| {
                    state
                        .latest_usage
                        .map(|[input, _, cached]| input.saturating_add(cached))
                })
                .flatten();
            cache["recache_tokens_if_cold"] = json!(recache);
            object.insert("prompt_cache".to_owned(), cache);
        }
    }
    let session_used = state
        .map(|metrics| metrics.session_used)
        .filter(|&used| used > 0)
        .or(fallback_used)
        .unwrap_or(0);
    if absent(object, "output_style") && session_used > 0 {
        object.insert(
            "output_style".to_owned(),
            json!({"name": format!("{} used", format_tokens(session_used))}),
        );
    }
}

/// Reconciles `context_window` in place and returns `[current_input, window, threshold, fallback_used]`.
///
/// - For `agy < 1.5.30` (`modern_agy == false`), computes representable
///   `total_input_tokens = round(used_percentage / 100 * raw_window)` from nonnegative usage and
///   positive `raw_window`, or reads `total_input_tokens` or `current_usage`.
///   Uses the valid `max_context_tokens` limit as `threshold`.
/// - For `agy >= 1.5.30` (`modern_agy == true`), reads `total_input_tokens` or `current_usage` and
///   infers `limit = min(round(total_input_tokens * 100 / used_percentage), raw_window)` on
///   positive pairs with `raw_window`.
///   Uses the inferred limit as `threshold` below `raw_window`, omits `threshold` at `raw_window`,
///   and falls back to the valid `max_context_tokens` limit otherwise.
/// - Writes `context_window_size` when a limit narrows or supplies the window, recomputes
///   active-limit percentages, and clamps modern `used_percentage` above `100.0`.
fn reconcile_context_window(
    object: &mut Map<String, Value>,
    modern_agy: bool,
    state: Option<&SessionMetrics>,
    raw_db_limit: Option<u64>,
) -> [Option<u64>; 4] {
    let Some(Value::Object(context)) = object.get_mut("context_window") else {
        return [None, raw_db_limit, raw_db_limit, None];
    };
    let raw_window = context
        .get("context_window_size")
        .and_then(Value::as_u64)
        .filter(|&w| w > 0);
    let db_limit = raw_db_limit.filter(|&lim| raw_window.is_none_or(|raw| raw >= lim));
    let used_pct = context
        .get("used_percentage")
        .and_then(Value::as_f64)
        .filter(|&p| p.is_finite() && p >= 0.0);
    let stdin_total = context.get("total_input_tokens").and_then(Value::as_u64);
    let usage = context.get("current_usage").and_then(current_usage_array);
    let uncached = usage.map(|[inp, _, cc, _]| inp.saturating_add(cc));
    let usage_in = uncached
        .zip(usage)
        .map(|(u, [_, _, _, cr])| u.saturating_add(cr));
    let (current_opt, threshold) = if !modern_agy {
        let current_opt = if let Some(scaled) = used_pct
            .zip(raw_window)
            .map(|(pct, win)| (pct / 100.0 * win as f64).round())
            .filter(|&scaled| scaled < u64::MAX as f64)
            .map(|scaled| scaled as u64)
        {
            context.insert("total_input_tokens".to_owned(), json!(scaled));
            Some(scaled)
        } else {
            stdin_total.or(usage_in)
        };
        (current_opt, db_limit)
    } else {
        let current_opt = stdin_total.or(usage_in);
        let threshold = match (
            stdin_total.filter(|&total| total > 0),
            used_pct.filter(|&pct| pct > 0.0),
            raw_window,
        ) {
            (Some(total), Some(pct), Some(win)) => {
                let raw_imp = (total as f64 * 100.0 / pct).round();
                if (1.0..u64::MAX as f64).contains(&raw_imp) {
                    let imp = (raw_imp as u64).min(win);
                    (imp < win).then_some(imp)
                } else {
                    db_limit
                }
            }
            _ => db_limit,
        };
        (current_opt, threshold)
    };
    let window = threshold.or(raw_window);
    if let Some(win) = window {
        if raw_window != Some(win) {
            context.insert("context_window_size".to_owned(), json!(win));
        }
    }
    let new_used = if let (Some(lim), Some(cur)) = (threshold, current_opt) {
        Some((cur as f64 * 100.0 / lim as f64).clamp(0.0, 100.0))
    } else if modern_agy && used_pct.is_some_and(|p| p > 100.0) {
        Some(100.0)
    } else {
        None
    };
    if let Some(pct) = new_used {
        context.insert("used_percentage".to_owned(), json!(pct));
        context.insert(
            "remaining_percentage".to_owned(),
            json!((100.0 - pct).clamp(0.0, 100.0)),
        );
    } else if absent(context, "remaining_percentage") {
        if let Some(pct) = used_pct {
            context.insert(
                "remaining_percentage".to_owned(),
                json!((100.0 - pct).clamp(0.0, 100.0)),
            );
        }
    }
    let total_out = context
        .get("total_output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let fallback_used = uncached
        .or(current_opt)
        .map(|u| u.saturating_add(total_out));
    if absent(context, "current_usage") && new_used.or(used_pct) != Some(0.0) {
        let backfilled = state
            .and_then(|metrics| metrics.latest_usage)
            .map(|[inp, out, cached]| [inp, out, 0, cached])
            .or_else(|| current_opt.filter(|&c| c > 0).map(|c| [c, 0, 0, 0]));
        if let Some([inp, out, cc, cr]) = backfilled {
            context.insert(
                "current_usage".to_owned(),
                json!({
                    "input_tokens": inp,
                    "output_tokens": out,
                    "cache_creation_input_tokens": cc,
                    "cache_read_input_tokens": cr,
                }),
            );
        }
    }
    [current_opt, window, threshold, fallback_used]
}

/// Prior and latest usage plus their estimated cost.
struct SessionUsageCost {
    /// Prior-turn `[input, output, cache creation, cache read]` tokens.
    prior_usage: Option<[u64; 4]>,
    /// Latest-turn `[input, output, cache creation, cache read]` tokens.
    latest_usage: Option<[u64; 4]>,
    /// Prior-turn cost in USD.
    prior_cost_usd: Option<f64>,
    /// Latest-turn cost in USD.
    latest_cost_usd: Option<f64>,
}

fn fill_cost(
    object: &mut Map<String, Value>,
    state: Option<&SessionMetrics>,
    current_input: Option<u64>,
    model_id: Option<&str>,
    model_display: Option<&str>,
) -> SessionUsageCost {
    let stdin_usage = object
        .get("context_window")
        .and_then(|context| context.get("current_usage"))
        .and_then(current_usage_array);
    if absent(object, "exceeds_200k_tokens") {
        let usage_exceeds = stdin_usage.map(|usage| usage_sum(usage) > 200_000);
        let exceeds = usage_exceeds.or_else(|| current_input.map(|current| current > 200_000));
        if let Some(exceeds) = exceeds {
            object.insert("exceeds_200k_tokens".to_owned(), json!(exceeds));
        }
    }
    let (prior_usage, latest_usage) = split_session_usage(state, stdin_usage, current_input);
    // Existing total_cost_usd suppresses synthesis. Existing total_usd populates total_cost_usd. Invalid cost blocks synthesis.
    let mut upstream = None;
    let mut blocked = false;
    match object.get("cost") {
        Some(Value::Object(cost)) => {
            for (key, fill) in [("total_cost_usd", false), ("total_usd", true)] {
                if let Some(value) = cost.get(key).filter(|value| !value.is_null()) {
                    match value.as_f64().filter(|cost| *cost >= 0.0) {
                        Some(value) => upstream = Some((value, fill)),
                        None => blocked = true,
                    }
                    break;
                }
            }
        }
        Some(Value::Null) | None => {}
        Some(_) => blocked = true,
    }
    let (prior_cost_usd, latest_cost_usd, fill_cost) = if blocked {
        (None, None, None)
    } else if let Some((value, fill)) = upstream {
        (Some(0.0), Some(value), fill.then_some(value))
    } else {
        let model_rate = resolve_official_model_rate(model_id, model_display);
        let estimated = |usage: Option<[u64; 4]>| -> Option<f64> {
            let rate = model_rate?;
            let usage = usage?;
            Some(rate.cost_usd(usage))
        };
        let prior_cost = estimated(prior_usage);
        let latest_cost = estimated(latest_usage);
        let total = match (prior_cost, latest_cost) {
            (None, None) => None,
            (prior, latest) => Some(prior.unwrap_or(0.0) + latest.unwrap_or(0.0)),
        };
        (prior_cost, latest_cost, total)
    };
    let api_duration = state
        .map(|metrics| metrics.total_api_duration_ms)
        .filter(|duration| *duration > 0);
    let fill_cost_fields = |cost: &mut Map<String, Value>| {
        if let Some(total) = fill_cost {
            cost.insert("total_cost_usd".to_owned(), json!(total));
        }
        if absent(cost, "total_api_duration_ms") {
            if let Some(duration) = api_duration {
                cost.insert("total_api_duration_ms".to_owned(), json!(duration));
            }
        }
    };
    match object.get_mut("cost") {
        Some(Value::Object(cost)) => fill_cost_fields(cost),
        Some(Value::Null) | None => {
            let mut cost = Map::new();
            fill_cost_fields(&mut cost);
            if !cost.is_empty() {
                object.insert("cost".to_owned(), Value::Object(cost));
            }
        }
        Some(_) => {}
    }
    SessionUsageCost {
        prior_usage,
        latest_usage,
        prior_cost_usd,
        latest_cost_usd,
    }
}

fn current_usage_array(value: &Value) -> Option<[u64; 4]> {
    let usage = value.as_object()?;
    Some(
        [
            "input_tokens",
            "output_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .map(|key| usage.get(key).and_then(Value::as_u64).unwrap_or(0)),
    )
}

fn usage_sum(usage: [u64; 4]) -> u64 {
    usage.into_iter().fold(0u64, u64::saturating_add)
}

/// Splits session totals into prior and latest `[input, output, cache creation, cache read]` tokens.
fn split_session_usage(
    session_metrics: Option<&SessionMetrics>,
    stdin_usage: Option<[u64; 4]>,
    stdin_current: Option<u64>,
) -> (Option<[u64; 4]>, Option<[u64; 4]>) {
    if let Some(metrics) = session_metrics {
        if let Some([latest_input, latest_output, latest_cached]) = metrics.latest_usage {
            let prior = [
                metrics.uncached_input.saturating_sub(latest_input),
                metrics.total_output.saturating_sub(latest_output),
                0,
                metrics.cached_input.saturating_sub(latest_cached),
            ];
            return (
                (usage_sum(prior) > 0).then_some(prior),
                Some([latest_input, latest_output, 0, latest_cached]),
            );
        }
    }
    let latest = stdin_usage
        .filter(|usage| usage_sum(*usage) > 0)
        .or_else(|| {
            stdin_current
                .filter(|current| *current > 0)
                .map(|current| [current, 0, 0, 0])
        });
    (None, latest)
}

fn format_tokens(tokens: u64) -> String {
    if tokens < 1_000 {
        return tokens.to_string();
    }
    if tokens < 99_950 {
        return format_tenths((tokens as f64 / 100.0).round() as u64, "k");
    }
    if tokens < 999_500 {
        return format!("{}k", (tokens as f64 / 1000.0).round() as u64);
    }
    format_tenths((tokens as f64 / 100_000.0).round() as u64, "M")
}

fn format_tenths(tenths: u64, suffix: &str) -> String {
    if tenths.is_multiple_of(10) {
        format!("{}{suffix}", tenths / 10)
    } else {
        format!("{}.{}{suffix}", tenths / 10, tenths % 10)
    }
}

/// Builds the `bridge.context` JSON object from the active `window` and optional auto-compact `threshold`.
fn serialize_bridge_context(
    current_opt: Option<u64>,
    window: Option<u64>,
    threshold: Option<u64>,
    breakdown: Option<&db::ContextBreakdown>,
) -> Option<Value> {
    /// Labels matching [`db::ContextBreakdown::categories`] slots `0..7`.
    const CATEGORY_NAMES: [&str; 7] = [
        "System prompt",
        "System tools",
        "Memory files",
        "MCP tools",
        "Skills",
        "Custom agents",
        "Messages",
    ];
    // Measure bridge context.window, threshold, and free space against the active limit when present.
    let (used, mut categories) =
        if let Some(b) = breakdown.filter(|b| b.categories.iter().any(|&tokens| tokens > 0)) {
            let categories: Vec<Value> = CATEGORY_NAMES
                .into_iter()
                .zip(b.categories)
                .filter(|&(_, tokens)| tokens > 0)
                .map(|(name, tokens)| json!({"name": name, "kind": "used", "tokens": tokens}))
                .collect();
            let used = b
                .estimated_tokens_used
                .or(current_opt)
                .unwrap_or_else(|| b.categories.iter().copied().fold(0u64, u64::saturating_add));
            (used, categories)
        } else {
            let current = current_opt?;
            (
                current,
                vec![json!({"name": "Messages", "kind": "used", "tokens": current})],
            )
        };
    let mut map = Map::new();
    map.insert("auto".to_owned(), json!(true));
    if let Some(threshold) = threshold {
        map.insert("threshold".to_owned(), json!(threshold));
    }
    if let Some(window) = window {
        map.insert("window".to_owned(), json!(window));
        if window > used {
            categories.push(json!({
                "name": "Free space",
                "kind": "free",
                "tokens": window.saturating_sub(used)
            }));
        }
    }
    map.insert("used".to_owned(), json!(used));
    map.insert("categories".to_owned(), Value::Array(categories));
    Some(Value::Object(map))
}

fn inspect_regular_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "session store path is not a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn latest_modified(files: &[Option<&fs::Metadata>]) -> io::Result<Option<SystemTime>> {
    let mut latest = None;
    for metadata in files.iter().flatten() {
        let modified = metadata.modified()?;
        if latest.as_ref().is_none_or(|current| modified > *current) {
            latest = Some(modified);
        }
    }
    Ok(latest)
}

fn system_time_ms(time: SystemTime) -> io::Result<i64> {
    let duration = time.duration_since(UNIX_EPOCH).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "file modification time precedes unix epoch",
        )
    })?;
    i64::try_from(duration.as_millis()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "file modification time overflows i64",
        )
    })
}

fn validate_session_id(session_id: &str) -> Option<String> {
    let component = Path::new(session_id).components().next();
    let normal = matches!(component, Some(std::path::Component::Normal(_)));
    (normal && !session_id.contains(['/', '\\', ':', '\0'])).then_some(())?;
    let is_device = |name: &str| {
        /// Windows device names reserved at every directory level.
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
    // Keep cache file names to 80 portable ASCII characters.
    let safe_session_key: String = session_id
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .take(80)
        .collect();
    (!safe_session_key.is_empty() && !is_device(&safe_session_key)).then_some(safe_session_key)
}

/// USD prices per one million `[input, output, cache_creation, cache_read]` tokens.
type RateQuad = [f64; 4];

/// Official paid-tier rates for one recognized model family.
#[derive(Clone, Copy)]
pub(crate) struct OfficialModelRate(RateQuad);

impl OfficialModelRate {
    /// Estimates the USD cost of one `[input, output, cache_creation, cache_read]` usage quad.
    pub(crate) fn cost_usd(self, usage: [u64; 4]) -> f64 {
        usage
            .iter()
            .zip(self.0)
            .map(|(tokens, rate)| *tokens as f64 * rate)
            .sum::<f64>()
            / 1_000_000.0
    }
}

/// One official model pricing row as `(token_pattern, rates)`.
type ModelRateRow = (&'static [&'static str], RateQuad);

/// Official model pricing rows in first-match specificity order.
const MODEL_RATES: &[ModelRateRow] = &[
    (&["gemini", "4", "carbon"], [4.0, 20.0, 0.0, 0.20]),
    (&["gemini", "4", "argon"], [4.0, 20.0, 0.0, 0.20]),
    (&["gemini", "4", "neon"], [3.0, 15.0, 0.0, 0.15]),
    (&["gemini", "4", "hydrogen"], [1.5, 7.5, 0.0, 0.075]),
    (&["gemini", "3", "8", "flash"], [0.75, 3.75, 0.0, 0.075]),
    (&["claude", "opus", "5", "5"], [4.0, 20.0, 5.0, 0.20]),
    (&["claude", "sonnet", "5", "5"], [2.0, 10.0, 2.5, 0.10]),
];

/// Resolves the first official rate matched by model ID or display name.
pub(crate) fn resolve_official_model_rate(
    model_id: Option<&str>,
    model_display: Option<&str>,
) -> Option<OfficialModelRate> {
    [model_id, model_display]
        .into_iter()
        .flatten()
        .find_map(|model| {
            let mut tokens = [""; 16];
            let mut token_count = 0;
            for token in model
                .split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|token| !token.is_empty())
            {
                if token_count == tokens.len() {
                    break;
                }
                tokens[token_count] = token;
                token_count += 1;
            }
            let tokens = &tokens[..token_count];
            MODEL_RATES.iter().find_map(|(pattern, rates)| {
                tokens
                    .windows(pattern.len())
                    .any(|window| {
                        window
                            .iter()
                            .zip(*pattern)
                            .all(|(token, pattern_token)| token.eq_ignore_ascii_case(pattern_token))
                    })
                    .then_some(OfficialModelRate(*rates))
            })
        })
}

/// Accumulates decoded session steps in one pass.
pub(crate) struct MetricsAccumulator {
    /// Accumulated session metrics.
    metrics: SessionMetrics,
    /// Session store modification time in milliseconds.
    modified_ms: i64,
    /// Current Unix time in milliseconds.
    now_ms: i64,
    /// `(total_input, cached_input)` from the previous completed turn.
    previous_turn: Option<(u64, u64)>,
    /// `(output_tokens, stream_ms)` samples, oldest first, at most three entries.
    measured: VecDeque<(u64, u64)>,
}

impl MetricsAccumulator {
    /// Creates an accumulator anchored to store modification and current times.
    pub(crate) fn new(modified_ms: i64, now_ms: i64) -> Self {
        Self {
            metrics: SessionMetrics::default(),
            modified_ms,
            now_ms,
            previous_turn: None,
            measured: VecDeque::new(),
        }
    }

    /// Folds one decoded step into session and turn metrics.
    pub(crate) fn fold(&mut self, step: Step) {
        let now_ms = self.now_ms;
        let metrics = &mut self.metrics;
        if matches!(step.kind, StepKind::Checkpoint) {
            self.previous_turn = None;
            metrics.pending_rebuild = true;
        }
        let Some(metadata) = step.metadata else {
            return;
        };
        if matches!(step.kind, StepKind::ToolRunning) {
            if let Some(name) = metadata.tool_name {
                if let Some(since) = metadata.timestamps_ms[0].filter(|&since| since > 0) {
                    metrics.running_tools.push((name, since));
                }
            }
            return;
        }
        let [created, viewable, finished] = metadata.timestamps_ms;
        if matches!(step.kind, StepKind::Done) {
            if let (Some(created_ms), Some(finished_ms)) = (created, finished) {
                if created_ms <= finished_ms {
                    metrics.total_api_duration_ms = metrics
                        .total_api_duration_ms
                        .saturating_add(finished_ms.abs_diff(created_ms));
                }
            }
        }
        if matches!(step.kind, StepKind::Running) {
            metrics.turn = match (created, viewable) {
                (Some(created), Some(viewable)) if created <= viewable => {
                    // Only trust live speed within five minutes of the store write.
                    let tps = if now_ms.saturating_sub(self.modified_ms) <= 300_000 {
                        let (tokens, duration): (u64, u64) = self.measured.iter().copied().fold(
                            (0, 0),
                            |(tokens, duration), (output, stream)| {
                                (
                                    tokens.saturating_add(output),
                                    duration.saturating_add(stream),
                                )
                            },
                        );
                        (duration > 0).then(|| tokens as f64 * 1000.0 / duration as f64)
                    } else {
                        None
                    };
                    Some(TurnMetrics {
                        ttft_ms: viewable.abs_diff(created),
                        tps,
                        completed: None,
                    })
                }
                _ => None,
            };
            return;
        }
        let [input_tokens, output_tokens, cached_tokens, thinking, response] = metadata.usage;
        // Newer responses split output into thinking and response fields when output_tokens is zero.
        let effective_output = if output_tokens > 0 {
            output_tokens
        } else {
            thinking.saturating_add(response)
        };
        // Drop implausible rows above the ten-million-token sanity cap.
        if metadata.usage.into_iter().any(|tokens| tokens > 10_000_000)
            || effective_output > 10_000_000
        {
            return;
        }
        if matches!(step.kind, StepKind::Done | StepKind::Partial) {
            metrics.thinking_observed |= thinking > 0;
        }
        metrics.session_used = metrics
            .session_used
            .saturating_add(input_tokens)
            .saturating_add(effective_output);
        if !matches!(step.kind, StepKind::Done) {
            return;
        }
        if let (Some(created), Some(viewable), Some(finished)) = (created, viewable, finished) {
            if created <= viewable && viewable < finished {
                let stream_ms = finished.abs_diff(viewable);
                let tps = if effective_output > 0 && stream_ms >= 100 {
                    // Keep speed samples only for the last ten minutes.
                    if now_ms.saturating_sub(finished) <= 600_000 {
                        self.measured.push_back((effective_output, stream_ms));
                        if self.measured.len() > 3 {
                            self.measured.pop_front();
                        }
                    }
                    Some(effective_output as f64 * 1000.0 / stream_ms as f64)
                } else {
                    None
                };
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps,
                    completed: Some((finished.abs_diff(created), effective_output, finished)),
                });
            }
        }
        let total_tokens = input_tokens.saturating_add(cached_tokens);
        if total_tokens == 0 {
            return;
        }
        if metrics.pending_rebuild {
            metrics.pending_rebuild = false;
            metrics.expected_rebuilds = metrics.expected_rebuilds.saturating_add(1);
        }
        metrics.last_miss = metrics.last_miss.map(|(time, lost, _)| (time, lost, false));
        metrics.requests = metrics.requests.saturating_add(1);
        metrics.uncached_input = metrics.uncached_input.saturating_add(input_tokens);
        metrics.total_output = metrics.total_output.saturating_add(effective_output);
        metrics.latest_usage = Some([input_tokens, effective_output, cached_tokens]);
        if let Some(timestamp_ms) = finished
            .filter(|timestamp| *timestamp > 0)
            .or_else(|| created.filter(|timestamp| *timestamp > 0))
        {
            match &mut metrics.step_time_bounds {
                Some([_, last_ms]) => *last_ms = timestamp_ms,
                bounds @ None => *bounds = Some([timestamp_ms, timestamp_ms]),
            }
        }
        metrics.cached_input = metrics.cached_input.saturating_add(cached_tokens);
        let (previous_total, previous_cached) = self.previous_turn.unwrap_or_default();
        let expected_prefix = previous_total.min(total_tokens);
        let lost_tokens = expected_prefix.saturating_sub(cached_tokens);
        // Count a cache miss when the cached prefix drops by over 50% and loses at least 64k tokens.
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
        self.previous_turn = Some((total_tokens, cached_tokens));
    }
}
