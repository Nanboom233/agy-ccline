# Design: Adapt agy-ccline to agy .pb Session Writes

Task: `.trellis/tasks/12-04-adapt-agy-pb-writes`

## 1. Architecture and Module Boundaries

Keep one binary crate with no `src/lib.rs` and zero `unsafe` code.
Add one approved dependency in `Cargo.toml`: `aes = "0.8"`.
It provides hardware x86 AES-NI and safe software AES, fits `rust-version = "1.89"`, and already resides in the local Cargo cache (`aes 0.8.4`, `cipher 0.4.4`, `cpufeatures 0.2.17`).

Keep the module dependency graph strictly acyclic:

- `src/main.rs`: imports `db`, `pb`, `metrics`, `git`, and `hook`.
  - Keeps existing `pub(crate)` `non_empty_env` and `write_json_atomic`, and keeps `resolve_home_dir` and `validate_session_id` private.
  - Promotes `FNV_OFFSET`, `fnv1a_with`, and `user_cache_dir(home, subdir)` as `pub(crate)`, keeping `user_short_hash`, `is_valid_dir`, and `ensure_dir` private.
  - Inspects `.db`, `.db-wal`, and `.pb` once in `load_session_metrics`, computes `modified_ms` once from the selected `SystemTime`, and passes resolved metadata, `home`, and `safe_session_key` to the selected store reader.
- `src/db.rs`: imports no sibling module.
  - Preserves all read-only SQLite and WAL rules unchanged and removes redundant `inspect_file`, duplicate `modified_ms` computation, and the single-call `decode_step_metadata` wrapper.
  - Exports minimal `pub(crate)` primitives: `STEP_METADATA_LIMIT` (reused in the `steps` SQL query), `classify_step`, `decode_varint`, `decode_proto_field`, `decode_step_metadata_into`, and `read_context_breakdown_at`.
  - Keeps `CHAT_START_LIMIT`, `BLOB_HEADER_LIMIT`, `decode_chat_start_metadata`, and `find_field_at` private inside `src/db.rs`.
- `src/pb.rs` (new module): imports `crate::db` and `crate` helpers only.
  - Owns `fold_session_steps`, `is_transient_io`, `PbSource` (plaintext and AES-256-CTR partial-seek reader), strict `Trajectory`/`Step` validation, cross-platform local `agy` binary key extraction, and `.pb` cache reading and writing. Uses `std::io::Result`, direct `serde_json::Value` serialization, and `is_arm64: bool` with no custom error, arch, or mirror-cache types.
- `src/metrics.rs`: imports `crate::db::{Step, StepKind}` only. No formula changes.
- `src/git.rs`: imports `FNV_OFFSET`, `fnv1a_with`, `user_cache_dir`, and existing process helpers from `crate`. Calls `crate::user_cache_dir(home, Some("pr"))` directly, removing its pass-through `cache_dir` wrapper and duplicate directory helpers. Keeps `mtime_pair` and `read_record` private and unchanged.
- `src/hook.rs`: imports no crate module. Unchanged.

## 2. Single-Stat Dual-Format Selection and Error Semantics (`src/main.rs`)

Add one private helper `inspect_regular_file(path: &Path) -> io::Result<Option<fs::Metadata>>` using `fs::metadata` (following symlinks and mapping broken symlinks to `NotFound`).
Return `Ok(Some(meta))` when `meta.is_file()`, `Ok(None)` on `NotFound`, and `Err` on non-regular targets (such as directories) or other I/O errors.

In `load_session_metrics`:

1. Inspect `<session_id>.db`, `<session_id>.db-wal`, and `<session_id>.pb` once with `inspect_regular_file`.
   - Any non-`NotFound` inspection error (for example a directory at `.db` or `.pb`) routes directly to permanent bridge removal and returns `None`.
   - If all three are `None`, keep existing `Ok(None)` behavior.
