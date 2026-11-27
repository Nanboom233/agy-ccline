# Context Token Formula, Git Performance, and Exhaustive ccline Actions

Read-only analysis. Date: 2026-11-25.
Evidence: `src/main.rs`, archive `11-22-network-metrics-refactor` research, `research/agy-payload-and-sources.md`, upstream ccline v2.0.1 contract notes, microbenchmark run on this repo.

## 1. `context_window.total_input_tokens` — the overwrite explained

### 1.1 What `resolve_input_context` does, line by line (`src/main.rs:44-76`)

1. Lines 45-49: require `context_window` object and a positive `context_window_size`; otherwise the whole resolution is skipped (no context in bridge, no fallback).
2. Lines 50-56: **if `used_percentage` is a finite, non-negative number, overwrite `total_input_tokens`** with `round(used_percentage / 100 × context_window_size)`. The raw harness value is destroyed in the forwarded payload.
3. Lines 57-62: compute `uncached` = `current_usage.input_tokens + cache_creation_input_tokens` (only when `current_usage` is an object).
4. Lines 63-68: `current` = `total_input_tokens` **as possibly overwritten**; fallback when absent/invalid = `uncached + cache_read_input_tokens` (i.e. the full `current_usage` input sum).
5. Lines 69-74: the third return value (`fallback` session usage) = `uncached` (or `current` when no `current_usage`) **plus `total_output_tokens`** — used only as the bridge `System tools`-ish usage when no SQLite requests exist.

So three quantities exist: (a) raw `total_input_tokens` from agy — discarded whenever `used_percentage` is valid; (b) the percentage-derived value — what downstream tools see; (c) the `current_usage` sum — used only as a fallback.

### 1.2 Why the overwrite exists (evidence)

From `research/agy-payload-and-sources.md:76-86` live capture: `context_window_size = 1048576`, `used_percentage = 20.507`, raw `total_input_tokens = 215031`, and `current_usage` sum = `2615 + 0 + 197343 = 199958`.

