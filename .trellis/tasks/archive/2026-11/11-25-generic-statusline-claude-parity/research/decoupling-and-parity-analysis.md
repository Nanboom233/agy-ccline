# Decoupling and Parity Analysis

Read-only analysis for Trellis task `11-25-generic-statusline-claude-parity`.
Date: 2026-11-25. Scope: `src/main.rs`, `src/metrics.rs`, `src/db.rs`, `tests/statusline.rs`, `Cargo.toml`.

## 1. ccline Coupling Audit

Legend: **[P]** standard Claude Code parity (useful for any downstream tool), **[C]** ccline-specific compatibility behavior, **[R]** general process or platform robustness, **[H]** harness-native input adaptation (the agy harness is the source of the data, not Claude Code).

| # | Location | Behavior | Class | Notes |
| --- | --- | --- | --- | --- |
| 1 | `Cargo.toml:2` | Package name `agy-ccline` | [C] | Binary name couples the crate to ccline; also used in test lookup `tests/statusline.rs:121`. |
| 2 | `src/main.rs:24-40` `validate_session_id` | Sanitize `session_id` for use in a filename (path components, Windows device stems, ASCII filter, 80-char cap) | [C][R] | Exists only because session IDs are embedded into the `bridge/<safe>.json` filename. The sanitizing itself is robustness; the need for it is ccline-specific. |
| 3 | `src/main.rs:44-76` `resolve_input_context` | Recompute `total_input_tokens` from `used_percentage` and compute uncached/output fallback | [H] | Adapts agy payloads where percentage is authoritative; independent of ccline. |
| 4 | `src/main.rs:80-90` `serialize_bridge_context` | Synthetic `context.categories` layout (`Window`, `Messages`, `System prompt`, `System tools`) for `context.breakdown` | [C] | Fabricated category semantics exist only to feed ccline's `context.breakdown` metric. |
| 5 | `src/main.rs:94-107` `write_json_atomic` | Atomic temp-file + rename JSON write | [R] | Generic utility; ccline-bridge specific only by usage. |
| 6 | `src/main.rs:128` | `input_obj.remove("version")` — strip `version` to bypass ccline `MIN_SUPPORTED` abort | [C] | agy sends `"1.5.14"`, below ccline's minimum supported Claude Code version. Removing the field is the hack; it must never apply to tools that display `version`. |
| 7 | `src/main.rs:129` | `input_obj.remove("subagents")` | [C] | Drops an agy-native field ccline cannot use; removing it for all consumers loses information. |
| 8 | `src/main.rs:130` | `input_obj.remove("quota")` (captured first) | [H] | Quota object is agy-native; removal after conversion is ccline-oriented cleanup. |
| 9 | `src/main.rs:132` | `let ccline = home.join(".claude").join("ccline")` — hardcoded `~/.claude/ccline/` root | [C] | Root path of both the bridge directory and the executable. |
| 10 | `src/main.rs:140-143` | `bridge_path = ~/.claude/ccline/bridge/<safe>.json` | [C] | Sideband channel only ccline reads. |
| 11 | `src/main.rs:147-152` | On non-busy database error, delete the bridge file | [C] | Bridge lifecycle management. |
| 12 | `src/main.rs:159-200` | Compose `{"v":1,"session","updated_at",turn,context}` and write the bridge when changed; refresh hourly inside the "6-hour ccline limit" (comment line 178); delete bridge when empty | [C] | Entire step 5 is ccline-specific sideband output. |
| 13 | `src/main.rs:207-217` | Effort adaptation: read `model.effort` (agy-native placement), dedupe against a literal `({effort})` suffix in `display_name`, synthesize `effort.level` object | [H][C] | Harness-native adaptation; the `({effort})` dedup is a display hack aimed at ccline's rendering. Whether other tools benefit depends on whether they parse `effort.level` — the synthesis into standard shape is arguably [P]. |
| 14 | `src/main.rs:218-243` | Convert agy `quota` (`gemini-5h`/`3p-5h`, `gemini-weekly`/`3p-weekly`, model-name-driven preference) into `rate_limits.five_hour` / `seven_day` | [H][P] | Converts agy data into the standard Claude Code shape. Benefits any tool that reads `rate_limits`; keep as parity behavior, not ccline-only. |
| 15 | `src/main.rs:244-248` | Map `cost.total_usd` → `cost.total_cost_usd` | [H][P] | Same: parity normalization into standard field. |
| 16 | `src/main.rs:249-256` | Map `conversation_title` → `session_name` when empty | [H][P] | Parity normalization. |
| 17 | `src/main.rs:257-300` | Synthesize `prompt_cache` object when absent, including the `last_miss_cause.causes: ["<age> missed <tokens>"]` formatted-prose hack (lines 274-297: `5m ago missed 420k` style string with hand-rolled k/M formatting) | [C] mixed | The cache counters (`caching_observed`, `requests`, `hit_ratio`, `misses`) reuse standard field names — parity-ish [P]. The `causes` prose string is purely a ccline display hack [C]; the standard contract uses cause enums plus `last_miss_at` epoch seconds. |
| 18 | `src/main.rs:302-306` | `ccline.exe` / `ccline` binary name, resolved under hardcoded `~/.claude/ccline/` | [C] | The child invocation itself. |
| 19 | `src/main.rs:307-310` | Child stdin/stdout piped, stderr null | [R] | Generic child plumbing. |
| 20 | `src/main.rs:311-313` | Forward `COLUMNS` from input `terminal_width` | [R] | Generic; Claude Code itself sets `COLUMNS`/`LINES` in the environment, so this matters when the wrapper is the middle layer. |
| 21 | `src/main.rs:316-343` | Spawn child, drain stdout chunks on a thread (Windows detached-grandchild pipe problem), 50 ms `recv_timeout` cutoff, forward stdout only on exit code 0 | [R] | General process robustness; must survive any decoupling. The 50 ms heuristic is wrapper-specific policy, not parity. |
| 22 | `src/metrics.rs` (whole file) | Compute per-turn TTFT/TPS, session token totals, cache-miss detection from agy SQLite rows | [H] | Harness-native metrics engine. Not ccline-specific per se, but today its only outputs are the ccline bridge (`turn`) and the `prompt_cache` hack. Feeding this data to generic consumers requires a JSON encoding decision. |
| 23 | `src/db.rs` (whole file) | Read-only immutable/WAL scan of `~/.gemini/antigravity-cli/conversations/<session>.db` protobuf blobs; `is_sqlite_busy` policy feeds bridge-preservation logic | [H] | Harness-native. No ccline dependency except in usage (`src/main.rs:150`). |
| 24 | `tests/statusline.rs:72-77` | Every test requires `CCLINE_TEST_BIN` — a real ccline binary copied into the fixture | [C] | Hard coupling: no generic-statusline behavior can be tested without ccline installed. |
| 25 | `tests/statusline.rs:41-70` | Fixture writes `state/update.json` and a full `config.toml` exercising `timing.ttft`, `timing.tps`, `context.breakdown`, `cache`, `quota.5h/7d` | [C] | Assertions verify end-to-end ccline rendering rather than the wrapper's own contract. |
| 26 | `tests/statusline.rs:133,138` | `CCLINE_HOME` env var passed to the wrapper | [C] | ccline install override. |
| 27 | `tests/statusline.rs:89-103` | Fixture input uses agy-native shape (`terminal_width`, `conversation_title`, `model.effort`, `quota`, `cost.total_usd`, `version: "1.5.14"`, `subagents`) | [H] | Correct as harness input, but tests can only observe effects through ccline output. |

