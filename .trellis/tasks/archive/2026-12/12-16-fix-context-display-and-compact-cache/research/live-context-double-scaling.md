# Research: Live Context Double-Scaling and agy 1.5.30 Boundary

- **Query**: Diagnose wrong context usage on live `agy` terminals. Identify the version boundary and legacy fixture constraints.
- **Scope**: Mixed (`src/main.rs`, `src/metrics.rs`, `src/db.rs`, `src/pb/mod.rs`, `tests/statusline.rs`, `agy 1.5.31` binary).
- **Date**: 2026-12-16

## Findings

### `agy 1.5.30` Boundary and `BuildStatusLineData` (`0x104072180`)

- `agy changelog` (`1.5.0..=1.5.30`, plus `1.5.31` patch) places the split at `1.5.30` and supports integer token overrides.
- `agy < 1.5.30` computes `used_percentage = 100 * used_tokens / context_window_size`, while `total_input_tokens` can lag.
- `agy >= 1.5.30` keeps `context_window_size = RawContextWindow()` (`1,048,576`) and writes unclamped `used_percentage = (numerator / EffectiveContextWindow()) * 100.0`.
- `agy` sends bare SemVer in `stdin["version"]`, which `HEAD:src/metrics.rs:398` overwrites with `"2.1.336"`.
- `store.BuildStatusLineData` (`0x104072180`) disassembly confirms:
  - With `gen_metadata.estimated_tokens_used` (`HEAD:src/db.rs:242-289, 441-490`, `HEAD:src/pb/mod.rs:195-262, 525-549`), `0x104072638` and `0x104072690` set `TotalInputTokens` and the numerator to that estimate.
  - Without an estimate (`0x1040725cc-0x1040725d8`), `TotalInputTokens` holds input tokens while the numerator adds output tokens (`0` at turn 0).
  - Commit `8648c03` created `HEAD:tests/statusline.rs:4694-4716` (`ccline_countdown_and_existing_fields`) by setting Claude Code `"version": "2.1.258"` on the `agy 1.5.14` fixture (`999,999` tokens, `25%`, `524,288` at `HEAD:tests/statusline.rs:68-71`).
    Setting `total_input_tokens = 131_072` in that fixture matches its `25%` input and `524,288` window.

### Live `2.048x` Inflation and `ccline 2.0.1`

- `agy 1.5.31` computes `used_percentage` against `512,000`.
  `HEAD:src/metrics.rs:702-709` and `531-538` multiply by `1,048,576` and divide by `512,000` (`2.048x` inflation).
- Live samples confirm `2.048x`: `<session-a>` `478,815` vs `980,613`, `<session-b>` `180,817` vs `370,313`, `<session-c>` `258,631` vs `529,676`, `<session-d>` `215,269` vs `440,871`.
- `ccline 2.0.1` renders `{tokens}/{window}` and `{pct}` from `stdin.context_window` only (`HEAD:src/main.rs:621-665`).
- `HEAD:tests/statusline.rs:4652-4673` sets `max_context_tokens = 512_000` on `"1.5.14"` (`524,288`) and updates from `"131k/524k"` to `"131k/512k"`.

### Related Specs

- `.trellis/spec/languages/rust.md` (`12-15, 63, 74, 96-115`), `.trellis/spec/engineering/testing.md` (`12-17`), and `.trellis/spec/guides/planning.md` (`5-14`) require approved updates.
