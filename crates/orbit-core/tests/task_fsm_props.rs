//! Exhaustive unit and property-based tests for `orbit-core` Task FSM and Epoch Fencing.

use orbit_core::{
    AgentId, AttemptEpoch, BudgetDimension, BudgetScope, CoreError, TaskId, TaskRecord, TaskState,
    TaskTransitionTrigger, WorkflowId,
};
use proptest::prelude::*;
use time::OffsetDateTime;
use uuid::Uuid;

fn fixed_time(secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_700_000_000 + secs).expect("valid timestamp")
}

fn new_task() -> TaskRecord {
    TaskRecord::new(
        TaskId::from_uuid(Uuid::nil()),
        WorkflowId::from_uuid(Uuid::nil()),
        AgentId::from_uuid(Uuid::nil()),
        fixed_time(0),
    )
}

fn trigger_for(from: TaskState, to: TaskState) -> Option<TaskTransitionTrigger> {
    match (from, to) {
        (TaskState::Created, TaskState::Queued) => Some(TaskTransitionTrigger::Admitted),
        (TaskState::Created, TaskState::Failed) => Some(TaskTransitionTrigger::AdmissionRejected {
            reason: "rejected".into(),
        }),
        (TaskState::Queued, TaskState::Running) => Some(TaskTransitionTrigger::Dispatched),
        (TaskState::Queued, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "cancelled in queue".into(),
        }),
        (TaskState::Running, TaskState::WaitingSync) => {
            Some(TaskTransitionTrigger::BlockedOnSync {
                reason: "barrier wait".into(),
            })
        }
        (TaskState::Running, TaskState::Paused) => Some(TaskTransitionTrigger::Paused {
            reason: "outcome unknown".into(),
        }),
        (TaskState::Running, TaskState::Recovering) => {
            Some(TaskTransitionTrigger::RecoveryTriggered {
                reason: "heartbeat expired".into(),
            })
        }
        (TaskState::Running, TaskState::Conflicted) => {
            Some(TaskTransitionTrigger::WorkspaceConflicted {
                reason: "stale read dependency".into(),
            })
        }
        (TaskState::Running, TaskState::Quarantined) => Some(TaskTransitionTrigger::Quarantined {
            reason: "bypass detected".into(),
        }),
        (TaskState::Running, TaskState::Completed) => Some(TaskTransitionTrigger::Completed),
        (TaskState::Running, TaskState::Failed) => Some(TaskTransitionTrigger::Failed {
            reason: "budget exhausted".into(),
        }),
        (TaskState::Running, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "cancelled while running".into(),
        }),
        (TaskState::WaitingSync, TaskState::Queued) => Some(TaskTransitionTrigger::SyncReady),
        (TaskState::WaitingSync, TaskState::Quarantined) => {
            Some(TaskTransitionTrigger::Quarantined {
                reason: "quarantined while waiting".into(),
            })
        }
        (TaskState::WaitingSync, TaskState::Failed) => Some(TaskTransitionTrigger::Failed {
            reason: "upstream failed".into(),
        }),
        (TaskState::WaitingSync, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "cancelled while waiting".into(),
        }),
        (TaskState::Paused, TaskState::Queued) => Some(TaskTransitionTrigger::ResumedFromPause),
        (TaskState::Paused, TaskState::Quarantined) => Some(TaskTransitionTrigger::Quarantined {
            reason: "quarantined while paused".into(),
        }),
        (TaskState::Paused, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "rejected by operator".into(),
        }),
        (TaskState::Recovering, TaskState::Queued) => {
            Some(TaskTransitionTrigger::RecoveryReadyToRequeue)
        }
        (TaskState::Recovering, TaskState::Paused) => {
            Some(TaskTransitionTrigger::RecoveryRequiresApproval {
                reason: "unreconciled effect".into(),
            })
        }
        (TaskState::Recovering, TaskState::Failed) => Some(TaskTransitionTrigger::Failed {
            reason: "checkpoint corrupt".into(),
        }),
        (TaskState::Conflicted, TaskState::Queued) => {
            Some(TaskTransitionTrigger::WorkspaceConflictResolved)
        }
        (TaskState::Conflicted, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "cancelled after conflict".into(),
        }),
        (TaskState::Conflicted, TaskState::Failed) => Some(TaskTransitionTrigger::Failed {
            reason: "conflict retries exhausted".into(),
        }),
        (TaskState::Conflicted, TaskState::Quarantined) => {
            Some(TaskTransitionTrigger::Quarantined {
                reason: "repeated bypass".into(),
            })
        }
        (TaskState::Quarantined, TaskState::Queued) => {
            Some(TaskTransitionTrigger::QuarantineCleared)
        }
        (TaskState::Quarantined, TaskState::Cancelled) => Some(TaskTransitionTrigger::Cancelled {
            reason: "cancelled in quarantine".into(),
        }),
        (TaskState::Quarantined, TaskState::Failed) => Some(TaskTransitionTrigger::Failed {
            reason: "failed in quarantine".into(),
        }),
        _ => None,
    }
}

