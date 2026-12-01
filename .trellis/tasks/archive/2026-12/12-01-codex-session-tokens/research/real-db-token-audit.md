# Real agy token audit

Date: December 1, 2026, Asia/Shanghai.

## Findings

The evidence supports separate uncached input and cached input counters for the sampled Gemini and Claude models.
Use `f2 + f5` for their combined input.
The current `f2 + cached` formula does not show cache double-counting.

The output formula is correct for every observed top-level usage row.
All 43,205 rows satisfy `f3 = f9 + f10`.

The main omissions come from row selection.
The current reader excludes cleared, canceled, and error planner usage.
It also discards all checkpoint usage.
Another checkpoint usage path exists at `metadata.f28.f2`.
There are 124 token-bearing checkpoints with that path but no top-level `metadata.f9`.

For the requested session, the current `used` calculation gives **12,890,923** tokens.
All recorded top-level usage gives **13,474,779** uncached-input-plus-output tokens.
Including cached input gives **257,295,415** tokens across those recorded rows.
These measures answer different questions.

## Scope and method

The main scan ran from 2026-11-30T20:13:39.183590+00:00 to 2026-11-30T20:13:47.051925+00:00.
It covered 818 conversation databases and 132,645 steps.
The scan found 43,205 nonempty top-level usage messages across 15 model IDs.
It found no database-open errors or protobuf decode errors.

Every SQLite connection used `sqlite3.connect(path.as_uri() + '?mode=ro', uri=True)`.
Each database scan used a read transaction.
The scan read live WAL data.
It did not use an immutable connection that could omit a live WAL.

The decoder examined every wire field.
It supported varint, fixed64, length-delimited, and fixed32 fields.
It imposed neither the application metadata-size limit nor the token-value limit.
Missing numeric protobuf fields used zero.

The databases remained active.
An earlier inventory had 816 files.
The main scan had 818.
Each database had its own snapshot.
The five detailed sessions below did not form one global atomic snapshot.
Later checks examined alternate usage paths, response IDs, schemas, and native JSONL logs.

No repository, Git, database, configuration, or binary changes formed part of this audit.
This report is the only requested file output.

## 1. Complete top-level usage field inventory

This table covers fields 1 through 20 inside `steps.metadata.f9`.
Counts show explicit wire occurrences.
An absent numeric field has its protobuf default value.

| Field | Wire type | Occurrences | Observed content |
| --- | --- | --- | --- |
| 1 | 0, varint | 43,205 | Model enum. Matches gen_metadata model IDs. |
| 2 | 0, varint | 43,202 | Input tokens. |
| 3 | 0, varint | 43,196 | Output tokens. |
| 4 | — | 0 | Absent. No observed cache-write counter. |
| 5 | 0, varint | 39,644 | Cached input tokens. |
| 6 | 0, varint | 43,205 | Small numeric code. Values 3, 24, and 26. |
| 7 | 2, length-delimited | 43,204 | Opaque identifier bytes. |
| 8 | 2, length-delimited | 43,205 | Length-delimited metadata. Example: sessionID key/value. |
| 9 | 0, varint | 41,568 | Thinking output tokens. |
| 10 | 0, varint | 43,106 | Response output tokens. |
| 11 | 2, length-delimited | 43,204 | Opaque response identifier. |
| 12 | 2, length-delimited | 23,869 | Additional identifier bytes. |
| 13 | — | 0 | Absent. |
| 14 | — | 0 | Absent. |
| 15 | — | 0 | Absent. |
| 16 | — | 0 | Absent. |
| 17 | — | 0 | Absent. |
| 18 | — | 0 | Absent. |
| 19 | — | 0 | Absent. |
| 20 | — | 0 | Absent. |

No usage fields above 20 occurred.
No separate `thoughts_tokens`, `total_tokens`, or `tool_use_prompt_tokens` field occurred in this path.
The known thinking counter is field 9.
The scan cannot assign a native schema name to field 6.
Its three small values do not establish another token count.

The application currently reads only token fields 2, 3, 5, 9, and 10.
That selection covers every token counter observed in this top-level message.
Field 4 remained absent across Gemini and Claude records.

No step metadata contained multiple top-level field-9 messages.
The count of repeated top-level usage messages was zero.

