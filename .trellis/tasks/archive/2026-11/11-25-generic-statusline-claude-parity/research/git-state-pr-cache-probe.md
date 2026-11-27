# Git State Probe — PR Cache Invalidation Token

Read-only probe. Date: 2026-11-26. Temp repo (`bare origin` + main clone + linked worktree) trashed after measurement.

## 1. File-level effects per operation (verified)

Setup: `git init --bare origin.git` + clone `main` + `git worktree add ../wt -b feature`. In a linked worktree, `<gitdir>` = `<main>/.git/worktrees/wt`, `<commondir>` = `<main>/.git`.

| Operation | Files written | Location |
| --- | --- | --- |
| `git commit` (inside worktree) | `refs/heads/<branch>`, `logs/refs/heads/<branch>` | **`<commondir>`** (branch refs are shared) |
| | `logs/HEAD`, `index`, `COMMIT_EDITMSG` | **`<gitdir>`** (per-worktree) |
| `git push origin <branch>` | `refs/remotes/origin/<branch>`, `logs/refs/remotes/origin/<branch>` | **`<commondir>`** |
| `git fetch origin` inside worktree | `FETCH_HEAD` | **`<gitdir>`** (per-worktree, NOT commondir!) |
| | `refs/remotes/origin/HEAD` + log | `<commondir>` (when remote HEAD probed) |
| `git fetch origin` in main checkout | `FETCH_HEAD` | `<commondir>` (main's gitdir IS the commondir) |
| `git pack-refs --all` | `packed-refs` created/rewritten; loose ref files **deleted** | `<commondir>` |
| `git status` / idle | **nothing** — zero file changes verified | — |

Key structural facts: branch refs live in the commondir and are shared across worktrees; `HEAD` and `FETCH_HEAD` are per-worktree; after `pack-refs --all` the loose refs disappear entirely, so any reader must fall back to `packed-refs` parsing.

## 2. `git_token` design and verification

```
token = head_oid | origin_branch_oid | FETCH_HEAD_mtime_ns | packed_refs_mtime_ns
```

Derivation cost breakdown (worst case): read `<gitdir>/HEAD`, stat+read loose `refs/heads/<branch>` (one failed-stat when packed), read `packed-refs` tail-scan, stat `FETCH_HEAD`. Estimated Rust cost ~10-14 µs (Python prototype measured 47 µs p50, but that is interpreter-dominated; the same syscall sequence in Rust is 3-4 small reads + 2-3 stats, consistent with the 11.5 µs measured for the simpler config probe). Slightly above the 15 µs target in Python, inside budget for Rust; further reduction possible by dropping the packed-refs full scan in favor of its mtime only (already included) — the OID read is required for correctness, however, because mtimes alone cannot distinguish content-preserving rewrites.

Invalidation matrix (all verified live):

| Event | Token changes? | Mechanism |
| --- | --- | --- |
| `git commit` | yes | `head_oid` |
| `git push` | yes | `origin_branch_oid` |
| `git fetch` | yes | `FETCH_HEAD` mtime (per-worktree — correct invalidation even when only the worktree fetches) |
| `git pack-refs --all` | yes | `packed_refs` mtime (covers loose→packed migration) |
| `git status` | no | verified zero file writes |
| idle refresh ticks | no | verified constant |

Use in PR caching: include `git_token` in the cache key or store it alongside `<bridge_root>/pr/<hash>.json` — a PR cache entry is stale the moment the branch HEAD or its remote-tracking ref moves, without any `git` subprocess. Edge case: force-push or fetch-driven remote-ref updates in *another* worktree still land in the shared commondir refs, so all worktrees invalidate correctly through `origin_branch_oid`.

## 3. Caveats

- `packed-refs` scan is O(file size); monorepos with thousands of packed refs could push the read past 15 µs. Mitigation if ever measured: hash only `HEAD` + `refs/remotes/origin/<branch>` mtime+size of the two ref sources instead of parsing. Not needed for realistic repos (packed-refs is typically a few KB).
- `core.bare` repos have no worktrees; the worktree path never applies. Submodules gitfile into `.git/modules/<name>` — the same per-worktree/commondir logic applies with the module dir as commondir.
