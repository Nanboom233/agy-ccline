# omp-better-tui Feature Necessity Audit — Part 1 (everything outside thinking.ts)

Read-only audit. Date: 2026-11-25.
Evidence: plugin at `<macos-home>/Code/O/omp-better-tui` (HEAD `6621b5a`), stock omp v19.2.0 source at `/tmp/omp1920/can1357-oh-my-pi-5c5ecb1`, plugin PRD `.trellis/tasks/11-23-ccline-statusline/prd.md`.

## 1. `claude-clean` composer shape — **PARTIAL_OVERLAP_IN_19_2**

Plugin (`src/status-line.ts:8-35`): full-width horizontal rules top and bottom, `❯ ` gutter, zero padding, **no** status attachment, **no** bottom bar, no filled surface.

Stock v19.2.0 built-ins (`packages/coding-agent/src/ui/styles/composer/shapes.ts:236-335`):

| Shape | Top rule | Bottom rule | Status attachment | Bottom bar |
| --- | --- | --- | --- | --- |
| `claude` (line 242) | yes | yes | `top-rule-chip` | `left` |
| `pi` (258) | yes | yes | none | `full` |
| `rule` (285) | yes | no | `top-rule-chip` | `left` + gap |
| `borderless` (272) | no | no | none | `full` |

- No built-in shape offers `bottomBar: "none"` — the `bottomBar` type is `"full" | "left" | "none"` (shapes.ts:91) but every built-in sets `"full"` or `"left"`. The status chrome (`packages/coding-agent/src/ui/status/status-line.tsx:148-256`) always draws the segmented native status line in that bar.
- Exact remaining gap: stock `claude` gets the user **the same rules + gutter visual**, but always carries (a) the status chip docked on the top rule and (b) the native bottom status row. `claude-clean` exists to remove both so the plugin's own 2-row widget is the only status surface. Hiding stock segments entirely (empty `leftSegments`/`rightSegments`) would empty the bar's content but not necessarily remove the bar row itself — no stock config key suppresses the bar. Verdict stands: visually 80% reachable with stock `claude`, the last 20% (chrome-free, plugin-owned status surface) is unique.
- Note: if the user accepts stock's native status line instead of the plugin's rows, this feature becomes fully obsolete — but that decision depends on §2.

## 2. Two-row status line & pace-bar quota footer — **PARTIAL_OVERLAP_IN_19_2** (large unique remainder)

Plugin PRD rows (`.trellis/tasks/11-23-ccline-statusline/prd.md` §5-6) vs stock v19.2.0 segment catalog (`packages/coding-agent/src/config/status-line-schema.ts:1-31`):

| Plugin item | Stock coverage | Verdict |
| --- | --- | --- |
| Model + thinking level `(max)`/`(off)` | `model` segment exists; effort suffix covered by `statusLine.compactThinkingLevel` config | covered |
| Current directory with `~` shortening | `path` segment | covered |
| Context ` 131k/524k · 420k used` (current/window **plus** summed session input+output+cache-write+orchestration) | `context_pct`, `context_total` exist but show window size / percent — **no segment sums total session token consumption** | **unique** (the `· N used` suffix) |
| Prompt-cache `[<ttl> · ]<hit>% hit[ · <cause>]` with warm countdown and cold-cause text | `cache_hit` = bare percent with 2-decimal fixed format (`segments.ts:734-743`); `cache` = warm/cold icon only (744-756). **No TTL countdown, no miss-cause text** | **unique** (TTL countdown + cause) |
| Quota windows with **pace bars**: 10-cell `▀` painting usage on fg half and elapsed window time on bg half | `usage` segment (schema line 26, `segments.ts:505-557`) covers tier label, `5h/1d/7d/mo` percentages and reset countdowns, plus Claude reset-credit banking — **zero bar rendering anywhere in stock** (grep for `▀`/`paceBar` in `ui/status/` finds nothing) | **unique** (pace bars) |
| Pace deviation `⇡N%`/`⇣N%` (usage minus elapsed-time delta) | nothing comparable in stock | **unique** |
| Session billing excluding subagent spend | `cost` segment exists (total cost includes subagents; no decomposition) | **unique** (exclusion logic), partially covered |
| 2-row layout below the editor | stock status line is single-row top/bottom chrome; there is no second row surface — only extension widgets (`setWidget belowEditor`) provide one | **unique** |
| Nerd-icon styling per item with theme-token colors | stock segments use theme glyphs via `symbolPreset` | covered in spirit |

**What stock v19.2.0 can render with pure config.yml**: `vim model mode path git pr | session_name token_total cost context_pct` plus optionally `usage` (quota percents + resets + reset-credits), `cache_hit`, `token_rate` — one row, no bars, no TTL/cause, no billing split, no summed-used context.

**What only omp-better-tui renders**: the entire second row (pace bars + pace deviation + billing), the TTL-countdown/cause cache text, the `· used` consumption suffix, and the 2-row layout itself.

## 3. Tool & read-group compaction (`src/tools.ts`) — **PARTIAL_OVERLAP_IN_19_2**

Plugin behaviors:

