# Bootstrap Task: Repository Specs, README, and License

## Scope

1. Trim `.trellis/spec/` to match this single-crate Rust CLI repository:
   - Remove unrelated template specs (`build/bun.md`, `build/gradle.md`, `languages/{go,java,python,typescript}.md`, `ui/`).
   - Add codebase-backed `.trellis/spec/languages/rust.md`.
   - Sync `.trellis/spec/build/index.md` and `.trellis/spec/languages/index.md`.
   - Preserve `.trellis/config.yaml` unchanged.
2. Add a concise Chinese `README.md` with TUI `/statusline` usage, native vs supplemented field sources, build command, and license link.
3. Add an MIT `LICENSE` (`Copyright (c) 2026 Minami`) and set `license = "MIT"` in `Cargo.toml`.

## Status

- [x] Remove non-applicable spec templates (`bun`, `gradle`, `go`, `java`, `python`, `typescript`, `ui`)
- [x] Write codebase-backed `.trellis/spec/languages/rust.md` and sync `index.md` files
- [x] Write concise Chinese `README.md`
- [x] Add MIT `LICENSE` and `Cargo.toml` license metadata
