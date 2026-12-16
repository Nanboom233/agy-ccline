# Rust Rules

These rules apply to the `agy-ccline` binary crate and its integration tests.

## Crate and Module Layout

Keep this repository as one binary crate with no `src/lib.rs` and no `unsafe` code.
Group production code into modules by responsibility:

- `src/main.rs`: CLI validation, stdin and stdout rendering, guarded child execution, git and hook wiring, and shared OS, file, JSON, and cache-directory helpers.
- `src/git.rs`: synchronous `.git` and worktree parsing plus asynchronous GitHub and GitLab pull-request caching.
- `src/db.rs`: read-only SQLite access, shared protobuf helpers, planner, checkpoint, and running-tool step decoding, and `gen_metadata` context-breakdown scanning.
- `src/pb/mod.rs`: AES-256-CTR partial-seek `.pb` session reading, strict protobuf validation, plaintext `.pb` fallback, and schema `"v": 2` `.pb` step caching.
- `src/pb/key.rs`: runtime 32-byte key extraction from local Mach-O, PE, and ELF `agy` executables plus schema `"v": 1` `agy-key.json` caching.
- `src/metrics.rs`: session store selection, bridge sync, subagent role bounding, quota and thinking synthesis, version-aware context window reconciliation, and session metric calculations.
- `src/hook.rs`: zero-file virtual Claude transcript payload preparation and embedded Node.js read-only overlay preload.

Keep sibling modules free of cyclic dependencies:

- `main` imports `metrics`, `git`, and `hook` without direct `db` or `pb` business calls.
- `metrics` imports `db`, `pb`, and `crate`.
- `pb` imports `db` and `crate`.
- `pb::key` imports `pb` and `crate` without `aes`, `db`, or `metrics`.
- `git` imports shared file and process helpers from `crate`.
- `db` and `hook` import no crate module.
Keep test helper modules under `tests/support/` (`tests/support/stub.rs` and `tests/support/pb_fixtures.rs`).
Retain `#[path = "support/pb_fixtures.rs"] mod pb_fixtures;` and `#[allow(dead_code)] #[path = "support/stub.rs"] mod stub;` in `tests/statusline.rs` so `clippy` and `cargo doc` check them.

## Dependencies and Build Profiles

Use `serde_json`, `rusqlite`, and `aes` (`"0.8"`) only unless a task approves another crate.
Set `rust-version = "1.89"` in `Cargo.toml`.
Use system SQLite with `features = ["blob"]` on macOS and `features = ["bundled", "blob"]` on Windows and Linux.
Keep the release profile optimized for size (`opt-level = "s"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`).

## SQLite and Runtime State

Open session databases read-only without changing rows or writing wrapper files. In WAL mode, SQLite may create a missing `-shm` index.
Use `?immutable=1` on the initial open only when no `-wal` file exists.
Retry with `?immutable=1` only after a non-busy error when the `-wal` file was empty at inspection and still reads empty.
Never open an active WAL database with `?immutable=1` when another process can write and truncate it.
Set `PRAGMA mmap_size = 1073741824` per connection and ignore unsupported errors.
Read the latest `gen_metadata.data` inline up to 2 MiB.
Scan larger blobs with read-only `blob_open`, bounded header reads, and a 1 MiB limit on `ChatStartMetadata`.

Write JSON state atomically through a sibling temporary file.
Create that file with `create_new(true)` and mode `0o600` on Unix.
Keep runtime directories under fixed owners:

- Bridge files: `<ccline_home>/bridge/<session_key>.json`. Use non-empty `CCLINE_HOME`, or `~/.claude/ccline` when it is unset or empty (never `CLAUDE_CONFIG_DIR`), and write only when that directory exists.
- Temporary caches: `<temp_dir>/agy-ccline/<user_short_hash>/` with `agy-key.json`, `pr/`, and `pb/`. On Unix, `agy-ccline/` uses mode `0o1777`, and `<user_short_hash>/`, `pr/`, and `pb/` use `0o700`. JSON files use `create_new(true)` with mode `0o600`, and directory checks reject symlinks.

Never write wrapper cache files into `~/.claude/ccline/state/` or `~/.cache/`.
Do not write virtual Claude transcript hook files to disk.
Pass them in memory through `NODE_OPTIONS` and `AGY_CLAUDE_HOOK_PAYLOAD`.

## Protobuf Sessions and Key Extraction

