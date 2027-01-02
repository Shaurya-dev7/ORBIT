//! CLI E2E integration tests invoking the compiled `orbit` binary against a live kernel.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;

use orbit_api::{build_router, AppState};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, CapabilitySet, ContentDigest, IdempotencyKey,
    TaskId, TaskState, TaskTransitionTrigger, WorkflowId,
};
use orbit_state::{LocalArtifactStore, SqliteStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, SchedulerConfig, Supervisor, SupervisorConfig};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

fn orbit_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_orbit"))
}

fn find_mock_worker_bin() -> PathBuf {
    let name = if cfg!(windows) {
        "orbit_mock_worker.exe"
    } else {
        "orbit_mock_worker"
    };
    let cur = std::env::current_exe().unwrap();
    for ancestor in cur.ancestors() {
        let candidate = ancestor.join(name);
        if candidate.exists() {
            return candidate;
        }
    }
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
        .join(name)
}

async fn run_orbit(url: &str, args: &[&str]) -> std::process::Output {
    Command::new(orbit_bin())
        .arg("--url")
        .arg(url)
        .args(args)
        .output()
        .await
        .expect("failed to execute orbit CLI")
}

async fn wait_for_state(store: &dyn orbit_state::StateStore, task_id: TaskId, target: TaskState) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(t) = store.get_task(task_id).await.unwrap() {
            if t.record.state == target {
                return;
            }
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {task_id} -> {target:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_status_agents_tasks_trace_approve_and_kill_e2e() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("cli.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));

    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let mut cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    cfg.scheduler = SchedulerConfig {
        max_global_concurrency: 4,
        max_per_agent_concurrency: 4,
    };
    cfg.tick_interval = Duration::from_millis(15);

    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));
    let sup_handle = supervisor.handle();
    let shutdown = CancellationToken::new();
    let sup_shut = shutdown.clone();
    let sup_task = tokio::spawn(async move {
        supervisor.run(sup_shut).await.unwrap();
    });

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: sup_handle,
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let srv_shut = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                srv_shut.cancelled().await;
            })
            .await
            .unwrap();
    });

    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".to_string(),
            name: "cli-test-agent".to_string(),
            runtime: "mock".to_string(),
            entrypoint: "cli:run".to_string(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    // 1. `orbit status --json`
    let status_out = run_orbit(&url, &["--json", "status"]).await;
    assert!(status_out.status.success(), "{status_out:?}");
    let status_json: serde_json::Value = serde_json::from_slice(&status_out.stdout).unwrap();
    assert_eq!(status_json["status"], "ok");
    assert_eq!(status_json["wal_enabled"], true);

    // 2. Submit a succeeding task -> verify `orbit agents list`, `orbit tasks list`, `orbit trace`
    let t_ok = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: t_ok,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("cli-ok").unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: serde_json::json!({"behavior": "succeed"}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(t_ok, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    wait_for_state(store.as_ref(), t_ok, TaskState::Completed).await;

    let agents_out = run_orbit(&url, &["agents", "list"]).await;
    assert!(agents_out.status.success());
    let agents_txt = String::from_utf8_lossy(&agents_out.stdout);
    assert!(agents_txt.contains("cli-test-agent"));

    let tasks_out = run_orbit(&url, &["tasks", "list"]).await;
    assert!(tasks_out.status.success());
    let tasks_txt = String::from_utf8_lossy(&tasks_out.stdout);
    assert!(tasks_txt.contains(&t_ok.as_uuid().to_string()));

    let trace_out = run_orbit(&url, &["trace", &t_ok.as_uuid().to_string()]).await;
    assert!(trace_out.status.success());
    let trace_txt = String::from_utf8_lossy(&trace_out.stdout);
    assert!(trace_txt.contains("step=step_1"));
    assert!(trace_txt.contains("TaskStateChanged"));

    // 3. `orbit approve` on PAUSED OUTCOME_UNKNOWN effect
    let t_eff = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: t_eff,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("cli-eff").unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: serde_json::json!({"behavior": "effect_in_flight_then_crash"}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(t_eff, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    wait_for_state(store.as_ref(), t_eff, TaskState::Paused).await;

    let effects = store.list_effects_for_task(t_eff).await.unwrap();
    assert_eq!(effects.len(), 1);
    let eff_id_str = effects[0].effect_id.as_uuid().to_string();

    let approve_out = run_orbit(
        &url,
        &[
            "approve",
            &eff_id_str,
            "--outcome",
            "succeeded",
            "--actor",
            "operator",
            "--note",
            "verified",
        ],
    )
    .await;
    assert!(
        approve_out.status.success(),
        "approve failed: {}",
        String::from_utf8_lossy(&approve_out.stderr)
    );
    wait_for_state(store.as_ref(), t_eff, TaskState::Completed).await;

    // 4. `orbit kill` on a hanging running task
    let t_hang = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id: t_hang,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("cli-hang").unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: serde_json::json!({"behavior": "checkpoint_then_hang"}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(t_hang, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    wait_for_state(store.as_ref(), t_hang, TaskState::Running).await;

    let kill_out = run_orbit(&url, &["kill", &t_hang.as_uuid().to_string()]).await;
    assert!(
        kill_out.status.success(),
        "kill failed: {}",
        String::from_utf8_lossy(&kill_out.stderr)
    );
    wait_for_state(store.as_ref(), t_hang, TaskState::Cancelled).await;

    // 5. `orbit top --once` and `orbit top --once --json`
    let top_out = run_orbit(&url, &["top", "--once"]).await;
    assert!(
        top_out.status.success(),
        "top --once failed: {}",
        String::from_utf8_lossy(&top_out.stderr)
    );
    let top_json_out = run_orbit(&url, &["--json", "top", "--once"]).await;
    assert!(top_json_out.status.success());
    let top_val: serde_json::Value = serde_json::from_slice(&top_json_out.stdout).unwrap();
    assert_eq!(top_val["health"]["status"], "ok");
    assert!(top_val["metrics"]["tasks_total"].as_u64().unwrap() >= 3);

    shutdown.cancel();
    let _ = srv_task.await;
    let _ = sup_task.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f1_4_workspaces_quarantine_recover_and_honest_replay_cli_e2e() {
    let dir = TempDir::new().unwrap();
    let repo_dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("cli-f14.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let shutdown = CancellationToken::new();
    let srv_shut = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { srv_shut.cancelled().await })
            .await
            .unwrap();
    });

    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            name: "f14-cli-agent".to_string(),
            version: "1.0.0".to_string(),
            runtime: "python".to_string(),
            entrypoint: "agent.py".to_string(),
            capability_ceiling: CapabilitySet::new(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();
    let task_id = TaskId::from_uuid(Uuid::new_v4());
    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".to_string(),
            priority: "normal".to_string(),
            idempotency_key: IdempotencyKey::new("cli-f14-task").unwrap(),
            request_digest: ContentDigest::new("b".repeat(64)).unwrap(),
            input_json: serde_json::json!({}),
            requested_caps: CapabilitySet::new(),
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // Register a workspace via HTTP
    let http = reqwest::Client::new();
    let ws_resp: serde_json::Value = http
        .post(format!("{url}/v1/workspaces"))
        .json(&serde_json::json!({
            "name": "cli-ws",
            "root_path": repo_dir.path().to_string_lossy(),
            "enforcement_policy": "allow_dev_fallback"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws_id = ws_resp["workspace_id"].as_str().unwrap().to_string();
    let task_str = task_id.to_string();

    // 1. workspaces list / files / leases
    for args in [
        vec!["workspaces", "list", "--json"],
        vec!["workspaces", "files", &ws_id, "--json"],
        vec!["workspaces", "leases", &ws_id, "--json"],
    ] {
        let out = run_orbit(&url, &args).await;
        assert!(
            out.status.success(),
            "orbit {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        let _: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    }

    // 2. tasks quarantine / release-quarantine
    let q_out = run_orbit(
        &url,
        &[
            "tasks",
            "quarantine",
            &task_str,
            "--reason",
            "operator audit",
            "--json",
        ],
    )
    .await;
    assert!(
        q_out.status.success(),
        "quarantine failed: {}",
        String::from_utf8_lossy(&q_out.stderr)
    );
    let rq_out = run_orbit(&url, &["tasks", "release-quarantine", &task_str, "--json"]).await;
    assert!(
        rq_out.status.success(),
        "release-quarantine failed: {}",
        String::from_utf8_lossy(&rq_out.stderr)
    );

    // 3. recover preview / revert
    let prev_out = run_orbit(
        &url,
        &[
            "recover", "preview", &ws_id, "--task", &task_str, "--scope", "full", "--json",
        ],
    )
    .await;
    assert!(
        prev_out.status.success(),
        "recover preview failed: {}",
        String::from_utf8_lossy(&prev_out.stderr)
    );
    let rev_out = run_orbit(
        &url,
        &[
            "recover",
            "revert",
            &ws_id,
            "--task",
            &task_str,
            "--scope",
            "local_workspace_only",
            "--json",
        ],
    )
    .await;
    assert!(
        rev_out.status.success(),
        "recover revert failed: {}",
        String::from_utf8_lossy(&rev_out.stderr)
    );

    // 4. replay honest forensic_inspect
    let rep_out = run_orbit(
        &url,
        &[
            "replay",
            "honest",
            &task_str,
            "--mode",
            "forensic_inspect",
            "--workspace",
            &ws_id,
            "--json",
        ],
    )
    .await;
    assert!(
        rep_out.status.success(),
        "replay honest failed: {}",
        String::from_utf8_lossy(&rep_out.stderr)
    );
    let rep_val: serde_json::Value = serde_json::from_slice(&rep_out.stdout).unwrap();
    assert_eq!(rep_val["zero_external_io"], true);

    shutdown.cancel();
    let _ = srv_task.await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn f2_4_worker_cards_autonomy_and_schedules_cli_e2e() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn orbit_state::StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("cli-f24.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path()));
    let ipc_addr = default_ipc_address(dir.path(), Uuid::new_v4());
    let cfg = SupervisorConfig::new(find_mock_worker_bin(), ipc_addr);
    let supervisor = Arc::new(Supervisor::new(Arc::clone(&store), cfg));

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: None,
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: orbit_api::AuthConfig::default(),
        ui_dir: None,
        cors_origins: vec![],
        draining: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: Arc::new(orbit_api::OpsRuntimeState::default()),
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let shutdown = CancellationToken::new();
    let srv_shut = shutdown.clone();
    let srv_task = tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(async move { srv_shut.cancelled().await })
            .await
            .unwrap();
    });

    // Write a Worker Card manifest JSON file
    let manifest_path = dir.path().join("card.json");
    let manifest = serde_json::json!({
        "schema_version": "orbit.worker_card.v1",
        "slug": "cli-f24-worker",
        "display_name": "CLI F2.4 Worker",
        "harness_kind": "coding_agent",
        "model_pin": "anthropic/claude-sonnet-4",
        "max_budget_nano_usd": 500_000_000,
        "max_steps": 10,
        "sandbox_enforcement_policy": "allow_dev_fallback",
        "workspace_mounts": [{ "path_globs": ["src/*"], "access": "read_write" }],
        "schedule_eligible": true,
        "required_checks": [
            { "check_id": "rcpt", "kind": "signed_receipt", "required": true }
        ],
        "verifier_policy_hash": "a".repeat(64)
    });
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let mpath = manifest_path.to_string_lossy().to_string();

    // 1. cards validate / register / list / inspect / a2a
    let val_out = run_orbit(&url, &["cards", "validate", &mpath, "--json"]).await;
    assert!(
        val_out.status.success(),
        "cards validate failed: {}",
        String::from_utf8_lossy(&val_out.stderr)
    );
    let val_json: serde_json::Value = serde_json::from_slice(&val_out.stdout).unwrap();
    let expected_digest = val_json["card_digest"].as_str().unwrap().to_string();

    let reg_out = run_orbit(&url, &["cards", "register", &mpath, "--json"]).await;
    assert!(
        reg_out.status.success(),
        "cards register failed: {}",
        String::from_utf8_lossy(&reg_out.stderr)
    );
    let reg_json: serde_json::Value = serde_json::from_slice(&reg_out.stdout).unwrap();
    let card_id = reg_json["card_id"].as_str().unwrap().to_string();
    assert_eq!(reg_json["card_digest"].as_str().unwrap(), expected_digest);

    for args in [
        vec!["cards", "list", "--json"],
        vec!["cards", "inspect", &card_id, "--json"],
        vec!["cards", "a2a", &card_id, "--json"],
    ] {
        let out = run_orbit(&url, &args).await;
        assert!(
            out.status.success(),
            "orbit {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        let _: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    }

    // 2. autonomy status / request-promotion / queue / decide / audit-log
    let st_out = run_orbit(&url, &["autonomy", "status", &card_id, "--json"]).await;
    assert!(
        st_out.status.success(),
        "autonomy status failed: {}",
        String::from_utf8_lossy(&st_out.stderr)
    );
    let _: serde_json::Value = serde_json::from_slice(&st_out.stdout).unwrap();

    let req_out = run_orbit(
        &url,
        &[
            "autonomy",
            "request-promotion",
            &card_id,
            "--risk",
            "read_only",
            "--to",
            "assisted",
            "--json",
        ],
    )
    .await;
    assert!(
        req_out.status.success(),
        "autonomy request-promotion failed: {}",
        String::from_utf8_lossy(&req_out.stderr)
    );
    let req_json: serde_json::Value = serde_json::from_slice(&req_out.stdout).unwrap();
    let request_id = req_json["request_id"].as_str().unwrap().to_string();

    let q_out = run_orbit(&url, &["autonomy", "queue", "--json"]).await;
    assert!(q_out.status.success());
    let q_json: serde_json::Value = serde_json::from_slice(&q_out.stdout).unwrap();
    assert!(!q_json["promotions"].as_array().unwrap().is_empty());

    let dec_out = run_orbit(
        &url,
        &[
            "autonomy",
            "decide",
            &request_id,
            "--decision",
            "approve",
            "--note",
            "cli f24 approval",
            "--json",
        ],
    )
    .await;
    assert!(
        dec_out.status.success(),
        "autonomy decide failed: {}",
        String::from_utf8_lossy(&dec_out.stderr)
    );

    // Promote read_only from assisted -> scheduled so `schedules trigger` dispatches
    let req2_out = run_orbit(
        &url,
        &[
            "autonomy",
            "request-promotion",
            &card_id,
            "--risk",
            "read_only",
            "--to",
            "scheduled",
            "--json",
        ],
    )
    .await;
    assert!(
        req2_out.status.success(),
        "autonomy request-promotion (scheduled) failed: {}",
        String::from_utf8_lossy(&req2_out.stderr)
    );
    let req2_json: serde_json::Value = serde_json::from_slice(&req2_out.stdout).unwrap();
    let req2_id = req2_json["request_id"].as_str().unwrap().to_string();
    let dec2_out = run_orbit(
        &url,
        &[
            "autonomy",
            "decide",
            &req2_id,
            "--decision",
            "approve",
            "--note",
            "cli f24 schedule approval",
            "--json",
        ],
    )
    .await;
    assert!(
        dec2_out.status.success(),
        "autonomy decide (scheduled) failed: {}",
        String::from_utf8_lossy(&dec2_out.stderr)
    );

    let audit_out = run_orbit(&url, &["autonomy", "audit-log", &card_id, "--json"]).await;
    assert!(
        audit_out.status.success(),
        "autonomy audit-log failed: {}",
        String::from_utf8_lossy(&audit_out.stderr)
    );
    let audit_json: serde_json::Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    assert!(!audit_json["entries"].as_array().unwrap().is_empty());

    // 3. Create a schedule via HTTP, then exercise `schedules list` and `schedules trigger`
    let http = reqwest::Client::new();
    let sched_resp: serde_json::Value = http
        .post(format!("{url}/v1/schedules"))
        .json(&serde_json::json!({
            "card_id": card_id,
            "action_risk_class": "read_only",
            "interval_seconds": 3600,
            "input": { "job": "cli-test" },
            "audit_probe_bps": 1000
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sched_id = sched_resp["schedule_id"].as_str().unwrap().to_string();

    let sl_out = run_orbit(&url, &["schedules", "list", "--json"]).await;
    assert!(
        sl_out.status.success(),
        "schedules list failed: {}",
        String::from_utf8_lossy(&sl_out.stderr)
    );
    let sl_json: serde_json::Value = serde_json::from_slice(&sl_out.stdout).unwrap();
    assert_eq!(sl_json["schedules"].as_array().unwrap().len(), 1);

    let tr_out = run_orbit(&url, &["schedules", "trigger", &sched_id, "--json"]).await;
    assert!(
        tr_out.status.success(),
        "schedules trigger failed: {}",
        String::from_utf8_lossy(&tr_out.stderr)
    );
    let tr_json: serde_json::Value = serde_json::from_slice(&tr_out.stdout).unwrap();
    assert_eq!(tr_json["schedule_id"].as_str().unwrap(), sched_id);

    shutdown.cancel();
    let _ = srv_task.await;
}