/// Constructs any trigger targeting `to` (used to test illegal transitions).
fn any_trigger_to(to: TaskState) -> TaskTransitionTrigger {
    match to {
        TaskState::Created => panic!("no trigger targets Created"),
        TaskState::Queued => TaskTransitionTrigger::Admitted,
        TaskState::Running => TaskTransitionTrigger::Dispatched,
        TaskState::WaitingSync => TaskTransitionTrigger::BlockedOnSync {
            reason: "sync".into(),
        },
        TaskState::Paused => TaskTransitionTrigger::Paused {
            reason: "pause".into(),
        },
        TaskState::Recovering => TaskTransitionTrigger::RecoveryTriggered {
            reason: "recover".into(),
        },
        TaskState::Conflicted => TaskTransitionTrigger::WorkspaceConflicted {
            reason: "conflict".into(),
        },
        TaskState::Quarantined => TaskTransitionTrigger::Quarantined {
            reason: "quarantine".into(),
        },
        TaskState::Completed => TaskTransitionTrigger::Completed,
        TaskState::Failed => TaskTransitionTrigger::Failed {
            reason: "fail".into(),
        },
        TaskState::Cancelled => TaskTransitionTrigger::Cancelled {
            reason: "cancel".into(),
        },
    }
}

/// Helper to drive a fresh task into any `TaskState` via legal Section 27 transitions.
fn drive_to_state(target: TaskState) -> TaskRecord {
    let mut task = new_task();
    match target {
        TaskState::Created => {}
        TaskState::Queued => {
            task.transition(TaskTransitionTrigger::Admitted, fixed_time(1))
                .unwrap();
        }
        TaskState::Running => {
            task.transition(TaskTransitionTrigger::Admitted, fixed_time(1))
                .unwrap();
            task.transition(TaskTransitionTrigger::Dispatched, fixed_time(2))
                .unwrap();
        }
        TaskState::WaitingSync => {
            task = drive_to_state(TaskState::Running);
            task.transition(
                TaskTransitionTrigger::BlockedOnSync {
                    reason: "wait".into(),
                },
                fixed_time(3),
            )
            .unwrap();
        }
        TaskState::Paused => {
            task = drive_to_state(TaskState::Running);
            task.transition(
                TaskTransitionTrigger::Paused {
                    reason: "pause".into(),
                },
                fixed_time(3),
            )
            .unwrap();
        }
        TaskState::Recovering => {
            task = drive_to_state(TaskState::Running);
            task.transition(
                TaskTransitionTrigger::RecoveryTriggered {
                    reason: "crash".into(),
                },
                fixed_time(3),
            )
            .unwrap();
        }
        TaskState::Conflicted => {
            task = drive_to_state(TaskState::Running);
            task.transition(
                TaskTransitionTrigger::WorkspaceConflicted {
                    reason: "conflict".into(),
                },
                fixed_time(3),
            )
            .unwrap();
        }
        TaskState::Quarantined => {
            task = drive_to_state(TaskState::Running);
            task.transition(
                TaskTransitionTrigger::Quarantined {
                    reason: "quarantined".into(),
                },
                fixed_time(3),
            )
            .unwrap();
        }
        TaskState::Completed => {
            task = drive_to_state(TaskState::Running);
            task.transition(TaskTransitionTrigger::Completed, fixed_time(3))
                .unwrap();
        }
        TaskState::Failed => {
            task.transition(
                TaskTransitionTrigger::AdmissionRejected {
                    reason: "bad spec".into(),
                },
                fixed_time(1),
            )
            .unwrap();
        }
        TaskState::Cancelled => {
            task = drive_to_state(TaskState::Queued);
            task.transition(
                TaskTransitionTrigger::Cancelled {
                    reason: "cancelled".into(),
                },
                fixed_time(2),
            )
            .unwrap();
        }
    }
    assert_eq!(task.state, target);
    task
}

