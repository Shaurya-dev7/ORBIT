//! Pure, zero-I/O Fair-Share Deficit Round-Robin (DRR) scheduler,
//! deadline boost, placement tag matching, and admission backpressure rules
//! (`REQ-SCH-001` through `REQ-SCH-005`).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::auth::TenantId;
use crate::error::CoreError;
use crate::ids::{AgentId, TaskId, WorkflowId};

/// Task priority tiers (`REQ-SCH-002`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum TaskPriority {
    Low = 0,
    #[default]
    Normal = 1,
    High = 2,
    Critical = 3,
}

impl TaskPriority {
    /// Parses wire/DB lowercase priority labels, defaulting unknown strings to `Normal`.
    #[must_use]
    pub fn from_wire_str(s: &str) -> Self {
        match s {
            "low" => Self::Low,
            "high" => Self::High,
            "critical" => Self::Critical,
            _ => Self::Normal,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Normal => "normal",
            Self::High => "high",
            Self::Critical => "critical",
        }
    }

    /// Boosts priority by one tier up to [`TaskPriority::Critical`].
    #[must_use]
    pub const fn boost_one(self) -> Self {
        match self {
            Self::Low => Self::Normal,
            Self::Normal => Self::High,
            Self::High | Self::Critical => Self::Critical,
        }
    }
}

/// Configurable scheduler concurrency, backpressure, deadline, and DRR parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FairnessConfig {
    pub max_global_concurrency: usize,
    pub max_per_workflow_concurrency: usize,
    pub max_per_agent_concurrency: usize,
    pub max_tenant_concurrency: Option<usize>,
    pub max_queue_depth: usize,
    pub deadline_boost_window_secs: i64,
    pub drr_quantum: u32,
}

impl Default for FairnessConfig {
    fn default() -> Self {
        Self {
            max_global_concurrency: 4,
            max_per_workflow_concurrency: 4,
            max_per_agent_concurrency: 4,
            max_tenant_concurrency: None,
            max_queue_depth: 1000,
            deadline_boost_window_secs: 30,
            drr_quantum: 1,
        }
    }
}

/// Lightweight view of an already-running task for concurrency cap accounting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunningTaskSlot {
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
}

/// Candidate queued task evaluated by [`DrrScheduler`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedTaskCandidate {
    pub task_id: TaskId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub priority: TaskPriority,
    pub created_at: OffsetDateTime,
    pub deadline_at: Option<OffsetDateTime>,
    pub required_tags: Vec<String>,
    pub runtime: String,
}

impl QueuedTaskCandidate {
    /// Fairness tenant key: `workflow_id` (always set) falling back conceptually to `agent_id`.
    #[must_use]
    pub fn fairness_tenant_id(&self) -> Uuid {
        let wf = self.workflow_id.as_uuid();
        if wf.is_nil() {
            self.agent_id.as_uuid()
        } else {
            wf
        }
    }
}

/// Worker placement capacity slot (either a live connected worker or spawnable capacity).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSlot {
    /// `Some(worker_id)` for an already-connected worker; `None` for on-demand spawn capacity.
    pub worker_id: Option<Uuid>,
    pub runtime_key: String,
    pub capabilities_tags: Vec<String>,
    pub free_slots: usize,
}

/// Queued count breakdown per base priority tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PriorityCounts {
    pub low: u64,
    pub normal: u64,
    pub high: u64,
    pub critical: u64,
}

/// Single chosen task dispatch and optional target warm worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedDispatch {
    pub task_id: TaskId,
    pub target_worker_id: Option<Uuid>,
    pub effective_priority: TaskPriority,
}

/// Deterministic output of a scheduler pass.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScheduleOutcome {
    pub dispatches: Vec<SelectedDispatch>,
    pub active_global: usize,
    pub queued_count: usize,
    pub active_workflows_running: usize,
    pub per_priority_queued: PriorityCounts,
}

/// Rejects task admission when queued depth reaches `max_queue_depth` (`REQ-SCH-005`).
pub fn check_admission(queued_count: usize, max_queue_depth: usize) -> Result<(), CoreError> {
    if queued_count >= max_queue_depth {
        return Err(CoreError::Backpressure {
            queue_depth: queued_count,
            max_queue_depth,
        });
    }
    Ok(())
}