## 2. Input semantics and correct generation links

A step index and a generation index are different values.
Use this link:

```text
steps.idx
  -> steps.metadata.f20.f3
  -> gen_metadata.idx
  -> data.f1.f9.f10.f1
```

The last path holds `estimated_tokens_used`.
When `f20.f3` is absent, its generation index is zero.
An equality join on `steps.idx = gen_metadata.idx` can return unrelated generations.

The native response model and display name occur at `gen_metadata.data.f1.f19` and `f1.f21`.
The generation usage vector occurs at `gen_metadata.data.f1.f4`.

### Detailed session keys

| Key | Conversation ID | Observed models |
| --- | --- | --- |
| A | `b13c73f9-1a49-4186-a8d0-221d1644abd7` | Gemini 4 Carbon (High), Gemini 4 Neon (XHigh) |
| B | `8d195aaf-f899-4811-8974-f531de1e2a1b` | Claude Opus 5.5 (High), Gemini 4 Neon (XHigh) |
| C | `d647ea8d-665a-40e6-88ef-19b599628f8f` | Gemini 4 Argon (High), Gemini 4 Carbon (High), Gemini 4 Neon (XHigh) |
| D | `92fbb9f0-d858-4f6d-a1c4-96d12a0c9b27` | Gemini 4 Hydrogen (XHigh) |
| E | `83e3d57e-55d3-44e0-9e10-82f70de94859` | Claude Opus 5.5 (High), Claude Sonnet 5.5 (High), Gemini 4 Carbon (High), Gemini 4 Neon (XHigh) |

### Exact per-turn evidence

The following rows use the generation reference.
Rows within each group are consecutive token-bearing planner responses.
`E` means the context estimate.
`Delta` means `E - (f2 + f5)`.

| Session | Step idx | Gen idx | f2 | f5 | f2 + f5 | E | Delta |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 2824 | 883 | 26,983 | 0 | 26,983 | 32,660 | 5,677 |
| A | 2827 | 884 | 4,843 | 26,984 | 31,827 | 37,100 | 5,273 |
| A | 2830 | 885 | 2,549 | 31,825 | 34,374 | 39,468 | 5,094 |
| A | 2833 | 886 | 7,117 | 34,372 | 41,489 | 46,173 | 4,684 |
| B | 4 | 0 | 21,727 | 8,936 | 30,663 | 27,692 | -2,971 |
| B | 6 | 1 | 7,576 | 25,472 | 33,048 | 29,415 | -3,633 |
| B | 9 | 2 | 2,798 | 31,105 | 33,903 | 30,100 | -3,803 |
| B | 11 | 3 | 5,629 | 33,330 | 38,959 | 33,741 | -5,218 |
| C | 2015 | 755 | 18,971 | 46,581 | 65,552 | 68,682 | 3,130 |
| C | 2017 | 756 | 13,535 | 65,553 | 79,088 | 81,935 | 2,847 |
| C | 2019 | 757 | 16,050 | 79,089 | 95,139 | 97,635 | 2,496 |
| C | 2021 | 758 | 7,177 | 95,140 | 102,317 | 104,802 | 2,485 |
| D | 11 | 2 | 40,065 | 68,255 | 108,320 | 98,518 | -9,802 |
| D | 16 | 3 | 15,334 | 108,321 | 123,655 | 110,361 | -13,294 |
| D | 21 | 4 | 6,110 | 123,656 | 129,766 | 116,904 | -12,862 |
| D | 25 | 5 | 10,148 | 129,427 | 139,575 | 125,959 | -13,616 |
| E | 688 | 194 | 26,641 | 7,932 | 34,573 | 30,016 | -4,557 |
| E | 691 | 195 | 1,946 | 34,253 | 36,199 | 31,290 | -4,909 |
| E | 693 | 196 | 745 | 36,197 | 36,942 | 31,932 | -5,010 |
| E | 696 | 197 | 826 | 36,657 | 37,483 | 32,364 | -5,119 |

In session A, step 2827 has only 4,843 uncached tokens and 26,984 cached tokens.
Its combined input is 31,827.
The estimate is 37,100.
The next steps retain the large cached prefix while `f2` remains small.

