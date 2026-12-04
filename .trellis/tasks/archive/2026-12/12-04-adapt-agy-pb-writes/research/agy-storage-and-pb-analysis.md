# Research: agy 1.5.20 vs 1.5.23 Session Storage and .pb Format

Date: 2026-12-04.
Source: Static binary inspection and read-only host inventory by worker `codex-pb-adapt`.
Applies to: macOS arm64 host with `/Users/minami/.local/bin/agy` (`1.5.23`) and backup `/Users/minami/.local/bin/agy.1796351340689168000.old` (`1.5.20`).

## Summary

Both `agy 1.5.20` and `agy 1.5.23` enable SQLite conversation storage by default.
The host CLI conversation directory contains 971 `.db` files and zero conversation `.pb` files.
All 212 compared storage functions match between `1.5.20` and `1.5.23` after address normalization.
The conversation `ProtoStore` passes an embedded 32-byte key to `DiskSaver`, which writes AES-256-GCM encrypted `.pb` files.
No real conversation `.pb` file exists on this host to validate runtime decryption or live flush timing.

## 1. Host Inventory and Binary Versions

| Item | Current binary | Previous binary |
| --- | --- | --- |
| Path | `/Users/minami/.local/bin/agy` | `/Users/minami/.local/bin/agy.1796351340689168000.old` |
| Version | `1.5.23` | `1.5.20` |
| Size in bytes | 234,095,040 | 229,837,584 |
| Modified time | `2026-12-04 10:29:17 +0800` | `2026-11-30 06:58` |

At the final host snapshot (`2026-12-04 02:47:16 UTC`), conversation directories under `~/.gemini/` held only SQLite files:

| Directory | `.db` count | `.db` size min / median / p95 / max (bytes) | `.pb` count |
| --- | ---: | --- | ---: |
| `antigravity-cli/conversations` | 971 | 393,216 / 2,752,512 / 34,340,864 / 458,653,696 | 0 |
| `antigravity/conversations` | 7 | 491,520 / 720,896 / 3,276,800 / 3,276,800 | 0 |
| `antigravity-backup/conversations` | 3 | 491,520 / 491,520 / 786,432 / 786,432 | 0 |
| `antigravity-ide/conversations` | 3 | 491,520 / 491,520 / 786,432 / 786,432 | 0 |

Active `agy 1.5.23` process (PID 10534) wrote the current session `44282273-68fa-49d6-9399-b741cb73e7ab` to `.db`, `.db-wal`, and `.db-shm` with no `.pb` file.
Other `.pb` files under `~/.gemini/` belong to `antigravity-cli/implicit` (100 files) and root summary caches (`jetbox_summaries_proto.pb`, `agyhub_summaries_proto.pb`).
Those files are not conversation trajectories.

## 2. Store Selection, Precedence, and 1.5.20 vs 1.5.23 Comparison

Symbol comparison across storage and trajectory packages shows zero added or removed functions in `trajectory_store` and `proto_saver`.
Normalized ARM64 instruction comparison across 212 shared storage, staging, saver, and directory functions found 212 exact matches.
Among 1,400 shared functions under `/cortex/trajectory/`, only four changed: `dbTrajectory.StepSize`, `stepCache.trackFullStepLocked`, and `transcriptLogDecorator.{AppendStep,SetStep}`.

Static initialization in `CreateLanguageServerAndServe` (`0x1031496d8` in `1.5.23`, `0x102fe1bf8` in `1.5.20`):

1. The caller passes a literal `true` (`x11 = 1`) to `trajectorystore.NewDefaultManager`.
2. `NewDefaultManager` always constructs `ProtoStore` and, when `x11 == 1`, constructs `SqliteStore`.
3. When SQLite opens cleanly, the manager sets store order to `[SqliteStore, ProtoStore]`.
4. If SQLite construction fails, the manager logs the error and uses `ProtoStore` only.
5. This path reads no environment variable, experiment flag, or `CascadeConfig.use_db_trajectory` field.

Same-ID lookup and write rules in `trajectorystore.Manager`:

- `RegisterTrajectories` lists stores in order and skips any ID already registered, so SQLite wins initial same-ID registration.
- `LoadUnsafe` loads from the registered store without retrying another store.
- For an unregistered ID, `LoadUnsafe` tests `Exists` in store order and registers the first match.
- No modification-time comparison occurs.
- `Manager.CreateTrajectory` creates in the first working store and registers it.
- The examined writer paths do not dual-write `.pb` and `.db`, do not delete the other format, and do not convert `.pb` to `.db`.
- `CascadeManager.SaveTrajectory` (called from `Server.processImportedTrajectories`) explicitly registers kind 0 (`ProtoStore`).

## 3. Protobuf Container, Encryption, and Write Lifecycle

`language_server.setUpTrajectorySaver` (`0x10313fac0` in `1.5.23`) configures the conversation `DiskSaver`:

1. It resolves `<AppDataDir>/conversations`.
2. It copies 32 bytes from embedded read-only binary data (`0x10313fc94`–`0x10313fca0`) into `WithEncryptionKey`.
3. It passes that key slice to `DiskSaver` at struct offset 64.
4. No user secret, keychain, key file, or server response supplies this key.

