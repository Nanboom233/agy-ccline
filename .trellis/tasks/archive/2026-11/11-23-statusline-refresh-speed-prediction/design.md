# Technical Design

## Modules

One binary crate with three files. `Cargo.toml` does not change.
Imports go one way: `main` imports `db` and `metrics`. `metrics` imports `db`.

### `src/db.rs`

- Checks `.db` and `.db-wal` with `fs::metadata`. A regular file gives `Some`. `NotFound` gives `None`. Other results give an error.
- Returns the latest modification time of the two files from the same calls.
- Keeps the current open rules: read-only, no mutex, URI mode, `busy_timeout(Duration::ZERO)`, and `?immutable=1` for an absent or empty WAL.
- Runs one query on each run:
  `SELECT idx, step_type, status, CASE WHEN step_type = 15 AND length(metadata) <= 1048576 THEN metadata END FROM steps WHERE ((step_type = 15 AND status IN (3, 8)) OR step_type = 23) ORDER BY idx`
  The size limit bounds the selected metadata. It does not drop the row. Checkpoint rows with NULL status still reset the totals.
- Decodes `metadata` fields `1 created_at`, `6 viewable_at`, `7 finished_generating_at`, and `9 model_usage`.

### `src/metrics.rs`

- Keeps the current totals, checkpoint reset, cache-miss rule, and 10,000,000 token limit.
- Completed turn (`status = 3`, `created_at <= viewable_at < finished_generating_at`):
  - `ttft_ms = viewable_at - created_at` and `stream_ms = finished_generating_at - viewable_at`.
  - `tps = output_tokens * 1000 / stream_ms` when `output_tokens > 0` and `stream_ms >= 100`.
  - `tps` keeps the previous value when `stream_ms < 100`, and is absent when `output_tokens == 0`.
- Open turn (latest planner row, `status = 8`, `created_at <= viewable_at`):
  - `ttft_ms = viewable_at - created_at`.
  - `tps = Σ output_tokens * 1000 / Σ stream_ms` over the last 3 measured turns with `now_ms - finished_generating_at <= 600_000`.
  - `tps` is absent when no turn qualifies, or when `now_ms` minus the latest file modification time is more than `300_000`.

### `src/main.rs`

Owns the command boundary between `agy` and `ccline`.

- Reads `stdin`, validates `session_id`, and resolves `<home>` from `USERPROFILE` on Windows or `HOME` on Unix.
- Maps `agy` input to `ccline` input. The current field mapping does not change.
- When `.db` and `.db-wal` are both absent, renders with context only.
- On `SQLITE_BUSY` or `SQLITE_LOCKED`, keeps the bridge file and supplies no new database metrics. The renderer then shows the saved bridge timing for the same session. This is accepted because the renderer has no input to hide it.
- On other database errors, deletes the bridge file and renders without database metrics.
- Reads `bridge/<safe>.json` before a write. Writes atomically only when `v`, `session`, `context`, or `turn` differs, or when `updated_at` is at least 1 h old.
- Runs `ccline` with piped `stdin` and `stdout`, and sets `COLUMNS` when `terminal_width > 0`.
- A reader thread sends `stdout` chunks through an `mpsc` channel. After `child.wait()`, the main thread takes chunks until the channel closes or 50 ms pass with no chunk.

## Removed Behavior

- The `state/agy/<safe>.json` file and its fields: fingerprint, `last_idx`, `replay_base`, `replay_idx`, `in_flight_ttft`, `bridge_context`, `model`, and `bridge_updated_at`.
- Planner `status = 2` handling. No planner row used `status = 2` in 13,522 rows.

## Trade-offs

- A full scan on each run costs about 1% of a run. It removes all cache code and cache files.
- The estimate during a turn had a 33.8% median error on 13,712 turns. The exact value replaces it at `status = 3`.
- The 50 ms wait occurs only when a detached child holds the pipe.
