# agy StatusLineData and Local Data Sources

Date: 2026-11-25

This report uses read-only evidence. It does not change source files, test files, configuration files, databases, or host settings.

## Evidence set

- Installed binary: <macos-home>/.local/bin/agy. The current command reports 1.5.16.
- Current settings: <macos-home>/.gemini/antigravity-cli/settings.json.
- Current payload capture: <macos-home>/.claude/ccline/state/sessions/b13c73f9-1a49-4186-a8d0-221d1644abd7.json, field last_input.
- Current adapter: src/main.rs.
- Runtime audit: <macos-home>/.gemini/antigravity-cli/brain/921b63ac-2adb-4064-b8d5-ee4819854126/scratch/agy-refresh-audit-report.md and statusline_disasm2.txt.
- Claude field contract: research/claude-code-statusline-contract.md.
- Protobuf and database evidence: .trellis/tasks/archive/2026-11/11-22-network-metrics-refactor/research/db-readers-cc-switch-vs-agent-speed.md.

The runtime audit records a previous agy 1.5.14 build. The installed binary now reports 1.5.16. Treat the audit offsets as versioned evidence. The live payload and source observations below are current.

The matrix uses four classes:

- DIRECT_MATCH: agy emits the field with the required shape and usable meaning.
- STDIN_MAP: the field needs a copy, fallback, or transform from agy stdin.
- LOCAL_DERIVE: local files can supply the value. The source, formula, and limits are stated.
- UNAVAILABLE: no truthful source was found. Omit the field or use null.

## Observed agy payload

The current last_input top-level union is:

~~~
agent_state
artifact_count                  optional historical field
context_window
conversation_id
conversation_title              optional historical field
cwd
cycle_mode
email                           observed, value omitted for privacy
effort                          optional historical top-level field
exceeds_200k_tokens
model
plan_tier
product
prompt_cache
rate_limits
sandbox
session_id
session_name                    optional historical field
task_count                      optional field
terminal_width
transcript_path
vcs
version                         only in older capture files
workspace
~~~

Observed nested fields are:

~~~
model:           id, display_name, effort
workspace:       current_dir, project_dir
context_window:  context_window_size, total_input_tokens,
                 total_output_tokens, used_percentage,
                 remaining_percentage, current_usage
current_usage:   input_tokens, output_tokens,
                 cache_creation_input_tokens, cache_read_input_tokens
prompt_cache:    caching_observed, hit_ratio, misses, requests
rate_limits:     five_hour, seven_day
rate window:     used_percentage, resets_at
sandbox:         enabled
vcs:             type
~~~

Historical captures and adapter inputs also contain quota and subagents. Current agy 1.5.16 Gemini captures do not contain those fields. Binary strings contain JSON tags for context_window, total_input_tokens, context_window_size, prompt_id, subagents, and quota. A tag proves that the type exists in the binary. It does not prove that the field is emitted in the current payload.

One current sample contains these non-sensitive values:

- context_window.context_window_size: 1048576.
- context_window.used_percentage: 20.50695419311523.
- context_window.total_input_tokens: 215031.
- context_window.total_output_tokens: 35610.
- context_window.current_usage: input_tokens=2615, output_tokens=133, cache_creation_input_tokens=0, cache_read_input_tokens=197343.
- prompt_cache: requests=35, misses=0, hit_ratio=0.9476158887511006, caching_observed=true.
- model: id="Gemini 4 Neon (XHigh)", display_name="Gemini 4 Neon (XHigh)", effort="xhigh".
- terminal_width: 174.
- sandbox.enabled: false.
- vcs.type: "git".

The current payload has no cost object. It has no prompt_id, output_style, fast_mode, thinking, vim, agent, worktree, pr, or workspace.added_dirs fields.

The current sample shows a token semantic mismatch. total_output_tokens is 35610, while the current call reports current_usage.output_tokens=133. The former is cumulative or otherwise different from Claude Code's most recent-response value. The adapter must use current_usage.output_tokens for Claude parity.

## Runtime invocation

### agy command path

settings.json contains:

