# Research: Post-Implementation Real-Binary Smoke Test and Release Benchmarks

Date: 2026-12-04.
Host: macOS 27.0.1 ARM64 (`Minami-Mac`, Apple M6, 16 GiB RAM), `rustc 1.99.0 (b940084d7 2026-09-28)`, Apple clang `21.0.0`, Zig `0.17.1`.
Source: Authorized isolated benchmark run by worker `codex-pb-adapt` using compiled `target/release/agy-ccline` and read-only `/Users/minami/.local/bin/agy` (`234,095,040` bytes).
Security note: No real `agy` key bytes, key hashes, or real user conversations appear in this file, test output, or Trash. The runner overwrote the temporary `agy-key.json` file with `{}\n` before moving the temporary directory to Trash.

## Summary

The compiled `--release` binary passes end-to-end real-binary verification (AC9) and stays well below `agy`'s 5-second statusline timeout across all tested sizes (AC10):

- **Real `agy` key extraction (`234 MiB` macOS ARM64 Mach-O).** Cold key misses took `46.89 ms` E2E p50 (`4,992 KiB` peak RSS). Warm `agy-key.json` hits took `4.44 ms` E2E p50 (`2,336 KiB` peak RSS).
- **Encrypted `.pb` cold partial seek (warm `agy-key.json`, cleared `pb/` cache)**:
  - `2 MiB` (58 steps): `5.52 ms` E2E p50 (`2,384 KiB` peak RSS).
  - `34 MiB` (140 steps): `7.21 ms` E2E p50 (`2,464 KiB` peak RSS). The `1 KiB` header buffer runs nearly twice as fast as the `13.98 ms` `8 KiB` prototype.
  - `437 MiB` (24 steps): `5.22 ms` E2E p50 (`2,384 KiB` peak RSS), faster than the equivalent `437 MiB` SQLite `.db` baseline (`5.49 ms`).
- **Warm `.pb` step cache hit (`pb/<safe_session_key>.json`).** E2E p50 took `4.22` to `4.38 ms` (`2,368` to `2,464 KiB` peak RSS). That beats SQLite `.db` reads (`5.25` to `5.49 ms` E2E p50, `2,896 KiB` peak RSS).
- **Release binary size delta**: Stripped macOS ARM64 binary grew from `539,728` bytes (`HEAD`) to `589,424` bytes (`+49,696` bytes, `+9.21%`).
- **Linux static release cross-build**: `cargo zigbuild --release --offline --locked --target x86_64-unknown-linux-musl` passed in `13.18 s`. It produced a `1,830,912`-byte stripped static ELF binary.

## 1. Release Binary Size Delta

Both native macOS ARM64 artifacts used the same installed `rustc 1.99.0` toolchain, default `RUSTFLAGS`, and the repository `[profile.release]` (`opt-level = "s"`, `lto = true`, `codegen-units = 1`, `panic = "abort"`, `strip = true`). The baseline binary came from `git archive HEAD` built in an isolated directory.

| Artifact | Stripped file bytes | Mach-O `__TEXT,__text` bytes | `__TEXT` segment bytes |
| --- | ---: | ---: | ---: |
| Clean `HEAD` baseline | 539,728 | 393,348 | 491,520 |
| Current implementation | 589,424 | 425,956 | 540,672 |
| Delta | +49,696 (+9.21%) | +32,608 (+8.29%) | +49,152 (+10.00%) |

## 2. AC9 Real-Binary Smoke and Parity Results

The runner isolated `HOME`, `USERPROFILE`, `TMPDIR`, `TMP`, `TEMP`, and `PATH`. It pointed `AGY_BIN` at `/Users/minami/.local/bin/agy` and invoked `target/release/agy-ccline` with a native C stub. PyCryptodome encrypted synthetic `Trajectory` fixtures using the extracted key and fresh 12-byte nonces. An independent decrypt check authenticated each 16-byte AES-256-GCM tag (`nonce12 || ciphertext || tag16`) before timing.

