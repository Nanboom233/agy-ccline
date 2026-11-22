# Antigravity Status Line

## Goal

Show two `ccline v2.0.1` status lines for `agy` on macOS, Windows, and Linux.
Keep production code and tests separate.
Minimize status line refresh latency and repeated database work.

## Requirements

1. Keep all production code in `src/main.rs` and all automated tests in `tests/`.
Do not add test hooks, `unsafe`, or exported internal types.
2. Link system SQLite on macOS and bundled SQLite on Windows and Linux.
Use nonempty `USERPROFILE` on Windows and nonempty `HOME` on Unix to find the platform `ccline` binary.
Pass a positive input terminal width to `ccline` as `COLUMNS`.
3. Read telemetry from `<home>/.gemini/antigravity-cli/conversations/<session>.db` in read-only mode without lock waits.
Respect `.db-wal` state and readability before any `immutable=1` open or retry.
Reject unsafe or reserved session identifiers.
4. Cache session state and write bridge data atomically under `<ccline_dir>`.
Read only appended rows when `last_idx` remains valid, and rebuild state otherwise.
Expose live `ttft_ms` from in-flight planner rows (`status` `2` or `8`) without advancing `last_idx`.
Remove stale files on non-busy database errors, and keep them on busy errors.
5. Reset turn comparison after `step_type = 23` checkpoints.
Report a cache miss only on a large drop with at least `64000` lost prefix tokens.
6. Parse input and state JSON from byte slices, strip unused fields (`version`, `quota`, `subagents`), and map `agy` fields.
7. Remove `git` from `config.toml` so `ccline` never runs `git status`.
Show context as ` <current>/<window>[ · <session_used> used]` where `session_used` sums non-cached input and output tokens.
8. Keep the repository independent of machine-specific paths and unnecessary environment variables.
Keep task artifacts free of personal and host-specific identifiers.
Verify operation on macOS, Windows, and Linux.

## Acceptance

- Format, Clippy, integration tests, and release builds pass on macOS, Windows, and Linux.
- Isolated binary tests cover append, in-flight TTFT, rewind, compaction, cache misses, errors, URIs, paths, and Claude Code `2.1.258`.
- Installed binaries match independent read-only SQLite results with empty stderr.

## Out of Scope

- Network capture or HTTPS interception.
- Fabricated cache expiry values.
- Git commands or Git commits.
