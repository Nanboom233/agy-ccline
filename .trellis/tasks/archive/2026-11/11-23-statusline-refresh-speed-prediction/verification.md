# Verification

## Code

| File | Lines before | Lines after | Comment lines |
| --- | ---: | ---: | ---: |
| `src/main.rs` | 749 | 343 | 30 |
| `src/db.rs` | 0 | 226 | 28 |
| `src/metrics.rs` | 0 | 138 | 20 |
| `tests/statusline.rs` | 1142 | 1105 | 6 |

- `Cargo.toml` and `Cargo.lock` are unchanged. No crate is added.
- Imports go one way: `main` to `db`, `main` to `metrics`, and `metrics` to `db`.
- The wrapper writes no file in `<ccline_dir>/state/` and no file in the temporary directory. It writes only `<ccline_dir>/bridge/<safe>.json`.
- Read-only audits checked logic, restored dropped `HEAD` contract comments, and removed two duplicate comment lines.

## Design changes during implementation

- On `SQLITE_BUSY` or `SQLITE_LOCKED`, the wrapper keeps the bridge. The renderer then shows the saved timing of the same session. The renderer has no input to hide it.
- The size limit of 1,048,576 bytes now bounds the selected metadata only. It does not drop the row. A checkpoint row with NULL status still resets the totals.

## Tests

| Platform | Integration tests | Unit tests | Result |
| --- | ---: | ---: | --- |
| macOS | 19 | 0 | Pass |
| Windows MSVC | 18 | 0 | Pass |
| WSL2 (musl binary) | 19 | 0 | Pass |

Windows has one fewer test. `tests/statusline.rs:504` has `#[cfg(unix)]`. It guards the child-exit test.

Lint and build checks passed without warnings:

- `cargo fmt --check`
- `cargo clippy --all-targets -- -D warnings`
- `cargo clippy --target x86_64-unknown-linux-musl --all-targets -- -D warnings`
- `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
- `cargo build --release`
- `cargo zigbuild --release --target x86_64-unknown-linux-musl`
- On Windows: `cargo fmt --check`, Clippy, tests, and the MSVC release build after `vcvars64.bat`.

## Installed binaries

| Platform | Release and installed SHA256 |
| --- | --- |
| macOS | `3c71087a6de74bfdef234a7c97bda5bae18a9e4fe827445fb12c9f149e81a3a7` |
| Windows | `91513a7f1adb2a367b0407bbbbad3fc7b7951ea56051c43e143795acf23d9c47` |
| WSL2 | `d0b877852a489a2d1709ac6bb36beaf615ea676931e6183d3ba83bcd6cf91800` |

## Benchmarks

Each run used the installed wrapper through the shell. Each run gave exit code 0, two status lines, and empty `stderr`. Each warm group has 10 runs.

| Platform | Shell | Cold ms | Warm min ms | Warm median ms | Warm max ms |
| --- | --- | ---: | ---: | ---: | ---: |
| macOS | `sh -c` | 1904.6 | 7.6 | 7.7 | 10.0 |
| Windows | `cmd /c` | 238.3 | 197.6 | 202.0 | 215.2 |
| WSL2 | `sh -c` | 28.6 | 3.6 | 4.0 | 31.5 |

- The Windows warm median is below the 300 ms limit.
- The WSL2 run used a temporary home with a read-only copy of one closed session database. The copy is deleted.
- Cold macOS and Windows runs include the first check of a new binary by the system. This happens once.

## Wrapper files

- No `state/agy` folder exists in any real home after installation.
- The old `state/agy` folders are in Trash (macOS) and in a backup folder (Windows). WSL2 had none.
- Scans of the temporary directory skipped unreadable folders. The result covers readable paths only. The code has no write to the temporary directory.
- The live macOS agy session wrote one `state/agy` file with the old binary before the new binary was installed. This was a false alarm. The new binary did not write it.

## Rollback

- macOS: restore `agy-ccline.bak-<timestamp>` in the same folder.
- Windows: restore `agy-ccline.exe.bak-<timestamp>` in the same folder.
- WSL2: restore `agy-ccline.bak-<timestamp>` in the same folder.
- Each platform keeps the old binary under a backup name with a timestamp.

## Open items

- `.trellis/spec/build/runtime-artifacts.md` adds live-executable replacement rules.
- No Git commit exists. The user must approve each commit.
