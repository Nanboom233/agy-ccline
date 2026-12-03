//! Session token, cache, API duration, turn timing, and model-cost calculations.
use crate::db::{Step, StepKind};
use std::collections::VecDeque;

/// Latency, throughput, and completion facts for the latest measured turn.
pub(crate) struct TurnMetrics {
    /// Time from step creation to first viewable output in milliseconds.
    pub(crate) ttft_ms: u64,
    /// Output tokens per second when a reliable measurement exists.
    pub(crate) tps: Option<f64>,
    /// `(duration_ms, output_tokens, ended_at_ms)` for a completed turn.
    pub(crate) completed: Option<(u64, u64, i64)>,
}

/// Cumulative token, cache, cost input, and timing facts for one session.
#[derive(Default)]
pub(crate) struct SessionMetrics {
    /// Count of valid completed planner requests.
    pub(crate) requests: u64,
    /// Cumulative uncached input tokens.
    pub(crate) uncached_input: u64,
    /// Cumulative cached input tokens.
    pub(crate) cached_input: u64,
    /// Cumulative uncached input plus output tokens.
    pub(crate) session_used: u64,
    /// Count of detected cache misses.
    pub(crate) misses: u64,
    /// `(miss_unix_sec, lost_prefix_tokens, caused_by_latest_completed)`.
    pub(crate) last_miss: Option<(i64, u64, bool)>,
    /// Latest measured turn facts.
    pub(crate) turn: Option<TurnMetrics>,
    /// Cumulative effective output tokens across valid completed steps.
    pub(crate) total_output: u64,
    /// `[input, effective output, cached]` tokens from the latest valid completed step.
    pub(crate) latest_usage: Option<[u64; 3]>,
    /// `[first_ms, last_ms]` across valid completed steps, using finished then created timestamps.
    pub(crate) step_time_bounds: Option<[i64; 2]>,
    /// Total created-to-finished milliseconds across completed planner rows before token filtering.
    pub(crate) total_api_duration_ms: u64,
    /// Count of expected cache rebuilds after checkpoint boundaries.
    pub(crate) expected_rebuilds: u64,
}

/// USD prices per one million `[input, output, cache_creation, cache_read]` tokens.
type RateQuad = [f64; 4];

/// Official paid-tier rates for one recognized model family.
#[derive(Clone, Copy)]
pub(crate) struct OfficialModelRate(RateQuad);

impl OfficialModelRate {
    /// Estimates the USD cost of one `[input, output, cache_creation, cache_read]` usage quad.
    pub(crate) fn cost_usd(self, usage: [u64; 4]) -> f64 {
        usage
            .iter()
            .zip(self.0)
            .map(|(tokens, rate)| *tokens as f64 * rate)
            .sum::<f64>()
            / 1_000_000.0
    }
}

/// One official model pricing row.
type ModelRateRow = (&'static [&'static str], RateQuad);

/// Official model pricing rows in first-match specificity order.
const MODEL_RATES: &[ModelRateRow] = &[
    (&["gemini", "4", "carbon"], [4.0, 20.0, 0.0, 0.20]),
    (&["gemini", "4", "argon"], [4.0, 20.0, 0.0, 0.20]),
    (&["gemini", "4", "neon"], [3.0, 15.0, 0.0, 0.15]),
    (&["gemini", "4", "hydrogen"], [1.5, 7.5, 0.0, 0.075]),
    (&["gemini", "3", "8", "flash"], [0.75, 3.75, 0.0, 0.075]),
    (&["claude", "opus", "5", "5"], [4.0, 20.0, 5.0, 0.20]),
    (&["claude", "sonnet", "5", "5"], [2.0, 10.0, 2.5, 0.10]),
];

/// Resolves the first official rate matched by model ID or display name.
pub(crate) fn resolve_official_model_rate(
    model_id: Option<&str>,
    model_display: Option<&str>,
) -> Option<OfficialModelRate> {
    [model_id, model_display]
        .into_iter()
        .flatten()
        .find_map(|model| {
            let mut tokens = [""; 16];
            let mut token_count = 0;
            for token in model
                .split(|character: char| !character.is_ascii_alphanumeric())
                .filter(|token| !token.is_empty())
            {
                if token_count == tokens.len() {
                    break;
                }
                tokens[token_count] = token;
                token_count += 1;
            }
            let tokens = &tokens[..token_count];
            MODEL_RATES.iter().find_map(|(pattern, rates)| {
                tokens
                    .windows(pattern.len())
                    .any(|window| {
                        window
                            .iter()
                            .zip(*pattern)
                            .all(|(token, pattern_token)| token.eq_ignore_ascii_case(pattern_token))
                    })
                    .then_some(OfficialModelRate(*rates))
            })
        })
}

/// Accumulates decoded session steps in one pass.
pub(crate) struct MetricsAccumulator {
    metrics: SessionMetrics,
    modified_ms: i64,
    now_ms: i64,
    /// `(total_input, cached_input)`.
    previous_turn: Option<(u64, u64)>,
    /// `(output_tokens, stream_ms)`, oldest first.
    measured: VecDeque<(u64, u64)>,
    pending_rebuild: bool,
}

