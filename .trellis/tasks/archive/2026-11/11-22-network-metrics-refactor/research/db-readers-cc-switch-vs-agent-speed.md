<Research: db-readers-cc-switch-vs-agent-speed>
- **Query**: Deep comparison of how `zoefix/agent-speed` and `farion1231/cc-switch` read Antigravity (`agy`) local SQLite conversation DBs, cross-checked against local `agy 1.5.14` real data for TTFT, TPS, cache TTL/hit, and in-flight generations.
- **Scope**: mixed (external GitHub repos `zoefix/agent-speed` + `farion1231/cc-switch` + local `agy 1.5.14` SQLite DBs, read-only)
- **Date**: 2026-11-22

## Findings

### Files Found

| Source / File Path | Description |
|---|---|
| `zoefix/agent-speed` — `spec/METRICS.md` | Measurement spec (§3.3 timing, §4.8 Antigravity, §5.4 DB polling, §6.3 live rate) |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/IO/SQLite.swift` | C SQLite3 wrapper (`SQLITE_OPEN_READONLY`, `immutable=1`, `SQLiteBlob` incremental I/O) |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/AntigravityDatabase.swift` | WAL/immutable opening, cursor SQL queries, 1 MiB blob size guard + skimming |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/AntigravityReader.swift` | Stateful incremental reader, identity reset, stale WAL handle cleanup |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/AntigravityParser.swift` | `PLANNER_RESPONSE` extraction, phase machine, dedupe, model/effort resolution |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/AntigravityBlobs.swift` | Hand-written protobuf decoder + `GenerationSkim` incremental walker |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/AntigravityRecords.swift` | Field-to-struct mappings (`AntigravityUsage`, `AntigravityStepMetadata`, etc.) |
| `zoefix/agent-speed` — `macos/Sources/AgentSpeedCore/Antigravity/Protobuf.swift` | Wire-type 0/1/2/5 validating protobuf reader & `Timestamp` decoder |
| `farion1231/cc-switch` — `src-tauri/src/services/session_usage_agy.rs` | Syncs `transcript_full.jsonl` + native DB timing/models into `proxy_request_logs` |
| `farion1231/cc-switch` — `src-tauri/src/services/session_usage_agy/native_models.rs` | `prost`-based `steps` + `gen_metadata` reader for model attribution, TTFT, and latency |
| `farion1231/cc-switch` — `src-tauri/src/session_manager/providers/agy.rs` | `transcript_full.jsonl` parser, `open_db` / `open_db_immutable`, `conversation_summaries.db` |
| Local `agy 1.5.14` — `<macos-home>/.gemini/antigravity-cli/conversations/00000000-0000-4000-8000-000000000001.db` | Active conversation DB (69 `PLANNER_RESPONSE` steps, 69 `gen_metadata` rows) |

---

### 1. `zoefix/agent-speed` Antigravity DB Reader

#### Discovery & SQLite Open Flags (`SQLite.swift`, `AntigravityDatabase.swift`, `METRICS.md` §4.8 & §5.4)
- **Discovery** (`METRICS.md:815-824`): scans `<store>/conversations/<uuid>.db` (excluding symlinks, `*-backup`, `.db-wal`, `.db-shm`, `conversation_summaries.db`). Stores: `~/.gemini/antigravity-cli`, `~/.gemini/antigravity`, `~/.gemini/antigravity-ide`.
- **Open flags & WAL/SHM handling** (`SQLite.swift:26-56`, `AntigravityDatabase.swift:44-58,108-116`):
  - If `<db>-wal` does **not** exist AND DB header bytes 18–19 are `[2, 2]` (WAL mode), opens with `SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOMUTEX` and URI `file:<encoded>?immutable=1` (`SQLite.swift:29,51-56`, `AntigravityDatabase.swift:48-52`).
  - Otherwise opens `SQLITE_OPEN_READONLY | SQLITE_OPEN_NOMUTEX` (no URI), falling back to `immutable=1` **only** if `<db>-wal` still does not exist (`AntigravityDatabase.swift:51-56`).
  - Sets `sqlite3_busy_timeout(db, 2000)` (`2 s`, `SQLite.swift:22,41`) and `PRAGMA query_only = 1` (`SQLite.swift:44`).
  - **Stale handle / WAL cleanup guard** (`AntigravityDatabase.swift:108-116`): an immutable handle is marked stale as soon as `-wal` appears or `.db` stat changes; a `mode=ro` handle opened alongside `-wal` is marked stale as soon as `-wal` disappears (so it does not pin a deleted `-shm` when `agy` exits). On query error over a reused handle, `AntigravityReader.swift:46-49` drops and reopens once.
  - **Polling & transactions** (`METRICS.md:2412-2423`, `AntigravityDatabase.swift:119-121`): reads inside `BEGIN ... COMMIT`, throttled to at most once every `500 ms` per dirty DB; idle connections close after `60 s` (LRU max 16 open).