2. Select the single authoritative store and compute `modified_ms` once without extra `stat` calls:
   - Only `.db` or `.db-wal` exists: call `db::fold_session_steps(&db_path, wal_meta, read_breakdown, || MetricsAccumulator::new(modified_ms, run.now_ms), ...)`.
   - Only `.pb` exists: build `MetricsAccumulator::new(modified_ms, run.now_ms)` once and pass `|step| acc.fold(step)` into `pb::fold_session_steps(&pb_path, &pb_meta, home, safe_session_key, read_breakdown, ...)` (no redundant `<T>` or `init` closure because `.pb` validates all steps before folding).
   - Both exist: compare full-precision `SystemTime` (`max(db_mtime, wal_mtime)` vs `pb_mtime`). Dispatch to `pb::fold_session_steps` strictly when `pb_mtime > db_mtime`. Otherwise dispatch to `db::fold_session_steps` (ties favor `.db`).
3. Never fall back from a failed selected store to the older sibling store.
4. Preserve bridge-file error semantics:
   - Transient errors (`db::is_sqlite_busy` or `pb::is_transient_io`) preserve the existing bridge file and return `None`.
   - Permanent errors (`!db::is_sqlite_busy` or `!pb::is_transient_io`) delete the stale bridge file and return `None`.

## 3. Shared Streaming Protobuf Primitives (`src/db.rs`)

1. Generalize `find_blob_field` into private `find_field_at(read_at: &mut impl FnMut(u64, &mut [u8]) -> Option<usize>, mut offset: u64, end: u64, target_field: u64, remaining_fields: &mut usize) -> Option<(u64, u64)>`.
2. Add `pub(crate) fn read_context_breakdown_at(read_at: &mut impl FnMut(u64, &mut [u8]) -> Option<usize>, start: u64, end: u64) -> Option<ContextBreakdown>`:
   - Find field `1` (`ChatModelMetadata`) inside `start..end` with header budget `BLOB_HEADER_LIMIT` (`16_384`).
   - Find field `9` (`ChatStartMetadata`) inside field `1` with the remaining budget.
   - Reject lengths above `CHAT_START_LIMIT` (`1_048_576`), read exact bytes via `read_at`, and pass them to private `decode_chat_start_metadata`.
   - Both SQLite `blob_open` (`src/db.rs`) and `.pb` latest `Trajectory.f3` (`src/pb.rs`) call `read_context_breakdown_at`.
3. Add `pub(crate) fn classify_step(step_type: u64, status: u64) -> Option<StepKind>` and share it across SQLite row mapping and `.pb` `Step` scanning.
4. Replace `decode_step_metadata` directly with `pub(crate) fn decode_step_metadata_into(mut blob: &[u8], metadata: &mut StepMetadata, fallback_usage: &mut [u64; 5]) -> Option<()>` so SQLite and `.pb` (including repeated proto3 `f5` merge) decode directly without a single-call wrapper or slice concatenation.
5. Reuse `pub(crate) const STEP_METADATA_LIMIT: usize = 1_048_576` in the SQLite `steps` query instead of duplicating the numeric literal.

## 4. AES-256-CTR Partial-Seek Reader, Errors, and Validation (`src/pb.rs`)

### Error Ownership and Windows Sharing Retry

Use standard `std::io::Result` with no custom error type, paired with `pub(crate) fn is_transient_io(error: &io::Error) -> bool` (mirroring `db::is_sqlite_busy`):

- `is_transient_io` returns `true` for `ErrorKind::WouldBlock`, `ErrorKind::Interrupted`, and Windows sharing violation (`raw_os_error() == Some(32)`), and `false` for all permanent errors (including `ErrorKind::InvalidData` and `ErrorKind::UnexpectedEof`).
- `open_pb_file(path: &Path) -> io::Result<Option<File>>` owns the single retry contract:
  - On `ErrorKind::NotFound`, return `Ok(None)` (file removed between `metadata` and `open`).
  - On Windows sharing violation (`raw_os_error() == Some(32)`), sleep `2 ms` and retry `File::open` once. Return the `io::Error` if still busy.
  - On `ErrorKind::Interrupted`, retry once.
  - Propagate all other `io::Error` values directly.
