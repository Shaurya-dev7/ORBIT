//! Unit & property tests for `orbit_core::scheduler` (`REQ-SCH-001`–`REQ-SCH-005`).

use std::collections::{BTreeMap, HashMap};

use orbit_core::{
    check_admission, effective_priority, select_best_worker, select_preemption_victim,
    worker_matches_requirements, worker_matches_tags, AgentId, DrrScheduler, FairnessConfig,
    QueuedTaskCandidate, RunningTaskCandidate, RunningTaskSlot, TaskId, TaskPriority, TaskRecord,
    TaskState, TaskTransitionTrigger, WorkerNodeDescriptor, WorkerSlot, WorkflowId,
};
use proptest::prelude::*;
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

fn fixed_time(secs_offset: i64) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(1_760_000_000 + secs_offset).unwrap()
}

fn make_cand(
    idx: usize,
    wf: WorkflowId,
    ag: AgentId,
    priority: TaskPriority,
    created_offset: i64,
    deadline_at: Option<OffsetDateTime>,
    required_tags: Vec<String>,
) -> QueuedTaskCandidate {
    QueuedTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(1000 + idx as u128)),
        workflow_id: wf,
        agent_id: ag,
        priority,
        created_at: fixed_time(created_offset),
        deadline_at,
        required_tags,
        runtime: "python".to_string(),
    }
}

#[test]
fn noisy_neighbor_fairness_interleaves_workflows_across_ticks() {
    let wf_a = WorkflowId::from_uuid(Uuid::from_u128(1));
    let wf_b = WorkflowId::from_uuid(Uuid::from_u128(2));
    let ag = AgentId::from_uuid(Uuid::from_u128(10));

    let mut queued = Vec::new();
    for i in 0..20 {
        queued.push(make_cand(
            i,
            wf_a,
            ag,
            TaskPriority::Normal,
            i as i64,
            None,
            vec![],
        ));
    }
    for j in 0..5 {
        queued.push(make_cand(
            100 + j,
            wf_b,
            ag,
            TaskPriority::Normal,
            20 + j as i64,
            None,
            vec![],
        ));
    }

    let cfg = FairnessConfig {
        max_global_concurrency: 2,
        max_per_workflow_concurrency: 2,
        max_per_agent_concurrency: 2,
        ..Default::default()
    };

    let mut drr = DrrScheduler::new();
    let mut dispatch_order = Vec::new();
    let mut wf_by_task = HashMap::new();
    for q in &queued {
        wf_by_task.insert(q.task_id, q.workflow_id);
    }

    // Simulate tick-by-tick draining where 2 tasks can run at a time
    while !queued.is_empty() {
        let mut workers = vec![WorkerSlot {
            worker_id: None,
            runtime_key: "python".into(),
            capabilities_tags: vec![],
            free_slots: 2,
        }];
        let out = drr.select_dispatches(&[], &queued, &mut workers, false, &cfg, fixed_time(100));
        assert!(!out.dispatches.is_empty());
        for d in out.dispatches {
            dispatch_order.push(wf_by_task[&d.task_id]);
            queued.retain(|q| q.task_id != d.task_id);
        }
    }

    // Workflow B's 5 tasks must interleave within the first 10 dispatches instead of waiting behind all 20 of A
    let first_10_b = dispatch_order[..10].iter().filter(|&&w| w == wf_b).count();
    assert_eq!(
        first_10_b, 5,
        "expected all 5 wf_b tasks in first 10 picks: {dispatch_order:?}"
    );
}

