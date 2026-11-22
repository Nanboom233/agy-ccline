# Technical Design

## Ownership

`src/main.rs` owns CLI input, paths, SQLite reads, protobuf cursor, state cache, bridge writes, and `ccline` runs.
`tests/statusline.rs` owns real binary checks on macOS, Windows, and Linux.

## Cross-Platform Paths and Build

Link `rusqlite` without default features on macOS.
Link `rusqlite` with `features = ["bundled"]` on `not(target_os = "macos")`.

Resolve `<home>` from nonempty `USERPROFILE` on Windows and nonempty `HOME` on Unix.
Resolve `<ccline_dir>` as `<home>/.claude/ccline`.
Execute `<ccline_dir>/ccline.exe` on Windows and `<ccline_dir>/ccline` on Unix.
Resolve conversations from `<home>/.gemini/antigravity-cli/conversations/<session>.db`.
The wrapper reads only the platform home variable.
When `terminal_width` is positive, pass its value to `ccline` as `COLUMNS`.
Keep repository paths machine-independent and task artifacts free of personal and host-specific identifiers.
Verify operation on macOS, Windows, and Linux.

Reject `<session>` if it is empty, `.`, `..`, or not one `Component::Normal`.
Reject `<session>` if it contains `/`, `\`, `:`, or `\0`.
Reject Windows device stems `CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, and `LPT1`..`LPT9` case-insensitively.

## Database and Streaming TTFT Contract

Inspect `<session>.db-wal` metadata before `File::open` so a Unix FIFO never blocks.
If both `.db` and `.db-wal` are absent, skip SQLite and allow context-only bridge writes.
If the WAL is absent and `.db` exists, open `.db` with `SQLITE_OPEN_URI` and `?immutable=1`.
If the WAL is an empty readable regular file, open `.db` normally and retry with `?immutable=1` after a non-busy error.
If the WAL is a nonempty readable regular file, open `.db` without an immutable retry.
Reject a non-regular or unreadable `.db` or `.db-wal`.
Check WAL readability before you trust a cached fingerprint.
Use `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` and `busy_timeout(Duration::ZERO)` for each open.

Build the `immutable=1` URI from a relative or absolute UTF-8 path.
On Windows, strip `\\?\UNC\` to `//`, strip `\\?\`, and replace `\` with `/`.
On Unix, keep a literal `\` and encode it as `%5C`.
Percent-encode each UTF-8 byte outside `[A-Za-z0-9/:._~-]` as uppercase `%XX`.
Use `file://` for UNC paths, `file:` for Unix paths, and `file:///` for Windows drive paths, then append `?immutable=1`.

Select planner rows (`step_type = 15`, `status IN (2, 3, 8)`, `length(metadata) <= 1048576`) and checkpoint rows (`step_type = 23`).
Use a zero-allocation wire cursor for fields `1`, `6`, `7`, and `9`.
Update totals, misses, and `turn` on completed planner rows (`status = 3`).
Record live `in_flight_ttft` (`viewable_at` minus `created_at`) on open planner rows (`status` `2` or `8`) without advancing `last_idx` past any open planner row.

## State Cache, Bridge Context, and Cache-Miss Contract

Parse stdin and `<ccline_dir>/state/agy/<safe>.json` with `serde_json::from_slice`.
Write `<ccline_dir>/state/agy/<safe>.json` and `<ccline_dir>/bridge/<safe>.json` with atomic temporary files and rename.
Store the fingerprint, `last_idx`, `uncached_input`, `cached_input`, `total_output`, misses, `prev_turn`, `last_miss`, `turn`, `in_flight_ttft`, `bridge_context`, `model`, and `bridge_updated_at`.
Write `bridge.context` (`window`, `used`, and `categories` for `Messages`, `System prompt`, and optional `System tools`) when `context_window_size > 0` and no database error occurred.
Compute `session_used` as `uncached_input + total_output` when `requests > 0`, or fallback non-cached input plus `total_output_tokens` otherwise.
Remove state and bridge files after a non-busy database error.
Preserve state and bridge files on `SQLITE_BUSY` or `SQLITE_LOCKED`.

Track `prev_turn = (previous_total, previous_cached)` and reset it on `step_type = 23`.
Require `previous_cached > 0` and `current_total * 2 >= previous_total`.
Set `expected = min(previous_total, current_total)` and `lost = expected - current_cached`.
Report a miss when `current_cached * 2 < expected` and `lost >= 64000`, and show `lost`.

## Input and Configuration Contract

Remove `version`, `quota`, and `subagents` from the input object.
Map `quota` to `rate_limits` when `rate_limits` is absent, and stream JSON with buffered writers.
In `<ccline_dir>/config.toml`, keep `preset = "cometix"` and `separator = " | "`, omit `git`, and render `context.breakdown` with `format = "{messages}/{system}[ · {tools} used]"`.
