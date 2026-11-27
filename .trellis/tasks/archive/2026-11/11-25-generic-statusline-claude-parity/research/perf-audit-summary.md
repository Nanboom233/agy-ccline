# Dual-Engine Performance Audit Summary (`codex-perf` + `omp-glm-perf`)

Date: 2026-11-26. Independent read-only audits across `src/{main,git,pr,db,metrics}.rs`, `prd.md`, `design.md`, and `research/bloat-and-merge-audit.md`:
- **`codex-perf` (`gpt-6.1-sol`, `max`)**: static audit + in-memory Python SQLite 3.53.1 query-plan benchmark (1k–100k steps) + local `serde_json 1.0.151` source check.
- **`omp-glm-perf` (`zhipu-coding-plan/glm-5.4`, `--thinking=max` clamped to provider ceiling `high`)**: static audit + C `libsqlite3.dylib` 3.54.0 harness across 483 real local session DBs + `DYLD_INSERT_LIBRARIES` syscall tracer + release binary end-to-end timing.

## Key Measurements (`omp-glm-perf`, macOS arm64 release binary, target `/usr/bin/true`)
- Process start baseline: `1.44 ms` child CPU (`2.29 ms` wall); `/usr/bin/true` alone `0.92 ms`.
- Warm tick with real active session (`M=330` returned rows): `7.28 ms` child CPU (`9.67 ms` wall), `331` syscalls including `243` `pread` calls (`7.93 MB`, `~3.0–3.6 ms` inside `sqlite3_step`).
- Warm tick with `M=601` (local p99 across 483 DBs): `8.38 ms` child CPU (`10.90 ms` wall).
- Warm Git main checkout + PR cache hit adds only `+23` syscalls (`~0.1 ms`); large repos matter (`+1.68 ms` for 50,003 packed refs, `+2.2 ms` for 9,005-line `.git/config`).

## New Performance Findings (Adopted into Step 7)

### P0 — Multi-millisecond or Unbounded Latency / Hang Fixes
1. **SQLite `OR` query -> `UNION ALL` + streaming fold (`src/db.rs`, `src/metrics.rs`)** [Both agreed]:
   - Current `WHERE (step_type = 15 AND status IN (3, 8)) OR step_type = 23 ORDER BY idx` forces `MULTI-INDEX OR` + `USE TEMP B-TREE FOR ORDER BY` (verified by both engines on production schema `483/483` DBs with `idx_steps_step_type`).
   - Rewriting to 2-arm `UNION ALL ... ORDER BY idx` uses `MERGE (UNION ALL)` with zero temp B-tree sort (`codex-perf`: `15.98 ms -> 11.26 ms` at 100k steps / 21k rows).
   - Streaming rows via a fold callback (`for_each_step` with fresh accumulator per attempt so empty-WAL retry resets cleanly) eliminates `Vec<Step>` allocation and the second traversal while keeping one-way dependency `metrics -> db`.
2. **Foreground stdout drain total deadline & non-zero fast exit (`src/main.rs:584-593`)** [Both agreed & measured]:
   - `recv_timeout(50ms)` resets on every chunk (`omp-glm-perf` measured `282.9 ms` on a writer emitting every 40 ms), and non-zero target exits still drain/allocate discarded stdout.
   - Fix: compute one `Instant::now() + 50 ms` deadline after `child.wait()`, pass remaining time to `recv_timeout`, and return immediately on `!status.success()`.
3. **Background PR worker bounded pipe drain (`src/git.rs` merged from `src/pr.rs:351-399`)** [`codex-perf` N04 + `omp-glm-perf` §3.10]:
   - Unbounded `.join()` on stdout/stderr reader threads can hang indefinitely holding `<hash>.lock` if a descendant inherits pipes.
   - Fix: capture up to 64 KiB, drain remainder to `io::sink()` so the child never blocks on a full pipe, deliver results over channels with a remaining deadline bounded by the 10 s CLI deadline, and clean up (`kill()` + `wait()`) on `try_wait` errors too.