#[test]
fn critical_priority_and_deadline_boost_take_precedence() {
    let wf_a = WorkflowId::from_uuid(Uuid::from_u128(1));
    let wf_b = WorkflowId::from_uuid(Uuid::from_u128(2));
    let ag = AgentId::from_uuid(Uuid::from_u128(10));
    let now = fixed_time(100);

    let low_plain = make_cand(1, wf_a, ag, TaskPriority::Low, 1, None, vec![]);
    let low_urgent = make_cand(
        2,
        wf_b,
        ag,
        TaskPriority::Low,
        2,
        Some(now + Duration::seconds(10)), // within 30s boost window -> Normal
        vec![],
    );
    let low_expired = make_cand(
        3,
        wf_a,
        ag,
        TaskPriority::Low,
        0,
        Some(now - Duration::seconds(1)), // expired -> NOT boosted
        vec![],
    );
    let crit = make_cand(4, wf_b, ag, TaskPriority::Critical, 50, None, vec![]);

    assert_eq!(
        effective_priority(TaskPriority::Low, low_urgent.deadline_at, now, 30),
        TaskPriority::Normal
    );
    assert_eq!(
        effective_priority(TaskPriority::Low, low_expired.deadline_at, now, 30),
        TaskPriority::Low
    );

    let queued = vec![low_plain, low_urgent.clone(), low_expired, crit.clone()];
    let cfg = FairnessConfig {
        max_global_concurrency: 2,
        max_per_workflow_concurrency: 4,
        max_per_agent_concurrency: 4,
        deadline_boost_window_secs: 30,
        ..Default::default()
    };

    let mut drr = DrrScheduler::new();
    let out = drr.select_dispatches(&[], &queued, &mut [], true, &cfg, now);
    assert_eq!(out.dispatches.len(), 2);
    assert_eq!(out.dispatches[0].task_id, crit.task_id);
    assert_eq!(out.dispatches[0].effective_priority, TaskPriority::Critical);
    assert_eq!(out.dispatches[1].task_id, low_urgent.task_id);
    assert_eq!(out.dispatches[1].effective_priority, TaskPriority::Normal);
}

#[test]
fn placement_tags_never_dispatch_to_untagged_workers() {
    let wf = WorkflowId::from_uuid(Uuid::from_u128(1));
    let ag = AgentId::from_uuid(Uuid::from_u128(10));
    let now = fixed_time(100);

    let gpu_task = make_cand(1, wf, ag, TaskPriority::High, 1, None, vec!["gpu".into()]);
    let plain_task = make_cand(2, wf, ag, TaskPriority::Normal, 2, None, vec![]);

    let mut workers_untagged = vec![WorkerSlot {
        worker_id: Some(Uuid::from_u128(99)),
        runtime_key: "python".into(),
        capabilities_tags: vec!["cpu".into()],
        free_slots: 4,
    }];

    let cfg = FairnessConfig::default();
    let mut drr = DrrScheduler::new();
    let out1 = drr.select_dispatches(
        &[],
        &[gpu_task.clone(), plain_task.clone()],
        &mut workers_untagged,
        false,
        &cfg,
        now,
    );
    // GPU task must stay queued; untagged worker only runs plain_task
    assert_eq!(out1.dispatches.len(), 1);
    assert_eq!(out1.dispatches[0].task_id, plain_task.task_id);

    let gpu_worker_id = Uuid::from_u128(888);
    let mut workers_mixed = vec![
        WorkerSlot {
            worker_id: Some(Uuid::from_u128(99)),
            runtime_key: "python".into(),
            capabilities_tags: vec![],
            free_slots: 4,
        },
        WorkerSlot {
            worker_id: Some(gpu_worker_id),
            runtime_key: "python".into(),
            capabilities_tags: vec!["gpu".into(), "cuda".into()],
            free_slots: 2,
        },
    ];

    let out2 = drr.select_dispatches(
        &[],
        std::slice::from_ref(&gpu_task),
        &mut workers_mixed,
        false,
        &cfg,
        now,
    );
    assert_eq!(out2.dispatches.len(), 1);
    assert_eq!(out2.dispatches[0].task_id, gpu_task.task_id);
    assert_eq!(out2.dispatches[0].target_worker_id, Some(gpu_worker_id));
    assert!(worker_matches_tags(
        &["gpu".into(), "region:us".into()],
        &["gpu".into()]
    ));
    assert!(!worker_matches_tags(&["cpu".into()], &["gpu".into()]));
}

#[test]
fn check_admission_returns_retryable_backpressure_at_cap() {
    assert!(check_admission(0, 3).is_ok());
    assert!(check_admission(2, 3).is_ok());
    let err = check_admission(3, 3).unwrap_err();
    assert_eq!(err.code(), "BACKPRESSURE");
    assert!(err.is_retryable());
}

