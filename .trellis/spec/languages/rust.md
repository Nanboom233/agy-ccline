# Rust Rules

These rules apply to the `agy-ccline` binary crate and its integration tests.

## Crate and Module Layout

Keep this repository as one binary crate with no `src/lib.rs` and no `unsafe` code.
Group production code into modules by responsibility:

- `src/main.rs`: CLI validation, stdin JSON transforms, bridge writes, guarded child execution, and shared file and process helpers.
- `src/git.rs`: synchronous `.git` and worktree parsing plus asynchronous GitHub and GitLab pull-request caching.
- `src/db.rs`: read-only SQLite access, protobuf step metadata decoding, and `gen_metadata` context-breakdown scanning.
- `src/metrics.rs`: session token, speed, API duration, cache-miss, and model-cost calculations.
- `src/hook.rs`: zero-file virtual Claude transcript payload preparation and embedded Node.js read-only overlay preload.

Keep sibling modules free of cyclic dependencies.
`metrics` imports `db`, `git` reuses shared file and process helpers from `crate`, and `hook` imports no crate module.
Keep the test helper binary in `tests/support/stub.rs`.
Retain `#[allow(dead_code)] #[path = "support/stub.rs"] mod stub;` in `tests/statusline.rs` so `clippy` and `cargo doc` check it.

## Dependencies and Build Profiles

Use `serde_json` and `rusqlite` only unless a task approves another crate.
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
- Pull-request cache: `<temp_dir>/agy-ccline/pr/<user_hash>/`

Never write wrapper cache files into `~/.claude/ccline/state/` or `~/.cache/`.
Do not write virtual Claude transcript hook files to disk.
Pass them in memory through `NODE_OPTIONS` and `AGY_CLAUDE_HOOK_PAYLOAD`.

## Comments and Documentation

Comments serve the code only: explain current behavior and constraints, and never record design decisions, rejected alternatives, review residue, or history.
Do not add decorative formatting, headings, or sections.

Use `//!` at the top of `src/main.rs` and each module file (`src/git.rs`, `src/db.rs`, `src/metrics.rs`, `src/hook.rs`) to describe crate or module scope.
Use `///` immediately before types, fields, variants, constants, and non-obvious items or cross-module entry points.
Prefer `//!` and `///` over `#[doc = "..."]`. Use `#[doc = ...]` only for macro docs or `include_str!`.
Use `//` inside function bodies only for non-obvious invariants. Do not put `///` on trivial private helpers or narrate obvious code.

Start each doc comment with one short summary sentence before the first blank doc line.
`rustdoc` reuses all text before that blank line in module overviews and search results.
Keep simple items to that single sentence, and insert a blank doc line (`///` or `//!`) before any detail paragraph or section.
Do not restate parameter or return types that Rust signatures already show.
Add `# Errors`, `# Panics`, or `# Safety` only when non-obvious. Never add empty sections or `# Arguments` and `# Returns` blocks.

Write valid CommonMark with `rustdoc` extensions (tables, footnotes, strikethrough, and task lists).
Close all HTML tags, escape unmatched backticks, and format URLs as Markdown links or `<url>` automatic links.
Use `<div class="warning">` with inner blank lines when a warning block contains Markdown.
Use fenced code blocks, not indented code blocks, and add a language tag (`text`, `json`, `toml`, or `sh`) to every non-Rust block so `rustdoc` does not parse it as Rust.
For Rust code examples, avoid `unwrap()`, hide setup lines with `# `, and set accurate fence attributes (`ignore`, `no_run`, `should_panic`, or `compile_fail`).
Cargo skips doctest execution on binary crates without `src/lib.rs`, but `cargo doc` still validates all Rust code blocks.

Link related items in scope with intra-doc syntax (``[`Item`]``, ``[`crate::module::Item`]``, ``[`Self::method()`]``, or `[text](Item)`), not hardcoded HTML paths.
Disambiguate colliding namespaces with item-kind prefixes (`struct@Foo`, `fn@Foo`, `mod@Foo`, `const@Foo`, `macro@Foo`) or call and macro suffixes (`Foo()`, `Foo!()`).
Remove redundant explicit targets such as ``[`usize`](usize)``, and do not link from `pub` item docs to private items (`private_intra_doc_links`).
Keep internal helpers private or `pub(crate)`, and apply `#[doc(hidden)]` only to items that must remain `pub` without appearing in docs.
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