~~~json
{
  "statusLine": {
    "type": "command",
    "command": "<macos-home>/.agents/statusline/agy-ccline"
  }
}
~~~

The binary audit identifies these functions and addresses:

| Function | Virtual address | Evidence |
| --- | --- | --- |
| store.BuildStatusLineData | 0x1030d80a0..0x1030d9330 | Builds a point-in-time StatusLineData snapshot. |
| (*Manager).triggerStatusLineUpdate | 0x1030d9af0..0x1030d9d00 | Calls BuildStatusLineData, marshals JSON, and calls the runner. |
| (*Manager).initStatusLine | 0x1030d9830..0x1030d9af0 | Creates the external status line runner. |
| (*StatusLineRunner).Run | 0x1030da430..0x1030da6a0 | Applies the 300 ms leading and trailing timer. |
| (*StatusLineRunner).Run.func1 | 0x103109100..0x103109210 | Executes the delayed run. |
| (*StatusLineRunner).run | 0x1030daad0..0x1030db220 | Runs the external command and handles output. |

The audit shows this call sequence:

1. A manager update calls triggerStatusLineUpdate.
2. BuildStatusLineData copies current manager state.
3. The runner marshals the snapshot as JSON.
4. The runner expands the command and invokes sh -c <command>.
5. The child receives JSON on stdin.
6. The child inherits syscall.Environ().
7. Successful stdout is split into lines. onChange runs on every successful result.

The runner starts the first run immediately after a quiet period. It re-arms a 300 ms timer for updates inside the window. A new run cancels the previous run context. The child timeout is 5 seconds. A canceled run drops its partial output. The audit found no stdout equality check, so identical output still triggers onChange.

agy does not inject COLUMNS or LINES in the audited runner. The current project adapter injects only COLUMNS from terminal_width at src/main.rs:297-305. It does not inject LINES.

### Current adapter transformations

Read-only inspection of src/main.rs shows these transformations:

- context_window.total_input_tokens is replaced with round(used_percentage * context_window_size / 100) when the percentage is finite and non-negative at lines 42-56.
- The fallback current input is input_tokens + cache_creation_input_tokens + cache_read_input_tokens at lines 57-68.
- The fallback bridge session usage adds total_output_tokens at lines 69-75. This is unsafe for Claude's most recent-response meaning because the raw agy field can be cumulative.
- version and subagents are removed at lines 121-124.
- Historical quota is removed, then mapped to rate_limits at lines 213-237.
- model.effort is mapped to effort.level at lines 200-211.
- cost.total_usd is copied to cost.total_cost_usd only when the latter is absent at lines 239-242.
- conversation_title is used as a session_name fallback at lines 244-250.
- If stdin has no prompt_cache, local session metrics add caching_observed, requests, hit_ratio, and misses at lines 252-263.
- The adapter writes a ccline bridge file under ~/.claude/ccline/bridge/<safe-session>.json at lines 130-200.
- The adapter starts ~/.claude/ccline/ccline directly. It does not implement generic configured target command execution.

The current adapter therefore removes information before it invokes ccline. A generic status line target must receive the original fields unless a target-specific adapter requests a transformation.

## Local data sources

### Conversation SQLite databases

The directory <macos-home>/.gemini/antigravity-cli/conversations/ contains 431 .db files in the read-only inventory. The aggregate inventory reported:

| Table | Rows |
| --- | ---: |
| steps | 74241 |
| gen_metadata | 24974 |
| executor_metadata | 3554 |
| parent_references | 15 |
| trajectory_metadata_blob | 431 |
| trajectory_meta | 431 |
| battle_mode_infos | 0 |

The active database is <macos-home>/.gemini/antigravity-cli/conversations/b13c73f9-1a49-4186-a8d0-221d1644abd7.db. A live read returned these tables:

~~~
battle_mode_infos
executor_metadata
gen_metadata
parent_references
steps
trajectory_meta
trajectory_metadata_blob
~~~

The active database changes during a session. One read returned 148 steps, 38 gen_metadata, and 8 executor_metadata rows. This live count is not a stable session total.

The relevant protobuf mappings are:

