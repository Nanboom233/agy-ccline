# Implementation Plan: Lean GitHub Release Workflow

## Ordered Execution Steps

1. Dispatch external `hc` worker `worker-glm-slim` (`omp --model=zhipu-coding-plan/glm-5.4 --thinking=max --approval-mode=yolo`) to rewrite `.github/workflows/build.yml` strictly per the slim `prd.md` and `design.md` (~125–145 lines total, zero smoke test, zero `file` check, zero `fmt`/`doc`/`clippy`, zero extra boilerplate).
2. Validate `.github/workflows/build.yml` locally in `worker-glm-slim`:
   - Parse with Ruby `psych` YAML parser.
   - Run `bash -n` on every `run:` block.
   - Dry-run `prepare` on `pull_request`, `push` (`v0.2.0`), and `workflow_dispatch` (default & custom tag/subset).
   - Confirm `git status --short` touches only `.github/workflows/build.yml` (plus active task directory).
3. Run a read-only `gemini-4-hydrogen` (`flash`) audit confirming exact parity with `prd.md`, `design.md`, security hygiene (zero `${{ }}` inside `run:`), and compact line count.
4. Present the final file summary and ask for explicit user approval before committing and archiving.
