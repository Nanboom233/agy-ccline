<Research: cross-platform-contracts>
- **Query**: Upstream cross-platform contracts (Windows + Linux/WSL) for `CCometixLine v2.0.1` (`Haleclipse/CCometixLine`) and `agy` DB readers (`zoefix/agent-speed`, `farion1231/cc-switch`).
- **Scope**: external (upstream GitHub repositories & release metadata, plus local `agy` binary home-resolution check)
- **Date**: 2026-11-22

## Findings

### 1. `CCometixLine v2.0.1` (`Haleclipse/CCometixLine` tag `v2.0.1`)

#### Release Assets, Targets & SHA256 Digests
Source: GitHub Release `v2.0.1` (`https://api.github.com/repos/Haleclipse/CCometixLine/releases/tags/v2.0.1`) and `.github/workflows/release.yml:19-43,84-98,189-218`.

| Platform / Target | Release Asset | Binary Name | Size (B) | SHA256 Digest |
|---|---|---|---:|---|
| Windows (`x86_64-pc-windows-gnu`, cross-built on `ubuntu-latest` with `mingw-w64`; `ci.yml:48` also tests `windows-latest` MSVC) | `ccline-windows-x64.zip` | `ccline.exe` | 2,045,164 | `9e95185980a0268015e78d09c443ac848ef9753bb070c2ff43332b4340ad3741` |
| Windows `aarch64` | *(none built in v2.0.1)* | — | — | — |
| Linux x64 glibc (`x86_64-unknown-linux-gnu`) | `ccline-linux-x64.tar.gz` | `ccline` | 2,117,813 | `9d21bd6e93a1d74ead75a59e428f05266b4b472eb2bce5bcd92422d6cb205985` |
| Linux x64 musl (`x86_64-unknown-linux-musl`) | `ccline-linux-x64-static.tar.gz` | `ccline` | 2,184,307 | `80fa057640b77ff2eca5493779b12014b8d3acb79312a5eeba2031124921354a` |
| Linux arm64 glibc (`aarch64-unknown-linux-gnu`, `zigbuild`) | `ccline-linux-arm64.tar.gz` | `ccline` | 1,957,273 | `7d11331cf73db9d1a0017721601bdc27466120fd964531f117f797fe2c90fcc6` |
| Linux arm64 musl (`aarch64-unknown-linux-musl`, `zigbuild`) | `ccline-linux-arm64-static.tar.gz` | `ccline` | 1,965,479 | `4ee5e8408df4399ea57c8a4c1bf86c73f2e8d37c456a26b141a93239a7c6d80f` |
| macOS arm64 (`aarch64-apple-darwin`) | `ccline-macos-arm64.tar.gz` | `ccline` | 1,883,532 | `2e42e3bc5c0a3e5fb10ec9bfade9398511443c75738acb94d545df530e4cc76d` |
| macOS x64 (`x86_64-apple-darwin`) | `ccline-macos-x64.tar.gz` | `ccline` | 2,040,803 | `28e8b3be8b1e550e58f4a835d0c84fd6127d4becfeae5bf2ef5ab179d31d7667` |

- npm distribution (`release.yml:189-218`): publishes `@cometix/ccline-{win32-x64,linux-x64,linux-x64-musl,linux-arm64,linux-arm64-musl,darwin-x64,darwin-arm64}` (`ccline.exe` on `win32-x64`, `ccline` on Unix).

#### Home / Config / Bridge / State Directory Resolution
- **`src/paths.rs:7-15`** (`paths::home()`):
  ```rust
  if let Some(dir) = std::env::var_os("CCLINE_HOME").filter(|d| !d.is_empty()) {
      return PathBuf::from(dir);
  }
  dirs::home_dir().unwrap_or_default().join(".claude").join("ccline")
  ```
  - `Cargo.toml:20` uses `dirs = "6.0"`.
  - **Windows behavior of `dirs::home_dir()`**: calls Windows `SHGetKnownFolderPath(FOLDERID_Profile)` (ignores `HOME` and `USERPROFILE`!). Only `CCLINE_HOME` overrides `ccline`'s data directory on Windows when `HOME` / `USERPROFILE` differ (e.g., Git Bash / MSYS / tests).
  - **Linux behavior**: `dirs::home_dir()` reads `$HOME` (falling back to `getpwuid_r`).
- **Subdirectories & files**:
  - Config: `<ccline_home>/config.toml` (`src/paths.rs:17-19`)
  - Models: `<ccline_home>/models.toml` (`src/paths.rs:21-23`)
  - Presets: `<ccline_home>/presets` (`src/paths.rs:26-28`)
  - State: `<ccline_home>/state` (`src/paths.rs:30-32`)
  - Bridge: `<ccline_home>/bridge/<safe_name>.json` (`src/state/bridge.rs:119-125`; `safe_name` in `src/state/mod.rs:59-66` keeps ASCII alphanumeric, `-`, `_`, max 80 chars).
  - Claude settings lookup: `paths::claude_dir()` (`src/paths.rs:35-40`) honors `$CLAUDE_CONFIG_DIR` (if non-empty), else `dirs::home_dir()/.claude`.