| Storage | Field | Meaning |
| --- | ---: | --- |
| steps.metadata | 1 | created_at |
| steps.metadata | 6 | viewable_at |
| steps.metadata | 7 | finished_generating_at |
| steps.metadata | 8 | completed_at |
| steps.metadata | 9 | model_usage |
| steps.metadata | 22 | last_completed_chunk_at |
| steps.metadata | 32 | started_at |
| model_usage | 2 | input_tokens |
| model_usage | 3 | output_tokens |
| model_usage | 4 | cache_write_tokens, observed as absent or zero |
| model_usage | 5 | cache_read_tokens |
| model_usage | 7 | message_id |
| model_usage | 9 | thinking_output_tokens |
| model_usage | 10 | response_output_tokens |
| model_usage | 11 | response_id |
| model_usage | 13 | service_tier |
| gen_metadata.data | 1 | ChatModelMetadata |
| gen_metadata.data | 2 | step_indices |
| ChatModelMetadata | 11 | time_to_first_token |
| ChatModelMetadata | 12 | streaming_duration |
| ChatModelMetadata | 19 | response_model |
| ChatModelMetadata | 21 | model_display_name |
| executor_metadata.data | 1 | termination reason |
| executor_metadata.data | 3 | last step index |
| executor_metadata.data | 10 | cascade configuration |
| cascade configuration | 1 | planner configuration |
| planner configuration | 28 | planner model name |
| planner configuration | 56 | completion override |
| completion override | 19 | thinking level |
| trajectory_metadata_blob.data | 1 | workspace data |
| trajectory_metadata_blob.data | 2 | created time |
| trajectory_metadata_blob.data | 5 | parent conversation |
| trajectory_metadata_blob.data | 7 | workspace URIs |
| trajectory_metadata_blob.data | 8 | subagent specification |
| trajectory_metadata_blob.data | 17 | nesting depth |
~~~

The point lookup used by existing readers joins steps.metadata generation reference field 20 subfield 3 to gen_metadata.idx. The read path uses read-only SQLite flags. A non-empty WAL must remain visible. A live writer or database lock can prevent a value even when the schema contains it.

time_to_first_token and streaming_duration can provide API duration. The formula is:

~~~text
api_duration_ms = sum(time_to_first_token_ms + streaming_duration_ms)
~~~

Use one completed response row per generation reference. Decode protobuf data from gen_metadata.data. A point lookup and small-session decode can target less than 5 ms. A lock, a large session, or WAL activity can exceed that target.

The inspected rows did not expose Gemini cache TTL or expires_at. The same inspection found cache_write_tokens absent or zero. Cache read tokens support a hit ratio. They do not prove a fixed TTL.

### Conversation summaries

<macos-home>/.gemini/antigravity-cli/conversation_summaries.db contains conversation_parents, conversation_summaries, and FTS5 tables. The inspected summaries did not expose Claude fields, cache TTL, or cache expiry.

### Transcript path

The current payload points to:

~~~text
<macos-home>/.gemini/antigravity/brain/b13c73f9-1a49-4186-a8d0-221d1644abd7/.system_generated/logs/transcript.jsonl
~~~

The path itself is a direct source for transcript_path. No Claude prompt_id, cost, output style, PR, or worktree contract was verified from that path.

### Git metadata

The project .git/HEAD contains ref: refs/heads/main. The project .git/config has no origin remote. No linked-worktree gitdir marker was found. Pure file reads can derive repository identity when an origin entry exists. This repository has no truthful host, owner, or name to emit.

## Claude Code field matrix

### Identity, model, and workspace