In session B, Claude step 6 has `f2=7,576` and `f5=25,472`.
The next step has `f2=2,798` and `f5=31,105`.
Those cache values exceed the supposed total if `f2` included cached tokens.

Across all top-level usage records, 39,644 have cached input.
Of those, 39,175 have `f5 > f2`.
That is 98.8170% of cached rows.
This strongly supports separate counters.

The context estimate is approximate.
None of the paired detailed-session estimates exactly equaled `f2` or `f2 + f5`.
Some Claude estimates were closer to `f2`, especially when the cached prefix was small.
That distance comparison alone cannot prove token semantics.
The counter bounds, prefix continuity, generation usage, and native logs provide the stronger combined evidence.

| Session | Matched DONE planners | Identical generation usage vectors | Cached pairs | E closer to f2 + f5 | E closer to f2 |
| --- | --- | --- | --- | --- | --- |
| A | 882 | 882 | 847 | 847 | 0 |
| B | 252 | 252 | 237 | 227 | 10 |
| C | 314 | 314 | 311 | 311 | 0 |
| D | 120 | 120 | 116 | 116 | 0 |
| E | 628 | 628 | 538 | 533 | 5 |

Every matched DONE planner had the same five token values in step usage and generation usage.

## 3. Output arithmetic across all model IDs

Counts include all statuses and all step types with top-level usage.
The two equality columns overlap when thinking is zero.

| Model ID | Native display name | Rows | f3 = thinking + response | f3 = response | Thinking > 0 | f5 > f2 |
| --- | --- | --- | --- | --- | --- | --- |
| 1026 | Name not resolved | 20 | 20 (100%) | 20 | 0 | 15 |
| 1198 | Name not resolved | 6 | 6 (100%) | 0 | 6 | 4 |
| 1318 | Name not resolved | 1 | 1 (100%) | 0 | 1 | 0 |
| 1401 | Name not resolved | 107 | 107 (100%) | 107 | 0 | 98 |
| 1402 | Claude Opus 5.5 (High) | 661 | 661 (100%) | 661 | 0 | 603 |
| 1404 | Name not resolved | 35 | 35 (100%) | 35 | 0 | 28 |
| 1405 | Claude Sonnet 5.5 (High) | 795 | 795 (100%) | 794 | 1 | 728 |
| 1417 | Gemini 4 Argon (High) | 11,219 | 11,219 (100%) | 6 | 11,213 | 10,176 |
| 1418 | Name not resolved | 2 | 2 (100%) | 1 | 1 | 1 |
| 1427 | Gemini 4 Carbon (High) | 11,874 | 11,874 (100%) | 11 | 11,863 | 10,889 |
| 1525 | Name not resolved | 25 | 25 (100%) | 0 | 25 | 16 |
| 1530 | Gemini 4 Hydrogen (High) | 9,588 | 9,588 (100%) | 1 | 9,587 | 8,413 |
| 1531 | Gemini 4 Hydrogen (XHigh) | 2,306 | 2,306 (100%) | 1 | 2,305 | 2,163 |
| 1534 | Name not resolved | 45 | 45 (100%) | 0 | 45 | 10 |
| 1535 | Gemini 4 Neon (XHigh) | 6,521 | 6,521 (100%) | 0 | 6,521 | 6,031 |

Exact aggregate results:

- `f3 = f9 + f10`: 43,205 of 43,205 rows, 100%.
- `f3 = f10`: 1,637 of 43,205 rows, 3.7889%.
- Thinking is zero in all 1,637 response-only equality cases.
- `f3 = f10` with positive thinking: zero rows, 0%.
- `f3 = 0` with positive thinking or response: zero rows, 0%.
- Nonzero `f3` that differs from thinking plus response: zero rows, 0%.

One usage row has no token values.
The remaining 43,204 rows contain nonzero tokens.

The application rule is:

```text
effective_output = f3, if f3 > 0
effective_output = f9 + f10, otherwise
```

That rule loses no output in the observed data.
For example, session A step 2833 has `411 = 367 + 44`.
A Claude checkpoint in `dc043ffb-3928-464a-aa17-171fe1456911`, step 407, has `5,500 = 2,381 + 3,119`.
Thus, the output equality also covers the observed Claude record with positive thinking.

