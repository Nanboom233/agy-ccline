# PRD: Add GitHub Release Workflow

## Goal

Add a lean GitHub Actions workflow (`.github/workflows/build.yml`) that tests, builds, and publishes standalone `agy-ccline` executables for five platforms, matching the style and simplicity of `Nanboom233/Sub2API-Plugins`.

## Scope

In scope:

- Add `.github/workflows/build.yml` named `Build and Release`.
- Trigger on `pull_request`, `push` of `v*` tags, and manual `workflow_dispatch`.
- Provide `workflow_dispatch` inputs for an optional release `tag`, five boolean platform toggles (all defaulting to `true`), and a boolean `release` toggle (defaulting to `false`).
- Build five target platforms: `linux-amd64` (musl static), `linux-arm64` (musl static), `darwin-amd64`, `darwin-arm64`, and `windows-amd64` (MSVC).
- Run offline `cargo test --test statusline` on native runners and `cargo build --release --locked --target <target>` for each selected platform.
- Upload flat, unarchived executables named `agy-ccline-<tag>-<platform>` (and `.exe` on Windows) using `archive: false`.
- Publish those flat executables directly to a GitHub Release with generated notes on `v*` tag pushes or `workflow_dispatch` with `release: true`, with no extra checksum file.

Out of scope:

- Smoke tests (`--help`), binary format checks (`file`), `cargo fmt`, `cargo doc`, `cargo clippy`, and extra validation boilerplate not present in `Sub2API-Plugins`.
- Editing Rust source code, test code, `Cargo.toml`, `Cargo.lock`, or `README.md`.
- Adding `windows-arm64`, `.tar.gz` or `.zip` archives, or `SHA256SUMS.txt`.
- Creating Git commits, tags, remote pushes, or triggering live GitHub Actions runs.

## Constraints

- Set top-level workflow permissions to `contents: read` and grant `contents: write` only on the `release` job.
- Check out repository code with `persist-credentials: false`.
- Pass all workflow inputs and dynamic contexts through step `env:` variables rather than interpolating them in `run:`.
- Keep all GitHub Actions pinned to verified current release tags.
- Preserve pushed Git tags (including signed tags) on `v*` tag pushes.

## Acceptance Criteria

1. `.github/workflows/build.yml` is concise (same scale as `Sub2API-Plugins`), parses as valid YAML, and passes `bash -n` on every `run:` block.
2. `pull_request` tests and builds all five platforms without publishing a GitHub Release.
3. `workflow_dispatch` defaults to all five platforms and `release: false`, resolves `v<Cargo.toml version>` when `tag` is empty, and publishes a GitHub Release only when `release: true`.
4. Pushing a `v*` tag builds all five platforms and publishes a GitHub Release against the pushed tag without deleting that tag.
5. Every built executable uses `agy-ccline-<tag>-<platform>[.exe]`, uploads unarchived (`archive: false`), and attaches directly to the GitHub Release without `SHA256SUMS.txt`.
6. Linux musl builds install `musl-tools` and compile bundled SQLite with `musl-gcc`.
7. No Rust source files, test files, `Cargo.toml`, or `Cargo.lock` change.
