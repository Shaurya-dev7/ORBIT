//! Pure, zero-I/O Acyclic Task DAG validation, readiness evaluation,
//! and Quorum Barrier rules (`REQ-WFL-001`, `REQ-WFL-002`, `REQ-WFL-004`).

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::CoreError;
use crate::ids::{BarrierId, TaskId, WorkflowId};
use crate::task_fsm::TaskState;

/// Policy governing how upstream task failures affect sibling/downstream DAG nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DagFailurePolicy {
    /// Cancel all remaining non-terminal queued/waiting nodes in the DAG when any task fails.
    #[default]
    FailFast,
    /// Cancel only transitive downstream dependents of failed/cancelled nodes.
    CancelDownstream,
    /// Unblock downstream nodes once all upstream dependencies are terminal (even failed/cancelled).
    ContinueWithError,
}

impl DagFailurePolicy {
    #[must_use]
    pub fn from_wire_str(s: &str) -> Self {
        match s {
            "cancel_downstream" => Self::CancelDownstream,
            "continue_with_error" => Self::ContinueWithError,
            _ => Self::FailFast,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FailFast => "fail_fast",
            Self::CancelDownstream => "cancel_downstream",
            Self::ContinueWithError => "continue_with_error",
        }
    }
}

/// Timeout behavior for quorum barriers (`REQ-WFL-004`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarrierTimeoutPolicy {
    /// Fail the barrier (and fail/notify owner) when deadline expires before quorum is reached.
    #[default]
    Fail,
    /// Resolve barrier as timed-out and allow parent to proceed with whichever tasks completed.
    ProceedWithCompleted,
}

impl BarrierTimeoutPolicy {
    #[must_use]
    pub fn from_wire_str(s: &str) -> Self {
        match s {
            "proceed_with_completed" => Self::ProceedWithCompleted,
            _ => Self::Fail,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fail => "fail",
            Self::ProceedWithCompleted => "proceed_with_completed",
        }
    }
}

/// Lifecycle state of a persisted quorum barrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarrierStatus {
    Waiting,
    Satisfied,
    Failed,
    TimedOut,
}

impl BarrierStatus {
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Waiting)
    }
}

/// Pure specification of a fan-out / fan-in quorum barrier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BarrierSpec {
    pub barrier_id: BarrierId,
    pub workflow_id: WorkflowId,
    pub owner_task_id: TaskId,
    pub watched_task_ids: Vec<TaskId>,
    pub quorum_count: u32,
    pub on_timeout: BarrierTimeoutPolicy,
    #[serde(with = "time::serde::rfc3339::option")]
    pub timeout_at: Option<OffsetDateTime>,
}

impl BarrierSpec {
    /// Validates quorum bounds (`1 <= quorum_count <= watched_task_ids.len()`) and uniqueness.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.watched_task_ids.is_empty() {
            return Err(CoreError::BarrierInvalidQuorum {
                reason: "watched_task_ids cannot be empty".to_string(),
            });
        }
        let mut seen = HashSet::with_capacity(self.watched_task_ids.len());
        for tid in &self.watched_task_ids {
            if !seen.insert(*tid) {
                return Err(CoreError::BarrierInvalidQuorum {
                    reason: format!("duplicate watched task_id {tid}"),
                });
            }
        }
        if self.quorum_count == 0 || (self.quorum_count as usize) > self.watched_task_ids.len() {
            return Err(CoreError::BarrierInvalidQuorum {
                reason: format!(
                    "quorum_count {} must be between 1 and {}",
                    self.quorum_count,
                    self.watched_task_ids.len()
                ),
            });
        }
        Ok(())
    }
}

/// Deterministic barrier evaluation result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BarrierDecision {
    Waiting,
    Satisfied {
        completed_ids: Vec<TaskId>,
        failed_ids: Vec<TaskId>,
    },
    Failed {
        completed_ids: Vec<TaskId>,
        failed_ids: Vec<TaskId>,
        reason: String,
    },
    TimedOutProceed {
        completed_ids: Vec<TaskId>,
        failed_ids: Vec<TaskId>,
    },
}