#### Exact SQL Queries & 1 MiB Size Guard (`AntigravityDatabase.swift:10,41,62-81,150-158`, `METRICS.md:841-846`)
Uses per-table `idx` cursors (`-1` initially) inside one read transaction (`maxBlobBytes = 1_048_576`):
```sql
-- New steps (plus re-read open steps: WHERE idx IN (...) in chunks of 200):
SELECT idx, step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END
FROM steps WHERE idx > ?1 ORDER BY idx, rowid

-- Generations (guards against huge prompt-embedded blobs):
SELECT idx, rowid,
  CASE WHEN typeof(size) = 'integer' AND size <= 1048576 AND length(data) <= 1048576 THEN data END,
  CASE WHEN typeof(data) = 'blob' THEN length(data) END
FROM gen_metadata WHERE idx > ?1 ORDER BY idx, rowid

-- Executors & trajectory metadata:
SELECT idx, CASE WHEN length(data) <= 1048576 THEN data END FROM executor_metadata WHERE idx > ?1 ORDER BY idx, rowid
SELECT CASE WHEN length(data) <= 1048576 THEN data END FROM trajectory_metadata_blob ORDER BY rowid LIMIT 1
```
- **Oversized `gen_metadata` skimming** (`AntigravityDatabase.swift:133-138,165-170`, `AntigravityBlobs.swift:224-319`, `METRICS.md:851-862`): when `data` returns `NULL` and `1 <= length(data) <= 64 MiB` (`maxSkimBytes`), `SQLiteBlob` (`sqlite3_blob_open` + `sqlite3_blob_read`, never `substr()`) walks only field headers (`min(20, rem)` bytes per field) to extract `step_indices` (`f2`, up to 64 KiB) and `chat_model` (`f1`) -> `response_model` (`f19`) and `model_display_name` (`f21`) (`<= 4096 B`), stopping at `maxSkimReads = 4096`. **Note**: `agent-speed` does **not** skim `time_to_first_token` (`f11`), `streaming_duration` (`f12`), or `usage` (`f4`) from `gen_metadata`!

