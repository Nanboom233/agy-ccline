# Research: OpenAI Codex CLI Session Token Definition

Date: December 1, 2026.

## Primary Sources Verified

All formulas below come directly from raw source files on `openai/codex` (`main` branch), verified via `grok-search` discovery and `tavily_extract` page fetches (`grok-search` `web_fetch` returned extraction errors on raw GitHub URLs):

- `https://github.com/openai/codex/blob/main/codex-rs/protocol/src/protocol.rs`
- `https://github.com/openai/codex/blob/main/codex-rs/tui/src/token_usage.rs`
- `https://github.com/openai/codex/blob/main/codex-rs/tui/src/chatwidget/status_surfaces.rs`
- `https://github.com/openai/codex/blob/main/codex-rs/tui/src/status/card.rs`
- `https://github.com/openai/codex/blob/main/codex-rs/core/src/compact.rs`
- `https://github.com/openai/codex/blob/main/codex-rs/core/src/state/session.rs`

## 1. Single-Number Session Total (`blended_total`)

In `codex-rs/protocol/src/protocol.rs` and `codex-rs/tui/src/token_usage.rs`:

```rust
pub fn cached_input(&self) -> i64 {
    self.cached_input_tokens.max(0)
}

pub fn non_cached_input(&self) -> i64 {
    (self.input_tokens - self.cached_input()).max(0)
}

/// Primary count for display as a single absolute value: non-cached input + output.
pub fn blended_total(&self) -> i64 {
    (self.non_cached_input() + self.output_tokens.max(0)).max(0)
}
```

In `codex-rs/tui/src/chatwidget/status_surfaces.rs`:

```rust
StatusLineItem::UsedTokens => {
    let usage = self.status_line_total_usage();
    let total = usage.blended_total();
    if total <= 0 {
        None
    } else {
        Some(format!("{} used", format_tokens_compact(total)))
    }
}
```

In `codex-rs/tui/src/status/card.rs`:

```rust
let token_usage = StatusTokenUsageData {
    total: total_usage.blended_total(),
    input: total_usage.non_cached_input(),
    output: total_usage.output_tokens,
    context_window,
};
```

Key distinction:

- OpenAI Responses API `input_tokens` includes `cached_input_tokens`, so Codex subtracts `cached_input()`.
- OpenAI `output_tokens` includes `reasoning_output_tokens`.
- Both footer `UsedTokens` (`"{} used"`) and `/status` token usage show `blended_total()` (`non_cached_input + output_tokens`), omitting zero.
- Current context occupancy uses `last_token_usage.total_tokens` (which includes cached prefix), kept strictly separate from lifetime `total_token_usage.blended_total()`.

## 2. Lifetime Accumulation Scope

- **Completed turns**: `total_token_usage.add_assign(usage)` accumulates every completed response in `TokenUsageInfo`.
- **Pre-compaction history**: Compaction resets only `last_token_usage` via `recompute_token_usage`. It does not clear lifetime `total_token_usage`.
- **Compaction requests**: `codex-rs/core/src/compact.rs` calls both `sess.record_observed_response_completed(...)` and `sess.update_token_usage_info(...)` on completed compaction responses.
- **Incomplete responses**: `codex-rs/core/src/compact.rs` handles `CodexErrorDetails::ResponseIncomplete(incomplete)` with `sess.record_incomplete_response_usage(...)`.
- **Subagents**: Each subagent runs in its own thread with its own `TokenUsageInfo` and is not rolled into the parent thread counter.

## 3. Exact Mapping to `agy` SQLite Data

| Codex concept | `agy` SQLite equivalent |
| --- | --- |
| `non_cached_input()` | `steps.metadata.f9.f2` (`f2` already excludes `f5` cached input) |
| `output_tokens` (incl. reasoning) | `steps.metadata.f9.f3` (equals `f9 + f10` on 100% of observed rows; falls back to `f9 + f10` when `0`) |
| `blended_total()` | `f2 + effective_output` |
| Completed turn | `step_type = 15, status = 3` (`DONE`) |
| Pre-compaction retained turn | `step_type = 15, status = 5` (`CLEARED`) |
| Incomplete / aborted turn with usage | `step_type = 15, status IN (6, 7)` (`CANCELED`, `ERROR`) |
| Compaction summarization call | `step_type = 23` (`CHECKPOINT`), reading `metadata.f9` or fallback `metadata.f28.f2` once |
| Separate subagent thread | Separate `<subagent-id>.db` file (not aggregated into parent DB) |
