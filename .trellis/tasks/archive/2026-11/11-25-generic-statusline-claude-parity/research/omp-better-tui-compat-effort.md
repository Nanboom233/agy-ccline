# omp-better-tui Dual-Version Compatibility Effort Estimate

Read-only analysis for Trellis task `11-25-generic-statusline-claude-parity`. Date: 2026-11-25.
Evidence: local plugin at `<macos-home>/Code/O/omp-better-tui` (HEAD `6621b5a`, 2026-11-19), local omp 19.1.1, upstream `can1357/oh-my-pi` tag `v19.2.0` source tarball (`/tmp/omp1920/can1357-oh-my-pi-5c5ecb1`).

## 1. Baseline Inventory

### 1.1 LOC

| File | Lines | Role |
| --- | ---: | --- |
| `index.ts` | 43 | extension factory: registrations, event wiring |
| `src/host.ts` | 699 | dynamic-import loaders for host/pi-tui internals, monkeypatch helpers, setting-override machinery, type re-exports |
| `src/plugin.ts` | 387 | composition root: settings decode/poll, feature lifecycle, error containment |
| `src/status-line.ts` | 580 | `claude-clean` composer shape (lines 8-35), quota pace-bar widget (lines 97-580) |
| `src/thinking.ts` | 1,856 | smart thinking-fold: transcript presenter, composer/transcript monkeypatches, fold state, link scheme |
| `src/tools.ts` | 417 | tool/read-group compaction via transcript presenter |
| **production total** | **3,982** | |
| `tests/input.test.ts` | 704 | |
| `tests/plugin.test.ts` | 813 | |
| `tests/status-line.test.ts` | 946 | |
| `tests/thinking.test.ts` | 320 | |
| `tests/tools.test.ts` | 165 | |
| **test total** | **2,948** | |
| **grand total** | **6,930** | |

### 1.2 Feature map

| Feature | Location | Host coupling style |
| --- | --- | --- |
| `claude-clean` composer shape (horizontal rules, no native bars) | `status-line.ts:8-35` | `pi.registerComposerShape` with old `ComposerShapeDefinition` |
| Pace-bar quota footer (`▀` bars, 5h/daily/7d/monthly, `⇡/⇣` pace %) | `status-line.ts:97-580` | `ctx.ui.setWidget(..., {placement:"belowEditor"})` rows object; quota data via host `pi-ai` usage APIs and OAuth identity |
| Runtime setting overrides (`composer.shape→claude-clean`, `showHookStatus→false`, `tokenRate→true`) | `host.ts:223-470` | prototype patch on `prompt.Composer.prototype.releaseHeldInput`, settings-registry deep import |
| Smart thinking fold (collapse/expand thinking blocks, link scheme) | `thinking.ts` (whole) | presenter API **plus** deep monkeypatches: `Composer.prototype.renderFrame` (line 907), `InteractiveMode.prototype.isCompactTodoMode` (908), `AssistantMessageComponent.prototype` (282), `KeybindingsManager.prototype` (351), `instanceof host.Markdown/TranscriptContainer/AssistantMessageComponent` (514, 1103, 1164), `new host.ScrollView` (1084) |
| Tool/read-group compaction | `tools.ts` | `instanceof host.ToolExecutionComponent`/`ReadToolGroupComponent` (59-100) inside presenter decisions |
| Settings schema/polling for the plugin itself | `plugin.ts` | host settings-registry deep imports (still present in v19.2.0) |

### 1.3 pi-tui / host touchpoints (host.ts)

- ~20 dynamic `import()` of pi-tui internals: `chat/assistant-message`, `native/state`, `chat/thinking-display`, `theme`, `status-line`, `prompt/composer` (×2), `chrome/transcript-container`, `components/scroll-view`, `mouse`, `utils`, `components/image`, `chat/tool-execution`, `chat/read-tool-group`, `tools/hashline-format` (lines 55-58, 145-147, 233, 598-612, 690).
- Type re-exports from `pi-tui` root, `pi-tui/overlays/composer-shape-registry`, `pi-tui/native/node`, `pi-tui/chat/extension-types` (lines 136, 582-587).
- ~12 dynamic imports of `pi-coding-agent` internals (`modes/interactive-mode`, `config/registry`, `config/settings`, `internal-urls/*`, `tools/*`, `slash-commands/helpers/active-oauth-account`, …).
- `pi-ai` for usage-report types.

## 2. Breakage Matrix: omp 19.1.x vs 19.2.0

### 2.1 Loader mechanics in v19.2.0 (hard-blocker check) — verified in source

`packages/coding-agent/src/extensibility/plugins/legacy-pi-compat.ts`:

1. A Bun plugin rewrites **static** import/require specifiers of extension sources via Babel before load.
2. **Only foreign scopes are hard-rejected**: `@mariozechner/pi-tui` and `@earendil-works/pi-tui` throw `PiTuiImportError` at load (line 842-868). `@oh-my-pi/pi-tui` is **not** in the reject regex.
3. Canonical `@oh-my-pi/*` specifiers first resolve to the host's bundled copy. In the compiled binary only package-root keys exist as bundled virtual modules. Deep pi-tui subpaths (`chat/…`, `prompt/composer`, `chrome/…`) **do not exist in pi-tui 19.x** — v19 `packages/tui/src` contains only the reactive core (`node.ts`, `reactive.ts`, `native/`, `term/`, `theme/`, `text/`); the entire `chat/`, `chrome/`, `components/`, `prompt/`, `overlays/`, `status-line/` tree is gone.
4. When host resolution fails, resolution **falls through to the extension's own `node_modules`** (`resolveExtensionBareDependency`). Because the plugin is a symlinked source repo whose devDependencies install `pi-tui@18.18.0` locally, deep imports **will resolve — to the old 18.x copy**. Consequences: `instanceof` checks against host classes fail silently, prototype patches land on dead classes, and renderer return types mismatch the host contract. This is a **silent-degradation path, not a clean load error** — harder to detect than a rejection.
5. Dynamic `import()` specifiers are rewritten by the same pass when statically analyzable; the fallback path is identical.

**Answer to the critical question**: a single plugin build *can* technically branch at runtime without triggering the hard rejection (rejection is foreign-scope-only), but any import specifier that resolves to the extension-local pi-tui 18.x under 19.2.0 produces silently dead features. Dual support cannot rely on "load and see"; it needs explicit version detection **before** any pi-tui deep import executes.

### 2.2 Per-touchpoint classification

| Touchpoint | v19.2.0 status | Severity |
| --- | --- | --- |
| `pi.registerComposerShape` | `SIGNATURE_CHANGE`: now takes `ComposerShape` (`packages/coding-agent/src/ui/styles/composer/shapes.ts`) — flat shape with `id`, `row()`, `top()/bottom()`, `paddingX`, `status`, `PaintContext` from pi-tui; old `{label, style:{renderTop,renderRow,renderBottom,…}}` form invalid. Conceptually close; mechanical adapter | small |
| `ctx.ui.setWidget` rows object `{render(width): string[]}` | `UNCHANGED` (supported as `ExtensionRows` escape hatch, `render-types.ts:15-28`) | none |
| `registerTranscriptPresenter` contract | `UNCHANGED` (same `(block) => presentation` shape, minor new custom types) | none |
| `registerAssistantThinkingRenderer` | `SIGNATURE_CHANGE`: returns `ExtensionRender` (`JSXNode | ExtensionRows`) instead of pi-tui `Component`; theme type moved to `pi-tui/theme/contract` | medium |
| Quota data path (`pi-ai` usage reports, OAuth identity, `active-oauth-account` helper) | `UNCHANGED`: all deep `pi-coding-agent`/`pi-ai` paths used by the plugin verified present in v19.2.0 (17/17 paths in §evidence) | none |
| pi-tui deep imports (`chat/*`, `chrome/*`, `components/*`, `prompt/composer`, `overlays/*`, `status-line`, `mouse`, `utils`, `tools/hashline-format`) | `REMOVED_OR_REPLACED_ARCHITECTURE`: module tree gone in pi-tui 19.x | fatal as written |
| `Composer.prototype.renderFrame` / `InteractiveMode.prototype.isCompactTodoMode` / `AssistantMessageComponent` / `KeybindingsManager` / `Markdown` / `TranscriptContainer` / `ScrollView` / `Image.prototype.render` patches | `REMOVED_OR_REPLACED_ARCHITECTURE`: the classes, component tree and frame pipeline were rewritten into the reactive node tree; no equivalent patch surface | fatal as written — needs redesign, not rewrite |
| Composer vim/typing input capture surface (`thinking.ts` "input window") | `REMOVED_OR_REPLACED_ARCHITECTURE` for the same reason; partial new hook surface exists via `ctx.ui.composer` (`addKeyHandler`, `addDecorator`, `setSubmitTransform`, `setShape`) but does not cover transcript-frame allocation | fatal — open design question |
| `pi-tui/thinking`, `pi-tui/fuzzy`, `pi-tui/vim`, etc. helper paths | `PATH_OR_SYMBOL_MOVED`: explicit remap table exists (`legacy-pi-compat.ts:883-890`) — only for these leaf helpers | none (not used by plugin anyway) |
| Native overlap in stock v19.2.0 | `NO_LONGER_NEEDED` candidates: **none found** — no native pace-bar/quota footer, no smart thinking fold. `composer.tokenRate` exists in 19.1 already. So migration is required to keep every feature | — |

## 3. Strategy Comparison

### Option A — migrate to v19.2.0-only

