# Research: Host Zero-File Hook Probes & Live `agy 1.5.20` Payload

Date: 2026-12-02
Task: `.trellis/tasks/12-01-claude-parity-audit-and-hook`
Host: macOS arm64, `node v24.21.0` (via fnm), `agy 1.5.20`, `ccline 2.0.1`

## Probe 1: macOS `codesign` & `DYLD_INSERT_LIBRARIES` Feasibility

| Binary | Signing / Runtime Flags | `allow-dyld-environment-variables` | `DYLD_INSERT_LIBRARIES` Behavior |
|---|---|---|---|
| `node` (`v24.21.0`, fnm) | Developer ID + Hardened Runtime | Yes | Honored **only** when `node` is invoked directly |
| `/usr/bin/env` | Apple platform binary (SIP) | No | **Ignored AND stripped** before execing target (`#!/usr/bin/env node` loses `DYLD_*`) |
| `/bin/sh` | Apple platform binary (SIP) | No | **Ignored AND stripped** before execing target |
| `~/.claude/ccline/ccline` (`2.0.1`) | Ad-hoc linker-signed, no runtime flag | No | Honored (not needed: `ccline` does not scan `~/.claude/projects/`) |

**Conclusion on `DYLD_INSERT_LIBRARIES` / `LD_PRELOAD`**: Not viable for `agy-ccline`:
- Stripped by macOS SIP on `/usr/bin/env` (used by virtually all npm CLI bin shims) and `/bin/sh`.
- Requires a companion `.dylib`/`.so` file (breaking single-binary release, or writing a `.dylib` to disk which violates zero-file).
- Does not work on Windows, Linux static musl binaries, or Go raw syscalls.

## Probe 2: Zero-File `NODE_OPTIONS="--import=data:..."` Proof-of-Concept

Tested in a clean sandbox `HOME` where `~/.claude` did **not** exist on disk:

- **Mechanism**: `NODE_OPTIONS="--import=data:text/javascript;base64,<preload>"` + synthetic JSONL payload passed via environment variable.
- **Verified results**:
  1. Survives `sh -c` and `#!/usr/bin/env node` shebangs under macOS SIP.
  2. Intercepts **both** ESM named imports (`import { readFile, readdir, stat } from 'node:fs/promises'` and `import { existsSync, readFileSync, createReadStream } from 'node:fs'`) AND CommonJS `require('fs')` / `require('fs/promises')` after patching `fs` / `fs.promises` and calling `module.syncBuiltinESMExports()`.
  3. **Zero files created on disk**: `$HOME/.claude` was NOT created; `0` files created in sandbox `HOME`; `0 B` stderr.
  4. **Grandchild Node processes** (e.g. `npx` -> `node` -> tool, or tool -> `ccusage`): inherit `NODE_OPTIONS` and continue seeing the virtual file when the payload env var is preserved (`GC_OK:420`), or fall back to `ENOENT` if deleted.
  5. **Non-Node binaries unaffected**: `/bin/echo`, `/bin/sh`, and `ccline --version` ignore `NODE_OPTIONS` and exit `0`.
  6. **Startup overhead (initial 5-run `node -e ''` probe)**: median went from `17.4 ms` to `19.6 ms` (`+2.2 ms`, `+13%`).
  7. **Full end-to-end 20-iteration benchmark (`node v24.21.0`, `python3 time.perf_counter_ns`, 2 warmups, real `68.8 MB` SQLite DB `b13c73f9` with live `-wal`+`-shm`, full `8,693 B` preload = `11,592` base64 chars, `590 B` 2-line virtual JSONL)**:
     - `C1` (`agy-ccline -- /usr/bin/true`): `4.87 / 5.52 / 7.92 / 6.16 ms` (min / p50 / p95 / mean).
     - `C2` (`agy-ccline -- ccline`, sandboxed `CCLINE_HOME`): `6.84 / 7.90 / 8.82 / 7.99 ms`.
     - Sequential pass: `C3` (bare `node` reading 590 B disk JSONL) `21.80 ms` p50 vs `C4` (same + full preload, virtual memory JSONL) `22.77 ms` p50; `C5a` (`agy-ccline -- node`, disk) `26.33 ms` p50 vs `C5b` (`agy-ccline -- node`, full preload) `31.47 ms` p50 (affected by concurrent live `agy` session load).
     - Interleaved A/B control rerun (20 alternating pairs each):
       - `C3` vs `C4`: `22.22 ms` vs `22.68 ms` p50 (`+0.45 ms`), `22.43 ms` vs `23.09 ms` mean (`+0.67 ms`).
       - `C5a` vs `C5b`: `27.30 ms` vs `27.33 ms` p50 (`+0.04 ms`), `27.29 ms` vs `27.49 ms` mean (`+0.19 ms`).
     - `C6` (`node` reading & JSON-parsing real `6.14 MB` / `3,816`-line `transcript.jsonl`, 10 runs): `35.98 ms` p50 wall (`14.71 ms` in-process read+parse).
     - Byte-identical stdout between disk and virtual runs, `exit 0`, `0 B` stderr, `0` files created in sandbox `HOME`.
     - Guardrail discovered: syntax errors in a `--import=data:...` preload abort Node before `try/catch` executes (and `agy-ccline` suppresses child stderr), so real-Node end-to-end tests must assert non-empty virtual output and `0 B` stderr.
