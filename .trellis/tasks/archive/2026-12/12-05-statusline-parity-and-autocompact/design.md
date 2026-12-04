# Technical Design: Statusline Parity, Autocompact Window, and Subagent Role Bound

## 1. Architecture and Module Boundaries

Keep the single-crate layout, zero `unsafe`, MSRV `1.89`, and dependency DAG in `.trellis/spec/languages/rust.md`:

- `src/main.rs`: adds `workspace.added_dirs` backfill in `backfill_workspace`. Keeps zero `db` or `pb` calls and keeps `serde_json::to_vec(&input)` unchanged.
- `src/db.rs`: adds `StepKind::ToolRunning`, decodes `metadata.f4.f2` into `StepMetadata.tool_name` for running tool steps, and extends the SQLite `SELECT` predicate. Imports no crate modules.
- `src/pb/mod.rs` and `src/pb/key.rs`: keep both `.pb` step caches and `agy-key.json` on shared cache version `1`, and encode running tool steps in `.pb` step caches.
- `src/metrics.rs`: owns single-pass `subagents` normalization and `bridge.agents` extraction, `bridge.tools`, quota fixes, `thinking.enabled`, `prompt_cache.recache_tokens_if_cold`, auto-compact percentages, and `version = "2.1.336"`.
- `src/hook.rs`: updates synthetic transcript `version` and its line-243 comment from `"2.1.295"` to `"2.1.336"`. Imports no crate modules.

No new crate dependencies and no new source modules enter the crate.

## 2. Detailed Contracts and Data Flow

### 2.1 Single-Pass `subagents[].role` Truncation and `bridge.agents` Extraction (`src/metrics.rs`)

Define one private constant `const MAX_SUBAGENT_ROLE_BYTES: usize = 256;` and one private helper `truncate_utf8_line(text: &str) -> &str` in `src/metrics.rs`:

- `truncate_utf8_line` finds the first non-empty trimmed line (`text.split(['\r', '\n']).map(str::trim).find(|line| !line.is_empty()).unwrap_or("")`).
- When `line.len() > MAX_SUBAGENT_ROLE_BYTES`, scan backward from `MAX_SUBAGENT_ROLE_BYTES` with `line.is_char_boundary(end)` (at most 3 bytes, MSRV `1.89` safe) and return `&line[..end]`.

Run `normalize_subagents_and_collect_bridge_agents(object: &mut Map<String, Value>) -> Vec<Value>` once inside `enrich_session`:

- Iterate `object.get_mut("subagents")` as an array with index `idx`. Keep all entries and all other keys (`name`, `model`, `status`) intact.
- Check whether the entry is active (`status` in `"pending"`, `"running"`, or `"waiting"`) and has a non-empty `name`.
- Handle `"role"` with at most one `truncate_utf8_line` call per entry:
  - When `role.len() > MAX_SUBAGENT_ROLE_BYTES`, compute `let trimmed = truncate_utf8_line(role).to_owned()` once. Remove `"role"` if empty, else overwrite `"role"` with `trimmed`, and reuse `trimmed` as bridge `description` when active.
  - When `role.len() <= MAX_SUBAGENT_ROLE_BYTES`, leave `"role"` untouched in stdin JSON. Compute `truncate_utf8_line(role)` only if the entry is active, and insert `"description"` when non-empty.
- For each active entry with non-empty `name`, push `{"id": format!("agy-subagent-{idx}"), "type": name, "status": status}` (plus optional `"description"`) into `bridge_agents`.

### 2.2 Running Tool Steps (`src/db.rs`, `src/pb/mod.rs`, `src/metrics.rs`)

- `StepKind`: add `ToolRunning`. Match `(step_type, 2) if step_type != 15 && step_type != 23 => Some(StepKind::ToolRunning)` in `classify_step`.
- `StepMetadata`: add `pub(crate) tool_name: Option<String>`.
- `decode_step_metadata_into(bytes, metadata, decode_tool_name: bool)`:
  - Skip field `4` when `decode_tool_name` is `false`.
  - When `true`, decode `(4, 2)` and scan sub-field `(2, 2)`. Store `Some(name)` only for valid non-empty UTF-8 strings so `tool_name` is never `Some("")`.
- Pass `matches!(kind, StepKind::ToolRunning)` from both `db::fold_session_steps` (`src/db.rs:529`) and `pb::read_step`.
- Extend the SQLite `SELECT` predicate in `db::fold_session_steps` to include `(step_type NOT IN (15, 23) AND status = 2)`.
- `.pb` step cache (`"v": 1` in `src/pb/mod.rs`):
  - In `write_pb_cache`, use `filter_map` on steps. Encode `ToolRunning` as `[4, created_ms, tool_name]` when `created_ms > 0` and `tool_name` is `Some`, and omit incomplete rows.
  - In `parse_step_json`, branch on `kind_id == 4` first and validate untrusted disk JSON strictly: `len == 3`, `created_ms > 0`, and non-empty string `tool_name`.
  - In `parse_breakdown_json` (`src/pb/mod.rs:512`), filter `max_context_tokens` with `.filter(|&w| w > 0)` to match `src/db.rs:224`.
- `MetricsAccumulator::fold`:
  - Handle `StepKind::ToolRunning` right after `let Some(metadata) = step.metadata` and return before `session_used`, `Done`, or `Running` logic.
  - Push `(name, since)` into `self.metrics.running_tools` when `since > 0` and `metadata.tool_name` is `Some(name)`.

### 2.3 Bridge Write, Dedup, and Removal (`src/metrics.rs`)

