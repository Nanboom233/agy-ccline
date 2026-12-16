# Research: Compaction Checkpoint Status and Prompt-Cache Miss Audit

- **Query**: Check whether compaction increments `prompt_cache.misses`. Audit `step_type = 23` wire statuses.
- **Scope**: Mixed (`src/db.rs`, `src/pb/mod.rs`, `src/metrics.rs`, `tests/statusline.rs`, `1,525` `.db` stores).
- **Date**: 2026-12-16

## Findings

### Compaction-to-Miss Path and Corpus Audit

- `MetricsAccumulator::fold` (`HEAD:src/metrics.rs:1020-1025`) clears `self.previous_turn = None` and sets `metrics.pending_rebuild = true` on `StepKind::Checkpoint` before checking `step.metadata`.
- On the next qualifying `StepKind::Done` row, `previous_cached` equals `0`, so `previous_cached > 0` (`HEAD:src/metrics.rs:1145`) prevents false misses.
- `agy 1.5.31` descriptors confirm `/compact` and auto-compaction both emit `step_type = 23` (`3 = DONE`, `5 = CLEARED`, `6 = CANCELED`, `7 = ERROR`).
- Inventory of `1,525` `.db` stores found `469` `step_type = 23` rows in `170` stores (`330` status `3`, `139` status `5`, `0` status `6..=7`).
- All `330` `(23, 3)` rows carry field-`30` compaction summaries, whereas zero of `139` `(23, 5)` rows carry field `30`.
- Replay of `291` stores (`41,799` qualifying turns and `1,392` misses) produced zero post-compaction false misses under both rules.

### Non-Completed Checkpoint Defect and Cache Versioning

- `HEAD:src/db.rs:69` (`fold_session_steps` at `HEAD:src/db.rs:545-547`, `.pb` `read_step` at `HEAD:src/pb/mod.rs:312-357`) maps `(23, _)` to `StepKind::Checkpoint` for every status.
  That wildcard inflated `expected_rebuilds` from `326` to `345` in the `291`-store replay (`4` vs `3` on `<session-1>`).
  It also set `recache_tokens_if_cold` (`HEAD:src/metrics.rs:468-505`) to `null` and cleared `previous_turn` after `(23, 5)` rows.
- The classifier maps `(23, 3)` to `Checkpoint` and `(23, 5..=7)` to `Partial` while keeping `session_used` (`HEAD:tests/statusline.rs:1533` `"660 used"`).
- Schema `"v": 2` (`HEAD:src/pb/mod.rs:413-463, 572-589`) causes `pb/*.json` readers to reject `"v": 1` caches (`HEAD:tests/statusline.rs:3823, 4106, 4115`) while `agy-key.json` (`3831`) keeps `"v": 1`.
  Completed synthetic `(23, 0)` rows at `HEAD:tests/statusline.rs:1448, 1462, 3927, 4390, 4410` update to `(23, 3)`.

### Related Specs

- `.trellis/spec/languages/rust.md` (`12-13, 63, 74, 96-99`) requires an approved update for checkpoint statuses and `.pb` cache versions.