- `PbSource::read_at` propagates native `io::Error` directly. Protobuf and validation failures return `Err(io::Error::from(ErrorKind::InvalidData))`.
- **Short-circuit invariant**: Whenever any step returns `Err(err)` with `is_transient_io(&err)`, `pb::fold_session_steps` returns `Err(err)` immediately without stale-key re-extraction or plaintext fallback.

### Random-Access Decryption (`PbSource`)

`agy` writes encrypted `.pb` files as `[12-byte nonce][ciphertext][16-byte tag]` (`file_len >= 28`, `ciphertext_len = file_len - 28`).
Under NIST SP 800-38D with a 12-byte nonce:

- `J_0 = nonce || 0x00000001u32`.
- Ciphertext at offset `pos` (`0 <= pos < ciphertext_len`) decrypts with keystream block `counter = 2u32.checked_add(u32::try_from(pos / 16)?)?`, `Aes256Enc::encrypt_block(nonce || counter.to_be_bytes())`, XORed starting at `pos % 16`.

`PbSource` holds:

- `file: File`, `file_pos: u64`, `len: u64` (ciphertext length for `AesCtr` or file length for `Plain`), `base_offset: u64` (`12` for `AesCtr`, `0` for `Plain`), optional `(Aes256Enc, [u8; 12])`, and an internal `1 KiB` decrypted header buffer (`buf_start`, `buf_len`, `[u8; 1024]`).
- `PbSource::read_at(offset, dst)` uses portable `Seek` (only when `file_pos != target`) plus `Read`.
- For reads `>= 1024` bytes, `PbSource::read_at` reads and decrypts directly into `dst` without touching the `1 KiB` header cache.
- For smaller reads, `PbSource::read_at` refills the `1 KiB` buffer and loops across buffer boundaries until it fills `dst` completely up to `self.len`. It never returns a partial buffer-tail count before EOF.

### Zero-Byte Ciphertext Authentication (`file_len == 28`)

When `file_len == 28` (`ciphertext_len == 0`), GHASH over empty AAD and empty ciphertext equals `0^128`.
The exact GCM tag equals `Aes256Enc(key, nonce || 0x00000001)`.
Compare the computed 16-byte `J_0` block in constant time against file bytes `12..28`.
Accept as an empty trajectory only on an exact match. Reject on mismatch.

### Strict `Trajectory` and `Step` Wire Validation

1. Walk top-level fields from `0` to `end` with field limit `MAX_TRAJECTORY_FIELDS = 1_048_576`.
2. Reuse `db::decode_varint`. Reject invalid varints, `field_id == 0`, wire types outside `{0, 1, 2, 5}`, arithmetic overflow, and fields extending past `end`.
3. Require exact EOF alignment (`offset == end`).
4. Enforce `gemini_coder.Trajectory` schema wire types:
   - Fields `1, 2, 3, 5, 6, 7, 9, 10` require wire type `2`.
   - Fields `4, 8` require wire type `0`.
