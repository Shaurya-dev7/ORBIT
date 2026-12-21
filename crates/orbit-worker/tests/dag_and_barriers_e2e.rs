//! E2E tests for Acyclic Task DAGs, Failure Policies, Startup WaitingSync Preservation,
//! Child Privilege Escalation & Taint Inheritance, and Quorum Barriers
//! (`REQ-WFL-001`, `REQ-WFL-002`, `REQ-WFL-004`, `INV-06`).

use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BarrierId, BarrierStatus, BarrierTimeoutPolicy,
    BudgetLimits, Capability, CapabilityGrant, CapabilitySet, ContentDigest, DagFailurePolicy,
    EventKind, GrantId, IdempotencyKey, TaintState, TaskId, TaskState, TaskTransitionTrigger,
    WildcardPolicy, WorkflowId,
};
use orbit_state::{
    CreateBarrierParams, DagNodeInsertParams, SpawnChildParams, SqliteStore, StateError,
    StateStore, SubmitDagParams,
};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::{Duration as TimeDuration, OffsetDateTime};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn mock_worker_bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_orbit_mock_worker"))
}

fn digest_of(label: &str) -> ContentDigest {
    let mut s = format!("{label:0<64}");
    s.truncate(64);
    let hex_str: String = s
        .bytes()
        .map(|b| match b {
            b'0'..=b'9' | b'a'..=b'f' => b as char,
            _ => 'a',
        })
        .collect();
    ContentDigest::new(hex_str).unwrap()
}

fn sample_agent(agent_id: AgentId, ceiling: CapabilitySet) -> AgentSpec {
    AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "dag-mock".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "mock:run".to_string(),
        capability_ceiling: ceiling,
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    }
}

fn dag_node(
    key: &str,
    agent_id: AgentId,
    deps: Vec<&str>,
    input: serde_json::Value,
) -> DagNodeInsertParams {
    DagNodeInsertParams {
        task_id: TaskId::from_uuid(Uuid::new_v4()),
        node_key: key.to_string(),
        agent_id,
        agent_version: "1.0.0".to_string(),
        priority: "normal".to_string(),
        idempotency_key: IdempotencyKey::new(format!("dag-node-{key}-{}", Uuid::new_v4())).unwrap(),
        request_digest: digest_of("aaaa"),
        input_json: input,
        depends_on: deps.into_iter().map(str::to_string).collect(),
        requested_caps: CapabilitySet::new(),
        budget_limits: BudgetLimits::default(),
        deadline_at: None,
        required_tags: Vec::new(),
    }
}

async fn wait_terminal(store: &SqliteStore, tid: TaskId) -> TaskState {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let task = store.get_task(tid).await.unwrap().unwrap();
        if task.record.state.is_terminal() {
            return task.record.state;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for task {tid} (state={:?})",
            task.record.state
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn cycle_rejection_leaves_zero_tasks_in_sqlite() {
    let dir = TempDir::new().unwrap();
    let store = SqliteStore::connect(&dir.path().join("orbit.db"), false)
        .await
        .unwrap();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&sample_agent(agent_id, CapabilitySet::new()))
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let err = store
        .submit_dag(SubmitDagParams {
            workflow_id: wf_id,
            failure_policy: DagFailurePolicy::FailFast,
            nodes: vec![
                dag_node("a", agent_id, vec!["b"], serde_json::json!({})),
                dag_node("b", agent_id, vec!["a"], serde_json::json!({})),
            ],
            traceparent: None,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap_err();

    match err {
        StateError::Core(ce) => assert_eq!(ce.code(), "DAG_CYCLE_DETECTED"),
        other => panic!("expected DAG_CYCLE_DETECTED, got {other:?}"),
    }
    assert!(store.list_tasks(None).await.unwrap().is_empty());
}

#[tokio::test]
async fn diamond_dag_propagates_outputs_and_startup_preserves_waiting_sync() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&sample_agent(agent_id, CapabilitySet::new()))
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let res = store
        .submit_dag(SubmitDagParams {
            workflow_id: wf_id,
            failure_policy: DagFailurePolicy::FailFast,
            nodes: vec![
                dag_node(
                    "a",
                    agent_id,
                    vec![],
                    serde_json::json!({"behavior": "succeed", "value": 10}),
                ),
                dag_node(
                    "b",
                    agent_id,
                    vec!["a"],
                    serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 40, "value": 20}),
                ),
                dag_node(
                    "c",
                    agent_id,
                    vec!["a"],
                    serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 100, "value": 30}),
                ),
                dag_node(
                    "d",
                    agent_id,
                    vec!["b", "c"],
                    serde_json::json!({"behavior": "succeed", "value": 40}),
                ),
            ],
            traceparent: None,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();

    let tid_a = res.task_ids_by_node["a"];
    let tid_b = res.task_ids_by_node["b"];
    let tid_c = res.task_ids_by_node["c"];
    let tid_d = res.task_ids_by_node["d"];

    assert_eq!(res.root_task_ids, vec![tid_a]);
    assert_eq!(res.waiting_task_ids.len(), 3);
    assert_eq!(
        store.get_task(tid_d).await.unwrap().unwrap().record.state,
        TaskState::WaitingSync
    );

    // Startup reconciliation must preserve WaitingSync tasks untouched across daemon restart
    let rec = store
        .reconcile_on_startup(OffsetDateTime::now_utc())
        .await
        .unwrap();
    assert_eq!(rec.tasks_marked_recovering, 0);
    assert_eq!(
        store.get_task(tid_d).await.unwrap().unwrap().record.state,
        TaskState::WaitingSync
    );

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 2,
        max_per_agent_concurrency: 2,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    assert_eq!(wait_terminal(&store, tid_d).await, TaskState::Completed);

    let task_b = store.get_task(tid_b).await.unwrap().unwrap();
    let task_c = store.get_task(tid_c).await.unwrap().unwrap();
    let task_d = store.get_task(tid_d).await.unwrap().unwrap();
    assert_eq!(task_b.record.state, TaskState::Completed);
    assert_eq!(task_c.record.state, TaskState::Completed);

    let d_out = task_d.output_json.unwrap();
    assert_eq!(d_out["dependency_outputs"]["b"]["value"], 20);
    assert_eq!(d_out["dependency_outputs"]["c"]["value"], 30);

    shutdown.cancel();
    let _ = jh.await;
}

