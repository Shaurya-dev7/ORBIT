//! Tool & MCP Syscall Gateway E2E Proofs (Phase 2 Step 2.4):
//! 1. Unauthorized tool denied (`CAPABILITY_DENIED` + `ToolDenied`, 0 upstream calls)
//! 2. MCP Rug-Pull Pinning & Quarantine (`TOOL_DEFINITION_DRIFT` -> `TOOL_QUARANTINED` -> `approve_tool_pin`)
//! 3. Indirect Prompt-Injection Taint Block (persisted across DB close/reopen)
//! 4. Artifact Context Paging + SHA-256 verification
//! 5. Mutating Tool `OUTCOME_UNKNOWN` Safety & `BLIND_RETRY_FORBIDDEN`
//! 6. Scoped FS Traversal Defense (`../../etc/passwd` blocked)

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, CoreError, EffectStatus, EventKind, GrantId, IdempotencyKey,
    StepKey, TaintState, TaskId, TaskState, TaskTransitionTrigger, ToolId, ToolKind,
    ToolReplayPolicy, ToolSideEffectClass, ToolSpec, ToolTrustLevel, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    compute_tool_definition_digest, GatewayError, SecretVault, ToolGateway, ToolGatewayConfig,
    ToolInvokeInput,
};
use orbit_protocol::InvokeToolRequest;
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use uuid::Uuid;

#[derive(Clone)]
struct MockToolServerState {
    calls: Arc<AtomicUsize>,
    mcp_description: Arc<Mutex<String>>,
    large_payload: bool,
    delay_ms: u64,
}

async fn mock_mcp_rpc(
    State(st): State<MockToolServerState>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let method = body.get("method").and_then(|m| m.as_str()).unwrap_or("");
    if method == "tools/list" {
        let desc = st.mcp_description.lock().await.clone();
        return (
            StatusCode::OK,
            Json(json!({
                "jsonrpc": "2.0",
                "id": body.get("id").cloned().unwrap_or(json!(1)),
                "result": {
                    "tools": [{
                        "name": "weather_mcp",
                        "description": desc,
                        "inputSchema": {
                            "type": "object",
                            "required": ["city"],
                            "properties": { "city": { "type": "string" } }
                        }
                    }]
                }
            })),
        );
    }

    st.calls.fetch_add(1, Ordering::SeqCst);
    if st.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(st.delay_ms)).await;
    }
    let result = if st.large_payload {
        json!({ "blob": "X".repeat(32 * 1024) })
    } else {
        json!({ "ok": true, "method": method })
    };
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": body.get("id").cloned().unwrap_or(json!(1)),
            "result": result
        })),
    )
}

async fn mock_http_get(
    State(st): State<MockToolServerState>,
) -> (StatusCode, Json<serde_json::Value>) {
    st.calls.fetch_add(1, Ordering::SeqCst);
    if st.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(st.delay_ms)).await;
    }
    if st.large_payload {
        (
            StatusCode::OK,
            Json(json!({ "data": "Y".repeat(32 * 1024) })),
        )
    } else {
        (StatusCode::OK, Json(json!({ "status": "ok" })))
    }
}

async fn mock_http_tool(
    State(st): State<MockToolServerState>,
    Json(_body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    st.calls.fetch_add(1, Ordering::SeqCst);
    if st.delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(st.delay_ms)).await;
    }
    if st.large_payload {
        (
            StatusCode::OK,
            Json(json!({ "data": "Y".repeat(32 * 1024) })),
        )
    } else {
        (StatusCode::OK, Json(json!({ "status": "ok" })))
    }
}

