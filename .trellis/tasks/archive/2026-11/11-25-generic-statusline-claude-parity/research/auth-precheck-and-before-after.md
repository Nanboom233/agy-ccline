# Auth Precheck Rules and Before/After Behavior on the Current Host

Read-only verification. Date: 2026-11-26. No network calls made; no tokens read or recorded. Temporary comparison directory trashed after use.

## 1. `gh` / `glab` precheck and caching

### Verified facts

- `gh auth token --help`: prints the token for the active account; `--no-refresh` disables automatic refresh. Token sources are the local keyring/config or `GH_TOKEN`/`GITHUB_TOKEN` env. Measured on this machine: `gh auth token --hostname github.com` exits **0** in ~2 ms-class time with no network indicator. Caveat: with `--no-refresh` absent, an expired refreshable token could trigger a network refresh — the precheck must pass `--no-refresh` to stay purely local.
- `gh auth status --help`: explicitly *tests* the authentication state of each host — that is a network API call. No offline flag exists. **Never use it in a statusline path.**
- `~/.config/gh/hosts.yml` exists with host key `github.com`, user `Nanboom233`, `git_protocol` key. **No `oauth_token` value is stored in the file** — the token lives in the macOS keychain (typical for `gh` on macOS). Auth-state caching therefore cannot key on `hosts.yml` token content, but the file's mtime plus env-var presence are still valid cheap invalidation signals.
- `glab` is **not installed** on this machine (`command -v glab` exit 1).

### Recommended precheck + cache rules (zero-bloat)

1. Binary presence: `PATH` lookup for `gh`/`glab` is a microseconds-class `stat` scan; cache the negative result in memory for the process lifetime (the wrapper is a one-shot process, so "cache" simply means: check once, and store a negative marker file only across runs).
2. Cross-run negative caching: write `<bridge_root>/pr/<host>.auth-fail.json` (content: timestamp + failure class) when `gh auth token --no-refresh --hostname <host>` exits non-zero or `gh pr view` exits 4. TTL ~3600 s. Invalidate early when `~/.config/gh/hosts.yml` mtime changes or `GH_TOKEN`/`GITHUB_TOKEN` appears/disappears in the environment. This prevents spawning `gh` on every 300 ms-debounced refresh in repos/hosts that can never authenticate.
3. Positive path (documented in `pr-and-worktree-feasibility.md`): detached background refresh writing `<bridge_root>/pr/<hash>.json`; the synchronous statusline path only ever reads cache files, never spawns `gh` inline.
4. GitLab hosts: detect `glab` the same way; on this machine every GitLab lookup would negative-cache immediately (binary absent), which is the correct outcome.

## 2. Before vs After on the user's current setup

### Current host configuration

- `~/.gemini/antigravity-cli/settings.json` → `statusLine`: `{"type": "command", "command": "<macos-home>/.agents/statusline/agy-ccline"}` — **no `-- <target` suffix**.
- `~/.claude/ccline/config.toml`: preset `cometix`, separator ` | `; line 1 left: `model`, `dir`, `context.breakdown` (format `{messages}/{system}[ · {tools} used]`), `cache` (format `[{left} · ]{hit}% hit[ · {cause}]`); line 1 right: `update`; line 2 left: `timing.ttft`, `timing.tps`, `quota.5h`, `quota.7d`.

### Measured render comparison (real `ccline` binary, user's real `config.toml`, isolated `CCLINE_HOME`, `NO_COLOR=1`)

Input model: `display_name = "Gemini 4 Neon (XHigh)"`, `model.effort = "xhigh"`.

| Scenario | Line 1 | Line 2 |
| --- | --- | --- |
| **before** (today's wrapper output) | ` Gemini 4 Neon (XHigh) \| 󰉋 proj` | `󰔠 ▀▀▀▀▀▀▀▀▀▀▀ 25% · … ⇡25% \| 󰔠 ▀▀▀▀▀▀▀▀▀▀▀ 50% · … ⇡50%` |
| **after** (planned, dedup retained) | same + ` \|  90% hit · 5m ago missed 420k` | same |
| **after_effort** (hypothetical: effort.level populated despite suffix) | ` Gemini 4 Neon (XHigh) **· xHigh** \| …` — **duplicated effort labels** | same |

### Concrete user-visible differences after the change

1. **`settings.json` command must change** — the most important operational fact. Today's command `<macos-home>/.agents/statusline/agy-ccline` has no `-- <target>`; under the new CLI contract this invocation exits silently with empty stdout and the user's statusline **goes blank**. Required migration: `"command": "<macos-home>/.agents/statusline/agy-ccline -- ~/.claude/ccline/ccline"` (the `~/` expansion exists precisely so this string survives quoting). Until the user edits settings, nothing renders at all.
2. **No visual regression from the effort field** — with the design's retained `({effort})` dedup, ccline output is identical for models whose display name already embeds the effort. The `after_effort` row above proves why the dedup must stay: without it the model item shows `(XHigh) · xHigh` twice. Note the brief's premise "effort.level always populated even when display_name has (High)" contradicts the approved design decision (keep dedup uniformly); the measured evidence supports the design, not the brief.
3. **Cache line gains content**: ` 90% hit · 5m ago missed 420k` appears in the `cache` metric whenever the wrapper synthesizes `prompt_cache` — this already happens today; `last_miss_at`/`expected_rebuilds` are additive and change nothing visible in the user's current `config.toml` (their `cache` format string only consumes `{hit}`/`{cause}`/`{left}`).
4. **`workspace.repo` / `git_worktree` / `cost.total_api_duration_ms`**: invisible with the current `config.toml` — none of the user's widgets (`model`, `dir`, `context.breakdown`, `cache`, `update`, `timing.ttft/tps`, `quota.5h/7d`) consume them. They benefit other consumers and future config edits only. No user action needed.
5. **`version: "2.1.295"` spoof vs strip**: invisible in rendering either way (ccline gates pass identically); the difference only matters for non-ccline consumers that display or gate on `version`.
6. **`update` widget**: absent in both test renders because the isolated `CCLINE_HOME` has no `state/update.json` — identical before/after; not a regression.
7. **Line-2 quota rows unchanged**: the `quota` pass-through decision (keep rather than strip) does not affect ccline — it reads only `rate_limits`, which the mapping still produces. Rows render identically.
8. **Bridge-dependent widgets** (`context.breakdown`, `timing.ttft`, `timing.tps`): these render only when the wrapper's bridge sideband exists — they are absent in this isolated comparison because no agy SQLite fixture was present, but their behavior is unchanged by the refactor (bridge writes are uniform across targets). In production they continue to work as today.

### Migration risk summary

The single breaking change for this user is the CLI contract: **the statusline dies silently until `settings.json` gains `-- ~/.claude/ccline/ccline`**. Everything else is either invisible with the current `config.toml` or additive.