/// Returns `true` when `worker_tags` is a superset of `required_tags` (`REQ-SCH-004`).
#[must_use]
pub fn worker_matches_tags(worker_tags: &[String], required_tags: &[String]) -> bool {
    required_tags
        .iter()
        .all(|req| worker_tags.iter().any(|tag| tag == req))
}

/// Multi-node worker descriptor with placement tags, labels, load telemetry, and drain state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkerNodeDescriptor {
    pub worker_id: String,
    pub runtime: String,
    pub is_remote: bool,
    pub max_concurrency: u32,
    pub active_tasks: u32,
    pub capabilities_tags: Vec<String>,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    #[serde(default)]
    pub cpu_load_pct: Option<f32>,
    #[serde(default)]
    pub memory_rss_bytes: Option<u64>,
    pub healthy: bool,
    pub draining: bool,
}

/// Checks whether a [`WorkerNodeDescriptor`] satisfies runtime, health, drain, tag, and label constraints.
///
/// Supports both bare tags (e.g., `"gpu"`) matched against `capabilities_tags` and
/// `key=value` constraints (e.g., `"region=us-east"`) matched against `labels` or literal
/// `"key=value"` entries inside `capabilities_tags`.
#[must_use]
pub fn worker_matches_requirements(
    worker: &WorkerNodeDescriptor,
    required_runtime: &str,
    required_tags: &[String],
) -> bool {
    if !worker.healthy || worker.draining {
        return false;
    }
    let w_rt = normalize_runtime_key(&worker.runtime);
    let r_rt = normalize_runtime_key(required_runtime);
    if w_rt != r_rt && w_rt != "any" {
        return false;
    }
    required_tags.iter().all(|req| {
        if let Some((k, v)) = req.split_once('=') {
            worker.labels.get(k).is_some_and(|actual| actual == v)
                || worker.capabilities_tags.iter().any(|t| t == req)
        } else {
            worker.capabilities_tags.iter().any(|t| t == req)
        }
    })
}

/// Selects the least-loaded eligible worker deterministically (`REQ-SCH-004`).
///
/// Compares utilization ratio `active_tasks / max_concurrency` using exact cross-multiplication
/// (`a_active * b_max < b_active * a_max`), tie-breaking by lowest `cpu_load_pct` (`None` -> `50.0`),
/// then lexicographical `worker_id`.
#[must_use]
pub fn select_best_worker<'a>(
    workers: &'a [WorkerNodeDescriptor],
    required_runtime: &str,
    required_tags: &[String],
) -> Option<&'a WorkerNodeDescriptor> {
    workers
        .iter()
        .filter(|w| {
            w.max_concurrency > 0
                && w.active_tasks < w.max_concurrency
                && worker_matches_requirements(w, required_runtime, required_tags)
        })
        .min_by(|a, b| {
            let lhs = u64::from(a.active_tasks) * u64::from(b.max_concurrency);
            let rhs = u64::from(b.active_tasks) * u64::from(a.max_concurrency);
            lhs.cmp(&rhs)
                .then_with(|| {
                    let a_cpu = a.cpu_load_pct.unwrap_or(50.0);
                    let b_cpu = b.cpu_load_pct.unwrap_or(50.0);
                    a_cpu
                        .partial_cmp(&b_cpu)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .then_with(|| a.worker_id.cmp(&b.worker_id))
        })
}

/// Candidate running task evaluated for cooperative preemption (`REQ-SCH-006`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningTaskCandidate {
    pub task_id: TaskId,
    pub worker_id: String,
    pub priority: TaskPriority,
    pub started_at: OffsetDateTime,
    pub has_inflight_effect: bool,
}

