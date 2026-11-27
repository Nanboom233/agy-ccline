# Bloat, Over-Defense, and `pr` -> `git` Merge Audit

Date: 2026-11-26. Read-only audit by two `gemini-4-hydrogen` subagents across all 7 Rust files (`4,388` total lines).

## Baseline LOC
- `src/git.rs`: 570
- `src/pr.rs`: 633 (`git.rs + pr.rs` = 1,203)
- `src/main.rs`: 595
- `src/db.rs`: 275
- `src/metrics.rs`: 179
- `examples/stub.rs`: 197
- `tests/statusline.rs`: 1,939

## Confirmed Bugs Caught
1. `src/main.rs:526`: Calls `pr::cache_dir()` before checking whether the path is a Git repository or supported GitHub/GitLab host, causing 6 `lstat` calls and directory creation on non-Git or unsupported-host runs.
2. `src/main.rs:391, 411`: `match object.get_mut("cost")` hits `Some(_) => {}` when `cost` is `Value::Null`, failing to create `cost` when `total_api_duration_ms > 0`.
3. `src/pr.rs:352-355`: Spawns and joins 2 OS threads even when `capture_output == false` (`Stdio::null()`).
4. `tests/statusline.rs:1336, 1607`: `github_draft_and_pending_review_states_map` misses `"pending"`; `unknown_host_and_missing_repo_skip_worker_entirely` misses the no-repo case.

## Merge & Bloat Cuts (Preserving Standard Rustdoc & STE)
1. **Merge `src/pr.rs` into `src/git.rs`** (remove `src/pr.rs` and `mod pr;`; 4 cohesive modules: `main.rs`, `git.rs`, `metrics.rs`, `db.rs`; move `cache_dir` inside `resolve_pr` after provider check; drop cross-module exports `fnv1a`, `fnv1a_with`, `cache_dir`).
2. **Simplify merged `src/git.rs`** (`1,203 -> ~820-870` lines with full standard rustdoc):
   - Replace generic `GitConfig` (`Vec` of 4-tuples + `parse_section_header` + `unescape_quoted` + `GitConfig::extend`) and untested `extensions.worktreeConfig`/`config.worktree` layering with a direct 3-field scanner (`bare`, `worktree`, `origin_url`) over `<commondir>/config` (matching `prd.md`).
   - Delete `resolve_git_path` (`Path::join`), duplicate `read_line`/`normalize`/dead `!id.is_empty()` in `find_layout`, redundant `.is_file()` pre-stats, dead `remote.is_empty()`, and the unnecessary tuple wrapper in `worktree` assembly.
   - Read `<commondir>/packed-refs` once instead of twice; use `rsplit_once('/')` in `parse_remote_url`.
   - Fast-path warm `cache_dir` (1 `symlink_metadata` on `<user_hash>` instead of 6 `lstat` calls); drop pre-`create_dir` duplicate `symlink_metadata` while keeping Unix `0o1777` shared parents + `0o700` non-symlink leaf on creation.
   - Spawn reader threads in `run_cli` only when `capture_output == true`; simplify `drain_capped` via `io::copy` + `take(65536)` + `io::sink()`; allocate lowercased `stderr` only on non-zero exit; merge `precheck` provider dispatch.
   - Return `Option<CacheRecord>` from `read_record` (drop `.flatten()`); merge `build_cache_value` + `write_cache`; borrow `Identity<'a>` (drop 4 `String` clones per tick); use `enum Provider { GitHub, GitLab }`; deduplicate `FNV_OFFSET`; shrink worker argv from 7 to 3 args (`[cache_dir, checkout_root, branch]`).
3. **Simplify `src/main.rs`** (`595 -> ~535-550` lines with full standard rustdoc):
   - Fix `workspace` triple lookup, `rate_limits` double lookup, `model` triple lookup + `display_name` clone, `quota.cloned()` allocation, `cost: null` bug + duplicate `api_ms` check, duplicate `input.as_object_mut()`, speculative `now.and_then` gating, repeated `(now_ms / 1000)`, duplicate CLI error branch, `stdin` buffer via `serde_json::from_reader`, and inconsistent `insert_when_null`.
4. **Minor polish in `src/db.rs`** (code already lean): simplify `modified_ms` with `.max()` and drop unused `idx` from `SELECT` list. `src/metrics.rs` needs zero code changes.
5. **Simplify `examples/stub.rs` (`197 -> ~145`) and `tests/statusline.rs` (`1,939 -> ~1,480`)**:
   - Iterator-based arg parser in `stub.rs`, drop dead `STUB_CLI_NAME`, inline single-call `env_flag`, deduplicate newline-joined arg writes.
   - Extract `Fixture::input_in`, `Fixture::base_command`, `write_worktree`, and PR mock helpers; drop dead `wrapper_binary` fallback, dead double-env setup at `374-380`, 4 single-call getters, and redundant test sleeps; merge 3 duplicate-contract tests (`git_repo_enriches_workspace_without_worktree`, `failed_database_read_removes_bridge`, `pass_through_fields_survive_verbatim`) into their owning tests; add missing `"pending"` and no-repo assertions; update worker-argv test to 3 args.
