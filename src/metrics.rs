//! Session token, cache, API duration, and turn timing calculations.
use crate::db::{Step, StepKind};
use std::collections::VecDeque;

pub(crate) struct TurnMetrics {
    pub(crate) ttft_ms: u64,
    pub(crate) tps: Option<f64>,
    /// `(duration_ms, output_tokens, ended_at_ms)`.
    pub(crate) completed: Option<(u64, u64, i64)>,
}

#[derive(Default)]
pub(crate) struct SessionMetrics {
    pub(crate) requests: u64,
    pub(crate) uncached_input: u64,
    pub(crate) cached_input: u64,
    /// Cumulative uncached input plus output tokens.
    pub(crate) session_used: u64,
    pub(crate) misses: u64,
    /// `(miss_unix_sec, lost_prefix_tokens, caused_by_latest_completed)`.
    pub(crate) last_miss: Option<(i64, u64, bool)>,
    pub(crate) turn: Option<TurnMetrics>,
    /// Total created-to-finished milliseconds across completed planner rows before token filtering.
    pub(crate) total_api_duration_ms: u64,
    pub(crate) expected_rebuilds: u64,
}

pub(crate) struct MetricsAccumulator {
    metrics: SessionMetrics,
    modified_ms: i64,
    now_ms: i64,
    /// `(total_input, cached_input)`.
    previous_turn: Option<(u64, u64)>,
    exact_tps: Option<f64>,
    /// `(output_tokens, stream_ms)`, oldest first.
    measured: VecDeque<(u64, u64)>,
    pending_rebuild: bool,
}

impl MetricsAccumulator {
    pub(crate) fn new(modified_ms: i64, now_ms: i64) -> Self {
        Self {
            metrics: SessionMetrics::default(),
            modified_ms,
            now_ms,
            previous_turn: None,
            exact_tps: None,
            measured: VecDeque::new(),
            pending_rebuild: false,
        }
    }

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
                if effective_output == 0 {
                    self.exact_tps = None;
                } else if stream_ms >= 100 {
                    self.exact_tps = Some(effective_output as f64 * 1000.0 / stream_ms as f64);
                    if now_ms.saturating_sub(finished) <= 600_000 {
                        self.measured.push_back((effective_output, stream_ms));
                        if self.measured.len() > 3 {
                            self.measured.pop_front();
                        }
                    }
                }
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps: self.exact_tps,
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

    pub(crate) fn finish(self) -> SessionMetrics {
        self.metrics
    }
}
