# Implementation Plan: Adapt agy-ccline to agy .pb Session Writes

Task: `.trellis/tasks/12-04-adapt-agy-pb-writes`

## Ordered Implementation Steps

1. **Add approved `aes` dependency (`Cargo.toml`, `Cargo.lock`)**
   - Owner: Implement worker (`codex-pb-adapt` via `hc`).
   - Add `aes = "0.8"` to `[dependencies]` in `Cargo.toml`. Keep `rust-version = "1.89"`, existing `rusqlite` target split, and `[profile.release]` unchanged.
   - Update `Cargo.lock` through Cargo without introducing `unsafe` code in this crate.
   - Acceptance: `cargo check --all-targets` exits 0 with `aes` locked in `Cargo.lock`.

2. **Promote shared cache and protobuf helpers (`src/main.rs`, `src/git.rs`, `src/db.rs`, `tests/statusline.rs`)**
   - Owner: Implement worker (`codex-pb-adapt` via `hc`).
   - Move `FNV_OFFSET`, `fnv1a_with`, and `user_cache_dir(home, subdir)` into `src/main.rs` as `pub(crate)`. Keep `user_short_hash` (8-hex XOR-folded FNV-1a), `is_valid_dir`, `ensure_dir`, `resolve_home_dir`, and `validate_session_id` private.
   - Update `src/git.rs` to call `crate::user_cache_dir(home, Some("pr"))` directly, removing its pass-through `cache_dir` wrapper and duplicate directory helpers.
   - Update `tests/statusline.rs` (`cache_dir_entries` at `638-649` and worker arg at `767`) to read `<temp_dir>/agy-ccline/<user_short_hash>/pr/`.
   - In `src/db.rs`, export `STEP_METADATA_LIMIT` (reused in the `steps` SQL query), `classify_step`, `decode_varint`, `decode_proto_field`, `decode_step_metadata_into` (replacing the single-call `decode_step_metadata` wrapper), and `read_context_breakdown_at`. Keep `CHAT_START_LIMIT`, `BLOB_HEADER_LIMIT`, `decode_chat_start_metadata`, and `find_field_at` private.
   - Remove `db::inspect_file` and duplicate `modified_ms` computation from `src/db.rs`, updating `db::fold_session_steps` to accept already-inspected `wal_meta` and zero-arg `init: impl Fn() -> T`.
   - Acceptance: existing offline `cargo test --test statusline` passes with zero regressions and zero duplicate helpers.

3. **Implement `src/pb.rs`**
   - Owner: Implement worker (`codex-pb-adapt` via `hc`).
   - Implement executable discovery (`AGY_BIN`, `PATH`, OS default), thin Mach-O 64-bit / PE32+ / ELF64 (PIE `.go.module` + `.rela.dyn` text base) container parsers using `is_arm64: bool` and section tuples (no custom arch or section-wrapper bloat), shared `0xfffffff1` `pclntab` lookup, and verified ARM64 + AMD64 copy decoders.
   - Implement `is_transient_io(&io::Error)` (no custom error enum, using standard `io::Result`), `open_pb_file` (1-shot 2 ms retry on Windows sharing violation `32`), `PbSource` (`Aes256Enc`, `1 KiB` header cache, portable `Seek` + `Read`, full reads across buffer boundaries), 28-byte `J_0` verification, strict `Trajectory`/`Step` validation (reusing one `meta_spans` and `meta_buf` with `db::decode_step_metadata_into`), and plaintext fallback with immediate transient short-circuit.
   - Implement `agy-key.json` (with one-shot stale-key bypass re-extraction) and `pb/<safe_session_key>.json` directly via `serde_json::Value` and one shared `file_fingerprint` helper (zero mirror cache structs, preserving `Option<StepMetadata>` and `Option<ContextBreakdown>`, strict field validation, live `now_ms` folding) via `crate::user_cache_dir` and `crate::write_json_atomic`.
   - Write compliant `//!` and `///` rustdoc comments per `.trellis/spec/languages/rust.md` and `.trellis/spec/guides/writing.md`.
   - Acceptance: `cargo doc` and `cargo clippy` pass with zero warnings on native and Windows GNU targets.

4. **Wire single-stat dual-format selection into `src/main.rs`**
   - Owner: Implement worker (`codex-pb-adapt` via `hc`).
   - Register `mod pb;` in `src/main.rs`.
   - Add `inspect_regular_file` (`fs::metadata`) in `src/main.rs` and update `load_session_metrics` to inspect `.db`, `.db-wal`, and `.pb` once, compute `modified_ms` once, pass already-inspected metadata plus `home` and `safe_session_key` to the selected reader (direct `|step| acc.fold(step)` for `.pb` with no redundant `init` closure), preserve bridge files on transient errors, and remove bridge files on permanent errors.
   - Acceptance: `.db` behavior stays unchanged and `.pb` sessions populate `prompt_cache`, `output_style.name`, `context_window.current_usage`, `cost`, `bridge/<session>.json`, and virtual hook payload identically.