#### Protobuf Decoder & Field Numbers (`Protobuf.swift`, `AntigravityBlobs.swift:85-151`, `AntigravityRecords.swift:5-133`, `METRICS.md:891-904`)
Hand-written zero-copy wire reader (`Protobuf.swift:166-304`) supporting wire types `0` (varint <= 10 bytes), `1` (fixed64), `2` (length-delimited), `5` (fixed32). Rejects field `0`, wire types `3/4/6/7`, truncated/overlong varints; ignores unknown fields and wrong wire types; last occurrence wins for scalars/nested messages (`Protobuf.swift:241-271`).
- **`steps.metadata` (`CortexStepMetadata`)**: `created_at` (`1`), `viewable_at` (`6`), `finished_generating_at` (`7`), `completed_at` (`8`), `model_usage` (`9`), `last_completed_chunk_at` (`22`), `started_at` (`32`).
- **`ModelUsageStats` (`steps.metadata.f9`)**: `input_tokens` (`2`), `output_tokens` (`3`), `cache_write_tokens` (`4`, ignored/0), `cache_read_tokens` (`5`), `message_id` (`7`), `thinking_output_tokens` (`9`), `response_output_tokens` (`10`), `response_id` (`11`), `service_tier` (`13`). Rejects step as malformed if any token field `> 10_000_000` (`AntigravityBlobs.swift:7,97-98`).
- **`gen_metadata.data` (`CortexStepGeneratorMetadata`)**: `chat_model` (`1`) -> `response_model` (`19`), `model_display_name` (`21`); `step_indices` (`2`, repeated uint32 packed or unpacked).
- **`executor_metadata.data`**: `termination_reason` (`1`), `last_step_idx` (`3`), `cascade_config` (`10`) -> `planner_config` (`1`) -> `model_name` (`28`) and `completion_config_override` (`56`) -> `thinking_level` (`19`).
- **`trajectory_metadata_blob.data`**: `workspaces` (`1` -> `1`), `created_at` (`2`), `parent_conversation_id` (`5`), `workspace_uris` (`7`), `subagent_spec` (`8`), `nesting_depth` (`17`).
- **Step enums** (`AntigravityRecords.swift:122-132`, `METRICS.md:900-903`): `step_type` `14` = `USER_INPUT`, `15` = `PLANNER_RESPONSE`; open statuses `{1 PENDING, 2 RUNNING, 8 GENERATING, 9 WAITING, 11 QUEUED}`; terminal `{3 DONE, 4 INVALID, 5 CLEARED, 6 CANCELED, 7 ERROR, 12 INTERRUPTED}`; failed `{6, 7, 12}`.

#### Formulas, In-Flight Estimation, Errors & Deduplication
- **Timing & TPS** (`METRICS.md:200-215,922-925,951-957`, `AntigravityParser.swift:139-148`):
  - `startMs = metadata.createdMs` (`steps.metadata.f1`)
  - `endMs = metadata.finishedGeneratingMs ?? metadata.lastCompletedChunkMs ?? metadata.completedMs` (`f7 ?? f22 ?? f8`); if all 3 missing, falls back to `times.max()` with `startMs = nil`.
  - **Does NOT read `ChatModelMetadata.time_to_first_token` (`f11`) or `streaming_duration` (`f12`)** (`METRICS.md:956-957` explicitly notes *"it is not used"* and `firstMs` is left `null` for Antigravity, `METRICS.md:212-214`).
  - **End-to-end speed** (`METRICS.md:210-211`): `startMs' = min(startMs, endMs - 500)`, `speed = output / ((endMs - startMs') / 1000)` (**includes TTFT + retries**, unlike decode-only TPS!).
- **Tokens** (`AntigravityRecords.swift:24-33`, `METRICS.md:963-973`):
  - `input = input_tokens + cache_read_tokens` (because `agy` `input_tokens` excludes cached tokens)
  - `cachedInput = cache_read_tokens` (`f5`)
  - `cacheWriteInput = 0` (`f4` deprecated/ignored)
  - `output = output_tokens > 0 ? output_tokens : thinking_output_tokens + response_output_tokens`
  - `reasoning = thinking_output_tokens` (`f9`)
- **In-flight / Active generations** (`AntigravityParser.swift:223-256`, `METRICS.md:928-949,2447-2456`):
  - `PLANNER_RESPONSE` rows with open status `{1,2,8,9,11}` emit **no** `ResponseRecord` yet (`AntigravityParser.swift:135`), are added to `openSteps` for re-querying (`AntigravityReader.swift:102-103`), and set `phase = .generating` with `inFlightStartMs = created_at`.
  - Live rate (`METRICS.md:2447-2451`) estimates in-flight tokens over a `3000 ms` window using `recentSpeed` of the last 3 measured responses (`METRICS.md:2434-2439`).
- **Errors & Dedupe** (`AntigravityParser.swift:129,137-138,148`):
  - Failed statuses `{6, 7, 12}` keep token totals with `startMs = nil` (excluded from speed).
  - Forked copied history (`created_at < trajectory.createdMs - 2000 ms`) is dropped.
  - Global FIFO dedupe key (`65,536` entries): `model_usage.response_id` (`f11`) else `message_id` (`f7`) else `"antigravity:<uuid>:<idx>"`.

