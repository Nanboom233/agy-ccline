# PRD: Claude Code Statusline Parity, Zero-File Node.js Hook, and Bounded Target Execution

## Goal
Improve `agy-ccline` compatibility and process safety for Claude Code statusline tools.
1. Serve a zero-file Node.js virtual `.claude/` transcript in memory with zero transcript disk writes.
2. Backfill missing Claude Code statusline stdin fields and official Gemini and Claude model costs.
3. Cap target stdout and terminate timed-out target process groups cleanly.

## Confirmed Evidence
Primary evidence lives in `research/`:
- `research/official-claude-schema-and-hooks.md` covers the Anthropic statusline schema, `NODE_OPTIONS --import=data:`, and macOS SIP rules.
- `research/third-party-tools-audit.md` documents stdin fields and `~/.claude/` reads across third-party statusline tools.
- `research/host-hook-probes-and-agy1520.md` records macOS Node.js preload benchmarks and `agy 1.5.20` payloads.
- `research/transcript-jsonl-universal-format.md` documents `antigravity-cli#744` and the compact Claude JSONL format.
- `research/official-model-pricing-2026.md` records verified 2026-12-02 Google Gemini and Anthropic Claude API rates.

## Requirements

### R1. Zero-File Node.js Virtual `.claude/` Hook
- **R1.1 Uniform activation**: Enable the hook for every target call with or without `--`. Provide no CLI toggle and no target allowlist.
- **R1.2 Zero transcript disk writes**: Pass the preload via `NODE_OPTIONS` and pass session data via `AGY_CLAUDE_HOOK_PAYLOAD`. Preserve existing `NODE_OPTIONS` flags.
- **R1.3 Compact Claude JSONL (`2–3` lines)**:
  - Omit Line 1 (`agy-msg-0` / `agy-req-0`) when prior cumulative turns are zero.
  - Line 1 sets `costUSD: 0.0` when upstream cost is valid, or sets estimated `costUSD` when upstream cost is absent.
  - Line 2 (`agy-msg-1` / `agy-req-1`) holds latest turn usage and valid upstream or estimated `costUSD`.
  - Optional Line 3 (`type: "summary"`) holds `session_name` truncated to 200 UTF-8 characters when non-empty.
  - Skip the hook when `session_id` is empty or unsafe, or when usage, cost, and title are all absent.
- **R1.4 Real-disk-first read-only overlay**:
  - Expose `<config_root>/projects/<slug>/<session_id>.jsonl` across resolved roots and set stdin `transcript_path` to the primary virtual path.
  - Derive deterministic non-zero `ino` values from file content for the transcript and from path text for virtual directories.
  - Check real disk first and never mask an existing real `.jsonl` file.
  - Support ESM and CJS `fs` and `fs/promises`, `realpath(.Sync).native`, `{ encoding: "buffer" }`, and `{ throwIfNoEntry: false }`.
  - Support Node 24 and Node 26 `Stats` and `BigInt` `Stats`, lean read-only `FileHandle` (`stat`, `read`, `readFile`, `close`), `access` checks, and single-call callbacks.

### R2. Stdin JSON Parity and Official Model Pricing
- **R2.1 `context_window.current_usage`**: Populate after `resolve_input_context` when `current_usage` is absent or `null` and `used_percentage` is not `0.0`. Prefer the latest valid SQLite `Done` step and fall back to reconciled `total_input_tokens`.
- **R2.2 `context_window.remaining_percentage`**: Insert `(100.0 - pct).clamp(0.0, 100.0)` when absent or `null` and `used_percentage >= 0.0`.
- **R2.3 `exceeds_200k_tokens`**: Insert the boolean threshold check from `current_usage` or reconciled `total_input_tokens` when absent or `null`.
- **R2.4 `cwd` and `workspace.current_dir`**: Backfill each missing or empty field from the other while preserving non-object `workspace` values.
- **R2.5 `cost.total_cost_usd`**: Backfill estimated official model cost only when `total_cost_usd` and `total_usd` are absent or `null`. Never overwrite non-null invalid upstream cost fields or non-object `cost` values.

### R3. Bounded Target Execution and Timeout Cleanup
- **R3.1 Process-group timeout cleanup**: Run each target in its own Unix process group. Terminate timed-out process trees at `4,500 ms` on Unix and Windows. Preserve background helpers after normal target exit.
- **R3.2 Git CLI timeout cleanup**: Run `gh` and `glab` in dedicated process groups on Unix and clean up timed-out trees.
- **R3.3 Bounded stdout**: Retain at most `256 KiB` of target stdout and drain excess bytes to sink. Keep the `50 ms` post-exit drain cap, exit code `0`, and `stderr` suppression.
- **R3.4 Scope limit**: Spawn no extra watchdog process per refresh. Do not cap internal memory inside third-party history scans.

## Acceptance Criteria
1. All parity and pricing fields match R2.1–R2.5 without overwriting existing non-null values or regressing existing tests.
2. Invocations follow R1.1–R1.4 with zero virtual disk files and `0 B` stderr on Node 24 and 26.
3. Timed-out targets stop within `4,500 ms` with no live group members. Normal exits keep helpers, and `>256 KiB` stdout never blocks.
4. Formatting, `rustdoc`, native and Windows `clippy`, offline and real-`ccline` tests, and release build pass with zero warnings.

## Out of Scope
- Extra guardian or watchdog subprocesses for external `SIGKILL` tracking.
- CLI toggles or target allowlists for the hook.
- Changing `context_window.total_output_tokens`, synthesizing `cost.total_duration_ms`, guessing `thinking.enabled`, or fabricating unavailable Claude fields.
- Hooking `@owloops/claude-powerline` `pricing.json` or hiding real `~/.claude/projects` transcripts by default.
- Native Antigravity statuslines (`agy-hud`) and non-Node runtimes executing `NODE_OPTIONS`.

## Superseded Decisions
- Earlier drafts omitted `costUSD` on Line 1, which caused `@owloops/claude-powerline` to double-price or fallback-price Gemini history.
- Earlier drafts added guardian and watchdog subprocesses, which added per-refresh process overhead and unnecessary complexity.