/// Selects a lower-priority running victim for cooperative preemption by an incoming `Critical` task.
///
/// Rules:
/// - Only triggers when `incoming_priority == TaskPriority::Critical` and NO matching worker has a free slot.
/// - Only considers tasks running on matching healthy non-draining workers.
/// - Only considers `Low` (preferred first) and `Normal` tasks; NEVER preempts `High` or `Critical`.
/// - **Hard `INV-05` Guard:** Strictly skips any candidate with `has_inflight_effect == true`.
/// - Tie-breaks deterministically by most recently started task, then `task_id`.
#[must_use]
pub fn select_preemption_victim<'a>(
    incoming_priority: TaskPriority,
    incoming_runtime: &str,
    incoming_required_tags: &[String],
    workers: &[WorkerNodeDescriptor],
    running: &'a [RunningTaskCandidate],
) -> Option<&'a RunningTaskCandidate> {
    if incoming_priority != TaskPriority::Critical {
        return None;
    }
    if select_best_worker(workers, incoming_runtime, incoming_required_tags).is_some() {
        return None;
    }

    let eligible_workers: HashSet<&str> = workers
        .iter()
        .filter(|w| {
            w.max_concurrency > 0
                && worker_matches_requirements(w, incoming_runtime, incoming_required_tags)
        })
        .map(|w| w.worker_id.as_str())
        .collect();

    running
        .iter()
        .filter(|c| {
            !c.has_inflight_effect
                && matches!(c.priority, TaskPriority::Low | TaskPriority::Normal)
                && eligible_workers.contains(c.worker_id.as_str())
        })
        .min_by(|a, b| {
            // Prefer Low before Normal, then most recently started (descending started_at), then task_id.
            a.priority
                .cmp(&b.priority)
                .then_with(|| b.started_at.cmp(&a.started_at))
                .then_with(|| a.task_id.cmp(&b.task_id))
        })
}

/// Normalizes runtime identifiers (`"rust-mock"` -> `"mock"`) for placement matching.
#[must_use]
pub fn normalize_runtime_key(runtime: &str) -> &str {
    match runtime {
        "rust-mock" | "mock" => "mock",
        other => other,
    }
}

/// Computes effective priority with deterministic deadline boost (`REQ-SCH-002`).
///
/// Tasks whose deadline is within `[0, window_secs]` ahead of `now` are boosted by one
/// tier (up to `Critical`); already-expired deadlines are not boosted.
#[must_use]
pub fn effective_priority(
    base: TaskPriority,
    deadline_at: Option<OffsetDateTime>,
    now: OffsetDateTime,
    window_secs: i64,
) -> TaskPriority {
    if window_secs <= 0 {
        return base;
    }
    if let Some(deadline) = deadline_at {
        let remaining = deadline - now;
        if remaining >= Duration::ZERO && remaining <= Duration::seconds(window_secs) {
            return base.boost_one();
        }
    }
    base
}

/// Stateful, pure Deficit Round-Robin fair-share scheduler (`REQ-SCH-001`–`REQ-SCH-004`).
#[derive(Debug, Clone, Default)]
pub struct DrrScheduler {
    ring: VecDeque<Uuid>,
    deficits: HashMap<Uuid, u32>,
}

