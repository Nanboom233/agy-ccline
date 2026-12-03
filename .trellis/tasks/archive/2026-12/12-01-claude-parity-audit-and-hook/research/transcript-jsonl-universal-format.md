# Research: Universal Virtual Transcript JSONL Format & Antigravity `transcript.jsonl` Audit

Date: 2026-12-02
Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## 1. Real Antigravity `transcript.jsonl` Audit (Host Evidence)

Inspected 7 recent Antigravity `transcript.jsonl` files (plus inventory of all 867 sessions under `~/.gemini/antigravity-cli/brain/`):
- **Path mismatch in `agy 1.5.20` CLI (verbatim byte-verified across 5/5 recent sessions)**:
  - Raw `jq -r '.last_input.transcript_path'` (verified via `xxd`, 116 B ASCII; `src/` never reads or mutates `transcript_path`) for all 5 most recent sessions (`b13c73f9`, `8d195aaf`, `cdd7c35b`, `20eab757`, `5ec28c3c`) is `/Users/minami/.gemini/antigravity/brain/<id>/.system_generated/logs/transcript.jsonl`.
  - `test -e` on all 5 exact paths returns `false` (`/Users/minami/.gemini/antigravity/brain` is a real non-symlink dir containing only 7 stale Nov 12–17 sessions); replacing `/antigravity/` with `/antigravity-cli/` returns `true` for all 5 (`/Users/minami/.gemini/antigravity-cli/brain` -> `/Volumes/User Data/agents/.gemini/antigravity-cli/brain`, actively updated through Dec 2 03:57).
  - Scope caveat: confirmed on this macOS `agy 1.5.20` CLI host (`BuildStatusLineData` emits the `antigravity` base while CLI writes to `antigravity-cli`); even on hosts/modes where `transcript_path` does exist on disk, its contents are Antigravity's native JSONL schema rather than Claude Code's JSONL schema.
- **Sizes**: Current session `b13c73f9` = `5,957,500 B` (`3,714` lines, max `25.4 KB/line`); across 867 sessions: p50 `144.6 KB`, p90 `660 KB`, max `8.1 MB`. Passing/merging raw multi-MB Antigravity transcripts in memory on every 300 ms statusline tick is impractical and exceeds OS env limits (Windows 32 KB, Linux 128 KB).
- **Schema vs Claude Code JSONL**:
  - Antigravity top-level keys: `type`, `source`, `status`, `step_index`, `created_at`, `content`, plus flat `model`, `input_tokens`, `output_tokens`, `cache_read_tokens` on `PLANNER_RESPONSE`/`CHECKPOINT`.
  - Disjoint `type` enum space: `USER_INPUT`, `SYSTEM_MESSAGE`, `PLANNER_RESPONSE`, `GENERIC`, `ERROR_MESSAGE`, `CHECKPOINT`, `EPHEMERAL_MESSAGE`.
  - Zero overlap with Claude fields: none of `message`, `usage`, `costUSD`, `sessionId`, `timestamp`, `uuid`, `requestId`, `isSidechain`, `summary` exist at any depth.