`proto_saver.DiskSaver.Save` (`0x102670c10` in `1.5.23`):

- It compares key length with 32 (`0x102670d6c`).
- When key length equals 32, it marshals one `gemini_coder.Trajectory` message and encrypts it with AES-256-GCM (12-byte random nonce, ciphertext, 16-byte tag, no AAD, no compression).
- When key length differs from 32, it writes one raw protobuf message with no framing or compression.
- It writes complete bytes to `<session_id>.<uuid>.tmp` (mode `0644`), then renames that temporary file to `<session_id>.pb`.
- On write or rename error, it removes the temporary file.

Snapshot trigger rules in `stagingDecorator` (`0x10173bb70`):

- `AppendStep.func1` and `SetStep.func1` return `true` only for step statuses `3` (`DONE`), `4` (`INVALID`), `5` (`CLEARED`), `6` (`CANCELED`), `7` (`ERROR`), and `12` (`INTERRUPTED`).
- Status `8` (`GENERATING`) mutates the step in memory but does not trigger a `.pb` snapshot on its own.
- `AppendGeneratorMetadata.func1` always returns `true`, so a metadata append can write a snapshot that includes a `GENERATING` step.
- `Stager.Watch` flushes immediately on channel notification or shutdown (10-second shutdown deadline) with no periodic timer, coalescing repeated pending writes for one ID.
- In contrast, `dbTrajectory.{AppendStep,SetStep}` writes every persistent step update to SQLite without the terminal-status filter.

## 4. Protobuf Schema and Statusline Contract

Embedded `FileDescriptorProto` records match between `1.5.20` and `1.5.23` for `Trajectory`, `CortexStepMetadata`, `ChatModelMetadata`, `ChatStartMetadata`, `ContextWindowMetadata`, `TokenBreakdown`, `TopLevelTokenGroup`, `RetryInfo`, and `ModelUsageStats`.
`Step` gained field `160` (`config`), and `CortexStepType` gained `141` (`CONFIG`).

Key `gemini_coder.Trajectory` wire paths:

- `Trajectory.f2` (wire 2, repeated): `gemini_coder.Step`
  - `Step.f1` (wire 0): `type` (`15` = planner response, `23` = checkpoint)
  - `Step.f4` (wire 0): `status` (`3` = `DONE`, `5` = `CLEARED`, `6` = `CANCELED`, `7` = `ERROR`, `8` = `GENERATING`)
  - `Step.f5` (wire 2): `metadata` (`CortexStepMetadata`, same wire tags `f1`/`f6`/`f7` timestamps, `f9` `ModelUsageStats`, `f28.f2` `RetryInfo.usage` as SQLite `steps.metadata`)
  - Large payload fields (such as `f19`, `f20`, `f30`, `f98`, `f155`) and nested trajectory fields (`f6` `subtrajectory`, `f159` `generic_step`) must be skipped to avoid overhead and double counting.
- `Trajectory.f3` (wire 2, repeated): `CortexStepGeneratorMetadata`
  - Path to context breakdown: `f3.f1.f9.f10` (`f1` = `estimated_tokens_used`, `f4` = `max_context_tokens`, `f3.f1` repeated `{ f2: category, f4: num_tokens }`).
  - Static inspection confirms `dbTrajectory` assigns `gen_metadata.idx` sequentially from slice index `0..len-1` and `protoTrajectory.AppendGeneratorMetadata` appends in order.
  - Thus the last valid `Trajectory.f3` element matches SQLite `ORDER BY idx DESC LIMIT 1` for the same logical snapshot.

`StatusLineData` stdin JSON fields and tags are identical in `1.5.20` and `1.5.23`.
`BuildStatusLineData` still populates `session_id`, `conversation_id`, `transcript_path`, `context_window`, `cost`, and `quota` identically.
CLI directory overrides are `--gemini_dir` and `--app_data_dir` (main CLI), `--gemini-dir` and `--app-data-dir` (ACP), and `ANTIGRAVITY_GEMINI_DIR` / `JETSKI_APP_DATA_DIR` (plugin CLI).

## 5. Known Limits and Open Risks

1. **No real conversation `.pb` fixture**: This host has zero conversation `.pb` files, so real file decryption, root-wrapper confirmation (`Trajectory` vs `Conversation`), file sizes, and live streaming TTFT latency remain unverified.
2. **Encryption and open-source repo boundary**: `agy`'s conversation `ProtoStore` encrypts `.pb` files with a proprietary 32-byte key embedded in `agy`. Embedding that key in a public MIT repository raises licensing, security, and maintenance risks.
3. **Dependency and performance impact**: `Cargo.toml` currently allows only `serde_json` and `rusqlite`. Supporting AES-256-GCM requires a cryptography crate and full-file authentication before or during decoding. Observed SQLite databases reach 458 MB and generator blobs reach 228 MB, so full-file decryption on each statusline tick can exceed latency budgets.
