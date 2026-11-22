# Implementation

1. The implementation owner updates `Cargo.toml`, `Cargo.lock`, `src/main.rs`, and `tests/statusline.rs`.
The acceptance condition is one production file without test hooks and isolated cross-platform tests.
2. The implementation owner installs `zig`, `cargo-zigbuild`, and the `x86_64-unknown-linux-musl` target on macOS.
The implementation owner builds macOS and Linux artifacts and installs `<macos-home>/.agents/statusline/agy-ccline`.
The acceptance condition is zero warnings or test failures and an identical installed macOS binary.
3. The remote worker backs up Windows `ccline 1.1.2` and `agy-ccline.exe`.
The remote worker installs `ccline v2.0.1`, `config.toml`, and `agy-ccline` on Windows and WSL `<wsl-distro>`.
The remote worker runs native Windows MSVC builds, integration tests, and SQLite comparisons on both targets.
The acceptance condition is zero test failures, identical SHA256 digests, and identical SQLite telemetry with empty stderr.
4. The read-only auditor checks contracts, bloat, WAL safety, and timestamps, and the coordinator updates `verification.md`.
The acceptance condition is zero open defects and a valid task check from `task.py validate`.

## Rollback

- macOS: restore `<macos-home>/.agents/statusline/agy-ccline` from Trash and `<macos-home>/.claude/ccline/backup-v1.1.2/config.toml`.
- Windows: restore `<windows-home>\.claude\ccline\backup-v1.1.2\{ccline.exe,config.toml}` and `<windows-home>\.agents\statusline\agy-ccline.exe.bak-v1`.
- WSL: remove `<wsl-home>/.agents/statusline/agy-ccline`, `<wsl-home>/.claude/ccline`, and `<wsl-home>/.gemini/antigravity-cli/settings.json`.
