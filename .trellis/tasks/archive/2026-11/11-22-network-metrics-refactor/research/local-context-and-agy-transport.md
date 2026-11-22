<Research: local-context-and-agy-transport>
- **Query**: Inspect current `<project-dir>` codebase state, `ccline v2.0.1` stdin & bridge integration contracts (including omitted `version` behavior for `timing.ttft`/`timing.tps`), local `cc-switch`/`agent-speed` presence, and `agy` proxy/network configuration clues.
- **Scope**: mixed (internal repo + local runtime/binaries + external `Haleclipse/CCometixLine` `v2.0.1` upstream source)
- **Date**: 2026-11-22 (Pre-refactor baseline snapshot. Current single-file implementation is documented in `../design.md` and `../verification.md`.)

## Findings

### 1. Observed Live `agy` Stdin Payload
From `<macos-home>/.claude/ccline/state/sessions/00000000-0000-4000-8000-000000000001.json` (`last_input`):
- Identity/session: `session_id`, `conversation_id`, `conversation_title`, `session_name`, `transcript_path`, `cwd`, `workspace.{current_dir, project_dir}`, `model.{id, display_name, effort}`, `terminal_width`, `agent_state`, `plan_tier`, `product: "antigravity"`, `subagents`.
- `context_window`: `context_window_size`, `total_input_tokens`, `total_output_tokens`, `used_percentage`, `remaining_percentage`, and `current_usage: { input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens }`.
- `quota`: keys `"3p-5h"`, `"3p-weekly"`, `"gemini-5h"`, `"gemini-weekly"`, each shaped `{ "remaining_fraction": <0..1>, "reset_in_seconds": <int>, "reset_time": "<RFC3339>" }`. (Note: `ccline` expects `rate_limits`, NOT `quota`.)

---

### 2. CCometixLine (`ccline v2.0.1`) Integration Contracts

Local binary `<macos-home>/.claude/ccline/ccline --version` reports `ccline 2.0.1`. Upstream `Haleclipse/CCometixLine` tag `v2.0.1` (`Cargo.toml:1-3`) matches the strings embedded in the local binary.

#### A. Stdin JSON Fields (`src/input.rs`, `src/metrics/usage.rs`, `src/metrics/projection.rs`)

Top-level `Input` (`src/input.rs:20-67`) uses `#[serde(default)]` and `lenient` deserialization per field (lines 9-18), so malformed individual top-level fields drop to `None` without failing the parse.

1. **`prompt_cache`** (`Input.prompt_cache: Option<PromptCache>`, `src/input.rs:55,168-186`):
   - `warm: Option<bool>` — must be `Some(true)` alongside future `expires_at` for countdown (`usage.rs:369-372`).
   - `caching_observed: Option<bool>` — if `Some(false)`, `cache` and `cache.cold_cost` return `None` / hide (`usage.rs:362-364`, `projection.rs:264-266`).
   - `ttl: Option<String>` — `"1h"` sets `ttl = 3600` (and write multiplier `2.0` in `rewarm_cost`); any other value defaults to `300` (5m) and write multiplier `1.25` (`usage.rs:365-368`, `projection.rs:257-260`).
   - `expires_at: Option<f64>` — Unix epoch **seconds**; `left = (t as i64) - ctx.now` (`usage.rs:369-371`).
   - `requests: Option<u64>` — `hit_ratio` is only displayed when `requests.unwrap_or(0) > 1` (`usage.rs:394-396`).
   - `hit_ratio: Option<f64>` — fraction `0.0..=1.0` (passed to `fmt::percent(hit)` at `usage.rs:395`).
   - `misses: Option<u64>` — shown when `> 0` (`usage.rs:397-399`).
   - `last_miss_cause: Option<MissCause>` (`src/input.rs:188-195`: `{ causes: Vec<String>, tools_added: Option<u64>, tools_removed: Option<u64>, system_char_delta: Option<i64> }`); `causes.first()` is formatted with `_` -> space (`usage.rs:400-403`).
   - `recache_tokens_if_cold: Option<u64>` — used by `projection::rewarm_cost` (`projection.rs:253-262`) if `builtin::input_price(model_id)` returns `Some`.
   - Other parsed fields: `expected_rebuilds: Option<u64>`, `cache_write_tokens: Option<u64>`, `miss_recache_tokens: Option<u64>`, `last_miss_at: Option<f64>`, `miss_causes: Option<BTreeMap<String, u64>>`.

