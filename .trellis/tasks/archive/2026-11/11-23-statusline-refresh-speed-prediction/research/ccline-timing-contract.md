# `ccline v2.0.1` Timing Contract

## Scope

This document records the `ccline v2.0.1` rules that `agy-ccline` must match for `timing.ttft` and `timing.tps`.

## Bridge Fields (`src/state/bridge.rs`)

- `Turn.ttft_ms` is `Option<u64>`. `Turn.tps` is `Option<f64>`.
- A string in `tps` fails `serde_json::from_str::<Bridge>`, and `ccline` drops the whole bridge file.
- `ccline` uses a bridge only when `v == 1`, `session` matches or is absent, and `now_ms - updated_at <= 21_600_000`.
- `ccline` deletes bridge files older than 7 days, at most once a day.

## Display (`src/metrics/live.rs`)

- `timing.ttft` shows `{:.1}s` below 10,000 ms, else a duration.
- `timing.tps` shows `{tps:.0}` with the templates `{tps} tok/s`, `{tps}/s`, and `{tps}`. Values `<= 0.0` do not show.

## Speed Rule (`mod/cometix/hooks/ccline.ts`)

- `MIN_STREAM_MS = 100`.
- When `output_tokens > 0` and the stream time is at least 100 ms, `tps = output_tokens * 1000 / stream_ms`.
- When `output_tokens > 0` and the stream time is under 100 ms, the previous `tps` stays.
- When `output_tokens == 0`, `tps` is absent.
- `ccline` has no in-flight estimate. It shows the last finished request during a turn.

## Related Specs

- `.trellis/spec/engineering/data-contracts.md`
- `.trellis/spec/engineering/testing.md`
