//! Canonical Task Execution State Machine (PRD Section 27).
//!
//! All functions in this module are 100% pure and deterministic: callers must
//! supply `now: time::OffsetDateTime` explicitly.

use core::fmt;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::error::CoreError;
use crate::ids::{AgentId, AttemptEpoch, TaskId, WorkflowId};

/// Canonical task lifecycle states (PRD Section 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Created,
    Queued,
    Running,
    WaitingSync,
    Paused,
    Recovering,
    Conflicted,
    Quarantined,
    Completed,
    Failed,
    Cancelled,
}

impl TaskState {
    /// All 11 canonical states in fixed order (useful for exhaustive tests).
    pub const ALL: [Self; 11] = [
        Self::Created,
        Self::Queued,
        Self::Running,
        Self::WaitingSync,
        Self::Paused,
        Self::Recovering,
        Self::Conflicted,
        Self::Quarantined,
        Self::Completed,
        Self::Failed,
        Self::Cancelled,
    ];

    /// Returns `true` if `self` is a terminal state (`COMPLETED`, `FAILED`, or `CANCELLED`).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    /// Returns `true` if transitioning from `self` to `target` is legal per PRD Section 27.
    #[must_use]
    pub const fn can_transition_to(self, target: Self) -> bool {
        matches!(
            (self, target),
            // CREATED ->
            (Self::Created, Self::Queued)
                | (Self::Created, Self::Failed)
                // QUEUED ->
                | (Self::Queued, Self::Running)
                | (Self::Queued, Self::Cancelled)
                // RUNNING ->
                | (Self::Running, Self::WaitingSync)
                | (Self::Running, Self::Paused)
                | (Self::Running, Self::Recovering)
                | (Self::Running, Self::Conflicted)
                | (Self::Running, Self::Quarantined)
                | (Self::Running, Self::Completed)
                | (Self::Running, Self::Failed)
                | (Self::Running, Self::Cancelled)
                // WAITING_SYNC ->
                | (Self::WaitingSync, Self::Queued)
                | (Self::WaitingSync, Self::Quarantined)
                | (Self::WaitingSync, Self::Failed)
                | (Self::WaitingSync, Self::Cancelled)
                // PAUSED ->
                | (Self::Paused, Self::Queued)
                | (Self::Paused, Self::Quarantined)
                | (Self::Paused, Self::Cancelled)
                // RECOVERING ->
                | (Self::Recovering, Self::Queued)
                | (Self::Recovering, Self::Paused)
                | (Self::Recovering, Self::Failed)
                // CONFLICTED ->
                | (Self::Conflicted, Self::Queued)
                | (Self::Conflicted, Self::Cancelled)
                | (Self::Conflicted, Self::Failed)
                | (Self::Conflicted, Self::Quarantined)
                // QUARANTINED ->
                | (Self::Quarantined, Self::Queued)
                | (Self::Quarantined, Self::Cancelled)
                | (Self::Quarantined, Self::Failed)
        )
    }
}

impl fmt::Display for TaskState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Created => "CREATED",
            Self::Queued => "QUEUED",
            Self::Running => "RUNNING",
            Self::WaitingSync => "WAITING_SYNC",
            Self::Paused => "PAUSED",
            Self::Recovering => "RECOVERING",
            Self::Conflicted => "CONFLICTED",
            Self::Quarantined => "QUARANTINED",
            Self::Completed => "COMPLETED",
            Self::Failed => "FAILED",
            Self::Cancelled => "CANCELLED",
        };
        f.write_str(label)
    }
}