proptest! {
    #[test]
    fn prop_concurrency_caps_never_exceeded(
        max_global in 1usize..=8,
        max_wf in 1usize..=6,
        max_ag in 1usize..=6,
        n_running in 0usize..=6,
        n_queued in 1usize..=24,
    ) {
        let wfs = [
            WorkflowId::from_uuid(Uuid::from_u128(1)),
            WorkflowId::from_uuid(Uuid::from_u128(2)),
            WorkflowId::from_uuid(Uuid::from_u128(3)),
        ];
        let ags = [
            AgentId::from_uuid(Uuid::from_u128(11)),
            AgentId::from_uuid(Uuid::from_u128(12)),
        ];

        // Construct valid initial running state within caps
        let mut running = Vec::new();
        let mut wf_cur: HashMap<WorkflowId, usize> = HashMap::new();
        let mut ag_cur: HashMap<AgentId, usize> = HashMap::new();
        for i in 0..n_running {
            if running.len() >= max_global {
                break;
            }
            let wf = wfs[i % wfs.len()];
            let ag = ags[i % ags.len()];
            if *wf_cur.get(&wf).unwrap_or(&0) < max_wf && *ag_cur.get(&ag).unwrap_or(&0) < max_ag {
                running.push(RunningTaskSlot { workflow_id: wf, agent_id: ag });
                *wf_cur.entry(wf).or_insert(0) += 1;
                *ag_cur.entry(ag).or_insert(0) += 1;
            }
        }

        let mut queued = Vec::new();
        for i in 0..n_queued {
            let wf = wfs[i % wfs.len()];
            let ag = ags[(i / 2) % ags.len()];
            let prio = match i % 4 {
                0 => TaskPriority::Low,
                1 => TaskPriority::Normal,
                2 => TaskPriority::High,
                _ => TaskPriority::Critical,
            };
            queued.push(make_cand(i, wf, ag, prio, i as i64, None, vec![]));
        }

        let cfg = FairnessConfig {
            max_global_concurrency: max_global,
            max_per_workflow_concurrency: max_wf,
            max_per_agent_concurrency: max_ag,
            ..Default::default()
        };

        let mut drr = DrrScheduler::new();
        let out = drr.select_dispatches(&running, &queued, &mut [], true, &cfg, fixed_time(100));

        let by_id: HashMap<TaskId, &QueuedTaskCandidate> = queued.iter().map(|q| (q.task_id, q)).collect();
        let total_after = running.len() + out.dispatches.len();
        prop_assert!(total_after <= max_global);

        for d in &out.dispatches {
            let q = by_id[&d.task_id];
            *wf_cur.entry(q.workflow_id).or_insert(0) += 1;
            *ag_cur.entry(q.agent_id).or_insert(0) += 1;
        }
        for (_, cnt) in wf_cur {
            prop_assert!(cnt <= max_wf);
        }
        for (_, cnt) in ag_cur {
            prop_assert!(cnt <= max_ag);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn make_node(
    id: &str,
    runtime: &str,
    max_concurrency: u32,
    active_tasks: u32,
    tags: &[&str],
    labels: &[(&str, &str)],
    cpu_load_pct: Option<f32>,
    healthy: bool,
    draining: bool,
) -> WorkerNodeDescriptor {
    let mut map = BTreeMap::new();
    for (k, v) in labels {
        map.insert((*k).to_string(), (*v).to_string());
    }
    WorkerNodeDescriptor {
        worker_id: id.to_string(),
        runtime: runtime.to_string(),
        is_remote: true,
        max_concurrency,
        active_tasks,
        capabilities_tags: tags.iter().map(|s| (*s).to_string()).collect(),
        labels: map,
        cpu_load_pct,
        memory_rss_bytes: None,
        healthy,
        draining,
    }
}

#[test]
fn multinode_requirements_and_least_loaded_selection() {
    let node_a = make_node(
        "node-a",
        "mock",
        4,
        2, // 50%
        &["cpu"],
        &[("region", "us-east")],
        Some(20.0),
        true,
        false,
    );
    let node_b = make_node(
        "node-b",
        "mock",
        2,
        1, // 50%, higher cpu
        &["gpu", "arch=arm64"],
        &[("region", "eu-west")],
        Some(80.0),
        true,
        false,
    );
    let node_c = make_node(
        "node-c",
        "mock",
        4,
        1, // 25% — least loaded!
        &["gpu"],
        &[("region", "eu-west"), ("arch", "arm64")],
        Some(60.0),
        true,
        false,
    );
    let node_drained = make_node(
        "node-d",
        "mock",
        8,
        0, // 0% but draining!
        &["gpu"],
        &[("region", "eu-west"), ("arch", "arm64")],
        Some(1.0),
        true,
        true,
    );

    let req = vec!["gpu".into(), "region=eu-west".into(), "arch=arm64".into()];
    assert!(!worker_matches_requirements(&node_a, "mock", &req));
    assert!(worker_matches_requirements(&node_b, "mock", &req));
    assert!(worker_matches_requirements(&node_c, "mock", &req));
    assert!(!worker_matches_requirements(&node_drained, "mock", &req));

    let pool = vec![node_a, node_b.clone(), node_c.clone(), node_drained];
    let picked = select_best_worker(&pool, "mock", &req).expect("should match node-c");
    assert_eq!(picked.worker_id, "node-c");

    // Equal utilization ratio tie-breaks by cpu_load_pct (None treated as 50.0)
    let t1 = make_node("w-1", "mock", 2, 1, &[], &[], Some(55.0), true, false);
    let t2 = make_node("w-2", "mock", 2, 1, &[], &[], None, true, false); // neutral 50.0
    let t3 = make_node("w-3", "mock", 2, 1, &[], &[], Some(50.0), true, false);
    let tied = vec![t1, t2, t3];
    // w-2 (None -> 50.0) vs w-3 (50.0) tie-breaks lexicographically -> w-2
    assert_eq!(
        select_best_worker(&tied, "mock", &[]).unwrap().worker_id,
        "w-2"
    );
}

#[test]
fn preemption_prefers_low_skips_high_critical_and_guards_inflight_effects() {
    let workers = vec![make_node(
        "w-1",
        "mock",
        2,
        2,
        &["gpu"],
        &[],
        None,
        true,
        false,
    )];
    let low_inflight = RunningTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(1)),
        worker_id: "w-1".into(),
        priority: TaskPriority::Low,
        started_at: fixed_time(50),
        has_inflight_effect: true, // MUST be skipped (INV-05)
    };
    let high_task = RunningTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(2)),
        worker_id: "w-1".into(),
        priority: TaskPriority::High, // NEVER preempted
        started_at: fixed_time(60),
        has_inflight_effect: false,
    };
    let normal_task = RunningTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(3)),
        worker_id: "w-1".into(),
        priority: TaskPriority::Normal,
        started_at: fixed_time(40),
        has_inflight_effect: false,
    };
    let low_old = RunningTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(4)),
        worker_id: "w-1".into(),
        priority: TaskPriority::Low,
        started_at: fixed_time(10),
        has_inflight_effect: false,
    };
    let low_new = RunningTaskCandidate {
        task_id: TaskId::from_uuid(Uuid::from_u128(5)),
        worker_id: "w-1".into(),
        priority: TaskPriority::Low,
        started_at: fixed_time(30),
        has_inflight_effect: false,
    };

    // Only High / inflight Low -> None
    let blocked = vec![low_inflight.clone(), high_task.clone()];
    assert!(select_preemption_victim(
        TaskPriority::Critical,
        "mock",
        &["gpu".into()],
        &workers,
        &blocked
    )
    .is_none());

    // Non-Critical incoming never preempts
    let all = vec![
        low_inflight,
        high_task,
        normal_task,
        low_old,
        low_new.clone(),
    ];
    assert!(
        select_preemption_victim(TaskPriority::High, "mock", &["gpu".into()], &workers, &all)
            .is_none()
    );

    // Critical prefers Low over Normal, and most recently started Low (low_new)
    let victim = select_preemption_victim(
        TaskPriority::Critical,
        "mock",
        &["gpu".into()],
        &workers,
        &all,
    )
    .expect("should pick low_new");
    assert_eq!(victim.task_id, low_new.task_id);

    // FSM cooperative Preempt trigger transitions Running -> Queued keeping attempt_epoch intact
    let mut rec = TaskRecord::new(
        low_new.task_id,
        WorkflowId::from_uuid(Uuid::from_u128(1)),
        AgentId::from_uuid(Uuid::from_u128(1)),
        fixed_time(0),
    );
    rec.transition(TaskTransitionTrigger::Admitted, fixed_time(1))
        .unwrap();
    rec.transition(TaskTransitionTrigger::Dispatched, fixed_time(2))
        .unwrap();
    assert_eq!(rec.attempt_epoch.as_u64(), 1);
    let next = rec
        .transition(
            TaskTransitionTrigger::Preempt {
                reason: "preempted by critical".into(),
            },
            fixed_time(3),
        )
        .unwrap();
    assert_eq!(next, TaskState::Queued);
    assert_eq!(rec.attempt_epoch.as_u64(), 1);
    // Next dispatch bumps epoch to 2
    rec.transition(TaskTransitionTrigger::Dispatched, fixed_time(4))
        .unwrap();
    assert_eq!(rec.attempt_epoch.as_u64(), 2);
}
