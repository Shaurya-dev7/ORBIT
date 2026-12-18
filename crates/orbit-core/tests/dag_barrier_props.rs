//! Pure unit and property tests for `orbit_core::dag` (`REQ-WFL-001`, `REQ-WFL-002`, `REQ-WFL-004`).

use std::collections::HashMap;

use orbit_core::{
    evaluate_barrier, evaluate_dag_readiness, validate_dag, BarrierDecision, BarrierId,
    BarrierSpec, BarrierTimeoutPolicy, DagFailurePolicy, DagNodeSnapshot, TaskId, TaskState,
    WorkflowId,
};
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn fixed_time(offset_secs: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000 + offset_secs).unwrap()
}

fn tid(n: u128) -> TaskId {
    TaskId::from_uuid(Uuid::from_u128(n))
}

#[test]
fn validate_dag_rejects_cycles_and_invalid_references() {
    // Self-loop
    let err = validate_dag(&["a".into()], &[("a".into(), "a".into())]).unwrap_err();
    assert_eq!(err.code(), "DAG_CYCLE_DETECTED");
    assert!(!err.is_retryable());

    // 2-node cycle
    let err = validate_dag(
        &["a".into(), "b".into()],
        &[("a".into(), "b".into()), ("b".into(), "a".into())],
    )
    .unwrap_err();
    assert_eq!(err.code(), "DAG_CYCLE_DETECTED");

    // 3-node cycle + disconnected component with cycle
    let err = validate_dag(
        &["root".into(), "x".into(), "y".into(), "z".into()],
        &[
            ("x".into(), "y".into()),
            ("y".into(), "z".into()),
            ("z".into(), "x".into()),
        ],
    )
    .unwrap_err();
    assert_eq!(err.code(), "DAG_CYCLE_DETECTED");

    // Unknown reference
    let err = validate_dag(&["a".into()], &[("missing".into(), "a".into())]).unwrap_err();
    assert_eq!(err.code(), "DAG_INVALID_REFERENCE");

    // Valid diamond A -> [B, C] -> D
    let topo = validate_dag(
        &["d".into(), "c".into(), "b".into(), "a".into()],
        &[
            ("a".into(), "b".into()),
            ("a".into(), "c".into()),
            ("b".into(), "d".into()),
            ("c".into(), "d".into()),
        ],
    )
    .unwrap();
    assert_eq!(topo[0], "a");
    assert_eq!(topo[3], "d");
}

#[test]
fn diamond_dag_readiness_and_all_three_failure_policies() {
    let (a, b, c, d, side) = (tid(1), tid(2), tid(3), tid(4), tid(5));
    let edges = vec![(a, b), (a, c), (b, d), (c, d)];

    // Only B completed, C still Running -> D must stay WaitingSync
    let act = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: c,
                state: TaskState::Running,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: d,
                state: TaskState::WaitingSync,
                blocked_on_barrier: false,
            },
        ],
        &edges,
        DagFailurePolicy::FailFast,
    );
    assert!(act.ready_to_queue.is_empty());
    assert!(act.cancel_tasks.is_empty());

    // Both B and C completed -> D unblocks
    let act = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: c,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: d,
                state: TaskState::WaitingSync,
                blocked_on_barrier: false,
            },
        ],
        &edges,
        DagFailurePolicy::FailFast,
    );
    assert_eq!(act.ready_to_queue, vec![d]);

    // Barrier-blocked parent must NOT be auto-queued by DAG readiness even with completed edges
    let act_barrier = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::WaitingSync,
                blocked_on_barrier: true,
            },
        ],
        &[(a, b)],
        DagFailurePolicy::FailFast,
    );
    assert!(act_barrier.ready_to_queue.is_empty());

    // FailFast cancels D AND unrelated queued sibling `side` when B fails
    let fail_fast = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::Failed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: c,
                state: TaskState::Running,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: d,
                state: TaskState::WaitingSync,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: side,
                state: TaskState::Queued,
                blocked_on_barrier: false,
            },
        ],
        &edges,
        DagFailurePolicy::FailFast,
    );
    assert!(fail_fast.ready_to_queue.is_empty());
    let cancelled: Vec<TaskId> = fail_fast.cancel_tasks.iter().map(|(id, _)| *id).collect();
    assert_eq!(cancelled, vec![d, side]);

    // CancelDownstream cancels D, leaves independent queued `side` untouched
    let cancel_down = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::Failed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: c,
                state: TaskState::Running,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: d,
                state: TaskState::WaitingSync,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: side,
                state: TaskState::Queued,
                blocked_on_barrier: false,
            },
        ],
        &edges,
        DagFailurePolicy::CancelDownstream,
    );
    assert_eq!(
        cancel_down
            .cancel_tasks
            .iter()
            .map(|(id, _)| *id)
            .collect::<Vec<_>>(),
        vec![d]
    );

    // ContinueWithError unblocks D once C also reaches a terminal state
    let cont = evaluate_dag_readiness(
        &[
            DagNodeSnapshot {
                task_id: a,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: b,
                state: TaskState::Failed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: c,
                state: TaskState::Completed,
                blocked_on_barrier: false,
            },
            DagNodeSnapshot {
                task_id: d,
                state: TaskState::WaitingSync,
                blocked_on_barrier: false,
            },
        ],
        &edges,
        DagFailurePolicy::ContinueWithError,
    );
    assert!(cont.cancel_tasks.is_empty());
    assert_eq!(cont.ready_to_queue, vec![d]);
}

