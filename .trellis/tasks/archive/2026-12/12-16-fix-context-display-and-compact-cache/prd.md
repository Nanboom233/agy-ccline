# PRD: Two-Branch Context Limit Alignment and Checkpoint Status Accounting

## Goal

Stop `2.048x` context inflation on `agy >= 1.5.30`.
Preserve compatibility with `agy < 1.5.30`.
Align `context_window_size` with the active or inferred auto-compact limit.
Count only completed checkpoints as compactions.

## Evidence

See both research files for the `1.5.30` boundary, percentage numerators, mixed `"2.1.258"` fixture, and checkpoint counts.
The nine task files exclude `15` pre-existing unrelated Trellis changes.

## Requirements

- **R1 (Two-branch tokens)**:
  Parse `major.minor.patch` before any `-` or `+` suffix and check `>= 1.5.30` before forwarding `"2.1.336"`.
  For older, missing, or unparsable `version` values, compute `total_input_tokens = round(used_percentage / 100 * context_window_size)` from nonnegative usage and positive raw size.
  Otherwise on that legacy branch, read `total_input_tokens` or `current_usage` without writing `total_input_tokens`.
  For `agy >= 1.5.30`, read `total_input_tokens` or `current_usage` without writing `total_input_tokens`.

- **R2 (Active and inferred limits)**:
  Read the default limit from `gen_metadata.max_context_tokens` when raw `context_window_size` is absent or at least that limit.
  On positive `agy >= 1.5.30` pairs with raw size, infer a positive limit from `min(round(total_input_tokens * 100 / used_percentage), context_window_size)`.
  Note that this inferred limit equals the active limit whenever `used_percentage` uses the `total_input_tokens` numerator.
  Omit `bridge.context.threshold` when that positive inferred limit equals raw `context_window_size`.

  Write the active or inferred limit or `max_context_tokens` to `context_window_size` when it narrows or supplies the window.
  Use that active window in `bridge.context.window` whenever session data emits `bridge.context`.
  Recompute percentages within `0.0..=100.0` for active sub-capacity limits with known tokens.
  Clamp `agy >= 1.5.30` `used_percentage` values above `100.0` to `100.0` with `remaining_percentage` set to `0.0`.

- **R3 (Checkpoints)**:
  Count only `status = 3` checkpoints as compactions.
  Count `status = 5..=7` checkpoints toward session usage without resetting cache-miss state or incrementing `expected_rebuilds`.
  Reject `"v": 1` `.pb` step caches.
  Document checkpoint wire-status rules in code.

- **R4 (Specs and delivery)**:
  Test only inputs that real upstream or caller runtimes can emit, and never fabricate impossible inputs.
  Align mixed synthetic test fixtures and record the possible-input testing rules in `.trellis/spec/engineering/testing.md` and `.trellis/spec/guides/planning.md`.
  Update `.trellis/spec/languages/rust.md` and verify parity with user-authored `README.md:31`.
  Mark the Stage 3 commit as a breaking change.

## Acceptance Criteria

- [x] AC1: `agy 1.5.31` (`1,048,576` raw, `151,429` tokens, `29.5759765625%`, `512,000` limit) outputs `151,429` tokens, `512,000` window, and `70.4240234375%` remaining.
- [x] AC2: Integer `agy >= 1.5.30` overrides (`256,000`, `512,400`, `1,048,576`), turn-0 (`0`, `0.0%`), and over-limit `> 100%` usage produce exact windows, bridge values, and bounded percentages.
- [x] AC3: `agy 1.5.14` (`524,288` raw, `25.0%`, lagging `999,999`, `512,000` limit) outputs `131,072` tokens, `512,000` window, `25.6%` used, and `"131k/512k"`.
- [x] AC4: Status `3` checkpoints set `recache_tokens_if_cold` to `null` and increment `expected_rebuilds` once on the next qualifying completed planner request with zero false misses, while statuses `5..=7` preserve cache-miss state and `.pb` step caches reject `"v": 1`.
- [x] AC5: Updated specs and `README.md:31` match final code, all eight Rust checks pass with zero warnings, and the commit marks the breaking change.

## Out of Scope

- Do not edit `~/.claude/ccline/` or `~/.gemini/antigravity-cli/`.
- Do not commit the `15` unrelated Trellis modifications without explicit user approval.