| Claude field | Class | Source or transform | Caveat |
| --- | --- | --- | --- |
| cwd | DIRECT_MATCH | Copy agy.cwd. | It equals workspace.current_dir in the live capture. |
| session_id | DIRECT_MATCH | Copy agy.session_id. | The value is also the conversation database stem. |
| session_name | STDIN_MAP | Copy session_name. If absent, copy non-empty conversation_title. | Do not create a default slug. |
| prompt_id | UNAVAILABLE | No observed stdin field or local mapping. | Omit or use null. |
| transcript_path | DIRECT_MATCH | Copy agy.transcript_path. | The path points to the Antigravity transcript. |
| model.id | DIRECT_MATCH | Copy agy.model.id. | Provider model identity is Gemini, not Claude. |
| model.display_name | DIRECT_MATCH | Copy agy.model.display_name. | Preserve the provider display name. |
| workspace.current_dir | DIRECT_MATCH | Copy agy.workspace.current_dir. | The live value matches cwd. |
| workspace.project_dir | DIRECT_MATCH | Copy agy.workspace.project_dir. | The live value equals the current project directory. |
| workspace.added_dirs | UNAVAILABLE | No agy field or approved local source. | trustedWorkspaces is not the Claude /add-dir list. |
| workspace.git_worktree | LOCAL_DERIVE | Read the .git file and commondir. Emit a linked worktree name only when the marker exists. | This project has a normal .git directory, so omit the field. Local file read target is less than 5 ms. |
| workspace.repo.host | LOCAL_DERIVE | Parse the host from .git/config remote "origin" URL. | No origin exists here, so omit the field. |
| workspace.repo.owner | LOCAL_DERIVE | Parse the owner or subgroup from the origin URL. | No origin exists here, so omit the field. |
| workspace.repo.name | LOCAL_DERIVE | Parse the repository name from the origin URL. | No origin exists here, so omit the field. |
| version | UNAVAILABLE | agy --version is an Antigravity version, not a Claude Code version. | Older capture files contain 2.1.258, but that is not a current agy value. |
| output_style.name | UNAVAILABLE | No agy field or session database value. | A Claude settings value does not describe the Antigravity session. |

### Cost and context

| Claude field | Class | Source or transform | Caveat |
| --- | --- | --- | --- |
| cost.total_cost_usd | UNAVAILABLE | No current cost object or verified price table. | src/main.rs:239-242 copies cost.total_usd when present. This does not prove that the source exists or that it includes subagents. |
| cost.total_duration_ms | UNAVAILABLE | Local timestamps do not define Claude active wall-clock semantics. | Do not sum step spans and label the result as Claude duration. |
| cost.total_api_duration_ms | LOCAL_DERIVE | Sum ChatModelMetadata fields 11 and 12 for completed response rows. Formula: sum(f11 + f12) in milliseconds. | Join through steps.metadata generation reference f20.f3. Filter duplicate, failed, and in-flight rows. The result is an Antigravity API duration estimate, not a proven Claude total. |
| cost.total_lines_added | UNAVAILABLE | No session diff or line counter in stdin or inspected databases. | Git history is not a session line counter. |
| cost.total_lines_removed | UNAVAILABLE | No session diff or line counter in stdin or inspected databases. | Git history is not a session line counter. |
| context_window.total_input_tokens | STDIN_MAP | Use round(used_percentage * context_window_size / 100) when the percentage is finite and non-negative. Otherwise use current_usage.input_tokens + cache_creation_input_tokens + cache_read_input_tokens. | The raw agy value can have different semantics. src/main.rs:42-68 already applies this transform. |
| context_window.total_output_tokens | STDIN_MAP | Use context_window.current_usage.output_tokens. | The raw agy value can be cumulative. The live sample is 35610 versus current output 133. |
| context_window.context_window_size | DIRECT_MATCH | Copy context_window.context_window_size. | Require a positive integer before arithmetic. |
| context_window.used_percentage | DIRECT_MATCH | Copy context_window.used_percentage. | It is a percentage from 0 to 100 in the live capture. |
| context_window.remaining_percentage | DIRECT_MATCH | Copy context_window.remaining_percentage. | Preserve null if a future payload omits it. |
| context_window.current_usage | DIRECT_MATCH | Copy the object. | The object contains the four expected token fields. |
| context_window.current_usage.input_tokens | DIRECT_MATCH | Copy current_usage.input_tokens. | This is the current request input count. |
| context_window.current_usage.output_tokens | DIRECT_MATCH | Copy current_usage.output_tokens. | This is the current request output count. |
| context_window.current_usage.cache_creation_input_tokens | DIRECT_MATCH | Copy current_usage.cache_creation_input_tokens. | The live value is zero. |
| context_window.current_usage.cache_read_input_tokens | DIRECT_MATCH | Copy current_usage.cache_read_input_tokens. | The live value is non-zero. |
| exceeds_200k_tokens | DIRECT_MATCH | Copy agy.exceeds_200k_tokens. | The live capture reports true. |

