//! Computes session metrics from SQLite planner and checkpoint rows.
//!
//! Folds streamed rows into token usage, cache misses and rebuilds, API duration, and
//! turn timing without database writes.
use crate::db::Step;
use std::collections::VecDeque;

/// Timing for the latest valid planner turn, either open or completed.
pub(crate) struct TurnMetrics {
    pub(crate) ttft_ms: u64,
    pub(crate) tps: Option<f64>,
    /// Completed turn `(duration_ms, output_tokens, ended_at_ms)`.
    pub(crate) completed: Option<(u64, u64, i64)>,
}

/// Session totals from completed planner rows and timing for the latest valid planner turn.
#[derive(Default)]
pub(crate) struct SessionMetrics {
    /// Count of token-bearing completed planner rows.
    pub(crate) requests: u64,
    pub(crate) uncached_input: u64,
    pub(crate) cached_input: u64,
    pub(crate) total_output: u64,
    pub(crate) misses: u64,
    /// `(miss_unix_sec, lost_prefix_tokens, caused_by_latest_completed)`.
    pub(crate) last_miss: Option<(i64, u64, bool)>,
    pub(crate) turn: Option<TurnMetrics>,
    /// Sum of created-to-finished milliseconds across completed planner rows, before token filtering.
    pub(crate) total_api_duration_ms: u64,
    /// Count of checkpoint-triggered cache rebuilds.
    pub(crate) expected_rebuilds: u64,
}

/// Streaming fold state for one session database scan.
pub(crate) struct MetricsAccumulator {
    metrics: SessionMetrics,
    /// Latest database or WAL modification time in Unix milliseconds for speed freshness checks.
    modified_ms: i64,
    now_ms: i64,
    /// Previous turn `(total_input_including_cached, cached_input)`.
    previous_turn: Option<(u64, u64)>,
    exact_tps: Option<f64>,
    /// Recent measured turns `(output_tokens, stream_ms)`, oldest first.
    measured: VecDeque<(u64, u64)>,
    /// Set by a checkpoint row and cleared by the next token-bearing completed planner row.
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
        if !step.planner {
            // A checkpoint resets the prefix comparison so compaction cannot count as a cache miss.
            // The next completed planner row must rebuild the cache after compaction.
            self.previous_turn = None;
            self.pending_rebuild = true;
            return;
        }
        if step.status == 3 {
            metrics.last_miss = metrics.last_miss.map(|(time, lost, _)| (time, lost, false));
        }
        let Some(metadata) = step.metadata else {
            return;
        };
        // Accumulate API duration for completed rows with ordered timestamps before token filtering.
        // Rows the token filter rejects still consumed API time.
        if step.status == 3 {
            if let (Some(created), Some(finished)) =
                (metadata.timestamps_ms[0], metadata.timestamps_ms[2])
            {
                if created <= finished {
                    metrics.total_api_duration_ms = metrics
                        .total_api_duration_ms
                        .saturating_add(finished.abs_diff(created));
                }
            }
        }
        // Reject rows with any usage counter above 10_000_000 tokens.
        if metadata.usage.into_iter().any(|tokens| tokens > 10_000_000) {
            return;
        }
        let [created, viewable, finished] = metadata.timestamps_ms;
        // Status 8 shows TTFT and weighted speed from up to three measured turns that ended within 10 minutes.
        // The estimate divides total output tokens by total stream seconds.
        // Without a measured turn, omit speed.
        // The estimate needs a source write within 300 seconds.
        if step.status == 8 {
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
        let output_tokens = match output_tokens {
            0 => thinking.saturating_add(response),
            tokens => tokens,
        };
        if output_tokens > 10_000_000 {
            return;
        }
        metrics.total_output = metrics.total_output.saturating_add(output_tokens);
        // With valid timestamps, status 3 uses exact speed for streams of at least 100 ms.
        // Shorter streams keep prior exact speed. Zero output clears speed.
        if let (Some(created), Some(viewable), Some(finished)) = (created, viewable, finished) {
            if created <= viewable && viewable < finished {
                let stream_ms = finished.abs_diff(viewable);
                if output_tokens == 0 {
                    self.exact_tps = None;
                } else if stream_ms >= 100 {
                    self.exact_tps = Some(output_tokens as f64 * 1000.0 / stream_ms as f64);
                    if now_ms.saturating_sub(finished) <= 600_000 {
                        self.measured.push_back((output_tokens, stream_ms));
                        if self.measured.len() > 3 {
                            self.measured.pop_front();
                        }
                    }
                }
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps: self.exact_tps,
                    completed: Some((finished.abs_diff(created), output_tokens, finished)),
                });
            }
        }
        let total_tokens = input_tokens.saturating_add(cached_tokens);
        if total_tokens > 0 && self.pending_rebuild {
            self.pending_rebuild = false;
            metrics.expected_rebuilds = metrics.expected_rebuilds.saturating_add(1);
        }
        if total_tokens == 0 {
            return;
        }
        metrics.requests = metrics.requests.saturating_add(1);
        metrics.uncached_input = metrics.uncached_input.saturating_add(input_tokens);
        metrics.cached_input = metrics.cached_input.saturating_add(cached_tokens);
        let (previous_total, previous_cached) = self.previous_turn.unwrap_or_default();
        let expected_prefix = previous_total.min(total_tokens);
        let lost_tokens = expected_prefix.saturating_sub(cached_tokens);
        // Require at least 64,000 lost prefix tokens so small prefix churn does not count as a miss.
        // Require prior cached tokens and current total * 2 >= previous total.
        // Require cached tokens * 2 < expected prefix.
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