2. **`rate_limits`** (`Input.rate_limits: Option<RateLimits>`, `src/input.rs:53,142-166`, `src/metrics/usage.rs:223-350`):
   - `five_hour: Option<Window>` -> feeds `quota.5h` (`FIVE_HOURS = 18_000`s, `usage.rs:8,263-270`).
   - `seven_day: Option<Window>` -> feeds `quota.7d` (`SEVEN_DAYS = 604_800`s, `usage.rs:9,272-279`).
   - `spend_limit: Option<SpendLimit>` -> feeds `quota.spend` (`{ used_percentage, resets_at, used_usd, limit_usd, period }`, `src/input.rs:158-166`).
   - `Window` (`src/input.rs:150-156`):
     - `used_percentage: Option<f64>` — `0..=100` scale (divided by `100.0` at `usage.rs:224`).
     - `resets_at: Option<f64>` — Unix epoch **seconds**; if `resets_at <= ctx.now`, `window()` returns `None` as stale (`usage.rs:225-229`).

3. **`context_window`** (`Input.context_window: Option<ContextWindow>`, `src/input.rs:43,110-128`, `src/metrics/usage.rs:183-218`):
   - `total_input_tokens: Option<u64>`, `total_output_tokens: Option<u64>`, `context_window_size: Option<u64>`, `used_percentage: Option<f64>`, `remaining_percentage: Option<f64>`, `current_usage: Option<Usage>` (`{ input_tokens, output_tokens, cache_creation_input_tokens, cache_read_input_tokens }`).
   - `context_tokens()` (`usage.rs:183-192`) prefers `total_input_tokens`, falling back to `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`.
   - `context()` (`usage.rs:198-204`) resolves window via `registry.resolve(...).window.or(cw.context_window_size)` and uses `used_percentage / 100.0` unless the model registry corrected the window (`window_corrected`), in which case it uses `tokens / window`.

#### B. `~/.claude/ccline/bridge/<session>.json` Schema (`src/state/bridge.rs`, `src/paths.rs`, `src/state/mod.rs`)

- **Path**: `bridge::dir()` (`src/state/bridge.rs:119-121`) = `paths::home().join("bridge")` (`src/paths.rs:7-15`: `$CCLINE_HOME/bridge` if non-empty, else `~/.claude/ccline/bridge`).
- **Filename**: `{safe_name(session)}.json` (`src/state/bridge.rs:123-125`), where `safe_name` (`src/state/mod.rs:140-147`) keeps only `[A-Za-z0-9_-]`, max 80 chars.
- **`Bridge` struct** (`src/state/bridge.rs:25-37`, `#[serde(default)]`):
  - `v: u32` — **must equal `1`** (`VERSION = 1`, `bridge.rs:15,129`).
  - `session: Option<String>` — if `Some(s)`, **must equal** stdin `input.session_id` (`bridge.rs:130`).
  - `updated_at: i64` — Unix epoch **milliseconds** (`bridge.rs:30-31`). Must satisfy `now_ms - bridge.updated_at <= 21_600_000` (6 hours; `MAX_AGE_MS = 6 * 3_600_000` at `bridge.rs:17,131`, where `now_ms = now * 1000` at `src/state/mod.rs:234`).
  - `context: Option<Context>` (`threshold: Option<u64>`, `auto: bool`, `window: Option<u64>`, `used: Option<u64>`, `categories: Vec<Category>`, `bridge.rs:40-62`).
  - `turn: Option<Turn>` (`bridge.rs:66-80`):
    - `model: Option<String>`
    - `ttft_ms: Option<u64>`
    - `tps: Option<f64>`
    - `duration_ms: Option<u64>`
    - `output_tokens: Option<u64>`
    - `ended_at: Option<i64>` (Unix epoch ms)
  - `tools: Vec<Tool>` (`{ name, since: i64, agent: Option<String> }`, `bridge.rs:82-90`).
  - `agents: Vec<Agent>` (`{ id, type (renamed from kind), status, description }`, `bridge.rs:92-102`).
- **Concurrency & pruning**: `read_in` (`bridge.rs:140-151`) retries once after `3 ms` if JSON parsing fails mid-write; atomic temp+rename or complete single writes are safe. `prune_in` (`bridge.rs:158-183`) deletes `.json` files older than 7 days (`PRUNE_AFTER`) once every 24h using a `.pruned` marker.

#### C. Verification: Do `timing.ttft` and `timing.tps` Work When `input.version` Is Omitted (`None`) AND `bridge/<session>.json` Exists?

