# Improve status line refresh, split `src/main.rs`, and remove wrapper caches

## Goal

Split `src/main.rs` into modules and remove all wrapper cache files. Show TTFT and speed from the conversation database. Fix the Windows output hang, and deploy on macOS, Windows, and WSL2.

## Background

- `agy 1.5.14` runs the status line command at most every 300 ms while it streams. It cancels a run that is still active after 300 ms (`research/refresh-latency-and-cadence.md`).
- Warm runs take 8.5 ms on macOS (`sh -c`), 4.6 ms on WSL2 (`sh -c`), and 184.1 ms on Windows (`cmd /c`).
- A full read-only scan of a session database takes 0.09 ms to 2.2 ms. A wrapper cache saves at most about 1% of a run.
- The planner row appears only when the first token arrives. Its first write has `status = 8`, `created_at`, and `viewable_at` (`research/live-streaming-signals.md`).

## Requirements

1. **Module layout**: `src/main.rs` has 749 lines that mix database decoding, metrics, cache files, input mapping, and `ccline` execution. Move database access and decoding to `src/db.rs`, and metric rules to `src/metrics.rs`. Keep the command boundary in `src/main.rs`: input, paths, bridge writes, `ccline` execution, and output. Use `pub(crate)` items and one-way imports. Add no `src/lib.rs`, no crates, and no `unsafe`.
2. **No wrapper files**: `src/main.rs` writes `<ccline_dir>/state/agy/<safe>.json`, which belongs to `ccline`. Remove it. Write no wrapper file in `<ccline_dir>/state/` or in the system temporary directory. Read the session database read-only on each run.
3. **File checks**: `src/main.rs:95` opens `.db` and `.db-wal` on each run (228.9 us on Windows, against 109.2 us for `fs::metadata`). Use `fs::metadata` only. Open the WAL file only before an empty-WAL `?immutable=1` retry.
4. **TTFT**: When the latest planner row has `status = 8`, show `viewable_at - created_at`. Keep the value at `status = 3`.
5. **Estimated speed during a turn**: `src/main.rs:612-620` shows no speed at `status = 8`. Follow `agent-speed` §6.2:
   - Show `Σ output_tokens * 1000 / Σ stream_ms` over the last 3 measured turns of the session that ended in the last 10 minutes.
   - A measured turn has valid timestamps, `output_tokens > 0`, and `stream_ms >= 100`.
   - Show no speed when no measured turn qualifies, for example on the first turn.
   - Show no speed when the session database had no write for more than 300 s.
   - Show a plain number with no prefix.
6. **Exact speed at completion**: `src/main.rs:438-442` lacks the `ccline.ts` 100 ms rule. At `status = 3`, show `output_tokens * 1000 / stream_ms`. Keep the previous exact speed when `stream_ms < 100`. Show no speed when `output_tokens` is 0.
7. **Bridge writes**: Read `<ccline_dir>/bridge/<safe>.json` first. Rewrite it only when `context` or `turn` changes, or when it is at least 1 h old.
8. **Child output**: `src/main.rs:733-743` reads `ccline` output until end of file. On Windows, a detached update check keeps the pipe open for minutes. Stop reading when `ccline` exits.
9. **Database errors**: On `SQLITE_BUSY` or `SQLITE_LOCKED`, keep the bridge file. On other database errors, delete the bridge file.
10. **Deployment**: Build, test, and install on macOS, Windows MSVC, and WSL2. Move old `<ccline_dir>/state/agy` folders to Trash on macOS and to a backup folder on Windows and WSL2.

## Acceptance Criteria

- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` pass on macOS, Windows MSVC, and WSL2. Clippy also passes for the Linux musl and Windows GNU targets.
- [ ] Tests check command output and `bridge/<safe>.json`, and cover requirements 4 to 9.
- [ ] After installation, a run writes no wrapper file in `<ccline_dir>/state/` or in the system temporary directory.
- [ ] One cold run and 10 warm runs through `sh -c` or `cmd /c` give two status lines and empty `stderr`. The Windows warm median is below 300 ms.

## Out of Scope

- A prefix such as `~` on speed.
- Live TTFT before the first token. The database has no row for it.
- Network capture and message text output.
- Changes to the `agy` or `ccline` binaries.
- Git commits or branches without explicit approval.

## Superseded Decisions

- A per-session `/tmp` cache file, a `/tmp` SQLite cache, and a cache of `ccline` output were replaced by no cache.
- A `~` prefix on estimated speed was removed from scope.
- A speed estimate from streamed text size was replaced by the `agent-speed` recent speed (`research/live-streaming-signals.md`).
- Live TTFT before the first token was dropped because the database has no row for it.