5. Validate `f1` (`trajectory_id`) and `f6` (`cascade_id`) when present: require `1..=256` bytes of printable UTF-8 with no NUL or ASCII control chars (`< 0x20` or `0x7f`).
6. Require at least one recognized `Trajectory` field (`f1`, `f2`, `f3`, `f6`, or `f7`) when `end > 0`.
7. For each `Trajectory.f2` (`Step`, `step_start..step_end`):
   - Walk every field header to `offset == step_end` (limit `MAX_STEP_FIELDS = 65_536`).
   - Require wire `0` on `f1` (`type`) and `f4` (`status`), and wire `2` on `f5` (`metadata`).
   - Reuse one `meta_spans: Vec<(u64, u64)>` and one `meta_buf: Vec<u8>` across the trajectory loop (clearing per step) so repeated `f5` spans incur zero per-step allocations and need no split inline/spill branch.
   - Skip all other step fields (including `f19`, `f20`, `f30`, `f98`, `f155`, `f6` `subtrajectory`, and `f159` `generic_step`) without reading their bytes.
   - After `offset == step_end`, classify via `db::classify_step(step_type, status)`. If relevant and total `f5` bytes `<= STEP_METADATA_LIMIT`, read each span into `meta_buf`, decode via `db::decode_step_metadata_into`, and finalize `fallback_usage` once. Emit `metadata: None` if absent, oversized, or metadata decode fails.
8. Record only `(last_gen_start, last_gen_len)` for `Trajectory.f3`. After top-level validation succeeds, always call `db::read_context_breakdown_at` on the last `f3` entry (if present), capturing any `PbSource` I/O error from the closure so transient read errors still propagate.

### Encrypted-First with Stale-Key Recovery and Plaintext Fallback

1. Open `.pb` through `open_pb_file` (returning `Ok(None)` on missing file or native `io::Error` on sharing violation).
2. Resolve the 32-byte key from `<user_short_hash>/agy-key.json` or local binary extraction.
3. If a key exists and `file_len >= 28`, run strict AES-CTR decode.
   - Return `Err(err)` immediately when `is_transient_io(&err)` is true.
   - If decryption fails with a non-transient error and the key came from cache, re-extract once directly from the binary. If the fresh key differs, update `agy-key.json` and retry AES-CTR decode once.
4. If encrypted decode failed permanently (or `file_len < 28` or no key was available), run strict plaintext `Trajectory` decode over `0..file_len`.
   - Accept `file_len == 0` as an empty plaintext trajectory.
   - Require all strict schema validation checks for `file_len > 0`.
5. If both paths fail permanently, return `Err(io::Error::from(ErrorKind::InvalidData))`.

## 5. Cross-Platform Local `agy` Binary Key Extraction (`src/pb.rs`)

### Executable Discovery

Check candidates in order using the first regular file:

1. Non-empty `AGY_BIN` environment variable.
2. `PATH` via `std::env::split_paths` for `agy` (Unix, checking executable bit `mode & 0o111 != 0`) or `agy.exe` (Windows).
3. OS default path:
   - Unix: `home.join(".local/bin/agy")`
   - Windows: `%LOCALAPPDATA%\agy\bin\agy.exe` (fallback `home.join("AppData\\Local\\agy\\bin\\agy.exe")`)

### Container Parsers

Each container parser rejects truncated binaries (verifying every file-backed section range `<= file_len`) and produces:

- `is_arm64: bool` (`true` -> quantum `4`, `false` -> AMD64 quantum `1`, no custom arch enum)
- `sections: Vec<(u64, u64, u64, bool)>` (`(va, file_offset, file_size, is_exec)`)
- `pclntab_file_offset: u64`, `pclntab_size: u64`
- `text_base: u64`

Container rules:

