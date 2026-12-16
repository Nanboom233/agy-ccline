# Implementation Plan: Lean Two-Branch Context Reconciliation and Spec Sync

## 1. Ordered Checklist

1. **Lean `src/metrics.rs`**:
   - Slim `is_agy_1_5_30_or_newer` to `u64` `major.minor.patch >= (1, 5, 30)` before `-` or `+`.
   - Restore `HEAD`'s 4-field `current_usage_array`, `usage_sum`, `split_session_usage`, and post-backfill `fill_cost`.
   - Implement the 4-slot `reconcile_context_window` and `///` comment from `design.md` §2.2.
2. **Realistic tests (`tests/statusline.rs`)**:
   - Keep `"total_input_tokens": 131_072` in `ccline_countdown_and_existing_fields` and `"131k/512k"` / `"151k/512k"` in `ccline_renders_metrics_and_filtered_input`.
   - Remove fabricated impossible-input assertions (empty/malformed `current_usage`, negative `used_percentage`, standalone `120%` `remaining_percentage`, and SemVer BNF traps).
   - Test realistic `< 1.5.30` vs `>= 1.5.30` payloads, integer overrides (`256,000`, `512,400`, `1,048,576`), turn-0 `(0, 0.0%)`, over-capacity `> 100%` usage, `(23, 3)` vs `(23, 5..=7)` checkpoints, and `"v": 1 -> 2` `.pb` step-cache upgrade.

## 2. Verification Commands

```bash
cargo fmt --check
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items
cargo clippy --all-targets -- -D warnings
cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings
env -u CCLINE_TEST_BIN cargo test --test statusline
CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test --test statusline
cargo build --release
cargo zigbuild --release --target x86_64-unknown-linux-musl
```

## 3. Review and Delivery

1. Run `task.py validate` and all eight verification commands.
2. Run a fast zero-context read-only check with `omp` `DeepSeek` (`mistral-custom/deepseek-v4-1-flash-1017`, `--thinking=max`).
3. Stage the nine task-owned files while keeping the `15` unrelated Trellis files unstaged.
4. Request user confirmation before swapping `<home>/.agents/statusline/agy-ccline` and before running `git commit`.
