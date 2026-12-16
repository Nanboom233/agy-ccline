# Journal - agy-ccline (Part 1)

> AI development session journal
> Started: 2026-11-22

---



## Session 1: Cross-platform SQLite status line metrics and ccline wrapper
<!-- trellis-session: v=2 fp=7595edb4ab97fbe2 -->

**Date**: 2026-11-23
**Task**: Cross-platform SQLite status line metrics and ccline wrapper
**Branch**: `main`

### Summary

Implement cross-platform SQLite metrics, live streaming TTFT, and context breakdown for agy-ccline across macOS, Windows, and Linux.

### Main Changes

- Implement single-file SQLite WAL reader, incremental state cache, live streaming TTFT, and context breakdown bridge in src/main.rs.
- Add isolated cross-platform integration tests in tests/statusline.rs and ignore rules in .gitignore.
- Sanitize task documents and verify release builds on macOS, Windows MSVC, and WSL Linux.

### Git Commits

| Hash | Message |
|------|---------|
| `e774e74` | chore(repo): add ignore rules and trellis workflow scaffolding |
| `8648c03` | feat(statusline): add cross-platform SQLite metrics and ccline wrapper |

### Testing

- [OK] Pass cargo fmt, four-target Clippy, and integration tests on macOS (17/17), WSL Linux (17/17), and Windows MSVC (16/16).

### Status

[OK] **Completed**


## Session 2: Generic statusline wrapper with Claude Code payload parity
<!-- trellis-session: v=2 fp=24cb22acc795c5e6 -->

**Date**: 2026-11-28
**Task**: Generic statusline wrapper with Claude Code payload parity
**Branch**: `main`

### Summary

Deliver modular SQLite metrics and a generic Claude Code statusline wrapper with synchronous Git/worktree metadata and asynchronous PR caching.

### Main Changes

- Split SQLite reading (src/db.rs) and metric rules (src/metrics.rs), remove wrapper state caches, and document live-binary replacement rules in runtime-artifacts.md.
- Add generic -- <target> [args...] forwarding, Claude Code payload synthesis, synchronous .git/worktree parsing, and temp-backed async GitHub/GitLab PR caching in src/git.rs.
- Enable SQLite UNION ALL streaming with 1 GiB mmap, move the test stub to tests/support/stub.rs, and complete boundary-fix, anti-bloat, and comment-cleanup passes (4,243 total lines).

### Git Commits

| Hash | Message |
|------|---------|
| `3af647d` | refactor(statusline): split modules and drop wrapper cache |
| `cbbcc23` | feat(statusline): support generic commands and Claude payload parity |

### Testing

- [OK] Pass cargo fmt, cargo doc -D warnings, macOS and Windows GNU clippy, and 49/49 integration tests without and with real ccline.
- [OK] Verify isolated wrapper compatibility across 5 real Claude Code statuslines and install the macOS release binary (9.8 ms warm median).

### Status

[OK] **Completed**


## Session 3: Real context breakdown, flexible CLI parsing, and Rustdoc spec alignment
<!-- trellis-session: v=2 fp=dabc4995feab106c -->

**Date**: 2026-12-01
**Task**: Real context breakdown, flexible CLI parsing, and Rustdoc spec alignment
**Branch**: `main`

### Summary

Gated ccline bridge writes on existing CCLINE_HOME or ~/.claude/ccline, decoded real gen_metadata context breakdowns via inline fetch and read-only SQLite blob_open scanning, emitted cumulative session tokens in output_style.name, adopted standard agy-ccline [--] <target> [args...] CLI parsing, aligned Rustdoc comments and Trellis Rust specs with official rustdoc guidelines, added Chinese README and MIT license, and verified live against ccline, third-party Claude Code statuslines, and agy-hud.

### Git Commits

| Hash | Message |
|------|---------|
| `6415c3c` | feat(statusline): add real context breakdown and flexible CLI parsing |
| `caa3b81` | docs(repo): align Trellis Rust specs and add README and MIT license |

### Status

[OK] **Completed**


## Session 4: Codex Session Token Accounting, Redundancy Cleanup, and README Preview
<!-- trellis-session: v=2 fp=a34ea84292bffec3 -->

**Date**: 2026-12-01
**Task**: Codex Session Token Accounting, Redundancy Cleanup, and README Preview
**Branch**: `main`

