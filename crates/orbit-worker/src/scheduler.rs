//! Fair-Share Deficit Round-Robin (DRR) Scheduler, Placement Matching & Backpressure
//! (`REQ-SCH-001` through `REQ-SCH-005`, `REQ-SCH-007`).

use std::collections::HashMap;

use orbit_core::{
    AgentId, DrrScheduler, FairnessConfig, PriorityCounts, QueuedTaskCandidate, RunningTaskSlot,
    SelectedDispatch, TaskId, TaskPriority, TaskState, WorkerSlot,
};
use orbit_state::{StateError, StateStore, StoredTask};
use time::OffsetDateTime;

/// Phase 1/3 concurrency limits struct kept backwards-compatible with existing call sites.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub max_global_concurrency: usize,
    pub max_per_agent_concurrency: usize,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_global_concurrency: 4,
            max_per_agent_concurrency: 4,
        }
    }
}

/// Live scheduling metrics snapshot (`REQ-SCH-007`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SchedulerSnapshot {
    pub active_global: usize,
    pub queued_count: usize,
    pub active_workflows_running: usize,
    pub per_priority_queued: PriorityCounts,
}

/// Compatibility helper wrapping [`DrrScheduler`] for callers/tests without persistent DRR cursor.
pub async fn select_dispatchable_tasks<S: StateStore + ?Sized>(
    store: &S,
    config: SchedulerConfig,
) -> Result<(Vec<StoredTask>, SchedulerSnapshot), StateError> {
    let mut drr = DrrScheduler::new();
    let fairness = FairnessConfig {
        max_global_concurrency: config.max_global_concurrency,
        max_per_workflow_concurrency: config.max_global_concurrency,
        max_per_agent_concurrency: config.max_per_agent_concurrency,
        ..Default::default()
    };
    let mut workers = Vec::new();
    let (dispatches, snapshot, by_id) = select_fair_dispatches(
        store,
        &mut drr,
        &fairness,
        &mut workers,
        true,
        OffsetDateTime::now_utc(),
    )
    .await?;

    let mut tasks = Vec::with_capacity(dispatches.len());
    for d in dispatches {
        if let Some(st) = by_id.get(&d.task_id) {
            tasks.push(st.clone());
        }
    }
    Ok((tasks, snapshot))
}

/// Selects eligible `Queued` tasks using [`DrrScheduler`] (strict priority + deadline boost +
/// DRR fair share + per-workflow/agent/global caps + placement tags).
pub async fn select_fair_dispatches<S: StateStore + ?Sized>(
    store: &S,
    drr: &mut DrrScheduler,
    fairness: &FairnessConfig,
    workers: &mut [WorkerSlot],
    unconstrained_placement: bool,
    now: OffsetDateTime,
) -> Result<
    (
        Vec<SelectedDispatch>,
        SchedulerSnapshot,
        HashMap<TaskId, StoredTask>,
    ),
    StateError,
> {
    let running = store.list_tasks_by_state(TaskState::Running).await?;
    let queued = store.list_tasks_by_state(TaskState::Queued).await?;
    let cluster_counts = store.count_running_tasks_grouped().await?;
    let queued_tenants = store.get_queued_task_tenants().await?;

    let running_slots: Vec<RunningTaskSlot> = running
        .iter()
        .map(|t| RunningTaskSlot {
            workflow_id: t.record.workflow_id,
            agent_id: t.record.agent_id,
        })
        .collect();

    // Cache agent runtime strings per (agent_id, version) to avoid redundant DB lookups.
    let mut runtime_cache: HashMap<(AgentId, String), String> = HashMap::new();
    let mut candidates = Vec::with_capacity(queued.len());
    let mut by_id: HashMap<TaskId, StoredTask> = HashMap::with_capacity(queued.len());

    for t in queued {
        let key = (t.record.agent_id, t.agent_version.clone());
        let runtime = if let Some(rt) = runtime_cache.get(&key) {
            rt.clone()
        } else {
            let rt = store
                .get_agent(t.record.agent_id, &t.agent_version)
                .await?
                .map(|a| a.runtime)
                .unwrap_or_else(|| "mock".to_string());
            runtime_cache.insert(key, rt.clone());
            rt
        };

        candidates.push(QueuedTaskCandidate {
            task_id: t.record.id,
            workflow_id: t.record.workflow_id,
            agent_id: t.record.agent_id,
            priority: TaskPriority::from_wire_str(&t.priority),
            created_at: t.record.created_at,
            deadline_at: t.deadline_at,
            required_tags: t.required_tags.clone(),
            runtime,
        });
        by_id.insert(t.record.id, t);
    }

    let outcome = drr.select_dispatches_cluster_aware(
        &running_slots,
        &candidates,
        workers,
        unconstrained_placement,
        fairness,
        &cluster_counts.by_tenant,
        &cluster_counts.by_workflow,
        &queued_tenants,
        now,
    );

    let snapshot = SchedulerSnapshot {
        active_global: outcome.active_global,
        queued_count: outcome.queued_count,
        active_workflows_running: outcome.active_workflows_running,
        per_priority_queued: outcome.per_priority_queued,
    };

    Ok((outcome.dispatches, snapshot, by_id))
}
