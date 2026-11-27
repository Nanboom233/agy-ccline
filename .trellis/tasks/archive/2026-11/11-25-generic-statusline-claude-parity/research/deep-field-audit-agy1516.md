# Raw agy 1.5.16 fields and Claude status-line compatibility

Date: 2026-11-25

## Findings

- Raw agy has `version`, `agent`, `vim`, and `cost` fields. Their types do not prove that every session populates them.
- Raw agy has no `prompt_cache` or `rate_limits` fields. The current adapter can create these objects.
- In the matching sample, raw agy sets `total_input_tokens` to the context estimate `215031`. It does so before the adapter recalculates that field.
- The same sample has `199958` tokens in the latest usage input components and `133` output tokens. The raw cumulative output is `35610`.
- The context estimate, latest usage, and cumulative output have different sources. Do not treat them as the same metric.
- The old `agy-payload-and-sources.md` report reads ccline's post-adapter `last_input`. Its claims about raw fields, cache fields, and direct context parity are superseded by this audit.

This audit used `<macos-home>/.local/bin/agy`, which reports version `1.5.16`. The binary is macOS arm64. The Go type records and disassembly are specific to that binary. Old `statusline_disasm*.txt` addresses refer to a different build.

The Claude field definitions are from the [official status-line documentation](https://code.claude.com/docs/en/statusline#available-data) and the task's `claude-code-statusline-contract.md`. The [prompt-cache section](https://code.claude.com/docs/en/statusline#prompt-cache-fields) defines the cache fields. These are Claude Code semantics, not proof that agy uses the same rules.

## Raw Go types

The Go `__go_type` table gives file offset `0x9b5a820` as the type section base. `types.StatusLineData` is at file offset `0xaf82740`. The following records give every field, Go type, and JSON tag in that type and its agy status-line nested types. `time.Time` is the Go standard-library type. The embedded internal type is an empty struct.

```text
types.StatusLineData
  CWD                     string                           json:"cwd"
  SessionID               string                           json:"session_id"
  ConversationID          string                           json:"conversation_id"
  ConversationTitle       string                           json:"conversation_title,omitempty"
  TranscriptPath          string                           json:"transcript_path,omitempty"
  Model                   *types.StatusLineModelInfo       json:"model"
  Workspace               *types.StatusLineWorkspace       json:"workspace"
  Version                 string                           json:"version"
  ContextWindow           *types.StatusLineContext         json:"context_window"
  Exceeds200kTokens       *bool                            json:"exceeds_200k_tokens"
  Agent                   *types.StatusLineAgent           json:"agent,omitempty"
  Product                 string                           json:"product,omitempty"
  Quota                   map[string]types.StatusLineQuotaBucket json:"quota,omitempty"
  AgentState              string                           json:"agent_state,omitempty"
  VCS                     *types.StatusLineVCS             json:"vcs,omitempty"
  CycleMode               string                           json:"cycle_mode,omitempty"
  Sandbox                 *types.StatusLineSandbox         json:"sandbox,omitempty"
  Subagents               []types.StatusLineSubagent       json:"subagents,omitempty"
  ArtifactCount           int                              json:"artifact_count,omitempty"
  PlanTier                string                           json:"plan_tier,omitempty"
  Email                   string                           json:"email,omitempty"
  PendingInputCount       int                              json:"pending_input_count,omitempty"
  ToolConfirmationPending bool                             json:"tool_confirmation_pending,omitempty"
  TaskCount               int                              json:"task_count,omitempty"
  TerminalWidth           int                              json:"terminal_width,omitempty"
  Battle                  *types.StatusLineBattle          json:"battle,omitempty"
  Vim                     *types.StatusLineVim             json:"vim,omitempty"
  Cost                    *types.StatusLineCost            json:"cost,omitempty"
  statusLineDataInternal  empty unexported struct          no JSON tag

types.StatusLineModelInfo
  ID                      string                           json:"id"
  DisplayName             string                           json:"display_name"
  Effort                  string                           json:"effort,omitempty"

types.StatusLineWorkspace
  CurrentDir              string                           json:"current_dir"
  ProjectDir              string                           json:"project_dir"

types.StatusLineContext
  TotalInputTokens        int                              json:"total_input_tokens"
  TotalOutputTokens       int                              json:"total_output_tokens"
  ContextWindowSize       int                              json:"context_window_size"
  UsedPercentage          *float64                         json:"used_percentage"
  RemainingPercentage     *float64                         json:"remaining_percentage"
  CurrentUsage            *types.StatusLineCurrentUsage    json:"current_usage"

types.StatusLineCurrentUsage
  InputTokens              int                             json:"input_tokens"
  OutputTokens             int                             json:"output_tokens"
  CacheCreationInputTokens int                             json:"cache_creation_input_tokens"
  CacheReadInputTokens     int                             json:"cache_read_input_tokens"

types.StatusLineAgent
  Name                    string                           json:"name"

types.StatusLineQuotaBucket
  RemainingFraction       *float32                         json:"remaining_fraction,omitempty"
  RemainingAmount         *int64                           json:"remaining_amount,omitempty"
  ResetTime               *time.Time                       json:"reset_time,omitempty"
  ResetInSeconds          *int64                           json:"reset_in_seconds,omitempty"
  Disabled                bool                             json:"disabled,omitempty"

types.StatusLineVCS
  Type                    string                           json:"type"
  Branch                  string                           json:"branch,omitempty"
  Client                  string                           json:"client,omitempty"
  Dirty                   bool                             json:"dirty,omitempty"

types.StatusLineSandbox
  Enabled                 bool                             json:"enabled"
  AllowNetwork            bool                             json:"allow_network,omitempty"

types.StatusLineSubagent
  Name                    string                           json:"name"
  Role                    string                           json:"role,omitempty"
  Model                   string                           json:"model,omitempty"
  Status                  string                           json:"status"

types.StatusLineBattle
  Status                  string                           json:"status"
  FocusedArm              int                              json:"focused_arm"

types.StatusLineVim
  Mode                    string                           json:"mode"

types.StatusLineCost
  TotalUSD                float64                          json:"total_usd"
  SubagentUSD             float64                          json:"subagent_usd"
  Estimated               bool                             json:"estimated"
```

The structure has `terminal_width`, `cost`, `quota`, `version`, `subagents`, `model.effort`, `vim`, and `agent`. It has no `terminal_height`, `rate_limits`, `prompt_cache`, top-level `effort`, `thinking`, `fast_mode`, `output_style`, `prompt_id`, `worktree`, or `pr`. Its workspace has no `added_dirs`, `git_worktree`, or `repo`. Its cost has no line counts or durations.

`BuildStatusLineData` can populate `agent` from a conversation value at `0x103174768..0x1031747cc`. At `0x103174a34..0x103174ae0`, it populates `vim` when the editor setting equals `vim`. It uses `NORMAL` when the mode string is empty. The exact relationship between an agy agent and Claude's configured active agent is not established.

## Raw context calculation

The current binary's `store.BuildStatusLineData` is at unslid virtual addresses `0x103173e50..0x1031750e0`. Field identities below combine its instructions with Go and protobuf type metadata.

1. At `0x103174270..0x1031742e4`, the function walks `Conversation.Steps`. For each step with `metadata.model_usage`, it replaces `lastInput` with usage field 2 and adds usage field 3 to `sumOutput`. This loop has no observed step-type, completed-state, or generation-deduplication filter.
2. It initially sets `total_input_tokens = lastInput` and `total_output_tokens = sumOutput`. It initially selects `lastInput + sumOutput` for the percentage calculation.
3. At `0x1031742f4..0x1031743a8`, a latest `ChatModelMetadata` with `ChatStartMetadata.ContextWindowMetadata` changes that result. The function replaces `total_input_tokens` and the percentage numerator with `estimated_tokens_used`. The protobuf path is `gen_metadata.data.f1.f9.f10.f1`.
4. In that estimate branch, `exceeds_200k_tokens` is `estimated_tokens_used > 200000`. If the branch does not run, the pointer stays unset. This is not the documented Claude last-response input-plus-output test.
5. At `0x1031743ac..0x103174414`, the function builds `current_usage` from the latest chat model's usage. It copies input field 2, output field 3, and cache-read field 5. It does not copy cache-write field 4. The zero-initialized `cache_creation_input_tokens` therefore remains `0` in this path. That zero does not prove that the provider wrote no cache tokens.
6. At `0x103174424..0x1031744f8` and `0x103174f24..0x103174f9c`, the function selects a model and searches the model catalog for a positive context-window size. If it finds none, size is `0`. For a positive size, `used_percentage = 100 * selected_count / size` and `remaining_percentage = 100 - used_percentage`. For a nonpositive size, both allocated percentage values remain `0`. Claude permits null percentages before a response.

For the matching `b13c73f9-1a49-4186-a8d0-221d1644abd7` snapshot, `gen_metadata.idx=34` contains `estimated_tokens_used=215031`. Its usage is `input=2615`, `output=133`, `cache_write=0`, and `cache_read=197343`. Thus the constructor reconstructs raw `total_input_tokens=215031` for that snapshot. The observed window is `1048576`, and `round(20.50695419311523 * 1048576 / 100) = 215031`.

The latest usage input components sum to `2615 + 0 + 197343 = 199958`. The context estimate exceeds that sum by `15073`. These values come from different metadata fields. The evidence does not identify the exact cause of the difference. Raw `total_output_tokens=35610` is the step-usage output sum. Latest usage output is `133`.

`src/main.rs:42-56` recalculates `total_input_tokens` from the raw percentage and window. For this sample that operation writes `215031` again. This match does not make the result the latest response's input-component sum. A Claude-compatible calculation needs all three latest input components, including a reliable cache-write count.

## Local evidence and limits

The five sampled database stems are `a8de26e3`, `c82d686c`, `b13c73f9`, `1aa23980`, and `0af55831`. The initial reads used SQLite `mode=ro&immutable=1` when the selected files had no nonempty WAL. A later read found nonempty WALs for `b13c73f9` and `1aa23980`. An immutable read at that later time can omit active changes. These observations are snapshots, not a complete session inventory.

| DB stem | Executor rows checked for thinking level | Generator rows checked for thinking level | Matched timing pairs | Checkpoints followed by a completed planner |
| --- | ---: | ---: | ---: | ---: |
| `a8de26e3` | 17 | 266 | 186 | 3 |
| `c82d686c` | 13 | 631 | 216 | 5 |
| `b13c73f9` | 33 | 97 | 46 | 0 |
| `1aa23980` | 101 | 395 | 257 | 2 |
| `0af55831` | 28 | 90 | 70 | 0 |

All five snapshots had one `trajectory_metadata_blob.workspaces.f1.workspace_folder_absolute_uri` and one `workspace_uris.f7`. The values matched within each snapshot. They show a workspace root. They do not establish a list of directories added through Claude's `/add-dir` or `--add-dir`.

No checked executor row exposed `f10.f1.f56.f19`. No checked generator row exposed `f1.f15.f19`. The generator total also includes rows without a decoded chat-model value. The schema identifies completion configuration `thinking_level` as protobuf varint `int32` field 19. An absent value does not prove thinking is off. An agy model effort string does not establish Claude's `thinking.enabled`.

For completed planner rows, the check joined `steps.metadata.f20.f3` to `gen_metadata.idx`. It compared `finished_generating_at - created_at` with chat-model `time_to_first_token + streaming_duration`. The median differences by sample were `0.19`, `0.35`, `0.17`, `0.25`, and `0.16` ms. The observed range was approximately `-10.14` to `+15.72` ms. This supports an approximate recorded-generation duration. It does not establish Claude's full API-wait total for failed, retried, concurrent, in-progress, or subagent requests.

The trajectory record has a creation timestamp. Step metadata has creation, viewable, finished-generating, completed, and started timestamps. Elapsed time since trajectory creation includes idle time. The available check does not establish cumulative active wall-clock time.

The database schema can carry edit data. `Step_FileChange` oneof field 98 contains `CortexStepFileChange.diff` field 4. `Step_WriteToFile` oneof field 23 contains `CortexStepWriteToFile.diff` field 3. `StepRenderInfo.title_parts.f9.file_diff.f4.diff_stats.f2` can contain additions and deletions in fields 1 and 2. These direct diff paths did not occur in the sampled rows. Some rows use generic tool payload field 140, which this check did not fully decode. The schema therefore does not prove that the databases lack all diff information. It also does not prove a complete, deduplicated session line counter.

The constructor can populate `cost` when `Conversation.CostSummary.Total` exists at `0x1031744fc..0x1031745c8`. It takes `total_usd` from `TurnCostSummary.CumulativeTotal.EstimatedCostUsd` and `subagent_usd` from `TurnCostSummary.Subagent.EstimatedCostUsd`. Missing child values become zero. The checked capture did not contain a cost object. The code proves a conditional population path, not that this provider supplies cost in practice. The evidence does not establish whether cumulative total includes subagents. Do not add the two fields without that proof.

The earlier local-source review inspected `conversation_summaries.db`, the transcript path, Git metadata, and the runner environment. It did not identify a Claude prompt ID, cache TTL, spend limit, PR state, or Claude worktree-session record. The installed runner inherits the environment. The raw payload provides terminal width, not terminal height. `LINES` can be inherited, but this is not a guarantee that it describes the current terminal.

## Complete Claude field truth audit

`EXACT_FROM_AGY` means the available raw field has the same role, subject to the stated presence condition. `EXACT_LOCAL_DERIVE` means a local source can provide the stated value under the stated condition. `APPROX_WITH_CAVEAT` means the available value can be useful but does not establish the complete Claude contract. `CANNOT_TRUTHFULLY_FILL` means this audit found no source for the stated contract. For required fields without evidence, these labels do not authorize a fabricated zero, false value, or empty list.

| Claude field | Verdict | Source, transform, and limit |
| --- | --- | --- |
| `cwd` | `EXACT_FROM_AGY` | Copy raw `cwd` when present. It is the current working directory. |
| `session_id` | `EXACT_FROM_AGY` | Copy raw `session_id` as the agy session identifier. |
| `session_name` | `APPROX_WITH_CAVEAT` | `conversation_title` can provide a title. Its default-title and custom-name rules are not proved equivalent. |
| `prompt_id` | `CANNOT_TRUTHFULLY_FILL` | No raw field or verified current user-prompt UUID mapping was found. |
| `transcript_path` | `EXACT_FROM_AGY` | Copy raw `transcript_path` when present. agy makes it optional, unlike the Claude contract. |
| `model.id` | `EXACT_FROM_AGY` | Copy raw `model.id` when model data is present. It identifies the agy model. |
| `model.display_name` | `EXACT_FROM_AGY` | Copy raw `model.display_name` when model data is present. |
| `workspace.current_dir` | `EXACT_FROM_AGY` | Copy raw `workspace.current_dir` when workspace data is present. |
| `workspace.project_dir` | `APPROX_WITH_CAVEAT` | Raw `workspace.project_dir` provides the project directory. Its equivalence to the original session-start directory is not established for all sessions. |
| `workspace.added_dirs` | `CANNOT_TRUTHFULLY_FILL` | Sampled workspace roots are not an `/add-dir` history. An empty array would imply knowledge not established here. |
| `workspace.git_worktree` | `EXACT_LOCAL_DERIVE` | Detect a linked Git worktree and its name from Git metadata. Omit it for the main worktree. Handle Git's worktree metadata rather than assuming `.git` is a directory. |
| `workspace.repo.host` | `EXACT_LOCAL_DERIVE` | Parse the effective `origin` remote host for supported Git URL forms. Omit it without an origin. |
| `workspace.repo.owner` | `EXACT_LOCAL_DERIVE` | Parse the owner or namespace from the effective origin URL. Preserve GitLab subgroup paths. |
| `workspace.repo.name` | `EXACT_LOCAL_DERIVE` | Parse the repository name from the effective origin URL. Omit it when the URL has no supported repository identity. |
| `version` | `CANNOT_TRUTHFULLY_FILL` | Raw `version` is agy's version. It is not a Claude Code version. |
| `output_style.name` | `CANNOT_TRUTHFULLY_FILL` | No agy output-style field or equivalent session setting was verified. |
| `cost.total_cost_usd` | `APPROX_WITH_CAVEAT` | Raw `cost.total_usd` is a cumulative estimated amount when present. Inclusion of subagent cost is unproved. |
| `cost.total_duration_ms` | `APPROX_WITH_CAVEAT` | Current time minus trajectory creation gives elapsed time. It includes idle time and does not establish active duration. |
| `cost.total_api_duration_ms` | `APPROX_WITH_CAVEAT` | Sum unique completed generation `f11 + f12` durations. Missing, failed, concurrent, retried, and subagent requests can change the Claude total. |
| `cost.total_lines_added` | `CANNOT_TRUTHFULLY_FILL` | The schema can carry diffs, but complete session coverage and deduplication are unproved. |
| `cost.total_lines_removed` | `CANNOT_TRUTHFULLY_FILL` | The same diff coverage and deduplication gaps apply. |
| `context_window.total_input_tokens` | `APPROX_WITH_CAVEAT` | Raw agy uses an estimate or fallback. Latest usage input plus read plus write matches Claude's formula only if cache-write usage is reliable. agy's constructed write field is zero-initialized. |
| `context_window.total_output_tokens` | `EXACT_FROM_AGY` | Use `context_window.current_usage.output_tokens` when latest usage exists. Do not copy raw cumulative `total_output_tokens`. |
| `context_window.context_window_size` | `EXACT_FROM_AGY` | Copy the positive raw model window size. Zero means the catalog lookup did not supply a positive size. |
| `context_window.used_percentage` | `APPROX_WITH_CAVEAT` | Raw percentage uses agy's selected estimate or fallback. Recalculation from latest input components still needs a reliable cache-write count. |
| `context_window.remaining_percentage` | `APPROX_WITH_CAVEAT` | `100 - used_percentage` inherits the same gap. agy emits zero values when size is unavailable. |
| `context_window.current_usage` | `APPROX_WITH_CAVEAT` | agy can emit the last chat usage object. Its cache-creation component is not populated by the inspected constructor. |
| `context_window.current_usage.input_tokens` | `EXACT_FROM_AGY` | Copy latest chat usage input when that object exists. |
| `context_window.current_usage.output_tokens` | `EXACT_FROM_AGY` | Copy latest chat usage output when that object exists. |
| `context_window.current_usage.cache_creation_input_tokens` | `CANNOT_TRUTHFULLY_FILL` | The constructor leaves this field at zero. A zero does not establish the provider's cache-write count. |
| `context_window.current_usage.cache_read_input_tokens` | `EXACT_FROM_AGY` | Copy latest chat usage cache-read count when that object exists. |
| `exceeds_200k_tokens` | `APPROX_WITH_CAVEAT` | agy compares the context estimate with `200000`. Claude tests latest response input, cache, and output tokens. |
| `prompt_cache.warm` | `CANNOT_TRUTHFULLY_FILL` | Cache-read counts alone do not establish TTL or current prefix warmth. |
| `prompt_cache.caching_observed` | `APPROX_WITH_CAVEAT` | A positive recorded cache read proves a cache observation. A false result can miss unreported cache writes or requests. |
| `prompt_cache.ttl` | `CANNOT_TRUTHFULLY_FILL` | No verified provider TTL was found. Do not assume `5m` or `1h`. |
| `prompt_cache.expires_at` | `CANNOT_TRUTHFULLY_FILL` | No verified prefix expiry or TTL was found. |
| `prompt_cache.requests` | `APPROX_WITH_CAVEAT` | Completed planner counts estimate requests. They do not prove all main-conversation API attempts are counted exactly once. |
| `prompt_cache.misses` | `APPROX_WITH_CAVEAT` | Current adapter counts use different thresholds and reset rules. They are not Claude miss counts. |
| `prompt_cache.expected_rebuilds` | `CANNOT_TRUTHFULLY_FILL` | A checkpoint followed by a planner is only an indicator. It does not prove compaction or tool-result clearing and a resulting rebuild. |
| `prompt_cache.hit_ratio` | `APPROX_WITH_CAVEAT` | Recorded cache reads divided by recorded input is an estimate. Missing cache writes and request coverage affect the denominator. |
| `prompt_cache.cache_write_tokens` | `CANNOT_TRUTHFULLY_FILL` | The raw status-line constructor does not copy usage field 4. Complete session cache-write coverage is unproved. |
| `prompt_cache.miss_recache_tokens` | `CANNOT_TRUTHFULLY_FILL` | Claude sums cache-write tokens on requests it counts as misses. Uncached input and lost-prefix size are different quantities. |
| `prompt_cache.last_miss_at` | `APPROX_WITH_CAVEAT` | The adapter stores epoch seconds for its latest heuristic miss. Its miss definition differs from Claude's. |
| `prompt_cache.last_miss_cause` | `CANNOT_TRUTHFULLY_FILL` | No verified cause diagnosis for the Claude miss is available. Adapter display prose is not that diagnosis. |
| `prompt_cache.last_miss_cause.causes` | `CANNOT_TRUTHFULLY_FILL` | Tool, system-prompt, TTL, and server-side cause attribution is unproved. |
| `prompt_cache.last_miss_cause.tools_added` | `CANNOT_TRUTHFULLY_FILL` | No verified tool-set delta at a Claude-defined miss was found. |
| `prompt_cache.last_miss_cause.tools_removed` | `CANNOT_TRUTHFULLY_FILL` | No verified tool-set delta at a Claude-defined miss was found. |
| `prompt_cache.last_miss_cause.system_char_delta` | `CANNOT_TRUTHFULLY_FILL` | Token counts do not give the system-prompt character delta. |
| `prompt_cache.miss_causes` | `CANNOT_TRUTHFULLY_FILL` | No verified per-cause diagnosis or counts were found. |
| `prompt_cache.recache_tokens_if_cold` | `APPROX_WITH_CAVEAT` | Latest uncached input plus cache reads is a candidate estimate. Prefix boundaries, writes, and post-compaction or tool-clearing state are unproved. |
| `fast_mode` | `CANNOT_TRUTHFULLY_FILL` | No equivalent agy session flag was verified. |
| `effort.level` | `EXACT_FROM_AGY` | Map raw `model.effort` when it is present and uses a supported effort value. Absence is not a thinking-state test. |
| `thinking.enabled` | `CANNOT_TRUTHFULLY_FILL` | Sampled thinking levels were absent. Their absence and model effort do not define Claude's boolean. |
| `rate_limits.five_hour` | `APPROX_WITH_CAVEAT` | An identified agy five-hour quota bucket can yield a provider-specific window. It is not a raw Claude rate-limit object. |
| `rate_limits.five_hour.used_percentage` | `APPROX_WITH_CAVEAT` | For a valid matching bucket, use `100 * (1 - remaining_fraction)`. Account scope and limit semantics can differ. |
| `rate_limits.five_hour.resets_at` | `APPROX_WITH_CAVEAT` | Convert `reset_time`, or a contemporaneous `reset_in_seconds`, to epoch seconds. Bucket identity and freshness matter. |
| `rate_limits.seven_day` | `APPROX_WITH_CAVEAT` | An identified agy weekly quota bucket can yield a provider-specific window. It is not a raw Claude rate-limit object. |
| `rate_limits.seven_day.used_percentage` | `APPROX_WITH_CAVEAT` | The same fraction conversion applies to a matching weekly bucket. Its account and limit semantics can differ. |
| `rate_limits.seven_day.resets_at` | `APPROX_WITH_CAVEAT` | Convert the matching bucket reset time. Omit expired or unknown windows. |
| `rate_limits.spend_limit` | `CANNOT_TRUTHFULLY_FILL` | No Claude gateway spend-limit object was identified. |
| `rate_limits.spend_limit.used_percentage` | `CANNOT_TRUTHFULLY_FILL` | A quota fraction is not a spend-limit percentage. |
| `rate_limits.spend_limit.resets_at` | `CANNOT_TRUTHFULLY_FILL` | No verified spend-limit reset was found. |
| `rate_limits.spend_limit.used_usd` | `CANNOT_TRUTHFULLY_FILL` | Session cost is not gateway period spend. |
| `rate_limits.spend_limit.limit_usd` | `CANNOT_TRUTHFULLY_FILL` | No gateway dollar limit was found. |
| `rate_limits.spend_limit.period` | `CANNOT_TRUTHFULLY_FILL` | No gateway spend period was found. |
| `vim.mode` | `EXACT_FROM_AGY` | Use raw `vim.mode` when present and it is a Claude-supported mode. The constructor emits it for the `vim` editor setting. |
| `agent.name` | `APPROX_WITH_CAVEAT` | Raw `agent.name` can be populated. Its equivalence to Claude's configured active agent is unproved. |
| `pr.number` | `CANNOT_TRUTHFULLY_FILL` | Local Git state alone does not establish the open PR or MR number. |
| `pr.url` | `CANNOT_TRUTHFULLY_FILL` | No verified local open-PR or open-MR URL was found. |
| `pr.review_state` | `CANNOT_TRUTHFULLY_FILL` | Branch state does not establish review state. |
| `pr.kind` | `CANNOT_TRUTHFULLY_FILL` | A remote host alone does not establish an active MR. |
| `worktree.name` | `CANNOT_TRUTHFULLY_FILL` | A linked Git worktree does not establish a Claude worktree session. |
| `worktree.path` | `CANNOT_TRUTHFULLY_FILL` | The Git worktree path does not establish Claude session ownership. |
| `worktree.branch` | `CANNOT_TRUTHFULLY_FILL` | The current branch does not establish Claude worktree-session metadata. |
| `worktree.original_cwd` | `CANNOT_TRUTHFULLY_FILL` | No pre-worktree Claude session directory was found. |
| `worktree.original_branch` | `CANNOT_TRUTHFULLY_FILL` | No pre-worktree Claude session branch was found. |
| `COLUMNS` environment | `EXACT_FROM_AGY` | Raw positive `terminal_width` supplies the width. The current adapter exports it to the child. |
| `LINES` environment | `APPROX_WITH_CAVEAT` | An inherited value may exist. agy has no raw terminal-height field and does not guarantee a current value. |

## Cache rule comparison

Claude's documented miss requires a cache-read shortfall greater than 5% and at least 2000 tokens. It excludes compaction and tool-result clearing. Claude counts rebuilds after those events separately.

`src/metrics.rs:112-135` instead requires at least `64000` lost tokens, a prior cache read, a current total at least half the prior total, and cache reads below half the expected prefix. Its checkpoint handling resets the prior-prefix comparison. It does not establish the full Claude compaction and tool-result-clearing contract. Its stored miss timestamp and count therefore describe this adapter heuristic.

`miss_recache_tokens` means cache-write tokens on Claude-counted miss requests. It is not uncached input. `recache_tokens_if_cold` concerns the prefix that the next request would write after a cold cache. Claude documents it as null after compaction or clearing until a response records the rewritten conversation size. Neither field follows exactly from the latest `input + cache_read` alone.