impl MetricsAccumulator {
    /// Creates an accumulator anchored to database modification and current times.
    pub(crate) fn new(modified_ms: i64, now_ms: i64) -> Self {
        Self {
            metrics: SessionMetrics::default(),
            modified_ms,
            now_ms,
            previous_turn: None,
            measured: VecDeque::new(),
            pending_rebuild: false,
        }
    }

    /// Folds one decoded step into session and turn metrics.
    pub(crate) fn fold(&mut self, step: Step) {
        let now_ms = self.now_ms;
        let metrics = &mut self.metrics;
        if matches!(step.kind, StepKind::Checkpoint) {
            self.previous_turn = None;
            self.pending_rebuild = true;
        }
        let Some(metadata) = step.metadata else {
            return;
        };
        let [created, viewable, finished] = metadata.timestamps_ms;
        if matches!(step.kind, StepKind::Done) {
            if let (Some(created_ms), Some(finished_ms)) = (created, finished) {
                if created_ms <= finished_ms {
                    metrics.total_api_duration_ms = metrics
                        .total_api_duration_ms
                        .saturating_add(finished_ms.abs_diff(created_ms));
                }
            }
        }
        if matches!(step.kind, StepKind::Running) {
            metrics.turn = match (created, viewable) {
                (Some(created), Some(viewable)) if created <= viewable => {
                    let tps = if now_ms.saturating_sub(self.modified_ms) <= 300_000 {
                        let (tokens, duration): (u64, u64) = self.measured.iter().copied().fold(
                            (0, 0),
                            |(tokens, duration), (output, stream)| {
                                (
                                    tokens.saturating_add(output),
                                    duration.saturating_add(stream),
                                )
                            },
                        );
                        (duration > 0).then(|| tokens as f64 * 1000.0 / duration as f64)
                    } else {
                        None
                    };
                    Some(TurnMetrics {
                        ttft_ms: viewable.abs_diff(created),
                        tps,
                        completed: None,
                    })
                }
                _ => None,
            };
            return;
        }
        let [input_tokens, output_tokens, cached_tokens, thinking, response] = metadata.usage;
        let effective_output = if output_tokens > 0 {
            output_tokens
        } else {
            thinking.saturating_add(response)
        };
        if metadata.usage.into_iter().any(|tokens| tokens > 10_000_000)
            || effective_output > 10_000_000
        {
            return;
        }
        metrics.session_used = metrics
            .session_used
            .saturating_add(input_tokens)
            .saturating_add(effective_output);
        if !matches!(step.kind, StepKind::Done) {
            return;
        }
        if let (Some(created), Some(viewable), Some(finished)) = (created, viewable, finished) {
            if created <= viewable && viewable < finished {
                let stream_ms = finished.abs_diff(viewable);
                let tps = if effective_output > 0 && stream_ms >= 100 {
                    if now_ms.saturating_sub(finished) <= 600_000 {
                        self.measured.push_back((effective_output, stream_ms));
                        if self.measured.len() > 3 {
                            self.measured.pop_front();
                        }
                    }
                    Some(effective_output as f64 * 1000.0 / stream_ms as f64)
                } else {
                    None
                };
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps,
                    completed: Some((finished.abs_diff(created), effective_output, finished)),
                });
            }
        }
        let total_tokens = input_tokens.saturating_add(cached_tokens);
        if total_tokens == 0 {
            return;
        }
        if self.pending_rebuild {
            self.pending_rebuild = false;
            metrics.expected_rebuilds = metrics.expected_rebuilds.saturating_add(1);
        }
        metrics.last_miss = metrics.last_miss.map(|(time, lost, _)| (time, lost, false));
        metrics.requests = metrics.requests.saturating_add(1);
        metrics.uncached_input = metrics.uncached_input.saturating_add(input_tokens);
        metrics.total_output = metrics.total_output.saturating_add(effective_output);
        metrics.latest_usage = Some([input_tokens, effective_output, cached_tokens]);
        if let Some(timestamp_ms) = finished
            .filter(|timestamp| *timestamp > 0)
            .or_else(|| created.filter(|timestamp| *timestamp > 0))
        {
            match &mut metrics.step_time_bounds {
                Some([_, last_ms]) => *last_ms = timestamp_ms,
                bounds @ None => *bounds = Some([timestamp_ms, timestamp_ms]),
            }
        }
        metrics.cached_input = metrics.cached_input.saturating_add(cached_tokens);
        let (previous_total, previous_cached) = self.previous_turn.unwrap_or_default();
        let expected_prefix = previous_total.min(total_tokens);
        let lost_tokens = expected_prefix.saturating_sub(cached_tokens);
        if previous_cached > 0
            && total_tokens.saturating_mul(2) >= previous_total
            && cached_tokens.saturating_mul(2) < expected_prefix
            && lost_tokens >= 64_000
        {
            metrics.misses = metrics.misses.saturating_add(1);
            if let Some(timestamp_ms) = finished.or(created) {
                metrics.last_miss = Some((timestamp_ms / 1000, lost_tokens, true));
            }
        }
        self.previous_turn = Some((total_tokens, cached_tokens));
    }

    /// Returns the accumulated session metrics.
    pub(crate) fn finish(self) -> SessionMetrics {
        self.metrics
    }
}
