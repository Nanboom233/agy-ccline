# Design review and agy exit handling

Date: 2026-11-25

## Decisions for the plan

1. For invalid or missing `-- <target>`, print one usage error to stdout and exit `0`. Return before stdin, SQLite, bridge, or child access.
2. Remove display-name-based effort deduplication. A model label that contains `(XHigh)` must not suppress `effort.level`.
3. Do not assume `cargo test --test statusline` builds an example stub. Choose a test helper that the selected test target can actually execute.
4. Treat checkpoint counts, miss times, API duration, and synthetic version as compatibility approximations. Do not call them exact Claude measurements.
5. Define the supported Git config and worktree cases before implementation. Preserve an unsupported or malformed value instead of reporting a false repository identity.

## agy 1.5.16 exit behavior

The inspected executable is `<macos-home>/.local/bin/agy`, macOS arm64, version `1.5.16`. The Go function table identifies `(*StatusLineRunner).Run` at `0x1031761e0`, `run` at `0x103176880`, and `recordFailure` at `0x103176fd0`. The addresses are unslid virtual addresses. No host setting or live session was changed for this check.

`run` captures stdout and stderr in separate buffers and calls `os/exec.(*Cmd).Run` at `0x103176c34`.

| Result | Observed path |
| --- | --- |
| Exit `0` | `0x103176c98..0x103176cb8` resets the consecutive failure count and error hint. `0x103176cfc..0x103176e68` trims trailing newlines, splits stdout into lines, stores the lines, and calls `onChange`. A single error line printed to stdout takes this success path. |
| Nonzero exit | The error branch at `0x103176e88..0x103176f5c` formats `command failed: %v (stderr: %s)` and calls `recordFailure`. Child stdout does not become the new output. |
| Superseded run | When the context is canceled, the branch at `0x103176e90..0x103176ebc` returns without recording a failure. |

`recordFailure` increments the counter at `0x103177054..0x103177064`. It clears the old successful output at `0x103177078..0x103177098`. It creates a separate error hint, stores it at `0x1031773c8..0x1031773f4`, and calls `onChange` at `0x10317761c..0x103177624`. `cleanAndTruncateError` trims and keeps at most five nonempty error lines. The hint starts with `⚠ Statusline error:`. A log path is included when one is configured. The normal failure log runs on the first and every tenth failure before disablement.

At `0x10317709c..0x1031770ac`, the 30th consecutive failure sets the disabled flag. The hint says that the status line is disabled and names `/statusline delete` and `/statusline enable` as reset or retry actions. Both `Run` and `run` check the flag before starting work. The inspected scheduling path uses the regular 300 ms update timing. It does not show an increasing failure backoff before the 30-failure cutoff.

A successful run resets the counter only while the runner can still run. Once the disabled flag is set, a later successful command cannot execute until the runner is re-enabled or reset. The stdout error policy prevents an invalid wrapper invocation from adding failures while still making the error visible through normal status-line output.

Recommended message:

```text
agy-ccline: missing target command; use agy-ccline -- <target> [args...]
```

Use the same early behavior for a missing separator or empty target. If a target is present without `--`, report the missing separator rather than a missing target. Update `prd.md` requirement 1 and its acceptance criterion. Update the silent-exit instructions and tests in `design.md:15-16,82` and `implement.md:19,37`. The current PRD says stderr and exit `2`. The design says silent stdout and exit `0`. Neither matches the user's request to print the error directly.

The user also needs an observable failure for a target that cannot start. The plan currently discards child stderr and forwards output only on success. Specify a concise stdout diagnostic for that path if the same host policy is intended. Do not copy command arguments or arbitrary child stderr into the status line because they can contain secrets.

## Test helper and Cargo

The installed Cargo is `1.99.0`. Its local `cargo-test(1)` manual says that plain `cargo test` builds examples when no target selection is given. It also says that target-selection flags test only the selected targets. An integration test causes Cargo to build package binaries and sets `CARGO_BIN_EXE_<name>` for them. It does not say that `--test statusline` builds examples.

Therefore, on a clean target directory, `cargo test --test statusline` cannot rely on `target/<profile>/examples/stub` existing. A previous plain `cargo test` can leave a stale stub and hide the defect. The existing scratch probe in `design.md:76` only proves the plain `cargo test` case.

Two workable choices are:

- Keep the example and explicitly build it before every targeted test invocation, for example `cargo build --example stub` followed by `cargo test --test statusline`. Document this as a prerequisite and use the same target directory and profile.
- Prefer a Cargo binary target for the stub when one-command targeted tests are required. Cargo then provides `CARGO_BIN_EXE_<stub-name>`. A normal binary target is also a package/install target, so explicitly control installation or accept that trade-off.

Do not claim that a second `[[test]]` automatically runs or builds with `--test statusline`. It is another selected target. A `current_exe()` helper test can work, but the libtest harness writes its own output. It needs a defined protocol if assertions depend on exact child stdout. Avoid production-only test hooks. Validate both plain and targeted test commands from a clean target directory after a helper is selected.

## Git metadata review

`design.md:44-53` needs these cases in its contract and fixtures:

| Case | Finding and action |
| --- | --- |
| Windows paths | Strip the line terminator from `gitdir:` and `commondir`, including CRLF. Resolve relative paths using the host platform's path rules. Handle Windows drive, UNC, and backslash separators on Windows. Do not treat Unix backslashes as separators unconditionally. |
| Linked worktree identity | Git stores each linked worktree under `<common-dir>/worktrees/<id>`. Its `<id>` is one administrative directory component. The checkout path or branch can contain additional `/` components. The ID can differ from the checkout basename when Git adds a collision suffix. |
| Bare and submodule gitfiles | A `.git` file is not by itself proof of a linked worktree. A submodule can point to `<common>/modules/<name>`. Verify the `commondir` and administrative `worktrees/<id>` relationship before emitting `workspace.git_worktree`. Resolve config for ordinary gitfiles independently. |
| Config sections | Git section and key names are case-insensitive. The quoted subsection `origin` is case-sensitive. A local `git config --file /dev/stdin` check accepted `[REMOTE "origin"]` and `URL`, but did not treat `[remote "Origin"]` as `origin`. |
| Comments and quoting | A local Git check removed unquoted `#` and `;` comments after a URL. It preserved `#` inside a quoted URL. The design's claim that comment handling is unnecessary can corrupt `repo.name` or `owner`. Handle Git config quoting and escapes for supported inputs. |
| URL authority | Parse user information separately from the host for `ssh://user@host:port/owner/repo.git` and `https://user@host/owner/subgroup/repo.git`. Preserve subgroup paths. Parse SCP `git@host:owner/repo.git` separately. Reject Windows drive paths as local paths. Handle bracketed IPv6 or explicitly omit unsupported forms. |
| Config scope | A single `<common-dir>/config` read is not necessarily Git's effective config. Includes, `includeIf`, per-worktree config, environment, and URL rewrite rules can change the effective remote. Either support the chosen subset or call it a direct local-config result and omit cases that cannot be interpreted safely. |
| Missing workspace | When `workspace` is absent or null and `cwd` is usable, create an object only when metadata is available. Use `cwd` as `current_dir` if that field is needed. Do not invent `project_dir`. Preserve an existing non-object `workspace` as invalid input rather than silently replacing it. |

Use the existing local Git manuals `git-worktree(1):DETAILS` and `gitrepository-layout(5):worktrees/<id>/gitdir` for the administrative layout. Include a fixture where the parent directory of the checkout is named `worktrees`. That name alone must not establish a linked worktree. Include a submodule-style gitfile and a normal repository with no origin.

## Effort and version

`src/main.rs:201-211` skips `effort.level` when the display name already contains the effort suffix. For `model.display_name = "Gemini 4 Neon (XHigh)"` and `model.effort = "xhigh"`, a generic consumer that reads only `effort.level` loses the value. This is display deduplication for a particular rendering pattern. Remove the check and populate the semantic field uniformly when it is absent. A renderer can decide how to avoid repeated text.

