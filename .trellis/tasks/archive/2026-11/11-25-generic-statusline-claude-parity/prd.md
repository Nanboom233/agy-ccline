# Support generic statusline commands with Claude Code payload parity

## Goal

Extend `agy-ccline` to run any Claude Code compatible statusline command via `agy-ccline -- <target> [args...]` with one unified payload-enrichment pipeline, synchronous `.git` and `worktree` metadata reads, asynchronous cached `pr` lookups, a synthetic Claude Code version, and preserved bridge file updates.

## User Value

Users can run any Claude Code statusline tool (such as `ccline`, `ccstatusline`, `starship-claude`, `claude-powerline`, or custom scripts) under `agy` with one uniform CLI and enriched stdin JSON payload, including linked-worktree details and open GitHub PR / GitLab MR state, without target-specific branches, foreground subprocess delays, or resident daemons.

## Background

- **Baseline crate**: Single Rust 2021 binary `agy-ccline` (`Cargo.toml:2`; `src/main.rs` 343 lines, `src/db.rs` 226 lines, `src/metrics.rs` 138 lines, `tests/statusline.rs` 1,105 lines; total 1,812 lines; dependencies `serde_json` and `rusqlite` only; no `unsafe`; installed toolchain `rustc 1.99.0`).
- **Prior cache and artifact rules (`11-23-statusline-refresh-speed-prediction/prd.md`, `.trellis/spec/build/runtime-artifacts.md`)**:
  - Give each runtime directory one fixed owner. Write no wrapper cache files inside `<ccline_dir>/state/` (`~/.claude/ccline/state/`) or `<home>/.cache/`, and avoid fingerprint/mtime invalidation layers. Keep `<home>/.claude/ccline/bridge/<safe>.json` strictly for the `ccline` bridge contract, and keep ephemeral PR lookup cache files in a dedicated `agy-ccline`-owned subdirectory under the OS temporary directory (`std::env::temp_dir()`, `/tmp`).
- **`agy` statusline runner (`research/agy-statusline-command-args.md`, `research/agy-slash-statusline-command.md`, `research/design-review-and-agy-exitcode.md`, `research/async-pr-and-worktree-design-check.md`)**:
  - `types.StatusLineConfig` defines `type`, `command`, `padding`, `enabled`, and `stack_with_default` (no separate `args` field).
  - `agy` (`1.5.16`, updated on host to `1.5.17` on 2026-11-26) expands only a leading `~`/`~/` on `command` and runs `exec.CommandContext(ctx, "sh", "-c", expandedCommand)` with a `300 ms` debounce and `5.0 s` timeout, without `Setpgid` process-group kills.
  - Interactive `/statusline <command>` stores the full trimmed text after `/statusline` verbatim into `statusLine.command`.
  - `(*StatusLineRunner).recordFailure` (`0x103176fd0` in `1.5.16`) disables the status line after 30 consecutive non-zero exits until manually re-enabled; exit code `0` resets the failure counter and renders `stdout`.
  - Background workers spawned with null `stdin`/`stdout`/`stderr` do not hold `agy` pipes open and survive parent exit.
