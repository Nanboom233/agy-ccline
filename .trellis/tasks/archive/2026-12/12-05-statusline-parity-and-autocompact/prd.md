# PRD: Statusline Parity Mappings, Autocompact Window, and Subagent Role Bound

## Goal

Close all verified parity gaps between `agy` statusline payloads and Claude Code v2.1.336 / `ccline 2.0.1` consumers.
Measure context fill against `agy`'s auto-compact limit, populate missing bridge and stdin fields, and stop oversized subagent prompts from breaking `ccline` at 1 MiB.
Keep `cycle_mode` untouched as passthrough.

## Confirmed Facts

- `ccline 2.0.1` truncates stdin at `1,048,576` bytes (`1 MiB`).
- Across `52` live sessions (`44` macOS and `8` Windows), every top-level key except `subagents` stays within `436` bytes (`< 2.1 KiB` combined).
- Starting in `agy 1.5.23` and `1.5.24`, `agy` copies full subagent prompts (up to `159,524` bytes each) into `subagents[].role` and retains all completed subagents.
- Windows session `b5723d87` reached `970,095` bytes in `subagents` at `26` entries and failed `ccline` with EOF at column `1048576` on the 27th entry (`1,119,712` bytes).
- Across `1,021` local databases and `agy 1.5.23` binary inspection, `agy` records `CheckpointConfig.MaxTokenLimit` (such as `512,000` or `840,000`) in generator metadata. Meanwhile, `agy` computes stdin `used_percentage` against full model capacity (`1,000,000` or `1,048,576`).
- Local sessions contain `3p-5h` quota buckets with `disabled: true` alongside positive `remaining_fraction` and `reset_in_seconds`.
- Official Claude Code docs and all six audited third-party statuslines define no native `cycle_mode` or `permission_mode` field.

## Requirements

### R1. Map active subagents to the `ccline` bridge
- Extract active subagents (`pending`, `running`, or `waiting`) with non-empty `name` from stdin `subagents[]`.
- Write them to bridge `agents[]` as `{"id", "type", "status", "description"?}`, using `name` as `type` and one single-line UTF-8 `description` (`<= 256` bytes) when non-empty.
- Omit bridge `agents` when no subagents are active.
- Include `agents` in bridge write, deduplication, and deletion decisions, even when no session store file exists yet.

### R2. Map running tool calls to the `ccline` bridge
- Decode running tool steps (`status = 2`, non-planner, non-checkpoint) from SQLite `.db` and protobuf `.pb` stores. Require a non-empty tool name and a positive start timestamp.
- Write running tools to bridge `tools[]` as `[{"name", "since"}]` and omit bridge `tools` when empty.
- Include `tools` in bridge write, deduplication, and deletion decisions.
- Store running tool steps in the `.pb` step cache alongside planner and checkpoint steps under cache version `1`.

### R3. Fix quota-to-rate-limit boundary behavior
- Ignore any quota bucket with `disabled: true` so fallback to the alternate bucket (`gemini-*` or `3p-*`) runs normally.
- Require any present `remaining_fraction` to be a finite number in `0.0..=1.0`, rejecting `null`, non-numbers, and out-of-range values.
- Treat an omitted `remaining_fraction` as `0.0` (`used_percentage = 100.0`) only when `remaining_amount` is also absent, `disabled` is not `true`, and `reset_in_seconds > 0`.

### R4. Synthesize `thinking.enabled`
- When top-level `thinking` is absent or `null`, insert `{"enabled": true}` if an `effort.level` exists or if session history contains thinking output tokens.
- Preserve any explicit upstream `thinking` value, including `{"enabled": false}`.

### R5. Populate `prompt_cache.recache_tokens_if_cold`
- Include `recache_tokens_if_cold` whenever `agy-ccline` synthesizes `prompt_cache`.
- Emit `null` when a compaction checkpoint occurred after the latest completed planner turn.
- Otherwise emit the latest completed turn's cached prefix token total (`input + cached`).