/// Evaluates whether a quorum barrier has been satisfied, rendered impossible, or timed out.
#[must_use]
pub fn evaluate_barrier(
    spec: &BarrierSpec,
    task_states: &HashMap<TaskId, TaskState>,
    now: OffsetDateTime,
) -> BarrierDecision {
    let mut completed_ids = Vec::new();
    let mut failed_ids = Vec::new();
    let mut non_terminal = 0usize;

    for &tid in &spec.watched_task_ids {
        match task_states.get(&tid).copied() {
            Some(TaskState::Completed) => completed_ids.push(tid),
            Some(TaskState::Failed | TaskState::Cancelled) => failed_ids.push(tid),
            Some(_) => non_terminal += 1,
            None => failed_ids.push(tid),
        }
    }

    let quorum = spec.quorum_count as usize;
    if completed_ids.len() >= quorum {
        return BarrierDecision::Satisfied {
            completed_ids,
            failed_ids,
        };
    }

    if completed_ids.len() + non_terminal < quorum {
        let reason = format!(
            "quorum impossible: {} completed + {} remaining < required {}",
            completed_ids.len(),
            non_terminal,
            quorum
        );
        return BarrierDecision::Failed {
            completed_ids,
            failed_ids,
            reason,
        };
    }

    if let Some(deadline) = spec.timeout_at {
        if now >= deadline {
            return match spec.on_timeout {
                BarrierTimeoutPolicy::Fail => BarrierDecision::Failed {
                    completed_ids,
                    failed_ids,
                    reason: "barrier timed out before reaching quorum".to_string(),
                },
                BarrierTimeoutPolicy::ProceedWithCompleted => BarrierDecision::TimedOutProceed {
                    completed_ids,
                    failed_ids,
                },
            };
        }
    }

    BarrierDecision::Waiting
}

/// Validates a DAG's node keys and directed edges `(upstream_node, downstream_node)` via Kahn's
/// topological sort, rejecting unknown references, duplicates, self-loops, and cycles.
pub fn validate_dag(
    nodes: &[String],
    edges: &[(String, String)],
) -> Result<Vec<String>, CoreError> {
    if nodes.is_empty() {
        return Err(CoreError::DagInvalidReference {
            reason: "DAG must contain at least one node".to_string(),
        });
    }

    let mut node_set = BTreeSet::new();
    for key in nodes {
        if key.trim().is_empty() {
            return Err(CoreError::DagInvalidReference {
                reason: "DAG node_key cannot be empty".to_string(),
            });
        }
        if !node_set.insert(key.clone()) {
            return Err(CoreError::DagInvalidReference {
                reason: format!("duplicate DAG node_key '{key}'"),
            });
        }
    }

    let mut in_degree: HashMap<&str, usize> =
        node_set.iter().map(|k| (k.as_str(), 0usize)).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut seen_edges = HashSet::new();

    for (upstream, downstream) in edges {
        if !node_set.contains(upstream.as_str()) {
            return Err(CoreError::DagInvalidReference {
                reason: format!("edge references unknown dependency node '{upstream}'"),
            });
        }
        if !node_set.contains(downstream.as_str()) {
            return Err(CoreError::DagInvalidReference {
                reason: format!("edge references unknown target node '{downstream}'"),
            });
        }
        if upstream == downstream {
            return Err(CoreError::DagCycleDetected {
                reason: format!("self-loop detected on node '{upstream}'"),
            });
        }
        if seen_edges.insert((upstream.as_str(), downstream.as_str())) {
            adj.entry(upstream.as_str())
                .or_default()
                .push(downstream.as_str());
            *in_degree.get_mut(downstream.as_str()).expect("node exists") += 1;
        }
    }

    let mut ready: BTreeSet<&str> = in_degree
        .iter()
        .filter_map(|(&k, &deg)| if deg == 0 { Some(k) } else { None })
        .collect();
    let mut topo = Vec::with_capacity(node_set.len());

    while let Some(u) = ready.pop_first() {
        topo.push(u.to_string());
        if let Some(neighbors) = adj.get(u) {
            for &v in neighbors {
                let deg = in_degree.get_mut(v).expect("node exists");
                *deg -= 1;
                if *deg == 0 {
                    ready.insert(v);
                }
            }
        }
    }

    if topo.len() != node_set.len() {
        return Err(CoreError::DagCycleDetected {
            reason: "directed cycle detected in workflow DAG".to_string(),
        });
    }

    Ok(topo)
}