### Prompt cache

The live agy object provides caching_observed, requests, misses, and hit_ratio. These fields are usable as provider metrics. The inspected databases do not prove Claude's TTL or miss-cause rules.

| Claude field | Class | Source or transform | Caveat |
| --- | --- | --- | --- |
| prompt_cache.warm | UNAVAILABLE | No truthful warm-state source. | Gemini implicit cache state is not a fixed Claude TTL. |
| prompt_cache.caching_observed | DIRECT_MATCH | Copy agy.prompt_cache.caching_observed. | The field is provider-defined. Do not infer a TTL. |
| prompt_cache.ttl | UNAVAILABLE | No TTL field in inspected stdin or databases. | Observed idle gaps show that a fixed TTL would be false. |
| prompt_cache.expires_at | UNAVAILABLE | No expiry field in inspected stdin or databases. | Do not derive it from an assumed five-minute or one-hour window. |
| prompt_cache.requests | DIRECT_MATCH | Copy agy.prompt_cache.requests. | The live value is 35. |
| prompt_cache.misses | DIRECT_MATCH | Copy agy.prompt_cache.misses. | The live value is 0. The exact Claude threshold was not independently verified. |
| prompt_cache.expected_rebuilds | UNAVAILABLE | No truthful field or local counter. | A partial cache read does not identify a rebuild. |
| prompt_cache.hit_ratio | DIRECT_MATCH | Copy agy.prompt_cache.hit_ratio. | The live value is 0.9476158887511006. |
| prompt_cache.cache_write_tokens | UNAVAILABLE | model_usage field 4 was absent or zero in inspected rows. | Do not replace zero with an estimate. |
| prompt_cache.miss_recache_tokens | UNAVAILABLE | No truthful miss-to-recache attribution. | Cache reads do not provide this value. |
| prompt_cache.last_miss_at | UNAVAILABLE | No verified epoch timestamp for the last miss. | Do not use the last database update time. |
| prompt_cache.last_miss_cause | UNAVAILABLE | No provider cause taxonomy was found. | The current adapter creates display prose such as "3m ago missed 116k". That is not a Claude cause object. |
| prompt_cache.last_miss_cause.causes | UNAVAILABLE | No truthful cause list. | Do not map display prose to tools_changed, ttl_expired_5m, or another cause. |
| prompt_cache.last_miss_cause.tools_added | UNAVAILABLE | No cache miss tool delta. | Tool counts are not present in the inspected cache data. |
| prompt_cache.last_miss_cause.tools_removed | UNAVAILABLE | No cache miss tool delta. | Tool counts are not present in the inspected cache data. |
| prompt_cache.last_miss_cause.system_char_delta | UNAVAILABLE | No system prompt character delta. | Token counts do not provide character counts. |
| prompt_cache.miss_causes | UNAVAILABLE | No cause map. | Do not fabricate counts from partial cache reads. |
| prompt_cache.recache_tokens_if_cold | UNAVAILABLE | No truthful next-request prediction. | It requires a real cache TTL and prefix size. |

### Mode, effort, limits, and session state