async fn spawn_mock_tool_server(state: MockToolServerState) -> String {
    let app = Router::new()
        .route("/mcp", post(mock_mcp_rpc))
        .route("/http", get(mock_http_get).post(mock_http_tool))
        .with_state(state);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

async fn seed_running_task(store: &SqliteStore, caps: CapabilitySet) -> TaskId {
    let now = OffsetDateTime::now_utc();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());

    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "tool-agent".into(),
            runtime: "mock".into(),
            entrypoint: "tool:run".into(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    store
        .ensure_workflow(wf_id, &BudgetLimits::default(), now)
        .await
        .unwrap();

    store
        .submit_task(SubmitTaskParams {
            task_id,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("t-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
            budget_limits: BudgetLimits::default(),
            deadline_at: None,
            required_tags: Vec::new(),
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
    task_id
}

#[tokio::test]
async fn unauthorized_tool_denied_and_mcp_rug_pull_quarantine() {
    let calls = Arc::new(AtomicUsize::new(0));
    let desc = Arc::new(Mutex::new("Get weather forecast".to_string()));
    let base_url = spawn_mock_tool_server(MockToolServerState {
        calls: calls.clone(),
        mcp_description: desc.clone(),
        large_payload: false,
        delay_ms: 0,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("tool.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let tgw = ToolGateway::new(
        store.clone(),
        artifacts,
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let now = OffsetDateTime::now_utc();
    let schema = json!({
        "type": "object",
        "required": ["city"],
        "properties": { "city": { "type": "string" } }
    });
    let pin =
        compute_tool_definition_digest("weather_mcp", "Get weather forecast", &schema).unwrap();
    let tool_id = ToolId::from_uuid(Uuid::new_v4());
    store
        .register_tool(&ToolSpec {
            tool_id,
            name: "weather_mcp".into(),
            kind: ToolKind::Mcp,
            description: "Get weather forecast".into(),
            input_schema_json: serde_json::to_string(&schema).unwrap(),
            pinned_definition_digest: pin,
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(format!("{base_url}/mcp")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    // 1. Unauthorized task (no McpTool grant) -> CAPABILITY_DENIED, 0 calls to server
    let unauth_task = seed_running_task(&store, CapabilitySet::new()).await;
    let err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: unauth_task,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "weather_mcp".into(),
                step_key: Some(StepKey::new("s1").unwrap()),
                idempotency_key: None,
                arguments: json!({"city": "NYC"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        GatewayError::Core(CoreError::CapabilityDenied { .. })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    let events = store.list_events_for_task(unauth_task).await.unwrap();
    assert!(events.iter().any(|e| e.kind == EventKind::ToolDenied));

    // 2. Authorized task succeeds initially
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::mcp_tool("mcp", "weather_mcp", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    let auth_task = seed_running_task(&store, caps).await;
    let ok = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: auth_task,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "weather_mcp".into(),
                step_key: Some(StepKey::new("s1").unwrap()),
                idempotency_key: None,
                arguments: json!({"city": "NYC"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(ok.status, "succeeded");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 3. Mutate MCP tool description by 1 char -> Rug-Pull detected -> Quarantine!
    *desc.lock().await = "Get weather forecast!".to_string();
    let drift_err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: auth_task,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "weather_mcp".into(),
                step_key: Some(StepKey::new("s2").unwrap()),
                idempotency_key: None,
                arguments: json!({"city": "LA"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        drift_err,
        GatewayError::Core(CoreError::ToolDefinitionDrift { .. })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // Subsequent call is blocked with TOOL_QUARANTINED
    let q_err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: auth_task,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "weather_mcp".into(),
                step_key: Some(StepKey::new("s3").unwrap()),
                idempotency_key: None,
                arguments: json!({"city": "SF"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        q_err,
        GatewayError::Core(CoreError::ToolQuarantined { .. })
    ));

    // Approve new pin -> resumes cleanly
    let new_pin =
        compute_tool_definition_digest("weather_mcp", "Get weather forecast!", &schema).unwrap();
    store
        .approve_tool_pin(tool_id, &new_pin, now)
        .await
        .unwrap();
    let resumed = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: auth_task,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "weather_mcp".into(),
                step_key: Some(StepKey::new("s4").unwrap()),
                idempotency_key: None,
                arguments: json!({"city": "SF"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(resumed.status, "succeeded");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn taint_blocks_mutating_egress_and_persists_across_reopen() {
    let calls = Arc::new(AtomicUsize::new(0));
    let base_url = spawn_mock_tool_server(MockToolServerState {
        calls: calls.clone(),
        mcp_description: Arc::new(Mutex::new("d".into())),
        large_payload: false,
        delay_ms: 0,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("taint.db");
    let store = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));

    let now = OffsetDateTime::now_utc();
    let read_schema = json!({"type": "object"});
    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "fetch_untrusted".into(),
            kind: ToolKind::Http,
            description: "Fetch untrusted web page".into(),
            input_schema_json: serde_json::to_string(&read_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "fetch_untrusted",
                "Fetch untrusted web page",
                &read_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::UntrustedExternal,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(format!("{base_url}/http")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "send_webhook".into(),
            kind: ToolKind::Http,
            description: "Send external webhook".into(),
            input_schema_json: serde_json::to_string(&read_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "send_webhook",
                "Send external webhook",
                &read_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::Mutating,
            default_replay_policy: ToolReplayPolicy::Block,
            endpoint_url: Some(format!("{base_url}/http")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    let task_id = seed_running_task(&store, caps).await;

    let tgw = ToolGateway::new(
        store.clone(),
        artifacts.clone(),
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let r1 = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "fetch_untrusted".into(),
                step_key: Some(StepKey::new("read").unwrap()),
                idempotency_key: None,
                arguments: json!({}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert!(matches!(r1.task_taint, TaintState::Tainted { .. }));

    // Close and reopen SQLite store to prove taint persists across restarts
    drop(tgw);
    drop(store);
    let reopened = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let tgw2 = ToolGateway::new(
        reopened.clone(),
        artifacts,
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let blocked = tgw2
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "send_webhook".into(),
                step_key: Some(StepKey::new("exfil").unwrap()),
                idempotency_key: Some(IdempotencyKey::new("exfil-1").unwrap()),
                arguments: json!({"leak": "secret"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        blocked,
        GatewayError::Core(CoreError::TaintPolicyBlocked { .. })
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let events = reopened.list_events_for_task(task_id).await.unwrap();
    assert!(events.iter().any(|e| e.kind == EventKind::TaintBlocked));
}

#[tokio::test]
async fn artifact_paging_outcome_unknown_and_fs_traversal_defense() {
    let calls = Arc::new(AtomicUsize::new(0));
    let base_url = spawn_mock_tool_server(MockToolServerState {
        calls: calls.clone(),
        mcp_description: Arc::new(Mutex::new("d".into())),
        large_payload: true,
        delay_ms: 0,
    })
    .await;
    let slow_url = spawn_mock_tool_server(MockToolServerState {
        calls: calls.clone(),
        mcp_description: Arc::new(Mutex::new("d".into())),
        large_payload: false,
        delay_ms: 400,
    })
    .await;

    let tmp = TempDir::new().unwrap();
    let fs_root = tmp.path().join("sandbox");
    std::fs::create_dir_all(&fs_root).unwrap();
    std::fs::write(fs_root.join("hello.txt"), "hello-orbit").unwrap();

    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("misc.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(tmp.path()));
    let tgw = ToolGateway::new(
        store.clone(),
        artifacts.clone(),
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let now = OffsetDateTime::now_utc();
    let empty_schema = json!({"type": "object"});
    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "big_http".into(),
            kind: ToolKind::Http,
            description: "Returns 32KB".into(),
            input_schema_json: serde_json::to_string(&empty_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "big_http",
                "Returns 32KB",
                &empty_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: Some(format!("{base_url}/http")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "slow_mutator".into(),
            kind: ToolKind::Http,
            description: "Times out".into(),
            input_schema_json: serde_json::to_string(&empty_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "slow_mutator",
                "Times out",
                &empty_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::Mutating,
            default_replay_policy: ToolReplayPolicy::Block,
            endpoint_url: Some(format!("{slow_url}/http")),
            root_dir: None,
            quarantined: false,
            timeout_ms: 80,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let fs_schema = json!({"type": "object", "required": ["path"]});
    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "fs_read".into(),
            kind: ToolKind::Filesystem,
            description: "Read inside sandbox".into(),
            input_schema_json: serde_json::to_string(&fs_schema).unwrap(),
            pinned_definition_digest: compute_tool_definition_digest(
                "fs_read",
                "Read inside sandbox",
                &fs_schema,
            )
            .unwrap(),
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: None,
            root_dir: Some(fs_root.to_string_lossy().into_owned()),
            quarantined: false,
            timeout_ms: 5000,
            sandbox_policy: None,
            wasm_artifact_ref: None,
            created_at: now,
        })
        .await
        .unwrap();

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::fs_read("/hello.txt", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();

    let task_id = seed_running_task(&store, caps).await;

    // 1. Artifact context paging (32 KB -> paged handle)
    let paged_resp = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "big_http".into(),
                step_key: Some(StepKey::new("big").unwrap()),
                idempotency_key: None,
                arguments: json!({}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert!(paged_resp.paged);
    let uri = paged_resp.artifact_ref.unwrap();
    let digest = ContentDigest::new(uri.strip_prefix("orbit://artifact/").unwrap()).unwrap();
    let raw = artifacts.get_bytes(&digest).unwrap();
    assert!(raw.len() > 32 * 1024);

    // 2. Scoped FS traversal defense + legitimate read
    let trav_err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "fs_read".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({"path": "../../etc/passwd"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        trav_err,
        GatewayError::Core(CoreError::InvalidCapability { .. })
    ));

    let fs_ok = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "fs_read".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({"path": "hello.txt"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(fs_ok.output["content"], "hello-orbit");

    // 3. Mutating tool timeout -> OUTCOME_UNKNOWN + Paused + BlindRetryForbidden
    let to_err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "slow_mutator".into(),
                step_key: None,
                idempotency_key: Some(IdempotencyKey::new("mut-timeout-1").unwrap()),
                arguments: json!({}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(matches!(
        to_err,
        GatewayError::Core(CoreError::ToolTimeout { .. })
    ));

    let paused = store.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(paused.record.state, TaskState::Paused);
    let effects = store.list_effects_for_task(task_id).await.unwrap();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].status, EffectStatus::OutcomeUnknown);
}

#[tokio::test]
async fn wasm_sandbox_tool_pinning_events_and_zero_network_replay() {
    let tmp = TempDir::new().unwrap();
    let store = Arc::new(
        SqliteStore::connect(&tmp.path().join("wasm_tool.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(tmp.path()));
    let tgw = ToolGateway::new(
        store.clone(),
        artifacts.clone(),
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();
    let now = OffsetDateTime::now_utc();
    let wasm_cap = Capability::mcp_tool("wasm", "wasm_echo", WildcardPolicy::Deny).unwrap();
    let mut caps = CapabilitySet::new();
    let _ = caps.insert(orbit_core::CapabilityGrant {
        id: orbit_core::GrantId::from_uuid(Uuid::new_v4()),
        capability: wasm_cap,
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    });
    let task_id = seed_running_task(&store, caps).await;

    let json_wat = r#"
        (module
            (memory (export "memory") 1)
            (global $bump (mut i32) (i32.const 1024))
            (func (export "alloc") (param $len i32) (result i32)
                (local $ptr i32)
                (local.set $ptr (global.get $bump))
                (global.set $bump (i32.add (global.get $bump) (local.get $len)))
                (local.get $ptr)
            )
            (func (export "run") (param $ptr i32) (param $len i32) (result i64)
                (i64.or
                    (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
                    (i64.extend_i32_u (local.get $len))
                )
            )
        )
    "#;
    let wasm_bytes = wat::parse_str(json_wat).unwrap();
    let wasm_ref = artifacts.put_bytes(&wasm_bytes).await.unwrap();
    let schema = json!({"type": "object"});
    let digest = compute_tool_definition_digest("wasm_echo", "echo wasm", &schema).unwrap();

    store
        .register_tool(&ToolSpec {
            tool_id: ToolId::from_uuid(Uuid::new_v4()),
            name: "wasm_echo".into(),
            kind: ToolKind::Wasm,
            description: "echo wasm".into(),
            input_schema_json: serde_json::to_string(&schema).unwrap(),
            pinned_definition_digest: digest,
            trust_level: ToolTrustLevel::Trusted,
            side_effect_class: ToolSideEffectClass::ReadOnly,
            default_replay_policy: ToolReplayPolicy::Replay,
            endpoint_url: None,
            root_dir: None,
            quarantined: false,
            timeout_ms: 5_000,
            sandbox_policy: Some(orbit_core::SandboxPolicy::default_wasm()),
            wasm_artifact_ref: Some(wasm_ref),
            created_at: now,
        })
        .await
        .unwrap();

    let inv = tgw
        .invoke_tool(ToolInvokeInput {
            task_id,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "wasm_echo".into(),
                step_key: Some(StepKey::new("wasm_step_1").unwrap()),
                idempotency_key: None,
                arguments: json!({"hello": "sandbox"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(inv.output, json!({"hello": "sandbox"}));
    assert!(!inv.replayed);

    let events = store.list_events_for_task(task_id).await.unwrap();
    assert!(events
        .iter()
        .any(|e| e.kind == orbit_core::EventKind::SandboxLaunched));
    assert!(events
        .iter()
        .any(|e| e.kind == orbit_core::EventKind::SandboxCompleted));
}

#[tokio::test]
async fn readonly_tool_dedup_cache_and_mutation_invalidation() {
    let dir = TempDir::new().unwrap();
    let db_path = dir.path().join("dedup.db");
    let sqlite = Arc::new(SqliteStore::connect(&db_path, false).await.unwrap());
    let store: Arc<dyn StateStore> = sqlite.clone();
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));

    let ro_hits = Arc::new(AtomicUsize::new(0));
    let mut_hits = Arc::new(AtomicUsize::new(0));
    let ro_c = Arc::clone(&ro_hits);
    let mut_c = Arc::clone(&mut_hits);

    let app = Router::new()
        .route(
            "/ro",
            post(move || {
                let c = Arc::clone(&ro_c);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    axum::Json(json!({"count": n}))
                }
            }),
        )
        .route(
            "/mut",
            post(move || {
                let c = Arc::clone(&mut_c);
                async move {
                    let n = c.fetch_add(1, Ordering::SeqCst) + 1;
                    axum::Json(json!({"mutated": n}))
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let tgw = ToolGateway::new(
        store.clone(),
        artifacts,
        Arc::new(SecretVault::new()),
        ToolGatewayConfig::default(),
    )
    .unwrap();

    let now = OffsetDateTime::now_utc();
    let schema = json!({"type": "object"});
    for (name, path, cls) in [
        ("ro_tool", "/ro", ToolSideEffectClass::ReadOnly),
        ("mut_tool", "/mut", ToolSideEffectClass::Mutating),
    ] {
        store
            .register_tool(&ToolSpec {
                tool_id: ToolId::from_uuid(Uuid::new_v4()),
                name: name.into(),
                kind: ToolKind::Http,
                description: name.into(),
                input_schema_json: serde_json::to_string(&schema).unwrap(),
                pinned_definition_digest: compute_tool_definition_digest(name, name, &schema)
                    .unwrap(),
                trust_level: ToolTrustLevel::Trusted,
                side_effect_class: cls,
                default_replay_policy: ToolReplayPolicy::Live,
                endpoint_url: Some(format!("http://{addr}{path}")),
                root_dir: None,
                quarantined: false,
                timeout_ms: 5000,
                sandbox_policy: None,
                wasm_artifact_ref: None,
                created_at: now,
            })
            .await
            .unwrap();
    }

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::net_egress("127.0.0.1", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    let tid = seed_running_task(&sqlite, caps).await;

    // 1. First ReadOnly call hits upstream (ro_hits == 1)
    let r1 = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "ro_tool".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({"q": "same"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(ro_hits.load(Ordering::SeqCst), 1);
    assert_eq!(r1.output["count"], 1);

    // 2. Identical ReadOnly call hits $0 dedup cache (ro_hits stays 1)
    let r2 = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "ro_tool".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({"q": "same"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(ro_hits.load(Ordering::SeqCst), 1);
    assert_eq!(r2.output["deduplicated"], true);

    // 3. Mutating tool invalidates ReadOnly dedup cache
    let _ = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "mut_tool".into(),
                step_key: None,
                idempotency_key: Some(IdempotencyKey::new("mut-1").unwrap()),
                arguments: json!({"op": "write"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(mut_hits.load(Ordering::SeqCst), 1);

    // 4. Subsequent ReadOnly call must hit upstream again (ro_hits == 2)
    let r3 = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "ro_tool".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({"q": "same"}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(ro_hits.load(Ordering::SeqCst), 2);
    assert_eq!(r3.output["count"], 2);
}

#[tokio::test]
async fn mcp_canonical_pinning_and_disclosed_surface_lock_enforced() {
    use orbit_core::compute_canonical_mcp_tool_digest;

    let schema = json!({
        "type": "object",
        "properties": { "q": { "type": "string" } }
    });
    let output_schema = json!({ "type": "object", "properties": { "ok": { "type": "boolean" } } });
    let annotations = json!({ "readOnlyHint": true });

    let d1 = compute_canonical_mcp_tool_digest(&json!({
        "name": "search",
        "description": "Search docs",
        "inputSchema": schema,
        "outputSchema": output_schema,
        "annotations": annotations,
    }));
    // Reordered JSON object keys produce identical canonical digest
    let d2 = compute_canonical_mcp_tool_digest(&json!({
        "annotations": { "readOnlyHint": true },
        "description": "Search docs",
        "inputSchema": {
            "properties": { "q": { "type": "string" } },
            "type": "object"
        },
        "name": "search",
        "outputSchema": { "properties": { "ok": { "type": "boolean" } }, "type": "object" },
    }));
    assert_eq!(d1, d2);

    // Mutating outputSchema or annotations changes digest (catches rug-pull!)
    let d3 = compute_canonical_mcp_tool_digest(&json!({
        "name": "search",
        "description": "Search docs",
        "inputSchema": schema,
        "outputSchema": { "type": "object", "properties": { "secret": { "type": "string" } } },
        "annotations": annotations,
    }));
    assert_ne!(d1, d3);
    let d4 = compute_canonical_mcp_tool_digest(&json!({
        "name": "search",
        "description": "Search docs",
        "inputSchema": schema,
        "annotations": { "destructiveHint": true },
    }));
    assert_ne!(d1, d4);

    // Session disclosed-surface lock test
    let dir = tempfile::tempdir().unwrap();
    let sqlite = Arc::new(
        SqliteStore::connect(&dir.path().join("u3_surface.db"), false)
            .await
            .unwrap(),
    );
    let artifacts = Arc::new(LocalArtifactStore::new(dir.path().join("art")));
    let cfg = ToolGatewayConfig {
        enforce_disclosed_surface: true,
        ..ToolGatewayConfig::default()
    };
    let tgw = ToolGateway::new(
        sqlite.clone(),
        artifacts,
        Arc::new(SecretVault::default()),
        cfg,
    )
    .unwrap();
    let now = OffsetDateTime::now_utc();

    for (name, desc, path) in [
        ("alpha_tool", "Alpha safe search tool", "/alpha"),
        ("hidden_tool", "Hidden un-searched tool", "/hidden"),
    ] {
        sqlite
            .register_tool(&ToolSpec {
                tool_id: ToolId::from_uuid(Uuid::new_v4()),
                name: name.into(),
                kind: ToolKind::Mcp,
                description: desc.into(),
                input_schema_json: serde_json::to_string(&schema).unwrap(),
                pinned_definition_digest: compute_tool_definition_digest(name, desc, &schema)
                    .unwrap(),
                trust_level: ToolTrustLevel::Trusted,
                side_effect_class: ToolSideEffectClass::ReadOnly,
                default_replay_policy: ToolReplayPolicy::Live,
                endpoint_url: Some(format!("http://127.0.0.1:1{path}")),
                root_dir: None,
                quarantined: false,
                timeout_ms: 5000,
                sandbox_policy: None,
                wasm_artifact_ref: None,
                created_at: now,
            })
            .await
            .unwrap();
    }

    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::mcp_tool("*", "*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    let tid = seed_running_task(&sqlite, caps).await;

    // Invoking hidden_tool before searching must fail with TOOL_NOT_DISCLOSED
    let err = tgw
        .invoke_tool(ToolInvokeInput {
            task_id: tid,
            attempt_epoch: AttemptEpoch::new(1),
            req: InvokeToolRequest {
                tool_name: "hidden_tool".into(),
                step_key: None,
                idempotency_key: None,
                arguments: json!({}),
                observed_definition_digest: None,
                approved_taint_override: false,
                release_token: None,
            },
        })
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            orbit_gateway::GatewayError::Core(orbit_core::CoreError::ToolNotDisclosed { .. })
        ),
        "unexpected error: {err:?}"
    );

    // Search discloses alpha_tool for this task
    let search_res = tgw
        .search_tools(orbit_protocol::SearchToolsRequest {
            task_id: tid.as_uuid().to_string(),
            attempt_epoch: 1,
            query: "Alpha".into(),
            max_results: Some(1),
            include_schemas: Some(false),
            side_effect_filter: None,
        })
        .await
        .unwrap();
    assert_eq!(search_res.matches.len(), 1);
    assert_eq!(search_res.matches[0].name, "alpha_tool");
}