| Fixture | Steps | Completed requests | `.pb` bytes | `.db` bytes | Child JSON parity | Bridge JSON parity | `pb/` cache bytes | Cache mode | Payload text absent |
| --- | ---: | ---: | ---: | ---: | --- | --- | ---: | --- | --- |
| `2 MiB` | 58 | 49 | 2,097,152 | 2,154,496 | PASS | PASS | 4,032 | `0600` | PASS |
| `34 MiB` | 140 | 118 | 35,651,584 | 35,721,216 | PASS | PASS | 9,407 | `0600` | PASS |
| `437 MiB` | 24 | 21 | 458,227,712 | 458,702,848 | PASS | PASS | 1,837 | `0600` | PASS |

Additional AC9 checks:

- The wrapper created `agy-key.json` under `<temp_dir>/agy-ccline/<user_short_hash>/agy-key.json` with mode `0600`, version `1`, valid 64-hex key, exact binary path, and exact metadata fingerprint.
- Cold `.pb` partial seeks, warm `.pb` cache hits, and SQLite `.db` runs produced identical JSON outputs. Parity held across `cost`, `prompt_cache`, `context_window`, and bridge payloads (`159,250 ms`, `383,500 ms`, `68,250 ms`).
- Valid 28-byte empty GCM file succeeded and wrote a `194`-byte `0600` `.pb` cache with zero steps.
- A 1-bit flip in the 28-byte empty GCM tag failed permanently, wrote no `.pb` cache, and removed a pre-existing bridge file.

## 3. AC10 Release Benchmark Matrix (2 Warmups + 20 Timed Runs)

Each timed run executed `/usr/bin/time -l target/release/agy-ccline <stub-ccline>` with a warm OS page cache and no `CAPTURE_PATH`. Wall time includes `/usr/bin/time`, wrapper startup, JSON enrichment, and native stub execution. Peak RSS reports the wrapper process maximum resident set size divided by `1,024`.