---

### 2. `farion1231/cc-switch` Antigravity Reader

#### Architecture: Hybrid JSONL + Native SQLite (`session_usage_agy.rs`, `providers/agy.rs`, `native_models.rs`)
Unlike `agent-speed` (pure SQLite), `cc-switch` uses **two** data sources:
1. **Primary usage/token/status source**: `brain/<id>/.system_generated/logs/transcript_full.jsonl` (`providers/agy.rs:118-128`, `session_usage_agy.rs:253-273`), scanning across `~/.gemini/antigravity-cli/brain`, `~/.gemini/antigravity/brain`, and `~/.cc-switch/agy/<provider>/antigravity-cli/brain` (`providers/agy.rs:32-49`).
   - Filters `type == "PLANNER_RESPONSE" && status == "DONE"` (`session_usage_agy.rs:254`) with deduplicated `step_index` (latest JSONL line wins, `providers/agy.rs:51-66`).
   - Reads `input_tokens`, `output_tokens`, `cache_read_tokens`, `cache_write_tokens` from JSONL (`session_usage_agy.rs:267-270`, `providers/agy.rs:940-944`), noting `input` excludes cache and `output` includes thinking (`session_usage_agy.rs:361-364`).
2. **Native SQLite DB (`conversations/<id>.db`)** (`native_models.rs:106-240`) — queried **only** for `PLANNER_RESPONSE` steps that either need model resolution (Orchestrator / subagent / missing model) or lack timing (`latency_ms <= 0`) (`session_usage_agy.rs:215-247,396-431`).

#### SQLite Open Flags, Fingerprint & Queries (`providers/agy.rs:274-338`, `native_models.rs:135-176`)
- **`native_models.rs:167-174`** (usage/timing sync):
  - Flags: `OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX`, `busy_timeout(Duration::ZERO)` (**does not block** on an exclusive writer; comment at lines 171-172: *"Normal SQLite reads include the WAL; immutable mode would miss live generations"*).
  - Opens a `conn.transaction()` and prepares two point-lookup queries per wanted `step_index`:
    ```sql
    SELECT metadata FROM steps WHERE idx=?1 AND step_type=15
    SELECT data FROM gen_metadata WHERE idx=?1
    ```
    Notice it uses `steps.metadata` field `20 -> 3` (`GenerationReference.index` -> `gen_metadata.idx`) rather than scanning all `gen_metadata` rows (`native_models.rs:8-18,182-197`)!
  - **Pitfall fixed in `native_models.rs:15-17`**: Proto3 omits `GenerationReference.index` (`f20.f3`) when `generation_index == 0`, so `#[prost(uint64, tag = "3")] index: u64` defaults to `0` rather than `Option` (covered by unit test `uses_step_references_including_zero_instead_of_generation_order`, `native_models.rs:386-414`).
  - **Change detection** (`native_models.rs:135-154`): builds `native_state_fingerprint` from `(db_mtime, db_len, wal_mtime, wal_len)` so steady-state syncs skip reopening `.db` files unless `.db` or `.db-wal` changes (`session_usage_agy.rs:61-68`).
- **`providers/agy.rs:295-338`** (session list `trajectory_meta` & `conversation_summaries.db`):
  - Tries `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` + `busy_timeout(0)` + probe `SELECT 1 FROM sqlite_master LIMIT 1`.
  - Falls back to `file:<abs>?immutable=1` (`SQLITE_OPEN_URI`) on `SQLITE_CANTOPEN` (14) (checkpointed WAL DB without `-shm`), **but explicitly refuses `immutable=1` if `<db>-wal` has `len > 0`** (`has_nonempty_wal`, lines 280-293, 319-322) so uncheckpointed WAL rows are never silently missed!