- Percentage-derived: `round(0.20507 × 1048576) = 215030` — identical to raw `total_input_tokens` (215031) within rounding. **In this sample all three roughly agree** (the `current_usage` sum is ~7% lower because it is the *last API call's* breakdown, not the full current context — cache reads from earlier turns that are still in the window are not necessarily re-reported in the most recent response).
- The problem the overwrite solves is visible in the test fixture instead: `tests/statusline.rs:96-97` sends `used_percentage: 25.0` with `total_input_tokens: 999999` — i.e. **agy's raw value is not guaranteed to be consistent with the percentage**. When they diverge, ccline's rendering splits: ccline's `context()` metric (`usage.rs:198-204` in upstream v2.0.1) uses **`used_percentage / 100` directly** for its percentage display, while `context_tokens()` (`usage.rs:183-192`) prefers **`total_input_tokens`** for the absolute token count. Without the overwrite, ccline would show e.g. "999999 tokens / 25%" — internally contradictory.
- Historical note: no design-doc rationale was recorded (the archived `design.md`/`prd.md` of 11-22 do not mention the overwrite); the reasoning above is reconstructed from the ccline upstream contract plus the fixture. `[INFERENCE]` for intent, but the mechanics are verified.

### 1.3 Concrete numeric walkthrough

| Quantity | Consistent sample | Divergent fixture |
| --- | --- | --- |
| raw `total_input_tokens` | 215,031 | 999,999 |
| `round(pct/100 × size)` | 215,030 (20.507% × 1,048,576) | 131,072 (25% × 524,288) |
| `current_usage` sum | 199,958 | (absent → fallback = same sum, or 0) |
| what downstream sees after overwrite | 215,030 | **131,072** |

### 1.4 Pros and cons for generic tools

**`used_percentage × size` (current behavior)** — pros: guaranteed consistency between the absolute count and the percentage every consumer displays; robust when raw `total_input_tokens` is absent/stale (it is the percentage agy actually maintains). Cons: precision is capped by the percentage's resolution (a percentage rounded to 0.1% in a 1M window means ±1,048 tokens of quantization); if raw `total_input_tokens` was *more* accurate, information is destroyed; the percentage may lag or lead the token count during streaming.

**`current_usage` sum** — pros: exact per-response accounting matching Claude Code's official semantics (`input + cache_creation + cache_read` of the last response); no quantization. Cons: describes the *last API call*, not the current window occupancy — after compaction or cache expiry these diverge badly (in the sample, 199,958 vs 215,031, a 7% undercount); `current_usage` is `null` before the first response.

**Generic-consumer impact**: ccstatusline / starship-claude / jq scripts typically read `total_input_tokens` and/or `used_percentage` — whichever they read, they now see mutually consistent values, so the overwrite is *neutral-to-positive* for all consumers, not ccline-specific. Verdict: keep the overwrite as unconditional parity normalization, but note the quantization caveat in docs.

## 2. Git operations: direct read vs subprocess vs resident process

### 2.1 What Claude Code parity actually requires

From the contract (`research/claude-code-statusline-contract.md`): `workspace.git_worktree` (linked worktree name — readable from the `.git` **file** in a worktree checkout), `workspace.repo.{host,owner,name}` (parsed from `.git/config` `[remote "origin"]` url). `worktree.*` is Claude-Code-session metadata, not git. `pr.*` needs GitHub/GitLab API — network. **No branch/dirty/staged/ahead-behind in the stdin contract at all.** Note agy's own payload carries `vcs.type: "git"` only.

### 2.2 Microbenchmark on this repo (macOS arm64, warm cache)

| Method | p50 | p95 |
| --- | --- | --- |
| Direct `.git` stat + `.git/config` read+parse (both fields) | **11.5 µs** | 13.3 µs |
| `git rev-parse --git-dir` + `git remote get-url origin` (2 spawns) | **18.63 ms** | 22.57 ms |
| Unix domain socket round-trip (bare ping-pong, daemon already running) | 2.8 µs | 8.2 µs |

Direct file reads are ~1,600× faster than subprocess spawning. A resident daemon's raw IPC round-trip is faster still (2.8 µs), but that number is misleading: it excludes serialization/deserialization of the request, the daemon doing the *same* file reads (11.5 µs of work happens regardless — it just moves to the daemon), plus connection setup.

### 2.3 Honest comparison for the parity fields

- For `workspace.git_worktree` + `workspace.repo.*`: the total work is two small file reads. Direct: ~12 µs, zero moving parts. Daemon: ~3 µs IPC + ~12 µs the same reads inside the daemon + protocol serialization ≈ **no faster end-to-end**, while adding: daemon lifecycle management (spawn, orphan reaping, crash recovery), stale-cache invalidation (`.git/config` can change; HEAD moves on every commit/checkout — a daemon must watch or re-stat, at which point it is doing the direct reads anyway), a second failure domain, Windows named-pipe semantics differing from Unix sockets, and a persistence/security surface (a long-lived process holding repo state).
- Resident process only pays off when the per-query work is *heavy and cacheable*: `git status` of a large tree (10-100 ms+, watchman-style), or `gh pr view`/`glab` network calls for `pr.*` (100-500 ms, auth token reuse, aggressive caching). Even then, `pr.*` is optional in the contract and absent on machines without gh auth — a daemon whose only job is an optional field is poor economics for a statusline that must complete in well under the 300 ms debounce window.
- **Recommendation backed by measurement: direct `.git` file reads; no subprocess, no daemon.** The 300 ms Claude Code debounce budget makes even the subprocess acceptable in a pinch (18 ms), but there is no reason to spend it. If `pr.*` support is ever added, a short-lived cache file with TTL (like the existing bridge pattern) is simpler than a resident process.

## 3. Exhaustive ccline-specific actions inventory

Classification of effect on generic (non-ccline) consumers: **[harmful]** corrupts or loses data for them, **[noise]** harmless but pointless, **[fatal-if-absent]** ccline breaks without it.

| # | `file:line` | Action | Why ccline requires it | Effect on generic tools if it runs / if gated |
| --- | --- | --- | --- | --- |
| 1 | `Cargo.toml:2` | package/bin name `agy-ccline` | install convention | [noise] cosmetic only |
| 2 | `src/main.rs:24-40` | `validate_session_id` — sanitize session id into an 80-char `[A-Za-z0-9_-]` filename key | bridge filename `<safe>.json` must be a safe single path component on Windows+Unix | [noise] pure function, only serves bridge path construction |
| 3 | `src/main.rs:80-90` | `serialize_bridge_context` — fabricate 4-entry `categories` (`Window`/`Messages`/`System prompt`/`System tools`) with `kind: used/other` | ccline's `context.breakdown` metric consumes exactly this synthetic category layout; the categories are not real measurements | [harmful] if emitted to generic tools — fabricated semantics; bridge-only so currently invisible to them |
| 4 | `src/main.rs:128` | `input_obj.remove("version")` | ccline aborts when `version < MIN_SUPPORTED` (`statusline.rs:73-81` upstream); agy sends `1.5.14`; `None` version passes all gates (`Ctx::supports` returns true) | **[harmful]** — generic tools that display or gate on `version` lose it. Must be gated to ccline |
| 5 | `src/main.rs:129` | `input_obj.remove("subagents")` | payload hygiene for ccline (large array, unused) | **[harmful]** — data loss for generic consumers that could use it. Gate or pass-through |
| 6 | `src/main.rs:130` | capture + `remove("quota")` after rate_limits mapping | quota is agy-native; removal avoids confusion | [noise/harmful] — removal loses agy-native data; keep pass-through for generic mode |
| 7 | `src/main.rs:132` | `ccline = home.join(".claude/ccline")` hardcoded root | ccline install layout | **[harmful]** — entire reason non-ccline users get `~/.claude/ccline/` writes. Gate |
| 8 | `src/main.rs:140-143` | `bridge_path = ~/.claude/ccline/bridge/<safe>.json` | sideband channel ccline polls (`state/mod.rs:234` upstream) | [harmful] filesystem writes in a directory non-ccline users may not even own |
| 9 | `src/main.rs:147-152` | on non-busy DB error `fs::remove_file(&bridge_path)` | stale bridge would show wrong session data | [harmful] as above |
| 10 | `src/main.rs:159-200` | build/write bridge `{"v":1,"session","updated_at",turn,context}`; skip write when unchanged and `updated_at` < 1h old (comment line 178: refresh inside ccline's 6h `MAX_AGE_MS`); delete bridge when neither context nor turn exists | exact upstream bridge schema (`v` must be 1, `session` must match, 6-hour expiry) | [fatal-if-absent] for ccline — `timing.ttft`/`tps`/`context.breakdown` die; [harmful] writes for generic |
| 11 | `src/main.rs:165-176` | bridge `turn` object: `model`, `ttft_ms`, `tps`, optional `duration_ms`, `output_tokens`, `ended_at` | exact upstream `Turn` struct (`bridge.rs:66-80`); drives `timing.ttft`/`timing.tps` | same as #10 |
| 12 | `src/main.rs:207-217` | effort synthesis: read agy-native `model.effort` string, dedupe against `({effort})` suffix already present in `display_name` (case-insensitive sliding window), emit standard `effort.level` object | ccline renders `effort.level`; the dedup prevents `(high) (high)` double display when agy already embeds effort in the model label | mixed: synthesis is [P] parity-useful; the **`({effort})` dedup is a ccline-display hack** [noise] for others |
| 13 | `src/main.rs:218-243` | map `quota` → `rate_limits.five_hour/seven_day` with gemini-vs-3p preference by model name substring | ccline reads only `rate_limits` (upstream input.rs:142-166) | [P] parity-useful for **all** consumers — keep unconditional |
| 14 | `src/main.rs:244-248` | `cost.total_usd` → `cost.total_cost_usd` | standard field name | [P] keep unconditional |
| 15 | `src/main.rs:249-256` | `conversation_title` → `session_name` when empty | standard field name | [P] keep unconditional |
| 16 | `src/main.rs:257-300` | synthesize `prompt_cache` when absent: `caching_observed`, `requests`, `hit_ratio`, `misses` | ccline cache metric reads these standard-named fields | [P]-ish parity-useful; note ccline hides `{hit}` unless `requests > 1` (upstream template caveat) |
| 17 | `src/main.rs:274-297` | **`last_miss_cause.causes: ["{age} missed {tokens}"]`** — hand-rolled prose string (`just`/`Ns ago`/`Nm ago`/`Nh ago`/`Nd ago` + k/M token formatting with tenths) | ccline's `cache` metric prints `causes.first()` verbatim in the template (`usage.rs:400-403`); the string is pre-formatted display prose exploiting that passthrough | **[harmful]** — violates the standard contract (causes are enums like `ttl_expired_5m`; `last_miss_at` carries the time). Any generic consumer rendering enums gets garbage. Must be ccline-gated; generic mode should emit `last_miss_at` epoch + enum causes |
| 18 | `src/main.rs:302-306` | executable name `ccline`/`ccline.exe` under the hardcoded dir | invocation itself | n/a — replaced by generic command resolution |
| 19 | `src/main.rs:311-313` | forward `COLUMNS` env from `terminal_width` | ccline uses terminal width for compaction | [R] generic robustness — keep for all consumers (note: `LINES` is **not** forwarded — minor gap vs Claude Code contract) |
| 20 | `src/main.rs:316-343` | stdout drain on separate thread + 50 ms `recv_timeout` cutoff; forward output only on exit 0 | a detached Windows ccline **update-check grandchild** inherits the stdout pipe and holds it open after ccline exits — without the thread+timeout the wrapper hangs | [R] generic robustness for any child that forks detached grandchildren — keep unconditional; the 50 ms cutoff is wrapper policy |
| 21 | `src/metrics.rs:53-80` | status-8 streaming: TTFT + weighted TPS from ≤3 measured turns within 10 min; needs source write within 300 s | timing semantics matched to what ccline's `timing.ttft`/`tps` display expects | neutral — metrics engine is consumer-agnostic; only its *encoding* (bridge turn) is ccline-specific |
| 22 | `src/metrics.rs:91-111` | completed streams ≥100 ms use exact speed; shorter keep prior; zero output clears | display stability for ccline's tok/s readout | neutral as above |
| 23 | `src/metrics.rs:122-134` | miss detection: lost ≥ 64,000 tokens, prior cached > 0, `total×2 ≥ previous_total`, `cached×2 < expected` | tuned so ccline's miss prose doesn't noise-fire on small prefix churn | neutral — threshold choice is a metrics policy any consumer could share |
| 24 | `tests/statusline.rs:72-77` | `CCLINE_TEST_BIN` required — real ccline binary copied into fixture for **all** 19 tests | end-to-end rendering assertions | [harmful] — blocks testing generic behavior without ccline installed |
| 25 | `tests/statusline.rs:41-70` | fixture writes `state/update.json` + full `config.toml` with `timing.ttft`, `timing.tps`, `context.breakdown`, `cache`, `quota.5h/7d` | tests assert through real ccline rendering | same as #24 |
| 26 | `tests/statusline.rs:133,138` | `CCLINE_HOME` env passed | ccline path override | test-only |
| 27 | `src/db.rs` (entire) | SQLite/protobuf reader of agy conversation databases | feeds the bridge — but the reader itself is harness-native, **not** ccline-specific | none — keep for all modes |
| 28 | `src/main.rs:94-107` | `write_json_atomic` | generic utility used for bridge writes | none — reusable |

Actions #4, #5, #7-11, #17 are the mandatory ccline-gating set for generic mode; #2-3, #6, #24-26 follow as test/build consequences; #12-16 and #19-23 are parity or neutral and stay unconditional.
