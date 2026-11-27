# Claude Code Status Line Contract

## Sources

- Official documentation: `https://code.claude.com/docs/en/statusline` (fetched via `https://code.claude.com/docs/en/statusline.md` on 2026-11-25).
- Official changelog reference: `https://code.claude.com/docs/en/changelog`.

## Execution Contract

- Configuration lives under `statusLine` in settings:
  - `type`: `"command"`
  - `command`: shell command string or script path
  - `padding`: optional integer, default `0`
  - `refreshInterval`: optional integer in seconds, minimum `1`
  - `hideVimModeIndicator`: optional boolean
- Claude Code runs the command in a shell (`sh` on POSIX; Git Bash when installed or PowerShell on Windows).
- Claude Code sends one JSON object on `stdin`.
- Claude Code passes terminal dimensions in `COLUMNS` and `LINES` environment variables on each run.
- Claude Code displays `stdout` only when the command exits with code `0`.
- `stdout` supports multiple lines, ANSI SGR color sequences, and OSC 8 hyperlinks.
- Updates are debounced at `300 ms`. A newer trigger cancels an in-flight run.

## Stdin JSON Schema

Fields marked optional are omitted when inapplicable. Fields marked nullable may be `null` before the first API response or after compaction.

| Field Path | Type | Optional / Nullable | Official Meaning |
| --- | --- | --- | --- |
| `cwd` | `string` | required | Current working directory. Same value as `workspace.current_dir`. |
| `session_id` | `string` | required | Unique session identifier. |
| `session_name` | `string` | optional | Custom session name (`--name`, `/rename`) or AI-generated title. Absent when only a default slug exists. |
| `prompt_id` | `string` | optional | UUID of the user prompt currently being processed. Absent before the first user input. |
| `transcript_path` | `string` | required | Path to the conversation transcript file. |
| `model.id` | `string` | required | Current model identifier. |
| `model.display_name` | `string` | required | Current model display name. |
| `workspace.current_dir` | `string` | required | Current working directory. |
| `workspace.project_dir` | `string` | required | Directory where the session started. |
| `workspace.added_dirs` | `string[]` | required (`[]` when empty) | Extra directories added via `/add-dir` or `--add-dir`. |
| `workspace.git_worktree` | `string` | optional | Linked git worktree name when inside a `git worktree add` directory. Absent in the main tree. |
| `workspace.repo.host` | `string` | optional | Git `origin` remote host (for example `github.com`). Absent outside git or without `origin`. |
| `workspace.repo.owner` | `string` | optional | Git `origin` owner or GitLab subgroup namespace path. |
| `workspace.repo.name` | `string` | optional | Git `origin` repository name. |
| `version` | `string` | required | Claude Code version string (for example `"2.1.90"`). |
| `output_style.name` | `string` | required | Current output style name (for example `"default"`). |
| `cost.total_cost_usd` | `number` | required | Estimated cumulative session cost in USD (includes subagents). |
| `cost.total_duration_ms` | `number` | required | Cumulative active wall-clock time of the session in milliseconds. |
| `cost.total_api_duration_ms` | `number` | required | Total time spent waiting for API responses in milliseconds. |
| `cost.total_lines_added` | `number` | required | Cumulative lines of code added in the session. |
| `cost.total_lines_removed` | `number` | required | Cumulative lines of code removed in the session. |
| `context_window.total_input_tokens` | `number` | required | Input tokens currently in context (`input_tokens + cache_creation_input_tokens + cache_read_input_tokens`), `0` before first response. |
| `context_window.total_output_tokens` | `number` | required | Output tokens from the most recent API response, `0` before first response. |
| `context_window.context_window_size` | `number` | required | Maximum context window size in tokens. |
| `context_window.used_percentage` | `number \| null` | nullable | Pre-calculated percentage of context window used (input tokens only). |
| `context_window.remaining_percentage` | `number \| null` | nullable | Pre-calculated percentage of context window remaining. |
| `context_window.current_usage` | `object \| null` | nullable | Last API call breakdown: `input_tokens`, `output_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`. |
| `exceeds_200k_tokens` | `boolean` | required | `true` when last response total tokens (input + cache + output) exceed `200,000`. |
| `prompt_cache.warm` | `boolean` | optional (`prompt_cache` absent before first main API response) | Whether the cached prefix is still within its TTL. `false` when the last response reported no cache tokens. |
| `prompt_cache.caching_observed` | `boolean` | optional object field | Whether any main-conversation response reported cache tokens. |
| `prompt_cache.ttl` | `string` | optional object field | Cache lifetime of the current prefix: `"5m"` or `"1h"`. |
| `prompt_cache.expires_at` | `number \| null` | nullable | Epoch seconds when the current prefix leaves TTL. `null` when last response reported no cache tokens. |
| `prompt_cache.requests` | `number` | optional object field | Main-conversation API requests recorded this session. |
| `prompt_cache.misses` | `number` | optional object field | Unexplained cache-read shortfalls (`> 5%` and `>= 2,000` tokens below expected prefix, excluding compaction/clearing). |
| `prompt_cache.expected_rebuilds` | `number` | optional object field | Cache rebuilds following compaction or tool-result clearing. |
| `prompt_cache.hit_ratio` | `number \| null` | nullable | Session cache-read tokens divided by all input tokens (`0..1`), `null` while denominator is `0`. |
| `prompt_cache.cache_write_tokens` | `number` | optional object field | Total tokens written to cache this session. |
| `prompt_cache.miss_recache_tokens` | `number` | optional object field | Tokens written to cache by requests counted as misses. |
| `prompt_cache.last_miss_at` | `number \| null` | nullable | Epoch seconds of the most recent miss, `null` when `misses == 0`. |
| `prompt_cache.last_miss_cause` | `object \| null` | nullable | `{ causes: string[], tools_added?: number, tools_removed?: number, system_char_delta?: number }`. Causes include `tools_changed`, `system_prompt_changed`, `ttl_expired_5m`, `likely_server_side`. |
| `prompt_cache.miss_causes` | `object` | optional object field | Map of cause name to count across diagnosed misses. |
| `prompt_cache.recache_tokens_if_cold` | `number \| null` | nullable | Tokens the next request re-caches if the prefix goes cold. `null` right after compaction until the next response. |
| `fast_mode` | `boolean` | required | Whether fast mode is enabled. |
| `effort.level` | `string` | optional | Reasoning effort (`low`, `medium`, `high`, `xhigh`, `max`). Absent when model does not support effort. |
| `thinking.enabled` | `boolean` | required | Whether extended thinking is enabled. |
| `rate_limits.five_hour` | `object` | optional | `{ used_percentage: number (0..100), resets_at: number (epoch seconds) }`. Dropped when `resets_at` passes. |
| `rate_limits.seven_day` | `object` | optional | `{ used_percentage: number (0..100), resets_at: number (epoch seconds) }`. Dropped when `resets_at` passes. |
| `rate_limits.spend_limit` | `object` | optional | `{ used_percentage, resets_at, used_usd?, limit_usd?, period? }`. Present only behind a gateway with spend limits. |
| `vim.mode` | `string` | optional | `NORMAL`, `INSERT`, `VISUAL`, or `VISUAL LINE`. Present only when vim mode is enabled. |
| `agent.name` | `string` | optional | Active agent name when running with `--agent` or agent settings. |
| `pr.number`, `pr.url`, `pr.review_state`, `pr.kind` | `object` | optional | Open GitHub PR or GitLab MR (`kind: "mr"`) for the current branch. |
| `worktree.name`, `worktree.path`, `worktree.branch`, `worktree.original_cwd`, `worktree.original_branch` | `object` | optional | Active Claude Code worktree session metadata. Absent outside a worktree session. |