### R6. Default `workspace.added_dirs`
- When `workspace` is a JSON object and `added_dirs` is absent or `null`, insert an empty array `[]`.
- Preserve any existing upstream `workspace.added_dirs` value.

### R7. Align context percentages to `agy`'s auto-compact limit
- Compute true current input tokens (`total_input_tokens`) from raw full-window input before rewriting percentages, and keep `context_window_size` equal to the full model window.
- Read generator metadata whenever session context or bridge output needs it, including runs without `ccline` installed.
- When `agy`'s auto-compact limit exists (`> 0`), compute `used_percentage = (current / limit * 100.0)` clamped to `0.0..=100.0`, and set `remaining_percentage = 100.0 - used_percentage`.
- When no auto-compact limit exists, keep upstream `used_percentage` unchanged and backfill `remaining_percentage` only when absent.
- Align bridge `context.window` and `Free space` to the auto-compact limit when present.
- Report Claude Code protocol version `"2.1.336"` in both stdin output and virtual transcripts.

### R8. Truncate oversized `subagents[].role` strings
- Keep the forwarded `subagents[]` array, completed entries, `name`, `model`, `status`, and all other top-level keys unchanged.
- Leave any `subagents[].role` string within `256` UTF-8 bytes untouched.
- Replace any `subagents[].role` longer than `256` UTF-8 bytes with its first non-empty trimmed line, clamped safely on a UTF-8 character boundary to `<= 256` bytes.
- Remove the `role` key from an oversized entry when only whitespace or newlines remain.

## Out of Scope

- Transforming, renaming, stripping, or synthesizing `cycle_mode` or `permission_mode`.
- Synthesizing fields without reliable upstream data (`cost.total_duration_ms`, `prompt_cache.{warm, ttl, expires_at, cache_write_tokens, miss_recache_tokens, miss_causes}`, `fast_mode`, `prompt_id`, `remote`, and `cost.total_lines_*`).
- Changing `context_window.total_output_tokens` or `output_style.name` semantics.
- Editing local or remote user `ccline` or `agy` config files.

## Acceptance Criteria

- [x] AC1: Active subagents populate bridge `agents`, and completed subagents stay out. Bridge updates react to `agents` changes with or without a session store.
- [x] AC2: Running tool steps populate bridge `tools` from `.db` and `.pb`, ignoring non-running or non-tool steps. Parsed `.pb` step caches store running tool entries under `"v": 1`.
- [x] AC3: `rate_limits` skips disabled buckets, falls back to the alternate bucket, rejects invalid or amount-only buckets, and maps omitted `remaining_fraction` with positive `reset_in_seconds` to `100.0%`.
- [x] AC4: `thinking` becomes `{"enabled": true}` from `effort.level` or thinking tokens when absent, and explicit upstream `thinking` values stay untouched.
- [x] AC5: Synthesized `prompt_cache` emits `recache_tokens_if_cold` from the latest completed turn, or `null` immediately after a checkpoint.
- [x] AC6: `workspace.added_dirs` defaults to `[]` on object workspaces when absent and preserves existing arrays.
- [x] AC7: With an auto-compact limit present (with or without `ccline`), `used_percentage`, `remaining_percentage`, and bridge `context.window` measure against that limit (`0..=100`). `total_input_tokens` and `context_window_size` keep true tokens and full window, and `version` equals `"2.1.336"`.
- [x] AC8: Short `role` values (`<= 256` B), completed entries, and `cycle_mode` stay intact. Whitespace-only oversized `role` keys drop. A `> 1.1 MiB` multi-line UTF-8/CJK `subagents` fixture shrinks under `10 KiB` and populates bridge `agents`. Real `ccline` exits `0` on that fixture and writes a valid session state JSON file.
- [x] AC9: All repository formatting, rustdoc, native and Windows-GNU clippy, offline test, and real `ccline` test gates pass, and Rust spec docs match final behavior.