### Summary

Audited 818 local agy session DBs against OpenAI Codex blended_total semantics; updated session_used to count DONE, CLEARED, CANCELED, ERROR, and CHECKPOINT steps (with f28.f2 fallback dedup); removed six structural redundancies across db, metrics, main, and tests; verified 58/58 tests and deployed locally; added compressed assets/preview.png to README.

### Git Commits

| Hash | Message |
|------|---------|
| `cc64c93` | fix(metrics): match Codex session token accounting and clean redundancy |
| `5558c19` | docs(readme): add compressed statusline preview and refine headings |

### Status

[OK] **Completed**


## Session 5: Add Lean GitHub Build and Release Workflow
<!-- trellis-session: v=2 fp=ecd9bae2c181828a -->

**Date**: 2026-12-01
**Task**: Add Lean GitHub Build and Release Workflow
**Branch**: `main`

### Summary

Added lean 143-line .github/workflows/build.yml following Nanboom233/Sub2API-Plugins conventions across five targets (linux-amd64/arm64 musl, darwin-amd64/arm64, windows-amd64 MSVC) with pull_request, v* tag push, and workflow_dispatch triggers, flat unarchived uploads (actions/upload-artifact@v7.0.2 archive: false), and signed-tag-preserving gh release publishing.

### Git Commits

| Hash | Message |
|------|---------|
| `83a5791` | ci(release): add multi-platform GitHub Build and Release workflow |

### Status

[OK] **Completed**


## Session 6: Add Claude parity, virtual hook, and process bounds
<!-- trellis-session: v=2 fp=d273caa375ff040c -->

**Date**: 2026-12-03
**Task**: Add Claude parity, virtual hook, and process bounds
**Branch**: `main`

### Summary

Add zero-file Node virtual transcript hook, statusline parity and official model pricing, process-group timeout and stdout bounds, explicit PR repository flags, and v0.1.1 release.

### Git Commits

| Hash | Message |
|------|---------|
| `3e1b640` | feat(statusline): add Claude parity, virtual hook, and process bounds |

### Status

[OK] **Completed**


## Session 7: Adapt agy-ccline to agy .pb session writes
<!-- trellis-session: v=2 fp=5f076aab4bf7d0b5 -->

**Date**: 2026-12-05
**Task**: Adapt agy-ccline to agy .pb session writes
**Branch**: `main`

### Summary

Add encrypted and plaintext agy .pb session decoding, local Mach-O/PE/ELF key extraction, dual-format .db/.pb selection, unified temp caches with pb step caching, synthetic and live macOS/Windows verification, and refreshed Rust specs.

### Git Commits

| Hash | Message |
|------|---------|
| `f03e5d8` | feat(statusline): support encrypted agy .pb sessions and step caching |

### Status

[OK] **Completed**


## Session 8: Statusline parity mappings, autocompact window, and role bound (v0.2.0)
<!-- trellis-session: v=2 fp=c876760db3149695 -->

**Date**: 2026-12-05
**Task**: Statusline parity mappings, autocompact window, and role bound (v0.2.0)
**Branch**: `main`

### Summary

Implemented statusline parity mappings, auto-compact context percentages, and the 256-byte subagents[].role bound for v0.2.0. Polished codebase comments, refreshed Rust specs and README, verified macOS and Windows gates, and tagged v0.2.0.

### Git Commits

| Hash | Message |
|------|---------|
| `3d2e2ce` | feat(statusline)!: add parity mappings, autocompact math, and role bound |

### Status

[OK] **Completed**


## Session 9: Two-branch agy 1.5.30 context limits and checkpoint status accounting
<!-- trellis-session: v=2 fp=43cc25ff098199e1 -->

**Date**: 2026-12-16
**Task**: Two-branch agy 1.5.30 context limits and checkpoint status accounting
**Branch**: `main`

### Summary

Align agy >= 1.5.30 context windows to inferred auto-compact limits while keeping < 1.5.30 scaling. Count only completed checkpoints as compactions, bump .pb step caches to v2, and record possible-input testing rules.

### Git Commits

| Hash | Message |
|------|---------|
| `d240c96` | fix(statusline)!: align agy 1.5.30 context limits and checkpoint counts |

### Status

[OK] **Completed**
