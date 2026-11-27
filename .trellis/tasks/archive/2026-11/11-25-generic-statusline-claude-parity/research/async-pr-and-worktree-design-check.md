# Async PR and worktree design check

## Decision

The requested design is feasible. Use a local Git metadata read for `worktree.*`. Use a detached self-reexecuted worker, a disk cache, and a nonblocking cross-process lock for `pr.*`.

The current `prd.md` still excludes `pr.*`, `worktree.*`, resident daemons, and Git subprocesses. The coordinator must update the task documents to reflect the user's new decision. The worker is not a resident daemon. The adapter can avoid foreground Git subprocesses, but `gh` may invoke Git inside the background worker.

## Process lifetime

The installed `agy` is now 1.5.17. The preserved `<macos-home>/.local/bin/agy.1795643604229474000.old` contains `1.5.16` and matches the requested function addresses. Its `(*StatusLineRunner).run` calls `exec.CommandContext(ctx, "sh", "-c", command)` at `0x103176b18`. It sets stdin, stdout, stderr, and environment, then calls `(*Cmd).Run` at `0x103176c34`. This path does not assign `SysProcAttr` or a process-group kill.

The default `CommandContext` cancel function calls `os.(*Process).signal` on its own child. It does not signal the child's process group. A new run cancels the previous run. The 300 ms value is the refresh debounce interval. The individual run has a 5-second timeout.

If the adapter has already spawned its worker, the worker can continue after the shell or adapter exits or is canceled. Give the worker null stdin, stdout, and stderr. This keeps it from holding agy's status-line pipes open. agy's wait can then finish when its direct child exits and its pipe copies finish. Spawn and normal process scheduling still take time.

This is evidence for the macOS 1.5.16 binary. It does not prove survival after an operating-system shutdown, a terminal hangup, an external process-group kill, or a Windows job-object kill. A parent canceled before the worker starts cannot start it. On Unix, the safe `CommandExt::process_group(0)` can give the worker its own process group. On Windows, use the safe `CommandExt::creation_flags` API and test the actual host and job behavior. The proposed `DETACHED_PROCESS | CREATE_NO_WINDOW` flags do not establish job breakaway.

## GitHub and GitLab lookup

Installed `gh` is 2.105.0. Its offline help confirms the current-branch form and these JSON fields:

```text
gh pr view --json number,url,state,isDraft,reviewDecision
```

Run it in the checkout directory. Bind the selected repository to the same host, owner, and repository identity used in the cache key. The `-R [HOST/]OWNER/REPO` flag can select a repository, but fork and upstream selection must match the intended PR.

Accept a result only when `state == "OPEN"`. Map draft first to `draft`. Otherwise map `APPROVED` to `approved`, `CHANGES_REQUESTED` to `changes_requested`, and `REVIEW_REQUIRED` to `pending`. Omit `review_state` for an empty or null decision when the PR is not draft. Omit `kind` for GitHub.

Cache a successful no-PR result for a negative TTL. Cache authentication, network, missing-executable, and malformed-output failures with a shorter retry backoff. In the no-match path, `gh`'s `findForRefs` constructs `no pull requests found for branch %q` at `0x1007fc72c..0x1007fc744`. The view command returns that error. The no-PR exit code was not observed offline. `gh help exit-codes` documents generic failure `1`, cancellation `2`, and authentication `4`. An isolated, network-denied no-auth run returned `4` and the `gh auth login` guidance on stderr. A network-denied run with a dummy token returned `1` and a proxy connection error. Do not classify every exit `1` as no PR.

For a machine-readable negative result, consider `gh pr list --state open --head <branch> --json ...`. Its offline help confirms the flags and an open-state filter. Verify empty-result behavior before adopting it. The help says `--head` does not accept `owner:branch`. Include head-repository identity and handle fork ambiguity and result limits before treating an empty filtered set as authoritative.

