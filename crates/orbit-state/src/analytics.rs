//! Shared backend-agnostic aggregation for workflow progress/ETA and analytics timeseries.

use std::collections::{BTreeMap, HashMap};

use orbit_core::{AgentId, AttemptEpoch, EventKind, TaskId, TaskState, UsageSource, WorkflowId};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::store::{
    ActiveAgentRunRecord, AnalyticsBucketData, AnalyticsTimeseriesData, AnalyticsTotalsData,
    ModelUsageData, ProviderUsageData, SafetyShieldData, WorkflowProgressRecord,
};

#[derive(Debug, Clone)]
pub(crate) struct RawTaskRow {
    pub task_id: TaskId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub state: TaskState,
    pub attempt_epoch: AttemptEpoch,
    pub worker_id: Option<Uuid>,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub latest_step: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct RawUsageRow {
    pub workflow_id: WorkflowId,
    pub task_id: TaskId,
    pub operation_kind: String,
    pub provider: String,
    pub target_name: String,
    pub usage_source: UsageSource,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cost_nano_usd: u64,
    pub replayed: bool,
    pub cache_hit: bool,
    pub fallback_used: bool,
    pub upstream_latency_ms: u64,
    pub created_at: OffsetDateTime,
}

#[derive(Debug, Clone)]
pub(crate) struct RawEventRow {
    pub kind: EventKind,
    pub ts: OffsetDateTime,
    pub detail_json: String,
}

pub(crate) fn build_workflow_progress(
    tasks: &[RawTaskRow],
    usage: &[RawUsageRow],
    limit: usize,
    now: OffsetDateTime,
) -> Vec<WorkflowProgressRecord> {
    let mut by_wf_tasks: HashMap<WorkflowId, Vec<&RawTaskRow>> = HashMap::new();
    for t in tasks {
        by_wf_tasks.entry(t.workflow_id).or_default().push(t);
    }

    let mut by_wf_usage: HashMap<WorkflowId, Vec<&RawUsageRow>> = HashMap::new();
    let mut latest_task_usage: HashMap<TaskId, &RawUsageRow> = HashMap::new();
    for u in usage {
        by_wf_usage.entry(u.workflow_id).or_default().push(u);
        latest_task_usage
            .entry(u.task_id)
            .and_modify(|prev| {
                if u.created_at > prev.created_at {
                    *prev = u;
                }
            })
            .or_insert(u);
    }

    // Track average model call cost per target_name to estimate replay/cache savings when cost_nano_usd == 0
    let mut avg_cost_by_model: HashMap<&str, (u64, u64)> = HashMap::new();
    for u in usage {
        if !u.replayed && !u.cache_hit && u.cost_nano_usd > 0 {
            let entry = avg_cost_by_model.entry(&u.target_name).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(u.cost_nano_usd);
            entry.1 = entry.1.saturating_add(1);
        }
    }

    let mut results: Vec<WorkflowProgressRecord> = Vec::with_capacity(by_wf_tasks.len());
    for (wf_id, wf_tasks) in by_wf_tasks {
        let total_tasks = wf_tasks.len() as u64;
        let mut completed_tasks = 0u64;
        let mut running_tasks = 0u64;
        let mut paused_tasks = 0u64;
        let mut failed_tasks = 0u64;
        let mut queued_tasks = 0u64;
        let mut completed_dur_ms_sum = 0u64;

        let mut started_at = wf_tasks.iter().map(|t| t.created_at).min().unwrap_or(now);
        let mut latest_update = wf_tasks.iter().map(|t| t.updated_at).max().unwrap_or(now);
        if started_at > latest_update {
            started_at = latest_update;
        }

        let mut active_agents = Vec::new();
        for t in &wf_tasks {
            match t.state {
                TaskState::Completed => {
                    completed_tasks += 1;
                    let d = (t.updated_at - t.created_at).whole_milliseconds().max(1) as u64;
                    completed_dur_ms_sum = completed_dur_ms_sum.saturating_add(d);
                }
                TaskState::Running | TaskState::Recovering => {
                    running_tasks += 1;
                    let u_opt = latest_task_usage.get(&t.task_id).copied();
                    let elapsed = (now - t.updated_at).whole_milliseconds().max(0) as u64;
                    active_agents.push(ActiveAgentRunRecord {
                        task_id: t.task_id,
                        agent_id: t.agent_id,
                        worker_id: t.worker_id,
                        attempt_epoch: t.attempt_epoch,
                        provider: u_opt.map(|u| u.provider.clone()),
                        model: u_opt.map(|u| u.target_name.clone()),
                        current_step: t.latest_step.clone(),
                        state: t.state,
                        elapsed_ms: elapsed,
                    });
                }
                TaskState::Paused | TaskState::Conflicted | TaskState::Quarantined => {
                    paused_tasks += 1;
                }
                TaskState::Failed | TaskState::Cancelled => {
                    failed_tasks += 1;
                }
                TaskState::Created | TaskState::Queued | TaskState::WaitingSync => {
                    queued_tasks += 1;
                }
            }
        }

        let status = if running_tasks > 0 {
            "running"
        } else if paused_tasks > 0 {
            "paused"
        } else if queued_tasks > 0 {
            "queued"
        } else if failed_tasks > 0 {
            "failed"
        } else {
            "completed"
        }
        .to_string();

        let terminal_count = completed_tasks + failed_tasks;
        let progress_pct = if total_tasks == 0 {
            0.0
        } else {
            ((terminal_count as f64) / (total_tasks as f64) * 100.0).clamp(0.0, 100.0)
        };

        let elapsed_ms = if matches!(status.as_str(), "completed" | "failed") {
            (latest_update - started_at).whole_milliseconds().max(0) as u64
        } else {
            (now - started_at).whole_milliseconds().max(0) as u64
        };

        let remaining = total_tasks.saturating_sub(terminal_count);
        // Honest ETA: None if < 1 task completed or no remaining tasks
        let eta_ms = if completed_tasks >= 1 && remaining > 0 {
            let avg_ms = completed_dur_ms_sum / completed_tasks;
            Some(remaining.saturating_mul(avg_ms.max(1)))
        } else {
            None
        };

        let mut spent_nano_usd = 0u64;
        let mut saved_nano_usd = 0u64;
        let mut input_tokens = 0u64;
        let mut output_tokens = 0u64;
        let mut replayed_calls = 0u64;
        let mut cache_hits = 0u64;

        if let Some(wf_u) = by_wf_usage.get(&wf_id) {
            for u in wf_u {
                input_tokens = input_tokens.saturating_add(u.input_tokens);
                output_tokens = output_tokens.saturating_add(u.output_tokens);
                if u.replayed {
                    replayed_calls += 1;
                    let est_saved = avg_cost_by_model
                        .get(u.target_name.as_str())
                        .and_then(|(s, c)| s.checked_div(*c))
                        .unwrap_or_else(|| {
                            u.input_tokens
                                .saturating_mul(150)
                                .saturating_add(u.output_tokens.saturating_mul(600))
                        });
                    saved_nano_usd = saved_nano_usd.saturating_add(est_saved);
                } else if u.cache_hit {
                    cache_hits += 1;
                    let est_saved = avg_cost_by_model
                        .get(u.target_name.as_str())
                        .and_then(|(s, c)| s.checked_div(*c))
                        .unwrap_or_else(|| {
                            u.input_tokens
                                .saturating_mul(150)
                                .saturating_add(u.output_tokens.saturating_mul(600))
                        });
                    saved_nano_usd = saved_nano_usd.saturating_add(est_saved);
                } else {
                    spent_nano_usd = spent_nano_usd.saturating_add(u.cost_nano_usd);
                }
            }
        }

        // Keep latest_update referenced for sorting
        let _ = &mut latest_update;

        results.push(WorkflowProgressRecord {
            workflow_id: wf_id,
            status,
            total_tasks,
            completed_tasks,
            running_tasks,
            paused_tasks,
            failed_tasks,
            progress_pct,
            started_at,
            elapsed_ms,
            eta_ms,
            active_agents,
            spent_nano_usd,
            saved_nano_usd,
            input_tokens,
            output_tokens,
            replayed_calls,
            cache_hits,
        });
    }

    // Active workflows first, then newest started_at descending
    results.sort_by(|a, b| {
        let rank = |s: &str| match s {
            "running" => 0,
            "paused" => 1,
            "queued" => 2,
            _ => 3,
        };
        rank(&a.status)
            .cmp(&rank(&b.status))
            .then_with(|| b.started_at.cmp(&a.started_at))
    });
    results.truncate(limit.max(1));
    results
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_analytics_timeseries(
    range: &str,
    tasks: &[RawTaskRow],
    usage: &[RawUsageRow],
    events: &[RawEventRow],
    cache_saved_nano_usd: u64,
    cache_saved_tokens: u64,
    context_offloaded_bytes: u64,
    now: OffsetDateTime,
) -> AnalyticsTimeseriesData {
    let (norm_range, window, bucket_secs, bucket_count) = match range {
        "1h" => ("1h".to_string(), Duration::hours(1), 300i64, 12usize),
        "7d" => ("7d".to_string(), Duration::days(7), 86_400i64, 7usize),
        _ => ("24h".to_string(), Duration::hours(24), 3600i64, 24usize),
    };
    let cutoff = now - window;

    let mut spent_measured_nano_usd = 0u64;
    let mut spent_estimated_nano_usd = 0u64;
    let mut saved_replay_nano_usd = 0u64;
    let mut saved_cache_usage_nano_usd = 0u64;
    let mut input_tokens = 0u64;
    let mut output_tokens = 0u64;
    let mut cached_tokens = cache_saved_tokens;
    let mut recent_tokens_5m = 0u64;
    let recent_cutoff = now - Duration::minutes(5);

    // Precompute average non-replayed cost per model
    let mut avg_cost_by_model: HashMap<&str, (u64, u64)> = HashMap::new();
    for u in usage {
        if !u.replayed && !u.cache_hit && u.cost_nano_usd > 0 {
            let entry = avg_cost_by_model.entry(&u.target_name).or_insert((0, 0));
            entry.0 = entry.0.saturating_add(u.cost_nano_usd);
            entry.1 = entry.1.saturating_add(1);
        }
    }

    // Align bucket grid
    let now_unix = now.unix_timestamp();
    let end_aligned = now_unix - (now_unix % bucket_secs) + bucket_secs;
    let start_aligned = end_aligned - (bucket_secs * bucket_count as i64);

    let mut buckets: Vec<AnalyticsBucketData> = (0..bucket_count)
        .map(|i| {
            let ts = OffsetDateTime::from_unix_timestamp(start_aligned + (i as i64) * bucket_secs)
                .unwrap_or(now);
            AnalyticsBucketData {
                bucket_start: ts,
                spent_nano_usd: 0,
                saved_nano_usd: 0,
                input_tokens: 0,
                output_tokens: 0,
                tasks_completed: 0,
                tasks_failed: 0,
            }
        })
        .collect();

    let bucket_index_for = |ts: OffsetDateTime| -> Option<usize> {
        let u = ts.unix_timestamp();
        if u < start_aligned || u >= end_aligned {
            return None;
        }
        let idx = ((u - start_aligned) / bucket_secs) as usize;
        (idx < bucket_count).then_some(idx)
    };

    type ProviderAggTuple = (u64, u64, u64, u64, u64, u64);
    type ModelAggTuple = (u64, u64, u64, u64, u64, u64);
    let mut by_provider_map: BTreeMap<String, ProviderAggTuple> = BTreeMap::new();
    let mut by_model_map: BTreeMap<(String, String), ModelAggTuple> = BTreeMap::new();

    for u in usage {
        if u.created_at < cutoff {
            continue;
        }
        input_tokens = input_tokens.saturating_add(u.input_tokens);
        output_tokens = output_tokens.saturating_add(u.output_tokens);
        if u.created_at >= recent_cutoff {
            recent_tokens_5m = recent_tokens_5m
                .saturating_add(u.input_tokens)
                .saturating_add(u.output_tokens);
        }

        let mut bucket_spent = 0u64;
        let mut bucket_saved = 0u64;

        if u.replayed {
            let est = avg_cost_by_model
                .get(u.target_name.as_str())
                .and_then(|(s, c)| s.checked_div(*c))
                .unwrap_or_else(|| {
                    u.input_tokens
                        .saturating_mul(150)
                        .saturating_add(u.output_tokens.saturating_mul(600))
                });
            saved_replay_nano_usd = saved_replay_nano_usd.saturating_add(est);
            cached_tokens = cached_tokens
                .saturating_add(u.input_tokens)
                .saturating_add(u.output_tokens);
            bucket_saved = est;
        } else if u.cache_hit {
            let est = avg_cost_by_model
                .get(u.target_name.as_str())
                .and_then(|(s, c)| s.checked_div(*c))
                .unwrap_or_else(|| {
                    u.input_tokens
                        .saturating_mul(150)
                        .saturating_add(u.output_tokens.saturating_mul(600))
                });
            saved_cache_usage_nano_usd = saved_cache_usage_nano_usd.saturating_add(est);
            cached_tokens = cached_tokens
                .saturating_add(u.input_tokens)
                .saturating_add(u.output_tokens);
            bucket_saved = est;
        } else {
            bucket_spent = u.cost_nano_usd;
            match u.usage_source {
                UsageSource::Measured => {
                    spent_measured_nano_usd =
                        spent_measured_nano_usd.saturating_add(u.cost_nano_usd);
                }
                UsageSource::Estimated => {
                    spent_estimated_nano_usd =
                        spent_estimated_nano_usd.saturating_add(u.cost_nano_usd);
                }
            }
        }

        if let Some(bi) = bucket_index_for(u.created_at) {
            let b = &mut buckets[bi];
            b.spent_nano_usd = b.spent_nano_usd.saturating_add(bucket_spent);
            b.saved_nano_usd = b.saved_nano_usd.saturating_add(bucket_saved);
            b.input_tokens = b.input_tokens.saturating_add(u.input_tokens);
            b.output_tokens = b.output_tokens.saturating_add(u.output_tokens);
        }

        if u.operation_kind == "llm" {
            let p_entry = by_provider_map
                .entry(u.provider.clone())
                .or_insert((0, 0, 0, 0, 0, 0));
            p_entry.0 += 1;
            if u.fallback_used {
                p_entry.1 += 1;
            }
            p_entry.2 = p_entry.2.saturating_add(u.input_tokens);
            p_entry.3 = p_entry.3.saturating_add(u.output_tokens);
            p_entry.4 = p_entry.4.saturating_add(bucket_spent);
            p_entry.5 = p_entry.5.saturating_add(u.upstream_latency_ms);

            let m_entry = by_model_map
                .entry((u.target_name.clone(), u.provider.clone()))
                .or_insert((0, 0, 0, 0, 0, 0));
            m_entry.0 += 1;
            m_entry.1 = m_entry.1.saturating_add(u.input_tokens);
            m_entry.2 = m_entry.2.saturating_add(u.output_tokens);
            m_entry.3 = m_entry.3.saturating_add(bucket_spent);
            if u.cache_hit {
                m_entry.4 += 1;
            }
            if u.replayed {
                m_entry.5 += 1;
            }
        }
    }

    let mut tasks_completed = 0u64;
    let mut tasks_failed = 0u64;
    for t in tasks {
        if t.updated_at < cutoff {
            continue;
        }
        match t.state {
            TaskState::Completed => {
                tasks_completed += 1;
                if let Some(bi) = bucket_index_for(t.updated_at) {
                    buckets[bi].tasks_completed += 1;
                }
            }
            TaskState::Failed | TaskState::Cancelled => {
                tasks_failed += 1;
                if let Some(bi) = bucket_index_for(t.updated_at) {
                    buckets[bi].tasks_failed += 1;
                }
            }
            _ => {}
        }
    }

    let mut shield = SafetyShieldData::default();
    let mut compactions_triggered = 0u64;
    let mut compaction_tokens_saved = 0u64;
    let mut compaction_offloaded_bytes = 0u64;
    let mut tool_batches_executed = 0u64;
    let mut tool_batch_items_executed = 0u64;
    for ev in events {
        if ev.ts < cutoff {
            continue;
        }
        match ev.kind {
            EventKind::RecoveryInitiated => shield.crashes_recovered += 1,
            EventKind::EffectStateChanged if ev.detail_json.contains("outcome_unknown") => {
                shield.outcome_unknown_paused += 1;
            }
            EventKind::VelocityWatchdogTripped => shield.watchdog_loops_stopped += 1,
            EventKind::TaintBlocked => shield.taint_blocks += 1,
            EventKind::ToolQuarantined => shield.mcp_rugpulls_quarantined += 1,
            EventKind::CapabilityDenied | EventKind::ToolDenied => shield.capability_denials += 1,
            EventKind::ModelFallbackTriggered => shield.provider_failovers += 1,
            EventKind::LoopRecovered => shield.loops_healed += 1,
            EventKind::TaskSteered | EventKind::LoopHealingTriggered => {
                shield.steering_interventions += 1;
            }
            EventKind::ContextCompacted => {
                compactions_triggered += 1;
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&ev.detail_json) {
                    compaction_tokens_saved = compaction_tokens_saved.saturating_add(
                        v.get("tokens_saved").and_then(|x| x.as_u64()).unwrap_or(0),
                    );
                    compaction_offloaded_bytes = compaction_offloaded_bytes.saturating_add(
                        v.get("offloaded_bytes")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(0),
                    );
                }
            }
            EventKind::ToolBatchExecuted => {
                tool_batches_executed += 1;
                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&ev.detail_json) {
                    tool_batch_items_executed = tool_batch_items_executed
                        .saturating_add(v.get("batch_size").and_then(|x| x.as_u64()).unwrap_or(0));
                }
            }
            _ => {}
        }
    }

