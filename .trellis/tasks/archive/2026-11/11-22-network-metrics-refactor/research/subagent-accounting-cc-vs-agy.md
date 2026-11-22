<Research: subagent-accounting-cc-vs-agy>
- **Query**: Check whether statusline statistics (`cache` hit/miss, `timing.ttft`, `timing.tps`, `context`, `cost`, `quota`) include subagents — both in original Claude Code (`cc` + `ccline v2.0.1`) and in current `agy 1.5.14` + `agy-ccline`.
- **Scope**: mixed (local SQLite DBs + `agy` binary + `<project-dir>` + `CCometixLine v2.0.1` + Claude Code official docs + `cc-switch`)
- **Date**: 2026-11-22 (Historical pre-single-file audit referencing retired `src/db.rs` and `src/lib.rs`. Current `step_type = 23` reset and `lost >= 64000` rules live in `src/main.rs` and `../design.md`.)

## Executive Summary

| Metric (`ccline` / statusline) | Original Claude Code (`cc` + `ccline v2.0.1`) | Current `agy 1.5.14` + `agy-ccline` |
|---|---|---|
| `cache` (`prompt_cache` hit/miss/TTL) | **Main conversation only** (subagents explicitly excluded) | **Main conversation only** for `invoke_subagent` (separate `<child_uuid>.db`); **Caveat**: `Orchestrator` mode writes worker `step_type=15` rows into the same DB |
| `timing.ttft` (`bridge` `Turn.ttft_ms`) | **Main conversation only** (`ccline.ts` skips `e.agentId !== undefined`) | **Main conversation only** (`db.rs` reads `<session_id>.db` only); **Caveat**: `Orchestrator` worker `step_type=15` rows share the same DB |
| `timing.tps` (`bridge` `Turn.tps`) | **Main conversation only** (`ccline.ts` skips `e.agentId !== undefined`) | **Main conversation only** (`db.rs` reads `<session_id>.db` only); **Caveat**: `Orchestrator` worker `step_type=15` rows share the same DB |
| `context` (`context_window`) | **Main conversation only** (most recent main API response; `subagentStatusLine` renders each task's own context separately) | **Main conversation only** (from `agy` stdin `context_window` / `current_usage`) |
| `cost` (`cost.total_cost_usd`) | **Session-wide (includes subagents)**: accumulates estimated cost across all API calls in the session | **Maps `agy` `cost.total_usd` only** (`lib.rs` ignores `cost.subagent_usd`; see Caveats on whether `total_usd` already sums `subagent_usd`) |
| `quota` (`rate_limits`: `5h` / `7d` / `spend`) | **Account / gateway-wide** (subagents share and consume the same subscription/gateway limits) | **Account-wide** (`agy` `quota.{gemini,3p}-{5h,weekly}`, shared across main and subagents) |
| Separate subagent display | `subagentStatusLine` (`task.*` metrics via `src/metrics/task.rs`) + `activity.tools` / `activity.agents` (note: Claude Code v2.1.323 removed `subagentStatusLine`) | Not forwarded yet (`agy` `StatusLineData` has `[]StatusLineSubagent`, not consumed by `agy-ccline`) |

---

## Findings

### 1. Original Claude Code (`cc`) + `CCometixLine v2.0.1`

#### Official Claude Code Stdin Schema (`https://code.claude.com/docs/en/statusline`)
- **`prompt_cache` (`cache` metric)**: Main conversation only. Docs state explicitly:
  - *"appears after the main conversation’s first API response."*
  - *"The `prompt_cache` object summarizes how the session’s main conversation is using the prompt cache... **Claude Code doesn’t count subagent requests in these statistics.**"*
- **`context_window` (`context` metric)**: Main conversation only. Docs describe it as *"the live context window from the most recent API response"* (`total_input_tokens` = `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`).
- **`cost.total_cost_usd` (`cost` metric)**: **Includes subagents**. Docs state: *"The `cost.total_cost_usd` field accumulates the estimated cost of all API calls in the current session."* (Confirmed in `anthropics/claude-code` / `claude-agent-sdk` tracking where `total_cost_usd` aggregates delegated subagent API costs while raw `context_window` / `prompt_cache` counters remain main-loop only.)
- **`rate_limits` (`quota.5h`, `quota.7d`, `quota.spend`)**: Account/gateway-wide (`claude.ai` Pro/Max/Ultra subscription rolling windows or gateway spend limit); subagent calls count against the same user/account quota.

#### `CCometixLine v2.0.1` Companion Mod (`mod/cometix/hooks/ccline.ts`) & Subagent Renderer (`src/metrics/task.rs`)
- **`timing.ttft` & `timing.tps`** (written to `bridge/<session>.json` under `turn`, read by `src/metrics/live.rs`): **Main loop only**.
  - `ccline.ts:195-197` (`on('turn.step')`):
    ```ts
    // Subagents' requests pass straight through.
    on('turn.step', async function* ($, e, next) {
      if (e.agentId !== undefined) return yield* next(e)
    ```
  - `ccline.ts:238-240` (`on('turn.complete')`):
    ```ts
    if (e.agentId === undefined) {
      live.turn = { ...live.turn, duration_ms: e.durationMs, ended_at: await now($) }
    }
    ```
- **Live tool & subagent activity**: `ccline.ts:248-267` (`on('tool.call')` and `on('agent.spawn')`) DOES track subagent running tools (`agent: e.agentId`) and `$.agent.list()` into `bridge.<session>.agents` / `tools` for `activity.tools` / `activity.agents`.
- **Separate subagent lines**: `README.md:92-100, 160` and `src/metrics/task.rs:1-4` explain `subagentStatusLine`, where `ccline` renders per-task rows (`task.label`, `task.name`, `task.elapsed`, `task.status`, `task.trend`, plus `model`, `context`, `effort` via synthetic `Input`) rather than mixing subagents into main-line `cache`, `timing.ttft`, `timing.tps`, or `context`.

---

### 2. Current `agy 1.5.14` + `agy-ccline`

#### Source Inspection (`<project-dir>`)

| File | Behavior Observed |
|---|---|
| `src/db.rs:88` | Opens **only** the main session DB: `let db_path = conv_dir.join(format!("{session_id}.db"));` |
| `src/db.rs:97` | Queries **only** completed planner steps in that DB: `SELECT metadata FROM steps WHERE step_type = 15 AND status = 3 AND length(metadata) <= 1048576 ORDER BY idx ASC` |
| `src/db.rs:161-180` | Computes `TurnMetrics` (`ttft_ms = v.abs_diff(c)`, `stream_ms = f.abs_diff(v)`, `tps = output_tokens as f64 / (stream_ms as f64 / 1000.0)`, `duration_ms = f.abs_diff(c)`) from the last `step_type = 15` row in `<session_id>.db` |
| `src/db.rs:190-200` | Computes `CacheMetrics` across `step_type = 15` rows in `<session_id>.db` with miss predicate: `cached == 0 \|\| (cached.saturating_mul(2) < prev && (cached as f64 / turn_total as f64) < 0.50)` |
| `src/lib.rs:87-93` | Maps `agy` stdin `cost.total_usd` -> `cost.total_cost_usd` (`subagent_usd` is not read) |
| `src/lib.rs:108-137` | Maps `agy` stdin `quota.{gemini\|3p}-{5h,weekly}` -> `rate_limits.{five_hour,seven_day}` |
| `src/lib.rs:139-147` | Maps `agy` stdin `telemetry.cache` (`requests`, `hit_ratio`, `misses`, `last_miss_cause`, `caching_observed`) -> `prompt_cache` |

#### Live Database Verification (`00000000-0000-4000-8000-000000000001` & Spawned Children)

1. **`conversation_summaries.db` (`?mode=ro`)**:
   - Parent: `('00000000-0000-4000-8000-000000000001', '<session-title>', 439, 0, '', 'CASCADE_RUN_STATUS_IDLE', '2026-11-21 23:35:22.029628+00:00')`
   - Child 1: `('00000000-0000-4000-8000-000000000011', '', 214, 1, 'trellis-research', 'CASCADE_RUN_STATUS_RUNNING', '2026-11-21 22:34:46.121863+00:00')`
   - Child 2: `('00000000-0000-4000-8000-000000000012', '', 59, 1, 'research', 'CASCADE_RUN_STATUS_IDLE', '2026-11-21 23:31:04.461172+00:00')`

2. **Parent DB `00000000-0000-4000-8000-000000000001.db` (`?mode=ro&immutable=1`)**:
   - Initial probe `(step_type, has_subtrajectory, COUNT(*))`: `[(132, 0, 238), (15, 0, 128), (101, 0, 54), (14, 0, 17), (90, 0, 2)]` (grew to 130 `step_type = 15` rows during follow-up probe).
   - **All rows have `has_subtrajectory = 0`**. Zero subagent LLM turns (`step_type = 15`) are stored in the parent DB.
   - Confirmed `step_type` / `CortexStep` payload proto mappings from `<macos-home>/.local/bin/agy`:
     - `14` (`payload` field `19`): `USER_INPUT`
     - `15` (`payload` field `20`): `PLANNER_RESPONSE`
     - `90` (`payload` field `103`): `ephemeral_message` (`EphemeralMessage`)
     - `101` (`payload` field `114`): `system_message` (`SystemMessage`)
     - `132` (`payload` field `140`): `generic` (`Generic` tool call, including `invoke_subagent` / `send_message`)

3. **Child DBs (`00000000-0000-4000-8000-000000000011.db` & `00000000-0000-4000-8000-000000000012.db`)**:
   - `subagent-a`: `nesting=1`, `parent_id=00000000-0000-4000-8000-000000000001`, `steps=[(15, 3, 59), (90, 3, 1), (101, 3, 12), (132, 2, 1), (132, 3, 159)]`, `gen_metadata=59`, model=`('gemini-4-hydrogen-tiered-high', 'Gemini 4 Hydrogen (High)')`.
   - `subagent-b`: `nesting=1`, `parent_id=00000000-0000-4000-8000-000000000001`, `steps=[(15, 3, 17), (90, 3, 1), (101, 3, 3), (132, 3, 46)]`, `gen_metadata=17`, model=`('gemini-4-hydrogen-tiered-high', 'Gemini 4 Hydrogen (High)')`.
   - Subagent turns live **exclusively** inside their own `<child_uuid>.db`, completely isolated from `db.rs` when `agy-ccline` inspects `00000000-0000-4000-8000-000000000001.db`.

4. **Verification of Cache Misses in `session-a` (`Total requests=130, misses=6`)**:
   Running `db.rs`'s exact predicate across all 130 `step_type = 15, status = 3` rows in `00000000-0000-4000-8000-000000000001.db` showed **none** of the misses came from subagents or auxiliary calls — every miss is a genuine parent `PLANNER_RESPONSE` turn:
   - `MISS #1`: `step_idx=127`, `gidx=38`, `model=Gemini 4 Neon (XHigh)`, `prev_model=Gemini 4 Neon (XHigh)`, `gap=379.8s`, `in=145553`, `cr=8192`, `prev_warm=143442`, `hit=5.3%`, `out=1468` (long ~6.3m idle gap -> implicit cache partial expiry/drop).
   - `MISS #2`: `step_idx=299`, `gidx=85`, `model=Gemini 4 Carbon (High)`, `prev_model=Gemini 4 Neon (XHigh)`, `gap=1345.7s`, `in=349764`, `cr=0`, `prev_warm=343347`, `hit=0.0%`, `out=1377` (model switch `Neon -> Carbon` + ~22.4m idle gap).
   - `MISS #3`: `step_idx=342`, `gidx=93`, `model=Gemini 4 Carbon (High)`, `prev_model=Gemini 4 Carbon (High)`, `gap=68.6s`, `in=389499`, `cr=0`, `prev_warm=381924`, `hit=0.0%`, `out=2228` (server-side implicit cache miss).
   - `MISS #4`: `step_idx=368`, `gidx=102`, `model=Gemini 4 Carbon (High)`, `prev_model=Gemini 4 Carbon (High)`, `gap=1.8s`, `in=404468`, `cr=0`, `prev_warm=401034`, `hit=0.0%`, `out=101` (server-side implicit cache miss).
   - `MISS #5`: `step_idx=371`, `gidx=103`, `model=Gemini 4 Carbon (High)`, `prev_model=Gemini 4 Carbon (High)`, `gap=570.4s`, `in=405193`, `cr=0`, `prev_warm=401034`, `hit=0.0%`, `out=225` (~9.5m idle gap).
   - `MISS #6`: `step_idx=428`, `gidx=123`, `model=Gemini 4 Carbon (High)`, `prev_model=Gemini 4 Carbon (High)`, `gap=8.5s`, `in=443710`, `cr=0`, `prev_warm=435370`, `hit=0.0%`, `out=156` (server-side implicit cache miss).

---

### 3. Special Case: `agy` Orchestrator Mode vs `invoke_subagent`

- **`invoke_subagent` (standard subagents, e.g. `trellis-research` / `research`)**: Spawns separate conversations (`nesting_depth = 1`, `parent_conversation_id = <parent>`) in separate `<child_uuid>.db` files. `agy-ccline` (`db.rs`) never reads them, so `cache`, `timing.ttft`, and `timing.tps` remain **strictly main-conversation-only**.
- **Orchestrator mode (`gemini-pro-orchestrator*` + `gemini-flash-worker-agy`)**: Per `farion1231/cc-switch` (`src-tauri/src/services/session_usage_agy/orchestrator_tests.rs:1-120`), when a session runs in Antigravity's Orchestrator mode (`model.(*orchestratorRoleState)` strings also present in `<macos-home>/.local/bin/agy`), both orchestrator planner turns and `gemini-flash-worker-agy` worker turns are recorded as `step_type = 15` (`PLANNER_RESPONSE`) rows **inside the same `<session_id>.db`**.
  - Because `agy-ccline/src/db.rs:97` queries all `step_type = 15 AND status = 3` rows in `<session_id>.db` without filtering worker models/roles, **if** a session uses Orchestrator mode, worker responses would currently be interleaved into `TurnMetrics` (`ttft_ms`, `tps`) and `CacheMetrics` (`hit_ratio`, `misses`). (No Orchestrator rows existed in `00000000-0000-4000-8000-000000000001.db`.)

---

### 4. `agy` Binary `StatusLineCost` / `StatusLineSubagent` Inspection

- `<macos-home>/.local/bin/agy` contains Go struct metadata:
  - `types.StatusLineData` (`store.BuildStatusLineData`, `SetTelemetry`)
  - `types.StatusLineCost` with `TotalUSD json:"total_usd"` and `SubagentUSD json:"subagent_usd"`
  - `[]types.StatusLineSubagent`
- `agy-ccline/src/lib.rs:87-93` reads only `cost.total_usd` and forwards it as `cost.total_cost_usd`.

---

## Related Specs & Files

- `<project-dir>/src/db.rs`
- `<project-dir>/src/lib.rs`
- `<project-dir>/src/main.rs`
- [Claude Code Status line docs](https://code.claude.com/docs/en/statusline)
- [CCometixLine `v2.0.1` `ccline.ts`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/mod/cometix/hooks/ccline.ts)
- [CCometixLine `v2.0.1` `src/metrics/task.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/metrics/task.rs)
- [CCometixLine `v2.0.1` `README.md`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/README.md)

## Caveats / Not Verified

- **Whether `agy` `cost.total_usd` already includes `cost.subagent_usd` or reports main-only cost**: `<macos-home>/.local/bin/agy` is stripped (`nm` has no symbol table for `store.BuildStatusLineData`), so static string/type inspection confirmed both `total_usd` and `subagent_usd` exist in `types.StatusLineCost`, but did not establish whether `total_usd` sums `subagent_usd` or excludes it. Checking a live `agy` statusline stdin payload during an active subagent session is needed to confirm that arithmetic.
- **`Claude Code` `subagentStatusLine` status**: Confirmed documented in `CCometixLine v2.0.1` `README.md`; note from prior task context that recent Claude Code releases (`v2.1.323`) removed `subagentStatusLine`.
</Research: subagent-accounting-cc-vs-agy>


---

## Cache Miss False-Positive & Compaction Audit (2026-11-22)

### 1. Live DB Triggered Rows (`db.rs` rule: `cr == 0 || (cr * 2 < prev_warm && cr / cur_tot < 0.50)`)

- **`00000000-0000-4000-8000-000000000001.db` (`198` `step_type=15, status=3` rows -> `11` misses)**:
  - **10 genuine misses** (`#1`–`#10`): `#1` `idx=127` (`147,564 -> in=145,553, cr=8,192, 5.3%, gap=399.4s`), `#2`–`#10` (`idx=299, 342, 368, 371, 428, 497, 503, 510, 525`, all `cr=0, 0.0%` on `349k–500k` contexts).
  - **1 compaction false positive (`missed 23.9k`)**: `#11` `idx=542` (`prev idx=538`: `in=3,589, cr=508,062, tot=511,651` -> `mid=[132, 101, 23]` -> `cur`: `in=23,936, cr=0, tot=23,936, 0.0%, gap=83.2s`). `step_type = 23` (`CORTEX_STEP_TYPE_CHECKPOINT`, payload field `30`) at `idx=541` was context compaction.
- **`00000000-0000-4000-8000-000000000003.db` (`489` rows -> `23` misses)**:
  - **22 genuine misses** (all `cr=0` on `84k–507k` contexts), **1 compaction false positive**: `#11` `idx=869` (`prev idx=857..`: `511,458 -> mid=[..., 23] -> 24,218, cr=0`).
- **`00000000-0000-4000-8000-000000000004.db` (`920` rows -> `93` misses)**:
  - **87 genuine misses** (all `cr=0`), **6 compaction false positives** (`#7` `idx=1773`, `#31` `idx=2352`, `#47` `idx=2935`, `#70` `idx=3465`, `#84` `idx=3778`, `#88` `idx=3892` — all preceded by `step_type=23`, dropping from `357k–512k` to `20.8k–24.3k`).
- **0 large-new-input (`c`) false positives** appeared in the 3 DBs under the current rule, though `db.rs` lacks protection if `cr` stays near `prev_warm` while `turn_total` grows or after compaction/small turns.

### 2. Claude Code `2.1.258` Native Formula (`chunk-darxmw8c.js` `class tQe` + `zCe`)

- **`expectedDrop` (`zCe`)**: Compaction (`hV`) and tool-result clearing (`WCn`) call `expectDrop`; drops within TTL are recorded as `"expected"` (`expectedRebuilds++`), **not** `misses`.
- **Miss threshold (`class tQe.record`)**:
  - `C = prev.input + prev.cacheRead + prev.cacheCreation`, `I = cur.input + cur.cacheRead + cur.cacheCreation`
  - `F = Math.min(C, I)` (shared-prefix ceiling — prevents large new input from triggering a false miss!)
  - `B = F - cur.cacheRead` (lost tokens on shared prefix)
  - `is_miss = cur.cacheRead < F * 0.95 && B >= 2000` (`h3r = 2000` minimum lost-token threshold)
