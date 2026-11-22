# Windows and WSL Environment Probe

## Scope

This document records the read-only pre-deployment probe on a remote Windows host and macOS.
See `../verification.md` for the installed `ccline v2.0.1`, `agy-ccline`, `zig`, and `cargo-zigbuild` versions.
The probe used read-only commands on the remote Windows host.
The probe did not access the excluded remote terminal.
It did not change, install, build, or delete files on either host.

## Native Windows

The host reports Windows `10.0.28020.0` on a 64-bit system.
The host exposes multiple local drives.
PowerShell reports version `5.1.28000.3292`.
The default command shell is `<windows-system-dir>\cmd.exe`.
The user profile is `<windows-home>`.
`APPDATA` is `<windows-home>\AppData\Roaming`.
`LOCALAPPDATA` is `<windows-home>\AppData\Local`.

The `agy.exe` path is `<windows-home>\AppData\Local\agy\bin\agy.exe`.
`agy --version` reports `1.5.14`.
The status line setting is:

```json
{
  "type": "command",
  "command": "<windows-home>/.agents/statusline/agy-ccline.exe"
}
```

The native conversation directory is `<windows-home>\.gemini\antigravity-cli\conversations`.
It contains 7 `.db` files.
The two largest sample files are 2,621,440 and 2,260,992 bytes.
Both sample SQLite headers contain bytes `2, 2, 0` at offsets 18 through 20.
The probe found no `.db-wal` files.

The inspected `agy.exe` contains the `ExpandHome` symbol.
It contains four `cmd /c` strings and many `powershell` strings.
An embedded command hook contract describes how to run commands.
Unix commands use `sh -c`. Windows commands use `cmd /c`.
The hook expands `~` to the home directory.
The active status line uses a command setting.
The contract supports direct execution through `cmd /c` with Windows path expansion.
The probe did not execute the status line command.

The Windows ccline directory is `<windows-home>\.claude\ccline`.
`ccline.exe --version` reports `ccline 1.1.2`.
Its configuration uses the plain style and the separator ` | `.
The Windows status line directory contains `agy-ccline.exe` with size 260,608 bytes.

The Windows Rust toolchain reports:

```text
rustc 1.94.0 (4a4ef493e 2026-03-02)
cargo 1.94.0 (85eff7c80 2026-01-15)
host: x86_64-pc-windows-msvc
```

`rustup toolchain list` reports `stable-x86_64-pc-windows-gnu` and active `stable-x86_64-pc-windows-msvc`.
Installed Rust targets include Android targets and `x86_64-pc-windows-msvc`.
The probe found no Cargo config file in `%USERPROFILE%\.cargo`.

`vswhere.exe` is at `<program-files-x86>\Microsoft Visual Studio\Installer\vswhere.exe`.
It reports Visual Studio Community `18.10.12217.157` at `<vs-install-dir>`.
The instance metadata marks `isComplete: false`, so default `vswhere` queries skip it.
`<vs-install-dir>\VC\Auxiliary\Build\vcvars64.bat` initializes the full x64 MSVC environment.
It prepends `<vs-install-dir>\VC\Tools\MSVC\14.51.36231\bin\Hostx64\x64` to `PATH`.
That directory contains `cl.exe`, `link.exe`, `lib.exe`, and `nmake.exe`.
It comes before `<program-files>\coreutils\bin\link.exe`.
The batch file sets `INCLUDE` and `LIB` for Windows SDK `10.0.26100.0` under `<windows-sdk-dir>`.

The remote worker found these tools across multiple local drives:

- LLVM at `<program-files>\LLVM\bin` and `<vs-install-dir>\VC\Tools\Llvm\x64\bin\clang-cl.exe`.
- The LLVM directory contains `clang.exe`, `clang-cl.exe`, and `lld-link.exe`.
- MinGW GCC `15.2.0` at `<clion-dir>\bin\mingw\bin\x86_64-w64-mingw32-gcc.exe` and Rust self-contained GNU GCC.
- Windows SDK `winsqlite3.lib` at `<windows-sdk-dir>\Lib\{10.0.19041.0,10.0.22621.0,10.0.26100.0}\um\x64\winsqlite3.lib`.
- Conda `sqlite3.lib` at `<conda-dir>\Library\lib\sqlite3.lib`.
- `vcpkg` at `<vcpkg-dir>\vcpkg.exe`. The `<vcpkg-dir>\installed\x64-windows` directory has no `sqlite3`.