`glab` is not installed here. Its `mr view -F json` flags, output fields, errors, and state values remain unverified. A local third-party source uses `glab mr list -F json` and reads `iid`, `web_url`, and `draft`. That is not evidence for `mr view`. For a verified open GitLab MR, the requested output uses `kind: "mr"`. Treat a mergeability-derived `approved` value as the specified parity proxy, not proof of an actual approval. Verify `detailed_merge_status` and `merge_status` separately against the installed `glab` and GitLab version.

Known public hosts can select `gh` or `glab`. Host-name substrings do not identify all self-hosted forges. Use an explicit host-to-provider mapping for those hosts. If the provider is unknown, omit the lookup rather than guess.

A TTL cannot identify a merge or closure at the instant it happens. A cached open result can remain visible until expiry and the next status-line refresh. Do not extend a positive result's expiry on lookup failure if bounded staleness is required.

## Worker and cache

Re-execute `std::env::current_exe()` with a private worker marker. Check that marker before normal user CLI validation. Pass the checkout and cache identity as separate arguments, not through a shell. Remove the marker from the environment passed to the target and to `gh` or `glab`.

Use a separate, stable lock file per cache key. Each worker must acquire its lock with a nonblocking exclusive `File::try_lock()`, then reread the cache and retry deadline. Hold the lock until the CLI result and cache update finish. A process exit releases the lock. Keep the lock file separate from the atomically replaced cache file.

An atomic cache rename or an `in_flight_until` timestamp alone is not a claim operation. Two foreground runs can both observe an expired timestamp and spawn workers. The worker lock prevents those workers from starting duplicate CLI lookups. A foreground lock check can reduce extra worker starts, but it cannot transfer the lock to the child without a race. Handle worker-spawn failure with a retry deadline too.

Key the cache by provider, host, target repository, head repository, and full branch name. The repository identities can be the same. Store that identity in the record and check it on read. A worker must use the captured branch and repository, or check that they still match before it publishes. This prevents a branch switch from publishing a result under the wrong key. Replace the result file from a temporary file in the same directory. Set a worker-side CLI timeout and reap a timed-out child. Keep stderr bounded and do not expose credentials.

The installed Rust 1.99 toolchain accepted `File::try_lock`, Unix `process_group`, and Windows `creation_flags` in metadata-only builds for macOS, Linux musl, and Windows GNU. These are compile checks, not cross-platform runtime checks. The project has no declared Rust minimum version in `Cargo.toml`.

## Worktree fields

For a verified linked worktree, read its `<gitdir>/HEAD`. For `ref: refs/heads/feature/sub`, retain the complete `feature/sub` name. Remove the line ending and the `refs/heads/` prefix. A detached object ID, an empty name, or another ref namespace gives no branch from this parser. Use the same branch for the PR cache identity.

An unborn branch can still have `HEAD` equal to `ref: refs/heads/main`. HEAD text alone cannot distinguish it from a born branch. If the policy omits unborn branches, resolve ref existence, including packed refs and supported ref backends. A simple loose-file check is insufficient. Git symbolic refs can also form chains.

For an ordinary non-bare main checkout, `<commondir>/HEAD` gives the main checkout's current branch, and the parent of a `.git` common directory gives its root. These are approximations for the requested `original_*` fields. They do not recover the session's actual prior directory or branch. A separate Git directory or `core.worktree` can make the common directory's parent an unrelated path. Omit `original_cwd` when its value cannot be established. Omit both `original_*` fields for a bare main repository.

Read Git's effective bare setting rather than assuming a missing common-config value means false. Git also supports `extensions.worktreeConfig` and a main-worktree `config.worktree`. Its default bare inference depends on the Git-directory path. Local `git config --type=bool` checks accepted case-insensitive `true`, `yes`, `on`, `1`, and other nonzero integers. A bare key without `=` means true. An explicit empty value means false.

An isolated, network-denied and write-denied test of ccline 2.0.1 used a `worktree` display metric. It rendered a worktree with only `name` and `path`, and also with null branch and `original_*` values. Thus those three values are optional for this ccline version. An integer `branch` suppressed the worktree segment. This test did not establish requirements for other consumers.
