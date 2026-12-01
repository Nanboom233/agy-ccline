# Design: Codex-Aligned Session Token Accounting and Redundancy Cleanup

## 1. Accounting Contract

The OpenAI Codex CLI defines its single-number session usage metric (`StatusLineItem::UsedTokens` and `/status` total) as `TokenUsage::blended_total()`:

```text
blended_total = non_cached_input + output_tokens
```

In `agy` session databases (`steps.metadata.f9`), empirical verification across 818 databases and 43,205 usage rows confirms two facts:

- `f2` (`input_tokens`) excludes `f5` (`cached_tokens`).
- `f3` (`output_tokens`) equals `f9` (`thinking`) plus `f10` (`response`) on 100% of observed rows.

Therefore, per-step `blended_total` in `agy-ccline` is `input_tokens + effective_output`, where `effective_output` uses `f3` when positive and `f9 + f10` when `f3` is zero.

Codex accumulates lifetime session usage across normal completed responses, pre-compaction history, compaction summarization responses, and incomplete responses that report server usage.
Subagent threads remain separate sessions.
Mapping that lifecycle to `agy` SQLite rows yields this exact inclusion table:

| SQLite row | `StepKind` | Adds to `session_used` | Affects `prompt_cache` / `turn` / `total_api_duration_ms` |
| --- | --- | --- | --- |
| `step_type = 15, status = 3` (`DONE`) | `StepKind::Done` | Yes | Yes (existing behavior) |
| `step_type = 15, status = 8` (`IN_PROGRESS`) | `StepKind::Running` | No | Streaming `turn` only (existing behavior) |
| `step_type = 15, status IN (5, 6, 7)` (`CLEARED`, `CANCELED`, `ERROR`) | `StepKind::Partial` | Yes | No |
| `step_type = 23` (`CHECKPOINT`) | `StepKind::Checkpoint` | Yes | Cache rebuild reset only (existing behavior) |

## 2. Module Boundaries and Changes

### `src/db.rs`

1. **Single SQL query without `UNION ALL` or unused `idx` column**:

   ```sql
   SELECT step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END
   FROM steps
   WHERE (step_type = 15 AND status IN (3, 5, 6, 7, 8)) OR step_type = 23
   ORDER BY idx
   ```

   Keep the `WHERE` filter in SQL so SQLite skips reading metadata blobs for irrelevant rows.
   Drop `idx` from the `SELECT` projection because Rust never reads column `0`.

2. **Single-boundary step classification (`StepKind`)**:

   Replace `Step { planner: bool, status: i64, metadata: Option<StepMetadata> }` with:

   ```rust
   pub(crate) enum StepKind {
       Done,
       Running,
       Partial,
       Checkpoint,
   }

   pub(crate) struct Step {
       pub(crate) kind: StepKind,
       pub(crate) metadata: Option<StepMetadata>,
   }
   ```

   Map `(step_type, status)` once in `fold_session_steps`:

   - `(15, 3) => StepKind::Done`
   - `(15, 8) => StepKind::Running`
   - `(15, _) => StepKind::Partial`
   - `(23, _) => StepKind::Checkpoint`

   `src/metrics.rs` no longer branches on raw SQLite integers.

3. **Direct protobuf decoding and shared `decode_usage` helper**:

   Remove the `[0u64; 11]` temporary array allocation in `decode_step_metadata`.
   Decode timestamp fields `1`, `6`, and `7` directly via `match (id, wire)` for tags `1` (seconds) and `2` (nanos).
   Assign each timestamp only when checked arithmetic succeeds (`if let Some(ts) = ...`), so an overflowing timestamp varint does not abort usage decoding.

   Add one private helper `decode_usage(mut bytes: &[u8], usage: &mut [u64; 5]) -> Option<()>`:

   - Map varint tags with `value > 0`: `2 -> 0`, `3 -> 1`, `5 -> 2`, `9 -> 3`, `10 -> 4`.
   - Call `decode_usage(bytes, &mut metadata.usage)` for outer field `9`.
   - For outer field `28` (`wire == 2`), scan its nested fields for tag `2` (`wire == 2`) and call `decode_usage(nested, &mut fallback_usage)`.
   - After the outer loop, apply `if metadata.usage == [0; 5] { metadata.usage = fallback_usage; }`.

   This single-pass design:

   - Requires no extra `is_checkpoint` parameter on `decode_step_metadata`.
   - Deduplicates checkpoints that contain both `f9` and `f28.f2`.
   - Reads the 124 observed checkpoint rows that carry only `f28.f2`.
   - Merges repeated `f9` blocks automatically with zero extra branches.

