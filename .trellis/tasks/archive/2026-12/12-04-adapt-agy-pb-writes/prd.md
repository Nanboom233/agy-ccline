# PRD: Adapt agy-ccline to agy .pb Session Writes

## Goal

Adapt `agy-ccline` to read session steps, usage metrics, and context breakdowns from `agy` `.pb` conversation files alongside SQLite `.db` files.
Extract the 32-byte key from the local `agy` binary at runtime across macOS, Linux, and Windows.
Use partial-seek AES-256-CTR decryption, strict data validation, local caching, and release performance benchmarking.

## Background and Evidence

- `agy-ccline` currently reads only `<home>/.gemini/antigravity-cli/conversations/<session_id>.db` (`src/main.rs:639-640`, `src/db.rs:369-461`).
- `Cargo.toml` currently declares only `serde_json` and `rusqlite` with `rust-version = "1.89"` and zero `unsafe` code (`Cargo.toml:1-22`).
- Static and host probes (`research/agy-storage-and-pb-analysis.md`, `research/local-key-extraction-and-aes-gcm.md`, `research/cross-platform-binary-verification.md`, `research/pre-impl-pb-perf-benchmark.md`) established these facts:
  - `agy` `ProtoStore` writes one `gemini_coder.Trajectory` message to `<session_id>.<uuid>.tmp` and renames it atomically to `<session_id>.pb`.
  - When configured with its embedded 32-byte key, `DiskSaver` encrypts `.pb` files with AES-256-GCM (`nonce12 || ciphertext || tag16`, no AAD, no compression). Otherwise it writes raw plaintext protobuf.
  - Five inspected real `agy` binaries across macOS ARM64 (`1.5.20`, `1.5.23`), Windows AMD64 (`1.5.14`, `1.5.18`), and offline WSL Linux AMD64 share the exact same 32-byte printable-ASCII key in read-only data.
  - All five binaries strip regular symbol tables and require Go `0xfffffff1` pclntab lookup: Mach-O `__TEXT,__lrodata_gopcln`, PE `.rdata` (unique 8-byte header prefix), and ELF PIE `.lrodata` (resolving Go text base via `.go.module` and `.rela.dyn` `R_X86_64_RELATIVE` at `.text + 0x80`).
  - `Trajectory.f2` (`Step`), `Step.f5` (`StepMetadata`), `ModelUsageStats`, and `Trajectory.f3` (`ContextBreakdown`) match the wire tags already decoded in `src/db.rs:88-355`. The last `Trajectory.f3` entry matches SQLite `ORDER BY idx DESC LIMIT 1`.
  - Observed CLI session payloads reach `1.94 MiB` (median), `33.10 MiB` (p95), and `436.88 MiB` (max), while `agy` sets a 5-second statusline timeout.
  - `ProtoStore` flushes snapshots on terminal step statuses (`3`, `4`, `5`, `6`, `7`, `12`) and `AppendGeneratorMetadata`, not directly on status `8` (`GENERATING`).
  - `StatusLineData` stdin JSON did not change between `1.5.20` and `1.5.23`, and `StatusLineRunner.run` sets no executable-path environment variable.

## Requirements

- **R1 (Dual-format storage selection)**: Inspect `<session_id>.db`, `<session_id>.db-wal`, and `<session_id>.pb` once in `src/main.rs:627-701` and pass the file metadata to the selected reader. Read the present store when only one exists. When both exist, select the store with the newer modification time (`max(.db, .db-wal)` vs `.pb`), breaking ties in favor of `.db`. Never fall back to a stale sibling store after a selected store fails. Preserve the bridge file on transient errors and remove it on permanent errors.
- **R2 (Cross-platform local binary key extraction)**: Extract the 32-byte key at runtime from the local `agy` binary. Search non-empty `AGY_BIN`, then `PATH` (`agy` or `agy.exe`), then the OS default path (`~/.local/bin/agy` on Unix, `%LOCALAPPDATA%\agy\bin\agy.exe` on Windows). Parse verified thin Mach-O 64-bit, PE32+, and ELF 64-bit containers (including PIE `.go.module` and `.rela.dyn` text relocation). Verify both `language_server.setUpTrajectorySaver` copy instructions and the resolved `proto_saver.WithEncryptionKey[go.shape.*uint8].func1` closure address before reading 32 file-backed read-only bytes.
- **R3 (AES-256-CTR partial-seek `.pb` reader)**: Add `aes = "0.8"` to `Cargo.toml` and read encrypted `.pb` files via AES-256-CTR random-access seeking (`nonce || be32(2 + block_idx)`). Skip large step payloads, unrelated fields, nested `subtrajectory` (`f6`) and `generic_step` (`f159`), and non-final `Trajectory.f3` entries without loading them into memory. Decode only relevant planner (`type = 15`, `status` in `{3, 5, 6, 7, 8}`) and checkpoint (`type = 23`) step metadata (`<= 1 MiB`) plus the latest `Trajectory.f3` context breakdown (`<= 1 MiB` `ChatStartMetadata`).
- **R4 (Strict data validation and plaintext `.pb` fallback)**: Enforce strict protobuf wire and schema validation because partial-seek CTR skips full-file GHASH verification:
  - Validate every top-level `Trajectory` header, varint, length bound, exact EOF alignment (`offset == end`), and schema wire types for fields `1..=10`.
  - Validate `f1` (`trajectory_id`) and `f6` (`cascade_id`) as non-empty printable UTF-8 without NUL or control characters (`1..=256` bytes) when present.
  - Require at least one recognized `Trajectory` field (`f1`, `f2`, `f3`, `f6`, or `f7`) for non-empty payloads.
  - For 28-byte encrypted files (zero-byte ciphertext), authenticate the 16-byte tag against `AES_K(nonce || 0x00000001)` (`J_0`).
  - Validate every `Trajectory.f2` (`Step`) header, exact message boundary (`offset == step_end`), and wire types for `f1`, `f4`, and `f5`.
  - Return transient I/O errors immediately without re-extraction or plaintext fallback.
  - When key resolution or AES-CTR validation fails permanently, attempt strict plaintext `Trajectory` decoding over `0..file_len`. If plaintext validation also fails, return a permanent error rather than an empty success.
