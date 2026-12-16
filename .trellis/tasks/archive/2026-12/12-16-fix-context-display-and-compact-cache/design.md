# Technical Design: Lean Two-Branch Context Reconciliation and Checkpoint Status Tightening

## 1. Module Boundaries and Add-on Scope

Keep one binary crate, zero `unsafe`, `rust-version = "1.89"`, existing dependencies, and the acyclic graph in `.trellis/spec/languages/rust.md`.
`Conditional Add-on A` applies to user-authored `README.md:31` and project specs.
`Conditional Add-on B` applies to macOS, Windows, and Linux binaries, SQLite stores, `.pb` caches, and external CLI runtimes.

- `src/main.rs`, `src/git.rs`, and `src/hook.rs` stay untouched.
- `src/db.rs` updates `StepKind` docs, `classify_step`, the SQLite `steps` filter, and `fold_session_steps`.
- `src/pb/mod.rs` uses `"v": 2` for `pb/*.json` step caches, while `src/pb/key.rs` keeps `"v": 1` for `agy-key.json`.
- `src/metrics.rs` drops `SessionMetrics::autocompact_window`, parses `major.minor.patch >= 1.5.30` in `u64`, keeps `HEAD`'s 4-field `current_usage_array` and post-backfill `fill_cost`, reconciles `context_window` in two branches, and separates `load_session_metrics` from `sync_bridge`.
- `tests/statusline.rs` aligns the mixed `"2.1.258"` countdown fixture and tests realistic inputs across both version branches and checkpoint statuses without fabricating impossible inputs.
- The coordinator owns `.trellis/spec/` edits, local macOS binary installation, and commit preparation.

## 2. Contracts and Data Flow

### 2.1 Checkpoints and `.pb` Step Cache (`src/db.rs`, `src/pb/mod.rs`)

| Wire `(step_type, status)` | `StepKind` | Fold behavior |
|---|---|---|
| `(15, 3)` / `(15, 8)` | `Done` / `Running` | Completed or generating planner turn. |
| `(15 \| 23, 5..=7)` | `Partial` | Adds `session_used` and thinking without cache reset or rebuilds. |
| `(23, 3)` | `Checkpoint` | Clears `previous_turn` and sets `pending_rebuild = true`. |
| `(other, 2)` | `ToolRunning` | Tracks active tool execution. |

- `fold_session_steps` filters `OR (step_type = 23 AND status IN (3, 5, 6, 7))` and returns `Result<(T, Option<ContextBreakdown>), rusqlite::Error>`.
- `validate_cache_header` and `cache_header` accept `version: u64` (`2` in `src/pb/mod.rs`, `1` in `src/pb/key.rs`).

### 2.2 Lean Two-Branch `reconcile_context_window` (`src/metrics.rs`)

- `is_agy_1_5_30_or_newer` strips any `-` or `+` suffix, parses three `u64` segments, and checks `(major, minor, patch) >= (1, 5, 30)` before `"2.1.336"` overwrite.
- `current_usage_array`, `usage_sum`, `split_session_usage`, and `fill_cost`'s post-backfill `exceeds_200k_tokens` check retain `HEAD`'s 4-field `[u64; 4]` structure (`fill_cost` takes `current_input: Option<u64>` instead of `Option<[u64; 3]>`).
- Non-object `context_window` returns `[None, raw_db_limit, raw_db_limit, None]`.
- Object `context_window` binds `raw_window (> 0)`, `db_limit` (`raw_db_limit` when `raw_window` is absent or `>= raw_db_limit`), `used_pct (finite && >= 0.0)`, `stdin_total`, and 4-field `usage` (`uncached = in + cc`, `usage_in = in + cc + cr`).
- **Legacy (`!modern_agy`)**: `threshold` equals `db_limit`.
  When `used_pct` and `raw_window` yield `scaled < u64::MAX as f64`, the branch writes `total_input_tokens = scaled`.
  `current_opt` uses that scaled count, or `stdin_total.or(usage_in)` otherwise without writing `total_input_tokens`.
- **Modern (`modern_agy`)**: `current_opt` uses `stdin_total.or(usage_in)` without writing `total_input_tokens`.
  On positive `(stdin_total, used_pct)` with `raw_window`, `raw_imp` equals `round(total * 100 / pct)`.
  When `1.0 <= raw_imp < u64::MAX as f64`, `imp` equals `(raw_imp as u64).min(raw_window)` and `threshold` equals `(imp < raw_window).then_some(imp)`.
  Otherwise `threshold` equals `db_limit`.
- **Window output**: `window` equals `threshold.or(raw_window)`.
  Writes `context_window_size = win` when `window` is `Some(win)` and `raw_window != Some(win)`.
- **Percentage output**: recomputes `(used_percentage, remaining_percentage)` within `0.0..=100.0` for active `(threshold, current_opt)`, clamps modern `used_pct > 100.0` to `(100.0, 0.0)`, or backfills absent `remaining_percentage` from `used_pct` as `(100.0 - pct).clamp(0.0, 100.0)`.
- **Usage backfill and fallback**: missing `current_usage` backfills when `effective_used != Some(0.0)` from `latest_usage` or positive `current_opt`.
  `fallback_session_used` equals `uncached.or(current_opt).map(|u| u.saturating_add(total_output_tokens))` when `current_opt` or `uncached` exists.

```rust
/// Reconciles `context_window` in place and returns `[current_input, window, threshold, fallback_used]`.
///
/// - For `agy < 1.5.30` (`modern_agy == false`), computes representable
///   `total_input_tokens = round(used_percentage / 100 * raw_window)` from nonnegative usage and
///   positive `raw_window`, or reads `total_input_tokens` or `current_usage`.
///   Uses the valid `max_context_tokens` limit as `threshold`.
/// - For `agy >= 1.5.30` (`modern_agy == true`), reads `total_input_tokens` or `current_usage` and
///   infers `limit = min(round(total_input_tokens * 100 / used_percentage), raw_window)` on
///   positive pairs with `raw_window`.
///   Uses the inferred limit as `threshold` below `raw_window`, omits `threshold` at `raw_window`,
///   and falls back to the valid `max_context_tokens` limit otherwise.
/// - Writes `context_window_size` when a limit narrows or supplies the window, recomputes
///   active-limit percentages, and clamps modern `used_percentage` above `100.0`.
```

## 3. Spec Updates and Rollback

1. **`.trellis/spec/engineering/testing.md` (`lines 17-22`)**: requires testing only possible upstream/caller inputs, forbids fabricating impossible inputs, updates contradictory synthetic fixtures, and forbids production branches for impossible inputs.
2. **`.trellis/spec/guides/planning.md` (`lines 12-13`)**: audits failing legacy tests against verified runtime contracts before designing fallbacks.
3. **`.trellis/spec/languages/rust.md` (`lines 101-114`)**: documents `major.minor.patch >= 1.5.30` parsing, two-branch token/limit rules, active window updates, and `> 100.0` clamping.
4. **Rollback**: keep user-authored `README.md:31` unchanged, back up `<home>/.agents/statusline/agy-ccline` before `RENAME_SWAP`, and restore on SHA256 or smoke failure.