#### Protobuf Decoding, Orchestrator Attribution, Timing & Cache (`native_models.rs:7-104,201-238`, `session_usage_agy.rs:115-372`)
- **Separate defensive `prost` decodes** (`native_models.rs:20-62,201-235`):
  - Decodes `gen_metadata.data -> f1` (`ChatModelMetadata`) **three separate times** (`GenerationModelId` `f21`, `GenerationMetadata` `f19`, `GenerationTiming` `f11`+`f12`) so an unexpected wire type on one field (e.g. `f21` or `f11`) never hides `f19` model attribution!
- **Orchestrator / subagent model attribution** (`session_usage_agy.rs:115-146,285-340`, `native_models.rs:213-233`):
  - Transcript `Model Selection` / field `21` often shows mode labels (`Orchestrator (Carbon/Argon/Neon)` or `Gemini Flash` / `gemini-flash-worker-agy`).
  - Maps field `19` (`response_model`):
    - `gemini-pro-orchestrator` -> `gemini-4-carbon`
    - `gemini-pro-orchestrator-argon` / `gemini-pro-orchestrator-g1-pro` -> `gemini-4-argon`
    - `gemini-pro-orchestrator-neon` -> `gemini-4-neon`
    - `gemini-flash-worker-agy` -> `gemini-4-hydrogen`
  - Priority: concrete tiered field `21` (if not generic orchestrator/worker alias) -> mapped `orchestrator_model` from `f19` -> raw `f19` -> fallback `"gemini-4-hydrogen"` for worker alias -> preserves prior DB model if native DB is temporarily unreadable (`session_usage_agy.rs:303-337`).
- **TTFT & Latency** (`native_models.rs:47-104`):
  - `first_token_ms = f11.seconds * 1000 + f11.nanos / 1_000_000` (`ChatModelMetadata.time_to_first_token`)
  - `streaming_ms = f12.seconds * 1000 + f12.nanos / 1_000_000` (`ChatModelMetadata.streaming_duration`)
  - `latency_ms = first_token_ms + streaming_ms` (returns `None` unless both `f11` and `f12` are present and `latency_ms > 0`, `native_models.rs:96-104`, verified by `reads_first_token_and_streaming_durations_without_hiding_the_model`, lines 522-564).
  - **Does NOT compute TPS** from SQLite; only stores `latency_ms` and `first_token_ms` in `proxy_request_logs`.
- **Cache handling** (`session_usage_agy.rs:148-169,267-270,340-346`):
  - Reads `cache_read_tokens` and `cache_write_tokens` from JSONL for cost accounting (`cost_columns`), **not** cache hit ratio or TTL.

---

### 3. Cross-Check Against Local `agy 1.5.14` Real Data (`00000000-0000-4000-8000-000000000001.db`)

#### Other Tables / Fields & In-Flight Rows
- Checked unions across all 69 `gen_metadata` rows (`session-a`), `executor_metadata` (`idx=6,7` fields `[1,2,3,9,10,11,16,17,18]`), `trajectory_metadata_blob` (fields `[1,2,3,6,7,15,18]`), and `conversation_summaries.db` (`conversation_summaries` + FTS5 tables):
  - `gen_metadata` top fields union: `[1, 2, 3, 4, 8]`.
  - `ChatModelMetadata` fields union: `[1, 2, 3, 4, 8, 9, 10, 11, 12, 16, 17, 19, 20, 21]` (`f6` `last_cache_index` never present).
  - `ModelUsageStats` fields union: `[1, 2, 3, 5, 6, 7, 8, 9, 10, 11, 12]` (`f4` `cache_write_tokens`, `f13` `service_tier`, `f14..f17` token details never present; `f8` `response_header` only ever contains `sessionID`).
  - **Conclusion**: **None of the inspected rows in `gen_metadata.data`, `steps.metadata`, `executor_metadata.data`, `trajectory_metadata_blob.data`, or `conversation_summaries.db` exposed cache TTL or `expires_at`**.
- **In-flight status check** across 6 most recent DBs (`mode=ro`):
  - Active `subagent-a.db`: `[(idx=177, step_type=132, status=2 RUNNING, meta=6808B)]`
  - Active `session-a.db`: `[(idx=252, step_type=132, status=1 PENDING, meta=513B), (idx=251, step_type=132, status=2 RUNNING, meta=1003B)]`
  - No `step_type=15` (`PLANNER_RESPONSE`) rows were observed in `GENERATING` (`8`) while tools ran; `PLANNER_RESPONSE` rows had already transitioned to `status=3` (`DONE`) and `gen_metadata` was already written.

