# Implementation & Verification Summary — 11-25 Fixes, Bloat Cuts, Coverage

Date: 2026-11-26. Executor: implementer worker (single pass, no subagents, no git mutations).

## LOC (before → after)

| File | Before | After |
|---|---|---|
| src/main.rs | 525 | 534 |
| src/git.rs | 482 | 500 |
| src/pr.rs | 558 | 551 |
| src/db.rs | 226 | 226 (untouched) |
| src/metrics.rs | 163 | 163 (untouched) |
| tests/statusline.rs | 1572 | 1890 |
| examples/stub.rs | 163 | 190 |

## Bug fixes applied

1. `expand_home` rewritten as pure safe `Path` operations (`strip_prefix("~")` + `home.join(rest)`);
   handles `~/` on all platforms and `~\` on Windows without lossy byte conversion. `unsafe` fully removed.
2. `parse_effective_config` in `src/git.rs` now always parses `<commondir>/config` as the base and layers
   `<gitdir>/config.worktree` entries on top (via `GitConfig::extend`, last-write-wins) when
   `extensions.worktreeConfig` is true — `[remote "origin"]`/`[core] bare` survive; no double-parse.
3. `collect_branch_remote_refs` replaces suffix matching: exact `refs/remotes/<remote>/<branch>` with a
   single-component remote only (loose dirs read directly per-remote, packed-refs scanned for exact matches).
   `refs/remotes/origin/feat/main` no longer false-matches branch `main`; detached HEAD skips the scan.
4. `resolve_ref` uses `let Some((oid, name)) = line.split_once(' ') else { continue; }`; `gitdir:` parses
   with `strip_prefix("gitdir:")?.trim()`.
5. `ensure_component` treats `AlreadyExists` from `create_dir` as a cold-start race and falls through to
   non-symlink directory verification.
6. `src/main.rs` stdin writes tolerate `BrokenPipe`: write/flush failures no longer early-return, so the
   child is always reaped and exit-0 stdout forwarded. `drain_capped` retries on `Interrupted`.
7. `tests/statusline.rs`: `Fixture::command` isolates `PATH` to an empty per-fixture directory (mock CLI
   tests override it), `Drop` uses `fs::remove_dir_all` (no more `/usr/bin/trash` leakage), `_capture` removed,
   both Clippy warnings fixed (redundant closure in `src/git.rs`, needless borrow in tests).

## Bloat cuts

- `fnv1a`/`fnv1a_with` live only in `src/git.rs` (`pub(crate)`); `src/pr.rs` reuses them.
- `precheck` and the lookup runner unified into `run_cli(command, capture_output)`: shared env scrubbing,
  null stdin, 10 s deadline, kill+reap on timeout; `capture_output = false` uses null stdio for auth checks
  so tokens never enter memory, `true` drains both pipes into concurrent 64 KiB capped buffers.
- `CliOutput.timed_out` removed (timeout/kill/error represented by `status.is_none()`); double JSON lookups
  in `parse_github`/`parse_gitlab` removed; inaccurate `parse_github` doc comment corrected.
- `config_bool(&str) -> bool` (no `Option`); dead `host.contains('@')` and `owner.is_empty() || name.is_empty()`
  checks removed; `main.rs` cost/workspace double lookups eliminated; `worktree` built via `serde_json::Map` directly.

## New test coverage

- `child_receives_forwarded_args_columns_and_stripped_worker_env` now asserts `AGY_CCLINE_PR_WORKER` is absent
  in the child env via the new `--env-worker` stub flag (no production hooks added).
- `lock_file_prevents_worker_stampede_under_slow_cli`: two back-to-back runs with `STUB_CLI_SLEEP_MS=300` →
  foreground returns fast, exactly one auth precheck + one lookup in `gh.log`.
- `fetch_head_and_packed_refs_invalidate_git_token`: moving the remote ref into `packed-refs` plus writing
  `FETCH_HEAD` invalidates `git_token` and triggers refetch; the nested `refs/remotes/origin/feat/main`
  regression case records `state: "none"`, `refresh_at: u64::MAX` (unpushed) for branch `main`.
- `child_exiting_without_reading_stdin_still_forwards_stdout` (`--skip-stdin` + `--out`): BrokenPipe tolerated,
  stdout forwarded verbatim on exit 0.

## Verification results (exit 0, zero warnings each)

- `rg -n 'unsafe' src/ examples/` → exit 1, zero matches.
- `cargo fmt` / `cargo fmt --check` → clean.
- `cargo clippy --all-targets -- -D warnings` → Finished, zero warnings.
- `env -u CCLINE_TEST_BIN cargo test` → 45 passed, 0 failed.
- `cargo build --example stub && env -u CCLINE_TEST_BIN cargo test --test statusline` → 45 passed, 0 failed.
- `CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test` → 45 passed, 0 failed (both
  `ccline_integration::*` tests pass against the real binary; repeated 3× stable).
- `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings` → Finished, zero warnings.
- `CC_x86_64_unknown_linux_musl=<zig wrapper> cargo clippy --target x86_64-unknown-linux-musl --all-targets -- -D warnings`
  → Finished, zero warnings. Note: `cc-rs` appends `--target=x86_64-unknown-linux-musl`, which zig rejects
  (`UnknownOperatingSystem`); the wrapper `/tmp/zigmuslcc` strips the `--target=*` argument and invokes
  `zig cc -target x86_64-linux-musl` — required because `CC` with embedded spaces is not split by cc-rs.

## Local macOS Deployment

Date: 2026-11-26T08:14Z (UTC). Executor: omp-worker (t1f5), per `.trellis/spec/build/runtime-artifacts.md`.

- **Old binary SHA256**: `3c71087a6de74bfdef234a7c97bda5bae18a9e4fe827445fb12c9f149e81a3a7`
  backup at `<macos-home>/.agents/statusline/agy-ccline.bak-20261126T081424Z`
- **New build SHA256** (`target/release/agy-ccline`): `466ace1044b64a9dff0835d92dd246a84ca544418ff7c20045fbb410f00e23dd`
- **Installed SHA256**: `466ace1044b64a9dff0835d92dd246a84ca544418ff7c20045fbb410f00e23dd` — exact match.
  Swap order: staged beside target → SHA compare → `mv -n` target to backup → `mv -n` staged to target → SHA verify.
- **Settings backup**: `<macos-home>/.gemini/antigravity-cli/settings.json.bak-20261126T081424Z`
- **New `statusLine.command`**: `<macos-home>/.agents/statusline/agy-ccline -- ~/.claude/ccline/ccline`
  (atomic temp-file + rename in the same directory; JSON re-verified; all other keys preserved)
- **Pre-verify (before host changes)**: no-arg run exits 0 with the single usage line; forwarding to ccline
  under isolated `HOME`/`TMPDIR` exits 0, non-empty stdout, empty stderr.
- **Smoke test** (exact configured command via `sh -c`, isolated `HOME`/`TMPDIR`, ccline copied into the
  isolated home): exit 0, stderr empty, stdout 1 rendered line
  ` Gemini Smoke · High | 󰉋 tmp |  65.5k/524k · 65.5k used`.
  Warm latency: 25 / 15 / 14 ms across three repeat runs (cold first run 422 ms including ccline startup).
  Zero files under real `~/.claude/ccline/state/agy` or `~/.cache/agy-ccline` (both confirmed absent after the runs).
- Note: release build prints a benign `rust-objcopy` debug-strip warning (missing `libLLVM.dylib` in the
  rustup toolchain); the binary itself is unaffected and fully verified above.

### Redeploy: duplicate thinking-mode suffix fix (2026-11-26T08:34Z)

- Fix: when `effort` is synthesized from `model.effort`, a trailing `(<effort>)` suffix in
  `model.display_name` matching the level case-insensitively is trimmed (never blanking the name);
  non-matching suffixes like `(Beta)` are preserved.
- Verification: fmt/clippy zero warnings; 46/46 tests pass with and without `CCLINE_TEST_BIN`
  (including new `ccline_renders_effort_without_duplicate_suffix` against the real ccline binary);
  windows-gnu clippy clean.
- **New build SHA256**: `643d34744e1d5abe791d9c537644455ca244623c8eb5eda2e45533799075050a`
- **Installed SHA256**: identical — swap via staged file + `mv -n`; previous binary backed up at
  `<macos-home>/.agents/statusline/agy-ccline.bak-20261126T083430Z`
- **Smoke test** (exact configured `sh -c` command, isolated HOME/TMPDIR,
  `display_name: "Gemini 4 Neon (XHigh)"` + `effort: "xhigh"`): exit 0, stderr empty, stdout:
  ` Gemini 4 Neon · xHigh | 󰉋 tmp |  65.5k/524k · 65.5k used` — zero `(XHigh)` duplication.

## Rustdoc Standardization

Date: 2026-11-26. Comments/docstrings only; zero logic changes (fmt preserved, tests confirm identical behavior).

`//!`/`///` counts per file after conversion:

| File | `//!` lines | `///` lines |
|---|---|---|
| src/main.rs | 5 | 22 |
| src/git.rs | 3 | 66 |
| src/pr.rs | 4 | 50 |
| src/db.rs | 5 | 28 |
| src/metrics.rs | 4 | 13 |
| examples/stub.rs | 9 | 3 |
| tests/statusline.rs | 5 | 8 (test helpers carry `///` rustdoc; section banners stay `//` per test-file convention) |

- Every file starts with a `//!` header: one summary sentence, blank `//!` line, then contract paragraph.
- All item-attached `//` comments converted to third-person-indicative `///` rustdoc with backticked
  identifiers/paths/env vars (`<commondir>/config`, `refs/remotes/<remote>/<branch>`, `AGY_CCLINE_PR_WORKER`,
  `SQLITE_BUSY`, `user[:pass]@`, `argv[0]`, …). Inline `//` comments kept only inside function bodies and
  test section banners; STE polish applied ("takes precedence", "clear", "uses").
- Removed one tautological assertion (`refresh_at == refresh_at` "numeric sanity") flagged as noise.

Verification (all zero warnings / zero failures):
- `cargo fmt --check` — clean
- `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items` — Finished, docs generated
- `cargo clippy --all-targets -- -D warnings -W clippy::doc_markdown` — Finished, zero warnings
- `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings` — Finished, zero warnings
- `env -u CCLINE_TEST_BIN cargo test` — 46/46 pass
- `CCLINE_TEST_BIN=$HOME/.claude/ccline/ccline cargo test` — 46/46 pass