## 2. Generic Downstream Invocation: Design Options

### How real-world tools are invoked

Claude Code contract: `statusLine.type: "command"`, the `command` string runs in a shell, one JSON object on stdin, `COLUMNS`/`LINES` in env, stdout shown only on exit 0. Real consumers:

- **ccline**: compiled binary at a fixed path (`~/.claude/ccline/ccline`), command is the binary path.
- **ccstatusline**: `npx -y ccstatusline@latest` or a pinned global install; command is a shell string with package-runner overhead.
- **claude-powerline**: shell script installed by a plugin wizard; command is a script path.
- **starship-claude / custom bash/python/node/jq scripts**: script paths or inline shell such as `jq -r '...'`.

Common denominator: the consumer is always a shell string inside `settings.json`. Any wrapper must therefore accept its target either as CLI arguments inside that shell string or fall back to a default.

### Options compared

**Option A — positional passthrough: `agy-statusline <program> [args...]` (or after `--`)**

- settings.json: `"command": "agy-statusline /path/to/ccline"` or `"agy-statusline npx -y ccstatusline@latest"` — but `npx -y ccstatusline` has spaces, so the user must quote carefully: the shell splits the string before the wrapper sees argv. `agy-statusline -- npx -y ccstatusline@latest` works cleanly because the wrapper receives argv already split.
- Pros: zero parsing, no shell injection surface, no config file, works for every compiled binary and interpreter invocation. Matches how `env`, `nice`, `xargs` chain programs.
- Cons: cannot express pipelines or redirections in the child command (rarely needed — the wrapper already owns a pipe).

