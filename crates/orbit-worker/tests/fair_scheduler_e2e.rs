//! E2E tests for Fair-Share DRR Scheduler, Per-Workflow Concurrency Caps,
//! and Placement Tag Matching (`REQ-SCH-001`–`REQ-SCH-004`).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ContentDigest, EventKind,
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
        name: "fair-mock".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "mock:run".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    }
}

async fn submit_and_admit(
    store: &SqliteStore,
    wf_id: WorkflowId,
    agent_id: AgentId,
    key: &str,
    input: serde_json::Value,
    required_tags: Vec<String>,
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
            required_tags,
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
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
async fn noisy_neighbor_fair_share_interleaves_workflows_without_starvation() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 2,
        max_per_agent_concurrency: 2,
    };
    cfg.max_per_workflow_concurrency = Some(2);
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let wf_a = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_b = WorkflowId::from_uuid(Uuid::new_v4());

    let mut tids_a = Vec::new();
    for i in 0..10 {
        tids_a.push(
            submit_and_admit(
                &store,
                wf_a,
                agent_id,
                &format!("noisy-a-{i}"),
                serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 60}),
                vec![],
            )
            .await,
        );
    }
    let mut tids_b = Vec::new();
    for j in 0..4 {
        tids_b.push(
            submit_and_admit(
                &store,
                wf_b,
                agent_id,
                &format!("fair-b-{j}"),
                serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 60}),
                vec![],
            )
            .await,
        );
    }

    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    for &tid in tids_a.iter().chain(tids_b.iter()) {
        wait_completed(&store, tid).await;
    }

    // Collect every Running transition (dispatch) event in chronological order across both workflows.
    let mut dispatches: Vec<(u64, WorkflowId)> = Vec::new();
    for &tid in &tids_a {
        for ev in store.list_events_for_task(tid).await.unwrap() {
            if ev.kind == EventKind::TaskStateChanged {
                let detail: serde_json::Value = serde_json::from_str(&ev.detail_json).unwrap();
                if detail["to"] == "running" {
                    dispatches.push((ev.seq_id.as_u64(), wf_a));
                }
            }
        }
    }
    for &tid in &tids_b {
        for ev in store.list_events_for_task(tid).await.unwrap() {
            if ev.kind == EventKind::TaskStateChanged {
                let detail: serde_json::Value = serde_json::from_str(&ev.detail_json).unwrap();
                if detail["to"] == "running" {
                    dispatches.push((ev.seq_id.as_u64(), wf_b));
                }
            }
        }
    }
    dispatches.sort_by_key(|(seq, _)| *seq);

    // All 4 Workflow B tasks must dispatch within the first 8 dispatches instead of starving behind A's 10 tasks
    let b_in_first_8 = dispatches[..8].iter().filter(|(_, w)| *w == wf_b).count();
    assert_eq!(
        b_in_first_8, 4,
        "expected all 4 wf_b tasks in first 8 dispatches, order={dispatches:?}"
    );

    shutdown.cancel();
    let _ = jh.await;
}

#[tokio::test]
async fn per_workflow_concurrency_cap_enforced_while_other_workflow_claims_remaining_slots() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg.max_per_workflow_concurrency = Some(2);
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_c = Arc::clone(&supervisor);
    let shut_c = shutdown.clone();
    let jh = tokio::spawn(async move {
        sup_c.run(shut_c).await.unwrap();
    });

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let wf_a = WorkflowId::from_uuid(Uuid::new_v4());
    let wf_b = WorkflowId::from_uuid(Uuid::new_v4());

    let mut all = Vec::new();
    for i in 0..6 {
        all.push(
            submit_and_admit(
                &store,
                wf_a,
                agent_id,
                &format!("wf-cap-a-{i}"),
                serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 90}),
                vec![],
            )
            .await,
        );
    }
    for j in 0..2 {
        all.push(
            submit_and_admit(
                &store,
                wf_b,
                agent_id,
                &format!("wf-cap-b-{j}"),
                serde_json::json!({"behavior": "sleep_then_succeed", "sleep_ms": 90}),
                vec![],
            )
            .await,
        );
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    let mut saw_b_alongside_a = false;
    loop {
        let running = store.list_tasks_by_state(TaskState::Running).await.unwrap();
        let a_running = running
            .iter()
            .filter(|t| t.record.workflow_id == wf_a)
            .count();
        let b_running = running
            .iter()
            .filter(|t| t.record.workflow_id == wf_b)
            .count();
        assert!(
            a_running <= 2,
            "wf_a active count {a_running} exceeded per-workflow cap 2"
        );
        assert!(running.len() <= 4);
        if a_running == 2 && b_running >= 1 {
            saw_b_alongside_a = true;
        }

        let completed = store
            .list_tasks_by_state(TaskState::Completed)
            .await
            .unwrap();
        if completed.len() == all.len() {
            break;
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert!(
        saw_b_alongside_a,
        "expected wf_b to claim remaining concurrency slots while wf_a was capped at 2"
    );

    shutdown.cancel();
    let _ = jh.await;
}

#[tokio::test]
async fn placement_tag_matching_routes_gpu_tasks_strictly_to_gpu_worker() {
    let dir = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&dir.path().join("orbit.db"), false)
            .await
            .unwrap(),
    );
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr.clone());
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

    // Give IPC listener a moment to bind before connecting external warm workers
    tokio::time::sleep(Duration::from_millis(50)).await;

    let gpu_worker_id = Uuid::new_v4();
    let untagged_worker_id = Uuid::new_v4();

    let mut gpu_child = tokio::process::Command::new(mock_worker_bin())
        .args(["--warm", "--max-concurrent", "4", "--tags", "gpu,cuda"])
        .env("ORBIT_IPC_ADDR", &ipc_addr)
        .env("ORBIT_WORKER_ID", gpu_worker_id.to_string())
        .spawn()
        .unwrap();

    let mut cpu_child = tokio::process::Command::new(mock_worker_bin())
        .args(["--warm", "--max-concurrent", "4"])
        .env("ORBIT_IPC_ADDR", &ipc_addr)
        .env("ORBIT_WORKER_ID", untagged_worker_id.to_string())
        .spawn()
        .unwrap();

    // Wait until both warm workers appear healthy in the store
    let wait_workers_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let ws = store.list_workers().await.unwrap();
        let ids: HashSet<Uuid> = ws
            .iter()
            .filter(|w| w.status == "healthy")
            .map(|w| w.worker_id)
            .collect();
        if ids.contains(&gpu_worker_id) && ids.contains(&untagged_worker_id) {
            break;
        }
        assert!(tokio::time::Instant::now() < wait_workers_deadline);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    for i in 0..4 {
        let tid = submit_and_admit(
            &store,
            wf_id,
            agent_id,
            &format!("gpu-task-{i}"),
            serde_json::json!({"behavior": "succeed"}),
            vec!["gpu".to_string()],
        )
        .await;
        let out = wait_completed(&store, tid).await;
        assert_eq!(
            out["worker_id"].as_str(),
            Some(gpu_worker_id.to_string().as_str()),
            "tagged task ran on wrong worker: {out:?}"
        );
    }

    let _ = gpu_child.kill().await;
    let _ = cpu_child.kill().await;
    let _ = gpu_child.wait().await;
    let _ = cpu_child.wait().await;
    shutdown.cancel();
    let _ = jh.await;
}