### `src/metrics.rs`

1. **Replace `SessionMetrics.total_output` with `SessionMetrics.session_used: u64`**:

   `total_output` had only one caller (`src/main.rs:504`).
   Replacing it with `session_used` removes redundant state and decouples cumulative session tokens from `prompt_cache.uncached_input`.

2. **Single-flow `MetricsAccumulator::fold`**:

   Execute in this exact order:

   1. If `StepKind::Checkpoint`, set `self.previous_turn = None` and `self.pending_rebuild = true`.
   2. Unwrap `let Some(metadata) = step.metadata else { return; };`.
   3. If `StepKind::Done`, accumulate `total_api_duration_ms` before token sanity checks (preserving the existing contract).
   4. If `StepKind::Running`, update streaming `metrics.turn` from timestamps and return.
   5. Compute `effective_output` once (`f3` if positive, else `thinking.saturating_add(response)`).
   6. Run one combined sanity guard: if any counter in `metadata.usage` exceeds `10_000_000` or `effective_output > 10_000_000`, return.
   7. Accumulate `metrics.session_used` once for `Done`, `Partial`, and `Checkpoint`:
      `metrics.session_used = metrics.session_used.saturating_add(input_tokens).saturating_add(effective_output)`.
   8. If `!matches!(step.kind, StepKind::Done)`, return.
   9. Update completed `metrics.turn` / TPS measurements.
   10. Compute `total_tokens = input_tokens.saturating_add(cached_tokens)`.
       Consume `pending_rebuild` if `total_tokens > 0`.
       Return if `total_tokens == 0`.
   11. Clear `last_miss.2` (`caused_by_latest_completed = false`) here, after confirming valid `total_tokens > 0`.
   12. Update `requests`, `uncached_input`, `cached_input`, cache miss detection, and `previous_turn`.

   This removes the duplicate `status == 3` branch, merges the split `> 10_000_000` checks, avoids duplicating `effective_output` or `session_used` logic across step kinds, and fixes output-only `DONE` steps and premature `last_miss.2` clearing.

### `src/main.rs`

Update `session_used` selection to read `metrics.session_used` directly without requiring `metrics.requests > 0`:

```rust
let session_used = session_metrics
    .as_ref()
    .map(|metrics| metrics.session_used)
    .filter(|&used| used > 0)
    .or_else(|| input_context.map(|[_, _, fallback]| fallback))
    .unwrap_or(0);
```

## 3. Compatibility and Tradeoffs

- `prompt_cache`, `turn`, `cost.total_api_duration_ms`, `context_window.total_input_tokens`, `bridge.context`, and no-DB fallback behavior remain unchanged for all existing tests.
- When a session DB has `session_used == 0` (empty DB or no usage rows yet), `output_style` still falls back to `input_context[2]`, matching existing lifecycle tests.
- `StepKind::Running` returns before checking `metadata.usage > 10_000_000` because running rows use only timestamps and never carry usage in observed databases.
- Cross-conversation fork deduplication is out of scope because each `agy-ccline` invocation reads one session database, which has zero internal duplicate response IDs.

## 4. Rollback Shape

All changes stay inside `src/db.rs`, `src/metrics.rs`, `src/main.rs`, and `tests/statusline.rs`.
No database schema, bridge JSON schema, configuration file, or dependency changes occur.
Reverting the single commit restores prior behavior completely.