- **Raw `agy` payload (`research/deep-field-audit-agy1516.md`)**: Emits `cwd`, `session_id`, `conversation_id`, `conversation_title`, `transcript_path`, `model.{id,display_name,effort}`, `workspace.{current_dir,project_dir}`, `version`, `context_window`, `exceeds_200k_tokens`, `agent.{name}`, `vim.{mode}`, `cost.{total_usd,subagent_usd,estimated}`, `quota`, `subagents`, `vcs`, `sandbox`, `terminal_width`, and other `agy` fields. Omits `prompt_cache`, `rate_limits`, top-level `effort`, `workspace.{git_worktree,repo}`, `worktree`, `pr`, and `cost.total_api_duration_ms`.
- **Git, worktree, and PR measurements (`research/context-git-and-ccline-actions.md`, `research/pr-and-worktree-feasibility.md`, `research/async-pr-and-worktree-design-check.md`, `research/auth-precheck-and-before-after.md`, `research/git-state-pr-cache-probe.md`)**:
  - Direct `.git` reads measure `11.5 us` median (`13.3 us` p95) versus `18.63 ms` for `git` subprocesses; linked-worktree `.git` admin files expose `name`, `path`, `branch`, main-checkout `original_cwd`, and `original_branch` directly (`ccline v2.0.1` accepts omitted optional `branch` / `original_*` fields).
  - Local `commit`, `push`, and `fetch` operations deterministically update `<commondir>/refs/heads/<branch>`, `<commondir>/refs/remotes/*/<branch>` (or `<commondir>/packed-refs`), and `<gitdir>/FETCH_HEAD` / `<commondir>/FETCH_HEAD`, enabling microsecond `git_token` cache invalidation instead of blind short-interval polling. `gh auth token --no-refresh --hostname <host>` checks local GitHub auth offline in `~2 ms`.
- **Test coupling (`tests/statusline.rs:72-77`)**: All 19 existing tests require a real `ccline` binary via `CCLINE_TEST_BIN`.

## Requirements