- **Mach-O 64-bit**: parse thin little-endian Mach-O (`0xfeedfacf`) and `LC_SEGMENT_64` sections. Locate `__TEXT,__lrodata_gopcln` (fallback `__gopclntab`). Use `__TEXT,__text` VA as `text_base`.
- **PE32+**: validate `MZ`, `PE\0\0`, machine (`0x8664` or `0xaa64`), optional header magic `0x20b`, `ImageBase`, and section raw bounds. Scan readable non-executable sections (`.rdata` first) in `1 MiB` chunks (72-byte overlap) for `[0xf1, 0xff, 0xff, 0xff, 0x00, 0x00, quantum, 0x08]` plus valid 72-byte header bounds. Use `ImageBase + .text.VirtualAddress` as `text_base`.
- **ELF 64-bit**: validate ELF64 LE header, machine (`62` AMD64 or `183` ARM64), section headers, and `.shstrtab`. Locate a validated `0xfffffff1` header in `.lrodata`, `.gopclntab`, or `.data.rel.ro.gopclntab`. For PIE (`ET_DYN`) with `.go.module`, scan `.rela.dyn` relative relocations (`R_X86_64_RELATIVE = 8`, `R_AARCH64_RELATIVE = 1027`) in `1 MiB` chunks to resolve `moduledata` (`+0` `pcHeader`, `+8` `funcnametab`, `+160` `minpc`, `+176` `text`), verify `pcHeader == pclntab_va`, and use relocated `text`. Fall back to `.text` `sh_addr` for non-PIE or missing `.go.module`.

### Shared Go `0xfffffff1` `pclntab` Lookup and Instruction Decoders

1. Validate the 72-byte `pcHeader` (`magic == 0xfffffff1`, `pad == 0`, `quantum`, `ptrsize == 8`, `nfunc > 0`, monotonic table offsets inside section bounds).
2. Scan `funcnametab` once for exact NUL-terminated names:
   - `google3/third_party/jetski/language_server/language_server.setUpTrajectorySaver`
   - `google3/third_party/jetski/cortex/proto_saver/proto_saver.WithEncryptionKey[go.shape.*uint8].func1`
3. Read `functab` (`nfunc * 8 + 4` bytes) and scan `_func` records in `1 MiB` chunks in one pass, cross-checking `functab` offsets to obtain `(setup_va, setup_len)` (capped at `64 KiB`) and `closure_va`.
4. Decode `setUpTrajectorySaver` bytes:
   - **ARM64**: match `ADRP + ADD` (key VA) -> `LDP q*, q*, [key_reg]` -> `STP q*, q*, [dst_reg]` -> `ADRP + ADD` resolving to `closure_va`.
   - **AMD64**: match RIP-relative `LEA` (`48 8d <modrm_rip> <disp32>`) -> four `MOVUPS` copy instructions (`+0` and `+16`) -> RIP-relative `LEA` whose target `va + 7 + i32(disp32)` equals `closure_va`.
5. Map `key_va..key_va+32` into a file-backed non-executable section and read 32 bytes.

## 6. Unified Cache Design (`<temp_dir>/agy-ccline/<user_short_hash>/`)

All temporary caches for one user live under `<temp_dir>/agy-ccline/<user_short_hash>/`, created by `crate::user_cache_dir(home, subdir: Option<&str>)`:

- `<user_short_hash>`: 8 lowercase hex characters from XOR-folded 64-bit FNV-1a (`(h ^ (h >> 32)) as u32` over `home` path bytes, or `"default"` when `home` is `None`).
- `user_cache_dir` validates every path component with `ensure_dir` (`agy-ccline/` `0o1777`, `<user_short_hash>/` `0o700`, optional `pr/` or `pb/` `0o700`), rejecting symlinks at every level.
- Inside `pb.rs`, resolve `user_root = crate::user_cache_dir(Some(home), None)` once per miss and derive both `agy-key.json` and `pb/` from it without repeating `temp_dir()` or `user_short_hash`.
- Write JSON cache files via `crate::write_json_atomic` (`create_new(true)`, mode `0o600` on Unix). In `pb.rs`, check `symlink_metadata` (`is_file()`) before reading `agy-key.json` or `pb/<safe_session_key>.json`. Keep `src/git.rs::read_record` unchanged inside `0o700` `pr/`.

File schemas (serialized directly via `serde_json::Value` with one shared private `file_fingerprint(&fs::Metadata)` helper and zero mirror cache structs):

