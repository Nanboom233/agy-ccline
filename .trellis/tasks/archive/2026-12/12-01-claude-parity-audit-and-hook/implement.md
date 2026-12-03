# Implementation Plan: Claude Parity, Pricing, Lean Zero-File Hook, and Direct Execution

Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`

## Ordered Implementation Steps

1. **Keep `src/metrics.rs` single-pass pricing and rustdoc**
   - Document model-cost scope in `//!` and concise `///` docs on `TurnMetrics`, `SessionMetrics`, and `MetricsAccumulator`.
   - Resolve the active Antigravity model rate once in `resolve_official_model_rate` and compute costs via `OfficialModelRate::cost_usd`.

2. **Keep `src/hook.rs` as a lean native-backed overlay**
   - Resolve literal and canonical symlink roots, `fileIno`, and step `mtimeMs` once in Rust for `AGY_CLAUDE_HOOK_PAYLOAD`.
   - Keep `PRELOAD_JS` concise, readable, and braced with safe headroom below the Windows `32,767`-char `NODE_OPTIONS` limit:
     - Guard with `if (!globalThis[GUARD]) { ... }` and set `GUARD` only after installation completes.
     - Construct virtual `Stats` and `BigInt` `Stats` from a genuine `originalStatSync(process.execPath, options)` instance by updating `mode`, `size`, `ino`, `blocks`, and timestamps.
     - Share one fallback dispatcher across sync, callback, and Promise `fs` wrappers. Check `typeof last === "function"` before popping callback args and invoke callbacks outside `try/catch`.
     - Support `{ throwIfNoEntry: false }`, `{ encoding: "buffer" }` on `realpath` and `readdir`, `options.fd` pass-through, and `W_OK | X_OK` rejection.
     - Provide a lean virtual `FileHandle` (`stat`, `read`, `readFile`, `close`) for `Buffer` and `Uint8Array`. Support `-1`/`-1n`/`null` cursor advancement, `bytesRead: 0` at or past EOF, `RangeError` on invalid positions, and `EBADF` after `close`.

3. **Simplify `src/main.rs` and `src/git.rs` to direct process-group execution**
   - Remove `UnixWatchdog`, `run_watchdog`, and `AGY_CCLINE_WATCHDOG`.
   - Guard `pid` bounds on all platforms in `terminate_process_tree(pid)` and use `System32\taskkill.exe` on Windows.
   - Share `wait_child_until` (`1 ms` to `25 ms` backoff) across `run_target` and `src/git.rs::run_cli`.
   - Lock PR and MR queries to explicit repository and branch flags with a five-minute `none` TTL.

4. **Keep focused cross-platform tests in `tests/statusline.rs` and `tests/support/stub.rs`**
   - Gate Unix-only Node E2E tests with `#[cfg(unix)]` so Windows `--all-targets` builds cleanly.
   - Verify `4,500 ms` timeout kills the target group, normal exit keeps helpers, and `>256 KiB` stdout never blocks. Verify invalid non-null `cost` fields stay untouched and Node 24/26 E2E checks pass with `0 B` stderr.

## Validation Commands

1. `python3 ./.trellis/scripts/task.py validate 12-01-claude-parity-audit-and-hook`
2. `cargo fmt --check`
3. `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`
4. `cargo clippy --all-targets -- -D warnings`
5. `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
6. `env -u CCLINE_TEST_BIN cargo test --test statusline`
7. `CCLINE_TEST_BIN=/path/to/ccline cargo test --test statusline ccline_integration`
8. `cargo build --release`

## Rollback

Restore task-owned source files from Git history if verification fails.
Restore the timestamped backup binary per `.trellis/spec/build/runtime-artifacts.md` if an installed smoke test fails.
