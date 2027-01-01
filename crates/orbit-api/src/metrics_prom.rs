//! Pure-Rust OpenMetrics / Prometheus text exposition formatter (`GET /metrics`).

use std::collections::BTreeMap;
use std::fmt::Write;

use orbit_gateway::ProviderHealthSnapshot;
use orbit_state::MetricsSnapshot;

#[derive(Debug, Clone, Default)]
pub struct TaskStateCounts {
    pub created: u64,
    pub queued: u64,
    pub running: u64,
    pub waiting_sync: u64,
    pub paused: u64,
    pub conflicted: u64,
    pub quarantined: u64,
    pub recovering: u64,
    pub completed: u64,
    pub failed: u64,
    pub cancelled: u64,
}

#[derive(Debug, Clone, Default)]
pub struct OpsCounters {
    pub draining: bool,
    pub gc_runs_total: u64,
    pub gc_rows_reclaimed_total: u64,
    pub gc_artifacts_reclaimed_total: u64,
    pub rate_limited_requests_total: u64,
    pub http_latency: crate::rate_limit::HttpLatencySnapshot,
}

fn escape_label_value(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for ch in v.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out
}

#[must_use]
pub fn render_prometheus_metrics(
    snapshot: &MetricsSnapshot,
    task_counts: &TaskStateCounts,
    providers: &BTreeMap<String, ProviderHealthSnapshot>,
    ops: &OpsCounters,
) -> String {
    let mut out = String::with_capacity(2048);

    let _ = writeln!(
        out,
        "# HELP orbit_up Whether ORBIT control plane is up (1)."
    );
    let _ = writeln!(out, "# TYPE orbit_up gauge");
    let _ = writeln!(out, "orbit_up 1");

    let _ = writeln!(
        out,
        "# HELP orbit_draining Whether ORBIT daemon is draining for shutdown (0 or 1)."
    );
    let _ = writeln!(out, "# TYPE orbit_draining gauge");
    let _ = writeln!(out, "orbit_draining {}", if ops.draining { 1 } else { 0 });

    let _ = writeln!(
        out,
        "# HELP orbit_tasks_total Number of tasks by lifecycle state."
    );
    let _ = writeln!(out, "# TYPE orbit_tasks_total gauge");
    for (state, count) in [
        ("created", task_counts.created),
        ("queued", task_counts.queued),
        ("running", task_counts.running),
        ("waiting_sync", task_counts.waiting_sync),
        ("paused", task_counts.paused),
        ("conflicted", task_counts.conflicted),
        ("quarantined", task_counts.quarantined),
        ("recovering", task_counts.recovering),
        ("completed", task_counts.completed),
        ("failed", task_counts.failed),
        ("cancelled", task_counts.cancelled),
    ] {
        let _ = writeln!(out, "orbit_tasks_total{{state=\"{state}\"}} {count}");
    }

    let _ = writeln!(
        out,
        "# HELP orbit_llm_calls_total Total LLM calls executed or replayed."
    );
    let _ = writeln!(out, "# TYPE orbit_llm_calls_total counter");
    let live_llm = snapshot
        .llm_calls_total
        .saturating_sub(snapshot.llm_calls_replayed);
    let _ = writeln!(out, "orbit_llm_calls_total{{mode=\"live\"}} {live_llm}");
    let _ = writeln!(
        out,
        "orbit_llm_calls_total{{mode=\"replayed\"}} {}",
        snapshot.llm_calls_replayed
    );

    let _ = writeln!(
        out,
        "# HELP orbit_tool_calls_total Total tool calls executed or replayed."
    );
    let _ = writeln!(out, "# TYPE orbit_tool_calls_total counter");
    let live_tool = snapshot
        .tool_calls_total
        .saturating_sub(snapshot.tool_calls_replayed);
    let _ = writeln!(out, "orbit_tool_calls_total{{mode=\"live\"}} {live_tool}");
    let _ = writeln!(
        out,
        "orbit_tool_calls_total{{mode=\"replayed\"}} {}",
        snapshot.tool_calls_replayed
    );

    let _ = writeln!(
        out,
        "# HELP orbit_cost_nano_usd_total Cumulative LLM/tool cost in nano-USD."
    );
    let _ = writeln!(out, "# TYPE orbit_cost_nano_usd_total counter");
    let _ = writeln!(
        out,
        "orbit_cost_nano_usd_total{{kind=\"measured\"}} {}",
        snapshot.measured_cost_nano_usd
    );
    let _ = writeln!(
        out,
        "orbit_cost_nano_usd_total{{kind=\"estimated\"}} {}",
        snapshot.estimated_cost_nano_usd
    );
    let _ = writeln!(
        out,
        "orbit_cost_nano_usd_total{{kind=\"replay_avoided\"}} {}",
        snapshot.replay_avoided_cost_nano_usd
    );

    let _ = writeln!(
        out,
        "# HELP orbit_gateway_overhead_ms_p50 Median gateway overhead in milliseconds."
    );
    let _ = writeln!(out, "# TYPE orbit_gateway_overhead_ms_p50 gauge");
    let _ = writeln!(
        out,
        "orbit_gateway_overhead_ms_p50 {:.3}",
        snapshot.gateway_overhead_median_ms
    );

    let _ = writeln!(
        out,
        "# HELP orbit_provider_circuit_state Circuit breaker state (0=closed, 1=half_open, 2=open)."
    );
    let _ = writeln!(out, "# TYPE orbit_provider_circuit_state gauge");
    for (pid, p) in providers {
        let lbl = escape_label_value(pid);
        let code = match p.circuit_state.as_str() {
            "half_open" => 1,
            "open" => 2,
            _ => 0,
        };
        let _ = writeln!(
            out,
            "orbit_provider_circuit_state{{provider=\"{lbl}\"}} {code}"
        );
    }

    let _ = writeln!(
        out,
        "# HELP orbit_provider_ewma_latency_ms Peak-EWMA latency in milliseconds per provider."
    );
    let _ = writeln!(out, "# TYPE orbit_provider_ewma_latency_ms gauge");
    for (pid, p) in providers {
        let lbl = escape_label_value(pid);
        let _ = writeln!(
            out,
            "orbit_provider_ewma_latency_ms{{provider=\"{lbl}\"}} {:.3}",
            p.ewma_latency_ms
        );
    }

    let _ = writeln!(
        out,
        "# HELP orbit_provider_in_flight Active in-flight requests per provider."
    );
    let _ = writeln!(out, "# TYPE orbit_provider_in_flight gauge");
    for (pid, p) in providers {
        let lbl = escape_label_value(pid);
        let _ = writeln!(
            out,
            "orbit_provider_in_flight{{provider=\"{lbl}\"}} {}",
            p.in_flight
        );
    }

    let _ = writeln!(
        out,
        "# HELP orbit_provider_rate_limits_total Cumulative rate-limit events per provider."
    );
    let _ = writeln!(out, "# TYPE orbit_provider_rate_limits_total counter");
    for (pid, p) in providers {
        let lbl = escape_label_value(pid);
        let _ = writeln!(
            out,
            "orbit_provider_rate_limits_total{{provider=\"{lbl}\"}} {}",
            p.total_rate_limits
        );
    }

    let _ = writeln!(
        out,
        "# HELP orbit_provider_failures_total Cumulative upstream failures per provider."
    );
    let _ = writeln!(out, "# TYPE orbit_provider_failures_total counter");
    for (pid, p) in providers {
        let lbl = escape_label_value(pid);
        let _ = writeln!(
            out,
            "orbit_provider_failures_total{{provider=\"{lbl}\"}} {}",
            p.total_failures
        );
    }

    let _ = writeln!(
        out,
        "# HELP orbit_gc_runs_total Total background GC passes completed."
    );
    let _ = writeln!(out, "# TYPE orbit_gc_runs_total counter");
    let _ = writeln!(out, "orbit_gc_runs_total {}", ops.gc_runs_total);

    let _ = writeln!(
        out,
        "# HELP orbit_gc_rows_reclaimed_total Total expired DB rows reclaimed by GC."
    );
    let _ = writeln!(out, "# TYPE orbit_gc_rows_reclaimed_total counter");
    let _ = writeln!(
        out,
        "orbit_gc_rows_reclaimed_total {}",
        ops.gc_rows_reclaimed_total
    );

    let _ = writeln!(
        out,
        "# HELP orbit_gc_artifacts_reclaimed_total Total orphaned artifacts reclaimed by GC."
    );
    let _ = writeln!(out, "# TYPE orbit_gc_artifacts_reclaimed_total counter");
    let _ = writeln!(
        out,
        "orbit_gc_artifacts_reclaimed_total {}",
        ops.gc_artifacts_reclaimed_total
    );

    let _ = writeln!(
        out,
        "# HELP orbit_rate_limited_requests_total Total control-plane requests rejected with 429."
    );
    let _ = writeln!(out, "# TYPE orbit_rate_limited_requests_total counter");
    let _ = writeln!(
        out,
        "orbit_rate_limited_requests_total {}",
        ops.rate_limited_requests_total
    );

    let _ = writeln!(
        out,
        "# HELP orbit_http_request_duration_seconds HTTP request latency histogram."
    );
    let _ = writeln!(out, "# TYPE orbit_http_request_duration_seconds histogram");
    for (idx, bound) in crate::rate_limit::HTTP_LATENCY_BUCKETS_SECS
        .iter()
        .enumerate()
    {
        let _ = writeln!(
            out,
            "orbit_http_request_duration_seconds_bucket{{le=\"{bound}\"}} {}",
            ops.http_latency.bucket_counts[idx]
        );
    }
    let _ = writeln!(
        out,
        "orbit_http_request_duration_seconds_bucket{{le=\"+Inf\"}} {}",
        ops.http_latency.total_count
    );
    let _ = writeln!(
        out,
        "orbit_http_request_duration_seconds_sum {:.6}",
        ops.http_latency.sum_secs
    );
    let _ = writeln!(
        out,
        "orbit_http_request_duration_seconds_count {}",
        ops.http_latency.total_count
    );

    let _ = writeln!(
        out,
        "# HELP orbit_http_requests_total Total HTTP requests by status class."
    );
    let _ = writeln!(out, "# TYPE orbit_http_requests_total counter");
    let _ = writeln!(
        out,
        "orbit_http_requests_total{{status_class=\"2xx\"}} {}",
        ops.http_latency.count_2xx
    );
    let _ = writeln!(
        out,
        "orbit_http_requests_total{{status_class=\"4xx\"}} {}",
        ops.http_latency.count_4xx
    );
    let _ = writeln!(
        out,
        "orbit_http_requests_total{{status_class=\"5xx\"}} {}",
        ops.http_latency.count_5xx
    );

    let _ = writeln!(
        out,
        "# HELP orbit_http_latency_ms Rolling HTTP request latency quantiles in milliseconds."
    );
    let _ = writeln!(out, "# TYPE orbit_http_latency_ms gauge");
    let _ = writeln!(
        out,
        "orbit_http_latency_ms{{quantile=\"0.5\"}} {:.3}",
        ops.http_latency.p50_ms
    );
    let _ = writeln!(
        out,
        "orbit_http_latency_ms{{quantile=\"0.95\"}} {:.3}",
        ops.http_latency.p95_ms
    );
    let _ = writeln!(
        out,
        "orbit_http_latency_ms{{quantile=\"0.99\"}} {:.3}",
        ops.http_latency.p99_ms
    );

    out
}