1. Transcript presenter returning `{compact: {label, rows: []}}` for tool calls with arg detail (`command`/`path`/`pattern` first-line, 96-char cap, unicode-aware) — `tools.ts:206-230` region (`makePresenter`).
2. Diff-stat counts (`+N/−N`) appended to write/edit compact labels, computed by the plugin itself: write snapshots compared pre/post (`onToolCall`/`onToolResult`, `tools.ts:250-330`), edit stats parsed from `details.diff`; injected into `details.smartFold` (note: the key `smartFold` does **not** exist anywhere in stock v19.2.0 — grep over the full tree returns zero hits).
3. Mouse/keyboard expand-collapse targeting for native tool cards and read groups, including per-entry `p<id>`/`u<id>` granularity in read groups (`tools.ts:23-118`).

Stock v19.2.0 coverage:

- Compact rows **exist natively** and already carry label + first-line arg detail: `tool-block.tsx:417-432` (`activity()` falls back to `args.command`/`path`/`input` first line). Built-in presenters implement `activity()` per tool, e.g. edit (`ui/tools/edit.tsx:771-782`: operation label + shown path + rename/multifile suffix) and write (`ui/tools/write.tsx:457-470`). Bash/grep/etc. have their own presenters. **The plugin's item 1 is largely redundant in information content** — its added value is *forcing* compact presentation for everything (stock default draws full cards; compaction is manual), plus uniform styling.
- Diff stats: stock computes them for **full cards** (`edit.tsx:526-568` `diffStats`) but compact activity rows carry **no** `+N/−N`. Plugin item 2 is **unique**.
- Expansion gestures: stock read-groups and tool cards have native expand/collapse (`read-group.tsx` is a full native component). The plugin's mouse targeting layer is UX sugar on top of native behavior — mostly **covered**, though row-exact hit-testing for nested read entries may exceed stock's hit zones; minor.
- No stock config compacts tool activity by default (`display.hideToolActivity` is binary hide/show; compaction settings in the schema concern context compaction, not transcript folding).

Verdict: item 1 mostly redundant (information-wise), item 2 unique, item 3 mostly redundant. The auto-compaction behavior itself (always-compact mode) remains a real behavioral difference: stock has no "compact all tools by default" switch.

## 4. Runtime setting overrides & input/misc workarounds — **mechanism, not workaround; mostly NOT fixes stock absorbed**

Why overrides exist (PRD §3): deliberate product choice — apply `composer.shape=claude-clean`, `statusLine.showHookStatus=false`, `composer.tokenRate=true` **in memory, reversibly, without writing `config.yml`**, releasing ownership the moment the user sets an explicit value (`host.ts:223-470`, slot reconciliation). Assessment:

- `composer.tokenRate`: stock has this as a **native config key** already in 19.1.1 — the override is pure convenience, zero necessity. `OBSOLETE_IN_19_2` as a feature (it is one `omp config set` away).
- `statusLine.showHookStatus`: same — a plain boolean config key. `OBSOLETE_IN_19_2`.
- `composer.shape`: the override exists because `claude-clean` is plugin-registered; intrinsic to §1, not separable.
- The no-config-write property itself is **unique** user value (clean uninstall, no config drift) but is a design choice, not a capability.
- `releaseHeldInput` patch (`host.ts:250, 385-397, 462`): instrumentation hook for first-frame readiness/replay in the settings-override machinery — **not** a paste/input bugfix. In v19.2.0 the `Composer` class no longer exists in this form (only an unrelated same-name method in `tab-worker.ts`), so the mechanism dies with the architecture regardless; the override system needs a new readiness signal.
- `Image.prototype.render` observation (`host.ts:625-641`): measurement plumbing for the thinking-fold transcript machinery (part 2 scope), not a bugfix.
- No other input/paste/scroll/hashline bug workarounds found in non-thinking code: `normalizeWriteInput` (`host.ts:643-700`) is the plugin *replicating* host write-path rules for its own diff-stat snapshots, not fixing a host bug.

## 5. Summary table

| Feature | Verdict | Unique remainder in v19.2.0 |
| --- | --- | --- |
| `claude-clean` shape | PARTIAL_OVERLAP | chrome-free composer (no status chip, no native bar); stock `claude` covers the rules visual |
| Row 1: model/path/context/cache | PARTIAL_OVERLAP | `· N used` consumption suffix; cache TTL countdown + cold-cause text |
| Row 2: quota pace bars, `⇡/⇣` pace %, billing excl. subagents | STILL_UNIQUE (core), PARTIAL (percents/resets covered by stock `usage`) | the entire pace visualization, deviation indicator, billing decomposition, second row itself |
| 2-row widget layout | STILL_UNIQUE | stock has no second status row surface |
| Tool compaction presenter | PARTIAL_OVERLAP | auto-compact-all behavior; diff stats in compact rows are unique; arg-detail labels largely redundant vs stock `activity()` |
| Read-group/tool mouse expand targeting | mostly covered by stock native cards | minor hit-testing granularity |
| Runtime overrides `tokenRate`/`showHookStatus` | OBSOLETE (both are plain stock config keys) | only the reversible no-config-write mechanism itself |
| `releaseHeldInput`/image patches | mechanism, dies with architecture either way | — |

**Bottom line for Part 1**: the genuinely irreplaceable user-visible surface is the **second status row: pace bars, pace deviation, billing split, cache TTL/cause, summed-used context** plus the **auto-compact-all-tools behavior and compact-row diff stats**. Everything else is either covered by stock v19.2.0 segments/presenters or is convenience configuration. Notably, stock v19.2.0's new `usage` segment narrows the gap versus 19.1.x significantly — the quota *numbers* no longer need the plugin, only their visualization does.