4. **SQLite `PRAGMA mmap_size = 1_073_741_824` (`src/db.rs:230`)** [`omp-glm-perf` P0-1 + `codex-perf` controlled macOS arm64 verification — **Requires User Choice**]:
   - Measured real binary delta (`omp-glm-perf`): **`-2.14 ms` (`7.28 -> 5.14 ms`, `-29%`) at `M=330`** and **`-2.67 ms` (`8.38 -> 5.71 ms`, `-32%`) at `M=601`** (`2871 µs -> 461 µs` in SQLite alone; removes `243` `32 KiB` `pread` page-faults per tick).
   - Controlled macOS arm64 + `agy` 1.5.17 binary verification (`mmap-sigbus-verification.md`):
     - `SIGBUS` (`WTERMSIG=10`) was reproduced ONLY by an external non-SQLite `ftruncate(fd, 4096)` bypassing SQLite locking while a mapped cursor was active (with `mmap_size=0`, the same control returned `SQLITE_CORRUPT=11`, `WTERMSIG=0`).
     - Under normal SQLite read-only locking (`SQLITE_OPEN_READONLY`, non-immutable), 5 deterministic `VACUUM`/shrink phases and 1,000 concurrent WAL + `PASSIVE`/`TRUNCATE` checkpoint scans (500 at 4 KiB pages + 500 at 32 KiB pages) produced **`0 SIGBUS` / `0 SQLite errors`**: SQLite's read lock forced `wal_checkpoint(TRUNCATE)` (WAL mode) or `VACUUM` (DELETE mode) to return `SQLITE_BUSY` until the reader closed.
     - Disassembly of `<macos-home>/.local/bin/agy` (v1.5.17): `dbtrajectory` sets `page_size = 32768`, `journal_mode = WAL`, and runs `PRAGMA wal_checkpoint(TRUNCATE)`; `VACUUM` / `auto_vacuum = INCREMENTAL` / `incremental_vacuum` live in `conversationsearch` (`conversations_fts` search index), and no direct `VACUUM` or `O_TRUNC` call was found in the inspected `dbtrajectory` functions (static inspection cannot universally prove a file never shrinks or has no disk/I/O error).
     - Official SQLite docs (`https://www.sqlite.org/mmap.html`): mapped I/O errors raise a signal (crash if uncaught) instead of returning a SQLite error code, and Windows cannot truncate a mapped file while mapped (silently leaves reusable tail space).
     - User chooses: (A) enable `PRAGMA mmap_size = 1_073_741_824` on the normal locked read-only path (optionally both paths), or (B) keep `mmap_size = 0` (no signal-crash surface).

### P1 — Clear Syscall / I/O / Spurious Refresh Fixes
5. ~~**Zero-length `-wal` immutable fast-path (`src/db.rs:254`)**~~ — **REJECTED after controlled verification**:
   - Controlled experiment (`mmap-sigbus-verification.md` §§8–9) proved that `wal_len_at_open=0` does NOT prevent later writes and `wal_checkpoint(TRUNCATE)` (which `agy` executes in `walCheckpointLocked`). Opening a mutable DB with `immutable=1` disables all SQLite locking and produced `SQLITE_CORRUPT=11` and silently wrong row counts (`rc=0`) with `mmap` both on and off. Keep existing `wal_metadata.is_none()` behavior unchanged (do NOT widen `immutable=1` to 0-byte `-wal` files).
6. **Lazy `git_token` computation + worker lock-before-refscan (`src/git.rs`)** [`codex-perf` N05 & §3]:
   - Split lightweight repo/worktree/config metadata from PR `git_token` / `has_remote_branch` scan so non-PR ticks (input already has `pr`, detached HEAD, unsupported host, active `unavailable`/`error` cache backoff) skip ref & `packed-refs` reads completely.
   - In the 3-arg worker (`[cache_dir, checkout_root, branch]`), derive key from lightweight metadata, acquire `<hash>.lock` FIRST, and only THEN scan refs for `git_token`.
7. **Remove global `packed-refs` mtime from `git_token` (`src/git.rs:552-559`)** [`codex-perf` N07]:
   - Prevents spurious PR refreshes (even on unpushed `"none"` branches) on `git gc` or unrelated tag/branch repacks; aligns strictly with `prd.md:51` and `design.md:97-101`.
8. **Avoid quadratic packed remote-ref dedup (`src/git.rs:172-174`)** [`codex-perf` N06]:
   - Replace `pairs.iter().any(...)` (`O(R^2)`) with `BTreeMap` keyed by full ref name (loose first, packed into vacant entries).
9. **Progressive background CLI poll backoff (`src/git.rs` merged from `src/pr.rs:366`)** [Both agreed]:
   - Sleep `1, 2, 4, 8` ms then cap at `25 ms` (bounded by remaining deadline) so fast `gh auth token` completes in ~3 ms instead of up to 25 ms.

### P2 — Zero-Complexity Micro-Cleanups
10. Single `fs::metadata(&marker)` per ancestor in `find_layout` (halves `stat` calls on non-git paths).
11. Skip duplicate `FETCH_HEAD` `stat` when `layout.gitdir == layout.commondir` (main checkout).
12. Use `Value::take()` on cached `pr` in `read_record` and consume `record.pr` by value (eliminates 2 deep clones per open-PR tick).
13. Pass already-resolved `home: Option<&Path>` into `resolve_pr` (avoids re-reading `HOME` and re-allocating in `user_hash`).
14. Use `entry.file_type()` in `refs/remotes` loop (avoids extra `stat` per remote on APFS).
15. Move `layout.checkout_root`, borrow `&args[3..]`, build `target_label` lazily only on spawn error, and run bridge `create_dir_all` only on `ErrorKind::NotFound`.

## Three Corrections to Earlier `bloat-and-merge-audit.md` Plan
1. **Keep `read_to_end` + `from_slice` for stdin (DO NOT switch to `serde_json::from_reader`)**: Both engines flagged `from_reader` parses byte-by-byte and is slower (`serde_json 1.0.151/src/de.rs:2520-2536`) and drops `Interrupted` retry.
2. **Keep `idx` in `SELECT` projection**: Required by the `UNION ALL ... ORDER BY idx` ordered-merge rewrite.
3. **Keep draining past 64 KiB in `drain_capped` + acquire worker lock before ref scan**: Stopping reads at `take(65536)` would deadlock noisy CLIs until the 10 s timeout; always drain excess bytes into `io::sink()` and hold `<hash>.lock` before scanning refs.
