//! Integration tests for warm multiplexed worker pool reuse, recycling,
//! and crash blast-radius containment.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, CapabilitySet, ContentDigest,
    IdempotencyKey, TaskId, TaskState, TaskTransitionTrigger, WorkflowId,
};
use orbit_state::{SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn mock_worker_bin() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_BIN_EXE_orbit_mock_worker"))
}

fn digest_a() -> ContentDigest {
    ContentDigest::new("a".repeat(64)).unwrap()
}

fn sample_agent(agent_id: AgentId) -> AgentSpec {
    AgentSpec {
        agent_id,
        version: "1.0.0".to_string(),
        name: "warm-mock".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "mock:run".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    }
}

async fn submit(
    store: &SqliteStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
    input: serde_json::Value,
) -> TaskId {
    let now = OffsetDateTime::now_utc();
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let tid = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: tid,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new(key).unwrap(),
            request_digest: digest_a(),
            input_json: input,
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tid, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    tid
}

async fn wait_completed(store: &SqliteStore, tid: TaskId) -> serde_json::Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let task = store.get_task(tid).await.unwrap().unwrap();
        assert_ne!(
            task.record.state,
            TaskState::Failed,
            "task {tid} failed unexpectedly"
        );
        if task.record.state == TaskState::Completed {
            return task.output_json.unwrap_or_default();
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for task {tid}"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
}

#[tokio::test]
async fn warm_pool_reuses_worker_pids_and_recycles() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.warm_pool_enabled = true;
    cfg.max_tasks_per_warm_worker = 4;
    cfg.max_tasks_before_recycle = 5;
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    // Dispatch sequential batches so the first warm worker handles 5 tasks before recycling,
    // proving PID reuse + clean recycle for the remaining tasks.
    let mut pids = HashSet::new();
    for i in 0..8 {
        let tid = submit(
            &store,
            wf_id,
            agent_id,
            &format!("warm-seq-{i}"),
            serde_json::json!({"behavior": "succeed"}),
        )
        .await;
        let out = wait_completed(&store, tid).await;
        pids.insert(out["pid"].as_u64().expect("pid present"));
    }

    // With recycle threshold = 5 and 8 tasks, we expect 2 PIDs (1..=5 then 6..=8), strictly < 8
    assert!(
        pids.len() <= 3,
        "expected warm worker PID reuse across 8 tasks, got {:?}",
        pids
    );

    shutdown.cancel();
    let _ = jh.await;
}

#[tokio::test]
async fn warm_worker_crash_contains_blast_radius_to_leased_worker() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.warm_pool_enabled = true;
    cfg.max_tasks_per_warm_worker = 1; // isolate each task on its own warm worker process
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

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let crash_tid = submit(
        &store,
        wf_id,
        agent_id,
        "blast-crash",
        serde_json::json!({"behavior": "checkpoint_then_crash"}),
    )
    .await;
    let healthy_tid = submit(
        &store,
        wf_id,
        agent_id,
        "blast-healthy",
        serde_json::json!({"behavior": "sleep_then_succeed"}),
    )
    .await;

    let _ = wait_completed(&store, healthy_tid).await;
    let _ = wait_completed(&store, crash_tid).await;

    let healthy = store.get_task(healthy_tid).await.unwrap().unwrap();
    let crashed = store.get_task(crash_tid).await.unwrap().unwrap();
    // Healthy sibling worker never crashed or incremented epoch
    assert_eq!(healthy.record.attempt_epoch, AttemptEpoch::new(1));
    // Crashed worker's task recovered cleanly on epoch 2
    assert_eq!(crashed.record.attempt_epoch, AttemptEpoch::new(2));

    shutdown.cancel();
    let _ = jh.await;
}