#[tokio::test]
async fn dag_failure_policies_cancel_downstream_and_fail_fast() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&sample_agent(agent_id, CapabilitySet::new()))
        .await
        .unwrap();

    // 1. CancelDownstream: failing B cancels D, leaves independent queued/running sibling S intact
    let wf_cd = WorkflowId::from_uuid(Uuid::new_v4());
    let cd = store
        .submit_dag(SubmitDagParams {
            workflow_id: wf_cd,
            failure_policy: DagFailurePolicy::CancelDownstream,
            nodes: vec![
                dag_node(
                    "b",
                    agent_id,
                    vec![],
                    serde_json::json!({"behavior": "fail"}),
                ),
                dag_node(
                    "d",
                    agent_id,
                    vec!["b"],
                    serde_json::json!({"behavior": "succeed"}),
                ),
                dag_node(
                    "s",
                    agent_id,
                    vec![],
                    serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 80}),
                ),
            ],
            traceparent: None,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();

    // 2. FailFast: failing B (high priority) immediately cancels both waiting D and queued sibling Q (low priority)
    let wf_ff = WorkflowId::from_uuid(Uuid::new_v4());
    let mut node_b = dag_node(
        "b",
        agent_id,
        vec!["root"],
        serde_json::json!({"behavior": "fail", "sleep_ms": 20}),
    );
    node_b.priority = "high".to_string();
    let mut node_q = dag_node(
        "q",
        agent_id,
        vec!["root"],
        serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 150}),
    );
    node_q.priority = "low".to_string();
    let ff = store
        .submit_dag(SubmitDagParams {
            workflow_id: wf_ff,
            failure_policy: DagFailurePolicy::FailFast,
            nodes: vec![
                dag_node(
                    "root",
                    agent_id,
                    vec![],
                    serde_json::json!({"behavior": "succeed"}),
                ),
                node_b,
                dag_node(
                    "d",
                    agent_id,
                    vec!["b"],
                    serde_json::json!({"behavior": "succeed"}),
                ),
                node_q,
            ],
            traceparent: None,
            now: OffsetDateTime::now_utc(),
        })
        .await
        .unwrap();

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 1,
        max_per_agent_concurrency: 1,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    assert_eq!(
        wait_terminal(&store, cd.task_ids_by_node["b"]).await,
        TaskState::Failed
    );
    assert_eq!(
        wait_terminal(&store, cd.task_ids_by_node["d"]).await,
        TaskState::Cancelled
    );
    assert_eq!(
        wait_terminal(&store, cd.task_ids_by_node["s"]).await,
        TaskState::Completed
    );

    let d_events = store
        .list_events_for_task(cd.task_ids_by_node["d"])
        .await
        .unwrap();
    assert!(d_events
        .iter()
        .any(|e| e.kind == EventKind::DownstreamCancelled));

    assert_eq!(
        wait_terminal(&store, ff.task_ids_by_node["b"]).await,
        TaskState::Failed
    );
    assert_eq!(
        wait_terminal(&store, ff.task_ids_by_node["d"]).await,
        TaskState::Cancelled
    );
    assert_eq!(
        wait_terminal(&store, ff.task_ids_by_node["q"]).await,
        TaskState::Cancelled
    );

    shutdown.cancel();
    let _ = jh.await;
}