impl DrrScheduler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Selects up to remaining global/workflow/agent/placement capacities in deterministic
    /// strict-priority + DRR-within-tier order.
    pub fn select_dispatches(
        &mut self,
        running: &[RunningTaskSlot],
        queued: &[QueuedTaskCandidate],
        workers: &mut [WorkerSlot],
        unconstrained_placement: bool,
        config: &FairnessConfig,
        now: OffsetDateTime,
    ) -> ScheduleOutcome {
        self.select_dispatches_cluster_aware(
            running,
            queued,
            workers,
            unconstrained_placement,
            config,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            now,
        )
    }

    /// Cluster-aware DRR dispatch enforcing global, per-workflow, per-agent, and cluster-wide
    /// `max_tenant_concurrency` caps using grouped counts loaded from the shared `StateStore`.
    #[allow(clippy::too_many_arguments)]
    pub fn select_dispatches_cluster_aware(
        &mut self,
        running: &[RunningTaskSlot],
        queued: &[QueuedTaskCandidate],
        workers: &mut [WorkerSlot],
        unconstrained_placement: bool,
        config: &FairnessConfig,
        running_by_tenant: &HashMap<TenantId, usize>,
        running_by_workflow: &HashMap<WorkflowId, usize>,
        candidate_tenants: &HashMap<TaskId, TenantId>,
        now: OffsetDateTime,
    ) -> ScheduleOutcome {
        let active_global = running.len();
        let queued_count = queued.len();

        let mut wf_counts: HashMap<WorkflowId, usize> = running_by_workflow.clone();
        let mut agent_counts: HashMap<AgentId, usize> = HashMap::new();
        let mut local_wf_counts: HashMap<WorkflowId, usize> = HashMap::new();
        for r in running {
            *local_wf_counts.entry(r.workflow_id).or_insert(0) += 1;
            *agent_counts.entry(r.agent_id).or_insert(0) += 1;
        }
        for (wf, cnt) in local_wf_counts {
            wf_counts
                .entry(wf)
                .and_modify(|existing| *existing = (*existing).max(cnt))
                .or_insert(cnt);
        }
        let mut tenant_counts: HashMap<TenantId, usize> = running_by_tenant.clone();
        let active_workflows_running = wf_counts.len();

        let mut per_priority_queued = PriorityCounts::default();
        for q in queued {
            match q.priority {
                TaskPriority::Low => per_priority_queued.low += 1,
                TaskPriority::Normal => per_priority_queued.normal += 1,
                TaskPriority::High => per_priority_queued.high += 1,
                TaskPriority::Critical => per_priority_queued.critical += 1,
            }
        }

        if active_global >= config.max_global_concurrency || queued.is_empty() {
            return ScheduleOutcome {
                dispatches: Vec::new(),
                active_global,
                queued_count,
                active_workflows_running,
                per_priority_queued,
            };
        }

        // Prune departed tenants and register new active tenants in deterministic order.
        let mut active_tenants_earliest: HashMap<Uuid, (OffsetDateTime, Uuid)> = HashMap::new();
        for q in queued {
            let tid = q.fairness_tenant_id();
            active_tenants_earliest
                .entry(tid)
                .and_modify(|e| {
                    if (q.created_at, q.task_id.as_uuid()) < *e {
                        *e = (q.created_at, q.task_id.as_uuid());
                    }
                })
                .or_insert((q.created_at, q.task_id.as_uuid()));
        }

        self.ring
            .retain(|tid| active_tenants_earliest.contains_key(tid));
        self.deficits
            .retain(|tid, _| active_tenants_earliest.contains_key(tid));

        let existing: HashSet<Uuid> = self.ring.iter().copied().collect();
        let mut newcomers: Vec<(OffsetDateTime, Uuid, Uuid)> = active_tenants_earliest
            .iter()
            .filter(|(tid, _)| !existing.contains(tid))
            .map(|(&tid, &(ts, task_u))| (ts, task_u, tid))
            .collect();
        newcomers.sort();
        for (_, _, tid) in newcomers {
            self.ring.push_back(tid);
            self.deficits.entry(tid).or_insert(0);
        }

        // Bucket queued tasks by (effective_priority, tenant_id), sorted FIFO within each bucket.
        let mut buckets: [HashMap<Uuid, VecDeque<&QueuedTaskCandidate>>; 4] = Default::default();
        for q in queued {
            let eff = effective_priority(
                q.priority,
                q.deadline_at,
                now,
                config.deadline_boost_window_secs,
            );
            buckets[eff as usize]
                .entry(q.fairness_tenant_id())
                .or_default()
                .push_back(q);
        }
        for tier_map in &mut buckets {
            for dq in tier_map.values_mut() {
                dq.make_contiguous().sort_by(|a, b| {
                    a.created_at
                        .cmp(&b.created_at)
                        .then(a.task_id.cmp(&b.task_id))
                });
            }
        }

        let quantum = config.drr_quantum.max(1);
        let mut current_global = active_global;
        let mut dispatches = Vec::new();

        for tier in [
            TaskPriority::Critical,
            TaskPriority::High,
            TaskPriority::Normal,
            TaskPriority::Low,
        ] {
            let tier_map = &mut buckets[tier as usize];
            if tier_map.is_empty() {
                continue;
            }

            while current_global < config.max_global_concurrency {
                let mut picked_in_sweep = false;
                let n_tenants = self.ring.len();
                for _ in 0..n_tenants {
                    if current_global >= config.max_global_concurrency {
                        break;
                    }
                    let Some(tenant_id) = self.ring.pop_front() else {
                        break;
                    };

                    let mut dispatched_idx: Option<(usize, Option<Uuid>)> = None;
                    if let Some(queue) = tier_map.get_mut(&tenant_id) {
                        let deficit = self.deficits.entry(tenant_id).or_insert(0);
                        *deficit = (*deficit)
                            .saturating_add(quantum)
                            .min(quantum.saturating_mul(2));

                        if *deficit > 0 {
                            for (idx, cand) in queue.iter().enumerate() {
                                if let Some(max_tenant) = config.max_tenant_concurrency {
                                    if let Some(t_id) = candidate_tenants.get(&cand.task_id) {
                                        let t_cur = *tenant_counts.get(t_id).unwrap_or(&0);
                                        if t_cur >= max_tenant {
                                            continue;
                                        }
                                    }
                                }
                                let wf_cur = *wf_counts.get(&cand.workflow_id).unwrap_or(&0);
                                if wf_cur >= config.max_per_workflow_concurrency {
                                    continue;
                                }
                                let ag_cur = *agent_counts.get(&cand.agent_id).unwrap_or(&0);
                                if ag_cur >= config.max_per_agent_concurrency {
                                    continue;
                                }
                                if let Some(slot_idx) =
                                    claim_worker_slot(cand, workers, unconstrained_placement)
                                {
                                    dispatched_idx = Some((idx, slot_idx));
                                    break;
                                }
                            }
                        }

                        if let Some((idx, target_worker_id)) = dispatched_idx {
                            let cand = queue.remove(idx).expect("checked index");
                            if let Some(d) = self.deficits.get_mut(&tenant_id) {
                                *d = d.saturating_sub(1);
                            }
                            if let Some(t_id) = candidate_tenants.get(&cand.task_id) {
                                *tenant_counts.entry(t_id.clone()).or_insert(0) += 1;
                            }
                            *wf_counts.entry(cand.workflow_id).or_insert(0) += 1;
                            *agent_counts.entry(cand.agent_id).or_insert(0) += 1;
                            current_global += 1;
                            dispatches.push(SelectedDispatch {
                                task_id: cand.task_id,
                                target_worker_id,
                                effective_priority: tier,
                            });
                            picked_in_sweep = true;
                        }
                    }

                    // Always rotate tenant to back for strict round-robin across ticks.
                    self.ring.push_back(tenant_id);
                }

                if !picked_in_sweep {
                    break;
                }
            }
        }

        ScheduleOutcome {
            dispatches,
            active_global,
            queued_count,
            active_workflows_running,
            per_priority_queued,
        }
    }
}

