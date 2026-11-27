# Live Streaming Signals in the Conversation Database

## Scope

This document records what the `agy 1.5.14` conversation database shows while a planner response (`step_type = 15`) streams.
The data comes from a 20 ms read-only poll of one live session (5 live turns) and from 13,522 completed planner rows in local conversation databases.
No message text was read or stored.

## Row Lifecycle (5 Live Turns)

| Turn | `viewable_at - created_at` | First row seen - `created_at` | Final stream time | Final speed |
| --- | ---: | ---: | ---: | ---: |
| A | 3,828 ms | 3,852 ms | 6,203 ms | 110 tok/s |
| B | 3,393 ms | 3,399 ms | 23,893 ms | 100 tok/s |
| C | 4,282 ms | 4,292 ms | 6,981 ms | 131 tok/s |
| D | 3,704 ms | 3,729 ms | — | 110 tok/s |
| E | 3,969 ms | 3,979 ms | — | — |

1. The planner row does not exist before the first token. `agy` writes the row 6 ms to 25 ms after `viewable_at`.
2. The wait before the first token is not visible in `steps`. The previous completed row stays the latest planner row.
3. The first written row has `status = 8`. Its `metadata` contains `f1 created_at` and `f6 viewable_at`. The exact TTFT is known from the first write.
4. During `status = 8`, `metadata` has no `f7`, `f9`, or `f32`.
5. At `status = 3`, `metadata` adds `f7 finished_generating_at`, `f8 completed_at`, `f9 model_usage`, and `f32` (equal to `f7`).
6. No planner row used `status = 2`. Planner rows use `status = 8` (streaming) and `status = 3` (done).

## Text Growth During Streaming

- `step_payload.f20` (`CortexStepPlannerResponse`) text fields grow on about 50 ms flushes: `f1 response`, `f8 modified_response`, `f3 thinking`, `f16 raw_thinking`.
- Growth comes in bursts. Gaps of 2 s to 5 s with no new text occur inside one turn.
- `f7 tool_calls` stays empty during streaming. Tool call arguments appear only at `status = 3`.
- Field numbers come from the `CortexStepPlannerResponse` descriptor in the `agy` binary.

## Visible Text Compared With Real Output Tokens (13,522 Completed Rows)

Units: ASCII bytes plus 4 for each non-ASCII UTF-8 lead byte, over the four text fields above.

| Measure | Value |
| --- | ---: |
| Median `output_tokens / units` | 1.073 |
| 10th percentile ratio | about 0.2 |
| 90th percentile ratio | about 2.5 to 7.4 (by model) |
| Error with one fixed ratio (median / 90th percentile) | 50.3% / 374.0% |
| Error with the median ratio of the previous 5 turns in the session (median / 90th percentile) | 57.4% / 405.6% |

Many output tokens never appear as visible text during streaming (tool call arguments, hidden reasoning).

## Replay of Live Estimates

The replay uses `estimate = ratio × units / (now - viewable_at)`, with the ratio from the previous 5 completed turns, for samples at least 500 ms after `viewable_at`.

| Turn | Final speed | Live estimate min | Live estimate median | Live estimate max |
| --- | ---: | ---: | ---: | ---: |
| A | 110 tok/s | 2 | 73 | 176 |
| B | 100 tok/s | 9 | 79 | 114 |
| C | 131 tok/s | 11 | 48 | 123 |
| D | 110 tok/s | 14 | 141 | 246 |

## Recent Measured Speed as the Live Value (`agent-speed` §6.2)

`agent-speed` does not estimate from streamed text.
For a generating agent, it uses `recentSpeed = Σ output / Σ duration_seconds` over up to 3 measured responses that ended in the last 10 minutes.
It shows no estimate when no such response exists, and drops the estimate when the source wrote nothing for more than 300 s.
`ccline` shows the last finished request's speed during a turn and has no in-flight estimate.

Replay over the same corpus: each completed turn compared with the recent speed of up to 3 earlier measured turns in the same session within 10 minutes.

| Measure | Value |
| --- | ---: |
| Turns with an estimate | 13,712 |
| Turns with no estimate (first turn of a session) | 370 |
| Turns with no estimate (no measured turn in 10 min) | 493 |
| Error median / 75th / 90th percentile | 33.8% / 70.1% / 98.9% |
| Share within 25% / 50% | 40.3% / 63.2% |

## Conclusions

1. Live TTFT before the first token cannot come from the database.
2. The exact TTFT is available from the first `status = 8` write.
3. A live speed estimate from visible text moves between 2 and 246 tok/s for turns with a final speed of 100 to 131 tok/s, with a 50% to 57% median error.
4. The recent measured speed has a 33.8% median error and stays constant during a turn. It needs no `step_payload` read.
