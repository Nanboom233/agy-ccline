# Design: Lean GitHub Release Workflow (`.github/workflows/build.yml`)

## 1. Structure (Matching `Nanboom233/Sub2API-Plugins`)

Keep one compact workflow file `.github/workflows/build.yml` (~125 lines, three minimal jobs):

- Top-level `permissions: contents: read` and `defaults.run.shell: bash`.
- Pinned verified actions: `actions/checkout@v7.0.1` (`persist-credentials: false`), `actions/cache@v6.1.0`, `actions/upload-artifact@v7.0.2` (`archive: false`), `actions/download-artifact@v8.0.2` (`merge-multiple: true`).
- Zero extra gates beyond `Sub2API-Plugins`: no smoke test, no `file` check, no `cargo fmt`, no `cargo doc`, no `cargo clippy`, no `Record Rust version` step, and no regex or defensive boilerplate.

## 2. Three Minimal Jobs

### Job 1: `prepare` (`runs-on: ubuntu-latest`)

Two steps:

1. `actions/checkout@v7.0.1` (`persist-credentials: false`).
2. `Prepare`: resolves `tag` (`push` -> `GITHUB_REF_NAME`; `workflow_dispatch` -> `INPUT_TAG` if non-empty else `v<Cargo.toml version>`; `pull_request` -> `v<Cargo.toml version>`), `source_sha` (`git rev-parse HEAD`), `should_release` (`push` or `INPUT_RELEASE == true`), and `matrix` JSON for the selected platforms.

### Job 2: `build` (`needs: prepare`, `strategy.fail-fast: false`, `runs-on: ${{ matrix.runner }}`)

Five targets:

| `platform` | `target` | `runner` | `ext` | `musl` | `native_test` |
| --- | --- | --- | --- | --- | --- |
| `linux-amd64` | `x86_64-unknown-linux-musl` | `ubuntu-latest` | `""` | `true` | `true` |
| `linux-arm64` | `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | `""` | `true` | `true` |
| `darwin-amd64` | `x86_64-apple-darwin` | `macos-15` | `""` | `false` | `false` |
| `darwin-arm64` | `aarch64-apple-darwin` | `macos-15` | `""` | `false` | `true` |
| `windows-amd64` | `x86_64-pc-windows-msvc` | `windows-latest` | `".exe"` | `false` | `true` |

Four steps:

1. `actions/checkout@v7.0.1` (`persist-credentials: false`).
2. `actions/cache@v6.1.0` caching `~/.cargo/registry/index`, `~/.cargo/registry/cache`, `~/.cargo/git/db`, and `target` keyed by `runner.os`, `matrix.target`, and `hashFiles('Cargo.lock')`.
3. `Test and build`:
   - If `matrix.musl`: install `musl-tools` and export `CC_${TARGET//-/_}=musl-gcc`.
   - `rustup target add "$TARGET"`.
   - If `matrix.native_test`: `env -u CCLINE_TEST_BIN cargo test --test statusline`.
   - `cargo build --release --locked --target "$TARGET"`.
   - Stage `dist/agy-ccline-${TAG}-${PLATFORM}${EXT}` and output `asset`.
4. `actions/upload-artifact@v7.0.2` (`path: ${{ steps.build.outputs.asset }}`, `archive: false`, `if-no-files-found: error`).

### Job 3: `release` (`needs: [prepare, build]`, `if: needs.prepare.outputs.should_release == 'true'`, `runs-on: ubuntu-latest`, `permissions: { contents: write }`)

Two steps:

1. `actions/download-artifact@v8.0.2` (`path: dist`, `merge-multiple: true`).
2. `Publish Release` (`GH_TOKEN: ${{ github.token }}`):
   - Collect `dist/agy-ccline-*`.
   - On `workflow_dispatch`: `gh release delete "$TAG" --cleanup-tag --yes 2>/dev/null || true`, then `gh release create "$TAG" "${assets[@]}" --target "$SOURCE_SHA" --title "agy-ccline $TAG" --generate-notes`.
   - On `push`: `gh release delete "$TAG" --yes 2>/dev/null || true`, then `gh release create "$TAG" "${assets[@]}" --verify-tag --title "agy-ccline $TAG" --generate-notes`.

## 3. Rollback

Removing or reverting `.github/workflows/build.yml` restores the repository with zero impact on runtime binaries or tests.
