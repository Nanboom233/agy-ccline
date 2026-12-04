# Research: Statusline Parity, Autocompact Window, and 1 MiB Stdin Limit

Date: 2026-12-05.
Primary sources: official Claude Code docs, official Antigravity CLI docs, `Haleclipse/CCometixLine` (`ccline 2.0.1`) source, and `/Users/minami/.local/bin/agy` (`1.5.23`) binary inspection.
Host evidence: read-only session inventories on macOS (`44` `ccline` files, `1,021` `.db` files) and Windows `nanboom_laptop` (`8` `ccline` files).

## 1. Windows `EOF at line 1 column 1048576` Root Cause and Performance Data

`CCometixLine` (`src/input.rs:325`, `src/main.rs:58-60`) reads at most `MAX_INPUT_BYTES = 1_048_576` bytes (`1 MiB`) from `stdin`.
When forwarded JSON exceeds `1_048_576` bytes, `ccline` cuts the stream mid-string and reports `EOF while parsing a string at line 1 column 1048576`.

Observed Windows session `b5723d87-d38d-4343-8fdd-e24fe3750d55` on `nanboom_laptop`:

- Last saved `last_input` compact JSON size before freeze: `972,156` bytes.
- `subagents` alone used `970,095` bytes (`99.79%`) across `26` items (`24` completed, `2` running).
- All other `23` keys combined used `< 2,100` bytes (`quota` peaked at `401` bytes).
- Six `trellis-implement` entries held `145,678` to `159,524` raw bytes each in `role` (`967,828` serialized bytes total).
- A 27th `invoke_subagent` step added `~145` KiB, pushing forwarded JSON to `1,119,712` bytes (`> 1,048,576`) and freezing `ccline`.

Direct `ccline 2.0.1` boundary reproduction (macOS `ccline` and Windows `ccline.exe`, isolated temp `CCLINE_HOME`):

- Valid JSON of `1,048,576` bytes (`1 MiB`): exits `0` and parses cleanly.
- Valid JSON of `1,048,577` bytes (`1 MiB + 1`): exits `0` and prints `EOF while parsing an object at line 1 column 1048576` to `stdout`.
- `b5723d87` plus one cloned `trellis-implement` item (`27` subagents, `1,119,712` bytes): reproduces the exact screenshot error on both macOS and Windows.

All-keys inventory across `52` live sessions (`44` macOS and `8` Windows, `28` top-level keys):

- `subagents` peaked at `970,095` B (`p95 = 388,533` B). Every other key stayed `<= 436` B (`quota` `436` B, `workspace` `315` B, `context_window` `291` B, `prompt_cache` `185` B, `cycle_mode` `6` B).
- Starting in `agy 1.5.23` and `1.5.24`, `agy` copies full `invoke_subagent.Prompt` text (up to `159,524` B per item) into `subagents[].role` instead of the `20`–`49` B `Role`.
- `agy` keeps all completed subagents in `subagents[]` for the entire session (up to `144` completed items in `cee10d58`).

Interleaved A/B `ccline 2.0.1` performance measurements (isolated temp `CCLINE_HOME`, `2` warmups + `20` pairs on macOS, `1` warmup + `10` pairs on Windows `nanboom_laptop`):

| Host / Dataset | Variant | Payload (B) | `state` JSON (B) | `min` (ms) | `p50` (ms) | `p95` (ms) | `mean` (ms) | EOF err |
|---|---|---:|---:|---:|---:|---:|---:|---|
| macOS `b5723d87` (`26` sub) | Raw | `972,156` | `972,325` | `7.221` | `7.513` | `7.921` | `7.556` | No |
| macOS `b5723d87` (`26` sub) | Role `<= 256` B | `7,903` | `8,072` | `3.581` | `3.867` | `4.239` | `3.889` | No |
| macOS `b5723d87` (`27` sub) | Raw | `1,119,712` | None | `6.145` | `6.326` | `6.707` | `6.340` | Yes (`@1048576`) |
| macOS `b5723d87` (`27` sub) | Role `<= 256` B | `8,024` | `8,193` | `3.478` | `3.686` | `3.890` | `3.685` | No |
| macOS `cee10d58` (`144` sub) | Raw | `423,043` | `423,158` | `4.475` | `4.660` | `4.811` | `4.669` | No |
| macOS `cee10d58` (`144` sub) | Role `<= 256` B | `35,096` | `35,211` | `2.765` | `3.090` | `3.230` | `3.080` | No |
| Windows `b5723d87` (`26` sub) | Raw | `972,156` | `972,325` | `70.676` | `71.976` | `199.934` | `95.428` | No |
| Windows `b5723d87` (`26` sub) | Role `<= 256` B | `7,903` | `8,072` | `65.978` | `67.468` | `195.263` | `90.448` | No |
| Windows `b5723d87` (`27` sub) | Raw | `1,119,712` | None | `59.057` | `61.111` | `63.552` | `61.096` | Yes (`@1048576`) |
| Windows `b5723d87` (`27` sub) | Role `<= 256` B | `8,024` | `8,193` | `66.446` | `70.181` | `199.347` | `92.752` | No |

Pure JSON parse, truncate, and serialize timing (`20` runs, macOS Python):