#### Timing Comparison (`finished_generating_at - created_at` vs `time_to_first_token + streaming_duration`)
Across all **69** `PLANNER_RESPONSE` rows in `00000000-0000-4000-8000-000000000001.db` (joined via `steps.metadata` `f20.f3` -> `gen_metadata.idx`):
- **`(finished_generating_at - created_at) - (time_to_first_token + streaming_duration)`**:
  - `min = -2.45 ms`, **`p50 = 0.15 ms`**, `max = +0.73 ms` (virtually identical!).
- **`viewable_at` (`f6`) vs `created_at` (`f1`) & `finished_generating_at` (`f7`)**:
  - `viewable_at - created_at` matches `time_to_first_token` (`f11`) to `< 0.5 ms`!
  - `finished_generating_at - viewable_at` matches `streaming_duration` (`f12`) to `< 0.6 ms`!
- **Decode TPS (`output_tokens / streaming_duration`) vs End-to-End TPS (`output_tokens / (finished_generating_at - created_at)`)** — concrete samples:

| Step / Gen | `ttft` (`f11`) | `stream` (`f12`) | `f7 - f1` | `v - c` (`f6 - f1`) | `f - v` (`f7 - f6`) | `out` | Decode TPS (`out / f12`) | E2E TPS (`out / (f7-f1)`) |
|---|---|---|---|---|---|---|---|---|
| `s=2 / g=0` | `3980.3 ms` | `3790.5 ms` | `7770.9 ms` | `3980.3 ms` | `3790.6 ms` | `568` | **`149.8 tok/s`** | `73.1 tok/s` |
| `s=14 / g=3` | `4930.1 ms` | `435.0 ms` | `5365.2 ms` | `4930.2 ms` | `435.1 ms` | `176` | **`404.6 tok/s`** | `32.8 tok/s` |
| `s=230 / g=61` | `5689.0 ms` | `207.5 ms` | `5896.6 ms` | `5689.1 ms` | `207.5 ms` | `66` | **`318.1 tok/s`** | `11.2 tok/s` |
| `s=236 / g=63` | `6694.5 ms` | `47402.7 ms` | `54097.9 ms` | `6694.6 ms` | `47403.3 ms` | `4868` | **`102.7 tok/s`** | `90.0 tok/s` |
| `s=241 / g=65` | `30443.4 ms` | `21444.9 ms` | `51889.0 ms` | `30443.8 ms` | `21445.2 ms` | `2647` | **`123.4 tok/s`** | `51.0 tok/s` |

- **Match with `ccline v2` `timing.tps`**: `ccline` (`src/metrics/live.rs:102` and `cometix/hooks/ccline.ts:171`) defines `timing.tps` as *"Output tokens per second while the main loop's last answer streamed"* (`output * 1000 / (last - first)`), i.e. **decode TPS excluding TTFT**. Thus `output_tokens / streaming_duration` (or `output_tokens / (finished_generating_at - viewable_at)` if `gen_metadata` were unavailable) matches `ccline`'s contract, whereas `agent-speed`'s end-to-end TPS would drastically under-report short answers (e.g. `11.2` vs `318.1 tok/s` on `s=230`).

