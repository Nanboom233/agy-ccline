# Dual-Version Compatibility: Workload Cross-Check

Date: 2026-11-25

## Decision

Keep one Rust binary with a generic path and a ccline compatibility path. The shared JSON and database code prevents a second implementation. Preserve the zero-argument ccline entry point, its bridge, and its existing child environment.

Treat omp 19.1.x and 19.2.0 as two TUI host adapters in one plugin. The data and layout logic can stay shared. Full parity requires separate host integration and tests. The rewrite does not require a second copy of the whole plugin.

For the current config.yml, no required 19.2.0 edit was found. The plugin migration is the main cost. The two projects are independent.

## omp 19.2.0: verified changes

The [19.2.0 coding-agent changelog](https://github.com/can1357/oh-my-pi/blob/v19.2.0/packages/coding-agent/CHANGELOG.md) and [migration guide](https://github.com/can1357/oh-my-pi/blob/v19.2.0/docs/extensions.md#migrating-from-pi-tui) describe these changes:

- The host TUI was rebuilt around reactive nodes and row renderers. The package root no longer re-exports the old components and helpers.
- A row renderer can still return an object with render(width). The new UI host supplies requestRender(), size(), and suspend().
- registerComposerShape takes a flat ComposerShape. It no longer takes the old { label, style } definition.
- ctx.ui.setEditorComponent and getEditorComponent were removed. ctx.ui.composer provides the replacement hooks.
- ctx.ui.custom changed its overlay options and handle. Tool renderers use renderCall and renderResult.
- Width helpers moved to pi-tui/text/width. The theme comes from the renderer context or the current theme service.

### Correction: the package name remains

The migration guide contains a contradictory sentence that says @oh-my-pi/pi-tui replaced itself. Do not treat that sentence as evidence that the canonical package was removed. The [19.2.0 package manifest](https://github.com/can1357/oh-my-pi/blob/v19.2.0/packages/tui/package.json) still names @oh-my-pi/pi-tui.

The [19.2.0 loader shim](https://github.com/can1357/oh-my-pi/blob/v19.2.0/packages/coding-agent/src/extensibility/plugins/legacy-pi-compat.ts#L809-L867) explicitly excludes the canonical oh-my-pi scope from its rejection regex. It rejects the old mariozechner and earendil-works pi-tui scopes. Thus, the local plugin's canonical scope alone does not prove a load rejection.

The 19.2.0 source tree no longer contains the old pi-tui deep paths used by the plugin. The tree contains new coding-agent paths for assistant messages, thinking display, tool execution, composer, and status line. Path moves do not prove equivalent exported APIs. A runtime check on both versions remains necessary.

### Local plugin impact

| Surface | Current local evidence | 19.2.0 effect |
| --- | --- | --- |
| Composer | <macos-home>/Code/O/omp-better-tui/src/status-line.ts:8-30 defines {label, style}. index.ts:15 registers it. | [Loader validation](https://github.com/can1357/oh-my-pi/blob/v19.2.0/packages/coding-agent/src/extensibility/extensions/loader.ts#L358-L375) requires top-level id, row(), and sideWidth(). The old object fails validation. |
| Status line | src/host.ts:143-158 imports pi-tui/status-line, theme, and root helpers. src/status-line.ts:516-520 returns a row renderer. | The row-renderer concept survives. The imported billing, theme, and width helpers need a new host adapter. |
| Thinking | src/host.ts:53-80 loads chat/assistant-message, native/state, and chat/thinking-display. src/thinking.ts:282-335 patches AssistantMessageComponent.prototype.updateContent. | The old class and module paths cannot be assumed. A new renderer and state adapter need parity checks. |
| Input and transcript | src/host.ts:595-621 loads prompt/composer, chrome/transcript-container, mouse, image, and chat/tool-execution. src/thinking.ts:900-983 patches Composer.prototype.renderFrame. | The old prototype hooks are structural dependencies. They need new integration, not only import aliases. |
| Failure handling | src/plugin.ts:44-49 and 66-71 catch host-load errors. index.ts:14-18 catches composer registration errors. | Some features can degrade independently. This is not proof that the whole plugin loads or that its footer survives. |

The plugin has 3,939 lines across src/*.ts, plus 43 lines in index.ts. Its five test files total 2,948 lines. These are physical line counts, including blank lines and comments.

A practical design uses separate 19.1 and 19.2 host adapters. Select the adapter before loading version-specific modules. Keep pace-bar math, quota logic, and other host-independent code shared. Avoid unconditional old deep imports in the common entry path.

Full-feature planning estimate, not a measured patch:

| Scope | Added or changed production lines | Added or changed test lines | Engineering time |
| --- | ---: | ---: | ---: |
| 19.2 only | 300–900 | 300–800 | 2–5 working days |
| 19.1.x and 19.2 | 500–1,200 | 400–1,000 | 3–7 working days |

The dual-version increment is about 1–2 days in this estimate. It does not double all 3,982 production lines. It does require a two-version test matrix for the version-specific composer, status line, input, thinking, and transcript paths. The upper end depends on whether supported 19.2 hooks can replace the old prototype patches without feature loss.

The current <macos-home>/.omp/agent/config.yml sets composer.shape=claude and statusLine.preset=custom. The [19.2.0 status-line schema](https://github.com/can1357/oh-my-pi/blob/v19.2.0/packages/coding-agent/src/config/status-line-schema.ts) still accepts custom and defines the same default segment lists. The changelog adds three opt-in Vim settings. No required edit to the inspected TUI keys was found. Budget 0–10 changed config lines. A full 19.2 runtime config validation was not run.

## agy-ccline: measured baseline

Measured with wc -l in <macos-home>/.agents/statusline/agy-ccline-src:

| File | Physical lines |
| --- | ---: |
| src/main.rs | 343 |
| src/db.rs | 226 |
| src/metrics.rs | 138 |
| tests/statusline.rs | 1,105 |
| Total | 1,812 |

There are 19 integration tests. Fixture::new requires CCLINE_TEST_BIN at tests/statusline.rs:74-76. The current process target is hardcoded at src/main.rs:291-297. The bridge is built and written at src/main.rs:130-195. The current code strips version and subagents at lines 121-124. It adds prose last_miss_cause at lines 264-287. It already forwards terminal_width as COLUMNS at lines 303-305.

## agy-ccline: estimated line changes

These are planning point estimates, not exact future diffs. A reasonable uncertainty is at least ±40%. “Added” and “deleted” are gross physical lines. “Net” is added minus deleted. The estimates assume no new dependency, one shared normalization pipeline, direct argv forwarding, and omission of fields with no truthful source.

| Component | Dual mode: added / deleted | Generic only: added / deleted | Main files |
| --- | ---: | ---: | --- |
| CLI parser, help, --json, and zero-argument choice | 90 / 10 | 75 / 10 | src/main.rs |
| Child target and argv forwarding | 70 / 20 | 70 / 20 | src/main.rs |
| Select ccline compatibility path | 55 / 8 | 0 / 0 | src/main.rs |
| Current-output and context normalization | 30 / 8 | 30 / 8 | src/main.rs |
| Read .git origin and linked-worktree metadata | 160 / 0 | 160 / 0 | new src/git.rs, src/main.rs |
| Read API timing and aggregate eligible rows | 140 / 0 | 140 / 0 | src/db.rs, src/metrics.rs |
| Standard cache fields with supported semantics | 45 / 15 | 35 / 15 | src/main.rs, src/metrics.rs |
| COLUMNS forwarding | 0 / 0 | 0 / 0 | src/main.rs |
| Keep or remove ccline bridge and prose path | 35 / 10 | 0 / 120 | src/main.rs |
| Refactor tests and add child stubs | 290 / 25 | 225 / 350 | tests/statusline.rs, optional test helper |
| Total | 915 / 96 | 735 / 523 | — |
| Estimated net change | +819 | +212 | — |

The generic-only deletion estimate removes ccline bridge code and ccline-specific test assertions. Retain tests for SQLite, token logic, and process behavior that still apply. The dual-mode estimate retains those ccline checks and adds target-isolation checks. The exact split depends on how existing tests are extracted.

Indicative effort is 2–4 working days for dual mode and 1.5–3.5 days for generic only. This includes focused implementation and checks. Cross-platform execution, packaging changes, or changes to the desired field contract can increase the estimate. Net LOC is not a measure of effort.

### Scope and contract assumptions

- Generic invocation accepts an executable and its argv. It forwards arguments without constructing a second shell command.
- Zero arguments preserve the existing ccline executable path and behavior. Preserve the installed binary name and HOME/USERPROFILE conditions unless migration is explicitly authorized.
- A deterministic ccline selection gates bridge writes, version stripping, subagent removal, effort display deduplication, and prose miss causes. A dedicated compatibility switch can cover renamed wrappers.
- --json emits the generic normalized object without starting a child or writing a ccline bridge.
- Generic child tests use a controlled stub. Keep a small real-ccline integration set behind CCLINE_TEST_BIN.
- Test both paths for argv boundaries, JSON stdin, COLUMNS, exit behavior, inherited-stdout handling, and ccline bridge isolation.

The Git estimate covers normal .git directories, linked-worktree gitdir and commondir files, and common origin URL forms. Missing or malformed metadata must remain absent. This repository has no origin.

The API-duration estimate requires a defined policy for failed, in-flight, duplicate, and subagent calls. Existing src/db.rs decodes step metadata but not gen_metadata timing. The recorded timestamps can estimate completed response duration. They do not establish exact Claude total API wait time. Omit the field if the required semantics cannot be established.

The existing miss rule in src/metrics.rs:111-135 uses a 64,000-token threshold and other conditions. It differs from the Claude contract's 5% and 2,000-token shortfall rule. Do not label this heuristic as Claude misses without a validated conversion. Cache TTL and expiry have no verified source.

The earlier research/agy-payload-and-sources.md treated ccline state last_input as raw agy input. It is the payload after the current adapter. In particular, the adapter can synthesize prompt_cache and rate_limits at src/main.rs:213-237 and 252-289. Do not classify those captured fields as direct agy emissions without a raw capture.

The archived macOS benchmark reports a 5.10 ms median for the complete wrapper on a 636-request session. A prior cold scan of a larger database took 86.58 ms. These results do not establish a universal under-5-ms database guarantee. See .trellis/tasks/archive/2026-11/11-22-network-metrics-refactor/verification.md and research/performance-profile.md.

