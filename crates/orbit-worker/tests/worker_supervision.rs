//! Real OS child-process supervision, crash-recovery, zombie fencing,
//! `OUTCOME_UNKNOWN`, concurrency cap, and secret scrubbing tests.

use std::sync::Arc;
use std::time::Duration;

use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, CapabilitySet, ContentDigest,
    CoreError, EffectStatus, EventKind, IdempotencyKey, TaskId, TaskState, TaskTransitionTrigger,
    WorkflowId,
};
use orbit_state::{SqliteStore, StateError, StateStore, SubmitTaskParams};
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
        name: "mock-agent".to_string(),
        runtime: "rust-mock".to_string(),
        entrypoint: "mock:run".to_string(),
        capability_ceiling: CapabilitySet::new(),
        default_budget: BudgetLimits::default(),
        checkpoint_schema_version: 1,
        status: AgentStatus::Active,
        created_at: OffsetDateTime::now_utc(),
    }
}

async fn setup_env(
    max_global: usize,
) -> (
    TempDir,
    Arc<SqliteStore>,
    Arc<Supervisor<SqliteStore>>,
    CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("orbit.db");
    let store = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: max_global,
        max_per_agent_concurrency: max_global,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let shutdown = CancellationToken::new();
    let sup_clone = Arc::clone(&supervisor);
    let shut_clone = shutdown.clone();
    let handle = tokio::spawn(async move {
        sup_clone.run(shut_clone).await.unwrap();
    });

    (dir, store, supervisor, shutdown, handle)
}

async fn submit_and_admit(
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

async fn wait_for_state(store: &SqliteStore, task_id: TaskId, target: TaskState) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(t) = store.get_task(task_id).await.unwrap() {
            if t.record.state == target {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for task {task_id} to reach {target:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn real_os_process_crash_recovery_and_zombie_fencing() {
    let (_dir, store, _sup, shutdown, handle) = setup_env(4).await;
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let tid = submit_and_admit(
        &store,
        wf_id,
        agent_id,
        "crash-recover-1",
        serde_json::json!({"behavior": "checkpoint_then_crash"}),
    )
    .await;

    wait_for_state(&store, tid, TaskState::Completed).await;

    let task = store.get_task(tid).await.unwrap().unwrap();
    assert_eq!(task.record.attempt_epoch, AttemptEpoch::new(2));
    assert_eq!(task.output_json.unwrap()["recovered"], true);

    let cps = store.list_checkpoints(tid).await.unwrap();
    let steps: Vec<&str> = cps.iter().map(|c| c.step_key.as_str()).collect();
    assert!(steps.contains(&"step_1"));
    assert!(steps.contains(&"step_2"));

    // Zombie worker fencing: late write carrying epoch=1 after epoch=2 must fail with StaleEpoch
    let stale = store
        .transition_task(
            tid,
            TaskTransitionTrigger::Failed {
                reason: "zombie".into(),
            },
            Some(AttemptEpoch::new(1)),
            OffsetDateTime::now_utc(),
        )
        .await
        .unwrap_err();
    assert!(matches!(
        stale,
        StateError::Core(CoreError::StaleEpoch { .. })
    ));

    let events = store.list_events_for_task(tid).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == EventKind::ZombieEpochRejected));

    shutdown.cancel();
    let _ = handle.await;
}

#[tokio::test]
async fn mid_effect_crash_transitions_to_paused_outcome_unknown() {
    let (_dir, store, _sup, shutdown, handle) = setup_env(4).await;
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let tid = submit_and_admit(
        &store,
        wf_id,
        agent_id,
        "effect-crash-1",
        serde_json::json!({"behavior": "effect_in_flight_then_crash"}),
    )
    .await;

    wait_for_state(&store, tid, TaskState::Paused).await;

    let effects = store.list_effects_for_task(tid).await.unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].status, EffectStatus::OutcomeUnknown);

    // Must NOT have been blindly re-dispatched
    let task = store.get_task(tid).await.unwrap().unwrap();
    assert_eq!(task.record.attempt_epoch, AttemptEpoch::new(1));

    shutdown.cancel();
    let _ = handle.await;
}

#[tokio::test]
async fn concurrency_cap_enforced_across_five_tasks() {
    let (_dir, store, _sup, shutdown, handle) = setup_env(2).await;
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let mut tids = Vec::new();
    for i in 0..5 {
        let tid = submit_and_admit(
            &store,
            wf_id,
            agent_id,
            &format!("conc-{i}"),
            serde_json::json!({"behavior": "sleep_then_succeed"}),
        )
        .await;
        tids.push(tid);
    }

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let running = store.list_tasks_by_state(TaskState::Running).await.unwrap();
        assert!(
            running.len() <= 2,
            "active running count {} exceeded max_global_concurrency 2",
            running.len()
        );

        let completed = store
            .list_tasks_by_state(TaskState::Completed)
            .await
            .unwrap();
        if completed.len() == 5 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for 5 tasks"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    shutdown.cancel();
    let _ = handle.await;
}

#[tokio::test]
async fn worker_env_scrubs_raw_provider_api_keys() {
    std::env::set_var("OPENAI_API_KEY", "sk-test-must-never-leak");
    let (_dir, store, _sup, shutdown, handle) = setup_env(2).await;
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store.register_agent(&sample_agent(agent_id)).await.unwrap();

    let tid = submit_and_admit(
        &store,
        wf_id,
        agent_id,
        "env-scrub-1",
        serde_json::json!({"behavior": "assert_no_secret_env"}),
    )
    .await;

    wait_for_state(&store, tid, TaskState::Completed).await;
    let task = store.get_task(tid).await.unwrap().unwrap();
    assert_eq!(task.output_json.unwrap()["scrubbed"], true);

    shutdown.cancel();
    let _ = handle.await;
}