    let saved_cache_nano_usd = cache_saved_nano_usd.max(saved_cache_usage_nano_usd);
    let total_saved_nano_usd = saved_replay_nano_usd.saturating_add(saved_cache_nano_usd);
    let total_spent = spent_measured_nano_usd.saturating_add(spent_estimated_nano_usd);
    let cost_per_completed_task_nano_usd = total_spent.checked_div(tasks_completed).unwrap_or(0);
    let tokens_per_sec_recent = (recent_tokens_5m as f64) / 300.0;

    let by_provider = by_provider_map
        .into_iter()
        .map(
            |(provider, (calls, fallbacks, in_tok, out_tok, spent, lat_sum))| ProviderUsageData {
                provider,
                calls,
                fallbacks,
                input_tokens: in_tok,
                output_tokens: out_tok,
                spent_nano_usd: spent,
                avg_latency_ms: lat_sum.checked_div(calls).unwrap_or(0),
            },
        )
        .collect();

    let by_model = by_model_map
        .into_iter()
        .map(
            |((model, provider), (calls, in_tok, out_tok, spent, cache_hits, replayed_calls))| {
                ModelUsageData {
                    model,
                    provider,
                    calls,
                    input_tokens: in_tok,
                    output_tokens: out_tok,
                    spent_nano_usd: spent,
                    cache_hits,
                    replayed_calls,
                }
            },
        )
        .collect();

    AnalyticsTimeseriesData {
        range: norm_range,
        totals: AnalyticsTotalsData {
            spent_measured_nano_usd,
            spent_estimated_nano_usd,
            saved_replay_nano_usd,
            saved_cache_nano_usd,
            total_saved_nano_usd,
            input_tokens,
            output_tokens,
            cached_tokens,
            tokens_per_sec_recent,
            cost_per_completed_task_nano_usd,
            context_offloaded_bytes: context_offloaded_bytes
                .saturating_add(compaction_offloaded_bytes),
            tasks_completed,
            tasks_failed,
            compactions_triggered,
            compaction_tokens_saved,
            tool_batches_executed,
            tool_batch_items_executed,
        },
        safety_shield: shield,
        buckets,
        by_provider,
        by_model,
    }
}