- **Atomic writes & background spawn**:
  - `paths::write_atomic` (`src/paths.rs:44-53`): writes sibling `.tmp.<pid>` and calls `std::fs::rename` (note: on Windows Rust stdlib uses `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)`).
  - `state::spawn_detached` (`src/state/mod.rs:125-148`): Unix sets `cmd.process_group(0)`; Windows sets `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW` (`0x0800_0208`).
- **Binary name & `version` handling (`src/main.rs:54-89`, `src/statusline.rs:73-75`)**:
  - `ccline.exe` on Windows (`release.yml:95,195`), `ccline` on Unix.
  - Reads up to `MAX_INPUT_BYTES` from stdin, parses `Input`, skips `MIN_SUPPORTED` check when `input.cc_version()` is `None` (`statusline.rs:73`).

#### Terminal Width & `COLUMNS` Resolution
- **`src/statusline.rs:55-69`** (`statusline::budget`):
  - Resolves `width = config.layout.width.0.map(usize::from).or_else(crate::env::columns)?`.
  - Subtracts `2 * (FOOTER_PADDING + padding) + config.layout.reserve as usize` (`FOOTER_PADDING = 2`).
- **`src/env.rs:8-15`** (`crate::env::columns`):
  - Reads **only** `std::env::var("COLUMNS")` (trimmed, parsed as `usize > 0`) on **both** Windows and Linux.
  - Because `ccline` runs with piped stdin/stdout (`src/main.rs:56`), it never queries TTY ioctls or Windows Console APIs (`GetConsoleScreenBufferInfo`). Any wrapper (such as `agy-ccline`) must forward `terminal_width` via the `COLUMNS` environment variable on both platforms.

---

### 2. `agy` Storage Locations & Cross-Platform SQLite Rules (`zoefix/agent-speed` & `farion1231/cc-switch`)

#### `agy` Storage Paths on Windows & Linux
Sources: `zoefix/agent-speed` (`windows/src/AgentSpeed.Core/Antigravity/AntigravityPaths.cs:14-66`, `spec/METRICS.md:31,46,815-819`, `spec/research/antigravity.md:20-26,58-63`), `farion1231/cc-switch` (`src-tauri/src/agy_config.rs:30-53`, `src-tauri/src/session_manager/providers/agy.rs:21-49`, `src-tauri/src/config.rs:11-69`), and local `agy` binary (`UserHomeDir`, `antigravity-cli/settings.json`).

- **Default `agy` CLI root (`os.UserHomeDir()` + `.gemini/antigravity-cli`)**:
  - **Linux / macOS**: `$HOME/.gemini/antigravity-cli/` (`conversations/<uuid>.db`, `settings.json`).
  - **Windows**: `%USERPROFILE%\.gemini\antigravity-cli\` (`conversations\<uuid>.db`, `settings.json`).
  - Note: `agy` does **not** honor `GEMINI_CLI_HOME` (`spec/research/antigravity.md:26`), though `agy --gemini_dir=<dir>` (used by `cc-switch` custom key profiles under `<app_config_dir>/agy/<id>/antigravity-cli/`) relocates the store root (`agy_config.rs:9-12,45-53`).
  - Other Antigravity surfaces on all OSes: `<home>/.gemini/antigravity` (desktop app / IDE 1.x / extensions) and `<home>/.gemini/antigravity-ide` (IDE 2.x). `*-backup` folders are never read (`AntigravityPaths.cs:54-66`).
  - Windows-only extra discovery in `agent-speed`: `%USERPROFILE%\.t3\userdata\providers\antigravity\*\antigravity-acp` (`AntigravityPaths.cs:27-41`).
- **Windows / WSL caveats (`cc-switch/src-tauri/src/config.rs:11-68`)**:
  - Native Windows `agy` writes to `%USERPROFILE%\.gemini\antigravity-cli`; WSL2 `agy` writes to Linux `$HOME/.gemini/antigravity-cli`.
  - Windows tools reading SQLite DBs on `\\wsl$\...` or `\\wsl.localhost\...` UNC shares cannot acquire SQLite file locks (`config.rs:35-68`), and `dirs::home_dir()` on Windows ignores MSYS/Git-Bash `$HOME` (`config.rs:13-16`).

#### SQLite `file:` URI Formatting for `?immutable=1` on Windows & Linux
1. **`zoefix/agent-speed` Windows C# (`SqliteConnection.cs:198-224`) & Linux C++ (`sqlite.cpp:209-230`)**:
   - Normalize via `Path.GetFullPath(path).Replace('\\', '/')` (C#) or `std::filesystem::absolute(path)` (Linux C++).
   - Start with `"file:"`:
     - If normalized path does **not** start with `'/'` (e.g., `C:/Users/...`) -> append `"///"` -> `file:///C:/Users/...`
     - Else if path starts with `"//"` (UNC `//server/share/...`) -> append `"//"` -> `file:////server/share/...`
     - Else (Unix `/home/...`) -> append nothing -> `file:/home/...`
   - UTF-8 byte-by-byte percent-encoding: keep `[A-Za-z0-9/:._~-]` unescaped (preserving `:` in `C:`), percent-encode all other bytes as `%XX` uppercase hex (spaces, `#`, `?`, `%`, non-ASCII).
   - Append `?mode=ro&immutable=1` and open with `SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOMUTEX`.
   - **Closed-WAL rule (`SqliteReadOnly.cs:41-56`, `sqlite.cpp:201-252`, `spec/METRICS.md:398-403,830-833`)**: Never use `?immutable=1` if `-wal` exists; on Windows `winsqlite3` can otherwise create `-wal`/`-shm` even on `mode=ro` when DB header bytes `(18,19) == (2,2)` (WAL mode) and no `-wal` exists.