1. **Raw-key cache (`<user_short_hash>/agy-key.json`)**:
   - `{ v: 1, path, fp: [size, mtime_secs, mtime_nanos, dev, ino], key_hex }` (`dev`/`ino` zero on non-Unix).
   - Reject missing, malformed, or mismatched fields (including invalid mtime or non-64-hex `key_hex`) as a cache miss.
   - A hit skips opening the `agy` binary completely.
2. **Parsed `.pb` step cache (`<user_short_hash>/pb/<safe_session_key>.json`)**:
   - Uses `safe_session_key` that `validate_session_id` produces. Stores full `.pb` `path` inside the JSON so colliding normalized keys (such as `"fixture-session"` vs `"fixture-!session"`) never share entries.
   - `{ v: 1, path, fp: [size, mtime_secs, mtime_nanos, dev, ino], steps, breakdown }`.
   - Each step entry encodes directly from `db::Step` as `[kind, null]` or `[kind, [t0, t1, t2], [u0, u1, u2, u3, u4]]`, preserving `Option<StepMetadata>` (`None` vs `Some` never flattened) without extra structs.
   - `breakdown` encodes directly from `Option<db::ContextBreakdown>` as `null` or `[estimated, max, [c0..c6]]`.
   - Reject any malformed or out-of-range cached field (`kind > 3`, wrong array lengths) as a cache miss.
   - On a hit, fold cached `db::Step` items directly into the caller's `fold` callback with live `now_ms`, returning `breakdown` only when `read_breakdown` is true.

## 7. Performance Benchmark Plan

Run isolated end-to-end benchmarks on the compiled `--release` binary (2 warmups plus 20 timed runs per case, recording `min`, `p50`, `p95`, `mean`, and peak RSS) in a temporary directory without mutating real user files or printing key bytes:

1. **Release binary size**: compare stripped `target/release/agy-ccline` bytes before and after adding `aes = "0.8"` and `src/pb.rs`.
2. **Local binary key extraction**: measure real macOS ARM64 `agy 1.5.23` cold key-cache miss vs warm `agy-key.json` hit.
3. **Encrypted `.pb` tiers**: generate synthetic AES-256-GCM `.pb` files at `~2 MiB`, `~34 MiB`, and `~437 MiB` and measure cold AES-256-CTR partial seek vs warm `pb/<safe_session_key>.json` hit.
4. **SQLite baseline**: measure matching synthetic `.db` sessions on the same host for direct latency and RSS comparison.

## 8. Trade-Offs, Risks, and Known Limits

- **CTR partial seeking vs GCM tag**: `PbSource` skips full-file GHASH verification on non-empty `.pb` files to keep large-file latency to milliseconds. It relies on strict protobuf schema validation plus exact `J_0` authentication for 28-byte files. `PbSource` intentionally skips bit flips inside unread `step_payload` bytes because the statusline never reads them.
- **Live TTFT on `.pb`**: `agy`'s `ProtoStore` triggers snapshots only on terminal step statuses (`3/4/5/6/7/12`) or `AppendGeneratorMetadata`, so status `8` (`GENERATING`) updates appear less often than in SQLite WAL.
- **Uninspected architecture pairings**: Real binaries verified Mach-O ARM64, PE32+ AMD64, and ELF64 PIE AMD64. Mach-O AMD64, ELF64 ARM64, and PE32+ ARM64 reuse the same orthogonal container and instruction decoders without dedicated host fixtures.
- **Future `agy` changes**: If a future `agy` build alters `setUpTrajectorySaver` codegen or removes the key, extraction returns a permanent error and removes stale bridge data rather than fabricating metrics.

## 9. Rollback Shape

All code changes stay inside `Cargo.toml`, `Cargo.lock`, `src/main.rs`, `src/db.rs`, `src/pb.rs`, `src/git.rs`, `tests/statusline.rs`, and `.trellis/spec/languages/rust.md`.
Revert task-owned source files via Git if verification fails.
Temporary caches live under `<temp_dir>/agy-ccline/<user_short_hash>/` and remain safe to discard.