**Option B — shell command mode: `--sh "<command string>"`**

- Pros: full shell power (pipes, env assignment inline).
- Cons: nested quoting inside `settings.json` JSON inside a shell string inside another shell string — three levels of escaping; injection and quoting bugs are the main real-world failure mode of statusline configs. Adds platform divergence (`sh` vs PowerShell vs Git Bash). Not worth it when Option A covers compiled tools and script paths.

**Option C — pure JSON filter mode: `--json` prints enriched JSON and exits**

- Pros: composes with anything (`agy-statusline --json | jq ...`); trivially testable; no child-process robustness matrix needed in this mode.
- Cons: not itself a rendering statusline; a user who only wants enrichment still needs a downstream consumer. It is a complement, not a competitor, to Option A.

**Option D — env var or config file for the target command**

- Cons: a second source of truth next to the argv in `settings.json`; violates KISS. Claude Code users already edit `settings.json` to install the wrapper — the target can live in the same string. Rejected.

**Zero-arg fallback** (backward compatibility for existing `agy-ccline` installs): when no command is given, default to `~/.claude/ccline/ccline[.exe]` exactly as today. Cheap (the path logic already exists), preserves every current install, and makes the migration a pure rename with no user action.

**Recommended shape**: `agy-statusline [--json] [--] [<program> [args...]]`. No arguments → legacy ccline path. `--json` → filter mode. This is one flag plus positional args: the minimum coherent surface.

### Gating ccline-specific behavior

Three independent behavior groups need gating:

1. **Bridge sideband** (`~/.claude/ccline/bridge/<safe>.json` writes, hourly refresh, deletion logic): must be emitted only when the target is ccline. Non-ccline consumers must see zero filesystem writes under `~/.claude/ccline/` — for many users that directory will not even exist.
2. **Payload hacks**: `version` stripping, `subagents` removal, the `causes` prose string, the `({effort})` dedup. Non-ccline consumers must receive clean JSON: `version` intact, no fabricated prose in standard fields.
3. **Parity normalization** (quota → `rate_limits`, `cost.total_usd` → `total_cost_usd`, `conversation_title` → `session_name`, effort synthesis): harmless and useful for all consumers; keep unconditional. Cost is near zero and the output is the standard Claude Code shape.

Detection options for "is the target ccline":

- **Path/name match**: gate on the resolved program file name being `ccline` / `ccline.exe`. Zero config, correct for the zero-arg fallback automatically. Fragile only if a user renames their ccline binary — acceptable, since renaming already breaks nothing else.
- **Explicit flag** (`--ccline` or `--bridge <dir>`): deterministic, one more flag. Can coexist with auto-detection as an override.
- Recommended: auto-detect on program basename, no extra flag in phase 1. Add a flag only if users report a real collision. This keeps the non-ccline path (the new default use case) completely clean of ccline vocabulary.

## 3. Schema Conflicts and Real-World Consumer Compatibility