Select `<session_id>.pb` over `<session_id>.db` only when `.pb` exists and its modification time is strictly newer than `.db` and `.db-wal`.
Keep existing bridge files on transient I/O errors (`WouldBlock`, `Interrupted`, or Windows `os error 32`) and SQLite busy errors.
Remove stale bridge files on permanent store or decode errors.

Check the schema `"v": 2` step cache at `<temp_dir>/agy-ccline/<user_short_hash>/pb/<safe_session_key>.json` before opening `<session_id>.pb`.
On Windows `os error 32`, wait 2 ms and retry opening `<session_id>.pb` once.
When `<session_id>.pb` has at least 28 bytes and a local key is available, decrypt with AES-256-CTR from the 12-byte nonce.
Verify 28-byte empty payloads against the `J_0` counter block and decode protobuf fields strictly.
When a cached key fails to decode `.pb`, re-extract the key once without `agy-key.json`.
Fall back to plaintext `.pb` decoding when no key is available or decryption fails permanently.

Discover the local `agy` executable in order: non-empty `AGY_BIN`, `PATH`, then `~/.local/bin/agy` on Unix or `%LOCALAPPDATA%\agy\bin\agy.exe` on Windows.
Propagate transient discovery I/O errors.
Treat permanent discovery failures as absent keys so plaintext `.pb` files remain readable.
Extract the 32-byte key from local Mach-O ARM64, PE32+ AMD64, or ELF64 AMD64 executables.
Cache the key in schema `"v": 1` `agy-key.json` with the executable path, byte size, and modification time.
Never embed, commit, log, or print real key bytes in source, tests, errors, or reports.

## Statusline Payload and Bridge Contracts

Report Claude Code protocol version `"2.1.336"` in forwarded stdin payloads and virtual transcripts.
Leave `cycle_mode` untouched as passthrough.
Insert `"added_dirs": []` when `workspace` is a JSON object and `added_dirs` is absent.

Keep `subagents[]`, completed entries, and all other fields intact while bounding oversized `subagents[].role` strings.
Leave `role` values within `256` UTF-8 bytes untouched.
Replace oversized `role` values with their first non-empty trimmed line, clamped safely to `<= 256` UTF-8 bytes.
Remove `role` from an oversized entry when only whitespace remains.

Write bridge `agents` from active subagents (`pending`, `running`, or `waiting`) with non-empty `name`, even before a session store exists.
Write bridge `tools` from running non-planner, non-checkpoint steps (`status = 2`) that carry a non-empty tool name and positive start time.
Deduplicate bridge writes across `v`, `session`, `context`, `turn`, `tools`, and `agents`.

Skip quota buckets with `disabled: true` and require finite `remaining_fraction` values in `0.0..=1.0`.
Treat an absent `remaining_fraction` as `0.0` (`100.0%` used) only when `remaining_amount` is absent and `reset_in_seconds > 0`.
Insert `thinking: {"enabled": true}` when `thinking` is absent and `effort.level` or thinking output tokens exist, while preserving explicit values.

Treat only completed checkpoints (`step_type = 23, status = 3`) as compaction checkpoints.
Increment `expected_rebuilds` on the next qualifying completed planner request.
Count cleared, canceled, or failed checkpoints (`step_type = 23, status = 5..=7`) toward session usage without resetting cache-miss state.
Populate `prompt_cache.recache_tokens_if_cold` with the latest turn `input + cached` tokens, or `null` right after a completed compaction checkpoint.

Before forwarding `"2.1.336"`, parse `major.minor.patch` before any `-` or `+` suffix and check `>= 1.5.30`.
For older, missing, or unparsable `version` values, compute `total_input_tokens = round(used_percentage / 100 * context_window_size)` from nonnegative usage and positive raw size.
Otherwise on that legacy branch, read current tokens from `total_input_tokens` or `current_usage` without writing `total_input_tokens`.
For `agy >= 1.5.30`, read current tokens from `total_input_tokens` or `current_usage` without writing `total_input_tokens`.
On positive `agy >= 1.5.30` pairs with raw size, infer the limit from positive `min(round(total_input_tokens * 100 / used_percentage), context_window_size)`.
Otherwise use `max_context_tokens` when raw `context_window_size` is absent or at least `max_context_tokens`.

Read `gen_metadata` whenever bridge output or session context needs the context breakdown, including runs without `ccline`.
When an active limit or `max_context_tokens` narrows or supplies `context_window_size`, write that window to `context_window_size`.
Use that same active window in `bridge.context.window` whenever session data emits `bridge.context`.
Omit `bridge.context.threshold` when a positive `agy >= 1.5.30` limit equals raw `context_window_size`.
Recompute `used_percentage` and `remaining_percentage` within `0.0..=100.0` whenever an active sub-capacity limit and token count exist.
Clamp `agy >= 1.5.30` `used_percentage` values above `100.0` to `100.0` with `remaining_percentage` set to `0.0`.

