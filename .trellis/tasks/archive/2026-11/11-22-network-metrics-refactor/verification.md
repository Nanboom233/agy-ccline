# Verification

## Build and Test Matrix

- `cargo fmt --check` passed on macOS and Windows.
- Clippy with `-D warnings` passed for macOS, Windows MSVC, Windows GNU, and Linux musl.
- The Windows MSVC Clippy check ran on Windows. The Linux musl check ran on macOS.
- The macOS tests passed: 17 tests, zero failures, and 1.03 seconds.
- The WSL `<wsl-distro>` tests passed: 17 tests, zero failures, and 0.48 seconds.
- The Windows MSVC tests passed: 16 tests, zero failures, and 7.97 seconds.
- The tests left no fixture directories in the checked temporary locations.
- The macOS and Windows MSVC release builds passed.
- macOS cross-compiled the Linux musl release and test binaries. WSL ran the test binary.

## Installed Artifacts and SHA256 Digests

| Target | Path | Bytes | SHA256 |
| --- | --- | ---: | --- |
| macOS `agy-ccline` | `<macos-home>/.agents/statusline/agy-ccline` | 438,832 | `3ac57c5035be43b6ae63056f330170ae19984dc86784fa2f8801167d577a46ed` |
| Linux release build | `scratch/linux-dist/agy-ccline` | 1,637,120 | `4687c015b1e5d15b5c27c9496f3d3163afaa2bfac6466999cd62c56b86902b1b` |
| Linux test build | `scratch/linux-dist/statusline-tests` | 17,719,016 | `5d21cba0ef88fc583fcec661216b630eb42858ec8b14162468793303de067113` |
| Windows `agy-ccline.exe` | `<windows-home>\.agents\statusline\agy-ccline.exe` | 1,352,192 | `f5ebe6b88c7148e8c382709d54fa573a492b36eeed2418933e811c5de75f79a6` |
| WSL Linux `agy-ccline` | `<wsl-home>/.agents/statusline/agy-ccline` | 1,637,120 | `4687c015b1e5d15b5c27c9496f3d3163afaa2bfac6466999cd62c56b86902b1b` |
| Windows `ccline.exe` `2.0.1` | `<windows-home>\.claude\ccline\ccline.exe` | 4,673,024 | `d785c741f0fbc7e21b0d12ca8bd42b297a61e986fa2f7be2c9e5b65aa16f9eb6` |
| WSL Linux `ccline` `2.0.1` | `<wsl-home>/.claude/ccline/ccline` | 5,104,864 | `87feb152f8ac383bed770adba41d99f7febc877a1c275f2636a6a21c1cab566b` |
| WSL Linux `agy` `1.5.14` | `<wsl-home>/.local/bin/agy` | 273,240,776 | `37873b8062391b6202a3d3199ec012abc9e53aab720d26cd65699441497d8c94` |
| Shared `config.toml` | `<ccline_dir>/config.toml` | 565 | `f5c61eb1175b849e0b7ee08cd64d9e681839d161efed41b542117b9e94f27ddf` |

The installed macOS binary matched the release build with `cmp` and SHA256.
The Windows and WSL binaries matched their release builds by SHA256.
The three installed configuration files had the same SHA256.
The macOS prior executable is in Trash.
Windows keeps its original backups in `backup-v1.1.2` and `agy-ccline.exe.bak-v1`.

## Latency Benchmarks (1 Cold + 10 Warm Runs)

| Platform | Cold Run | Warm Min | Warm Median | Warm Max |
| --- | ---: | ---: | ---: | ---: |
| macOS (`session-a`, 636 requests) | 51.78 ms | 5.10 ms | 5.61 ms | 7.73 ms |
| WSL `<wsl-distro>` (`session-b`, 78 requests) | 16.18 ms | 3.44 ms | 3.94 ms | 4.65 ms |
| Windows `10.0.28020.0` (`session-b`, 78 requests) | 646.44 ms | 318.89 ms | 362.57 ms | 415.49 ms |

Each platform used one cold run and ten warm runs in an isolated home.
Each run returned empty stderr.

## Live and Closed-WAL SQLite Checks

The macOS live run returned two status lines and empty stderr.
Its bridge contains `context` and `turn`.
The macOS benchmark used a read-only snapshot of session `00000000-0000-4000-8000-000000000001`.
The isolated run rendered:

```text
 Gemini 4 Carbon (High) | 󰉋 <workspace> |  274k/1M · 9.7M used |  95% hit · 2h ago missed 496k
 11s | 󰓅 314 tok/s | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 76% · 06:29 ⇡12% | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 91% · Sat 16:51 ⇡70%
```

The Windows and WSL checks used a closed-WAL copy of session `00000000-0000-4000-8000-000000000002`.
An independent read-only SQLite calculation matched both state files and bridges.
It found 78 requests, 436,831 uncached input tokens, 7,225,313 cached input tokens, and 44,852 output tokens.
It found two cache misses. The latest miss lost 119,894 prefix tokens.
The latest turn had 3,420 ms TTFT, 3,508 ms duration, and 195 output tokens.
Its decode rate was 2,215.91 output tokens per second. Session usage was 481,683 tokens.
The isolated runs returned empty stderr and created no `.db-wal` or `.db-shm` files.

The WSL run rendered:

```text
 Gemini Fixture | 󰉋 <workspace> |  131k/1M · 482k used |  94% hit · 48d ago missed 120k
 3.4s | 󰓅 2216 tok/s | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 25% · 05:06 ⇣65% | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 50% · Tue 04:36 ⇣36%
```

The Windows run rendered:

```text
 Gemini Fixture | 󰉋 <workspace> |  131k/1M · 482k used |  94% hit · 48d ago missed 120k
 3.4s | 󰓅 2216 tok/s | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 25% · 05:13 ⇣65% | 󰔠 ▀▀▀▀▀▀▀▀▀▀ 50% · Tue 04:43 ⇣36%
```

The Windows default-home run used no `CCLINE_HOME` and returned two lines with empty stderr.
Its bridge contains `context` and `turn`. It created no database sidecars.
Claude Code `2.1.258` checks on all three systems showed `80% hit` and a valid countdown.

## Known Limits

- If the parent environment sets `CCLINE_HOME`, `ccline` uses that directory.
  `agy-ccline` writes bridge and state data under `<home>/.claude/ccline`.
  The separate paths can prevent `ccline` from reading the bridge data.
- Windows denied deletion of `<windows-home>\.agents\statusline\agy-ccline.prev.exe`.
  The prior executable remains at that path. The installed executable passed the checks.
- If a WAL becomes nonempty after inspection, an immutable read can miss a committed row on that refresh.
  The next refresh normally detects the changed file fingerprint.
- If the WAL is absent, immutable mode can read pre-commit rows from a locked rollback-mode database.
- The inspected Antigravity conversation databases use WAL mode (`[2, 2]`).
- WSL `<wsl-home>/.local/bin/agy` needs one interactive OAuth login and a `PATH` entry in `~/.bashrc`.
- `agy` applies a 300 ms `StatusLineRunner` refresh throttle.

## Final Line Counts

| File | Lines |
| --- | ---: |
| `Cargo.toml` | 20 |
| `Cargo.lock` | 268 |
| `.gitignore` | 5 |
| `src/main.rs` | 749 |
| `tests/statusline.rs` | 1,142 |
| `config.toml` | 19 |
| `prd.md` | 42 |
| `design.md` | 67 |
| `implement.md` | 19 |
| `verification.md` | 111 |