## Rustdoc Standardization (STE Contract Rewrite)

Rewrote every doc comment in all 7 Rust files to standard rustdoc contracts plus strict
ASD-STE100. This pass only touched comments. Zero runtime logic changed.

**Structure applied:**
- Tiny helpers (`normalize`, `fnv1a`, `fnv1a_with`, `config_bool`, `insert_when_null`,
  `is_sqlite_busy`, `env_flag`): one concise sentence each.
- Non-trivial functions (`resolve_ref`, `collect_branch_remote_refs`, `parse_config`,
  `parse_remote_url`, `find_layout`, `parse_effective_config`, `read_workspace_metadata`,
  `ensure_component`, `read_record`, `resolve_pr`, `run_cli`, `precheck`, `parse_github`,
  `parse_gitlab`, `run_worker_from_args`, `validate_session_id`, `resolve_input_context`,
  `serialize_bridge_context`, `write_json_atomic`, `expand_home`, `calculate_session_metrics`,
  `inspect_file`, `build_immutable_sqlite_uri`, `decode_varint`, `decode_proto_field`,
  `decode_step_metadata`, `read_session_database`): short summary plus `# Arguments`,
  `# Returns`, `# Errors` contract sections.
- Killed filler: `Normalizes away '.' and '..' lexically without touching the filesystem`
  became `Removes '.' and '..' components from `path`.` Wordy narratives replaced with
  exact input/output contracts.

**STE fixes across all files:**
- Zero semicolons in prose. All splices split into sentences.
- Zero passive voice (`is set`/`is trimmed`/`are skipped` rewritten active).
- Terminology unified: `reference` (not `ref`), `directory` (not `dir`), `object ID`
  (not `oid`), `identifier` (not `id`), `environment variable` (not `env`).
- `get` instead of `obtain`/`resolve` where the plain word fits. Backticks on all
  identifiers, paths, and environment variables.

**Verification (all zero warnings, zero failures):**
| Check | Result |
|---|---|
| `cargo fmt --check` | [OK] |
| `cargo doc -D warnings --document-private-items` | [OK] |
| `cargo clippy --all-targets -D warnings -W clippy::doc_markdown` | [OK] |
| `cargo clippy --target x86_64-pc-windows-gnu -D warnings` | [OK] |
| `cargo test` (no `CCLINE_TEST_BIN`) | [OK] 46/46 |

## Step 7: Merge `pr` into `git`, Bloat Removal, and Performance Fixes

**Module graph:** `src/pr.rs` removed via `/usr/bin/trash`. Four modules remain.
`main -> {db, metrics, git}`. `metrics -> db`. No cross-module hash exports.

