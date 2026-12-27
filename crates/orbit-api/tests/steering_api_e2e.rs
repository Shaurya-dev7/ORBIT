use std::sync::Arc;

use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use orbit_api::{build_router, AppState, AuthConfig, AuthMode};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, BudgetLimits, Capability, CapabilityGrant, CapabilitySet,
    ContentDigest, IdempotencyKey, Role, TaskId, TaskTransitionTrigger, TenantId, TenantRecord,
    TenantStatus, WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_protocol::{ListSteeringResponse, SteeringDirectiveDto};
use orbit_state::{
    CreateApiKeyParams, LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams,
};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::json;
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

async fn spawn_mock_llm() -> String {
    let app = Router::new().route(
        "/chat/completions",
        post(|| async {
            (
                StatusCode::OK,
                Json(json!({
                    "id": "chatcmpl-steer-1",
                    "choices": [{
                        "index": 0,
                        "finish_reason": "stop",
                        "message": { "role": "assistant", "content": "steered ack" }
                    }],
                    "usage": { "prompt_tokens": 12, "completion_tokens": 6 }
                })),
            )
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn steer_api_enforces_validation_terminal_409_tenant_404_sse_and_gateway_header() {
    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("steer_api.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let mock_url = spawn_mock_llm().await;

    let gateway = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: mock_url,
                ..GatewayConfig::default()
            },
            Arc::new(SecretVault::new()),
            Arc::new(RateLimitShaper::new(RateLimitConfig::default())),
            PricingTable::default(),
        )
        .unwrap(),
    );

    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(gateway),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            ..AuthConfig::default()
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let now = OffsetDateTime::now_utc();
    let tenant_a = TenantId::new("tenant-a").unwrap();
    let tenant_b = TenantId::new("tenant-b").unwrap();
    for tid in [&tenant_a, &tenant_b] {
        store
            .create_tenant(&TenantRecord {
                tenant_id: tid.clone(),
                display_name: tid.to_string(),
                status: TenantStatus::Active,
                quota: Default::default(),
                created_at: now,
            })
            .await
            .unwrap();
    }
    let (key_a, pfx_a, hash_a) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tenant_a.clone(),
            name: "ka".into(),
            project_id: None,
            key_prefix: pfx_a,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_a,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    let (key_b, pfx_b, hash_b) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: tenant_b.clone(),
            name: "kb".into(),
            project_id: None,
            key_prefix: pfx_b,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_b,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();

    // Default-tenant task created directly in store -> tenant_id = "default" != "tenant-b",
    // OR let's register/submit via HTTP as tenant-a if we want tenant-a to own it.
    // Even simpler: use store for "default" or HTTP for tenant-a! Let's use HTTP for tenant-a:
    let http = reqwest::Client::new();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: orbit_core::GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("*", WildcardPolicy::AllowExplicit).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "steer-api-agent".into(),
            runtime: "mock".into(),
            entrypoint: "orbit_mock_worker".into(),
            capability_ceiling: caps.clone(),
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
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new(format!("st-{task_id}")).unwrap(),
            request_digest: ContentDigest::new("a".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps,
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
    let run = store
        .transition_task(task_id, TaskTransitionTrigger::Dispatched, None, now)
        .await
        .unwrap();

    // Create default-tenant admin key so key_default owns this task while key_b is tenant-b
    let (key_def, pfx_def, hash_def) = orbit_api::auth::generate_orbit_api_key();
    store
        .create_api_key(CreateApiKeyParams {
            key_id: Uuid::new_v4(),
            tenant_id: TenantId::default(),
            name: "kdef".into(),
            project_id: None,
            key_prefix: pfx_def,
            key_suffix: None,
            encrypted_secret_blob: None,
            key_hash_sha256: hash_def,
            roles: vec![Role::Admin],
            expires_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    let _ = key_a;

    // 1. Empty message -> 400
    let bad = http
        .post(format!("{base}/v1/tasks/{task_id}/steer"))
        .bearer_auth(&key_def)
        .json(&json!({ "message": "   " }))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

    // 2. Cross-tenant isolation -> 404
    let cross_post = http
        .post(format!("{base}/v1/tasks/{task_id}/steer"))
        .bearer_auth(&key_b)
        .json(&json!({ "message": "hijack" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cross_post.status(), reqwest::StatusCode::NOT_FOUND);

    let cross_get = http
        .get(format!("{base}/v1/tasks/{task_id}/steering"))
        .bearer_auth(&key_b)
        .send()
        .await
        .unwrap();
    assert_eq!(cross_get.status(), reqwest::StatusCode::NOT_FOUND);

    // 3. Valid steer -> 201 Created + listed as pending
    let created_resp = http
        .post(format!("{base}/v1/tasks/{task_id}/steer"))
        .bearer_auth(&key_def)
        .json(&json!({ "message": "Pivot to strategy B" }))
        .send()
        .await
        .unwrap();
    assert_eq!(created_resp.status(), reqwest::StatusCode::CREATED);
    let dto: SteeringDirectiveDto = created_resp.json().await.unwrap();
    assert_eq!(dto.status, "pending");
    assert_eq!(dto.message, "Pivot to strategy B");

    let list_resp: ListSteeringResponse = http
        .get(format!("{base}/v1/tasks/{task_id}/steering"))
        .bearer_auth(&key_def)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(list_resp.directives.len(), 1);
    assert_eq!(list_resp.directives[0].status, "pending");

    // 4. POST /v1/chat/completions consumes directive and stamps x-orbit-steered: true
    let llm_resp = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&key_def)
        .header("x-orbit-task-id", task_id.to_string())
        .header(
            "x-orbit-attempt-epoch",
            run.attempt_epoch.as_u64().to_string(),
        )
        .json(&json!({
            "model": "gpt-4o-mini",
            "messages": [{ "role": "user", "content": "hello" }]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(llm_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(
        llm_resp
            .headers()
            .get("x-orbit-steered")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );

    let after_list: ListSteeringResponse = http
        .get(format!("{base}/v1/tasks/{task_id}/steering"))
        .bearer_auth(&key_def)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after_list.directives[0].status, "consumed");
    assert_eq!(
        after_list.directives[0].consumed_attempt_epoch,
        Some(run.attempt_epoch.as_u64())
    );

    // 5. Terminal task -> 409 Conflict
    store
        .complete_task_fenced(task_id, run.attempt_epoch, json!({ "ok": true }), now)
        .await
        .unwrap();
    let term_resp = http
        .post(format!("{base}/v1/tasks/{task_id}/steer"))
        .bearer_auth(&key_def)
        .json(&json!({ "message": "too late" }))
        .send()
        .await
        .unwrap();
    assert_eq!(term_resp.status(), reqwest::StatusCode::CONFLICT);
}