The [ccline v2.0.1 version source](https://github.com/Haleclipse/CCometixLine/blob/v2.0.1/src/version.rs) sets `MIN_SUPPORTED` to `2.1.153`. Its highest listed feature gate is `2.1.293`. The [render path](https://github.com/Haleclipse/CCometixLine/blob/v2.0.1/src/statusline.rs) rejects a parsed version below the minimum. Thus `2.1.295` passes these gates in this release. It has the expected version-string shape, but it is not the running agy version and does not prove that all Claude features exist.

The claim at `design.md:26` is too broad. A generic consumer can require `>= 2.1.300`, or display the actual version. Replacing a real `2.1.310` with `2.1.295` changes its result. If trusted input provenance identifies a real Claude Code payload, preserve its version. For agy input, the PRD explicitly selects a synthetic version. Document it as synthetic and do not infer capabilities from it. A semver comparison alone does not establish which product produced the value.

## Cache and duration

The [Claude prompt-cache contract](https://code.claude.com/docs/en/statusline#prompt-cache-fields) defines `expected_rebuilds` as rebuilds after compaction or tool-result clearing. A `step_type = 23` checkpoint followed by a completed planner is only a proxy. Consecutive checkpoints collapse into one pending flag in the proposal. A later completed planner can also be absent or unrelated. This can both undercount and misclassify rebuilds. Do not present this proxy as an exact Claude counter.

For a known observed count of zero, emit integer `0` when the object contract requires a count. Omission means unavailable to a consumer. Do not emit `0` as a factual count when event coverage is unknown. If the team retains the checkpoint proxy under the explicit PRD, label its semantics as an approximation in user-facing documentation and tests.

Claude defines `last_miss_at` as epoch seconds, with `null` when there is no miss. The current `last_miss` is based on the adapter's `64000`-token heuristic. Its time is `finished.or(created)` at `src/metrics.rs:125-133`. It is not necessarily a Claude-defined miss or exact API event time. If no miss exists and the object is emitted, `null` matches the documented state. If a detected miss lacks a timestamp, retain the distinction between unknown time and no miss.

The existing `last_miss_cause.causes` value is display prose, not a Claude cause identifier. `design.md:33` carries a ccline rendering convention into every target even though the selected design forbids target-specific behavior. Prefer an absent or null cause when no cause is known. The PRD explicitly asks to retain this prose, so this is a contract conflict for the coordinator to resolve.

Do not reset `total_api_duration_ms` at a checkpoint. Claude calls it a session total. The proposed sum of completed `finished_generating_at - created_at` spans is still approximate. It can omit failed, in-flight, retried, duplicate, concurrent, or subagent requests. The prior five-database audit found close agreement between many completed planner spans and recorded generator durations, not complete API accounting.

Accumulate valid timestamps independently of token-count validation. `src/metrics.rs:44-50` currently skips a row with invalid usage before later calculations. A valid duration does not depend on a valid token count. A zero valid sum and an unavailable sum are also different states. For `cost`, create an object only when it is absent or null and a value can be supplied. Preserve an existing non-object `cost` as invalid input. Do not silently replace it or index into it with a mutation that can panic.

## Other design issues and bloat

- The prior `deep-field-audit-agy1516.md` shows that raw `total_input_tokens` is an agy context estimate in the sampled path. The documented Claude input is the latest response's input plus cache reads and writes. The proposed percentage overwrite preserves the estimate, not exact Claude parity. Raw `total_output_tokens` is a sum across step usage, not necessarily the latest output. `current_usage.output_tokens` is the latest available output source. The PRD explicitly chooses pass-through, so record this semantic gap rather than claiming parity.
- Unconditional bridge writes are an explicit PRD choice. They are still a filesystem side effect for every target, including tools that never read the bridge. A generic target without a writable bridge directory needs a defined failure policy that does not prevent it from running. Do not describe the write as cost-free or unrelated to user state.
- `design.md:28` says the current context resolver falls back to the input sum. `src/main.rs:63-68` first uses an existing `total_input_tokens` when the percentage is unavailable. The design and implementation plan must choose one fallback rule.
- `design.md:57` says the existing last-miss reset is on status `8`. The code at `src/metrics.rs:41-42` clears the latest flag on status `3`. Status `8` exits that path at lines `57-79`. A checkpoint resets the prefix comparison, not the stored miss time.
- `read_workspace_metadata` returning one outer `Option<GitMetadata>` must not discard a valid worktree result because the remote is malformed, or a valid remote because the worktree name is unavailable. The existing two inner optional fields are enough. An extra framework is unnecessary.
- A line-count target of `100-130` for a Git parser is not a correctness contract. A hand-written parser that claims full Git config behavior has a much larger scope than the benchmark's simple reads. Specify the supported subset and test it. Do not add a daemon or duplicate config parsers to hide this boundary.
- `implement.md` requests repeated full builds and all-target clippy between small steps, then repeats them in the final matrix. Run focused checks when a changed behavior needs them and the full required checks once at the stable candidate. Keep the real-ccline rendering check gated separately.
- Child execution should preserve argument bytes through `OsString` and `PathBuf`, including paths that are not valid UTF-8. Validate the marker and empty target without turning all argv into lossy strings. Preserve existing workspace and cost values, including unknown fields.