#[tokio::test]
async fn child_capability_escalation_denied_and_quorum_barrier_resolves_early() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let now = OffsetDateTime::now_utc();
    let exp = now + TimeDuration::hours(1);

    let small_cap = Capability::llm("mock-small", WildcardPolicy::Deny).unwrap();
    let large_cap = Capability::llm("mock-large", WildcardPolicy::Deny).unwrap();

    let mut ceiling = CapabilitySet::new();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: small_cap.clone(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    ceiling
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: large_cap.clone(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&sample_agent(agent_id, ceiling))
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    let mut parent_caps = CapabilitySet::new();
    parent_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: small_cap.clone(),
            expires_at: exp,
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();

    let parent_tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(orbit_state::SubmitTaskParams {
            task_id: parent_tid,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("parent-1").unwrap(),
            request_digest: digest_of("aaaa"),
            input_json: serde_json::json!({}),
            requested_caps: parent_caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(parent_tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(parent_tid, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();
    // Mark parent tainted
    store
        .update_task_taint(
            parent_tid,
            &TaintState::Tainted {
                sources: vec!["untrusted-web".into()],
            },
            now,
        )
        .await
        .unwrap();

    // Escalation attempt: requesting mock-large when parent only holds mock-small -> CAPABILITY_ESCALATION_DENIED
    let esc_err = store
        .spawn_child_task(SpawnChildParams {
            child_task_id: TaskId::from_uuid(Uuid::new_v4()),
            parent_task_id: parent_tid,
            parent_epoch: AttemptEpoch::new(1),
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("child-escalate").unwrap(),
            request_digest: digest_of("bbbb"),
            input_json: serde_json::json!({}),
            requested_grant_specs: vec![(GrantId::from_uuid(Uuid::new_v4()), large_cap, exp)],
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            traceparent: None,
            now,
        })
        .await
        .unwrap_err();
    match esc_err {
        StateError::Core(ce) => assert_eq!(ce.code(), "CAPABILITY_ESCALATION_DENIED"),
        other => panic!("expected CAPABILITY_ESCALATION_DENIED, got {other:?}"),
    }

    // Spawn 3 attenuated children and verify monotonic taint inheritance
    let mut children = Vec::new();
    for i in 0..3 {
        let input = if i == 2 {
            serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 1500, "value": i})
        } else {
            serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 30, "value": i})
        };
        let child = store
            .spawn_child_task(SpawnChildParams {
                child_task_id: TaskId::from_uuid(Uuid::new_v4()),
                parent_task_id: parent_tid,
                parent_epoch: AttemptEpoch::new(1),
                agent_id,
                agent_version: "1.0.0".into(),
                priority: "normal".into(),
                idempotency_key: IdempotencyKey::new(format!("child-ok-{i}")).unwrap(),
                request_digest: digest_of("cccc"),
                input_json: input,
                requested_grant_specs: vec![(
                    GrantId::from_uuid(Uuid::new_v4()),
                    small_cap.clone(),
                    exp,
                )],
                budget_limits: BudgetLimits::default(),
                deadline_at: None,
                required_tags: vec![],
                traceparent: None,
                now,
            })
            .await
            .unwrap();
        assert!(matches!(child.taint_state, TaintState::Tainted { .. }));
        children.push(child.record.id);
    }

    // Parent creates quorum=2 barrier -> transitions Running -> WaitingSync immediately
    let barrier = store
        .create_barrier(CreateBarrierParams {
            barrier_id: BarrierId::from_uuid(Uuid::new_v4()),
            owner_task_id: parent_tid,
            owner_epoch: AttemptEpoch::new(1),
            barrier_key: Some("fanin".into()),
            watched_task_ids: children.clone(),
            quorum_count: 2,
            on_timeout: BarrierTimeoutPolicy::Fail,
            timeout_at: None,
            now,
        })
        .await
        .unwrap();
    assert_eq!(barrier.status, BarrierStatus::Waiting);
    assert_eq!(
        store
            .get_task(parent_tid)
            .await
            .unwrap()
            .unwrap()
            .record
            .state,
        TaskState::WaitingSync
    );

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 2,
        max_per_agent_concurrency: 2,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    // Parent resolves and completes once 2 fast children finish, BEFORE 1.5s straggler
    assert_eq!(
        wait_terminal(&store, parent_tid).await,
        TaskState::Completed
    );
    let resolved_barrier = store
        .get_barrier(barrier.barrier_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(resolved_barrier.status, BarrierStatus::Satisfied);

    shutdown.cancel();
    let _ = jh.await;
}