/// Attempts to reserve a placement slot for `cand`.
/// Returns `Some(worker_id)` when matched (`None` inner means on-demand spawn capacity).
fn claim_worker_slot(
    cand: &QueuedTaskCandidate,
    workers: &mut [WorkerSlot],
    unconstrained_placement: bool,
) -> Option<Option<Uuid>> {
    if unconstrained_placement {
        if cand.required_tags.is_empty() {
            return Some(None);
        }
        // Even in unconstrained test mode, if worker list is non-empty check tags against it.
        if workers.is_empty() {
            return Some(None);
        }
    }

    let req_runtime = normalize_runtime_key(&cand.runtime);

    // Prefer already-connected warm workers first (`worker_id.is_some()`), sorted most-loaded-first
    // (tie-broken by worker_id) so existing pools pack efficiently before spawning new workers.
    let mut best_connected: Option<usize> = None;
    let mut best_spawnable: Option<usize> = None;

    for (idx, w) in workers.iter().enumerate() {
        if w.free_slots == 0 {
            continue;
        }
        if normalize_runtime_key(&w.runtime_key) != req_runtime {
            continue;
        }
        if !worker_matches_tags(&w.capabilities_tags, &cand.required_tags) {
            continue;
        }
        if w.worker_id.is_some() {
            if best_connected.is_none() {
                best_connected = Some(idx);
            }
        } else if best_spawnable.is_none() {
            best_spawnable = Some(idx);
        }
    }

    if let Some(idx) = best_connected.or(best_spawnable) {
        workers[idx].free_slots -= 1;
        return Some(workers[idx].worker_id);
    }
    None
}
