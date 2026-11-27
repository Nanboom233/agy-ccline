# Implementation Plan — Generic Statusline Commands with Claude Code Parity

## Step 1 — Add `src/git.rs` synchronous `.git` and `worktree` reader

- [ ] Create `src/git.rs` implementing `RepoInfo`, `WorktreeInfo`, `GitMetadata`, and `read_workspace_metadata(start_dir: &Path) -> GitMetadata` per `design.md`:
  - Upward `.git` discovery recording `checkout_root` and parsing `<gitdir>/HEAD` branch (`ref: refs/heads/<branch>`, preserving `/` segments, returning `None` on detached SHA).
  - Normal `.git` directory vs `.git` gitfile (`gitdir:` + `commondir` + verified `<commondir>/worktrees/<id>` + `<gitdir>/gitdir` marker, rejecting submodules and ordinary `worktrees/` folders).
  - Top-level `WorktreeInfo` (`name`, `path`, `branch`, plus `original_cwd` and `original_branch` from non-bare `.git` `<commondir>` parent and `<commondir>/HEAD`; omitted on bare or custom `core.worktree` configs).
  - Branch `git_token` (`head_oid` + `refs/remotes/*/<branch>` OIDs from loose/`packed-refs` + `<gitdir>/FETCH_HEAD` and `<commondir>/FETCH_HEAD` mtimes) and `has_remote_branch`.
  - Local `[remote "origin"]` INI parser and HTTPS/HTTP/SSH/SCP URL parser (including GitLab subgroup paths, comments, quoting, and local/Windows-drive rejection).
- Owner: implementer worker (`src/git.rs`).

## Step 2 — Add `src/pr.rs` Git-state-driven asynchronous PR cache and worker

- [ ] Create `src/pr.rs` implementing `resolve_pr` and `run_worker_from_args` under `<temp_dir>/agy-ccline/pr/<user_hash>/` (`std::env::temp_dir()`, `0o700` leaf on Unix, verified non-symlink) per `design.md`:
  - Provider mapping (`github` -> `gh`, `gitlab` -> `glab`; skip unknown hosts) and single `<hash>.json` record (`git_token`, `state: "open" | "none" | "unavailable" | "error"`, `refresh_at`, full `(provider, host, owner, name, branch)` verification).
  - Read-only foreground lookup + `needs_refresh` (`git_token` change on `open`/`none`, `u64::MAX` on unpushed `none`, `300 s` remote-UI fallback on `open`/pushed `none`, `3600 s` on `unavailable`, `60 s` on `error`) + non-blocking `<hash>.lock` probe + detached `std::env::current_exe()` spawn (`AGY_CCLINE_PR_WORKER=1`, null stdio, Unix `process_group(0)`, Windows `CREATE_NO_WINDOW | DETACHED_PROCESS`).
  - Detached worker exclusive `File::try_lock()`, CLI install/auth precheck (`gh auth token --no-refresh --hostname <host>` or `glab auth status --hostname <host>` with null stdio; caching `state: "unavailable", refresh_at: now + 3600` when missing or non-zero), pre/post checkout branch check via `git::read_workspace_metadata`, `10 s` bounded CLI execution (`gh pr view` / `glab mr list`), and atomic `<hash>.json` write.
- Owner: implementer worker (`src/pr.rs`).

## Step 3 — Extend `src/metrics.rs` for API duration and expected rebuilds

- [ ] Add `total_api_duration_ms: u64` (accumulated on valid `step_type = 15, status = 3` timestamps before token filtering, without checkpoint resets) and `expected_rebuilds: u64` (`step_type = 23` checkpoint followed by completed planner step with `total_tokens > 0`) to `SessionMetrics`.
- Owner: implementer worker (`src/metrics.rs`).

## Step 4 — Update `src/main.rs` CLI, worker dispatch, unified transforms, and child runner