- `b5723d87` (`27` sub): `p50` drops from `3.106 ms` (no truncation) to `1.740 ms` (with `role <= 256` B).
- `cee10d58` (`144` sub): `p50` drops from `1.231 ms` to `0.866 ms`.
- Pipe safety (`src/main.rs:352-362`): `run_target` writes child stdin and drains child stdout on separate concurrent threads and ignores `BrokenPipe`.

## 2. Claude Code v2.1.336 Autocompact Window Contract vs `agy`

Official Claude Code v2.1.336 (`CHANGELOG.md`, `code.claude.com/docs/en/statusline.md`):

- `context_window.used_percentage` measures `total_input_tokens` against the auto-compact window when auto-compact is on, or against `context_window_size` when auto-compact is off.
- `context_window.remaining_percentage` equals `100 - used_percentage`.
- Full-window share remains `total_input_tokens * 100 / context_window_size`.

`CCometixLine` (`ccline 2.0.1`) consumption:

- `metrics/usage.rs:187-211`: `context` uses `used_percentage / 100.0` for `{pct}%`, bars, and severity, while `{tokens}` reads `total_input_tokens` and `{window}` reads `context_window_size`.
- `state/bridge.rs:34-43` and `metrics/live.rs:163-165`: `bridge.context.threshold` holds the compaction threshold. `bridge.context.window` holds the compaction window for `context.breakdown` ratios and `Free space`.
- `version.rs`: highest current version gate in `ccline 2.0.1` is `2.1.293`.

Live `agy 1.5.23` data (`42` matched sessions, `1,021` `.db` files) and ARM64 Mach-O disassembly (`0x1017c8b3c`, `0x1017e2600`, `0x103477738`):

- `agy` computes `used_percentage = 100 * estimated_tokens_used / context_window_size` (full window), never dividing by `max_context_tokens`.
- `gen_metadata` `ContextWindowMetadata` field `4` (`max_context_tokens`) stores `CheckpointConfig.MaxTokenLimit` directly with no extra multiplier.
- Observed `max_context_tokens` counts across `1,021` `.db` files: `128,000` (`4`), `160,000` (`3`), `256,000` (`98`), `512,000` (`842`), `840,000` (`45`), and `983,040` (`13`).
- On `1,000,000`-token and `1,048,576`-token models, `max_context_tokens` varied between `512,000` and `840,000`. Session `9d15e3e9` exceeded `512,000` at `532,130` tokens (raw `used_percentage = 50.75%`).

## 3. Parity Mappings Between `agy` and `ccline 2.0.1`

1. **`bridge.agents` (`ccline` `activity.agents`)**:
   - `agy` stdin provides `subagents: [{ name, role?, model?, status }]` (`running` or `completed`).
   - `ccline` `state/bridge.rs:79-91` and `metrics/live.rs:197-215` read `bridge.agents: [{ id, type, status, description? }]`, filter active entries (`pending`, `running`, `waiting`), and render `{count} running[ · {types}]`.
2. **`bridge.tools` (`ccline` `activity.tools`)**:
   - Across `10` recent `.db` files, `step_type = 132` with `status = 2` identifies running tool calls. All `3,142` tool rows carry non-empty `metadata.f4.f2` and `metadata.f1`, while `0` non-tool rows carry `metadata.f4`.
   - `ccline` `state/bridge.rs:71-77` and `metrics/live.rs:170-195` read `bridge.tools: [{ name, since, agent? }]` and render the longest-running tools and elapsed duration.
   - Scope limit: SQLite `.db` writes `status = 2` rows immediately. `.pb` snapshots flush on terminal statuses or generator metadata appends and can lag until the next flush.
3. **`quota` -> `rate_limits` edge defects**:
   - `agy` `StatusLineQuotaBucket` contains `{ remaining_fraction (omitempty), remaining_amount (omitempty), reset_time, reset_in_seconds, disabled }`.
   - Eight local sessions contained `3p-5h` with `disabled: true`, including one with `remaining_fraction = 0.62429327` and `reset_in_seconds = 17165`.
   - Go `float32` `omitempty` can omit `remaining_fraction` at `0.0` while keeping `reset_in_seconds > 0` and omitting `remaining_amount`.
4. **`thinking.enabled`**:
   - Official Claude Code schema defines `thinking: { "enabled": bool }`.
   - `ccline` hides `effort` when `thinking.enabled == false`, and `claude-powerline` reads `thinking.enabled` directly.
   - `agy` signals thinking through `model.effort` or `StepMetadata.usage[3]` (`thinking_output_tokens > 0`).
5. **`prompt_cache.recache_tokens_if_cold`**:
   - `ccline` `metrics/projection.rs:253-273` reads `recache_tokens_if_cold` for `cache.cold_cost`.
   - Official Claude Code docs define it as current cached prefix tokens, or `null` immediately after compaction until the next completed request.
6. **`workspace.added_dirs`**:
   - Official Claude Code schema sets `workspace.added_dirs` to `[]` when no extra directories exist.
7. **`cycle_mode` passthrough**:
   - Official Claude Code docs and all six major third-party statuslines (`ccline`, `ccstatusline`, `claude-hud`, `claude-powerline`, `starship-claude`, `cship`) define no native `permission_mode` or `cycle_mode` stdin field.
   - Keep `cycle_mode` untouched as passthrough.