**LOC after Step 7 (was before in parentheses):**
| File | Lines |
|---|---|
| src/git.rs | 1224 (git 570 + pr 633 = 1203 before merge) |
| src/main.rs | 615 (595 before; cost fix and deadline logic added lines) |
| src/db.rs | 290 (275) |
| src/metrics.rs | 207 (179) |
| examples/stub.rs | 204 (197) |
| tests/statusline.rs | 1993 (1939) |

**Key changes:**
- Direct 3-field config scanner replaces `GitConfig` vec. Untested `config.worktree`
  layering removed per plan.
- Lazy `read_branch_state` scans references only when PR freshness needs them.
  `packed-refs` modification time removed from `git_token`. `BTreeMap` dedup kills the
  quadratic scan. Single `FETCH_HEAD` stat on main checkouts.
- Worker argv shrunk from 7 to 3 args. Lock acquired before any reference scan.
  Reader threads spawn only with captured output. 64 KiB cap plus `io::sink` drain.
  Bounded 200 ms post-exit channel drain. Progressive 1/2/4/8/25 ms poll backoff.
- `fold_session_steps` streams rows. `UNION ALL` kills the temporary B-tree sort.
  `PRAGMA mmap_size = 1 GiB` set per connection (tolerant of failure).
- `cost: null` bug fixed. Quota clone removed. Single 50 ms total drain deadline.
  Non-zero exits return without draining. Borrowed `&args[3..]`. Lazy `target_label`.
  Bridge `create_dir_all` only on `NotFound`.
- Tests: 3 duplicate-contract tests folded into owners. `"pending"` review-state and
  non-Git missing-repo assertions added. New regressions: null-cost creation, trickle
  total-deadline cap, packed-refs mtime non-invalidation.

**Verification (2026-11-26, all zero warnings / zero failures):**
| Check | Result |
|---|---|
| `cargo fmt --check` | [OK] |
| `cargo doc -D warnings --document-private-items` | [OK] 0 errors |
| `cargo clippy --all-targets -D warnings -W clippy::doc_markdown` | [OK] 0 errors |
| `cargo clippy --target x86_64-pc-windows-gnu` | [OK] 0 errors |
| `cargo clippy --target x86_64-unknown-linux-musl` (zig wrapper) | [OK] 0 errors |
| `cargo test` no `CCLINE_TEST_BIN` | [OK] 46/46 |
| `cargo test --test statusline` after stub build | [OK] 46/46 |
| `CCLINE_TEST_BIN` real-ccline | [OK] 46/46 incl. integration |
| `grep -rn '\bunsafe\b' src examples tests` | [OK] zero matches (exit 1) |

## Step 7 Audit Fix Round (independent read-only auditors)

**`src/git.rs`**: CRITICAL `find_layout` upward-discovery bug fixed (`ok()?` -> `continue` loop), empty `gitdir:` target rejected, config parser rebuilt (case-insensitive section base + case-sensitive subsection, wide whitespace, bare-key comment stripping, quote-preserving `unquote_value` with per-segment trim), deep `Value::clone` in `resolve_pr` eliminated (consume by value after `needs_refresh`), redundant pre-stats in `resolve_ref`/`read_branch_state` removed, dead `remote.is_empty()`/`contains('/')` checks removed, `user_hash` computed once in `cache_dir`, `run_cli` drain skips wait on timeout and bounds by overall deadline, `parse_github` checks `status == 4` before `lossy_lower`, `# Arguments` added to `ensure_component`/`write_cache`.

**`src/main.rs`**: single `object` borrow end to end (extraction, transforms, workspace enrichment, `pr` insert), `"model"` looked up once with in-place `display_name` trim (zero allocation when unchanged), `"rate_limits"` built locally and inserted once, `"workspace"` uses one `match object.entry` (Vacant + null-occupied only), `# Arguments` added to `write_json_atomic`/`expand_home`.

**`examples/stub.rs`**: inaccurate `stderr`-inherit doc corrected; `cli_mock` `# Arguments` added.

**`tests/statusline.rs`**: `# Arguments` on `write_worktree`/`install_mock_cli`; new regression tests `nested_subdirectory_discovers_git_metadata_upward` (upward `.git` discovery from `repo/nested/sub`) and `section_names_are_case_insensitive_but_subsections_keep_case` (`[Remote   "origin"]` matches, `[remote "ORIGIN"]` does not).