**YES.** Verified in `CCometixLine v2.0.1`:
1. `src/main.rs:77-90`: `run()` calls `state::observe(&input, &text, &registry, now, tz)` unconditionally before rendering. (Caveat: `ccline preview <file>` at `src/main.rs:285-296` passes `StateView::default()`, so `preview` ignores `bridge/`.)
2. `src/state/mod.rs:185-235`: `observe()` gates bridge loading ONLY on `input.session_id` passing `safe_name(id).is_some()` (lines 185-188), then unconditionally calls `bridge::read(id, now * 1000)` (line 234). It never checks `input.version`.
3. `src/statusline.rs:73-81`: `lines()` only aborts with `"ccline needs Claude Code ..."` when `if let Some(v) = input.cc_version() && v < version::MIN_SUPPORTED`. When `input.version` is `None`, `input.cc_version()` is `None`, so it proceeds.
4. `src/metrics/mod.rs:196,264-268,291-296`: `Ctx::new` sets `cc: input.cc_version()` (`None`). `Ctx::supports(&self, min)` is `self.cc.is_none_or(|v| v >= min)` (line 267) — returning **`true`** for any `min` (including `gate::MODS = 2.1.287`, `gate::PROMPT_CACHE = 2.1.251`, `gate::SPEND_LIMIT = 2.1.251`). `metrics::read()` therefore executes `(metric.compute)(ctx, opts)`.
5. `src/metrics/live.rs:85-108,150-163`: `ttft()` reads `bridge(ctx)?.turn.as_ref()?.ttft_ms?` (`< 10_000` formatted as `{:.1}s`, else `fmt::duration_ms`); `tps()` reads `bridge(ctx)?.turn.as_ref()?.tps.filter(|t| *t > 0.0)?` (formatted as `{tps:.0}`, templates `["{tps} tok/s", "{tps}/s", "{tps}"]`). `needs_mod` is metadata for the TUI configurator only and is not checked in `read()`.

**Important note**: `agy-ccline` writes to `<ccline_dir>/bridge/<safe>.json` when `input.session_id` matches `bridge.session` (or `bridge.session` is `None`), `v == 1`, and `updated_at` is epoch milliseconds within 6 hours of render time.

### External References