#[test]
fn quorum_barrier_satisfaction_impossibility_and_timeout_policies() {
    let wf = WorkflowId::from_uuid(Uuid::from_u128(1));
    let owner = tid(99);
    let (c1, c2, c3) = (tid(101), tid(102), tid(103));
    let now = fixed_time(100);

    let bad = BarrierSpec {
        barrier_id: BarrierId::from_uuid(Uuid::from_u128(1)),
        workflow_id: wf,
        owner_task_id: owner,
        watched_task_ids: vec![c1, c2],
        quorum_count: 3,
        on_timeout: BarrierTimeoutPolicy::Fail,
        timeout_at: None,
    };
    assert_eq!(bad.validate().unwrap_err().code(), "BARRIER_INVALID_QUORUM");

    let spec_fail = BarrierSpec {
        barrier_id: BarrierId::from_uuid(Uuid::from_u128(2)),
        workflow_id: wf,
        owner_task_id: owner,
        watched_task_ids: vec![c1, c2, c3],
        quorum_count: 2,
        on_timeout: BarrierTimeoutPolicy::Fail,
        timeout_at: Some(now + Duration::seconds(10)),
    };
    spec_fail.validate().unwrap();

    // 2 of 3 complete even while 3rd is still Running -> Satisfied!
    let mut states = HashMap::from([
        (c1, TaskState::Completed),
        (c2, TaskState::Completed),
        (c3, TaskState::Running),
    ]);
    assert_eq!(
        evaluate_barrier(&spec_fail, &states, now),
        BarrierDecision::Satisfied {
            completed_ids: vec![c1, c2],
            failed_ids: vec![],
        }
    );

    // 2 failed + 1 running -> quorum 2 impossible -> Failed immediately before timeout
    states.insert(c1, TaskState::Failed);
    states.insert(c2, TaskState::Cancelled);
    states.insert(c3, TaskState::Running);
    assert!(matches!(
        evaluate_barrier(&spec_fail, &states, now),
        BarrierDecision::Failed { .. }
    ));

    // Timeout with ProceedWithCompleted returns partial completed set
    let mut spec_proceed = spec_fail;
    spec_proceed.on_timeout = BarrierTimeoutPolicy::ProceedWithCompleted;
    states.insert(c1, TaskState::Completed);
    states.insert(c2, TaskState::Running);
    states.insert(c3, TaskState::Queued);
    assert_eq!(
        evaluate_barrier(&spec_proceed, &states, now),
        BarrierDecision::Waiting
    );
    assert_eq!(
        evaluate_barrier(&spec_proceed, &states, now + Duration::seconds(10)),
        BarrierDecision::TimedOutProceed {
            completed_ids: vec![c1],
            failed_ids: vec![],
        }
    );
}

proptest! {
    #[test]
    fn prop_dag_topological_order_always_respects_all_edges(n in 2usize..=12, edge_mask in prop::collection::vec(any::<bool>(), 66)) {
        // Generate random forward-only edges i < j (guaranteed acyclic)
        let nodes: Vec<String> = (0..n).map(|i| format!("n{i}")).collect();
        let mut edges = Vec::new();
        let mut idx = 0usize;
        for i in 0..n {
            for j in (i + 1)..n {
                if edge_mask[idx % edge_mask.len()] {
                    edges.push((nodes[i].clone(), nodes[j].clone()));
                }
                idx += 1;
            }
        }
        let topo = validate_dag(&nodes, &edges).unwrap();
        let pos: HashMap<String, usize> = topo.iter().enumerate().map(|(p, k)| (k.clone(), p)).collect();
        for (u, v) in &edges {
            prop_assert!(pos[u] < pos[v]);
        }
    }
}