- **Official GitHub Issue confirmation**:
  - [`google-antigravity/antigravity-cli#744`](https://github.com/google-antigravity/antigravity-cli/issues/744) (opened `2026-08-03`, still **open**, labels `bug`, `comp:conversations`, `1.1.10`, confirmed on `1.2.12`, `1.5.17`, and our `1.5.20`): `[Bug]: status-line JSON field transcript_path wrongly refers to path ~/.gemini/antigravity/... instead of ~/.gemini/antigravity-cli/...`. Official docs at `https://antigravity.google/docs/cli/statusline` also still print the wrong `~/.gemini/antigravity/brain/...` example.
  - [`google-antigravity/antigravity-cli#1165`](https://github.com/google-antigravity/antigravity-cli/issues/1165) confirms the three separate brain roots (`antigravity-cli/brain`, `antigravity-ide/brain`, `antigravity/brain`).
- **`agy-hud` (`franksde/agy-hud` v0.1.20) verbatim source verification**:
  - Verified directly from `franksde/agy-hud` (`src/main.ts`, `src/statusline.ts`, `src/tokenMetrics.ts`): declares `transcript_path?: string` on `Payload` (`statusline.ts:21`) but **never reads or opens `transcript_path` anywhere**.
  - Reads native `agy` stdin JSON (1s timeout working around `antigravity-cli#698`) + `~/.cache/agy-hud/quota_cache.json` + `.git/HEAD`; optional token-metrics line opens `~/.gemini/antigravity-cli/conversations/<conversation_id>.db` read-only via `node:sqlite` (`SELECT data FROM gen_metadata ORDER BY idx`, `?immutable=1` when `-wal`/`-shm` absent), completely bypassing `transcript_path`.
  - Note: a separate repo `icebear0828/agy-hud` reads `transcript_path` with a fallback to `brain/<conversation_id>/.system_generated/logs/transcript.jsonl`.

## 2. Exact Field & Deduplication Matrix Across Claude Code JSONL Consumers

Primary sources:
- `sirmalloc/ccstatusline`: `src/types/TokenMetrics.ts`, `src/utils/jsonl-metrics.ts`, `src/utils/jsonl-blocks.ts`
- `jarrodwatts/claude-hud`: `src/transcript.ts`, `src/types.ts`
- `Owloops/claude-powerline`: `src/utils/claude.ts`, `src/segments/metrics.ts`
- `ryoppippi/ccusage` (via `xpzouying/claude-code-statusline`): `usageDataSchema`, `createUniqueHash`, `docs/guide/cost-modes.md`
- `martinemde/starship-claude`: `plugin/bin/starship-claude`

| Field | `ccstatusline` | `claude-hud` | `claude-powerline` | `ccusage` | `starship-claude` |
|---|---|---|---|---|---|
| `type` | `assistant` | `assistant` | `assistant` | implicit (`message.usage`) | `summary` only |
| `timestamp` | yes | yes | **required** (drops if missing) | **required** | no |
| `sessionId` | stdin | no | path/stdin | yes | stdin |
| `message.id` | **dedup key** | **dedup key** | **half of dedup hash** | **half of dedup hash** | no |
| `requestId` | no | no | **half of dedup hash** | **half of dedup hash** | no |
| `message.model` | stdin | yes | yes | yes | no |
| `message.stop_reason` | final-record gating | no | no | no | no |
| `message.usage` | yes (4 token fields) | yes (4 token fields) | yes (4 token fields) | yes (4 token fields) | no |
| `costUSD` | no (stdin) | no (stdin) | yes (when present) | yes (auto/display modes; `0` treated as real!) | no |
| `isSidechain` | yes (`false` = main chain) | yes (`false` = context) | yes | ignored | no |
| `isApiErrorMessage` | yes (`false` = valid block) | no | no | yes | no |
| `summary` | no | no | no | no | **yes** (on `type: "summary"`) |

## 3. Universal Compact Virtual JSONL Design (2–3 Lines, ~550 Bytes)

Synthesizing **at most 3 compact lines** from `agy`'s SQLite `SessionMetrics` (already computed in <1 ms) satisfies **all 5 Claude Code consumers simultaneously** without double-counting, without inflating current context to cumulative totals, and well below Windows's 32 KB / Linux's 128 KB env limits:

1. **Line 1 (optional — only when prior turns have nonzero tokens `delta = totals - latest_turn`)**:
   - `type: "assistant"`, `timestamp: <first_step_iso>`, `sessionId`, `cwd`, `version: "2.1.295"`, `isSidechain: false`, `isApiErrorMessage: false`, `requestId: "agy-req-0"`, `message: { id: "agy-msg-0", model, stop_reason: "end_turn", usage: { input_tokens: prior_input, output_tokens: prior_output, cache_creation_input_tokens: 0, cache_read_input_tokens: prior_cached } }`
   - Omits `costUSD` (avoid splitting or duplicating cost across lines).
2. **Line 2 (latest completed turn — or single fallback record when DB is empty but stdin has usage/cost)**:
   - `type: "assistant"`, `timestamp: <last_step_iso or now_iso>`, `sessionId`, `cwd`, `version: "2.1.295"`, `isSidechain: false`, `isApiErrorMessage: false`, `requestId: "agy-req-1"`, optional `costUSD` (**only** when `cost.total_cost_usd` is a valid non-negative number; omitted when absent so `ccusage` does not treat a fabricated `0` as real cost), `message: { id: "agy-msg-1", model, stop_reason: "end_turn", usage: { input_tokens: latest_input, output_tokens: latest_output, cache_creation_input_tokens: 0, cache_read_input_tokens: latest_cached } }`.
   - Guarantees:
     - Sum of Line 1 + Line 2 = **exact cumulative session tokens** (`uncached_input`, `total_output`, `cached_input`).
     - Last `assistant` line (Line 2) = **exact latest turn's tokens** (so context-from-transcript fallbacks read current context, not lifetime cumulative totals!).
     - Distinct `(message.id, requestId)` pairs + `stop_reason: "end_turn"` satisfy every deduplicator (`ccstatusline`, `claude-hud`, `claude-powerline`, `ccusage`).
3. **Line 3 (optional — when `session_name` / `conversation_title` is non-empty)**:
   - `{"type":"summary","summary":"<session_name>"}` (satisfies summary-reading tools).

### Path Strategy
- Compute the Claude Code project slug from `cwd` / `workspace.current_dir` (Claude Code encodes non-alphanumeric chars like `/`, `\`, `:`, `.`, `_`, spaces to `-`, e.g. `/Users/minami/.agents/statusline/agy-ccline-src` -> `-Users-minami--agents-statusline-agy-ccline-src`; safe ASCII fallback if `cwd` empty).
- Virtual file exposed read-only at `<config_dir>/projects/<slug>/<session_id>.jsonl` across `$CLAUDE_CONFIG_DIR` (if set), `~/.claude`, and `~/.config/claude` — merged non-destructively with real disk entries and **never masking a real file if it already exists on disk**.
- In `-- <target>` mode (when `session_id` is non-empty and the virtual transcript is active), also point stdin `transcript_path` to `<primary_config_dir>/projects/<slug>/<session_id>.jsonl` (where `<primary_config_dir>` is `$CLAUDE_CONFIG_DIR` if set, else `~/.claude`) so tools that open `stdin.transcript_path` (`ccstatusline`, `claude-hud`) read the exact same in-memory universal Claude JSONL instead of `agy`'s broken/incompatible path.