- [ ] Route `AGY_CCLINE_PR_WORKER=1` at the start of `main()` to `pr::run_worker_from_args`.
- [ ] Validate `std::env::args_os()` requiring `-- <target> [args...]`; print concise single-line usage message to `stdout` and exit `0` on invalid/missing args before reading stdin, SQLite, `.git`, cache, or bridge.
- [ ] Expand leading `~/` (and `~\` on Windows) on `<target>`; keep bridge at `<home>/.claude/ccline/bridge/<safe>.json` and PR cache at `<temp_dir>/agy-ccline/pr/<user_hash>/`; make missing-home, bridge, and cache errors non-fatal.
- [ ] Apply unified payload transforms (`version = "2.1.295"`, pass-through `subagents`/`quota`/`vim`/`agent`, percentage `total_input_tokens`, untouched `total_output_tokens`, unconditional `effort.level`, `session_name`, `rate_limits`, `cost.total_cost_usd` + `cost.total_api_duration_ms`, `prompt_cache` with `last_miss_at` + `expected_rebuilds` + `last_miss_cause`, synchronous `workspace.{git_worktree,repo}` + top-level `worktree`, and cached `pr`).
- [ ] Spawn `<target>` directly with `AGY_CCLINE_PR_WORKER` stripped and `COLUMNS` forwarded; print safe `agy-ccline: failed to start <target_name>` to `stdout` and exit `0` on spawn failure; retain stdout drain thread + `50 ms` post-exit cutoff.
- Owner: implementer worker (`src/main.rs`).

## Step 5 — Decouple tests with `tests/support/stub.rs` and expand `tests/statusline.rs`

- [x] Add `tests/support/stub.rs` (kept inside `tests/`, no `examples/` directory) supporting target-stub flags (`--capture`, `--env-columns`, `--args`, `--out`, `--exit`, `--hold-stdout`, `--trickle-stdout`) and mock-CLI mode (`STUB_CLI_AUTH_EXIT`, `STUB_CLI_STDOUT_FILE`, `STUB_CLI_STDERR`, `STUB_CLI_EXIT`, `STUB_CLI_SLEEP_MS`, `STUB_CLI_RECORD_DIR`) when copied as `gh[.exe]` / `glab[.exe]`.
- [x] Update `tests/statusline.rs` so `cargo test` and `cargo test --test statusline` pass without `CCLINE_TEST_BIN`, covering:
  - CLI validation, `~/` target expansion, `OsString` arg forwarding, `AGY_CCLINE_PR_WORKER` env stripping, and spawn-failure stdout diagnostic.
  - Unified JSON transforms (`version`, `context_window`, unconditional `effort.level`, `session_name`, `rate_limits`, `cost.total_api_duration_ms` across checkpoints, `prompt_cache`, pass-through fields).
  - Synchronous `.git` and `worktree.*` fixtures (HTTPS/SSH/SCP + GitLab subgroups, linked worktree with branch + main `original_cwd`/`original_branch`, detached `HEAD`, bare repo `bare = true`, submodule gitfile, `worktrees/` parent folder, comments/quoting, missing origin, missing/non-object `workspace`).
  - Asynchronous `pr.*` cache + detached worker tests isolated via `TMPDIR`/`TMP`/`TEMP` (`<temp_dir>/agy-ccline/pr/<user_hash>/`, asserting zero wrapper files under `<ccline_dir>/state/`, `<ccline_dir>/pr/`, or `<home>/.cache/`): instant invalidation on `git commit` / `git push` / `git fetch`, zero time-based re-polling on unpushed `"none"` branches, GitHub open/approved/draft/merged/no-PR, missing-CLI and auth-fail `3600 s` `unavailable` caching (confirming no repeated CLI invocations even across commits), GitLab open MR (`kind: "mr"`), and `File::try_lock()` anti-stampede.
  - Bridge lifecycle (dedup, `SQLITE_BUSY` retention, non-busy deletion, unwritable path resilience) and detached-grandchild stdout drain.
  - Optional real-`ccline` rendering checks gated cleanly on `CCLINE_TEST_BIN`.
- Owner: implementer worker (`tests/support/stub.rs`, `tests/statusline.rs`).

## Step 6 — Final Verification and Independent Review

Run the full validation suite once on the finished candidate:

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo test --test statusline
CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test
```

Run installed cross-target static checks:

```bash
cargo clippy --target x86_64-unknown-linux-musl --all-targets -- -D warnings
cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings
```

- Run read-only subagent (`gemini-4-hydrogen` / `Model: "flash"`) + independent worker audit to verify every PRD requirement, error path, async timing, zero bloat, and test results.

## Step 7 — Refactor: Merge `src/pr.rs` into `src/git.rs`, Remove Over-Defense & Bloat, and Apply Performance Fixes (`research/bloat-and-merge-audit.md`, `research/perf-audit-summary.md`)

- [x] Merge `src/pr.rs` into `src/git.rs` and send `src/pr.rs` to Trash (`/usr/bin/trash`); remove `mod pr;` from `src/main.rs`.
- [x] Simplify and optimize merged `src/git.rs` (preserving standard rustdoc `# Arguments`/`# Returns`/`# Errors` and strict ASD-STE100):
  - Replace `GitConfig` (`Vec` of 4-tuples + `config.worktree` layering) with a direct 3-field scanner (`bare`, `worktree`, `origin_url`) on `<commondir>/config`.
  - Remove `resolve_git_path` (`Path::join`), duplicate `read_line`/`normalize`/dead `!id.is_empty()` in `find_layout`, redundant `.is_file()` pre-stats, dead `remote.is_empty()`, and the `worktree` tuple wrapper; use one `fs::metadata(&marker)` per ancestor level in `find_layout`, `entry.file_type()` in `refs/remotes`, and move `layout.checkout_root` without cloning.
  - Make `git_token`/`has_remote_branch` scanning lazy (`read_branch_state`) so non-PR ticks (existing `pr`, detached HEAD, unsupported host, active `unavailable`/`error` backoff) and losing workers before `<hash>.lock` never read refs or `packed-refs`.
  - Read `<commondir>/packed-refs` at most once per call; deduplicate remote refs via `BTreeMap` (eliminating `O(R^2)` scan); skip duplicate `FETCH_HEAD` stat on main checkout (`gitdir == commondir`); remove global `packed-refs` mtime from `git_token` (eliminating spurious `git gc`/repack invalidations); use `rsplit_once('/')` in `parse_remote_url`.
  - Resolve `cache_dir` inside `resolve_pr` after provider check, pass already-resolved `home: Option<&Path>` into `user_hash`, and fast-path warm `symlink_metadata` on `<user_hash>` (1 syscall).
  - Spawn reader threads in `run_cli` only when `capture_output == true`; copy up to 64 KiB then drain remaining pipe bytes to `io::sink()` (preventing child pipe-full deadlock); return captured bytes via channels with a bounded deadline after child exit (preventing indefinite lock hang on inherited pipes); clean up (`kill()` + `wait()`) on `try_wait` errors; use progressive poll backoff (`1, 2, 4, 8 -> 25 ms`); allocate lowercased `stderr` lazily on non-zero exit.
  - Return `Option<CacheRecord>` from `read_record` moving `pr` out with `Value::take()` (zero deep clones); merge `build_cache_value` + `write_cache`; borrow `Identity<'a>`; use `enum Provider { GitHub, GitLab }`; deduplicate `FNV_OFFSET`; shrink worker argv from 7 to 3 args (`[cache_dir, checkout_root, branch]`) and acquire `<hash>.lock` before scanning refs.
- [x] Simplify and optimize `src/db.rs` and `src/metrics.rs` (preserving standard rustdoc & STE):
  - Keep existing WAL locking (`wal_metadata.is_none()` only; do NOT widen `immutable=1` to zero-length `-wal`).
  - Rewrite SQL query to 2-arm `UNION ALL ... ORDER BY idx` (keeping `idx` in `SELECT`) to eliminate `USE TEMP B-TREE FOR ORDER BY`.
  - Stream decoded `Step` rows via a fold/callback (`for_each_step`, fresh accumulator per attempt for clean empty-WAL retry) into `MetricsAccumulator` in `src/metrics.rs`, eliminating the intermediate `Vec<Step>` allocation and second traversal while keeping one-way `metrics -> db` import.
  - Set `PRAGMA mmap_size = 1_073_741_824` after opening the SQLite connection (ignoring/propagating error cleanly; note SQLite returns the effective clamped value without failing on unsupported OSes), and simplify `modified_ms` with `.max()`.
- [x] Simplify and optimize `src/main.rs` (preserving standard rustdoc & STE):
  - Fix `cost: null` bug when `total_api_duration_ms > 0`; fix triple/double lookups on `workspace`, `rate_limits`, and `model`; remove `quota.cloned()` heap clone, redundant `input.as_object_mut()`, speculative `now.and_then`, repeated `(now_ms / 1000)`, duplicate CLI branch; keep `read_to_end` + `serde_json::from_slice` (faster than `from_reader` and preserves `Interrupted` retry); unify or inline `insert_when_null`.
  - Borrow `&args[3..]` directly for `Command::args`; build spawn-error `target_label` lazily on error; call bridge `create_dir_all` only on `File::create` `ErrorKind::NotFound`.
  - Fix foreground stdout drain to use one `Instant::now() + 50 ms` total deadline after `child.wait()` and return immediately on `!status.success()` without draining/allocating discarded stdout.
- [x] Simplify `tests/support/stub.rs` and `tests/statusline.rs` (zero coverage loss; close 2 test gaps + add regression coverage for new perf/deadline fixes):
  - Convert `stub.rs` flag loop to iterator, drop dead `STUB_CLI_NAME`, inline `env_flag`, deduplicate newline-joined arg writes.
  - Extract `Fixture::input_in`, `Fixture::base_command`, `write_worktree`, and PR mock helpers; remove dead `wrapper_binary` fallback, dead env lines at `374-380`, 4 single-call getters, and redundant test sleeps; fold 3 duplicate-contract tests (`git_repo_enriches_workspace_without_worktree`, `failed_database_read_removes_bridge`, `pass_through_fields_survive_verbatim`) into their owning tests; add missing `"pending"` review-state and no-repo assertions, plus assertions covering total 50 ms foreground drain deadline (continuous writer) and `cost: null` creation; update `worker_env_dispatch_never_reaches_child` for 3-arg worker argv.
- [x] Re-run full verification (`cargo fmt --check`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`, `cargo clippy --all-targets -- -D warnings -W clippy::doc_markdown`, `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`, `x86_64-unknown-linux-musl` clippy, `env -u CCLINE_TEST_BIN cargo test`, `CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test`), run read-only `Model: "flash"` audit, and rebuild/redeploy macOS release binary if requested.

## Risky Files and Rollback Points

- `src/main.rs` and `src/git.rs` (entry routing, process spawning, and lock lifecycle): rollback via `git checkout -- src/main.rs src/metrics.rs tests/statusline.rs` and removing `src/git.rs` and `tests/support/stub.rs`.
- No host files (`~/.gemini/antigravity-cli/settings.json`, installed `<macos-home>/.agents/statusline/agy-ccline`) are modified during implementation unless explicitly approved afterward.