| Claude field | Class | Source or transform | Caveat |
| --- | --- | --- | --- |
| fast_mode | UNAVAILABLE | No agy field or local session value. | Do not infer it from model name. |
| effort.level | STDIN_MAP | Copy agy.model.effort into effort.level. | Preserve an existing effort.level if a target already supplied one. |
| thinking.enabled | UNAVAILABLE | executor_metadata can expose a thinking level, but not the Claude boolean. | Do not map any non-empty thinking level to true without a contract. |
| rate_limits.five_hour | DIRECT_MATCH | Copy rate_limits.five_hour. | Current fields use percentage and epoch seconds. |
| rate_limits.five_hour.used_percentage | DIRECT_MATCH | Copy the value. | Historical quota uses remaining_fraction, which needs the map below. |
| rate_limits.five_hour.resets_at | DIRECT_MATCH | Copy the epoch seconds. | Preserve stale or missing state as absent. |
| rate_limits.seven_day | DIRECT_MATCH | Copy rate_limits.seven_day. | Current fields use percentage and epoch seconds. |
| rate_limits.seven_day.used_percentage | DIRECT_MATCH | Copy the value. | Historical quota uses remaining_fraction, which needs the map below. |
| rate_limits.seven_day.resets_at | DIRECT_MATCH | Copy the epoch seconds. | Preserve stale or missing state as absent. |
| rate_limits.spend_limit | UNAVAILABLE | No spend limit in current agy input or local databases. | Do not use plan tier as a spend limit. |
| rate_limits.spend_limit.used_percentage | UNAVAILABLE | No spend window. | Omit the object. |
| rate_limits.spend_limit.resets_at | UNAVAILABLE | No spend window. | Omit the object. |
| rate_limits.spend_limit.used_usd | UNAVAILABLE | No spend amount. | Do not use unverified cost data. |
| rate_limits.spend_limit.limit_usd | UNAVAILABLE | No spend limit. | Do not use plan metadata. |
| rate_limits.spend_limit.period | UNAVAILABLE | No spend period. | Omit the object. |
| vim.mode | UNAVAILABLE | No vim state in agy input or local databases. | Omit the field. |
| agent.name | UNAVAILABLE | subagents and executor metadata do not identify the active Claude agent name. | Do not use a subagent description as the agent name. |

Historical quota conversion is valid as a STDIN_MAP only when the old object exists. For each selected gemini-5h, 3p-5h, gemini-weekly, or 3p-weekly window:

~~~text
used_percentage = (1 - remaining_fraction) * 100
resets_at = current_epoch_seconds + reset_in_seconds
~~~

The current adapter implements this map at src/main.rs:213-237. It selects Gemini windows for Gemini model names and third-party windows otherwise.

### Pull requests and worktrees

| Claude field | Class | Source or transform | Caveat |
| --- | --- | --- | --- |
| pr.number | UNAVAILABLE | No local PR or MR metadata. | A remote API call is outside this read-only source set. |
| pr.url | UNAVAILABLE | No local PR or MR metadata. | .git/config has no origin. |
| pr.review_state | UNAVAILABLE | No local review state. | Do not infer state from branch names. |
| pr.kind | UNAVAILABLE | No GitHub or GitLab record. | Omit the object. |
| worktree.name | UNAVAILABLE | No Claude worktree session record. | workspace.git_worktree is a different field. |
| worktree.path | UNAVAILABLE | No Claude worktree session record. | A normal repository path is not a Claude worktree path. |
| worktree.branch | UNAVAILABLE | No Claude worktree session record. | .git/HEAD alone does not prove a Claude worktree session. |
| worktree.original_cwd | UNAVAILABLE | No Claude worktree session record. | Do not copy cwd. |
| worktree.original_branch | UNAVAILABLE | No Claude worktree session record. | Do not copy main. |

## Non-contract fields and unresolved questions

- cost.total_usd appears in the current adapter compatibility path. No current live cost object was observed.
- cost.subagent_usd was not observed in live input, local SQLite, or the verified adapter path.
- No evidence proves whether cost.total_usd includes subagent cost. Treat this as unknown.
- quota and subagents occur in historical captures. Current agy 1.5.16 Gemini input uses rate_limits and omits subagents.
- sandbox.enabled, vcs.type, agent_state, plan_tier, product, cycle_mode, terminal_width, artifact_count, and task_count are agy fields. They are outside the Claude contract.
- The observed email field is outside the Claude contract. Its value is intentionally excluded from this report.
- COLUMNS can be supplied by the current adapter. LINES has no verified source in agy or the adapter.

The safe parity rule is simple. Copy direct fields. Apply only the listed stdin transforms. Use local derivation for API duration and Git metadata with the stated caveats. Omit every unavailable field instead of fabricating a value.