**Verification (all exact)**:
1. `cargo fmt --check` — clean
2. `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items` — zero warnings
3. `cargo clippy --all-targets -- -D warnings -W clippy::doc_markdown` — zero errors
4. windows-gnu clippy — zero errors
5. musl clippy via zig cc wrapper — zero errors (wrapper trashed)
6. `env -u CCLINE_TEST_BIN cargo test` — 48/48 pass (4 consecutive full-suite runs; one intermittent timing flake in `child_exit_returns_output_before_inherited_stdout_closes` under parallel load, unrelated to this round)
7. `cargo build --example stub` clean, `--test statusline` 48/48
8. real `ccline` integration (`CCLINE_TEST_BIN`) — 48/48
9. zero `unsafe` in src/examples/tests (rg exit 1); git status shows only task files

**Final LOC**: `src/db.rs` 290, `src/git.rs` 1304, `src/main.rs` 648, `src/metrics.rs` 207, `examples/stub.rs` 209, `tests/statusline.rs` 2054 — total 4712 lines.

## Final Codex Review, Slim-Down, Compatibility Test, and Local Deploy (2026-11-27)

- **Real-world compatibility test**: Verified isolated wrapper runs against 5 real Claude Code statuslines (`ccline 2.0.1`, `ccstatusline 2.2.34`, `@owloops/claude-powerline 1.33.0`, `claude-hud 1.1.0`, `claude-code-statusline 1.1.4`). All 5 exited `0` with ANSI preserved. Caught symlinked worktree path mismatch and fixed it via `fs::canonicalize` (removing custom lexical path normalization).
- **Codex independent review + anti-bloat pass**:
  - Moved `examples/stub.rs` into `tests/support/stub.rs` and removed `examples/` via `/usr/bin/trash` (zero unapproved top-level directories, zero unapproved env vars).
  - Hardened atomic temp writes (`create_new(true)` + `0o600`), Windows `\\?\` prefix stripping, malformed CLI JSON handling (`"error"`), pre/post freshness checks, Windows reserved device names on bridge keys, and spawn-error control-character scrubbing.
  - Serialized test stub builds via `File::lock()` on `target/<profile>/test-stub.lock` and removed redundant test sleeps.
  - Kept `<temp_dir>/agy-ccline/pr/<user_hash>/` cache path (R1A), `refresh_at: u64::MAX` on unpushed branches (R4), normal SQLite WAL locking (R11), and `PRAGMA mmap_size = 1 GiB` (verified on macOS arm64).
- **Final LOC (`4,243` total after post-audit cleanup, `0` `unsafe`, `Cargo.toml`/`Cargo.lock` unchanged)**:
  - `src/db.rs`: 236
  - `src/git.rs`: 1083
  - `src/main.rs`: 584
  - `src/metrics.rs`: 192
  - `tests/statusline.rs`: 1973
  - `tests/support/stub.rs`: 175
- **Final post-audit cleanup & Codex independent re-review (`SHIP IT`, 0 P0/P1 defects)**:
  - Fixed 4 data-boundary bugs (`parse_gitlab` missing/non-string `"state"` -> `"error"`, `read_record` rejecting `"open"` with null/non-object `"pr"`, `read_branch_state` returning `Option<BranchState>` on non-`NotFound` `packed-refs` I/O errors + unbracketed IPv6 rejection, checked numeric conversions in `db.rs`/`main.rs`), removed 15 code/test redundancies, and trimmed ~290 fluff/stale comment lines across all 6 files.
- **Final verification**: `cargo fmt --check`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`, `cargo clippy --all-targets -- -D warnings -W clippy::doc_markdown`, Windows GNU `clippy`, `env -u CCLINE_TEST_BIN cargo test --test statusline` (`49/49` ×2), and `CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test --test statusline` (`49/49`, 3× parallel + 1× serial) all passed with zero warnings.
- **Installed binary (macOS, direct update without `.bak` per user request)**:
  - Path: `<macos-home>/.agents/statusline/agy-ccline` (`506,144` bytes)
  - SHA256: `b219741a72f5e0adab25e0e16333061fd9f9610f8bdeb8619c5463e1bbe903c2` (exact match with `target/release/agy-ccline`)
  - Isolated live smoke test (`sh -c "<macos-home>/.agents/statusline/agy-ccline -- ~/.claude/ccline/ccline"`): exit `0`, empty `stderr`, 5 warm runs `12.7 / 9.8 / 10.2 / 8.7 / 8.7 ms` (median `9.8 ms`), zero leakage to real `HOME`.