#[test]
fn exhaustive_section_27_transition_matrix() {
    let mut legal_count = 0usize;
    let mut illegal_count = 0usize;

    for &from in &TaskState::ALL {
        for &to in &TaskState::ALL {
            if to == TaskState::Created {
                // No trigger targets Created; verify can_transition_to is always false.
                assert!(!from.can_transition_to(to));
                illegal_count += 1;
                continue;
            }

            let mut task = drive_to_state(from);
            let epoch_before = task.attempt_epoch;
            let trigger = trigger_for(from, to);

            match trigger {
                Some(t) => {
                    assert!(from.can_transition_to(to), "{from} -> {to} should be legal");
                    let res = task.transition(t, fixed_time(10));
                    assert_eq!(res, Ok(to));
                    assert_eq!(task.state, to);
                    assert_eq!(task.updated_at, fixed_time(10));

                    if from == TaskState::Queued && to == TaskState::Running {
                        assert_eq!(task.attempt_epoch.as_u64(), epoch_before.as_u64() + 1);
                    } else {
                        assert_eq!(task.attempt_epoch, epoch_before);
                    }
                    legal_count += 1;
                }
                None => {
                    assert!(
                        !from.can_transition_to(to),
                        "{from} -> {to} should be illegal"
                    );
                    let err = task
                        .transition(any_trigger_to(to), fixed_time(10))
                        .unwrap_err();
                    assert_eq!(err.code(), "INVALID_TRANSITION");
                    assert!(!err.is_retryable());
                    assert_eq!(task.state, from);
                    assert_eq!(task.attempt_epoch, epoch_before);
                    illegal_count += 1;
                }
            }
        }
    }

    assert_eq!(
        legal_count, 29,
        "11-state FSM defines exactly 29 legal edges"
    );
    assert_eq!(illegal_count, 92, "121 - 29 = 92 illegal edges");
}

#[test]
fn created_to_queued_starts_at_epoch_zero() {
    let mut task = new_task();
    assert_eq!(task.attempt_epoch, AttemptEpoch::ZERO);
    task.transition(TaskTransitionTrigger::Admitted, fixed_time(1))
        .unwrap();
    assert_eq!(task.state, TaskState::Queued);
    assert_eq!(task.attempt_epoch, AttemptEpoch::ZERO);
}

#[test]
fn epoch_fencing_rejects_stale_and_future_epochs() {
    let mut task = drive_to_state(TaskState::Running);
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(1));

    // Recover and re-dispatch -> epoch becomes 2
    task.transition(
        TaskTransitionTrigger::RecoveryTriggered {
            reason: "crash".into(),
        },
        fixed_time(3),
    )
    .unwrap();
    task.transition(TaskTransitionTrigger::RecoveryReadyToRequeue, fixed_time(4))
        .unwrap();
    task.transition(TaskTransitionTrigger::Dispatched, fixed_time(5))
        .unwrap();
    assert_eq!(task.attempt_epoch, AttemptEpoch::new(2));

    // Stale epoch (1 < 2)
    let stale_err = task
        .transition_fenced(
            TaskTransitionTrigger::Completed,
            AttemptEpoch::new(1),
            fixed_time(6),
        )
        .unwrap_err();
    assert_eq!(
        stale_err,
        CoreError::StaleEpoch {
            expected: AttemptEpoch::new(2),
            presented: AttemptEpoch::new(1),
        }
    );
    assert_eq!(stale_err.code(), "STALE_EPOCH");
    assert!(!stale_err.is_retryable());
    assert_eq!(task.state, TaskState::Running);

    // Future epoch (3 > 2)
    let future_err = task
        .transition_fenced(
            TaskTransitionTrigger::Completed,
            AttemptEpoch::new(3),
            fixed_time(6),
        )
        .unwrap_err();
    assert_eq!(
        future_err,
        CoreError::InvalidEpoch {
            expected: AttemptEpoch::new(2),
            presented: AttemptEpoch::new(3),
        }
    );
    assert_eq!(future_err.code(), "INVALID_EPOCH");
    assert!(!future_err.is_retryable());
    assert_eq!(task.state, TaskState::Running);

    // Exact epoch (2 == 2) succeeds
    assert_eq!(
        task.transition_fenced(
            TaskTransitionTrigger::Completed,
            AttemptEpoch::new(2),
            fixed_time(6),
        ),
        Ok(TaskState::Completed)
    );
}