## 4. Every top-level usage combination and omitted tokens

The following table covers every observed `(step_type, status)` combination with nonempty top-level `f9`.

| Step type | Status | Rows | f2 | f5 | f3 / effective output | f2 + f5 + output |
| --- | --- | --- | --- | --- | --- | --- |
| 15 | 3 | 36,065 | 618,372,253 | 6,672,103,057 | 52,334,291 | 7,342,809,601 |
| 15 | 5 | 6,886 | 147,366,511 | 1,364,489,103 | 11,001,139 | 1,522,856,753 |
| 15 | 6 | 23 | 165,449 | 6,627,765 | 100,111 | 6,893,325 |
| 15 | 7 | 21 | 295,535 | 4,120,615 | 44,033 | 4,460,183 |
| 23 | 3 | 169 | 6,269,477 | 68,291,746 | 1,097,800 | 75,659,023 |
| 23 | 5 | 41 | 1,925,897 | 17,495,409 | 276,652 | 19,697,958 |

Status names follow the native status mapping: 3 DONE, 5 CLEARED, 6 CANCELED, and 7 ERROR.
The native JSONL labels step type 23 as CHECKPOINT.
Step type 15 is PLANNER_RESPONSE.

Planner rows outside statuses 3 and 8 contain **1,534,210,261** input-plus-cache-plus-output tokens.
Their uncached-input-plus-output total is **158,972,778**.
The raw planner row count is 6,930.

Non-planner rows with top-level usage contain **95,356,981** input-plus-cache-plus-output tokens.
They comprise 210 checkpoints.
No other step type had a top-level usage message.
This result does not establish zero usage for separate subagent databases or unrecorded service calls.

The SQL retains checkpoint indices but supplies NULL metadata.
The accumulator uses each checkpoint to reset cache-prefix state.
It returns before it counts checkpoint usage.

Additional exclusion checks:

| Check | Result |
| --- | --- |
| Selected planner metadata larger than 1,048,576 bytes | 0 rows |
| Any tracked token value above 10,000,000 | 0 rows |
| Fallback effective output above 10,000,000 | 0 rows |
| DONE usage with f2=0, f5=0, f3>0 | 0 rows |
| Multiple top-level f9 messages in one step | 0 rows |
| Protobuf decode failures | 0 rows |

The largest observed individual token values were 647,352 input, 656,010 cached, 115,461 output, 48,155 thinking, and 112,361 response.
The size and token-value guards caused no observed loss.
Row selection did cause loss.

## 5. Another usage path: checkpoint metadata.f28.f2

A separate scan found 336 metadata messages with field 28.
Of these, 334 contained nonzero usage at `metadata.f28.f2`.

| Checkpoint status | Top-level f9 present | Rows | Nested f2 | Nested f5 | Nested output | Nested thinking | Nested response | Input + cache + output |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 3 | Yes | 169 | 6,269,477 | 68,291,746 | 1,097,800 | 93,041 | 1,004,759 | 75,659,023 |
| 5 | Yes | 41 | 1,925,897 | 17,495,409 | 276,652 | 16,118 | 260,534 | 19,697,958 |
| 3 | No | 66 | 3,069,691 | 12,477,375 | 270,006 | 18,705 | 251,301 | 15,817,072 |
| 5 | No | 58 | 2,097,350 | 12,664,648 | 243,294 | 13,364 | 229,930 | 15,005,292 |

For all 210 records with both paths, the five token counters match exactly.
Their response identifiers also match.
Count either representation once.

For 124 records, top-level `f9` is absent.
Their nested usage adds:

- Input: **5,167,041**.
- Cached input: **25,142,023**.
- Output: **513,300**.
- Thinking: **32,069**.
- Response: **481,231**.
- Uncached input plus output: **5,680,341**.
- Input plus cached input plus output: **30,822,364**.

Their response identifiers do not match any top-level usage identifier in the later scan.
These rows need an alternate-path read if the metric includes checkpoint work.

Examples without top-level usage:

| Conversation | Step | Status | Nested input | Nested cached | Nested output |
| --- | --- | --- | --- | --- | --- |
| `6544bec2-df47-4d97-9152-4543769b79fa` | 55 | 3 | 27,267 | 92,835 | 2,834 |
| `6544bec2-df47-4d97-9152-4543769b79fa` | 117 | 3 | 5,520 | 122,772 | 4,624 |
| `a012922a-6776-48b7-878a-0234b76e4eb8` | 88 | 5 | 37,414 | 229,667 | 5,498 |
| `a012922a-6776-48b7-878a-0234b76e4eb8` | 200 | 5 | 8,481 | 234,030 | 3,781 |

All 334 nested usage messages also satisfy `output = thinking + response`.

The requested session has five such checkpoints.
Each already has an identical top-level usage message.
The alternate path therefore adds no further tokens to its all-recorded-row sum.

## 6. Exact sums for the requested session and four other sessions

These sums first apply the current token-counting selection: `step_type=15, status=3`.
Status 8 had no top-level usage in the main scan.
All guards pass for these rows.

| Session | Rows | Sum f2 | Sum f5 | Sum f3 | Sum thinking f9 | Sum response f10 | Sum effective output |
| --- | --- | --- | --- | --- | --- | --- | --- |
| A | 882 | 11,909,601 | 241,310,337 | 981,322 | 493,147 | 488,175 | 981,322 |
| B | 252 | 5,950,016 | 49,885,437 | 322,565 | 100,611 | 221,954 | 322,565 |
| C | 314 | 1,574,456 | 74,743,523 | 304,493 | 137,787 | 166,706 | 304,493 |
| D | 120 | 1,141,474 | 34,983,731 | 376,748 | 139,413 | 237,335 | 376,748 |
| E | 628 | 22,409,549 | 136,192,495 | 843,073 | 419,862 | 423,211 | 843,073 |

| Session | f2 + effective output: current used | f2 + f5 + effective output | f2 + f9 + f10 |
| --- | --- | --- | --- |
| A | 12,890,923 | 254,201,260 | 12,890,923 |
| B | 6,272,581 | 56,158,018 | 6,272,581 |
| C | 1,878,949 | 76,622,472 | 1,878,949 |
| D | 1,518,222 | 36,501,953 | 1,518,222 |
| E | 23,252,622 | 159,445,117 | 23,252,622 |

The next table includes every recorded top-level usage row.
It includes cleared, canceled, error, and checkpoint usage.

| Session | All usage rows | f2 | f5 | f3 / effective output | Thinking f9 | Response f10 | f2 + output | f2 + f5 + output |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| A | 888 | 12,455,339 | 243,820,636 | 1,019,440 | 498,800 | 520,640 | 13,474,779 | 257,295,415 |
| B | 253 | 5,952,316 | 50,304,098 | 328,214 | 101,333 | 226,881 | 6,280,530 | 56,584,628 |
| C | 1059 | 9,769,554 | 287,237,971 | 1,167,967 | 543,507 | 624,460 | 10,937,521 | 298,175,492 |
| D | 121 | 1,151,144 | 35,487,896 | 385,342 | 139,492 | 245,850 | 1,536,486 | 37,024,382 |
| E | 635 | 22,449,339 | 139,271,577 | 866,940 | 421,747 | 445,193 | 23,316,279 | 162,587,856 |

For every session above, `sum(f2 + f9 + f10)` equals `sum(f2 + effective_output)`.
The table supplies both operands for that exact identity.

Session A contains 882 DONE planners, one ERROR planner, and five DONE checkpoints.
The current reader omits:

| Source | Rows | Input | Cached | Output | Input + output | Input + cached + output |
| --- | --- | --- | --- | --- | --- | --- |
| PLANNER_RESPONSE / ERROR | 1 | 4,652 | 472,566 | 5,767 | 10,419 | 482,985 |
| CHECKPOINT / DONE | 5 | 541,086 | 2,037,733 | 32,351 | 573,437 | 2,611,170 |

The omitted uncached-input-plus-output sum is **583,856**.
The omitted input-plus-cache-plus-output sum is **3,094,155**.

## 7. Native log and schema cross-checks

Native transcript source:

```text
~/.gemini/antigravity-cli/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl
```

The log records `input_tokens`, `cache_read_tokens`, and `output_tokens`.
For matched records, these equal top-level usage fields 2, 5, and 3.

