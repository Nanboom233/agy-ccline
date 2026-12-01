# Research: GitHub Actions Versions and Hosted Runners (December 2026)

Date: December 1, 2026.

## Verified Official Actions

Verified via `grok-search` and direct `tavily_extract` of raw `action.yml` manifests:

- `actions/checkout@v7.0.1` (used in `Nanboom233/Sub2API-Plugins`)
- `actions/cache@v6.1.0` (`actions/cache/restore@v6.1.0` / `actions/cache/save@v6.1.0` used in `Nanboom233/Sub2API-Plugins`)
- `actions/upload-artifact@v7.0.2` (raw `https://raw.githubusercontent.com/actions/upload-artifact/main/action.yml`):
  - Supports native `archive: false` input (Node 24 runtime, released 2026).
  - Uploads a single file as-is without zip wrapping; uses the filename as the artifact name and ignores the `name` input.
- `actions/download-artifact@v8.0.2` (raw `https://raw.githubusercontent.com/actions/download-artifact/main/action.yml`):
  - Auto-detects unarchived single-file artifacts and downloads them directly without unzipping.
  - `merge-multiple: true` places all downloaded files into one flat directory (`path: dist`).
  - `digest-mismatch` defaults to `error`, verifying SHA-256 integrity on download.

## Verified GitHub-Hosted Standard Runners (December 2026)

Verified via `grok-search` against `actions/runner-images` and GitHub Changelog:

- `ubuntu-latest`: Ubuntu 26.04 x86_64 (preinstalled Rust/Cargo/rustup, GCC; install `musl-tools` for `x86_64-unknown-linux-musl`).
- `ubuntu-24.04-arm`: Ubuntu 24.04 LTS ARM64 standard runner (available in both public and private repositories since January 2026; preinstalled Rust/Cargo/rustup; install `musl-tools` for native `aarch64-unknown-linux-musl`).
- `macos-15`: macOS 15 Sequoia ARM64 (Apple Silicon, Xcode SDK with universal macOS libraries supporting both `aarch64-apple-darwin` and `x86_64-apple-darwin`; `macos-14` retired November 2, 2026; `macos-latest` points to macOS 26 Tahoe).
- `windows-latest`: Windows Server 2025 x64 (preinstalled MSVC toolchain and Rust/Cargo/rustup for `x86_64-pc-windows-msvc`).

## Security Note on GitHub Actions Expressions

- Never interpolate untrusted inputs such as `${{ inputs.tag }}` or `${{ github.ref_name }}` directly inside `run:` shell scripts.
- Pass all workflow inputs and context strings through step `env:` variables and quote them (`"$TAG_INPUT"`) in bash.