- **R5 (Raw-key cache and stale-key recovery)**: Store the extracted 32-byte key and binary fingerprint (`path`, `size`, `mtime_secs`, `mtime_nanos`, and Unix `dev`/`ino`) at `<temp_dir>/agy-ccline/<user_short_hash>/agy-key.json`. Skip opening the `agy` binary on a valid cache hit. If a cached key fails `.pb` decryption permanently, bypass the cache and re-extract once from the binary before declaring decryption failure.
- **R6 (Parsed `.pb` step cache with live time windows)**: Store compact decoded `.pb` data (preserving `Option<StepMetadata>` and `Option<ContextBreakdown>`, with zero prompt text) and `.pb` fingerprint (`path`, `size`, `mtime_secs`, `mtime_nanos`, and Unix `dev`/`ino`) at `<temp_dir>/agy-ccline/<user_short_hash>/pb/<safe_session_key>.json`. Decode the latest `Trajectory.f3` breakdown on every `.pb` cache miss so toggling bridge reads requires no re-decryption. On a cache hit, skip `.pb` opening and decryption, and fold cached steps against the live `now_ms` timestamp.
- **R7 (Unified cache tree and single-owner shared helpers)**: Place all temporary caches under `<temp_dir>/agy-ccline/<user_short_hash>/` (8-hex XOR-folded FNV-1a of `home`, or `"default"` when `home` is absent), with `agy-key.json`, `pr/` (`src/git.rs`), and `pb/` (`src/pb.rs`). Share single-owner cache-directory and protobuf scanning helpers across `src/main.rs`, `src/db.rs`, `src/pb.rs`, and `src/git.rs` without cyclic imports or redundant exports.
- **R8 (Isolated cross-platform testing)**: Add isolated synthetic integration tests in `tests/statusline.rs` covering Mach-O ARM64, PE32+ AMD64, and ELF64 PIE AMD64 binary key extraction, encrypted and plaintext `.pb` decoding, strict corruption and wrong-key rejection, 28-byte `J_0` authentication, both caches and invalidation, and dual-format selection.
- **R9 (Release performance benchmarking)**: Measure the compiled `--release` binary in isolated temporary directories after implementation. Record before-and-after release binary size, real `agy` key extraction (cold miss vs warm cache hit), encrypted `.pb` latency and peak RSS (`~2 MiB`, `~34 MiB`, `~437 MiB`, cold partial seek vs warm `.pb` cache hit), and an equivalent SQLite `.db` baseline on the same host.

## Constraints

- Keep one binary crate with no `src/lib.rs`, zero `unsafe` code, `rust-version = "1.89"`, and the existing release profile (`.trellis/spec/languages/rust.md`).
- Add only `aes = "0.8"` to `Cargo.toml` and update `Cargo.lock` through Cargo (`.trellis/spec/build/dependencies.md`).
- Never hardcode or log `agy`'s proprietary key bytes in source files, tests, logs, or diagnostics.
- Keep all SQLite `.db` reads strictly read-only with existing WAL and `?immutable=1` rules unchanged.
- Create `<temp_dir>/agy-ccline/` with mode `0o1777`, `<user_short_hash>/` and `pr/`/`pb/` with mode `0o700`, and JSON cache files via atomic `create_new(true)` with mode `0o600` on Unix, rejecting symlinks. Never write cache files to `~/.claude/ccline/state/` or `~/.cache/`.
- Keep all offline tests isolated from host `HOME`, `TEMP`, `PATH`, `AGY_BIN`, `LOCALAPPDATA`, `CCLINE_HOME`, and real `agy` binaries (`.trellis/spec/engineering/testing.md`).
- Keep all comments, rustdoc items, and task docs compliant with `.trellis/spec/languages/rust.md` and `.trellis/spec/guides/writing.md`.

## Out of Scope

