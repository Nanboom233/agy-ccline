# Implementation Plan: Statusline Parity, Autocompact Window, and Subagent Role Bound

## Ordered Implementation Checklist

1. **Running tool decoding and `.pb` cache entries (`src/db.rs`, `src/pb/mod.rs`)**:
   - Add `StepKind::ToolRunning`, `classify_step` match for `(step_type, 2)` when `step_type` is not `15` or `23`, and `StepMetadata.tool_name`.
   - Update `decode_step_metadata_into` with `decode_tool_name: bool` to decode non-empty UTF-8 `f4.f2`, and pass `matches!(kind, StepKind::ToolRunning)` from `db::fold_session_steps` and `pb::read_step`.
   - Extend SQLite `SELECT` in `db::fold_session_steps` to include `(step_type NOT IN (15, 23) AND status = 2)`.
   - Filter `max_context_tokens` with `> 0` in `parse_breakdown_json` (`src/pb/mod.rs:512`).
   - Keep `.pb` step caches and `agy-key.json` on shared `"v": 1`. Serialize `ToolRunning` via `filter_map` as `[4, created_ms, tool_name]` and parse it strictly in `parse_step_json`.

2. **`workspace.added_dirs` (`src/main.rs`)**:
   - At the end of `backfill_workspace`, insert `"added_dirs": []` when `workspace` is a JSON object and `added_dirs` is absent. Keep `serde_json::to_vec(&input)` untouched.

3. **Metrics, bridge, role truncation, quota, thinking, prompt cache, and autocompact (`src/metrics.rs`, `src/hook.rs`)**:
   - Add private `const MAX_SUBAGENT_ROLE_BYTES: usize = 256;` and `truncate_utf8_line` (first non-empty trimmed line plus MSRV `1.89` `is_char_boundary` scan) in `src/metrics.rs`.
   - Implement `normalize_subagents_and_collect_bridge_agents` to truncate oversized `role` strings once and drop whitespace-only oversized `role` keys. Keep short roles and all other fields intact, and build `bridge_agents` for active entries.
   - Move `pending_rebuild` onto `SessionMetrics`, track `thinking_observed` on `Done | Partial`, and collect `running_tools` (`since > 0`) on `ToolRunning` early in `MetricsAccumulator::fold`.
   - Write non-empty `bridge["agents"]` and `bridge["tools"]`, update bridge write/delete gating, and expand unchanged-skip keys to `["v", "session", "context", "turn", "tools", "agents"]`.
   - Fix `quota -> rate_limits`: require `as_object()`, skip `disabled == true`, reject invalid `remaining_fraction`, and treat absent `remaining_fraction` as `0.0` only when `remaining_amount` is absent and `reset_in_seconds > 0`.
   - Synthesize `thinking: {"enabled": true}` when absent and `effort.level` or `thinking_observed` exists.
   - Add `recache_tokens_if_cold` to `prompt_cache` (`null` when `pending_rebuild` is `true`, else latest `input + cached`).
   - Enable `read_breakdown` when `bridge_path.is_some() || input_context.is_some()`. Prefer `max_context_tokens` once for `bridge.context.window`, recompute `used_percentage` and `remaining_percentage` against `max_context_tokens` (clamped `0..=100`) before `current_usage` backfill, and update `version` to `"2.1.336"` in `src/metrics.rs:274` and `src/hook.rs:243, 249`.

4. **Tests and specs (`tests/support/pb_fixtures.rs`, `tests/statusline.rs`, `.trellis/spec/languages/rust.md`)**:
   - Add one tool-step metadata helper (`f1` + `f4.f2`) in `tests/support/pb_fixtures.rs`.
   - Follow `.trellis/spec/engineering/testing.md`: assert only structured JSON, exit status, and state files at real boundaries. Never match banner, label, or error prose strings.
   - Extend existing single-owner tests instead of adding duplicate suites:
     - `unified_transforms_apply_without_database` (`1009`) and `empty_home_skips_bridge_but_still_spawns_child` (`1715`): update `version` to `"2.1.336"`.
     - `invalid_quota_windows_are_rejected_and_third_party_fallback_applies` (`1104-1118`): add `disabled: true` fallback, omitted `remaining_fraction` (`100.0`), `null` rejection, and `remaining_amount`-only rejection.
     - `planner_rows_synthesize_prompt_cache_and_api_duration` (`1379-1393`) and `checkpoint_counts_one_rebuild_and_api_duration_survives_token_filter` (`1396-1409`): assert `recache_tokens_if_cold` value and post-checkpoint `null`.
     - `current_usage_backfills_from_latest_done_step_and_preserves_untouched_fields` (`2768-2799`) and `partial_and_output_only_rows_count_session_usage_without_cache_state` (`1412-1471`): assert `thinking.enabled` from `effort` and `thinking` tokens plus explicit `false` preservation.
     - `gen_metadata_breakdown_decodes_inline_and_large_blobs` (`2660-2710`) and `ccline_directory_gate_skips_bridge_creation_but_keeps_session_metrics` (`2615-2631`): update `bridge.context.window` (`512_000`) and `Free space` (`362_000`), and assert autocompact `used_percentage` / `remaining_percentage` (with clamping and without `ccline`).
     - `cwd_workspace_reciprocal_backfill_preserves_non_object_workspace` (`2879-2918`): assert `workspace.added_dirs` default `[]` and existing array preservation.
     - `pb_and_sqlite_metrics_parity` (`4259-4324`) and `pb_cache_malformed_upgrade_and_live_refold` (`3989-4061`): add `status = 2` running-tool `.db`/`.pb` parity and step cache roundtrip under `"v": 1`.
   - Add only two new tests for the unowned R1+R8 gap:
     - Add one offline boundary test for `subagents[].role` and `bridge.agents`. Assert short roles (`<= 256` B), completed entries, and `cycle_mode` stay intact. Assert whitespace-only oversized roles drop, a `> 1.1 MiB` UTF-8/CJK payload shrinks under `10 KiB`, and `bridge.agents` tracks active entries (including dedup and no-DB runs).
     - Add one `CCLINE_TEST_BIN` real-process test piping a `> 1.1 MiB` `b5723d87`-class payload through `agy-ccline -- <ccline>`. Assert exit status `0`, non-empty stdout bytes, and valid `<CCLINE_HOME>/state/sessions/<session_id>.json` with `last_input.subagents.len() == 27`. Do not match any prose strings.
   - Update `.trellis/spec/languages/rust.md` to match the final contracts.

## Validation Commands

- `cargo fmt --check`
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`
- `cargo clippy --all-targets -- -D warnings`
- `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
- `env -u CCLINE_TEST_BIN cargo test --test statusline`
- `CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test --test statusline`
- `cargo build --release --locked`
- Run Windows MSVC verification on `nanboom_laptop` before any remote binary replacement.

## Risky Files and Rollback Points

- `src/metrics.rs`: keep `resolve_input_context` ahead of auto-compact percentage rewriting so `total_input_tokens` uses raw full-window input. Keep `truncate_utf8_line` UTF-8 safe and leave `cycle_mode` untouched.

## Pre-Start Checks

- Run `python3 -B ./.trellis/scripts/task.py validate 12-05-statusline-parity-and-autocompact`.
- Confirm zero unresolved P0/P1 audit findings.
- Obtain explicit user approval of the final planning summary before running `task.py start`.