2. **`farion1231/cc-switch` Rust (`src-tauri/src/session_manager/providers/agy.rs:274-338`)**:
   - First tries `Connection::open_with_flags(path, SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX)` (`agy.rs:295-313`), probing `SELECT 1 FROM sqlite_master LIMIT 1` with `busy_timeout(Duration::ZERO)`.
   - Only falls back to `open_db_immutable` on `SQLITE_CANTOPEN` (14), and **refuses** `?immutable=1` if `has_nonempty_wal(path)` is true (`agy.rs:280-293,320-322`, checking both `path` and `path.canonicalize()`).
   - Formats the URI cross-platform using **`url::Url::from_file_path(&abs)`** (`Cargo.toml:77: url = "2.5"`):
     ```rust
     let abs = if path.is_absolute() { path.to_path_buf() } else { std::env::current_dir().ok()?.join(path) };
     let mut uri = url::Url::from_file_path(&abs).ok()?;
     uri.set_query(Some("immutable=1"));
     ```
     `url::Url::from_file_path` handles Windows drive letters (`C:\...` -> `file:///C:/...`), UNC shares, `\\?\` verbatim prefixes, and RFC-3986 percent-encoding automatically — unlike naive `format!("file:{uri_path}?immutable=1")`, which produces an invalid Windows URI (`file:C:\...` / `file:C:/...` instead of `file:///C:/...`).

#### `rusqlite` Configuration in `Cargo.toml`
- **`cc-switch/src-tauri/Cargo.toml:82`**:
  ```toml
  rusqlite = { version = "0.31", features = ["bundled", "backup", "hooks"] }
  ```
  - Enabling **`bundled`** compiles SQLite from embedded C source so Windows (where no system `sqlite3.lib`/DLL is installed) and Linux (heterogeneous distro `libsqlite3-dev` versions) build identically without external system SQLite dependencies. (Note: `bundled` requires a C compiler on the build host — MSVC `cl.exe` for `x86_64-pc-windows-msvc` or MinGW `gcc` for `x86_64-pc-windows-gnu`.)

---

## References
- [Haleclipse/CCometixLine `v2.0.1` `src/paths.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/paths.rs)
- [Haleclipse/CCometixLine `v2.0.1` `src/state/mod.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/state/mod.rs)
- [Haleclipse/CCometixLine `v2.0.1` `src/state/bridge.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/state/bridge.rs)
- [Haleclipse/CCometixLine `v2.0.1` `src/env.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/env.rs)
- [Haleclipse/CCometixLine `v2.0.1` `src/statusline.rs`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/statusline.rs)
- [Haleclipse/CCometixLine `v2.0.1` `.github/workflows/release.yml`](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/.github/workflows/release.yml)
- [Haleclipse/CCometixLine `v2.0.1` Release API](https://api.github.com/repos/Haleclipse/CCometixLine/releases/tags/v2.0.1)
- [zoefix/agent-speed `AntigravityPaths.cs`](https://raw.githubusercontent.com/zoefix/agent-speed/main/windows/src/AgentSpeed.Core/Antigravity/AntigravityPaths.cs)
- [zoefix/agent-speed `SqliteConnection.cs`](https://raw.githubusercontent.com/zoefix/agent-speed/main/windows/src/AgentSpeed.Core/IO/Sqlite/SqliteConnection.cs)
- [zoefix/agent-speed `sqlite.cpp`](https://raw.githubusercontent.com/zoefix/agent-speed/main/linux/core/src/sqlite.cpp)
- [farion1231/cc-switch `src-tauri/Cargo.toml`](https://raw.githubusercontent.com/farion1231/cc-switch/main/src-tauri/Cargo.toml)
- [farion1231/cc-switch `src-tauri/src/session_manager/providers/agy.rs`](https://raw.githubusercontent.com/farion1231/cc-switch/main/src-tauri/src/session_manager/providers/agy.rs)
- [farion1231/cc-switch `src-tauri/src/config.rs`](https://raw.githubusercontent.com/farion1231/cc-switch/main/src-tauri/src/config.rs)
- [farion1231/cc-switch `src-tauri/src/agy_config.rs`](https://raw.githubusercontent.com/farion1231/cc-switch/main/src-tauri/src/agy_config.rs)

## Caveats / Not Found
- `Haleclipse/CCometixLine v2.0.1` does **not** ship a Windows `aarch64` binary asset (`release.yml` only builds `x86_64-pc-windows-gnu` -> `ccline-windows-x64.zip`).
</Research: cross-platform-contracts>
