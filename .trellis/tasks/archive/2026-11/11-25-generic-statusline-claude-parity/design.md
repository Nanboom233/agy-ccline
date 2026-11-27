# Technical Design — Generic Statusline Commands with Claude Code Parity

## Architecture and Ownership

One Rust 2021 binary crate (`agy-ccline`) with four cohesive source modules, zero new Cargo dependencies (`serde_json` and `rusqlite` only), no `src/lib.rs`, and no `unsafe`:

- `src/main.rs`: entry routing (`AGY_CCLINE_PR_WORKER=1` worker vs user CLI), CLI validation and `~/` expansion, stdin JSON parsing, unified payload enrichment, `<home>/.claude/ccline/bridge/<safe>.json` lifecycle, and child process execution.
- `src/git.rs`: cohesive Git and PR module owning synchronous `.git` parsing (`GitMetadata`: checkout root, current branch, `git_token`, `has_remote_branch`, `workspace.git_worktree`, `workspace.repo`, top-level `worktree`) and asynchronous single-record PR/MR caching under `<temp_dir>/agy-ccline/pr/<user_hash>/` (`resolve_pr`, `run_worker_from_args`, `File::try_lock()`, `gh`/`glab` translation).
- `src/metrics.rs`: session metrics from SQLite planner and checkpoint rows (`TurnMetrics`, `SessionMetrics`, `total_api_duration_ms`, `expected_rebuilds`). Imports `db`.
- `src/db.rs`: read-only SQLite + WAL inspection and protobuf metadata decoding (unchanged ownership).

Import graph is strictly acyclic and one-way: `main -> {db, metrics, git}` and `metrics -> db`. `git` calls `crate::resolve_home_dir` and `crate::write_json_atomic` only for cache path and atomic writes (no duplicate helpers).

Runtime directory ownership (`.trellis/spec/build/runtime-artifacts.md`):
- `<home>/.claude/ccline/` remains owned by `ccline`; `agy-ccline` touches only `<home>/.claude/ccline/bridge/<safe>.json` per the existing bridge contract.
- `<temp_dir>/agy-ccline/pr/<user_hash>/` (`std::env::temp_dir()`, shared parents `agy-ccline/` and `pr/` created with `0o1777` when newly created on Unix and leaf `<user_hash>/` created with `0o700` and verified real non-symlink directory, where `<user_hash>` hashes `resolve_home_dir()` or `USER`/`USERNAME`) is owned exclusively by `agy-ccline` (never `<home>/.cache/` and never `<ccline_dir>/state/` or `<ccline_dir>/pr/`).

## CLI Contract and Error Policy (`src/main.rs`)

1. **Detached worker check first**:
   - If `std::env::var_os("AGY_CCLINE_PR_WORKER").as_deref() == Some(OsStr::new("1"))`, run `git::run_pr_worker_from_args(std::env::args_os())` and exit `0`.
2. **User CLI validation**:
   - Parse `std::env::args_os()` without lossy UTF-8 conversion: require `args.len() >= 3`, `args[1] == OsStr::new("--")`, and non-empty `target = args[2]`. Collect `target_args = &args[3..]`.
   - On invalid or missing arguments, return immediately before reading stdin, SQLite, `.git`, cache, or bridge files; print one concise line to `stdout` and exit `0`:
     - Missing/empty target: `agy-ccline: missing target command; use agy-ccline -- <target> [args...]`
     - Missing `--` separator: `agy-ccline: expected '--' before target; use agy-ccline -- <target> [args...]`
   - Rationale (`research/design-review-and-agy-exitcode.md`): `agy` permanently disables the status line after 30 consecutive non-zero exits (`recordFailure`), whereas exit `0` displays `stdout` and resets the failure counter.