| Scenario | E2E min (ms) | E2E p50 (ms) | E2E p95 (ms) | E2E mean (ms) | Peak RSS p50 (KiB) | Peak RSS max (KiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `real agy` key-miss (`1 KiB` `.pb`) | 46.63 | 46.89 | 47.59 | 47.12 | 4,968 | 4,992 |
| `real agy` key-hit (`1 KiB` `.pb`) | 4.23 | 4.44 | 4.59 | 4.43 | 2,320 | 2,336 |
| `2 MiB` `.pb` partial seek (cold) | 5.29 | 5.52 | 5.70 | 5.52 | 2,368 | 2,384 |
| `2 MiB` `.pb` cache (hit) | 4.04 | 4.22 | 4.48 | 4.24 | 2,352 | 2,368 |
| `2 MiB` SQLite `.db` | 4.90 | 5.25 | 5.51 | 5.23 | 2,864 | 2,896 |
| `34 MiB` `.pb` partial seek (cold) | 6.77 | 7.21 | 7.43 | 7.19 | 2,432 | 2,464 |
| `34 MiB` `.pb` cache (hit) | 4.10 | 4.38 | 4.55 | 4.37 | 2,448 | 2,464 |
| `34 MiB` SQLite `.db` | 4.73 | 5.33 | 5.62 | 5.28 | 2,856 | 2,896 |
| `437 MiB` `.pb` partial seek (cold) | 4.74 | 5.22 | 5.30 | 5.17 | 2,368 | 2,384 |
| `437 MiB` `.pb` cache (hit) | 4.08 | 4.31 | 4.44 | 4.29 | 2,352 | 2,384 |
| `437 MiB` SQLite `.db` | 4.76 | 5.49 | 6.17 | 5.52 | 2,864 | 2,896 |

The `34 MiB` fixture contains 140 steps while the `437 MiB` fixture contains 24 steps. Cold partial-seek time tracks step-metadata work rather than total file size because the reader skips large `step_payload` fields by seeking.

## 4. Cleanup and Known Limits

- Operating-system filesystem pages stayed warm during timed runs, and `.pb`/`.db` payloads were synthetic.
- The Linux `x86_64-unknown-linux-musl` artifact compiled cleanly on macOS via `cargo-zigbuild`, and did not run on a Linux host in this pass.
- Before cleanup, the runner overwrote the isolated temporary `agy-key.json` file with `{}\n` and verified zero raw key bytes remained.
- Temporary workspace `/tmp/agy-ccline-post-bench-15706` moved via `/usr/bin/trash` to `/Users/minami/.Trash/agy-ccline-post-bench-15706` (`1,166,932 KiB`, ~`1.11 GiB`).
- Read-only `ls -la /tmp/agy-*` observed small pre-existing worker logs in `/tmp` (`agy-gate5..8.log`, `agy-hook.Hfu7rx`, `agy-insn-a.{o,s}`, `agy-test-baseline.log`, ~`35 KiB` total) and left them untouched.

## 5. Remote Windows Native Verification (`nanboom_laptop`, `x86_64-pc-windows-msvc`)

Host: Windows 11 Pro for Workstations 26H1 (build `10.0.28020.3292`), Intel Core i7-9750H (AMD64), `25,616,793,600` bytes RAM, `rustc 1.94.0 (4a4ef493e 2026-03-02)`, MSVC `vcvars64.bat` (VS 2026 `v18.10.2`), Python `3.14.0`, read-only `C:\Users\Nanboom233\AppData\Local\agy\bin\agy.exe` (`252,955,888` bytes, PE32+ AMD64).

### Native Build, Lint, and Test Suite

All three commands ran cleanly in an isolated source copy (`CCLINE_TEST_BIN` unset):

- `cargo clippy --all-targets --locked -- -D warnings`: PASS (`20.41 s`).
- `cargo test --locked --test statusline`: PASS (`84 passed`, `0 failed`, `0 ignored`, `15.39 s`, excluding 6 `#[cfg(unix)]` tests).
- `cargo build --release --locked`: PASS (`31.88 s`). It produced a `1,532,928`-byte stripped `x86_64-pc-windows-msvc` binary with bundled SQLite.

### Real Windows `agy.exe` Smoke and Sharing-Violation Checks

- Both executable discovery paths extracted the real 32-byte key from read-only `agy.exe`: explicit `AGY_BIN` and default `%LOCALAPPDATA%\agy\bin\agy.exe` discovery (`AGY_BIN` unset).
- Cold `.pb` partial seeks, warm `.pb` cache hits, and SQLite `.db` runs produced identical JSON for all three fixtures. The `pb/` caches measured `4,069`, `9,444`, and `1,874` bytes with zero payload text.
- The valid 28-byte empty GCM file succeeded and wrote a `231`-byte `.pb` cache with zero steps. A 1-bit tag flip failed permanently, wrote no `.pb` cache, and deleted a pre-existing bridge file.
- Holding an exclusive `CreateFileW` handle (`dwShareMode = 0`) on the active `.pb` file produced real Windows sharing violation error `32`. The wrapper exited `0`, forwarded stub output, omitted session metrics, and preserved the pre-existing bridge file byte for byte.

### Windows `--release` Benchmark Matrix (2 Warmups + 20 Timed Runs)

Each timed run measured `agy-ccline.exe` plus a native MSVC C stub (`stub-ccline.exe`) with warm OS page cache. Peak memory came from Win32 `GetProcessMemoryInfo` `PeakWorkingSetSize` divided by `1,024`.

| Scenario | E2E min (ms) | E2E p50 (ms) | E2E p95 (ms) | E2E mean (ms) | Peak WS p50 (KiB) | Peak WS max (KiB) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `real agy.exe` key-miss (`1 KiB` `.pb`) | 358.86 | 364.44 | 371.66 | 366.74 | 13,396 | 13,416 |
| `real agy.exe` key-hit (`1 KiB` `.pb`) | 109.59 | 111.49 | 115.26 | 112.27 | 12,916 | 12,948 |
| `2 MiB` `.pb` partial seek (cold) | 111.54 | 113.28 | 145.66 | 116.65 | 12,922 | 12,944 |
| `2 MiB` `.pb` cache (hit) | 107.34 | 108.25 | 112.28 | 109.28 | 12,896 | 12,908 |
| `2 MiB` SQLite `.db` | 107.57 | 109.73 | 133.36 | 112.54 | 13,568 | 13,584 |
| `34 MiB` `.pb` partial seek (cold) | 114.36 | 116.94 | 120.68 | 117.47 | 12,922 | 12,948 |
| `34 MiB` `.pb` cache (hit) | 107.19 | 110.08 | 135.50 | 114.18 | 12,896 | 12,912 |
| `34 MiB` SQLite `.db` | 108.44 | 110.55 | 143.96 | 114.13 | 13,568 | 13,580 |
| `437 MiB` `.pb` partial seek (cold) | 111.59 | 114.31 | 145.89 | 117.40 | 12,914 | 12,940 |
| `437 MiB` `.pb` cache (hit) | 108.24 | 109.53 | 112.04 | 109.81 | 12,896 | 12,916 |
| `437 MiB` SQLite `.db` | 107.71 | 109.82 | 121.55 | 112.09 | 13,568 | 13,580 |

### Remote Cleanup

- Before cleanup, the runner overwrote the temporary `agy-key.json` file with `{}\n` and verified zero real key bytes remained.
- The remote workspace moved to the Windows Recycle Bin (`C:\$Recycle.Bin\S-1-5-21-4144674277-3877988686-2872665318-1001\$R2W9PS3`, `1,866,952,474` logical file bytes including fixture hard-link entries).
- The local macOS staging directory moved via `/usr/bin/trash` to `/Users/minami/.Trash/agy-ccline-win-stage-remote1` (`476 KiB`).

## 6. Final Post-Refactor Verification (2026-12-05)

After splitting `src/metrics.rs` out of `src/main.rs`, removing redundant enums, adding diagnostic error messages, and tightening comments, the final code passed re-verification on all three platforms:

- **macOS ARM64 (`rustc 1.99.0`)**: All 6 Cargo gates passed (`cargo fmt --check`, `cargo doc -D warnings`, native and `x86_64-pc-windows-gnu` `cargo clippy -D warnings`, `90 passed / 0 failed / 0 ignored`, stripped release binary `589,424` bytes). Real `/Users/minami/.local/bin/agy` key extraction, `2 MiB` cold/warm `.pb` vs SQLite JSON parity, and 28-byte `J_0` checks passed.
- **Linux `x86_64-unknown-linux-musl`**: `cargo zigbuild --release --offline --locked` passed in `6.08 s` and produced a `1,835,072`-byte stripped static ELF binary.
- **Remote Windows AMD64 (`nanboom_laptop`, `x86_64-pc-windows-msvc`, `rustc 1.94.0`)**: Native `cargo clippy -D warnings`, `84 passed / 0 failed / 0 ignored`, and `cargo build --release --locked` (`1,538,048` bytes) passed. Explicit `AGY_BIN` discovery, default `%LOCALAPPDATA%\agy\bin\agy.exe` discovery, `2 MiB` `.pb` vs SQLite parity, 28-byte `J_0` checks, and real Windows `os error 32` sharing-violation bridge preservation all passed.
- **Sanitized cleanup**: Both runners overwrote temporary `agy-key.json` files with `{}\n` and verified them after recycling. Local macOS Trash received `agy-ccline-mac-final-20261205-1` (`119,176 KiB`) and `agy-ccline-win-final-stage-20261205-1` (`488 KiB`). Remote Windows Recycle Bin received `$RDC6JR4` (`420,747,180` logical file bytes).