- **Critical implementation gotchas verified empirically**:
  1. `createRequire(import.meta.url)` throws `ERR_INVALID_ARG_VALUE` inside a `data:` URL; use default ESM imports (`import fs from 'node:fs'`, `import fsp from 'node:fs/promises'`, `import { syncBuiltinESMExports } from 'node:module'`) or `createRequire(process.execPath)`.
  2. `new fs.Stats(...)` emits Node `DEP0180` deprecation warning to stderr; construct virtual `Stats` with `Object.create(fs.Stats.prototype)` for `0 B` stderr.
  3. `require('node:fs') === esm default` and `fs.promises === require('node:fs/promises')`.
  4. **Env-var size safety across OSes**: keep the virtual JSONL compact (e.g. summarized current-session record(s), well under Windows 32 KB env limit and Linux 128 KB `MAX_ARG_STRLEN`).
  5. **Coverage limits**: works only for Node.js (`>= 18.18`), not Bun, Rust, Go, Python, or Bash. However, all 4 audited tools that scan `~/.claude/projects/` (`@owloops/claude-powerline`, `ccstatusline`, `claude-hud`, `claude-code-statusline`/`ccusage`) run on Node.js.

## Probe 3: Live `agy 1.5.20` Stdin Payload Verification

Inspected `~/.claude/ccline/state/sessions/<session>.json` (`.last_input`, read-only) and `/Users/minami/.local/bin/agy` (`1.5.20`, Go binary):

- `agy 1.5.20` defines `StatusLineData`, `StatusLineContext`, `StatusLineCurrentUsage`, `StatusLineCost`, `StatusLineQuotaBucket`.
- Observed `1.5.20`-era live payload fields:
  - `context_window`: `{ context_window_size, current_usage: { input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens }, remaining_percentage, total_input_tokens, total_output_tokens, used_percentage }`
  - `quota`: map `{ "3p-5h", "3p-weekly", "gemini-5h", "gemini-weekly" }` -> `{ remaining_fraction, reset_in_seconds, reset_time }`
  - `model`: `{ id, display_name, effort }`
  - `workspace`: `{ current_dir, project_dir }` (+ `repo` added by wrapper)
  - `exceeds_200k_tokens`: `bool`
  - `transcript_path`: Antigravity's own `~/.gemini/antigravity/brain/<id>/.system_generated/logs/transcript.jsonl` (**not** Claude Code JSONL format).
- Notice on `11-25` live capture (before wrapper overwrite/divergence): `current_usage` summed to `363,680` (`360213 + 3467`), while `total_input_tokens` was `356,941` and `total_output_tokens` was `126,457` (cumulative) vs `current_usage.output_tokens = 229` (latest turn).
- When `current_usage` is `null` or omitted (early session, partial upstream payload, or minimal callers), `agy-ccline` currently leaves it `null`/absent, causing `@owloops/claude-powerline` to render `◔ 0 (100%)` and `starship-claude` to compute `0%`.