3. Expand a leading `~/` (and `~\` on Windows) in `target` when `resolve_home_dir()` succeeds; preserve all remaining `OsString` bytes untouched.

## Unified Payload Transforms (`src/main.rs`)

Applied uniformly to every foreground run after parsing stdin JSON object:

1. **Synthetic `version`**: Set `input["version"] = "2.1.295"` unconditionally (documented as a synthetic compatibility version for `ccline v2.0.1` gates `2.1.153..=2.1.293`).
2. **Pass-through fields**: Keep `subagents`, `quota`, `vim`, `agent`, `exceeds_200k_tokens`, and all other incoming fields untouched.
3. **`context_window` (`resolve_input_context`)**:
   - When `context_window_size > 0` and `used_percentage` is finite and `>= 0.0`, overwrite `context_window.total_input_tokens` with `round(used_percentage / 100.0 * context_window_size)`.
   - Otherwise keep existing valid `total_input_tokens`, falling back to `current_usage.input_tokens + cache_creation_input_tokens + cache_read_input_tokens` for bridge accounting.
   - Leave `context_window.total_output_tokens` untouched.
4. **`effort`**: When `effort` is absent or null and `model.effort` is a non-empty string, set `effort = {"level": <model.effort>}` unconditionally, and strip a matching trailing ASCII case-insensitive `({effort})` suffix (with preceding whitespace trimmed) from `model.display_name` if the resulting name is non-empty (normalizing `agy`'s `"Gemini 4 Neon (XHigh)"` to Claude Code's `"Gemini 4 Neon"` + `effort.level: "xhigh"` without duplicate labels).
5. **`session_name`**: Copy non-empty `conversation_title` when `session_name` is absent or empty.
6. **`rate_limits`**: Map `quota` (`gemini-5h`/`3p-5h`, `gemini-weekly`/`3p-weekly`) into `rate_limits.{five_hour, seven_day}` when `rate_limits` is absent/null, without removing `quota`.
7. **`cost`**:
   - Copy `cost.total_usd` to `cost.total_cost_usd` when `cost` is an object and `total_cost_usd` is absent/null.
   - When `metrics.total_api_duration_ms > 0`: create `cost = {"total_api_duration_ms": sum}` if `cost` is absent/null, or insert `total_api_duration_ms` if `cost` is an object and the key is absent/null. Preserve non-object `cost`.
8. **`prompt_cache`**:
   - When `prompt_cache` is absent/null and `metrics.requests > 0`, emit `caching_observed: true`, `requests`, `hit_ratio`, `misses`, `expected_rebuilds`, `last_miss_at` (`epoch_sec` or `null`), and existing `last_miss_cause` (`{"causes": ["<age> missed <tokens>"]}` when `last_miss` is `Some`).
9. **Synchronous `.git` `workspace` and `worktree` metadata**:
   - Resolve `start_dir` from `workspace.current_dir` (fallback `cwd`) and call `git::read_workspace_metadata(start_dir)` once.
   - If `git_worktree` or `repo` is `Some`: create `workspace = {"current_dir": start_dir_str}` when `workspace` is absent/null (preserving non-object `workspace`), and insert `git_worktree` / `repo: {"host", "owner", "name"}` where absent/null.
   - If `worktree_info` is `Some` and top-level `worktree` is absent/null: insert `worktree` object with `name`, `path`, and optional non-empty `branch`, `original_cwd`, `original_branch`.
10. **Asynchronous cached `pr` metadata**:
    - When top-level `pr` is absent/null and `git_meta` provides `(checkout_root, branch, repo)`, call `git::resolve_pr(&git_meta, home.as_deref(), now_secs)`. (`cache_dir` and PR `git_token` ref scans run inside `resolve_pr` only after provider validation and active failure-backoff checks, so non-Git, detached-HEAD, unsupported-host, and backoff ticks avoid cache-dir stats and ref/packed-refs scans.)
    - If `Some(pr_value)` is returned, set `input["pr"] = pr_value`.

## Direct `.git` and Worktree Reader (`src/git.rs`)

```rust
pub(crate) struct RepoInfo {
    pub(crate) host: String,
    pub(crate) owner: String,
    pub(crate) name: String,
}

pub(crate) struct WorktreeInfo {
    pub(crate) name: String,
    pub(crate) path: String,
    pub(crate) branch: Option<String>,
    pub(crate) original_cwd: Option<String>,
    pub(crate) original_branch: Option<String>,
}

pub(crate) struct GitMetadata {
    pub(crate) checkout_root: Option<PathBuf>,
    pub(crate) branch: Option<String>,
    pub(crate) git_worktree: Option<String>,
    pub(crate) repo: Option<RepoInfo>,
    pub(crate) worktree: Option<WorktreeInfo>,
    // Private normalized gitdir/commondir paths reused lazily by PR token computation.
}

pub(crate) fn read_workspace_metadata(start_dir: &Path) -> GitMetadata
```

Rules (read-only, zero subprocesses, never panics):

1. **Upward discovery**: Walk `start_dir` ancestors for `.git` using one `fs::metadata(&marker)` per level; record `checkout_root` as the directory containing `.git`.
2. **`HEAD` branch parser**: Read `<gitdir>/HEAD`, trim `\r\n`, and extract `<branch>` only when prefixed by `ref: refs/heads/` with a non-empty remainder (preserving `/` in branch names such as `feature/sub`). Return `None` on raw detached SHA or non-branch refs.
3. **Normal `.git` directory**: `git_worktree = None`, `worktree = None`, `branch` from `<checkout_root>/.git/HEAD`, config at `<checkout_root>/.git/config`.
4. **`.git` file (`gitdir: <path>`)**:
   - Strip `\r\n` and surrounding whitespace after `gitdir:`; resolve relative `<path>` against `checkout_root`.
   - Read `<gitdir>/commondir` if present (resolved relative to `<gitdir>`); effective config is `<commondir>/config` when present, else `<gitdir>/config`.
   - **Verified linked-worktree check**: Populate `git_worktree = Some(<id>)` and `worktree = Some(WorktreeInfo { ... })` only when `commondir` resolves cleanly, `<gitdir>/gitdir` exists, `<gitdir>`'s parent is named `"worktrees"`, and `<gitdir>`'s grandparent matches normalized `<commondir>`.
   - **`original_cwd` and `original_branch`**: Parse `[core]` `bare` and `worktree` from `<commondir>/config` (Git bool rules: bare key without `=` is `true`; `true`/`yes`/`on`/non-zero int is `true`; `false`/`no`/`off`/`0`/empty is `false`; unset defaults to `false` when `<commondir>` basename is `.git`). When `bare == false`, `core.worktree` is unset, and `<commondir>` is named `.git` with a parent directory `<main_root>`, set `original_cwd = Some(<main_root>)` and `original_branch = parse_head(<commondir>/HEAD)`. Otherwise omit both `original_*` fields.
5. **Lazy branch state token (`read_branch_state` -> `git_token` and `has_remote_branch`, `research/git-state-pr-cache-probe.md`)**:
   - Computed only when PR cache freshness actually requires it (never for non-Git paths, detached `HEAD`, unsupported hosts, input-provided `pr`, or active `unavailable`/`error` backoff windows, and in workers only after acquiring `<hash>.lock`):
     - Read `<commondir>/packed-refs` at most once per call.
     - Resolve local `head_oid` from `<commondir>/refs/heads/<b>` (falling back to `<commondir>/packed-refs`).
     - Scan `<commondir>/refs/remotes/*` (using `entry.file_type()`) and `<commondir>/packed-refs` `refs/remotes/*` for exact `<b>` into a `BTreeMap` keyed by full ref name (loose wins over packed, `O(R log R)` deterministic order); set `has_remote_branch = !map.is_empty()`.
     - Read modification timestamps (`mtime` sec + nsec) of `<gitdir>/FETCH_HEAD` and, when `gitdir != commondir`, `<commondir>/FETCH_HEAD` (reusing the single stat on main checkouts; do NOT hash global `packed-refs` mtime).
     - Hash `(head_oid, remote_pairs, gitdir_fetch_head_mtime, commondir_fetch_head_mtime)` with 64-bit FNV-1a into `git_token`. (Changes immediately on `commit`, `push`, `fetch`, `pull`, `rebase`; stays constant on `git status`, `git gc`, unrelated tag/branch repacks, and idle refreshes.)
6. **Local `[remote "origin"]` and URL parsing**:
   - Scan `<commondir>/config` directly for the 3 needed fields (`bare`, `worktree`, `[remote "origin"]` `url`; ASCII case-insensitive section/key, case-sensitive `"origin"`, unquoted `#`/`;` comments stripped, `"` quoting with `\"` / `\\` escapes, last-value-wins).
   - Support `https://`, `http://`, `ssh://` (stripping optional `user[:pass]@` and `:port`) and SCP-like `[user@]host:path` (rejecting 1-letter Windows drive paths and `file://`), strip trailing `.git`, and preserve multi-segment GitLab `owner` namespaces via `rsplit_once('/')`.

## Git-State-Driven Asynchronous PR Cache and Worker (inside `src/git.rs`)

1. **Provider selection**:
   - Match lowercase `repo.host` to `enum Provider { GitHub, GitLab }`: `github.com` / `*.github.com` / `github.*` -> `GitHub` (`gh`); `gitlab.com` / `*.gitlab.com` / `gitlab.*` -> `GitLab` (`glab`); otherwise return `None` without touching the cache directory, scanning refs, or spawning.
2. **Single cache schema (`<temp_dir>/agy-ccline/pr/<user_hash>/`)**:
   - Directory: `std::env::temp_dir().join("agy-ccline").join("pr").join(user_hash)` (reusing already-resolved `home` when computing `user_hash`). Fast-path warm check (`symlink_metadata` on `<user_hash>` = 1 syscall when already present and non-symlink); on cold creation, create shared parents with `0o1777` and leaf `<user_hash>` with `0o700` on Unix and verify real non-symlink directories; isolated in tests via `TMPDIR` / `TMP` / `TEMP`.
   - Key `<hash>`: 16-char hex FNV-1a 64-bit hash over `(provider, host, owner, name, branch)`.
   - Cache file `<hash>.json`:
     `{ "v": 1, "provider", "host", "owner", "name", "branch", "git_token": u64, "state": "open" | "none" | "unavailable" | "error", "refresh_at": u64, "pr": null | { "number": u64, "url": String, "review_state"?: String, "kind"?: "mr" } }`.
   - Lock file `<hash>.lock`: separate stable file locked via `std::fs::File::try_lock()`.
3. **Refresh predicate (`needs_refresh`)**:
   - Missing or mismatched `(v, provider, host, owner, name, branch)` -> `true`.
   - `state == "unavailable"` or `state == "error"` -> `now >= refresh_at` (checked BEFORE computing `git_token` so active backoffs skip ref/packed-refs scans and ignore commit changes).
   - `state == "open"` or `state == "none"` -> compute `git_token` lazily and refresh if `record.git_token != git_token || now >= refresh_at` (refreshes immediately on any `commit`/`push`/`fetch`, never polls by time on unpushed `"none"` branches where `refresh_at == u64::MAX`, and re-checks remote web state every `300 s` when `"open"` or pushed `"none"`).
4. **Foreground path (`resolve_pr`, read-only on `<hash>.json`)**:
   - Validate `(checkout_root, branch, repo, provider)` first; resolve `cache_dir` only afterward.
   - Read `<hash>.json` (borrowing `Identity<'a>` with zero string clones and moving `pr` out with `Value::take()`).
   - Evaluate `needs_refresh` (computing `git_token` lazily only when a valid record is `open`/`none` or missing? Note: foreground only needs `git_token` when a valid record is `open`/`none`; missing/invalid records already need refresh without scanning refs!).
   - If `needs_refresh`:
     - Probe `<hash>.lock` with non-blocking `try_lock()`. If locked, return `cached_pr`.
     - Drop probe lock and spawn `std::env::current_exe()` with `AGY_CCLINE_PR_WORKER=1`, compact 3-arg argv `[cache_dir, checkout_root, branch]`, `stdin/stdout/stderr = Stdio::null()`, Unix `process_group(0)`, and Windows `creation_flags(0x08000000 | 0x00000008)`. Ignore spawn errors.
   - Return `cached_pr` (consumed by value, zero clones).
5. **Detached worker path (`run_pr_worker_from_args`)**:
   - Parse `[cache_dir, checkout_root, branch]`, read lightweight `git_meta = read_workspace_metadata(&checkout_root)` (no ref scan yet), validate `git_meta.branch == Some(branch)` and supported `(repo, provider)`.
   - Open `<hash>.lock` and call `try_lock()`; exit if busy. Hold lock until exit.
   - Re-read `<hash>.json`; exit if `!needs_refresh` (lazily computing `pre_state = read_branch_state(...)` only when needed to compare against an `open`/`none` record).
   - **Precheck CLI install and authentication** (`AGY_CCLINE_PR_WORKER` removed, `NO_COLOR=1`, `GH_PROMPT_DISABLED=1`, `GH_NO_UPDATE_NOTIFIER=1`, `GLAB_CHECK_UPDATE=false`, `stdin/stdout/stderr = Stdio::null()`, zero reader threads spawned, `10 s` deadline with `1, 2, 4, 8 -> 25 ms` poll backoff):
     - GitHub: `gh auth token --no-refresh --hostname <host>` (purely local/offline).
     - GitLab: `glab auth status --hostname <host>`.
     - On spawn `NotFound` or non-zero exit (or timeout): write `state: "unavailable"`, `git_token: pre_state.git_token`, `refresh_at: now + 3600`, `pr: null` atomically and exit `0`.
   - Run lookup CLI in `checkout_root` with null `stdin`, piped `stdout`/`stderr` drained concurrently in reader threads (copying up to `64 KiB`, then draining remaining bytes to `io::sink()` until EOF, returning captured bytes over `mpsc::sync_channel(1)`), and a `10 s` overall deadline (`try_wait` loop sleeping `1, 2, 4, 8 -> 25 ms`; `kill()` + `wait()` on timeout or `try_wait` error; bounded channel `recv_timeout` after child exit so inherited pipes never hang the worker or lock), then re-read lightweight `post_git = read_workspace_metadata(&checkout_root)` and exit without writing if `post_git.branch.as_deref() != Some(branch)` before computing `post_state = read_branch_state(...)`:
     - Let `none_refresh_at = if post_state.has_remote_branch { now + 300 } else { u64::MAX }`.
     - **GitHub**: `gh pr view --json number,url,state,isDraft,reviewDecision`
       - Exit `0` + `state == "OPEN"` + `number > 0` + non-empty `url`: write `state: "open"`, `git_token: post_state.git_token`, `refresh_at: now + 300`, `pr: Some(...)`.
       - Exit `0` with `state != "OPEN"`, or exit `1` with ASCII case-insensitive `"no pull requests found"` in stderr: write `state: "none"`, `git_token: post_state.git_token`, `refresh_at: none_refresh_at`, `pr: null`.
       - Exit `4` (auth failure): write `state: "unavailable"`, `git_token: post_state.git_token`, `refresh_at: now + 3600`, `pr: null`.
       - Any other exit/timeout/spawn/incomplete-drain error: write `state: "error"`, `git_token: post_state.git_token`, `refresh_at: now + 60`, `pr: null`.
     - **GitLab**: `glab mr list --source-branch <branch> --per-page 1 -F json`
       - Exit `0` + JSON array with first item `iid > 0`, non-empty `web_url`, and `state` equal to `"opened"` (or absent): write `state: "open"`, `git_token: post_state.git_token`, `refresh_at: now + 300`, `pr: Some(...)` (`kind: "mr"`).
       - Exit `0` + empty array `[]` (or non-open item): write `state: "none"`, `git_token: post_state.git_token`, `refresh_at: none_refresh_at`, `pr: null`.
       - Exit with `401` / `authentication` / `glab auth login` in stderr: write `state: "unavailable"`, `git_token: post_state.git_token`, `refresh_at: now + 3600`, `pr: null`.
       - Any other exit/timeout/spawn/incomplete-drain error: write `state: "error"`, `git_token: post_state.git_token`, `refresh_at: now + 60`, `pr: null`.

## Metrics, Database, Bridge, and Child Execution

- **`src/db.rs` & `src/metrics.rs`**:
  - Keep existing WAL locking discipline (`wal_metadata.is_none()` for `immutable=1`, with guarded empty-WAL fallback; do NOT widen `immutable=1` to zero-length `-wal` files because `agy` executes `PRAGMA wal_checkpoint(TRUNCATE)` between turns and `immutable=1` skips all SQLite locks).
  - Query planner and checkpoint rows via 2-arm `UNION ALL ... ORDER BY idx` (keeping `idx` in `SELECT`) so SQLite merges `idx_steps_step_type` arms in order without a temporary B-tree sort.
  - Stream decoded `Step` rows directly into a fresh `MetricsAccumulator` via a fold/callback helper (`for_each_step`, discarding partial state before any empty-WAL retry) instead of collecting an intermediate `Vec<Step>` (preserving one-way `metrics -> db` dependency).
  - Set `PRAGMA mmap_size = 1_073_741_824` after opening the SQLite connection (approved by user; cuts warm `M=330..601` child CPU by `2.1–2.7 ms` while preserving normal SQLite locking).
  - Accumulate `total_api_duration_ms: u64` on valid `step_type = 15, status = 3` timestamps (`created_at <= finished_generating_at`) before token-validity filtering and without checkpoint resets; count `expected_rebuilds: u64` via `pending_rebuild` set on `step_type = 23` and cleared on the next completed planner step with `total_tokens > 0`.
- **Bridge (`src/main.rs`)**: Keep `<home>/.claude/ccline/bridge/<safe>.json` path resolution, atomic writes (creating parent directory lazily only on `ErrorKind::NotFound`), dedup, hourly refresh, `SQLITE_BUSY` retention, and non-busy deletion unchanged, while making missing-home and bridge I/O errors non-fatal so `<target>` always runs. Keep `read_to_end` + `serde_json::from_slice` for stdin (faster than `from_reader` and preserves `Interrupted` retry).
- **Child spawn (`src/main.rs`)**: Run `Command::new(&target).args(&args[3..])` with `env_remove("AGY_CCLINE_PR_WORKER")`, `COLUMNS` from positive `terminal_width`, piped `stdin`/`stdout`, null `stderr`, background stdout reader + single `Instant::now() + 50 ms` total post-exit drain deadline (returning immediately on non-zero target exit without draining/allocating output), and safe single-line stdout diagnostic (`agy-ccline: failed to start <target_name>`, built lazily on error, exit `0`) on spawn failure.

## Test Architecture (`tests/support/stub.rs` + `tests/statusline.rs`)

- `tests/support/stub.rs` (stdlib only, kept inside `tests/` with no `examples/` directory and no `Cargo.toml` changes) serves both as target statusline stub (`--capture`, `--env-columns`, `--args`, `--out`, `--exit`, `--hold-stdout`, `--trickle-stdout`) and as mock `gh` / `glab` when copied into a test temp `PATH` directory (`STUB_CLI_AUTH_EXIT`, `STUB_CLI_STDOUT_FILE`, `STUB_CLI_STDERR`, `STUB_CLI_EXIT`, `STUB_CLI_SLEEP_MS`, `STUB_CLI_RECORD_DIR`), adding zero test hooks to production `src/`.
- `tests/statusline.rs` includes `#[allow(dead_code)] #[path = "support/stub.rs"] mod stub;` so `cargo fmt`, `clippy --all-targets`, and cross-target `clippy` validate `tests/support/stub.rs` automatically, and compiles it once via `OnceLock` + `rustc` into Cargo's `target/<profile>/` directory so `cargo test` and `cargo test --test statusline` work directly without any separate example build step.
- `tests/statusline.rs` runs all wrapper, `.git`, `worktree.*`, async `pr.*` (isolated via `TMPDIR`/`TMP`/`TEMP`, verifying zero files in `<ccline_dir>/state/`, `<ccline_dir>/pr/`, or `<home>/.cache/`), SQLite metrics, bridge, and process-drain tests against `stub` with `CCLINE_TEST_BIN` unset, and runs real-`ccline` rendering checks when `CCLINE_TEST_BIN` is set.

## Trade-offs and Rollback

- **Git-state-driven PR cache in `/tmp`**: Invalidating immediately on `git_token` (`head_oid` + remote-tracking OIDs + `FETCH_HEAD` mtimes) gives zero-delay refresh on `commit`/`push`/`fetch` and zero background polling on unpushed branches, while a `300 s` fallback catches remote-only web UI updates (`3600 s` backoff when `gh`/`glab` is missing or unauthenticated).
- **Normalized `model.display_name` + `effort.level`**: Trimming `agy`'s trailing `({effort})` suffix when moving `model.effort` into `effort.level` gives all Claude Code statusline tools clean model names plus `effort.level` without duplicate thinking-mode labels.
- **Rollback**: Reverting the task's source changes and removing `<temp_dir>/agy-ccline/` cleanly restores prior behavior.
