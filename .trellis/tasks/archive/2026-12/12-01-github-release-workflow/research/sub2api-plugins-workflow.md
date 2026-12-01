# Research: Reference Workflow in `Nanboom233/Sub2API-Plugins`

Date: December 1, 2026.

## Verified Primary Source

- Repository: `https://github.com/Nanboom233/Sub2API-Plugins`
- Workflow file: `https://github.com/Nanboom233/Sub2API-Plugins/blob/main/.github/workflows/build.yml`
- Raw file verified via `grok-search` and `tavily_extract`: `https://raw.githubusercontent.com/Nanboom233/Sub2API-Plugins/main/.github/workflows/build.yml`

## Observed Conventions

1. **Single combined workflow**: `.github/workflows/build.yml` named `Build and Release` (no separate `release.yml`).
2. **Triggers**:
   - `pull_request:` builds and tests without publishing a release.
   - `workflow_dispatch:` exposes:
     - version tag string input (`upstream_tag`)
     - five boolean platform toggles (`linux_amd64`, `linux_arm64`, `darwin_amd64`, `darwin_arm64`, `windows_amd64`, all `default: true`)
     - explicit release toggle (`release`, boolean, `default: false`)
   - Push to `main` does not publish a release.
3. **Permissions and checkout security**:
   - Top-level `permissions: contents: read`.
   - Job-level `permissions: contents: write` only where release publishing occurs.
   - `actions/checkout` with `persist-credentials: false`.
   - `defaults.run.shell: bash`.
4. **Action versions pinned in reference (December 2026)**:
   - `actions/checkout@v7.0.1`
   - `actions/cache/restore@v6.1.0` and `actions/cache/save@v6.1.0`
   - `actions/github-script@v9.0.0` with `@actions/artifact@6.3.1` (`skipArchive: true` to upload raw executables without extra zip wrapping)
5. **Artifacts and naming**:
   - Five target slugs: `linux-amd64`, `linux-arm64`, `darwin-amd64`, `darwin-arm64`, `windows-amd64`.
   - Flat raw executables named `<name>-<tag>-<platform>[.exe]` (no archive wrapper, no separate checksum file).
6. **Release publication**:
   - Runs only when `github.event_name == 'workflow_dispatch' && inputs.release`.
   - Uses `gh` CLI with `GH_TOKEN: ${{ github.token }}`.
   - Deletes any pre-existing release/tag of the same name (`gh release delete "$TAG" --cleanup-tag --yes 2>/dev/null || true`) before creating a fresh release with `--target "$SOURCE_SHA"`, explicit `--title`, and `--generate-notes`.

## Key Rust vs Go Adaptation Constraint for `agy-ccline`

- `Sub2API-Plugins` cross-compiles Go binaries for all five platforms on a single `ubuntu-latest` runner.
- `agy-ccline` links macOS system SQLite on `cfg(target_os = "macos")` (`rusqlite` without `bundled`) and compiles bundled C `sqlite3` on Linux and Windows (`rusqlite` with `bundled`).
- Therefore, `agy-ccline` needs native OS runners per OS family (Linux for `linux-amd64` / `linux-arm64` musl static binaries, macOS for `darwin-arm64` / `darwin-amd64`, Windows for `windows-amd64` MSVC) plus a final `publish` job that downloads the built binaries and runs `gh release create`.
