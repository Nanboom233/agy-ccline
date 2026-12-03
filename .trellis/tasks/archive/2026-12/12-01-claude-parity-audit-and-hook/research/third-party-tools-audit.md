# Research: Third-Party Claude Code Statusline Consumers

Date: 2026-12-02
Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## Summary Matrix

| Tool | Runtime | Key Stdin JSON Fields Read | Direct `~/.claude/` or `transcript_path` Disk Reads |
|---|---|---|---|
| **Haleclipse/CCometixLine (`ccline 2.0.1`)** | Rust (native binary) | `version` (min `2.1.153`), `model`, `effort`, `workspace`, `worktree`, `pr`, `cost`, `context_window.{used_percentage, total_input_tokens}`, `rate_limits`, `prompt_cache`, `output_style`, `session_name` | Sideband `~/.claude/ccline/bridge/<safe>.json`; `~/.claude/ccline/config.toml` |
| **sirmalloc/ccstatusline (`2.2.34`)** | Node.js / TS (ESM; also Bun) | `transcript_path`, `context_window.{context_window_size, current_usage, used_percentage, remaining_percentage}`, `cost`, `rate_limits`, `prompt_cache`, `session_id`, `model`, `workspace`, `version`, `output_style`, `effort`, `vim`, `fast_mode`, `worktree` | Streams `transcript_path` JSONL for token/compaction/skills/speed widgets; layered Claude settings under `$CLAUDE_CONFIG_DIR` |
| **jarrodwatts/claude-hud** | Node.js / TS (`>= 22.18`) | `transcript_path`, `session_id`, `session_name`, `version`, `cwd`, `workspace`, `context_window.{current_usage, used_percentage, context_window_size, totals}`, `cost`, `rate_limits`, `prompt_cache`, `effort`, `worktree`, `output_style`, `model` | Incrementally reads `transcript_path` (+ subagent transcripts) for tools/agents/todos/session tokens; `~/.claude/plugins/claude-hud/config.json`; `.claude.json` under `$CLAUDE_CONFIG_DIR` |
| **Owloops/claude-powerline (`1.34.0`)** | Node.js / TS (`>= 18`, ESM) | `transcript_path`, `context_window.{current_usage, used_percentage, context_window_size, totals}`, `cost`, `rate_limits`, `session_id`, `model`, `workspace`, `prompt_cache`, `effort`, `thinking`, `vim`, `pr`, `worktree`, `agent` | Scans `$CLAUDE_CONFIG_DIR/projects/*/<session_id>.jsonl` (or `~/.config/claude` + `~/.claude`) for `session`/`today`/`block` usage (ignores `transcript_path` for `session`); reads `transcript_path` only as context fallback when `current_usage` is missing |
| **xpzouying/claude-code-statusline (`1.1.4`)** | Node.js (ESM) | `session_id`, `model.display_name`, `cost.total_cost_usd` (fallback only), `version` (ignores `context_window`, `rate_limits`, `transcript_path`) | Uses `ccusage` (`loadSessionBlockData({ offline: true })`), which scans `~/.claude/projects/**/*.jsonl` |
| **martinemde/starship-claude** | Bash (`jq` + Starship) | `transcript_path`, `cwd`, `workspace.{current_dir, project_dir}`, `cost`, `context_window.{total_input_tokens, total_output_tokens, context_window_size, current_usage}`, `rate_limits.{five_hour, seven_day}`, `session_id`, `model`, `version`, `output_style`, `exceeds_200k_tokens` | Reads `transcript_path` via `jq` for last `type == "summary"` entry; Starship config `~/.claude/starship.toml` |

## Key Compatibility Implications

1. **Every single tool that scans `~/.claude/projects/` for usage/transcripts (`ccstatusline`, `claude-hud`, `claude-powerline`, `claude-code-statusline`) runs on Node.js**, whereas `ccline` is Rust (does not scan `~/.claude/projects/`) and `starship-claude` is Bash+jq (reads `transcript_path` only for optional `CLAUDE_SUMMARY`, and computes context % solely from `context_window.current_usage`!).
2. **`context_window.current_usage` is critical across ecosystems**:
   - `claude-powerline` requires `current_usage` before even applying `used_percentage`.
   - `starship-claude` ignores `used_percentage` and computes context % solely from `current_usage`.
   - `ccstatusline` and `claude-hud` use `current_usage` for token breakdown and fallback.
3. **Regression boundary in `agy-ccline` (`src/main.rs:50-84`, `tests/statusline.rs:1409-1431, 2362-2365`)**:
   - `resolve_input_context` currently checks `usage.is_object()` to decide whether `fallback_usage` uses `uncached = input_tokens + cache_creation_input_tokens` vs `current = total_input_tokens`.
   - When synthesizing `context_window.current_usage` (if absent or `null`), we MUST keep `resolve_input_context`'s `fallback_usage` semantics intact (e.g., compute `fallback_usage` from raw input or populate `current_usage` from SQLite / `total_input_tokens` cleanly) and MUST NOT overwrite `context_window.total_output_tokens` when `current_usage` is missing (`tests/statusline.rs:1412, 2365`).

## Primary Sources
- `sirmalloc/ccstatusline`: https://raw.githubusercontent.com/sirmalloc/ccstatusline/main/src/types/StatusJSON.ts, https://raw.githubusercontent.com/sirmalloc/ccstatusline/main/docs/USAGE.md
- `jarrodwatts/claude-hud`: https://raw.githubusercontent.com/jarrodwatts/claude-hud/main/src/types.ts, https://raw.githubusercontent.com/jarrodwatts/claude-hud/main/src/stdin.ts
- `Owloops/claude-powerline`: https://raw.githubusercontent.com/Owloops/claude-powerline/main/src/utils/claude.ts, https://raw.githubusercontent.com/Owloops/claude-powerline/main/src/index.ts
- `xpzouying/claude-code-statusline`: https://raw.githubusercontent.com/xpzouying/claude-code-statusline/main/index.js
- `martinemde/starship-claude`: https://raw.githubusercontent.com/martinemde/starship-claude/main/plugin/bin/starship-claude