1. **`version`**: agy harness sends `"1.5.14"`; real Claude Code sends `"2.1.x"`. ccline aborts when the version is below its `MIN_SUPPORTED` — hence the strip in `src/main.rs:128`. Other tools (ccstatusline, powerline, scripts) display or ignore `version` but do not gate on it. Correct generic behavior: pass `version` through unchanged; strip only for ccline.
2. **`prompt_cache.last_miss_cause`**: standard contract is `{causes: [enum strings], tools_added?, ...}` plus sibling `last_miss_at` epoch seconds. agy fabricates `causes: ["5m ago missed 420k"]` — display prose in a field typed for machine enums. Any tool that pattern-matches cause enums (or renders them raw, producing ugly output) is broken by this. Correct generic behavior: emit `last_miss_at` (epoch) plus standard-shaped data, and let the consumer format age/tokens. The prose string is ccline-only. Note the standard contract has no field for "tokens lost in the miss" — that datum exists only in agy's SQLite-derived metrics; if a generic encoding is wanted, it must be an extra (nonstandard) key, or dropped for non-ccline consumers.
3. **`context_window`**: standard tools compute usage from `total_input_tokens` and `context_window_size` (or the precomputed `used_percentage`). The recompute in `resolve_input_context` (`src/main.rs:53-56`) makes agy's percentage-authoritative data consistent with what consumers expect — parity behavior, keep unconditionally. The `categories` breakdown exists only in the sideband bridge, never in stdin JSON, so no conflict there for generic tools — but it means generic consumers lose the `context.breakdown` feature entirely unless the breakdown is also encoded in JSON (a product decision, see §4).
4. **Extra agy-native fields** (`quota`, `subagents`, `conversation_title`, `product`, `plan_tier`, `agent_state`, `cycle_mode`, `sandbox`, `vcs`, `terminal_width`, `model.effort`): unknown keys are ignored by JSON consumers in practice; ccline itself needed them removed mainly for hygiene (`subagents` can be large). Recommendation: pass through by default — zero cost, and custom user scripts can exploit them. Removal is justified only where a field is large or actively harmful; `subagents` is the only candidate and even that is harness hygiene, not parity.
5. **Test suite decoupling**: all 19 tests currently depend on `CCLINE_TEST_BIN` (`tests/statusline.rs:72-77`). The wrapper's own contract — JSON transformation, bridge file lifecycle, child plumbing, exit-status forwarding — can be tested with a stub child: a small shell script or a `sh -c` / python one-liner that copies stdin to a capture file and prints fixed lines. Suggested split:
   - Default tests: stub child asserting the exact JSON the wrapper emits (version intact/stripped per mode, `rate_limits` conversion, no bridge writes for non-ccline targets, stdout/exit-code forwarding, `COLUMNS` propagation, the Windows-style inherited-stdout scenario already covered by `child_exit_returns_two_lines_before_inherited_stdout_closes` which notably does not need real ccline).
   - Optional integration tests behind `CCLINE_TEST_BIN`: keep a small subset validating real ccline rendering of `timing.ttft`/`tps`/`context.breakdown`. Skip (not fail) when the env var is absent.
   - The protobuf/SQLite/miss-detection tests are harness-internal and do not need ccline at all — today they only observe effects through ccline output; with a JSON filter mode (`--json`) they can assert on JSON directly, which also removes the ANSI-stripping helper `render_command` (`tests/statusline.rs:145-167`) from most tests.

## 4. User Decision Inventory

Ranked by impact. Excluded: everything decidable by engineering facts above.

1. **CLI surface and migration**: adopt `agy-statusline [--json] [--] [<program> [args...]]` with zero-arg ccline fallback — or keep two separate binaries (legacy `agy-ccline` plus new generic one)? Two binaries double the install surface; one binary with fallback is recommended but is a product/packaging decision because existing users' `settings.json` reference `agy-ccline` by name.
2. **Should generic (non-ccline) consumers receive agy's enriched timing/cache data in JSON at all?** TTFT, tokens-per-second, and the context breakdown currently exist only in the ccline bridge. If yes, an extra-namespaced key (for example an `agy` object) must be designed; if no, generic mode is pure parity adaptation and the metrics engine only serves ccline users. This decides whether `--json` mode is "enriched Claude Code JSON" or just "normalized Claude Code JSON".
3. **Auto-detect ccline by program basename vs explicit opt-in flag**: auto-detection is invisible magic; a flag is explicit but adds vocabulary. (Recommended: auto-detect; low impact either way.)
4. **Pass-through of extra agy-native fields** (`quota`, `subagents`, `vcs`, …) to arbitrary downstream tools: pass-through maximizes scriptability; stripping minimizes payload size and leakage of harness internals to third-party processes. Privacy-minded users may prefer stripping.
5. **Rename of the artifact itself**: crate/binary name `agy-ccline` → something generic. Cosmetic but breaking for every existing install script and documentation; tied to decision 1.

Decisions deliberately not listed (engineering facts settle them): shell-mode rejection, config-file rejection, bridge gating for non-ccline targets (must be zero writes), version pass-through for non-ccline targets, parity conversions staying unconditional.