| Item | Estimate |
| --- | --- |
| Files touched | all 6 production files; `host.ts` mostly rewritten/deleted; `thinking.ts` redesigned |
| Production LOC | rewrite/adapter: composer shape ~40-80; status-line widget theme/wiring ~80-150 (rows escape hatch survives, most ANSI/pace logic portable); loading machinery simplified −200 to −350 net (runtime detection of removal, new theme/paint imports); thinking-fold **redesign** 800-1,500 new/changed; tools.ts presenter ~100-200. Net change ≈ **+600 to +1,200 / −800 to −1,400**, final size roughly 3,500-4,200 lines |
| Test LOC | adapt all 5 suites; net ±20-40% (≈ +400 to +900) |
| Effort | 4-9 engineering days: 1-2d composer+statusline+settings, **2-6d smart-fold redesign** (dominant uncertainty: whether pi-tui reactive composer exposes any hook for transcript-frame folding at all; worst case feature is dropped or re-scoped), 1d verification |
| Verification | single-host: install 19.2.0, run existing manual/automated flows; `bun test` suite mostly portable since it mocks host modules (mocks must be reshaped) |
| Risk | concentrated in the smart-fold redesign; everything else is mechanical |

### Option B — single codebase, both v19.1.x and v19.2.0+

| Item | Estimate |
| --- | --- |
| Files touched | all production files + 3-5 new adapter modules (`host-18.ts`, `host-19.ts`, `detect.ts`, vendored type shims) + build/type gymnastics |
| Production LOC | everything in Option A **plus**: version detection (~50), dual adapter seam per touchpoint (~300-500 glue), vendored dual type surface for `tsc` (~150-250 ambient decls or `any` casts), the old pi-tui code path retained (~2,500 lines cannot be deleted). Net ≈ **+1,200 to +2,200** on top of today, repo grows to ~5,500-6,000 production lines |
| Test LOC | dual mock matrices: roughly **×1.6-2** (≈ +1,500 to +2,900); CI must run against both omp versions |
| Effort | **7-14 engineering days**; detection must run before any pi-tui import executes, so all dynamic imports must be restructured behind the detection gate |
| Verification | needs both 19.1.1 and 19.2.0 side by side: possible (brew pin + manual binary copy, or `PI_BUNDLED` dev installs) but doubles every manual UI verification pass and no existing CI does this |
| Risk | highest: monkeypatched internals differ per engine; the silent-degradation loader fallback (§2.1.4) means a detection bug produces invisible feature loss, not errors; every upstream release must be checked against two adapter layers. Maintenance cost roughly doubles permanently |

### Option C — branch/version split

| Item | Estimate |
| --- | --- |
| Mechanics | tag current HEAD as `v0.1.x` (omp ≤ 19.1.x, frozen), migrate `main` to `v0.2.0` exactly as Option A; `~/.omp/plugins` can pin either ref |
| LOC/effort | identical to Option A (+ one-time release hygiene, < 0.5 day) |
| Maintenance | backports only for critical fixes; user controls all target machines, so in practice the old branch dies within weeks |
| Risk | lowest incremental risk; same technical risk as Option A |

### Comparison summary

| Axis | A: 19.2-only | B: dual | C: branch split |
| --- | --- | --- | --- |
| Production LOC delta | +600…+1,200 net | +1,200…+2,200 net | = A |
| Test LOC delta | +400…+900 | +1,500…+2,900 | = A |
| Effort | 4-9 days | 7-14 days | = A + 0.5 d |
| Permanent maintenance | baseline | ~2× forever | ≈ baseline |
| Silent-failure risk | low after migration | high (loader fallback traps) | low |
| Value of dual support | — | only real if some machine must stay on omp ≤ 19.1.x | users upgrade omp everywhere instead |

## 4. Recommendation-relevant facts (not a decision)

1. All omp installs in scope are user-controlled (macOS brew; no evidence of pinned old versions anywhere). Dual runtime support has no identified beneficiary — its cost buys nothing once machines upgrade.
2. The dominant cost/uncertainty in **every** option is identical: the smart-fold redesign against pi-tui's reactive architecture. Before any estimate is committed, a ~0.5-1 day spike should answer: does v19.2.0 expose a supported way to fold/collapse assistant thinking in the transcript (presenter compaction hooks, composer decorators, or transcript presenter alone)? `TranscriptPresenter` already supports `"compact"`/`"hidden"` presentations — if the existing presenter covers most of the fold UX, the thinking.ts monkeypatch layer (~60% of the file) may be deletable rather than redesigned, cutting Option A/C toward the low end (~4-5 days, net negative LOC).
3. If the user accepts "19.1.x users keep v0.1.x forever" (Option C), zero dual-support code is ever written. This matches how the plugin is already distributed (git ref via `package.json` in `~/.omp/plugins`).