5. **Add isolated cross-platform integration tests (`tests/statusline.rs`)**
   - Owner: Implement worker (`codex-pb-adapt` via `hc`).
   - Update `Fixture::base_command` to call `env_remove("AGY_BIN")`, `env_remove("LOCALAPPDATA")`, and set `PATH` to `empty-bin`, removing duplicate `empty-bin` setup from `Fixture::command` and `hook_capture_command`.
   - Add concise tests covering:
     - Parameterized synthetic thin Mach-O ARM64, PE32+ AMD64 (with 4-byte decoys), and ELF64 PIE AMD64 (`.go.module` + `.rela.dyn` `+0x80` shift) extraction, plus truncated-binary and bad-closure rejection.
     - Encrypted `.pb` end-to-end metrics and breakdown (skipped payload `> 2 MiB`, `DONE`/`GENERATING`/`Partial`/`Checkpoint` with `f28.f2` and `None` metadata, nested `subtrajectory` skip, multiple `generator_metadata`).
     - Strict validation: wrong key, truncated varint, out-of-bounds length, trailing bytes, wrong wire type, invalid `f1`/`f6`, unknown-only stream, valid vs invalid 28-byte `J_0` tag, and valid plaintext `.pb` fallback.
     - `agy-key.json`: hit, invalidation, and stale-key re-extraction.
     - `pb/<safe_session_key>.json`: hit, invalidation, `safe_session_key` collision guard (`path` check), malformed-cache rejection, `read_breakdown = false -> true` zero-decrypt hit, and live `now_ms` refold.
     - Dual-format selection: `.pb` only, `.db` only, `.pb` newer, `.db`/`-wal` newer, equal-mtime tie to `.db`, and corrupt selected store refusing sibling fallback.
   - Acceptance: `env -u CCLINE_TEST_BIN cargo test --test statusline` passes with zero failures.

6. **Post-implementation audit, real-binary smoke check, and release performance benchmarks**
   - Owner: Main session (audit via read-only `research` subagent, smoke check and benchmarks via `codex-pb-adapt` after explicit live-check approval stating concrete actions and dependencies per `.trellis/spec/engineering/testing.md`).
   - Audit final code against `prd.md`, all `.trellis/spec/` rules, structural redundancy, error order, and rustdoc/STE rules.
   - Run an isolated temporary-directory smoke test against local `/Users/minami/.local/bin/agy` (zero key output, zero host edits) and run the `--release` benchmark suite (`~2 MiB`, `~34 MiB`, `~437 MiB` encrypted `.pb` cold partial seek vs warm cache hit, real `agy` key miss vs hit, SQLite `.db` baseline, peak RSS, and binary size delta).
   - Persist benchmark results to `.trellis/tasks/12-04-adapt-agy-pb-writes/research/post-impl-pb-perf-benchmark.md`.
   - Move temporary benchmark directories to the system Trash (`/usr/bin/trash`) per `.trellis/spec/guides/tool-use.md` instead of permanent deletion.
   - Acceptance: audit reports zero unresolved defects, smoke test passes, and `research/post-impl-pb-perf-benchmark.md` confirms bounded RSS and latency below `agy`'s 5-second timeout.

7. **Phase 3 spec update (`.trellis/spec/languages/rust.md`)**
   - Owner: Main session (verified by a read-only `research` subagent).
   - Update `.trellis/spec/languages/rust.md` to document `src/pb.rs`, `aes = "0.8"`, and `<temp_dir>/agy-ccline/<user_short_hash>/` (`agy-key.json`, `pr/`, `pb/`).
   - Acceptance: read-only spec-to-code audit confirms contracts, module boundaries, runtime paths, and STE writing rules match final code.

## Validation Commands

1. `python3 ./.trellis/scripts/task.py validate 12-04-adapt-agy-pb-writes`
2. `cargo fmt --check`
3. `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`
4. `cargo clippy --all-targets -- -D warnings`
5. `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
6. `env -u CCLINE_TEST_BIN cargo test --test statusline`
7. `cargo build --release`
8. Isolated `--release` performance benchmark suite (`research/post-impl-pb-perf-benchmark.md`)
9. `cargo zigbuild --release --target x86_64-unknown-linux-musl` (when verifying Linux static build)

## Risky Files and Rollback Points

- `Cargo.toml` / `Cargo.lock`: verify `aes = "0.8"` builds on macOS, Windows GNU, and Linux musl without introducing `unsafe` in this crate or regressing release binary size beyond budget.
- `src/db.rs` / `src/main.rs`: preserve all SQLite WAL, `?immutable=1`, and bridge-file invariants. Revert from Git if any SQLite regression occurs.
- `src/pb.rs`: ensure bounded reads and strict wire checks never panic, loop unboundedly, or accept corrupt ciphertext. Remove `mod pb;` and revert `load_session_metrics` to roll back.

## Pre-Start Checklist (Before `task.py start`)

- [x] `prd.md` passed lossless PRD convergence pass with zero blocking open questions.
- [x] `design.md` and `implement.md` cover architecture, error ownership, validation, caching, tests, benchmarks, and rollback.
- [x] `implement.jsonl` and `check.jsonl` contain curated spec and research entries.
- [x] Dual pre-execution redundancy audit and full spec/STE audit passed with all findings resolved.
- [x] User explicitly approved the final planning summary (execution assigned to `omp` `swe-2.1` `max`, review assigned to `codex-pb-adapt` `GPT-6.1-Sol high`).
