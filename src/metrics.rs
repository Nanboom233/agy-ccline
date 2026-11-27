use crate::db::SessionData;
use std::collections::VecDeque;

// Timing for the latest valid planner turn, either open or completed.
pub(crate) struct TurnMetrics {
    pub(crate) ttft_ms: u64,
    pub(crate) tps: Option<f64>,
    // Completed-turn duration in milliseconds, output tokens, and end time in Unix milliseconds.
    pub(crate) completed: Option<(u64, u64, i64)>,
}

// Session totals from completed planner rows and timing for the latest valid planner turn.
// Store uncached input tokens in uncached_input and cached tokens in cached_input.
#[derive(Default)]
pub(crate) struct SessionMetrics {
    pub(crate) requests: u64,
    pub(crate) uncached_input: u64,
    pub(crate) cached_input: u64,
    pub(crate) total_output: u64,
    pub(crate) misses: u64,
    // Miss time in Unix seconds, lost prefix tokens, and whether the latest completed planner row caused the miss.
    pub(crate) last_miss: Option<(i64, u64, bool)>,
    pub(crate) turn: Option<TurnMetrics>,
}

// Rebuild session metrics from ordered rows with now_ms in Unix milliseconds.
// Malformed completed rows keep the prior valid turn timing.
pub(crate) fn calculate_session_metrics(data: SessionData, now_ms: i64) -> SessionMetrics {
    let mut metrics = SessionMetrics::default();
    // Previous input tokens, including cached tokens, and its cached token count.
    let mut previous_turn: Option<(u64, u64)> = None;
    let mut exact_tps = None;
    // Measured turns hold output tokens and stream milliseconds, oldest first.
    let mut measured = VecDeque::new();
    for step in data.steps {
        if !step.planner {
            // A checkpoint resets the prefix comparison so compaction cannot count as a cache miss.
            previous_turn = None;
            continue;
        }
        if step.status == 3 {
            metrics.last_miss = metrics.last_miss.map(|(time, lost, _)| (time, lost, false));
        }
        let Some(metadata) = step.metadata else {
            continue;
        };
        let [input_tokens, output_tokens, cached_tokens, thinking, response] = metadata.usage;
        // Reject a row if any usage counter or the output fallback exceeds 10_000_000 tokens.
        if metadata.usage.into_iter().any(|tokens| tokens > 10_000_000) {
            continue;
        }
        let [created, viewable, finished] = metadata.timestamps_ms;
        // Status 8 shows TTFT and weighted speed from up to three measured turns that ended within 10 minutes.
        // The estimate divides total output tokens by total stream seconds.
        // Without a measured turn, omit speed.
        // The estimate needs a source write within 300 seconds.
        if step.status == 8 {
            metrics.turn = match (created, viewable) {
                (Some(created), Some(viewable)) if created <= viewable => {
                    let tps = if now_ms.saturating_sub(data.modified_ms) <= 300_000 {
                        let (tokens, duration): (u64, u64) = measured.iter().copied().fold(
                            (0, 0),
                            |(tokens, duration), (output, stream)| {
                                (tokens + output, duration.saturating_add(stream))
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
            continue;
        }
        let output_tokens = match output_tokens {
            0 => thinking.saturating_add(response),
            tokens => tokens,
        };
        if output_tokens > 10_000_000 {
            continue;
        }
        metrics.total_output = metrics.total_output.saturating_add(output_tokens);
        // With valid timestamps, status 3 uses exact speed for streams of at least 100 ms.
        // Shorter streams keep prior exact speed. Zero output clears speed.
        if let (Some(created), Some(viewable), Some(finished)) = (created, viewable, finished) {
            if created <= viewable && viewable < finished {
                let stream_ms = finished.abs_diff(viewable);
                if output_tokens == 0 {
                    exact_tps = None;
                } else if stream_ms >= 100 {
                    exact_tps = Some(output_tokens as f64 * 1000.0 / stream_ms as f64);
                    if now_ms.saturating_sub(finished) <= 600_000 {
                        measured.push_back((output_tokens, stream_ms));
                        if measured.len() > 3 {
                            measured.pop_front();
                        }
                    }
                }
                metrics.turn = Some(TurnMetrics {
                    ttft_ms: viewable.abs_diff(created),
                    tps: exact_tps,
                    completed: Some((finished.abs_diff(created), output_tokens, finished)),
                });
            }
        }
        let total_tokens = input_tokens.saturating_add(cached_tokens);
        if total_tokens == 0 {
            continue;
        }
        metrics.requests = metrics.requests.saturating_add(1);
        metrics.uncached_input = metrics.uncached_input.saturating_add(input_tokens);
        metrics.cached_input = metrics.cached_input.saturating_add(cached_tokens);
        let (previous_total, previous_cached) = previous_turn.unwrap_or_default();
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
        previous_turn = Some((total_tokens, cached_tokens));
    }
    metrics
}
