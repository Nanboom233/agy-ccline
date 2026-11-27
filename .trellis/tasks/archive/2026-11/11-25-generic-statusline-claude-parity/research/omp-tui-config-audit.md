# omp TUI Configuration Audit

Read-only audit for Trellis task `11-25-generic-statusline-claude-parity`. Date: 2026-11-25.
No updates run, no configs modified, no remote machines touched.

## 1. Local omp Installation

| Fact | Value | Source |
| --- | --- | --- |
| Binary | `/opt/homebrew/bin/omp` (Mach-O arm64, Homebrew Cellar `omp/19.1.1`) | `which omp`, `ls /opt/homebrew/Cellar/omp` |
| Installed version | **19.1.1** | `omp --version` → `omp/19.1.1` |
| Latest available | **19.2.0** (published 2026-11-25T08:32Z, same day) | `omp update --check` (read-only); GitHub release `can1357/oh-my-pi` tag `v19.2.0` |
| Auto-update | disabled (`update.auto: false` in `config.yml`) | `~/.omp/agent/config.yml` |
| Project layer | no project-scope config keys in this repo (`.omp/` has only agents/commands/extensions/skills) | `omp config list --scope project` |
| Total config schema keys | 644 | `omp config list --json` |

## 2. Current User-Set TUI/Display Keys (global scope)

Only 10 TUI-adjacent keys are explicitly set in `~/.omp/agent/config.yml`; every other TUI key runs at the v19.1.1 default:

| Key | User value | v19.1.1 default context |
| --- | --- | --- |
| `theme.dark` | `dark-arctic` | non-default (default is plain `dark`-family) |
| `theme.light` | `light` | default-like |
| `symbolPreset` | `nerd` | non-default (Unicode is baseline) |
| `composer.shape` | `claude` | non-default layout |
| `display.hideToolActivity` | `false` | default |
| `display.subagentLivePreview` | `true` | default |
| `display.smoothStreaming` | `true` | default |
| `display.showTokenUsage` | `true` | default |
| `terminal.showProgress` | `false` | non-default (progress OSC off) |
| `statusLine.preset` | `custom` | non-default — implies hand-tuned segments, but **no `statusLine.leftSegments`/`rightSegments`/`segmentOptions` keys exist in `config.yml`** |

### Important observation: `statusLine.preset: custom` without custom segments

`omp config list` reports `statusLine.leftSegments = [vim, model, mode, path, git, pr]` and `rightSegments = [session_name, token_total, cost, context_pct]`, separator `powerline-thin`, `contextLine = embedded`, `sessionAccent = true`, `compactThinkingLevel = true`, `showHookStatus = true`, `transparent = false`. None of these are written in `config.yml`, so they are **defaults**. Either the preset value `custom` is vestigial (set during onboarding/setup v3) or a previously customized segment list was lost/reset. This is the single most suspicious state in the current config and needs a user decision: confirm intended segments or reset the preset.

### Effective TUI defaults worth recording (all currently default)

`tui.maxFps = 30`, `tui.motion = full`, `tui.spinnerInterval = null`, `tui.titleSpinner = braille`, `tui.titleState = true`, `tui.mouse = false`, `tui.vimMode = false`, `tui.vimModeDisplay = text`, `tui.renderMermaid/renderSvg/renderEmbeds/autoGraph = true/auto`, `tui.hyperlinks = auto`, `tui.tight = false`, `tui.textSizing = false`, `display.shimmer = classic`, `display.pinnedAgents = collapsed`, `display.cacheMissMarker = false`, `display.showTurnTime = false`, `composer.tokenRate = false`, `composer.predictions = true`, `goal.statusInFooter = true`, `terminal.programStatus = true`, `terminal.showImages = true`, `colorBlindMode = false`.

## 3. What v19.2.0 Changes for TUI/Display Config

Evidence: GitHub release notes for `v19.2.0` (`@oh-my-pi/pi-coding-agent` and `@oh-my-pi/pi-tui` sections). No secrets involved.

### New config keys added in v19.2.0