/// Typed triggers corresponding to every legal transition in PRD Section 27.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "trigger", rename_all = "snake_case")]
pub enum TaskTransitionTrigger {
    /// `CREATED -> QUEUED`: Admission, capability ceiling, DAG acyclicity, and initial budget checks pass.
    Admitted,
    /// `CREATED -> FAILED`: Validation, policy, or schema check rejected.
    AdmissionRejected { reason: String },
    /// `QUEUED -> RUNNING`: Scheduler dispatches task to healthy matching worker (`epoch += 1`).
    Dispatched,
    /// `RUNNING -> WAITING_SYNC`: Task blocks on DAG dependency, barrier, lease, or mailbox wait.
    BlockedOnSync { reason: String },
    /// `RUNNING -> PAUSED`: `OUTCOME_UNKNOWN` escalation, conflict escalation, human gate, or preemption.
    Paused { reason: String },
    /// `RUNNING -> RECOVERING`: Worker heartbeat lease expires, worker exits unexpectedly, or runtime restarts.
    RecoveryTriggered { reason: String },
    /// `RUNNING -> COMPLETED`: Final output durably committed and reserved budgets settled.
    Completed,
    /// `{RUNNING, WAITING_SYNC, RECOVERING} -> FAILED`: Fatal error, budget/retry exhaustion, or corrupt checkpoint.
    Failed { reason: String },
    /// `{QUEUED, RUNNING, WAITING_SYNC, PAUSED} -> CANCELLED`: Cancellation completed or rejected by operator.
    Cancelled { reason: String },
    /// `WAITING_SYNC -> QUEUED`: Upstream dependency met, barrier quorum/timeout triggered, or event arrived.
    SyncReady,
    /// `PAUSED -> QUEUED`: Human approval received, conflict resolved, or preemption lifted.
    ResumedFromPause,
    /// `RECOVERING -> QUEUED`: Checkpoint integrity & schema compatibility validated; retry budget remaining.
    RecoveryReadyToRequeue,
    /// `RECOVERING -> PAUSED`: Unreconciled `OUTCOME_UNKNOWN` external effect requires human intervention.
    RecoveryRequiresApproval { reason: String },
    /// `RUNNING -> QUEUED`: Cooperative preemption by a `Critical` task (preserves `attempt_epoch` and checkpoints).
    Preempt { reason: String },
    /// `RUNNING -> CONFLICTED`: Optimistic workspace commit conflicted with concurrent updates or leases.
    WorkspaceConflicted { reason: String },
    /// `CONFLICTED -> QUEUED`: Workspace conflict resolved and task re-queued for retry.
    WorkspaceConflictResolved,
    /// `{RUNNING, PAUSED, WAITING_SYNC, CONFLICTED} -> QUARANTINED`: Task isolated after enforcement or safety violation.
    Quarantined { reason: String },
    /// `QUARANTINED -> QUEUED`: Operator cleared quarantine and re-queued task.
    QuarantineCleared,
}

impl TaskTransitionTrigger {
    /// Returns the target [`TaskState`] implied by this trigger.
    #[must_use]
    pub const fn target_state(&self) -> TaskState {
        match self {
            Self::Admitted
            | Self::SyncReady
            | Self::ResumedFromPause
            | Self::RecoveryReadyToRequeue
            | Self::Preempt { .. }
            | Self::WorkspaceConflictResolved
            | Self::QuarantineCleared => TaskState::Queued,
            Self::Dispatched => TaskState::Running,
            Self::BlockedOnSync { .. } => TaskState::WaitingSync,
            Self::Paused { .. } | Self::RecoveryRequiresApproval { .. } => TaskState::Paused,
            Self::RecoveryTriggered { .. } => TaskState::Recovering,
            Self::WorkspaceConflicted { .. } => TaskState::Conflicted,
            Self::Quarantined { .. } => TaskState::Quarantined,
            Self::Completed => TaskState::Completed,
            Self::AdmissionRejected { .. } | Self::Failed { .. } => TaskState::Failed,
            Self::Cancelled { .. } => TaskState::Cancelled,
        }
    }
}

/// Pure, durable domain representation of a Task's lifecycle state and fencing epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: TaskId,
    pub workflow_id: WorkflowId,
    pub agent_id: AgentId,
    pub state: TaskState,
    pub attempt_epoch: AttemptEpoch,
    pub created_at: OffsetDateTime,
    pub updated_at: OffsetDateTime,
    pub last_transition_reason: Option<String>,
}

