# PRD: Match Codex Session Token Accounting and Remove Redundancy

## Goal

Update the cumulative session token total (`output_style.name`, formatted as `"<N> used"`) in `agy-ccline` to match the OpenAI Codex CLI definition.
Remove six structural redundancies in the token-reading and metrics path during the same change.

## Scope

In scope:

- Include all recorded session token usage in the cumulative session total using the Codex `blended_total` formula: uncached input tokens plus effective output tokens.
- Keep cached input tokens excluded from the cumulative session total.
- Count usage from completed planner steps, cleared planner steps, canceled planner steps, error planner steps, and checkpoint steps.
- Read checkpoint usage from `metadata.f9`, and fall back to `metadata.f28.f2` when `metadata.f9` has no usage, without counting duplicate paths twice.
- Keep `prompt_cache`, `turn`, `total_api_duration_ms`, `context_window.total_input_tokens`, and bridge context breakdown behavior unchanged for active completed and running planner steps.
- Preserve `"just"` cache-miss recency when a completed step has missing metadata, filtered tokens, or zero input tokens.
- Preserve database-sourced output tokens in the cumulative session total even when `requests` is zero.
- Clean six structural redundancies across `src/db.rs`, `src/metrics.rs`, and `src/main.rs`.
- Add concise integration tests for the new behavior in `tests/statusline.rs`.

Out of scope:

- Changing the `format_tokens` compact display format (`k` and `M` suffixes).
- Changing `read_context_breakdown` inline/streaming thresholds, `serialize_bridge_context`, or `validate_session_id`.
- Changing `src/git.rs` or pull-request test helpers in `tests/statusline.rs`.
- Changing `Cargo.toml`, `Cargo.lock`, host configuration files, or deployed binaries.
- Creating Git commits or pushing branches.

## Constraints

- Keep all SQLite reads strictly read-only with the existing WAL and `?immutable=1` rules.
- Keep the 1 MiB per-row metadata byte limit and the 10,000,000 per-counter sanity limit.
- Keep the binary crate free of `unsafe` code and free of new dependencies.
- Keep all comments and rustdoc items compliant with `.trellis/spec/languages/rust.md` and `.trellis/spec/guides/writing.md`.
- Keep all offline tests isolated from real user paths and real `ccline` binaries.

## Acceptance Criteria

1. A session with `DONE (3)`, `CLEARED (5)`, `CANCELED (6)`, and `ERROR (7)` planner steps includes all of their `input + effective_output` tokens in `output_style.name`.
2. `CLEARED`, `CANCELED`, and `ERROR` planner steps do not change `prompt_cache` counters, `total_api_duration_ms`, or `turn` speed metrics.
3. A `CHECKPOINT (23)` step with top-level `metadata.f9` usage adds its `input + effective_output` tokens once and resets cache-prefix state.
4. A `CHECKPOINT (23)` step without top-level `metadata.f9` usage reads `metadata.f28.f2` usage and adds its `input + effective_output` tokens once.
5. A `CHECKPOINT (23)` step with both `metadata.f9` and `metadata.f28.f2` counts that step's usage once, preferring `metadata.f9`.
6. A completed planner step with zero input and zero cached tokens but positive output tokens still contributes its output tokens to `output_style.name`, even when `requests` is zero.
7. A completed planner step with missing metadata, filtered token counts, or zero input tokens does not clear the `"just"` flag on an earlier cache miss.
8. A corrupt or overflowing timestamp varint in step metadata yields `None` for that timestamp without discarding decoded token usage.
9. All six listed structural redundancies are removed without adding speculative branches or extra test bloat.
10. All verification checks in `.trellis/spec/languages/rust.md` pass with zero warnings and zero failures.