1. **Binary name and strict CLI forwarding**:
   - Keep the crate and binary name `agy-ccline`.
   - Accept only `agy-ccline -- <target> [args...]` for user invocations while preserving raw OS argument bytes (`OsString` / `PathBuf`). Reserve internal environment variable `AGY_CCLINE_PR_WORKER=1` exclusively for detached self-reexecuted PR cache refresh workers, and strip `AGY_CCLINE_PR_WORKER` before spawning `<target>` or external CLIs.
   - Remove the hardcoded default `~/.claude/ccline/ccline[.exe]` target and keep zero target-name-specific compatibility branches.
   - When invoked without `AGY_CCLINE_PR_WORKER=1` and with missing `--`, missing `<target>`, or empty `<target>`, return before reading stdin, SQLite, `.git`, cache, or bridge files; print one concise usage error line to `stdout` and exit with code `0`.
   - Expand a leading `~/` (and `~\` on Windows) in `<target>` using the resolved home directory.

2. **Unified Claude Code stdin payload enrichment**:
   - **Synthetic `version`**: Set top-level `version` uniformly to `"2.1.295"` (clears `ccline v2.0.1` `MIN_SUPPORTED = 2.1.153` and highest gate `2.1.293`).
   - **Pass-through fields**: Preserve all unknown and `agy` fields (including `subagents`, `quota`, `vim`, `agent`, `exceeds_200k_tokens`, `vcs`, `sandbox`).
   - **`context_window`**:
     - Overwrite `context_window.total_input_tokens` with `round(used_percentage / 100.0 * context_window_size)` when `context_window_size > 0` and `used_percentage` is finite and non-negative; otherwise keep existing valid `total_input_tokens`, falling back to `current_usage` input sum (`input_tokens + cache_creation_input_tokens + cache_read_input_tokens`).
     - Keep `context_window.total_output_tokens` unmodified.
   - **Synchronous `.git` `workspace` and `worktree` metadata** (direct filesystem reads, zero foreground subprocesses):
     - Walk upward from `workspace.current_dir` (fallback `cwd`) to find `.git`.
     - Emit `workspace.git_worktree` and top-level `worktree` only for verified linked Git worktrees (`<commondir>/worktrees/<id>` with valid `commondir` and `<gitdir>/gitdir` marker; exclude main checkouts, submodules, and ordinary folders named `worktrees`).
     - Populate `worktree` (when top-level `worktree` is absent or null) with `name` (`<id>`), `path` (worktree checkout root), optional `branch` (from `<gitdir>/HEAD` `ref: refs/heads/<branch>`, omitted on detached `HEAD`), and optional `original_cwd` / `original_branch` (from `<commondir>` parent directory and `<commondir>/HEAD` when `<commondir>` is a standard non-bare `.git` directory without custom `core.worktree`; omitted for bare or custom-worktree repositories). Preserve existing non-null `worktree` values.
     - Emit `workspace.repo.{host, owner, name}` from `[remote "origin"]` `url` in `<commondir>/config` (or `.git/config`), handling ASCII case-insensitive section/key names, case-sensitive `"origin"`, unquoted `#`/`;` comments, quoted values/escapes, HTTPS/HTTP/SSH and SCP-like remotes, `.git` suffix removal, and GitLab subgroup paths. Omit on missing, local, or unsupported URLs.
     - Preserve already-populated `workspace.git_worktree` / `workspace.repo` and non-object `workspace` values; create `workspace` with `current_dir` only when absent/null and `workspace` metadata exists.
   - **Asynchronous Git-state-driven `pr` metadata (`pr.{number, url, review_state, kind}`)**:
     - Store PR cache files exclusively in `<temp_dir>/agy-ccline/pr/<user_hash>/` (`std::env::temp_dir()`, with `<user_hash>/` set to `0o700` on Unix and verified non-symlink; never writing to `<ccline_dir>` or `<home>/.cache/`), using one `<hash>.json` record and one `<hash>.lock` lock file per `(provider, host, owner, name, branch)`.
     - Compute a lightweight `git_token` (plus `has_remote_branch`) in `src/git.rs` from the branch tip OID (`refs/heads/<branch>` or `packed-refs`), remote-tracking branch OIDs (`refs/remotes/*/<branch>` or `packed-refs`), and `FETCH_HEAD` mtimes (`<gitdir>/FETCH_HEAD` and `<commondir>/FETCH_HEAD`).
     - When top-level `pr` is absent or null and `repo.{host, owner, name}`, current branch, `git_token`, and checkout root exist for a supported GitHub (`github`) or GitLab (`gitlab`) host:
       - Foreground reads `<pr_cache_dir>/<hash>.json` synchronously without foreground subprocesses or cache writes, verifying stored `(provider, host, owner, name, branch)` identity. When `state == "open"`, populate `pr` (preserving display across same-branch background refreshes until updated); otherwise omit `pr`.
       - Trigger a background refresh when the record is missing/mismatched, OR when `state` is `"open"`/`"none"` and `record.git_token != current_git_token` (instant refresh on `commit`, `push`, `fetch`, `pull`, or `gh pr merge`), OR when `now >= refresh_at` (`u64::MAX` for unpushed `"none"` branches where `has_remote_branch == false` so local-only branches never poll by time; `300 s` low-frequency fallback for `"open"` or pushed `"none"` to catch remote web-UI approvals/PR creation; `3600 s` for `"unavailable"` and `60 s` for `"error"`, ignoring `git_token` changes during failure backoffs).
       - When refresh is needed and `<hash>.lock` is not locked, spawn `std::env::current_exe()` detached (`AGY_CCLINE_PR_WORKER=1`, null `stdin`/`stdout`/`stderr`, Unix `process_group(0)`, Windows `CREATE_NO_WINDOW | DETACHED_PROCESS`).
       - The background worker acquires an exclusive non-blocking `File::try_lock()` on `<hash>.lock`, re-checks `<hash>.json` freshness against current `(git_token, now)`, prechecks CLI installation and authentication (`gh auth token --no-refresh --hostname <host>` or `glab auth status --hostname <host>` with null stdio; if missing or non-zero exit, writes `state: "unavailable"`, `refresh_at: now + 3600`, `pr: null` and exits), verifies checkout branch identity before and after lookup, runs `gh pr view --json number,url,state,isDraft,reviewDecision` (GitHub) or `glab mr list --source-branch <branch> --per-page 1 -F json` (GitLab) in the checkout root with non-interactive environment flags and a `10 s` timeout (killing and reaping timed-out children), and atomically writes `<hash>.json` with `git_token` and state (`"open"` `300 s`, `"none"` `u64::MAX` if unpushed else `300 s`, `"unavailable"` `3600 s`, `"error"` `60 s`). All cache and CLI errors are non-fatal and never expose credentials or stderr.
   - **Cost and API duration**:
     - Copy `cost.total_usd` to `cost.total_cost_usd` when `cost.total_cost_usd` is absent.
     - Populate `cost.total_api_duration_ms` (when absent) with the session-wide sum of valid `finished_generating_at - created_at` spans from completed `step_type = 15, status = 3` rows (independent of token-count filtering; not reset on checkpoints), creating `cost` when absent/null and the sum is positive. Preserve non-object `cost`.
   - **Session, effort, and rate limits**:
     - Copy non-empty `conversation_title` to `session_name` when `session_name` is absent or empty.
     - Copy non-empty `model.effort` to `effort.level` when `effort` is absent or null, and strip a matching trailing ASCII case-insensitive `({effort})` suffix (plus preceding whitespace) from `model.display_name` when the remaining name is non-empty so `agy`'s embedded effort label does not duplicate `effort.level` in Claude Code statusline tools.
     - Map `quota` (`gemini-5h`/`3p-5h`, `gemini-weekly`/`3p-weekly`) to `rate_limits.{five_hour, seven_day}` when `rate_limits` is absent.
   - **Prompt cache (`prompt_cache`)**:
     - When stdin `prompt_cache` is absent and SQLite `requests > 0`, emit `caching_observed`, `requests`, `hit_ratio`, `misses`, `expected_rebuilds` (integer proxy count of `step_type = 23` checkpoints followed by a completed planner step with tokens > 0), `last_miss_at` (epoch seconds of latest heuristic miss, or `null` when `misses == 0`), and existing `last_miss_cause` (`{"causes": ["<age> missed <tokens>"]}` when a miss exists).

3. **Unified sideband bridge preservation**:
   - Preserve the existing `<home>/.claude/ccline/bridge/<safe>.json` lifecycle (`v: 1`, `session`, `updated_at`, `turn`, `context`, read-before-write dedup, hourly refresh, `SQLITE_BUSY` retention, non-busy error deletion) uniformly across all foreground runs.
   - Keep missing-home, bridge, and PR-cache filesystem errors non-fatal so target execution always proceeds.

4. **Child process execution and diagnostics**:
   - Spawn `<target>` with `[args...]` directly (no extra shell), pipe enriched JSON to `stdin`, set `stderr` to null, strip `AGY_CCLINE_PR_WORKER`, and forward `COLUMNS` when `terminal_width > 0`.
   - Keep the background stdout reader thread and `50 ms` post-exit drain so detached grandchildren cannot hang stdout.
   - Forward raw child stdout only when child exits with code `0`.
   - When spawning `<target>` fails, print a concise single-line error to `stdout` without exposing child arguments or secrets and exit with code `0`.

5. **Decoupled cross-platform test suite**:
   - Provide a self-contained Rust test helper (`tests/support/stub.rs`, keeping all test code inside `tests/` with no `examples/` directory) so `cargo test` and `cargo test --test statusline` pass without `CCLINE_TEST_BIN`, covering CLI validation, argument forwarding, unified JSON enrichment, `.git` and `worktree.*` fixtures (normal repo, HTTPS/SSH/SCP with GitLab subgroup, linked worktree with branch/detached HEAD/bare repo, submodule gitfile, `worktrees/` folder name, comments/quoting, missing origin), async `pr.*` cache + detached worker refresh under isolated `TMPDIR`/`TMP`/`TEMP` via mock `gh`/`glab` on isolated `PATH` (GitHub open/draft/merged/no-PR/missing-or-unauthed `3600 s` cache, GitLab open MR with `kind: "mr"`, lock dedup, zero files in `<ccline_dir>/state/` or `<home>/.cache/`), bridge lifecycle, `COLUMNS`, spawn failure diagnostic, and detached-grandchild stdout drain.
   - Retain real-`ccline` rendering checks as an optional subset gated on `CCLINE_TEST_BIN`.

## Acceptance Criteria

- [ ] Running `agy-ccline` without valid `-- <target>` (and without `AGY_CCLINE_PR_WORKER=1`) prints a single-line usage error to `stdout`, exits with code `0`, and performs no stdin read, SQLite read, `.git` read, cache/bridge write, or child spawn.
- [ ] Running `agy-ccline -- <target> [args...]` forwards exact OS arguments (with leading `~/` expansion on `<target>` and `AGY_CCLINE_PR_WORKER` stripped), sets `COLUMNS` from positive `terminal_width`, writes enriched stdin JSON, and outputs raw child stdout on exit `0` (or a safe stdout error line with exit `0` if spawn fails).
- [ ] Enriched stdin JSON uniformly contains `version: "2.1.295"`, preserved `agy` fields (`subagents`, `quota`, `vim`, `agent`), percentage-derived `context_window.total_input_tokens`, untouched `context_window.total_output_tokens`, unconditional `effort.level`, `session_name`, `rate_limits`, `cost.total_cost_usd`, `cost.total_api_duration_ms`, synchronous `.git` `workspace.git_worktree` / `workspace.repo.{host,owner,name}` / top-level `worktree.{name,path,branch?,original_cwd?,original_branch?}`, cached `pr.{number,url,review_state?,kind?}`, and `prompt_cache` (`caching_observed`, `requests`, `hit_ratio`, `misses`, `expected_rebuilds`, `last_miss_at`, `last_miss_cause`).
- [ ] Foreground runs never wait on `gh` or `glab` and write nothing to `<ccline_dir>/state/`, `<ccline_dir>/pr/`, or `<home>/.cache/`; `<temp_dir>/agy-ccline/pr/<user_hash>/<hash>.json` invalidates immediately on `git_token` changes (`commit`, `push`, `fetch`), suppresses time polling on unpushed `"none"` branches (`u64::MAX`), uses `300 s` fallback for remote web changes on `"open"` / pushed `"none"`, and backs off `3600 s` on `"unavailable"` / `60 s` on `"error"` under `File::try_lock()`.
- [ ] Bridge files remain at `<home>/.claude/ccline/bridge/<safe>.json` with existing dedup, `SQLITE_BUSY` retention, non-busy deletion, and non-fatal write failures.
- [ ] `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` (with `CCLINE_TEST_BIN` unset), `cargo test --test statusline`, `CCLINE_TEST_BIN=<path> cargo test`, and installed cross-target `clippy` (`x86_64-unknown-linux-musl`, `x86_64-pc-windows-gnu`) pass with zero warnings.

## Out of Scope

- **Deferred by user (2026-11-25)**: Upgrading `omp` (`19.1.1 -> 19.2.0`), updating `<macos-home>/Code/O/omp-better-tui`, and syncing `~/.omp/agent/config.yml`.
- Foreground `git`, `gh`, or `glab` subprocess waits, long-lived resident daemons, multi-layer/fingerprint caches, or writing wrapper cache files into `<ccline_dir>` or `<home>/.cache/`.
- Extra user CLI flags (`--json`, `--sh`, `--ccline`), external config files, target-name `ccline` branches, or zero-argument `ccline` fallback.
- Unavailable fields (`prompt_id`, `workspace.added_dirs`, `output_style`, `cost.total_duration_ms`, `cost.total_lines_added/removed`, `fast_mode`, `thinking.enabled`, `rate_limits.spend_limit`, `prompt_cache.{warm,ttl,expires_at}`).
- Modifying host `settings.json`, deploying binaries, or creating Git commits without explicit user approval.
