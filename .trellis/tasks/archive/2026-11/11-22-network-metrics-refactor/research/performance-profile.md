<Research: performance-profile>
- **Query**: Measure exact wall-clock latencies (min/p50/max over 10+ runs) for `agy-ccline`, SQLite DB/WAL queries (`EXPLAIN QUERY PLAN`), `ccline` child rendering, and `agy` TUI redraws to pinpoint sources of visible status bar lag.
- **Scope**: internal (read-only profiling on macOS arm64 host; isolated temp `HOME` for process benchmarks)
- **Date**: 2026-11-22 (Pre-state-cache baseline profile referencing retired `db.rs`. Post-refactor benchmarks across macOS, Windows, and WSL live in `../verification.md`.)

## Executive Summary

In warm steady state on `00000000-0000-4000-8000-000000000001`, the entire `agy-ccline` pipeline completes in **`5.86–6.55 ms` (p50)** (`7.85 ms` p50 via `agy`'s `sh -c` wrapper):
- **SQLite full scan (`db.rs` query)**: `0.365 ms` (p50), using `idx_steps_step_type` with **no** temp B-tree sort, even with a `32.68 MiB` (`1,045`-frame) WAL.
- **`ccline` child process**: `3.17 ms` (p50) for 2-line `config.toml` vs `3.09 ms` (p50) for 1-line; `git` runs asynchronously and never blocks stdout.
- **`agy-ccline` Rust wrapper + SQLite + spawn overhead**: `~2.7–3.4 ms`.

The **dominant measured latency** and spike sources lie outside steady-state `agy-ccline`:
1. **`agy` TUI full redraw (`RerenderAll`)**: `cli.log` (`n=64` on `2026-11-22`) records **`42.0 ms` (p50) / `78.0 ms` (max)** per `Full redraw completed (RerenderAll)` (plus `3–39 ms` commit delays) with `"altScreenMode": "always"` and stacked built-in + 2-line custom status bar (`StatusLineHeight`, `handleStatusLineLayout`).
2. **`StatusLineRunner` 300 ms throttle**: Disassembly of `StatusLineRunner.Run` (`0x1030da430`) proves `agy` triggers `triggerStatusLineUpdate` on every `(*Manager).notify` (`156` call sites, including streaming chunks), throttles execution with a **`300,000,000 ns` (`300 ms`)** leading + trailing-edge timer (`time.AfterFunc`), and runs `sh -c` asynchronously without holding a mutex across `Cmd.Run`.
3. **Cold-cache SQLite full-scan scaling**: On larger DB `session-d` (`76 MiB`, `4,132` steps, `920` `step_type=15` rows), the uncached cold full scan took **`86.58 ms`** (vs `1.66 ms` warm, `0.10 ms` incremental `idx > last_idx`, `0.09 ms` `LIMIT 1`).
4. **First-run macOS `adhoc` / newly-written executable evaluation**: Rebuilding/replacing an `adhoc`-signed binary or executing a newly-written script can trigger a multi-second first-exec macOS check (`2,574–3,469 ms` observed on first execution of a fresh script in `/tmp`, dropping to `7–14 ms` on subsequent runs).

---

## Findings

### 1. End-to-End `<macos-home>/.agents/statusline/agy-ccline` Latency

Measured with real `last_input` from `<macos-home>/.claude/ccline/state/sessions/00000000-0000-4000-8000-000000000001.json` (`6,616 B` with `"version": "1.5.14"` added) inside an isolated temp `HOME` (symlinked `~/.gemini`, copied `~/.claude/ccline/{config.toml,state,bridge}`):

| Scenario | Runs | Min (ms) | p50 (ms) | Max (ms) | Raw runs (ms) |
|---|---:|---:|---:|---:|---|
| `session-a`, `cwd = <project-dir>` | 10 | 5.71 | **6.55** | 10.90 | `[6.36, 5.71, 6.78, 6.03, 5.81, 6.31, 6.73, 8.1, 10.9, 7.33]` |
| `session-a`, `cwd = <other-project>` | 10 | 5.80 | **6.52** | 28.81 | `[28.81, 8.31, 6.69, 6.13, 6.11, 6.35, 6.74, 7.74, 5.91, 5.8]` |
| `session-a`, fresh temp `HOME` re-check | 15 | 5.07 | **5.86** | 9.31 | `[9.31, 6.11, 5.89, 5.72, 6.23, 5.86, 5.34, 5.08, 5.31, 5.07, 5.45, 5.9, 6.36, 5.67, 5.44]` |
| `session-c` (`68,371 B` `last_input`, `482` rows) | 10 | 6.52 | **7.22** | 10.57 | `[10.57, 8.41, 7.89, 7.37, 7.21, 7.16, 7.24, 6.77, 6.66, 6.52]` |
| `agy-ccline` + no-op `#!/bin/sh` mock `ccline` | 10 | 6.69 | **8.07** | **3469.46** | `[3469.46, 15.46, 12.78, 9.16, 7.45, 7.77, 8.14, 7.99, 7.28, 6.69]` |

> **Spike isolation**: Direct execution of a freshly created `#!/bin/sh` no-op script in `/tmp` reproduced `[2574.32, 14.63, 11.02, 10.66, 7.42]` ms — confirming the `3469.46 ms` run #1 spike came from macOS first-exec evaluation on the newly created `/tmp` mock script, not `agy-ccline`. Note that both `<macos-home>/.agents/statusline/agy-ccline` and `<macos-home>/.claude/ccline/ccline` use `Signature=adhoc` (`codesign -dv`), so replacing either binary after a rebuild can trigger a similar one-time macOS verification delay on its very first run.

---

### 2. Component A: SQLite DB & WAL Sizes, Query Plans, and Query Times

#### File Sizes & WAL Geometry (`~/.gemini/antigravity-cli/conversations/`)

- **`00000000-0000-4000-8000-000000000001`**:
  - `.db`: `10,878,976` bytes (`10.38 MiB`)
  - `.db-wal`: `34,267,672` bytes (`32.68 MiB`), WAL magic `0x377f0682`, `page_size = 32768`, `frame_size = 32792`, **`1,045` frames**
  - `.db-shm`: `32,768` bytes (`0.03 MiB`)
  - `steps` counts: `541` total rows (`max idx = 540`), `160` rows matching `step_type = 15 AND status = 3`, `max(length(metadata)) = 398` bytes.
- **Other active/large DBs**:
  - `00000000-0000-4000-8000-000000000003`: `.db = 29,982,720 B` (`28.59 MiB`), `.db-wal = 11,050,936 B` (`10.54 MiB`), `.db-shm = 32,768 B`, `482` matching `step_type=15 AND status=3` rows.
  - `00000000-0000-4000-8000-000000000004`: `.db = 76 MiB` (`ls -lSh`), `4,132` total steps, `920` matching `step_type=15 AND status=3` rows.
  - `00000000-0000-4000-8000-000000000005`: `.db = 274 MiB`, `1,164` total steps, `30` matching rows (`26.07 ms` cold count+fetch).

#### Schema Indexes & `EXPLAIN QUERY PLAN`

`sqlite_master` on `steps`:
- `PRIMARY KEY (idx)` (rowid alias)
- `CREATE INDEX idx_steps_status ON steps(status)`
- `CREATE INDEX idx_steps_step_type ON steps(step_type)`

Exact `EXPLAIN QUERY PLAN` outputs (`session-a`):
1. **Current `db.rs:85` full scan** (`SELECT metadata FROM steps WHERE step_type = 15 AND status = 3 AND length(metadata) <= 1048576 ORDER BY idx ASC`):
   - `(4, 0, 61, 'SEARCH steps USING INDEX idx_steps_step_type (step_type=?)')`
   - Uses `idx_steps_step_type` and traverses matching entries in `idx` (rowid) order — **no temp B-tree sort**.
2. **Incremental cursor** (`SELECT idx, metadata FROM steps WHERE step_type = 15 AND status = 3 AND idx > 500 AND length(metadata) <= 1048576 ORDER BY idx ASC`):
   - `(4, 0, 50, 'SEARCH steps USING INDEX idx_steps_step_type (step_type=? AND rowid>?)')`
3. **Latest turn only** (`SELECT idx, metadata FROM steps WHERE step_type = 15 AND status = 3 ORDER BY idx DESC LIMIT 1`):
   - `(5, 0, 61, 'SEARCH steps USING INDEX idx_steps_step_type (step_type=?)')`

#### SQLite Read-Only Query Latencies (`?mode=ro` + `PRAGMA query_only = ON`, 10 runs)

| DB & Query | Rows | Min (ms) | p50 (ms) | Max (ms) | Notes |
|---|---:|---:|---:|---:|---|
| `session-a` open (`mode=ro` + `query_only`) | — | 0.036 | **0.038** | 0.090 | Includes WAL/SHM attach |
| `session-a` full scan (`db.rs` query) | 160 | 0.334 | **0.365** | 0.426 | Warm page cache |
| `session-a` incremental (`idx > 620`) | 0 | 0.114 | **0.117** | 0.129 | Uses `step_type=? AND rowid>?` |
| `session-a` latest 1 (`ORDER BY idx DESC LIMIT 1`) | 1 | 0.114 | **0.119** | 0.133 | Early stop after 1 row |
| `session-c` full scan (`db.rs` query) | 482 | 0.69 | **0.71** | 1.83 | Run 1 = `1.83 ms` |
| `session-d` (`76 MiB`) **cold** first read | 920 | — | **86.58** | — | Scattered table pages uncached |
| `session-d` (`76 MiB`) warm full scan | 920 | 1.50 | **1.66** | 3.00 | |
| `session-d` (`76 MiB`) incremental (`idx > 4100`) | 10 | 0.10 | **0.10** | 0.13 | ~16x faster warm, avoids 920-row cold scan |
| `session-d` (`76 MiB`) latest 1 (`LIMIT 1`) | 1 | 0.09 | **0.09** | 0.09 | |

> Note on locking: `db.rs:84` sets `conn.busy_timeout(Duration::ZERO)`. It will never stall on `SQLITE_BUSY`, though during an active WAL checkpoint/exclusive lock it immediately returns `None` (`db.rs:242-253` skips the `?immutable=1` fallback whenever `-wal` is non-empty), temporarily dropping `cache`/`timing` telemetry for that tick.

---

### 3. Component B: `ccline` Child Process & State Files

#### Direct `<macos-home>/.claude/ccline/ccline` Latencies (`6,482 B` adapted JSON, 10 runs)

| Config / Condition | Min (ms) | p50 (ms) | Max (ms) | Raw runs (ms) |
|---|---:|---:|---:|---|
| 2-line real `config.toml`, warm git cache | 2.84 | **3.17** | 5.61 | `[3.16, 3.03, 3.0, 2.84, 3.01, 3.23, 3.18, 5.61, 3.29, 3.23]` |
| 2-line real `config.toml`, cleared git cache | — | **3.43** | — | Isolated `CCLINE_HOME` cold git run: `6.69 ms` |
| 1-line `config.toml` (second `[[line]]` removed) | 2.88 | **3.09** | 3.35 | `[3.29, 3.11, 3.03, 3.17, 3.21, 3.07, 3.35, 2.95, 2.88, 2.97]` |

- **Git behavior**: Direct `git -C ... status --no-optional-locks --porcelain=v2` takes `7.85 ms` (`<project-dir>`) and `7.00 ms` (`<other-project>`), and `ccline` runs git asynchronously outside the render path, so `ccline` stdout finishes in `~3.1–3.4 ms` regardless of git cache state.
- **1-line vs 2-line `ccline` CPU difference**: `~0.08 ms` (negligible inside `ccline`).
- **`~/.claude/ccline/state/` file sizes**:
  - `models_seen.json`: `746 B`, `update.json`: `52 B`
  - `state/git/0000000000000001.json` (`197 B`), `state/git/0000000000000002.json` (`196 B`)
  - `state/sessions/00000000-0000-4000-8000-000000000001.json`: `18,922 B` (`last_input = 6,616 B`, `samples = 13,770 B`, `120` samples)
  - `state/sessions/00000000-0000-4000-8000-000000000003.json`: `79,389 B` (`last_input = 68,371 B` due to `66,464 B` `subagents` field, `samples = 12,866 B`, `120` samples)

---

### 4. Component C: `agy` TUI Redraw, Settings, and Logs

- **`<macos-home>/.gemini/antigravity-cli/settings.json`**:
  - Line 2: `"altScreenMode": "always"`
  - Lines 16–19: `"statusLine": { "type": "command", "command": "<macos-home>/.agents/statusline/agy-ccline" }`
  - `runningLightSpeed` is not configured in `settings.json`.
- **`<macos-home>/.claude/ccline/config.toml`**:
  - Lines 4–20: configures **2** `[[line]]` rows (`preset = "cometix"`).
- **`<macos-home>/.gemini/antigravity-cli/cli.log` (`2026-11-22`, `n=64`)**:
  - No `statusline` errors, timeouts, or slow-command warnings recorded.
  - `Full redraw completed (RerenderAll)` timings: **`min = 1.0 ms`, `p50 = 42.0 ms`, `max = 78.0 ms`** (recent entries for `session-a` at `items = 123..160`: `39–77 ms`, e.g., `cli.log:4084` `60ms`, `cli.log:4163` `48ms`, `cli.log:4191` `51ms`, preceded by `Window redraw committed (RerenderAll) ... after 3–39ms`).
- **`<macos-home>/.local/bin/agy` UI/runner metadata**:
  - Contains `StatusLineRunner` (`(*Manager).triggerStatusLineUpdate`, `(*StatusLineRunner).Run` / `.run` / `.Output` / `.ErrorHint` / `.recordFailure`), `StatusLineModel` (`.Height`, `.MaxHeight`, `.RenderBuiltIn`, `.RenderCustom`), `(*RootModel).handleStatusLineLayout`, and changelog/help text noting that custom `statusLine` renders *"both the default Antigravity status line and custom status line output vertically stacked"*.

---

### 5. Follow-up Disassembly & Empirical Bloat Probe

#### 5a. Disassembly of `StatusLineRunner` in `<macos-home>/.local/bin/agy` (Mach-O arm64 `__TEXT/__lrodata_gopcln` + `objdump`)

1. **Shell invocation & timeout (`(*StatusLineRunner).run` @ `0x1030daad0..0x1030db220`)**:
   - Expands `~` via `types.ExpandHome` (`0x1030dad34`), then executes **`os/exec.CommandContext(ctx, "sh", "-c", expandedCmd)`** (`0x1030dad38..0x1030dad68`: `"sh"` at `@0x103b9f864`, `"-c"` at `@0x103b9f804`). It does **not** invoke `$SHELL`/`zsh`, so `~/.zshenv` is not executed.
   - Creates `ctx` via `context.WithTimeout` (`0x1030dabd8`) with `x2 = 0x12a05f200` = **`5,000,000,000 ns` (`5.0 s`)**.
   - **Benchmark (`10` runs, isolated temp `HOME`, cleaned via `/usr/bin/trash`)**:
     - Direct exec `<macos-home>/.agents/statusline/agy-ccline`: `min=5.40 ms, p50=5.63 ms, max=7.05 ms` (`[7.05, 6.14, 5.88, 5.59, 5.4, 5.58, 5.7, 5.67, 5.48, 5.45]`)
     - `sh -c "<macos-home>/.agents/statusline/agy-ccline"` (the observed `agy` exec path): `min=7.59 ms, p50=7.85 ms, max=8.27 ms` (`[7.92, 7.78, 8.27, 7.75, 7.95, 7.94, 7.76, 7.59, 7.69, 7.98]`) — `sh -c` adds `~2.2 ms` p50.

2. **Mutex scope & exact throttle/debounce timer (`(*StatusLineRunner).Run` @ `0x1030da430..0x1030da6a0`, `Run.func1` @ `0x103109100..0x103109210`, `Output` @ `0x1030da6a0`, `Padding` @ `0x1030da890`)**:
   - **No mutex contention with `View()`**:
     - `run` acquires `r.mu` (`0x1030dab50`) only to cancel any in-flight prior `r.cancel`, set the new `5s` timeout context, stamp `r.lastRun = time.Now()`, and read `r.command`, then **releases `r.mu` (`0x1030dac84`) BEFORE `encoding/json/v2.Marshal` (`0x1030dacc0`) and `os/exec.(*Cmd).Run` (`0x1030dae84`)**.
     - `run` re-locks `r.mu` briefly after `Cmd.Run` finishes (`0x1030daee0` and `0x1030db038`) to clear `r.cancel` and store parsed stdout lines (`#0x48..#0x58`), then unlocks before calling `onChange` (`0x1030db0b8`).
     - `Output()` and `Padding()` acquire `r.mu` only to load the cached fields (`#0x48..#0x58` / `#0x18`), so `View()` never waits on child execution.
   - **Exact `300 ms` leading + trailing-edge throttle**:
     - `StatusLineRunner.Run` calls `time.Since(r.lastRun)` (`0x1030da4dc`) and compares against `0x11e1a300` = **`300,000,000 ns` (`300 ms`)** (`0x1030da4e0..0x1030da4ec`):
       - If `elapsed >= 300 ms`: updates `r.lastRun = time.Now()` and spawns goroutine immediately (`0x1030da638: runtime.newproc`).
       - If `elapsed < 300 ms`: stops any pending `r.timer` (`0x1030da504: time.(*Timer).Stop`) and schedules **`time.AfterFunc(300ms - elapsed, Run.func1)`** (`0x1030da534..0x1030da574`) to run `runner.run(latestData)` once the 300 ms window closes.

3. **When `triggerStatusLineUpdate` fires & `RerenderAll` causality**:
   - `(*Manager).triggerStatusLineUpdate` (`0x1030d9af0`) has **1 caller**: `(*Manager).notify` (`0x1030ad814`).
   - `(*Manager).notify` is called from **`156` sites across `142` functions**, including all streaming/step/quota/command-output updates (`startStreaming.func2/5/6/7/8/9`, `StreamConversation`, `StreamSubagentUpdates.func1`, `UpdateSubagentSteps`, `syncSubagentTailStreams.func2/3`, `updateCommandOutput`, `TaskManager.UpdateShellCommandOutput`, `applyRunStatus`, `doRefreshQuota`).
   - Inside `triggerStatusLineUpdate`, `BuildStatusLineData` runs synchronously on `notify`, then `StatusLineRunner.Run` runs throttled at `300 ms`.
   - When `run` completes, `onChange` invokes `(*Manager).initStatusLine.func1` (`0x103108c10`), notifying `(*RootModel).update` (`0x10334de10`), which calls `(*RootModel).handleStatusLineLayout` (`0x103351f30`) -> `StatusLineModel.Height` (`0x103369590`) -> `(*Manager).SetLayout` (`0x1030b0a80`).
   - **Does each statusline output change trigger `RerenderAll`?** **No**: `(*Manager).SetLayout` contains no `bl` calls at all and never calls `RerenderAll`. `RerenderAll` (`0x1030b...`) has only 5 callers (`RootModel.update.func1`, `Manager.resize.func1`, `updateCommandOutput.deferwrap1`, `SetShellCommandBackgrounded`, `UpdateShellCommandFinished.deferwrap1`). Thus, `initStatusLine.func1` triggers normal Bubble Tea `View()` repaints, while the `300 ms` leading+trailing throttle in `StatusLineRunner.Run` (plus `sh -c` `~7.85 ms` async child turnaround) explains why rapidly changing live metrics lag up to `~300 ms` during streaming.

#### 5b. Empirical `ccline v2.0.1` `separator` & `last_input` Bloat Check

Tested in isolated `/tmp` `CCLINE_HOME` (cleaned via `/usr/bin/trash`):
- **`separator = " | "` vs omitted (keeping `preset = "cometix"`)**:
  - With `separator = " | "`: renders `... | ...` (ASCII pipe).
  - Without `separator = " | "`: reverts to **`" │ "`** (U+2502 box-drawing vertical bar). Removing `separator` does **not** keep `" | "`.
- **`last_input` bloat across `<macos-home>/.claude/ccline/state/sessions/*.json`**:
  - `session-f.json` (`7,302 B`): `subagents = 3,671 B`
  - `session-a.json` (`19,030 B`): `subagents = 4,584 B`
  - `session-c.json` (`81,761 B`): `subagents = 67,841 B` (`quota = 446 B`, `context_window = 306 B`, `rate_limits = 148 B`, `prompt_cache = 146 B`) — `subagents` and `quota` are unused by `ccline`.
- **`ccline` latency on `session-c` WITH vs WITHOUT `subagents` (10 runs each)**:
  - WITH `subagents` (`69,746 B` stdin): `min=3.10 ms, p50=3.63 ms, max=5.94 ms`
  - WITHOUT `subagents` (`1,890 B` stdin): `min=2.90 ms, p50=3.13 ms, max=3.29 ms` (`0.50 ms` p50 speedup + `36.9x` smaller stdin / `state/sessions/*.json` writes).

## Caveats

- Cold versus warm disk cache behavior on `/tmp` scripts and OS page cache depends on kernel and AMFI state at measurement time.
- The `session-d` database (`86.58 ms` cold versus `1.66 ms` warm) was measured once cold and ten times warm before incremental `idx > last_idx` state caching was added.
</Research: performance-profile>
