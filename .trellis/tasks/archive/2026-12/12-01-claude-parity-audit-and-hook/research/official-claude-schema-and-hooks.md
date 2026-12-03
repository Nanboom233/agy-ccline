# Research: Official Claude Code Statusline Schema & Zero-File Hook Primitives

Date: 2026-12-02
Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## 1. Official Claude Code Statusline Stdin JSON Schema

Primary sources:
- [Claude Code Docs: Customize your status line](https://code.claude.com/docs/en/statusline) (direct `web_fetch` + Markdown mirror `https://code.claude.com/docs/en/statusline.md`)

### Complete Field Inventory vs Current `agy` + `agy-ccline` Coverage

| Field | Official Type & Semantics | Raw `agy` (`1.5.16` Go struct) | Current `agy-ccline` (`src/main.rs`) | Gap / Mismatch Notes |
|---|---|---|---|---|
| `cwd` | `string` (same as `workspace.current_dir`) | Present | Untouched | Covered (if `cwd` absent but `workspace.current_dir` present, not backfilled) |
| `session_id` | `string` (stable per session) | Present | Read-only, untouched | Covered |
| `session_name` | `string` (optional; custom or AI title) | Absent (`conversation_title` instead) | Backfilled from `conversation_title` (`src/main.rs:389-402`) | Covered |
| `prompt_id` | `string` UUID (optional; v2.1.196+) | Absent | Absent | No native `agy` source |
| `transcript_path` | `string` (path to JSONL transcript) | Optional (`~/.gemini/.../transcript.jsonl`, agy format, NOT Claude JSONL) | Untouched | Format differs from Claude Code JSONL; may be absent in some payloads |
| `version` | `string` (Claude Code version) | `agy` version (e.g. `"1.5.20"`) | Overwritten to `"2.1.295"` (`src/main.rs:358`) | Covered |
| `model.id` | `string` | Present | Untouched | Covered |
| `model.display_name` | `string` | Present (sometimes with ` (<effort>)` suffix) | Strips ` (<effort>)` when synthesizing `effort` (`src/main.rs:368-379`) | Covered |
| `workspace.current_dir` | `string` | Present | Backfilled from `cwd` only when creating `workspace` for git/repo (`src/main.rs:520-530`) | If `workspace` absent and not in a git repo/worktree, `workspace.current_dir` is NOT created from `cwd` |
| `workspace.project_dir` | `string` | Present | Untouched | Covered when `agy` provides `workspace`; omitted if `agy-ccline` creates `workspace` |
| `workspace.added_dirs` | `string[]` | Absent | Absent | Could emit `[]`? Official schema shows `[]` when none, optional in practice |
| `workspace.git_worktree` | `string` (optional; any linked git worktree) | Absent | Synthesized from `.git` (`src/main.rs:532-536`) | Covered |
| `workspace.repo` | `{host, owner, name}` (optional; from `origin`) | Absent | Synthesized from `.git` (`src/main.rs:537-544`) | Covered |
| `output_style.name` | `string` (e.g. `"default"`) | Absent | Synthesized as `"<session_used> used"` (`src/main.rs:501-512`) | Deliberate `agy-ccline` choice for `ccline` session-used display |
| `cost.total_cost_usd` | `number` | Absent (`cost.total_usd` instead, conditional) | Copied from `cost.total_usd` (`src/main.rs:442-446`) | Covered when `cost.total_usd` present |
| `cost.total_duration_ms` | `number` (active wall-clock ms) | Absent | Absent | `db.rs` has step timestamps (`first_created..last_finished`), but includes idle time, not active-only wall clock |
| `cost.total_api_duration_ms` | `number` (API wait ms) | Absent | Synthesized from SQLite `Done` `finished - created` (`src/main.rs:447-469`) | Covered |
| `cost.total_lines_added` | `number` | Absent | Absent | No native `agy` source |
| `cost.total_lines_removed` | `number` | Absent | Absent | No native `agy` source |
| `context_window.context_window_size` | `number` | Present | Untouched | Covered |
| `context_window.used_percentage` | `number \| null` (input-only % of window) | Present | Untouched | Covered |
| `context_window.remaining_percentage` | `number \| null` (`100 - used_percentage`) | Present in `agy 1.5.16` | **Not backfilled if absent/null when `used_percentage` is present** | Audit gap: easy exact derivation `100.0 - used_percentage` (clamped `0..=100`) if absent/null |
| `context_window.total_input_tokens` | `number` (current window tokens = `input + cache_creation + cache_read`) | Present (`estimated_tokens_used`) | Recomputed as `round(used_percentage / 100 * context_window_size)` (`src/main.rs:57-64`) | Covered |
| `context_window.total_output_tokens` | `number` (most recent response output tokens) | Present (`agy 1.5.16` emits **cumulative** sum of outputs!) | Untouched | **Semantic mismatch**: `agy` emits cumulative output sum while Claude docs specify most recent response output (or `0` before first response). Verify how third-party tools consume `total_output_tokens` before changing! |
| `context_window.current_usage` | `{input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens} \| null` | Present in `agy 1.5.16` Go struct (`null` before first response or when unavailable) | **Never synthesized/reconciled** | **Confirmed bug/gap**: when `current_usage` is absent or `null` (or inconsistent with `used_percentage`?), tools like `@owloops/claude-powerline` fail with `0 (100%)`. Also check real live `agy 1.5.20` payload! |
| `exceeds_200k_tokens` | `boolean` (last response `input + cache + output > 200_000`) | Present in `agy 1.5.16` (`estimated_tokens_used > 200_000`) | Untouched | Minor semantic difference (omits output tokens if `agy` provided it); not backfilled if absent |
| `prompt_cache` | `{warm, caching_observed, ttl, expires_at, requests, misses, expected_rebuilds, hit_ratio, cache_write_tokens, miss_recache_tokens, last_miss_at, last_miss_cause, miss_causes, recache_tokens_if_cold}` | Absent | Partial synthesis (`caching_observed`, `requests`, `hit_ratio`, `misses`, `expected_rebuilds`, `last_miss_at`, `last_miss_cause`) (`src/main.rs:472-500`) | Missing `warm`, `ttl`, `expires_at`, `cache_write_tokens`, `miss_recache_tokens`, `miss_causes`, `recache_tokens_if_cold` (mostly unavailable from `agy` DB); `last_miss_cause.causes` uses `ccline` prose format |
| `fast_mode` | `boolean` | Absent | Absent | No native `agy` source |
| `effort.level` | `"low" \| "medium" \| "high" \| "xhigh" \| "max"` | `model.effort` | Copied to `effort.level` (`src/main.rs:360-388`) | Covered |
| `thinking.enabled` | `boolean` | Absent | Absent | Check if `agy` DB/payload has thinking signal (`thinking_output_tokens > 0`?) |
| `rate_limits.{five_hour, seven_day}` | `{used_percentage, resets_at}` | `quota.{gemini-5h, 3p-5h, gemini-weekly, 3p-weekly}` | Mapped to `rate_limits.{five_hour, seven_day}` (`src/main.rs:403-439`) | Verify live `agy 1.5.20` `quota` shape (`quota.windows[]` vs object map!) |
| `rate_limits.spend_limit` | `{used_percentage, resets_at, used_usd?, limit_usd?, period?}` | Absent | Absent | No native `agy` source |
| `vim.mode` | `"NORMAL" \| "INSERT" \| "VISUAL" \| "VISUAL LINE"` | Present when vim mode active | Untouched | Covered |
| `agent.name` | `string` | Present when agent set | Untouched | Covered |
| `pr` | `{number, url, review_state?, kind?}` | Absent | Cached async `gh`/`glab` (`src/main.rs:568-572`) | Covered |
| `worktree` | `{name, path, branch?, original_cwd, original_branch?}` | Absent | Synthesized from linked git worktree (`src/main.rs:547-567`) | Covered |
| Env: `COLUMNS`, `LINES` | Env vars set by Claude Code | `terminal_width` only (no height) | Sets `COLUMNS` (`src/main.rs:582-584`); `LINES` not set | Covered for width |

## 2. Zero-File Filesystem Hook Primitives (Official Docs)

### A. Node.js `NODE_OPTIONS="--import=data:text/javascript,..."` + `module.syncBuiltinESMExports()`
Primary sources:
- [Node.js CLI Documentation (`--import`, `NODE_OPTIONS`)](https://nodejs.org/api/cli.html#node_optionsoptions)
- [Node.js ESM Documentation (`data:` imports)](https://nodejs.org/api/esm.html)
- [Node.js Module Documentation (`module.syncBuiltinESMExports`)](https://nodejs.org/api/module.html)

Confirmed facts:
- `--import=<specifier>` is explicitly allowed in `NODE_OPTIONS` (added in Node.js `v18.18.0` / `v19.0.0`, Stability 1 - Experimental).
- `--import` resolves full ESM specifiers, including `data:text/javascript,...` and `data:text/javascript;base64,...` — requiring **zero files on disk**.
- `module.syncBuiltinESMExports()` (Node.js `v12.12.0+`) updates live ESM named export bindings of builtin modules (`node:fs`, `node:fs/promises`) after monkey-patching their CommonJS exports (`createRequire` or `import fs from 'node:fs'`).
- **Cross-platform**: works on macOS (not stripped by SIP or `/usr/bin/env`), Linux, and Windows.
- **Scope limit**: ONLY executes inside **Node.js** child processes. Ignored by Rust (`ccline`), Go, Bun, Deno, Python, and Bash/jq tools. Requires Node.js `>= 18.18`.

### B. `DYLD_INSERT_LIBRARIES` (macOS) / `LD_PRELOAD` (Linux)
Primary sources:
- [Apple Documentation: Disabling and Enabling System Integrity Protection](https://developer.apple.com/documentation/security/disabling-and-enabling-system-integrity-protection)
- [Apple Documentation: Hardened Runtime](https://developer.apple.com/documentation/security/hardened-runtime)
- [Apple Documentation: `com.apple.security.cs.allow-dyld-environment-variables`](https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.cs.allow-dyld-environment-variables)

Confirmed facts:
- On macOS, SIP causes `dyld` to strip `DYLD_INSERT_LIBRARIES` on system binaries, including `/usr/bin/env` and `/bin/sh`. Any script with `#!/usr/bin/env node` loses `DYLD_INSERT_LIBRARIES` before `node` starts unless `agy-ccline` bypasses `/usr/bin/env` itself.
- Even when executing a binary directly, Apple Hardened Runtime causes `dyld` to ignore `DYLD_INSERT_LIBRARIES` unless the binary carries `com.apple.security.cs.allow-dyld-environment-variables` (and usually `com.apple.security.cs.disable-library-validation`).
- On Linux, `LD_PRELOAD` does not work on statically linked musl binaries or Go binaries issuing raw syscalls.
- Windows has no `LD_PRELOAD` equivalent (requires invasive DLL injection).
- Shipping a separate `.dylib`/`.so` breaks `agy-ccline`'s single-binary distribution (and writing an embedded `.dylib` to disk would violate the zero-file constraint).