/// Snapshot of a DAG task used by [`evaluate_dag_readiness`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DagNodeSnapshot {
    pub task_id: TaskId,
    pub state: TaskState,
    /// `true` when the task currently owns an unresolved `Waiting` quorum barrier.
    pub blocked_on_barrier: bool,
}

/// Deterministic reconciliation output from [`evaluate_dag_readiness`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DagReadinessActions {
    pub ready_to_queue: Vec<TaskId>,
    pub cancel_tasks: Vec<(TaskId, String)>,
}

/// Evaluates DAG dependencies `(upstream_task_id, downstream_task_id)` and failure propagation
/// deterministically.
#[must_use]
pub fn evaluate_dag_readiness(
    nodes: &[DagNodeSnapshot],
    edges: &[(TaskId, TaskId)],
    failure_policy: DagFailurePolicy,
) -> DagReadinessActions {
    let mut states: HashMap<TaskId, TaskState> = HashMap::with_capacity(nodes.len());
    let mut blocked_barrier: HashSet<TaskId> = HashSet::new();
    let mut ordered_ids = Vec::with_capacity(nodes.len());
    for n in nodes {
        states.insert(n.task_id, n.state);
        if n.blocked_on_barrier {
            blocked_barrier.insert(n.task_id);
        }
        ordered_ids.push(n.task_id);
    }

    let mut parents: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    let mut children: HashMap<TaskId, Vec<TaskId>> = HashMap::new();
    for &(up, down) in edges {
        parents.entry(down).or_default().push(up);
        children.entry(up).or_default().push(down);
    }

    let mut cancel_set: HashMap<TaskId, String> = HashMap::new();
    match failure_policy {
        DagFailurePolicy::FailFast => {
            if let Some(failed_id) = ordered_ids
                .iter()
                .copied()
                .find(|id| matches!(states.get(id), Some(TaskState::Failed)))
            {
                let reason = format!("fail_fast: workflow task {failed_id} failed");
                for &tid in &ordered_ids {
                    if matches!(
                        states.get(&tid),
                        Some(TaskState::WaitingSync | TaskState::Queued)
                    ) {
                        cancel_set.insert(tid, reason.clone());
                    }
                }
            }
        }
        DagFailurePolicy::CancelDownstream => {
            let mut q: VecDeque<TaskId> = ordered_ids
                .iter()
                .copied()
                .filter(|id| {
                    matches!(
                        states.get(id),
                        Some(TaskState::Failed | TaskState::Cancelled)
                    )
                })
                .collect();
            let mut visited = HashSet::new();
            while let Some(u) = q.pop_front() {
                if let Some(nexts) = children.get(&u) {
                    for &v in nexts {
                        if visited.insert(v) {
                            if matches!(
                                states.get(&v),
                                Some(TaskState::WaitingSync | TaskState::Queued)
                            ) {
                                cancel_set.insert(
                                    v,
                                    format!(
                                        "cancel_downstream: upstream task {u} did not complete"
                                    ),
                                );
                            }
                            q.push_back(v);
                        }
                    }
                }
            }
        }
        DagFailurePolicy::ContinueWithError => {}
    }

    let mut actions = DagReadinessActions::default();
    for &tid in &ordered_ids {
        if let Some(reason) = cancel_set.get(&tid) {
            actions.cancel_tasks.push((tid, reason.clone()));
            continue;
        }
        if states.get(&tid) != Some(&TaskState::WaitingSync) || blocked_barrier.contains(&tid) {
            continue;
        }
        let Some(ups) = parents.get(&tid) else {
            continue;
        };
        if ups.is_empty() {
            continue;
        }
        let ready = match failure_policy {
            DagFailurePolicy::FailFast | DagFailurePolicy::CancelDownstream => ups
                .iter()
                .all(|up| states.get(up) == Some(&TaskState::Completed)),
            DagFailurePolicy::ContinueWithError => ups
                .iter()
                .all(|up| states.get(up).copied().is_some_and(TaskState::is_terminal)),
        };
        if ready {
            actions.ready_to_queue.push(tid);
        }
    }

    actions
}
