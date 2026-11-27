# Implementation

1. **Split modules and update tests**
   - Owner: local `hc` coding worker.
   - Paths: `src/main.rs`, `src/db.rs`, `src/metrics.rs`, `tests/statusline.rs`.
   - Apply `design.md`.
   - In `tests/statusline.rs`:
     - Change tests that read `state/agy/<safe>.json` to check command output and `bridge/<safe>.json`.
     - Remove tests that check only the old cache: the `chmod 000` fingerprint test and the unchanged-database cache test.
     - Add tests for TTFT at `status = 8`, no speed on the first turn, and the estimate from up to 3 earlier turns.
     - Add tests for no estimate after 10 minutes and for the 100 ms rule.
     - Add a Unix test with a fake `ccline` that prints two lines and leaves a background `sleep` that holds `stdout`. The command must return the lines in less than 1 s.
   - Pass condition: these commands pass.
     - `cargo fmt --check`
     - `cargo clippy --all-targets -- -D warnings`
     - `cargo clippy --target x86_64-unknown-linux-musl --all-targets -- -D warnings`
     - `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
     - `cargo test`
     - `cargo build --release`
     - `cargo zigbuild --release --target x86_64-unknown-linux-musl`

2. **Read-only review**
   - Owner: read-only subagent (`Model: "flash"`).
   - Check the code against `prd.md`, `design.md`, and `.trellis/spec/`. Check imports, error order, the reader wait, and build timestamps.
   - Pass condition: no open defects.

3. **Sync, test, and install on three platforms**
   - Owner: local and remote `hc` workers.
   - Copy sources without `._*` files. Check LF line endings and SHA256 values.
   - On Windows, run `vcvars64.bat`, then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `cargo build --release`. On WSL2, run the Linux test binary.
   - Back up the old binaries. Move old `state/agy` folders to Trash (macOS) or to a backup folder (Windows and WSL2). Install the new binaries.
   - Run 1 cold and 10 warm benchmarks through `sh -c` (macOS and WSL2) and `cmd /c` (Windows).
   - Pass condition: the `prd.md` acceptance criteria pass, and installed SHA256 values match the release builds.

4. **Final check**
   - Owner: chief coordinator and `trellis-check`.
   - Write metrics, line counts, test counts, and SHA256 values to `verification.md` without personal or host names.
   - Pass condition: `python3 -B ./.trellis/scripts/task.py validate .trellis/tasks/11-23-statusline-refresh-speed-prediction` passes.

## Rollback

- The new binary keeps no state. Rollback restores only the binary.
- macOS: restore the previous `agy-ccline` from Trash.
- Windows: restore the backup to `<windows-home>\.agents\statusline\agy-ccline.exe`.
- WSL2: restore the backup to `<wsl-home>/.agents/statusline/agy-ccline`.
