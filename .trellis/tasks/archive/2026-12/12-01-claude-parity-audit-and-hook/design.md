# Design: Claude Parity, Official Pricing, Zero-File Node.js Hook, and Bounded Execution

Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## 1. Module Boundaries and Shared Primitives

Keep one binary crate with no `src/lib.rs`, no `unsafe` code, and only `serde_json` and `rusqlite`.

Module responsibilities:
- `src/main.rs` owns CLI validation, JSON transforms, bridge writes, target execution, `write_json_atomic`, `PipeCapture`, `spawn_pipe_capture`, `wait_child_until`, and `terminate_process_tree`.
- `src/metrics.rs` imports `db` and owns `MetricsAccumulator`, `SessionMetrics`, `TurnMetrics`, `resolve_official_model_rate`, and `OfficialModelRate::cost_usd`.
- `src/git.rs` reuses `write_json_atomic`, `spawn_pipe_capture`, `wait_child_until`, and `terminate_process_tree` from `crate`.
- `src/hook.rs` imports no crate module and owns virtual transcript payload preparation plus the embedded Node.js ESM preload.

## 2. Metrics and Model Pricing (`src/metrics.rs`)

`MetricsAccumulator::fold` and `MetricsAccumulator::finish` compute three fields alongside existing session metrics in one pass:
- `total_output: u64` holds cumulative `effective_output` across valid `Done` steps (`valid_usage && input + cached > 0`).
- `latest_usage: Option<[u64; 3]>` holds `[input_tokens, effective_output, cached_tokens]` from the latest valid `Done` step.
- `step_time_bounds: Option<[i64; 2]>` holds `[first_ms, last_ms]` across valid `Done` steps for virtual JSONL timestamps.

`resolve_official_model_rate` matches normalized `(model_id, model_display)` once against the seven active Antigravity Gemini and Claude model rates.
`OfficialModelRate::cost_usd` computes prior-turn and latest-turn USD costs directly from that flat four-rate entry.

## 3. Stdin JSON Transforms (`src/main.rs`)

1. Run `resolve_input_context` before `current_usage` synthesis so `total_input_tokens` and `fallback_usage` preserve `output_style` behavior.
2. Decode `stdin_usage` (`current_usage_array`) once and reuse it across `context_window` and `exceeds_200k_tokens`:
   - Insert `remaining_percentage = (100.0 - pct).clamp(0.0, 100.0)` when absent or `null` and `used_percentage >= 0.0`.
   - Insert `current_usage` when absent or `null` and `used_percentage != 0.0`, preferring `session_metrics.latest_usage` over reconciled `current`.
   - Insert `exceeds_200k_tokens` when absent or `null` from `usage_sum` or reconciled `current`.
3. Extract `cwd` and `workspace.current_dir` once and backfill missing values without altering non-object `workspace` fields.
4. Keep one `cost` state owner (`inspect_cost_state`):
   - Distinguish missing or `null` fields from valid finite non-negative numbers and from non-null invalid values.
   - Preserve non-null invalid values in `total_cost_usd` or `total_usd` and preserve non-object `cost` values untouched.
   - Pass `(Some(0.0), Some(upstream))` to `hook::prepare` when upstream cost is valid, and copy `total_usd` to missing `total_cost_usd`.
   - Backfill estimated `cost.total_cost_usd = prior + latest` only when both cost fields are absent or `null`.

## 4. Zero-File Node.js Virtual `.claude/` Hook (`src/hook.rs`)

1. **Rust payload preparation (`hook::prepare`)**:
   - Require a safe non-empty `session_id`, resolvable config roots, and at least one usage, cost, or title value.
   - Resolve literal and canonical symlink roots plus deterministic non-zero 53-bit `fileIno` once in Rust for `AGY_CLAUDE_HOOK_PAYLOAD`.
   - Set virtual `mtimeMs` from the last valid step timestamp when positive, or fall back to `now_ms`.
   - Append `--import=data:text/javascript;base64,<preload>` to `NODE_OPTIONS` once without runtime indentation stripping.
2. **Lean embedded ESM preload (`PRELOAD_JS`)**:
   - Keep `PRELOAD_JS` concise, readable, and braced with generous headroom below the `32,767`-char Windows `NODE_OPTIONS` cap.
   - Guard execution with `if (!globalThis[GUARD]) { ... }` and set `GUARD` only after installation succeeds.
   - Derive non-zero per-path directory `ino` values separate from `fileIno`.
   - Build virtual `Stats` and `BigInt` `Stats` by adapting a native `originalStatSync(process.execPath, options)` instance. Avoid custom `Stats` prototypes or Node 26 `Temporal` shims.
   - Keep real-disk-first priority, `{ throwIfNoEntry: false }`, `realpath(.Sync).native`, and `{ encoding: "buffer" }`. Reject `W_OK | X_OK` on the virtual file and run callbacks once outside `try/catch`.
   - Provide a lean virtual `FileHandle` (`stat`, `read`, `readFile`, `close`) with `-1`/`-1n`/`null` cursor advancement and `bytesRead: 0` at or past EOF.

## 5. Direct Process-Group Target Execution (`src/main.rs`, `src/git.rs`)

1. **Shared primitives in `src/main.rs`**:
   - `PipeCapture` and `spawn_pipe_capture` retain up to `limit` bytes and drain excess bytes to `io::sink()`.
   - `wait_child_until` polls `child.try_wait()` with `1 ms` to `25 ms` backoff until the deadline.
   - `terminate_process_tree(pid: u32)` guards `pid` bounds on all platforms. It runs `/bin/kill -s KILL -- -<pid>` on Unix and `System32\taskkill.exe /F /T /PID` on Windows.
2. **Unified `run_target`**:
   - Spawn `target` directly (`process_group(0)` on Unix) with async stdin writing and `256 KiB` stdout capture.
   - Wait via `wait_child_until` up to `4,500 ms`.
   - On normal exit, drain stdout up to `50 ms` on zero status so background helpers survive.
   - On timeout or `try_wait` error, run one shared cleanup path (`terminate_process_tree(child.id())`, `child.kill()`, and `child.wait()`).
3. **`src/git.rs::run_cli`**:
   - Sets Unix `process_group(0)` and reuses `wait_child_until`, `spawn_pipe_capture` (`64 KiB`), and `terminate_process_tree`.

## 6. Known Limits
- Zero-file delivery applies to the virtual Claude transcript and preload. Bridge atomic files and PR cache files still use disk as designed.
- If an external caller sends `SIGKILL` directly to `agy-ccline`, the kernel kills `agy-ccline` immediately without running timeout cleanup.
- Real `~/.claude/projects` files stay visible, so single-run memory inside third-party full-history readers depends on their own scan scope.

## 7. Superseded Design Notes
- Earlier revisions omitted `costUSD` on Line 1, used `ino: 0`, and spawned extra guardian or watchdog subprocesses. Sections 3, 4, and 5 replace those designs.