- Reading Antigravity desktop directories (`~/.gemini/antigravity/`) or adding custom `--gemini_dir` / `--app_data_dir` CLI flags.
- Full-file AES-256-GCM GHASH authentication on non-empty `.pb` files.
- Ancestor-process executable lookup via FFI (`libproc`, `QueryFullProcessImageNameW`) or spawning `ps`/`lsof`.
- Fat/universal Mach-O container support and opportunistic 7-day `pb/` cache pruning.
- Modifying `src/metrics.rs` token formulas, `src/hook.rs` virtual JSONL behavior, or `src/git.rs` PR query logic and record parsing (except moving PR cache files to `<user_short_hash>/pr/`).
- Modifying host `agy` installations, writing real conversation `.pb` files, or creating Git commits before approval.

## Acceptance Criteria

- [x] **AC1 (R1)**: Single-store sessions load from the present `.db` or `.pb` file. Dual-store sessions select the newer `mtime` (`max(.db, .db-wal)` vs `.pb`, tie to `.db`). A failed selected store returns an error without falling back to the older sibling store.
- [x] **AC2 (R2)**: Synthetic thin Mach-O ARM64, PE32+ AMD64 (with 4-byte magic decoys), and ELF64 PIE AMD64 (`.lrodata` pclntab plus `.go.module`/`.rela.dyn` `+0x80` text base) binaries extract the exact 32-byte key. Truncated binaries and mismatched closure targets fail with an error. (User-approved refinement: dropped static section write-bit rejection to stay compatible with RELRO/`__DATA_CONST`/`.data.rel.ro`.)
- [x] **AC3 (R3)**: Encrypted `.pb` files with skipped `step_payload` (`> 2 MiB`), multiple `generator_metadata` entries, `DONE`/`GENERATING`/`Partial`/`Checkpoint` steps (including `f28.f2` fallback and `None` metadata), and nested `subtrajectory` (`f6`) match equivalent SQLite `.db` metrics and context breakdowns.
- [x] **AC4 (R4)**: Wrong-key ciphertext, truncated varints, out-of-bounds lengths, trailing bytes, wrong wire types on recognized `Trajectory`/`Step` fields, invalid `f1`/`f6` UTF-8 or length, unknown-field-only streams, and invalid 28-byte `J_0` tags return permanent errors and remove stale bridge files. Valid 28-byte `J_0` files and valid plaintext `.pb` files succeed. Transient `.pb` errors preserve the bridge file. (User-approved refinement: dropped fragile wire-type checks on ignored `Trajectory` fields `4, 5, 7, 8, 9, 10`.)
- [x] **AC5 (R5)**: Raw-key caching writes `agy-key.json` atomically (`0o600`), skips opening the `agy` binary on hits, invalidates on binary fingerprint changes, and triggers one fresh binary re-extraction when a cached key fails decryption permanently.
- [x] **AC6 (R6)**: Parsed `.pb` caching writes `pb/<safe_session_key>.json` atomically (`0o600`) with zero prompt text, preserves `Option<StepMetadata>` and `Option<ContextBreakdown>`, validates full `.pb` path and malformed fields, skips decryption on hits while folding against live `now_ms`, and serves `read_breakdown = false -> true` from cache without re-decrypting.
- [x] **AC7 (R7)**: `src/main.rs`, `src/db.rs`, `src/pb/{mod,key}.rs`, and `src/git.rs` use `<temp_dir>/agy-ccline/<user_short_hash>/` (`agy-key.json`, `pr/`, `pb/`) and single-owner shared helpers with zero cyclic imports and zero `unsafe` code. (User-approved refinement: split `src/pb.rs` into `src/pb/mod.rs` and `src/pb/key.rs`, moved `is_transient_io` to `src/main.rs`, and moved test builders to `tests/support/pb_fixtures.rs`.)
- [x] **AC8 (R8)**: All verification commands in `.trellis/spec/languages/rust.md` pass with zero warnings and zero failures: `cargo fmt --check`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`, native and `x86_64-pc-windows-gnu` `cargo clippy --all-targets -- -D warnings`, offline `cargo test --test statusline`, and `cargo build --release` (plus `cargo zigbuild --release --target x86_64-unknown-linux-musl`).
- [x] **AC9 (Real-binary verification)**: In Phase 2, after explicit user approval of concrete read-only actions, the compiled binary extracts a valid 32-byte key from local macOS ARM64 `agy` and round-trips synthetic encrypted `.pb` files in an isolated temporary directory without printing key bytes.
- [x] **AC10 (Performance benchmarks, R9)**: Isolated `--release` benchmarks report release binary size delta plus 20-iteration (`min` / `p50` / `p95` / `mean`) timings and peak RSS for real `agy` key miss vs hit, `~2 MiB` / `~34 MiB` / `~437 MiB` encrypted `.pb` cold partial seek vs warm cache hit, and SQLite `.db` baseline, keeping large `.pb` partial seeks well below `agy`'s 5-second timeout (`research/post-impl-pb-perf-benchmark.md`).
- [x] **AC11 (Spec sync in Phase 3)**: `.trellis/spec/languages/rust.md` documents `src/pb/mod.rs`, `src/pb/key.rs`, `tests/support/pb_fixtures.rs`, `aes = "0.8"`, and `<temp_dir>/agy-ccline/<user_short_hash>/` (`agy-key.json`, `pr/`, `pb/`).
