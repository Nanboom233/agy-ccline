# Implementation Plan: Codex-Aligned Session Token Accounting and Redundancy Cleanup

## Ordered Execution Steps

1. Activate the task (`python3 -B ./.trellis/scripts/task.py start 12-01-codex-session-tokens`) after user approval of the planning artifacts.
2. Dispatch external `hc` worker `worker-swe` (`omp --model=devin/swe-2-1 --thinking=max --approval-mode=yolo`) with the task instructions and spec references to implement:
   - `src/db.rs`:
     - Replace `Step` fields with `StepKind { Done, Running, Partial, Checkpoint }` and `metadata: Option<StepMetadata>`.
     - Simplify `fold_session_steps` SQL to one `SELECT step_type, status, CASE WHEN length(metadata) <= 1048576 THEN metadata END FROM steps WHERE (step_type = 15 AND status IN (3, 5, 6, 7, 8)) OR step_type = 23 ORDER BY idx` and map `(step_type, status)` once into `StepKind`.
     - Refactor `decode_step_metadata` to remove `[0; 11]`, decode timestamps directly with safe overflow isolation, share `decode_usage(&mut [u64; 5])`, and fall back to `f28.f2` when top-level `f9` usage is all zeros.
     - Update rustdoc comments to reflect current wire tags (`f9`, `f28.f2`) and `StepKind` per `.trellis/spec/languages/rust.md` without rationale or history prose.
   - `src/metrics.rs`:
     - Replace `SessionMetrics.total_output` with `SessionMetrics.session_used: u64`.
     - Refactor `MetricsAccumulator::fold` to the single-flow structure in `design.md`: checkpoint reset, `Done` duration, `Running` early return, one `effective_output` + `> 10_000_000` check, shared `session_used` update across `Done` / `Partial` / `Checkpoint`, and `last_miss.2` clearing only after `total_tokens > 0`.
     - Update rustdoc comments cleanly per `.trellis/spec/languages/rust.md`.
   - `src/main.rs`:
     - Update `session_used` lookup to read `metrics.session_used` (`> 0`) directly without gating on `metrics.requests > 0`.
   - `tests/statusline.rs`:
     - Reuse or extend the step-insertion helper without duplicating protobuf builders.
     - Add at most two cohesive tests (or one new test plus extending the existing checkpoint test at line 1032) covering:
       1. `CLEARED (5)`, `CANCELED (6)`, `ERROR (7)`, and output-only `DONE (3)` (`input = 0, cached = 0, output > 0`) contributing to `output_style.name`, leaving `prompt_cache` untouched, and preserving `"just"` miss recency across an output-only `DONE` step.
       2. `CHECKPOINT (23)` usage from `f9`, fallback `f28.f2`, and single-count deduplication when both `f9` and `f28.f2` exist.
3. Dispatch external `hc` worker `worker-glm` (`omp --model=zhipu-coding-plan/glm-5.4 --thinking=max --approval-mode=yolo`) to review every diff against `prd.md`, `design.md`, and `.trellis/spec/`, fix any missed defects, and run all eight verification checks:
   1. `git diff --exit-code Cargo.lock`
   2. `cargo fmt --check`
   3. `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --document-private-items`
   4. `cargo clippy --all-targets -- -D warnings`
   5. `cargo clippy --target x86_64-pc-windows-gnu --all-targets -- -D warnings`
   6. `env -u CCLINE_TEST_BIN cargo test --test statusline`
   7. `CCLINE_TEST_BIN="$HOME/.claude/ccline/ccline" cargo test --test statusline`
   8. `cargo build --release`
4. Run a post-refactor read-only audit with a `gemini-4-hydrogen` (`flash`) subagent checking:
   - Requirement coverage against `prd.md` and `design.md`.
   - Compliance with `.trellis/spec/languages/rust.md` (including rustdoc rules) and `.trellis/spec/engineering/*.md`.
   - Absence of structural redundancy, unused items, or test bloat.
   - Real verification outputs and release binary freshness.
5. Perform Trellis Phase 3.3 spec check (`trellis-update-spec`) to decide whether `.trellis/spec/` needs any update.
6. Present the diff summary, exact before/after numbers, and verification results to the user. Wait for explicit confirmation before any Git commit, binary deployment, or Trellis archive.

## Review Gates

- Gate 1 (now): User reviews `prd.md`, `design.md`, and `implement.md` and approves starting implementation (`task.py start`).
- Gate 2 (after implementation): All 8 verification commands exit `0` with zero warnings, and the read-only `flash` audit reports zero defects.
- Gate 3 (before commit / deploy): Explicit user approval (`是` / `确认`) for Git commit and, if requested, local release deployment.

## Rollback Points

- Before commit: `git checkout -- src/ tests/` reverts all implementation edits cleanly.
- After commit: `git revert <commit>` restores prior behavior without touching external state.