| Key | Meaning |
| --- | --- |
| `tui.vimYankToClipboard` | plain `y` copies to system clipboard (default off; behavior change: `y` no longer yanks to clipboard unless enabled, use `"+y`/`"*y` explicitly) |
| `tui.vimStartMode` | start mode for each new prompt (Insert default) |
| `tui.vimShowCommand` | command display in Vim mode |

These matter only because the user has `tui.vimMode = false` today — **no vim config needed unless vim mode is enabled**. Notably, v19.2.0 "make Vim mode behave like Vim" (PR #20037) was a headline change.

### Breaking / behavioral changes affecting TUI experience

1. **pi-tui migration (breaking)**: the entire interactive UI was rebuilt on `@oh-my-pi/pi-tui` "while preserving the existing appearance and layout". Extensions/hooks/custom tools using old pi-tui imports **no longer load**. Impact on this user: hooks live under `~/.omp/agent/hooks/` (pre/, tests/) — any hook rendering UI through removed APIs breaks on upgrade. `registerComposerShape` API changed — relevant because the user runs `composer.shape: claude` (a built-in shape, safe, but custom composer extensions would break).
2. **Config reload**: files now polled every 500 ms instead of file-watch — improves network drives; neutral for local use.
3. **Rendering performance**: streaming text and tool progress no longer repaint unchanged status-bar content; shimmer motion at 20 fps; terminal title updates 4×/s by default; animations skip unchanged frames. All transparent, no config change needed.
4. **Eval tools** now disabled by default (`eval.tools.enabled`); cross-instance messaging enabled by default (`task.crossInstance`) — behavioral, not TUI.
5. **Rewind branches into a new session** instead of moving in-place — UX change visible in TUI.
6. **Model picker** uses full terminal width; clearer live tool-call status.
7. `ctx.ui.setEditorComponent`/`getEditorComponent` removed, `ctx.ui.custom` options changed.

### Explicitly scanned: no changes to these in v19.2.0

Zero changelog lines mention `statusLine` keys, segments, powerline, presets, themes-as-config, `motion`, `maxFps`, or `spinnerInterval`. The statusLine schema appears unchanged; the migration is internal rendering only. Theme *files* are now polled for live reload (affects custom theme authors only; user uses bundled `dark-arctic`/`light`).

## 4. omp vs Claude-Code-Style External Statusline

- omp has **no** `statusLine.command` / external-command contract in its 644-key config schema. Its status line is a native segmented renderer (`statusLine.leftSegments`/`rightSegments`, `omp gallery --segment` previews them).
- Therefore the `agy-ccline` / generic-statusline work in this repo **does not integrate into omp's TUI**. The two worlds meet only inside Claude-Code-compatible harnesses (Claude Code itself, `agy`). No sync of statusline *content* between omp and ccline is possible; only visual-style alignment (powerline-ish separators, nerd glyphs, theme) is meaningful.

## 5. Sync Targets

| Machine | Evidence | Runs omp? |
| --- | --- | --- |
| macOS local (this host) | `/opt/homebrew/bin/omp` v19.1.1 | yes — primary |
| `nanboom-laptop` (Windows, `Nanboom233@10.10.10.142`) | `hc machine ls` — connected, herdr version 0.1.22 | **unknown** — remote probing not performed (guardrail: do not touch remote machines) |
| WSL2 on the Windows host | prior research `11-22-network-metrics-refactor/research/windows-and-wsl-env.md`: no native Rust/agy in WSL; Windows npm ccline shim only | unknown |

Prior sync conventions (from journal + archived research): the user's cross-machine workflow deploys `agy-ccline` binaries to Windows native + WSL and uses ccline under Claude-Code-compatible harnesses. No prior evidence of omp config syncing to remote machines; omp config (`~/.omp/agent/config.yml`) has been treated as macOS-local so far.

## 6. Interpretation of "更新同步omp新版本的tui配置"

Two separable readings, in order of likelihood given `update.auto: false` and same-day v19.2.0 release:

1. **Upgrade omp 19.1.1 → 19.2.0 and adapt config to the new version** — verify nothing in the user's config breaks across the pi-tui migration, then decide on new keys (vim trio irrelevant while vimMode off; otherwise nothing mandatory — the migration preserves appearance by design).
2. **Sync TUI config across machines** — replicate `config.yml` TUI keys to the Windows host / other omp installs (requires confirming omp exists there first).

Most probable combined intent: upgrade locally, then align the (few) TUI keys everywhere omp runs.

## 7. Open Questions for the User

1. **Upgrade scope**: install v19.2.0 now (`brew upgrade omp` or `omp update`)? Or config-only work while staying on 19.1.1?
2. **Extension/hook compatibility check before upgrade**: do the hooks in `~/.omp/agent/hooks/` render any UI (they would break under the pi-tui migration)? — answerable by inspection, but whether breakage is acceptable is a user call on timing.
3. **`statusLine.preset: custom` anomaly**: are the default segments `[vim, model, mode, path, git, pr]` / `[session_name, token_total, cost, context_pct]` actually what you want (then preset should arguably not be `custom`), or do you have a desired segment layout that was never persisted?
4. **Sync targets**: does `nanboom-laptop` (or any other machine) have omp installed, and should its config mirror the macOS TUI keys? Is WSL2 in scope?
5. **New v19.2.0 keys**: enable vim mode + the three new vim keys? (Currently vimMode is off — likely answer: skip.)
6. **Task placement**: should this be a sibling Trellis task (it is orthogonal to the statusline parity task) rather than a scope item of `11-25-generic-statusline-claude-parity`?
7. **canary vs stable**: `omp update` supports channel switching — stay on stable?

---

## 8. Follow-Up Audit: Origin of the 2-Line Pace-Bar Footer (2026-11-25)

### 8.1 What renders the footer — verified

The ccline-style footer (daily/7d pace bars `▀▀▀▀▀▀▀▀▀▀`) is **not** part of stock omp. It is rendered by the user's own npm plugin **`omp-better-tui@0.1.0`**, enabled in `~/.omp/plugins/omp-plugins.lock.json` and symlinked from `~/.omp/plugins/node_modules/omp-better-tui` → `<macos-home>/Code/O/omp-better-tui` (git remote `github.com/Nanboom233/omp-better-tui`, last local commit `6621b5a` dated 2026-11-19 — **before** the v19.2.0 release).

Evidence chain:

- `src/status-line.ts:265-322` — `paceBar()` draws `▀` cells with elapsed/used ratios for window classes `5h`/`daily`/`7d`/`monthly` (`WINDOW_DURATIONS` line 59), plus `⇡/⇣` pace-percentage markers.
- `src/status-line.ts:8-35` — registers composer shape `claude-clean` ("horizontal rules, no native status bars").
- `src/host.ts:229` — at runtime the plugin **overrides settings**: `composer.shape → claude-clean`, `statusLine.showHookStatus → false`, `composer.tokenRate → true`. This explains why `config.yml` still says `composer.shape: claude` (line 9) while the visible UI is the plugin's shape; it also explains the live tok/s readout (`composer.tokenRate` is `false` in the file but forced on at runtime).
- `index.ts:15` — `pi.registerComposerShape(controller.composerShape)`; plus `registerAssistantThinkingRenderer` and `registerLinkScheme` for the smart-fold thinking feature.

Other plugins/hooks inventory (`~/.omp/`):

| Item | State | pi-tui exposure |
| --- | --- | --- |
| `omp-better-tui@0.1.0` (npm plugin, enabled) | active — owns the footer | heavy, see §8.2 |
| `omp-zcode-provider@0.1.0` (npm plugin, enabled) | active — model provider only | none: zero `pi-tui` references in `src/`, empty dependency map |
| `omp-agy-acp-provider@0.1.0` | **disabled** in lock file | n/a |
| `~/.omp/agent/hooks/pre/shell-safety.ts` | active hook | zero `pi-tui` references; imports only `pi-coding-agent/extensibility/hooks` and `pi-natives` (`editInspect`) — **not affected** by the UI migration (unless hook event APIs change, which the changelog does not mention) |
| `~/.omp/agent/extensions/` | empty directory | — |
| `~/.omp/agent/themes` | does not exist; themes are bundled (`dark-arctic`, `light`) | — |

### 8.2 pi-tui breaking-change exposure of omp-better-tui — high risk

The plugin's `package.json` keeps `@oh-my-pi/pi-tui`, `pi-coding-agent`, `pi-ai` (all pinned `18.18.0`) in **devDependencies** — so at runtime it dynamically imports the **host's** pi-tui, i.e. exactly the pattern the v19.2.0 changelog targets: *"Extensions that import bundled or alternate pi-tui packages no longer load"* and *"`registerComposerShape` now accepts a `ComposerShape`"* (changed signature).

Concrete exposure, verified by grep over `src/` (3,939 lines total):

- `src/host.ts` performs **~20 deep runtime imports** of pi-tui internals: `chat/assistant-message`, `native/state`, `chat/thinking-display`, `theme`, `status-line`, `prompt/composer` (×2), `chrome/transcript-container`, `components/scroll-view`, `mouse`, `utils`, `components/image`, `chat/tool-execution`, `chat/read-tool-group`, `tools/hashline-format`, plus type re-exports from `overlays/composer-shape-registry`, `native/node`, `chat/extension-types` (lines 55-58, 136, 145-147, 233, 582-612, 690).
- `registerComposerShape` with a `ComposerShapeDefinition` object (`src/plugin.ts:383`, `index.ts:15`) — the v19.2.0 signature change means the old definition shape may be rejected; the plugin already guards with try/catch (`onComposerShapeError` degrades gracefully), so a **partial failure mode** is likely: thinking-fold/tool features may survive while the composer shape + pace-bar footer silently disappear.
- No usage of the removed `ctx.ui.setEditorComponent`/`getEditorComponent`, `describeCall`/`describeResult`, or `ctx.ui.custom` overlay options — grep confirms zero hits. The exposure is concentrated in deep pi-tui imports + the composer-shape contract.

**Conclusion**: upgrading omp to v19.2.0 without updating `omp-better-tui` will, with high probability, break the plugin's load path entirely (host refuses pi-tui-importing extensions) or degrade it partially. Since the plugin is the user's own repository, the sync task must include a **plugin migration sub-task** (adapt to the new host pi-tui API per `docs/extensions.md#migrating-from-pi-tui`) — this is engineering work, not a user decision, but sequencing/timing is.

### 8.3 Does the agy-ccline repo / ~/.claude/ccline connect to omp's TUI? — no

- Grep for `omp` over `src/`, `tests/`, `Cargo.toml` yields only substring false positives (`Component`, `components`, `Recompute`). The Rust wrapper has zero omp awareness.
- `~/.claude/ccline/config.toml` contains only ccline metrics (`context.breakdown`, `cache`, `timing.*`, `quota.*`); its `omp` hits are the substring `compact` in ccline format strings. No omp linkage.
- `~/.agents/statusline/` hits outside this repo are Trellis scaffolding docs mentioning "omp" as the harness name, not integration points.
- The resemblance between the omp-better-tui footer and the ccline statusline is **deliberate visual convergence by the same user** (both show quota pace bars), not a shared data path. The two systems remain independent: omp-better-tui reads omp's own usage/quota state (`UsageLimit`/`UsageReport` host types), while agy-ccline consumes harness stdin JSON + SQLite. No sync of *content* is possible; only style/preset alignment.

### 8.4 Revisions to earlier sections

- §2's "`statusLine.preset: custom` anomaly" is now explained in part: the plugin overrides several display settings at runtime, so the on-disk config understates the live UI customization. However `preset: custom` specifically is written in `config.yml` and still unexplained by the plugin (the plugin does not touch `statusLine.preset`); the open question stands but is lower priority.
- §7 question 2 (hook compatibility) is now answered for `shell-safety.ts` (safe), but the real upgrade blocker is the **omp-better-tui plugin**, which that question did not name. Open questions 1, 4-7 stand; add: "who migrates omp-better-tui to the v19.2.0 pi-tui API, and is the upgrade blocked until then?" — recommended answer: yes, block the omp upgrade on the plugin migration, since the pace-bar footer is daily-use UI.
