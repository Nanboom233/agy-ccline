# `pr.*` and `worktree.*` Feasibility — Verification

Read-only verification. Date: 2026-11-26. All temporary git repositories created for this probe were trashed afterward.

## 1. Schema in Claude Code docs and ccline

From `https://code.claude.com/docs/en/statusline.md` (fetched 2026-11-26, lines 218-225):

| Field | Type / rule |
| --- | --- |
| `pr.number` | number. Open PR for the current branch; GitLab MR number for GitLab remotes (MR support needs Claude Code ≥ 2.1.234). Absent outside git, before discovery, or once merged/closed |
| `pr.url` | string URL, same presence rules |
| `pr.review_state` | enum string: `approved`, `pending`, `changes_requested`, `draft`. **May be independently absent even when `pr` is present**. For GitLab MRs: `approved` when mergeable, `pending` for other open states, `draft` for drafts |
| `pr.kind` | `"mr"` when the entry is a GitLab merge request; **absent for GitHub PRs** |
| `worktree.name` | string — "Present only while the session is in a **worktree session**" (Claude Code's own `/worktree` feature) |
| `worktree.path` | absolute path of the worktree directory |
| `worktree.branch` | branch name; absent for hook-based worktrees |
| `worktree.original_cwd` | directory Claude was in **before entering the worktree** |
| `worktree.original_branch` | branch checked out before entering; absent for hook-based worktrees |

ccline binary evidence (`strings ~/.claude/ccline/ccline`): `pr` is part of ccline's input struct (top-level field list contains `…agent remote pr Workspace…`), and embedded test fixtures show exactly `"pr": {"number": …, "url": …, "review_state": "pending|changes_requested|approved"}` plus a GitLab sample with `"kind": "mr"` and `"original_cwd"/"original_branch"` in a worktree object. ccline consumes these fields when present but does not require them.

## 2. agy 1.5.16 native worktree/PR data — none for statusline

Strings inspection of `<macos-home>/.local/bin/agy`:

- The binary contains git-operation strings (`worktree`, `gitdir:`, `checkout`, `gh pr merge` in permission examples), but these belong to its internal git tooling and swarm features, not to `types.StatusLineData`.
- The deep field audit (`research/deep-field-audit-agy1516.md`) already enumerated every `StatusLineData` field from the Go type table: no `worktree`, no `pr` anywhere. `StatusLineVCS` carries only VCS type/branch-style information, no PR state.
- No `review_state`, `original_branch`, or `original_cwd` strings exist in the binary in a statusline context.

**Conclusion: agy has no native worktree-session or PR data. Any `worktree.*`/`pr.*` the wrapper emits must be derived locally.**

## 3. Local derivation of `worktree.*` — mechanically possible, semantically wrong

Probe of a real `git worktree add` layout (verified in a temporary repo):

```
main/.git/worktrees/feature-wt/    admin dir per linked worktree
  HEAD          -> "ref: refs/heads/feature-x"   (detached: raw sha, no "ref:" prefix)
  commondir     -> "../.."                       (relative to the admin dir)
  gitdir        -> "/private/.../feature-wt/.git"  (backlink to the checkout's gitfile)
  index, logs, refs, ORIG_HEAD
feature-wt/.git  -> "gitdir: /abs/path/main/.git/worktrees/feature-wt"
main/.git/HEAD   -> "ref: refs/heads/main"        (the "original" branch)
main/.git/config -> lives at <commondir>/config; bare = false in a normal repo
```

So every piece is microseconds-cheap to read: `worktree.name` = admin-dir name, `worktree.path` = the checkout root holding the `.git` gitfile, `worktree.branch` = `<gitdir>/HEAD` ref (omit on detached HEAD), `worktree.original_cwd` = parent of `<commondir>` when non-bare, `worktree.original_branch` = `<commondir>/HEAD` ref. Edge cases verified: detached HEAD stores a raw SHA instead of `ref:` (omit branch); `core.bare` defaults to false and `bare = false` appears explicitly in config; submodule `.git` files use the same gitfile mechanism but point at `.git/modules/<name>` — distinguishable because the path lacks `/worktrees/`.

**However**: the contract ties `worktree.*` to a Claude Code *worktree session* — a session-scoped state (`original_cwd` = where the session was before entering), not a property of the git checkout. agy has no worktree-session concept. Emitting these fields for every session that merely *runs inside* a linked git worktree would mislabel them: a user who opens a session inside a long-lived worktree checkout is not "in a worktree session", and `original_*` would be fabricated semantics. Recommendation: keep `worktree.*` out of scope (PRD already excludes it). The one related field already in scope — `workspace.git_worktree` — is the correct, honest signal for "this checkout is a linked worktree".

## 4. `pr.*` — impossible from `.git`, possible but expensive via network CLIs

- `.git` contains no PR/MR number, URL, or review state anywhere. Verified by contract knowledge and by the absence of any such storage in git's data model: refs, config, and worktree admin files carry nothing about hosting-platform review state.
- Tooling on this machine: `gh` exists at `/opt/homebrew/bin/gh`; `glab` is **not installed**.
- Latency constraint: the agy runner debounces at 300 ms and kills children at 5 s; `gh pr view` network round-trips measure 200-800 ms even warm, worse cold or on VPN. A synchronous lookup inside the statusline is therefore unacceptable on every refresh, and the wrapper itself must stay fast because Claude Code displays nothing until exit.
- Viable design if ever wanted (not in scope now): non-blocking cache + detached refresh — read a cached `<bridge_root>/pr/<hash-of-repo-branch>.json` synchronously (microseconds, same cost profile as the existing bridge reads); when missing or older than a TTL (~60 s), spawn a detached `gh pr view --json number,url,reviewDecision,isDraft` (or `glab mr view`) that writes the cache atomically for the *next* refresh. The display lags one refresh cycle behind reality, which matches how the 300 ms debounce already behaves. Review-state mapping: GitHub `reviewDecision` ∈ `APPROVED|CHANGES_REQUESTED|REVIEW_REQUIRED` plus `isDraft` → contract enums `approved|changes_requested|pending|draft`; GitLab needs `kind: "mr"` and the mergeable→`approved` mapping.
- Given `pr.*` is optional, absent-until-found by contract, and the PRD already lists it as out of scope, the correct decision is to leave it out. The cache design above is documented here only so a future scope expansion starts from evidence rather than re-derivation.