impl TaskRecord {
    /// Creates a new task in `TaskState::Created` at `AttemptEpoch::ZERO` (`0`).
    #[must_use]
    pub const fn new(
        id: TaskId,
        workflow_id: WorkflowId,
        agent_id: AgentId,
        now: OffsetDateTime,
    ) -> Self {
        Self {
            id,
            workflow_id,
            agent_id,
            state: TaskState::Created,
            attempt_epoch: AttemptEpoch::ZERO,
            created_at: now,
            updated_at: now,
            last_transition_reason: None,
        }
    }

    /// Verifies a worker/caller's presented `attempt_epoch` against the authoritative epoch.
    pub fn verify_epoch(&self, presented: AttemptEpoch) -> Result<(), CoreError> {
        self.attempt_epoch.verify(presented)
    }

    /// Applies a transition if and only if `(self.state, trigger.target_state())` is legal
    /// per PRD Section 27.
    ///
    /// - `Created -> Queued` keeps `attempt_epoch` at `0`.
    /// - `Queued -> Running` is the **only** transition that increments `attempt_epoch` (`+= 1`).
    /// - Terminal states reject all outgoing transitions.
    pub fn transition(
        &mut self,
        trigger: TaskTransitionTrigger,
        now: OffsetDateTime,
    ) -> Result<TaskState, CoreError> {
        let from = self.state;
        let to = trigger.target_state();

        if from.is_terminal() {
            return Err(CoreError::InvalidTransition {
                from,
                to,
                reason: format!("cannot transition out of terminal state {from}"),
            });
        }

        let allowed = from.can_transition_to(to)
            || (from == TaskState::Running
                && matches!(trigger, TaskTransitionTrigger::Preempt { .. }));
        if !allowed {
            return Err(CoreError::InvalidTransition {
                from,
                to,
                reason: format!("transition {from} -> {to} is not permitted by Section 27 FSM"),
            });
        }

        let next_epoch = if from == TaskState::Queued && to == TaskState::Running {
            self.attempt_epoch.next()?
        } else {
            self.attempt_epoch
        };

        let reason = match &trigger {
            TaskTransitionTrigger::AdmissionRejected { reason }
            | TaskTransitionTrigger::BlockedOnSync { reason }
            | TaskTransitionTrigger::Paused { reason }
            | TaskTransitionTrigger::RecoveryTriggered { reason }
            | TaskTransitionTrigger::Failed { reason }
            | TaskTransitionTrigger::Cancelled { reason }
            | TaskTransitionTrigger::RecoveryRequiresApproval { reason }
            | TaskTransitionTrigger::Preempt { reason }
            | TaskTransitionTrigger::WorkspaceConflicted { reason }
            | TaskTransitionTrigger::Quarantined { reason } => Some(reason.clone()),
            TaskTransitionTrigger::Admitted
            | TaskTransitionTrigger::Dispatched
            | TaskTransitionTrigger::Completed
            | TaskTransitionTrigger::SyncReady
            | TaskTransitionTrigger::ResumedFromPause
            | TaskTransitionTrigger::RecoveryReadyToRequeue
            | TaskTransitionTrigger::WorkspaceConflictResolved
            | TaskTransitionTrigger::QuarantineCleared => None,
        };

        self.state = to;
        self.attempt_epoch = next_epoch;
        self.updated_at = now;
        self.last_transition_reason = reason;

        Ok(to)
    }

    /// Applies a fenced transition on behalf of a worker or attempt-scoped caller.
    ///
    /// Rejects stale (`presented < current`) or invalid future (`presented > current`) epochs
    /// before evaluating the FSM transition.
    pub fn transition_fenced(
        &mut self,
        trigger: TaskTransitionTrigger,
        presented_epoch: AttemptEpoch,
        now: OffsetDateTime,
    ) -> Result<TaskState, CoreError> {
        self.verify_epoch(presented_epoch)?;
        self.transition(trigger, now)
    }
}