Verified native Windows Rust build command:

```text
cmd.exe /d /c "call \"<vs-install-dir>\VC\Auxiliary\Build\vcvars64.bat\" && cargo build --release && cargo test"
```

`rusqlite 0.32.1` provides no `winsqlite3` feature.
On non-macOS targets, `features = ["bundled"]` compiles embedded SQLite `3.46.0` with MSVC `cl.exe`.
The build sets `-DSQLITE_USE_URI`.

## WSL

`wsl.exe -l -v` reports these distributions:

| Distribution | State | Version |
| --- | --- | ---: |
| `<wsl-distro>` | Running and default | 2 |
| `docker-desktop` | Stopped | 2 |

The default Debian-based WSL2 distribution reports version `2026.1`.
The kernel is `Linux 5.15.146.1-microsoft-standard-WSL2`.
The architecture is `x86_64`.
The user is `<user>`.
The home directory is `<wsl-home>`.
The home and root filesystems report `ext2/ext3` through WSL `stat`.
The mounted Windows filesystem at `/mnt/c` reports `v9fs`.

The `<wsl-distro>` login `PATH` starts with `<wsl-home>/.local/bin`.
It also imports Windows paths, including `/mnt/c/Users/<user>/.cargo/bin`.
The distribution has no native `agy`, `rustc`, or `cargo` executable.
The deep search found only `/usr/share/vim/vim91/autoload/cargo` from Vim and the `antigravity.py` module from Python.
The WSL Antigravity settings file and conversation directory do not exist.
No WSL conversation database is available.

The `<wsl-distro>` login resolves `ccline` to `/mnt/c/Users/<user>/AppData/Roaming/npm/ccline`.
This path is a Windows npm wrapper, not a native WSL ccline binary.
The distribution has no native ccline configuration or status line directory.
`cc` is `/usr/bin/cc` and `gcc` is `/usr/bin/gcc`.
Both report Debian `14.3.0-12`.
`pkg-config` is `/usr/bin/pkg-config` and returned no SQLite library flags.
`/usr/include/sqlite3.h` is absent.
The WSL runtime has `/usr/lib/x86_64-linux-gnu/libsqlite3.so.0`.
The unversioned development link `/usr/lib/x86_64-linux-gnu/libsqlite3.so` is absent.

The `docker-desktop` distribution runs as root with a minimal system `PATH`.
It has no `agy`, `ccline`, `rustc`, or `cargo` result in the deep search.

## Local macOS Cross-Compile Tools

The active Rust toolchain is `stable-aarch64-apple-darwin`.
The only installed Rust target is `aarch64-apple-darwin`.
No Cargo config file exists at `~/.cargo/config.toml` or `~/.cargo/config`.

At probe time, Homebrew had `docker`, `docker-buildx`, `docker-compose`, and `mingw-w64`.
The MinGW compiler path was `/opt/homebrew/bin/x86_64-w64-mingw32-gcc`.
The host had Docker at `/Applications/Docker.app`. The Docker daemon was stopped.
At probe time, macOS did not have `zig` or `cargo-zigbuild`.
These tools and the Rust target `x86_64-unknown-linux-musl` support static Linux x86_64 cross-compilation on macOS.
The Linux build uses `rusqlite` with `bundled` and does not need a Linux VM.

## Build Consequences

The remote Windows host builds and tests natively with `vcvars64.bat` and the `x86_64-pc-windows-msvc` target.
The Windows build uses `rusqlite` with `bundled`.
macOS cross-compiles Linux with `cargo zigbuild`, the `x86_64-unknown-linux-musl` target, and `rusqlite` with `bundled`.
WSL `<wsl-distro>` on the remote Windows host runs Linux integration tests and deployment checks.
macOS keeps system `libsqlite3` (`rusqlite` without `bundled`).