#[test]
fn error_codes_and_retryability_classification() {
    let retryable = [
        CoreError::RateLimited {
            reason: "429".into(),
        },
        CoreError::Backpressure {
            queue_depth: 10,
            max_queue_depth: 10,
        },
        CoreError::TransientStore {
            reason: "busy".into(),
        },
    ];
    for err in retryable {
        assert!(err.is_retryable(), "{} should be retryable", err.code());
    }

    let non_retryable = [
        CoreError::StaleEpoch {
            expected: AttemptEpoch::new(2),
            presented: AttemptEpoch::new(1),
        },
        CoreError::InvalidEpoch {
            expected: AttemptEpoch::new(1),
            presented: AttemptEpoch::new(2),
        },
        CoreError::CapabilityDenied {
            reason: "denied".into(),
        },
        CoreError::BudgetExceeded {
            scope: BudgetScope::Task,
            dimension: BudgetDimension::CostNanoUsd,
            requested: 100,
            available: 50,
        },
        CoreError::CheckpointIncompatible {
            reason: "v1 != v2".into(),
        },
        CoreError::CheckpointCorrupt {
            reason: "bad crc".into(),
        },
        CoreError::ConflictStaleVersion {
            expected: 1,
            actual: 2,
        },
    ];
    for err in non_retryable {
        assert!(
            !err.is_retryable(),
            "{} should not be retryable",
            err.code()
        );
    }
}

fn arb_trigger() -> impl Strategy<Value = TaskTransitionTrigger> {
    prop_oneof![
        Just(TaskTransitionTrigger::Admitted),
        Just(TaskTransitionTrigger::AdmissionRejected {
            reason: "rejected".into()
        }),
        Just(TaskTransitionTrigger::Dispatched),
        Just(TaskTransitionTrigger::BlockedOnSync {
            reason: "sync".into()
        }),
        Just(TaskTransitionTrigger::Paused {
            reason: "paused".into()
        }),
        Just(TaskTransitionTrigger::RecoveryTriggered {
            reason: "crash".into()
        }),
        Just(TaskTransitionTrigger::Completed),
        Just(TaskTransitionTrigger::Failed {
            reason: "failed".into()
        }),
        Just(TaskTransitionTrigger::Cancelled {
            reason: "cancelled".into()
        }),
        Just(TaskTransitionTrigger::SyncReady),
        Just(TaskTransitionTrigger::ResumedFromPause),
        Just(TaskTransitionTrigger::RecoveryReadyToRequeue),
        Just(TaskTransitionTrigger::RecoveryRequiresApproval {
            reason: "approval".into()
        }),
        Just(TaskTransitionTrigger::WorkspaceConflicted {
            reason: "conflict".into()
        }),
        Just(TaskTransitionTrigger::WorkspaceConflictResolved),
        Just(TaskTransitionTrigger::Quarantined {
            reason: "quarantine".into()
        }),
        Just(TaskTransitionTrigger::QuarantineCleared),
    ]
}

proptest! {
    #[test]
    fn prop_fsm_invariants_hold_under_arbitrary_sequences(
        triggers in prop::collection::vec(arb_trigger(), 1..64)
    ) {
        let mut task = new_task();
        let mut dispatch_count = 0u64;

        for (step, trigger) in triggers.into_iter().enumerate() {
            let prev_state = task.state;
            let prev_epoch = task.attempt_epoch;
            let target = trigger.target_state();
            let now = fixed_time(step as i64 + 1);

            let res = task.transition(trigger, now);

            if prev_state.can_transition_to(target) {
                prop_assert_eq!(res, Ok(target));
                prop_assert_eq!(task.state, target);

                if prev_state == TaskState::Queued && target == TaskState::Running {
                    dispatch_count += 1;
                    prop_assert_eq!(task.attempt_epoch.as_u64(), prev_epoch.as_u64() + 1);
                } else {
                    prop_assert_eq!(task.attempt_epoch, prev_epoch);
                }
            } else {
                prop_assert!(res.is_err());
                prop_assert_eq!(task.state, prev_state);
                prop_assert_eq!(task.attempt_epoch, prev_epoch);
            }

            // Terminal states never revert.
            if prev_state.is_terminal() {
                prop_assert_eq!(task.state, prev_state);
            }

            // Epoch strictly equals number of Queued -> Running dispatches.
            prop_assert_eq!(task.attempt_epoch.as_u64(), dispatch_count);
        }
    }

    #[test]
    fn prop_epoch_verify_enforces_total_order(current in 0u64..10_000, presented in 0u64..10_000) {
        let cur = AttemptEpoch::new(current);
        let pres = AttemptEpoch::new(presented);
        let res = cur.verify(pres);

        if presented < current {
            prop_assert_eq!(res, Err(CoreError::StaleEpoch { expected: cur, presented: pres }));
        } else if presented > current {
            prop_assert_eq!(res, Err(CoreError::InvalidEpoch { expected: cur, presented: pres }));
        } else {
            prop_assert_eq!(res, Ok(()));
        }
    }
}