#### Cache Hit Behavior Across Consecutive Turns in `session-a` & `ccline` Mapping
Across all 69 `PLANNER_RESPONSE` rows in `session-a`:
- **Initial cold turns**: `s=2 (g=0)`: `in=13,240, cr=0` (`0.0%`); `s=6 (g=1)`: `in=18,372, cr=0` (`0.0%`).
- **Warm turns**: from `s=12 (g=2)` onward (`in=3,924, cr=18,373` -> `82.4%`), 66/67 remaining turns have `cr > 0` (typically `88%–99.2%` hit, where `hit_ratio = cache_read_tokens / (input_tokens + cache_read_tokens)`).
- **Idle-gap behavior (non-fixed TTL)**:
  - `s=27 (g=7)` after `gap = 620.1 s` (10.3 min): `in=2,295, cr=27,656` -> **`92.3%` hit**
  - `s=127 (g=38)` after `gap = 379.8 s` (6.3 min): `in=145,553, cr=8,192` -> **`5.3%` hit** (major partial cache miss / rebuild)
  - `s=182 (g=47)` after `gap = 291.6 s` (4.9 min): `in=6,110, cr=198,994` -> **`97.0%` hit**
  - `s=241 (g=65)` after `gap = 1176.2 s` (19.6 min): `in=2,336, cr=278,445` -> **`99.2%` hit**
- **Implications for `ccline v2` `prompt_cache` (`src/metrics/usage.rs:360-405`)**:
  - `ccline` renders `[{left}][{cold}][ · {hit}% hit]` (`usage.rs:145`).
  - `hit` (`{hit}% hit`) requires `caching_observed != Some(false)`, `requests > 1` (`usage.rs:394`), and `hit_ratio: 0.0..=1.0`.
  - `{left}` countdown requires BOTH `warm: true` AND `expires_at` (`> now`); if `expires_at` is absent/expired or `warm: false`, `ccline` renders `"cold"` (`usage.rs:369-389`). Because Gemini implicit caching does **not** expose a real TTL or `expires_at` in SQLite (surviving 19.6 min on `s=241` yet partially missing at 6.3 min on `s=127`), any `ttl` / `expires_at` fed to `ccline` would be an empirical heuristic (e.g. based on last `finished_generating_at` + assumed window) or omitted/flagged appropriately.

### External References

- [zoefix/agent-speed `spec/METRICS.md`](https://github.com/zoefix/agent-speed/blob/main/spec/METRICS.md) — §3.3 timing, §4.8 Antigravity, §5.4 polling, §6.3 live rate
- [zoefix/agent-speed `AntigravityDatabase.swift`](https://github.com/zoefix/agent-speed/blob/main/macos/Sources/AgentSpeedCore/Antigravity/AntigravityDatabase.swift) — SQLite open/WAL rules, queries, 1 MiB guard
- [zoefix/agent-speed `AntigravityBlobs.swift`](https://github.com/zoefix/agent-speed/blob/main/macos/Sources/AgentSpeedCore/Antigravity/AntigravityBlobs.swift) — Protobuf field decoding & `GenerationSkim`
- [farion1231/cc-switch `session_usage_agy.rs`](https://github.com/farion1231/cc-switch/blob/main/src-tauri/src/services/session_usage_agy.rs) — Antigravity session sync, orchestrator attribution
- [farion1231/cc-switch `native_models.rs`](https://github.com/farion1231/cc-switch/blob/main/src-tauri/src/services/session_usage_agy/native_models.rs) — `steps` + `gen_metadata` `prost` reader, `f11`/`f12` timing
- [farion1231/cc-switch `providers/agy.rs`](https://github.com/farion1231/cc-switch/blob/main/src-tauri/src/session_manager/providers/agy.rs) — `open_db` / `open_db_immutable` WAL safety rules

### Related Specs

- `.trellis/spec/engineering/architecture.md`
- `.trellis/spec/engineering/data-contracts.md`

## Caveats / Not Found

- `zoefix/agent-speed` intentionally ignores `gen_metadata` fields `f11`/`f12` (`time_to_first_token`, `streaming_duration`) and computes end-to-end TPS including TTFT, which differs from `ccline v2`'s decode-only `timing.tps` contract.
- `farion1231/cc-switch` relies on `transcript_full.jsonl` for token/cache counters and queries SQLite (`steps` + `gen_metadata`) only when orchestrator/subagent model or timing (`f11`/`f12`) is missing; it does not compute TPS or cache hit ratio.
- None of the inspected `agy` SQLite DBs or `conversation_summaries.db` exposed Gemini implicit cache TTL or `expires_at`, and `cache_write_tokens` (`f4`) was `0` or absent in the `agy 1.5.14` samples.