- [Haleclipse/CCometixLine `v2.0.1` (`src/metrics/live.rs`)](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/metrics/live.rs) — `timing.ttft` / `timing.tps` definitions and `gate::MODS` metadata
- [Haleclipse/CCometixLine `v2.0.1` (`src/metrics/mod.rs`)](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/metrics/mod.rs) — `Ctx::supports()` behavior when `version` is `None`
- [Haleclipse/CCometixLine `v2.0.1` (`src/state/bridge.rs`)](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/state/bridge.rs) — `Bridge` / `Turn` schema, `VERSION = 1`, `MAX_AGE_MS = 6h`
- [Haleclipse/CCometixLine `v2.0.1` (`src/input.rs`)](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/input.rs) — `Input`, `PromptCache`, `RateLimits`, `ContextWindow` schemas
- [Haleclipse/CCometixLine `v2.0.1` (`src/metrics/usage.rs`)](https://raw.githubusercontent.com/Haleclipse/CCometixLine/v2.0.1/src/metrics/usage.rs) — `cache`, `quota.5h`, `quota.7d`, `context` computation rules

### Related Specs

- `.trellis/spec/engineering/architecture.md`
- `.trellis/spec/engineering/data-contracts.md`

## Caveats

- Upstream `ccline` line numbers were verified against GitHub tag `v2.0.1`, matching `<macos-home>/.claude/ccline/ccline` (`ccline 2.0.1`).
- `<project-dir>` was not a Git repository at the time of the probe.

## Design Verification Notes

### 1. `quota.5h` / `quota.7d` Pace Bar Format (`ccline v2.0.1`)
- **Defaults (`src/metrics/usage.rs:35,55-88`)**: Both `quota.5h` and `quota.7d` default to `widget: WidgetKind::Pace` (`usage.rs:57,74`) and `templates: ["{pct}%[ · {reset}]", "{pct}%", "{pct}%"]` (`WINDOW_TEMPLATES` at `usage.rs:35`). Default `cells` is `10` (`src/statusline.rs:272`).
- **Presets (`src/presets.rs:78,96`)**: `dashboard` uses `{ metric = "quota.5h", cells = 8 }`; `budget` uses `[{ metric = "quota.5h", cells = 10 }, { metric = "quota.7d", cells = 10 }, "quota.eta"]`.
- **Automatic `{arrow}` suffix (`src/widgets/mod.rs:124-141`)**: When `props.kind == WidgetKind::Pace` and `level != Level::Minimal` (`Full` or `Compact`), `widgets::render()` draws the 2-row `▀` pace bar (`mod.rs:102-105,215-230`), renders `format` (`{pct}%[ · {reset}]`), and **automatically appends `" " + arrow`** (`usage.rs:230-246`: `⇡` / `⇣` / `±` for Nerd/Unicode, `+` / `-` / `""` for ASCII). Putting `{arrow}` inside `format` is unnecessary and would duplicate it.
- **Minimal `config.toml` syntax**: `"quota.5h"` / `"quota.7d"` (or `{ metric = "quota.5h", cells = 10 }`) renders `[pace bar] 13% · 18:40 ⇣74%` and `[pace bar] 55% · Wed 23:00 ⇡15%` out of the box.

### 2. `cache` Template & Severity Precedence (`ccline v2.0.1`)
- **Optional group dropping (`src/widgets/template.rs:19-56,86-90,99-102`)**: `[` `]` groups are only emitted when every `{field}` inside is `Some`. In `format = "[{left} · ]{hit}% hit[ · {misses}× miss][ · {cause}]"`:
  - When `left` is `None` (`expires_at: None` or `warm != true`), `[{left} · ]` drops completely (no leading `" · "`).
  - `cause` accepts arbitrary digits/colons/spaces (`05:42`, `5m ago`): `template.rs:82-84` emits `f.text` verbatim (`usage.rs:402` only runs `.replace('_', " ")`; `SEPARATORS` splitting in `template.rs:59-74` applies only to literal template text, not field values).
  - **Top-level `{hit}` caveat (`template.rs:99-102`, `usage.rs:394-396`)**: Because `{hit}` is outside `[` `]` and `usage.rs:394` only sets `hit` when `requests > 1`, `render()` returns empty (hides the metric) if `requests <= 1`; wrapping `[{hit}% hit]` (as in `presets.rs:120`) or sending `requests > 1` avoids hiding.
- **`Severity::Warn` vs explicit `color` / `fg` / `icon_color` (`src/style/skin.rs:341-370`)**:
  - In `usage.rs:369-374`, `left == None` sets `Severity::Warn`.
  - In non-filled skins (`plain` / `bracket`, `skin.rs:346-358`):
    - `Role::Icon` (`skin.rs:355`): `item.icon_color.or(base)` -> **`icon_color` / `color` wins** (severity is NOT applied to the icon).
    - `Role::Text | Role::Strong` (`skin.rs:356`): `sev.or(item.fg).or(base)` -> **`Severity::Warn` (`Token::Warn`) overrides BOTH explicit `fg` and `color`!**
    - `Role::Sep` (`skin.rs:358`): uses `Token::Separator`.
  - (In filled skins `pill`/`powerline`, `segment()` at `skin.rs:265-280` likewise overrides `fg` or `bg` with `Token::Warn` when `contrast >= 3.0`.)

### 3. macOS arm64 SQLite Linkage & Build Environment
- **Toolchain**: `rustc 1.99.0` / `cargo 1.99.0` live at `<macos-home>/.rustup/toolchains/stable-aarch64-apple-darwin/bin/` (note: `~/.cargo/bin` only holds `repak` and a non-interactive shell without PATH setup does not expose `rustc`/`cargo`).
- **System SQLite3**: macOS system SQLite is `3.54.0` (dyld shared cache; no physical `/usr/lib/libsqlite3.dylib`), with CommandLineTools SDK header & TBD stub present at:
  - `/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk/usr/include/sqlite3.h` (582,825 bytes)
  - `/Library/Developer/CommandLineTools/SDKs/MacOSX.sdk/usr/lib/libsqlite3.tbd` (12,976 bytes)
- **Crate cache vs online**: `~/.cargo/registry/cache/index.crates.io-1949cf8c6b5b557f/` (95 cached `.crate` files) does **not** currently cache `rusqlite` or `libsqlite3-sys`, though `https://index.crates.io/ru/sq/rusqlite` is reachable (`HTTP/2 200`). Linking system `-lsqlite3` via thin `extern "C"` FFI (`#[link(name = "sqlite3")]`) builds offline with zero extra crates and ~0 KB SQLite binary overhead; `rusqlite` without `bundled` can also link the same system `libsqlite3.tbd` if online fetch is desired.