## Comments and Documentation

Comments serve the code only. Explain current behavior and constraints. Never record design decisions, rejected alternatives, review residue, or history.
Do not add decorative formatting, headings, or sections.

Use `//!` at the top of `src/main.rs` and each module file to describe crate or module scope.
Use `///` immediately before types, fields, variants, constants, and non-obvious items or cross-module entry points.
Prefer `//!` and `///` over `#[doc = "..."]`. Use `#[doc = ...]` only for macro docs or `include_str!`.
Use `//` inside function bodies only for non-obvious invariants. Do not put `///` on trivial private helpers or narrate obvious code.

Start each doc comment with one short summary sentence before the first blank doc line.
`rustdoc` reuses all text before that blank line in module overviews and search results.
Keep simple items to that single sentence. Insert a blank doc line (`///` or `//!`) before any detail paragraph or section.
Do not restate parameter or return types that Rust signatures already show.
Add `# Errors`, `# Panics`, or `# Safety` only when non-obvious. Never add empty sections or `# Arguments` and `# Returns` blocks.

Write valid CommonMark with `rustdoc` extensions (tables, footnotes, strikethrough, and task lists).
Close all HTML tags, escape unmatched backticks, and format URLs as Markdown links or `<url>` automatic links.
Use `<div class="warning">` with inner blank lines when a warning block contains Markdown.
Use fenced code blocks instead of indented blocks. Add a language tag (`text`, `json`, `toml`, or `sh`) to every non-Rust block.
In Rust examples, avoid `unwrap()` and hide setup lines with `# `. Set accurate fence attributes (`ignore`, `no_run`, `should_panic`, or `compile_fail`).
Cargo skips doctest execution on binary crates without `src/lib.rs`, but `cargo doc` still validates all Rust code blocks.

Link related items in scope with intra-doc syntax (``[`Item`]``, ``[`crate::module::Item`]``, ``[`Self::method()`]``, or `[text](Item)`), not hardcoded HTML paths.
Disambiguate colliding namespaces with item-kind prefixes (`struct@Foo`, `fn@Foo`, `mod@Foo`, `const@Foo`, `macro@Foo`) or call and macro suffixes (`Foo()`, `Foo!()`).
Remove redundant explicit targets such as ``[`usize`](usize)``, and do not link from `pub` item docs to private items (`private_intra_doc_links`).
Keep internal helpers private or `pub(crate)`. Apply `#[doc(hidden)]` only to `pub` items that must stay out of docs.
Use `#[doc(inline)]` or `#[doc(no_inline)]` on `pub use` only when default inlining fails. Re-export links resolve in the source comment scope.

Document only genuinely non-obvious facts:

- Cross-module entry contracts and ownership boundaries.
- Unlabeled tuple, array, or byte-slice layouts.
- Protobuf wire tags, SQLite URI or PRAGMA rules, and fallback order.
- OS constraints, atomic file permissions, lock or retry order, and timing bounds.

Verify all documentation and intra-doc links with `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`.
That command fails on `broken_intra_doc_links`, `private_intra_doc_links`, `invalid_codeblock_attributes`, `invalid_html_tags`, `invalid_rust_codeblocks`, `bare_urls`, and `redundant_explicit_links`.

Keep tests under `tests/statusline.rs` isolated from real home, temp, `CCLINE_HOME`, and credential paths.
Guard Unix-only pipe-inheritance timing tests with `#[cfg(unix)]`.

## Verification Commands

Run the applicable checks from the repository root before a commit:

- Format: `cargo fmt --check`
- Docs: `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`
- Native lint: `cargo clippy --all-targets -- -D warnings`
- Windows GNU lint (from macOS): `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
- Offline tests: `env -u CCLINE_TEST_BIN cargo test --test statusline`
- Real `ccline` tests: `CCLINE_TEST_BIN=/path/to/ccline cargo test --test statusline`
- macOS release build: `cargo build --release`
- Linux static release build (from macOS): `cargo zigbuild --release --target x86_64-unknown-linux-musl`
- Windows MSVC release build: run `vcvars64.bat`, then run `cargo clippy --all-targets -- -D warnings`, `cargo test --test statusline`, and `cargo build --release`