- Pass `&bridge_agents` from §2.1 into `load_session_metrics`.
- Write the bridge when `bridge_context.is_some() || metrics.turn.is_some() || !bridge_tools.is_empty() || !bridge_agents.is_empty()`.
- Omit `"tools"` when empty. Omit `"agents"` when empty.
- Expand unchanged-skip comparison keys (`src/metrics.rs:250`) to `["v", "session", "context", "turn", "tools", "agents"]`.

### 2.4 Quota to `rate_limits` (`src/metrics.rs`)

In `enrich_session_fields` (`src/metrics.rs:285-320`):

- Require `let window = quota.get(key)?.as_object()?;` first so non-object values fail before key checks.
- Reject buckets where `window.get("disabled").and_then(Value::as_bool) == Some(true)`.
- Require `reset = window.get("reset_in_seconds").and_then(Value::as_i64).filter(|&s| s > 0)`.
- Resolve `remaining`:
  - `Some(val)` for `window.get("remaining_fraction")`: require `val.as_f64().filter(|f| (0.0..=1.0).contains(f))`.
  - `None` (absent): accept `0.0` only when `!window.contains_key("remaining_amount")`.

### 2.5 `thinking.enabled` and `prompt_cache.recache_tokens_if_cold` (`src/metrics.rs`)

- On `SessionMetrics`, add `thinking_observed: bool` and move `pending_rebuild: bool` directly from `MetricsAccumulator`.
- In `MetricsAccumulator::fold`, set `self.metrics.thinking_observed |= thinking > 0` on `StepKind::Done | StepKind::Partial` after the `10_000_000` token cap and before the `total_tokens == 0` early return.
- In `enrich_session_fields`:
  - Insert `"thinking": {"enabled": true}` when `absent(object, "thinking")` and either `effort.level` is non-empty or `state.thinking_observed` is `true`.
  - Inside `if let Some(state) = state.filter(|s| s.requests > 0)`, set `"recache_tokens_if_cold"` to `null` when `state.pending_rebuild` is `true`, else `state.latest_usage.map(|[input, _, cached]| input.saturating_add(cached))`.

### 2.6 Autocompact Percentages and `bridge.context.window` (`src/metrics.rs`, `src/hook.rs`)

Execution order in `enrich_session`:

1. `resolve_input_context(object)`: derive true `current` input tokens from raw full-window input and write `context_window.total_input_tokens = current`.
2. `load_session_metrics`: set `read_breakdown = bridge_path.is_some() || input_context.is_some()`. Bind `let autocompact_window = breakdown.as_ref().and_then(|b| b.max_context_tokens);` (guaranteed `> 0` by `db.rs` and `pb/mod.rs`) and store it on `metrics.autocompact_window`.
3. `serialize_bridge_context`:
   - Bind `let autocompact_window = breakdown.and_then(|b| b.max_context_tokens);` once.
   - Compute `window = autocompact_window.or_else(|| input_context.map(|[_, w]| w))` once after the `if/else` categories block.
   - Set `threshold` from `autocompact_window` and compute `Free space` from `window.saturating_sub(used)` when `window > used`.
4. `enrich_context_window`:
   - When `let (Some(limit), Some([current, _, _])) = (state.and_then(|s| s.autocompact_window), input_context)`:
     - Compute `let pct = ((current as f64 / limit as f64) * 100.0).clamp(0.0, 100.0);`.
     - Write `context["used_percentage"] = json!(pct)` and `context["remaining_percentage"] = json!((100.0 - pct).clamp(0.0, 100.0))`.
     - Pass `Some(pct)` to the subsequent `current_usage` backfill check (`used_percentage != Some(0.0)`).
   - Otherwise keep upstream `used_percentage`, backfill `remaining_percentage` only when absent, and run `current_usage` backfill using that `used_percentage`.
5. Set `"version": "2.1.336"` in `src/metrics.rs:274` and `src/hook.rs:249` (and update `src/hook.rs:243` comment).

### 2.7 `workspace.added_dirs` (`src/main.rs`)

- At the end of `backfill_workspace`, if `object.get_mut("workspace")` is a `Value::Object` and `absent(workspace, "added_dirs")`, insert `"added_dirs": []`.
- Forwarded serialization in `main()` remains a single `serde_json::to_vec(&input)` call. `run_target` (`src/main.rs:352-362`) writes child stdin and drains stdout on separate concurrent threads.

## 3. Compatibility, Risks, and Rollback

- **Existing tests requiring intentional contract updates**:
  - `tests/statusline.rs:1009, 1715`: `version` assertions change from `"2.1.295"` to `"2.1.336"`.
  - `tests/statusline.rs:2692, 2704` (`gen_metadata_breakdown_decodes_inline_and_large_blobs`): bridge `window` changes to `512_000` and `Free space` changes to `362_000`.
  - `tests/statusline.rs:2896, 2904` (`cwd_workspace_reciprocal_backfill_preserves_non_object_workspace`): synthesized `workspace` objects now include `"added_dirs": []`.
  - `tests/statusline.rs:3721, 4004, 4013`: `.pb` step cache and `agy-key.json` both stay on `"v": 1`.
  - Existing `ccline_renders_metrics_and_filtered_input` (`4461-4504`) and `pb_and_sqlite_metrics_parity` (`4313-4323`) remain valid.
- **Non-`ccline` latency**: reading one latest `gen_metadata` row adds `< 0.3 ms` on `.db` and `0 ms` on cached `.pb`.
- **Rollback**: reverting the commit or restoring timestamped backups on macOS and Windows restores prior behavior with zero persistent migration.
