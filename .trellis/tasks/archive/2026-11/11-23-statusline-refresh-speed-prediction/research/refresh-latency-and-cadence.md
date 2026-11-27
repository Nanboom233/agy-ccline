# Status Line Refresh Cadence, Hot-Path Latency, and Cache Benchmarks

## Scope

This document records `agy 1.5.14` binary disassembly facts and cross-platform latency and cache benchmarks across macOS arm64, Windows 11 x64 MSVC, and WSL2 Linux x64.

## `agy 1.5.14` Status Line Trigger and SQLite Flush Pipeline

1. **Trigger cadence (`(*Manager).notify` at `0x1030ad7d0` -> `triggerStatusLineUpdate` at `0x1030d9af0`)**:
   - `notify` calls `triggerStatusLineUpdate` unconditionally from roughly 150 call sites.
   - During streaming, `(*textDrip).start.func1` (`16 ms` ticker, `60 Hz`) and `startStreaming.func8` call `notify` continuously.
   - When the session is idle, `agy` runs no periodic status line timer (`0 Hz`).
2. **Throttle and cancellation (`(*StatusLineRunner).Run` at `0x1030da430` and `.run` at `0x1030daad0`)**:
   - `Run` applies a `300 ms` (`0x11e1a300 ns`) leading and trailing throttle (`3.33 Hz` maximum during streaming).
   - Each `run` calls `r.cancel()` (`0x1030dabac`) on any previous in-flight run before starting `sh -c` on Unix or `cmd /c` on Windows with a `5.0 s` timeout.
   - A run killed by `r.cancel()` exits with `context.Canceled` and drops output without calling `onChange`.
   - On success, `run` calls `r.onChange()` (`initStatusLine.func1` at `0x103108c10`), which wakes Bubble Tea via `tea.(*Program).Send`.
3. **SQLite step flushes (`traj.(*Trajectory).startCommitWorker` at `0x102aee5b0`)**:
   - `startCommitWorker` flushes pending step updates every `50 ms` (`20 Hz`) via `saveStepToDB` (`0x10165ce50`).
   - `viewable_at` (`f6`) lands on the first viewable thought or response chunk.
   - `finished_generating_at` (`f7`) and `model_usage` (`f9`) land at `status = 3` (`DONE`).
4. **Quota refresh (`(*Manager).doRefreshQuota` at `0x1030d1030`)**:
   - `doRefreshQuota` runs on an event-driven `StartForceLoop` (`interval = 0`) with a `59.28 s` self-throttle.

## Empirical Cross-Platform End-to-End Benchmarks (`1` Cold + `20` Warm Runs)

Measured with a release Rust harness (`5,051 B` `agy` stdin payload, `4,000`-row WAL database with `920` planner rows):

| Variant | macOS p50 | Windows MSVC p50 | WSL2 Linux p50 | Notes |
| --- | ---: | ---: | ---: | --- |
| `ccline` direct (installed) | `3.8 ms` | `64.7 ms` | `2.7 ms` | Windows process creation dominates (`~60 ms`). |
| `agy-ccline` direct (warm hit) | `4.1 ms` | `113.9 ms` | `3.4 ms` | Hardlink vs file copy on Windows is identical (`113.0` vs `113.9 ms`). |
| `agy-ccline` direct (`+1` WAL row) | `6.2 ms` | `120.8 ms` | `4.5 ms` | Incremental 1-row SQLite scan adds `< 7 ms` on Windows. |
| `agy-ccline` via `sh -c` / `cmd /c` | `8.5 ms` | `184.1 ms` | `4.6 ms` | Real `agy` execution path (`184.1 ms < 300 ms` cancel window). |
| `agy-ccline` via `powershell -NoProfile` | — | `606.5 ms` | — | PowerShell adds `+490 ms` (`519.6–4,341.2 ms`), explaining prior `362.57 ms` harness skew. |

### Windows Detached Grandchild Pipe Hang

When `<ccline_dir>/state/update.json` is missing or stale, `ccline.exe` spawns a detached background update checker.
On Windows, that grandchild inherits `ccline.exe`'s `stdout` pipe handle.
Calling `Stdio::piped()` with `child.wait_with_output()` blocks until the grandchild exits, stalling status line updates.
The benchmark harness stopped the hang when it sent `ccline.exe` output to a file and waited on `child.wait()`.

## Syscall and `/tmp` Cache Backend Microbenchmarks (`N = 200`, p50)

| Operation / Backend | macOS p50 | Windows p50 | WSL2 p50 | 2-Process Contention (`2 x 100` writes) |
| --- | ---: | ---: | ---: | --- |
| `stat` `.db` + `.db-wal` (`fs::metadata`) | `2.4 us` | `109.2 us` | `2.7 us` | `2.1x–12x` faster than `stat + File::open`. |
| `stat + File::open` both files | `29.0 us` | `228.9 us` | `9.3 us` | Redundant preflight open on unchanged ticks. |
| Read-only SQLite full scan (`920` rows) | `321.7 us` | `2,225.7 us` | `1,220.7 us` | Cold uncached `76 MiB` DB scan took `86.58 ms`. |
| Read-only SQLite tail scan (`1` row) | `50.9 us` | `878.9 us` | `171.1 us` | `6x–20x` faster than full rescan. |
| `/tmp` SQLite `TRUNCATE` read / write | `55.5 / 267.1 us` | `1,089 / 6,289 us` | `155 / 6,689 us` | `29/200` `SQLITE_BUSY` errors on WSL2. |
| `/tmp` SQLite `WAL` read / write | `222.7 / 1,183 us` | `3,469 / 8,860 us` | `335 / 7,553 us` | `540.7 ms` write spike on Windows. |
| `/tmp` `8 KB` shared ring read / write | `7.8 / 140.4 us` | `137 / 2,495 us` | `6.0 / 185.2 us` | Loses `95–99 / 200` updates under 2 writers. |
| `/tmp` `256 B` per-session binary read / write | `9.8 / 116.8 us` | `172.6 / 2,120 us` | `5.7 / 171.1 us` | `0` errors and `0` lost updates on all 3 OSes. |
| `bridge/<safe>.json` read+compare vs rewrite | `9.4 vs 112.6 us` | `142.9 vs 1,886 us` | `9.3 vs 176.2 us` | Read-before-write avoids `60.5 ms` Windows spikes. |

## Architecture Conclusions from Data

1. A wrapper cache saves at most about 1% of a run. A full read-only scan takes 0.09 ms to 2.2 ms.
2. Caches in `/tmp` SQLite are slower to write than flat files and cause `SQLITE_BUSY` errors under two writers.
3. A shared `8 KB` file loses about 49% of updates under two writers.
4. A cache of `ccline` output is not necessary. `ccline` runs in 2.7 ms to 3.8 ms on POSIX, and the full Windows run through `cmd /c` takes 184.1 ms.
5. A read of `<ccline_dir>/bridge/<safe>.json` before a write lets unchanged runs skip the rewrite.

## Related Specs

- `.trellis/spec/engineering/architecture.md`
- `.trellis/spec/engineering/data-contracts.md`
- `.trellis/spec/build/runtime-artifacts.md`