| Session | Top-level usage rows | Rows present in native log | Exact token-vector matches |
| --- | --- | --- | --- |
| A | 888 | 888 | 888 |
| B | 253 | 253 | 253 |
| C | 1059 | 1057 | 1057 |
| D | 121 | 121 | 121 |
| E | 635 | 329 | 329 |

Session A has exact native-log matches for all 888 recorded usage rows.
The log reproduces both its planner totals and its checkpoint totals.
It has no separate numeric session cost or total-token field.

Session C shows why a current-status filter cannot measure lifetime usage.
Its SQLite database has 736 CLEARED planner rows with usage.
The native log still labels 1,047 matched planner records DONE.
Their tokens match SQLite exactly.
The log preserves original completion states after SQLite clears history.

Session E's log contains only 329 of its 635 current top-level usage records.
The available log cannot verify the other 306 records.
The SQLite and generation metadata remain the evidence for those rows.

All 818 conversation databases had the same seven tables:

```text
trajectory_meta
steps
gen_metadata
executor_metadata
parent_references
trajectory_metadata_blob
battle_mode_infos
```

There is no `conversations` table in those files.
The SQL columns contain no session total-token or currency-cost field.
The generation usage is per generation.
The context-window estimate is a current-context estimate.

The separate `~/.gemini/antigravity-cli/conversation_summaries.db` also used a read-only connection.
Its `conversation_summaries` columns have IDs, state, timestamps, text, relationships, and `raw_summary`.
There is no named total-token or cost column.
The FTS and parent tables supply no such named field.

Opaque protobuf blobs can contain fields without readable schema names.
This audit found no authoritative session-wide cost or total counter to cross-check.
It did not establish the absence of every possible total inside opaque blobs.

## 8. Duplicate responses and accounting decisions

A later scan found 1,423 response identifiers that occurred in more than one database.
Those identifiers covered 2,875 recorded rows.
It found no repeated identifier within one database.

For example, conversations `39363750-7dd0-4297-ba08-c314b74f75b9` and `78ef221a-79e7-47e7-bb31-7c62893b210e` share a response.
Both step-2 records have `[input, cached, output, thinking, response] = [13240, 0, 568, 373, 195]`.

The raw cross-database sums in this report are record inventories.
They are not unique billed-request totals.
A future account-wide total must deduplicate copied response identifiers.
A lifetime session total must define how forks and copied history belong to a session.

For session A, the evidence supports these immediate accounting choices:

1. Keep uncached input as `f2`.
2. Keep combined input as `f2 + f5`.
3. Keep the existing effective-output rule.
4. Include recorded error and checkpoint usage when the measure covers all recorded session work.
5. Read `metadata.f28.f2` when checkpoint `metadata.f9` is absent.
6. Count duplicate top-level and nested checkpoint usage once.
7. Give `used` a clear meaning: uncached input plus output, or all input plus output.

## Source locations and reproducible checks

The audit read the current source without building or changing it.

- `src/db.rs:112`: step metadata decoder.
- `src/db.rs:358`: planner-status filter, metadata guard, and checkpoint NULL metadata.
- `src/metrics.rs:55`: checkpoint early return.
- `src/metrics.rs:77`: individual token-value guard.
- `src/metrics.rs:109`: effective-output rule.
- `src/metrics.rs:138`: combined input calculation.
- `src/main.rs:501`: current session `used` calculation.

To reproduce the row scope, use a read-only SQLite connection and this query:

```sql
SELECT idx, step_type, status, metadata
FROM steps
ORDER BY idx;
```

Decode every top-level field before selecting usage.
For each usage message, retain every field ID and wire type.
Use the final numeric value for repeated scalar fields.
Compare the five counters and generation references.
Then examine `metadata.f28.f2` for checkpoint usage.

To reproduce the size check:

```sql
SELECT count(*)
FROM steps
WHERE step_type = 15
  AND status IN (3, 8)
  AND length(metadata) > 1048576;
```

To reproduce generation pairs, decode `metadata.f20.f3` and use its zero default.
Fetch `gen_metadata.data` by that generation index.
Read its usage at `f1.f4` and context estimate at `f1.f9.f10.f1`.
Do not join the two table indices directly.

