//! Integration test for the drop-in `POST /v1/chat/completions` OpenAI gateway alias.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::routing::post;
use axum::{Json, Router};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use orbit_api::{build_router, AppState, AuthConfig, AuthMode, OidcConfig};
use orbit_core::{
    AgentId, AgentSpec, AgentStatus, AttemptEpoch, BudgetLimits, Capability, CapabilityGrant,
    CapabilitySet, ContentDigest, GrantId, IdempotencyKey, NanoUsd, TaskId, TaskTransitionTrigger,
    WildcardPolicy, WorkflowId,
};
use orbit_gateway::{
    GatewayConfig, LlmGateway, PricingTable, RateLimitConfig, RateLimitShaper, SecretVault,
};
use orbit_state::{LocalArtifactStore, SqliteStore, StateStore, SubmitTaskParams};
use orbit_worker::{default_ipc_address, Supervisor, SupervisorConfig};
use serde_json::{json, Value};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::net::TcpListener;
use uuid::Uuid;

#[tokio::test]
async fn openai_chat_completions_alias_enforces_fencing_budget_and_replay() {
    let upstream_calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&upstream_calls);

    let mock_llm = Router::new().route(
        "/chat/completions",
        post(move || {
            let calls = Arc::clone(&calls_ref);
            async move {
                let n = calls.fetch_add(1, Ordering::SeqCst) + 1;
                (
                    StatusCode::OK,
                    Json(json!({
                        "id": format!("chatcmpl-{n}"),
                        "object": "chat.completion",
                        "model": "gpt-4o-mini",
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": format!("reply-{n}") },
                            "finish_reason": "stop"
                        }],
                        "usage": {
                            "prompt_tokens": 20,
                            "completion_tokens": 10,
                            "total_tokens": 30
                        }
                    })),
                )
            }
        }),
    );
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_addr = mock_listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(mock_listener, mock_llm).await;
    });

    let dir = TempDir::new().unwrap();
    let store: Arc<dyn StateStore> = Arc::new(
        SqliteStore::connect(&dir.path().join("alias.db"), false)
            .await
            .unwrap(),
    );
    let artifacts: Arc<dyn orbit_state::ArtifactStore> =
        Arc::new(LocalArtifactStore::new(dir.path()));
    let vault = Arc::new(SecretVault::new());
    let shaper = Arc::new(RateLimitShaper::new(RateLimitConfig::default()));
    let llm_gw = Arc::new(
        LlmGateway::new(
            Arc::clone(&store),
            GatewayConfig {
                upstream_url: format!("http://{mock_addr}"),
                ..Default::default()
            },
            vault,
            shaper,
            PricingTable::default(),
        )
        .unwrap(),
    );
    let sup_cfg = SupervisorConfig::new(
        "orbit_mock_worker".into(),
        default_ipc_address(dir.path(), Uuid::new_v4()),
    );
    let supervisor = Supervisor::new(Arc::clone(&store), sup_cfg);
    let app = build_router(AppState {
        store: Arc::clone(&store),
        artifacts,
        supervisor: supervisor.handle(),
        gateway: Some(llm_gw),
        tool_gateway: None,
        planner: None,
        context_builder: None,
        verifier: None,
        api_key: None,
        auth_config: AuthConfig {
            mode: AuthMode::ApiKey,
            oidc: OidcConfig::default(),
            worker_secret: Some("orbit-managed".to_string()),
        },
        ui_dir: None,
        cors_origins: vec![],
        draining: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        ops: std::sync::Arc::new(orbit_api::OpsRuntimeState::default()),
    });
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let now = OffsetDateTime::now_utc();
    let mut caps = CapabilitySet::new();
    caps.insert(CapabilityGrant {
        id: GrantId::from_uuid(Uuid::new_v4()),
        capability: Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap(),
        expires_at: now + time::Duration::hours(1),
        revoked: false,
        bound_params: std::collections::BTreeMap::new(),
    })
    .unwrap();
    let agent_id = AgentId::from_uuid(Uuid::new_v4());
    store
        .register_agent(&AgentSpec {
            agent_id,
            version: "1.0.0".into(),
            name: "openai-wedge-test".into(),
            runtime: "mock".into(),
            entrypoint: "mock:ok".into(),
            capability_ceiling: caps.clone(),
            default_budget: BudgetLimits::default(),
            checkpoint_schema_version: 1,
            status: AgentStatus::Active,
            created_at: now,
        })
        .await
        .unwrap();

    let wf_id = WorkflowId::from_uuid(Uuid::new_v4());
    let task_id = TaskId::from_uuid(Uuid::new_v4());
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
            idempotency_key: IdempotencyKey::new("alias-task-1").unwrap(),
            request_digest: ContentDigest::new("0".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: caps.clone(),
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
        .transition_task(
            task_id,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();

    let client = Client::builder(TokioExecutor::new()).build_http();
    let url = format!("http://{addr}/v1/chat/completions");
    let tok1 = orbit_core::derive_worker_task_token(
        "orbit-managed",
        "default",
        task_id,
        AttemptEpoch::new(1),
    );

    // 1. Call OpenAI-compatible /v1/chat/completions with task headers under ApiKey mode
    let req1 = Request::builder()
        .method(Method::POST)
        .uri(&url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {tok1}"))
        .header("x-orbit-task-id", task_id.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "openai:chat:1")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "hi" }],
                "max_tokens": 32
            })
            .to_string(),
        )))
        .unwrap();
    let resp1 = client.request(req1).await.unwrap();
    assert_eq!(resp1.status(), StatusCode::OK);
    let body1: Value =
        serde_json::from_slice(&resp1.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(body1["choices"][0]["message"]["content"], "reply-1");
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 1);

    // 2. Re-calling same step_key replays from checkpoint at $0 (0 extra upstream calls)
    let req2 = Request::builder()
        .method(Method::POST)
        .uri(&url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {tok1}"))
        .header("x-orbit-task-id", task_id.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "openai:chat:1")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "hi" }],
                "max_tokens": 32
            })
            .to_string(),
        )))
        .unwrap();
    let resp2 = client.request(req2).await.unwrap();
    assert_eq!(resp2.status(), StatusCode::OK);
    assert_eq!(upstream_calls.load(Ordering::SeqCst), 1);

    // 3. Advance epoch to 2 and verify stale epoch=1 is rejected with 409 STALE_EPOCH
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryTriggered {
                reason: "simulated crash".into(),
            },
            Some(AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::RecoveryReadyToRequeue,
            Some(AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();
    store
        .transition_task(
            task_id,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(1)),
            now,
        )
        .await
        .unwrap();

    let req3 = Request::builder()
        .method(Method::POST)
        .uri(&url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {tok1}"))
        .header("x-orbit-task-id", task_id.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "openai:chat:2")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "stale" }],
                "max_tokens": 32
            })
            .to_string(),
        )))
        .unwrap();
    let resp3 = client.request(req3).await.unwrap();
    assert_eq!(resp3.status(), StatusCode::CONFLICT);
    let err3: Value =
        serde_json::from_slice(&resp3.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(err3["code"], "STALE_EPOCH");

    // 4. Budget-exhausted task returns 402 BUDGET_EXCEEDED
    let tight_task = TaskId::from_uuid(Uuid::new_v4());
    let tight_budget = BudgetLimits {
        cost_nano_usd: Some(NanoUsd::new(1).unwrap()),
        ..Default::default()
    };
    let mut tight_caps = CapabilitySet::new();
    tight_caps
        .insert(CapabilityGrant {
            id: GrantId::from_uuid(Uuid::new_v4()),
            capability: Capability::llm("gpt-4o-mini", WildcardPolicy::Deny).unwrap(),
            expires_at: now + time::Duration::hours(1),
            revoked: false,
            bound_params: std::collections::BTreeMap::new(),
        })
        .unwrap();
    store
        .submit_task(SubmitTaskParams {
            task_id: tight_task,
            workflow_id: wf_id,
            agent_id,
            agent_version: "1.0.0".into(),
            priority: "normal".into(),
            idempotency_key: IdempotencyKey::new("alias-tight-1").unwrap(),
            request_digest: ContentDigest::new("1".repeat(64)).unwrap(),
            input_json: json!({}),
            requested_caps: tight_caps,
            budget_limits: tight_budget,
            deadline_at: None,
            required_tags: vec![],
            now,
        })
        .await
        .unwrap();
    store
        .transition_task(tight_task, TaskTransitionTrigger::Admitted, None, now)
        .await
        .unwrap();
    store
        .transition_task(
            tight_task,
            TaskTransitionTrigger::Dispatched,
            Some(AttemptEpoch::new(0)),
            now,
        )
        .await
        .unwrap();

    let tight_tok = orbit_core::derive_worker_task_token(
        "orbit-managed",
        "default",
        tight_task,
        AttemptEpoch::new(1),
    );
    let req4 = Request::builder()
        .method(Method::POST)
        .uri(&url)
        .header("content-type", "application/json")
        .header("authorization", format!("Bearer {tight_tok}"))
        .header("x-orbit-task-id", tight_task.as_uuid().to_string())
        .header("x-orbit-attempt-epoch", "1")
        .header("x-orbit-step-key", "openai:chat:tight")
        .body(Full::new(Bytes::from(
            json!({
                "model": "gpt-4o-mini",
                "messages": [{ "role": "user", "content": "over budget" }],
                "max_tokens": 256
            })
            .to_string(),
        )))
        .unwrap();
    let resp4 = client.request(req4).await.unwrap();
    assert_eq!(resp4.status(), StatusCode::PAYMENT_REQUIRED);
    let err4: Value =
        serde_json::from_slice(&resp4.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!(err4["code"], "BUDGET_EXCEEDED");
}
